//! What the clip editor shows of a clip file: its video as access units a decoder takes, and a decoded picture cut
//! down to the size it is drawn at. Playback decodes a clip's whole length, so the colour conversion works on the
//! few pixels that are kept (nearest samples, BT.601 limited range as `dc_media::Picture::to_rgba`) instead of the
//! full picture.
use crate::mp4::{ClipFile, VIDEO_TIMESCALE};
use dc_media::boxes::{self, First};
use dc_media::{Layout, Picture, PictureData};

/// One video sample as the decoder is fed it.
pub struct Unit<T = Vec<u8>> {
    /// Annex B data or an index entry that can read it on demand.
    pub data: T,
    pub start_ms: u64,
    pub sync: bool,
}

/// The clip's video as access units with their start times, and its length in milliseconds.
pub fn units(file: &ClipFile) -> (Vec<Unit>, u64) {
    let mut out = Vec::with_capacity(file.video.samples.len());
    let mut ticks = 0u64;
    for sample in &file.video.samples {
        out.push(Unit {
            data: annex_b(&file.video.sps, &file.video.pps, sample.sync, &sample.data),
            start_ms: ticks * 1000 / u64::from(VIDEO_TIMESCALE),
            sync: sample.sync,
        });
        ticks += u64::from(sample.duration);
    }
    (out, ticks * 1000 / u64::from(VIDEO_TIMESCALE))
}

/// One sample's length-prefixed NAL units as an Annex B access unit, a keyframe with the SPS and PPS in front. A NAL
/// unit running past the sample's end ends it.
pub fn annex_b(sps: &[u8], pps: &[u8], sync: bool, sample: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(sample.len() + 64);
    if sync {
        for nal in [sps, pps] {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(nal);
        }
    }
    let mut rest = sample;
    while rest.len() >= 4 {
        let length = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let Some(nal) = rest.get(4..4 + length) else {
            break;
        };
        data.extend_from_slice(&[0, 0, 0, 1]);
        data.extend_from_slice(nal);
        rest = &rest[4 + length..];
    }
    data
}

/// The index of the keyframe a picture at `at_ms` is decoded from: the last one starting at or before it.
pub fn keyframe_for<T>(units: &[Unit<T>], at_ms: u64) -> usize {
    let end = units.partition_point(|unit| unit.start_ms <= at_ms);
    units[..end]
        .iter()
        .rposition(|unit| unit.sync)
        .or_else(|| units.iter().position(|unit| unit.sync))
        .unwrap_or(0)
}

/// The index of the last unit starting at or before `at_ms`.
pub fn unit_at<T>(units: &[Unit<T>], at_ms: u64) -> usize {
    units
        .partition_point(|unit| unit.start_ms <= at_ms)
        .saturating_sub(1)
}

/// The size of `picture` scaled down (never up) to fit `max_width` x `max_height`, and its bytes. `None` for a malformed
/// picture.
fn fitted(picture: &Picture, max_width: u32, max_height: u32) -> Option<((u32, u32), PictureData<'_>)> {
    if picture.width == 0 || picture.height == 0 {
        return None;
    }
    let expected = picture.layout.len(picture.width, picture.height)?;
    let data = picture.materialize()?;
    if data.len() != expected {
        return None;
    }
    let scale = (f64::from(max_width) / f64::from(picture.width))
        .min(f64::from(max_height) / f64::from(picture.height))
        .min(1.0);
    let [width, height] =
        [picture.width, picture.height].map(|side| ((f64::from(side) * scale) as u32).max(1));
    Some(((width, height), data))
}

fn scaled_nearest(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
    first: First,
) -> Option<(u32, u32, Vec<u8>)> {
    let (size, data) = fitted(picture, max_width, max_height)?;
    let from = (picture.width, picture.height);
    if picture.layout != Layout::Rgba {
        return Some((size.0, size.1, boxes::nearest(&data, picture.layout, from, size, first)?));
    }
    let [width, height, out_width, out_height] = [from.0, from.1, size.0, size.1].map(|side| side as usize);
    let mut out = vec![0u8; out_width * out_height * 4];
    let source = data.as_chunks::<4>().0;
    for (y, row) in out.chunks_exact_mut(out_width * 4).enumerate() {
        let source = &source[(y * height) / out_height * width..][..width];
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = source[(x * width) / out_width];
            if first == First::Blue {
                pixel.swap(0, 2);
            }
        }
    }
    Some((size.0, size.1, out))
}

