//! A round picture with a piece cut out of it, for what lies in front of it: the second face of a group's two, the
//! status dot. The official client masks the picture (`svg-mask-*`), so whatever is behind the row shows in the gap. A
//! disc in the row's colour looks the same only on a flat, opaque row, not under a colour theme or on a dimmed row.
use super::typing_avatar::Rect;
use dc_media::scale::Filter;
use gpui::{Corners, Image, IntoElement, RenderImage, canvas, prelude::*, px};
use image::{Rgba, RgbaImage};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// Pictures kept however long ago they were drawn, and how long the others are.
const KEEP: usize = 48;
const IDLE_AFTER: Duration = Duration::from_secs(30);

/// The picture, its side in device pixels and the holes in 64ths of one.
type Key = (u64, u32, Vec<[i32; 5]>);

struct Cut {
    /// `None` for a picture that does not decode.
    image: Option<Arc<RenderImage>>,
    drawn: Instant,
}

thread_local! {
    static CUTS: RefCell<HashMap<Key, Cut>> = RefCell::new(HashMap::new());
}

/// Coverage of the rounded box `hole` at a point.
fn covers(hole: &Rect, x: f32, y: f32) -> f32 {
    let radius = hole.radius.min(hole.w / 2.).min(hole.h / 2.);
    let dx = (x - hole.x - hole.w / 2.).abs() - (hole.w / 2. - radius);
    let dy = (y - hole.y - hole.h / 2.).abs() - (hole.h / 2. - radius);
    let distance = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius;
    (0.5 - distance).clamp(0., 1.)
}

/// `source` as a disc of `side` pixels without the `holes`, all in device pixels.
fn cut(source: &RgbaImage, side: u32, holes: &[Rect]) -> RgbaImage {
    let (w, h) = source.dimensions();
    let square = w.min(h).max(1);
    let cropped =
        image::imageops::crop_imm(source, (w - square.min(w)) / 2, (h - square.min(h)) / 2, square, square)
            .to_image();
    let mut disc = crate::pictures::resize(&cropped, side, side, Filter::Triangle);
    let whole = side as f32;
    let round = Rect { x: 0., y: 0., w: whole, h: whole, radius: whole / 2. };
    for (x, y, pixel) in disc.enumerate_pixels_mut() {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let kept = holes
            .iter()
            .fold(covers(&round, x, y), |kept, hole| kept * (1. - covers(hole, x, y)));
        let Rgba([.., alpha]) = pixel;
        *alpha = (f32::from(*alpha) * kept).round() as u8;
    }
    disc
}

/// The cut picture, and the ones that have not been drawn for a while.
fn cached(source: &Image, side: u32, holes: &[Rect]) -> (Option<Arc<RenderImage>>, Vec<Arc<RenderImage>>) {
    let key: Key = (
        source.id(),
        side,
        holes
            .iter()
            .map(|hole| {
                [hole.x, hole.y, hole.w, hole.h, hole.radius].map(|value| (value * 64.).round() as i32)
            })
            .collect(),
    );
    let now = Instant::now();
    CUTS.with(|cuts| {
        let mut cuts = cuts.borrow_mut();
        if let Some(known) = cuts.get_mut(&key) {
            known.drawn = now;
            return (known.image.clone(), Vec::new());
        }
        let mut retired = Vec::new();
        if cuts.len() >= KEEP {
            cuts.retain(|_, old| {
                let keep = now.duration_since(old.drawn) < IDLE_AFTER;
                if !keep {
                    retired.extend(old.image.take());
                }
                keep
            });
        }
        let image = crate::pictures::load(source.bytes()).map(|decoded| {
            let mut buffer = cut(&decoded.into_rgba8(), side, holes);
            for pixel in buffer.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
        });
        cuts.insert(key, Cut { image: image.clone(), drawn: now });
        (image, retired)
    })
}

/// `image` as a disc of `size` px without the `holes`, which are in the disc's own coordinates.
pub(super) fn round_cut(image: Arc<Image>, size: f32, holes: Vec<Rect>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                return;
            }
            let scale = window.scale_factor();
            let holes: Vec<Rect> = holes
                .iter()
                .map(|hole| Rect {
                    x: hole.x * scale,
                    y: hole.y * scale,
                    w: hole.w * scale,
                    h: hole.h * scale,
                    radius: hole.radius * scale,
                })
                .collect();
            let (picture, retired) = cached(&image, (size * scale).round().max(1.) as u32, &holes);
            for old in retired {
                cx.drop_image(old, Some(window));
            }
            if let Some(picture) = picture {
                crate::latency::image_painted_here(image.id());
                let _ = window.paint_image(bounds, bounds, Corners::all(px(0.)), picture, 0, false);
            }
        },
    )
    .size(px(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hole_is_empty_and_the_rest_of_the_disc_keeps_its_picture() {
        let source = RgbaImage::from_pixel(64, 48, Rgba([10, 200, 30, 255]));
        let hole = Rect { x: 19., y: 19., w: 16., h: 16., radius: 8. };
        let disc = cut(&source, 32, &[hole]);
        // Inside the hole, just outside of it, and past the disc's own edge.
        assert_eq!(disc.get_pixel(26, 26)[3], 0);
        assert_eq!(*disc.get_pixel(16, 16), Rgba([10, 200, 30, 255]));
        assert_eq!(disc.get_pixel(0, 0)[3], 0);
        // Its rim is smooth.
        assert!((1..255).contains(&disc.get_pixel(19, 24)[3]) || disc.get_pixel(18, 27)[3] == 255);
        assert_eq!(cut(&source, 32, &[]).get_pixel(26, 26)[3], 255);
    }

    #[test]
    fn a_picture_is_cut_once_for_each_size_and_hole() {
        let mut png = Vec::new();
        RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let source = Image::from_bytes(gpui::ImageFormat::Png, png);
        let hole = Rect { x: 4., y: 4., w: 8., h: 8., radius: 4. };
        let first = cached(&source, 20, &[hole]).0.unwrap();
        assert!(Arc::ptr_eq(&first, &cached(&source, 20, &[hole]).0.unwrap()));
        assert!(!Arc::ptr_eq(&first, &cached(&source, 20, &[]).0.unwrap()));
        let broken = Image::from_bytes(gpui::ImageFormat::Png, vec![0; 4]);
        assert!(cached(&broken, 20, &[]).0.is_none());
    }
}
