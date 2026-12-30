//! Message markdown. Port of the rules in modules 605275, 223637 (heading), 683412 (subtext) and 873879 (list), on the
//! simple-markdown engine in 478676. Rust `regex` has no lookaround, so matchers are written by hand.

pub mod ansi;
pub mod highlight;
mod languages;

use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub spoiler: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Text,
    Link(String),
    /// An attachment's CDN address (the attachmentLink rule of module 258072): the span's text is the file's name,
    /// drawn as a link chip with the attachment icon (module 862316).
    AttachmentLink(String),
    User(u64),
    /// `<@$123>` (`gameMention`, module 654255 / 827669).
    Game(u64),
    Role(u64),
    Channel(u64),
    /// `@everyone` or `@here`, kept as written.
    Everyone,
    /// A unicode emoji; the span's text is the emoji.
    Unicode,
    Emoji {
        name: String,
        id: u64,
        animated: bool,
    },
    Timestamp {
        unix: i64,
        format: char,
    },
    /// `</name:id>` (the commandMention rule of module 605275): a slash command, drawn as "/name". `name` holds up to
    /// three words (a command, its group and its sub command).
    Command {
        name: String,
        id: u64,
    },
    /// `<sound:guild:id>` (the soundboard rule of module 605275, `ds` of module 113051): a soundmoji. The span's text
    /// stays the token as written, which is what shows wherever the sound cannot be drawn (`o.A` of 937862) and in
    /// the rule sets that leave the rule out (reply previews, embeds' titles).
    Sound {
        guild: u64,
        id: u64,
    },
    /// `<id:home|browse|customize|guide|linked-roles[:item]>` (the staticRouteLink rule, `P0V` of module 652215): a
    /// server navigation chip. The rule draws one mention (`mainContent`, then a chevron and `itemContent` when the
    /// item has a name), so it comes as three spans, one per part; the renderer draws the parts it has (with an item,
    /// `Before` is the page and `Main` the item).
    StaticRoute {
        id: String,
        item: Option<u64>,
        part: Part,
    },
    /// A link to a channel or a message of Discord (`channelOrMessageUrl`, `V` of module 605275, over `BM` of module
    /// 376943), or to a message of a thread (`mediaPostLink`, `H`, over `En`): a channel mention. `guild` is none for
    /// `@me`. Three spans as for `StaticRoute`: what the mention shows before its chevron (`inContent`: the server,
    /// or the channel of a message), the chevron, and the rest (`content`). The span's text is the link.
    ChannelUrl {
        guild: Option<u64>,
        channel: u64,
        message: Option<u64>,
        /// The thread of a `mediaPostLink`.
        thread: Option<u64>,
        part: Part,
    },
}

impl Span {
    /// The source text the span stands for: a mention drawn from several spans gives it once, from its `Main` part
    /// (each part carries the whole source).
    pub fn source(&self) -> &str {
        match &self.kind {
            Kind::StaticRoute { part, .. } | Kind::ChannelUrl { part, .. }
                if *part != Part::Main =>
            {
                ""
            }
            _ => &self.text,
        }
    }
}

/// One part of a mention drawn from several spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Before,
    Chevron,
    Main,
}

/// `P0V`: `^<id:(home|browse|customize|guide|linked-roles)(?::(\d+))?>`.
fn static_route(rest: &str) -> Option<(usize, String, Option<u64>)> {
    let body = rest.strip_prefix("<id:")?;
    let id = ["home", "browse", "customize", "guide", "linked-roles"]
        .into_iter()
        .find(|id| body.starts_with(id))?;
    let after = &body[id.len()..];
    let (item, tail) = match after.strip_prefix(':') {
        Some(number) => {
            let run = digits(number);
            if run.is_empty() {
                return None;
            }
            (run.parse().ok(), &number[run.len()..])
        }
        None => (None, after),
    };
    tail.starts_with('>')
        .then(|| (rest.len() - tail.len() + 1, id.to_owned(), item))
}

/// The host part of `BM`/`En`: `(?:(?:canary\.|ptb\.)?discord(?:app)?.com|staging\.discord\.co)` after `https://`
/// (the `.` before `com` is any character but a line break). The length includes `https://`.
fn channel_url_host(rest: &str) -> Option<usize> {
    let body = rest.strip_prefix("https://")?;
    let scheme = "https://".len();
    let mut at = 0;
    if body.starts_with("canary.") {
        at += 7;
    } else if body.starts_with("ptb.") {
        at += 4;
    }
    let main = body[at..].strip_prefix("discord").and_then(|tail| {
        let (tail, extra) = match tail.strip_prefix("app") {
            Some(after) => (after, 3),
            None => (tail, 0),
        };
        let mut chars = tail.chars();
        let any = chars.next().filter(|c| *c != '\n')?;
        chars
            .as_str()
            .starts_with("com")
            .then(|| scheme + at + 7 + extra + any.len_utf8() + 3)
    });
    main.or_else(|| {
        body.starts_with("staging.discord.co")
            .then(|| scheme + "staging.discord.co".len())
    })
}

/// `\d+|[a-zA-Z-]+` at the start.
fn route_segment(text: &str) -> &str {
    let numbers = digits(text);
    if !numbers.is_empty() {
        return numbers;
    }
    let len = text
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic() || *b == b'-')
        .count();
    &text[..len]
}

/// What `V` makes of a link: its length, the server (none for `@me`), the channel and the message.
type ChannelUrlMatch = (usize, Option<u64>, Option<u64>, Option<u64>);

/// `V` over `BM`: `^https://<host>/channels/(\d+|@me)(?:/(\d+|[a-zA-Z-]+))?(?:/(\d+|[a-zA-Z-]+))?(?:\?([\w%=&+-]+))?`,
/// refused when the second or third segment is not a number. Without a channel it stays a link (`G`). The match
/// ends where the rule's regex does, so what follows (another segment, a `)`) is text again.
fn channel_or_message_url(rest: &str) -> Option<ChannelUrlMatch> {
    let host = channel_url_host(rest)?;
    let mut at = host;
    let tail = rest[at..].strip_prefix("/channels/")?;
    at += "/channels/".len();
    let guild_text = if tail.starts_with("@me") {
        "@me"
    } else {
        let run = digits(tail);
        if run.is_empty() {
            return None;
        }
        run
    };
    at += guild_text.len();
    let mut segments: Vec<&str> = Vec::new();
    for _ in 0..2 {
        let Some(after) = rest[at..].strip_prefix('/') else {
            break;
        };
        let segment = route_segment(after);
        if segment.is_empty() {
            break;
        }
        at += 1 + segment.len();
        segments.push(segment);
    }
    if segments
        .iter()
        .any(|segment| digits(segment).len() != segment.len())
    {
        return None;
    }
    if let Some(after) = rest[at..].strip_prefix('?') {
        let len = after
            .bytes()
            .take_while(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'%' | b'=' | b'&' | b'+' | b'-')
            })
            .count();
        if len > 0 {
            at += 1 + len;
        }
    }
    let guild = if guild_text == "@me" {
        None
    } else {
        Some(guild_text.parse().ok()?)
    };
    let channel = segments.first().and_then(|id| id.parse().ok());
    let message = segments.get(1).and_then(|id| id.parse().ok());
    Some((at, guild, channel, message))
}

/// `H` over `En`: `^https://<host>/channels/(\d+)(?:/)(\d+)(?:/threads/)(\d+)(?:/)(\d+)`: the length, then the
/// server, channel, thread and message.
fn media_post_url(rest: &str) -> Option<(usize, [u64; 4])> {
    let mut at = channel_url_host(rest)?;
    at += rest[at..]
        .strip_prefix("/channels/")
        .map(|_| "/channels/".len())?;
    let mut numbers = [0u64; 4];
    for (index, number) in numbers.iter_mut().enumerate() {
        let separator = match index {
            0 => "",
            2 => "/threads/",
            _ => "/",
        };
        let after = rest[at..].strip_prefix(separator)?;
        at += separator.len();
        let run = digits(after);
        if run.is_empty() {
            return None;
        }
        *number = run.parse().ok()?;
        at += run.len();
    }
    Some((at, numbers))
}

/// The name of a command mention: one to three words of 1 to 32 letters, numbers, `-` or `_` (Devanagari and Thai
/// count as letters), one space apart.
fn command_name(name: &str) -> bool {
    let words: Vec<&str> = name.split(' ').collect();
    (1..=3).contains(&words.len())
        && words.iter().all(|word| {
            (1..=32).contains(&word.chars().count())
                && word
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || is_indic_mark(c))
        })
}

/// Combining marks of the Devanagari and Thai blocks, which `\p{sc=Deva}` and `\p{sc=Thai}` take in.
fn is_indic_mark(c: char) -> bool {
    matches!(c, '\u{0900}'..='\u{097F}' | '\u{A8E0}'..='\u{A8FF}' | '\u{0E00}'..='\u{0E7F}')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Span>),
    Quote(Vec<Span>),
    Code {
        language: Option<String>,
        text: String,
        /// It stands in a quote, between its lines.
        quoted: bool,
    },
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Subtext(Vec<Span>),
    /// One list row. `number` is set when the list is ordered, which its first item decides.
    ListItem {
        depth: u8,
        number: Option<u32>,
        spans: Vec<Span>,
    },
}

/// `^ *(#{1,3})(?:\s+)((?!\s*#{1,3}\s)[^\n]+?)#*\s*(?:\n|$)`
fn heading(line: &str) -> Option<(u8, &str)> {
    let rest = line.trim_start_matches(' ');
    let hashes = rest.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=3).contains(&hashes) {
        return None;
    }
    let after = &rest[hashes..];
    let body = after.trim_start();
    if body.len() == after.len() || body.is_empty() {
        return None;
    }
    let lead = body.bytes().take_while(|byte| *byte == b'#').count();
    if (1..=3).contains(&lead) && body[lead..].starts_with(char::is_whitespace) {
        return None;
    }
    let text = body.trim_end().trim_end_matches('#').trim_end();
    (!text.is_empty()).then_some((hashes as u8, text))
}

/// `^ *-# +((?!-#)[^\n]+)(?:\n|$)`
fn subtext(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ').strip_prefix("-#")?;
    let body = rest.trim_start_matches(' ');
    (body.len() != rest.len() && !body.is_empty() && !body.starts_with("-#")).then_some(body.trim())
}