/// `(width, height, RGBA)` of `picture` scaled down (never up) to fit `max_width` x `max_height`. `None` for a
/// malformed picture.
pub fn scaled_rgba(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    scaled_nearest(picture, max_width, max_height, First::Red)
}

/// Like [`scaled_rgba`], emitting BGRA directly for the renderer without a second swap pass.
pub fn scaled_bgra(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    scaled_nearest(picture, max_width, max_height, First::Blue)
}

fn scaled_area(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
    first: First,
) -> Option<(u32, u32, Vec<u8>)> {
    if picture.layout == Layout::Rgba {
        return scaled_nearest(picture, max_width, max_height, first);
    }
    let (size, data) = fitted(picture, max_width, max_height)?;
    let from = (picture.width, picture.height);
    Some((size.0, size.1, boxes::area(&data, picture.layout, from, size, first)?))
}

/// Like [`scaled_rgba`], but every output pixel averages the source pixels it covers (area sampling), so a 1080p
/// picture shown at a third of its size keeps thin lines and text instead of dropping to nearest samples. Luma is
/// averaged over its box and each chroma plane over the matching box of the half-size plane; the colour conversion is
/// the same BT.601 limited range. RGBA sources fall back to [`scaled_rgba`].
pub fn scaled_rgba_area(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    scaled_area(picture, max_width, max_height, First::Red)
}

