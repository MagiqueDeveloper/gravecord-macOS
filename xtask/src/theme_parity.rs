//! `cargo xtask parity --custom-theme <css> --base <Ash|Dark|Onyx|Light> --out <dir>`: renders the fixture guild,
//! Friends and Settings > Appearance at 1920x1080 with a theme file applied (or `none`), and writes `surfaces.json`
//! (the official capture's schema and surface names, `parity::write_surfaces` in the app), `tokens.json` and the
//! frames into `<dir>`.
//!
//! `cargo xtask parity --compare-theme <ours> <official> [--baseline-ours <dir>] [--baseline-official <dir>]
//! [--json <file>]` prints, for each surface of the official capture, how far ours is from it. With both baselines a
//! property counts as calibrated when the two clients agree without a theme; an uncalibrated one is judged by whether
//! each side changed it, so a gap that is there without any theme is not counted as the theme's.
//!
//! `cargo xtask parity --compare-runs <before.json> <after.json>` lists the surfaces that moved closer and the ones
//! that moved away between two `--compare-theme --json` results.

use crate::parity::{self, Route, SESSION_CHECK};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// The fixture guild, its text channel, its Text Channels category and the recorded account (`live-1118`).
const FIXTURE_GUILD: &str = "1568692564637524109";
const FIXTURE_CHANNEL: &str = "1568692565136375900";
const FIXTURE_CATEGORY: &str = "1568692565136375898";
const FIXTURE_USER: &str = "1137833003905724474";

/// Compared properties, as the official capture names them.
const PROPERTIES: [&str; 7] = [
    "background-color",
    "background-image",
    "color",
    "border-top-left-radius",
    "border-top-width",
    "border-top-color",
    "font-family",
];

/// Surfaces whose own text colour is part of the look (rows and text); a container's inherited colour is not.
fn text_surface(name: &str) -> bool {
    name.ends_with("Name")
        || name.starts_with("dmItem")
        || name.starts_with("settingsItem")
        || matches!(name, "messageText" | "timestamp" | "username" | "mention" | "repliedPreview")
}

