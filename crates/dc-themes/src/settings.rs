//! Theme settings: the `@property` rules with a `name` that BetterDiscord's theme settings turn into controls
//! (`modules/themes/scanner.ts`, `settings.ts` and `panel.ts` on its development branch), and the variables a theme
//! documents on `:root`, `html` or `body` for users to edit by hand.
//!
//! A user's values go in a stylesheet compiled after the theme ([`override_css`]): a setting's on `:root`, as
//! BetterDiscord's `bd-theme-settings` tag does, and a variable's on each selector the theme sets it on, so it wins
//! there by coming later.

use std::collections::{HashMap, HashSet};

use crate::MAX_NESTING;

/// A rule that encloses a scanned item.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ScanContext {
    AtRule { name: String },
    Style { selector: String },
}

/// A rule the scanner entered, and the one around it. The frames form one stack that blocks push onto and pop off,
/// and each scanned item points at the frame it sits in, so no level copies the rules around it.
struct ScanFrame {
    parent: Option<usize>,
    context: ScanContext,
}

struct ScannedPropertyRule {
    property: String,
    /// Descriptor names in lower case and their raw values without comments. A repeated descriptor keeps its last
    /// value.
    descriptors: Vec<(String, String)>,
    line: usize,
    frame: Option<usize>,
}

impl ScannedPropertyRule {
    fn descriptor(&self, name: &str) -> Option<&str> {
        self.descriptors.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

struct ScannedDeclaration {
    property: String,
    /// The raw value without comments and `!important`.
    value: String,
    important: bool,
    line: usize,
    frame: Option<usize>,
    /// The byte where the declaration starts and the byte after its value.
    start: usize,
    end: usize,
}

/// Reads a theme's source one byte at a time and finds every `@property` rule and every custom property
/// declaration with the rules around them. Strings, comments, `url()`, parentheses and brackets are tracked, so a
/// `;` or `}` inside one never ends a rule early (`scanner.ts`).
struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    line_starts: Vec<usize>,
    frames: Vec<ScanFrame>,
    properties: Vec<ScannedPropertyRule>,
    declarations: Vec<ScannedDeclaration>,
}

fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

impl<'a> Scanner<'a> {
    fn new(source: &'a str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = vec![0];
        line_starts.extend(bytes.iter().enumerate().filter(|(_, byte)| **byte == b'\n').map(|(index, _)| index + 1));
        Self {
            source,
            bytes,
            line_starts,
            frames: Vec::new(),
            properties: Vec::new(),
            declarations: Vec::new(),
        }
    }

    /// The rules around an item in `frame`, from the innermost out.
    fn enclosing(&self, frame: Option<usize>) -> impl Iterator<Item = &ScanContext> {
        std::iter::successors(frame, move |index| self.frames[*index].parent)
            .map(move |index| &self.frames[index].context)
    }

    /// The selectors of the style rules around an item in `frame`, from the innermost out.
    fn selectors(&self, frame: Option<usize>) -> impl Iterator<Item = &str> {
        self.enclosing(frame).filter_map(|c| match c {
            ScanContext::Style { selector } => Some(selector.as_str()),
            ScanContext::AtRule { .. } => None,
        })
    }

    fn in_keyframes(&self, frame: Option<usize>) -> bool {
        self.enclosing(frame)
            .any(|c| matches!(c, ScanContext::AtRule { name } if name == "keyframes" || name.ends_with("-keyframes")))
    }

    fn byte(&self, index: usize) -> u8 {
        self.bytes.get(index).copied().unwrap_or(0)
    }

    /// The 1-based line that holds `index`.
    fn line_at(&self, index: usize) -> usize {
        self.line_starts.partition_point(|start| *start <= index)
    }

    fn is_comment_start(&self, index: usize) -> bool {
        self.byte(index) == b'/' && self.byte(index + 1) == b'*'
    }

    /// The index after the comment that starts at `index`, or the end when it never closes.
    fn skip_comment(&self, index: usize) -> usize {
        self.source.get(index + 2..).and_then(|rest| rest.find("*/")).map_or(self.bytes.len(), |at| index + 2 + at + 2)
    }

    fn skip_blank(&self, mut index: usize) -> usize {
        while index < self.bytes.len() {
            if is_whitespace(self.bytes[index]) {
                index += 1;
            } else if self.is_comment_start(index) {
                index = self.skip_comment(index);
            } else {
                break;
            }
        }
        index
    }

    /// The index of the quote that closes the string opening at `index`. An unescaped line break also ends it, as
    /// in the browser, so a stray quote can't swallow the rest of the file.
    fn end_of_string(&self, index: usize) -> usize {
        let quote = self.bytes[index];
        let mut i = index + 1;
        while i < self.bytes.len() {
            match self.bytes[i] {
                b'\\' => i += 1,
                byte if byte == quote || byte == b'\n' => return i,
                _ => {}
            }
            i += 1;
        }
        self.bytes.len()
    }

    /// The index of the `)` that closes an unquoted `url(` starting at `index`, whose link may hold `;`, `{` and `}`.
    fn end_of_unquoted_url(&self, index: usize) -> Option<usize> {
        let head = self.bytes.get(index..index + 4)?;
        if !head.eq_ignore_ascii_case(b"url(") {
            return None;
        }
        // `url` has to start a token: `myurl(` is just a function.
        if index > 0 {
            let before = self.bytes[index - 1];
            if before.is_ascii_alphanumeric() || before == b'_' || before == b'-' {
                return None;
            }
        }
        let mut start = index + 4;
        while start < self.bytes.len() && is_whitespace(self.bytes[start]) {
            start += 1;
        }
        if matches!(self.byte(start), b'"' | b'\'') {
            return None;
        }
        let mut i = start;
        while i < self.bytes.len() {
            match self.bytes[i] {
                b'\\' => i += 1,
                b')' => return Some(i),
                _ => {}
            }
            i += 1;
        }
        Some(self.bytes.len())
    }

    /// Reads from `index` up to a stop byte outside any string, comment, `url()`, parentheses or brackets, without
    /// the comments. With `nest_braces` a `{` opens a block whose `}` does not stop the read, which a custom
    /// property's value needs. Returns the text, where it stopped and the stop byte, if any.
    fn read_until(&self, index: usize, stops: &[u8], nest_braces: bool) -> (String, usize, Option<u8>) {
        let mut text = String::new();
        let mut segment = index;
        let mut depth = 0usize;
        let mut braces = 0usize;
        let mut i = index;
        while i < self.bytes.len() {
            let byte = self.bytes[i];
            if self.is_comment_start(i) {
                text.push_str(&self.source[segment..i]);
                i = self.skip_comment(i);
                segment = i;
                continue;
            }
            if byte == b'"' || byte == b'\'' {
                i = self.end_of_string(i) + 1;
                continue;
            }
            if let Some(end) = self.end_of_unquoted_url(i) {
                i = end + 1;
                continue;
            }
            if byte == b'\\' {
                i += 2;
                continue;
            }
            match byte {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth = depth.saturating_sub(1),
                b'{' if depth == 0 && nest_braces => braces += 1,
                b'}' if depth == 0 && nest_braces && braces > 0 => braces -= 1,
                _ if depth == 0 && braces == 0 && stops.contains(&byte) => {
                    text.push_str(&self.source[segment..i]);
                    return (text, i, Some(byte));
                }
                _ => {}
            }
            i += 1;
        }
        let end = self.bytes.len();
        text.push_str(self.source.get(segment..).unwrap_or_default());
        (text, end, None)
    }

    /// Reads a block's contents, or the whole sheet when `frame` is `None`, and returns the index after its `}`.
    /// `depth` counts the blocks around this one.
    fn read_block(&mut self, mut index: usize, frame: Option<usize>, depth: usize) -> usize {
        while index < self.bytes.len() {
            index = self.skip_blank(index);
            if index >= self.bytes.len() {
                break;
            }
            match self.bytes[index] {
                // A stray `}` at the top is skipped, as the browser does.
                b'}' if frame.is_none() => index += 1,
                b'}' => return index + 1,
                b';' => index += 1,
                b'@' => index = self.read_at_rule(index, frame, depth),
                _ => index = self.read_rule_or_declaration(index, frame, depth),
            }
        }
        index
    }

