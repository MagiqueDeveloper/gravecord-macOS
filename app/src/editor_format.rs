//! Text formatting in a message box: the bar over a selection (module 135261), Ctrl+B, Ctrl+I, Ctrl+U and
//! Ctrl+Shift+S (module 113001), and what they do to the text (module 339871).

use super::{Editor, EditorEvent, Laid};
use crate::ui::color;
use gpui::{
    AnyElement, Context, Keystroke, MouseButton, PathBuilder, Pixels, Point, SharedString, Task,
    Window, anchored, canvas, deferred, div, point, prelude::*, px, rgba, svg,
};
use std::ops::Range;
use std::time::Duration;

/// `.buttons_hPmUPu`: seven buttons of 32 px and the divider with its margins, 32 px tall.
const BAR: (f32, f32) = (7. * 32. + 13., 32.);
/// The bar floats this far over the selection.
const GAP: f32 = 12.;
/// The bar waits this long after the button is let go.
const DELAY: Duration = Duration::from_millis(100);
/// Above the modals an edit box can be in.
const PRIORITY: usize = 120;
const QUOTE: &str = "> ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Bold,
    Italics,
    Underline,
    Strikethrough,
    InlineCode,
    Spoiler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Mark(Mark),
    Quote,
}

impl Mark {
    fn syntax(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italics => "*",
            Self::Underline => "__",
            Self::Strikethrough => "~~",
            Self::InlineCode => "`",
            Self::Spoiler => "||",
        }
    }
}

/// Where the bar is, and the wait before it shows.
#[derive(Default)]
pub(super) struct Bar {
    /// The middle of the selection and its top, in the window. It stays put while the bar is open.
    at: Option<Point<Pixels>>,
    wait: Option<Task<()>>,
}

/// An edit that replaces `range` by `text` and leaves `selection` selected.
#[derive(Debug, PartialEq, Eq)]
struct Change {
    range: Range<usize>,
    text: String,
    selection: Range<usize>,
}

/// The formatting characters that touch `at` on both sides.
fn run_at(text: &str, at: usize) -> Range<usize> {
    let bytes = text.as_bytes();
    let mark = |byte: &u8| matches!(byte, b'*' | b'_' | b'~' | b'`' | b'|');
    let before = bytes[..at].iter().rev().take_while(|b| mark(b)).count();
    let after = bytes[at..].iter().take_while(|b| mark(b)).count();
    at - before..at + after
}

/// Where `syntax` first is in `run`, unless its character goes on past it.
fn lone(run: &str, syntax: &str) -> Option<usize> {
    let at = run.find(syntax)?;
    let bytes = run.as_bytes();
    let same = |index: usize| bytes.get(index) == syntax.as_bytes().first();
    let longer = at.checked_sub(1).is_some_and(same) || same(at + syntax.len());
    (!longer).then_some(at)
}

/// The characters of `mark` among the ones that touch `at`.
fn mark_at(text: &str, at: usize, mark: Mark) -> Option<Range<usize>> {
    let range = run_at(text, at);
    let run = &text[range.clone()];
    let found = |syntax: &str| lone(run, syntax).map(|at| (at, syntax.len()));
    let inside = |syntax: &str, skip: usize, len: usize| lone(run, syntax).map(|at| (at + skip, len));
    let (start, len) = match mark {
        Mark::Italics => found("_")
            .or_else(|| found("*"))
            .or_else(|| inside("___", 0, 1))
            .or_else(|| inside("***", 0, 1)),
        Mark::Bold => found("**").or_else(|| inside("***", 1, 2)),
        Mark::Underline => found("__").or_else(|| inside("___", 1, 2)),
        other => found(other.syntax()),
    }?;
    Some(range.start + start..range.start + start + len)
}

/// The two ends of `mark` around the selection, when it already has it.
fn marks_around(
    text: &str,
    selection: &Range<usize>,
    mark: Mark,
) -> Option<(Range<usize>, Range<usize>)> {
    let before = mark_at(text, selection.start, mark)?;
    let after = mark_at(text, selection.end, mark)?;
    (before.end <= after.start).then_some((before, after))
}

