//! The text of a text attachment as module 383055 reads and draws it, as selectable lines.
//!
//! Reading: the preview asks for `Range: bytes=0-50000`, decodes the bytes, drops the last character when more of the
//! file is left (`s.slice(0, -1)`), and strips what `sJ` of module 417964 strips. The card and the whole-file dialog
//! both show that text, never more of the file; past it they say how much is left (`1+gGcK`).
//!
//! Drawing: every line is its own selectable block, `(attachment id, base + line)` in the selection of the app, so a
//! drag, a double click (word), a triple click (line) and Shift+click work as they do on messages. The card's lines
//! are scope [`FILE_PREVIEW_SCOPE`], the dialog's [`FILE_VIEWER_SCOPE`]; a drag stays inside one file. Copying reads
//! the file's own text between the two ends, so lines never drawn (the dialog draws only the lines in view) and empty
//! lines come out as they are. Ctrl+A in the dialog selects all of its text (`selectNodeContents` on the text, unless
//! a text field has focus).

use super::{
    MONO, Root, code_colors, hsla, hsla_from, kerning, plain_code_piece, plugin_hooks, token_piece,
};
use crate::inline::{
    FILE_PREVIEW_SCOPE, FILE_VIEWER_BLOCK_OFFSET, FILE_VIEWER_SCOPE, Piece, Position,
    SharedSelection, block_scope, inline,
};
use dc_markdown::highlight::{Token, highlight, is_quick};
use dc_state::Id;
use gpui::{
    AnyElement, App, Font, ListAlignment, ListItemInit, ListState, Window, div, font, prelude::*,
    px,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;

/// `Range: bytes=0-50000`: the bytes of the file a preview reads.
pub(super) const PREVIEW_BYTES: usize = 50_001;

/// `.codeView_BOOBu-`: `font-size: .875rem; line-height: 1rem`.
pub(super) const LINE_HEIGHT: f32 = 16.;

/// Minimum height of the expanded text-file viewport (`file_actions.rs`).
pub(super) const VIEWER_MIN_HEIGHT: f32 = 122.;

/// Inner padding on each side of the expanded text-file viewport (`file_actions.rs`).
pub(super) const VIEWER_PADDING: f32 = 8.;

/// Conservative monospace advance (14px code font plus word-wrap slack) for estimating wrapped line height.
const ESTIMATED_CHAR_WIDTH: f32 = 9.;

/// `sJ` of module 417964: format characters, line and paragraph separators, controls other than `\n` and `\t`,
/// spaces other than U+0020, and six invisible fillers.
fn stripped() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"\p{Cf}|\p{Zl}|\p{Zp}|[\p{Cc}--[\n\t]]|[\p{Zs}--[ ]]|\x{034F}|\x{17B4}|\x{17B5}|\x{1160}|\x{3164}|\x{FFA0}",
        )
        .expect("valid pattern")
    })
}

pub(super) fn sanitize(text: &str) -> String {
    stripped().replace_all(text, "").into_owned()
}

/// What the preview keeps of the fetched file: its text, and how many bytes of the file it leaves out.
pub(super) fn preview_text(bytes: &[u8]) -> (String, u64) {
    let left = bytes.len().saturating_sub(PREVIEW_BYTES) as u64;
    let kept = &bytes[..bytes.len().min(PREVIEW_BYTES)];
    let mut text = String::from_utf8_lossy(kept).into_owned();
    if left > 0 {
        text.pop();
    }
    (sanitize(&text), left)
}