    /// Reads the block whose `{` is just before `index` inside a new frame, or skips it whole once the blocks
    /// around it reach [`MAX_NESTING`], so the scan never recurses deeper than that.
    fn enter_block(&mut self, index: usize, parent: Option<usize>, depth: usize, context: ScanContext) -> usize {
        if depth >= MAX_NESTING {
            let (_, end, stop) = self.read_until(index, b"}", true);
            return if stop.is_some() { end + 1 } else { end };
        }
        self.frames.push(ScanFrame { parent, context });
        let frame = self.frames.len() - 1;
        self.read_block(index, Some(frame), depth + 1)
    }

    fn read_at_rule(&mut self, start: usize, frame: Option<usize>, depth: usize) -> usize {
        let mut index = start + 1;
        while index < self.bytes.len()
            && (self.bytes[index].is_ascii_alphanumeric() || matches!(self.bytes[index], b'_' | b'-'))
        {
            index += 1;
        }
        let name = self.source[start + 1..index].to_ascii_lowercase();
        let (prelude, end, stop) = self.read_until(index, b"{;}", false);
        if stop != Some(b'{') {
            // A statement such as `@import`, or a broken rule. A `}` belongs to the enclosing block.
            return if stop == Some(b';') { end + 1 } else { end };
        }
        if name == "property" {
            return self.read_property_rule(start, prelude.trim().to_owned(), end + 1, frame);
        }
        self.enter_block(end + 1, frame, depth, ScanContext::AtRule { name })
    }

    fn read_property_rule(&mut self, start: usize, property: String, mut index: usize, frame: Option<usize>) -> usize {
        let mut descriptors: Vec<(String, String)> = Vec::new();
        while index < self.bytes.len() {
            let (item, end, stop) = self.read_until(index, b";}", false);
            if let Some((name, value)) = item.split_once(':') {
                let name = name.trim().to_ascii_lowercase();
                if !name.is_empty() {
                    descriptors.retain(|(key, _)| *key != name);
                    descriptors.push((name, value.trim().to_owned()));
                }
            }
            index = end + 1;
            if stop != Some(b';') {
                break;
            }
        }
        self.properties.push(ScannedPropertyRule { property, descriptors, line: self.line_at(start), frame });
        index
    }

    /// The length of a custom property's name and colon at `index` (`--x :`), if one starts there.
    fn custom_property_head(&self, index: usize) -> Option<usize> {
        if self.byte(index) != b'-' || self.byte(index + 1) != b'-' {
            return None;
        }
        let mut i = index + 2;
        while i < self.bytes.len()
            && !is_whitespace(self.bytes[i])
            && !matches!(self.bytes[i], b':' | b';' | b'{' | b'}')
        {
            i += 1;
        }
        while i < self.bytes.len() && is_whitespace(self.bytes[i]) {
            i += 1;
        }
        (self.byte(i) == b':').then_some(i + 1 - index)
    }

    /// Reads a style rule or a declaration, which only shows at the first `{`, `;` or `}`, except that a custom
    /// property's value may hold braces.
    fn read_rule_or_declaration(&mut self, index: usize, frame: Option<usize>, depth: usize) -> usize {
        if let Some(head) = self.custom_property_head(index) {
            let (value, end, stop) = self.read_until(index + head, b";}", true);
            if frame.is_some() {
                let property = self.source[index..index + head - 1].trim().to_owned();
                let mut value = value.trim().to_owned();
                let important = strip_important(&mut value);
                self.declarations.push(ScannedDeclaration {
                    property,
                    value,
                    important,
                    line: self.line_at(index),
                    frame,
                    start: index,
                    end,
                });
            }
            return if stop == Some(b';') { end + 1 } else { end };
        }
        let (item, end, stop) = self.read_until(index, b"{;}", false);
        if stop == Some(b'{') {
            return self.enter_block(end + 1, frame, depth, ScanContext::Style { selector: item.trim().to_owned() });
        }
        // An ordinary declaration, which settings have no use for. A `}` belongs to the enclosing block.
        if stop == Some(b';') { end + 1 } else { end }
    }

    /// The comment that documents the declaration between `start` and `end`: one after it on the same line, else
    /// one on the line right above it that is not the end of an earlier declaration's line.
    fn note_for(&self, start: usize, end: usize) -> Option<String> {
        let mut after = end;
        if self.byte(after) == b';' {
            after += 1;
        }
        while matches!(self.byte(after), b' ' | b'\t') {
            after += 1;
        }
        if self.is_comment_start(after) {
            let close = self.skip_comment(after);
            return clean_comment(&self.source[after..close]);
        }
        let head = self.source[..start].trim_end_matches([' ', '\t']);
        let head = head.strip_suffix('\n').map(|h| h.strip_suffix('\r').unwrap_or(h))?;
        let head = head.trim_end_matches([' ', '\t']);
        let open = head.strip_suffix("*/").and_then(|h| h.rfind("/*"))?;
        let line_start = head[..open].rfind('\n').map_or(0, |at| at + 1);
        let before = head[line_start..open].trim();
        (before.is_empty() || before.ends_with('{')).then(|| clean_comment(&head[open..]))?
    }
}

fn strip_important(value: &mut String) -> bool {
    let lower = value.to_ascii_lowercase();
    let Some(rest) = lower.strip_suffix("important") else {
        return false;
    };
    let rest = rest.trim_end();
    if !rest.ends_with('!') {
        return false;
    }
    value.truncate(rest.len() - 1);
    let trimmed = value.trim_end().len();
    value.truncate(trimmed);
    true
}

/// A comment's text without its markers, leading `*`s and repeated whitespace, or `None` when nothing is left.
fn clean_comment(comment: &str) -> Option<String> {
    let inner = comment.strip_prefix("/*").unwrap_or(comment);
    let inner = inner.strip_suffix("*/").unwrap_or(inner);
    let text = inner
        .lines()
        .map(|line| line.trim().trim_start_matches('*').trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let text = collapse_whitespace(&text);
    (!text.is_empty()).then_some(text)
}

/// Collapses each run of whitespace to one space and trims the ends, so values that differ only in spacing match.
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reads a CSS string such as `"Accent \"color\""` and returns its text with the escapes resolved, or `None` when
/// `raw` is not one complete string.
pub fn parse_css_string(raw: &str) -> Option<String> {
    let mut chars = raw.chars();
    let quote = chars.next().filter(|c| *c == '"' || *c == '\'')?;
    let rest: Vec<char> = chars.collect();
    let mut out = String::new();
    let mut i = 0;
    while i < rest.len() {
        let c = rest[i];
        if c == quote {
            return (i == rest.len() - 1).then_some(out);
        }
        if c == '\n' {
            return None;
        }
        if c == '\\' {
            let next = *rest.get(i + 1)?;
            if next == '\n' {
                i += 2;
                continue;
            }
            let hex: String = rest[i + 1..].iter().take(6).take_while(|c| c.is_ascii_hexdigit()).collect();
            if !hex.is_empty() {
                let code = u32::from_str_radix(&hex, 16).unwrap_or(0);
                let valid = code != 0 && !(0xD800..=0xDFFF).contains(&code);
                out.push(char::from_u32(code).filter(|_| valid).unwrap_or('\u{FFFD}'));
                i += 1 + hex.len();
                if rest.get(i).is_some_and(|c| c.is_whitespace()) {
                    i += 1;
                }
                continue;
            }
            out.push(next);
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    None
}

/// Splits `text` on `separator` outside strings, `url()`, parentheses and brackets, and trims each part.
pub fn split_top_level(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                current.push(c);
                while let Some(inner) = chars.next() {
                    current.push(inner);
                    if inner == '\\' {
                        if let Some(escaped) = chars.next() {
                            current.push(escaped);
                        }
                    } else if inner == c {
                        break;
                    }
                }
            }
            '\\' => {
                current.push(c);
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                }
            }
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            _ if depth == 0 && c == separator => parts.push(std::mem::take(&mut current).trim().to_owned()),
            _ => current.push(c),
        }
    }
    parts.push(current.trim().to_owned());
    parts
}

