//! CSS Color 4 / 5 parser & evaluator producing packed `0xRRGGBBAA` sRGB colors.
//! Supports hex, named colors, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `oklch()`, `oklab()`,
//! `color-mix(in srgb|oklab|oklch, ...)`, and simple `calc(...)` numeric expressions.

use crate::MAX_NESTING;

/// Evaluates a CSS numeric expression (`calc()`, `min()`, `max()`, `clamp()`, numbers, percentages,
/// `+`, `-`, `*`, `/`, parentheses). Returns `(value, is_percent)` when valid.
pub fn eval_numeric(input: &str) -> Option<(f32, bool)> {
    eval_numeric_at(input, 0)
}

fn eval_numeric_at(input: &str, depth: usize) -> Option<(f32, bool)> {
    if depth >= MAX_NESTING {
        return None;
    }
    let s = input.trim();
    if let Some(inner) = strip_func(s, "calc") {
        return eval_calc_expr(inner, depth + 1);
    }
    if let Some(inner) = strip_func(s, "min") {
        return eval_min_max(inner, true, depth + 1);
    }
    if let Some(inner) = strip_func(s, "max") {
        return eval_min_max(inner, false, depth + 1);
    }
    if let Some(inner) = strip_func(s, "clamp") {
        let parts = split_top_level(inner, ',');
        if parts.len() != 3 {
            return None;
        }
        let (lo, lo_pct) = eval_calc_expr(parts[0], depth + 1)?;
        let (val, val_pct) = eval_calc_expr(parts[1], depth + 1)?;
        let (hi, hi_pct) = eval_calc_expr(parts[2], depth + 1)?;
        return Some((val.clamp(lo, hi), lo_pct || val_pct || hi_pct));
    }
    parse_single_number(s)
}

fn eval_min_max(inner: &str, is_min: bool, depth: usize) -> Option<(f32, bool)> {
    let parts = split_top_level(inner, ',');
    if parts.is_empty() {
        return None;
    }
    let mut best: Option<(f32, bool)> = None;
    for part in parts {
        let (v, pct) = eval_calc_expr(part, depth)?;
        best = Some(match best {
            None => (v, pct),
            Some((cur, cur_pct)) => {
                let chosen = if is_min { cur.min(v) } else { cur.max(v) };
                (chosen, cur_pct || pct)
            }
        });
    }
    best
}

fn parse_single_number(s: &str) -> Option<(f32, bool)> {
    let s = s.trim();
    if let Some(num) = s.strip_suffix('%') {
        return num.trim().parse::<f32>().ok().map(|v| (v, true));
    }
    if let Some(num) = s.strip_suffix("deg") {
        return num.trim().parse::<f32>().ok().map(|v| (v, false));
    }
    if let Some(num) = s.strip_suffix("turn") {
        return num.trim().parse::<f32>().ok().map(|v| (v * 360.0, false));
    }
    if let Some(num) = s.strip_suffix("grad") {
        return num.trim().parse::<f32>().ok().map(|v| (v * 0.9, false));
    }
    if let Some(num) = s.strip_suffix("rad") {
        return num
            .trim()
            .parse::<f32>()
            .ok()
            .map(|v| (v.to_degrees(), false));
    }
    if let Some(num) = s.strip_suffix("px") {
        return num.trim().parse::<f32>().ok().map(|v| (v, false));
    }
    s.parse::<f32>().ok().map(|v| (v, false))
}

fn eval_calc_expr(expr: &str, depth: usize) -> Option<(f32, bool)> {
    if depth >= MAX_NESTING {
        return None;
    }
    let tokens = tokenize_calc(expr)?;
    let mut pos = 0;
    let res = parse_add_sub(&tokens, &mut pos, depth)?;
    (pos == tokens.len()).then_some(res)
}

#[derive(Clone, Copy, Debug)]
enum MathFunc {
    Calc,
    Min,
    Max,
    Clamp,
}

#[derive(Clone, Debug)]
enum CalcTok {
    Num(f32, bool),
    Plus,
    Minus,
    Star,
    Slash,
    Comma,
    LParen,
    RParen,
    Func(MathFunc),
}