/// `fileContents.split("\n")`.
pub(super) fn lines(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

/// `... (N KB left)` after the text, when the preview leaves part of the file out.
pub(super) fn bytes_left_notice(left: u64) -> Option<String> {
    (left > 0).then(|| {
        format!(
            "... {}",
            dc_intl::t!("1+gGcK", formattedBytes = super::files::format_size(left))
        )
    })
}

fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The text between two `(line, byte)` places of `text`, line breaks kept.
pub(super) fn text_between(text: &str, from: (usize, usize), to: (usize, usize)) -> String {
    let (from, to) = if from <= to { (from, to) } else { (to, from) };
    let lines = lines(text);
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate().take(to.0 + 1).skip(from.0) {
        let start = if index == from.0 {
            floor_boundary(line, from.1)
        } else {
            0
        };
        let end = if index == to.0 {
            floor_boundary(line, to.1)
        } else {
            line.len()
        };
        if index > from.0 {
            out.push('\n');
        }
        if start < end {
            out.push_str(&line[start..end]);
        }
    }
    out
}

/// The selection's ends as `(line, byte)` when both are in the lines of `id` under `base`.
fn line_range(
    selection: &crate::inline::Selection,
    id: Id,
    base: u32,
) -> Option<((usize, usize), (usize, usize))> {
    let (start, end) = selection.range()?;
    let place = |position: Position| {
        (position.key.0 == id && position.key.1 >= base)
            .then(|| ((position.key.1 - base) as usize, position.offset))
    };
    Some((place(start)?, place(end)?))
}

/// Ctrl+A in the dialog: from the start of the first line to the end of the last.
pub(super) fn whole_text(id: Id, text: &str) -> (Position, Position) {
    let lines = lines(text);
    let last = lines.len().saturating_sub(1);
    (
        Position {
            key: (id, FILE_VIEWER_BLOCK_OFFSET),
            offset: 0,
        },
        Position {
            key: (id, FILE_VIEWER_BLOCK_OFFSET + last as u32),
            offset: lines.last().map_or(0, |line| line.len()),
        },
    )
}

/// The code font and colors of one file's lines, shared by every line drawn.
#[derive(Clone)]
pub(super) struct LineStyle {
    pub(super) font: Font,
    theme: Option<plugin_hooks::shiki_codeblocks::CodeBlockTheme>,
    pub(super) wrap: bool,
}

impl LineStyle {
    pub(super) fn new(language: Option<&str>, wrap: bool) -> Self {
        let family =
            plugin_hooks::font_loader::active_code_font().unwrap_or_else(|| MONO.to_owned());
        let mut code_font: Font = font(family);
        code_font.features = kerning();
        code_font.letter_spacing = super::ui_letter_spacing();
        Self {
            font: code_font,
            theme: plugin_hooks::shiki_codeblocks::shiki_code_theme(language),
            wrap,
        }
    }

    fn plain(&self) -> gpui::Hsla {
        self.theme
            .as_ref()
            .map(|theme| theme.foreground)
            .unwrap_or_else(|| hsla("--text-code"))
    }

    pub(super) fn pieces(
        &self,
        line: &str,
        spans: &[(usize, Token)],
        tail: Option<&str>,
    ) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut at = 0;
        for &(length, token) in spans {
            let end = (at + length).min(line.len());
            if end <= at || !line.is_char_boundary(at) || !line.is_char_boundary(end) {
                continue;
            }
            pieces.push(token_piece(
                &self.font,
                self.theme.as_ref(),
                token,
                line[at..end].to_owned(),
            ));
            at = end;
        }
        if at < line.len() {
            pieces.push(plain_code_piece(
                &self.font,
                self.plain(),
                line[at..].to_owned(),
            ));
        }
        if let Some(tail) = tail {
            pieces.push(plain_code_piece(&self.font, self.plain(), tail.to_owned()));
        }
        // An empty line still takes a line: a space nobody copies (copying reads the file's text).
        if pieces.is_empty() {
            pieces.push(plain_code_piece(&self.font, self.plain(), " ".to_owned()));
        }
        pieces
    }

    /// One line of the file as a selectable block, with `tail` drawn after it (the notice of what is left).
    pub(super) fn line(
        &self,
        line: &str,
        spans: &[(usize, Token)],
        tail: Option<&str>,
        key: (u64, u32),
        selection: SharedSelection,
    ) -> AnyElement {
        let text = inline(self.pieces(line, spans, tail), px(LINE_HEIGHT)).selectable(
            key,
            selection,
            hsla_from(super::SELECTION),
        );
        div()
            .min_h(px(LINE_HEIGHT))
            .child(if self.wrap { text } else { text.nowrap() })
            .into_any_element()
    }
}