/// Captures the views of one theme (or of none) into `out_dir`.
pub fn capture_theme(
    repo: &Path,
    theme_arg: &str,
    base: &str,
    out_dir: &Path,
    replay: Option<PathBuf>,
    no_build: bool,
) -> Result<()> {
    let route = Route::Replay(
        replay
            .or_else(parity::default_replay)
            .context("no recording to replay: pass --replay <folder> or set GRAVECORD_PARITY_REPLAY")?,
    );
    let theme_step = if matches!(theme_arg.to_ascii_lowercase().as_str(), "none" | "off") {
        "custom-theme off".to_owned()
    } else {
        let path = PathBuf::from(theme_arg);
        if !path.is_file() {
            bail!("no theme file at {}", path.display());
        }
        format!("custom-theme {}", fs::canonicalize(&path).unwrap_or(path).display())
    };
    fs::create_dir_all(out_dir)?;
    let surfaces = out_dir.join("surfaces.json");
    let tokens = out_dir.join("tokens.json");
    let _ = fs::remove_file(&surfaces);
    let _ = fs::remove_file(&tokens);
    let frame = |name: &str| out_dir.join(format!("{name}.png"));

    // A second text channel, so the list has an unselected text row as well as the selected one and the voice one.
    let channel = format!(
        r#"gw CHANNEL_CREATE {{"id":"1600000000000000301","guild_id":"{FIXTURE_GUILD}","type":0,"name":"off-topic","parent_id":"{FIXTURE_CATEGORY}","position":5,"permission_overwrites":[]}}"#
    );
    // The message shapes of the official #general: plain, a mention of the account with inline code and an embed,
    // a reply, and a message that follows on (its timestamp sits in the gutter).
    let message = |id: u32, kind: u32, author: &str, content: &str, extra: &str, minute: u32| {
        format!(
            r#"gw MESSAGE_CREATE {{"id":"16000000000000002{id:02}","channel_id":"{FIXTURE_CHANNEL}","guild_id":"{FIXTURE_GUILD}","type":{kind},"content":"{content}","author":{{"id":"{author}","username":"{}","discriminator":"0"}},"attachments":[],"embeds":[],"mentions":[]{extra},"timestamp":"2026-11-24T02:{minute:02}:00.000000+00:00"}}"#,
            if author == FIXTURE_USER { "onugeccen" } else { "tester" },
        )
    };
    let messages = [
        message(1, 0, FIXTURE_USER, "hello custom theme parity", "", 46),
        message(2, 0, FIXTURE_USER, "a second line from the same author", "", 46),
        message(
            3,
            0,
            "903573240566399026",
            &format!("<@{FIXTURE_USER}> check `code` here"),
            &format!(
                r#","mentions":[{{"id":"{FIXTURE_USER}","username":"onugeccen","discriminator":"0"}}],"embeds":[{{"title":"Embed Title","description":"Embed body text","color":5793266}}]"#
            ),
            47,
        ),
        message(
            4,
            19,
            FIXTURE_USER,
            "replying to the fixture",
            &format!(
                r#","message_reference":{{"message_id":"1600000000000000201","channel_id":"{FIXTURE_CHANNEL}","guild_id":"{FIXTURE_GUILD}"}},"referenced_message":{{"id":"1600000000000000201","channel_id":"{FIXTURE_CHANNEL}","guild_id":"{FIXTURE_GUILD}","type":0,"content":"hello custom theme parity","author":{{"id":"{FIXTURE_USER}","username":"onugeccen","discriminator":"0"}}}}"#
            ),
            48,
        ),
    ]
    .join("; ");
    let dump = |view: &str| format!("dump-surfaces {view} {}", surfaces.display());
    let script = [
        SESSION_CHECK.to_owned(),
        "window size 1920 1080".to_owned(),
        "wait 400".to_owned(),
        format!("base-theme {base}"),
        theme_step,
        channel,
        format!("go guild {FIXTURE_GUILD} {FIXTURE_CHANNEL}"),
        "wait 1000".to_owned(),
        messages,
        "wait 600".to_owned(),
        "settle 3000".to_owned(),
        dump("chat"),
        format!("dump-tokens {}", tokens.display()),
        format!("shot {}", frame("chat").display()),
        "hover-probe channel-row".to_owned(),
        "wait 400".to_owned(),
        "settle 1500".to_owned(),
        dump("chat-hover"),
        format!("shot {}", frame("chat-hover").display()),
        "mouse-exit".to_owned(),
        "go home".to_owned(),
        "wait 800".to_owned(),
        "friends online".to_owned(),
        "wait 600".to_owned(),
        "settle 3000".to_owned(),
        dump("friends"),
        format!("shot {}", frame("friends").display()),
        "settings appearance".to_owned(),
        "wait 800".to_owned(),
        "settle 3000".to_owned(),
        dump("appearance"),
        format!("shot {}", frame("appearance").display()),
    ]
    .join("; ");
    if !no_build {
        parity::build(repo)?;
    }
    let last = frame("final");
    parity::render(repo, &route, &frame("chat"), &last, &script)?;
    let log = fs::read_to_string(last.with_extension("log")).ok();
    if let Err(reason) = parity::session_state(log.as_deref()) {
        bail!("no signed-in session (replay): {reason}");
    }
    if !surfaces.exists() {
        bail!("surfaces.json was not written: see {}", last.with_extension("log").display());
    }
    println!("surfaces: {}", surfaces.display());
    println!("tokens:   {}", tokens.display());
    Ok(())
}

fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn surfaces_of(dir: &Path) -> Result<Map<String, Value>> {
    read_json(&dir.join("surfaces.json"))?
        .get("surfaces")
        .and_then(Value::as_object)
        .cloned()
        .with_context(|| format!("{}/surfaces.json has no `surfaces`", dir.display()))
}

