//! The colours of an `ansi` code block: the `ansi-sequence-parser` of module 626551 and the styles module 768947 (`OT`)
//! makes of what it reads. Every control sequence is left out of the shown text; the colours, `bold`, `italic`,
//! `underline` and `strikethrough` are drawn, `dim`, `reverse` and `hidden` have no style there.

use std::borrow::Cow;
use std::ops::Range;

/// `W$` of module 626551 as the custom properties of `.ansi_DAuiQC` (stylesheet 490743).
const NAMES: [&str; 16] = [
    "--ansi-black",
    "--ansi-red",
    "--ansi-green",
    "--ansi-yellow",
    "--ansi-blue",
    "--ansi-magenta",
    "--ansi-cyan",
    "--ansi-white",
    "--ansi-bright-black",
    "--ansi-bright-red",
    "--ansi-bright-green",
    "--ansi-bright-yellow",
    "--ansi-bright-blue",
    "--ansi-bright-magenta",
    "--ansi-bright-cyan",
    "--ansi-bright-white",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// A colour of the theme, by the name of its token.
    Token(&'static str),
    /// `0xrrggbb`.
    Rgb(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// A run of shown text: its bytes in the source and how it is drawn.
pub type Run = (Range<usize>, Style);

/// `/\x1B\[([0-?]*)([ -/]*)([@-~])/g` from `from` on: where the next sequence is, and the parameters of one that sets
/// styles (`m` without intermediate characters or a private marker).
fn next_sequence(code: &str, mut from: usize) -> Option<(Range<usize>, &str)> {
    let bytes = code.as_bytes();
    while let Some(found) = code[from..].find("\x1b[") {
        let start = from + found;
        let parameters = start + 2;
        let run = |at: usize, set: std::ops::RangeInclusive<u8>| {
            at + bytes[at..].iter().take_while(|b| set.contains(b)).count()
        };
        let intermediate = run(parameters, b'0'..=b'?');
        let last = run(intermediate, b' '..=b'/');
        if bytes.get(last).is_some_and(|b| (b'@'..=b'~').contains(b)) {
            let list = &code[parameters..intermediate];
            let styles = bytes[last] == b'm'
                && last == intermediate
                && !list.starts_with(['<', '=', '>', '?']);
            return Some((start..last + 1, if styles { list } else { "" }));
        }
        from = parameters;
    }
    None
}

/// `Number.parseInt` of a parameter: its leading digits.
fn number(text: &str) -> Option<u32> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| text[..digits].parse().unwrap_or(u32::MAX))
}

/// Colour `index` of the table with 256 colours; one past its end is no colour.
fn table(index: u32) -> Option<Color> {
    let step = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
    Some(match index {
        0..=15 => Color::Token(NAMES[index as usize]),
        16..=231 => {
            let n = index - 16;
            Color::Rgb(step(n / 36) << 16 | step(n / 6 % 6) << 8 | step(n % 6))
        }
        232..=255 => Color::Rgb((8 + (index - 232) * 10) * 0x01_01_01),
        _ => return None,
    })
}

/// The colour after a `38` or `48`: `2;r;g;b` or `5;n`. The outer option is whether the parameters name a colour, the
/// inner one whether the table has it.
fn extended<'a>(rest: &mut impl Iterator<Item = &'a str>) -> Option<Option<Color>> {
    match rest.next()? {
        "2" => {
            let mut channel = || rest.next().map(number);
            let channels = [channel()?, channel()?, channel()?];
            let [Some(r), Some(g), Some(b)] = channels.map(|c| c.map(|c| c.min(255))) else {
                return None;
            };
            Some(Some(Color::Rgb(r << 16 | g << 8 | b)))
        }
        "5" => {
            let index = rest.next().filter(|index| !index.is_empty())?;
            Some(index.parse().ok().and_then(table))
        }
        _ => None,
    }
}

