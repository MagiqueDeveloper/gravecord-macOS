//! Code block colours. The official client reads a block with tree-sitter (module 768947 over 873119 and 267647) and
//! writes an element per capture (`a-k`, `a-s`, ..), which stylesheet 490743 gives a `--text-code-*` colour. Here
//! syntect, or a few marks where its default set has no syntax, tells comments, strings and numbers from words, and
//! the tables of [`crate::languages`] name the words as the queries of those grammars do. Markdown, `diff` and `ini`
//! are read line by line.

use crate::ansi;
use crate::languages::{Capital, Language, Marks, Source, Words, exact, grammar, language, scoped};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;
use syntect::parsing::{ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxReference, SyntaxSet};

/// What a piece of code is. The original's 27 elements come down to these, since several share a colour; the ones that
/// only differ in what they mean stay apart for the palettes that tell them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    /// Punctuation (`a-p`) and whatever has no element.
    Plain,
    /// `a-k`
    Keyword,
    /// `a-f`
    Title,
    /// `a-t` and `a-cr`
    Type,
    /// `a-pr`
    Property,
    /// `a-tg`
    Tag,
    /// `a-v`, and `a-co` for a name in capitals
    Variable,
    /// `a-co` for a value the language knows by name
    Literal,
    /// `a-s`
    String,
    /// `a-n`, and `a-l` for a label
    Number,
    /// `a-c`
    Comment,
    /// `a-o`
    Operator,
    /// `a-at`
    Attribute,
    /// `a-m` and `a-ns`
    Namespace,
    /// `a-eb`: what an interpolation or a command substitution holds besides its own words
    Embedded,
    /// `a-tt`
    Heading,
    /// `a-tu`
    Link,
    /// `a-tl`: a code block in markdown
    Code,
    /// `.language-diff a-s`
    Addition,
    /// `.language-diff a-k`
    Deletion,
}

impl Token {
    /// The colour of stylesheet 490743.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::Plain => "--text-code",
            Self::Keyword => "--text-code-keyword",
            Self::Title
            | Self::Type
            | Self::Property
            | Self::Tag
            | Self::Heading
            | Self::Link
            | Self::Code => "--text-code-title",
            Self::Variable | Self::Literal => "--text-code-variable",
            Self::String => "--text-code-string",
            Self::Number => "--text-code-number",
            Self::Comment => "--text-code-comment",
            Self::Operator => "--text-code-operator",
            Self::Attribute => "--text-code-decorator",
            Self::Namespace => "--text-code-namespace",
            Self::Embedded => "--text-code-error",
            Self::Addition => "--text-code-addition",
            Self::Deletion => "--text-code-deletion",
        }
    }

    /// `background-color` of `.language-diff a-s` and `.language-diff a-k`.
    pub fn background(self) -> Option<&'static str> {
        match self {
            Self::Addition => Some("--background-code-addition"),
            Self::Deletion => Some("--background-code-deletion"),
            _ => None,
        }
    }

    /// `a-tt { font-weight: 700 }`
    pub fn bold(self) -> bool {
        self == Self::Heading
    }

    /// `a-tu { text-decoration: underline }`
    pub fn underline(self) -> bool {
        self == Self::Link
    }
}

/// One line of source as `(byte length, token)` pairs.
type Line = Vec<(usize, Token)>;

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// A code block as it is drawn.
#[derive(Debug, PartialEq, Eq)]
pub enum Code {
    /// The runs of each line.
    Lines(Vec<Line>),
    /// The runs of an `ansi` block, control sequences left out.
    Ansi(Vec<ansi::Run>),
}

/// How many code blocks [`keep`] remembers: more than a window shows at once.
const KEPT: usize = 64;

/// A longer text takes too much of a frame, whatever reads it.
const SHORT: usize = 16_000;

struct Known {
    language: Option<String>,
    code: String,
    drawn: Rc<Code>,
}

thread_local! {
    /// The code blocks drawn last, the latest at the end.
    static HIGHLIGHTED: RefCell<Vec<Known>> = const { RefCell::new(Vec::new()) };
}

/// A code block that is drawn again with every frame: the last ones are worked out once. `None` for one that may take
/// longer than a frame has ([`is_quick`]): [`highlight`] is for another thread then, and [`keep`] takes what it made.
pub fn highlight_ready(language: Option<&str>, code: &str) -> Option<Rc<Code>> {
    let kept = HIGHLIGHTED.with_borrow_mut(|known| {
        let index = known
            .iter()
            .position(|old| old.code == code && old.language.as_deref() == language)?;
        let block = known.remove(index);
        let drawn = block.drawn.clone();
        known.push(block);
        Some(drawn)
    });
    kept.or_else(|| {
        is_quick(language, code).then(|| {
            let drawn = if is_ansi(language) {
                Code::Ansi(ansi::runs(code))
            } else {
                Code::Lines(highlight(language, code))
            };
            keep(language, code, drawn)
        })
    })
}

/// Remembers `drawn` as the block that [`highlight_ready`] finds for this code.
pub fn keep(language: Option<&str>, code: &str, drawn: Code) -> Rc<Code> {
    let drawn = Rc::new(drawn);
    HIGHLIGHTED.with_borrow_mut(|known| {
        if known.len() == KEPT {
            known.remove(0);
        }
        known.push(Known {
            language: language.map(str::to_owned),
            code: code.to_owned(),
            drawn: drawn.clone(),
        });
    });
    drawn
}

/// Whether reading `code` takes a small part of a frame. A grammar of the syntax set compiles each of its rules when a
/// text first meets it, some 50 ms for the first text however short that is.
pub fn is_quick(language: Option<&str>, code: &str) -> bool {
    let Some(grammar) = language.and_then(grammar) else {
        return true;
    };
    match grammar {
        "ansi" => true,
        "markdown" | "diff" | "ini" => code.len() <= SHORT,
        _ => match self::language(grammar) {
            Some(known) => matches!(known.source, Source::Marks(_)) && code.len() <= SHORT,
            None => scoped(grammar).is_none(),
        },
    }
}

fn is_ansi(language: Option<&str>) -> bool {
    language.is_some_and(|name| name.eq_ignore_ascii_case("ansi"))
}

/// The text of a block as it is shown and selected: that of an `ansi` block is without its control sequences.
pub fn shown<'a>(language: Option<&str>, code: &'a str) -> Cow<'a, str> {
    if is_ansi(language) {
        ansi::shown(code)
    } else {
        Cow::Borrowed(code)
    }
}

/// A block with a longer line stays plain (module 768947).
const LONGEST_LINE: usize = 1000;

/// The runs of each line of `code`. An unknown language comes back plain.
pub fn highlight(language: Option<&str>, code: &str) -> Vec<Line> {
    let known = language.and_then(grammar).filter(|_| {
        code.lines()
            .all(|line| line.encode_utf16().count() <= LONGEST_LINE)
    });
    match known {
        Some(grammar) => read(grammar, &code.lines().collect::<Vec<_>>()),
        None => code.lines().map(plain).collect(),
    }
}