/// A plain number with an optional unit, such as `12px`, `-.5` or `50%`, with the unit in lower case; `None` for
/// anything else, such as `calc()`.
pub fn read_dimension(text: &str) -> Option<(f64, String)> {
    let text = text.trim();
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let whole = i > digits_start;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let fraction_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if !whole && i == fraction_start {
            return None;
        }
    } else if !whole {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exponent_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exponent_start {
            i = j;
        }
    }
    let number: f64 = text[..i].parse().ok()?;
    let unit = &text[i..];
    unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%').then(|| (number, unit.to_ascii_lowercase()))
}

/// Whether `text` is a CSS identifier, as a keyword in a syntax has to be.
fn is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    let mut first = true;
    if text.starts_with("--") {
        chars.next();
        chars.next();
        first = false;
    } else if text.starts_with('-') {
        chars.next();
    }
    let mut any = !first;
    while let Some(c) = chars.next() {
        let ok = if c == '\\' {
            chars.next().is_some()
        } else if first {
            c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
        } else {
            c.is_ascii_alphanumeric() || c == '_' || c == '-' || !c.is_ascii()
        };
        if !ok {
            return false;
        }
        first = false;
        any = true;
    }
    any && !first
}

/// A data type a setting gets a control for. `<length> | <percentage>` and `<length-percentage>` are both
/// [`SettingType::LengthPercentage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingType {
    Color,
    Length,
    Percentage,
    LengthPercentage,
    Number,
    Integer,
    Angle,
    Time,
    String,
    Url,
}

impl SettingType {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "color" => Self::Color,
            "length" => Self::Length,
            "percentage" => Self::Percentage,
            "length-percentage" => Self::LengthPercentage,
            "number" => Self::Number,
            "integer" => Self::Integer,
            "angle" => Self::Angle,
            "time" => Self::Time,
            "string" => Self::String,
            "url" => Self::Url,
            _ => return None,
        })
    }

    fn is_numeric(self) -> bool {
        !matches!(self, Self::Color | Self::String | Self::Url)
    }

    /// The units the unit picker offers, in order. `em` is left out: on a registered property it resolves against
    /// the root, the same as `rem`.
    fn units(self) -> &'static [&'static str] {
        match self {
            Self::Length => &["px", "rem", "vw", "vh"],
            Self::Percentage => &["%"],
            Self::LengthPercentage => &["px", "rem", "vw", "vh", "%"],
            Self::Angle => &["deg", "turn"],
            Self::Time => &["ms", "s"],
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingSyntax {
    /// The syntax as written, without its quotes.
    pub raw: String,
    /// Keyword options in source order, as written: keywords are case-sensitive.
    pub keywords: Vec<String>,
    /// The one data type, unset for a keyword-only syntax such as `'off | on'`.
    pub kind: Option<SettingType>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    /// The unit `min` and `max` share, which is then the only unit offered.
    pub unit: Option<String>,
}

/// One `@property` rule shown as a setting.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeSetting {
    /// The custom property with its dashes, such as `--mytheme-accent`.
    pub property: String,
    pub syntax: SettingSyntax,
    /// The trimmed `initial-value`, which is also the reset value.
    pub initial_value: String,
    /// The value a plain `:root` or `html` rule of the theme gives the property instead, the last one in the file.
    pub theme_value: Option<String>,
    /// The label, from `name` without its quotes.
    pub name: String,
    /// One line of help under the label, from `note`.
    pub note: Option<String>,
    /// The heading the setting sits under, from `group`.
    pub group: Option<String>,
    /// Preset swatches from `palette`, only on a `<color>` syntax.
    pub palette: Vec<String>,
    pub range: Option<SettingRange>,
    /// The units the user may pick from, in order. Empty for types without units.
    pub units: Vec<String>,
    pub line: usize,
    /// Where the theme sets the property in a way that beats the `:root` rule the value goes on, so the value does
    /// not show there.
    pub overridden_at: Vec<String>,
}

impl ThemeSetting {
    /// The value the theme gives the property before the user changes it.
    pub fn default_value(&self) -> &str {
        self.theme_value.as_deref().unwrap_or(&self.initial_value)
    }
}

/// Why a rule gets no setting, or a problem with a setting, for a theme's author to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingWarning {
    pub property: String,
    pub line: usize,
    pub message: String,
}

/// A variable a theme sets on `:root`, `html`, `body` or its theme classes, for users to change by hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeVariable {
    pub property: String,
    /// The value the last of those rules gives it.
    pub value: String,
    /// The comment next to the first documented declaration.
    pub note: Option<String>,
    /// Each selector the theme sets it on, which a user's value is written on.
    pub selectors: Vec<String>,
    pub line: usize,
    /// Where the theme sets it in a way that beats a user's value, so the value does not show there.
    pub overridden_at: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThemeCustomisation {
    pub settings: Vec<ThemeSetting>,
    pub warnings: Vec<SettingWarning>,
    pub variables: Vec<ThemeVariable>,
}

impl ThemeCustomisation {
    /// Whether the theme gives its card a settings button: it has settings, or documented variables to show.
    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.variables.is_empty()
    }
}

const SKIPPED: &str = "so the rule is ignored";

/// Reads a theme's settings, the warnings about rules that cannot be one, and its variables.
pub fn read_customisation(source: &str) -> ThemeCustomisation {
    let mut scanner = Scanner::new(source);
    scanner.read_block(0, None, 0);
    let mut warnings = Vec::new();

    // Each property's `@property` copies and declarations in file order, gathered once so that no lookup goes
    // through the whole sheet.
    let mut names: Vec<&str> = Vec::new();
    let mut copies_of: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, rule) in scanner.properties.iter().enumerate() {
        let copies = copies_of.entry(rule.property.as_str()).or_default();
        if copies.is_empty() {
            names.push(&rule.property);
        }
        copies.push(index);
    }
    let mut declared: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, declaration) in scanner.declarations.iter().enumerate() {
        declared.entry(declaration.property.as_str()).or_default().push(index);
    }

    let mut winners: Vec<usize> = Vec::new();
    for name in names {
        let copies = &copies_of[name];
        if !copies.iter().any(|index| scanner.properties[*index].descriptor("name").is_some()) {
            continue;
        }
        if let Some(winner) = pick_winner(&scanner, copies, &mut warnings) {
            winners.push(winner);
        }
    }
    // A setting sits where its winning copy sits in the file.
    winners.sort_unstable();

    let mut settings = Vec::new();
    for index in winners {
        let rule = &scanner.properties[index];
        let Some(mut setting) = validate_rule(rule, &mut warnings) else {
            continue;
        };
        let copies = declared.get(setting.property.as_str()).map_or(&[][..], Vec::as_slice);
        let places = override_places(&scanner, copies, is_weak_selector);
        if !places.is_empty() {
            warnings.push(SettingWarning {
                property: setting.property.clone(),
                line: setting.line,
                message: format!(
                    "is also set where it beats the `:root` rule a value goes on, so a changed value won't show there: \
                     {}. Leave the default to `initial-value`, or set it on `:root` without `!important`.",
                    shown_places(&places)
                ),
            });
        }
        setting.overridden_at = places;
        let initial_value = collapse_whitespace(&setting.initial_value);
        setting.theme_value = copies
            .iter()
            .rev()
            .map(|index| &scanner.declarations[*index])
            .find(|d| {
                override_reason(&scanner, d, is_weak_selector).is_none()
                    && !scanner.in_keyframes(d.frame)
                    && collapse_whitespace(&d.value) != initial_value
            })
            .map(|d| d.value.clone());
        settings.push(setting);
    }
    warnings.sort_by_key(|warning| warning.line);

    let mut variables = read_variables(&scanner, &declared);
    let setting_names: HashSet<&str> = settings.iter().map(|setting| setting.property.as_str()).collect();
    variables.retain(|variable| !setting_names.contains(variable.property.as_str()));
    ThemeCustomisation { settings, warnings, variables }
}