/// The window background official paints on three boxes, `body`, `#app-mount` and `.bg_Fd0FEH`, seen as one, as
/// gravecord paints it on one: their fills laid over each other, and the topmost picture no filled box covers.
fn official_window_background(surfaces: &Map<String, Value>, property: &str) -> Option<String> {
    let layers: Vec<&Map<String, Value>> = ["body", "appMount", "appBg"]
        .iter()
        .map(|name| surfaces.get(*name)?.get("style")?.as_object())
        .collect::<Option<_>>()?;
    let fill = |style: &Map<String, Value>| {
        style
            .get("background-color")
            .and_then(Value::as_str)
            .and_then(parse_css_color)
            .unwrap_or([0., 0., 0., 0.])
    };
    let picture = |style: &Map<String, Value>| {
        style
            .get("background-image")
            .and_then(Value::as_str)
            .filter(|image| has_image(image))
            .map(str::to_owned)
    };
    match property {
        "background-color" => {
            let [r, g, b, a] = layers.iter().fold([0., 0., 0., 0.], |under: [f64; 4], style| {
                let over = fill(style);
                let a = over[3] + under[3] * (1. - over[3]);
                if a <= 0. {
                    return [0., 0., 0., 0.];
                }
                let mix = |o: f64, u: f64| (o * over[3] + u * under[3] * (1. - over[3])) / a;
                [mix(over[0], under[0]), mix(over[1], under[1]), mix(over[2], under[2]), a]
            });
            let byte = |c: f64| (c * 255.).round();
            Some(format!("rgba({}, {}, {}, {a})", byte(r), byte(g), byte(b)))
        }
        "background-image" => {
            for style in layers.iter().rev() {
                if let Some(image) = picture(style) {
                    return Some(image);
                }
                if fill(style)[3] >= 0.999 {
                    break;
                }
            }
            Some("none".to_owned())
        }
        _ => None,
    }
}

/// One side's value of a property of a surface. Ours gives the colour showing through an element without a fill of
/// its own when the official element has one (a column painted by its parent here, by itself there).
fn value(surfaces: &Map<String, Value>, name: &str, property: &str, official: Option<&str>) -> Option<String> {
    if name == "appMount"
        && let Some(seen) = official_window_background(surfaces, property)
    {
        return Some(seen);
    }
    let entry = surfaces.get(name)?;
    let own = entry.get("style")?.get(property)?.as_str()?.to_owned();
    if property == "background-color"
        && entry.get("own-fill").and_then(Value::as_bool) == Some(false)
        && official.and_then(parse_css_color).is_some_and(|color| color[3] > 0.01)
    {
        return entry
            .get("effective-background-color")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(Some(own));
    }
    Some(own)
}

/// Whether two values of `property` look the same (colour: OKLab ΔE ≤ 2 and alpha ±0.02, both transparent alike;
/// lengths ±1px, border widths ±0.5px; font: the first family; image: whether there is one).
fn same(property: &str, a: &str, b: &str) -> bool {
    match property {
        "background-color" | "color" | "border-top-color" => {
            match (parse_css_color(a), parse_css_color(b)) {
                (Some(x), Some(y)) => {
                    (x[3] < 0.01 && y[3] < 0.01)
                        || (oklab_delta_e(x, y) <= 2.0 && (x[3] - y[3]).abs() <= 0.02)
                }
                _ => a == b,
            }
        }
        "border-top-left-radius" => (parse_px(a) - parse_px(b)).abs() <= 1.0,
        "border-top-width" => (parse_px(a) - parse_px(b)).abs() <= 0.5,
        "font-family" => first_font_family(a) == first_font_family(b),
        "background-image" => has_image(a) == has_image(b),
        _ => a == b,
    }
}

fn has_image(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !value.eq_ignore_ascii_case("none")
}

/// How a property of a surface compares.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    /// The themed values agree (or, uncalibrated, neither side changed it).
    Ok,
    /// The themed values differ although the clients agree without a theme, or both changed it differently.
    Diff,
    /// Official changes it with the theme, ours does not (uncalibrated).
    Miss,
    /// Ours changes it with the theme, official does not (uncalibrated).
    Extra,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Diff => "diff",
            Status::Miss => "miss",
            Status::Extra => "extra",
        }
    }
}