fn plain(line: &str) -> Line {
    vec![(line.len(), Token::Plain)]
}

fn read(grammar: &'static str, lines: &[&str]) -> Vec<Line> {
    match grammar {
        "markdown" => return markdown(lines),
        "diff" => return lines.iter().map(|line| diff(line)).collect(),
        "ini" => return lines.iter().map(|line| ini(line)).collect(),
        _ => {}
    }
    if let Some(Language {
        source: Source::Marks(marks),
        words,
    }) = &language(grammar)
    {
        return marked(marks, words, grammar, lines);
    }
    let name = match language(grammar) {
        Some(Language {
            source: Source::Set(name),
            ..
        }) => Some(name),
        _ => scoped(grammar),
    };
    match name.and_then(|name| syntaxes().find_syntax_by_name(name)) {
        Some(syntax) => parsed(syntax, grammar, lines),
        None => lines.iter().map(|line| plain(line)).collect(),
    }
}

/// Runs of one line, each merged into the one before when it is the same.
struct Runs {
    line: Line,
    at: usize,
}

impl Runs {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            at: 0,
        }
    }

    /// `token` up to byte `end`.
    fn to(&mut self, end: usize, token: Token) {
        if end <= self.at {
            return;
        }
        match self.line.last_mut() {
            Some((length, last)) if *last == token => *length += end - self.at,
            _ => self.line.push((end - self.at, token)),
        }
        self.at = end;
    }
}

/// What the text before the words is about to be told apart as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Is(Token),
    /// Words and marks, to be read by [`Words`]. The first token is what the syntax knows of them, the second what is
    /// left between them.
    Words(Option<Token>, Token),
}

/// The operators of all languages that are longer than a character, longest first.
const LONG_OPERATORS: &[&str] = &[
    ">>>=", "===", "!==", ">>>", "<<=", ">>=", "**=", "//=", "&&=", "||=", "??=", "...", "..<",
    "->", "=>", "<-", ":=", "==", "~=", "!=", "<=", ">=", "<>", "&&", "||", "??", "?.", "?:", "!!",
    "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "@=", "<<", ">>", "**", "//", "..",
    "~/",
];

fn listed(list: &str, word: &str, ignore_case: bool) -> bool {
    list.split(' ').any(|known| {
        if ignore_case {
            known.eq_ignore_ascii_case(word)
        } else {
            known == word
        }
    })
}

/// The length of a date or a time of day (`1979-05-27T07:32:00Z`, `07:32`) at the start of `text`.
fn date(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let mark = bytes.get(digits)?;
    if (digits, mark) != (4, &b'-') && (digits, mark) != (2, &b':') {
        return None;
    }
    let taken = |byte: &&u8| byte.is_ascii_alphanumeric() || b"-:.+".contains(byte);
    Some(bytes.iter().take_while(taken).count())
}

/// Reads the words of `line` between bytes `from` and `to`.
struct Reader<'a> {
    line: &'a str,
    words: &'a Words,
    grammar: &'a str,
}

impl Reader<'_> {
    fn letter(&self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || self.words.letters.contains(c)
    }

    fn word_end(&self, from: usize) -> usize {
        self.line[from..]
            .find(|c| !self.letter(c))
            .map_or(self.line.len(), |length| from + length)
    }

    fn next_word(&self, from: usize) -> &str {
        let from = self.line.len() - self.line[from..].trim_start().len();
        &self.line[from..self.word_end(from)]
    }

    fn previous_word(&self, to: usize) -> &str {
        let before = self.line[..to].trim_end();
        &before[before.trim_end_matches(|c| self.letter(c)).len()..]
    }

    fn keyword(&self, word: &str) -> bool {
        listed(self.words.keywords, word, self.words.ignore_case)
            || listed(self.words.operator_words, word, self.words.ignore_case)
    }

    /// Whether the innermost bracket open before `to` lets a `name:` be a key: a brace, or none.
    fn takes_keys(&self, to: usize) -> bool {
        let mut closed = 0;
        for c in self.line[..to].chars().rev() {
            match c {
                ')' | ']' | '}' => closed += 1,
                '(' | '[' | '{' if closed > 0 => closed -= 1,
                '{' => return true,
                '(' | '[' => return false,
                _ => {}
            }
        }
        true
    }

    fn names_type(&self, start: usize, end: usize) -> bool {
        let after = &self.line[end..];
        let next = after.trim_start();
        match self.words.capital {
            Capital::Never => false,
            Capital::Always => self.line[start..end].starts_with(char::is_uppercase),
            Capital::InPlace => {
                let word = self.next_word(end);
                let before = self.line[..start].trim_end();
                // `foo x`, `foo *x` and `foo& x`, `foo<..>` and `foo::x`.
                (!word.is_empty() && after.len() > next.len() && !self.keyword(word))
                    || (next.starts_with(['*', '&'])
                        && next[1..].starts_with(|c| self.letter(c))
                        && (before.is_empty() || before.ends_with(['(', ',', ';', '{', '}'])))
                    || (next.starts_with(['*', '&'])
                        && after.len() == next.len()
                        && next[1..].starts_with([' ', ')']))
                    || after.starts_with('<')
                    || (after.starts_with("::")
                        && self.line[start..end].starts_with(char::is_uppercase))
                    || listed(
                        "class struct union enum interface record new is as typename",
                        self.previous_word(start),
                        false,
                    )
                    || (self.grammar == "c-sharp" && before.ends_with([':', '<']))
            }
        }
    }

    fn word(&self, start: usize, end: usize, known: Option<Token>) -> Token {
        let words = self.words;
        let word = &self.line[start..end];
        let before = &self.line[..start];
        let after = &self.line[end..];
        let next = after.trim_start();
        let member = before.ends_with("->") || (before.ends_with('.') && !before.ends_with(".."));
        let call = next.starts_with('(');
        if !member {
            if listed(words.keywords, word, words.ignore_case) {
                return Token::Keyword;
            }
            // A name can stand there too: it is the keyword only before what it goes with.
            if words
                .keywords
                .split(' ')
                .any(|known| known.strip_prefix('~') == Some(word))
                && next.starts_with(|c: char| {
                    c.is_alphanumeric() || matches!(c, '_' | '"' | '\'' | '{' | '*' | '$')
                })
            {
                return Token::Keyword;
            }
            if listed(words.operator_words, word, words.ignore_case) {
                return Token::Operator;
            }
            if listed(words.values, word, words.ignore_case) {
                return Token::Literal;
            }
            if listed(words.types, word, words.ignore_case) {
                return Token::Type;
            }
            if listed(words.attributes, word, words.ignore_case) {
                return Token::Attribute;
            }
        }
        if self.grammar == "rust" && after.starts_with('!') && !after.starts_with("!=") {
            return Token::Namespace;
        }
        if before.ends_with('@') {
            return words.annotation.1;
        }
        if before.ends_with('$') && self.grammar == "php" {
            return Token::Variable;
        }
        if self.grammar == "sql" {
            let table = listed(
                "from join into update table",
                self.previous_word(start),
                true,
            );
            if !call && (table || after.starts_with('.')) {
                return Token::Type;
            }
        }
        if let Some(known) = known {
            return known;
        }
        let in_capitals = word.len() > 1
            && word
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && word.starts_with(|c: char| c.is_ascii_uppercase());
        if in_capitals && words.capital != Capital::Never && !call {
            return Token::Variable;
        }
        if member && call {
            return if words.call == words.word {
                words.member
            } else {
                words.call
            };
        }
        if member {
            return words.member;
        }
        if self.names_type(start, end) {
            return Token::Type;
        }
        if call {
            return words.call;
        }
        if self.grammar == "powershell"
            && word.contains('-')
            && word.starts_with(char::is_alphabetic)
        {
            return Token::Title;
        }
        if next.starts_with(':')
            && !next.starts_with("::")
            && !next.starts_with(":=")
            && self.takes_keys(start)
            && (before.trim_end().is_empty() || before.trim_end().ends_with(['{', ',', ';']))
        {
            return words.key;
        }
        words.word
    }

    fn read(&self, from: usize, to: usize, known: Option<Token>, rest: Token, runs: &mut Runs) {
        let words = self.words;
        let mut at = from;
        while at < to {
            let tail = &self.line[at..];
            let Some(c) = tail.chars().next() else { break };
            if self.grammar == "toml"
                && let Some(length) = date(tail)
            {
                let end = (at + length).min(to);
                runs.to(end, Token::String);
                at = end;
                continue;
            }
            // The data languages have no minus of their own.
            let negative = c == '-'
                && matches!(self.grammar, "json" | "toml")
                && tail[1..].starts_with(|c: char| c.is_ascii_digit());
            if c.is_ascii_digit() || negative {
                let mut end = at + 1;
                while let Some(next) = self.line[end..].chars().next() {
                    let sign = matches!(next, '+' | '-') && self.line[..end].ends_with(['e', 'E']);
                    let fraction = next == '.'
                        && self.line[end + 1..].starts_with(|c: char| c.is_ascii_digit());
                    if !(next.is_ascii_alphanumeric() || next == '_' || sign || fraction) {
                        break;
                    }
                    end += 1;
                }
                let end = end.min(to);
                runs.to(end, words.number);
                at = end;
                continue;
            }
            // What opens an interpolation is no name.
            if tail.starts_with("${") && self.letter('$') {
                let end = (at + 2).min(to);
                runs.to(end, Token::Plain);
                at = end;
                continue;
            }
            if self.letter(c) && (c != '-' || tail[1..].starts_with(char::is_alphabetic)) {
                let end = self.word_end(at).min(to);
                runs.to(end, self.word(at, end, known));
                at = end;
                continue;
            }
            let operator = LONG_OPERATORS
                .iter()
                .find(|operator| tail.starts_with(**operator))
                .map_or(&tail[..c.len_utf8()], |operator| *operator);
            let end = (at + operator.len()).min(to);
            let token = if listed(words.operators, operator, false) {
                Token::Operator
            } else if operator == "@" {
                words.annotation.0
            } else if operator == "!"
                && self.grammar == "rust"
                && runs
                    .line
                    .last()
                    .is_some_and(|(_, token)| *token == Token::Namespace)
            {
                Token::Namespace
            } else if c == '#'
                && matches!(self.grammar, "c" | "cpp" | "glsl" | "hlsl" | "objc")
                && self.line[..at].trim().is_empty()
            {
                // `#include` and the other directives are one word.
                let end = self.word_end(end).min(to);
                runs.to(end, Token::Keyword);
                at = end;
                continue;
            } else if matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '.' | ':') {
                Token::Plain
            } else {
                rest
            };
            runs.to(end, token);
            at = end;
        }
    }
}

