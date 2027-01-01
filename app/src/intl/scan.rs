//! Finds the interface texts of the Rust sources that do not follow the chosen language. Read by the app's tests
//! (`intl::tests`) and by `cargo xtask literals`.
//!
//! A source is cut into tokens, and each string literal gets the place it is used at: the calls around it, the field,
//! binding, function or constant it belongs to. A literal inside a translating call (`tr`, `t!`, ...) is fine; one at a
//! place that never shows (an id, a comparison, a log line) is left out; the others are texts, of three kinds
//! ([`Kind`]). `tests/intl/places.txt` names the places that translate or never show, `tests/intl/allowed.txt` the
//! texts that stay as they are.

use std::collections::{BTreeMap, HashMap, HashSet};

/// A piece of a source.
#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident,
    Punct(u8),
    Text(String),
    /// A raw string, a byte string, a character, a number.
    Other,
}

#[derive(Clone, Debug)]
struct Piece {
    token: Token,
    start: usize,
    end: usize,
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// The value of an escaped string body and where it ends (its closing quote).
fn string_body(source: &str, start: usize) -> (String, usize) {
    let bytes = source.as_bytes();
    let (mut text, mut at) = (String::new(), start);
    while at < bytes.len() && bytes[at] != b'"' {
        if bytes[at] != b'\\' {
            let ch = source[at..].chars().next().unwrap_or(' ');
            text.push(ch);
            at += ch.len_utf8();
            continue;
        }
        let next = source[at + 1..].chars().next().unwrap_or(' ');
        match next {
            'n' => text.push('\n'),
            't' => text.push('\t'),
            'r' => text.push('\r'),
            '0' => text.push('\0'),
            'x' => {
                let hex = source.get(at + 2..at + 4).unwrap_or("20");
                text.extend(u32::from_str_radix(hex, 16).ok().and_then(char::from_u32));
                at += 4;
                continue;
            }
            'u' => {
                let close = source[at..].find('}').unwrap_or(2);
                let hex = source.get(at + 3..at + close).unwrap_or("20");
                text.extend(u32::from_str_radix(hex, 16).ok().and_then(char::from_u32));
                at += close + 1;
                continue;
            }
            '\n' | '\r' => {
                at += 1;
                while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                    at += 1;
                }
                continue;
            }
            other => text.push(other),
        }
        at += 1 + next.len_utf8();
    }
    (text, at)
}

fn pieces(source: &str) -> Vec<Piece> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let rest = &bytes[at..];
        let token = match bytes[at] {
            byte if byte.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'/' if rest.starts_with(b"//") => {
                at += rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if rest.starts_with(b"/*") => {
                let mut depth = 0;
                while at < bytes.len() {
                    if bytes[at..].starts_with(b"/*") {
                        depth += 1;
                        at += 2;
                    } else if bytes[at..].starts_with(b"*/") {
                        depth -= 1;
                        at += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        at += 1;
                    }
                }
                continue;
            }
            b'"' => {
                let (text, end) = string_body(source, at + 1);
                at = end + 1;
                Token::Text(text)
            }
            b'b' if rest.starts_with(b"b\"") => {
                at = string_body(source, at + 2).1 + 1;
                Token::Other
            }
            b'r' | b'b' if raw_open(rest).is_some() => {
                let (open, hashes) = raw_open(rest).unwrap_or_default();
                let close = format!("\"{}", "#".repeat(hashes));
                at += open;
                at += source[at..].find(&close).map_or(source.len() - at, |end| end + close.len());
                Token::Other
            }
            b'\'' => {
                let mut chars = source[at + 1..].chars();
                match (chars.next(), chars.next()) {
                    (Some('\\'), Some(_)) => {
                        at += 3;
                        at += source[at..].find('\'').map_or(0, |end| end + 1);
                        Token::Other
                    }
                    (Some(ch), Some('\'')) => {
                        at += 2 + ch.len_utf8();
                        Token::Other
                    }
                    _ => {
                        // A lifetime.
                        at += 1;
                        while at < bytes.len() && word(bytes[at]) {
                            at += 1;
                        }
                        Token::Other
                    }
                }
            }
            byte if byte.is_ascii_digit() => {
                while at < bytes.len() && word(bytes[at]) {
                    at += 1;
                }
                Token::Other
            }
            byte if word(byte) => {
                while at < bytes.len() && word(bytes[at]) {
                    at += 1;
                }
                Token::Ident
            }
            byte => {
                at += 1;
                Token::Punct(byte)
            }
        };
        out.push(Piece { token, start, end: at.min(source.len()) });
    }
    out
}

/// The length of a raw string's opening and its count of `#`.
fn raw_open(rest: &[u8]) -> Option<(usize, usize)> {
    let rest_at = if rest.starts_with(b"br") { 2 } else if rest.starts_with(b"r") { 1 } else { return None };
    let hashes = rest[rest_at..].iter().take_while(|b| **b == b'#').count();
    (rest.get(rest_at + hashes) == Some(&b'"')).then_some((rest_at + hashes + 1, hashes))
}

/// What a bracket belongs to.
#[derive(Clone, Debug, PartialEq)]
enum Open {
    /// A call, method (`.child`) or macro (`format!`) and the argument the reading is at.
    Call(String, usize),
    /// Parentheses, a tuple, an array: what is in it is used where it stands.
    Group,
    /// `Name { ... }`.
    Struct(String),
    Function(String),
    /// Any other braces: a block, a match, an `impl`.
    Block,
    /// `#[...]`, a type, an index.
    Never,
    /// A module, function or statement under `#[cfg(test)]`.
    Tests,
}

