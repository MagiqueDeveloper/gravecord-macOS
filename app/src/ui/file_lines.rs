//! The lines of a text file's card, worked out once and drawn a view at a time.
//!
//! A card reads up to 50 KB, and a file without line breaks is one line of all of it. What a card says, how it is
//! coloured and where each of its rows starts stay the same from frame to frame, so they are kept; a frame shapes and
//! paints only the rows inside the view. Every row is [`LINE_HEIGHT`] high, so which ones those are follows from the
//! place alone. A line stays one selectable block of its whole text, whichever of its rows are drawn.

use super::file_text::{LINE_HEIGHT, LineStyle, Spans, spans, wait_for_spans};
use super::hsla_from;
use crate::inline::{self, FILE_PREVIEW_BLOCK_OFFSET, Inline, Piece, Rows, SharedSelection};
use dc_markdown::highlight::Token;
use dc_state::Id;
use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, FontId, GlobalElementId, Hitbox,
    InspectorElementId, IntoElement, LayoutId, Pixels, Style, Window, point, px, size,
};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// What the kept cards may take together. A file with a colour on every word takes up to a megabyte.
const KEPT_BYTES: usize = 8 << 20;

/// How much of a line is looked at to find its next rows, and how much of one that does not wrap is drawn: the rest of
/// that one is far outside any card.
const PART_BYTES: usize = 4096;

/// The widths one card's rows are kept for: the flex layout asks for a size in more than one of them.
const KEPT_WIDTHS: usize = 3;

/// What a card shows.
pub(super) struct CardText<'a> {
    pub(super) id: Id,
    pub(super) language: Option<&'a str>,
    /// The lines of the file it shows.
    pub(super) text: &'a str,
    /// The notice right after them.
    pub(super) tail: Option<&'a str>,
    /// The notice in a line of its own below them.
    pub(super) below: Option<&'a str>,
    /// The most rows its box has room for, when it does not scroll.
    pub(super) room: Option<usize>,
}

/// Where a row starts: its byte in the line, and the run of colour there with the byte that one starts at.
#[derive(Clone, Copy, Default)]
struct Row {
    start: usize,
    span: usize,
    span_start: usize,
}

/// Every row of a card at one width.
struct Laid {
    width: Option<Pixels>,
    rows: Vec<Row>,
    /// The first row of each line, and the end of the last line.
    firsts: Vec<usize>,
    /// The lines with right-to-left text, which are not cut into rows.
    whole: Vec<(usize, Rows)>,
}

impl Laid {
    fn line_of(&self, row: usize) -> usize {
        self.firsts.partition_point(|first| *first <= row) - 1
    }
}

/// The rows drawn last, by line.
struct Drawn {
    width: Option<Pixels>,
    rows: Range<usize>,
    lines: Vec<(usize, Rows)>,
}

/// The fonts resolve and measure alike as long as this is the same.
type Measure = (FontId, f32);

struct Card {
    id: Id,
    language: String,
    /// The lines of the file, the notice after them, and the one below them in a line of its own.
    text: String,
    /// Where the notice after the lines starts in `text`.
    tail_at: usize,
    below: bool,
    room: Option<usize>,
    style: LineStyle,
    /// The kinds of colour in it, and what `style` made of each.
    tokens: Vec<Token>,
    look: Vec<Piece>,
    spans: Spans,
    /// The colours are still being read: `spans` has none.
    waiting: bool,
    lines: Vec<Range<usize>>,
    measure: Option<Measure>,
    /// The width of the longest line, on one row.
    natural: Option<Pixels>,
    laid: Vec<Rc<Laid>>,
    drawn: Option<Drawn>,
}

/// One piece in the look of each of `tokens`, and of what has none.
fn look(style: &LineStyle, tokens: &[Token]) -> Vec<Piece> {
    let mut look = style.pieces(" ", &[], None);
    for token in tokens {
        look.extend(style.pieces(" ", &[(1, *token)], None));
    }
    look
}

