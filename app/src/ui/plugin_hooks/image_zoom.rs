//! ImageZoom (Vencord `src/plugins/imageZoom`, GPL-3.0-or-later): in the picture viewer, holding the left button on a
//! picture shows a lens (`vc-imgzoom-lens`: `size` px, round or `square`, a 2px grey border with a grey inner glow)
//! that magnifies the picture `zoom` times under the pointer; the press no longer zooms the viewer. While held, the
//! wheel changes the zoom (`zoomSpeed` per notch, 1 at least) and Shift with the wheel the lens size (50 px at least),
//! `invertScroll` turning the direction; with `saveZoomValues` both are kept.
//!
//! `nearestNeighbour` shows the picture's own pixels instead of smoothing them.
//!
//! The lens is a bitmap cut out of the picture here: an element's rounded corners do not clip its children.
//!
//! The picture's menu ends with the plugin's group: the "Square Lens" and "Nearest Neighbour" boxes and the "Zoom",
//! "Lens Size" and "Zoom Speed" sliders, each its setting.
//!
//! GAP: an animated picture's lens (it shows the still frame). Not part of the pinned client.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row};
use super::super::menu_slider::{MenuSliderConfig, ThemePalette, percent_format};
use crate::plugins::State;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, ParentElement, Pixels, Point, RenderImage,
    Styled, Window, div, px,
};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

const ID: &str = "ImageZoom";

/// The settings the lens reads.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lens {
    zoom: f32,
    size: f32,
    speed: f32,
    invert: bool,
    save: bool,
    square: bool,
    nearest: bool,
}

fn lens_settings(state: &State) -> Option<Lens> {
    if !state.is_on(ID) {
        return None;
    }
    let key = |name: &str| state.value(ID, name);
    let number = |value: Value, fallback: f64| value.as_f64().unwrap_or(fallback) as f32;
    let flag = |key: &str| state.value(ID, key) == Value::Bool(true);
    Some(Lens {
        zoom: number(key("zoom"), 2.),
        size: number(key("size"), 100.),
        speed: number(key("zoomSpeed"), 0.5),
        invert: flag("invertScroll"),
        save: flag("saveZoomValues"),
        square: flag("square"),
        nearest: flag("nearestNeighbour"),
    })
}

fn current() -> Option<Lens> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(lens_settings)
}

/// The held lens: where the pointer is, and the zoom and size it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    at: Point<Pixels>,
    zoom: f32,
    size: f32,
}

thread_local! {
    static HELD: Cell<Option<Held>> = const { Cell::new(None) };
    /// The picture's place on screen, drawn last frame.
    static PICTURE: RefCell<Option<Bounds<Pixels>>> = const { RefCell::new(None) };
    /// The held picture's id and its pixels, once they are decoded.
    static SOURCE: RefCell<Option<(u64, Option<Arc<RenderImage>>)>> = const { RefCell::new(None) };
    /// The bitmap last drawn in the lens and what it shows.
    static DRAWN: RefCell<Option<(Cut, Arc<RenderImage>)>> = const { RefCell::new(None) };
}

/// The part of a picture a lens shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cut {
    /// The picture's id.
    picture: u64,
    /// The side of the bitmap, in device pixels.
    side: u32,
    /// The picture's pixel at the top left corner of the bitmap, and how many of them one device pixel covers.
    origin: (f32, f32),
    step: (f32, f32),
    square: bool,
    nearest: bool,
}

/// The cut of a picture of `pixels` shown at `picture` for a bitmap whose top left corner is at `corner` and whose device
/// pixels are `1 / scale` wide, `zoom` times magnified around the pointer `at`.
fn cut_origin_and_step(
    at: (f32, f32),
    picture: ((f32, f32), (f32, f32)),
    pixels: (u32, u32),
    corner: (f32, f32),
    scale: f32,
    zoom: f32,
) -> ((f32, f32), (f32, f32)) {
    let (origin, size) = picture;
    let per = (
        pixels.0 as f32 / size.0.max(1.),
        pixels.1 as f32 / size.1.max(1.),
    );
    (
        (
            (at.0 - origin.0 + (corner.0 - at.0) / zoom) * per.0,
            (at.1 - origin.1 + (corner.1 - at.1) / zoom) * per.1,
        ),
        (per.0 / (zoom * scale), per.1 / (zoom * scale)),
    )
}