#[derive(Debug)]
struct Frame {
    open: Open,
    /// The first piece of the statement, argument, field or arm being read.
    from: usize,
    /// After a `}`: the next piece starts a statement unless it goes on with this one.
    closed: bool,
    /// An attribute of the coming item is `#[cfg(test)]`-like.
    tests: bool,
    /// The bracket's own piece.
    at: usize,
}

/// Where a literal is used.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// `name#argument` of a call, method (`.child`) or macro (`format!`).
    Call(String, usize),
    /// A field of a struct literal: `Struct.field`.
    Field(String),
    Let(String),
    Assign(String),
    /// The value of a function.
    Returned(String),
    /// A `const` or `static`.
    Const(String),
}

impl Place {
    /// The place as `places.txt` names it.
    pub fn name(&self) -> String {
        match self {
            Place::Call(name, _) => name.clone(),
            Place::Field(name) => name.clone(),
            Place::Let(name) => format!("let {name}"),
            Place::Assign(name) => format!("= {name}"),
            Place::Returned(name) => format!("fn {name}"),
            Place::Const(name) => format!("const {name}"),
        }
    }
}

/// A string literal with where it is used.
#[derive(Clone, Debug)]
pub struct Literal {
    pub line: usize,
    pub text: String,
    /// The template of a `format!`-like macro, whose own place is `place`.
    pub template: bool,
    pub place: Place,
    /// The function around it.
    pub function: String,
    /// The constant around it.
    pub item: String,
    /// The calls it goes through on its way to `place` and beyond, innermost first.
    pub through: Vec<String>,
}

/// Calls that hand a text on: it is used where their result is.
const HANDS_ON: &[&str] = &[
    "Some", "Ok", "Cow::Borrowed", "Cow::Owned", "SharedString::from", "SharedString::new_static", "String::from",
    "Box::new", "Box::from", "Arc::from", "Rc::from", "Into::into", ".unwrap_or", ".unwrap_or_else", ".map_or",
    ".map_or_else", ".then", ".then_some", ".map", ".or", ".or_else", ".and_then", ".unwrap_or_default", "vec!",
    ".chain", ".filter_map", ".flat_map", "std::iter::once", "iter::once", "Option::Some", ".is_none_or",
    "std::borrow::Cow::Borrowed", "gpui::SharedString::from", "gpui::SharedString::new_static", ".push_str",
    "SharedString::new", "gpui::SharedString::new", ".then_with", ".get_or_insert_with", ".get_or_init", ".concat",
];

/// Macros whose first text is a template with `{}` places.
const TEMPLATES: &[&str] = &["format!", "write!", "writeln!", "format_args!", "std::format!"];