fn tokenize_calc(s: &str) -> Option<Vec<CalcTok>> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let unary_allowed = out.is_empty()
            || matches!(
                out.last(),
                Some(
                    CalcTok::Plus
                        | CalcTok::Minus
                        | CalcTok::Star
                        | CalcTok::Slash
                        | CalcTok::Comma
                        | CalcTok::LParen
                        | CalcTok::Func(_)
                )
            );
        if b == b'(' {
            out.push(CalcTok::LParen);
            i += 1;
            continue;
        }
        if b == b')' {
            out.push(CalcTok::RParen);
            i += 1;
            continue;
        }
        if b == b',' {
            out.push(CalcTok::Comma);
            i += 1;
            continue;
        }
        if b == b'*' {
            out.push(CalcTok::Star);
            i += 1;
            continue;
        }
        if b == b'/' {
            out.push(CalcTok::Slash);
            i += 1;
            continue;
        }
        if (b == b'+' || b == b'-') && !unary_allowed {
            out.push(if b == b'+' {
                CalcTok::Plus
            } else {
                CalcTok::Minus
            });
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            if bytes.get(i) != Some(&b'(') {
                return None;
            }
            let func = match s[start..i].to_ascii_lowercase().as_str() {
                "calc" => MathFunc::Calc,
                "min" => MathFunc::Min,
                "max" => MathFunc::Max,
                "clamp" => MathFunc::Clamp,
                _ => return None,
            };
            i += 1;
            out.push(CalcTok::Func(func));
            continue;
        }
        if b.is_ascii_digit() || b == b'.' || ((b == b'+' || b == b'-') && unary_allowed) {
            let start = i;
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'%' {
                let v = s[start..i].parse::<f32>().ok()?;
                out.push(CalcTok::Num(v, true));
                i += 1;
                continue;
            }
            let unit_start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let unit = &s[unit_start..i];
            let raw = s[start..unit_start].parse::<f32>().ok()?;
            let scaled = match unit {
                "" | "deg" | "px" => raw,
                "turn" => raw * 360.0,
                "rad" => raw.to_degrees(),
                "grad" => raw * 0.9,
                _ => raw,
            };
            out.push(CalcTok::Num(scaled, false));
            continue;
        }
        return None;
    }
    Some(out)
}

/// `depth` counts the parentheses around the expression; past [`MAX_NESTING`] the whole `calc()` fails.
fn parse_add_sub(tokens: &[CalcTok], pos: &mut usize, depth: usize) -> Option<(f32, bool)> {
    let (mut val, mut pct) = parse_mul_div(tokens, pos, depth)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            CalcTok::Plus => {
                *pos += 1;
                let (rhs, rpct) = parse_mul_div(tokens, pos, depth)?;
                val += rhs;
                pct |= rpct;
            }
            CalcTok::Minus => {
                *pos += 1;
                let (rhs, rpct) = parse_mul_div(tokens, pos, depth)?;
                val -= rhs;
                pct |= rpct;
            }
            _ => break,
        }
    }
    Some((val, pct))
}

fn parse_mul_div(tokens: &[CalcTok], pos: &mut usize, depth: usize) -> Option<(f32, bool)> {
    let (mut val, mut pct) = parse_primary(tokens, pos, depth)?;
    while *pos < tokens.len() {
        match tokens[*pos] {
            CalcTok::Star => {
                *pos += 1;
                let (rhs, rpct) = parse_primary(tokens, pos, depth)?;
                val *= rhs;
                pct |= rpct;
            }
            CalcTok::Slash => {
                *pos += 1;
                let (rhs, rpct) = parse_primary(tokens, pos, depth)?;
                if rhs.abs() < 1e-12 {
                    return None;
                }
                val /= rhs;
                pct |= rpct;
            }
            _ => break,
        }
    }
    Some((val, pct))
}

fn parse_primary(tokens: &[CalcTok], pos: &mut usize, depth: usize) -> Option<(f32, bool)> {
    match *tokens.get(*pos)? {
        CalcTok::Num(v, pct) => {
            *pos += 1;
            Some((v, pct))
        }
        CalcTok::LParen if depth < MAX_NESTING => {
            *pos += 1;
            let res = parse_add_sub(tokens, pos, depth + 1)?;
            if matches!(tokens.get(*pos), Some(CalcTok::RParen)) {
                *pos += 1;
                Some(res)
            } else {
                None
            }
        }
        CalcTok::Func(func) if depth < MAX_NESTING => {
            *pos += 1;
            let mut args = vec![parse_add_sub(tokens, pos, depth + 1)?];
            while matches!(tokens.get(*pos), Some(CalcTok::Comma)) {
                *pos += 1;
                args.push(parse_add_sub(tokens, pos, depth + 1)?);
            }
            if !matches!(tokens.get(*pos), Some(CalcTok::RParen)) {
                return None;
            }
            *pos += 1;
            match func {
                MathFunc::Calc => (args.len() == 1).then_some(args[0]),
                MathFunc::Min => args.into_iter().reduce(|(a, ap), (b, bp)| (a.min(b), ap || bp)),
                MathFunc::Max => args.into_iter().reduce(|(a, ap), (b, bp)| (a.max(b), ap || bp)),
                MathFunc::Clamp => match args.as_slice() {
                    [(lo, p1), (v, p2), (hi, p3)] => Some((v.clamp(*lo, *hi), *p1 || *p2 || *p3)),
                    _ => None,
                },
            }
        }
        _ => None,
    }
}