/// `( *)([*-]|\d+\.) +`
fn list_item(line: &str) -> Option<(usize, Option<u32>, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let rest = &line[indent..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (number, after) = if digits > 0 && rest[digits..].starts_with('.') {
        (rest[..digits].parse().ok(), &rest[digits + 1..])
    } else if rest.starts_with(['*', '-']) {
        (None, &rest[1..])
    } else {
        return None;
    };
    let body = after.trim_start_matches(' ');
    (body.len() != after.len() && !body.is_empty()).then_some((indent, number, body))
}

/// `^```(?:([a-z0-9_+\-.#]+?)\n)?\n*([^\n][^]*?)\n*```` (case-insensitive).
fn code_block(source: &str) -> Option<(Option<String>, String, usize)> {
    let after = source.strip_prefix("```")?;
    let end = after.find("```")?;
    let body = &after[..end];
    let (language, text) = match body.split_once('\n') {
        Some((first, rest))
            if !first.is_empty()
                && first
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_+-.#".contains(c)) =>
        {
            (Some(first.to_owned()), rest)
        }
        _ => (None, body),
    };
    let text = text.trim_start_matches('\n').trim_end_matches('\n');
    if text.is_empty() {
        return None;
    }
    let consumed = 3 + end + 3;
    Some((language, text.to_owned(), consumed))
}

/// How long the text is that `rest` starts with, and whether a code block follows it (the `codeBlock` rule of module
/// 605275 is not bound to the start of a line). It is the first line, and with it every line that marks or inline code
/// opened before run into: the rules of module 478676 match over line breaks.
fn text_extent(rest: &str) -> (usize, bool) {
    let line_end = |from: usize| rest[from..].find('\n').map_or(rest.len(), |found| from + found);
    let mut end = line_end(0);
    let mut at = 0;
    while at < end {
        let tail = &rest[at..];
        if tail.starts_with("```") && code_block(tail).is_some() {
            return (at, true);
        }
        at += if let Some(escaped) = tail.strip_prefix('\\') {
            1 + escaped.chars().next().map_or(0, char::len_utf8)
        } else if tail.starts_with('`') {
            inline_code(tail).map_or(1, |(length, _)| length)
        } else if tail.starts_with("https://") || tail.starts_with("http://") {
            // An address keeps its underscores.
            tail.find(char::is_whitespace).unwrap_or(tail.len())
        } else if let Some((mark, held, _)) = mark_at(rest, at) {
            mark * 2 + held
        } else {
            tail.chars().next().map_or(1, char::len_utf8)
        };
        if at > end {
            end = line_end(at);
        }
    }
    (end, false)
}

/// Adds the text `rest` starts with, up to the code block in it if there is one, and gives back what is left.
fn text_line<'a>(rest: &'a str, quoted: bool, blocks: &mut Vec<Block>) -> &'a str {
    let (end, fence) = text_extent(rest);
    if end > 0 || !fence {
        push_text(&rest[..end], quoted, blocks);
    }
    if fence {
        &rest[end..]
    } else {
        rest.get(end + 1..).unwrap_or("")
    }
}

/// Adds `text`, of one line or of the lines a mark runs over. A list between those lines keeps its bullets.
fn push_text(text: &str, quoted: bool, blocks: &mut Vec<Block>) {
    let spans = message_inline(text);
    if quoted {
        blocks.push(Block::Quote(spans));
        return;
    }
    let lines = if text.contains('\n') {
        split_lines(&spans)
    } else {
        Vec::new()
    };
    if !lines.iter().skip(1).any(|line| marked_item(line).is_some()) {
        blocks.push(Block::Paragraph(spans));
        return;
    }
    let mut held: Option<Vec<Span>> = None;
    for (at, line) in lines.into_iter().enumerate() {
        if at > 0
            && let Some(item) = marked_item(&line)
        {
            blocks.extend(held.take().map(Block::Paragraph));
            blocks.push(item);
        } else if let Some(held) = held.as_mut() {
            held.push(Span {
                text: "\n".into(),
                style: line.first().map_or(Style::default(), |span| span.style),
                kind: Kind::Text,
            });
            held.extend(line);
        } else {
            held = Some(line);
        }
    }
    blocks.extend(held.map(Block::Paragraph));
}

/// `spans` line by line.
fn split_lines(spans: &[Span]) -> Vec<Vec<Span>> {
    let mut lines = vec![Vec::new()];
    for span in spans {
        for (at, text) in span.text.split('\n').enumerate() {
            if at > 0 {
                lines.push(Vec::new());
            }
            if let Some(line) = lines.last_mut()
                && !text.is_empty()
            {
                line.push(Span {
                    text: text.to_owned(),
                    ..span.clone()
                });
            }
        }
    }
    lines
}

/// The list row a line of a longer text is.
fn marked_item(line: &[Span]) -> Option<Block> {
    let first = line.first()?;
    if first.kind != Kind::Text || first.style.code {
        return None;
    }
    let text: String = line.iter().map(|span| span.text.as_str()).collect();
    let (indent, number, body) = list_item(&text)?;
    let mark = text.len() - body.len();
    let after = first.text.get(mark..)?;
    let mut spans = line.to_vec();
    if after.is_empty() {
        spans.remove(0);
    } else {
        spans[0].text = after.to_owned();
    }
    let depth = (indent / 2).min(10) as u8;
    Some(Block::ListItem {
        depth,
        number: number.filter(|_| depth == 0),
        spans,
    })
}

/// Adds the code block `rest` starts with, if it does, and gives back what is left.
fn fenced<'a>(
    rest: &'a str,
    quoted: bool,
    fix_codeblock_gap: bool,
    blocks: &mut Vec<Block>,
) -> Option<&'a str> {
    let (language, text, consumed) = code_block(rest)?;
    blocks.push(Block::Code {
        language,
        text,
        quoted,
    });
    let left = &rest[consumed..];
    let left = left.strip_prefix('\n').unwrap_or(left);
    Some(if fix_codeblock_gap {
        left.strip_prefix('\n').unwrap_or(left)
    } else {
        left
    })
}

/// The lines of a quote, their marks taken off.
fn quote(text: &str, fix_codeblock_gap: bool, blocks: &mut Vec<Block>) {
    if !text.contains("```") {
        let mut rest = Some(text);
        while let Some(text) = rest {
            let (end, _) = text_extent(text);
            push_text(&text[..end], true, blocks);
            rest = text.get(end + 1..);
        }
        return;
    }
    let mut rest = text;
    while !rest.is_empty() {
        rest = fenced(rest, true, fix_codeblock_gap, blocks)
            .unwrap_or_else(|| text_line(rest, true, blocks));
    }
}

/// The text of a `> ` line.
fn quoted(line: &str) -> Option<&str> {
    line.trim_start_matches(' ').strip_prefix("> ")
}

pub fn parse(source: &str) -> Vec<Block> {
    parse_with(source, false)
}

/// Parses a message into blocks; when `fix_codeblock_gap` is true, also swallows an extra
/// trailing newline after closing a fenced code block (FixCodeblockGap).
pub fn parse_with(source: &str, fix_codeblock_gap: bool) -> Vec<Block> {
    parse_blocks(source, fix_codeblock_gap, true)
}

/// A scheduled event's description (`parseGuildEventDescription`, `GUILD_EVENT_RULES` of module 605275: the message
/// rules without `codeBlock`, `blockQuote` and `br`): a fence or a `> ` line stays text.
pub fn parse_guild_event(source: &str) -> Vec<Block> {
    parse_blocks(source, false, false)
}

fn parse_blocks(source: &str, fix_codeblock_gap: bool, quotes_and_code: bool) -> Vec<Block> {
    let source = source.replace("\r\n", "\n");
    let mut blocks = Vec::new();
    let mut rest = source.as_str();
    let mut list_ordered: Option<bool> = None;
    let mut list_number = 0;
    // An event description keeps its plain lines together as one text, so emphasis and inline code run across its
    // line breaks as the text rules of module 478676 do.
    let mut text: Option<String> = None;
    let spans: fn(&str) -> Vec<Span> = if quotes_and_code {
        message_inline
    } else {
        inline
    };
    let flush = |text: &mut Option<String>, blocks: &mut Vec<Block>| {
        if let Some(text) = text.take() {
            blocks.push(Block::Paragraph(inline(&text)));
        }
    };
    while !rest.is_empty() {
        if quotes_and_code && let Some(left) = fenced(rest, false, fix_codeblock_gap, &mut blocks) {
            rest = left;
            list_ordered = None;
            continue;
        }
        // What follows a code block in its line is text, whatever it looks like.
        let before = &source[..source.len() - rest.len()];
        if quotes_and_code && !before.is_empty() && !before.ends_with('\n') {
            rest = text_line(rest, false, &mut blocks);
            continue;
        }
        if quotes_and_code && let Some(quoted) = rest.strip_prefix(">>> ") {
            if !quoted.is_empty() {
                let quoted = quoted.strip_suffix('\n').unwrap_or(quoted);
                quote(quoted, fix_codeblock_gap, &mut blocks);
            }
            break;
        }
        let whole = rest;
        let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = next;
        if let Some((indent, number, body)) = list_item(line) {
            flush(&mut text, &mut blocks);
            // The first item decides the list; later items follow it whatever marker they use.
            let ordered = *list_ordered.get_or_insert(number.is_some());
            if ordered && indent == 0 {
                list_number = if list_number == 0 {
                    number.unwrap_or(1)
                } else {
                    list_number + 1
                };
            }
            let depth = (indent / 2).min(10) as u8;
            let number = (ordered && depth == 0).then_some(list_number);
            blocks.push(Block::ListItem {
                depth,
                number,
                spans: spans(body),
            });
            continue;
        }
        list_ordered = None;
        list_number = 0;
        if let Some((level, heading)) = heading(line) {
            flush(&mut text, &mut blocks);
            blocks.push(Block::Heading {
                level,
                spans: spans(heading),
            });
        } else if let Some(subtext) = subtext(line) {
            flush(&mut text, &mut blocks);
            blocks.push(Block::Subtext(spans(subtext)));
        } else if quotes_and_code && let Some(first) = quoted(line) {
            let mut text = first.to_owned();
            while !rest.is_empty() {
                let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
                let Some(line) = quoted(line) else { break };
                text.push('\n');
                text.push_str(line);
                rest = next;
            }
            quote(&text, fix_codeblock_gap, &mut blocks);
        } else if quotes_and_code {
            rest = text_line(whole, false, &mut blocks);
        } else if let Some(text) = text.as_mut() {
            text.push('\n');
            text.push_str(line);
        } else {
            text = Some(line.to_owned());
        }
    }
    flush(&mut text, &mut blocks);
    blocks
}

type Apply = fn(&mut Style);

/// Delimiters in match order: `__` before `_`. Stars have rules of their own (`stars`).
const MARKS: [(&str, Apply); 4] = [
    ("__", |style| style.underline = true),
    ("~~", |style| style.strike = true),
    ("||", |style| style.spoiler = true),
    ("_", |style| style.italic = true),
];

#[derive(Clone, Copy)]
struct Rules {
    mentions: bool,
    links: bool,
    /// `[label](address)` (the `link` rule, gated by `allowLinks` in module 694403); bare addresses stay links.
    masked: bool,
    /// Whether a code block counts, which is then drawn as inline code, and how the text of an `ansi` one is shown.
    fence: Option<fn(&str) -> Cow<'_, str>>,
    /// How many marks hold this text. Past `DEEPEST` they stay text: a message of nothing but stars would nest a
    /// thousand deep and run out of stack.
    depth: usize,
}

const DEEPEST: usize = 40;

const MESSAGE: Rules = Rules {
    mentions: true,
    links: true,
    masked: true,
    fence: None,
    depth: 0,
};

/// The spans of a message's line. A code block in it is held by something else (a heading, a list item, bold, a
/// spoiler) and becomes inline code there.
fn message_inline(source: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let rules = Rules {
        fence: Some(ansi::shown),
        ..MESSAGE
    };
    walk(source, Style::default(), rules, &mut spans);
    spans
}

pub fn inline(source: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    walk(source, Style::default(), MESSAGE, &mut spans);
    spans
}

/// The one line a reply or thread preview shows of a message (`parseInlineReply`, `INLINE_REPLY_RULES` of module
/// 605275: the message rules without `blockQuote` and `br`, with a code block drawn as inline code). Headings, lists
/// and quotes are not rules there, so their markers stay text; small text is one, and only its marker goes. The line is clamped to one line
/// (`.repliedTextContent_2i8Bfm { -webkit-line-clamp: 1 }` under `white-space: pre`), so only what comes before the
/// first line break shows. `masked_links` is `allowLinks`: off for a reply (module 234957), on for a thread's last
/// message (module 679636).
pub fn inline_reply(source: &str, masked_links: bool) -> Vec<Span> {
    first_line(inline_reply_spans(source, masked_links))
}