/// Every string literal of `source` that is not in a comment, an attribute, a pattern, a comparison or a test.
pub fn literals(source: &str) -> Vec<Literal> {
    let pieces = pieces(source);
    let name = |index: usize| &source[pieces[index].start..pieces[index].end];
    let punct = |index: usize, byte: u8| pieces.get(index).is_some_and(|piece| piece.token == Token::Punct(byte));
    let mut frames = vec![Frame { open: Open::Block, from: 0, closed: false, tests: false, at: 0 }];
    let mut out: Vec<Literal> = Vec::new();
    let mut line = 1;
    let mut counted = 0;
    for index in 0..pieces.len() {
        let piece = &pieces[index];
        line += source[counted..piece.start].matches('\n').count();
        counted = piece.start;
        if let Some(frame) = frames.last_mut()
            && frame.closed
        {
            frame.closed = false;
            let goes_on = matches!(piece.token, Token::Punct(b'.' | b'?' | b')' | b']' | b',' | b';' | b'}' | b'=' | b'&' | b'|' | b'+'))
                || (piece.token == Token::Ident && name(index) == "else");
            if !goes_on {
                frame.from = index;
                frame.tests = false;
            }
        }
        match &piece.token {
            Token::Punct(open @ (b'(' | b'[' | b'{')) => {
                let from = frames.last().map_or(0, |frame| frame.from);
                let in_tests = frames.last().is_some_and(|frame| frame.tests || frame.open == Open::Tests);
                let kind = match open {
                    b'(' | b'[' => opened(source, &pieces, index, *open),
                    _ => braces(source, &pieces, from, index),
                };
                let kind = if in_tests { Open::Tests } else { kind };
                frames.push(Frame { open: kind, from: index + 1, closed: false, tests: false, at: index });
            }
            Token::Punct(b')' | b']' | b'}') => {
                let braces = piece.token == Token::Punct(b'}');
                let done = if frames.len() > 1 { frames.pop() } else { None };
                if let (Some(done), Some(frame)) = (done, frames.last_mut()) {
                    if braces {
                        frame.closed = !matches!(done.open, Open::Struct(_));
                    }
                    if done.open == Open::Never && punct(done.at.wrapping_sub(1), b'#') {
                        let attribute = &source[pieces[done.at].start..piece.end];
                        frame.tests |= attribute.starts_with("[cfg(") && attribute.contains("test") && !attribute.contains("not(test")
                            || attribute == "[test]";
                        frame.tests |= attribute.starts_with("[cfg(feature = \"capture\")")
                            || attribute.starts_with("[cfg(all(") && only_tests(attribute);
                        frame.from = index + 1;
                    }
                }
            }
            Token::Punct(b';') => {
                if let Some(frame) = frames.last_mut() {
                    frame.from = index + 1;
                    frame.tests = false;
                }
            }
            Token::Punct(b',') => {
                // In braces only a match arm ends with one; the others are of a signature's `<...>`.
                if let Some(frame) = frames.last_mut()
                    && !(matches!(frame.open, Open::Block | Open::Function(_)) && !arm(&pieces[frame.from..index]))
                {
                    frame.from = index + 1;
                    if let Open::Call(_, argument) = &mut frame.open {
                        *argument += 1;
                    }
                }
            }
            Token::Text(text) => {
                if frames.iter().any(|frame| frame.open == Open::Tests || frame.tests)
                    || frames.iter().any(|frame| frame.open == Open::Never)
                {
                    continue;
                }
                let before = index.checked_sub(1);
                let compared = before.is_some_and(|b| {
                    punct(b, b'=') && b > 0 && (punct(b - 1, b'=') || punct(b - 1, b'!'))
                }) || (punct(index + 1, b'=') && punct(index + 2, b'='))
                    || (punct(index + 1, b'!') && punct(index + 2, b'='));
                if compared || pattern(source, &pieces, index) {
                    continue;
                }
                // `Some("x") == name`, `name == Some("x")`.
                if let Some(frame) = frames.last()
                    && matches!(&frame.open, Open::Call(name, _) if name == "Some")
                {
                    let head = frame.at.wrapping_sub(2);
                    let equal = |a: usize| punct(a, b'=') && (punct(a.wrapping_sub(1), b'=') || punct(a.wrapping_sub(1), b'!'));
                    if equal(head)
                        || (punct(index + 1, b')')
                            && (punct(index + 2, b'=') || punct(index + 2, b'!'))
                            && punct(index + 3, b'='))
                    {
                        continue;
                    }
                }
                if ident_is(source, &pieces, index + 1, 1, &["len", "starts_with", "ends_with", "contains", "split", "eq", "is_empty", "as_bytes"])
                    && punct(index + 1, b'.')
                {
                    continue;
                }
                let mut through = Vec::new();
                let mut template = false;
                let mut place = None;
                let mut function = String::new();
                let mut item = String::new();
                for (depth, frame) in frames.iter().enumerate().rev() {
                    let head = &pieces[frame.from.min(index)..=index];
                    if item.is_empty()
                        && matches!(frame.open, Open::Block | Open::Function(_))
                        && let Some(Place::Const(name)) = bound(source, head)
                    {
                        item = name;
                    }
                    match &frame.open {
                        Open::Function(name) => {
                            if place.is_none() {
                                place = Some(bound(source, head).unwrap_or(Place::Returned(name.clone())));
                            }
                            if function.is_empty() {
                                function = name.clone();
                            }
                        }
                        Open::Call(name, argument) => {
                            if TEMPLATES.contains(&name.as_str()) && !template && through.is_empty() {
                                template = *argument == usize::from(name.starts_with("write"));
                            }
                            through.push(name.clone());
                            let inner = HANDS_ON.contains(&name.as_str())
                                || (template && name.ends_with("format!"));
                            if place.is_none() && !inner {
                                place = Some(Place::Call(name.clone(), *argument));
                            }
                        }
                        Open::Struct(name) if place.is_none() => {
                            let field = head.first().filter(|piece| piece.token == Token::Ident);
                            place = field.map(|piece| {
                                Place::Field(format!("{name}.{}", &source[piece.start..piece.end]))
                            });
                        }
                        Open::Block | Open::Group if place.is_none() => {
                            place = bound(source, head);
                            if place.is_none() && depth == 0 {
                                place = Some(Place::Returned(String::new()));
                            }
                        }
                        _ => {}
                    }
                }
                let place = match place {
                    Some(Place::Returned(name)) if name.is_empty() => Place::Returned(function.clone()),
                    Some(place) => place,
                    None => Place::Returned(function.clone()),
                };
                out.push(Literal {
                    line,
                    text: text.clone(),
                    template,
                    place,
                    function,
                    item,
                    through,
                });
            }
            _ => {}
        }
    }
    out
}

/// Whether the statement so far is a match arm's.
fn arm(head: &[Piece]) -> bool {
    let mut depth = 0;
    head.iter().zip(head.iter().skip(1)).any(|(piece, next)| {
        match piece.token {
            Token::Punct(b'(' | b'[' | b'{') => depth += 1,
            Token::Punct(b')' | b']' | b'}') => depth -= 1,
            _ => {}
        }
        depth == 0 && piece.token == Token::Punct(b'=') && next.token == Token::Punct(b'>')
    })
}

/// Whether the ident `ahead` pieces after `index` is one of `names`.
fn ident_is(source: &str, pieces: &[Piece], index: usize, ahead: usize, names: &[&str]) -> bool {
    pieces.get(index + ahead).is_some_and(|piece| {
        piece.token == Token::Ident && names.contains(&&source[piece.start..piece.end])
    })
}

/// Whether the literal at `index` is a pattern: `"a" =>`, `"a" | "b" =>`, `"a" if ... =>`, `("a", _) =>`.
fn pattern(source: &str, pieces: &[Piece], index: usize) -> bool {
    let punct = |index: usize, byte: u8| pieces.get(index).is_some_and(|piece| piece.token == Token::Punct(byte));
    if index > 0 && punct(index - 1, b'|') && !(index > 1 && punct(index - 2, b'|')) && !closure(source, pieces, index - 1) {
        return true;
    }
    let mut at = index + 1;
    // Whether a comma was passed whose bracket has not closed: `x => "a", _ =>` ends an arm, `("a", _) =>` does not.
    let mut open = false;
    loop {
        if punct(at, b'=') && punct(at + 1, b'>') {
            return !open;
        }
        if punct(at, b'|') && !punct(at + 1, b'|') {
            return !open;
        }
        if ident_is(source, pieces, at, 0, &["if"]) {
            return !open;
        }
        // `if let Some("a") = x`.
        if punct(at, b'=') && !punct(at + 1, b'=') && at > index + 1 {
            return !open;
        }
        // The rest of a tuple or slice pattern.
        if punct(at, b')') || punct(at, b']') {
            open = false;
            at += 1;
            continue;
        }
        if punct(at, b',') && punct(at + 1, b')') {
            at += 1;
            continue;
        }
        if punct(at, b',') && ident_is(source, pieces, at, 1, &["_"]) {
            open = true;
            at += 2;
            continue;
        }
        return false;
    }
}

