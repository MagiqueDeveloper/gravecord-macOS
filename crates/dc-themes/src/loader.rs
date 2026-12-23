//! What a theme makes of the loading screen (module 805955, stylesheet 868544): the clip `.spinner_oDjP9R` hidden, and
//! text of the theme's own in its place, written by `.content_oDjP9R::before { content: "..." }` and painted plain or
//! through a moving gradient (`background-clip: text`).

use crate::color::{parse_color, split_top_level, split_ws_top_level};
use crate::layout::{Panel, eval_length, parse_css_string, parse_font_weight};
use crate::parser::{GradientSpec, parse_linear_gradient};
use cssparser::{Parser, Token};
use std::collections::HashMap;

/// The most text a theme's loader may hold.
const MAX_CHARS: usize = 4096;
const MAX_LINES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeLoader {
    pub art: Option<LoaderArt>,
    pub spinner_hidden: bool,
    /// The space between the art, the clip and the tip (`gap` of a flex `.content_oDjP9R`).
    pub gap: f32,
    /// Whether the tip keeps its own place: official draws it 20px higher (`.text_oDjP9R { position: relative }`).
    pub tip_in_place: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoaderArt {
    pub lines: Vec<String>,
    pub font: LoaderFont,
    pub font_size: f32,
    pub font_weight: Option<u16>,
    /// The height of a line, in pixels.
    pub line_height: f32,
    pub color: Option<u32>,
    pub shine: Option<LoaderShine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoaderFont {
    /// The font of the page.
    Inherit,
    /// The generic `monospace`.
    Monospace,
    Family(String),
}

/// A gradient seen through the letters.
#[derive(Clone, Debug, PartialEq)]
pub struct LoaderShine {
    pub gradient: GradientSpec,
    /// The gradient's size as a share of the text's box; it repeats past its edges.
    pub size: [f32; 2],
    /// The horizontal `background-position` at rest.
    pub position: f32,
    pub motion: Option<ShineMotion>,
}

/// An endless animation of the gradient's horizontal position.
#[derive(Clone, Debug, PartialEq)]
pub struct ShineMotion {
    pub seconds: f32,
    pub direction: Direction,
    /// The position at each share of a round, in order, from 0 to 1.
    pub steps: Vec<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl ShineMotion {
    fn position(&self, seconds: f32) -> f32 {
        let rounds = seconds.max(0.) / self.seconds;
        let odd = rounds.floor() as u64 % 2 == 1;
        let through = match self.direction {
            Direction::Normal => rounds.fract(),
            Direction::Reverse => 1. - rounds.fract(),
            Direction::Alternate if odd => 1. - rounds.fract(),
            Direction::Alternate => rounds.fract(),
            Direction::AlternateReverse if odd => rounds.fract(),
            Direction::AlternateReverse => 1. - rounds.fract(),
        };
        let after = self.steps.partition_point(|(at, _)| *at <= through);
        match (after.checked_sub(1).and_then(|i| self.steps.get(i)), self.steps.get(after)) {
            (Some(&(from, a)), Some(&(to, b))) => a + (b - a) * (through - from) / (to - from),
            (Some(&(_, position)), None) | (None, Some(&(_, position))) => position,
            (None, None) => 0.,
        }
    }
}

impl LoaderShine {
    /// The colour `at` pixels into a text box of `area`, `seconds` into the animation.
    pub fn color_at(&self, at: [f32; 2], area: [f32; 2], seconds: f32) -> u32 {
        let position = self.motion.as_ref().map_or(self.position, |motion| motion.position(seconds));
        let image = [(area[0] * self.size[0]).max(1.), (area[1] * self.size[1]).max(1.)];
        let x = (at[0] - (area[0] - image[0]) * position).rem_euclid(image[0]);
        let y = at[1].rem_euclid(image[1]);
        // CSS Images 3: the gradient's line runs through the image's centre, as long as its corners need.
        let (sin, cos) = self.gradient.angle_deg.to_radians().sin_cos();
        let length = (image[0] * sin).abs() + (image[1] * cos).abs();
        let along = (x - image[0] / 2.) * sin - (y - image[1] / 2.) * cos;
        color_along(&self.gradient.stops, 0.5 + along / length.max(1.))
    }
}

/// The colour a share of the way along gradient stops, mixed with premultiplied alpha as browsers do.
fn color_along(stops: &[(u32, f32)], share: f32) -> u32 {
    let after = stops.partition_point(|(_, at)| *at <= share);
    let (Some(&(from, a)), Some(&(to, b))) =
        (after.checked_sub(1).and_then(|i| stops.get(i)), stops.get(after))
    else {
        return if after == 0 { stops.first() } else { stops.last() }.map_or(0, |(color, _)| *color);
    };
    let mix = (share - a) / (b - a);
    let [from, to] = [from, to].map(|color| color.to_be_bytes().map(f32::from));
    let alpha = from[3] + (to[3] - from[3]) * mix;
    if alpha <= 0. {
        return 0;
    }
    let mut out = [0u8; 4];
    for i in 0..3 {
        let premultiplied = from[i] * from[3] + (to[i] * to[3] - from[i] * from[3]) * mix;
        out[i] = (premultiplied / alpha).round() as u8;
    }
    out[3] = alpha.round() as u8;
    u32::from_be_bytes(out)
}

/// The horizontal `background-position` of each step in the block of a `@keyframes`, sorted. `declarations` reads a
/// rule's block.
pub(crate) fn parse_keyframes(
    parser: &mut Parser<'_, '_>,
    declarations: fn(&mut Parser<'_, '_>) -> Vec<(String, String, bool)>,
) -> Vec<(f32, f32)> {
    let mut steps = Vec::new();
    loop {
        let start = parser.position();
        let selectors = loop {
            let end = parser.position();
            match parser.next().cloned() {
                Ok(Token::CurlyBracketBlock) => break parser.slice(start..end).to_owned(),
                Ok(_) => {}
                Err(_) => {
                    steps.sort_by(|a: &(f32, f32), b| a.0.total_cmp(&b.0));
                    return steps;
                }
            }
        };
        let mut position = None;
        let _ = parser.parse_nested_block(|nested| {
            for (name, value, _) in declarations(nested) {
                if matches!(name.as_str(), "background-position" | "background-position-x") {
                    position = horizontal_position(&value);
                }
            }
            Ok::<_, cssparser::ParseError<'_, ()>>(())
        });
        let Some(position) = position else {
            continue;
        };
        for selector in selectors.split(',') {
            let at = match selector.trim().to_ascii_lowercase().as_str() {
                "from" => Some(0.),
                "to" => Some(1.),
                share => percentage(share),
            };
            steps.extend(at.filter(|at| (0. ..=1.).contains(at)).map(|at| (at, position)));
        }
    }
}

fn percentage(value: &str) -> Option<f32> {
    let number: f32 = value.trim().strip_suffix('%')?.trim().parse().ok()?;
    number.is_finite().then_some(number / 100.)
}

/// The horizontal part of the first layer of a `background-position`, as a share of the free space.
fn horizontal_position(value: &str) -> Option<f32> {
    let layer = split_top_level(value, ',').first().copied()?;
    match split_ws_top_level(layer).first()?.to_ascii_lowercase().as_str() {
        "left" | "0" => Some(0.),
        "center" => Some(0.5),
        "right" => Some(1.),
        share => percentage(share),
    }
}

/// `background-size`: percentages of the box, `auto` (a gradient has no size of its own) the whole of it.
fn image_size(value: &str) -> Option<[f32; 2]> {
    let layer = split_top_level(value, ',').first().copied()?;
    let mut sides = split_ws_top_level(layer).into_iter().map(|side| {
        if side.eq_ignore_ascii_case("auto") { Some(1.) } else { percentage(side).filter(|share| *share > 0.) }
    });
    let width = sides.next()??;
    Some([width, sides.next().unwrap_or(Some(1.))?])
}

fn motion(animation: &str, keyframes: &HashMap<String, Vec<(f32, f32)>>, rest: f32) -> Option<ShineMotion> {
    let layer = split_top_level(animation, ',').first().copied()?;
    let words = split_ws_top_level(layer);
    let has = |word: &str| words.iter().any(|w| w.eq_ignore_ascii_case(word));
    if !has("infinite") {
        return None;
    }
    let seconds = words.iter().find_map(|word| {
        let word = word.to_ascii_lowercase();
        match word.strip_suffix("ms") {
            Some(ms) => ms.parse::<f32>().ok().map(|ms| ms / 1000.),
            None => word.strip_suffix('s')?.parse::<f32>().ok(),
        }
    })?;
    if !seconds.is_finite() || seconds < 0.05 {
        return None;
    }
    let mut steps = words.iter().find_map(|word| keyframes.get(*word))?.clone();
    if steps.first()?.0 > 0. {
        steps.insert(0, (0., rest));
    }
    if steps.last()?.0 < 1. {
        steps.push((1., rest));
    }
    let direction = if has("reverse") {
        Direction::Reverse
    } else if has("alternate") {
        Direction::Alternate
    } else if has("alternate-reverse") {
        Direction::AlternateReverse
    } else {
        Direction::Normal
    };
    Some(ShineMotion { seconds, direction, steps })
}

fn loader_font(list: Option<&str>) -> LoaderFont {
    let Some(first) = list.and_then(|list| split_top_level(list, ',').first().copied()) else {
        return LoaderFont::Inherit;
    };
    let family = first.trim().trim_matches(['"', '\'']).trim();
    match family.to_ascii_lowercase().as_str() {
        "monospace" | "ui-monospace" => LoaderFont::Monospace,
        "" | "inherit" | "initial" | "unset" => LoaderFont::Inherit,
        _ => LoaderFont::Family(family.to_owned()),
    }
}

pub(crate) fn derive_loader(
    props: &HashMap<(Panel, String), String>,
    keyframes: &HashMap<String, Vec<(f32, f32)>>,
) -> Option<ThemeLoader> {
    let get = |panel: Panel, prop: &str| props.get(&(panel, prop.to_owned())).map(|value| value.trim());
    let is = |panel: Panel, prop: &str, want: &str| {
        get(panel, prop).is_some_and(|value| value.eq_ignore_ascii_case(want))
    };
    let art_prop = |prop: &str| get(Panel::LoaderArt, prop);
    let art = art_prop("content")
        .filter(|_| !is(Panel::LoaderArt, "display", "none"))
        .and_then(parse_css_string)
        .and_then(|text| {
            let lines: Vec<String> = match art_prop("white-space") {
                Some(value) if value.starts_with("pre") || value == "break-spaces" => {
                    text.split('\n').map(str::to_owned).collect()
                }
                _ => vec![text.split_whitespace().collect::<Vec<_>>().join(" ")],
            };
            let blank = lines.iter().all(|line| line.trim().is_empty());
            if blank || lines.len() > MAX_LINES || text.chars().count() > MAX_CHARS {
                return None;
            }
            let font_size = art_prop("font-size").and_then(eval_length).unwrap_or(16.).clamp(1., 200.);
            // The body's line height is 1.
            let line_height = art_prop("line-height").map_or(font_size, |value| {
                match value.parse::<f32>() {
                    Ok(times) => times * font_size,
                    Err(_) => percentage(value)
                        .map(|share| share * font_size)
                        .or_else(|| eval_length(value))
                        .unwrap_or(font_size * 1.2),
                }
            });
            let color = art_prop("color").and_then(parse_color);
            let fill = art_prop("-webkit-text-fill-color").and_then(parse_color).or(color);
            let through_text = ["background-clip", "-webkit-background-clip"]
                .iter()
                .any(|prop| is(Panel::LoaderArt, prop, "text"));
            let shine = art_prop("background-image")
                .filter(|_| through_text && fill.is_some_and(|fill| fill & 0xff == 0))
                .and_then(parse_linear_gradient)
                .map(|gradient| {
                    let position = art_prop("background-position").and_then(horizontal_position).unwrap_or(0.);
                    LoaderShine {
                        gradient,
                        size: art_prop("background-size").and_then(image_size).unwrap_or([1., 1.]),
                        position,
                        motion: art_prop("animation").and_then(|value| motion(value, keyframes, position)),
                    }
                });
            Some(LoaderArt {
                lines,
                font: loader_font(art_prop("font-family")),
                font_size,
                font_weight: art_prop("font-weight").and_then(parse_font_weight),
                line_height: line_height.clamp(1., 400.),
                color: fill.filter(|_| shine.is_none()),
                shine,
            })
        });
    // A picture in place of the text is not drawn, and without it the clip stays: the screen would be empty.
    let picture = art_prop("content").is_some_and(|value| value.to_ascii_lowercase().contains("url("));
    let spinner_hidden = is(Panel::LoaderSpinner, "display", "none") && (art.is_some() || !picture);
    if art.is_none() && !spinner_hidden {
        return None;
    }
    let flex = is(Panel::LoaderContent, "display", "flex");
    Some(ThemeLoader {
        art,
        spinner_hidden,
        gap: get(Panel::LoaderContent, "gap")
            .filter(|_| flex)
            .and_then(|value| split_ws_top_level(value).first().copied().and_then(eval_length))
            .unwrap_or(0.)
            .clamp(0., 200.),
        tip_in_place: is(Panel::LoaderText, "position", "static"),
    })
}

#[cfg(test)]
mod tests {
    use super::{Direction, LoaderFont};
    use crate::parser::{LetterSpacing, compile_stylesheets};
    use dc_tokens::Theme;

    const LOADER: &str = r#"
@property --drawn-loader { syntax: 'off | on'; inherits: false; initial-value: on; }
body { --from: #ff0000; }
@container body style(--drawn-loader: on) {
    .content_oDjP9R { display: flex; flex-direction: column; gap: 20px; }
    .content_oDjP9R > .spinner_oDjP9R { display: none; }
    .content_oDjP9R::before {
        display: block;
        content: ' /\\ __\A/__\\/ ';
        font-size: 10px;
        font-family: monospace;
        white-space: pre;
        line-height: 1.2;
        background: linear-gradient(to right, var(--from) 0%, #0000ff 50%, var(--from) 100%);
        -webkit-background-clip: text;
        -webkit-text-fill-color: transparent;
        background-size: 200% auto;
        animation: sweep 2s linear infinite reverse;
    }
    .text_oDjP9R { position: static; }
    @keyframes sweep { 0% { background-position: 0% 50%; } to { background-position: 100% 50%; } }
}
"#;

    #[test]
    fn a_theme_draws_its_own_loader_from_the_content_of_a_pseudo_element() {
        let loader = compile_stylesheets(&[LOADER], Theme::Darker).loader.expect("a loader");
        assert!(loader.spinner_hidden && loader.tip_in_place);
        assert_eq!(loader.gap, 20.);
        let art = loader.art.expect("its text");
        // The leading and trailing spaces hold the drawing together, and the space after `\A` belongs to the escape.
        assert_eq!(art.lines, [" /\\ __", "/__\\/ "]);
        assert_eq!((art.font, art.font_size, art.line_height), (LoaderFont::Monospace, 10., 12.));
        let shine = art.shine.expect("its gradient");
        assert_eq!(shine.size, [2., 1.]);
        let motion = shine.motion.as_ref().expect("its animation");
        assert_eq!((motion.seconds, motion.direction), (2., Direction::Reverse));
        // Reversed, the first frame is the last step: position 100%, the right half of an image twice as wide.
        let area = [100., 24.];
        assert_eq!(shine.color_at([0., 0.], area, 0.), 0x0000_ffff);
        assert_eq!(shine.color_at([99.99, 0.], area, 0.) >> 24, 0xff);
        // At the end of the round the left half shows.
        assert_eq!(shine.color_at([0., 0.], area, 1.9999) >> 24, 0xff);
    }

    #[test]
    fn a_loader_that_is_off_or_a_picture_keeps_the_clip() {
        let off = LOADER.replace("initial-value: on", "initial-value: off");
        assert_eq!(compile_stylesheets(&[&off], Theme::Darker).loader, None);
        let picture = ".spinner_oDjP9R { display: none } .content_oDjP9R::before { content: url('https://example.com/a.gif') }";
        assert_eq!(compile_stylesheets(&[picture], Theme::Darker).loader, None);
        assert_eq!(compile_stylesheets(&[":root { --x: 1px }"], Theme::Darker).loader, None);
    }

    #[test]
    fn letter_spacing_comes_from_the_body_in_any_unit() {
        let spacing = |value: &str| {
            let css = format!("body {{ --tight: -0.05ch; letter-spacing: {value}; }} .name_TNyK-N {{ letter-spacing: 9px }}");
            compile_stylesheets(&[&css], Theme::Darker).ui_letter_spacing
        };
        assert_eq!(spacing("-0.05ch"), Some(LetterSpacing::Ch(-0.05)));
        assert_eq!(spacing("var(--tight)"), Some(LetterSpacing::Ch(-0.05)));
        assert_eq!(spacing("0.5px"), Some(LetterSpacing::Px(0.5)));
        assert_eq!(spacing("-.05em"), Some(LetterSpacing::Px(-0.8)));
        assert_eq!(spacing("normal"), None);
        assert_eq!(spacing("0"), None);
    }
}