/// The lens's bitmap out of the premultiplied four-channel `source`: transparent past the picture's edges and, unless
/// the lens is square, outside the circle that fills it.
fn cut_out(source: &[u8], (width, height): (u32, u32), cut: Cut) -> image::RgbaImage {
    let mut out = image::RgbaImage::new(cut.side.max(1), cut.side.max(1));
    if width == 0 || height == 0 || source.len() < width as usize * height as usize * 4 {
        return out;
    }
    let texel = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
            return [0.; 4];
        }
        let at = (y as usize * width as usize + x as usize) * 4;
        [0, 1, 2, 3].map(|channel| f32::from(source[at + channel]))
    };
    let sample = |x: f32, y: f32| -> [f32; 4] {
        if cut.nearest {
            return texel(x.floor() as i64, y.floor() as i64);
        }
        let (left, top) = ((x - 0.5).floor(), (y - 0.5).floor());
        let (fx, fy) = (x - 0.5 - left, y - 0.5 - top);
        let (left, top) = (left as i64, top as i64);
        let corners = [
            (texel(left, top), (1. - fx) * (1. - fy)),
            (texel(left + 1, top), fx * (1. - fy)),
            (texel(left, top + 1), (1. - fx) * fy),
            (texel(left + 1, top + 1), fx * fy),
        ];
        [0, 1, 2, 3].map(|channel| {
            corners
                .iter()
                .map(|(texel, weight)| texel[channel] * weight)
                .sum()
        })
    };
    // A picture larger than the lens shows it gives each device pixel several of its own.
    let taps = if cut.nearest {
        1
    } else {
        (cut.step.0.max(cut.step.1).ceil() as u32).clamp(1, 4)
    };
    let radius = cut.side as f32 / 2.;
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let coverage = if cut.square {
            1.
        } else {
            let (dx, dy) = (x as f32 + 0.5 - radius, y as f32 + 0.5 - radius);
            (radius - dx.hypot(dy) + 0.5).clamp(0., 1.)
        };
        if coverage <= 0. {
            continue;
        }
        let mut sum = [0.; 4];
        for tap_y in 0..taps {
            for tap_x in 0..taps {
                let inside = |tap: u32| (tap as f32 + 0.5) / taps as f32;
                let found = sample(
                    cut.origin.0 + (x as f32 + inside(tap_x)) * cut.step.0,
                    cut.origin.1 + (y as f32 + inside(tap_y)) * cut.step.1,
                );
                for (sum, value) in sum.iter_mut().zip(found) {
                    *sum += value;
                }
            }
        }
        let weight = coverage / (taps * taps) as f32;
        pixel.0 = sum.map(|value| (value * weight).round().clamp(0., 255.) as u8);
    }
    out
}

/// The bitmap of `cut`, the last one again where nothing moved.
fn lens_bitmap(
    source: &RenderImage,
    cut: Cut,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let last = DRAWN.with(|cell| cell.borrow_mut().take());
    if let Some((shown, image)) = &last
        && *shown == cut
    {
        let image = image.clone();
        DRAWN.with(|cell| *cell.borrow_mut() = last);
        return Some(image);
    }
    let size = source.size(0);
    let bitmap = cut_out(
        source.as_bytes(0)?,
        (size.width.0.max(0) as u32, size.height.0.max(0) as u32),
        cut,
    );
    let frames = vec![image::Frame::new(bitmap)];
    let image = match last {
        Some((shown, image)) if shown.side == cut.side => {
            let next = Arc::new(image.succeed(frames));
            cx.replace_image(&next, Some(window));
            next
        }
        last => {
            if let Some((_, image)) = last {
                cx.drop_image(image, Some(window));
            }
            Arc::new(RenderImage::new(frames).transient())
        }
    };
    DRAWN.with(|cell| *cell.borrow_mut() = Some((cut, image.clone())));
    Some(image)
}