/// Whether the `|` at `at` closes the arguments of a closure.
fn closure(source: &str, pieces: &[Piece], at: usize) -> bool {
    pieces[..at]
        .iter()
        .rev()
        .take(24)
        .take_while(|piece| !matches!(piece.token, Token::Punct(b'{' | b'}' | b';') | Token::Text(_)))
        .any(|piece| piece.token == Token::Punct(b'|') && !source[piece.end..].starts_with('|'))
}

/// What the statement `head`, which ends in the literal, does with it.
fn bound(source: &str, head: &[Piece]) -> Option<Place> {
    let text = |piece: &Piece| &source[piece.start..piece.end];
    let mut words = head.iter().filter(|piece| piece.token == Token::Ident).map(text);
    let mut first = words.next()?;
    while matches!(first, "pub" | "crate" | "super" | "in" | "ui" | "self") {
        first = words.next()?;
    }
    if matches!(first, "const" | "static") {
        return words.next().map(|name| Place::Const(name.to_owned()));
    }
    if first == "return" {
        return Some(Place::Returned(String::new()));
    }
    if first == "let" {
        let named = words.find(|word| !matches!(*word, "mut" | "Some" | "Ok"))?;
        return Some(Place::Let(named.to_owned()));
    }
    // `name = "x"`, `self.name = "x"`, `name += "x"`; not `==`, `=>`, `<=`.
    let mut depth = 0;
    for (index, piece) in head.iter().enumerate() {
        match piece.token {
            Token::Punct(b'(' | b'[' | b'{') => depth += 1,
            Token::Punct(b')' | b']' | b'}') => depth -= 1,
            Token::Ident if depth == 0 && matches!(text(piece), "if" | "while" | "for" | "match") => return None,
            Token::Punct(b'=') if depth == 0 && index > 0 => {
                let near = |at: usize| head.get(at).map(|piece| piece.token.clone());
                if matches!(near(index + 1), Some(Token::Punct(b'=' | b'>')))
                    || matches!(near(index - 1), Some(Token::Punct(b'=' | b'!' | b'<' | b'>')))
                {
                    continue;
                }
                let name = head[..index].iter().rev().find(|piece| piece.token == Token::Ident)?;
                return Some(Place::Assign(text(name).to_owned()));
            }
            _ => {}
        }
    }
    None
}

/// What the `(` or `[` at `index` opens.
fn opened(source: &str, pieces: &[Piece], index: usize, open: u8) -> Open {
    let text = |at: usize| &source[pieces[at].start..pieces[at].end];
    let punct = |at: usize, byte: u8| pieces.get(at).is_some_and(|piece| piece.token == Token::Punct(byte));
    let Some(mut at) = index.checked_sub(1) else {
        return Open::Group;
    };
    if punct(at, b'!') && at > 0 && pieces[at - 1].token == Token::Ident {
        return Open::Call(format!("{}!", path(source, pieces, at - 1)), 0);
    }
    if open == b'[' {
        if punct(at, b'#') || (punct(at, b'!') && at > 0 && punct(at - 1, b'#')) {
            return Open::Never;
        }
        let indexed = matches!(pieces[at].token, Token::Punct(b')' | b']'))
            || (pieces[at].token == Token::Ident && !matches!(text(at), "in" | "return" | "else" | "mut"));
        return if indexed { Open::Never } else { Open::Group };
    }
    // `name::<T>(`.
    if punct(at, b'>') {
        let mut depth = 0;
        while at > 0 {
            match pieces[at].token {
                Token::Punct(b'>') if !(at > 0 && punct(at - 1, b'-')) => depth += 1,
                Token::Punct(b'<') => depth -= 1,
                _ => {}
            }
            at -= 1;
            if depth == 0 {
                break;
            }
        }
        while at > 0 && punct(at, b':') {
            at -= 1;
        }
    }
    if pieces[at].token != Token::Ident
        || matches!(text(at), "if" | "match" | "return" | "in" | "while" | "else" | "let" | "mut" | "ref" | "move" | "as" | "for")
    {
        return Open::Group;
    }
    if at > 0 && pieces[at - 1].token == Token::Ident && text(at - 1) == "fn" {
        return Open::Never;
    }
    Open::Call(path(source, pieces, at), 0)
}

/// The path that ends at `at`: `a::b`, or `.b` for a method.
fn path(source: &str, pieces: &[Piece], at: usize) -> String {
    let punct = |at: usize, byte: u8| pieces.get(at).is_some_and(|piece| piece.token == Token::Punct(byte));
    let mut from = at;
    while from >= 3 && punct(from - 1, b':') && punct(from - 2, b':') && pieces[from - 3].token == Token::Ident {
        from -= 3;
    }
    let method = from == at && at > 0 && punct(at - 1, b'.');
    let mut out = String::from(if method { "." } else { "" });
    for piece in &pieces[from..=at] {
        out.push_str(&source[piece.start..piece.end]);
    }
    out
}