/// Strips a case-insensitive CSS function call `name(...)` when it spans the entire string.
pub fn strip_func<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let s = input.trim();
    if s.len() <= name.len() + 2 || !s.ends_with(')') {
        return None;
    }
    let prefix = s.get(..name.len())?;
    if !prefix.eq_ignore_ascii_case(name) {
        return None;
    }
    if s.as_bytes().get(name.len()) != Some(&b'(') {
        return None;
    }
    // Verify the opening '(' matches the final ')'
    let mut depth = 0i32;
    for (idx, ch) in s[name.len()..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    if name.len() + idx + 1 == s.len() {
                        return Some(&s[name.len() + 1..s.len() - 1]);
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

/// Splits top-level arguments separated by `sep` (respecting nested parentheses).
pub fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            c if c == sep && depth == 0 => {
                out.push(s[start..idx].trim());
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() || !out.is_empty() {
        out.push(tail);
    }
    out
}

/// Splits top-level whitespace-delimited tokens (keeping `calc(...)` and nested functions intact).
pub(crate) fn split_ws_top_level(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => {
                if start.is_none() {
                    start = Some(idx);
                }
                depth += 1;
            }
            ')' => {
                depth = (depth - 1).max(0);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..idx]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(idx);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

pub fn pack_rgba(r: f32, g: f32, b: f32, a: f32) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (c(r) << 24) | (c(g) << 16) | (c(b) << 8) | c(a)
}

pub fn unpack_rgba(packed: u32) -> [f32; 4] {
    [
        ((packed >> 24) & 0xff) as f32 / 255.0,
        ((packed >> 16) & 0xff) as f32 / 255.0,
        ((packed >> 8) & 0xff) as f32 / 255.0,
        (packed & 0xff) as f32 / 255.0,
    ]
}

/// `top` painted over `under`, both `0xRRGGBBAA`.
pub fn over(top: u32, under: u32) -> u32 {
    let ([tr, tg, tb, ta], [ur, ug, ub, ua]) = (unpack_rgba(top), unpack_rgba(under));
    let alpha = ta + ua * (1. - ta);
    if alpha <= 0. {
        return 0;
    }
    let mix = |t: f32, u: f32| (t * ta + u * ua * (1. - ta)) / alpha;
    pack_rgba(mix(tr, ur), mix(tg, ug), mix(tb, ub), alpha)
}

fn parse_alpha(s: &str) -> Option<f32> {
    let (v, pct) = eval_numeric(s)?;
    Some((if pct { v / 100.0 } else { v }).clamp(0.0, 1.0))
}

/// Parses a CSS color string into packed `0xRRGGBBAA`.
pub fn parse_color(input: &str) -> Option<u32> {
    parse_color_at(input, 0)
}

/// [`parse_color`] for a colour inside `depth` relative colours and `color-mix()`es; past [`MAX_NESTING`] of them
/// it fails.
fn parse_color_at(input: &str, depth: usize) -> Option<u32> {
    let s = input.trim();
    if s.is_empty() || depth >= MAX_NESTING {
        return None;
    }

    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex);
    }

    if let Some(inner) = strip_func(s, "rgb").or_else(|| strip_func(s, "rgba")) {
        return parse_rgb_func(inner, depth);
    }
    if let Some(inner) = strip_func(s, "hsl").or_else(|| strip_func(s, "hsla")) {
        return parse_hsl_func(inner, depth);
    }
    if let Some(inner) = strip_func(s, "oklch") {
        return parse_oklch_func(inner);
    }
    if let Some(inner) = strip_func(s, "oklab") {
        return parse_oklab_func(inner);
    }
    if let Some(inner) = strip_func(s, "color-mix") {
        return parse_color_mix(inner, depth);
    }

    // Named CSS colors (case-insensitive)
    parse_named_color(s)
}