/// A line read by the marks of its comments and strings. `open` is what a line before left open, by its closing mark.
fn marked(marks: &Marks, words: &Words, grammar: &str, lines: &[&str]) -> Vec<Line> {
    let mut open: Option<(&'static str, Token)> = None;
    lines
        .iter()
        .map(|line| {
            let reader = Reader {
                line,
                words,
                grammar,
            };
            let mut runs = Runs::new();
            let mut at = 0;
            let mut words_from = 0;
            while at < line.len() {
                if let Some((close, token)) = open {
                    let end = closing_mark(
                        &line[at..],
                        close,
                        marks.escape.filter(|_| token == Token::String),
                    );
                    at += end.unwrap_or(line.len() - at);
                    if end.is_some() || close.len() == 1 {
                        open = None;
                    }
                    runs.to(at, token);
                    words_from = at;
                    continue;
                }
                let tail = &line[at..];
                let comment = marks
                    .line_comments
                    .iter()
                    .any(|mark| tail.starts_with(mark))
                    && (grammar != "dockerfile" || line[..at].trim().is_empty());
                let block = marks
                    .block_comment
                    .filter(|(mark, _)| tail.starts_with(mark))
                    .map(|(mark, close)| (mark, close, Token::Comment));
                let string = marks
                    .strings
                    .iter()
                    .find(|mark| tail.starts_with(**mark))
                    .map(|mark| (*mark, *mark, Token::String));
                if comment || block.is_some() || string.is_some() {
                    reader.read(words_from, at, None, Token::Plain, &mut runs);
                }
                if comment {
                    runs.to(line.len(), Token::Comment);
                    return runs.line;
                }
                if let Some((mark, close, token)) = block.or(string) {
                    at += mark.len();
                    runs.to(at, token);
                    open = Some((close, token));
                    if at == line.len() && close.len() == 1 {
                        open = None;
                    }
                    words_from = at;
                    continue;
                }
                at += tail.chars().next().map_or(1, char::len_utf8);
            }
            reader.read(words_from, line.len(), None, Token::Plain, &mut runs);
            runs.line
        })
        .collect()
}

/// The bytes up to and with the mark that closes `text`.
fn closing_mark(text: &str, close: &str, escape: Option<char>) -> Option<usize> {
    let mut at = 0;
    while at < text.len() {
        if text[at..].starts_with(close) {
            return Some(at + close.len());
        }
        let c = text[at..].chars().next()?;
        at += c.len_utf8();
        if Some(c) == escape {
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    None
}

/// The queries of `diff`: `(addition)` and `(new_file)` are strings, `(deletion)` and `(old_file)` keywords, which
/// `.language-diff` colours as such.
fn diff(line: &str) -> Line {
    let whole = |token| {
        if line.is_empty() {
            Vec::new()
        } else {
            vec![(line.len(), token)]
        }
    };
    if line.starts_with('+') {
        whole(Token::Addition)
    } else if line.starts_with('-') {
        whole(Token::Deletion)
    } else if line.starts_with("diff ") {
        whole(Token::Variable)
    } else if let Some(end) = line.strip_prefix("@@").and_then(|rest| rest.find("@@")) {
        let mut runs = Runs::new();
        runs.to(end + 4, Token::Attribute);
        runs.to(line.len(), Token::Plain);
        runs.line
    } else if let Some((old, new)) = line
        .strip_prefix("index ")
        .and_then(|commits| commits.split_once(".."))
    {
        // `(commit) @constant`
        let new = new.split(' ').next().unwrap_or_default().len();
        let mut runs = Runs::new();
        let mut at = "index ".len();
        runs.to(at, Token::Plain);
        at += old.len();
        runs.to(at, Token::Variable);
        at += "..".len();
        runs.to(at, Token::Plain);
        runs.to(at + new, Token::Variable);
        runs.to(line.len(), Token::Plain);
        runs.line
    } else {
        whole(Token::Plain)
    }
}

/// The queries of `ini`: a section's name, a comment, and the name of a setting with its `=`.
fn ini(line: &str) -> Line {
    let mut runs = Runs::new();
    let text = line.trim_start();
    let start = line.len() - text.len();
    if text.starts_with([';', '#']) {
        runs.to(start, Token::Plain);
        runs.to(line.len(), Token::Comment);
        return runs.line;
    }
    if let Some(end) = text.strip_prefix('[').and_then(|rest| rest.find(']')) {
        runs.to(start + 1, Token::Plain);
        runs.to(start + 1 + end, Token::Type);
    } else if let Some(equals) = line.find('=') {
        runs.to(start, Token::Plain);
        runs.to(line[..equals].trim_end().len(), Token::Property);
        runs.to(equals, Token::Plain);
        runs.to(equals + 1, Token::Operator);
    }
    runs.to(line.len(), Token::Plain);
    runs.line
}

/// The container marks a line of markdown starts with: quotes and list items.
fn containers(line: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = &line[at..];
        let text = rest.trim_start_matches(' ');
        let indent = rest.len() - text.len();
        if indent > 3 {
            return at;
        }
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let mark = if let Some(quoted) = text.strip_prefix('>') {
            1 + usize::from(quoted.starts_with(' '))
        } else if text.starts_with(['-', '+', '*']) && text[1..].starts_with(' ') {
            2
        } else if (1..=9).contains(&digits)
            && text[digits..].starts_with(['.', ')'])
            && text[digits + 1..].starts_with(' ')
        {
            digits + 2
        } else {
            return at;
        };
        at += indent + mark;
    }
}

/// `[label]: address "title"`
fn link_definition(line: &str) -> Option<Line> {
    let text = line.trim_start_matches(' ');
    let indent = line.len() - text.len();
    let label = text.strip_prefix('[')?.find("]:")? + 2;
    let rest = &text[label + 1..];
    let address = rest.trim_start();
    if indent > 3 || label == 2 || address.is_empty() {
        return None;
    }
    let from = line.len() - address.len();
    let to = from + address.find(' ').unwrap_or(address.len());
    let title = line.len() - line[to..].trim_start().len();
    let mut runs = Runs::new();
    runs.to(indent, Token::Plain);
    runs.to(indent + label, Token::Link);
    runs.to(from, Token::Plain);
    runs.to(to, Token::Link);
    runs.to(title, Token::Plain);
    runs.to(line.len(), Token::Code);
    Some(runs.line)
}

/// The queries of `markdown`, which reads blocks only: the client has no grammar for what is inside a paragraph, so
/// emphasis, inline code and links stay plain.
fn markdown(lines: &[&str]) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    let mut at = 0;
    // `minus_metadata` holds yaml.
    if lines.first() == Some(&"---")
        && let Some(end) = lines[1..].iter().position(|line| *line == "---")
    {
        out.push(plain(lines[0]));
        out.extend(read("yaml", &lines[1..=end]));
        out.push(plain(lines[end + 1]));
        at = end + 2;
    }
    // The first line of the paragraph the next line may go on with.
    let mut paragraph: Option<usize> = None;
    while at < lines.len() {
        let line = lines[at];
        let start = containers(line);
        let text = line[start..].trim_start_matches(' ');
        let indent = line.len() - start - text.len();
        if text.is_empty() {
            out.push(if line.is_empty() {
                Vec::new()
            } else {
                plain(line)
            });
            paragraph = None;
            at += 1;
            continue;
        }
        if indent > 3 && paragraph.is_none() {
            let mut runs = Runs::new();
            runs.to(start, Token::Plain);
            runs.to(line.len(), Token::Code);
            out.push(runs.line);
            at += 1;
            continue;
        }
        let fence = ["```", "~~~"].into_iter().find(|mark| {
            let info = text.trim_start_matches(&mark[..1]);
            text.starts_with(mark) && (*mark == "~~~" || !info.contains('`'))
        });
        if let Some(mark) = fence {
            let length = text.len() - text.trim_start_matches(&mark[..1]).len();
            let info = text[length..].trim();
            let closes = |line: &&str| {
                let text = line[containers(line).min(start)..].trim();
                text.len() >= length && text.bytes().all(|byte| byte == mark.as_bytes()[0])
            };
            let mut runs = Runs::new();
            runs.to(start + indent + length, Token::Plain);
            runs.to(line.len(), Token::Code);
            out.push(runs.line);
            let body = &lines[at + 1..];
            let end = body.iter().position(closes).unwrap_or(body.len());
            let named = info.split(' ').next().and_then(exact);
            match named {
                Some(grammar) => out.extend(read(grammar, &body[..end])),
                None => out.extend(body[..end].iter().map(|line| {
                    let mut runs = Runs::new();
                    runs.to(line.len(), Token::Code);
                    runs.line
                })),
            }
            if end < body.len() {
                out.push(plain(body[end]));
            }
            at += end + 2;
            paragraph = None;
            continue;
        }
        let hashes = text.bytes().take_while(|byte| *byte == b'#').count();
        if (1..=6).contains(&hashes) && text[hashes..].starts_with([' ', '\t']) {
            let from = line.len() - text[hashes..].trim_start().len();
            let title = line[from..].trim_end();
            let closed = title.trim_end_matches('#');
            let title = if closed.is_empty() || closed.ends_with(' ') {
                closed.trim_end()
            } else {
                title
            };
            let mut runs = Runs::new();
            runs.to(from, Token::Plain);
            runs.to(from + title.len(), Token::Heading);
            runs.to(line.len(), Token::Plain);
            out.push(runs.line);
            paragraph = None;
            at += 1;
            continue;
        }
        let rule = text.trim_end();
        let underline = !rule.is_empty()
            && (rule.bytes().all(|byte| byte == b'=') || rule.bytes().all(|byte| byte == b'-'));
        if underline
            && start == 0
            && let Some(first) = paragraph
        {
            for (line, runs) in lines[first..at].iter().zip(&mut out[first..at]) {
                let text = containers(line);
                let mut heading = Runs::new();
                heading.to(text, Token::Plain);
                heading.to(line.len(), Token::Heading);
                *runs = heading.line;
            }
            out.push(plain(line));
            paragraph = None;
            at += 1;
            continue;
        }
        if paragraph.is_none() {
            if let Some(line) = link_definition(line) {
                out.push(line);
                at += 1;
                continue;
            }
            let tag = text.strip_prefix('<').is_some_and(|rest| {
                let name = rest.trim_start_matches(['/', '!']);
                name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '-')
                    && !rest.contains("://")
            });
            if tag && start == 0 {
                let end = lines[at..]
                    .iter()
                    .position(|line| line.trim().is_empty())
                    .map_or(lines.len(), |length| at + length);
                out.extend(read("html", &lines[at..end]));
                at = end;
                continue;
            }
            paragraph = Some(at);
        } else if start > 0 {
            paragraph = Some(at);
        }
        out.push(plain(line));
        at += 1;
    }
    out
}