fn same_look(a: &Piece, b: &Piece) -> bool {
    a.font == b.font
        && a.color == b.color
        && a.size == b.size
        && a.underline == b.underline
        && a.strike == b.strike
        && a.highlight == b.highlight
}

fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

impl Card {
    fn new(card: &CardText, style: LineStyle) -> Self {
        let spans = spans(card.id, card.language, card.text);
        let waiting = spans.is_none();
        let spans = spans.unwrap_or_default();
        let mut text = card.text.to_owned();
        let tail_at = text.len();
        text.push_str(card.tail.unwrap_or_default());
        if let Some(below) = card.below {
            text.push('\n');
            text.push_str(below);
        }
        let mut tokens: Vec<Token> = Vec::new();
        for (_, token) in spans.iter().flatten() {
            if !tokens.contains(token) {
                tokens.push(*token);
            }
        }
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split('\n') {
            lines.push(start..start + line.len());
            start += line.len() + 1;
        }
        Self {
            id: card.id,
            language: card.language.unwrap_or_default().to_owned(),
            text,
            tail_at,
            below: card.below.is_some(),
            room: card.room,
            look: look(&style, &tokens),
            style,
            tokens,
            spans,
            waiting,
            lines,
            measure: None,
            natural: None,
            laid: Vec::new(),
            drawn: None,
        }
    }

    /// Whether this is `card` in `style`.
    fn is(&self, card: &CardText, style: &LineStyle) -> bool {
        let tail = card.tail.unwrap_or_default();
        let below = card.below.map_or(0, |below| below.len() + 1);
        self.id == card.id
            && self.room == card.room
            && self.language == card.language.unwrap_or_default()
            && self.style.wrap == style.wrap
            && self.tail_at == card.text.len()
            && self.text.len() == self.tail_at + tail.len() + below
            && self.below == card.below.is_some()
            && self.text.starts_with(card.text)
            && self.text[self.tail_at..].starts_with(tail)
            && self.text.ends_with(card.below.unwrap_or_default())
            && self
                .look
                .iter()
                .zip(&look(style, &self.tokens))
                .all(|(had, now)| same_look(had, now))
    }

    /// The text of the file.
    fn file(&self) -> (Id, Option<&str>, &str) {
        let language = (!self.language.is_empty()).then_some(self.language.as_str());
        (self.id, language, &self.text[..self.tail_at])
    }

    /// Whether the colours it waited for are there.
    fn is_outdated(&self) -> bool {
        let (id, language, text) = self.file();
        self.waiting && spans(id, language, text).is_some()
    }

    /// Roughly what it takes, without what the picture of its few drawn rows does.
    fn bytes(&self) -> usize {
        let spans: usize = self.spans.iter().map(Vec::len).sum();
        let rows: usize = self.laid.iter().map(|laid| laid.rows.len()).sum();
        self.text.len()
            + spans * size_of::<(usize, Token)>()
            + self.lines.len() * (size_of::<Range<usize>>() + size_of::<Vec<(usize, Token)>>())
            + rows * size_of::<Row>()
    }

    fn line(&self, line: usize) -> &str {
        &self.text[self.lines[line].clone()]
    }

    fn line_spans(&self, line: usize) -> &[(usize, Token)] {
        self.spans.get(line).map_or(&[], Vec::as_slice)
    }

    /// The pieces of a line from the start of `row` to its byte `end`.
    fn pieces(&self, line: usize, row: Row, end: usize) -> Vec<Piece> {
        let text = self.line(line);
        // The notice after the lines is not part of the file's text: it has no colour and is a piece of its own.
        let file_end = self
            .tail_at
            .checked_sub(self.lines[line].start)
            .map_or(text.len(), |tail| tail.min(text.len()));
        let (from, to) = (row.start.min(file_end), end.min(file_end));
        let mut at = row.span_start;
        let mut runs = Vec::new();
        for &(length, token) in self.line_spans(line).iter().skip(row.span) {
            if at >= to {
                break;
            }
            let run = at.max(from)..(at + length).min(to);
            if !run.is_empty() {
                runs.push((run.len(), token));
            }
            at += length;
        }
        let tail = &text[row.start.max(file_end)..end.max(file_end)];
        self.style
            .pieces(&text[from..to], &runs, (!tail.is_empty()).then_some(tail))
    }