fn parse_hex(hex: &str) -> Option<u32> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex_byte = |pair: &str| u32::from_str_radix(pair, 16).ok();
    let dup = |nib: &str| u32::from_str_radix(nib, 16).ok().map(|v| v * 17);
    match hex.len() {
        3 => Some(
            (dup(&hex[0..1])? << 24)
                | (dup(&hex[1..2])? << 16)
                | (dup(&hex[2..3])? << 8)
                | 0xff,
        ),
        4 => Some(
            (dup(&hex[0..1])? << 24)
                | (dup(&hex[1..2])? << 16)
                | (dup(&hex[2..3])? << 8)
                | dup(&hex[3..4])?,
        ),
        6 => Some(
            (hex_byte(&hex[0..2])? << 24)
                | (hex_byte(&hex[2..4])? << 16)
                | (hex_byte(&hex[4..6])? << 8)
                | 0xff,
        ),
        8 => Some(
            (hex_byte(&hex[0..2])? << 24)
                | (hex_byte(&hex[2..4])? << 16)
                | (hex_byte(&hex[4..6])? << 8)
                | hex_byte(&hex[6..8])?,
        ),
        _ => None,
    }
}

fn parse_rgb_func(inner: &str, depth: usize) -> Option<u32> {
    if let Some(relative) = strip_from(inner) {
        return parse_relative(relative, RelativeSpace::Rgb, depth);
    }
    let (channels, alpha) = split_channels_and_alpha(inner)?;
    if channels.len() != 3 {
        return None;
    }
    let parse_ch = |tok: &str| -> Option<f32> {
        let (v, pct) = eval_numeric(tok)?;
        Some((if pct { v / 100.0 } else { v / 255.0 }).clamp(0.0, 1.0))
    };
    let r = parse_ch(channels[0])?;
    let g = parse_ch(channels[1])?;
    let b = parse_ch(channels[2])?;
    Some(pack_rgba(r, g, b, alpha))
}

fn parse_hsl_func(inner: &str, depth: usize) -> Option<u32> {
    if let Some(relative) = strip_from(inner) {
        return parse_relative(relative, RelativeSpace::Hsl, depth);
    }
    let (channels, alpha) = split_channels_and_alpha(inner)?;
    if channels.len() != 3 {
        return None;
    }
    let (h_deg, _) = eval_numeric(channels[0])?;
    let (s_raw, s_pct) = eval_numeric(channels[1])?;
    let (l_raw, l_pct) = eval_numeric(channels[2])?;
    let h = h_deg.rem_euclid(360.0) / 360.0;
    let s = (if s_pct || s_raw > 1.0 {
        s_raw / 100.0
    } else {
        s_raw
    })
    .clamp(0.0, 1.0);
    let l = (if l_pct || l_raw > 1.0 {
        l_raw / 100.0
    } else {
        l_raw
    })
    .clamp(0.0, 1.0);
    let [r, g, b] = hsl_to_rgb(h, s, l);
    Some(pack_rgba(r, g, b, alpha))
}

/// What follows `from` in a relative colour (`hsl(from <color> h s l / alpha)`).
fn strip_from(inner: &str) -> Option<&str> {
    let inner = inner.trim_start();
    let keyword = inner.get(..5)?;
    (keyword.eq_ignore_ascii_case("from ")).then(|| &inner[5..])
}

#[derive(Clone, Copy)]
enum RelativeSpace {
    Rgb,
    Hsl,
}

/// CSS Color 5 relative syntax: the origin colour's channels are named by keywords (`r g b` from 0 to 255, `h` in
/// degrees, `s l` from 0 to 100, `alpha` from 0 to 1) that the new channels and `calc()` may use.
fn parse_relative(rest: &str, space: RelativeSpace, depth: usize) -> Option<u32> {
    let mut parts = split_top_level(rest, '/');
    let alpha_expr = if parts.len() == 2 { parts.pop() } else { None };
    if parts.len() != 1 {
        return None;
    }
    let tokens = split_ws_top_level(parts[0]);
    let [origin, c1, c2, c3] = tokens.as_slice() else {
        return None;
    };
    let [r, g, b, a] = unpack_rgba(parse_color_at(origin, depth + 1)?);
    let keywords: Vec<(&str, f32)> = match space {
        RelativeSpace::Rgb => vec![("r", r * 255.), ("g", g * 255.), ("b", b * 255.), ("alpha", a)],
        RelativeSpace::Hsl => {
            let [h, s, l] = rgb_to_hsl(r, g, b);
            vec![("h", h), ("s", s * 100.), ("l", l * 100.), ("alpha", a)]
        }
    };
    let channel = |expr: &str| eval_numeric(&substitute_channels(expr, &keywords));
    let alpha = match alpha_expr {
        Some(expr) => {
            let (v, pct) = channel(expr)?;
            (if pct { v / 100. } else { v }).clamp(0., 1.)
        }
        None => a,
    };
    let (v1, p1) = channel(c1)?;
    let (v2, p2) = channel(c2)?;
    let (v3, p3) = channel(c3)?;
    match space {
        RelativeSpace::Rgb => {
            let rgb = |v: f32, pct: bool| (if pct { v / 100. } else { v / 255. }).clamp(0., 1.);
            Some(pack_rgba(rgb(v1, p1), rgb(v2, p2), rgb(v3, p3), alpha))
        }
        RelativeSpace::Hsl => {
            let [r, g, b] = hsl_to_rgb(
                v1.rem_euclid(360.) / 360.,
                (v2 / 100.).clamp(0., 1.),
                (v3 / 100.).clamp(0., 1.),
            );
            Some(pack_rgba(r, g, b, alpha))
        }
    }
}

