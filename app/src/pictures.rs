//! Reads picture files, lossy WebP ones with the decoder of `dc_media::webp`, and scales pictures with
//! `dc_media::scale`. Both give the same pixels as the `image` crate in less than half the time. Everything else is left
//! to that crate.

use dc_media::{
    scale::{self, Filter},
    webp::{Animation, Next},
};
use image::{
    AnimationDecoder as _, Delay, DynamicImage, Frame, Frames, RgbaImage, codecs::webp::WebPDecoder,
    imageops::{self, FilterType},
};
use std::io::Cursor;

/// The pixels of a WebP file, or `None` when the `image` crate has to read it.
fn still_webp(bytes: &[u8]) -> Option<RgbaImage> {
    // Without SSE2 it is not faster.
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let picture = dc_media::webp::decode(bytes)?;
    RgbaImage::from_raw(picture.width, picture.height, picture.rgba)
}

/// Lets the pictures that gpui decodes itself, and those it scales while the window is painted, go the same way.
pub(crate) fn init() {
    gpui::set_still_webp_decoder(still_webp);
    gpui::set_picture_scaler(|bytes, from, to| scale::resize(bytes, from, to, Filter::CatmullRom));
}

/// The picture in a file of any format the app reads, not turned by what its EXIF data says.
pub(crate) fn load(bytes: &[u8]) -> Option<DynamicImage> {
    match still_webp(bytes) {
        Some(picture) => Some(picture.into()),
        None => image::load_from_memory(bytes).ok(),
    }
}

/// The frames of an animated WebP file on a clear background, or `None` for a file that is not one.
pub(crate) fn webp_frames<'a>(file: impl AsRef<[u8]> + Clone + 'a) -> Option<Frames<'a>> {
    frames(file, true)
}

/// The same, but frames stay under the next ones even where the file wants them cleared.
pub(crate) fn webp_frames_uncleared<'a>(file: impl AsRef<[u8]> + Clone + 'a) -> Option<Frames<'a>> {
    frames(file, false)
}

fn frames<'a>(file: impl AsRef<[u8]> + Clone + 'a, clear: bool) -> Option<Frames<'a>> {
    let mut ours = if cfg!(target_arch = "x86_64") { Animation::new(file.clone()) } else { None };
    if let Some(ours) = &mut ours
        && !clear
    {
        ours.never_clear();
    }
    let theirs = move |after: usize| {
        let mut decoder = WebPDecoder::new(Cursor::new(file.clone())).ok()?;
        if !decoder.has_animation() {
            return None;
        }
        if clear {
            let _ = decoder.set_background_color(image::Rgba([0; 4]));
        }
        Some(decoder.into_frames().skip(after))
    };
    let Some(mut ours) = ours else {
        return Some(Frames::new(Box::new(theirs(0)?)));
    };
    let (width, height) = ours.size();
    let mut given = 0;
    let mut rest = None;
    Some(Frames::new(Box::new(std::iter::from_fn(move || {
        if rest.is_none() {
            match ours.advance() {
                Next::Frame { rgba, delay } => {
                    given += 1;
                    let picture = RgbaImage::from_raw(width, height, rgba)?;
                    return Some(Ok(Frame::from_parts(picture, 0, 0, Delay::from_numer_denom_ms(delay, 1))));
                }
                Next::End => return None,
                Next::Unknown => rest = Some(theirs(given)?),
            }
        }
        rest.as_mut()?.next()
    }))))
}

/// `picture` scaled to `width` by `height`.
pub(crate) fn resize(picture: &RgbaImage, width: u32, height: u32, filter: Filter) -> RgbaImage {
    scale::resize(picture, picture.dimensions(), (width, height), filter)
        .and_then(|pixels| RgbaImage::from_raw(width, height, pixels))
        .unwrap_or_else(|| imageops::resize(picture, width, height, theirs(filter)))
}

/// [`resize`] for a picture as it was read. The result has alpha, unless the file has one channel or more than eight
/// bits.
pub(crate) fn resize_read(picture: DynamicImage, width: u32, height: u32, filter: Filter) -> DynamicImage {
    match picture {
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) => {
            resize(&picture.into_rgba8(), width, height, filter).into()
        }
        _ => picture.resize_exact(width, height, theirs(filter)),
    }
}