    /// The row that starts at byte `start` of a line, after `row`.
    fn row_at(&self, line: usize, row: Row, start: usize) -> Row {
        let spans = self.line_spans(line);
        let mut next = Row { start, ..row };
        while let Some((length, _)) = spans.get(next.span)
            && next.span_start + length <= start
        {
            next.span_start += length;
            next.span += 1;
        }
        next
    }

    /// The rows of a line wrapped at `width`, up to `limit` of them.
    fn wrap(&self, line: usize, width: Pixels, limit: usize, rows: &mut Vec<Row>, window: &Window) {
        let text = self.line(line);
        let mut row = Row::default();
        let mut part = PART_BYTES.min(((f32::from(width) / 2.) as usize).max(256));
        rows.push(row);
        while rows.len() < limit {
            let end = floor_boundary(text, row.start + part);
            let mut starts = inline::row_starts(&self.pieces(line, row, end), width, window);
            let from = row.start;
            if end < text.len() {
                // What follows the part may still belong to its last row, so that one is looked at again.
                if starts.is_empty() {
                    part *= 2;
                    continue;
                }
            } else if starts.is_empty() {
                break;
            }
            for start in starts.drain(..) {
                row = self.row_at(line, row, from + start);
                rows.push(row);
            }
            if end == text.len() {
                break;
            }
        }
    }

    /// The rows at `width`, or one to a line without a width.
    fn lay(&self, width: Option<Pixels>, window: &Window) -> Laid {
        let limit = self.room.unwrap_or(usize::MAX);
        let mut laid = Laid {
            width,
            rows: Vec::new(),
            firsts: Vec::with_capacity(self.lines.len() + 1),
            whole: Vec::new(),
        };
        for line in 0..self.lines.len() {
            if laid.rows.len() >= limit {
                break;
            }
            laid.firsts.push(laid.rows.len());
            let text = self.line(line);
            if crate::bidi::has_rtl(text) {
                let pieces = self.pieces(line, Row::default(), text.len());
                let whole = Rows::whole(Rc::new(text.to_owned()), pieces, width, window);
                laid.rows
                    .resize(laid.rows.len() + whole.count(), Row::default());
                laid.whole.push((line, whole));
            } else if let Some(width) = width {
                self.wrap(line, width, limit, &mut laid.rows, window);
            } else {
                laid.rows.push(Row::default());
            }
        }
        laid.firsts.push(laid.rows.len());
        laid
    }

    /// Forgets what was measured when the font answers to another face, or at another scale.
    fn check_measure(&mut self, window: &Window) {
        let now = (
            window.text_system().resolve_font(&self.style.font),
            window.scale_factor(),
        );
        if self.measure != Some(now) {
            self.measure = Some(now);
            self.natural = None;
            self.laid.clear();
            self.drawn = None;
        }
    }

    fn laid(&mut self, width: Option<Pixels>, window: &Window) -> Rc<Laid> {
        if let Some(at) = self.laid.iter().position(|laid| laid.width == width) {
            let found = self.laid.remove(at);
            self.laid.push(found);
        } else {
            let made = self.lay(width, window);
            if self.laid.len() == KEPT_WIDTHS {
                self.laid.remove(0);
            }
            self.laid.push(Rc::new(made));
        }
        self.laid[self.laid.len() - 1].clone()
    }

    /// The width of the longest line on one row. Past [`PART_BYTES`] a line is wider than any window.
    fn natural(&mut self, window: &Window) -> Pixels {
        if let Some(known) = self.natural {
            return known;
        }
        let longest = (0..self.lines.len())
            .map(|line| {
                let end = floor_boundary(self.line(line), PART_BYTES);
                inline::width_of(&self.pieces(line, Row::default(), end), window)
            })
            .fold(px(0.), Pixels::max);
        self.natural = Some(longest);
        longest
    }