struct Sides<'a> {
    ours: &'a Map<String, Value>,
    official: &'a Map<String, Value>,
    ours_base: Option<&'a Map<String, Value>>,
    official_base: Option<&'a Map<String, Value>>,
}

/// The status of one property, with the themed values it was judged on.
fn judge(sides: &Sides<'_>, name: &str, property: &str) -> Option<(Status, String, String, bool)> {
    let official = value(sides.official, name, property, None)?;
    let ours = value(sides.ours, name, property, Some(&official))?;
    if property == "border-top-color" {
        // A border colour counts only where both draw a border.
        let width = |surfaces: &Map<String, Value>, of: Option<&str>| {
            value(surfaces, name, "border-top-width", of).map_or(0.0, |w| parse_px(&w))
        };
        if width(sides.official, None) < 0.5 || width(sides.ours, None) < 0.5 {
            return None;
        }
    }
    let themed_same = same(property, &ours, &official);
    let bases = match (sides.ours_base, sides.official_base) {
        (Some(ours_base), Some(official_base)) => {
            let official_base = value(official_base, name, property, None);
            let ours_base = official_base
                .as_deref()
                .and_then(|official| value(ours_base, name, property, Some(official)));
            official_base.zip(ours_base)
        }
        _ => None,
    };
    let (status, calibrated) = match bases {
        None => (if themed_same { Status::Ok } else { Status::Diff }, false),
        Some((official_base, ours_base)) if same(property, &ours_base, &official_base) => {
            (if themed_same { Status::Ok } else { Status::Diff }, true)
        }
        Some((official_base, ours_base)) => {
            let official_changed = !same(property, &official, &official_base);
            let ours_changed = !same(property, &ours, &ours_base);
            let status = match (official_changed, ours_changed) {
                (false, false) => Status::Ok,
                (true, false) => Status::Miss,
                (false, true) => Status::Extra,
                (true, true) if themed_same => Status::Ok,
                (true, true) => Status::Diff,
            };
            (status, false)
        }
    };
    Some((status, ours, official, calibrated))
}

/// Result of comparing a capture of ours against an official one.
pub struct CompareReport {
    pub text: String,
    pub json: Value,
}

/// Compares `ours/surfaces.json` against `official/surfaces.json`, surface by surface, over every official surface.
pub fn compare_theme(
    ours_dir: &Path,
    official_dir: &Path,
    baseline_ours: Option<&Path>,
    baseline_official: Option<&Path>,
) -> Result<CompareReport> {
    let ours = surfaces_of(ours_dir)?;
    let official = surfaces_of(official_dir)?;
    let ours_base = baseline_ours.map(surfaces_of).transpose()?;
    let official_base = baseline_official.map(surfaces_of).transpose()?;
    let sides = Sides {
        ours: &ours,
        official: &official,
        ours_base: ours_base.as_ref(),
        official_base: official_base.as_ref(),
    };
    let mut text = String::new();
    let _ = writeln!(
        text,
        "{:<24} {:>5}  {:<5} {:<5} {:<5} {:<5} {:<5} {:<5} {:<5}  notes",
        "surface", "score", "bg", "img", "color", "rad", "bdr", "bdrc", "font"
    );
    let (mut covered, mut clean, mut mismatches) = (0, 0, 0);
    let mut uncovered = Vec::new();
    let mut per_surface = Map::new();
    for name in official.keys() {
        if !ours.contains_key(name) {
            uncovered.push(name.clone());
            continue;
        }
        covered += 1;
        let mut cells = Vec::new();
        let mut notes = Vec::new();
        let mut properties = Map::new();
        let mut score = 0;
        for property in PROPERTIES {
            if property == "color" && !text_surface(name) {
                cells.push("-");
                continue;
            }
            let Some((status, ours_value, official_value, calibrated)) = judge(&sides, name, property) else {
                cells.push("-");
                continue;
            };
            cells.push(status.label());
            if status != Status::Ok {
                score += 1;
                notes.push(format!(
                    "{property}: ours {} official {}",
                    short(property, &ours_value),
                    short(property, &official_value)
                ));
            }
            properties.insert(
                property.to_owned(),
                json!({
                    "status": status.label(),
                    "ours": ours_value,
                    "official": official_value,
                    "calibrated": calibrated,
                }),
            );
        }
        if score == 0 {
            clean += 1;
        }
        mismatches += score;
        let _ = writeln!(
            text,
            "{:<24} {:>5}  {:<5} {:<5} {:<5} {:<5} {:<5} {:<5} {:<5}  {}",
            name,
            score,
            cells[0],
            cells[1],
            cells[2],
            cells[3],
            cells[4],
            cells[5],
            cells[6],
            notes.join("; ")
        );
        per_surface.insert(name.clone(), json!({ "score": score, "properties": properties }));
    }
    let total = official.len();
    let _ = writeln!(
        text,
        "\nsummary: covered {covered}/{total}, matching {clean}/{covered}, property mismatches {mismatches}"
    );
    let _ = writeln!(text, "not covered ({}): {}", uncovered.len(), uncovered.join(" "));
    let tokens = compare_tokens(ours_dir, official_dir, baseline_ours, baseline_official);
    if let Some((official_changed, both, ours_changed)) = tokens {
        let _ = writeln!(
            text,
            "tokens: official changes {official_changed}, ours changes {ours_changed}, both change {both}"
        );
    }
    Ok(CompareReport {
        text,
        json: json!({
            "total": total,
            "covered": covered,
            "matching": clean,
            "mismatches": mismatches,
            "uncovered": uncovered,
            "tokens": tokens.map(|(official, both, ours)| json!({
                "official_changed": official,
                "both_changed": both,
                "ours_changed": ours,
            })),
            "surfaces": per_surface,
        }),
    })
}