/// What the `{` at `index` opens, `from` being the first piece of its statement.
fn braces(source: &str, pieces: &[Piece], from: usize, index: usize) -> Open {
    let text = |at: usize| &source[pieces[at].start..pieces[at].end];
    let punct = |at: usize, byte: u8| pieces.get(at).is_some_and(|piece| piece.token == Token::Punct(byte));
    let mut depth = 0;
    let mut condition = false;
    for at in from..index {
        match &pieces[at].token {
            Token::Punct(b'(' | b'[' | b'{') => depth += 1,
            Token::Punct(b')' | b']' | b'}') => depth -= 1,
            Token::Ident if depth == 0 => match text(at) {
                "fn" if pieces.get(at + 1).is_some_and(|piece| piece.token == Token::Ident) => {
                    return Open::Function(text(at + 1).to_owned());
                }
                "impl" | "trait" | "enum" | "struct" | "union" | "mod" | "extern" | "macro_rules" => return Open::Block,
                "if" | "match" | "while" | "for" => condition = true,
                _ => {}
            },
            // A block inside the condition ended it: `if a { .. } else { .. }` is one statement.
            Token::Punct(b'=') if punct(at + 1, b'>') && depth == 0 => condition = false,
            _ => {}
        }
    }
    let Some(before) = index.checked_sub(1) else {
        return Open::Block;
    };
    if pieces[before].token == Token::Ident && !condition {
        let last = text(before);
        if last.starts_with(|ch: char| ch.is_ascii_uppercase()) {
            return Open::Struct(last.to_owned());
        }
    }
    // `Some(Row { .. })` inside a condition's block starts its own statement, so `condition` is false there.
    Open::Block
}

/// The three kinds of text that do not follow the language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The en-US catalog has exactly this text.
    Exact,
    /// The catalog has it as a message with values, or as a part of a longer message.
    Part,
    /// The client's own text.
    Own,
}

impl Kind {
    pub fn letter(self) -> char {
        match self {
            Kind::Exact => 'a',
            Kind::Part => 'b',
            Kind::Own => 'c',
        }
    }
}

/// A text that does not follow the language.
#[derive(Clone, Debug)]
pub struct Found {
    pub file: String,
    pub literal: Literal,
    pub kind: Kind,
    /// The catalog keys of the text, or of the message it is a part of.
    pub keys: Vec<&'static str>,
}