/// `parseInlineReply` under `white-space: nowrap` (such as MessagePeek's `.truncated` span): line breaks collapse to a
/// single space rather than cutting off the rest of the message.
pub fn inline_reply_nowrap(source: &str, masked_links: bool) -> Vec<Span> {
    collapse_newlines(inline_reply_spans(source, masked_links))
}

/// The source without the `-# ` of its small text lines (`subtext`, module 683412). A code block keeps its own.
fn without_subtext_markers(source: &str) -> String {
    let mut fenced = false;
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let small = (!fenced).then(|| subtext(line)).flatten();
        match small {
            Some(text) => {
                out.push_str(text);
                if line.ends_with('\n') {
                    out.push('\n');
                }
            }
            None => out.push_str(line),
        }
        fenced ^= line.matches("```").count() % 2 == 1;
    }
    out
}

fn inline_reply_spans(source: &str, masked_links: bool) -> Vec<Span> {
    let source = without_subtext_markers(&source.replace("\r\n", "\n"));
    let rules = Rules {
        masked: masked_links,
        fence: Some(ansi::strip),
        ..MESSAGE
    };
    let mut spans = Vec::new();
    walk(&source, Style::default(), rules, &mut spans);
    spans
}

/// Collapses runs of ASCII whitespace containing a newline into a single space, matching CSS `white-space: nowrap`.
fn collapse_newlines(spans: Vec<Span>) -> Vec<Span> {
    let mut out = Vec::with_capacity(spans.len());
    for mut span in spans {
        if span.text.contains('\n') {
            let mut collapsed = String::with_capacity(span.text.len());
            let mut chars = span.text.chars().peekable();
            while let Some(ch) = chars.next() {
                if matches!(ch, ' ' | '\t' | '\n') {
                    let mut run = String::new();
                    run.push(ch);
                    let mut has_newline = ch == '\n';
                    while let Some(&next) = chars.peek() {
                        if matches!(next, ' ' | '\t' | '\n') {
                            run.push(next);
                            if next == '\n' {
                                has_newline = true;
                            }
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if has_newline {
                        collapsed.push(' ');
                    } else {
                        collapsed.push_str(&run);
                    }
                } else {
                    collapsed.push(ch);
                }
            }
            span.text = collapsed;
        }
        out.push(span);
    }
    out
}

/// The spans up to the first line break.
fn first_line(spans: Vec<Span>) -> Vec<Span> {
    let mut out = Vec::new();
    for mut span in spans {
        if let Some(cut) = span.text.find('\n') {
            span.text.truncate(cut);
            if !span.text.is_empty() {
                out.push(span);
            }
            break;
        }
        out.push(span);
    }
    out
}

/// `parseEmbedTitle` / `parseEmbedTitleWithoutLinks` (`EMBED_TITLE_RULES`, modules 605275, 46054 and 679636):
/// inline markdown without `@user`, `<@&role>` or `@everyone`/`@here`, and without links when `!allow_links`.
pub fn embed_title(source: &str, allow_links: bool) -> Vec<Span> {
    let mut spans = Vec::new();
    walk(
        source,
        Style::default(),
        Rules {
            mentions: false,
            links: allow_links,
            masked: allow_links,
            fence: None,
            depth: 0,
        },
        &mut spans,
    );
    spans
}

fn push(text: &str, style: Style, spans: &mut Vec<Span>) {
    if text.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last) if last.style == style && last.kind == Kind::Text => last.text.push_str(text),
        _ => spans.push(Span {
            text: text.to_owned(),
            style,
            kind: Kind::Text,
        }),
    }
}

fn digits(text: &str) -> &str {
    &text[..text.bytes().take_while(u8::is_ascii_digit).count()]
}

/// `<@123>`, `<@!123>`, `<@&123>`, `<#123>`, `<:name:123>`, `<a:name:123>`, `<t:123>`, `<t:123:R>`.
fn angle_token(rest: &str, mentions: bool) -> Option<(usize, Kind, String)> {
    let body = rest.strip_prefix('<')?;
    let end = body.find('>')?;
    let inner = &body[..end];
    let consumed = end + 2;
    let raw = rest[..consumed].to_owned();
    let whole_number = |text: &str| {
        (!text.is_empty() && digits(text).len() == text.len())
            .then(|| text.parse().ok())
            .flatten()
    };
    if mentions {
        if let Some(id) = inner.strip_prefix("@$").and_then(whole_number) {
            return Some((consumed, Kind::Game(id), raw));
        }
        if let Some(id) = inner.strip_prefix("@&").and_then(whole_number) {
            return Some((consumed, Kind::Role(id), raw));
        }
        if let Some(id) = inner
            .strip_prefix("@!")
            .or(inner.strip_prefix('@'))
            .and_then(whole_number)
        {
            return Some((consumed, Kind::User(id), raw));
        }
    }
    if let Some(id) = inner.strip_prefix('#').and_then(whole_number) {
        return Some((consumed, Kind::Channel(id), raw));
    }
    // `^<sound:(\d+):(\d+)>`
    if let Some((guild, id)) = inner
        .strip_prefix("sound:")
        .and_then(|sound| sound.split_once(':'))
        .and_then(|(guild, id)| Some((whole_number(guild)?, whole_number(id)?)))
    {
        return Some((consumed, Kind::Sound { guild, id }, raw));
    }
    if let Some((name, id)) = inner
        .strip_prefix('/')
        .and_then(|command| command.rsplit_once(':'))
        .filter(|(name, _)| command_name(name))
        .and_then(|(name, id)| Some((name, whole_number(id)?)))
    {
        let name = name.to_owned();
        return Some((consumed, Kind::Command { name, id }, raw));
    }
    if let Some(stamp) = inner.strip_prefix("t:") {
        let (time, format) = stamp
            .split_once(':')
            .map_or((stamp, 'f'), |(time, format)| {
                (time, format.chars().next().unwrap_or('f'))
            });
        let valid = "tTdDfFR".contains(format) && !stamp.ends_with(':');
        return (valid
            && digits(time.trim_start_matches('-')).len() == time.trim_start_matches('-').len())
        .then(|| time.parse().ok())
        .flatten()
        .map(|unix| (consumed, Kind::Timestamp { unix, format }, raw));
    }
    let (animated, emoji) = match inner.strip_prefix("a:") {
        Some(rest) => (true, rest),
        None => (false, inner.strip_prefix(':')?),
    };
    let (name, id) = emoji.split_once(':')?;
    let id = whole_number(id)?;
    let valid = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| {
        let name = name.to_owned();
        (consumed, Kind::Emoji { name, id, animated }, raw)
    })
}

/// `<https://...>`, `<http://...>`, `<steam://...>` (`autolink` rule of module 605275).
fn autolink(rest: &str) -> Option<(usize, &str)> {
    let body = rest.strip_prefix('<')?;
    let end = body.find('>')?;
    let inner = &body[..end];
    if inner.chars().any(char::is_whitespace) || inner.contains('<') {
        return None;
    }
    let scheme = ["https://", "http://", "steam://"]
        .iter()
        .find(|scheme| inner.starts_with(**scheme))?;
    (!inner[scheme.len()..].is_empty()).then_some((end + 2, inner))
}

/// `^((?:https?|steam):\/\/[^\s<]+[^<.,:;"'\]\s])`
fn url(rest: &str) -> Option<usize> {
    let scheme = ["https://", "http://", "steam://"]
        .iter()
        .find(|scheme| rest.starts_with(**scheme))?;
    let body = &rest[scheme.len()..];
    let run = body
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(body.len());
    let trimmed = body[..run].trim_end_matches(['.', ',', ':', ';', '"', '\'', ']']);
    (!trimmed.is_empty()).then_some(scheme.len() + trimmed.len())
}