pub(super) type Spans = Rc<Vec<Vec<(usize, Token)>>>;
/// A highlighted file: attachment, language, text hash.
type HighlightKey = (Id, String, u64);

/// What the kept files may take together: one of 50 KB with a colour on every word takes about half a megabyte.
const HIGHLIGHTED_BYTES: usize = 4 << 20;

/// Roughly what a highlighted file takes.
fn spans_bytes(spans: &Spans) -> usize {
    spans
        .iter()
        .map(|line| size_of::<Vec<(usize, Token)>>() + line.len() * size_of::<(usize, Token)>())
        .sum()
}

thread_local! {
    /// The last files highlighted, by attachment, language and text, the latest at the end: highlighting 50 KB again
    /// on every frame of a scroll would cost more than drawing the lines in view.
    static HIGHLIGHTED: RefCell<Vec<(HighlightKey, Spans)>> = const { RefCell::new(Vec::new()) };
}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn highlight_key(id: Id, language: Option<&str>, text: &str) -> HighlightKey {
    (id, language.unwrap_or_default().to_owned(), text_hash(text))
}

fn reading_key(key: &HighlightKey) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ("file", key).hash(&mut hasher);
    hasher.finish()
}

/// The highlighted runs of each line of `text`, kept for the next frames. None while they are being read
/// ([`wait_for_spans`]).
pub(super) fn spans(id: Id, language: Option<&str>, text: &str) -> Option<Spans> {
    let key = highlight_key(id, language, text);
    let known = HIGHLIGHTED.with_borrow_mut(|cache| {
        let at = cache.iter().position(|(known, _)| *known == key)?;
        let found = cache.remove(at);
        let spans = found.1.clone();
        cache.push(found);
        Some(spans)
    });
    known.or_else(|| {
        let lines = if is_quick(language, text) {
            highlight(language, text)
        } else {
            code_colors::read(reading_key(&key), language, text)?
        };
        Some(keep_spans(key, lines))
    })
}

fn keep_spans(key: HighlightKey, lines: code_colors::Lines) -> Spans {
    let made: Spans = Rc::new(lines);
    HIGHLIGHTED.with_borrow_mut(|cache| {
        cache.push((key, made.clone()));
        let mut kept: usize = cache.iter().map(|(_, spans)| spans_bytes(spans)).sum();
        while kept > HIGHLIGHTED_BYTES && cache.len() > 1 {
            kept -= spans_bytes(&cache.remove(0).1);
        }
    });
    made
}

/// Redraws the view being laid out now once [`spans`] has the runs of `text`.
pub(super) fn wait_for_spans(
    id: Id,
    language: Option<&str>,
    text: &str,
    window: &Window,
    cx: &mut App,
) {
    let key = highlight_key(id, language, text);
    let keep = {
        let key = key.clone();
        move |lines| {
            keep_spans(key, lines);
        }
    };
    code_colors::wait(reading_key(&key), keep, window, cx);
}

/// An element that does [`wait_for_spans`], for a text that is being read.
pub(super) fn spans_waiter(id: Id, language: Option<&str>, text: &str) -> Option<AnyElement> {
    let key = highlight_key(id, language, text);
    code_colors::waiter(reading_key(&key), move |lines| {
        keep_spans(key, lines);
    })
}

/// Has the runs of `text` there at once.
#[cfg(all(test, feature = "capture"))]
pub(super) fn read_spans(id: Id, language: Option<&str>, text: &str) {
    keep_spans(highlight_key(id, language, text), highlight(language, text));
}

/// Layout inputs for the expanded dialog's virtualized line list.
#[derive(Clone, Copy)]
pub(super) struct ViewerLayout {
    pub(super) inner_width: f32,
    pub(super) max_height: f32,
    pub(super) wrap: bool,
    pub(super) tail_chars: usize,
}

/// Estimated pixel height of a single logical line at `inner_width`, used for initial virtualized list hints
/// and viewport height calculation before items are measured in `prepaint`.
pub(super) fn estimated_line_height(
    line: &str,
    extra_chars: usize,
    inner_width: f32,
    wrap: bool,
) -> f32 {
    if !wrap {
        return LINE_HEIGHT;
    }
    let chars_per_line = (inner_width / ESTIMATED_CHAR_WIDTH).floor().max(1.) as usize;
    let chars = line.chars().count() + extra_chars;
    chars.max(1).div_ceil(chars_per_line) as f32 * LINE_HEIGHT
}