/// `expr` with each channel keyword replaced by its value; other words (`calc`, units) are kept.
fn substitute_channels(expr: &str, keywords: &[(&str, f32)]) -> String {
    let mut out = String::with_capacity(expr.len());
    let mut chars = expr.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !ch.is_ascii_alphabetic() {
            out.push(ch);
            // A unit after a number (`10deg`) is part of the number, not a keyword.
            if ch.is_ascii_digit() || ch == '.' {
                while let Some(&(_, next)) = chars.peek() {
                    if !next.is_ascii_alphanumeric() && next != '.' && next != '%' {
                        break;
                    }
                    out.push(next);
                    chars.next();
                }
            }
            continue;
        }
        let mut end = start + ch.len_utf8();
        while let Some(&(idx, next)) = chars.peek() {
            if !next.is_ascii_alphanumeric() && next != '-' {
                break;
            }
            end = idx + next.len_utf8();
            chars.next();
        }
        let word = &expr[start..end];
        match keywords.iter().find(|(name, _)| word.eq_ignore_ascii_case(name)) {
            Some((_, value)) => out.push_str(&value.to_string()),
            None => out.push_str(word),
        }
    }
    out
}

/// sRGB channels from 0 to 1 as hue in degrees, saturation and lightness from 0 to 1.
fn rgb_to_hsl(r: f32, g: f32, b: f32) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.;
    let d = max - min;
    if d <= f32::EPSILON {
        return [0., 0., l];
    }
    let s = if l > 0.5 { d / (2. - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6. } else { 0. }
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    [h * 60., s, l]
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s <= 0.0 {
        return [l, l, l];
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    [hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0)]
}

fn parse_oklch_func(inner: &str) -> Option<u32> {
    let (channels, alpha) = split_channels_and_alpha(inner)?;
    if channels.len() != 3 {
        return None;
    }
    let (l_raw, l_pct) = eval_numeric(channels[0])?;
    let (c_raw, c_pct) = eval_numeric(channels[1])?;
    let (h_deg, _) = if channels[2].eq_ignore_ascii_case("none") {
        (0.0, false)
    } else {
        eval_numeric(channels[2])?
    };
    let l = if l_pct { l_raw / 100.0 } else { l_raw };
    let c = if c_pct { c_raw * 0.004 } else { c_raw };
    let h_rad = h_deg.to_radians();
    let a = c * h_rad.cos();
    let b = c * h_rad.sin();
    let [r, g, bl] = oklab_to_srgb(l, a, b);
    Some(pack_rgba(r, g, bl, alpha))
}

fn parse_oklab_func(inner: &str) -> Option<u32> {
    let (channels, alpha) = split_channels_and_alpha(inner)?;
    if channels.len() != 3 {
        return None;
    }
    let (l_raw, l_pct) = eval_numeric(channels[0])?;
    let (a_raw, a_pct) = eval_numeric(channels[1])?;
    let (b_raw, b_pct) = eval_numeric(channels[2])?;
    let l = if l_pct { l_raw / 100.0 } else { l_raw };
    let a = if a_pct { a_raw * 0.004 } else { a_raw };
    let b = if b_pct { b_raw * 0.004 } else { b_raw };
    let [r, g, bl] = oklab_to_srgb(l, a, b);
    Some(pack_rgba(r, g, bl, alpha))
}

/// Exact OKLab -> sRGB conversion (Björn Ottosson).
fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_35 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let lin_r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let lin_g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let lin_b = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    [
        linear_to_srgb(lin_r),
        linear_to_srgb(lin_g),
        linear_to_srgb(lin_b),
    ]
}