/// The catalog as the scan asks it.
pub struct Catalog {
    /// Messages of words around tags, links and values, by their longest literal pieces.
    parts: HashMap<String, Vec<&'static str>>,
    /// The same pieces as [`plain`] writes them.
    near: HashMap<String, Vec<&'static str>>,
    /// Messages by their words as [`plain`] writes them.
    plain: HashMap<String, Vec<&'static str>>,
    /// Messages of two words or more, in capitals.
    capitals: HashMap<String, Vec<&'static str>>,
    /// Messages with values, by their longest word: what stands around the values, and the key.
    around: HashMap<String, Vec<(Vec<String>, &'static str)>>,
    /// The forms of messages that count or choose (`# vote`, `# votes`), as [`counted`] writes them.
    forms: HashMap<String, Vec<&'static str>>,
}

/// The shortest piece of a message that counts as a part of it.
const PART: usize = 12;

impl Catalog {
    pub fn read() -> Self {
        let mut parts: HashMap<String, Vec<&'static str>> = HashMap::new();
        dc_intl::each_piece(&mut |key, piece| {
            let piece = piece.trim();
            if piece.chars().count() >= PART && piece.contains(' ') {
                let keys = parts.entry(piece.to_owned()).or_default();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        });
        let near = parts.iter().map(|(piece, keys)| (plain(piece), keys.clone())).collect();
        let mut whole: HashMap<String, Vec<&'static str>> = HashMap::new();
        let mut around: HashMap<String, Vec<(Vec<String>, &'static str)>> = HashMap::new();
        dc_intl::each_skeleton(&mut |key, text| {
            let text = plain(text);
            if text.contains(dc_intl::TEMPLATE_HOLE)
                && let Some(longest) = words(&text).max_by_key(|word| word.len())
            {
                let pieces = text.split(dc_intl::TEMPLATE_HOLE).map(str::to_owned).collect();
                around.entry(longest.to_lowercase()).or_default().push((pieces, key));
            }
            whole.entry(text).or_default().push(key);
        });
        let mut capitals: HashMap<String, Vec<&'static str>> = HashMap::new();
        for (text, keys) in &whole {
            if words(text).count() >= 2 {
                capitals.entry(text.to_uppercase()).or_default().extend(keys);
            }
        }
        let mut forms: HashMap<String, Vec<&'static str>> = HashMap::new();
        dc_intl::each_form(&mut |key, text| {
            if let Some(text) = counted(text) {
                let keys = forms.entry(text).or_default();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        });
        Self { parts, near, plain: whole, capitals, around, forms }
    }

    /// The messages a text is one form of: `1 vote`, `{count} votes`.
    fn form(&self, literal: &Literal) -> Option<&Vec<&'static str>> {
        self.forms.get(&counted(&if literal.template { skeleton(&literal.text) } else { literal.text.clone() })?)
    }

    /// Whether a text that does not look like words is a message all the same: `{count} players`, `{days}d`,
    /// `new-channel`.
    fn reads(&self, literal: &Literal) -> bool {
        if self.form(literal).is_some() {
            return true;
        }
        let skeleton = if literal.template { skeleton(&literal.text) } else { literal.text.clone() };
        if !skeleton.contains(dc_intl::TEMPLATE_HOLE) {
            let text = skeleton.trim();
            // A word with capitals inside or a sign (`GIFs`, `@mentions`) is a message when the catalog has it.
            let more = text.contains([' ', '-', '@', '/']) || text.starts_with(char::is_uppercase);
            return more && dc_intl::keys_of(text).any(|key| key != text);
        }
        // Units are the same everywhere.
        let word = |word: &str| !word.is_empty() && !["x", "p", "K", "KB", "MB", "GB", "kbps", "FPS"].contains(&word);
        skeleton.split(|ch: char| !ch.is_alphabetic()).any(word) && dc_intl::template_key(&skeleton).is_some()
    }

    /// The messages a text was copied from although the catalog does not know it as written: without the tags, with
    /// another apostrophe or space, or with the values already in it. `tr` leaves such a text in English.
    fn copied(&self, literal: &Literal) -> Option<Vec<&'static str>> {
        let text = plain(&if literal.template { skeleton(&literal.text) } else { literal.text.clone() });
        // One word beside a value ("Added {n} {things}") is too little to tell a message by.
        let told = !text.contains(dc_intl::TEMPLATE_HOLE) || words(&text).count() >= 2;
        if let Some(keys) = self.plain.get(&text).filter(|_| told) {
            // A key can stand in the catalog as its own text.
            return Some(keys.iter().copied().filter(|key| *key != text).collect()).filter(|keys: &Vec<_>| !keys.is_empty());
        }
        if literal.template {
            // `Level {tier}` where the catalog has "Level 1", "Level 2" and "Level 3".
            let first: Vec<_> = dc_intl::keys_of(&text.replace(dc_intl::TEMPLATE_HOLE, "1")).collect();
            if text.contains(dc_intl::TEMPLATE_HOLE) && !first.is_empty() {
                return Some(first);
            }
        }
        if let Some(keys) = self.capitals.get(&text).or_else(|| self.form(literal)) {
            return Some(keys.clone());
        }
        // A bullet, or a name and a bullet, before the message.
        let listed = |piece: &str| self.plain.get(piece.trim()).filter(|_| words(piece).count() >= 2);
        if let Some(keys) = text.contains('\u{2022}').then(|| text.split('\u{2022}').find_map(listed)).flatten() {
            return Some(keys.clone());
        }
        if let Some(keys) = text.split(dc_intl::TEMPLATE_HOLE).find_map(|piece| self.near.get(piece.trim())) {
            return Some(keys.clone());
        }
        words(&text).find_map(|word| {
            let known = self.around.get(&word.to_lowercase())?;
            known.iter().find(|(pieces, _)| filled(pieces, &text)).map(|(_, key)| vec![*key])
        })
    }

    fn keys(&self, literal: &Literal) -> Option<(Kind, Vec<&'static str>)> {
        if literal.template {
            let skeleton = skeleton(&literal.text);
            if skeleton.contains(dc_intl::TEMPLATE_HOLE) {
                if let Some(key) = dc_intl::template_key(&skeleton) {
                    return Some((Kind::Part, vec![key]));
                }
                return skeleton.split(dc_intl::TEMPLATE_HOLE).find_map(|piece| {
                    let keys = self.parts.get(piece.trim())?;
                    Some((Kind::Part, keys.clone()))
                });
            }
        }
        let text = literal.text.trim();
        let exact: Vec<_> = dc_intl::keys_of(text).filter(|key| *key != text).collect();
        if !exact.is_empty() {
            return Some((Kind::Exact, exact));
        }
        self.parts.get(text).map(|keys| (Kind::Part, keys.clone()))
    }
}

/// `text` with straight apostrophes, one plain space for each white space and one hole for values side by side: a
/// message counts its noun itself, where a template takes the number and the noun as two.
fn plain(text: &str) -> String {
    let hole = dc_intl::TEMPLATE_HOLE;
    let mut out = text.replace('\u{2019}', "'").split_whitespace().collect::<Vec<_>>().join(" ");
    let (pair, one) = (format!("{hole} {hole}"), hole.to_string());
    while out.contains(&pair) {
        out = out.replace(&pair, &one);
    }
    out
}

/// `text` with one hole for each number and value, if there is a word of three letters beside it or two words without.
fn counted(text: &str) -> Option<String> {
    let hole = dc_intl::TEMPLATE_HOLE;
    let mut out = String::new();
    for ch in plain(text).chars() {
        let ch = if ch.is_ascii_digit() { hole } else { ch };
        if ch != hole || !out.ends_with(hole) {
            out.push(ch);
        }
    }
    let told = if out.contains(hole) {
        out.contains(' ') && words(&out).any(|word| word.chars().count() >= 3)
    } else {
        words(&out).count() >= 2
    };
    told.then_some(out)
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !(ch.is_alphabetic() || ch == '\'')).filter(|word| word.chars().count() >= 2)
}

/// Whether `text` is the message of `pieces` with its values in it: numbers beside a word of four letters, or any
/// short values between four words or more.
fn filled(pieces: &[String], text: &str) -> bool {
    let [first, inner @ .., last] = pieces else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(first.as_str()).and_then(|rest| rest.strip_suffix(last.as_str())) else {
        return false;
    };
    let mut values = Vec::new();
    for piece in inner {
        let Some((value, after)) = rest.split_once(piece.as_str()) else {
            return false;
        };
        values.push(value);
        rest = after;
    }
    values.push(rest);
    if values.iter().any(|value| value.trim().is_empty() || value.chars().count() > 40) {
        return false;
    }
    let fixed: Vec<&str> = pieces.iter().flat_map(|piece| words(piece)).collect();
    let number = |value: &&str| value.contains(|ch: char| ch.is_ascii_digit()) && value.chars().count() <= 14;
    // Three small words in a row are a part of another sentence, not a value.
    let sentence = |value: &&str| {
        let small = |word: &&str| word.chars().count() >= 3 && word.chars().all(char::is_lowercase);
        value.split(' ').collect::<Vec<_>>().windows(3).any(|three| three.iter().all(small))
    };
    (values.iter().all(number) && fixed.iter().any(|word| word.chars().count() >= 4))
        || (fixed.len() >= 4 && !values.iter().any(sentence))
}

/// The words of a `format!` template with each run of `{...}` as one hole.
pub fn skeleton(template: &str) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                chars.by_ref().find(|inner| *inner == '}');
                if !out.ends_with(dc_intl::TEMPLATE_HOLE) {
                    out.push(dc_intl::TEMPLATE_HOLE);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether `text` could be read by a person: words, not a name of the code, an address, a pattern or a format.
fn worded(text: &str) -> bool {
    let text = text.trim();
    let words = |text: &str| {
        text.split(|ch: char| !(ch.is_alphabetic() || ch == '\'' || ch == '\u{2019}'))
            .filter(|word| word.chars().count() >= 2)
            .count()
    };
    if words(text) == 0 {
        return false;
    }
    if !text.contains(char::is_whitespace) {
        // One word: `Settings`, `Loading…`, not `settings`, `SETTINGS_OPEN`, `a/b.png`, `#fff`, `maxAge`.
        let letters = text.trim_end_matches(['.', '…', ':', '!', '?']);
        let mut chars = letters.chars();
        return chars.next().is_some_and(char::is_uppercase)
            && letters.chars().count() >= 2
            && letters.chars().all(|ch| ch.is_alphabetic() || matches!(ch, '-' | '\'' | '\u{2019}'))
            && !(letters.chars().skip(1).any(char::is_uppercase) && letters.chars().any(char::is_lowercase));
    }
    let code = ["://", "::", "=\"", "();", "\r\n", "\\", "%2", "&amp", "</", "/>", "--", "==", "=?", ";base64"];
    !code.iter().any(|part| text.contains(part))
}

/// What the rules say of a place.
#[derive(Clone, Copy, PartialEq)]
enum Rule {
    /// Its text never shows.
    Hidden,
    /// Its text goes through the catalog, there or where it is drawn.
    Drawn,
    /// Its text is a piece of one of the client's own.
    Own,
}

/// The places and texts the scan leaves out, from `places.txt` and `allowed.txt`.
#[derive(Default)]
pub struct Rules {
    /// Places in any file, and in one: `file place`.
    places: HashMap<String, Rule>,
    /// Files that hold no interface text.
    files: Vec<String>,
    /// Texts that stay: anywhere, or in one file.
    allowed: HashSet<String>,
    allowed_in: HashSet<(String, String)>,
}

impl Rules {
    /// Reads the two lists. A line is `word value` with `#` starting a comment line.
    pub fn read(places: &str, allowed: &str) -> Self {
        let mut rules = Self::default();
        let lines = |text: &str| -> Vec<String> {
            text.lines()
                .map(|line| line.trim_end().to_owned())
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .collect()
        };
        for line in lines(places) {
            let (word, value) = line.split_once(' ').unwrap_or((&line, ""));
            let value = value.trim().to_owned();
            let rule = match word {
                "translates" | "drawn" => Rule::Drawn,
                "hidden" => Rule::Hidden,
                "own" => Rule::Own,
                "file" => {
                    rules.files.push(value);
                    continue;
                }
                other => panic!("places.txt: {other:?} is not a word it knows"),
            };
            rules.places.insert(value, rule);
        }
        for line in lines(allowed) {
            match line.split_once('\t') {
                Some((file, text)) => drop(rules.allowed_in.insert((file.to_owned(), text.to_owned()))),
                None => drop(rules.allowed.insert(line)),
            }
        }
        rules
    }

    /// What the rules say of the place of `literal`: the calls around it, then its own place, function and constant.
    fn rule(&self, file: &str, literal: &Literal) -> Option<Rule> {
        let last = |name: &str| name.rsplit("::").next().unwrap_or(name).to_owned();
        let place = literal.place.name();
        let mut spots = vec![format!("fn {}", literal.function), format!("const {}", literal.item)];
        if let Place::Call(name, argument) = &literal.place {
            spots.push(format!("{}#{argument}", last(name)));
        }
        if let Place::Field(name) = &literal.place
            && let Some((_, field)) = name.split_once('.')
        {
            spots.push(format!("*.{field}"));
        }
        spots.push(place);
        let mut here: Vec<String> = spots.iter().map(|spot| format!("{file} {spot}")).collect();
        here.push(format!("{file} *"));
        let calls = literal.through.iter().flat_map(|name| [name.clone(), last(name)]);
        let said: Vec<Rule> =
            calls.chain(spots).chain(here).filter_map(|spot| self.places.get(&spot).copied()).collect();
        [Rule::Hidden, Rule::Own, Rule::Drawn].into_iter().find(|rule| said.contains(rule))
    }

    /// Whether what `call` is given, or everything in `file`, never shows.
    fn hides(&self, file: &str, call: &str) -> bool {
        let last = call.rsplit("::").next().unwrap_or(call);
        [call, last, &format!("{file} {call}"), &format!("{file} *")]
            .iter()
            .any(|spot| self.places.get(*spot) == Some(&Rule::Hidden))
    }

    fn leaves_out(&self, file: &str) -> bool {
        self.files.iter().any(|known| match known.strip_suffix('/') {
            Some(dir) => file.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/')),
            None => known == file,
        })
    }

    /// The lists hold a piece of a sentence without the blanks and marks around it.
    fn allows(&self, file: &str, text: &str) -> bool {
        let text = text.trim_matches(|c: char| c.is_whitespace() || c.is_control());
        let text = text.replace('\\', "\\\\").replace('\n', "\\n");
        self.allowed.contains(&text) || self.allowed_in.contains(&(file.to_owned(), text))
    }
}

/// The texts of `file` (relative to `app/src`) that do not follow the language.
pub fn untranslated(file: &str, source: &str, rules: &Rules, catalog: &Catalog) -> Vec<Found> {
    if rules.leaves_out(file) {
        return Vec::new();
    }
    literals(source)
        .into_iter()
        .filter(|literal| literal.text.chars().filter(|ch| ch.is_alphabetic()).count() >= 2)
        .filter(|literal| !rules.allows(file, &literal.text))
        .filter_map(|literal| {
            let rule = rules.rule(file, &literal);
            if rule == Some(Rule::Hidden) {
                return None;
            }
            let text = literal.text.trim();
            let shown = if literal.template { skeleton(text).replace(dc_intl::TEMPLATE_HOLE, " ") } else { text.to_owned() };
            // A lowercase word is a message now and then ("and", "seconds"), and an id nearly always.
            let id = !text.contains(' ') && !text.starts_with(char::is_uppercase);
            if (id || !worded(&shown)) && !catalog.reads(&literal) {
                return None;
            }
            let (kind, keys) = match (catalog.keys(&literal), rule) {
                (_, Some(Rule::Own)) => (Kind::Own, Vec::new()),
                // The place that draws it asks `tr`, which does not know it.
                (None, _) => match catalog.copied(&literal) {
                    Some(keys) => (Kind::Part, keys),
                    None => (Kind::Own, Vec::new()),
                },
                (Some(_), Some(_)) => return None,
                (Some(found), None) => found,
            };
            Some(Found { file: file.to_owned(), literal, kind, keys })
        })
        .collect()
}

/// The texts of `file` that are looked up in the catalog although nobody reads them: a log line, a page's name, a key.
/// In another language the code would not find what it names.
pub fn misplaced(file: &str, source: &str, rules: &Rules) -> Vec<Literal> {
    let looks_up = |call: &String| matches!(call.trim_start_matches("dc_intl::"), "t" | "tr" | "msg!" | "t!" | "format");
    literals(source)
        .into_iter()
        .filter(|literal| {
            let Some(at) = literal.through.iter().rposition(looks_up) else {
                return false;
            };
            let outer = literal.through[at + 1..].iter().find(|call| !HANDS_ON.contains(&call.as_str()));
            // A message given to another as its value is read.
            let outer = outer.map_or("", String::as_str);
            !outer.starts_with("dc_intl::") && rules.hides(file, outer)
        })
        .collect()
}

/// The crates beside the app whose texts it shows.
const CRATES: [&str; 3] = ["dc-clips", "dc-overlay", "dc-state"];

/// The files of the app, as [`sources`] names them, and of [`CRATES`] as `crates/dc-state/...`.
pub fn shown_sources(repo: &std::path::Path) -> BTreeMap<String, String> {
    let mut all = sources(&repo.join("app/src"));
    for name in CRATES {
        let folder = format!("crates/{name}");
        let files = sources(&repo.join(&folder).join("src"));
        all.extend(files.into_iter().map(|(file, source)| (format!("{folder}/{file}"), source)));
    }
    all
}

/// Every Rust file under `src`, as its path from there with `/`, sorted.
pub fn sources(src: &std::path::Path) -> BTreeMap<String, String> {
    fn walk(src: &std::path::Path, dir: &std::path::Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(src, &path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(name) = path.strip_prefix(src)
            {
                // As the compiler reads a text that runs over a line end.
                out.insert(name.to_string_lossy().replace('\\', "/"), text.replace("\r\n", "\n"));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(src, src, &mut out);
    out
}

/// The files that only a test or capture build has: named by a `mod x;` under such a `#[cfg]`, or under one of those.
pub fn test_files(sources: &BTreeMap<String, String>) -> HashSet<String> {
    let mut out = HashSet::new();
    for (file, source) in sources {
        if source.starts_with("#![cfg(") && source.lines().next().is_some_and(only_tests) {
            out.insert(file.clone());
        }
        let folder = match file.rsplit_once('/') {
            Some((folder, "mod.rs")) => format!("{folder}/"),
            _ if file == "main.rs" => String::new(),
            _ => format!("{}/", file.trim_end_matches(".rs")),
        };
        let mut lines = source.lines().peekable();
        while let Some(line) = lines.next() {
            if !line.trim_start().starts_with("#[cfg(") || !only_tests(line) {
                continue;
            }
            while let Some(next) = lines.next_if(|next| next.trim_start().starts_with("#[")) {
                // `#[path = "x.rs"]`, from the folder of the file itself.
                if let Some(path) = next.trim().strip_prefix("#[path = \"").and_then(|rest| rest.strip_suffix("\"]")) {
                    let beside = file.rsplit_once('/').map_or(String::new(), |(folder, _)| format!("{folder}/"));
                    out.insert(format!("{beside}{path}"));
                }
            }
            let Some(name) = lines
                .peek()
                .and_then(|next| next.trim().trim_start_matches("pub(crate) ").trim_start_matches("pub ").strip_prefix("mod "))
                .and_then(|rest| rest.strip_suffix(';'))
            else {
                continue;
            };
            let head = format!("{folder}{name}");
            out.extend(
                sources
                    .keys()
                    .filter(|known| **known == format!("{head}.rs") || known.starts_with(&format!("{head}/")))
                    .cloned(),
            );
        }
    }
    out
}

/// Whether a `#[cfg(...)]` line holds only in a test or capture build.
fn only_tests(line: &str) -> bool {
    (line.contains("test") || line.contains("feature = \"capture\"")) && !line.contains("not(") && !line.contains("any(windows")
}
