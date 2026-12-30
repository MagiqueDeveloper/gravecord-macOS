//! The text field on gpui's input handler, so the OS input method composes straight into it (Turkish, CJK).
//! Used by the composer; search and every other field follow.

use crate::editor_atoms::{self as atoms, Atom, AtomKind, Bias};
use crate::spellcheck;
use crate::text_buffer::TextBuffer;
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, Render, SharedString, Size, Style, Task, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, point, prelude::*, px, size,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

#[path = "editor_drag.rs"]
mod drag;
#[path = "editor_format.rs"]
mod format;
#[path = "editor_rich.rs"]
mod rich;
use rich::Line;
#[cfg(target_os = "macos")]
pub(crate) use rich::check_rtl_carets;
pub use rich::{AtomLook, Pill};

/// Windows documents WM_IME_CHAR as WM_CHAR for Unicode windows. Passing
/// it to DefWindowProc instead queues a fresh WM_CHAR after any following
/// backspaces. That reverses edits from input methods which replace a word
/// in several steps, such as Telex. Deliver the committed UTF-16 units in
/// order to GPUI's own focused input handler. Leave marked composition,
/// normal key dispatch, and every other window alone.
#[cfg(windows)]
pub(crate) fn install_ime_input(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{IsWindowUnicode, WM_CHAR, WM_IME_CHAR, WM_NCDESTROY},
        },
    };

    unsafe extern "system" fn committed_text(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        // SAFETY: installed only on the GPUI window that owns this callback.
        // No references or window data survive a call to the next handler.
        unsafe {
            if msg == WM_NCDESTROY {
                let _ = RemoveWindowSubclass(hwnd, Some(committed_text), id);
            }
            let msg = if msg == WM_IME_CHAR { WM_CHAR } else { msg };
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(raw.hwnd.get() as *mut _);
    // SAFETY: called on the window's UI thread during creation. The
    // callback detaches itself on destruction and owns no allocation.
    unsafe {
        if IsWindowUnicode(hwnd).as_bool()
            && !SetWindowSubclass(hwnd, Some(committed_text), 1, 0).as_bool()
        {
            tracing::warn!("ordered IME input unavailable");
        }
    }
}

/// Windows reports AltGr as Ctrl+Alt. With a character of its own the press is typing, not a shortcut.
pub(crate) fn is_altgr_text(stroke: &gpui::Keystroke) -> bool {
    stroke.modifiers.control && stroke.modifiers.alt && stroke.key_char.is_some()
}

/// Primary editor shortcut modifier (`Cmd` on macOS, `Ctrl` elsewhere) without extraneous modifiers.
fn is_editor_shortcut(stroke: &gpui::Keystroke, mac: bool) -> bool {
    let m = stroke.modifiers;
    let primary = if mac {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    };
    primary && !m.alt && !m.function && !is_altgr_text(stroke)
}

/// macOS Cocoa/Emacs control editing chord (`Ctrl+...` without `Cmd`, `Option`, or `Fn`).
fn is_mac_emacs_control(stroke: &gpui::Keystroke, mac: bool) -> bool {
    let m = stroke.modifiers;
    mac && m.control && !m.platform && !m.alt && !m.function
}

fn delete_backward(
    buffer: &mut TextBuffer,
    voids: &[Atom],
    token: Option<Range<usize>>,
    word: bool,
    line: bool,
) {
    if let Some(range) = token {
        buffer.set_caret(range.end);
        buffer.select_to(range.start);
    }
    if (word || line) && buffer.selection().is_empty() {
        let target = if line {
            buffer.line_start()
        } else {
            buffer.word_left()
        };
        let at = atoms::snap(voids, target, Bias::Start);
        buffer.select_to(at);
    }
    if let Some(void) = buffer
        .selection()
        .is_empty()
        .then(|| atoms::ending_at(voids, buffer.caret()))
        .flatten()
    {
        buffer.set_caret(void.end);
        buffer.select_to(void.start);
    }
    buffer.backspace();
}

fn delete_forward(
    buffer: &mut TextBuffer,
    voids: &[Atom],
    token: Option<Range<usize>>,
    word: bool,
    line: bool,
) {
    if let Some(range) = token {
        buffer.set_caret(range.start);
        buffer.select_to(range.end);
    }
    if (word || line) && buffer.selection().is_empty() {
        let target = if line {
            buffer.line_end()
        } else {
            buffer.word_right()
        };
        let at = atoms::snap(voids, target, Bias::End);
        buffer.select_to(at);
    }
    if let Some(void) = buffer
        .selection()
        .is_empty()
        .then(|| atoms::starting_at(voids, buffer.caret()))
        .flatten()
    {
        buffer.set_caret(void.start);
        buffer.select_to(void.end);
    }
    buffer.delete();
}

/// The composer's text: 16px on 22px lines. Other fields (the quick switcher's 22px) set their own.
pub const LINE_HEIGHT: f32 = 22.;
pub const FONT_SIZE: f32 = 16.;

/// How long the text rests before it goes to the checker: the 250 ms the page's own language detector waits
/// (`debounce(..., 250)` in module 334604).
const SPELL_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);

/// What a right click on the field found: the word it landed on when that word is misspelled (its byte range and
/// text), and the selected text for Cut and Copy.
pub struct ContextClick {
    pub word: Option<(Range<usize>, String)>,
    pub selected: String,
}

thread_local! {
    /// The field the last right button release landed on, and where: the window's root takes it to open the text area
    /// menu (module 216603) after the field's own handlers ran.
    static RIGHT_CLICK: RefCell<Option<(gpui::WeakEntity<Editor>, Point<Pixels>)>> = const { RefCell::new(None) };
}

/// The field a right button release at `at` landed on, once: the root's handler runs after the field's.
pub fn take_right_click(at: Point<Pixels>) -> Option<gpui::WeakEntity<Editor>> {
    RIGHT_CLICK
        .with(|click| click.borrow_mut().take())
        .filter(|(_, position)| *position == at)
        .map(|(editor, _)| editor)
}

/// The squiggle's red, wavelength and amplitude: Blink's `DocumentMarkerPainter` constants (the bundle has none).
const SQUIGGLE_RED: u32 = 0xff0000;
const SQUIGGLE_STEP: f32 = 2.;
const SQUIGGLE_AMPLITUDE: f32 = 2.;
const SQUIGGLE_THICKNESS: f32 = 1.;

/// The misspellings of the text, kept while the text changes.
#[derive(Default)]
struct Spell {
    /// Byte ranges of misspelled words in `text`.
    raw: Vec<Range<usize>>,
    /// The text `raw` belongs to.
    text: String,
    /// The text last sent to the checker.
    requested: String,
    /// The text changed by typing and the caret has not moved by hand since: the word at the caret is left unmarked.
    typing_hold: bool,
    task: Option<Task<()>>,
}

pub enum EditorEvent {
    Submit(String),
    Cancel,
    /// The text changed by hand: typing, the input method, pasting, cutting, deleting or undoing.
    Edited,
}

thread_local! {
    /// The focused field's origin and caret last reported to the input method.
    static IME_SPOT: std::cell::Cell<Option<(Point<Pixels>, usize)>> = const { std::cell::Cell::new(None) };
}

/// A colour in [`EditorStyle`]: either a design-system token resolved against the active theme at paint time, a
/// fixed colour for surfaces with their own palette (such as themed user profiles), or a Light-theme token override
/// that keeps dark themes on an exact measured colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StyleColor {
    Token(&'static str),
    Fixed(Hsla),
    LightToken { light: &'static str, dark: Hsla },
    /// The hint of a message box, which some colour themes make fainter.
    MessagePlaceholder,
}

impl StyleColor {
    pub fn resolve(self) -> Hsla {
        match self {
            Self::Token(name) => crate::ui::color(name).into(),
            Self::Fixed(colour) => colour,
            Self::MessagePlaceholder => crate::ui::message_placeholder().into(),
            Self::LightToken { light, dark } => {
                if crate::ui::theme() == dc_tokens::Theme::Light {
                    crate::ui::color(light).into()
                } else {
                    dark
                }
            }
        }
    }
}

/// Resolves `style.selection` for the active theme. Dark, Darker and Midnight keep the measured `#093da7` highlight
/// unchanged (~8.5:1 against `#f3f3f4`). Because editors paint glyphs in their own run colours rather than swapping
/// to white `HighlightText` as Chromium on Windows does, Light uses `--blue-230` (`#b8d7ff`, ~9.1:1 on `#2e2e34`) for
/// dark text while preserving the dark highlight for light-on-dark surfaces (e.g. white text or dark themed profiles).
fn resolve_selection(style: &EditorStyle) -> Hsla {
    match style.selection {
        StyleColor::LightToken { light, dark } => {
            if crate::ui::theme() == dc_tokens::Theme::Light && style.text.resolve().l < 0.5 {
                crate::ui::color(light).into()
            } else {
                dark
            }
        }
        other => other.resolve(),
    }
}

impl From<Hsla> for StyleColor {
    fn from(colour: Hsla) -> Self {
        Self::Fixed(colour)
    }
}

impl From<gpui::Rgba> for StyleColor {
    fn from(colour: gpui::Rgba) -> Self {
        Self::Fixed(colour.into())
    }
}

impl From<&'static str> for StyleColor {
    fn from(token: &'static str) -> Self {
        Self::Token(token)
    }
}

#[derive(Clone)]
pub struct EditorStyle {
    pub font: Font,
    pub size: f32,
    pub line_height: f32,
    pub text: StyleColor,
    pub placeholder: StyleColor,
    /// The placeholder in italics (the profile note's "Click to add a note").
    pub placeholder_italic: bool,
    pub selection: StyleColor,
    pub caret: StyleColor,
}

impl EditorStyle {
    /// Returns the active font for this editor: the UI font of the theme or the FontLoader plugin, and the theme's
    /// weight, when the style uses the default UI family (`gg sans`).
    fn resolved_font(&self) -> Font {
        follow_ui_font(
            self.font.clone(),
            crate::ui::ui_font(),
            crate::ui::ui_font_weight(),
        )
    }
}

/// `font` in the UI `family` and `weight` when it is in the default UI family. The message box inherits the page's
/// `--font-primary` as any other text does (`body{font-family:var(--font-primary)}`), so a font that replaces it
/// reaches the box too. `weight` replaces only the regular weight.
fn follow_ui_font(mut font: Font, family: SharedString, weight: Option<gpui::FontWeight>) -> Font {
    if font.family.as_ref() == "gg sans" {
        font.family = family;
        if (font.weight.0 - 400.).abs() < f32::EPSILON
            && let Some(weight) = weight
        {
            font.weight = weight;
        }
    }
    font
}

/// Blink's caret rhythm (`LayoutTheme::CaretBlinkInterval`, which on Windows is the system's `GetCaretBlinkTime`, 530 ms
/// by default): shown for one interval from the last edit or selection move, hidden for the next, and so on. The
/// bundle has no part in it, and `prefers-reduced-motion` does not touch the caret in Chromium.
pub const CARET_BLINK_MS: u64 = 530;

/// Whether the caret is drawn `since_activity_ms` after the last edit, selection move or focus. `interval_ms` 0
/// means the system turned blinking off: the caret stays solid.
pub fn caret_visible(since_activity_ms: u64, interval_ms: u64) -> bool {
    interval_ms == 0 || (since_activity_ms / interval_ms).is_multiple_of(2)
}

/// Milliseconds until the caret next changes between shown and hidden.
pub fn caret_next_toggle_ms(since_activity_ms: u64, interval_ms: u64) -> u64 {
    interval_ms.max(1) - since_activity_ms % interval_ms.max(1)
}

/// What the caret's drawing depends on.
#[derive(Clone, Copy)]
pub struct CaretFacts {
    pub active: bool,
    /// The animation clock is stopped (parity frames): the caret stays solid.
    pub frozen: bool,
    pub selection_empty: bool,
    pub interval_ms: u64,
    pub elapsed_ms: u64,
}

/// Whether the caret of a focused field is drawn, and after how many ms the field must be drawn again (`None`: never,
/// the state cannot change by itself). An inactive window and a range selection draw no caret and wake nothing.
#[derive(Debug, PartialEq, Eq)]
pub struct CaretPlan {
    pub visible: bool,
    pub wake_ms: Option<u64>,
}

pub fn caret_plan(facts: CaretFacts) -> CaretPlan {
    if !facts.active || !facts.selection_empty {
        return CaretPlan {
            visible: false,
            wake_ms: None,
        };
    }
    if facts.frozen || facts.interval_ms == 0 {
        return CaretPlan {
            visible: true,
            wake_ms: None,
        };
    }
    CaretPlan {
        visible: caret_visible(facts.elapsed_ms, facts.interval_ms),
        wake_ms: Some(caret_next_toggle_ms(facts.elapsed_ms, facts.interval_ms)),
    }
}

/// The system's caret blink time in ms; 0 when the user turned blinking off (`INFINITE`).
#[cfg(windows)]
fn system_blink_ms() -> u64 {
    // SAFETY: a plain query with no arguments.
    match unsafe { windows::Win32::UI::WindowsAndMessaging::GetCaretBlinkTime() } {
        0 => CARET_BLINK_MS,
        u32::MAX => 0,
        ms => u64::from(ms),
    }
}

#[cfg(not(windows))]
fn system_blink_ms() -> u64 {
    CARET_BLINK_MS
}

/// Draws that the blink asked for, over the process's life (the harness prints it with `motion idle`).
pub static BLINK_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Where the blink stands: what the field looked like at the last paint, so a change restarts the caret solid.
#[derive(Default)]
struct Blink {
    signature: u64,
    focused: bool,
    since: Option<std::time::Instant>,
    task: Option<Task<()>>,
}

#[derive(Default)]
struct Laid {
    blink: Blink,
    line_height: Pixels,
    /// Each paragraph with the byte offset it starts at.
    lines: Vec<(Line, usize)>,
    bounds: Option<Bounds<Pixels>>,
    /// The clip the text was painted in: the part of it a scrolling box shows.
    view: Option<Bounds<Pixels>>,
    /// A masked field (a password) shows one bullet per character: the real text, to map offsets into the bullets.
    masked_text: Option<String>,
}

#[derive(Clone, Copy)]
struct VerticalMove {
    x: Pixels,
    caret: usize,
    position: Point<Pixels>,
    width: Pixels,
}

/// Where the caret's line was drawn (`Editor::caret_line`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretLine {
    pub top: Pixels,
    pub height: Pixels,
    pub caret: usize,
    pub len: usize,
}

/// The scroll offset (negative, as gpui keeps it) that brings a caret line spanning `top..top + height` into a view
/// spanning `view_top..view_bottom` scrolled to `offset`; `None` while the line is already in view.
pub fn scroll_to_caret(
    offset: f32,
    view_top: f32,
    view_bottom: f32,
    top: f32,
    height: f32,
) -> Option<f32> {
    if top < view_top {
        Some((offset + (view_top - top)).min(0.))
    } else if top + height > view_bottom {
        Some(offset - (top + height - view_bottom))
    } else {
        None
    }
}

/// The caret and text length a scrolling box last followed.
type CaretSeen = Rc<std::cell::Cell<Option<(usize, usize)>>>;

/// Keeps the caret of `editor` in view inside the scrolling box `handle` follows after the caret moved or the text
/// changed, as a browser does for a focused text field; a wheel scroll is left alone while the caret stays put. Painted
/// after the editor, whose paint lays the caret's line out for the frame.
pub(crate) fn caret_follow(
    editor: Entity<Editor>,
    handle: gpui::ScrollHandle,
    seen: CaretSeen,
) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |_, _, window, cx| {
            let (focused, line) = {
                let editor = editor.read(cx);
                (editor.focus.is_focused(window), editor.caret_line())
            };
            if !focused {
                return;
            }
            let Some(line) = line else {
                return;
            };
            if seen.replace(Some((line.caret, line.len))) == Some((line.caret, line.len)) {
                return;
            }
            let view = handle.bounds();
            let offset = handle.offset();
            if let Some(next) = scroll_to_caret(
                f32::from(offset.y),
                f32::from(view.top()),
                f32::from(view.bottom()),
                f32::from(line.top),
                f32::from(line.height),
            ) {
                handle.set_offset(gpui::point(offset.x, px(next)));
                window.refresh();
            }
        },
    )
    .absolute()
    .size_0()
}

/// The bullet a masked field shows for each character.
const MASK: char = '\u{2022}';

impl Laid {
    fn caret_position(
        &self,
        caret: usize,
        vertical: Option<VerticalMove>,
    ) -> Option<Point<Pixels>> {
        vertical
            .filter(|motion| {
                motion.caret == caret
                    && self
                        .bounds
                        .is_some_and(|bounds| bounds.size.width == motion.width)
            })
            .map(|motion| motion.position)
            .or_else(|| self.position(caret))
    }