fn short(property: &str, value: &str) -> String {
    match property {
        "background-color" | "color" | "border-top-color" => {
            parse_css_color(value).map_or_else(|| value.to_owned(), format_hex)
        }
        "font-family" => first_font_family(value),
        "background-image" => if has_image(value) { "image" } else { "none" }.to_owned(),
        _ => value.to_owned(),
    }
}

/// Tokens each side changes from its own baseline, by name: official's, ours, and the ones both change.
fn compare_tokens(
    ours_dir: &Path,
    official_dir: &Path,
    baseline_ours: Option<&Path>,
    baseline_official: Option<&Path>,
) -> Option<(usize, usize, usize)> {
    let read = |dir: &Path| -> Option<BTreeMap<String, String>> {
        serde_json::from_str(&fs::read_to_string(dir.join("tokens.json")).ok()?).ok()
    };
    let (ours, official) = (read(ours_dir)?, read(official_dir)?);
    let (ours_base, official_base) = (read(baseline_ours?)?, read(baseline_official?)?);
    let changed = |now: &BTreeMap<String, String>, base: &BTreeMap<String, String>| {
        now.iter()
            .filter(|(name, value)| base.get(*name) != Some(*value))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
    };
    // Only the tokens gravecord's palette has can be changed on our side.
    let official_changed: Vec<String> = changed(&official, &official_base)
        .into_iter()
        .filter(|name| ours.contains_key(name))
        .collect();
    let ours_changed = changed(&ours, &ours_base);
    let both = official_changed.iter().filter(|name| ours_changed.contains(name)).count();
    Some((official_changed.len(), both, ours_changed.len()))
}

