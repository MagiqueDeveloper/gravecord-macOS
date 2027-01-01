//! Not in the pinned client: the pictures of an emoji set in names (channels, servers, roles, people), where the
//! official client has plain text and the system's emoji. Appearance > Emoji Style decides (`emoji_sets::in_names`).
//!
//! The text is laid out as it always is, so its width, its baseline and the place of its ellipsis stay. Where an emoji's
//! picture is at hand, the text is painted without the emoji and the picture in its place, as large as the system's.

use super::emoji_sets;
use crate::net::{Request, Requests};
use gpui::{
    AnyElement, App, Bounds, ContentMask, Corners, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, LineLayout, Pixels, Point, RenderImage, ShapedLine,
    StyledText, TextAlign, Window, point, px, size,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where Segoe UI Emoji draws an emoji, in parts of the font's size: `U+1F600` spans 0.159 to 1.214 across and -0.175 to
/// 0.880 over the baseline.
const SIDE: f32 = 1.056;
const MIDDLE: f32 = 0.352;
/// How long a picture is waited for before it is asked for again.
const PATIENCE: Duration = Duration::from_secs(60);

struct Picture {
    /// Stays while the one of a new look is on its way.
    shown: Option<Arc<RenderImage>>,
    /// The look it was asked for with, and when.
    look: u64,
    asked: Instant,
    /// It is the look's.
    arrived: bool,
}

/// The pictures of the emoji seen in names, by their place in `EMOJIS`.
#[derive(Default)]
struct Pictures {
    known: HashMap<u16, Picture>,
    wanted: Vec<u16>,
    requests: Option<Requests>,
}

thread_local! {
    static PICTURES: RefCell<Pictures> = RefCell::default();
}

impl Pictures {
    fn get(&mut self, emoji: u16, look: u64) -> Option<Arc<RenderImage>> {
        let now = Instant::now();
        let picture = self.known.entry(emoji).or_insert_with(|| Picture {
            shown: None,
            look: look.wrapping_sub(1),
            asked: now,
            arrived: false,
        });
        let waits = picture.arrived || now.duration_since(picture.asked) < PATIENCE;
        if picture.look != look || !waits {
            picture.look = look;
            picture.asked = now;
            picture.arrived = false;
            self.wanted.push(emoji);
        }
        picture.shown.clone()
    }

    /// Asks for everything the frame wanted at once.
    fn send(&mut self, look: u64) {
        if let Some(requests) = &self.requests
            && !self.wanted.is_empty()
        {
            let emoji = std::mem::take(&mut self.wanted);
            let _ = requests.send(Request::NameEmoji { look, emoji });
        }
    }
}

/// Once a frame of the main window: where the pictures are asked for. They are let go once names show none.
pub(super) fn begin_frame(requests: &Requests) {
    PICTURES.with_borrow_mut(|pictures| {
        if emoji_sets::in_names().is_none() {
            if pictures.requests.is_some() {
                *pictures = Pictures::default();
            }
            return;
        }
        if pictures.requests.is_none() {
            pictures.requests = Some(requests.clone());
        }
        pictures.send(emoji_sets::generation());
    });
}

/// The answer to [`Request::NameEmoji`]. Whether any of it is shown.
pub(super) fn arrived(look: u64, arrived: Vec<(u16, image::RgbaImage)>) -> bool {
    PICTURES.with_borrow_mut(|pictures| {
        let mut any = false;
        for (emoji, mut pixels) in arrived {
            let Some(picture) = pictures
                .known
                .get_mut(&emoji)
                .filter(|picture| picture.look == look)
            else {
                continue;
            };
            // The atlas takes BGRA.
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            picture.shown = Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
            picture.arrived = true;
            any = true;
        }
        any
    })
}

/// Whether a drawn name asked for every emoji of `text`.
#[cfg(all(test, feature = "capture"))]
pub(in crate::ui) fn asked_for(text: &str) -> bool {
    let emoji = emoji_of(text).unwrap_or_default();
    PICTURES.with_borrow(|pictures| {
        !emoji.is_empty()
            && emoji
                .iter()
                .all(|(_, one)| pictures.known.contains_key(one))
    })
}

/// The pictures held and their bytes.
pub(super) fn size_held() -> (usize, usize) {
    PICTURES.with_borrow(|pictures| {
        let shown = pictures.known.values().filter_map(|one| one.shown.as_ref());
        shown.fold((0, 0), |(count, bytes), picture| {
            let held = picture.as_bytes(0).map_or(0, <[u8]>::len);
            (count + 1, bytes + held)
        })
    })
}

/// The emoji of `text` that have a picture, with their places in it. `None` while names show the system's.
fn emoji_of(text: &str) -> Option<Vec<(Range<usize>, u16)>> {
    if text.is_ascii() {
        return None;
    }
    let names = emoji_sets::in_names()?;
    let found: Vec<_> = crate::emoji_font::ranges(text)
        .into_iter()
        .filter_map(|range| Some((range.clone(), names.emoji(&text[range])?)))
        .collect();
    (!found.is_empty()).then_some(found)
}

/// Whether `text` has an emoji that is drawn as a picture.
pub(crate) fn has_pictures(text: &str) -> bool {
    emoji_of(text).is_some()
}

/// The pictures at hand for `emoji`. The others are asked for when the frame is drawn.
fn pictures_of(
    emoji: Vec<(Range<usize>, u16)>,
    cx: &mut App,
) -> Vec<(Range<usize>, Arc<RenderImage>)> {
    let look = emoji_sets::generation();
    let (found, wants) = PICTURES.with_borrow_mut(|pictures| {
        let waiting = !pictures.wanted.is_empty();
        let found = emoji
            .into_iter()
            .filter_map(|(range, emoji)| Some((range, pictures.get(emoji, look)?)))
            .collect();
        (found, !waiting && !pictures.wanted.is_empty())
    });
    if wants {
        cx.defer(move |_| PICTURES.with_borrow_mut(|pictures| pictures.send(look)));
    }
    found
}

/// The part of `layout`, from left to right, that the text of `range` takes.
fn span(layout: &LineLayout, range: &Range<usize>) -> Option<(Pixels, Pixels)> {
    let mut from: Option<Pixels> = None;
    for glyph in layout.runs.iter().flat_map(|run| run.glyphs.iter()) {
        let inside = range.contains(&glyph.index);
        match from {
            None if inside => from = Some(glyph.position.x),
            Some(from) if !inside => return Some((from, glyph.position.x)),
            _ => {}
        }
    }
    from.map(|from| (from, layout.width))
}

/// Where the picture of an emoji goes that takes `from` to `to` of a line at `origin`.
fn place(
    layout: &LineLayout,
    origin: Point<Pixels>,
    line_height: Pixels,
    (from, to): (Pixels, Pixels),
) -> Bounds<Pixels> {
    // The baseline of gpui's `paint_line`.
    let (ascent, descent) = (layout.ascent.round(), layout.descent.round());
    let baseline = origin.y + ((line_height - ascent - descent) / 2.).floor() + ascent;
    let side = layout.font_size * SIDE;
    let middle = origin.x + (from + to) / 2.;
    Bounds::new(
        point(
            middle - side / 2.,
            baseline - layout.font_size * MIDDLE - side / 2.,
        ),
        size(side, side),
    )
}

/// An emoji's picture where it is painted, and the row of the text and the part of it the emoji takes there.
struct Placed {
    row: Range<Pixels>,
    hole: Range<Pixels>,
    at: Bounds<Pixels>,
    picture: Arc<RenderImage>,
}

/// Farther than any letter reaches out of its line.
const BEYOND: Pixels = px(10_000.);

/// Paints `text`, on `several` rows or one, without what lies in the holes, and the pictures in them.
fn paint_around(
    mut placed: Vec<Placed>,
    several: bool,
    window: &mut Window,
    cx: &mut App,
    mut text: impl FnMut(&mut Window, &mut App),
) {
    let everywhere = -BEYOND..BEYOND;
    placed.sort_by(|one, other| {
        let order = |placed: &Placed| (f32::from(placed.row.start), f32::from(placed.hole.start));
        order(one)
            .partial_cmp(&order(other))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut top = everywhere.start;
    for row in placed.chunk_by(|one, other| one.row == other.row) {
        // Letters may be higher than their line, which only matters to the rows above and below it.
        let band = if several {
            row[0].row.clone()
        } else {
            everywhere.clone()
        };
        paint_part(everywhere.clone(), top..band.start, window, cx, &mut text);
        let mut left = everywhere.start;
        for one in row {
            paint_part(left..one.hole.start, band.clone(), window, cx, &mut text);
            left = one.hole.end;
        }
        paint_part(left..everywhere.end, band.clone(), window, cx, &mut text);
        top = band.end;
    }
    paint_part(
        everywhere.clone(),
        top..everywhere.end,
        window,
        cx,
        &mut text,
    );
    for one in placed {
        let at = crate::inline::contained(one.at, one.picture.size(0));
        let at = window.pixel_snap_bounds(at);
        let _ = window.paint_image(at, at, Corners::default(), one.picture, 0, false);
    }
}

fn paint_part(
    across: Range<Pixels>,
    down: Range<Pixels>,
    window: &mut Window,
    cx: &mut App,
    text: &mut impl FnMut(&mut Window, &mut App),
) {
    if across.start >= across.end || down.start >= down.end {
        return;
    }
    let bounds = Bounds::from_corners(point(across.start, down.start), point(across.end, down.end));
    window.with_content_mask(Some(ContentMask { bounds }), |window| text(window, cx));
}

/// Paints a line of a name that starts at `origin`, its emoji as pictures.
pub(crate) fn paint_line(
    line: &ShapedLine,
    origin: Point<Pixels>,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let paint = |window: &mut Window, cx: &mut App| {
        let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
    };
    let pictures = emoji_of(&line.text).map(|emoji| pictures_of(emoji, cx));
    let placed: Vec<Placed> = pictures
        .into_iter()
        .flatten()
        .filter_map(|(range, picture)| {
            let span = span(line, &range)?;
            Some(Placed {
                row: origin.y..origin.y + line_height,
                hole: origin.x + span.0..origin.x + span.1,
                at: place(line, origin, line_height, span),
                picture,
            })
        })
        .collect();
    if placed.is_empty() {
        paint(window, cx);
    } else {
        paint_around(placed, false, window, cx, paint);
    }
}

/// `text`, a name with pictures among its letters, as an element of the same layout.
pub(crate) struct Name(StyledText);

/// `styled`, whose text is `text`, with its emoji as pictures while names have them.
pub(crate) fn drawn(text: &str, styled: StyledText) -> AnyElement {
    if has_pictures(text) {
        Name(styled).into_any_element()
    } else {
        styled.into_any_element()
    }
}

impl IntoElement for Name {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Name {
    /// The pictures at their places in the text as it is laid out: cut with its ellipsis, or on several rows.
    fn placed(&self, window: &mut Window, cx: &mut App) -> (Vec<Placed>, bool) {
        let layout = self.0.layout();
        let text = layout.text();
        let lines = layout.line_layouts();
        let (bounds, line_height) = (layout.bounds(), layout.line_height());
        let align = window.text_style().text_align;
        let mut placed = Vec::new();
        let mut top = bounds.top();
        let several =
            lines.len() > 1 || lines.iter().any(|line| !line.wrap_boundaries().is_empty());
        for (line, text) in lines.iter().zip(text.split('\n')) {
            let whole = &line.unwrapped_layout;
            // Where each row starts in the line.
            let mut starts = vec![px(0.)];
            starts.extend(line.wrap_boundaries().iter().map(|boundary| {
                whole.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
                    .position
                    .x
            }));
            let pictures = emoji_of(text).map(|emoji| pictures_of(emoji, cx));
            for (range, picture) in pictures.into_iter().flatten() {
                let Some((from, to)) = span(whole, &range) else {
                    continue;
                };
                let row = starts.iter().rposition(|start| *start <= from).unwrap_or(0);
                let start = starts[row];
                let end = starts.get(row + 1).copied().unwrap_or(whole.width);
                let spare = bounds.size.width - (end - start);
                let left = match align {
                    TextAlign::Left => px(0.),
                    TextAlign::Center => spare / 2.,
                    TextAlign::Right => spare,
                };
                let origin = point(bounds.left() + left - start, top + line_height * row as f32);
                let to = to.min(end);
                placed.push(Placed {
                    row: origin.y..origin.y + line_height,
                    hole: origin.x + from..origin.x + to,
                    at: place(whole, origin, line_height, (from, to)),
                    picture,
                });
            }
            top += line_height * starts.len() as f32;
        }
        (placed, several)
    }
}

impl Element for Name {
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
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.0.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let (placed, several) = self.placed(window, cx);
        let text = &mut self.0;
        let mut paint = |window: &mut Window, cx: &mut App| {
            text.paint(None, None, bounds, &mut (), &mut (), window, cx);
        };
        if placed.is_empty() {
            paint(window, cx);
        } else {
            paint_around(placed, several, window, cx, paint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::emoji_sets::tests::Shown;
    use super::*;
    use crate::net::{RequestQueue, request_channel};
    use gpui::{FontId, GlyphId, ShapedGlyph, ShapedRun};

    fn asked(queue: &mut RequestQueue) -> Vec<Vec<u16>> {
        let mut asked = Vec::new();
        while let Some(request) = queue.try_recv() {
            if let Request::NameEmoji { emoji, .. } = request {
                asked.push(emoji);
            }
        }
        asked
    }

    fn picture(emoji: u16) -> Option<Arc<RenderImage>> {
        PICTURES.with_borrow_mut(|pictures| pictures.get(emoji, emoji_sets::generation()))
    }

    /// Names are plain text with the default, and nothing is asked for or held.
    #[test]
    fn names_have_no_pictures_with_the_default() {
        let (requests, mut queue) = request_channel();
        begin_frame(&requests);
        assert!(!has_pictures("\u{1f525}-general"));
        assert!(asked(&mut queue).is_empty());
        assert_eq!(size_held(), (0, 0));
    }

    /// The emoji of a frame go out together and once. A picture stays until the one of the next look is here, and one
    /// that was asked for with an older look is not taken.
    #[test]
    fn a_picture_is_asked_for_once_with_each_look() {
        let (requests, mut queue) = request_channel();
        let _shown = Shown::new("discord-in-names");
        assert!(has_pictures("\u{1f525}-general"));
        assert!(!has_pictures("caf\u{e9}"));
        let emoji = emoji_of("\u{1f525} \u{1f389}").unwrap();
        assert_eq!((emoji[0].0.clone(), emoji[1].0.clone()), (0..4, 5..9));
        let places = [emoji[0].1, emoji[1].1];
        begin_frame(&requests);
        for _ in 0..2 {
            for place in places {
                assert!(picture(place).is_none());
            }
        }
        begin_frame(&requests);
        begin_frame(&requests);
        assert_eq!(asked(&mut queue), [places]);

        let pixels = || image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 4]));
        let look = emoji_sets::generation();
        assert!(arrived(look, vec![(places[0], pixels())]));
        let first = picture(places[0]).unwrap();
        assert_eq!(first.as_bytes(0).unwrap()[..4], [3, 2, 1, 4]);
        assert_eq!(size_held(), (1, 16));

        let _next = Shown::new("apple");
        assert_eq!(picture(places[0]).unwrap().id, first.id);
        begin_frame(&requests);
        assert_eq!(asked(&mut queue), [[places[0]]]);
        assert!(!arrived(look, vec![(places[0], pixels())]));
        assert!(arrived(
            emoji_sets::generation(),
            vec![(places[0], pixels())]
        ));
        assert_ne!(picture(places[0]).unwrap().id, first.id);
    }

    /// A line of letters 10px wide, one glyph each, in the order they are drawn.
    fn line(indices: &[usize]) -> LineLayout {
        let glyphs = indices.iter().enumerate().map(|(at, index)| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(at as f32 * 10.), px(0.)),
            index: *index,
            is_emoji: false,
        });
        LineLayout {
            font_size: px(16.),
            width: px(indices.len() as f32 * 10.),
            ascent: px(15.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: glyphs.collect(),
                rtl: false,
            }],
            len: indices.len(),
        }
    }

    /// An emoji of several glyphs (a flag the font has no picture for) is one hole, at the end of a line and in a text
    /// that runs from right to left too.
    #[test]
    fn a_picture_takes_the_place_of_the_emojis_glyphs() {
        let of = |indices: &[usize], range| {
            let span = span(&line(indices), &range)?;
            Some((f32::from(span.0), f32::from(span.1)))
        };
        assert_eq!(of(&[0, 1, 5, 9], 1..9), Some((10., 30.)));
        assert_eq!(of(&[0, 1, 5], 1..9), Some((10., 30.)));
        assert_eq!(of(&[9, 5, 1, 0], 1..9), Some((10., 30.)));
        assert_eq!(of(&[0, 1], 5..9), None, "cut off with the ellipsis");
    }

    /// 16px in a 20px line: the baseline is on 15, the picture 16.9 wide around the glyph's middle.
    #[test]
    fn a_picture_is_where_the_system_draws_the_emoji() {
        let at = place(
            &line(&[0]),
            point(px(100.), px(50.)),
            px(20.),
            (px(0.), px(22.)),
        );
        let near = |value: Pixels, expected: f32| (f32::from(value) - expected).abs() < 0.01;
        assert!(near(at.size.width, 16.896) && near(at.size.height, 16.896));
        assert!(near(at.center().x, 111.) && near(at.center().y, 65. - 5.632));
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::emoji_sets::tests::Shown;
    use super::*;
    use crate::net::request_channel;
    use gpui::{ParentElement as _, Styled as _, TestAppContext, div};

    /// A window draws a name a few times and asks for its emoji once, with a set in use.
    #[gpui::test]
    fn a_drawn_name_asks_for_its_emoji(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let (requests, mut queue) = request_channel();
        for (style, expected) in [("discord", 0), ("apple", 1)] {
            let _shown = Shown::new(style);
            begin_frame(&requests);
            for _ in 0..3 {
                let name = "\u{1f525}-a-name-too-long-for-its-row-\u{1f389}";
                cx.draw(Point::default(), size(px(400.), px(20.)), |_, _| {
                    let name = crate::emoji_font::name(name);
                    div().text_size(px(16.)).whitespace_nowrap().child(name)
                });
            }
            let mut asked = 0;
            while let Some(request) = queue.try_recv() {
                asked += usize::from(matches!(request, Request::NameEmoji { .. }));
            }
            assert_eq!(asked, expected, "{style}");
        }
    }
}