    /// An offset in the real text as an offset in the shown text.
    fn shown_offset(&self, offset: usize) -> usize {
        match &self.masked_text {
            Some(text) => text[..offset.min(text.len())].chars().count() * MASK.len_utf8(),
            None => offset,
        }
    }

    /// An offset in the shown text as an offset in the real text.
    fn real_offset(&self, shown: usize) -> usize {
        match &self.masked_text {
            Some(text) => text
                .char_indices()
                .nth(shown / MASK.len_utf8())
                .map_or(text.len(), |(at, _)| at),
            None => shown,
        }
    }

    fn line_height(&self) -> Pixels {
        if self.line_height > px(0.) {
            self.line_height
        } else {
            px(LINE_HEIGHT)
        }
    }

    fn paragraph_tops(&self) -> Vec<Pixels> {
        let mut top = px(0.);
        self.lines
            .iter()
            .map(|(line, _)| {
                let current = top;
                top += line.height(self.line_height());
                current
            })
            .collect()
    }

    fn position(&self, offset: usize) -> Option<Point<Pixels>> {
        let tops = self.paragraph_tops();
        for (index, (line, start)) in self.lines.iter().enumerate().rev() {
            if offset >= *start {
                let local = self.shown_offset(offset) - self.shown_offset(*start);
                let position = line.position(local, self.line_height())?;
                return Some(point(position.x, tops[index] + position.y));
            }
        }
        None
    }

    /// The x of `offset` on the row at `y`, one of the two rows that meet at `offset`.
    fn x_on_row(&self, offset: usize, y: Pixels) -> Pixels {
        let tops = self.paragraph_tops();
        let index = tops.iter().rposition(|top| y >= *top).unwrap_or(0);
        match self.lines.get(index) {
            Some((Line::Rich(rich), start)) if offset >= *start => {
                let row = ((y - tops[index]) / self.line_height()).round() as usize;
                rich.caret_x(row, offset - start)
            }
            _ => px(0.),
        }
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let tops = self.paragraph_tops();
        let index = tops.iter().rposition(|top| position.y >= *top).unwrap_or(0);
        let Some((line, start)) = self.lines.get(index) else {
            return 0;
        };
        let local = point(position.x, position.y - tops[index]);
        let found = line.closest(local, self.line_height());
        let shown = self.shown_offset(*start) + found;
        self.real_offset(shown)
    }

    /// The void under `position`, with its range in the text.
    fn atom_at(&self, position: Point<Pixels>) -> Option<(Range<usize>, Rc<AtomLook>)> {
        let tops = self.paragraph_tops();
        let index = tops.iter().rposition(|top| position.y >= *top).unwrap_or(0);
        let (line, start) = self.lines.get(index)?;
        let local = point(position.x, position.y - tops[index]);
        line.atom_at(local, self.line_height())
            .map(|(range, look)| (range.start + start..range.end + start, look))
    }

    fn selection_bounds(&self, selection: Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut result = Vec::new();
        for ((line, start), top) in self.lines.iter().zip(self.paragraph_tops()) {
            let base = self.shown_offset(*start);
            let from = self.shown_offset(selection.start).saturating_sub(base);
            let to = self.shown_offset(selection.end).saturating_sub(base);
            for rect in line.rects(from, to, self.line_height()) {
                result.push(Bounds::new(rect.origin + point(px(0.), top), rect.size));
            }
        }
        result
    }
}

/// A stretch of a single-line field drawn as a box: `searchFilter_tknKcK` (`filter`) or `searchAnswer_tknKcK`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenSpan {
    pub range: Range<usize>,
    pub filter: bool,
    /// An editable token loses one character per Backspace; any other goes whole.
    pub mutable: bool,
}

/// `deleteBackward` and `deleteForward` of the search box (module 586944 `e5`): a bare caret inside a token that is
/// not editable takes the whole token. Backspace needs the caret after its start up to its end, Delete from its
/// start up to before its end.
fn delete_target(spans: &[TokenSpan], caret: usize, forward: bool) -> Option<Range<usize>> {
    spans
        .iter()
        .find(|span| {
            !span.mutable
                && if forward {
                    caret >= span.range.start && caret < span.range.end
                } else {
                    caret > span.range.start && caret <= span.range.end
                }
        })
        .map(|span| span.range.clone())
}

/// The spans of the text the owner last checked, and what stands in for any other text until it has checked again.
struct TokenSource {
    fallback: fn(&str) -> Vec<TokenSpan>,
    text: String,
    spans: Vec<TokenSpan>,
}

pub struct Editor {
    focus: FocusHandle,
    buffer: TextBuffer,
    placeholder: SharedString,
    /// An en-US message shown as the placeholder in the current interface language, read at each paint.
    placeholder_message: Option<&'static str>,
    ellipsis_placeholder: bool,
    style: Rc<EditorStyle>,
    laid: Rc<RefCell<Laid>>,
    drag: drag::Drag,
    /// A text area: Enter starts a new line instead of submitting.
    enter_inserts_newline: bool,
    /// A password field: bullets on screen, no copy or cut.
    masked: bool,
    /// A form field: Enter reports `Submit` with no text and leaves the field as it is.
    keeps_text: bool,
    /// A message box: the text a send empties it of comes back with undo (module 84046).
    undoable_send: bool,
    /// Underlines misspelled words (the composer).
    spell: Option<Spell>,
    /// Styles the typed markdown while the preview setting is on (the composer).
    markdown: bool,
    /// The formatting bar over a selection.
    bar: format::Bar,
    /// Filter and answer boxes a single-line field draws (the search box).
    tokens: Option<TokenSource>,
    /// A one-line field whose text ends at the right edge (`text-align: end`).
    align_end: bool,
    /// Sizes horizontally to its text up to the available width, then wraps onto new lines (inline slash option pill).
    fit_content: bool,
    /// Opt-in horizontal panning for a single-line input in a clipped parent.
    single_line_scroll: Option<std::cell::Cell<Pixels>>,
    /// The height past which a text area scrolls inside itself.
    scroll_box: Option<(Pixels, gpui::ScrollHandle, CaretSeen)>,
    /// Keeps the visual column across short lines and the side of a soft-wrap boundary.
    vertical: Option<VerticalMove>,
    tab_stop: bool,
    /// A read-only text area (`readOnly`, `canFocus: false`): keys, input methods, presses, pasting, inserting and
    /// Enter do nothing, while `set_text` still swaps the text it keeps.
    disabled: bool,
    /// How each void of the text is drawn (the composer's mentions and custom emoji); a token with no look is text.
    looks: Rc<std::collections::HashMap<AtomKind, Rc<AtomLook>>>,
}

impl EventEmitter<EditorEvent> for Editor {}

thread_local! {
    /// The focus handles of the text fields that exist now, so the keyboard layer can tell whether typing is going to
    /// a field (the official global handler skips keys while an input has focus).
    static FIELDS: RefCell<Vec<(gpui::WeakFocusHandle, gpui::WeakEntity<Editor>)>> = RefCell::default();
}

/// Whether `handle` is the focus handle of a live text field.
pub fn is_field(handle: &FocusHandle) -> bool {
    FIELDS.with(|fields| fields.borrow().iter().any(|(field, _)| handle == field))
}

/// Whether the text field with the focus handle `handle` formats its text with `stroke`. Its own listener comes before
/// the window's shortcuts, as the source's stops the event there (module 84046).
pub fn formats_with(handle: &FocusHandle, stroke: &gpui::Keystroke, cx: &App) -> bool {
    let field = FIELDS.with(|fields| {
        let fields = fields.borrow();
        let found = fields.iter().find(|(field, _)| handle == field);
        found.and_then(|(_, editor)| editor.upgrade())
    });
    field.is_some_and(|editor| editor.read(cx).formats(stroke).is_some())
}