impl Style {
    /// One sequence. As in the original, all its resets come before anything it sets: `31;0` ends up red.
    fn apply(&mut self, parameters: &str) {
        let mut set: Vec<(u32, Option<Color>)> = Vec::new();
        let mut rest = parameters.split(';');
        while let Some(parameter) = rest.next() {
            let Some(code) = number(parameter) else {
                continue;
            };
            match code {
                0 => *self = Self::default(),
                1 | 3 | 4 | 9 => set.push((code, None)),
                21 | 22 => self.bold = false,
                23 => self.italic = false,
                24 => self.underline = false,
                29 => self.strike = false,
                30..=37 => set.push((38, table(code - 30))),
                40..=47 => set.push((48, table(code - 40))),
                90..=97 => set.push((38, table(code - 90 + 8))),
                100..=107 => set.push((48, table(code - 100 + 8))),
                38 | 48 => {
                    if let Some(color) = extended(&mut rest) {
                        set.push((code, color));
                    }
                }
                39 => self.foreground = None,
                49 => self.background = None,
                _ => {}
            }
        }
        for (code, color) in set {
            match code {
                1 => self.bold = true,
                3 => self.italic = true,
                4 => self.underline = true,
                9 => self.strike = true,
                38 => self.foreground = color,
                _ => self.background = color,
            }
        }
    }
}

/// `$M` of module 626551: the shown text of `code` in runs. The style goes on over line breaks until it is changed.
/// A line break that only sequences follow ends the last line and is left out: it starts no line of its own.
pub fn runs(code: &str) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut style = Style::default();
    let mut at = 0;
    loop {
        let sequence = next_sequence(code, at);
        let end = sequence
            .as_ref()
            .map_or(code.len(), |(range, _)| range.start);
        if end > at {
            runs.push((at..end, style));
        }
        let Some((range, parameters)) = sequence else {
            if let Some((last, _)) = runs
                .last_mut()
                .filter(|(last, _)| code[last.clone()].ends_with('\n'))
            {
                last.end -= 1;
                if last.start == last.end {
                    runs.pop();
                }
            }
            return runs;
        };
        style.apply(parameters);
        at = range.end;
    }
}

/// The text of an `ansi` block as it is shown, selected and copied from a selection.
pub fn shown(code: &str) -> Cow<'_, str> {
    if !code.contains("\x1b[") {
        return Cow::Borrowed(code);
    }
    runs(code)
        .into_iter()
        .map(|(range, _)| &code[range])
        .collect::<String>()
        .into()
}