fn with_mark(text: &str, selection: Range<usize>, mark: Mark) -> Change {
    if let Some((before, after)) = marks_around(text, &selection, mark) {
        let moved = |at: usize| {
            let gone = |cut: &Range<usize>| at.clamp(cut.start, cut.end) - cut.start;
            at - gone(&before) - gone(&after)
        };
        return Change {
            range: before.start..after.end,
            text: text[before.end..after.start].to_owned(),
            selection: moved(selection.start)..moved(selection.end),
        };
    }
    let syntax = mark.syntax();
    Change {
        range: selection.clone(),
        text: format!("{syntax}{}{syntax}", &text[selection.clone()]),
        selection: selection.start + syntax.len()..selection.end + syntax.len(),
    }
}

/// The lines the selection touches, without their line ends.
fn lines_of(text: &str, selection: &Range<usize>) -> Range<usize> {
    let start = text[..selection.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[selection.end..]
        .find('\n')
        .map_or(text.len(), |at| selection.end + at);
    start..end
}

fn is_quoted(text: &str, selection: &Range<usize>) -> bool {
    text[lines_of(text, selection)]
        .split('\n')
        .all(|line| line.starts_with(QUOTE))
}

fn with_quote(text: &str, selection: Range<usize>) -> Change {
    let range = lines_of(text, &selection);
    let remove = is_quoted(text, &selection);
    let mut lines = Vec::new();
    let (mut start, mut end) = (selection.start, selection.end);
    let mut at = range.start;
    for line in text[range.clone()].split('\n') {
        if remove {
            let cut = |edge: usize| edge.saturating_sub(at).min(QUOTE.len());
            start -= cut(selection.start);
            end -= cut(selection.end);
            lines.push(line[QUOTE.len()..].to_owned());
        } else if line.starts_with(QUOTE) {
            lines.push(line.to_owned());
        } else {
            start += if selection.start >= at { QUOTE.len() } else { 0 };
            end += if selection.end >= at { QUOTE.len() } else { 0 };
            lines.push(format!("{QUOTE}{line}"));
        }
        at += line.len() + 1;
    }
    Change {
        range,
        text: lines.join("\n"),
        selection: start..end,
    }
}

/// The formatting a key press stands for.
fn shortcut(stroke: &Keystroke) -> Option<Mark> {
    let held = stroke.modifiers;
    let command = if cfg!(target_os = "macos") {
        held.platform && !held.control
    } else {
        held.control && !held.platform
    };
    if !command || held.alt {
        return None;
    }
    match (stroke.key.as_str(), held.shift) {
        ("b", false) => Some(Mark::Bold),
        ("i", false) => Some(Mark::Italics),
        ("u", false) => Some(Mark::Underline),
        ("s", true) => Some(Mark::Strikethrough),
        _ => None,
    }
}

impl Laid {
    /// The point the bar is centred over: the middle between the two ends of the selection, at the higher one, and
    /// never above the part of the box that shows.
    fn bar_anchor(&self, selection: Range<usize>) -> Option<Point<Pixels>> {
        let origin = self.bounds?.origin;
        let (start, end) = (self.position(selection.start)?, self.position(selection.end)?);
        let x = if start.x == end.x {
            let rects = self.selection_bounds(selection);
            let left = rects.iter().map(|rect| rect.left()).reduce(Pixels::min)?;
            let right = rects.iter().map(|rect| rect.right()).reduce(Pixels::max)?;
            (left + right) / 2.
        } else {
            (start.x + end.x) / 2.
        };
        let top = origin.y + start.y.min(end.y);
        let top = self.view.map_or(top, |view| top.max(view.top()));
        Some(point(origin.x + x, top))
    }
}

impl Editor {
    /// Runs the formatting of a shortcut; false leaves the key to the rest of the app.
    /// The mark `stroke` puts on the text now.
    pub(super) fn formats(&self, stroke: &Keystroke) -> Option<Mark> {
        shortcut(stroke).filter(|_| self.markdown && !self.disabled && !self.buffer.is_empty())
    }

    pub(super) fn format_key(&mut self, stroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(mark) = self.formats(stroke) else {
            return false;
        };
        self.format(Format::Mark(mark), cx);
        true
    }

    pub(super) fn format(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.disabled || self.is_composing() {
            return;
        }
        let (text, selection) = (self.buffer.text(), self.buffer.selection());
        let change = match format {
            Format::Mark(mark) => with_mark(text, selection, mark),
            Format::Quote => with_quote(text, selection),
        };
        self.vertical = None;
        // A step of its own for undo, not a part of the word typed before it.
        self.buffer.select_to(self.buffer.caret());
        self.buffer.replace(Some(change.range), &change.text);
        let len = self.buffer.text().len();
        self.buffer.set_caret(change.selection.start.min(len));
        self.buffer.select_to(change.selection.end.min(len));
        self.settle();
        cx.emit(EditorEvent::Edited);
        cx.notify();
    }

    fn has_format(&self, format: Format) -> bool {
        let (text, selection) = (self.buffer.text(), self.buffer.selection());
        match format {
            Format::Mark(mark) => marks_around(text, &selection, mark).is_some(),
            Format::Quote => is_quoted(text, &(selection.start..selection.start)),
        }
    }

    pub(super) fn hide_bar(&mut self, cx: &mut Context<Self>) {
        self.bar.wait = None;
        if self.bar.at.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn bar_shows(&self) -> bool {
        self.bar.at.is_some()
    }

    /// A selection made with the mouse is done: the bar follows shortly.
    pub(super) fn show_bar_soon(&mut self, cx: &mut Context<Self>) {
        if !self.markdown || self.disabled {
            return;
        }
        self.bar.wait = Some(cx.spawn(async move |editor, cx| {
            cx.background_executor().timer(DELAY).await;
            let _ = editor.update(cx, |editor, cx| {
                let selection = editor.buffer.selection();
                editor.bar.at = (!selection.is_empty())
                    .then(|| editor.laid.borrow().bar_anchor(selection))
                    .flatten();
                cx.notify();
            });
        }));
    }

    pub(super) fn format_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let at = self.bar.at?;
        if self.buffer.selection().is_empty() || !self.focus.is_focused(window) {
            return None;
        }
        let button = |format: Format, glyph: &'static str, label: &'static str| {
            let pressed = self.has_format(format);
            div()
                .id(glyph)
                .group(glyph)
                .debug_selector(move || format!("format-{glyph}"))
                .aria_label(SharedString::from(dc_intl::t(label)))
                .w(px(32.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .map(|button| {
                    if pressed {
                        button.bg(color("--interactive-background-selected"))
                    } else {
                        button.hover(|hover| hover.bg(color("--interactive-background-hover")))
                    }
                })
                .child(
                    svg()
                        .path(format!("icons/{glyph}.svg"))
                        .size(px(20.))
                        .flex_none()
                        .text_color(color(if pressed { "--white" } else { "--primary-300" }))
                        .when(!pressed, |icon| {
                            icon.group_hover(glyph, |hover| {
                                hover.text_color(color("--primary-100"))
                            })
                        }),
                )
                .on_click(cx.listener(move |editor, _, _, cx| editor.format(format, cx)))
        };
        let arrow = canvas(
            |_, _, _| {},
            |bounds, _, window, _| {
                let mut path = PathBuilder::fill();
                path.move_to(bounds.origin);
                path.line_to(point(bounds.right(), bounds.top()));
                path.line_to(point(bounds.center().x, bounds.bottom()));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color("--primary-800"));
                }
            },
        );
        let bar = div()
            .id("format-bar")
            .debug_selector(|| "format-bar".into())
            .occlude()
            .relative()
            .w(px(BAR.0))
            .h(px(BAR.1))
            .rounded(px(4.))
            .bg(color("--primary-800"))
            .shadow(vec![
                crate::ui::shadow_border(),
                gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.24),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ])
            // The press neither takes the focus from the text nor reaches it.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|editor, _, _, cx| editor.hide_bar(cx)))
            .child(
                div()
                    .size_full()
                    .flex()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .child(button(Format::Mark(Mark::Bold), "topic_bold", "XI2CUr"))
                    .child(button(Format::Mark(Mark::Italics), "topic_italic", "a96YKu"))
                    .child(button(Format::Mark(Mark::Underline), "topic_underline", "PdIYwI"))
                    .child(button(Format::Mark(Mark::Strikethrough), "topic_strike", "63uDvE"))
                    .child(
                        div()
                            .flex_none()
                            .m(px(6.))
                            .w(px(1.))
                            .h(px(20.))
                            .bg(rgba(0xffffff0a)),
                    )
                    .child(button(Format::Quote, "widget_quote", "svB7eY"))
                    .child(button(Format::Mark(Mark::InlineCode), "angle_brackets", "iBerkZ"))
                    .child(button(Format::Mark(Mark::Spoiler), "topic_spoiler", "F+x38C")),
            )
            .child(
                arrow
                    .absolute()
                    .left(px(BAR.0 / 2. - 8.))
                    .top(px(BAR.1))
                    .w(px(16.))
                    .h(px(8.)),
            );
        let corner = point(at.x - px(BAR.0 / 2.), at.y - px(BAR.1 + GAP));
        Some(
            deferred(anchored().position(corner).snap_to_window().child(bar))
                .with_priority(PRIORITY)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "capture")]
    use gpui::Render;

    /// `text` with the selection between `[` and `]`.
    fn parse(text: &str) -> (String, Range<usize>) {
        let start = text.find('[').unwrap();
        let end = text.find(']').unwrap() - 1;
        (text.replace(['[', ']'], ""), start..end)
    }

    fn after(text: &str, change: impl Fn(&str, Range<usize>) -> Change) -> String {
        let (mut text, selection) = parse(text);
        let change = change(&text, selection);
        text.replace_range(change.range, &change.text);
        text.insert(change.selection.end, ']');
        text.insert(change.selection.start, '[');
        text
    }

    fn marked(text: &str, mark: Mark) -> String {
        after(text, |text, selection| with_mark(text, selection, mark))
    }

    #[test]
    fn a_mark_goes_around_the_selection_and_off_again() {
        for (mark, with) in [
            (Mark::Bold, "a **[ş b]** c"),
            (Mark::Italics, "a *[ş b]* c"),
            (Mark::Underline, "a __[ş b]__ c"),
            (Mark::Strikethrough, "a ~~[ş b]~~ c"),
            (Mark::InlineCode, "a `[ş b]` c"),
            (Mark::Spoiler, "a ||[ş b]|| c"),
        ] {
            assert_eq!(marked("a [ş b] c", mark), with);
            assert_eq!(marked(with, mark), "a [ş b] c");
        }
        // The marks selected with the text go too, and a selection over two lines is one stretch.
        assert_eq!(marked("[**ab**]", Mark::Bold), "[ab]");
        assert_eq!(marked("[a\nb]", Mark::Bold), "**[a\nb]**");
        assert_eq!(marked("**[a\nb]**", Mark::Bold), "[a\nb]");
        assert_eq!(marked("a[] b", Mark::Bold), "a**[]** b");
        assert_eq!(marked("a**[]** b", Mark::Bold), "a****[]**** b");
    }

    #[test]
    fn bold_and_italics_share_their_character() {
        assert_eq!(marked("**[a]**", Mark::Italics), "***[a]***");
        assert_eq!(marked("***[a]***", Mark::Italics), "**[a]**");
        assert_eq!(marked("***[a]***", Mark::Bold), "*[a]*");
        assert_eq!(marked("_[a]_", Mark::Italics), "[a]");
        assert_eq!(marked("__[a]__", Mark::Italics), "__*[a]*__");
        assert_eq!(marked("~~**[a]**~~", Mark::Bold), "~~[a]~~");
        // Only one side has it.
        assert_eq!(marked("**[a] b", Mark::Bold), "****[a]** b");
    }

    #[test]
    fn quoting_takes_whole_lines() {
        let quoted = |text| after(text, with_quote);
        assert_eq!(quoted("a[b]c"), "> a[b]c");
        assert_eq!(quoted("> a[b]c"), "a[b]c");
        assert_eq!(quoted("x\n[ab\nc]d\ny"), "x\n> [ab\n> c]d\ny");
        assert_eq!(quoted("x\n> [ab\n> c]d\ny"), "x\n[ab\nc]d\ny");
        assert_eq!(quoted("> [a\nb]"), "> [a\n> b]");
        assert_eq!(quoted("[> a]"), "[a]");
    }

    #[test]
    fn only_the_bare_shortcuts_format() {
        let key = |text: &'static str| shortcut(&Keystroke::parse(text).unwrap());
        if cfg!(target_os = "macos") {
            assert_eq!(key("cmd-b"), Some(Mark::Bold));
            assert_eq!(key("cmd-i"), Some(Mark::Italics));
            assert_eq!(key("cmd-u"), Some(Mark::Underline));
            assert_eq!(key("cmd-shift-s"), Some(Mark::Strikethrough));
            for other in ["b", "ctrl-b", "cmd-alt-u", "cmd-s", "cmd-shift-i"] {
                assert_eq!(key(other), None, "{other}");
            }
            return;
        }
        assert_eq!(key("ctrl-b"), Some(Mark::Bold));
        assert_eq!(key("ctrl-i"), Some(Mark::Italics));
        assert_eq!(key("ctrl-u"), Some(Mark::Underline));
        assert_eq!(key("ctrl-shift-s"), Some(Mark::Strikethrough));
        for other in ["b", "ctrl-shift-b", "ctrl-alt-u", "ctrl-s", "ctrl-shift-i"] {
            assert_eq!(key(other), None, "{other}");
        }
    }

    #[cfg(feature = "capture")]
    struct Host(gpui::Entity<Editor>);

    #[cfg(feature = "capture")]
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().pt(px(100.)).px(px(150.)).child(self.0.clone())
        }
    }

    #[cfg(feature = "capture")]
    #[gpui::test]
    fn the_bar_follows_a_selection_made_with_the_mouse(cx: &mut gpui::TestAppContext) {
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(super::super::navigation_tests::style(), cx);
            editor.set_markdown_preview(true);
            editor.set_text("hello there");
            editor
        });
        let shown = editor.clone();
        let (_, cx) = cx.add_window_view(|_, _| Host(shown));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let bounds = editor.read_with(cx, |editor, _| editor.laid.borrow().bounds.unwrap());
        let row = bounds.top() + px(8.);
        let (from, to) = (bounds.left() + px(1.), bounds.right() - px(1.));
        let none = gpui::Modifiers::default();
        let select = |cx: &mut gpui::VisualTestContext| {
            cx.simulate_mouse_down(point(from, row), MouseButton::Left, none);
            cx.simulate_mouse_move(point(to, row), MouseButton::Left, none);
            cx.simulate_mouse_up(point(to, row), MouseButton::Left, none);
            assert!(cx.debug_bounds("format-bar").is_none());
            cx.executor().advance_clock(DELAY * 2);
            cx.run_until_parked();
            cx.debug_bounds("format-bar").expect("the bar")
        };
        let bar = select(cx);
        assert_eq!(bar.size, gpui::size(px(BAR.0), px(BAR.1)));
        assert_eq!(bar.bottom() + px(GAP), bounds.top());
        let text = |cx: &gpui::VisualTestContext| {
            editor.read_with(cx, |editor, _| {
                (editor.text().to_owned(), editor.selected_text().to_owned())
            })
        };
        let press = |cx: &mut gpui::VisualTestContext, button: &'static str| {
            let at = cx.debug_bounds(button).expect(button).center();
            cx.simulate_click(at, none);
            cx.run_until_parked();
        };
        press(cx, "format-topic_bold");
        assert_eq!(text(cx), ("**hello there**".into(), "hello there".into()));
        // It stays for the next one and in its place.
        assert_eq!(cx.debug_bounds("format-bar"), Some(bar));
        press(cx, "format-widget_quote");
        assert_eq!(text(cx).0, "> **hello there**");
        press(cx, "format-widget_quote");
        press(cx, "format-topic_bold");
        assert_eq!(text(cx), ("hello there".into(), "hello there".into()));

        // A key puts it away and still does its work.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-u" } else { "ctrl-u" });
        cx.run_until_parked();
        assert!(cx.debug_bounds("format-bar").is_none());
        assert_eq!(text(cx).0, "__hello there__");

        // So does a press anywhere else.
        select(cx);
        cx.simulate_click(point(px(5.), px(5.)), none);
        cx.run_until_parked();
        assert!(cx.debug_bounds("format-bar").is_none());

        // A plain field has none.
        editor.update(cx, |editor, _| editor.set_markdown_preview(false));
        cx.simulate_mouse_down(point(from, row), MouseButton::Left, none);
        cx.simulate_mouse_move(point(to, row), MouseButton::Left, none);
        cx.simulate_mouse_up(point(to, row), MouseButton::Left, none);
        cx.executor().advance_clock(DELAY * 2);
        cx.run_until_parked();
        assert!(cx.debug_bounds("format-bar").is_none());
    }
}