/// Which scopes of a syntax are what, the first that fits a scope counting. A scope none fits is passed over for the
/// one around it.
type Scopes = &'static [(&'static str, Class)];

const fn is(token: Token) -> Class {
    Class::Is(token)
}

/// The parts of a language with a word table that are no words, and the names its syntax knows.
const CODE: Scopes = &[
    ("comment", is(Token::Comment)),
    ("meta.interpolation", Class::Words(None, Token::Embedded)),
    (
        "meta.template.expression",
        Class::Words(None, Token::Embedded),
    ),
    (
        "source.python.embedded",
        Class::Words(None, Token::Embedded),
    ),
    ("source.ruby.embedded", Class::Words(None, Token::Embedded)),
    (
        "meta.annotation.rust",
        Class::Words(Some(Token::Attribute), Token::Attribute),
    ),
    ("string.quoted.single.c", is(Token::Number)),
    ("string.quoted.single.c++", is(Token::Number)),
    ("string", is(Token::String)),
    ("constant.character", is(Token::String)),
    (
        "storage.modifier.lifetime",
        Class::Words(Some(Token::Number), Token::Operator),
    ),
    (
        "entity.name.namespace",
        Class::Words(Some(Token::Namespace), Token::Plain),
    ),
    (
        "entity.name.function",
        Class::Words(Some(Token::Title), Token::Plain),
    ),
    (
        "entity.name.macro",
        Class::Words(Some(Token::Title), Token::Plain),
    ),
    (
        "entity.name.constant",
        Class::Words(Some(Token::Variable), Token::Plain),
    ),
    (
        "entity.name.label",
        Class::Words(Some(Token::Number), Token::Plain),
    ),
    ("entity.name", Class::Words(Some(Token::Type), Token::Plain)),
    (
        "entity.other.inherited-class",
        Class::Words(Some(Token::Type), Token::Plain),
    ),
];