/// `[label](url)` or `[label](url "title")` with an http or https target (modules 46054 and 605275).
fn masked_link(rest: &str) -> Option<(usize, &str, &str)> {
    let body = rest.strip_prefix('[')?;
    let mut depth = 1usize;
    let mut index = 0;
    while index < body.len() {
        let ch = body[index..].chars().next()?;
        if ch == '\\' {
            let escaped = body[index + 1..].chars().next().map_or(0, char::len_utf8);
            index += 1 + escaped;
            continue;
        }
        if ch == '[' {
            depth += 1;
        } else if ch == ']' {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        index += ch.len_utf8();
    }
    if depth != 0 {
        return None;
    }
    let label = &body[..index];
    if label.trim().is_empty() {
        return None;
    }
    let after_label = body[index + 1..].strip_prefix('(')?;
    let trimmed = after_label.trim_start();
    let lead_ws = after_label.len() - trimmed.len();
    let (address, url_consumed, tail) = if let Some(angled) = trimmed.strip_prefix('<') {
        let gt = angled.find('>')?;
        (&angled[..gt], 1 + gt + 1, &angled[gt + 1..])
    } else {
        let mut parens = 0usize;
        let mut at = 0;
        while at < trimmed.len() {
            let ch = trimmed[at..].chars().next()?;
            if ch.is_whitespace() || (ch == ')' && parens == 0) {
                break;
            }
            if ch == '\\' {
                let escaped = trimmed[at + 1..].chars().next().map_or(0, char::len_utf8);
                at += 1 + escaped;
                continue;
            }
            if ch == '(' {
                parens += 1;
            } else if ch == ')' {
                parens -= 1;
            }
            at += ch.len_utf8();
        }
        (&trimmed[..at], at, &trimmed[at..])
    };
    let tail_trimmed = tail.trim_start();
    let mid_ws = tail.len() - tail_trimmed.len();
    let close_in_after = if tail_trimmed.starts_with(')') {
        lead_ws + url_consumed + mid_ws + 1
    } else if mid_ws > 0 && tail_trimmed.starts_with(['"', '\'']) {
        let quote = tail_trimmed.chars().next()?;
        let inner = &tail_trimmed[quote.len_utf8()..];
        let mut pos = 0;
        let mut found = None;
        while pos < inner.len() {
            let ch = inner[pos..].chars().next()?;
            if ch == '\\' {
                let escaped = inner[pos + 1..].chars().next().map_or(0, char::len_utf8);
                pos += 1 + escaped;
                continue;
            }
            if ch == quote {
                let rest_after = &inner[pos + quote.len_utf8()..];
                let rest_trimmed = rest_after.trim_start();
                if rest_trimmed.starts_with(')') {
                    let trail_ws = rest_after.len() - rest_trimmed.len();
                    found = Some(
                        lead_ws
                            + url_consumed
                            + mid_ws
                            + quote.len_utf8()
                            + pos
                            + quote.len_utf8()
                            + trail_ws
                            + 1,
                    );
                    break;
                }
            }
            pos += ch.len_utf8();
        }
        found?
    } else {
        return None;
    };
    let valid = (address.starts_with("https://") || address.starts_with("http://"))
        && !address.chars().any(char::is_whitespace);
    valid.then_some((1 + index + 2 + close_in_after, label, address))
}

/// `iz(dn(ast, c))` of module 448767 over a message's top-level nodes (`hideSimpleEmbedContent` of module 354777):
/// the content is one link and nothing else, as a bare `http(s)` address, one in angle brackets, or a masked link
/// (`[label](url)`, the form a custom emoji sent as a picture link takes).
pub fn is_lone_link(source: &str) -> bool {
    let content = source.trim();
    if let Some((consumed, _, _)) = masked_link(content) {
        return consumed == content.len();
    }
    let link = content
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(content);
    !link.is_empty()
        && !link.contains(char::is_whitespace)
        && !link.contains(['<', '>'])
        && (link.starts_with("https://") || link.starts_with("http://"))
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `inlineCode` of module 478676, `^(`+)([\s\S]*?[^`])\1(?!`)`: the opening run, backtracking to a shorter one when a
/// longer finds no close, then the first run of exactly that length. The backticks a shorter one leaves over are part of
/// the code. The length matched and the code.
fn inline_code(rest: &str) -> Option<(usize, &str)> {
    let bytes = rest.as_bytes();
    let run_at = |at: usize| bytes[at..].iter().take_while(|byte| **byte == b'`').count();
    let opening = run_at(0);
    let mut at = opening;
    // The longest run no longer than the opening one, and where it is.
    let mut close = (0, 0);
    while close.0 < opening
        && let Some(found) = rest[at..].find('`')
    {
        let start = at + found;
        let length = run_at(start);
        if length <= opening && length > close.0 {
            close = (length, start);
        }
        at = start + length;
    }
    let (length, start) = close;
    (length > 0).then(|| (start + length, &rest[length..start]))
}

/// The first closing mark with text before it. As in the original `__(?!_)`, a closer cannot be followed by more of
/// its own character, `~~` cannot be followed by `_`, and `_` emphasis requires a word boundary after the closing `_`
/// (`^\b_..._\b` in module 478676).
fn closing(body: &str, mark: &str) -> Option<usize> {
    let repeat = mark.chars().next()?;
    let mut from = 0;
    while let Some(found) = body[from..].find(mark) {
        let end = from + found;
        let after = &body[end + mark.len()..];
        let blocked = after.starts_with(repeat)
            || (mark == "~~" && after.starts_with('_'))
            || (mark == "_" && after.chars().next().is_some_and(is_word_char));
        if end > 0 && !blocked {
            return Some(end);
        }
        from = end + repeat.len_utf8();
    }
    None
}

/// How long the text of an `em` that opens before `body` is:
/// `^\*(?=\S)((?:\*\*|\\[\s\S]|\s+(?:\\[\s\S]|[^\s\*\\]|\*\*)|[^\s\*\\])+?)\*(?!\*)` (module 478676). A pair of stars
/// inside is text of the `em`, blanks need something other than one star after them.
fn italic_stars(body: &str) -> Option<usize> {
    if body.starts_with(char::is_whitespace) {
        return None;
    }
    let mut at = 0;
    loop {
        let rest = &body[at..];
        let blank = rest.len() - rest.trim_start().len();
        let after = &rest[blank..];
        let mut chars = after.chars();
        at += blank
            + match (chars.next()?, chars.next()) {
                ('*', Some('*')) => 2,
                ('*', _) => return (blank == 0 && at > 0).then_some(at),
                ('\\', next) => 1 + next?.len_utf8(),
                (first, _) => first.len_utf8(),
            };
    }
}

/// How long the text of a `strong` that opens before `body` is: `^\*\*((?:\\[\s\S]|[^\\])+?)\*\*(?!\*)`.
fn bold_stars(body: &str) -> Option<usize> {
    let mut at = 0;
    loop {
        let rest = &body[at..];
        if at > 0 && rest.starts_with("**") && !rest.starts_with("***") {
            return Some(at);
        }
        let mut chars = rest.chars();
        at += match chars.next()? {
            '\\' => 1 + chars.next()?.len_utf8(),
            first => first.len_utf8(),
        };
    }
}

/// `em` and `strong` have the same order, and the longer match wins (their `quality`).
fn stars(rest: &str) -> Option<(usize, usize, Apply)> {
    let italic = rest.strip_prefix('*').and_then(italic_stars);
    let bold = rest.strip_prefix("**").and_then(bold_stars);
    match (italic, bold) {
        (Some(italic), Some(bold)) if italic + 2 < bold + 4 => {
            Some((2, bold, |style| style.bold = true))
        }
        (Some(italic), _) => Some((1, italic, |style| style.italic = true)),
        (None, Some(bold)) => Some((2, bold, |style| style.bold = true)),
        (None, None) => None,
    }
}

/// The mark that opens at byte `at` of `source` and closes again: its length, that of the text it holds, and what it does.
fn mark_at(source: &str, at: usize) -> Option<(usize, usize, Apply)> {
    if source[at..].starts_with('*') {
        return stars(&source[at..]);
    }
    MARKS.iter().find_map(|(mark, apply)| {
        if *mark == "_" && source[..at].chars().next_back().is_some_and(is_word_char) {
            return None;
        }
        let body = source[at..].strip_prefix(mark)?;
        if *mark == "_" && body.starts_with('_') {
            return None;
        }
        Some((mark.len(), closing(body, mark)?, *apply))
    })
}

/// Module 258072, by hand: `^https://(?:[A-Za-z0-9-]+\.)*(?:(?:media|images)S\.discordapp\.net|cdnS\.discordapp\.com)`
/// `/(?:attachments|ephemeral-attachments)/\d+/\d+/([A-Za-z0-9._-]*[A-Za-z0-9_-])(?:[?][a-zA-Z0-9?&=_-]*)?` with
/// `S = (?:-[A-Za-z0-9]+)?`. The length matched and the file name.
pub fn attachment_link(text: &str) -> Option<(usize, &str)> {
    let rest = text.strip_prefix("https://")?;
    let host_end = rest.find('/')?;
    let host = &rest[..host_end];
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    // `name` or `name-<alphanumerics>`.
    let service = |label: &str, names: &[&str]| {
        names.iter().any(|name| {
            label.strip_prefix(name).is_some_and(|tail| {
                tail.is_empty()
                    || tail.strip_prefix('-').is_some_and(|sub| {
                        !sub.is_empty() && sub.bytes().all(|byte| byte.is_ascii_alphanumeric())
                    })
            })
        })
    };
    let [prefix @ .., service_label, domain, tld] = labels.as_slice() else {
        return None;
    };
    let known = *domain == "discordapp"
        && match *tld {
            "net" => service(service_label, &["media", "images"]),
            "com" => service(service_label, &["cdn"]),
            _ => false,
        };
    if !known || !prefix.iter().all(|label| label_ok(label)) {
        return None;
    }
    let path = &rest[host_end + 1..];
    let path = path
        .strip_prefix("attachments/")
        .or_else(|| path.strip_prefix("ephemeral-attachments/"))?;
    let mut at = text.len() - path.len();
    for _ in 0..2 {
        let digits = text[at..].bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || text.as_bytes().get(at + digits) != Some(&b'/') {
            return None;
        }
        at += digits + 1;
    }
    let run = text[at..]
        .bytes()
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        .count();
    // The name ends on a character other than a dot.
    let name = text[at..at + run].trim_end_matches('.');
    if name.is_empty() {
        return None;
    }
    let mut end = at + name.len();
    if name.len() == run && text[end..].starts_with('?') {
        end += 1 + text[end + 1..]
            .bytes()
            .take_while(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'?' | b'&' | b'=' | b'_' | b'-')
            })
            .count();
    }
    Some((end, name))
}

fn everyone_here_prefix(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    let length = if rest.starts_with("@everyone") {
        9
    } else if rest.starts_with("@here") {
        5
    } else {
        return None;
    };
    let prev = source[..at].chars().next_back();
    let next = rest[length..].chars().next();
    let valid_boundary = |c: char| !c.is_alphanumeric() && c != '_';
    if prev.is_some_and(|c| !valid_boundary(c)) || next.is_some_and(|c| !valid_boundary(c)) {
        return None;
    }
    Some(length)
}

/// `emoji` rule of module 605275 (`EMOJI_NAME_AND_DIVERSITY_RE` of module 7584:
/// `/^:([^\s:]+?(?:::skin-tone-\d)?):/`).
fn emoji_shortcode(rest: &str) -> Option<(usize, &'static str)> {
    let body = rest.strip_prefix(':')?;
    let end = body.find(|c: char| c == ':' || c.is_whitespace())?;
    if end == 0 || !body[end..].starts_with(':') {
        return None;
    }
    let mut close = end;
    if let Some(after) = body[end..].strip_prefix("::skin-tone-") {
        let mut chars = after.chars();
        if chars.next().is_some_and(|c| c.is_ascii_digit()) && chars.next() == Some(':') {
            close = end + "::skin-tone-".len() + 1;
        }
    }
    let name = &body[..close];
    let emoji = dc_tokens::emoji_by_name(name)?;
    Some((1 + close + 1, emoji.surrogates))
}

fn walk(source: &str, style: Style, rules: Rules, spans: &mut Vec<Span>) {
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        if let Some(next) = rest.strip_prefix('\\')
            && let Some(escaped) = next.chars().next().filter(|c| !c.is_alphanumeric())
        {
            push(&escaped.to_string(), style, spans);
            at += 1 + escaped.len_utf8();
            continue;
        }
        if let Some((consumed, id, item)) = static_route(rest) {
            for part in [Part::Before, Part::Chevron, Part::Main] {
                spans.push(Span {
                    text: rest[..consumed].to_owned(),
                    style,
                    kind: Kind::StaticRoute {
                        id: id.clone(),
                        item,
                        part,
                    },
                });
            }
            at += consumed;
            continue;
        }
        if rules.links
            && let Some((consumed, target)) = autolink(rest)
        {
            spans.push(Span {
                text: target.to_owned(),
                style,
                kind: Kind::Link(target.to_owned()),
            });
            at += consumed;
            continue;
        }
        if let Some((consumed, kind, text)) = angle_token(rest, rules.mentions) {
            spans.push(Span { text, style, kind });
            at += consumed;
            continue;
        }
        if rules.mentions
            && let Some(length) = everyone_here_prefix(source, at)
        {
            spans.push(Span {
                text: rest[..length].to_owned(),
                style,
                kind: Kind::Everyone,
            });
            at += length;
            continue;
        }
        if rules.links
            && rules.masked
            && let Some((consumed, label, address)) = masked_link(rest)
        {
            let mut inner_spans = Vec::new();
            walk(
                label,
                style,
                Rules {
                    mentions: rules.mentions,
                    links: false,
                    masked: false,
                    fence: rules.fence,
                    depth: rules.depth + 1,
                },
                &mut inner_spans,
            );
            if inner_spans.is_empty() {
                spans.push(Span {
                    text: label.to_owned(),
                    style,
                    kind: Kind::Link(address.to_owned()),
                });
            } else {
                for mut span in inner_spans {
                    if span.kind == Kind::Text {
                        span.kind = Kind::Link(address.to_owned());
                    }
                    spans.push(span);
                }
            }
            at += consumed;
            continue;
        }
        // `attachmentLink` comes just before `url` (order `url.order - .5`).
        if rules.links
            && let Some((length, name)) = attachment_link(rest)
        {
            spans.push(Span {
                text: name.to_owned(),
                style,
                kind: Kind::AttachmentLink(rest[..length].to_owned()),
            });
            at += length;
            continue;
        }
        // `channelOrMessageUrl` and `mediaPostLink` share `attachmentLink`'s order and follow it by name.
        if rules.links
            && let Some((length, guild, channel, message)) = channel_or_message_url(rest)
        {
            let text = rest[..length].to_owned();
            match channel {
                Some(channel) => {
                    for part in [Part::Before, Part::Chevron, Part::Main] {
                        spans.push(Span {
                            text: text.clone(),
                            style,
                            kind: Kind::ChannelUrl {
                                guild,
                                channel,
                                message,
                                thread: None,
                                part,
                            },
                        });
                    }
                }
                // `G`: a link to a server alone stays a link.
                None => spans.push(Span {
                    text: text.clone(),
                    style,
                    kind: Kind::Link(text),
                }),
            }
            at += length;
            continue;
        }
        if rules.links
            && let Some((length, [guild, channel, thread, message])) = media_post_url(rest)
        {
            let text = rest[..length].to_owned();
            for part in [Part::Before, Part::Chevron, Part::Main] {
                spans.push(Span {
                    text: text.clone(),
                    style,
                    kind: Kind::ChannelUrl {
                        guild: Some(guild),
                        channel,
                        message: Some(message),
                        thread: Some(thread),
                        part,
                    },
                });
            }
            at += length;
            continue;
        }
        if rules.links
            && let Some(length) = url(rest)
        {
            spans.push(Span {
                text: rest[..length].to_owned(),
                style,
                kind: Kind::Link(rest[..length].to_owned()),
            });
            at += length;
            continue;
        }
        if let Some(length) = dc_tokens::emoji_prefix(rest) {
            spans.push(Span {
                text: rest[..length].to_owned(),
                style,
                kind: Kind::Unicode,
            });
            at += length;
            continue;
        }
        if let Some(ansi_text) = rules.fence
            && let Some((language, text, length)) = code_block(rest)
        {
            let ansi = language.is_some_and(|name| name.eq_ignore_ascii_case("ansi"));
            spans.push(Span {
                text: if ansi {
                    ansi_text(&text).into_owned()
                } else {
                    text
                },
                style: Style {
                    code: true,
                    ..style
                },
                kind: Kind::Text,
            });
            at += length;
            continue;
        }
        if rest.starts_with('`') {
            match inline_code(rest) {
                Some((length, code)) => {
                    push(
                        code,
                        Style {
                            code: true,
                            ..style
                        },
                        spans,
                    );
                    at += length;
                }
                // The text rule takes the one backtick; a shorter run may open at the next.
                None => {
                    push("`", style, spans);
                    at += 1;
                }
            }
            continue;
        }
        if let Some((length, surrogates)) = emoji_shortcode(rest) {
            spans.push(Span {
                text: surrogates.to_owned(),
                style,
                kind: Kind::Unicode,
            });
            at += length;
            continue;
        }
        if rules.depth < DEEPEST
            && let Some((length, end, apply)) = mark_at(source, at)
        {
            let inner = &rest[length..length + end];
            let mut nested = style;
            apply(&mut nested);
            let rules = Rules {
                depth: rules.depth + 1,
                ..rules
            };
            walk(inner, nested, rules, spans);
            at += length * 2 + end;
            continue;
        }
        let character = rest.chars().next().unwrap_or(' ');
        push(&rest[..character.len_utf8()], style, spans);
        at += character.len_utf8();
    }
}