    /// The size in `width`, as the lines one below the other have it.
    fn size(&mut self, width: Option<Pixels>, window: &Window) -> gpui::Size<Pixels> {
        self.check_measure(window);
        let rows = self
            .laid(width.filter(|_| self.style.wrap), window)
            .rows
            .len();
        let width = match width {
            Some(width) if self.style.wrap => width,
            Some(width) => self.natural(window).max(width),
            None => self.natural(window),
        };
        size(width, px(LINE_HEIGHT) * rows as f32)
    }

    /// The lines with a row in `rows`, each with its first row.
    fn draw(
        &mut self,
        laid: &Laid,
        rows: Range<usize>,
        window: &Window,
    ) -> Vec<(usize, usize, Rows)> {
        if let Some(drawn) = &self.drawn
            && drawn.width == laid.width
            && drawn.rows == rows
        {
            return drawn
                .lines
                .iter()
                .map(|(line, rows)| (*line, laid.firsts[*line], rows.clone()))
                .collect();
        }
        let before = self.drawn.take();
        let mut lines = Vec::new();
        for line in laid.line_of(rows.start)..=laid.line_of(rows.end - 1) {
            if let Some((_, whole)) = laid.whole.iter().find(|(at, _)| *at == line) {
                lines.push((line, whole.clone()));
                continue;
            }
            let (first, end) = (laid.firsts[line], laid.firsts[line + 1]);
            let text = before
                .as_ref()
                .and_then(|drawn| drawn.lines.iter().find(|(at, _)| *at == line))
                .map(|(_, rows)| rows.text())
                .unwrap_or_else(|| {
                    // An empty line still takes a line: a space nobody copies.
                    let text = self.line(line);
                    Rc::new(if text.is_empty() { " " } else { text }.to_owned())
                });
            let shown = (first.max(rows.start)..end.min(rows.end)).map(|row| {
                let stop = if row + 1 < end {
                    laid.rows[row + 1].start
                } else if laid.width.is_some() {
                    self.line(line).len()
                } else {
                    floor_boundary(self.line(line), PART_BYTES)
                };
                let row_start = laid.rows[row];
                (
                    row - first,
                    row_start.start,
                    self.pieces(line, row_start, stop),
                )
            });
            lines.push((line, Rows::new(text, end - first, shown, window)));
        }
        let shown = lines
            .iter()
            .map(|(line, rows)| (*line, laid.firsts[*line], rows.clone()))
            .collect();
        self.drawn = Some(Drawn {
            width: laid.width,
            rows,
            lines,
        });
        shown
    }
}

thread_local! {
    /// The cards drawn last, the latest at the end, within [`KEPT_BYTES`].
    static CARDS: RefCell<Vec<Rc<RefCell<Card>>>> = const { RefCell::new(Vec::new()) };
}

/// The kept card that shows `text` in `style`, or a new one.
fn card(text: &CardText, style: LineStyle) -> Rc<RefCell<Card>> {
    CARDS.with_borrow_mut(|cards| {
        let found = cards.iter().position(|card| card.borrow().is(text, &style));
        let found = found.filter(|at| !cards[*at].borrow().is_outdated());
        let card = match found {
            Some(at) => cards.remove(at),
            None => {
                // The same card with other text, colours or wrapping is not shown again.
                cards.retain(|card| {
                    let card = card.borrow();
                    card.id != text.id || card.room != text.room
                });
                Rc::new(RefCell::new(Card::new(text, style)))
            }
        };
        cards.push(card.clone());
        let mut kept: usize = cards.iter().map(|card| card.borrow().bytes()).sum();
        while kept > KEPT_BYTES && cards.len() > 1 {
            kept -= cards.remove(0).borrow().bytes();
        }
        card
    })
}

/// The lines of a card as one element.
pub(super) fn card_lines(
    text: &CardText,
    style: LineStyle,
    selection: SharedSelection,
) -> CardLines {
    CardLines {
        id: text.id,
        card: card(text, style),
        selection,
        asked: Rc::default(),
        shown: Vec::new(),
    }
}