const CSS: Scopes = &[
    ("comment", is(Token::Comment)),
    ("punctuation.definition.comment", is(Token::Comment)),
    ("punctuation.definition.keyword", is(Token::Keyword)),
    ("punctuation.definition.constant", is(Token::String)),
    ("punctuation.definition.string", is(Token::String)),
    (
        "punctuation.definition.custom-property",
        is(Token::Variable),
    ),
    ("punctuation.separator.combinator", is(Token::Operator)),
    ("punctuation", is(Token::Plain)),
    ("string.quoted", is(Token::String)),
    ("constant.other.color", is(Token::String)),
    ("keyword.other.unit", is(Token::Type)),
    ("constant.numeric", is(Token::Number)),
    ("keyword.control", is(Token::Keyword)),
    ("keyword.other.important", is(Token::Keyword)),
    ("keyword.operator", is(Token::Operator)),
    ("entity.name.tag", is(Token::Tag)),
    ("entity.other.pseudo", is(Token::Attribute)),
    ("entity.other.attribute-name.class", is(Token::Property)),
    ("entity.other.attribute-name.id", is(Token::Property)),
    ("entity.other.attribute-name", is(Token::Attribute)),
    ("support.type.custom-property", is(Token::Variable)),
    ("support.type", is(Token::Property)),
    ("support.function", is(Token::Title)),
];

const MARKUP: Scopes = &[
    ("comment", is(Token::Comment)),
    ("punctuation.definition.tag", is(Token::Plain)),
    ("punctuation.definition.string", is(Token::Plain)),
    ("entity.name.tag.doctype", is(Token::Variable)),
    ("meta.tag.sgml", is(Token::Variable)),
    ("string", is(Token::String)),
    ("entity.name.tag", is(Token::Tag)),
    ("entity.other.attribute-name", is(Token::Attribute)),
];

const XML: Scopes = &[
    ("comment", is(Token::Comment)),
    ("string.unquoted.cdata", is(Token::Code)),
    ("punctuation.definition.string", is(Token::Plain)),
    ("punctuation.separator.key-value", is(Token::Operator)),
    ("punctuation.definition.tag", is(Token::Plain)),
    ("string", is(Token::String)),
    ("keyword", is(Token::Keyword)),
    ("constant.character.entity", is(Token::Variable)),
    ("entity.name.tag", is(Token::Tag)),
    ("entity.other.attribute-name", is(Token::Property)),
];

const YAML: Scopes = &[
    ("comment", is(Token::Comment)),
    ("punctuation.definition.comment", is(Token::Comment)),
    ("entity.name.tag", is(Token::Property)),
    ("storage.type.tag-handle", is(Token::Type)),
    ("entity.name.other.anchor", is(Token::Number)),
    ("variable.other.alias", is(Token::Number)),
    ("punctuation.definition.string", is(Token::String)),
    ("punctuation", is(Token::Plain)),
    ("keyword.control.flow.block-scalar", is(Token::String)),
    ("constant.language", is(Token::Literal)),
    ("constant.numeric", is(Token::Number)),
    ("string", is(Token::String)),
];

const BASH: Scopes = &[
    ("comment", is(Token::Comment)),
    ("punctuation.definition.variable", is(Token::Operator)),
    ("variable.parameter.option", is(Token::Variable)),
    ("variable.function", is(Token::Title)),
    ("support.function.test", is(Token::Plain)),
    ("support.function", is(Token::Title)),
    ("entity.name.function", is(Token::Title)),
    ("variable", is(Token::Property)),
    ("keyword.operator.logical.continue", is(Token::Plain)),
    ("keyword.operator.logical.or", is(Token::Plain)),
    ("keyword.operator.logical", is(Token::Operator)),
    (
        "keyword.operator.assignment.redirection",
        is(Token::Operator),
    ),
    ("keyword.operator.assignment", is(Token::Plain)),
    ("keyword.control", is(Token::Keyword)),
    ("storage", is(Token::Keyword)),
    ("meta.group.expansion", is(Token::Embedded)),
    ("string.unquoted.heredoc", is(Token::String)),
    ("string.unquoted", is(Token::Plain)),
    ("string", is(Token::String)),
];

/// Every other syntax.
const COMMON: Scopes = &[
    ("comment", is(Token::Comment)),
    ("punctuation.definition.comment", is(Token::Comment)),
    ("punctuation.definition.string", is(Token::String)),
    ("string", is(Token::String)),
    ("punctuation", is(Token::Plain)),
    ("constant.numeric", is(Token::Number)),
    ("constant.character", is(Token::String)),
    ("constant.language", is(Token::Literal)),
    ("keyword.operator", is(Token::Operator)),
    ("keyword.other.double-colon", is(Token::Operator)),
    ("keyword", is(Token::Keyword)),
    ("storage.type.haskell", is(Token::Type)),
    ("storage", is(Token::Keyword)),
    ("entity.name.function", is(Token::Title)),
    ("support.function", is(Token::Title)),
    ("variable.function", is(Token::Title)),
    ("entity.name.tag", is(Token::Tag)),
    ("entity.name", is(Token::Type)),
    ("entity.other.inherited-class", is(Token::Type)),
    ("support.class", is(Token::Type)),
    ("support.type", is(Token::Type)),
    ("entity.other.attribute-name", is(Token::Attribute)),
];