/// `Q0` of module 143145, `/\x1B\[(\d+(?:[:;]\d+)*)m/g`: the sequences a reply preview leaves out of an `ansi` block it
/// draws as inline code. Narrower than [`shown`].
pub fn strip(code: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut kept = 0;
    for (start, _) in code.match_indices("\x1b[") {
        let list = &code[start + 2..];
        let Some(end) = list.find(|c: char| !c.is_ascii_digit() && c != ';' && c != ':') else {
            break;
        };
        let numbers = list[..end].split([';', ':']).all(|part| !part.is_empty());
        if numbers && list[end..].starts_with('m') {
            out.push_str(&code[kept..start]);
            kept = start + 2 + end + 1;
        }
    }
    if kept == 0 {
        return Cow::Borrowed(code);
    }
    out.push_str(&code[kept..]);
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(name: &'static str) -> Option<Color> {
        Some(Color::Token(name))
    }

    fn texts(code: &str) -> Vec<(&str, Style)> {
        runs(code)
            .into_iter()
            .map(|(range, style)| (&code[range], style))
            .collect()
    }

    #[test]
    fn colors_bold_and_underline_add_up_until_the_reset() {
        let code = "a \x1b[1;30;4mgray\x1b[0m b\x1b[31m red \x1b[44mon blue\x1b[0m";
        let gray = Style {
            foreground: token("--ansi-black"),
            bold: true,
            underline: true,
            ..Style::default()
        };
        let red = Style {
            foreground: token("--ansi-red"),
            ..Style::default()
        };
        let on_blue = Style {
            background: token("--ansi-blue"),
            ..red
        };
        assert_eq!(
            texts(code),
            [
                ("a ", Style::default()),
                ("gray", gray),
                (" b", Style::default()),
                (" red ", red),
                ("on blue", on_blue),
            ]
        );
        assert_eq!(shown(code), "a gray b red on blue");
    }

    #[test]
    fn every_foreground_and_background_has_its_token() {
        for (n, name) in NAMES.iter().enumerate() {
            let (fg, bg) = if n < 8 {
                (30 + n, 40 + n)
            } else {
                (82 + n, 92 + n)
            };
            let style = texts(&format!("\x1b[{fg};{bg}mx"))[0].1;
            assert_eq!(style.foreground, token(name));
            assert_eq!(style.background, token(name));
        }
        for theme in [
            dc_tokens::Theme::Dark,
            dc_tokens::Theme::Light,
            dc_tokens::Theme::Darker,
            dc_tokens::Theme::Midnight,
        ] {
            assert!(NAMES.iter().all(|name| theme.has(name)), "{theme:?}");
        }
    }

    #[test]
    fn a_style_goes_on_over_line_breaks() {
        let code = "\x1b[32mone\ntwo\x1b[39m\nthree";
        let runs = texts(code);
        assert_eq!(runs[0].0, "one\ntwo");
        assert_eq!(runs[0].1.foreground, token("--ansi-green"));
        assert_eq!(runs[1], ("\nthree", Style::default()));
    }

    #[test]
    fn a_reset_on_a_line_of_its_own_adds_no_line() {
        assert_eq!(shown("\x1b[31mred\n\x1b[0m"), "red");
        assert_eq!(shown("\x1b[31mred\x1b[0m\n\x1b[0m"), "red");
        assert_eq!(shown("\x1b[31mred\n\n\x1b[0m"), "red\n");
    }

    #[test]
    fn a_sequence_split_by_a_line_break_is_text() {
        assert_eq!(
            texts("\x1b[31\n;1mx"),
            [("\x1b[31\n;1mx", Style::default())]
        );
        assert_eq!(texts("x\x1b["), [("x\x1b[", Style::default())]);
        assert_eq!(texts("[31mx"), [("[31mx", Style::default())]);
    }

    #[test]
    fn unknown_codes_are_left_out_and_change_nothing() {
        // `5` and `6` have no decoration, `2`, `7` and `8` no style; `2J` and `?25l` are other sequences.
        let code = "\x1b[31ma\x1b[5;6;7;8;2;99mb\x1b[2Jc\x1b[?25ld";
        let red = texts(code)[0].1;
        assert!(texts(code).iter().all(|(_, style)| *style == red));
        assert_eq!(shown(code), "abcd");
        // An empty list is no reset, as in the original.
        assert_eq!(texts("\x1b[31ma\x1b[mb")[1].1, red);
    }

    #[test]
    fn resets_of_a_sequence_come_before_what_it_sets() {
        assert_eq!(texts("\x1b[31;0mx")[0].1.foreground, token("--ansi-red"));
        let off = texts("\x1b[1;3;4;9mx\x1b[22;23;24;29my");
        assert!(off[0].1.bold && off[0].1.italic && off[0].1.underline && off[0].1.strike);
        assert_eq!(off[1].1, Style::default());
    }

    #[test]
    fn the_table_and_rgb_colors() {
        let color = |code: &str| texts(&format!("\x1b[{code}mx"))[0].1.foreground;
        assert_eq!(color("38;5;1"), token("--ansi-red"));
        assert_eq!(color("38;5;196"), Some(Color::Rgb(0xff0000)));
        assert_eq!(color("38;5;67"), Some(Color::Rgb(0x5f87af)));
        assert_eq!(color("38;5;255"), Some(Color::Rgb(0xeeeeee)));
        assert_eq!(color("38;5;256"), None);
        assert_eq!(color("38;2;1;2;300"), Some(Color::Rgb(0x0102ff)));
        assert_eq!(color("38;2;1;2"), None);
        assert_eq!(color("38;7;32"), token("--ansi-green"));
    }

    #[test]
    fn a_reply_leaves_out_the_plain_color_codes() {
        assert_eq!(strip("\x1b[1;30;4mx\x1b[0m y"), "x y");
        assert_eq!(strip("a\x1b[38:5:1mb"), "ab");
        assert_eq!(
            strip("\x1b[mx\x1b[1;mx\x1b[2J\x1b["),
            "\x1b[mx\x1b[1;mx\x1b[2J\x1b["
        );
    }
}