/// Jumbo rule from module 354777: nothing but emoji and whitespace, and at most 30 of them.
pub fn is_jumbo(spans: &[Span]) -> bool {
    let emoji = |span: &&Span| matches!(span.kind, Kind::Unicode | Kind::Emoji { .. });
    let only_emoji = spans
        .iter()
        .all(|span| emoji(&span) || (span.kind == Kind::Text && span.text.trim().is_empty()));
    only_emoji && (1..=30).contains(&spans.iter().filter(emoji).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_backticks_delimit_inline_code_and_keep_inner_single_ticks() {
        assert_eq!(inline("``hello``"), inline("`hello`"));
        let spans = inline("``a `b` **c**`` and `hello2`");
        assert_eq!(spans[0].text, "a `b` **c**");
        assert!(spans[0].style.code);
        assert_eq!(spans[2].text, "hello2");
        assert!(spans[2].style.code);
    }

    #[test]
    fn unicode_emoji_become_their_own_spans() {
        let spans = inline("hi \u{1f600} there");
        assert_eq!(spans[1].kind, Kind::Unicode);
        assert_eq!(spans[2].text, " there");
    }

    /// Module 113051 `ds`: `<sound:guild:id>`, both numbers; the span keeps the token as its text.
    #[test]
    fn a_soundmoji_token_becomes_a_sound_span() {
        let spans = inline("play <sound:0:1234> now");
        assert_eq!(spans[1].kind, Kind::Sound { guild: 0, id: 1234 });
        assert_eq!(spans[1].text, "<sound:0:1234>");
        assert_eq!(spans[2].text, " now");
        for raw in ["<sound:0:>", "<sound:1>", "<sound:1:2:3>", "<sounds:1:2>"] {
            assert!(
                inline(raw).iter().all(|span| span.kind == Kind::Text),
                "{raw} is no soundmoji"
            );
        }
        // No soundmoji either, but `:a:` in it is the emoji of that name.
        let kinds: Vec<Kind> = inline("<sound:a:1>")
            .into_iter()
            .map(|span| span.kind)
            .collect();
        assert_eq!(kinds, vec![Kind::Text, Kind::Unicode, Kind::Text]);
    }

    /// Unicode 17 emoji between joined and toned sequences split into the runs `findInlineEmojisFromSurrogates` of
    /// module 7584 makes of the same text with module 13474 of build 685495.
    #[test]
    fn unicode_17_emoji_split_like_module_7584() {
        let bunny = "\u{1f9d1}\u{1f3fb}\u{200d}\u{1f430}\u{200d}\u{1f9d1}\u{1f3fc}";
        let ballet = "\u{1f9d1}\u{1f3fd}\u{200d}\u{1fa70}";
        let wrestling = "\u{1f468}\u{1f3ff}\u{200d}\u{1faef}\u{200d}\u{1f468}\u{1f3fb}";
        let text = format!("hi \u{1faea}{bunny} x {ballet}{wrestling}\u{1facd}!");
        let spans: Vec<(Kind, String)> = inline(&text)
            .into_iter()
            .map(|span| (span.kind, span.text))
            .collect();
        let expected: Vec<(Kind, String)> = [
            (Kind::Text, "hi "),
            (Kind::Unicode, "\u{1faea}"),
            (Kind::Unicode, bunny),
            (Kind::Text, " x "),
            (Kind::Unicode, ballet),
            (Kind::Unicode, wrestling),
            (Kind::Unicode, "\u{1facd}"),
            (Kind::Text, "!"),
        ]
        .into_iter()
        .map(|(kind, text)| (kind, text.to_owned()))
        .collect();
        assert_eq!(spans, expected);
        assert!(is_jumbo(&inline(&format!(
            "\u{1faea}\u{1fac8}\u{1facd}\u{1fa8a}\u{1fa8e}{ballet}"
        ))));
    }

    #[test]
    fn jumbo_needs_only_emoji_and_at_most_thirty() {
        assert!(is_jumbo(&inline("\u{1f600}\u{1f525}")));
        assert!(is_jumbo(&inline("\u{1f600} <:a:1>")));
        assert!(!is_jumbo(&inline("hi \u{1f600}")));
        assert!(!is_jumbo(&inline("")));
        assert!(!is_jumbo(&inline(&"\u{1f600}".repeat(31))));
        assert!(is_jumbo(&inline(&"\u{1f600}".repeat(30))));
    }

    fn styled(spans: &[Span]) -> Vec<(&str, Style)> {
        spans
            .iter()
            .map(|span| (span.text.as_str(), span.style))
            .collect()
    }

    fn kinds(source: &str) -> Vec<Kind> {
        inline(source)
            .into_iter()
            .map(|span| span.kind)
            .filter(|kind| *kind != Kind::Text)
            .collect()
    }

    /// The commandMention rule of module 605275: up to three words before the id.
    #[test]
    fn command_mentions_take_up_to_three_words() {
        assert_eq!(
            kinds("use </ping:12> or </role add user:34>"),
            [
                Kind::Command {
                    name: "ping".into(),
                    id: 12
                },
                Kind::Command {
                    name: "role add user".into(),
                    id: 34
                },
            ]
        );
        assert!(kinds("</a b c d:1>").is_empty());
        assert!(kinds("</ping:x>").is_empty());
        assert!(kinds("</:1>").is_empty());
        assert!(kinds("</two  spaces:1>").is_empty());
        assert!(kinds(&format!("</{}:1>", "a".repeat(33))).is_empty());
    }

    #[test]
    fn plain_text_stays_one_span() {
        assert_eq!(
            styled(&inline("hello there")),
            [("hello there", Style::default())]
        );
    }

    #[test]
    fn fixture_line_splits_into_styled_spans() {
        let spans = inline("**bold** *italic* __underline__ ~~strike~~ `code`");
        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "bold",
                " ",
                "italic",
                " ",
                "underline",
                " ",
                "strike",
                " ",
                "code"
            ]
        );
        assert!(spans[0].style.bold);
        assert!(spans[2].style.italic);
        assert!(spans[4].style.underline);
        assert!(spans[6].style.strike);
        assert!(spans[8].style.code);
    }

    #[test]
    fn styles_nest() {
        let spans = inline("**a *b***");
        assert!(
            spans
                .iter()
                .any(|span| span.style.bold && span.style.italic)
        );
    }

    /// What the rules of module 478676 make of runs of stars (bold `b`, italic `i`, underline `u`).
    #[test]
    fn runs_of_stars_pair_like_the_original() {
        let shown = |source: &str| -> String {
            inline(source)
                .iter()
                .map(|span| {
                    let mut marks = String::new();
                    for (on, mark) in [
                        (span.style.bold, 'b'),
                        (span.style.italic, 'i'),
                        (span.style.underline, 'u'),
                    ] {
                        if on {
                            marks.push(mark);
                        }
                    }
                    format!("[{marks}:{}]", span.text)
                })
                .collect()
        };
        for (source, expected) in [
            ("***K\u{fc}t\u{fc}k******__7P__***", "[bi:K\u{fc}t\u{fc}k**][iu:7P][i:**]"),
            ("***a***", "[bi:a]"),
            ("***a** b*", "[bi:a][i: b]"),
            ("***a* b**", "[bi:a][b: b]"),
            ("* a*", "[:* a*]"),
            ("*a *", "[:*a *]"),
            ("*a * b*", "[:*a * b*]"),
            ("*a ** b*", "[i:a ** b]"),
            ("**a**b**", "[b:a][:b**]"),
            ("****a****", "[b:a]"),
            ("***", "[:***]"),
            ("****", "[i:**]"),
            ("*****", "[b:*]"),
            ("**a*", "[:*][i:a]"),
            ("*a**", "[:*a**]"),
            (r"**a\** b**", "[b:a** b]"),
            (r"*a\* b*", "[i:a* b]"),
            ("***a******b***", "[bi:a**][i:b**]"),
            ("**\na**", "[b:\na]"),
            ("** **", "[b: ]"),
            ("a*b*c", "[:a][i:b][:c]"),
            ("**a***", "[b:a*]"),
            ("*a***b**c*", "[i:a**][:b*][i:c]"),
        ] {
            assert_eq!(shown(source), expected, "{source}");
        }
    }

    #[test]
    fn a_message_of_marks_alone_does_not_nest_without_end() {
        for source in ["*".repeat(4000), "||".repeat(2000), "**a ".repeat(1000), "* ".repeat(2000)] {
            assert!(!inline(&source).is_empty());
        }
    }

    #[test]
    fn unmatched_marks_are_literal() {
        assert_eq!(styled(&inline("2 * 3")), [("2 * 3", Style::default())]);
    }

    #[test]
    fn escapes_remove_the_mark() {
        assert_eq!(
            styled(&inline(r"\*not italic\*")),
            [("*not italic*", Style::default())]
        );
    }

    #[test]
    fn code_keeps_marks_literal() {
        assert_eq!(inline("`**x**`")[0].text, "**x**");
    }

    #[test]
    fn strike_cannot_close_before_an_underscore() {
        assert!(!inline("~~a~~_ b")[0].style.strike);
    }

    #[test]
    fn underscore_italics_require_word_boundaries() {
        let italic = Style {
            italic: true,
            ..Style::default()
        };
        let underline = Style {
            underline: true,
            ..Style::default()
        };
        let both = Style {
            italic: true,
            underline: true,
            ..Style::default()
        };

        for plain in [
            "nome_do_arquivo",
            "snake_case_name",
            "a_b_c",
            "ação_de_arquivo",
            "_foo_bar",
            "foo_bar_",
            "__foo_",
        ] {
            assert_eq!(styled(&inline(plain)), [(plain, Style::default())], "{plain}");
        }

        assert_eq!(styled(&inline("_text_")), [("text", italic)]);
        assert_eq!(
            styled(&inline("hello _text_ there")),
            [
                ("hello ", Style::default()),
                ("text", italic),
                (" there", Style::default()),
            ]
        );
        assert_eq!(
            styled(&inline("(_text_)")),
            [
                ("(", Style::default()),
                ("text", italic),
                (")", Style::default()),
            ]
        );
        assert_eq!(styled(&inline("_foo_bar_")), [("foo_bar", italic)]);
        assert_eq!(styled(&inline("__text__")), [("text", underline)]);
        assert_eq!(styled(&inline("___text___")), [("text", both)]);
        assert_eq!(
            styled(&inline("a*b*c")),
            [
                ("a", Style::default()),
                ("b", italic),
                ("c", Style::default()),
            ]
        );
        assert_eq!(
            styled(&inline("a__b__c")),
            [
                ("a", Style::default()),
                ("b", underline),
                ("c", Style::default()),
            ]
        );
    }

    #[test]
    fn multibyte_text_is_safe() {
        assert_eq!(inline("çığ **öş** ü")[1].text, "öş");
    }

    #[test]
    fn mentions_parse_to_their_ids() {
        assert_eq!(kinds("<@12>"), [Kind::User(12)]);
        assert_eq!(kinds("<@!12>"), [Kind::User(12)]);
        assert_eq!(kinds("<@&34>"), [Kind::Role(34)]);
        assert_eq!(kinds("<#56>"), [Kind::Channel(56)]);
        assert_eq!(kinds("<@$789>"), [Kind::Game(789)]);
        assert_eq!(kinds("hi @everyone-free"), [Kind::Everyone]);
        assert_eq!(kinds("@here"), [Kind::Everyone]);
    }

    #[test]
    fn broken_tokens_stay_text() {
        assert!(kinds("<@abc> <#> <@&> <t:x>").is_empty());
    }

    #[test]
    fn custom_emoji_keep_name_and_animation() {
        assert_eq!(
            kinds("<:wave:9>"),
            [Kind::Emoji {
                name: "wave".into(),
                id: 9,
                animated: false
            }]
        );
        assert_eq!(
            kinds("<a:spin:8>"),
            [Kind::Emoji {
                name: "spin".into(),
                id: 8,
                animated: true
            }]
        );
    }

    #[test]
    fn timestamps_default_to_f() {
        assert_eq!(
            kinds("<t:1794000000>"),
            [Kind::Timestamp {
                unix: 1794000000,
                format: 'f'
            }]
        );
        assert_eq!(
            kinds("<t:1794000000:R>"),
            [Kind::Timestamp {
                unix: 1794000000,
                format: 'R'
            }]
        );
        assert!(kinds("<t:1794000000:Z>").is_empty());
    }

    #[test]
    fn server_navigation_mentions_come_in_three_parts() {
        let found = kinds("see <id:customize> and <id:linked-roles:42>");
        let routes: Vec<_> = found
            .iter()
            .filter_map(|kind| match kind {
                Kind::StaticRoute { id, item, part } => Some((id.as_str(), *item, *part)),
                _ => None,
            })
            .collect();
        assert_eq!(
            routes,
            [
                ("customize", None, Part::Before),
                ("customize", None, Part::Chevron),
                ("customize", None, Part::Main),
                ("linked-roles", Some(42), Part::Before),
                ("linked-roles", Some(42), Part::Chevron),
                ("linked-roles", Some(42), Part::Main),
            ]
        );
        // Unknown names and broken items stay text.
        assert!(kinds("<id:settings>").is_empty());
        assert!(kinds("<id:browse:>").is_empty());
        assert!(matches!(kinds("<id:guide>")[0], Kind::StaticRoute { .. }));
        assert!(matches!(kinds("<id:home>")[0], Kind::StaticRoute { .. }));
    }

    /// A link mention's server, channel, message and thread.
    type UrlParts = (Option<u64>, u64, Option<u64>, Option<u64>);

    #[test]
    fn channel_and_message_links_become_mentions() {
        let parts = |source: &str| -> Vec<UrlParts> {
            inline(source)
                .into_iter()
                .filter_map(|span| match span.kind {
                    Kind::ChannelUrl {
                        guild,
                        channel,
                        message,
                        thread,
                        part: Part::Main,
                    } => Some((guild, channel, message, thread)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            parts("https://discord.com/channels/1/2"),
            [(Some(1), 2, None, None)]
        );
        assert_eq!(
            parts(
                "https://ptb.discord.com/channels/1/2/3 https://canary.discordapp.com/channels/@me/4"
            ),
            [(Some(1), 2, Some(3), None), (None, 4, None, None)]
        );
        assert_eq!(
            parts("https://discord.com/channels/1/2/threads/3/4"),
            [(Some(1), 2, Some(4), Some(3))]
        );
        // A named page and a bare server stay links.
        assert_eq!(
            kinds("https://discord.com/channels/1/shop"),
            [Kind::Link("https://discord.com/channels/1/shop".into())]
        );
        assert_eq!(
            kinds("https://discord.com/channels/1"),
            [Kind::Link("https://discord.com/channels/1".into())]
        );
        // The mention ends where the rule does: a fourth segment is text again.
        let spans = inline("https://discord.com/channels/1/2/3/4");
        assert_eq!(spans.last().map(|span| span.text.as_str()), Some("/4"));
        // The query is part of the match.
        let spans = inline("https://discord.com/channels/1/2?c=5 x");
        assert_eq!(spans[0].text, "https://discord.com/channels/1/2?c=5");
        // Embed titles without links keep them as text.
        assert!(
            embed_title("https://discord.com/channels/1/2", false)
                .iter()
                .all(|span| span.kind == Kind::Text)
        );
        // Other hosts are plain links.
        assert!(matches!(
            kinds("https://discord.gg/channels/1/2")[0],
            Kind::Link(_)
        ));
    }

    #[test]
    fn urls_drop_trailing_punctuation() {
        assert_eq!(
            kinds("see https://a.io/x."),
            [Kind::Link("https://a.io/x".into())]
        );
        assert_eq!(
            kinds("(https://a.io/x)"),
            [Kind::Link("https://a.io/x)".into())]
        );
        assert!(kinds("https://").is_empty());
    }

    /// Module 258072: CDN attachment addresses become chips named by the file; other addresses stay links.
    #[test]
    fn attachment_addresses_become_chips_with_the_file_name() {
        let url =
            "https://cdn.discordapp.com/attachments/12/34/report.final.pdf?ex=1a&is=2b&hm=3c&";
        let spans = inline(&format!("see {url} now"));
        assert_eq!(spans[1].text, "report.final.pdf");
        assert_eq!(spans[1].kind, Kind::AttachmentLink(url.into()));
        assert_eq!(spans[2].text, " now");
        assert_eq!(
            attachment_link("https://media-x1.discordapp.net/ephemeral-attachments/1/2/a_b-c.png"),
            Some((67, "a_b-c.png"))
        );
        assert_eq!(
            attachment_link("https://images.discordapp.net/attachments/1/2/name..."),
            Some((50, "name"))
        );
        assert_eq!(
            attachment_link("https://eu.cdn-2.discordapp.com/attachments/1/2/x"),
            Some((49, "x"))
        );
        // The rest of an address the pattern does not cover stays text after the chip.
        let spaced = inline("https://cdn.discordapp.com/attachments/1/2/a%20b.txt");
        assert_eq!(spaced[0].text, "a");
        for plain in [
            "https://cdn.discordapp.com/emojis/1.png",
            "https://cdn.discord.com/attachments/1/2/a.png",
            "http://cdn.discordapp.com/attachments/1/2/a.png",
            "https://cdn.discordapp.com/attachments/x/2/a.png",
            "https://cdnx.discordapp.com/attachments/1/2/a.png",
            "https://media.discordapp.com/attachments/1/2/a.png",
        ] {
            assert_eq!(attachment_link(plain), None, "{plain}");
            assert!(matches!(inline(plain)[0].kind, Kind::Link(_)), "{plain}");
        }
    }

    #[test]
    fn a_reply_line_keeps_mentions_links_and_marks_but_not_blocks() {
        let spans = inline_reply("<@12> see https://youtu.be/x and `c` ||s||", false);
        let kinds: Vec<&Kind> = spans
            .iter()
            .map(|span| &span.kind)
            .filter(|kind| **kind != Kind::Text)
            .collect();
        assert_eq!(
            kinds,
            [
                &Kind::User(12),
                &Kind::Link("https://youtu.be/x".to_owned())
            ]
        );
        assert!(spans.iter().any(|span| span.style.code && span.text == "c"));
        assert!(
            spans
                .iter()
                .any(|span| span.style.spoiler && span.text == "s")
        );
        // No heading, list or quote rule: the markers stay text.
        let text = |source: &str| -> String {
            inline_reply(source, false)
                .into_iter()
                .map(|span| span.text)
                .collect()
        };
        assert_eq!(text("# big"), "# big");
        assert_eq!(text("> quoted"), "> quoted");
        // Small text is a rule: its marker goes, on the lines after the first too, and stays in a code block.
        assert_eq!(text("-# meow"), "meow");
        assert_eq!(text("-# meow\nmore"), "meow");
        assert_eq!(text("-#meow"), "-#meow");
        assert_eq!(without_subtext_markers("a\n-# b\nc"), "a\nb\nc");
        assert_eq!(without_subtext_markers("```\n-# b\n```\n-# c"), "```\n-# b\n```\nc");
        assert_eq!(text("- item"), "- item");
        // One line shows.
        assert_eq!(text("first\nsecond"), "first");
        // A code block is drawn as inline code (its first line).
        let code = inline_reply("```rust\nfn x() {}\nmore```", false);
        assert_eq!(code.len(), 1);
        assert!(code[0].style.code);
        assert_eq!(code[0].text, "fn x() {}");
        // Under `white-space: nowrap`, line breaks collapse to a single space instead of dropping later lines.
        let nowrap = |source: &str| -> String {
            inline_reply_nowrap(source, false)
                .into_iter()
                .map(|span| span.text)
                .collect()
        };
        assert_eq!(nowrap("first\nsecond\n\nthird"), "first second third");
        let code_nowrap = inline_reply_nowrap("```rust\nfn x() {}\nmore```", false);
        assert_eq!(code_nowrap.len(), 1);
        assert!(code_nowrap[0].style.code);
        assert_eq!(code_nowrap[0].text, "fn x() {} more");
        // Autolinks strip their angle brackets.
        let auto = inline_reply_nowrap("see <https://example.com/a> now", false);
        assert_eq!(auto[1].text, "https://example.com/a");
        assert_eq!(auto[1].kind, Kind::Link("https://example.com/a".to_owned()));
    }

    #[test]
    fn masked_links_in_a_reply_follow_allow_links() {
        let off = inline_reply("[label](https://example.com)", false);
        assert!(off.iter().all(|span| span.text != "label"));
        assert!(off.first().is_some_and(|span| span.text.starts_with('[')));
        let on = inline_reply("[label](https://example.com)", true);
        assert_eq!(on[0].text, "label");
        assert_eq!(on[0].kind, Kind::Link("https://example.com".to_owned()));
    }

    #[test]
    fn a_lone_link_is_bare_angled_or_masked() {
        let emoji = "https://cdn.discordapp.com/emojis/1.webp?size=48&animated=true&name=nods";
        assert!(is_lone_link(emoji));
        assert!(is_lone_link(&format!(" <{emoji}> ")));
        assert!(is_lone_link(&format!("[nods]({emoji})")));
        assert!(is_lone_link(&format!("[nods](<{emoji}>)")));
        assert!(!is_lone_link(&format!("[nods]({emoji}) hi")));
        assert!(!is_lone_link(&format!("[a]({emoji})[b]({emoji})")));
        assert!(!is_lone_link(&format!("look {emoji}")));
        assert!(!is_lone_link("[nods](notaurl)"));
        assert!(!is_lone_link(""));
    }

    #[test]
    fn masked_links_keep_their_label() {
        let spans = inline("[masked](https://example.com) end");
        assert_eq!(spans[0].text, "masked");
        assert_eq!(spans[0].kind, Kind::Link("https://example.com".into()));
        assert!(kinds("[bad](ftp://x)").is_empty());
    }

    #[test]
    fn spoilers_mark_their_content() {
        let spans = inline("a ||b|| c");
        assert!(spans[1].style.spoiler);
        assert!(!spans[2].style.spoiler);
    }

    #[test]
    fn headings_need_a_space_and_stop_at_three() {
        assert_eq!(heading("# one"), Some((1, "one")));
        assert_eq!(heading("### three ##"), Some((3, "three")));
        assert_eq!(heading("#nospace"), None);
        assert_eq!(heading("#### four"), None);
    }

    #[test]
    fn subtext_needs_its_space() {
        assert_eq!(subtext("-# small"), Some("small"));
        assert_eq!(subtext("-#small"), None);
    }

    #[test]
    fn blocks_split_quote_code_and_paragraph() {
        let blocks =
            parse("> quoted line\nand a normal line after it\n```rust\nfn main() {}\n```\nend");
        assert!(matches!(blocks[0], Block::Quote(_)));
        assert!(matches!(blocks[1], Block::Paragraph(_)));
        assert_eq!(
            blocks[2],
            Block::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                quoted: false,
            }
        );
        assert!(matches!(blocks[3], Block::Paragraph(_)));
    }

    #[test]
    fn a_code_block_may_start_inside_a_line() {
        let ansi = "\x1b[1;30;4mTest\x1b[0m\n\x1b[31mred";
        let block = Block::Code {
            language: Some("ansi".into()),
            text: ansi.into(),
            quoted: false,
        };
        let fence = format!("```ansi\n{ansi}\n```");
        assert_eq!(parse(&fence), std::slice::from_ref(&block));
        assert_eq!(
            parse(&format!("look: {fence} after\nnext")),
            [
                Block::Paragraph(inline("look: ")),
                block.clone(),
                Block::Paragraph(inline(" after")),
                Block::Paragraph(inline("next")),
            ]
        );
        assert_eq!(
            parse(&format!("  {fence}")),
            [Block::Paragraph(inline("  ")), block.clone()]
        );
        // Bold that closes in the line is over before the block starts.
        assert_eq!(
            parse(&format!("**a** {fence}")),
            [Block::Paragraph(inline("**a** ")), block]
        );
    }

    #[test]
    fn a_code_block_after_invisible_characters_or_words_is_one() {
        let isolates = "\u{2068}".repeat(13);
        for before in [isolates.as_str(), "maybe something like "] {
            assert_eq!(
                parse(&format!("{before}```lua\nprint(1)\n```")),
                [Block::Paragraph(inline(before)), code("lua", "print(1)")],
                "{before:?}"
            );
        }
        // What follows it in its line starts no heading, list or quote.
        for after in ["# a", "- a", "> a", " after"] {
            assert_eq!(
                parse(&format!("```lua\nx\n```{after}\n# b")),
                [
                    code("lua", "x"),
                    Block::Paragraph(inline(after)),
                    Block::Heading {
                        level: 1,
                        spans: inline("b")
                    }
                ],
                "{after}"
            );
        }
    }

    fn code(language: &str, text: &str) -> Block {
        Block::Code {
            language: Some(language.into()),
            text: text.into(),
            quoted: false,
        }
    }

    #[test]
    fn an_unclosed_fence_inside_a_line_stays_text() {
        for line in ["text ```ansi", "\\```x", "`` ```x``` ``"] {
            let source = format!("{line}\nnext");
            assert_eq!(
                parse(&source),
                [
                    Block::Paragraph(inline(line)),
                    Block::Paragraph(inline("next"))
                ],
                "{line}"
            );
        }
    }

    #[test]
    fn a_quote_holds_code_blocks() {
        let quoted = |text: &str| Block::Code {
            language: Some("js".into()),
            text: text.into(),
            quoted: true,
        };
        let expected = [
            Block::Quote(inline("see ")),
            quoted("a\nb"),
            Block::Quote(inline("end")),
        ];
        assert_eq!(parse("> see ```js\n> a\n> b\n> ```\n> end"), expected);
        assert_eq!(parse(">>> see ```js\na\nb\n```\nend"), expected);
        // A line without the mark ends the quote, and the fence stays open.
        assert_eq!(
            parse("> ```js\na"),
            [Block::Quote(inline("```js")), Block::Paragraph(inline("a"))]
        );
        assert_eq!(
            parse("> a\n> \n> b"),
            [
                Block::Quote(inline("a")),
                Block::Quote(Vec::new()),
                Block::Quote(inline("b"))
            ]
        );
    }

    #[test]
    fn a_code_block_in_a_spoiler_stays_hidden() {
        let span = |text: &str, spoiler| Span {
            text: text.into(),
            style: Style {
                code: spoiler,
                spoiler,
                ..Style::default()
            },
            kind: Kind::Text,
        };
        assert_eq!(
            parse("a ||```js\nx\ny\n```|| b"),
            [Block::Paragraph(vec![
                span("a ", false),
                span("x\ny", true),
                span(" b", false),
            ])]
        );
        assert_eq!(
            parse("||```x```||"),
            [Block::Paragraph(vec![span("x", true)])]
        );
    }

    #[test]
    fn marks_run_over_line_breaks() {
        let line = |source: &str| Block::Paragraph(inline(source));
        // One text with its breaks, the marks gone.
        for (source, text, styled) in [
            ("**a\nb**", "a\nb", "a\nb"),
            ("||a\n\nb||", "a\n\nb", "a\n\nb"),
            ("x ~~a\nb~~ y", "x a\nb y", "a\nb"),
            ("_a\nb_", "a\nb", "a\nb"),
            ("*a\nb*", "a\nb", "a\nb"),
            ("__a\nb__", "a\nb", "a\nb"),
            ("`a\nb`", "a\nb", "a\nb"),
        ] {
            let blocks = parse(&format!("{source}\nnext"));
            assert_eq!(blocks[1..], [line("next")], "{source:?}");
            let Block::Paragraph(spans) = &blocks[0] else {
                panic!("{source:?}: {blocks:?}");
            };
            let joined: String = spans.iter().map(|span| span.text.as_str()).collect();
            assert_eq!(joined, text);
            let held: String = spans
                .iter()
                .filter(|span| span.style != Style::default())
                .map(|span| span.text.as_str())
                .collect();
            assert_eq!(held, styled);
        }
        // A second mark that opens in the last line goes on.
        assert_eq!(parse("**a\nb** ||c\nd||\n# e").len(), 2);
        // Quotes the same.
        let quote = parse("> **a\n> b**\n> c");
        assert_eq!(quote[1..], [Block::Quote(inline("c"))]);
        assert!(matches!(&quote[0], Block::Quote(spans) if spans[0].style.bold));
        // A mark that never closes holds nothing back.
        assert_eq!(
            parse("**a\n# b\n- c"),
            [
                line("**a"),
                Block::Heading {
                    level: 1,
                    spans: inline("b")
                },
                Block::ListItem {
                    depth: 0,
                    number: None,
                    spans: inline("c")
                },
            ]
        );
        assert_eq!(
            parse("https://a.test/_x\nhttps://a.test/_ y"),
            [line("https://a.test/_x"), line("https://a.test/_ y")]
        );
    }

    #[test]
    fn a_list_between_marks_keeps_its_bullets() {
        let blocks = parse("**Rules\n- one\n- two\nend** more");
        let bold = |text: &str| inline(&format!("**{text}**"));
        let item = |text: &str| Block::ListItem {
            depth: 0,
            number: None,
            spans: bold(text),
        };
        let mut last = bold("end");
        last.extend(inline(" more"));
        assert_eq!(
            blocks,
            [
                Block::Paragraph(bold("Rules")),
                item("one"),
                item("two"),
                Block::Paragraph(last),
            ]
        );
    }

    #[test]
    fn a_message_of_open_marks_over_many_lines_is_read_in_no_time() {
        for source in ["*a\n", "_a\n", "**a\n", "||a\n", "`a\n``", "~~\n__"] {
            let started = std::time::Instant::now();
            parse(&source.repeat(4000 / source.len()));
            assert!(started.elapsed() < std::time::Duration::from_secs(2), "{source:?}");
        }
    }

    #[test]
    fn a_code_block_in_a_heading_or_a_list_item_is_drawn_as_inline_code() {
        for source in [
            "# a ```x```",
            "- a ```x```",
            "-# a ```x```",
            "**a ```x```**",
        ] {
            let blocks = parse(source);
            let [
                Block::Heading { spans, .. }
                | Block::ListItem { spans, .. }
                | Block::Subtext(spans)
                | Block::Paragraph(spans),
            ] = blocks.as_slice()
            else {
                panic!("{source}: {blocks:?}");
            };
            assert_eq!(spans[1].text, "x", "{source}");
            assert!(spans[1].style.code, "{source}");
        }
        // The rules of an event have no code block: its fence is inline code with all it holds.
        let blocks = parse_guild_event("a ```js\nx```");
        let [Block::Paragraph(spans)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert_eq!(spans[1].text, "js\nx");
        assert!(spans[1].style.code);
    }

    #[test]
    fn inline_code_closes_with_the_longest_run_that_has_a_match() {
        assert_eq!(inline_code("`a` b"), Some((3, "a")));
        assert_eq!(inline_code("``a`b`` c``"), Some((7, "a`b")));
        assert_eq!(inline_code("```a`` `"), Some((6, "`a")));
        assert_eq!(inline_code("```a` ``"), Some((8, "`a` ")));
        assert_eq!(inline_code("``a```"), None);
        assert_eq!(inline_code("````"), None);
        // A message of nothing but backticks is read in no time.
        let started = std::time::Instant::now();
        parse(&"`".repeat(4000));
        parse(&"``` ".repeat(1000));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn a_fence_that_never_closes_is_text_and_no_box() {
        let spans = inline("```ansi");
        assert!(spans.iter().all(|span| !span.style.code), "{spans:?}");
        assert_eq!(
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            "```ansi"
        );
    }

    #[test]
    fn a_reply_leaves_the_colors_of_an_ansi_block_out() {
        let source = "```ANSI\n\x1b[1;31mred\x1b[0m text```";
        assert_eq!(inline_reply(source, false)[0].text, "red text");
        let bold = inline_reply("**a ```x```**", false);
        assert_eq!((bold[1].text.as_str(), bold[1].style.code), ("x", true));
        assert!(bold[1].style.bold);
        let other = "```js\n\x1b[1;31mred```";
        assert_eq!(inline_reply(other, false)[0].text, "\x1b[1;31mred");
    }

    #[test]
    fn fix_codeblock_gap_swallows_extra_trailing_newline() {
        let src = "```rs\nlet x = 1;\n```\n\nafter";
        let off = parse_with(src, false);
        let on = parse_with(src, true);
        assert_eq!(off.len(), 3);
        assert_eq!(on.len(), 2);
        assert!(matches!(on[0], Block::Code { .. }));
        assert!(matches!(on[1], Block::Paragraph(_)));
    }

    #[test]
    fn triple_quote_takes_the_rest_of_the_message() {
        let blocks = parse(">>> one\ntwo");
        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|block| matches!(block, Block::Quote(_))));
    }

    #[test]
    fn the_first_item_decides_the_list_type() {
        let blocks = parse("- first\n1. second");
        assert!(matches!(&blocks[1], Block::ListItem { number: None, .. }));
    }

    #[test]
    fn ordered_lists_count_from_their_first_number() {
        let blocks = parse("3. a\n1. b");
        assert!(matches!(
            &blocks[0],
            Block::ListItem {
                number: Some(3),
                ..
            }
        ));
        assert!(matches!(
            &blocks[1],
            Block::ListItem {
                number: Some(4),
                ..
            }
        ));
    }

    #[test]
    fn nested_items_carry_their_depth() {
        let blocks = parse("- a\n  - b");
        assert!(matches!(&blocks[1], Block::ListItem { depth: 1, .. }));
    }

    #[test]
    fn masked_links_accept_optional_titles_and_balanced_parens() {
        let titled = inline("[docs](https://example.com/a \"Read more\")!");
        assert_eq!(titled[0].text, "docs");
        assert_eq!(titled[0].kind, Kind::Link("https://example.com/a".into()));
        assert_eq!(titled[1].text, "!");

        let single = inline("[wiki](https://example.com/Rust_(lang) 'Wiki')");
        assert_eq!(single[0].text, "wiki");
        assert_eq!(
            single[0].kind,
            Kind::Link("https://example.com/Rust_(lang)".into())
        );

        let styled_label = inline("[**bold** link](<https://example.com/x>)");
        assert!(styled_label[0].style.bold);
        assert_eq!(styled_label[0].text, "bold");
        assert_eq!(
            styled_label[0].kind,
            Kind::Link("https://example.com/x".into())
        );
        assert_eq!(
            styled_label[1].kind,
            Kind::Link("https://example.com/x".into())
        );
    }

    #[test]
    fn embed_title_omits_user_role_and_everyone_mentions_and_gates_links() {
        let with_links = embed_title(
            "**Hi** <@12> <@&34> @everyone @here <#56> <:ok:9> <t:1794000000:R> ||sec|| [go](https://a.io \"t\") https://b.io",
            true,
        );
        assert!(with_links[0].style.bold);
        assert!(
            !with_links
                .iter()
                .any(|span| matches!(span.kind, Kind::User(_) | Kind::Role(_) | Kind::Everyone))
        );
        assert!(with_links.iter().any(|span| span.kind == Kind::Channel(56)));
        assert!(with_links.iter().any(|span| matches!(
            &span.kind,
            Kind::Emoji {
                name,
                id: 9,
                animated: false
            } if name == "ok"
        )));
        assert!(with_links.iter().any(|span| matches!(
            span.kind,
            Kind::Timestamp {
                unix: 1794000000,
                format: 'R'
            }
        )));
        assert!(
            with_links
                .iter()
                .any(|span| span.style.spoiler && span.text == "sec")
        );
        assert!(
            with_links
                .iter()
                .any(|span| span.text == "go" && span.kind == Kind::Link("https://a.io".into()))
        );
        assert!(
            with_links
                .iter()
                .any(|span| span.kind == Kind::Link("https://b.io".into()))
        );

        let without_links = embed_title("**Title** [go](https://a.io) https://b.io", false);
        assert!(without_links[0].style.bold);
        assert!(
            !without_links
                .iter()
                .any(|span| matches!(span.kind, Kind::Link(_)))
        );
    }

    #[test]
    fn everyone_and_here_require_word_boundaries() {
        assert!(!kinds("mail foo@here.com and @everyones or @here1").contains(&Kind::Everyone));
        assert!(!kinds("user@everyone").contains(&Kind::Everyone));
        assert!(kinds("hello @here!").contains(&Kind::Everyone));
        assert!(kinds("(@everyone)").contains(&Kind::Everyone));
    }

    /// Text mixing letters of two to four bytes with every markup character, so no rule cuts inside a letter.
    fn mixed_texts(count: usize) -> Vec<String> {
        const PIECES: &[&str] = &[
            "ç",
            "ş",
            "ğ",
            "ı",
            "İ",
            "ö",
            "ü",
            "😀",
            "e\u{301}",
            "a",
            "1",
            " ",
            "\n",
            "*",
            "_",
            "~",
            "|",
            "`",
            "@",
            "#",
            ":",
            "<",
            ">",
            "/",
            "\\",
            "[",
            "]",
            "(",
            ")",
            "-",
            ".",
            ">>> ",
            "# ",
            "https://",
            "<@",
            "<#",
            "<t:",
            "<:",
            "<sound:",
            "<id:",
            "discord.gg/",
            "||",
            "```",
            "**",
            "__",
            "~~",
        ];
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        (0..count)
            .map(|_| {
                let mut text = String::new();
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                for _ in 0..(state >> 59) + 1 {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    text.push_str(PIECES[(state >> 33) as usize % PIECES.len()]);
                }
                text
            })
            .collect()
    }

    #[test]
    fn masked_link_arrow_stays_text_unless_emoji_selector_present() {
        let bare = inline("[Otw\u{00f3}rz w przegl\u{0105}darce \u{2197}](https://example.com)");
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].kind, Kind::Link("https://example.com".to_owned()));
        assert_eq!(bare[0].text, "Otw\u{00f3}rz w przegl\u{0105}darce \u{2197}");

        let text_sel =
            inline("[Otw\u{00f3}rz w przegl\u{0105}darce \u{2197}\u{fe0e}](https://example.com)");
        assert_eq!(text_sel.len(), 1);
        assert_eq!(
            text_sel[0].kind,
            Kind::Link("https://example.com".to_owned())
        );

        let emoji_sel =
            inline("[Otw\u{00f3}rz w przegl\u{0105}darce \u{2197}\u{fe0f}](https://example.com)");
        assert_eq!(emoji_sel.len(), 2);
        assert_eq!(
            emoji_sel[0].kind,
            Kind::Link("https://example.com".to_owned())
        );
        assert_eq!(emoji_sel[1].kind, Kind::Unicode);
        assert_eq!(emoji_sel[1].text, "\u{2197}\u{fe0f}");
    }

    #[test]
    fn event_descriptions_leave_quotes_and_fences_to_text_per_module_605275() {
        let text = |spans: &[Span]| {
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        // `GUILD_EVENT_RULES` has no `blockQuote`: a quoted line stays text.
        let blocks = parse_guild_event("> note\n>>> more");
        let [Block::Paragraph(spans)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert_eq!(text(spans), "> note\n>>> more");
        assert!(
            spans
                .iter()
                .all(|span| span.kind == Kind::Text && !span.style.code)
        );
        // No `codeBlock` either: a fence is simple-markdown's `inlineCode`, its line breaks kept.
        let blocks = parse_guild_event("before\n```js\nlet x = 1;\n```\nafter");
        let [Block::Paragraph(spans)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        let shown: Vec<(&str, bool)> = spans
            .iter()
            .map(|span| (span.text.as_str(), span.style.code))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("before\n", false),
                ("js\nlet x = 1;\n", true),
                ("\nafter", false)
            ]
        );
        // `^(`+)` backtracks to a shorter run when the longer one never closes.
        let spans = inline("```x`` and `y`");
        let shown: Vec<(&str, bool)> = spans
            .iter()
            .map(|span| (span.text.as_str(), span.style.code))
            .collect();
        assert_eq!(shown, vec![("`x", true), (" and ", false), ("y", true)]);
        assert_eq!(text(&inline("``` alone")), "``` alone");
        // Emphasis runs across a line break; headings, lists and subtext stay blocks.
        let blocks = parse_guild_event("**Every\none**\n## Lineup\n- first\n-# small");
        assert!(
            matches!(&blocks[0], Block::Paragraph(spans) if spans.len() == 1 && spans[0].style.bold)
        );
        assert!(matches!(blocks[1], Block::Heading { level: 2, .. }));
        assert!(matches!(
            blocks[2],
            Block::ListItem {
                depth: 0,
                number: None,
                ..
            }
        ));
        assert!(matches!(blocks[3], Block::Subtext(_)));
        assert_eq!(blocks.len(), 4);
        // Messages keep both rules.
        assert!(matches!(parse("> note")[0], Block::Quote(_)));
        assert!(matches!(parse("```js\nx\n```")[0], Block::Code { .. }));
    }

    #[test]
    fn standard_emoji_shortcodes_parse_per_module_605275() {
        let spans = inline("|:bee:\u{2076}\u{2078}\u{2070} :beetle: :rabbit2: :cat2: :snowman2:");
        let unicode: Vec<&str> = spans
            .iter()
            .filter(|s| s.kind == Kind::Unicode)
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(
            unicode,
            vec![
                dc_tokens::emoji_by_name("bee").unwrap().surrogates,
                dc_tokens::emoji_by_name("beetle").unwrap().surrogates,
                dc_tokens::emoji_by_name("rabbit2").unwrap().surrogates,
                dc_tokens::emoji_by_name("cat2").unwrap().surrogates,
                dc_tokens::emoji_by_name("snowman2").unwrap().surrogates,
            ]
        );
        // Diversity suffix `::skin-tone-N`.
        let toned = inline(":+1::skin-tone-2:");
        assert_eq!(toned.len(), 1);
        assert_eq!(toned[0].kind, Kind::Unicode);
        assert_eq!(
            toned[0].text,
            dc_tokens::emoji_by_name("+1::skin-tone-2")
                .unwrap()
                .surrogates
        );
        // A name with a surrogate is the emoji even when it is drawn as text (`:tm:`, module 51183).
        let tm = inline(":tm:");
        assert_eq!(tm.len(), 1);
        assert_eq!(tm[0].kind, Kind::Unicode);
        assert_eq!(
            tm[0].text,
            dc_tokens::emoji_by_name("tm").unwrap().surrogates
        );
        // Unknown shortcodes, escaped colons and inline code remain text.
        assert!(
            inline(":not_a_real_emoji:")
                .iter()
                .all(|s| s.kind == Kind::Text)
        );
        assert!(inline("\\:bee:").iter().all(|s| s.kind == Kind::Text));
        assert!(
            inline("`:bee:`")
                .iter()
                .all(|s| s.kind == Kind::Text && s.style.code)
        );
        // Embed titles parse both application/custom emojis and shortcodes.
        let title = embed_title("<:wale_question:1578730367077326978> :bee: Quiz", true);
        assert!(matches!(
            &title[0].kind,
            Kind::Emoji {
                name,
                id: 1578730367077326978,
                animated: false
            } if name == "wale_question"
        ));
        assert_eq!(title[2].kind, Kind::Unicode);
    }

    #[test]
    fn mixed_letters_and_markup_never_cut_inside_a_letter() {
        for text in mixed_texts(20_000) {
            let _ = parse(&text);
            let _ = inline(&text);
            let _ = inline_reply(&text, true);
            let _ = embed_title(&text, true);
            let _ = parse_guild_event(&text);
            let _ = attachment_link(&text);
        }
    }
}