/// The copy of a property the browser registers: the last one at the top or inside `@layer` or `@scope`. A copy
/// inside a style rule is ignored, and one inside `@media`, `@supports` or another condition only counts while it
/// matches, so no copy is reliable then.
fn pick_winner(scanner: &Scanner<'_>, copies: &[usize], warnings: &mut Vec<SettingWarning>) -> Option<usize> {
    let rules = &scanner.properties;
    let mut registered = Vec::new();
    for index in copies {
        let copy = &rules[*index];
        if let Some(selector) = scanner.selectors(copy.frame).last() {
            warnings.push(SettingWarning {
                property: copy.property.clone(),
                line: copy.line,
                message: format!("is inside the style rule `{selector}`, {SKIPPED}."),
            });
            continue;
        }
        if let Some(name) = scanner
            .enclosing(copy.frame)
            .filter_map(|c| match c {
                ScanContext::AtRule { name } if name != "layer" && name != "scope" => Some(name),
                _ => None,
            })
            .last()
        {
            warnings.push(SettingWarning {
                property: copy.property.clone(),
                line: copy.line,
                message: format!(
                    "is inside `@{name}`, which only applies while its condition matches, so it gets no setting."
                ),
            });
            return None;
        }
        registered.push(*index);
    }
    if registered.len() > 1 {
        let earlier = registered[..registered.len() - 1]
            .iter()
            .map(|index| rules[*index].line.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let last = &rules[*registered.last()?];
        warnings.push(SettingWarning {
            property: last.property.clone(),
            line: last.line,
            message: format!(
                "is declared more than once, so this last copy is used and the one on line {earlier} is ignored."
            ),
        });
    }
    registered.last().copied()
}

/// A `name`, `note` or `group`: a quoted string or plain text.
fn read_text(raw: &str) -> String {
    parse_css_string(raw.trim()).unwrap_or_else(|| raw.to_owned()).trim().to_owned()
}

fn validate_rule(rule: &ScannedPropertyRule, warnings: &mut Vec<SettingWarning>) -> Option<ThemeSetting> {
    let warn = |warnings: &mut Vec<SettingWarning>, message: String| {
        warnings.push(SettingWarning { property: rule.property.clone(), line: rule.line, message });
        None
    };
    let name = read_text(rule.descriptor("name")?);
    if name.is_empty() {
        return warn(warnings, "has an empty `name`, so it gets no setting.".to_owned());
    }
    let raw_syntax = rule.descriptor("syntax").and_then(|s| parse_css_string(s.trim()));
    let initial_value = rule.descriptor("initial-value").filter(|v| !v.is_empty());
    let (Some(raw_syntax), Some(initial_value)) = (raw_syntax, initial_value) else {
        return warn(warnings, format!("needs a quoted `syntax` and an `initial-value`, {SKIPPED}."));
    };
    if rule.descriptor("inherits").is_some_and(|value| value.trim().eq_ignore_ascii_case("false")) {
        return warn(
            warnings,
            "has `inherits: false`, so it gets no setting: values go on `:root`, and only an inheriting property \
             passes them down to the page."
                .to_owned(),
        );
    }
    let syntax = match parse_syntax(raw_syntax.trim()) {
        Ok(syntax) => syntax,
        Err(problem) => return warn(warnings, problem),
    };
    let mut setting = ThemeSetting {
        property: rule.property.clone(),
        syntax,
        initial_value: initial_value.to_owned(),
        theme_value: None,
        name,
        note: rule.descriptor("note").map(read_text).filter(|t| !t.is_empty()),
        group: rule.descriptor("group").map(read_text).filter(|t| !t.is_empty()),
        palette: Vec::new(),
        range: None,
        units: Vec::new(),
        line: rule.line,
        overridden_at: Vec::new(),
    };
    if let Some(palette) = rule.descriptor("palette") {
        if setting.syntax.kind == Some(SettingType::Color) {
            setting.palette = split_top_level(palette, ',').into_iter().filter(|c| !c.is_empty()).collect();
        } else {
            warn(warnings, "has a `palette`, which only works on a `<color>` syntax, so it is ignored.".to_owned());
        }
    }
    let mut units: Vec<String> =
        setting.syntax.kind.map(|kind| kind.units().iter().map(|u| (*u).to_owned()).collect()).unwrap_or_default();
    if let Some(range) = read_range(rule, &setting.syntax, &units, warnings) {
        if let Some(unit) = &range.unit {
            units = vec![unit.clone()];
        }
        setting.range = Some(range);
    }
    setting.units = units;
    if let Some(message) = outside_range_message(&setting) {
        warn(warnings, message);
    }
    Some(setting)
}

/// Splits a syntax into its keywords and its one data type, or says why it gets no setting.
fn parse_syntax(raw: &str) -> Result<SettingSyntax, String> {
    if raw == "*" {
        return Err("has the universal syntax `*`, which has no type to build a control from, so it gets no setting."
            .to_owned());
    }
    let mut keywords = Vec::new();
    let mut types: Vec<SettingType> = Vec::new();
    for component in split_top_level(raw, '|') {
        if let Some(inner) = component.strip_suffix('+').or_else(|| component.strip_suffix('#'))
            && (inner.starts_with('<') || is_ident(inner))
        {
            return Err(format!(
                "has the list syntax `{component}`, and lists of values aren't supported, so it gets no setting."
            ));
        }
        if let Some(name) = component.strip_prefix('<').and_then(|c| c.strip_suffix('>')) {
            let name = name.trim();
            let Some(kind) = SettingType::from_name(name) else {
                return Err(format!("uses `<{name}>`, which has no control, so it gets no setting."));
            };
            if !types.contains(&kind) {
                types.push(kind);
            }
            continue;
        }
        if !is_ident(&component) {
            let hint = if component.starts_with('#') { " Preset colours go in `palette`." } else { "" };
            return Err(format!(
                "has an option in its syntax `{raw}` that isn't a `<type>` or a keyword, {SKIPPED}.{hint}"
            ));
        }
        keywords.push(component);
    }
    if types.contains(&SettingType::Length) && types.contains(&SettingType::Percentage) {
        types.retain(|kind| !matches!(kind, SettingType::Length | SettingType::Percentage));
        if !types.contains(&SettingType::LengthPercentage) {
            types.push(SettingType::LengthPercentage);
        }
    }
    if types.len() > 1 {
        return Err(format!(
            "mixes more than one data type in `{raw}`, which has no single control, so it gets no setting."
        ));
    }
    Ok(SettingSyntax { raw: raw.to_owned(), keywords, kind: types.first().copied() })
}

/// Reads `min`, `max` and `step` for a numeric type. A range whose ends use different units, or a unit the setting
/// does not offer, is dropped with a warning; a step with a unit has to use the range's.
fn read_range(
    rule: &ScannedPropertyRule,
    syntax: &SettingSyntax,
    units: &[String],
    warnings: &mut Vec<SettingWarning>,
) -> Option<SettingRange> {
    let keys: Vec<&str> = ["min", "max", "step"].into_iter().filter(|key| rule.descriptor(key).is_some()).collect();
    if keys.is_empty() {
        return None;
    }
    let warn = |warnings: &mut Vec<SettingWarning>, message: String| {
        warnings.push(SettingWarning { property: rule.property.clone(), line: rule.line, message });
    };
    let Some(kind) = syntax.kind.filter(|kind| kind.is_numeric()) else {
        warn(
            warnings,
            format!("has `{}`, which only work on a numeric syntax, so they are ignored.", keys.join("`, `")),
        );
        return None;
    };
    let mut parsed: [Option<(f64, String)>; 3] = [None, None, None];
    for (slot, key) in ["min", "max", "step"].into_iter().enumerate() {
        let Some(raw) = rule.descriptor(key) else {
            continue;
        };
        let Some(dimension) = read_dimension(raw) else {
            warn(warnings, format!("has `{key}: {raw}`, which isn't a number, so its range is ignored."));
            return None;
        };
        parsed[slot] = Some(dimension);
    }
    let [min, max, mut step] = parsed;
    let is_number = matches!(kind, SettingType::Number | SettingType::Integer);
    let offered = if is_number {
        "no unit".to_owned()
    } else {
        units.iter().map(|u| format!("`{u}`")).collect::<Vec<_>>().join(", ")
    };
    if step.as_ref().is_some_and(|(value, _)| *value <= 0.) {
        warn(
            warnings,
            format!(
                "has `step: {}`, which must be more than 0, so it is ignored.",
                rule.descriptor("step").unwrap_or_default()
            ),
        );
        step = None;
    }
    let ends = read_range_ends(&min, &max, if is_number { &[] } else { units }, &offered)
        .map_err(|message| warn(warnings, message));
    let ends = ends.ok().flatten();
    let mut range = ends.clone().unwrap_or_default();
    if let Some((value, unit)) = step {
        let ends_unit = ends.as_ref().map(|e| e.unit.clone().unwrap_or_default());
        if !unit.is_empty() && ends_unit.as_ref().is_some_and(|e| *e != unit) {
            let range_unit = match ends_unit.as_deref() {
                Some("") | None => "without a unit".to_owned(),
                Some(u) => format!("in `{u}`"),
            };
            warn(warnings, format!("has `step` in `{unit}` but its range {range_unit}, so the step is ignored."));
        } else if !unit.is_empty() && ends.is_none() && (is_number || !units.contains(&unit)) {
            warn(
                warnings,
                format!("has `step` in `{unit}`, but this setting takes {offered}, so the step is ignored."),
            );
        } else {
            range.step = Some(value);
        }
    }
    (range != SettingRange::default()).then_some(range)
}

fn read_range_ends(
    min: &Option<(f64, String)>,
    max: &Option<(f64, String)>,
    units: &[String],
    offered: &str,
) -> Result<Option<SettingRange>, String> {
    let ends: Vec<&(f64, String)> = [min, max].into_iter().flatten().collect();
    if ends.is_empty() {
        return Ok(None);
    }
    let mut end_units: Vec<&str> = ends.iter().map(|(_, u)| u.as_str()).filter(|u| !u.is_empty()).collect();
    end_units.dedup();
    if end_units.len() > 1 {
        return Err("has `min` and `max` in different units, which can't be compared, so it gets a number field \
                    instead of a slider."
            .to_owned());
    }
    let unit = end_units.first().map(|u| (*u).to_owned());
    if let Some(unit) = &unit
        && !units.contains(unit)
    {
        return Err(format!("has a range in `{unit}`, but this setting takes {offered}, so its range is ignored."));
    }
    if let (Some((low, _)), Some((high, _))) = (min, max)
        && low > high
    {
        return Err("has a `min` larger than its `max`, so its range is ignored.".to_owned());
    }
    Ok(Some(SettingRange { min: min.as_ref().map(|(v, _)| *v), max: max.as_ref().map(|(v, _)| *v), step: None, unit }))
}

fn outside_range_message(setting: &ThemeSetting) -> Option<String> {
    let range = setting.range.as_ref()?;
    let (value, unit) = read_dimension(&setting.initial_value)?;
    let in_units = if setting.units.is_empty() {
        unit.is_empty()
    } else {
        setting.units.contains(&unit) || (unit.is_empty() && value == 0.)
    };
    if !in_units {
        return None;
    }
    let below = range.min.is_some_and(|min| value < min);
    let above = range.max.is_some_and(|max| value > max);
    if !below && !above {
        return None;
    }
    let end = if below { range.min? } else { range.max? };
    let end = format!("{}{}", write_number(end, ""), range.unit.as_deref().unwrap_or_default());
    let side = if below { "below its `min`" } else { "above its `max`" };
    let initial = &setting.initial_value;
    Some(format!(
        "has the initial value `{initial}`, which is {side} of `{end}`. The page still uses `{initial}`, while the \
         control stops at `{end}`."
    ))
}

/// Whether a plain declaration in rules on `selector` loses to a `:root` rule that comes later.
fn is_weak_selector(selector: &str) -> bool {
    split_top_level(selector, ',')
        .iter()
        .all(|part| matches!(collapse_whitespace(part).to_ascii_lowercase().as_str(), ":root" | "html"))
}

/// Whether every selector in `selector` names only the root, the body or the theme classes official puts on them,
/// the places themes keep the variables they ask users to edit.
fn is_variable_selector(selector: &str) -> bool {
    split_top_level(selector, ',').iter().all(|part| {
        let part = part.trim();
        !part.is_empty()
            && part.split_whitespace().all(|compound| {
                let mut rest = compound;
                let mut any = false;
                while !rest.is_empty() {
                    let Some(name) = [":root", "html", "body", ".theme-dark", ".theme-light", ".visual-refresh"]
                        .into_iter()
                        .find(|name| {
                            rest.get(..name.len()).is_some_and(|head| head.eq_ignore_ascii_case(name))
                                && rest[name.len()..].chars().next().is_none_or(|c| c == '.' || c == ':')
                        })
                    else {
                        return false;
                    };
                    rest = &rest[name.len()..];
                    any = true;
                }
                any
            })
    })
}

/// Why a declaration beats a later rule on the weak selectors: `!important`, `@scope`, nesting, or a stronger or
/// different selector. `None` for a plain declaration on a weak selector.
fn override_reason(scanner: &Scanner<'_>, declaration: &ScannedDeclaration, weak: fn(&str) -> bool) -> Option<String> {
    if declaration.important {
        return Some("`!important`".to_owned());
    }
    let mut selectors: Vec<&str> = scanner.selectors(declaration.frame).collect();
    selectors.reverse();
    let joined = selectors.join(" ");
    if scanner.enclosing(declaration.frame).any(|c| matches!(c, ScanContext::AtRule { name } if name == "scope")) {
        return Some(format!("`{joined}` inside `@scope`"));
    }
    if selectors.len() != 1 {
        return Some(format!("`{joined}`"));
    }
    (!weak(selectors[0])).then(|| format!("`{}`", selectors[0]))
}

/// Where the declarations at `copies`, all of one property, beat a later rule on the weak selectors.
fn override_places(scanner: &Scanner<'_>, copies: &[usize], weak: fn(&str) -> bool) -> Vec<String> {
    copies
        .iter()
        .map(|index| &scanner.declarations[*index])
        .filter(|d| !scanner.in_keyframes(d.frame))
        .filter_map(|d| override_reason(scanner, d, weak).map(|reason| format!("line {} ({reason})", d.line)))
        .collect()
}

fn shown_places(places: &[String]) -> String {
    let shown = places.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    match places.len() {
        0..=3 => shown,
        more => format!("{shown} and {} more", more - 3),
    }
}

fn read_variables(scanner: &Scanner<'_>, declared: &HashMap<&str, Vec<usize>>) -> Vec<ThemeVariable> {
    let mut variables: Vec<ThemeVariable> = Vec::new();
    let mut found: HashMap<&str, usize> = HashMap::new();
    for declaration in &scanner.declarations {
        // A value inside `@media`, `@supports` or `@container` holds only while its condition does.
        let conditional =
            scanner.enclosing(declaration.frame).any(|c| matches!(c, ScanContext::AtRule { name } if name != "layer"));
        if conditional || override_reason(scanner, declaration, is_variable_selector).is_some() {
            continue;
        }
        let Some(selector) = scanner.selectors(declaration.frame).last().map(collapse_whitespace) else {
            continue;
        };
        let note = scanner.note_for(declaration.start, declaration.end);
        match found.get(declaration.property.as_str()) {
            Some(at) => {
                let variable = &mut variables[*at];
                variable.value.clone_from(&declaration.value);
                if variable.note.is_none() {
                    variable.note = note;
                }
                if !variable.selectors.contains(&selector) {
                    variable.selectors.push(selector);
                }
            }
            None => {
                found.insert(&declaration.property, variables.len());
                variables.push(ThemeVariable {
                    property: declaration.property.clone(),
                    value: declaration.value.clone(),
                    note,
                    selectors: vec![selector],
                    line: declaration.line,
                    overridden_at: Vec::new(),
                });
            }
        }
    }
    for variable in &mut variables {
        let copies = declared.get(variable.property.as_str()).map_or(&[][..], Vec::as_slice);
        variable.overridden_at = override_places(scanner, copies, is_variable_selector);
    }
    variables
}

/// The control a setting gets, from its syntax and range (`panel.ts` `pickControl`).
#[derive(Clone, Debug, PartialEq)]
pub enum SettingControl {
    Switch,
    /// Keyword choices, by value and label; a list longer than three shows as a dropdown.
    Choice {
        options: Vec<(String, String)>,
        dropdown: bool,
    },
    Slider {
        min: f64,
        max: f64,
        step: f64,
        units: Vec<String>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
        step: f64,
        units: Vec<String>,
    },
    Color {
        palette: Vec<String>,
    },
    Text,
    Url,
    /// Keywords plus Custom, which shows the type's control and starts it at `starter`; `None` waits for typing.
    Custom {
        options: Vec<(String, String)>,
        dropdown: bool,
        control: Box<SettingControl>,
        starter: Option<String>,
    },
}

/// The most choices shown as radio buttons; a longer list gets a dropdown.
pub const MAX_RADIO_CHOICES: usize = 3;

pub fn pick_control(setting: &ThemeSetting) -> SettingControl {
    let keywords = &setting.syntax.keywords;
    let options: Vec<(String, String)> = keywords.iter().map(|k| (k.clone(), keyword_label(k))).collect();
    let Some(kind) = setting.syntax.kind else {
        if keywords.len() == 2 && keywords.iter().any(|k| k == "true") && keywords.iter().any(|k| k == "false") {
            return SettingControl::Switch;
        }
        let dropdown = keywords.len() > MAX_RADIO_CHOICES;
        return SettingControl::Choice { options, dropdown };
    };
    let control = type_control(setting, kind);
    if keywords.is_empty() {
        return control;
    }
    let starter = custom_starter(&control);
    SettingControl::Custom {
        dropdown: keywords.len() + 1 > MAX_RADIO_CHOICES,
        options,
        control: Box::new(control),
        starter,
    }
}

fn type_control(setting: &ThemeSetting, kind: SettingType) -> SettingControl {
    match kind {
        SettingType::Color => return SettingControl::Color { palette: setting.palette.clone() },
        SettingType::String => return SettingControl::Text,
        SettingType::Url => return SettingControl::Url,
        _ => {}
    }
    let range = setting.range.clone().unwrap_or_default();
    let integer = kind == SettingType::Integer;
    if let (Some(min), Some(max)) = (range.min, range.max) {
        let step = range.step.unwrap_or(if integer || max - min >= 10. { 1. } else { (max - min) / 100. });
        return SettingControl::Slider { min, max, step, units: setting.units.clone() };
    }
    SettingControl::Number {
        min: range.min,
        max: range.max,
        step: range.step.unwrap_or(1.),
        units: setting.units.clone(),
    }
}

/// What Custom applies when picked: the first swatch or black, the bottom of the range or 0, or an empty string. A
/// link has nothing to start from.
fn custom_starter(control: &SettingControl) -> Option<String> {
    match control {
        SettingControl::Color { palette } => Some(palette.first().cloned().unwrap_or_else(|| "#000000".to_owned())),
        SettingControl::Slider { min, units, .. } => Some(write_number(*min, units.first().map_or("", String::as_str))),
        SettingControl::Number { min, units, .. } => {
            Some(write_number(min.unwrap_or(0.), units.first().map_or("", String::as_str)))
        }
        SettingControl::Text => Some(quote_css_string("")),
        _ => None,
    }
}

/// A keyword as a label: `high-contrast` reads "High contrast".
pub fn keyword_label(keyword: &str) -> String {
    let words = keyword.replace(['-', '_'], " ");
    let words = words.trim();
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Reads a value such as `12px` as a number in one of `units`; a plain `0` counts as the first unit. `None` for
/// anything else, such as another unit or `calc()`.
pub fn read_number(value: &str, units: &[String]) -> Option<(f64, String)> {
    let (number, unit) = read_dimension(value)?;
    if units.is_empty() {
        return unit.is_empty().then_some((number, unit));
    }
    if units.contains(&unit) {
        return Some((number, unit));
    }
    (unit.is_empty() && number == 0.).then(|| (number, units[0].clone()))
}

/// A number in a unit, without the float noise steps leave (`0.15000000000000002`).
pub fn write_number(number: f64, unit: &str) -> String {
    let rounded = (number * 1e6).round() / 1e6;
    let text = format!("{rounded}");
    let text = if text == "-0" { "0".to_owned() } else { text };
    format!("{text}{unit}")
}

/// Text in a CSS string, with backslashes, quotes and line breaks escaped.
pub fn quote_css_string(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("\r\n", "\n")
        .replace(['\r', '\x0c'], "\n")
        .replace('\n', "\\A ");
    format!("\"{escaped}\"")
}

/// The text inside a CSS string, or the value as it is when it is not one string.
pub fn read_css_string(value: &str) -> String {
    parse_css_string(value.trim()).unwrap_or_else(|| value.to_owned())
}

/// The empty `data:` link, which themes use as a blank picture; the link field shows it as an empty field.
const BLANK_LINK: &str = "data:,";

/// A link in `url()`; an empty link is the blank picture.
pub fn write_css_url(link: &str) -> String {
    let link = link.trim();
    format!("url({})", quote_css_string(if link.is_empty() { BLANK_LINK } else { link }))
}

/// The link inside `url()`, quoted or not, with the blank picture read as an empty link. The value as it is when
/// it is not one `url()`.
pub fn read_css_url(value: &str) -> String {
    let trimmed = value.trim();
    let inner =
        trimmed.get(..4).filter(|head| head.eq_ignore_ascii_case("url(")).and_then(|_| trimmed[4..].strip_suffix(')'));
    let Some(inner) = inner else {
        return value.to_owned();
    };
    let inner = inner.trim();
    let link = parse_css_string(inner).unwrap_or_else(|| inner.to_owned());
    if link == BLANK_LINK { String::new() } else { link }
}

/// Whether a value can go in the user's stylesheet as one declaration: strings, brackets, braces and comments all
/// close in order, no string holds a line break, and no `;`, `{`, `}` or `!` outside brackets could end the rule or
/// add one.
pub fn is_safe_value(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.len() > 4096 || value.contains("/*") || value.contains("*/") {
        return false;
    }
    let mut stack: Vec<char> = Vec::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => loop {
                match chars.next() {
                    Some('\\') => {
                        chars.next();
                    }
                    Some('\n' | '\r' | '\x0c') | None => return false,
                    Some(inner) if inner == c => break,
                    Some(_) => {}
                }
            },
            '\\' => {
                if chars.next().is_none() {
                    return false;
                }
            }
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            // A block inside a function is fine as long as it closes there; at the top a `{` would open a rule.
            '{' if !stack.is_empty() => stack.push('}'),
            ')' | ']' | '}' if stack.pop() != Some(c) => return false,
            ';' | '{' | '!' if stack.is_empty() => return false,
            _ => {}
        }
    }
    stack.is_empty()
}

