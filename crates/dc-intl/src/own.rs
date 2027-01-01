//! The files of gravecord's own messages, `data/own/<locale>.txt`: texts the official catalogs do not have. The build
//! script turns each into the catalogs' JSON form, so that one lookup reads both.
//!
//! A line is `key = message`, a line that starts with `#` a remark. A key has a dot in it (`update.checking`), which
//! no official key does. A language may have official keys too, for messages its official catalog has only in English;
//! they count while that is so. In a message:
//! - `{name}` is a value, `{name, number}` a number;
//! - `{count, plural, one {# file} other {# files}}` counts, with `#` for the number;
//! - `{kind, select, a {...} other {...}}` chooses by a value;
//! - `<b>...</b>` is a rich-text tag, named `$b` as in the official messages, and one with a capital in its name
//!   (`<userHook>...</userHook>`) is named as written;
//! - `\n` is a line break, and a backslash before `{`, `}`, `<`, `#` or `\` writes that character.

use std::fmt::Write as _;

/// The keys and messages of a file, in its order.
pub fn read(file: &str) -> Result<Vec<(&str, &str)>, String> {
    let mut messages = Vec::new();
    for (index, line) in file.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, message) =
            line.split_once(" = ").ok_or_else(|| format!("line {}: no \" = \" in {line:?}", index + 1))?;
        let key = key.trim();
        let plain = |ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-');
        let own = key.contains('.') && key.chars().all(plain);
        if !own && !official(key) {
            return Err(format!("line {}: {key:?} is neither a key with a dot nor an official one", index + 1));
        }
        messages.push((key, message.trim()));
    }
    Ok(messages)
}

/// Whether `key` has the form of an official one: six characters of base64.
pub fn official(key: &str) -> bool {
    key.len() == 6 && key.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/'))
}

/// The text of a message without values and tags.
pub fn literal(message: &str) -> Result<Option<String>, String> {
    let mut reader = Reader::of(message);
    let mut text = String::new();
    while let Some(piece) = reader.piece(false)? {
        match piece {
            Piece::Char(ch) => text.push(ch),
            _ => return Ok(None),
        }
    }
    reader.end()?;
    Ok(Some(text))
}

/// The message as a value of a catalog.
pub fn json(message: &str) -> Result<String, String> {
    let mut reader = Reader::of(message);
    let mut out = String::new();
    reader.nodes(false, &mut out)?;
    reader.end()?;
    Ok(out)
}

/// A tag's name in the catalogs.
fn tag(name: &str) -> String {
    if name.contains(|ch: char| ch.is_ascii_uppercase()) { name.to_owned() } else { format!("${name}") }
}

/// `text` as a JSON string.
pub fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' | '\\' => out.extend(['\\', ch]),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// What a message goes on with.
enum Piece {
    Char(char),
    /// `#` in a plural's option.
    Pound,
    /// The start of `{...}`.
    Value,
    /// `<name>`.
    Tag(String),
}

struct Reader<'a> {
    message: &'a str,
    rest: &'a str,
}

impl<'a> Reader<'a> {
    fn of(message: &'a str) -> Self {
        Self { message, rest: message }
    }

    fn wrong<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} in {:?} before {:?}", self.message, self.rest))
    }

    fn end(&self) -> Result<(), String> {
        if self.rest.is_empty() { Ok(()) } else { self.wrong("an end without its start") }
    }

    fn take(&mut self, text: &str) -> bool {
        let Some(rest) = self.rest.strip_prefix(text) else {
            return false;
        };
        self.rest = rest;
        true
    }

    fn expect(&mut self, text: &str) -> Result<(), String> {
        if self.take(text) { Ok(()) } else { self.wrong(&format!("{text:?} is missing")) }
    }

    fn spaces(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn name(&mut self) -> Result<&'a str, String> {
        self.spaces();
        let end = self
            .rest
            .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '=')
            .unwrap_or(self.rest.len());
        if end == 0 {
            return self.wrong("a name is missing");
        }
        let (name, rest) = self.rest.split_at(end);
        self.rest = rest;
        self.spaces();
        Ok(name)
    }

    /// The next piece; none at the end, at a closing tag and at the `}` of an option.
    fn piece(&mut self, counting: bool) -> Result<Option<Piece>, String> {
        let mut chars = self.rest.chars();
        let Some(first) = chars.next() else {
            return Ok(None);
        };
        let after = chars.as_str();
        let tag = after.starts_with(|ch: char| ch.is_ascii_alphabetic());
        match first {
            '}' => return Ok(None),
            '<' if after.starts_with('/') => return Ok(None),
            '<' if tag => {
                self.rest = after;
                let name = self.name()?.to_owned();
                self.expect(">")?;
                return Ok(Some(Piece::Tag(name)));
            }
            '\\' => {
                let escaped = match chars.next() {
                    Some('n') => '\n',
                    Some(ch @ ('{' | '}' | '<' | '#' | '\\')) => ch,
                    _ => return self.wrong("a backslash before nothing it writes"),
                };
                self.rest = chars.as_str();
                return Ok(Some(Piece::Char(escaped)));
            }
            _ => {}
        }
        self.rest = after;
        Ok(Some(match first {
            '{' => Piece::Value,
            '#' if counting => Piece::Pound,
            ch => Piece::Char(ch),
        }))
    }

    /// The nodes up to the end of the message, tag or option, as a JSON array.
    fn nodes(&mut self, counting: bool, out: &mut String) -> Result<(), String> {
        let mut nodes: Vec<String> = Vec::new();
        let mut text = String::new();
        loop {
            let piece = self.piece(counting)?;
            if let Some(Piece::Char(ch)) = piece {
                text.push(ch);
                continue;
            }
            if !text.is_empty() {
                nodes.push(quoted(&std::mem::take(&mut text)));
            }
            match piece {
                None => break,
                Some(Piece::Char(_)) => {}
                Some(Piece::Pound) => nodes.push("[7]".to_owned()),
                Some(Piece::Value) => nodes.push(self.value()?),
                Some(Piece::Tag(name)) => {
                    let mut node = format!("[8,{},", quoted(&tag(&name)));
                    self.nodes(counting, &mut node)?;
                    self.expect(&format!("</{name}>"))?;
                    node.push(']');
                    nodes.push(node);
                }
            }
        }
        let _ = write!(out, "[{}]", nodes.join(","));
        Ok(())
    }

    /// The node of a `{` just read, up to and with its `}`.
    fn value(&mut self) -> Result<String, String> {
        let name = quoted(self.name()?);
        if self.take("}") {
            return Ok(format!("[1,{name}]"));
        }
        self.expect(",")?;
        let kind = self.name()?;
        if kind == "number" {
            self.expect("}")?;
            return Ok(format!("[2,{name}]"));
        }
        let plural = match kind {
            "plural" => true,
            "select" => false,
            _ => return self.wrong("neither a number nor a choice"),
        };
        self.expect(",")?;
        let mut options = Vec::new();
        let mut other = false;
        loop {
            self.spaces();
            if self.take("}") {
                break;
            }
            let option = self.name()?;
            other |= option == "other";
            self.expect("{")?;
            let mut node = format!("{}:", quoted(option));
            self.nodes(plural, &mut node)?;
            self.expect("}")?;
            options.push(node);
        }
        if !other {
            return self.wrong("a choice without \"other\"");
        }
        let options = options.join(",");
        Ok(if plural {
            format!("[6,{name},{{{options}}},0,\"cardinal\"]")
        } else {
            format!("[5,{name},{{{options}}}]")
        })
    }
}