/// Explicit height for the expanded viewer's virtualized `List` (`ListSizingBehavior::Auto`), clamped between
/// [`VIEWER_MIN_HEIGHT`] and `layout.max_height`. Prefers measured item heights where available and stops once
/// `max_height` is reached so large files stay O(1) per frame.
pub(super) fn viewer_list_height(
    state: &ListState,
    text: &str,
    ranges: &[(usize, usize)],
    layout: ViewerLayout,
) -> f32 {
    let min_height = VIEWER_MIN_HEIGHT.min(layout.max_height);
    let mut total = VIEWER_PADDING * 2.;
    let count = ranges.len();
    for (index, &(start, end)) in ranges.iter().enumerate() {
        let height = state
            .measured_size(index)
            .map(|size| f32::from(size.height))
            .unwrap_or_else(|| {
                let extra = if index + 1 == count {
                    layout.tail_chars
                } else {
                    0
                };
                estimated_line_height(&text[start..end], extra, layout.inner_width, layout.wrap)
            });
        total += height;
        if total >= layout.max_height {
            return layout.max_height;
        }
    }
    total.clamp(min_height, layout.max_height)
}

/// The dialog's list of lines: drawn as they scroll into view, measured as drawn.
pub(super) struct ViewerList {
    id: Id,
    lines: usize,
    text_hash: u64,
    tail_chars: usize,
    wrap: bool,
    language: String,
    pub(super) state: ListState,
}

impl Root {
    /// The list of the dialog's lines, made again when the file, its text, its wrapping or its language changes.
    pub(super) fn file_viewer_list(
        &self,
        id: Id,
        text: &str,
        ranges: &[(usize, usize)],
        language: &str,
        layout: ViewerLayout,
    ) -> ListState {
        let hash = text_hash(text);
        let mut held = self.file_viewer.borrow_mut();
        if let Some(list) = held.as_ref()
            && list.id == id
            && list.lines == ranges.len()
            && list.text_hash == hash
            && list.tail_chars == layout.tail_chars
            && list.wrap == layout.wrap
            && list.language == language
        {
            return list.state.clone();
        }
        let state = ListState::new(0, ListAlignment::Top, px(400.));
        let count = ranges.len();
        state.reset_with_items(ranges.iter().enumerate().map(|(index, &(start, end))| {
            let extra = if index + 1 == count {
                layout.tail_chars
            } else {
                0
            };
            ListItemInit::Estimated(px(estimated_line_height(
                &text[start..end],
                extra,
                layout.inner_width,
                layout.wrap,
            )))
        }));
        *held = Some(ViewerList {
            id,
            lines: count,
            text_hash: hash,
            tail_chars: layout.tail_chars,
            wrap: layout.wrap,
            language: language.to_owned(),
            state: state.clone(),
        });
        state
    }

    /// Where a drag that started in the dialog scrolls: its list of lines.
    pub(super) fn file_viewer_scroll(&self) -> Option<ListState> {
        let anchor = self.selection.borrow().anchor()?;
        (block_scope(anchor.key.1) == FILE_VIEWER_SCOPE)
            .then(|| {
                self.file_viewer
                    .borrow()
                    .as_ref()
                    .map(|list| list.state.clone())
            })
            .flatten()
    }

    /// The text selected in a text file (its card or the dialog), or `None` when the selection is elsewhere.
    pub(super) fn file_selected_text(&self) -> Option<String> {
        let selection = self.selection.borrow();
        let (start, _) = selection.range()?;
        let scope = block_scope(start.key.1);
        let base = match scope {
            FILE_PREVIEW_SCOPE => crate::inline::FILE_PREVIEW_BLOCK_OFFSET,
            FILE_VIEWER_SCOPE => FILE_VIEWER_BLOCK_OFFSET,
            _ => return None,
        };
        let id = start.key.0;
        if scope == FILE_VIEWER_SCOPE
            && self.file_expanded.as_ref().is_none_or(|open| open.id != id)
        {
            return Some(String::new());
        }
        let text = self.texts.get(&format!("text:{id}"))?;
        let (from, to) = line_range(&selection, id, base)?;
        Some(text_between(text, from, to))
    }