const LENGTH_UNITS: &[&str] = &[
    "px", "rem", "em", "vw", "vh", "vmin", "vmax", "ch", "ex", "cap", "ic", "lh", "rlh", "svw", "svh", "lvw", "lvh",
    "dvw", "dvh", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax", "pt", "pc", "cm", "mm", "in", "q",
];

/// Whether `value` fits `setting`'s syntax, the check the browser makes before a registered property takes a
/// value. A math function or `var()` is taken as it is.
pub fn accepts(setting: &ThemeSetting, value: &str) -> bool {
    let value = value.trim();
    if !is_safe_value(value) {
        return false;
    }
    if setting.syntax.keywords.iter().any(|k| k == value) {
        return true;
    }
    let Some(kind) = setting.syntax.kind else {
        return false;
    };
    let lower = value.to_ascii_lowercase();
    let function = ["calc(", "var(", "min(", "max(", "clamp(", "env("]
        .iter()
        .any(|f| lower.starts_with(f) && lower.ends_with(')'));
    match kind {
        SettingType::Color => function || crate::color::parse_color(value).is_some(),
        SettingType::String => parse_css_string(value).is_some(),
        SettingType::Url => lower.starts_with("url(") && lower.ends_with(')'),
        numeric => {
            if function {
                return true;
            }
            let Some((number, unit)) = read_dimension(value) else {
                return false;
            };
            let length = LENGTH_UNITS.contains(&unit.as_str()) || (unit.is_empty() && number == 0.);
            match numeric {
                SettingType::Length => length,
                SettingType::Percentage => unit == "%",
                SettingType::LengthPercentage => length || unit == "%",
                SettingType::Number => unit.is_empty(),
                SettingType::Integer => unit.is_empty() && number.fract() == 0.,
                SettingType::Angle => {
                    ["deg", "rad", "grad", "turn"].contains(&unit.as_str()) || (unit.is_empty() && number == 0.)
                }
                SettingType::Time => unit == "s" || unit == "ms",
                SettingType::Color | SettingType::String | SettingType::Url => false,
            }
        }
    }
}