impl Drop for Editor {
    fn drop(&mut self) {
        FIELDS.with(|fields| fields.borrow_mut().retain(|(field, _)| self.focus != *field));
    }
}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Editor {
    /// Search results must follow keyboard edits (delete, paste, undo) as
    /// well as text delivered by the input method. Callers still decide
    /// whether Enter uses the search text or leaves it in the field.
    pub fn search(style: EditorStyle, cx: &mut Context<Self>) -> Self {
        let mut input = Self::new(style, cx);
        input.set_scrolling_single_line();
        input
    }

    /// The Editor handles presses on its text, including shift and double
    /// clicks. Its parent handles the unused height, padding and search icon.
    pub fn focus_on_padding(
        field: &Entity<Self>,
        cx: &App,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + use<> {
        let focus = field.read(cx).focus_handle(cx);
        move |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
            window.focus(&focus, cx);
            if !window.has_focused_text_input(&focus) {
                window.refresh();
            }
        }
    }

    pub fn new(style: EditorStyle, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let field = (focus.downgrade(), cx.weak_entity());
        FIELDS.with(|fields| fields.borrow_mut().push(field));
        Self {
            focus,
            buffer: TextBuffer::default(),
            placeholder: SharedString::default(),
            placeholder_message: None,
            ellipsis_placeholder: false,
            style: Rc::new(style),
            laid: Rc::default(),
            drag: drag::Drag::default(),
            enter_inserts_newline: false,
            masked: false,
            keeps_text: false,
            undoable_send: false,
            align_end: false,
            fit_content: false,
            single_line_scroll: None,
            scroll_box: None,
            spell: None,
            markdown: false,
            bar: format::Bar::default(),
            tokens: None,
            vertical: None,
            tab_stop: false,
            disabled: false,
            looks: Rc::default(),
        }
    }

    /// The looks of the voids in the text, from the view that knows the names and pictures.
    pub fn set_atom_looks(&mut self, looks: std::collections::HashMap<AtomKind, AtomLook>) {
        self.looks = Rc::new(
            looks
                .into_iter()
                .map(|(kind, look)| (kind, Rc::new(look)))
                .collect(),
        );
    }

    /// Replaces each range by its text (raw mentions by their tokens, module 2368's `textToVoid`), keeping the caret
    /// and selection where they were relative to the text around them. Nothing changes while the input method
    /// composes.
    pub fn rewrite(&mut self, mut edits: Vec<(Range<usize>, String)>) -> bool {
        if edits.is_empty() || self.buffer.marked().is_some() {
            return false;
        }
        edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let reversed = self.buffer.is_reversed();
        let selection = self.buffer.selection();
        let (mut anchor, mut head) = if reversed {
            (selection.end, selection.start)
        } else {
            (selection.start, selection.end)
        };
        for (range, text) in edits {
            let shift = |at: usize| {
                if at >= range.end {
                    at - range.len() + text.len()
                } else if at > range.start {
                    range.start + text.len()
                } else {
                    at
                }
            };
            anchor = shift(anchor);
            head = shift(head);
            self.buffer.replace(Some(range), &text);
        }
        self.buffer.set_caret(anchor);
        if head != anchor {
            self.buffer.select_to(head);
        }
        self.vertical = None;
        true
    }

    /// The voids of the text: none in a masked field, without looks, or with the preview off (module 2368 turns every
    /// void back into text when `areStylesDisabled`).
    fn atoms(&self) -> Vec<Atom> {
        if self.looks.is_empty()
            || self.masked
            || !(self.markdown && crate::markup_preview::enabled())
        {
            return Vec::new();
        }
        atoms::find_atoms(self.buffer.text())
            .into_iter()
            .filter(|atom| self.looks.contains_key(&atom.kind))
            .collect()
    }

    /// The selection as Copy writes it: each void as its plain label.
    fn copy_text(&self) -> String {
        let looks = self.looks.clone();
        atoms::plain_text(
            self.buffer.text(),
            self.buffer.selection(),
            &self.atoms(),
            |kind| looks.get(kind).map(|look| look.copy.clone()),
        )
    }

    /// No caret or selection end rests inside a void: a caret goes to the nearer edge, a selection grows over it.
    fn settle(&mut self) {
        let voids = self.atoms();
        if voids.is_empty() {
            return;
        }
        let selection = self.buffer.selection();
        if selection.is_empty() {
            let at = atoms::snap(&voids, selection.start, Bias::Nearest);
            if at != selection.start {
                self.buffer.set_caret(at);
            }
            return;
        }
        let grown = atoms::grow(&voids, selection.clone());
        if grown != selection {
            let reversed = self.buffer.is_reversed();
            let (anchor, head) = if reversed {
                (grown.end, grown.start)
            } else {
                (grown.start, grown.end)
            };
            self.buffer.set_caret(anchor);
            self.buffer.select_to(head);
        }
    }

    /// The field styles typed markdown as the message will read while "Preview emoji, mentions, and markdown syntax
    /// as you type" is on (`crate::markup_preview::enabled`).
    pub fn set_markdown_preview(&mut self, on: bool) {
        self.markdown = on;
    }

    /// Draws token boxes; `fallback` finds them in any text the owner has not checked yet.
    pub fn set_token_fallback(&mut self, fallback: fn(&str) -> Vec<TokenSpan>) {
        self.tokens = Some(TokenSource {
            fallback,
            text: String::new(),
            spans: Vec::new(),
        });
    }

    /// The token boxes of `text`, as the owner checked them. They are not used for any other text.
    pub fn set_tokens(&mut self, text: &str, spans: Vec<TokenSpan>) {
        if let Some(source) = self.tokens.as_mut()
            && (source.text != text || source.spans != spans)
        {
            source.text = text.to_owned();
            source.spans = spans;
        }
    }

    /// Whether the owner has checked the field's current text for token boxes.
    pub fn tokens_checked(&self) -> bool {
        self.tokens
            .as_ref()
            .is_none_or(|source| source.text == self.buffer.text())
    }

    /// The token boxes of the field's text.
    pub fn token_spans(&self) -> Vec<TokenSpan> {
        let Some(source) = self.tokens.as_ref() else {
            return Vec::new();
        };
        let text = self.buffer.text();
        if source.text == text {
            source.spans.clone()
        } else {
            (source.fallback)(text)
        }
    }

    fn token_to_delete(&self, forward: bool) -> Option<Range<usize>> {
        delete_target(&self.token_spans(), self.collapsed_caret()?, forward)
    }

    /// Marks misspelled words with the system spell checker, as the official composer's text area does.
    pub fn set_spellcheck(&mut self, on: bool) {
        self.spell = on.then(Spell::default);
    }

    /// Brings the misspellings up to date with the text: ranges move with the edit, and a check of the new text
    /// starts once the text has rested (a newer edit drops the waiting one).
    fn sync_spell(&mut self, cx: &mut Context<Self>) {
        let Some(spell) = self.spell.as_mut() else {
            return;
        };
        let text = self.buffer.text();
        if spell.text != text {
            spell.raw = spellcheck::shift_ranges(&spell.text, text, &spell.raw);
            spell.text = text.to_owned();
            spell.typing_hold = true;
        }
        if !spellcheck::is_enabled() || spell.requested == text {
            return;
        }
        spell.requested = text.to_owned();
        if text.trim().is_empty() {
            spell.raw.clear();
            spell.task = None;
            return;
        }
        let checked = text.to_owned();
        spell.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SPELL_DEBOUNCE).await;
            let sent = checked.clone();
            let answer = cx
                .background_executor()
                .spawn(async move {
                    spellcheck::ensure_languages();
                    spellcheck::service().check(sent).recv().ok()
                })
                .await;
            if let Some(ranges) = answer {
                let _ = this.update(cx, |this, cx| {
                    if let Some(spell) = this.spell.as_mut()
                        && spell.text == checked
                    {
                        spell.raw = ranges;
                        cx.notify();
                    }
                });
            }
        }));
    }

    /// The misspellings to draw or act on: none while the switch is off, none for a learned word, none for the word
    /// being typed (Blink marks it once the caret leaves) or one inside the input method's composition.
    fn spell_marks(&self, focused: bool) -> Vec<Range<usize>> {
        let Some(spell) = self.spell.as_ref() else {
            return Vec::new();
        };
        if !spellcheck::is_enabled() {
            return Vec::new();
        }
        let text = self.buffer.text();
        let selection = self.buffer.selection();
        let marked = self.buffer.marked();
        let voids = self.atoms();
        spell
            .raw
            .iter()
            .filter(|range| {
                text.get((*range).clone())
                    .is_some_and(|word| !spellcheck::has_learned_word(word))
            })
            .filter(|range| {
                !(focused
                    && spell.typing_hold
                    && selection.is_empty()
                    && range.start <= selection.start
                    && selection.start <= range.end)
            })
            .filter(|range| {
                marked
                    .as_ref()
                    .is_none_or(|marked| marked.end <= range.start || range.end <= marked.start)
            })
            .filter(|range| {
                !voids
                    .iter()
                    .any(|void| void.range.start < range.end && range.start < void.range.end)
            })
            .cloned()
            .collect()
    }

    /// A right click: the caret goes to the click unless it landed in the selection; a misspelled word under the
    /// click gets selected (Blink's `SelectClosestMisspellingFromHitTestResult`). Returns what the menu needs.
    pub fn context_click(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ContextClick {
        self.vertical = None;
        window.focus(&self.focus, cx);
        let at = self.index_for_window_point(position);
        let selection = self.buffer.selection();
        if selection.is_empty() || at < selection.start || at > selection.end {
            // Blink selects a misspelling only when the pointer is on its glyphs: a click in the empty part of the
            // field, past the end of a line, puts the caret there even when a misspelled word ends the line.
            let hit = {
                let laid = self.laid.borrow();
                let local = position - laid.bounds.map_or(Point::default(), |bounds| bounds.origin);
                move |range: &Range<usize>| {
                    laid.selection_bounds(range.clone())
                        .iter()
                        .any(|bounds| bounds.contains(&local))
                }
            };
            let word = self
                .spell_marks(false)
                .into_iter()
                .find(|range| range.start <= at && at <= range.end && hit(range));
            match word {
                Some(range) => {
                    self.buffer.set_caret(range.start);
                    self.buffer.select_to(range.end);
                }
                None => self.buffer.set_caret(at),
            }
            if let Some(spell) = self.spell.as_mut() {
                spell.typing_hold = false;
            }
        }
        let selection = self.buffer.selection();
        let word = self
            .spell_marks(false)
            .into_iter()
            .find(|range| *range == selection)
            .map(|range| (range.clone(), self.buffer.text()[range].to_owned()));
        cx.notify();
        ContextClick {
            word,
            selected: self.buffer.selected_text().to_owned(),
        }
    }

    pub fn copy_selection(&self, cx: &mut Context<Self>) {
        if !self.masked && !self.buffer.selection().is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.copy_text()));
        }
    }

    pub fn cut_selection(&mut self, cx: &mut Context<Self>) {
        if self.disabled || self.masked || self.buffer.selection().is_empty() {
            return;
        }
        self.copy_selection(cx);
        self.vertical = None;
        self.buffer.backspace();
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.insert(&text, cx);
        }
    }

    /// Shows one bullet per character and refuses copy and cut.
    pub fn set_masked(&mut self, on: bool) {
        self.masked = on;
    }

    /// Right-aligns the text of a one-line field (`text-align: end`).
    pub fn set_align_end(&mut self, on: bool) {
        self.align_end = on;
    }

    /// Enter in a form field submits the form, not the text: the field keeps what was typed (a failed login keeps the
    /// password), and the text does not travel through the event. Without this Enter empties the field and only the
    /// event has the text, so every listener that matches `Submit(_)` needs it.
    pub fn set_keeps_text(&mut self, on: bool) {
        self.keeps_text = on;
    }

    /// A message box: undo brings back the text a send emptied it of, as the official box does (module 822555 records
    /// the value before the clear in the editor's history). Other fields drop their history with the text.
    pub fn set_undoable_send(&mut self, on: bool) {
        self.undoable_send = on;
    }

    /// Empties the field after its text was sent.
    pub fn clear_sent(&mut self) {
        self.vertical = None;
        if self.undoable_send {
            self.buffer.clear_as_edit();
        } else {
            self.buffer.clear();
        }
    }

    pub fn set_enter_inserts_newline(&mut self, on: bool) {
        self.enter_inserts_newline = on;
    }

    pub fn set_max_utf16(&mut self, limit: usize) {
        self.buffer.set_max_utf16(limit);
    }

    /// A new look, for an editor that outlives a palette change.
    pub fn set_style(&mut self, style: EditorStyle) {
        self.vertical = None;
        self.style = Rc::new(style);
    }

    pub fn set_single_line(&mut self, on: bool) {
        self.buffer.set_single_line(on);
        if !on {
            self.single_line_scroll = None;
        }
    }

    /// Like a text input, keep the whole value on one line and reveal the
    /// caret when it moves. The containing field clips the overflow.
    pub fn set_scrolling_single_line(&mut self) {
        self.set_single_line(true);
        self.single_line_scroll = Some(std::cell::Cell::new(px(0.)));
    }

    /// Grow with the text up to `height`, then scroll and follow the caret.
    pub fn set_max_height(&mut self, height: Pixels) {
        match &mut self.scroll_box {
            Some((max, ..)) => *max = height,
            None => {
                self.scroll_box = Some((height, gpui::ScrollHandle::new(), Rc::default()));
            }
        }
    }

    fn scrolled_input_bounds(
        &self,
        mut bounds: Bounds<Pixels>,
        lines: &[(Line, usize)],
        focused: bool,
    ) -> Bounds<Pixels> {
        let Some(scroll) = &self.single_line_scroll else {
            return bounds;
        };
        let mut offset = px(0.);
        if focused && let Some((line, _)) = lines.first() {
            let caret = self.buffer.caret();
            let index = if self.masked {
                self.buffer.text()[..caret].chars().count() * MASK.len_utf8()
            } else {
                caret
            };
            let height = px(self.style.line_height);
            if let Some(at) = line.position(index, height) {
                let available = (bounds.size.width - px(2.)).max(px(0.));
                let last = (line.width(height) - available).max(px(0.));
                offset = scroll
                    .get()
                    .max(at.x - available)
                    .min(at.x)
                    .clamp(px(0.), last);
            }
        }
        scroll.set(offset);
        bounds.origin.x -= offset;
        bounds.size.width += offset;
        bounds
    }

    /// The containing view excludes a field covered by a dialog from the page's tab order.
    pub fn set_tab_stop(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.tab_stop != on {
            self.tab_stop = on;
            self.focus = self.focus.clone().tab_index(0).tab_stop(on);
            cx.notify();
        }
    }

    /// Makes the field read-only, or takes input again. The text it holds is kept either way.
    pub fn set_disabled(&mut self, on: bool) {
        self.disabled = on;
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// The input method owns Enter while a candidate is being composed.
    pub fn is_composing(&self) -> bool {
        self.buffer.marked().is_some()
    }

    pub fn set_text(&mut self, text: &str) {
        self.vertical = None;
        self.buffer.clear();
        self.buffer.insert(text);
    }

    pub fn set_caret_start(&mut self) {
        self.vertical = None;
        self.buffer.set_caret(0);
    }

    pub fn set_placeholder(&mut self, placeholder: String) {
        self.placeholder = placeholder.into();
        self.placeholder_message = None;
    }

    pub fn set_fit_content(&mut self, fit_content: bool) {
        self.fit_content = fit_content;
    }

    /// The placeholder is an en-US message (`dc_intl::tr`), so it follows the interface language while shown.
    pub fn set_placeholder_message(&mut self, message: &'static str) {
        self.placeholder = message.into();
        self.placeholder_message = Some(message);
    }

    /// The font the field's text is drawn in. The message boxes, the fields with a formatting preview, take the page's
    /// letter spacing as the text around them does (Slate's editable is a `div`); an `input` or `textarea` does not.
    fn text_font(&self) -> Font {
        let mut font = self.style.resolved_font();
        if self.markdown {
            font.letter_spacing = crate::ui::ui_letter_spacing();
        }
        font
    }

    pub fn set_ellipsis_placeholder(&mut self, on: bool) {
        self.ellipsis_placeholder = on;
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    /// The width the text takes on one line, or the hint's while the field is empty: what a field that hugs its
    /// contents (`hugContents_CJLDJI`, whose hidden sizer holds the text or the placeholder) measures.
    pub fn hugged_width(&self, window: &Window) -> Pixels {
        let (shown, font, color) = if self.buffer.is_empty() {
            let mut font = self.text_font();
            if self.style.placeholder_italic {
                font.style = gpui::FontStyle::Italic;
            }
            let hint = match self.placeholder_message {
                Some(message) => SharedString::from(dc_intl::tr(message)),
                None => self.placeholder.clone(),
            };
            (hint, font, self.style.placeholder.resolve())
        } else {
            (
                SharedString::from(self.buffer.text().replace('\n', " ")),
                self.text_font(),
                self.style.text.resolve(),
            )
        };
        if shown.is_empty() {
            return px(0.);
        }
        let runs = [run(shown.len(), &font, color, false)];
        window
            .text_system()
            .shape_line(shown, px(self.style.size), &runs, None)
            .width
    }

    /// The caret's line at the last layout, in window coordinates: its top and its height. With the caret offset and
    /// the text length, so a caller can tell a moved caret from a still one.
    pub fn caret_line(&self) -> Option<CaretLine> {
        let laid = self.laid.borrow();
        let bounds = laid.bounds?;
        let caret = self.buffer.caret();
        let at = laid.position(caret)?;
        Some(CaretLine {
            top: bounds.origin.y + at.y,
            height: laid.line_height(),
            caret,
            len: self.buffer.text().len(),
        })
    }

    /// The selected text, empty without a selection.
    pub fn selected_text(&self) -> &str {
        self.buffer.selected_text()
    }

    /// Types `text` at the caret, replacing any selection, as a paste would.
    pub fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        self.buffer.insert(text);
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    /// A digest of what an edit or a selection move changes: the blink restarts solid when it differs from the last paint.
    fn blink_signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.buffer.text().hash(&mut hasher);
        let selection = self.buffer.selection();
        (selection.start, selection.end, self.buffer.marked()).hash(&mut hasher);
        hasher.finish()
    }

    /// The caret's byte offset, when nothing is selected (autocomplete reads the word before it).
    pub fn collapsed_caret(&self) -> Option<usize> {
        let selection = self.buffer.selection();
        (selection.is_empty() && self.buffer.marked().is_none()).then_some(selection.start)
    }

    /// Replaces the bytes `range` by `text` with the caret after it, as accepting a suggestion does.
    pub fn replace_range(
        &mut self,
        range: std::ops::Range<usize>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        self.buffer.replace(Some(range), text);
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    /// Enter. An empty field still submits, because the composer may have files to send; listeners decide.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        if self.keeps_text {
            cx.emit(EditorEvent::Submit(String::new()));
            return;
        }
        let text = self.buffer.text().trim().to_owned();
        self.clear_sent();
        cx.emit(EditorEvent::Submit(text));
    }

    fn move_vertical(&mut self, down: bool, shift: bool, window: &Window) {
        let width = self.laid.borrow().bounds.map(|bounds| bounds.size.width);
        let Some(width) = width else { return };
        // Input can change between paints. Navigate the current text at the last measured width.
        let lines = shape(self, Some(width), window);
        let mut laid = self.laid.borrow_mut();
        laid.lines = lines;
        laid.line_height = px(self.style.line_height);
        laid.masked_text = self.masked.then(|| self.buffer.text().to_owned());
        let Some(position) = laid.caret_position(self.buffer.caret(), self.vertical) else {
            return;
        };
        let x = self
            .vertical
            .filter(|motion| motion.width == width)
            .map_or(position.x, |motion| motion.x);
        let height: Pixels = laid
            .lines
            .iter()
            .map(|(line, _)| line.height(laid.line_height()))
            .sum();
        let y = position.y
            + if down {
                laid.line_height()
            } else {
                -laid.line_height()
            };
        let outside = y < px(0.) || y >= height;
        let at = if outside {
            if down { self.buffer.text().len() } else { 0 }
        } else {
            laid.index_at(point(x, y + laid.line_height() / 2.))
        };
        let Some(mut target) = laid.position(at) else {
            return;
        };
        if !outside && target.y != y {
            // A soft-wrap boundary belongs to both rows; index lookup prefers the preceding row.
            target = point(laid.x_on_row(at, y), y);
        }
        self.vertical = Some(VerticalMove {
            x: if outside { target.x } else { x },
            caret: at,
            position: target,
            width,
        });
        if shift {
            self.buffer.select_to(at);
        } else {
            self.buffer.set_caret(at);
        }
    }

    /// Whether the caret's paragraph runs right to left.
    fn caret_runs_right_to_left(&self, voids: &[Atom]) -> bool {
        let text = self.buffer.text();
        let caret = self.buffer.caret();
        let start = text[..caret].rfind('\n').map_or(0, |at| at + 1);
        let end = text[caret..].find('\n').map_or(text.len(), |at| caret + at);
        let voids: Vec<Range<usize>> = voids
            .iter()
            .filter(|atom| start <= atom.range.start && atom.range.end <= end)
            .map(|atom| atom.range.start - start..atom.range.end - start)
            .collect();
        !self.masked
            && crate::bidi::starts_rtl(&rich::direction_text(&text[start..end], voids.iter()))
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        self.hide_bar(cx);
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let mac = cx.platform_info().is_mac();
        // AltGr+Z is `ż` on a Polish keyboard, not an undo.
        let shortcut = is_editor_shortcut(stroke, mac);
        let emacs = is_mac_emacs_control(stroke, mac);
        let word = if mac {
            modifiers.alt && !modifiers.control && !modifiers.platform
        } else {
            modifiers.control && !modifiers.alt && !modifiers.platform
        };
        let line = mac && modifiers.platform && !modifiers.control && !modifiers.alt;
        let shift = modifiers.shift;
        // While the input method composes, it owns these keys.
        if self.is_composing() {
            return;
        }
        if self.format_key(stroke, cx) {
            cx.stop_propagation();
            return;
        }
        let vertical = (matches!(stroke.key.as_str(), "up" | "down")
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform)
            || (emacs && matches!(stroke.key.as_str(), "p" | "n"));
        if !vertical {
            self.vertical = None;
        }
        if (matches!(
            stroke.key.as_str(),
            "left" | "right" | "up" | "down" | "home" | "end"
        ) || (emacs && matches!(stroke.key.as_str(), "a" | "e" | "b" | "f" | "p" | "n")))
            && let Some(spell) = self.spell.as_mut()
        {
            spell.typing_hold = false;
        }
        if vertical && !self.buffer.is_single_line() {
            let down = matches!(stroke.key.as_str(), "down" | "n");
            self.move_vertical(down, shift, window);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // A message box has no use for Escape: it goes on to the page (cancel the reply, mark as read, close a panel).
        if stroke.key == "escape" && self.undoable_send {
            cx.emit(EditorEvent::Cancel);
            cx.propagate();
            return;
        }
        let before = self.buffer.text().to_owned();
        let enter_inserts_newline = self.enter_inserts_newline;
        let masked = self.masked;
        let voids = self.atoms();
        let copied = (!self.buffer.selection().is_empty()).then(|| self.copy_text());
        let token = (!word && !line)
            .then(|| match stroke.key.as_str() {
                "backspace" => self.token_to_delete(false),
                "delete" => self.token_to_delete(true),
                "h" if emacs && !shift => self.token_to_delete(false),
                "d" if emacs && !shift => self.token_to_delete(true),
                _ => None,
            })
            .flatten();
        // The arrows move the way they point: in a paragraph that runs right to left, left is forward.
        let key = match stroke.key.as_str() {
            "left" if self.caret_runs_right_to_left(&voids) => "right",
            "right" if self.caret_runs_right_to_left(&voids) => "left",
            key => key,
        };
        let buffer = &mut self.buffer;
        let move_to = |buffer: &mut TextBuffer, at: usize| {
            if shift {
                buffer.select_to(at);
            } else {
                buffer.set_caret(at);
            }
        };
        match key {
            "enter" if !buffer.is_single_line() && (shift || enter_inserts_newline) => {
                buffer.insert("\n");
            }
            "enter" => {
                self.submit(cx);
                self.settle();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "escape" => cx.emit(EditorEvent::Cancel),
            // A void goes as one unit (Slate deletes a void node whole).
            "backspace" => delete_backward(buffer, &voids, token, word, line),
            "delete" => delete_forward(buffer, &voids, token, word, line),
            "left" => {
                let at = match (line, word, shift) {
                    (true, _, _) => buffer.line_start(),
                    (_, true, _) => buffer.word_left(),
                    (_, _, true) => buffer.char_left(),
                    _ => buffer.left(),
                };
                move_to(buffer, atoms::snap(&voids, at, Bias::Start));
            }
            "right" => {
                let at = match (line, word, shift) {
                    (true, _, _) => buffer.line_end(),
                    (_, true, _) => buffer.word_right(),
                    (_, _, true) => buffer.char_right(),
                    _ => buffer.right(),
                };
                move_to(buffer, atoms::snap(&voids, at, Bias::End));
            }
            "home" => {
                let at = buffer.line_start();
                move_to(buffer, at);
            }
            "end" => {
                let at = buffer.line_end();
                move_to(buffer, at);
            }
            "up" if line => move_to(buffer, 0),
            "down" if line => move_to(buffer, buffer.text().len()),
            // Standard macOS Cocoa/Emacs control editing bindings.
            "a" if emacs => {
                let at = buffer.line_start();
                move_to(buffer, at);
            }
            "e" if emacs => {
                let at = buffer.line_end();
                move_to(buffer, at);
            }
            "b" if emacs => {
                let at = if shift {
                    buffer.char_left()
                } else {
                    buffer.left()
                };
                move_to(buffer, atoms::snap(&voids, at, Bias::Start));
            }
            "f" if emacs => {
                let at = if shift {
                    buffer.char_right()
                } else {
                    buffer.right()
                };
                move_to(buffer, atoms::snap(&voids, at, Bias::End));
            }
            "p" | "n" if emacs => {}
            "h" if emacs && !shift => delete_backward(buffer, &voids, token, false, false),
            "d" if emacs && !shift => delete_forward(buffer, &voids, token, false, false),
            "k" if emacs && !shift => delete_forward(buffer, &voids, None, false, true),
            "a" if shortcut && !shift => buffer.select_all(),
            "z" if shortcut && shift => buffer.redo(),
            "z" if shortcut => buffer.undo(),
            "y" if shortcut && !shift => buffer.redo(),
            "c" | "x" if shortcut && !shift && masked => {}
            "c" if shortcut && !shift && !buffer.selection().is_empty() => {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.unwrap_or_default()));
            }
            "x" if shortcut && !shift && !buffer.selection().is_empty() => {
                cx.write_to_clipboard(ClipboardItem::new_string(copied.unwrap_or_default()));
                buffer.backspace();
            }
            "v" if shortcut && !shift => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    buffer.insert(&text);
                }
            }
            "insert"
                if shift
                    && !stroke.modifiers.control
                    && !stroke.modifiers.alt
                    && !stroke.modifiers.platform =>
            {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    buffer.insert(&text);
                }
            }
            _ => {
                let altgr = is_altgr_text(stroke);
                let plain = !stroke.modifiers.platform
                    && !stroke.modifiers.function
                    && (!stroke.modifiers.control || altgr)
                    && (!stroke.modifiers.alt || altgr || stroke.key_char.is_some());
                if plain
                    && self.focus.is_focused(window)
                    && !window.has_focused_text_input(&self.focus)
                    && let Some(text) = stroke
                        .key_char
                        .as_deref()
                        .filter(|s| !s.is_empty() && !s.chars().all(char::is_control))
                {
                    buffer.insert(text);
                    self.settle();
                    if before != self.buffer.text() {
                        cx.emit(EditorEvent::Edited);
                    }
                    window.refresh();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                cx.propagate();
                return;
            }
        }
        self.settle();
        if before != self.buffer.text() {
            cx.emit(EditorEvent::Edited);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A press on the editor or on the padding of the box that holds it: focus, and the caret at the nearest place
    /// in the text.
    pub fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        window.prevent_default();
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        if !window.has_focused_text_input(&self.focus) {
            window.refresh();
        }
        if let Some(spell) = self.spell.as_mut() {
            spell.typing_hold = false;
        }
        // `preventSelection` (module 787564): a press on a user or role mention leaves the caret where it was.
        if self
            .void_at_window_point(event.position)
            .is_some_and(|(_, look)| look.prevent_selection)
        {
            self.drag.end();
            cx.notify();
            return;
        }
        let at = self.index_for_window_point(event.position);
        // Double and triple clicks select a word or the line (Chromium on Windows, probed in the official composer).
        match event.click_count {
            2 => {
                self.buffer.select_word_at(at);
                self.settle();
                self.drag.begin(drag::Unit::Word, self.buffer.selection());
                cx.notify();
                return;
            }
            count if count >= 3 => {
                self.buffer.select_line_at(at);
                self.drag.begin(drag::Unit::Line, self.buffer.selection());
                cx.notify();
                return;
            }
            _ => {}
        }
        if event.modifiers.shift {
            self.buffer.select_to(at);
        } else {
            self.buffer.set_caret(at);
        }
        self.drag.begin(drag::Unit::Char, at..at);
        cx.notify();
    }

    fn void_at_window_point(
        &self,
        position: Point<Pixels>,
    ) -> Option<(Range<usize>, Rc<AtomLook>)> {
        let laid = self.laid.borrow();
        let origin = laid.bounds.map_or(Point::default(), |bounds| bounds.origin);
        laid.atom_at(position - origin)
    }

    fn index_for_window_point(&self, position: Point<Pixels>) -> usize {
        let laid = self.laid.borrow();
        let origin = laid.bounds.map_or(Point::default(), |bounds| bounds.origin);
        // A point above or under the text (the padding of its box) reads as one on the first or the last line.
        let mut at = position - origin;
        if let Some(bounds) = laid.bounds {
            at.y =
                at.y.clamp(px(0.), (bounds.size.height - px(1.)).max(px(0.)));
        }
        laid.index_at(at)
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.buffer.range_from_utf16(&range);
        *actual = Some(self.buffer.range_to_utf16(&bytes));
        Some(self.buffer.text()[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.is_reversed(),
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked()
            .map(|range| self.buffer.range_to_utf16(&range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let length = self.buffer.text().len();
        self.buffer.commit_composition();
        if self.buffer.text().len() != length {
            cx.emit(EditorEvent::Edited);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        let range = range.map(|range| self.buffer.range_from_utf16(&range));
        self.buffer.replace(range, text);
        self.settle();
        cx.emit(EditorEvent::Edited);
        cx.notify();
        if self.spell.is_some() {
            crate::ui::maybe_auto_correct_after_insert(self, text, cx);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.vertical = None;
        let range = range.map(|range| self.buffer.range_from_utf16(&range));
        let caret = selection.map(|inner| TextBuffer::utf16_range_in(text, &inner));
        self.buffer.compose(range, text, caret);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bytes = self.buffer.range_from_utf16(&range);
        let position = self.laid.borrow().position(bytes.start)?;
        let bounds = Bounds::new(
            element_bounds.origin + position,
            size(px(2.), px(self.style.line_height)),
        );
        // The platform (the input method's cursor rectangle) works in the window's own pixels; the layout is divided
        // by the UI zoom, so a zoomed window put the popup at the unzoomed spot.
        let zoom = window.ui_zoom();
        Some(Bounds::new(
            point(bounds.origin.x * zoom, bounds.origin.y * zoom),
            size(bounds.size.width * zoom, bounds.size.height * zoom),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.index_for_window_point(position);
        Some(self.buffer.offset_to_utf16(at))
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vertical = None;
        let bytes = self.buffer.range_from_utf16(&range);
        self.buffer.set_caret(bytes.start);
        self.buffer.select_to(bytes.end);
        self.settle();
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.offset_to_utf16(self.buffer.text().len()))
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_spell(cx);
        let bar = self.format_bar(window, cx);
        div()
            .id("editor")
            .when(!self.fit_content, |this| this.w_full())
            .when(self.fit_content, |this| this.max_w_full().min_w(px(0.)))
            .when(self.single_line_scroll.is_some(), |input| {
                input.overflow_hidden()
            })
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|_, event: &MouseUpEvent, _, cx| {
                    let editor = cx.entity().downgrade();
                    RIGHT_CLICK.with(|click| *click.borrow_mut() = Some((editor, event.position)));
                }),
            )
            .when_some(self.scroll_box.as_ref(), |input, (max, handle, _)| {
                input.max_h(*max).overflow_y_scroll().track_scroll(handle)
            })
            .child(EditorElement {
                editor: cx.entity(),
            })
            .children(
                self.scroll_box.as_ref().map(|(_, handle, seen)| {
                    caret_follow(cx.entity(), handle.clone(), seen.clone())
                }),
            )
            .children(bar)
    }
}

struct EditorElement {
    editor: Entity<Editor>,
}

impl IntoElement for EditorElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn run(text_length: usize, font: &Font, color: Hsla, underline: bool) -> TextRun {
    TextRun {
        len: text_length,
        font: font.clone(),
        color,
        background_color: None,
        underline: underline.then_some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

/// One run per marked or unmarked stretch of a paragraph, so the composition is underlined as the OS expects.
fn code_line_runs(
    offset: usize,
    length: usize,
    marked: Option<&Range<usize>>,
    code_family: &SharedString,
    style: &EditorStyle,
) -> Vec<TextRun> {
    let text = style.text.resolve();
    edit_runs(runs_for(offset, length, marked, style), 0..length, |run| {
        run.font.family = code_family.clone();
        run.color = text;
    })
}

fn runs_for(
    start: usize,
    length: usize,
    marked: Option<&Range<usize>>,
    style: &EditorStyle,
) -> Vec<TextRun> {
    let text = style.text.resolve();
    let end = start + length;
    let Some(marked) = marked.filter(|marked| marked.start < end && marked.end > start) else {
        return vec![run(length, &style.font, text, false)];
    };
    let (from, to) = (marked.start.max(start), marked.end.min(end));
    let parts = [(start, from, false), (from, to, true), (to, end, false)];
    parts
        .iter()
        .filter(|(left, right, _)| right > left)
        .map(|(left, right, underline)| run(right - left, &style.font, text, *underline))
        .collect()
}

/// The runs of a paragraph under the markdown preview: each stretch with the weight, slant, colour, decoration and
/// font of its flags (`.syntaxBefore`, `.bold`, `.italics`, `.underline`, `.strikethrough`, `.inlineCode`,
/// `.fakeLink` of CSS 358931), and the composition underlined as `runs_for` does.
fn styled_runs(
    start: usize,
    paragraph: &str,
    marked: Option<&Range<usize>>,
    style: &EditorStyle,
) -> Vec<TextRun> {
    use crate::markup_preview as mp;
    let mut flags = mp::flags(paragraph);
    // The silentPrefix rule (module 605275: `@silent` before whitespace or the end, only at the start of the text) is
    // drawn as `.silentPrefix` of CSS 891031, `--text-link`.
    if start == 0 && dc_state::split_silent_prefix(paragraph).0 {
        for flag in flags.iter_mut().take("@silent".len()) {
            *flag = mp::LINK;
        }
    }
    let composing = |at: usize| marked.is_some_and(|m| m.contains(&(start + at)));
    // Split where the flags or the composition change.
    let mut parts: Vec<(usize, u16, bool)> = Vec::new();
    for (at, flag) in flags.iter().enumerate() {
        let under = composing(at);
        match parts.last_mut() {
            Some((length, last, was)) if last == flag && *was == under => *length += 1,
            _ => parts.push((1, *flag, under)),
        }
    }
    let base_text = style.text.resolve();
    parts
        .into_iter()
        .map(|(length, flag, under)| {
            let mut font = style.font.clone();
            let mut tint = base_text;
            let mut strike = false;
            let mut underline = under;
            if flag & mp::BOLD != 0 {
                font.weight = gpui::FontWeight(700.);
            }
            if flag & mp::ITALIC != 0 {
                font.style = gpui::FontStyle::Italic;
            }
            if flag & mp::CODE != 0 {
                font.family = active_code_font();
            }
            if flag & mp::UNDERLINE != 0 {
                underline = true;
            }
            if flag & mp::STRIKE != 0 {
                strike = true;
            }
            if flag & mp::LINK != 0 {
                tint = crate::ui::color("--text-link").into();
            }
            if flag & mp::SYNTAX != 0 {
                tint = crate::ui::color("--textbox-markdown-syntax").into();
                font.weight = gpui::FontWeight(if flag & mp::LIGHT_SYNTAX != 0 {
                    400.
                } else {
                    600.
                });
            }
            let mut out = run(length, &font, tint, underline);
            if strike {
                out.strikethrough = Some(gpui::StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(tint),
                });
            }
            if flag & mp::CODE != 0 {
                out.background_color = Some(crate::ui::color("--background-code").into());
            }
            out
        })
        .collect()
}

/// The runs of `runs` with those inside `range` changed by `edit`, split where the range starts and ends.
fn edit_runs(runs: Vec<TextRun>, range: Range<usize>, edit: impl Fn(&mut TextRun)) -> Vec<TextRun> {
    let mut out = Vec::new();
    let mut at = 0;
    for run in runs {
        let end = at + run.len;
        let cuts = [
            at,
            range.start.clamp(at, end),
            range.end.clamp(at, end),
            end,
        ];
        for pair in cuts.windows(2) {
            if pair[1] > pair[0] {
                let mut part = run.clone();
                part.len = pair[1] - pair[0];
                if range.start <= pair[0] && pair[1] <= range.end {
                    edit(&mut part);
                }
                out.push(part);
            }
        }
        at = end;
    }
    out
}

/// The ascent and descent of a font at a size, as gpui lays a line out.
fn metrics(window: &Window, font: &Font, size: Pixels) -> (Pixels, Pixels) {
    let system = window.text_system();
    let id = system.resolve_font(font);
    (system.ascent(id, size), system.descent(id, size).abs())
}

/// How far text of `font` at `size`, which gpui centres in the row, moves down to sit on the baseline of the
/// field's own text (an inline span of a smaller font shares the line's baseline in CSS).
fn baseline_shift(window: &Window, style: &EditorStyle, font: &Font, size: Pixels) -> Pixels {
    let (ascent, descent) = metrics(window, &style.font, px(style.size));
    let (small_ascent, small_descent) = metrics(window, font, size);
    ((ascent - descent) - (small_ascent - small_descent)) / 2.
}

/// `gg mono`, the `--font-code` the preview's code uses; the font file calls itself `gg sans mono`.
const CODE_FONT: &str = "gg sans mono";
/// `font-size: 85%` of `.inlineCode_nsjAhz` and `.codeLine_nsjAhz`.
const CODE_SCALE: f32 = 0.85;
/// `.subtext_nsjAhz` and `.before_subtext_nsjAhz`: `font-size: 13px`.
const SUBTEXT_SIZE: f32 = 13.;

fn active_code_font() -> SharedString {
    crate::ui::active_code_font()
        .unwrap_or_else(|| CODE_FONT.to_owned())
        .into()
}

fn shape(editor: &Editor, width: Option<Pixels>, window: &Window) -> Vec<(Line, usize)> {
    use crate::markup_preview::{self as mp, LineKind};
    let system = window.text_system();
    let width = if editor.single_line_scroll.is_some() {
        None
    } else {
        width
    };
    let mut lines = Vec::new();
    let mut offset = 0;
    let text = editor.buffer.text();
    let marked = editor.buffer.marked();
    let voids = editor.atoms();
    let resolved_style;
    let font = editor.text_font();
    let style: &EditorStyle = if font != editor.style.font {
        let mut s = (*editor.style).clone();
        s.font = font;
        resolved_style = s;
        &resolved_style
    } else {
        &editor.style
    };
    let preview = !editor.masked && editor.markdown && mp::enabled();
    let token_spans = editor.token_spans();
    let line_styles = if preview {
        mp::line_styles(text)
    } else {
        Vec::new()
    };
    let code_family = active_code_font();
    let mut code_font = style.font.clone();
    code_font.family = code_family.clone();
    let code_size = px(style.size * CODE_SCALE);
    for (index, paragraph) in text.split('\n').enumerate() {
        let shown = if editor.masked {
            paragraph.chars().map(|_| MASK).collect::<String>()
        } else {
            paragraph.to_owned()
        };
        let line_style = line_styles.get(index).cloned().unwrap_or_default();
        let mut size = px(style.size);
        let mut shift = px(0.);
        let mut codes: Vec<Range<usize>> = Vec::new();
        let mut boxes: Vec<TokenSpan> = Vec::new();
        let runs = if editor.masked {
            runs_for(0, shown.len(), None, style)
        } else if editor.tokens.is_some() {
            let mut runs = runs_for(offset, paragraph.len(), marked.as_ref(), style);
            // `.searchToken_tknKcK`: `--text-strong`; `.searchFilter_tknKcK`: `--font-weight-semibold`.
            let strong: Hsla = crate::ui::color("--text-strong").into();
            let end = offset + paragraph.len();
            boxes = token_spans
                .iter()
                .filter(|span| offset <= span.range.start && span.range.end <= end)
                .map(|span| TokenSpan {
                    range: span.range.start - offset..span.range.end - offset,
                    ..span.clone()
                })
                .collect();
            for span in &boxes {
                runs = edit_runs(runs, span.range.clone(), |run| {
                    run.color = strong;
                    if span.filter {
                        run.font.weight = gpui::FontWeight(600.);
                    }
                });
            }
            runs
        } else if !preview {
            runs_for(offset, paragraph.len(), marked.as_ref(), style)
        } else {
            match line_style.kind {
                // `.codeLine_nsjAhz`: the whole line in the code font at 85%, `--text-default`.
                LineKind::Code => {
                    size = code_size;
                    code_line_runs(
                        offset,
                        paragraph.len(),
                        marked.as_ref(),
                        &code_family,
                        style,
                    )
                }
                // `.before_subtext_nsjAhz` (weight 700) and `.subtext_nsjAhz`: `--text-muted` at 13px, a link
                // keeping its colour (`.subtext.fakeLink`).
                LineKind::Subtext { marker } => {
                    size = px(SUBTEXT_SIZE);
                    shift = baseline_shift(window, style, &style.font, size);
                    let link: Hsla = crate::ui::color("--text-link").into();
                    let muted: Hsla = crate::ui::color("--text-muted").into();
                    let runs = styled_runs(offset, paragraph, marked.as_ref(), style);
                    let runs = edit_runs(runs, 0..marker, |run| {
                        run.font.weight = gpui::FontWeight(700.);
                    });
                    edit_runs(runs, 0..paragraph.len(), |run| {
                        if run.color != link {
                            run.color = muted;
                        }
                    })
                }
                // A fence (`.codeBlockSyntax_nsjAhz`) and its language (`.codeBlockLang_nsjAhz`).
                LineKind::Normal if !line_style.fences.is_empty() => {
                    let mut runs = runs_for(offset, paragraph.len(), marked.as_ref(), style);
                    let syntax: Hsla = crate::ui::color("--textbox-markdown-syntax").into();
                    for fence in &line_style.fences {
                        runs = edit_runs(runs, fence.clone(), |run| run.color = syntax);
                    }
                    if let Some(lang) = line_style.lang.clone() {
                        let positive: Hsla = crate::ui::color("--text-feedback-positive").into();
                        runs = edit_runs(runs, lang, |run| run.color = positive);
                    }
                    runs
                }
                LineKind::Normal => {
                    // Inline code spans, delimiters included, each one box.
                    for (index, flag) in mp::flags(paragraph).into_iter().enumerate() {
                        let code = flag & mp::CODE != 0;
                        match codes.last_mut() {
                            Some(last) if code && last.end == index => last.end = index + 1,
                            _ if code => codes.push(index..index + 1),
                            _ => {}
                        }
                    }
                    let mut runs = styled_runs(offset, paragraph, marked.as_ref(), style);
                    for span in &codes {
                        runs = edit_runs(runs, span.clone(), |run| run.background_color = None);
                    }
                    runs
                }
            }
        };
        let end = offset + paragraph.len();
        let here: Vec<(Range<usize>, Rc<AtomLook>)> = voids
            .iter()
            .filter(|atom| offset <= atom.range.start && atom.range.end <= end)
            .filter_map(|atom| {
                let look = editor.looks.get(&atom.kind)?.clone();
                Some((atom.range.start - offset..atom.range.end - offset, look))
            })
            .collect();
        let boxed = !here.is_empty() || !codes.is_empty() || !boxes.is_empty();
        if boxed || crate::bidi::has_rtl(&shown) {
            let code = (!codes.is_empty()).then(|| {
                let (ascent, descent) = metrics(window, &style.font, px(style.size));
                let (code_ascent, code_descent) = metrics(window, &code_font, code_size);
                let baseline = (px(style.line_height) - ascent - descent) / 2. + ascent;
                rich::CodeStyle {
                    size: code_size,
                    shift: baseline_shift(window, style, &code_font, code_size),
                    // The content area of the code font, with the 1px border around it.
                    box_top: baseline - code_ascent - px(1.),
                    box_height: code_ascent + code_descent + px(2.),
                    background: crate::ui::color("--background-code").into(),
                    border: crate::ui::color("--border-muted").into(),
                    // `--radius-xs` on the outer corners of `before_`/`after_inlineCode`.
                    radius: px(4.),
                }
            });
            let code = code.map(|look| (codes.as_slice(), look));
            let text = if boxed {
                (px(style.size), px(0.))
            } else {
                (size, shift)
            };
            let rich = rich::rich_line(
                paragraph, &here, code, &boxes, &runs, text, style, width, window,
            );
            lines.push((Line::Rich(rich), offset));
            offset += paragraph.len() + 1;
            continue;
        }
        let shaped = system.shape_text(SharedString::from(shown), size, &runs, width, None);
        if let Some(line) = shaped.ok().and_then(|mut lines| lines.pop()) {
            lines.push((Line::Plain(line, shift), offset));
        }
        offset += paragraph.len() + 1;
    }
    lines
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let fit_content = self.editor.read(cx).fit_content;
        let mut style = Style::default();
        if fit_content {
            style.max_size.width = gpui::relative(1.).into();
        } else {
            style.size.width = gpui::relative(1.).into();
        }
        let editor = self.editor.clone();
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let editor = editor.read(cx);
            let line_height = px(editor.style.line_height);
            if editor.fit_content {
                let min_w = px(12.);
                let max_w = known.width.or(match available.width {
                    gpui::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let lines = shape(editor, max_w, window);
                let height: Pixels = lines
                    .iter()
                    .map(|(line, _)| line.height(line_height))
                    .fold(px(0.), |sum, height| sum + height)
                    .max(line_height);
                let width = if let Some(known_w) = known.width {
                    known_w
                } else if matches!(available.width, gpui::AvailableSpace::MinContent) {
                    min_w
                } else {
                    let content_w = lines
                        .iter()
                        .map(|(line, _)| line.width(line_height))
                        .fold(px(0.), Pixels::max)
                        + px(4.);
                    let desired = content_w.ceil().max(min_w);
                    match max_w {
                        Some(limit) => desired.min(limit),
                        None => desired,
                    }
                };
                size(width, height)
            } else {
                let width = known.width.or(match available.width {
                    gpui::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let lines = shape(editor, width, window);
                let mut height: Pixels = lines
                    .iter()
                    .map(|(line, _)| line.height(line_height))
                    .fold(px(0.), |sum, height| sum + height);
                if editor.buffer.is_empty()
                    && editor.enter_inserts_newline
                    && !editor.ellipsis_placeholder
                    && let Some(wrap_width) = width
                {
                    let hint = match editor.placeholder_message {
                        Some(message) => SharedString::from(dc_intl::tr(message)),
                        None => editor.placeholder.clone(),
                    };
                    if !hint.is_empty() {
                        let mut font = editor.text_font();
                        if editor.style.placeholder_italic {
                            font.style = gpui::FontStyle::Italic;
                        }
                        let runs = [run(hint.len(), &font, editor.style.placeholder.resolve(), false)];
                        if let Ok(mut wrapped) = window.text_system().shape_text(
                            hint,
                            px(editor.style.size),
                            &runs,
                            Some(wrap_width),
                            None,
                        ) && let Some(line) = wrapped.pop()
                        {
                            height = height.max(line.size(line_height).height);
                        }
                    }
                }
                let measured: Size<Pixels> = size(width.unwrap_or(px(0.)), height.max(line_height));
                measured
            }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (
            focus,
            style,
            laid,
            placeholder,
            selection,
            caret,
            multiline,
            masked,
            ellipsis,
            marks,
            align_end,
            vertical,
        ) = {
            let editor = self.editor.read(cx);
            (
                editor.focus.clone(),
                editor.style.clone(),
                editor.laid.clone(),
                editor
                    .buffer
                    .is_empty()
                    .then(|| match editor.placeholder_message {
                        Some(message) => SharedString::from(dc_intl::tr(message)),
                        None => editor.placeholder.clone(),
                    }),
                editor.buffer.selection(),
                editor.buffer.caret(),
                editor.enter_inserts_newline,
                editor.masked,
                editor.ellipsis_placeholder,
                editor.spell_marks(editor.focus.is_focused(window)),
                editor.align_end,
                editor.vertical,
            )
        };
        let signature = self.editor.read(cx).blink_signature();
        let raw_bounds = bounds;
        let lines = shape(self.editor.read(cx), Some(bounds.size.width), window);
        // Keep the input method, hit tests and drawing at the same origin.
        let bounds =
            self.editor
                .read(cx)
                .scrolled_input_bounds(bounds, &lines, focus.is_focused(window));
        // `text-align: end`: everything below is drawn from an origin moved right by the free width
        // (leaving room for the 1px caret so an overflowing single-line clip does not hide it).
        let bounds = if align_end && !multiline && bounds.origin.x == raw_bounds.origin.x {
            let width = lines
                .iter()
                .map(|(line, _)| line.width(px(style.line_height)))
                .fold(px(0.), Pixels::max);
            let available = (raw_bounds.size.width - px(1.)).max(px(0.));
            let shift = (available - width).max(px(0.));
            Bounds::new(
                raw_bounds.origin + point(shift, px(0.)),
                size((raw_bounds.size.width - shift).max(px(0.)), raw_bounds.size.height),
            )
        } else {
            bounds
        };
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );
        // The input method places its windows (a candidate list, KDE's press-and-hold accents) at the caret it was
        // last told about; nothing told it, so it used a stale spot. Report the caret whenever it moves in the focused
        // field (gpui asks `bounds_for_range` on the next frame).
        if focus.is_focused(window) {
            let caret = self.editor.read(cx).buffer.caret();
            let spot = (bounds.origin, caret);
            let moved = IME_SPOT.with(|last| last.replace(Some(spot)) != Some(spot));
            if moved {
                window.invalidate_character_coordinates();
            }
        }
        {
            let mut laid = laid.borrow_mut();
            laid.lines = lines;
            laid.masked_text = masked.then(|| self.editor.read(cx).buffer.text().to_owned());
            laid.bounds = Some(bounds);
            laid.view = Some(window.content_mask().bounds);
            laid.line_height = px(style.line_height);
        }
        drag::paint_listeners(&self.editor, window, cx);
        let focused = focus.is_focused(window);
        let active = window.is_window_active();
        let caret_shown = {
            let mut state = laid.borrow_mut();
            let blink = &mut state.blink;
            if !focused || !active {
                // An unfocused field, or an inactive or minimised window: Chromium draws no caret and nothing wakes.
                blink.focused = false;
                blink.since = None;
                blink.task = None;
                !focused
            } else {
                let now = std::time::Instant::now();
                if !blink.focused || blink.signature != signature || blink.since.is_none() {
                    blink.since = Some(now);
                }
                blink.focused = true;
                blink.signature = signature;
                let elapsed = now.duration_since(blink.since.unwrap_or(now)).as_millis() as u64;
                let plan = caret_plan(CaretFacts {
                    active,
                    frozen: crate::ui::motion::is_frozen(),
                    selection_empty: selection.is_empty(),
                    interval_ms: system_blink_ms(),
                    elapsed_ms: elapsed,
                });
                match plan.wake_ms {
                    Some(wake) => {
                        let wait = std::time::Duration::from_millis(wake);
                        let editor = self.editor.downgrade();
                        // One pending wake: a newer paint replaces (and so cancels) the one before it.
                        blink.task = Some(cx.spawn(async move |cx| {
                            cx.background_executor().timer(wait).await;
                            BLINK_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let _ = editor.update(cx, |_, cx| cx.notify());
                        }));
                    }
                    None => blink.task = None,
                }
                plan.visible
            }
        };
        let laid = laid.borrow();
        let selection_bg = resolve_selection(&style);
        for selected in laid.selection_bounds(selection.clone()) {
            window.paint_quad(fill(
                Bounds::new(bounds.origin + selected.origin, selected.size),
                selection_bg,
            ));
        }

        if let Some(placeholder) = placeholder {
            let mut placeholder_font = self.editor.read(cx).text_font();
            if style.placeholder_italic {
                placeholder_font.style = gpui::FontStyle::Italic;
            }
            let runs = [run(
                placeholder.len(),
                &placeholder_font,
                style.placeholder.resolve(),
                false,
            )];
            // A text area's hint wraps; fields such as header search truncate only their hint. The composer's
            // hint (`.placeholder_SHcSVi`: `white-space:nowrap`, `text-overflow:ellipsis`) stays on one line.
            if multiline && !ellipsis {
                if let Ok(mut lines) = window.text_system().shape_text(
                    placeholder,
                    px(style.size),
                    &runs,
                    Some(bounds.size.width),
                    None,
                ) && let Some(line) = lines.pop()
                {
                    let _ = line.paint(
                        bounds.origin,
                        px(style.line_height),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            } else {
                let mut shaped = window.text_system().shape_line(
                    placeholder.clone(),
                    px(style.size),
                    &runs,
                    None,
                );
                if ellipsis && shaped.width > raw_bounds.size.width {
                    let (text, runs) = window
                        .text_system()
                        .line_wrapper(placeholder_font, px(style.size))
                        .truncate_line(
                            placeholder,
                            raw_bounds.size.width,
                            "…",
                            &runs,
                            gpui::TruncateFrom::End,
                        );
                    shaped = window
                        .text_system()
                        .shape_line(text, px(style.size), &runs, None);
                }
                // A box too narrow even for the ellipsis shows no hint (the official clips it).
                if !ellipsis || shaped.width <= raw_bounds.size.width {
                    let origin = if align_end {
                        let shift = (raw_bounds.size.width - shaped.width).max(px(0.));
                        raw_bounds.origin + point(shift, px(0.))
                    } else {
                        bounds.origin
                    };
                    let _ = shaped.paint(
                        origin,
                        px(style.line_height),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
        }
        let tops = laid.paragraph_tops();
        for (index, (line, _)) in laid.lines.iter().enumerate() {
            let origin = bounds.origin + point(px(0.), tops[index]);
            line.paint(origin, px(style.line_height), window, cx);
        }
        paint_squiggles(&laid, &marks, bounds.origin, &style, window);
        // Blink paints no caret over a range selection.
        if focused
            && selection.is_empty()
            && caret_shown
            && let Some(position) = laid.caret_position(caret, vertical)
        {
            window.paint_quad(fill(
                Bounds::new(
                    bounds.origin + position,
                    size(px(1.), px(style.line_height)),
                ),
                style.caret.resolve(),
            ));
        }
    }
}

/// A soft wrap has two caret positions. For a spelling mark the first
/// glyph belongs only to the next row, just as it does in a selection.
fn squiggle_segments(
    line: &Line,
    range: Range<usize>,
    height: Pixels,
) -> impl Iterator<Item = (Pixels, Pixels, Pixels)> {
    let shift = match line {
        Line::Plain(_, shift) => *shift,
        Line::Rich(_) => px(0.),
    };
    line.rects(range.start, range.end, height)
        .into_iter()
        .filter(|rect| rect.size.width > px(0.))
        .map(move |rect| (rect.top() + shift, rect.left(), rect.right()))
}

/// The red wave under each misspelled range, row by row (a word that wraps gets a piece on each row). The wave sits one
/// pixel under the baseline, as Blink places it; the baseline rounds like gpui's own line painting.
fn paint_squiggles(
    laid: &Laid,
    marks: &[Range<usize>],
    origin: Point<Pixels>,
    style: &EditorStyle,
    window: &mut Window,
) {
    if marks.is_empty() || laid.masked_text.is_some() {
        return;
    }
    let line_height = style.line_height;
    let tops = laid.paragraph_tops();
    let height = px(line_height);
    let color: Hsla = gpui::rgb(SQUIGGLE_RED).into();
    for mark in marks {
        let Some(index) = laid
            .lines
            .iter()
            .rposition(|(_, start)| *start <= mark.start)
        else {
            continue;
        };
        let (line, start) = &laid.lines[index];
        let (from, to) = (mark.start - start, mark.end - start);
        // (row top, x start, x end) pieces, joined while they stay on one row.
        let (ascent, descent) = match line {
            Line::Plain(line, _) => {
                let layout = &line.unwrapped_layout;
                (layout.ascent.round(), layout.descent.round())
            }
            Line::Rich(_) => {
                let system = window.text_system();
                let font = system.resolve_font(&style.font);
                (
                    system.ascent(font, px(style.size)).round(),
                    system.descent(font, px(style.size)).abs().round(),
                )
            }
        };
        let padding_top = ((height - ascent - descent) / 2.).floor();
        for (row, x0, x1) in squiggle_segments(line, from..to, height) {
            let top = origin.y + tops[index] + row + padding_top + ascent + px(1.);
            let mut path = PathBuilder::stroke(px(SQUIGGLE_THICKNESS));
            let mut x = origin.x + x0;
            let end = origin.x + x1;
            let mut low = false;
            path.move_to(point(x, top));
            while x < end {
                x = (x + px(SQUIGGLE_STEP)).min(end);
                low = !low;
                path.line_to(point(
                    x,
                    top + if low { px(SQUIGGLE_AMPLITUDE) } else { px(0.) },
                ));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::scroll_to_caret;

    #[test]
    fn the_view_moves_only_as_far_as_the_caret_needs() {
        // In view: nothing to do.
        assert_eq!(scroll_to_caret(0., 100., 400., 200., 22.), None);
        // Below the view: scroll down until the line's bottom meets the view's bottom.
        assert_eq!(scroll_to_caret(0., 100., 400., 390., 22.), Some(-12.));
        // Above the view: scroll up until the line's top meets the view's top, never past the start.
        assert_eq!(scroll_to_caret(-50., 100., 400., 80., 22.), Some(-30.));
        assert_eq!(scroll_to_caret(-10., 100., 400., 60., 22.), Some(0.));
    }
}

#[cfg(test)]
mod font_tests {
    use super::follow_ui_font;
    use gpui::{FontWeight, SharedString, font};

    #[test]
    fn the_box_takes_a_ui_font_with_no_theme_on() {
        // FontLoader's Georgia, no theme: no weight of its own.
        let georgia = SharedString::new_static("Georgia");
        let resolved = follow_ui_font(font("gg sans"), georgia.clone(), None);
        assert_eq!(resolved.family, georgia);
        assert_eq!(resolved.weight, FontWeight::NORMAL);
        // A theme's weight replaces the regular weight only.
        let light = Some(FontWeight(300.));
        let regular = follow_ui_font(font("gg sans"), georgia.clone(), light);
        assert_eq!(regular.weight, FontWeight(300.));
        let mut bold = font("gg sans");
        bold.weight = FontWeight::BOLD;
        assert_eq!(
            follow_ui_font(bold, georgia.clone(), light).weight,
            FontWeight::BOLD
        );
        // A box in another family keeps it.
        let mono = follow_ui_font(font("gg sans mono"), georgia, light);
        assert_eq!(mono.family.as_ref(), "gg sans mono");
        assert_eq!(mono.weight, FontWeight::NORMAL);
    }
}

#[cfg(test)]
mod blink_tests {
    use super::*;

    #[test]
    fn the_caret_is_solid_for_one_interval_then_alternates() {
        assert!(caret_visible(0, 530));
        assert!(caret_visible(529, 530));
        assert!(!caret_visible(530, 530));
        assert!(!caret_visible(1059, 530));
        assert!(caret_visible(1060, 530));
        assert!(!caret_visible(1590, 530));
    }

    fn facts() -> CaretFacts {
        CaretFacts {
            active: true,
            frozen: false,
            selection_empty: true,
            interval_ms: 530,
            elapsed_ms: 600,
        }
    }

    #[test]
    fn an_active_window_blinks_and_asks_for_the_next_toggle() {
        assert_eq!(
            caret_plan(facts()),
            CaretPlan {
                visible: false,
                wake_ms: Some(460)
            }
        );
    }

    #[test]
    fn an_inactive_window_a_selection_and_a_frozen_clock_wake_nothing() {
        let off = CaretPlan {
            visible: false,
            wake_ms: None,
        };
        assert_eq!(
            caret_plan(CaretFacts {
                active: false,
                ..facts()
            }),
            off
        );
        assert_eq!(
            caret_plan(CaretFacts {
                selection_empty: false,
                ..facts()
            }),
            off
        );
        assert_eq!(
            caret_plan(CaretFacts {
                frozen: true,
                ..facts()
            }),
            CaretPlan {
                visible: true,
                wake_ms: None
            }
        );
    }

    #[test]
    fn a_zero_interval_never_blinks() {
        assert!(caret_visible(12345, 0));
    }

    #[test]
    fn the_next_toggle_is_the_rest_of_the_interval() {
        assert_eq!(caret_next_toggle_ms(0, 530), 530);
        assert_eq!(caret_next_toggle_ms(100, 530), 430);
        assert_eq!(caret_next_toggle_ms(530, 530), 530);
        assert_eq!(caret_next_toggle_ms(1000, 530), 60);
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        fn luminance(colour: Hsla) -> f32 {
            let rgb: gpui::Rgba = colour.into();
            let linear = |channel: f32| {
                if channel <= 0.04045 {
                    channel / 12.92
                } else {
                    ((channel + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
        }
        let (hi, lo) = {
            let (la, lb) = (luminance(a), luminance(b));
            if la >= lb { (la, lb) } else { (lb, la) }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn token_backed_editor_style_follows_theme_changes() {
        struct RestoreTheme(dc_tokens::Theme);
        impl Drop for RestoreTheme {
            fn drop(&mut self) {
                crate::ui::set_theme(self.0);
            }
        }
        let _restore = RestoreTheme(crate::ui::theme());
        let dark_selection: Hsla = gpui::rgba(0x093d_a7ff).into();
        let code_family = SharedString::from("Consolas");

        crate::ui::set_theme(dc_tokens::Theme::Darker);
        let style = EditorStyle {
            font: gpui::font("Arial"),
            size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            text: StyleColor::Token("--text-default"),
            placeholder: StyleColor::Token("--channel-text-area-placeholder"),
            placeholder_italic: false,
            selection: StyleColor::LightToken {
                light: "--blue-230",
                dark: dark_selection,
            },
            caret: StyleColor::Token("--text-default"),
        };
        let dark_runs = runs_for(0, 5, None, &style);
        let dark_styled = styled_runs(0, "hello", None, &style);
        let dark_code = code_line_runs(0, 5, None, &code_family, &style);
        let dark_text: Hsla = crate::ui::color("--text-default").into();
        let dark_bg: Hsla = crate::ui::color("--channeltextarea-background").into();
        assert_eq!(dark_runs[0].color, dark_text);
        assert_eq!(dark_styled[0].color, dark_text);
        assert_eq!(dark_code[0].color, dark_text);
        assert_eq!(dark_code[0].font.family, code_family);
        assert_eq!(style.caret.resolve(), dark_text);
        assert!(contrast_ratio(dark_text, dark_bg) >= 4.5);

        for dark_theme in [
            dc_tokens::Theme::Dark,
            dc_tokens::Theme::Darker,
            dc_tokens::Theme::Midnight,
        ] {
            crate::ui::set_theme(dark_theme);
            assert_eq!(resolve_selection(&style), dark_selection);
        }

        crate::ui::set_theme(dc_tokens::Theme::Light);
        let light_runs = runs_for(0, 5, None, &style);
        let light_styled = styled_runs(0, "hello", None, &style);
        let light_code = code_line_runs(0, 5, None, &code_family, &style);
        let light_text: Hsla = crate::ui::color("--text-default").into();
        let light_bg: Hsla = crate::ui::color("--channeltextarea-background").into();
        let light_placeholder: Hsla = crate::ui::color("--channel-text-area-placeholder").into();
        let light_selection: Hsla = crate::ui::color("--blue-230").into();
        let resolved_selection = resolve_selection(&style);
        let white_on_dark = EditorStyle {
            font: gpui::font("Arial"),
            size: FONT_SIZE,
            line_height: LINE_HEIGHT,
            text: StyleColor::Token("--white"),
            placeholder: style.placeholder,
            placeholder_italic: false,
            selection: style.selection,
            caret: style.caret,
        };
        let white_selection = resolve_selection(&white_on_dark);

        assert_ne!(dark_text, light_text);
        assert_eq!(light_runs[0].color, light_text);
        assert_eq!(light_styled[0].color, light_text);
        assert_eq!(light_code[0].color, light_text);
        assert_eq!(style.placeholder.resolve(), light_placeholder);
        assert_eq!(style.caret.resolve(), light_text);
        assert!(contrast_ratio(light_text, light_bg) >= 4.5);
        assert_eq!(resolved_selection, light_selection);
        assert!(contrast_ratio(light_text, resolved_selection) >= 4.5);
        assert_eq!(white_selection, dark_selection);
    }
}

#[cfg(all(test, feature = "capture"))]
impl Editor {
    /// The colour its hint is drawn in.
    pub(crate) fn placeholder_color(&self) -> Hsla {
        self.style.placeholder.resolve()
    }
}

#[cfg(all(test, feature = "capture"))]
mod navigation_tests {
    use super::*;

    pub(super) fn style() -> EditorStyle {
        EditorStyle {
            font: gpui::font("Arial"),
            size: 16.,
            line_height: 22.,
            text: gpui::white().into(),
            placeholder: gpui::white().into(),
            placeholder_italic: false,
            selection: gpui::black().into(),
            caret: gpui::white().into(),
        }
    }

    #[gpui::test]
    fn undo_after_a_send_brings_the_message_back(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_undoable_send(true);
            editor
        });
        let press = |key: &str, shift: bool| KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers {
                    control: !cfg!(target_os = "macos"),
                    platform: cfg!(target_os = "macos"),
                    shift,
                    ..Default::default()
                },
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        window
            .update(cx, |editor, window, cx| {
                editor.insert("hello", cx);
                editor.submit(cx);
                assert_eq!(editor.text(), "");
                editor.on_key(&press("z", false), window, cx);
                assert_eq!((editor.text(), editor.collapsed_caret()), ("hello", Some(5)));
                // Redo shows the sent text again with the caret at its start, never the emptied box.
                editor.on_key(&press("y", false), window, cx);
                assert_eq!(
                    (editor.text(), editor.collapsed_caret()),
                    ("hello", Some(0))
                );
                editor.on_key(&press("z", false), window, cx);
                editor.on_key(&press("z", true), window, cx);
                assert_eq!(
                    (editor.text(), editor.collapsed_caret()),
                    ("hello", Some(0))
                );
                // Another field drops the text it submits with its history.
                editor.set_undoable_send(false);
                editor.insert("query", cx);
                editor.submit(cx);
                editor.on_key(&press("z", false), window, cx);
                assert_eq!(editor.text(), "");
            })
            .unwrap();
    }

    #[gpui::test]
    fn covered_fields_leave_the_tab_order_and_return_when_uncovered(cx: &mut gpui::TestAppContext) {
        struct Fields([Entity<Editor>; 2]);
        impl Render for Fields {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().children(self.0.iter().cloned())
            }
        }
        let window = cx.open_window(size(px(180.), px(200.)), |_, cx| {
            Fields(std::array::from_fn(|_| {
                cx.new(|cx| {
                    let mut editor = Editor::new(style(), cx);
                    editor.set_text("field");
                    editor.set_tab_stop(true, cx);
                    editor
                })
            }))
        });
        cx.run_until_parked();
        window
            .update(cx, |fields, window, cx| {
                let first = fields.0[0].read(cx).focus_handle(cx);
                let second = fields.0[1].read(cx).focus_handle(cx);
                window.focus(&first, cx);
                window.focus_next(cx);
                assert!(second.is_focused(window));
                window.focus_prev(cx);
                assert!(first.is_focused(window));
                fields.0[0].update(cx, |editor, cx| editor.set_tab_stop(false, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |fields, window, cx| {
                let second = fields.0[1].read(cx).focus_handle(cx);
                window.focus(&second, cx);
                window.focus_next(cx);
                assert!(second.is_focused(window));
                fields.0[0].update(cx, |editor, cx| editor.set_tab_stop(true, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |fields, window, cx| {
                window.focus_next(cx);
                assert!(fields.0[0].read(cx).focus_handle(cx).is_focused(window));
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_scrolling_name_stays_on_one_line_and_follows_the_caret(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(140.), px(90.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_scrolling_single_line();
            editor.set_text("WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW");
            editor
        });
        for caret in [32, 0, 16, 32] {
            window
                .update(cx, |editor, window, cx| {
                    window.focus(&editor.focus_handle(cx), cx);
                    editor.buffer.set_caret(caret);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |editor, _, _| {
                    let laid = editor.laid.borrow();
                    let bounds = laid.bounds.unwrap();
                    let at = laid.position(caret).unwrap();
                    assert_eq!(at.y, px(0.));
                    let x = bounds.origin.x + at.x;
                    assert!(x >= px(0.) && x < px(140.), "caret at {x:?}");
                    assert_eq!(laid.index_at(at), caret);
                    assert_eq!(bounds.origin.x < px(0.), caret != 0);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn a_text_area_grows_to_its_limit_then_scrolls_to_the_caret(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(140.), px(300.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_max_height(px(60.));
            editor
        });
        let text = "one two three four five six seven eight nine ten eleven twelve thirteen";
        for (text, caret) in [("one", 3), (text, text.len()), (text, 0)] {
            window
                .update(cx, |editor, window, cx| {
                    window.focus(&editor.focus.clone(), cx);
                    editor.set_text(text);
                    editor.buffer.set_caret(caret);
                    cx.notify();
                })
                .unwrap();
            // The frame that lays the text out asks for the one that scrolls to it.
            for _ in 0..3 {
                window.update(cx, |_, window, _| window.refresh()).unwrap();
                cx.run_until_parked();
            }
            window
                .update(cx, |editor, _, _| {
                    let view = editor.scroll_box.as_ref().unwrap().1.bounds();
                    let line = editor.caret_line().unwrap();
                    assert!(line.top >= view.top(), "{text}: {line:?} in {view:?}");
                    assert!(line.top + line.height <= view.bottom());
                    let tall = editor.laid.borrow().bounds.unwrap().size.height;
                    assert!(view.size.height <= px(60.), "{view:?}");
                    assert_eq!(tall > px(60.), text.len() > 3);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn single_line_sanitizes_prefilled_newlines_before_first_paint(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(120.), px(100.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_text("hello\r\nworld and more text to overflow");
            editor.set_scrolling_single_line();
            editor
        });
        window
            .update(cx, |editor, window, cx| {
                window.focus(&editor.focus_handle(cx), cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, _, _| {
                assert_eq!(editor.text(), "hello world and more text to overflow");
                let laid = editor.laid.borrow();
                assert_eq!(laid.lines.len(), 1);
                let bounds = laid.bounds.unwrap();
                assert_eq!(bounds.size.height, px(style().line_height));
                assert!(bounds.origin.x < px(0.), "expected horizontal pan: {bounds:?}");
            })
            .unwrap();
    }

    #[gpui::test]
    fn unfocused_prefilled_text_area_starts_scrolled_at_the_top(cx: &mut gpui::TestAppContext) {
        let long = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen";
        let window = cx.open_window(size(px(140.), px(300.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_max_height(px(60.));
            editor.set_text(long);
            editor
        });
        for _ in 0..3 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |editor, _, _| {
                let offset = editor.scroll_box.as_ref().unwrap().1.offset();
                assert_eq!(offset.y, px(0.), "unfocused textarea must stay at top");
            })
            .unwrap();
        window
            .update(cx, |editor, window, cx| {
                window.focus(&editor.focus_handle(cx), cx);
                cx.notify();
            })
            .unwrap();
        for _ in 0..3 {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.run_until_parked();
        }
        window
            .update(cx, |editor, _, _| {
                let offset = editor.scroll_box.as_ref().unwrap().1.offset();
                assert!(offset.y < px(0.), "focused textarea should scroll to caret: {offset:?}");
            })
            .unwrap();
    }

    #[gpui::test]
    fn empty_multiline_text_area_reserves_height_for_wrapping_placeholder(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.open_window(size(px(140.), px(300.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_enter_inserts_newline(true);
            editor.set_max_height(px(80.));
            editor.set_placeholder(
                "Describe your server so members know what this community is about".to_owned(),
            );
            editor
        });
        cx.run_until_parked();
        window
            .update(cx, |editor, _, _| {
                let bounds = editor.laid.borrow().bounds.unwrap();
                assert!(
                    bounds.size.height > px(style().line_height),
                    "wrapping placeholder height should exceed one line: {bounds:?}"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn right_aligned_scrolling_single_line_tracks_ime_and_pans_overflow(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.open_window(size(px(100.), px(40.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_scrolling_single_line();
            editor.set_align_end(true);
            editor.set_text("45\u{b0}");
            editor
        });
        window
            .update(cx, |editor, window, cx| {
                window.focus(&editor.focus_handle(cx), cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, _, _| {
                let laid = editor.laid.borrow();
                let bounds = laid.bounds.unwrap();
                let caret = editor.buffer.caret();
                assert!(bounds.origin.x > px(0.), "short end-aligned text must shift right: {bounds:?}");
                assert_eq!(IME_SPOT.with(|spot| spot.get()), Some((bounds.origin, caret)));
                let at = laid.position(caret).unwrap();
                let caret_x = bounds.origin.x + at.x;
                assert!(caret_x <= px(100.), "right-aligned caret must stay inside clip box: {caret_x:?}");
            })
            .unwrap();

        window
            .update(cx, |editor, _, cx| {
                editor.set_text("123456789012345678901234567890");
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, _, _| {
                let laid = editor.laid.borrow();
                let bounds = laid.bounds.unwrap();
                let at = laid.position(editor.buffer.caret()).unwrap();
                let caret_x = bounds.origin.x + at.x;
                assert!(bounds.origin.x < px(0.), "overflowing end-aligned text must pan left: {bounds:?}");
                assert!(caret_x >= px(0.) && caret_x < px(100.), "panned caret at {caret_x:?}");
            })
            .unwrap();
    }

    #[gpui::test]
    fn masked_scrolling_single_line_flattens_paste_pans_and_submits_on_enter(
        cx: &mut gpui::TestAppContext,
    ) {
        let submitted: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let submitted_clone = submitted.clone();
        let window = cx.open_window(size(px(100.), px(40.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_scrolling_single_line();
            editor.set_masked(true);
            editor.set_keeps_text(true);
            let sub = cx.subscribe(&cx.entity(), move |_, _, ev: &EditorEvent, _| {
                if let EditorEvent::Submit(text) = ev {
                    submitted_clone.borrow_mut().push(text.clone());
                }
            });
            sub.detach();
            editor
        });
        window
            .update(cx, |editor, window, cx| {
                window.focus(&editor.focus_handle(cx), cx);
                editor.replace_text_in_range(
                    None,
                    "hunter2\nvery_long_secret_password_value",
                    window,
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, window, cx| {
                assert_eq!(editor.text(), "hunter2 very_long_secret_password_value");
                let laid = editor.laid.borrow();
                let bounds = laid.bounds.unwrap();
                let at = laid.position(editor.buffer.caret()).unwrap();
                let caret_x = bounds.origin.x + at.x;
                assert_eq!(bounds.size.height, px(style().line_height));
                assert!(bounds.origin.x < px(0.), "masked long secret must pan horizontally: {bounds:?}");
                assert!(caret_x >= px(0.) && caret_x < px(100.), "masked caret at {caret_x:?}");
                drop(laid);
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        assert_eq!(*submitted.borrow(), vec![String::new()]);
        assert_eq!(
            window
                .read_with(cx, |editor, _| editor.text().to_owned())
                .unwrap(),
            "hunter2 very_long_secret_password_value"
        );
        // Without `keeps_text`, Enter emits the full unmasked secret and clears the field.
        window
            .update(cx, |editor, window, cx| {
                editor.set_keeps_text(false);
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        assert_eq!(
            *submitted.borrow(),
            vec![
                String::new(),
                "hunter2 very_long_secret_password_value".to_owned()
            ]
        );
        assert_eq!(
            window
                .read_with(cx, |editor, _| editor.text().to_owned())
                .unwrap(),
            ""
        );
    }

    #[gpui::test]
    fn spelling_marks_follow_reflow_instead_of_the_caret_at_the_previous_row_end(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.open_window(size(px(360.), px(300.)), |_, cx| Editor::new(style(), cx));
        let text = "örnek çalışma yöntemi değişince sözcükler taşınıyor";
        window
            .update(cx, |editor, window, _| {
                editor.set_text(text);
                let height = px(22.);
                let mut wraps = 0;
                for width in [580., 145., 97., 210., 580.] {
                    let lines = shape(editor, Some(px(width)), window);
                    let [(line @ Line::Plain(wrapped, _), 0)] = lines.as_slice() else {
                        panic!("expected a single plain paragraph");
                    };
                    let layout = &wrapped.unwrapped_layout;
                    for (row, boundary) in wrapped.wrap_boundaries.iter().enumerate() {
                        let start = layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                        let ch = text[start..].chars().next().unwrap();
                        if ch.is_whitespace() {
                            continue;
                        }
                        let end = start + ch.len_utf8();
                        let pieces: Vec<_> = squiggle_segments(line, start..end, height).collect();
                        assert_eq!(pieces.len(), 1);
                        assert_eq!(pieces[0].0, height * (row + 1) as f32);
                        assert_eq!(pieces[0].1, px(0.));
                        assert!(pieces[0].2 > px(0.));
                        wraps += 1;
                    }
                    let full: Vec<_> = squiggle_segments(line, 0..text.len(), height).collect();
                    assert_eq!(full.len(), wrapped.wrap_boundaries.len() + 1);
                    assert!(
                        full.iter()
                            .all(|&(_, left, right)| left == px(0.) && right > left)
                    );
                    assert_eq!(
                        squiggle_segments(line, text.len()..text.len(), height).count(),
                        0
                    );
                }
                assert!(wraps >= 3);
            })
            .unwrap();
    }

    fn press(
        editor: &mut Editor,
        key: &'static str,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        editor.on_key(
            &KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            },
            window,
            cx,
        );
    }

    #[gpui::test]
    fn right_to_left_text_starts_at_the_right_edge(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(360.), px(300.)), |_, cx| Editor::new(style(), cx));
        let height = px(22.);
        window
            .update(cx, |editor, window, _| {
                let text = "שלום Discord (טוב) 2026!";
                editor.set_text(text);
                let lines = shape(editor, Some(px(1000.)), window);
                let [(line, 0)] = lines.as_slice() else {
                    panic!("one paragraph");
                };
                let x = |at: usize| line.position(at, height).unwrap().x;
                // The caret before the first letter is at the right edge, inside the field, and the one after the
                // last character is left of everything.
                assert_eq!(x(0), px(999.));
                let left = px(1000.) - line.width(height);
                assert_eq!(x(text.len()), left);
                assert!(x("שלום".len()) < x("של".len()));
                // The Latin word inside reads left to right.
                assert!(x("שלום Di".len()) < x("שלום Disc".len()));
                // A press beside the text lands on the nearer end.
                assert_eq!(line.closest(point(px(1200.), px(5.)), height), 0);
                assert_eq!(line.closest(point(px(3.), px(5.)), height), text.len());
                // Selecting everything covers the text once.
                let covered = line
                    .rects(0, text.len(), height)
                    .iter()
                    .fold(px(0.), |sum, rect| sum + rect.size.width);
                assert!((covered - line.width(height)).abs() < px(0.1));
            })
            .unwrap();
    }

    #[gpui::test]
    fn wrapped_right_to_left_text_reads_from_the_first_row_down(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(360.), px(300.)), |_, cx| Editor::new(style(), cx));
        let height = px(22.);
        window
            .update(cx, |editor, window, _| {
                let text = "שלום עולם ".repeat(12);
                let text = text.trim_end();
                editor.set_text(text);
                let lines = shape(editor, Some(px(200.)), window);
                let [(line, 0)] = lines.as_slice() else {
                    panic!("one paragraph");
                };
                let rows = (line.height(height) / height).round() as usize;
                assert!(rows > 2, "{rows} rows");
                assert_eq!(
                    line.position(0, height),
                    Some(point(px(199.), px(0.)))
                );
                let end = line.position(text.len(), height).unwrap();
                assert_eq!(end.y, height * (rows - 1) as f32);
                let mut last = px(0.);
                for (at, _) in text.char_indices() {
                    let y = line.position(at, height).unwrap().y;
                    assert!(y >= last, "offset {at} is above the one before it");
                    last = y;
                }
                // Only a space may hang past the left edge.
                for (at, character) in text.char_indices().filter(|(_, c)| *c != ' ') {
                    for rect in line.rects(at, at + character.len_utf8(), height) {
                        assert!(rect.left() > px(-0.1) && rect.right() < px(200.1));
                    }
                }
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_left_arrow_moves_forward_in_right_to_left_text(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(360.), px(300.)), |_, cx| Editor::new(style(), cx));
        window
            .update(cx, |editor, window, cx| {
                editor.set_text("שלום\nabc");
                editor.buffer.set_caret(0);
                press(editor, "left", window, cx);
                assert_eq!(editor.buffer.caret(), "ש".len());
                press(editor, "right", window, cx);
                assert_eq!(editor.buffer.caret(), 0);
                let latin = "שלום\n".len();
                editor.buffer.set_caret(latin);
                press(editor, "right", window, cx);
                assert_eq!(editor.buffer.caret(), latin + 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn long_inline_code_wraps_in_the_field_and_grows_it(cx: &mut gpui::TestAppContext) {
        crate::markup_preview::set_enabled(true);
        let window = cx.open_window(size(px(180.), px(600.)), |_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_markdown_preview(true);
            editor
        });
        // The third breaks at the code's spaces, which hang past the row's end, so its rows are not held to the width.
        let cases = [
            (format!("`{}`", "a".repeat(120)), true),
            (format!("`{}`{}", "a".repeat(40), "b".repeat(80)), true),
            (format!("say `{}` ok", "c d ".repeat(30)), false),
        ];
        for (text, unbroken) in cases {
            window
                .update(cx, |editor, _, cx| {
                    editor.set_text(&text);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |editor, window, cx| {
                    let laid = editor.laid.borrow();
                    let bounds = laid.bounds.expect("the field was laid out");
                    let line_height = laid.line_height();
                    let [(line, 0)] = laid.lines.as_slice() else {
                        panic!("one paragraph");
                    };
                    assert!(
                        matches!(line, Line::Rich(_)),
                        "{text}: code makes a rich line"
                    );
                    let rows = (line.height(line_height) / line_height).round() as usize;
                    assert!(rows >= 3, "{text}: {rows} rows");
                    assert!(
                        !unbroken || line.width(line_height) <= bounds.size.width,
                        "{text}: {:?} wider than {:?}",
                        line.width(line_height),
                        bounds.size.width
                    );
                    // The field grows by one line per row.
                    assert_eq!(bounds.size.height, line_height * rows as f32, "{text}");
                    // The caret at the end sits on the last row, within the field.
                    let end = laid.position(text.len()).unwrap();
                    assert_eq!(end.y, line_height * (rows - 1) as f32, "{text}");
                    assert!(end.x <= bounds.size.width, "{text}");
                    // Selecting everything paints one box per row, each inside the field.
                    let boxes = laid.selection_bounds(0..text.len());
                    assert_eq!(boxes.len(), rows, "{text}");
                    for rect in &boxes {
                        assert!(
                            !unbroken || rect.origin.x + rect.size.width <= bounds.size.width,
                            "{text}"
                        );
                    }
                    // A press on the last row's start lands on that row.
                    let row_start = laid.index_at(point(px(0.), end.y + line_height / 2.));
                    assert_eq!(laid.position(row_start).unwrap().y, end.y, "{text}");
                    drop(laid);
                    // Up from the end goes to the row above; down comes back to the end.
                    editor.buffer.set_caret(text.len());
                    press(editor, "up", window, cx);
                    let caret = editor.buffer.caret();
                    let above = editor.laid.borrow().position(caret).unwrap();
                    assert_eq!(above.y, end.y - line_height, "{text}");
                    assert!(caret < text.len(), "{text}");
                    press(editor, "down", window, cx);
                    assert_eq!(editor.buffer.caret(), text.len(), "{text}");
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn vertical_keys_keep_column_selection_and_wrapped_row(cx: &mut gpui::TestAppContext) {
        let window = cx.open_window(size(px(180.), px(200.)), |_, cx| Editor::new(style(), cx));
        cx.run_until_parked();
        window
            .update(cx, |editor, window, cx| {
                editor.set_text("abcdefghij\nx\nabcdefghij");
                editor.buffer.set_caret(20);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), 12);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), 7);
                press(editor, "shift-down", window, cx);
                assert_eq!(editor.buffer.selection(), 7..12);
                press(editor, "shift-down", window, cx);
                assert_eq!(editor.buffer.selection(), 7..20);
                assert_eq!(editor.laid.borrow().selection_bounds(7..20).len(), 3);
                press(editor, "shift-up", window, cx);
                assert_eq!(editor.buffer.selection(), 7..12);
                press(editor, "left", window, cx);
                assert_eq!(editor.buffer.caret(), 7);
                press(editor, "home", window, cx);
                press(editor, "down", window, cx);
                assert_eq!(editor.buffer.caret(), 11);

                let line = "ab😀éğxyz";
                editor.set_text(&format!("{line}\nx\n{line}"));
                editor.buffer.set_caret(line.len() + 3 + "ab😀é".len());
                press(editor, "up", window, cx);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), "ab😀é".len());
                assert!(editor.text().is_char_boundary(editor.buffer.caret()));

                editor.set_text(&"m".repeat(100));
                editor.buffer.set_caret(0);
                press(editor, "down", window, cx);
                let first = editor.buffer.caret();
                assert!(first > 0 && first < 100);
                press(editor, "down", window, cx);
                assert!(editor.buffer.caret() > first);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), first);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), 0);
                assert!(editor.laid.borrow().selection_bounds(0..100).len() > 2);
                press(editor, "up", window, cx);
                assert_eq!(editor.buffer.caret(), 0);
            })
            .unwrap();
    }

    #[gpui::test]
    fn enter_submit_does_not_emit_edited_after_submit(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_single_line(true);
            editor
        });
        let editor = window.root(cx).unwrap();
        let events: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
        let recorded = events.clone();
        let _sub = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&editor, move |_, _, event, _| match event {
                    EditorEvent::Submit(_) => recorded.borrow_mut().push("submit"),
                    EditorEvent::Edited => recorded.borrow_mut().push("edited"),
                    EditorEvent::Cancel => recorded.borrow_mut().push("cancel"),
                })
            })
            .unwrap();
        window
            .update(cx, |editor, window, cx| {
                editor.set_text("hello");
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        assert_eq!(*events.borrow(), vec!["submit"]);
    }

    #[gpui::test]
    fn altgr_letters_are_not_ctrl_shortcuts(cx: &mut gpui::TestAppContext) {
        cx.set_platform_info(gpui::PlatformInfo {
            os: gpui::OperatingSystem::Windows,
            target: gpui::PlatformTarget::Native,
        });
        let window = cx.add_window(|_, cx| Editor::new(style(), cx));
        cx.write_to_clipboard(ClipboardItem::new_string("before".to_owned()));
        let press = |key: &str, alt: bool, typed: Option<&str>| KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers {
                    control: true,
                    alt,
                    ..Default::default()
                },
                key: key.to_owned(),
                key_char: typed.map(str::to_owned),
            },
            is_held: false,
            prefer_character_input: typed.is_some(),
        };
        window
            .update(cx, |editor, window, cx| {
                editor.insert("testowanie", cx);
                editor.insert(" abc", cx);
                editor.buffer.set_caret(0);
                editor.buffer.select_to(4);
                // The first four are the Polish programmers' layout.
                for (key, typed) in [
                    ("a", "ą"),
                    ("c", "ć"),
                    ("x", "ź"),
                    ("z", "ż"),
                    ("y", "y"),
                    ("v", "v"),
                ] {
                    editor.on_key(&press(key, true, Some(typed)), window, cx);
                    assert_eq!(editor.text(), "testowanie abc", "AltGr+{key}");
                    assert_eq!(editor.selected_text(), "test", "AltGr+{key}");
                }
                editor.on_key(&press("c", false, None), window, cx);
                editor.on_key(&press("z", false, None), window, cx);
                assert_ne!(editor.text(), "testowanie abc");
            })
            .unwrap();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("test".to_owned())
        );
    }

    #[gpui::test]
    fn a_disabled_editor_keeps_its_text_and_takes_no_input(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| Editor::new(style(), cx));
        let editor = window.root(cx).unwrap();
        let events: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
        let recorded = events.clone();
        let _sub = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&editor, move |_, _, event, _| match event {
                    EditorEvent::Submit(_) => recorded.borrow_mut().push("submit"),
                    EditorEvent::Edited => recorded.borrow_mut().push("edited"),
                    EditorEvent::Cancel => recorded.borrow_mut().push("cancel"),
                })
            })
            .unwrap();
        window
            .update(cx, |editor, window, cx| {
                editor.set_text("draft");
                editor.set_disabled(true);
                let key = |key: &str, character: Option<&str>| KeyDownEvent {
                    keystroke: gpui::Keystroke {
                        modifiers: gpui::Modifiers::default(),
                        key: key.to_owned(),
                        key_char: character.map(str::to_owned),
                    },
                    is_held: false,
                    prefer_character_input: true,
                };
                editor.on_key(&key("a", Some("a")), window, cx);
                editor.on_key(&key("backspace", None), window, cx);
                editor.on_key(&key("enter", None), window, cx);
                editor.replace_text_in_range(None, "typed", window, cx);
                editor.insert(":smile:", cx);
                editor.replace_range(0..5, "x", cx);
                editor.submit(cx);
                assert_eq!(editor.text(), "draft");
                // A press neither focuses the field nor moves the caret.
                editor.on_mouse_down(&MouseDownEvent::default(), window, cx);
                assert!(!editor.focus.is_focused(window));
                // Swapping drafts still works, and input comes back with the permission.
                editor.set_text("other draft");
                editor.set_disabled(false);
                editor.insert("!", cx);
                assert_eq!(editor.text(), "other draft!");
            })
            .unwrap();
        assert_eq!(*events.borrow(), vec!["edited"]);
    }

    #[gpui::test]
    fn fallback_typing_without_text_input_emits_edited_by_default(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_single_line(true);
            editor
        });
        let editor = window.root(cx).unwrap();
        let events: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
        let recorded = events.clone();
        let _sub = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&editor, move |_, _, event, _| {
                    if matches!(event, EditorEvent::Edited) {
                        recorded.borrow_mut().push("edited");
                    }
                })
            })
            .unwrap();
        window
            .update(cx, |editor, window, cx| {
                window.focus(&editor.focus, cx);
                assert!(!window.has_focused_text_input(&editor.focus));
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke {
                            modifiers: gpui::Modifiers::default(),
                            key: "a".to_owned(),
                            key_char: Some("a".to_owned()),
                        },
                        is_held: false,
                        prefer_character_input: true,
                    },
                    window,
                    cx,
                );
                assert_eq!(editor.text(), "a");
            })
            .unwrap();
        assert_eq!(*events.borrow(), vec!["edited"]);
    }

    #[gpui::test]
    fn dead_key_type_to_focus_registers_input_handler_before_ime_handoff(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Host {
            root: gpui::FocusHandle,
            editor: gpui::Entity<Editor>,
        }

        impl gpui::Render for Host {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let editor = self.editor.clone();
                gpui::div()
                    .track_focus(&self.root)
                    .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                        if event.prefer_character_input && event.keystroke.key_char.is_none() {
                            let focus = editor.read(cx).focus.clone();
                            window.focus(&focus, cx);
                            window.refresh();
                        }
                    })
                    .child(self.editor.clone())
            }
        }

        let window = cx.add_window(|window, cx| {
            let root = cx.focus_handle();
            window.focus(&root, cx);
            let editor = cx.new(|cx| {
                let mut editor = Editor::new(style(), cx);
                editor.set_single_line(true);
                editor
            });
            Host { root, editor }
        });
        cx.run_until_parked();

        let editor = window.read_with(cx, |host, _| host.editor.clone()).unwrap();
        let focus = editor.read_with(cx, |e, _| e.focus.clone());
        let result = cx
            .update_window(window.into(), |_, window, cx| {
                assert!(!window.has_focused_text_input(&focus));
                let result = window.dispatch_event(
                    gpui::PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: gpui::Keystroke {
                            modifiers: gpui::Modifiers {
                                alt: true,
                                ..Default::default()
                            },
                            key: "e".to_owned(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: true,
                    }),
                    cx,
                );
                assert!(window.has_focused_text_input(&focus));
                result
            })
            .unwrap();
        assert!(result.propagate);
        assert_eq!(editor.read_with(cx, |e, _| e.text().to_owned()), "");
    }

    #[gpui::test]
    fn a_search_field_reports_delete_and_undo_and_can_keep_its_query(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::search(style(), cx);
            editor.set_keeps_text(true);
            editor.set_text("Iris!");
            editor
        });
        let editor = window.root(cx).unwrap();
        let events: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let recorded = events.clone();
        let _sub = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&editor, move |this, _, event, _| {
                    if matches!(event, EditorEvent::Edited) {
                        recorded.borrow_mut().push(this.text().to_owned());
                    }
                })
            })
            .unwrap();
        let undo = if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        };
        for key in ["backspace", undo, "left", "delete", "enter"] {
            window
                .update(cx, |editor, window, cx| {
                    editor.on_key(
                        &KeyDownEvent {
                            keystroke: gpui::Keystroke::parse(key).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
        }
        assert_eq!(*events.borrow(), ["Iris", "Iris!", "Iris"]);
        window
            .update(cx, |editor, _, _| {
                assert_eq!(editor.text(), "Iris");
                assert!(editor.buffer.is_single_line());
            })
            .unwrap();
    }

    #[gpui::test]
    fn pasting_and_deleting_emit_edited(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| {
            let mut editor = Editor::new(style(), cx);
            editor.set_single_line(true);
            editor
        });
        let editor = window.root(cx).unwrap();
        let events: std::rc::Rc<std::cell::RefCell<Vec<String>>> = Default::default();
        let recorded = events.clone();
        let _sub = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&editor, move |this, _, event, _| {
                    if matches!(event, EditorEvent::Edited) {
                        recorded.borrow_mut().push(this.text().to_owned());
                    }
                })
            })
            .unwrap();
        cx.write_to_clipboard(ClipboardItem::new_string("1578977575617699973".to_owned()));
        let paste = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        window
            .update(cx, |editor, window, cx| {
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke::parse(paste).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        window
            .update(cx, |editor, window, cx| {
                editor.on_key(
                    &KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("backspace").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            })
            .unwrap();
        assert_eq!(
            *events.borrow(),
            vec!["1578977575617699973", "157897757561769997"]
        );
    }

    #[gpui::test]
    fn telex_clipboard_replacement_works_with_shift_insert_and_ctrl_v(
        cx: &mut gpui::TestAppContext,
    ) {
        let steps: &[(usize, &str, bool)] = &[
            (0, "tie", false),
            (1, "ê", true),
            (0, "ng", false),
            (3, "ếng", true),
            (0, " Vie", false),
            (1, "ê", true),
            (1, "ệ", true),
            (0, "t Nam", false),
        ];
        let primary_paste = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        for shortcut in ["shift-insert", primary_paste] {
            let window = cx.add_window(|_, cx| Editor::new(style(), cx));
            for &(erase, text, via_clipboard) in steps {
                if via_clipboard {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                }
                window
                    .update(cx, |editor, window, cx| {
                        for _ in 0..erase {
                            editor.on_key(
                                &KeyDownEvent {
                                    keystroke: gpui::Keystroke::parse("backspace").unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                },
                                window,
                                cx,
                            );
                        }
                        if via_clipboard {
                            editor.on_key(
                                &KeyDownEvent {
                                    keystroke: gpui::Keystroke::parse(shortcut).unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                },
                                window,
                                cx,
                            );
                        } else {
                            editor.replace_text_in_range(None, text, window, cx);
                        }
                    })
                    .unwrap();
            }
            let result = window
                .read_with(cx, |editor, _| editor.text().to_owned())
                .unwrap();
            assert_eq!(result, "tiếng Việt Nam", "paste shortcut {shortcut}");
        }

        // Plain Insert and Shift+Insert combined with another modifier must not paste.
        let window = cx.add_window(|_, cx| Editor::new(style(), cx));
        cx.write_to_clipboard(ClipboardItem::new_string("nope".to_owned()));
        for shortcut in ["insert", "ctrl-shift-insert", "alt-shift-insert"] {
            window
                .update(cx, |editor, window, cx| {
                    editor.on_key(
                        &KeyDownEvent {
                            keystroke: gpui::Keystroke::parse(shortcut).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
        }
        assert_eq!(
            window
                .read_with(cx, |editor, _| editor.text().to_owned())
                .unwrap(),
            ""
        );
    }

    #[gpui::test]
    fn editor_in_deferred_cached_list_registers_text_input_and_emits(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{AnyView, ListAlignment, ListState, StyleRefinement, deferred, list};

        struct Inner {
            root: gpui::WeakEntity<Outer>,
            _obs: gpui::Subscription,
        }

        impl gpui::Render for Inner {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let Some(root) = self.root.upgrade() else {
                    return div().into_any_element();
                };
                root.update(cx, |outer, cx| {
                    div()
                        .size_full()
                        .child(
                            list(
                                outer.list.clone(),
                                cx.processor(|outer, _, _, cx| {
                                    if outer.editors.is_empty() {
                                        for idx in 0..2 {
                                            let ed = cx.new(|cx| {
                                                let mut e = Editor::new(style(), cx);
                                                e.set_single_line(true);
                                                e
                                            });
                                            let seen = outer.seen.clone();
                                            let sub = cx.subscribe(
                                                &ed,
                                                move |_, ed, ev: &EditorEvent, cx| {
                                                    if matches!(ev, EditorEvent::Edited) {
                                                        seen.borrow_mut().push((
                                                            idx,
                                                            ed.read(cx).text().to_owned(),
                                                        ));
                                                    }
                                                    cx.notify();
                                                },
                                            );
                                            outer.editors.push(ed);
                                            outer._subs.push(sub);
                                        }
                                    }
                                    div()
                                        .flex()
                                        .flex_col()
                                        .children(outer.editors.iter().cloned())
                                        .into_any_element()
                                }),
                            )
                            .size_full(),
                        )
                        .into_any_element()
                })
            }
        }

        struct Outer {
            inner: Option<Entity<Inner>>,
            list: ListState,
            editors: Vec<Entity<Editor>>,
            _subs: Vec<gpui::Subscription>,
            seen: std::rc::Rc<std::cell::RefCell<Vec<(usize, String)>>>,
        }

        impl gpui::Render for Outer {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let root = cx.entity();
                let inner = self
                    .inner
                    .get_or_insert_with(|| {
                        cx.new(|cx| Inner {
                            root: root.downgrade(),
                            _obs: cx.observe(&root, |_, _, cx| cx.notify()),
                        })
                    })
                    .clone();
                div().size_full().child(
                    deferred(div().size_full().child(
                        AnyView::from(inner).cached(StyleRefinement::default().size_full()),
                    ))
                    .with_priority(1),
                )
            }
        }

        let seen: std::rc::Rc<std::cell::RefCell<Vec<(usize, String)>>> = Default::default();
        let seen_clone = seen.clone();
        let window = cx.add_window(|_, _| Outer {
            inner: None,
            list: ListState::new(1, ListAlignment::Top, px(200.)),
            editors: Vec::new(),
            _subs: Vec::new(),
            seen: seen_clone,
        });
        cx.run_until_parked();
        let (first, second) = window
            .read_with(cx, |outer, _| {
                (outer.editors[0].clone(), outer.editors[1].clone())
            })
            .unwrap();
        window
            .update(cx, |_, window, cx| {
                let focus = first.read(cx).focus.clone();
                window.focus(&focus, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                let focus = second.read(cx).focus.clone();
                window.focus(&focus, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                let focus = second.read(cx).focus.clone();
                assert!(
                    window.has_focused_text_input(&focus),
                    "focused editor inside deferred cached list must own text input handler"
                );
            })
            .unwrap();
        window
            .update(cx, |_, window, cx| {
                second.update(cx, |ed, cx| {
                    ed.replace_text_in_range(None, "sdasdasd", window, cx);
                });
            })
            .unwrap();
        assert_eq!(*seen.borrow(), vec![(1, "sdasdasd".to_owned())]);
    }

    #[gpui::test]
    fn macos_cocoa_emacs_and_forward_delete_and_extra_modifier_guards(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_platform_info(gpui::PlatformInfo {
            os: gpui::OperatingSystem::Mac,
            target: gpui::PlatformTarget::Native,
        });
        let window = cx.open_window(size(px(300.), px(200.)), |_, cx| Editor::new(style(), cx));
        cx.run_until_parked();
        cx.write_to_clipboard(ClipboardItem::new_string("clip".to_owned()));
        let press = |editor: &mut Editor, key: &'static str, window: &mut Window, cx: &mut Context<Editor>| {
            editor.on_key(
                &KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        };
        window
            .update(cx, |editor, window, cx| {
                editor.set_text("hello world\nsecond line");
                editor.buffer.set_caret(5);
                // Ctrl+A / Ctrl+E / Ctrl+F / Ctrl+B / Ctrl+N / Ctrl+P
                press(editor, "ctrl-a", window, cx);
                assert_eq!(editor.buffer.caret(), 0);
                press(editor, "ctrl-f", window, cx);
                assert_eq!(editor.buffer.caret(), 1);
                press(editor, "ctrl-b", window, cx);
                assert_eq!(editor.buffer.caret(), 0);
                press(editor, "ctrl-e", window, cx);
                assert_eq!(editor.buffer.caret(), 11);
                press(editor, "ctrl-n", window, cx);
                assert!(editor.buffer.caret() > 11);
                press(editor, "ctrl-p", window, cx);
                assert!(editor.buffer.caret() <= 11);

                // Ctrl+D (forward delete), Ctrl+H (backspace), Ctrl+K (kill to line end)
                editor.buffer.set_caret(0);
                press(editor, "ctrl-d", window, cx);
                assert_eq!(editor.text(), "ello world\nsecond line");
                editor.buffer.set_caret(4);
                press(editor, "ctrl-h", window, cx);
                assert_eq!(editor.text(), "ell world\nsecond line");
                press(editor, "ctrl-k", window, cx);
                assert_eq!(editor.text(), "ell\nsecond line");

                // Option+Delete (forward word) and Cmd+Delete (to line end)
                editor.set_text("one two three\nfour");
                editor.buffer.set_caret(0);
                press(editor, "alt-delete", window, cx);
                assert_eq!(editor.text(), " two three\nfour");
                press(editor, "cmd-delete", window, cx);
                assert_eq!(editor.text(), "\nfour");

                // Extra modifiers on Cmd+A/X/V must be ignored.
                editor.set_text("keep me");
                editor.buffer.set_caret(0);
                editor.buffer.select_to(4);
                press(editor, "cmd-shift-x", window, cx);
                assert_eq!(editor.text(), "keep me");
                press(editor, "cmd-shift-a", window, cx);
                assert_eq!(editor.selected_text(), "keep");
                press(editor, "cmd-alt-v", window, cx);
                assert_eq!(editor.text(), "keep me");
                press(editor, "cmd-ctrl-v", window, cx);
                assert_eq!(editor.text(), "keep me");
            })
            .unwrap();
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    fn span(range: Range<usize>, filter: bool, mutable: bool) -> TokenSpan {
        TokenSpan {
            range,
            filter,
            mutable,
        }
    }

    /// `in:#general has:image`: a filter, an editable answer, a filter, an answer that is not editable.
    fn spans() -> Vec<TokenSpan> {
        vec![
            span(0..3, true, false),
            span(3..11, false, true),
            span(12..16, true, false),
            span(16..21, false, false),
        ]
    }

    #[test]
    fn backspace_takes_a_filter_whole_from_anywhere_after_its_start() {
        assert_eq!(delete_target(&spans(), 3, false), Some(0..3));
        assert_eq!(delete_target(&spans(), 1, false), Some(0..3));
        assert_eq!(delete_target(&spans(), 0, false), None);
    }

    #[test]
    fn backspace_after_an_editable_answer_takes_one_character() {
        assert_eq!(delete_target(&spans(), 11, false), None);
        assert_eq!(delete_target(&spans(), 7, false), None);
    }

    #[test]
    fn an_answer_without_mutable_goes_whole() {
        assert_eq!(delete_target(&spans(), 21, false), Some(16..21));
        assert_eq!(delete_target(&spans(), 18, false), Some(16..21));
    }

    #[test]
    fn delete_needs_the_caret_before_the_end_of_the_token() {
        assert_eq!(delete_target(&spans(), 0, true), Some(0..3));
        assert_eq!(delete_target(&spans(), 2, true), Some(0..3));
        assert_eq!(delete_target(&spans(), 3, true), None);
        assert_eq!(delete_target(&spans(), 12, true), Some(12..16));
        assert_eq!(delete_target(&spans(), 21, true), None);
    }

    #[test]
    fn forward_delete_supports_word_and_line_and_snaps_atoms() {
        let mut buffer = TextBuffer::default();
        buffer.insert("alpha beta gamma\nsecond");
        buffer.set_caret(0);
        delete_forward(&mut buffer, &[], None, true, false);
        assert_eq!(buffer.text(), " beta gamma\nsecond");
        delete_forward(&mut buffer, &[], None, false, true);
        assert_eq!(buffer.text(), "\nsecond");
        // At line end, Cmd+Delete / Ctrl+K joins the next line.
        delete_forward(&mut buffer, &[], None, false, true);
        assert_eq!(buffer.text(), "second");

        // Deleting a word that lands inside a void atom snaps to the end of the atom.
        let mut with_void = TextBuffer::default();
        with_void.insert("hi <@123456> end");
        let voids = atoms::find_atoms(with_void.text());
        assert_eq!(voids.len(), 1);
        with_void.set_caret(3);
        delete_forward(&mut with_void, &voids, None, true, false);
        assert_eq!(with_void.text(), "hi  end");
    }

    #[test]
    fn shortcut_and_macos_emacs_modifier_guards_reject_extraneous_modifiers() {
        let ks = |s: &'static str| gpui::Keystroke::parse(s).unwrap();
        assert!(is_editor_shortcut(&ks("cmd-v"), true));
        assert!(!is_editor_shortcut(&ks("ctrl-v"), true));
        assert!(!is_editor_shortcut(&ks("cmd-alt-v"), true));
        assert!(!is_editor_shortcut(&ks("cmd-ctrl-v"), true));
        assert!(is_editor_shortcut(&ks("ctrl-v"), false));
        assert!(!is_editor_shortcut(&ks("cmd-v"), false));
        assert!(!is_editor_shortcut(&ks("ctrl-alt-v"), false));

        assert!(is_mac_emacs_control(&ks("ctrl-a"), true));
        assert!(is_mac_emacs_control(&ks("ctrl-shift-e"), true));
        assert!(!is_mac_emacs_control(&ks("ctrl-a"), false));
        assert!(!is_mac_emacs_control(&ks("cmd-a"), true));
        assert!(!is_mac_emacs_control(&ks("ctrl-cmd-a"), true));
        assert!(!is_mac_emacs_control(&ks("ctrl-alt-a"), true));
    }
}