    /// Ctrl+A with the dialog open: all of its text, unless the language search field has the keys.
    pub(super) fn file_viewer_select_all(&mut self, window: &gpui::Window, cx: &gpui::App) -> bool {
        let Some(open) = self.file_expanded.as_ref() else {
            return false;
        };
        let searching = self.file_menu.as_ref().is_some_and(|menu| {
            menu.search.as_ref().is_some_and(|(editor, _)| {
                gpui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window)
            })
        });
        if searching {
            return false;
        }
        let Some(text) = self.texts.get(&super::files::text_key(open)) else {
            return true;
        };
        let (from, to) = whole_text(open.id, text);
        self.selection.borrow_mut().select_range(from, to);
        true
    }

    /// Closing the dialog drops a selection made in it.
    pub(super) fn close_file_viewer(&mut self) {
        self.file_expanded = None;
        let mut selection = self.selection.borrow_mut();
        if selection
            .anchor()
            .is_some_and(|anchor| block_scope(anchor.key.1) == FILE_VIEWER_SCOPE)
        {
            selection.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inline::{FILE_PREVIEW_BLOCK_OFFSET, Selection};

    #[test]
    fn preview_keeps_fifty_thousand_and_one_bytes_and_strips_like_sj() {
        let (text, left) = preview_text(b"one\r\ntwo\tthree\x07\xc2\xa0four");
        assert_eq!(text, "one\ntwo\tthreefour");
        assert_eq!(left, 0);
        let long = vec![b'a'; PREVIEW_BYTES + 1000];
        let (text, left) = preview_text(&long);
        assert_eq!(left, 1000);
        assert_eq!(text.len(), PREVIEW_BYTES - 1);
        assert_eq!(
            sanitize("a\u{200B}b\u{3164}c\u{2028}d\u{FEFF}e"),
            "abcde".to_owned()
        );
    }

    #[test]
    fn text_between_keeps_line_breaks_and_empty_lines() {
        let text = "alpha\n\ngamma delta\nepsilon";
        assert_eq!(text_between(text, (0, 2), (2, 5)), "pha\n\ngamma");
        assert_eq!(text_between(text, (2, 5), (0, 2)), "pha\n\ngamma");
        assert_eq!(text_between(text, (1, 0), (1, 0)), "");
        assert_eq!(text_between(text, (3, 0), (3, 99)), "epsilon");
        assert_eq!(text_between("é", (0, 1), (0, 2)), "é");
    }

    #[test]
    fn select_all_spans_the_whole_dialog_text() {
        let text = "first\nsecond\n\nlast line";
        let (from, to) = whole_text(7, text);
        let mut selection = Selection::default();
        selection.select_range(from, to);
        let (start, end) = line_range(&selection, 7, FILE_VIEWER_BLOCK_OFFSET).expect("range");
        assert_eq!(text_between(text, start, end), text);
        assert_eq!(block_scope(from.key.1), FILE_VIEWER_SCOPE);
        assert_eq!(block_scope(to.key.1), FILE_VIEWER_SCOPE);
    }

    #[test]
    fn ranges_across_lines_map_to_the_file_text() {
        let text = "fn main() {\n    println!(\"hi\");\n}\n";
        let mut selection = Selection::default();
        selection.select_range(
            Position {
                key: (3, FILE_PREVIEW_BLOCK_OFFSET + 1),
                offset: 4,
            },
            Position {
                key: (3, FILE_PREVIEW_BLOCK_OFFSET),
                offset: 3,
            },
        );
        let (from, to) = line_range(&selection, 3, FILE_PREVIEW_BLOCK_OFFSET).expect("range");
        assert_eq!(text_between(text, from, to), "main() {\n    ");
        assert_eq!(block_scope(FILE_PREVIEW_BLOCK_OFFSET), FILE_PREVIEW_SCOPE);
        assert!(line_range(&selection, 4, FILE_PREVIEW_BLOCK_OFFSET).is_none());
    }

    #[test]
    fn notice_reads_what_is_left() {
        assert_eq!(bytes_left_notice(0), None);
        assert!(bytes_left_notice(7_000).is_some_and(|notice| notice.starts_with("... (")));
    }

    #[test]
    fn viewer_height_accounts_for_wrapping_padding_and_bounds() {
        let short = "single line";
        let short_ranges = [(0, short.len())];
        let short_state = ListState::new(1, ListAlignment::Top, px(400.));
        assert_eq!(
            viewer_list_height(
                &short_state,
                short,
                &short_ranges,
                ViewerLayout {
                    inner_width: 1006.,
                    max_height: 560.,
                    wrap: true,
                    tail_chars: 0,
                },
            ),
            VIEWER_MIN_HEIGHT
        );

        let wrapped_line = "x".repeat(250);
        assert!(estimated_line_height(&wrapped_line, 0, 1006., true) >= LINE_HEIGHT * 3.);
        assert_eq!(
            estimated_line_height(&wrapped_line, 0, 1006., false),
            LINE_HEIGHT
        );

        // 15 long wrapped lines exceed 560px even though 15 unwrapped lines are only 240px.
        let many_wrapped = vec![wrapped_line; 15].join("\n");
        let ranges: Vec<(usize, usize)> = lines(&many_wrapped)
            .iter()
            .scan(0usize, |at, line| {
                let start = *at;
                *at += line.len() + 1;
                Some((start, start + line.len()))
            })
            .collect();
        let state = ListState::new(ranges.len(), ListAlignment::Top, px(400.));
        assert_eq!(
            viewer_list_height(
                &state,
                &many_wrapped,
                &ranges,
                ViewerLayout {
                    inner_width: 1006.,
                    max_height: 560.,
                    wrap: true,
                    tail_chars: 0,
                },
            ),
            560.
        );
        assert_eq!(
            viewer_list_height(
                &state,
                &many_wrapped,
                &ranges,
                ViewerLayout {
                    inner_width: 1006.,
                    max_height: 560.,
                    wrap: false,
                    tail_chars: 0,
                },
            ),
            15. * LINE_HEIGHT + VIEWER_PADDING * 2.
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::{
        FILE_VIEWER_BLOCK_OFFSET, Root, VIEWER_MIN_HEIGHT, VIEWER_PADDING, bytes_left_notice,
    };
    use crate::net::request_channel;
    use dc_state::Attachment;
    use gpui::{
        Entity, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase,
        VisualContext, VisualTestContext, point, px, size,
    };
    use serde_json::json;

    fn run_on_big_stack(test: fn(&mut TestAppContext)) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                test(&mut app);
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn setup_viewer(
        cx: &mut TestAppContext,
        attachment: Attachment,
        text: String,
        bytes_left: u64,
    ) -> (Entity<Root>, &mut VisualTestContext) {
        crate::ui::motion::reset_for_tests();
        crate::ui::motion::set_window_active(true);
        crate::ui::motion::freeze(Some(1000.));
        crate::ui::motion::begin_frame(true);

        let (requests, _rx) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        let win = cx.window_handle();
        cx.simulate_window_resize(win, size(px(1280.), px(720.)));

        let key = crate::ui::files::text_key(&attachment);
        root.update(cx, |root, cx| {
            root.setting_choices
                .insert("sync_reduced_motion", crate::ui::settings::Choice::On(false));
            root.setting_choices
                .insert("reduced_motion", crate::ui::settings::Choice::On(true));
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "viewer_test"},
                    "guilds": [],
                    "private_channels": []
                }),
            );
            root.ready = true;
            root.texts.insert(key.clone(), text);
            if bytes_left > 0 {
                root.text_bytes_left.insert(key, bytes_left);
            }
            root.file_expanded = Some(attachment);
            cx.notify();
        });
        cx.run_until_parked();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        (root, cx)
    }

    fn synthetic_wrapped_log(line_count: usize, last_marker: &str) -> String {
        (0..line_count)
            .map(|i| {
                if i + 1 == line_count {
                    format!(
                        "2026-01-01T00:02:{:02}.000000Z DEBUG {last_marker} synthetic::transport: final wrapped entry for https://example.invalid/api/v9/channels/100000000000000000/messages/{i:04} retrying after simulated timeout alpha beta gamma delta epsilon zeta eta theta iota kappa",
                        i % 60
                    )
                } else {
                    format!(
                        "2026-01-01T00:00:{:02}.000000Z DEBUG synthetic::transport: request attempt {i:03} failed early for https://example.invalid/api/v9/channels/100000000000000000/messages/{i:04} retrying on fresh connection alpha beta gamma delta epsilon zeta eta theta iota kappa",
                        i % 60
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn expanded_wrapped_log_scrolls_to_last_line_with_footer_clearance() {
        run_on_big_stack(|app| {
            const ATTACHMENT_ID: u64 = 9001;
            const LINE_COUNT: usize = 120;
            const BYTES_LEFT: u64 = 683_000;
            const LAST_MARKER: &str = "FINAL-SYNTHETIC-LOG-LINE-MARKER";

            let attachment = Attachment {
                id: ATTACHMENT_ID,
                filename: "synthetic-worker.log".to_owned(),
                content_type: Some("text/plain".to_owned()),
                size: 733_000,
                ..Attachment::default()
            };
            let text = synthetic_wrapped_log(LINE_COUNT, LAST_MARKER);
            let (root, cx) = setup_viewer(app, attachment, text, BYTES_LEFT);

            let state = root.read_with(cx, |root, _| {
                root.file_viewer
                    .borrow()
                    .as_ref()
                    .expect("file viewer list state initialized")
                    .state
                    .clone()
            });
            let first_key = (ATTACHMENT_ID, FILE_VIEWER_BLOCK_OFFSET);
            let last_ix = LINE_COUNT - 1;
            let last_key = (ATTACHMENT_ID, FILE_VIEWER_BLOCK_OFFSET + last_ix as u32);

            // Virtualization: off-screen lines near the end stay unmeasured until scrolled to.
            assert!(
                state.measured_size(last_ix).is_none(),
                "last line should remain unmeasured while scrolled to top"
            );
            assert!(
                root.read_with(cx, |root, _| root.selection.borrow().drawn_bounds(last_key))
                    .is_none(),
                "last line should not be painted while scrolled to top"
            );

            // Confirm the synthetic log lines actually wrap at the modal width.
            let first_lines = root
                .read_with(cx, |root, _| root.selection.borrow().drawn_lines(first_key))
                .expect("first line drawn");
            assert!(
                first_lines.len() >= 2,
                "synthetic log line should wrap across multiple visual lines, got {first_lines:?}"
            );

            // Scroll down via wheel events until reaching the end of the file.
            let list_bounds = state.viewport_bounds();
            let center = list_bounds.center();
            cx.simulate_mouse_move(center, None, Modifiers::none());
            for _ in 0..40 {
                let reached = root.read_with(cx, |root, _| {
                    state.is_scrolled_to_end() == Some(true)
                        && root.selection.borrow().drawn_bounds(last_key).is_some()
                });
                if reached {
                    break;
                }
                cx.simulate_event(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
                    modifiers: Modifiers::none(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                cx.run_until_parked();
            }

            // Scrolling further past the bottom and redrawing must stay pinned at the end.
            cx.simulate_event(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            });
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();

            assert_eq!(
                state.is_scrolled_to_end(),
                Some(true),
                "wrapped log viewer should reach the end of the file"
            );
            let last_bounds = root
                .read_with(cx, |root, _| root.selection.borrow().drawn_bounds(last_key))
                .expect("last line must be rendered when scrolled to bottom");
            let last_lines = root
                .read_with(cx, |root, _| root.selection.borrow().drawn_lines(last_key))
                .expect("last line fragments recorded");
            let normalized: String = last_lines
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let expected_notice = bytes_left_notice(BYTES_LEFT).expect("bytes-left notice");
            assert!(
                normalized.contains(LAST_MARKER),
                "last rendered line should contain final marker, got: {normalized}"
            );
            assert!(
                normalized.contains(&expected_notice),
                "last rendered line should include bytes-left notice ({expected_notice}), got: {normalized}"
            );

            let list_bounds = state.viewport_bounds();
            let footer = cx
                .debug_bounds("file-expanded-footer")
                .expect("expanded file modal footer should be drawn");
            assert!(
                footer.top() >= list_bounds.bottom() - px(0.5),
                "footer must sit below the scrollable text viewport: list={list_bounds:?}, footer={footer:?}"
            );
            assert!(
                last_bounds.top() >= list_bounds.top(),
                "last line must start inside the viewport: list={list_bounds:?}, last={last_bounds:?}"
            );
            assert!(
                last_bounds.bottom() <= list_bounds.bottom() - px(VIEWER_PADDING - 0.5),
                "last line must clear list bottom padding: list={list_bounds:?}, last={last_bounds:?}"
            );
            assert!(
                last_bounds.bottom() <= footer.top() - px(VIEWER_PADDING - 0.5),
                "last line must stay cleanly above the footer: footer={footer:?}, last={last_bounds:?}"
            );
        });
    }

    #[test]
    fn expanded_short_files_keep_minimum_height_and_medium_wrapped_files_scroll_to_end() {
        run_on_big_stack(|app| {
            let short = Attachment {
                id: 9002,
                filename: "short.txt".to_owned(),
                content_type: Some("text/plain".to_owned()),
                size: 24,
                ..Attachment::default()
            };
            let (root, cx) = setup_viewer(app, short, "synthetic single line".to_owned(), 0);
            let short_height = root.read_with(cx, |root, _| {
                f32::from(
                    root.file_viewer
                        .borrow()
                        .as_ref()
                        .expect("short viewer state")
                        .state
                        .viewport_bounds()
                        .size
                        .height,
                )
            });
            assert!(
                (short_height - VIEWER_MIN_HEIGHT).abs() < 1.0,
                "single-line file should keep minimum viewport height {VIEWER_MIN_HEIGHT}, got {short_height}"
            );

            // 15 wrapped lines (~720px wrapped vs 240px unwrapped) must use the full max viewport height
            // and scroll cleanly to the last line above the footer.
            const MEDIUM_ID: u64 = 9003;
            const MEDIUM_LINES: usize = 15;
            const MARKER: &str = "MEDIUM-WRAPPED-END-MARKER";
            let medium = Attachment {
                id: MEDIUM_ID,
                filename: "medium.log".to_owned(),
                content_type: Some("text/plain".to_owned()),
                size: 4_000,
                ..Attachment::default()
            };
            let key = crate::ui::files::text_key(&medium);
            let text = synthetic_wrapped_log(MEDIUM_LINES, MARKER);
            root.update(cx, |root, cx| {
                root.texts.insert(key, text);
                root.file_expanded = Some(medium);
                cx.notify();
            });
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();

            let state = root.read_with(cx, |root, _| {
                root.file_viewer
                    .borrow()
                    .as_ref()
                    .expect("medium viewer state")
                    .state
                    .clone()
            });
            let list_bounds = state.viewport_bounds();
            assert!(
                f32::from(list_bounds.size.height) >= 559.,
                "15 wrapped lines should expand to max viewport height, got {list_bounds:?}"
            );

            let last_key = (
                MEDIUM_ID,
                FILE_VIEWER_BLOCK_OFFSET + (MEDIUM_LINES - 1) as u32,
            );
            let center = list_bounds.center();
            cx.simulate_mouse_move(center, None, Modifiers::none());
            for _ in 0..10 {
                cx.simulate_event(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-400.))),
                    modifiers: Modifiers::none(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                cx.run_until_parked();
            }

            let last_bounds = root
                .read_with(cx, |root, _| root.selection.borrow().drawn_bounds(last_key))
                .expect("last line of medium wrapped file must be visible at bottom");
            let footer = cx
                .debug_bounds("file-expanded-footer")
                .expect("footer drawn");
            assert!(
                last_bounds.bottom() <= footer.top() - px(VIEWER_PADDING - 0.5),
                "last line must clear footer: footer={footer:?}, last={last_bounds:?}"
            );
        });
    }
}