/// Like [`scaled_rgba_area`], emitting BGRA directly for the renderer without a second swap pass.
pub fn scaled_bgra_area(
    picture: &Picture,
    max_width: u32,
    max_height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    scaled_area(picture, max_width, max_height, First::Blue)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(layout: Layout, width: u32, height: u32, y: u8, cb: u8, cr: u8) -> Picture {
        let luma = (width * height) as usize;
        let chroma = (width.div_ceil(2) * height.div_ceil(2)) as usize;
        let mut data = vec![y; luma];
        match layout {
            Layout::Nv12 => data.extend((0..chroma).flat_map(|_| [cb, cr])),
            _ => {
                data.extend(vec![cb; chroma]);
                data.extend(vec![cr; chroma]);
            }
        }
        Picture::from_bytes(width, height, layout, data)
    }

    #[test]
    fn grey_stays_grey_and_black_and_white_are_the_limits() {
        // Limited range: luma 16 is black, 235 is white, chroma 128 is none.
        let black = scaled_rgba(&flat(Layout::I420, 8, 4, 16, 128, 128), 8, 4).unwrap();
        assert_eq!(&black.2[..4], &[0, 0, 0, 255]);
        let white = scaled_rgba(&flat(Layout::Nv12, 8, 4, 235, 128, 128), 8, 4).unwrap();
        assert_eq!(&white.2[..4], &[255, 255, 255, 255]);
    }

    #[test]
    fn it_agrees_with_the_full_conversion_within_rounding() {
        // A saturated red-ish picture: the fast path is within a few levels of `Picture::to_rgba`.
        let picture = flat(Layout::I420, 16, 8, 81, 90, 240);
        let full = picture.to_rgba().unwrap();
        let fast = scaled_rgba(&picture, 16, 8).unwrap().2;
        for (a, b) in full.chunks(4).zip(fast.chunks(4)) {
            for channel in 0..3 {
                assert!(a[channel].abs_diff(b[channel]) <= 3, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_big_picture_is_scaled_down_to_fit_and_a_small_one_is_kept() {
        let big = scaled_rgba(&flat(Layout::I420, 1920, 1080, 100, 128, 128), 960, 960).unwrap();
        assert_eq!((big.0, big.1), (960, 540));
        assert_eq!(big.2.len(), 960 * 540 * 4);
        let small = scaled_rgba(&flat(Layout::I420, 64, 36, 100, 128, 128), 960, 540).unwrap();
        assert_eq!((small.0, small.1), (64, 36));
    }

    #[test]
    fn area_sampling_averages_the_pixels_it_covers() {
        // Alternating black and white rows of luma: area sampling gives the mean, nearest sampling gives an extreme.
        let (width, height) = (8u32, 8u32);
        let mut raw = flat(Layout::I420, width, height, 16, 128, 128)
            .cpu_bytes()
            .unwrap()
            .to_vec();
        for row in 0..height as usize {
            let value = if row % 2 == 0 { 16 } else { 235 };
            for column in 0..width as usize {
                raw[row * width as usize + column] = value;
            }
        }
        let picture = Picture::from_bytes(width, height, Layout::I420, raw);
        let area = scaled_rgba_area(&picture, 4, 4).unwrap();
        assert_eq!((area.0, area.1), (4, 4));
        let mid = i32::from(area.2[0]);
        assert!((mid - 128).abs() <= 3, "{mid}");
        let nearest = scaled_rgba(&picture, 4, 4).unwrap();
        assert!(i32::from(nearest.2[0]) < 20 || i32::from(nearest.2[0]) > 230);
        // A flat picture stays flat and agrees with the nearest path; a bigger limit keeps the size.
        let flat_grey = flat(Layout::Nv12, 64, 36, 126, 128, 128);
        let a = scaled_rgba_area(&flat_grey, 64, 36).unwrap();
        let b = scaled_rgba(&flat_grey, 64, 36).unwrap();
        assert_eq!(a, b);
        assert!(
            scaled_rgba_area(&flat(Layout::I420, 1920, 1080, 100, 128, 128), 960, 540).is_some()
        );
    }

    #[test]
    fn a_malformed_picture_gives_nothing() {
        let mut raw = flat(Layout::I420, 8, 4, 16, 128, 128)
            .cpu_bytes()
            .unwrap()
            .to_vec();
        raw.pop();
        let picture = Picture::from_bytes(8, 4, Layout::I420, raw);
        assert!(scaled_rgba(&picture, 8, 4).is_none());
    }

    #[test]
    fn keyframes_and_positions_are_found_by_time() {
        let unit = |start_ms, sync| Unit {
            data: Vec::<u8>::new(),
            start_ms,
            sync,
        };
        let all = vec![
            unit(0, true),
            unit(100, false),
            unit(200, true),
            unit(300, false),
        ];
        assert_eq!(keyframe_for(&all, 0), 0);
        assert_eq!(keyframe_for(&all, 199), 0);
        assert_eq!(keyframe_for(&all, 250), 2);
        assert_eq!(unit_at(&all, 250), 2);
        assert_eq!(unit_at(&all, 99), 0);
        assert_eq!(unit_at(&all, 10_000), 3);
    }

    #[test]
    fn bgra_variants_swap_red_and_blue_channels_identically() {
        for layout in [Layout::I420, Layout::Nv12] {
            let picture = flat(layout, 16, 8, 81, 90, 240);
            let (w1, h1, rgba) = scaled_rgba(&picture, 8, 4).unwrap();
            let (w2, h2, bgra) = scaled_bgra(&picture, 8, 4).unwrap();
            assert_eq!((w1, h1), (w2, h2));
            for (r, b) in rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(bgra.as_chunks::<4>().0.iter())
            {
                assert_eq!([r[2], r[1], r[0], r[3]], *b);
            }
            let (wa, ha, rgba_area) = scaled_rgba_area(&picture, 8, 4).unwrap();
            let (wb, hb, bgra_area) = scaled_bgra_area(&picture, 8, 4).unwrap();
            assert_eq!((wa, ha), (wb, hb));
            for (r, b) in rgba_area
                .as_chunks::<4>()
                .0
                .iter()
                .zip(bgra_area.as_chunks::<4>().0.iter())
            {
                assert_eq!([r[2], r[1], r[0], r[3]], *b);
            }
        }
        let rgba_pic = Picture::from_bytes(2, 2, Layout::Rgba, [10, 20, 30, 200].repeat(4));
        let bgra = scaled_bgra(&rgba_pic, 2, 2).unwrap().2;
        assert_eq!(&bgra[..4], &[30, 20, 10, 200]);
    }
}