fn theirs(filter: Filter) -> FilterType {
    match filter {
        Filter::Triangle => FilterType::Triangle,
        Filter::CatmullRom => FilterType::CatmullRom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder as _;
    use std::sync::Arc;

    const STILL: &[u8] = include_bytes!("pictures/still.webp");
    /// The same with EXIF data that asks for a quarter turn.
    const TURNED: &[u8] = include_bytes!("pictures/turned.webp");

    #[test]
    fn pictures_are_the_same_as_from_the_image_crate() {
        for bytes in [STILL, TURNED] {
            assert_eq!(still_webp(bytes).is_some(), cfg!(target_arch = "x86_64"));
            let theirs = image::load_from_memory(bytes).unwrap().into_rgba8();
            assert!(load(bytes).unwrap().into_rgba8() == theirs);
        }
        assert!(load(&STILL[..40]).is_none());
        assert!(load(b"").is_none());
    }

    /// A loop with alpha, whole, cut off and damaged: the same frames, and the same end.
    #[test]
    fn frames_are_the_same_as_from_the_image_crate() {
        const LOOP: &[u8] = include_bytes!("../assets/branding/gravecord/spinner.webp");
        assert!(webp_frames(STILL).is_none());
        assert!(webp_frames(&b""[..]).is_none());
        let mut damaged = LOOP.to_vec();
        for at in [200_000, 200_001, 200_002, 300_000] {
            damaged[at] ^= 0x55;
        }
        let files = [LOOP, &LOOP[..LOOP.len() / 3], &damaged];
        for (file, clear) in files.into_iter().flat_map(|file| [(file, true), (file, false)]) {
            let theirs = WebPDecoder::new(Cursor::new(file)).ok().map(|mut decoder| {
                if clear {
                    let _ = decoder.set_background_color(image::Rgba([0; 4]));
                }
                decoder.into_frames()
            });
            let ours = if clear { webp_frames(file) } else { webp_frames_uncleared(file) };
            assert_eq!(ours.is_some(), theirs.is_some());
            let (Some(mut ours), Some(mut theirs)) = (ours, theirs) else { continue };
            // A damaged file reports its error for each frame that is left.
            for at in 0..200 {
                match (ours.next(), theirs.next()) {
                    (None, None) => break,
                    (Some(Ok(ours)), Some(Ok(theirs))) => {
                        assert_eq!(ours.delay(), theirs.delay(), "frame {at}");
                        assert!(ours.buffer() == theirs.buffer(), "frame {at}");
                    }
                    (Some(Err(_)), Some(Err(_))) => {}
                    _ => panic!("frame {at}"),
                }
            }
        }
    }

    #[test]
    fn pictures_scale_to_the_same_pixels_as_with_the_image_crate() {
        let picture = image::load_from_memory(STILL).unwrap();
        for filter in [Filter::Triangle, Filter::CatmullRom] {
            for (width, height) in [(7, 9), (40, 40), (90, 31)] {
                let wanted = picture.resize_exact(width, height, theirs(filter)).into_rgba8();
                assert!(resize(&picture.to_rgba8(), width, height, filter) == wanted);
                for kind in [picture.clone(), picture.to_rgb8().into(), picture.to_luma8().into()] {
                    let wanted = kind.resize_exact(width, height, theirs(filter)).into_rgba8();
                    assert!(resize_read(kind, width, height, filter).into_rgba8() == wanted);
                }
            }
        }
    }

    #[test]
    fn gpui_paints_with_the_same_scaler() {
        init();
        assert!(!gpui::set_picture_scaler(|_, _, _| None), "it is installed");
        let picture = image::load_from_memory(STILL).unwrap().into_rgba8();
        let from = picture.dimensions();
        for (width, height) in [(7, 9), (40, 31)] {
            let ours = gpui::scale_picture(&picture, from, (width, height));
            let theirs = imageops::resize(&picture, width, height, FilterType::CatmullRom);
            assert!(ours.unwrap() == theirs.into_raw());
        }
        assert_eq!(gpui::scale_picture(&picture, (from.0 + 1, from.1), (4, 4)), None);
    }

    #[test]
    fn gpui_shows_the_same_picture_turned_and_scaled() {
        init();
        for bytes in [STILL, TURNED] {
            let mut decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(bytes)).unwrap();
            let orientation = decoder.orientation().unwrap();
            let mut theirs = DynamicImage::from_decoder(decoder).unwrap();
            theirs.apply_orientation(orientation);
            for side in [None, Some((16, false))] {
                let shown = gpui::Image::from_bytes(gpui::ImageFormat::Webp, bytes.to_vec())
                    .to_image_data_max_side(gpui::SvgRenderer::new(Arc::new(())), side)
                    .unwrap();
                let size = shown.size(0);
                let (width, height) = (size.width.0 as u32, size.height.0 as u32);
                assert_eq!(width < height, bytes == TURNED);
                let mut wanted = if side.is_some() {
                    theirs.resize_exact(width, height, image::imageops::FilterType::Triangle).into_rgba8()
                } else {
                    theirs.to_rgba8()
                };
                for pixel in wanted.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                assert!(shown.as_bytes(0).unwrap() == wanted.as_raw().as_slice(), "{side:?}");
            }
        }
    }
}