pub(super) struct CardLines {
    id: Id,
    card: Rc<RefCell<Card>>,
    selection: SharedSelection,
    /// The width the layout asked for last.
    asked: Rc<Cell<Option<Pixels>>>,
    shown: Vec<(Inline, Bounds<Pixels>, Option<Hitbox>)>,
}

impl IntoElement for CardLines {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for CardLines {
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
        _: &mut App,
    ) -> (LayoutId, ()) {
        let card = self.card.clone();
        let asked = self.asked.clone();
        let id =
            window.request_measured_layout(Style::default(), move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                asked.set(width);
                card.borrow_mut().size(width, window)
            });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = window.content_mask().bounds;
        let mut card = self.card.borrow_mut();
        let card = &mut *card;
        if card.waiting {
            let (id, language, text) = card.file();
            wait_for_spans(id, language, text, window, cx);
        }
        card.check_measure(window);
        let width = self
            .asked
            .get()
            .filter(|asked| (*asked - bounds.size.width).abs() < px(1.))
            .unwrap_or(bounds.size.width);
        let laid = card.laid(card.style.wrap.then_some(width), window);
        let row_at = |y: Pixels| (f32::from(y - bounds.top()) / LINE_HEIGHT).max(0.);
        let first = row_at(view.top()).floor() as usize;
        let end = (row_at(view.bottom()).ceil() as usize).min(laid.rows.len());
        if first >= end || view.right() <= bounds.left() || view.left() >= bounds.right() {
            return;
        }
        let highlight = hsla_from(super::SELECTION);
        for (line, first_row, rows) in card.draw(&laid, first..end, window) {
            let height = px(LINE_HEIGHT);
            let place = Bounds::new(
                point(bounds.left(), bounds.top() + height * first_row as f32),
                size(bounds.size.width, height * rows.count() as f32),
            );
            let key = (self.id, FILE_PREVIEW_BLOCK_OFFSET + line as u32);
            let mut text =
                inline::rows(&rows, height).selectable(key, self.selection.clone(), highlight);
            let hitbox = text.prepaint(None, None, place, &mut (), window, cx);
            self.shown.push((text, place, hitbox));
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        for (text, place, hitbox) in &mut self.shown {
            text.paint(None, None, *place, &mut (), hitbox, window, cx);
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;

    fn with_window(test: impl FnOnce(&mut Window)) {
        struct Nothing;
        impl gpui::Render for Nothing {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                gpui::Empty
            }
        }
        let mut app = gpui::TestAppContext::single();
        let (_, cx) = app.add_window_view(|_, _| Nothing);
        cx.update(|window, _| test(window));
    }

    fn text(id: Id, text: &str) -> CardText<'_> {
        CardText {
            id,
            language: Some("lua"),
            text,
            tail: Some("... (1 KB left)"),
            below: None,
            room: None,
        }
    }

    /// Cutting a line into parts to find its rows gives the rows it has when it is laid out whole.
    #[test]
    fn rows_found_in_parts_are_the_rows_of_the_line() {
        let code = "local a1=index[12];if state~=nil then value.count=99 end;";
        let line = format!(
            "{}{}{}   {}",
            code.repeat(60),
            "x".repeat(3000),
            " \u{e7}\u{131} \u{6f22}\u{5b57}".repeat(300),
            code.repeat(20)
        );
        with_window(|window| {
            let style = LineStyle::new(Some("lua"), true);
            let card = Card::new(&text(1, &line), style);
            for width in [40., 302., 777.] {
                let laid = card.lay(Some(px(width)), window);
                let found: Vec<usize> = laid.rows.iter().skip(1).map(|row| row.start).collect();
                let pieces = card.pieces(0, Row::default(), card.line(0).len());
                assert_eq!(
                    found,
                    inline::row_starts(&pieces, px(width), window),
                    "{width}"
                );
                assert!(found.len() > 20);
            }
        });
    }