fn srgb_to_oklab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    let l = (0.412_221_46 * lr + 0.536_332_55 * lg + 0.051_445_995 * lb).cbrt();
    let m = (0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb).cbrt();
    let s = (0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb).cbrt();

    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn parse_color_mix(inner: &str, depth: usize) -> Option<u32> {
    let parts = split_top_level(inner, ',');
    if parts.len() != 3 {
        return None;
    }
    let space = parts[0].trim().to_ascii_lowercase();
    let (c1, p1) = parse_mix_arg(parts[1], depth)?;
    let (c2, p2) = parse_mix_arg(parts[2], depth)?;

    let (mut w1, mut w2) = match (p1, p2) {
        (None, None) => (0.5_f32, 0.5_f32),
        (Some(a), None) => (a, (1.0 - a).max(0.0)),
        (None, Some(b)) => ((1.0 - b).max(0.0), b),
        (Some(a), Some(b)) => (a, b),
    };
    let sum = w1 + w2;
    if sum <= 0.0 {
        return None;
    }
    let alpha_mult = if sum < 1.0 { sum } else { 1.0 };
    w1 /= sum;
    w2 /= sum;

    let rgba1 = unpack_rgba(c1);
    let rgba2 = unpack_rgba(c2);
    let out_a = (rgba1[3] * w1 + rgba2[3] * w2) * alpha_mult;
    if out_a <= 1e-6 {
        return Some(0);
    }

    let use_oklab = space.contains("oklab") || space.contains("oklch");
    let [r, g, b] = if use_oklab {
        let lab1 = srgb_to_oklab(rgba1[0], rgba1[1], rgba1[2]);
        let lab2 = srgb_to_oklab(rgba2[0], rgba2[1], rgba2[2]);
        let a1 = rgba1[3] * w1;
        let a2 = rgba2[3] * w2;
        let denom = (a1 + a2).max(1e-6);
        let l = (lab1[0] * a1 + lab2[0] * a2) / denom;
        let a = (lab1[1] * a1 + lab2[1] * a2) / denom;
        let b = (lab1[2] * a1 + lab2[2] * a2) / denom;
        oklab_to_srgb(l, a, b)
    } else {
        let a1 = rgba1[3] * w1;
        let a2 = rgba2[3] * w2;
        let denom = (a1 + a2).max(1e-6);
        [
            (rgba1[0] * a1 + rgba2[0] * a2) / denom,
            (rgba1[1] * a1 + rgba2[1] * a2) / denom,
            (rgba1[2] * a1 + rgba2[2] * a2) / denom,
        ]
    };
    Some(pack_rgba(r, g, b, out_a))
}

