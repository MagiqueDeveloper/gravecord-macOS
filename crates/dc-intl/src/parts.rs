//! Texts the interface draws in parts (plain words, links, bold words), put back into the locale whole.
//!
//! A settings description such as "Control who can see your profile info … accounts. " + link "Learn more" is, in
//! the catalog, either one message with a `$link` tag or two literal messages. [`parts`] finds the message whose
//! literal text and `$link` / `$b` tags read exactly as the parts do and formats it in the current locale (the order
//! of words and links follows the locale's message); failing that, each part that is a whole literal message by
//! itself (its spaces aside) takes its translation; the rest stays as written.

use crate::ast::Node;
use crate::{DEFAULT_LOCALE, Resolved};
use std::collections::HashMap;
use std::sync::OnceLock;

/// How a part is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Plain,
    /// `$link`.
    Link,
    /// `$b`.
    Bold,
}

const LINK: char = '\u{1}';
const BOLD: char = '\u{2}';

/// `$link`, or a hook: the element the caller draws there, a link nearly everywhere.
fn is_link(name: &str) -> bool {
    name == "$link" || !name.starts_with('$')
}

/// The message's text with its `$link` (or hook) and `$b` tags marked, when it is literals and such tags around literals.
fn shape(nodes: &[Node]) -> Option<String> {
    let mut out = String::new();
    let mut tagged = false;
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Tag { name, children, .. } if &**name == "$b" || is_link(name) => {
                let mark = if &**name == "$b" { BOLD } else { LINK };
                out.push(mark);
                out.push_str(&crate::ast::literal(children)?);
                out.push(mark);
                tagged = true;
            }
            _ => return None,
        }
    }
    tagged.then_some(out)
}

/// en-US's tagged literal messages by their shape, the first key in catalog order kept.
fn shapes() -> &'static HashMap<String, Box<str>> {
    static SHAPES: OnceLock<HashMap<String, Box<str>>> = OnceLock::new();
    SHAPES.get_or_init(|| {
        let mut map = HashMap::new();
        crate::en_us().each_message(|key, message| {
            if let Some(shape) = shape(&message.nodes) {
                map.entry(shape).or_insert_with(|| key.into());
            }
        });
        map
    })
}

/// The key of the en-US message that reads as `parts`, tags included.
pub fn key_of(parts: &[(&str, Style)]) -> Option<&'static str> {
    let mut whole = String::new();
    for (text, style) in parts {
        match style {
            Style::Plain => whole.push_str(text),
            Style::Link => {
                whole.push(LINK);
                whole.push_str(text);
                whole.push(LINK);
            }
            Style::Bold => {
                whole.push(BOLD);
                whole.push_str(text);
                whole.push(BOLD);
            }
        }
    }
    let shapes = shapes();
    shapes
        .get(&whole)
        .or_else(|| shapes.get(whole.trim()))
        .map(|key| &**key)
}

/// What tells the links of a message apart in every language: the hook's name, or where `$link` leads.
fn link_name(node: &Node) -> Option<String> {
    match node {
        Node::Tag { name, control, .. } if is_link(name) => Some(format!("{name}{control:?}")),
        _ => None,
    }
}

/// `parts` in the current locale (see the module's notes). In en-US they come back as they are.
pub fn parts(parts: &[(&str, Style)]) -> Vec<(String, Style)> {
    linked(parts)
        .into_iter()
        .map(|(text, style, _)| (text, style))
        .collect()
}

/// [`parts`], each link with its place among the links of `parts` (0 for the rest): another language may name them in
/// another order.
pub fn linked(parts: &[(&str, Style)]) -> Vec<(String, Style, usize)> {
    let mut links = 0;
    let places: Vec<usize> = parts
        .iter()
        .map(|(_, style)| {
            let place = links;
            links += usize::from(*style == Style::Link);
            if *style == Style::Link { place } else { 0 }
        })
        .collect();
    let unchanged = || {
        parts
            .iter()
            .zip(&places)
            .map(|((text, style), place)| ((*text).to_owned(), *style, *place))
            .collect()
    };
    let (locale, catalog) = crate::current();
    if locale == DEFAULT_LOCALE {
        return unchanged();
    }
    // A lone link with a literal message of its own takes that one, below.
    let whole = match parts {
        [(text, Style::Link)] => matches!(
            crate::resolve(text.trim(), locale, catalog),
            Resolved::Unknown
        ),
        _ => parts.len() > 1,
    };
    if whole
        && let Some(key) = key_of(parts)
        && let Some((_, message)) = crate::translated(locale, catalog, key)
        && let Some(english) = crate::en_us().get(key)
    {
        let names: Vec<String> = english.nodes.iter().filter_map(link_name).collect();
        let formatters = crate::locale_data::formatters(locale);
        let mut out: Vec<(String, Style, usize)> = Vec::new();
        for node in &message.nodes {
            let place = link_name(node)
                .and_then(|name| names.iter().position(|known| *known == name))
                .unwrap_or_default();
            for (text, tag) in crate::format::runs(std::slice::from_ref(node), &[], formatters) {
                let style = match tag.as_deref() {
                    Some("$b") => Style::Bold,
                    Some(tag) if is_link(tag) => Style::Link,
                    _ => Style::Plain,
                };
                out.push((text, style, place));
            }
        }
        // The en-US parts' leading space (room for an icon) and trailing space (a gap before what the view draws
        // next) are kept.
        let first = parts[0].0;
        let leading = &first[..first.len() - first.trim_start().len()];
        if let Some((text, ..)) = out.first_mut()
            && !text.starts_with(leading)
        {
            text.insert_str(0, leading);
        }
        let trailing = &parts[parts.len() - 1].0[parts[parts.len() - 1].0.trim_end().len()..];
        if let Some((last, Style::Plain, _)) = out.last_mut()
            && !trailing.is_empty()
            && !last.ends_with(trailing)
        {
            last.push_str(trailing);
        }
        return out;
    }
    parts
        .iter()
        .zip(&places)
        .map(|((text, style), place)| {
            let core = text.trim();
            let shown = match crate::resolve(core, locale, catalog) {
                Resolved::One(found) | Resolved::Ambiguous(found) if !core.is_empty() => {
                    let lead = &text[..text.len() - text.trim_start().len()];
                    let tail = &text[text.trim_end().len()..];
                    format!("{lead}{found}{tail}")
                }
                _ => (*text).to_owned(),
            };
            (shown, *style, *place)
        })
        .collect()
}