/// The token of `text`, which `after` follows in its line, where its scope says less than the client's grammar.
fn told_apart(grammar: &str, token: Token, text: &str, after: &str) -> Token {
    match (grammar, token) {
        ("bash" | "zsh", Token::Keyword) => {
            if listed(
                "case do done elif else esac export fi for function if in select then unset until while",
                text.trim(),
                false,
            ) {
                Token::Keyword
            } else if listed("declare local readonly typeset", text.trim(), false) {
                Token::Plain
            } else {
                Token::Title
            }
        }
        // `$(` and `${` are one mark.
        ("bash" | "zsh", Token::Operator) if text == "$" && after.starts_with(['(', '{']) => {
            Token::Embedded
        }
        ("yaml", Token::String | Token::Literal) => {
            // `on`, `yes` and `n` are text there, not the values of an older YAML.
            let value = "true True TRUE false False FALSE null Null NULL ~";
            let key = after
                .strip_prefix(':')
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
            match token {
                Token::Literal if listed(value, text, false) => Token::Literal,
                _ if key => Token::Property,
                _ => Token::String,
            }
        }
        _ => token,
    }
}

/// A language as its scopes and words are read.
struct Reading {
    scopes: Vec<(Scope, Class)>,
    words: Option<Words>,
    grammar: &'static str,
}

impl Reading {
    fn new(grammar: &'static str) -> Self {
        let words = language(grammar).map(|language| language.words);
        let scopes = match grammar {
            _ if words.is_some() => CODE,
            "css" | "scss" => CSS,
            "html" | "svelte" | "vue" => MARKUP,
            "xml" => XML,
            "yaml" => YAML,
            "bash" | "zsh" => BASH,
            _ => COMMON,
        };
        Self {
            scopes: scopes
                .iter()
                .filter_map(|(name, class)| Some((Scope::new(name).ok()?, *class)))
                .collect(),
            words,
            grammar,
        }
    }

    fn class(&self, stack: &[Scope]) -> Class {
        stack
            .iter()
            .rev()
            .find_map(|scope| {
                self.scopes
                    .iter()
                    .find(|(known, _)| known.is_prefix_of(*scope))
                    .map(|(_, class)| *class)
            })
            .unwrap_or(if self.words.is_some() {
                Class::Words(None, Token::Plain)
            } else {
                Class::Is(Token::Plain)
            })
    }
}