/// The stylesheet that applies a user's `values` to a theme: settings on one `:root` rule, variables on each
/// selector the theme sets them on. Values for properties the theme no longer has, and values that could break out
/// of their declaration, are left out. `None` when nothing is left.
pub fn override_css<'a>(
    customisation: &ThemeCustomisation,
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    let mut rules: Vec<(String, Vec<String>)> = Vec::new();
    let mut push = |selector: &str, declaration: String| match rules.iter_mut().find(|(s, _)| s == selector) {
        Some((_, declarations)) => declarations.push(declaration),
        None => rules.push((selector.to_owned(), vec![declaration])),
    };
    for (property, value) in values {
        if !is_safe_value(value) {
            continue;
        }
        let declaration = format!("{property}: {};", value.trim());
        if let Some(setting) = customisation.settings.iter().find(|s| s.property == property) {
            if accepts(setting, value) {
                push(":root", declaration);
            }
        } else if let Some(variable) = customisation.variables.iter().find(|v| v.property == property) {
            for selector in &variable.selectors {
                push(selector, declaration.clone());
            }
        }
    }
    (!rules.is_empty()).then(|| {
        rules
            .into_iter()
            .map(|(selector, declarations)| format!("{selector} {{ {} }}", declarations.join(" ")))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_tokens::Theme;

    const ACCENT: &str = r#"
/* settings */
@property --accent {
    syntax: '<color>';
    inherits: true;
    initial-value: #5865f2;
    name: "Accent";
    note: "Main accent colour";
    group: "Colours";
    palette: #5865f2, rgb(235, 69, 158), #57f287;
}
@property --radius { syntax: '<length>'; inherits: true; initial-value: 8px; name: 'Corners'; min: 0px; max: 24px; }
@property --blur { syntax: '<length> | <percentage>'; inherits: true; initial-value: 4px; name: Blur; }
@property --mode { syntax: 'compact | cozy | roomy | huge'; inherits: true; initial-value: cozy; name: 'Mode'; }
@property --glow { syntax: 'true | false'; inherits: true; initial-value: true; name: 'Glow'; }
@property --size { syntax: 'auto | <number>'; inherits: true; initial-value: auto; name: 'Size'; min: 1; max: 3; step: 0.5; }
@property --helper { syntax: '<color>'; inherits: true; initial-value: red; }
@property --animations { syntax: 'off | on'; inherits: false; initial-value: on; name: 'Animations'; }
@property --list { syntax: '<color>+'; inherits: true; initial-value: red; name: 'List'; }
@media (min-width: 1px) { @property --wide { syntax: '<color>'; inherits: true; initial-value: red; name: 'Wide'; } }
:root { --radius: 12px; --mode: cozy; }
.theme-dark { --accent: #ff0000; }
html { --glow: false !important; }
"#;

    #[test]
    fn named_property_rules_become_settings_with_their_controls() {
        let custom = read_customisation(ACCENT);
        let names: Vec<&str> = custom.settings.iter().map(|s| s.property.as_str()).collect();
        assert_eq!(names, ["--accent", "--radius", "--blur", "--mode", "--glow", "--size"]);

        let accent = &custom.settings[0];
        assert_eq!(accent.name, "Accent");
        assert_eq!(accent.note.as_deref(), Some("Main accent colour"));
        assert_eq!(accent.group.as_deref(), Some("Colours"));
        assert_eq!(accent.palette, ["#5865f2", "rgb(235, 69, 158)", "#57f287"]);
        assert_eq!(accent.line, 3);
        assert_eq!(pick_control(accent), SettingControl::Color { palette: accent.palette.clone() });
        // `.theme-dark` beats the `:root` rule a value goes on.
        assert_eq!(accent.overridden_at, ["line 22 (`.theme-dark`)"]);

        let radius = &custom.settings[1];
        assert_eq!(radius.theme_value.as_deref(), Some("12px"));
        assert_eq!(radius.default_value(), "12px");
        assert_eq!(
            pick_control(radius),
            SettingControl::Slider { min: 0., max: 24., step: 1., units: vec!["px".to_owned()] }
        );
        assert!(radius.overridden_at.is_empty());

        let blur = &custom.settings[2];
        assert_eq!(blur.syntax.kind, Some(SettingType::LengthPercentage));
        assert_eq!(blur.units, ["px", "rem", "vw", "vh", "%"]);

        let mode = &custom.settings[3];
        assert_eq!(mode.theme_value, None, "a root value equal to the initial value is not a change");
        match pick_control(mode) {
            SettingControl::Choice { options, dropdown } => {
                assert!(dropdown);
                assert_eq!(options[0], ("compact".to_owned(), "Compact".to_owned()));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(pick_control(&custom.settings[4]), SettingControl::Switch);
        assert_eq!(custom.settings[4].overridden_at, ["line 23 (`!important`)"]);
        match pick_control(&custom.settings[5]) {
            SettingControl::Custom { options, dropdown, control, starter } => {
                assert_eq!(options.len(), 1);
                assert!(!dropdown);
                assert_eq!(*control, SettingControl::Slider { min: 1., max: 3., step: 0.5, units: Vec::new() });
                assert_eq!(starter.as_deref(), Some("1"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rules_that_cannot_be_settings_say_why() {
        let custom = read_customisation(ACCENT);
        let said = |property: &str| {
            custom.warnings.iter().filter(|w| w.property == property).map(|w| w.message.as_str()).collect::<Vec<_>>()
        };
        assert!(said("--helper").is_empty(), "a rule without a name is the theme's own");
        assert!(said("--animations")[0].contains("`inherits: false`"));
        assert!(said("--list")[0].contains("list syntax"));
        assert!(said("--wide")[0].contains("`@media`"));
        assert!(said("--accent")[0].contains("beats the `:root` rule"));
        let lines: Vec<usize> = custom.warnings.iter().map(|w| w.line).collect();
        assert!(lines.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn values_are_checked_against_the_syntax() {
        let custom = read_customisation(ACCENT);
        let [accent, radius, blur, mode, glow, size] = &custom.settings[..] else {
            panic!("six settings");
        };
        assert!(accepts(accent, "#123456") && accepts(accent, "rgb(1, 2, 3)") && accepts(accent, "var(--x)"));
        assert!(!accepts(accent, "12px") && !accepts(accent, "red; } body { color: red"));
        assert!(accepts(radius, "4px") && accepts(radius, "0") && !accepts(radius, "50%"));
        assert!(accepts(blur, "50%") && accepts(blur, "2rem"));
        assert!(accepts(mode, "roomy") && !accepts(mode, "Roomy"));
        assert!(accepts(glow, "false") && !accepts(glow, "maybe"));
        assert!(accepts(size, "auto") && accepts(size, "2.5") && !accepts(size, "2px"));
    }

    #[test]
    fn values_that_could_end_their_rule_are_refused() {
        assert!(is_safe_value("url(\"a;b}\")") && is_safe_value("rgb(0 0 0)") && is_safe_value("'x'"));
        assert!(is_safe_value("x({ a })"), "a block that closes inside the brackets");
        for bad in ["red; color: blue", "red }", "rgb(0 0 0", "'open", "red !important", "a /* b", ""] {
            assert!(!is_safe_value(bad), "{bad}");
        }
        // A `{` the brackets close over opens a block that swallows the next declarations; a carriage return or form
        // feed ends a string as a line feed does.
        for bad in ["x({)", "x(a { b)", "x(})", "'a\rb'", "\"a\x0cb\""] {
            assert!(!is_safe_value(bad), "{bad:?}");
        }
        assert_eq!(quote_css_string("a\rb\r\nc\x0cd"), "\"a\\A b\\A c\\A d\"");
        let quoted = quote_css_string("line\rbreak");
        assert!(is_safe_value(&quoted), "{quoted:?}");
    }

    /// Runs `test` on a thread with a 1 MiB stack, so recursing once per nesting level overflows it.
    fn on_small_stack(test: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new().stack_size(1 << 20).spawn(test).unwrap().join().unwrap();
    }

    /// A file in the themes folder is scanned at every start, on or off: 50 000 nested blocks must neither recurse
    /// once per level nor copy the enclosing rules at each one. The blocks past the limit are skipped whole.
    #[test]
    fn deeply_nested_blocks_are_skipped_without_recursing() {
        on_small_stack(|| {
            for open in ["a{", "@media{", "@media screen{.x{"] {
                let blocks = 50_000 * open.matches('{').count();
                let source = format!(
                    "{}--lost: 1px;{}\n:root {{ --kept: 2px; }}\n",
                    open.repeat(50_000),
                    "}".repeat(blocks)
                );
                let custom = read_customisation(&source);
                let found: Vec<&str> = custom.variables.iter().map(|v| v.property.as_str()).collect();
                assert_eq!(found, ["--kept"], "{open}");
            }
        });
        // Nesting within the limit keeps every enclosing rule, outermost first.
        let source = ":root { --gap: 2px; }\n:root { .a { @layer x { .b { --gap: 1px; } } } }\n";
        let custom = read_customisation(source);
        assert_eq!(custom.variables[0].overridden_at, ["line 2 (`:root .a .b`)"]);
    }

    /// Indexing by property keeps a big sheet linear: 100 000 root variables and 10 000 settings scan in about a
    /// second in a test build on a busy machine, where looking each name up through the whole sheet takes minutes.
    #[test]
    fn a_hundred_thousand_variables_scan_quickly() {
        let mut source = String::new();
        for i in 0..10_000 {
            source.push_str(&format!(
                "@property --s{i} {{ syntax: '<length>'; inherits: true; initial-value: 0px; name: 'S{i}'; }}\n"
            ));
        }
        source.push_str(":root {\n");
        for i in 0..100_000 {
            source.push_str(&format!("    --v{i}: {i}px; /* variable {i} */\n"));
        }
        for i in 0..10_000 {
            source.push_str(&format!("    --s{i}: 1px;\n"));
        }
        source.push_str("}\n.x { --v7: 0px; --s7: 0px; }\n");
        let started = std::time::Instant::now();
        let custom = read_customisation(&source);
        let took = started.elapsed();
        assert_eq!(custom.settings.len(), 10_000);
        assert_eq!(custom.variables.len(), 100_000);
        assert_eq!(custom.variables[7].overridden_at, ["line 120003 (`.x`)"]);
        assert_eq!(custom.settings[7].overridden_at, ["line 120003 (`.x`)"]);
        assert_eq!(custom.settings[7].theme_value.as_deref(), Some("1px"));
        assert_eq!(custom.variables[3].note.as_deref(), Some("variable 3"));
        assert!(took < std::time::Duration::from_secs(10), "scanned in {took:?}");
    }

    const MIDNIGHT_LIKE: &str = concat!(
        "/**\n",
        " * @name sample\n",
        " */\n",
        "@import url('https://example.org/base.css');\n",
        "\n",
        "body {\n",
        "    /* font options */\n",
        "    --font: 'figtree'; /* change to '' for default discord font */\n",
        "    font-weight: 400;\n",
        "\n",
        "    /* sizes */\n",
        "    --gap: 12px; /* spacing between panels */\n",
        "    --spare: 1px;\n",
        "}\n",
        "\n",
        ":root {\n",
        "    /* main accent color [default: #2780e6] */\n",
        "    --accent: #2780e6;\n",
        "    --gap: 10px;\n",
        "}\n",
        ".theme-dark .panel { --gap: 2px; }\n",
        "@media (max-width: 10px) { :root { --spare: 0px; } }\n",
    );

    #[test]
    fn documented_variables_come_with_their_notes_and_selectors() {
        let custom = read_customisation(MIDNIGHT_LIKE);
        assert!(custom.settings.is_empty());
        let found: Vec<(&str, &str, Option<&str>)> =
            custom.variables.iter().map(|v| (v.property.as_str(), v.value.as_str(), v.note.as_deref())).collect();
        assert_eq!(
            found,
            [
                ("--font", "'figtree'", Some("change to '' for default discord font")),
                ("--gap", "10px", Some("spacing between panels")),
                ("--spare", "1px", None),
                ("--accent", "#2780e6", Some("main accent color [default: #2780e6]")),
            ]
        );
        let gap = &custom.variables[1];
        assert_eq!(gap.selectors, ["body", ":root"]);
        assert_eq!(gap.overridden_at, ["line 21 (`.theme-dark .panel`)"]);
        assert_eq!(custom.variables[2].selectors, ["body"]);
    }

    #[test]
    fn a_users_values_win_over_the_theme_when_compiled_after_it() {
        let theme = format!("{MIDNIGHT_LIKE}\n{ACCENT}");
        let custom = read_customisation(&theme);
        let values = [
            ("--radius", "20px"),
            ("--gap", "30px"),
            ("--mode", "Roomy"),
            ("--gone", "1px"),
            ("--accent", "#00ff00; } body { --x: 1"),
        ];
        let css = override_css(&custom, values).expect("an override");
        assert_eq!(css, ":root { --radius: 20px; --gap: 30px; }\nbody { --gap: 30px; }");
        let resolved = crate::compile_stylesheets(&[&theme, &css], Theme::Dark);
        assert_eq!(resolved.vars.get("--radius").map(String::as_str), Some("20px"));
        assert_eq!(resolved.vars.get("--gap").map(String::as_str), Some("30px"));
        assert_eq!(override_css(&custom, []), None);
    }

    /// midnight's toggles: a nameless `inherits: false` property switched on `body`, read by a style query. A value
    /// written on `body` after the theme switches the block it guards.
    #[test]
    fn a_variable_toggle_switches_the_style_query_it_guards() {
        let theme = "@property --colors { syntax: 'off | on'; inherits: false; initial-value: on; }\n\
                     body {\n    --colors: on; /* off: stock colours, on: the theme's */\n}\n\
                     @container root style(--colors: on) {\n    .theme-dark { --background-brand: #123456; }\n}\n";
        let custom = read_customisation(theme);
        assert!(custom.settings.is_empty(), "a rule without a name is no setting");
        let colors = &custom.variables[0];
        assert_eq!((colors.property.as_str(), colors.value.as_str()), ("--colors", "on"));
        assert_eq!(colors.note.as_deref(), Some("off: stock colours, on: the theme's"));
        let brand = |sources: &[&str]| {
            crate::compile_stylesheets(sources, Theme::Darker).tokens.get("--background-brand").copied()
        };
        assert_eq!(brand(&[theme]), Some(0x1234_56ff));
        let off = override_css(&custom, [("--colors", "off")]).expect("an override");
        assert_eq!(off, "body { --colors: off; }");
        assert_ne!(brand(&[theme, &off]), Some(0x1234_56ff));
    }

    #[test]
    fn helpers_read_and_write_values_like_the_panel() {
        assert_eq!(parse_css_string(r#""a \"b\" \41 c""#).as_deref(), Some("a \"b\" Ac"));
        assert_eq!(parse_css_string("'open"), None);
        assert_eq!(quote_css_string("say \"hi\"\n"), "\"say \\\"hi\\\"\\A \"");
        assert_eq!(read_css_url("url('https://x.org/a.png')"), "https://x.org/a.png");
        assert_eq!(read_css_url("url(\"data:,\")"), "");
        assert_eq!(write_css_url(""), "url(\"data:,\")");
        assert_eq!(write_number(0.1 + 0.2, "px"), "0.3px");
        assert_eq!(read_number("0", &["px".to_owned()]), Some((0., "px".to_owned())));
        assert_eq!(read_number("2em", &["px".to_owned()]), None);
        assert_eq!(read_dimension("-.5E1%"), Some((-5., "%".to_owned())));
        assert_eq!(keyword_label("high-contrast"), "High contrast");
        assert!(is_variable_selector(".visual-refresh .theme-dark, .theme-dark, :root"));
        assert!(!is_variable_selector(":root .panel"));
    }
}