    /// Of a line of many rows only those asked for are shaped, each with its own bytes of the line.
    #[test]
    fn only_the_rows_in_view_are_shaped() {
        let line = "local a1=index[12];".repeat(1000);
        with_window(|window| {
            let mut card = Card::new(&text(1, &line), LineStyle::new(Some("lua"), true));
            let laid = card.laid(Some(px(500.)), window);
            assert!(laid.rows.len() > 100);
            let (at, first, rows) = card.draw(&laid, 40..60, window).remove(0);
            assert_eq!((at, first, rows.count()), (0, 0, laid.rows.len()));
            let drawn = rows.drawn_lines();
            assert!(drawn[..40].iter().chain(&drawn[60..]).all(String::is_empty));
            assert_eq!(
                drawn[40..60].concat(),
                line[laid.rows[40].start..laid.rows[60].start]
            );
        });
    }

    /// A card drawn again is not worked out again, whatever other cards there are, and all of them have a limit.
    #[test]
    fn cards_are_kept_within_their_bytes() {
        // A file with a longer line has no colours.
        let lines = format!("{}\n", "a=1;".repeat(100)).repeat(120);
        let show = |id: Id| {
            super::super::file_text::read_spans(id, Some("lua"), &lines);
            card(&text(id, &lines), LineStyle::new(Some("lua"), true))
        };
        let is_kept =
            |card| CARDS.with_borrow(|cards| cards.iter().any(|one| Rc::ptr_eq(one, card)));
        let first = show(1);
        let one = first.borrow().bytes();
        for id in 2..10 {
            show(id);
        }
        assert!(is_kept(&first));
        for id in 10..60 {
            show(id);
        }
        let kept: usize =
            CARDS.with_borrow(|cards| cards.iter().map(|card| card.borrow().bytes()).sum());
        assert!(
            kept <= KEPT_BYTES && kept + one > KEPT_BYTES,
            "{kept} of {one} each"
        );
        assert!(!is_kept(&first));
    }

    /// The drawn rows have the whole look of their token, also where a row starts inside its run.
    #[test]
    fn rows_have_the_backgrounds_of_changed_lines() {
        with_window(|window| {
            let added = format!("+{}", "new ".repeat(40));
            let file = format!("same\n{added}\n-old");
            let mut shown = text(1, &file);
            shown.language = Some("diff");
            shown.tail = None;
            let card = Card::new(&shown, LineStyle::new(shown.language, true));
            let laid = card.lay(Some(px(100.)), window);
            assert!(laid.firsts[2] - laid.firsts[1] > 2);
            let look = |line: usize, row: usize| {
                let pieces = card.pieces(line, laid.rows[row], card.line(line).len());
                assert_eq!(pieces.len(), 1);
                (pieces[0].color, pieces[0].highlight)
            };
            let changed = |kind: &str| {
                (
                    super::super::hsla(&format!("--text-code-{kind}")),
                    Some(super::super::hsla(&format!("--background-code-{kind}"))),
                )
            };
            assert_eq!(look(0, 0).1, None);
            for row in laid.firsts[1]..laid.firsts[2] {
                assert_eq!(look(1, row), changed("addition"));
            }
            assert_eq!(look(2, laid.firsts[2]), changed("deletion"));
        });
    }

    /// A place on a drawn row is a byte of the whole line.
    #[test]
    fn a_drag_over_rows_is_at_the_bytes_of_the_line() {
        let line = "local a1=index[12];".repeat(1000);
        with_window(|window| {
            let mut card = Card::new(&text(1, &line), LineStyle::new(Some("lua"), true));
            let laid = card.laid(Some(px(500.)), window);
            let (_, _, rows) = card.draw(&laid, 40..60, window).remove(0);
            let place = |row: usize| point(px(0.), px(row as f32 * LINE_HEIGHT + 4.));
            let (from, to) = (laid.rows[45].start, laid.rows[50].start);
            assert_eq!(rows.index_at(place(45), px(LINE_HEIGHT)), from);
            assert_eq!(rows.index_at(place(50), px(LINE_HEIGHT)), to);
            // Beyond the drawn rows it is the nearest one.
            assert_eq!(
                rows.index_at(place(5), px(LINE_HEIGHT)),
                laid.rows[40].start
            );
        });
    }
}