fn parse_mix_arg(arg: &str, depth: usize) -> Option<(u32, Option<f32>)> {
    let tokens = split_ws_top_level(arg.trim());
    match tokens.as_slice() {
        [only] => Some((parse_color_at(only, depth + 1)?, None)),
        [a, b] => {
            if let Some((pct, true)) = eval_numeric(b) {
                Some((parse_color_at(a, depth + 1)?, Some((pct / 100.0).clamp(0.0, 1.0))))
            } else if let Some((pct, true)) = eval_numeric(a) {
                Some((parse_color_at(b, depth + 1)?, Some((pct / 100.0).clamp(0.0, 1.0))))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Handles both comma-separated (`r, g, b[, a]`) and space/slash-separated (`r g b [/ a]`) CSS color functions.
fn split_channels_and_alpha(inner: &str) -> Option<(Vec<&str>, f32)> {
    let inner = inner.trim();
    // Check top-level '/' first (CSS Color 4 space/slash syntax)
    let slash_parts = split_top_level(inner, '/');
    if slash_parts.len() == 2 {
        let alpha = parse_alpha(slash_parts[1])?;
        let left = slash_parts[0];
        let chans = if split_top_level(left, ',').len() > 1 {
            split_top_level(left, ',')
        } else {
            split_ws_top_level(left)
        };
        return Some((chans, alpha));
    }
    if slash_parts.len() > 2 {
        return None;
    }

    let comma_parts = split_top_level(inner, ',');
    if comma_parts.len() == 4 {
        let alpha = parse_alpha(comma_parts[3])?;
        return Some((comma_parts[..3].to_vec(), alpha));
    }
    if comma_parts.len() == 3 {
        return Some((comma_parts, 1.0));
    }
    let ws = split_ws_top_level(inner);
    if ws.len() == 3 {
        return Some((ws, 1.0));
    }
    if ws.len() == 4 {
        let alpha = parse_alpha(ws[3])?;
        return Some((ws[..3].to_vec(), alpha));
    }
    None
}

fn parse_named_color(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    Some(match lower.as_str() {
        "transparent" => 0x0000_0000,
        "black" => 0x0000_00ff,
        "white" => 0xffff_ffff,
        "red" => 0xff00_00ff,
        "green" => 0x0080_00ff,
        "lime" => 0x00ff_00ff,
        "blue" => 0x0000_ffff,
        "yellow" => 0xffff_00ff,
        "cyan" | "aqua" => 0x00ff_ffff,
        "magenta" | "fuchsia" => 0xff00_ffff,
        "gray" | "grey" => 0x8080_80ff,
        "darkgray" | "darkgrey" => 0xa9a9_a9ff,
        "lightgray" | "lightgrey" => 0xd3d3_d3ff,
        "dimgray" | "dimgrey" => 0x6969_69ff,
        "silver" => 0xc0c0_c0ff,
        "orange" => 0xffa5_00ff,
        "purple" => 0x8000_80ff,
        "pink" => 0xffc0_cbff,
        "hotpink" => 0xff69_b4ff,
        "deeppink" => 0xff14_93ff,
        "indigo" => 0x4b00_82ff,
        "violet" => 0xee82_eeff,
        "teal" => 0x0080_80ff,
        "navy" => 0x0000_80ff,
        "maroon" => 0x8000_00ff,
        "olive" => 0x8080_00ff,
        "gold" => 0xffd7_00ff,
        "coral" => 0xff7f_50ff,
        "crimson" => 0xdc14_3cff,
        "salmon" => 0xfa80_72ff,
        "tomato" => 0xff63_47ff,
        "turquoise" => 0x40e0_d0ff,
        "skyblue" => 0x87ce_ebff,
        "steelblue" => 0x4682_b4ff,
        "royalblue" => 0x4169_e1ff,
        "dodgerblue" => 0x1e90_ffff,
        "cornflowerblue" => 0x6495_edff,
        "slateblue" => 0x6a5a_cdff,
        "rebeccapurple" => 0x6633_99ff,
        "lavender" => 0xe6e6_faff,
        "plum" => 0xdda0_ddff,
        "orchid" => 0xda70_d6ff,
        "brown" => 0xa52a_2aff,
        "chocolate" => 0xd269_1eff,
        "tan" => 0xd2b4_8cff,
        "beige" => 0xf5f5_dcff,
        "ivory" => 0xffff_f0ff,
        "snow" => 0xffff_faff,
        "whitesmoke" => 0xf5f5_f5ff,
        "gainsboro" => 0xdcdc_dcff,
        "slategray" | "slategrey" => 0x7080_90ff,
        "darkslategray" | "darkslategrey" => 0x2f4f_4fff,
        "midnightblue" => 0x1919_70ff,
        "forestgreen" => 0x228b_22ff,
        "seagreen" => 0x2e8b_57ff,
        "springgreen" => 0x00ff_7fff,
        "lightgreen" => 0x90ee_90ff,
        "darkred" => 0x8b00_00ff,
        "darkblue" => 0x0000_8bff,
        "darkgreen" => 0x0064_00ff,
        "darkorange" => 0xff8c_00ff,
        "darkviolet" => 0x9400_d3ff,
        "darkmagenta" => 0x8b00_8bff,
        "darkcyan" => 0x008b_8bff,
        _ => return None,
    })
}

/// Adjusts lightness of a packed `0xRRGGBBAA` color by `delta` (`-1.0..1.0`) for derived hover/active tokens.
pub fn shift_lightness(packed: u32, delta: f32) -> u32 {
    let [r, g, b, a] = unpack_rgba(packed);
    let [l, oa, ob] = srgb_to_oklab(r, g, b);
    let [nr, ng, nb] = oklab_to_srgb((l + delta).clamp(0.0, 1.0), oa, ob);
    pack_rgba(nr, ng, nb, a)
}

#[cfg(test)]
mod tests {
    use super::parse_color;

    #[test]
    fn parses_hex_rgb_hsl_oklch_and_color_mix() {
        assert_eq!(parse_color("#5865f2"), Some(0x5865_f2ff));
        assert_eq!(parse_color("#abc"), Some(0xaabb_ccff));
        assert_eq!(parse_color("#1234"), Some(0x1122_3344));
        assert_eq!(parse_color("rgba(88, 101, 242, 0.5)"), Some(0x5865_f280));
        assert_eq!(parse_color("rgb(88 101 242 / 50%)"), Some(0x5865_f280));
        assert_eq!(parse_color("hsl(0, 100%, 50%)"), Some(0xff00_00ff));
        assert_eq!(parse_color("hsl(calc(120 + 120) 100% 50%)"), Some(0x0000_ffff));

        // Midnight-style oklch color: oklch(25% 0.01 260) -> dark slate
        let dark_slate = parse_color("oklch(25% 0.01 260)").expect("oklch parses");
        let r = (dark_slate >> 24) & 0xff;
        let g = (dark_slate >> 16) & 0xff;
        let b = (dark_slate >> 8) & 0xff;
        assert!(r < 50 && g < 50 && b < 60 && b >= r);

        // color-mix in srgb: 50% red + 50% blue = purple (128, 0, 128)
        let mix = parse_color("color-mix(in srgb, #ff0000 50%, #0000ff)").unwrap();
        assert_eq!(mix, 0x8000_80ff);

        // color-mix in oklab with transparent
        let translucent = parse_color("color-mix(in oklab, #ffffff 20%, transparent)").unwrap();
        assert_eq!(translucent & 0xff, 51);
    }

    #[test]
    fn relative_colours_read_the_origin_channels() {
        // ClearVision's text and accent tokens.
        assert_eq!(parse_color("hsl(from #2780e6 h calc(1 * s) l/alpha)"), Some(0x2780_e6ff));
        assert_eq!(parse_color("hsl(from #fbfbfb h calc(1 * s) l/alpha)"), Some(0xfbfb_fbff));
        assert_eq!(parse_color("hsl(from #2780e6 h s l / 0.25)"), Some(0x2780_e640));
        assert_eq!(parse_color("hsl(from hsl(0 0% 40%) h s calc(l * 0.5))"), Some(0x3333_33ff));
        assert_eq!(parse_color("hsl(from #ff0000 calc(h + 120) s l)"), Some(0x00ff_00ff));
        assert_eq!(parse_color("rgb(from #102030 r g b / .35 )"), Some(0x1020_3059));
        assert_eq!(parse_color("rgb(from #102030 b g r)"), Some(0x3020_10ff));
        assert_eq!(parse_color("hsl(from nothing h s l)"), None);
    }

    /// Colour functions and `calc()` nested past the limit read as nothing, without recursing once per level.
    #[test]
    fn deeply_nested_colours_end_without_recursing() {
        let three = format!("{}#ffffff{}", "rgb(from ".repeat(3), " r g b)".repeat(3));
        assert_eq!(parse_color(&three), Some(0xffff_ffff));
        assert_eq!(parse_color("rgb(calc(((1 + 2) * 85)) 0 0)"), Some(0xff00_00ff));
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(|| {
                let n = 5_000;
                let started = std::time::Instant::now();
                let relative = format!("{}#ffffff{}", "rgb(from ".repeat(n), " r g b)".repeat(n));
                assert_eq!(parse_color(&relative), None);
                let mix = format!("{}red{}", "color-mix(in srgb, ".repeat(n), ", blue)".repeat(n));
                assert_eq!(parse_color(&mix), None);
                let calc = format!("rgb(calc({}1{}) 0 0)", "(".repeat(50_000), ")".repeat(50_000));
                assert_eq!(parse_color(&calc), None);
                assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn evaluates_nested_calc_min_max_and_clamp() {
        assert_eq!(
            super::eval_numeric("calc(calc(calc(40px * 1.25) + (2 * 12px)) - 12px + 12px)"),
            Some((74.0, false))
        );
        assert_eq!(super::eval_numeric("max(0.94, 0)"), Some((0.94, false)));
        assert_eq!(super::eval_numeric("min(12px, 8px, 16px)"), Some((8.0, false)));
        assert_eq!(super::eval_numeric("clamp(4px, 20px, 12px)"), Some((12.0, false)));
        assert_eq!(
            super::eval_numeric("calc(max(0.5, 0.94) * 100%)"),
            Some((94.0, true))
        );
        assert_eq!(
            parse_color("rgb(65 65 65 / max(0.94, 0))"),
            Some(0x4141_41f0)
        );
        assert_eq!(
            parse_color("rgba(17, 17, 17, max(0.6, 0))"),
            Some(0x1111_1199)
        );
        let deep = format!("{}1px{}", "calc(".repeat(80), ")".repeat(80));
        assert_eq!(super::eval_numeric(&deep), None);
    }
}