/// Lists, per surface, whether the score fell (closer to official) or rose between two `--compare-theme --json` runs.
pub fn compare_runs(before: &Path, after: &Path) -> Result<String> {
    let (before, after) = (read_json(before)?, read_json(after)?);
    let scores = |run: &Value| -> BTreeMap<String, i64> {
        run.get("surfaces")
            .and_then(Value::as_object)
            .map(|surfaces| {
                surfaces
                    .iter()
                    .filter_map(|(name, entry)| Some((name.clone(), entry.get("score")?.as_i64()?)))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (before_scores, after_scores) = (scores(&before), scores(&after));
    let (mut closer, mut worse, mut newly) = (Vec::new(), Vec::new(), Vec::new());
    for (name, &now) in &after_scores {
        match before_scores.get(name) {
            Some(&was) if now < was => closer.push(format!("{name} {was}->{now}")),
            Some(&was) if now > was => worse.push(format!("{name} {was}->{now}")),
            Some(_) => {}
            None => newly.push(format!("{name} {now}")),
        }
    }
    let field = |run: &Value, key: &str| run.get(key).and_then(Value::as_i64).unwrap_or(0);
    let mut text = String::new();
    let _ = writeln!(
        text,
        "matching {} -> {}, mismatches {} -> {}, covered {} -> {}",
        field(&before, "matching"),
        field(&after, "matching"),
        field(&before, "mismatches"),
        field(&after, "mismatches"),
        field(&before, "covered"),
        field(&after, "covered"),
    );
    let _ = writeln!(text, "closer ({}): {}", closer.len(), closer.join(", "));
    let _ = writeln!(text, "worse ({}): {}", worse.len(), worse.join(", "));
    if !newly.is_empty() {
        let _ = writeln!(text, "newly covered ({}): {}", newly.len(), newly.join(", "));
    }
    Ok(text)
}

/// Parses `rgb()`, `rgba()`, `oklab()`, `oklch()`, `color(srgb ...)` and `#hex` into sRGB `[r, g, b, a]` in `0..=1`.
pub fn parse_css_color(raw: &str) -> Option<[f64; 4]> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(inner) = strip_call(s, "rgba").or_else(|| strip_call(s, "rgb")) {
        let parts: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|t| !t.is_empty())
            .collect();
        if parts.len() < 3 {
            return None;
        }
        let channel = |i: usize| -> Option<f64> { Some((parts[i].parse::<f64>().ok()? / 255.0).clamp(0., 1.)) };
        let alpha = parts.get(3).and_then(|v| parse_alpha(v)).unwrap_or(1.0);
        return Some([channel(0)?, channel(1)?, channel(2)?, alpha]);
    }
    if let Some(inner) = strip_call(s, "oklab") {
        let (coords, alpha) = split_slash(inner);
        let p: Vec<&str> = coords.split_whitespace().collect();
        if p.len() < 3 {
            return None;
        }
        let [r, g, b] = oklab_to_srgb(parse_unit_or_pct(p[0])?, p[1].parse().ok()?, p[2].parse().ok()?);
        return Some([r, g, b, alpha]);
    }
    if let Some(inner) = strip_call(s, "oklch") {
        let (coords, alpha) = split_slash(inner);
        let p: Vec<&str> = coords.split_whitespace().collect();
        if p.len() < 3 {
            return None;
        }
        let chroma: f64 = p[1].parse().ok()?;
        let hue = p[2].trim_end_matches("deg").parse::<f64>().ok()?.to_radians();
        let [r, g, b] = oklab_to_srgb(parse_unit_or_pct(p[0])?, chroma * hue.cos(), chroma * hue.sin());
        return Some([r, g, b, alpha]);
    }
    if let Some(inner) = strip_call(s, "color") {
        let (coords, alpha) = split_slash(inner);
        let p: Vec<&str> = coords.split_whitespace().collect();
        if p.len() >= 4 && p[0].eq_ignore_ascii_case("srgb") {
            let channel = |i: usize| -> Option<f64> { Some(p[i].parse::<f64>().ok()?.clamp(0., 1.)) };
            return Some([channel(1)?, channel(2)?, channel(3)?, alpha]);
        }
    }
    None
}

fn strip_call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let rest = s.get(..name.len() + 1)?;
    (rest.eq_ignore_ascii_case(&format!("{name}(")) && s.ends_with(')')).then(|| &s[name.len() + 1..s.len() - 1])
}

fn split_slash(s: &str) -> (&str, f64) {
    match s.split_once('/') {
        Some((left, right)) => (left.trim(), parse_alpha(right.trim()).unwrap_or(1.0)),
        None => (s.trim(), 1.0),
    }
}

fn parse_alpha(s: &str) -> Option<f64> {
    match s.strip_suffix('%') {
        Some(pct) => Some((pct.parse::<f64>().ok()? / 100.0).clamp(0., 1.)),
        None => Some(s.parse::<f64>().ok()?.clamp(0., 1.)),
    }
}