/// `onWheel`: the zoom after a wheel step (`deltaY / 100 * speed`, never under 1).
fn zoomed(zoom: f32, delta_y: f32, lens: Lens) -> f32 {
    let sign = if lens.invert { -1. } else { 1. };
    (zoom + delta_y / 100. * sign * lens.speed).max(1.)
}

/// The size after a Shift wheel step (`deltaY * speed`, never under 50).
fn sized(size: f32, delta_y: f32, lens: Lens) -> f32 {
    let sign = if lens.invert { -1. } else { 1. };
    (size + delta_y * sign * lens.speed).max(50.)
}

/// A row of the plugin's group in the picture menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum LensRow {
    Square,
    Nearest,
    Zoom,
    Size,
    Speed,
}

impl LensRow {
    pub(in crate::ui) fn slider(self) -> bool {
        !matches!(self, LensRow::Square | LensRow::Nearest)
    }

    /// The slider's ends and its steps to the setting's 1: zoom and speed are kept in tenths.
    fn range(self) -> (u32, u32, u32) {
        match self {
            LensRow::Zoom => (10, 500, 10),
            LensRow::Speed => (1, 50, 10),
            _ => (50, 1000, 1),
        }
    }
}

/// `imageContextMenuPatch`: the group after the others, nothing while the plugin is off.
pub(in crate::ui) fn menu_rows() -> Vec<Entry> {
    let Some(lens) = current() else {
        return Vec::new();
    };
    let row = |row, label: &str| Row::new(Act::PluginImageZoom(row), label);
    vec![
        Entry::Separator,
        Entry::Row(row(LensRow::Square, dc_intl::tr("Square Lens")).check(lens.square)),
        Entry::Row(row(LensRow::Nearest, dc_intl::tr("Nearest Neighbour")).check(lens.nearest)),
        Entry::Row(row(LensRow::Zoom, dc_intl::tr("Zoom"))),
        Entry::Row(row(LensRow::Size, dc_intl::tr("Lens Size"))),
        Entry::Row(row(LensRow::Speed, dc_intl::tr("Zoom Speed"))),
    ]
}

/// A box of the group was pressed.
pub(in crate::ui) fn toggle(row: LensRow) {
    let Some(lens) = current() else {
        return;
    };
    let (key, on) = match row {
        LensRow::Square => ("square", lens.square),
        LensRow::Nearest => ("nearestNeighbour", lens.nearest),
        _ => return,
    };
    crate::plugins::update(|state| {
        state.set_value(ID, key, &json!(!on));
    });
}

/// A slider of the group was moved to `step`.
fn slide(row: LensRow, step: u32) {
    let key = match row {
        LensRow::Zoom => "zoom",
        LensRow::Size => "size",
        LensRow::Speed => "zoomSpeed",
        _ => return,
    };
    let value = f64::from(step) / f64::from(row.range().2);
    crate::plugins::update(|state| {
        state.set_value(ID, key, &json!(value));
    });
}

impl Root {
    pub(in crate::ui) fn image_zoom_slider(
        &self,
        row: LensRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(lens) = current() else {
            return div().into_any_element();
        };
        let (label, value) = match row {
            LensRow::Zoom => (dc_intl::tr("Zoom"), lens.zoom),
            LensRow::Speed => (dc_intl::tr("Zoom Speed"), lens.speed),
            _ => (dc_intl::tr("Lens Size"), lens.size),
        };
        let (min, max, scale) = row.range();
        self.menu_slider_row(
            MenuSliderConfig {
                id: format!("image-zoom-{row:?}").into(),
                label: label.to_owned(),
                min,
                max,
                value: ((value * scale as f32).round() as u32).clamp(min, max),
                palette: ThemePalette::Default,
                // Lens Size has no `renderValue`: the control's own, a percentage.
                format: if row == LensRow::Size {
                    percent_format()
                } else {
                    std::rc::Rc::new(|step| format!("{:.3}x", f64::from(step) / 10.))
                },
                on_change: std::rc::Rc::new(move |_, step, cx| {
                    slide(row, step);
                    cx.notify();
                }),
            },
            cx,
        )
    }