fn parsed(syntax: &SyntaxReference, grammar: &'static str, lines: &[&str]) -> Vec<Line> {
    let own = Reading::new(grammar);
    // A page's scripts and styles are read as their own languages (the injections of `html`).
    let embedded: Vec<(Scope, Reading)> = match grammar {
        "html" | "svelte" | "vue" => [("source.js", "javascript"), ("source.css", "css")]
            .into_iter()
            .filter_map(|(scope, grammar)| Some((Scope::new(scope).ok()?, Reading::new(grammar))))
            .collect(),
        _ => Vec::new(),
    };
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut source = String::new();
    lines
        .iter()
        .map(|line| {
            source.clear();
            source.push_str(line);
            source.push('\n');
            let Ok(operations) = state.parse_line(&source, syntaxes()) else {
                return plain(line);
            };
            // The parts of the line, each as long as its class stays the same: words are read over the scopes in them.
            let mut parts: Vec<(usize, Class, usize)> = Vec::new();
            let mut at = 0;
            let mut add = |end: usize, stack: &ScopeStack| {
                let end = end.min(line.len());
                if end <= at {
                    return;
                }
                let inner = embedded.iter().position(|(scope, _)| {
                    stack.scopes.iter().any(|known| scope.is_prefix_of(*known))
                });
                let reading = inner.map_or(&own, |index| &embedded[index].1);
                let class = reading.class(&stack.scopes);
                let reading = inner.map_or(0, |index| index + 1);
                match parts.last_mut() {
                    Some((last, known, of)) if *known == class && *of == reading => *last = end,
                    _ => parts.push((end, class, reading)),
                }
                at = end;
            };
            for (offset, operation) in &operations {
                add(*offset, &stack);
                if !matches!(operation, ScopeStackOp::Noop) {
                    let _ = stack.apply(operation);
                }
            }
            add(line.len(), &stack);
            let mut runs = Runs::new();
            for (end, class, reading) in parts {
                let reading = reading
                    .checked_sub(1)
                    .map_or(&own, |index| &embedded[index].1);
                match (class, &reading.words) {
                    (Class::Words(known, rest), Some(words)) => Reader {
                        line,
                        words,
                        grammar: reading.grammar,
                    }
                    .read(runs.at, end, known, rest, &mut runs),
                    (Class::Is(token), _) => {
                        let text = &line[runs.at..end];
                        runs.to(end, told_apart(reading.grammar, token, text, &line[end..]));
                    }
                    (Class::Words(..), None) => runs.to(end, Token::Plain),
                }
            }
            runs.line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(line: &str, spans: &[(usize, Token)]) -> Vec<(String, Token)> {
        let mut at = 0;
        spans
            .iter()
            .map(|(length, token)| {
                let text = line[at..at + length].to_owned();
                at += length;
                (text, *token)
            })
            .collect()
    }

    #[test]
    fn rust_sample_gets_the_colors_the_official_client_shows() {
        let code = "fn main() {\n    println!(\"hello\");\n}";
        let lines = highlight(Some("rust"), code);
        let first = tokens("fn main() {", &lines[0]);
        assert!(
            first
                .iter()
                .any(|(text, token)| text.trim() == "fn" && *token == Token::Keyword),
            "{first:?}"
        );
        assert!(
            first
                .iter()
                .any(|(text, token)| text == "main" && *token == Token::Title),
            "{first:?}"
        );
        let second = tokens("    println!(\"hello\");", &lines[1]);
        assert!(
            second
                .iter()
                .any(|(text, token)| text.contains("println") && *token == Token::Namespace),
            "{second:?}"
        );
        assert!(
            second
                .iter()
                .any(|(text, token)| text.contains("hello") && *token == Token::String),
            "{second:?}"
        );
    }

    /// The block as it is drawn once its colours are there.
    fn kept(language: Option<&str>, code: &str) -> Rc<Code> {
        highlight_ready(language, code)
            .unwrap_or_else(|| keep(language, code, Code::Lines(highlight(language, code))))
    }

    #[test]
    fn a_block_drawn_again_is_not_worked_out_again() {
        let first = kept(Some("rust"), "let x = 1;");
        assert_eq!(*first, Code::Lines(highlight(Some("rust"), "let x = 1;")));
        assert!(Rc::ptr_eq(&first, &kept(Some("rust"), "let x = 1;")));
        assert!(!Rc::ptr_eq(&first, &kept(None, "let x = 1;")));
        // A block that stays in sight stays known while others come and go.
        for n in 0..KEPT * 2 {
            kept(None, &format!("{n}"));
            assert!(Rc::ptr_eq(&first, &kept(Some("rust"), "let x = 1;")));
        }
        for n in 0..KEPT {
            kept(None, &format!("{n}"));
        }
        assert!(!Rc::ptr_eq(&first, &kept(Some("rust"), "let x = 1;")));
        HIGHLIGHTED.with_borrow(|known| assert_eq!(known.len(), KEPT));
    }

    #[test]
    fn a_text_that_needs_rules_or_is_long_is_not_read_while_drawing() {
        let code = "let x = 1;";
        assert!(highlight_ready(Some("rust"), code).is_none());
        let read = Code::Lines(highlight(Some("rust"), code));
        let read = keep(Some("rust"), code, read);
        let found = highlight_ready(Some("rust"), code).unwrap();
        assert!(Rc::ptr_eq(&read, &found));
        assert!(highlight_ready(None, "+ a").is_some());
        for language in ["nonsense", "ansi", "diff", "md", "json"] {
            assert!(highlight_ready(Some(language), "+ a").is_some(), "{language}");
        }
        assert!(highlight_ready(Some("json"), &"[1],".repeat(SHORT)).is_none());
    }

    #[test]
    fn spans_cover_every_byte() {
        let code = "let é = \"ü\"; // ç\nlet x = 1;";
        let lines = highlight(Some("rust"), code);
        for (line, spans) in code.lines().zip(&lines) {
            assert_eq!(
                spans.iter().map(|(length, _)| length).sum::<usize>(),
                line.len()
            );
        }
    }

    #[test]
    fn unknown_language_is_plain() {
        assert_eq!(
            highlight(Some("nonsense"), "abc"),
            [vec![(3, Token::Plain)]]
        );
        assert_eq!(highlight(None, "abc"), [vec![(3, Token::Plain)]]);
    }

    /// The words of `code` with their colour, plain ones and spaces left out.
    fn colored(language: &str, code: &str) -> Vec<(String, Token)> {
        let lines = highlight(Some(language), code);
        assert_eq!(lines.len(), code.lines().count());
        code.lines()
            .zip(&lines)
            .flat_map(|(line, spans)| tokens(line, spans))
            .filter(|(text, token)| *token != Token::Plain && !text.trim().is_empty())
            .map(|(text, token)| (text.trim().to_owned(), token))
            .collect()
    }

    #[track_caller]
    fn check(language: &str, code: &str, expected: &[(&str, Token)]) {
        let found = colored(language, code);
        let found: Vec<(&str, Token)> = found
            .iter()
            .map(|(text, token)| (text.as_str(), *token))
            .collect();
        assert_eq!(found, expected, "{language}: {code}");
    }

    #[test]
    fn markdown_colors_its_blocks_and_leaves_paragraphs_plain() {
        check(
            "md",
            "# Heading\n\n- item with `code`\n1. item\n> quote\n\n[text](https://example.com) **bold**\n",
            &[("Heading", Token::Heading)],
        );
        check(
            "markdown",
            "Title\n=====\n\n    indented\n\n[label]: https://example.com\n",
            &[
                ("Title", Token::Heading),
                ("indented", Token::Code),
                ("[label]", Token::Link),
                ("https://example.com", Token::Link),
            ],
        );
        assert!(Token::Heading.bold() && Token::Link.underline());
        assert_eq!(Token::Heading.css_name(), "--text-code-title");
    }

    #[test]
    fn markdown_colors_a_code_block_in_it_by_the_name_of_its_grammar() {
        check(
            "md",
            "~~~json\n[1]\n~~~\n# After",
            &[
                ("json", Token::Code),
                ("1", Token::Number),
                ("After", Token::Heading),
            ],
        );
        check(
            "md",
            "~~~js\nlet x\n~~~",
            &[("js", Token::Code), ("let x", Token::Code)],
        );
        check(
            "md",
            "---\na: 1\n---\ntext",
            &[("a", Token::Property), ("1", Token::Number)],
        );
    }

    #[test]
    fn diff_colors_whole_lines_and_their_background() {
        check(
            "diff",
            "diff --git a/x b/x\nindex 12ab..34cd 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@ fn x()\n same\n-old\n+new",
            &[
                ("diff --git a/x b/x", Token::Variable),
                ("12ab", Token::Variable),
                ("34cd", Token::Variable),
                ("--- a/x", Token::Deletion),
                ("+++ b/x", Token::Addition),
                ("@@ -1,2 +1,2 @@", Token::Attribute),
                ("-old", Token::Deletion),
                ("+new", Token::Addition),
            ],
        );
        assert_eq!(
            Token::Addition.background(),
            Some("--background-code-addition")
        );
        assert_eq!(
            Token::Deletion.background(),
            Some("--background-code-deletion")
        );
    }

    #[test]
    fn json_colors_strings_numbers_and_the_three_names() {
        check(
            "json",
            r#"{"key": [-1.5e3, true, null, "a \" b"]} // note"#,
            &[
                (r#""key""#, Token::String),
                ("-1.5e3", Token::Number),
                ("true", Token::Literal),
                ("null", Token::Literal),
                (r#""a \" b""#, Token::String),
                ("// note", Token::Comment),
            ],
        );
    }

    #[test]
    fn ini_and_toml_color_sections_names_and_values() {
        check(
            "ini",
            "; note\n[part]\nname = value",
            &[
                ("; note", Token::Comment),
                ("part", Token::Type),
                ("name", Token::Property),
                ("=", Token::Operator),
            ],
        );
        check(
            "toml",
            "a-b = 1\nwhen = 1979-05-27 # note\nt = '''x\ny'''",
            &[
                ("a-b", Token::Property),
                ("=", Token::Operator),
                ("1", Token::Number),
                ("when", Token::Property),
                ("=", Token::Operator),
                ("1979-05-27", Token::String),
                ("# note", Token::Comment),
                ("t", Token::Property),
                ("=", Token::Operator),
                ("'''x", Token::String),
                ("y'''", Token::String),
            ],
        );
    }

    #[test]
    fn script_words_are_told_apart_by_where_they_stand() {
        check(
            "js",
            "const total = await list.map(x => x.size); // sum",
            &[
                ("const", Token::Keyword),
                ("total", Token::Variable),
                ("=", Token::Operator),
                ("await", Token::Keyword),
                ("list", Token::Variable),
                ("map", Token::Title),
                ("x", Token::Variable),
                ("=>", Token::Operator),
                ("x", Token::Variable),
                ("size", Token::Property),
                ("// sum", Token::Comment),
            ],
        );
        check(
            "ts",
            "type Name = string | undefined;\n`a ${b}`",
            &[
                ("type", Token::Keyword),
                ("Name", Token::Type),
                ("=", Token::Operator),
                ("string", Token::Type),
                ("|", Token::Operator),
                ("undefined", Token::Literal),
                ("`a", Token::String),
                ("b", Token::Variable),
                ("`", Token::String),
            ],
        );
    }

    #[test]
    fn python_words_decorators_and_strings() {
        check(
            "py",
            "@cached\ndef add(a, b=1):\n    return self.x is None and 'text'",
            &[
                ("@cached", Token::Title),
                ("def", Token::Keyword),
                ("add", Token::Title),
                ("a", Token::Variable),
                ("b", Token::Variable),
                ("=", Token::Operator),
                ("1", Token::Number),
                ("return", Token::Keyword),
                ("self", Token::Variable),
                ("x", Token::Property),
                ("is", Token::Operator),
                ("None", Token::Literal),
                ("and", Token::Operator),
                ("'text'", Token::String),
            ],
        );
    }

    #[test]
    fn lua_calls_have_the_color_of_a_function() {
        check(
            "lua",
            "local n = 1 -- one\nprint(\"a\", n)",
            &[
                ("local", Token::Keyword),
                ("n", Token::Variable),
                ("=", Token::Operator),
                ("1", Token::Number),
                ("-- one", Token::Comment),
                ("print", Token::Title),
                ("\"a\"", Token::String),
                ("n", Token::Variable),
            ],
        );
    }

    #[test]
    fn c_family_types_calls_and_directives() {
        check(
            "c",
            "#include <stdio.h>\nint main(void) { return add(MAX, 'a'); }",
            &[
                ("#include", Token::Keyword),
                ("<stdio.h>", Token::String),
                ("int", Token::Type),
                ("main", Token::Title),
                ("void", Token::Type),
                ("return", Token::Keyword),
                ("add", Token::Title),
                ("MAX", Token::Variable),
                ("'a'", Token::Number),
            ],
        );
        check(
            "cs",
            "public string Name => null;",
            &[
                ("public", Token::Keyword),
                ("string", Token::Type),
                ("Name", Token::Variable),
                ("=>", Token::Operator),
                ("null", Token::Literal),
            ],
        );
    }

    #[test]
    fn sql_keywords_count_in_any_case() {
        check(
            "sql",
            "select title FROM users where id = 'x' order by id DESC -- all",
            &[
                ("select", Token::Keyword),
                ("title", Token::Variable),
                ("FROM", Token::Keyword),
                ("users", Token::Type),
                ("where", Token::Keyword),
                ("id", Token::Variable),
                ("=", Token::Operator),
                ("'x'", Token::String),
                ("order", Token::Keyword),
                ("by", Token::Keyword),
                ("id", Token::Variable),
                ("DESC", Token::Attribute),
                ("-- all", Token::Comment),
            ],
        );
    }

    #[test]
    fn markup_and_style_sheets_tell_tags_from_attributes() {
        check(
            "html",
            r#"<a href="x">text</a><!-- note -->"#,
            &[
                ("a", Token::Tag),
                ("href", Token::Attribute),
                ("x", Token::String),
                ("a", Token::Tag),
                ("<!-- note -->", Token::Comment),
            ],
        );
        check(
            "css",
            "/* x */ .box { color: #fff; width: 10px; }",
            &[
                ("/* x */", Token::Comment),
                ("box", Token::Property),
                ("color", Token::Property),
                ("#fff", Token::String),
                ("width", Token::Property),
                ("10", Token::Number),
                ("px", Token::Type),
            ],
        );
        check(
            "yaml",
            "name: \"x\" # note\nport: 80\non: true",
            &[
                ("name", Token::Property),
                ("\"x\"", Token::String),
                ("# note", Token::Comment),
                ("port", Token::Property),
                ("80", Token::Number),
                ("on", Token::Property),
                ("true", Token::Literal),
            ],
        );
    }

    #[test]
    fn shell_commands_options_and_variables() {
        check(
            "bash",
            "if true; then echo \"hi $USER\" | grep -v x; fi # end",
            &[
                ("if", Token::Keyword),
                ("true", Token::Title),
                ("then", Token::Keyword),
                ("echo", Token::Title),
                ("\"hi", Token::String),
                ("$", Token::Operator),
                ("USER", Token::Property),
                ("\"", Token::String),
                ("|", Token::Operator),
                ("grep", Token::Title),
                ("-v", Token::Variable),
                ("fi", Token::Keyword),
                ("# end", Token::Comment),
            ],
        );
    }

    #[test]
    fn a_name_counts_in_any_case_and_under_its_other_names() {
        let code = "let x = 1;";
        let rust = highlight(Some("rust"), code);
        assert_ne!(rust, highlight(None, code));
        for name in ["rs", "RS", "Rust"] {
            assert_eq!(highlight(Some(name), code), rust, "{name}");
        }
        for name in [
            "golang", "C++", "c#", "Shell", "yml", "jsonc", "MD", "patch",
        ] {
            assert!(grammar(name).is_some(), "{name}");
        }
        for name in ["", "txt", "text", "rust ", "vbnet", "fortran"] {
            assert_eq!(grammar(name), None, "{name}");
        }
    }

    #[test]
    fn a_block_with_an_overlong_line_stays_plain() {
        let long = format!("1{}", " ".repeat(LONGEST_LINE - 1));
        assert_eq!(highlight(Some("json"), &long)[0][0], (1, Token::Number));
        let longer = format!("{long} ");
        assert_eq!(
            highlight(Some("json"), &format!("{longer}\n1")),
            [plain(&longer), plain("1")]
        );
    }

    #[test]
    fn the_runs_of_every_language_cover_every_byte() {
        let samples = [
            "",
            "\n\n",
            "é = \"ü\n'ç /* ☃\n*/ # é -- x // y",
            "- a\n  - [x](y)\n> ```js\n> é\n\n```\n---\n# é #\n<b>é</b>\n\n<\n&é *é _é 1é 2024-é",
            "---\na: é\n---\n[é]: é \"é\"\n\té\n===\n@é $é #é -é !é \\é `é`",
            "\"\"\"é\n'''\n\"\"\" ${é} #{é} <?php é ?> \\",
        ];
        for name in crate::languages::GRAMMARS.split(' ').chain(["nonsense"]) {
            for code in samples {
                let lines = highlight(Some(name), code);
                assert_eq!(lines.len(), code.lines().count(), "{name}: {code:?}");
                for (line, spans) in code.lines().zip(&lines) {
                    let mut at = 0;
                    for (length, _) in spans {
                        at += length;
                        assert!(line.is_char_boundary(at), "{name}: {line:?}");
                    }
                    assert_eq!(at, line.len(), "{name}: {line:?}");
                }
            }
        }
    }

    #[test]
    fn an_ansi_block_is_kept_as_its_runs() {
        let code = "\x1b[31mred\x1b[0m";
        for name in ["ansi", "ANSI"] {
            assert_eq!(
                *highlight_ready(Some(name), code).unwrap(),
                Code::Ansi(ansi::runs(code))
            );
            assert_eq!(shown(Some(name), code), "red");
        }
        assert_eq!(shown(Some("rust"), code), code);
        assert_eq!(shown(None, code), code);
    }
}