fn parse_unit_or_pct(s: &str) -> Option<f64> {
    match s.strip_suffix('%') {
        Some(pct) => Some(pct.parse::<f64>().ok()? / 100.0),
        None => s.parse().ok(),
    }
}

fn parse_hex(hex: &str) -> Option<[f64; 4]> {
    let byte = |i: usize| Some(f64::from(u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()?) / 255.0);
    match hex.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 1.0]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

fn format_hex([r, g, b, a]: [f64; 4]) -> String {
    let byte = |v: f64| (v.clamp(0., 1.) * 255.).round() as u8;
    if a >= 0.996 {
        format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b), byte(a))
    }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f64) -> f64 {
    let v = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    v.clamp(0.0, 1.0)
}

fn srgb_to_oklab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

fn oklab_to_srgb(l: f64, a: f64, b: f64) -> [f64; 3] {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        linear_to_srgb(4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s),
        linear_to_srgb(-1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s),
        linear_to_srgb(-0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s),
    ]
}

/// OKLab distance scaled by 100 (2 is the audit's threshold).
pub fn oklab_delta_e(c1: [f64; 4], c2: [f64; 4]) -> f64 {
    let a = srgb_to_oklab(c1[0], c1[1], c1[2]);
    let b = srgb_to_oklab(c2[0], c2[1], c2[2]);
    100.0 * ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn parse_px(raw: &str) -> f64 {
    let raw = raw.trim();
    raw.strip_suffix("px").unwrap_or(raw).parse().unwrap_or(0.0)
}

fn first_font_family(raw: &str) -> String {
    raw.split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_css_color_formats() {
        assert_eq!(format_hex(parse_css_color("rgb(22, 24, 29)").unwrap()), "#16181d");
        assert_eq!(format_hex(parse_css_color("rgba(83, 96, 121, 0.2)").unwrap()), "#53607933");
        assert_eq!(format_hex(parse_css_color("color(srgb 1 0 0 / 50%)").unwrap()), "#ff000080");
        let transparent = parse_css_color("oklab(0.678923 0.00325415 -0.0111644 / 0)").unwrap();
        assert_eq!(transparent[3], 0.0);
        let oklch = parse_css_color("oklch(0.75 0.1 215)").unwrap();
        assert!(oklch[2] > oklch[0]);
    }

    #[test]
    fn oklab_of_the_dark_base_matches_its_hex() {
        // `--background-base-lowest` of Dark, as the official capture writes it and as gravecord packs it.
        let official = parse_css_color("oklab(0.183087 0.00112148 -0.00387992)").unwrap();
        let ours = parse_css_color("#121214").unwrap();
        assert!(oklab_delta_e(official, ours) < 2.0);
    }

    #[test]
    fn first_font_family_strips_quotes_and_fallbacks() {
        assert_eq!(first_font_family("figtree, \"gg sans\", sans-serif"), "figtree");
        assert_eq!(first_font_family("\"DM Mono\", monospace"), "dm mono");
    }

    fn surfaces(entries: &[(&str, &str, bool, &str)]) -> Value {
        let mut map = Map::new();
        for (name, background, own, effective) in entries {
            map.insert(
                (*name).to_owned(),
                json!({
                    "own-fill": own,
                    "effective-background-color": effective,
                    "style": {
                        "background-color": background,
                        "background-image": "none",
                        "color": "rgb(255, 255, 255)",
                        "border-top-left-radius": "0px",
                        "border-top-width": "0px",
                        "border-top-color": "rgb(0, 0, 0)",
                        "font-family": "\"gg sans\", sans-serif",
                    }
                }),
            );
        }
        json!({ "surfaces": map })
    }

    #[test]
    fn the_official_window_background_is_its_three_boxes_seen_as_one() {
        let boxes = |body: (&str, &str), app_mount: (&str, &str), bg: (&str, &str)| {
            let mut map = Map::new();
            for (name, (fill, image)) in [("body", body), ("appMount", app_mount), ("appBg", bg)] {
                map.insert(
                    name.to_owned(),
                    json!({ "style": { "background-color": fill, "background-image": image } }),
                );
            }
            map
        };
        let clear = "rgba(0, 0, 0, 0)";
        // Midnight: only `.bg_Fd0FEH` is filled.
        let midnight = boxes((clear, "none"), (clear, "none"), ("rgb(28, 31, 38)", "none"));
        let fill = value(&midnight, "appMount", "background-color", None).unwrap();
        assert_eq!(format_hex(parse_css_color(&fill).unwrap()), "#1c1f26");
        // Dark Matter: its `body` picture stays under the filled `.bg_Fd0FEH`.
        let dark_matter = boxes((clear, "url(\"a.png\")"), (clear, "none"), ("rgb(18, 18, 20)", "none"));
        assert_eq!(value(&dark_matter, "appMount", "background-image", None).as_deref(), Some("none"));
        // Translucence: on `#app-mount`, under a clear `.bg_Fd0FEH`.
        let translucence = boxes((clear, "none"), (clear, "url(\"a.png\")"), (clear, "none"));
        assert_eq!(
            value(&translucence, "appMount", "background-image", None).as_deref(),
            Some("url(\"a.png\")")
        );
        // Ours has one box and is read as it is.
        let ours = surfaces(&[("appMount", "rgb(18, 18, 20)", true, "rgb(18, 18, 20)")]);
        let ours = ours["surfaces"].as_object().unwrap();
        assert_eq!(value(ours, "appMount", "background-color", None).as_deref(), Some("rgb(18, 18, 20)"));
    }

    #[test]
    fn compare_judges_by_change_where_the_clients_differ_without_a_theme() {
        let dir = std::env::temp_dir().join(format!("gravecord-theme-parity-{}", std::process::id()));
        let write = |name: &str, value: Value| {
            let path = dir.join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("surfaces.json"), value.to_string()).unwrap();
            path
        };
        // `serverList` agrees without a theme; `chat` has no fill of its own here and shows the frame through;
        // `page` differs without a theme (uncalibrated) and only official changes it.
        let official_base = write(
            "official-base",
            surfaces(&[
                ("serverList", "rgb(18, 18, 20)", true, ""),
                ("chat", "rgb(18, 18, 20)", true, ""),
                ("page", "rgb(1, 2, 3)", true, ""),
                ("tooltip", "rgb(0, 0, 0)", true, ""),
            ]),
        );
        let official = write(
            "official",
            surfaces(&[
                ("serverList", "rgb(200, 0, 0)", true, ""),
                ("chat", "rgb(0, 0, 200)", true, ""),
                ("page", "rgb(0, 200, 0)", true, ""),
                ("tooltip", "rgb(0, 0, 0)", true, ""),
            ]),
        );
        let ours_base = write(
            "ours-base",
            surfaces(&[
                ("serverList", "rgb(18, 18, 20)", true, "rgb(18, 18, 20)"),
                ("chat", "rgba(0, 0, 0, 0)", false, "rgb(18, 18, 20)"),
                ("page", "rgb(50, 50, 50)", true, "rgb(50, 50, 50)"),
            ]),
        );
        let ours = write(
            "ours",
            surfaces(&[
                ("serverList", "rgb(18, 18, 20)", true, "rgb(18, 18, 20)"),
                ("chat", "rgba(0, 0, 0, 0)", false, "rgb(0, 0, 200)"),
                ("page", "rgb(50, 50, 50)", true, "rgb(50, 50, 50)"),
            ]),
        );
        let report = compare_theme(&ours, &official, Some(&ours_base), Some(&official_base)).unwrap();
        let status = |name: &str| {
            report.json["surfaces"][name]["properties"]["background-color"]["status"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(status("serverList"), "diff");
        assert_eq!(status("chat"), "ok");
        assert_eq!(status("page"), "miss");
        assert_eq!(report.json["covered"], 3);
        assert_eq!(report.json["uncovered"], json!(["tooltip"]));
        let _ = fs::remove_dir_all(&dir);
    }
}