    /// Clears any active lens or measured picture bounds when closing or stepping the viewer.
    pub(in crate::ui) fn image_zoom_clear(&self) {
        HELD.with(|held| held.set(None));
        PICTURE.with(|cell| *cell.borrow_mut() = None);
        SOURCE.with(|cell| *cell.borrow_mut() = None);
    }

    /// The left press on a picture: true when the lens took it (the viewer does not drag or zoom).
    pub(in crate::ui) fn image_zoom_press(
        &mut self,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(lens) = current() else {
            return false;
        };
        HELD.with(|held| {
            held.set(Some(Held {
                at,
                zoom: lens.zoom,
                size: lens.size,
            }))
        });
        cx.notify();
        true
    }

    /// The pointer moved: true while the lens is held; releases if the left button was let go outside the viewer.
    pub(in crate::ui) fn image_zoom_move(
        &mut self,
        at: Point<Pixels>,
        pressed_left: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut held) = HELD.with(Cell::get) else {
            return false;
        };
        if !pressed_left {
            return self.image_zoom_release(cx);
        }
        held.at = at;
        HELD.with(|cell| cell.set(Some(held)));
        cx.notify();
        true
    }

    /// The left button rose: true when it ends the lens (the viewer does not toggle its zoom).
    pub(in crate::ui) fn image_zoom_release(&mut self, cx: &mut Context<Self>) -> bool {
        if HELD.with(|held| held.take()).is_none() {
            return false;
        }
        SOURCE.with(|cell| *cell.borrow_mut() = None);
        if let Some((_, image)) = DRAWN.with(|cell| cell.borrow_mut().take()) {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
        cx.notify();
        true
    }

    /// A wheel step while the lens is held: zoom, or with Shift the lens size.
    pub(in crate::ui) fn image_zoom_scroll(
        &mut self,
        delta_y: f32,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(lens), Some(mut held)) = (current(), HELD.with(Cell::get)) else {
            return false;
        };
        if shift {
            held.size = sized(held.size, delta_y, lens);
        } else {
            held.zoom = zoomed(held.zoom, delta_y, lens);
        }
        HELD.with(|cell| cell.set(Some(held)));
        if lens.save {
            crate::plugins::update(|state| {
                state.set_value(
                    ID,
                    if shift { "size" } else { "zoom" },
                    &json!(if shift { held.size } else { held.zoom }),
                );
            });
        }
        cx.notify();
        true
    }

    /// Probe attached to `lightbox-picture` to record its on-screen bounds each frame when `ImageZoom` is on.
    pub(in crate::ui) fn image_zoom_probe(&self) -> Option<AnyElement> {
        current()?;
        Some(
            gpui::canvas(
                |bounds, _, _| PICTURE.with(|cell| *cell.borrow_mut() = Some(bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    /// The pixels of the held picture. The first call for a picture decodes it in the background.
    fn image_zoom_source(
        &self,
        picture: &Arc<gpui::Image>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let id = picture.id();
        if let Some((_, source)) = SOURCE
            .with(|cell| cell.borrow().clone())
            .filter(|(known, _)| *known == id)
        {
            return source;
        }
        SOURCE.with(|cell| *cell.borrow_mut() = Some((id, None)));
        let (picture, renderer) = (picture.clone(), cx.svg_renderer());
        let decoded = cx
            .background_executor()
            .spawn(async move { picture.to_image_data(renderer) });
        cx.spawn(async move |this, cx| {
            let Ok(decoded) = decoded.await else {
                return;
            };
            let _ = this.update(cx, |_, cx| {
                SOURCE.with(|cell| {
                    if let Some((known, source)) = cell.borrow_mut().as_mut()
                        && *known == id
                    {
                        *source = Some(decoded);
                    }
                });
                cx.notify();
            });
        })
        .detach();
        None
    }

    /// Floating magnifying lens painted above the lightbox stage and controls while left-held on a picture.
    pub(in crate::ui) fn image_zoom_overlay(
        &self,
        picture: Arc<gpui::Image>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let lens = current()?;
        let (Some(held), Some(bounds)) =
            (HELD.with(Cell::get), PICTURE.with(|cell| *cell.borrow()))
        else {
            return None;
        };
        let source = self.image_zoom_source(&picture, cx);
        let id = picture.id();
        let half = px(held.size / 2.);
        let shape = move |this: gpui::Div| this.when(!lens.square, |this| this.rounded_full());
        Some(
            shape(div())
                .absolute()
                .left(held.at.x - half)
                .top(held.at.y - half)
                .size(px(held.size))
                .bg(gpui::rgba(0x000000eb))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0.5, 1.),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                // One pixel under the border on every side, so nothing shows between the two.
                .child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |area, (), window, cx| {
                            let Some(source) = source else {
                                return;
                            };
                            let scale = window.scale_factor();
                            let snap = |value: Pixels| (f32::from(value) * scale).round();
                            let corner = (snap(area.origin.x) / scale, snap(area.origin.y) / scale);
                            let side = snap(area.size.width).max(1.);
                            let pixels = source.size(0);
                            let (origin, step) = cut_origin_and_step(
                                (f32::from(held.at.x), f32::from(held.at.y)),
                                (
                                    (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                                    (f32::from(bounds.size.width), f32::from(bounds.size.height)),
                                ),
                                (pixels.width.0.max(0) as u32, pixels.height.0.max(0) as u32),
                                corner,
                                scale,
                                held.zoom,
                            );
                            let cut = Cut {
                                picture: id,
                                side: side as u32,
                                origin,
                                step,
                                square: lens.square,
                                nearest: lens.nearest,
                            };
                            let Some(bitmap) = lens_bitmap(&source, cut, window, cx) else {
                                return;
                            };
                            let area = Bounds::new(
                                gpui::point(px(corner.0), px(corner.1)),
                                gpui::size(px(side / scale), px(side / scale)),
                            );
                            let _ = window.paint_image(
                                area,
                                area,
                                gpui::Corners::default(),
                                bitmap,
                                0,
                                false,
                            );
                        },
                    )
                    .absolute()
                    .inset(px(1.)),
                )
                .child(
                    shape(div())
                        .absolute()
                        .inset_0()
                        .border_2()
                        .border_color(gpui::rgb(0x808080)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_follows_the_original() {
        let mut state = State::default();
        assert_eq!(lens_settings(&state), None);
        state.set_enabled(ID, true);
        let lens = lens_settings(&state).unwrap();
        assert_eq!((lens.zoom, lens.size, lens.speed), (2., 100., 0.5));
        assert!(lens.invert && lens.save && !lens.square);
        // Inverted: scrolling down (positive delta) zooms out, never below 1.
        assert!((zoomed(2., 100., lens) - 1.5).abs() < 1e-6);
        assert!((zoomed(1.2, 100., lens) - 1.).abs() < 1e-6);
        assert!((sized(100., -100., lens) - 150.).abs() < 1e-6);
        assert!((sized(60., 100., lens) - 50.).abs() < 1e-6);
    }

    /// The picture menu holds the plugin's boxes and sliders, and each writes its setting.
    #[cfg(feature = "capture")]
    #[test]
    fn the_picture_menu_changes_the_lens() {
        crate::plugins::update_on_this_thread(|state| state.master = true);
        assert!(menu_rows().is_empty());
        crate::plugins::update_on_this_thread(|state| {
            state.set_enabled(ID, true);
        });
        let rows: Vec<(String, Option<bool>, bool)> = menu_rows()
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Row(row) => Some((row.label.clone(), row.check, row.height() == 58.)),
                _ => None,
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("Square Lens".to_owned(), Some(false), false),
                ("Nearest Neighbour".to_owned(), Some(false), false),
                ("Zoom".to_owned(), None, true),
                ("Lens Size".to_owned(), None, true),
                ("Zoom Speed".to_owned(), None, true),
            ]
        );
        toggle(LensRow::Square);
        toggle(LensRow::Nearest);
        slide(LensRow::Zoom, 73);
        slide(LensRow::Size, 300);
        slide(LensRow::Speed, 15);
        let lens = current().unwrap();
        assert!(lens.square && lens.nearest);
        assert_eq!((lens.zoom, lens.size, lens.speed), (7.3, 300., 1.5));
    }

    fn cut(side: u32) -> Cut {
        Cut {
            picture: 1,
            side,
            origin: (0., 0.),
            step: (1., 1.),
            square: false,
            nearest: false,
        }
    }

    #[test]
    fn the_lens_keeps_the_pixel_under_the_pointer_in_its_place() {
        for (at, zoom, scale) in [
            ((340., 220.), 2.5, 1.),
            ((100., 50.), 1., 1.5),
            ((500., 450.), 4., 2.),
        ] {
            let corner = (at.0 - 49., at.1 - 49.);
            let (origin, step) = cut_origin_and_step(
                at,
                ((100., 50.), (400., 400.)),
                (800, 800),
                corner,
                scale,
                zoom,
            );
            // The pointer is 49 layout pixels into the bitmap.
            let under = (
                origin.0 + 49. * scale * step.0,
                origin.1 + 49. * scale * step.1,
            );
            assert!((under.0 - (at.0 - 100.) * 2.).abs() < 1e-3);
            assert!((under.1 - (at.1 - 50.) * 2.).abs() < 1e-3);
            assert!((step.0 * zoom * scale - 2.).abs() < 1e-5);
        }
    }

    #[test]
    fn a_round_lens_has_no_picture_in_its_corners() {
        let white = vec![255u8; 100 * 100 * 4];
        let round = cut_out(&white, (100, 100), cut(100));
        for corner in [(0, 0), (99, 0), (0, 99), (99, 99), (13, 13)] {
            assert_eq!(round.get_pixel(corner.0, corner.1).0[3], 0, "{corner:?}");
        }
        for inside in [(50, 50), (50, 1), (1, 50), (98, 50), (16, 16)] {
            assert_eq!(
                round.get_pixel(inside.0, inside.1).0,
                [255; 4],
                "{inside:?}"
            );
        }
        let square = cut_out(
            &white,
            (100, 100),
            Cut {
                square: true,
                nearest: true,
                ..cut(100)
            },
        );
        assert!(square.pixels().all(|pixel| pixel.0 == [255; 4]));
    }

    #[test]
    fn a_lens_over_the_edge_is_clear_past_the_picture() {
        let white = vec![255u8; 100 * 100 * 4];
        let edge = cut_out(
            &white,
            (100, 100),
            Cut {
                origin: (-50., 0.),
                ..cut(100)
            },
        );
        assert_eq!(edge.get_pixel(20, 50).0, [0; 4]);
        assert_eq!(edge.get_pixel(80, 50).0, [255; 4]);
        // The part on the picture keeps the circle's edge.
        assert_eq!(edge.get_pixel(99, 1).0, [0; 4]);
        assert_eq!(edge.get_pixel(52, 3).0, [255; 4]);
    }

    #[test]
    fn nearest_neighbour_keeps_the_pixels_hard() {
        let source = [0, 0, 0, 255, 255, 255, 255, 255];
        let zoomed = Cut {
            origin: (0., 0.),
            step: (0.25, 0.125),
            square: true,
            ..cut(8)
        };
        let hard = cut_out(
            &source,
            (2, 1),
            Cut {
                nearest: true,
                ..zoomed
            },
        );
        assert!(
            hard.rows()
                .next()
                .unwrap()
                .map(|p| p.0[0])
                .eq([0, 0, 0, 0, 255, 255, 255, 255])
        );
        let smooth = cut_out(&source, (2, 1), zoomed);
        assert!((1..255).contains(&smooth.get_pixel(4, 4).0[0]));
    }
}
