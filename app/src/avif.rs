//! Apple ImageIO decoding for AVIF still images and sequences.
use image::RgbaImage;
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize, cf_type,
};
use objc2_core_graphics::{
    CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGInterpolationQuality, kCGColorSpaceSRGB,
};
use std::{ffi::c_void, ptr::NonNull, time::Duration};

const MAX_ENCODED_BYTES: usize = 32 * 1024 * 1024;
const MAX_CANVAS_PIXELS: u32 = 4096 * 4096;
const MAX_FRAMES: usize = 16_384;
const DEFAULT_DELAY: Duration = Duration::from_millis(100);

#[repr(C)]
struct CGImageSource {
    _opaque: [u8; 0],
}

cf_type!(unsafe impl CGImageSource {});

type Properties = CFDictionary<CFString, CFType>;

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImagePropertyAVISDictionary: &'static CFString;
    static kCGImagePropertyPixelWidth: &'static CFString;
    static kCGImagePropertyPixelHeight: &'static CFString;
    static kCGImageSourceShouldCache: &'static CFString;

    fn CGImageSourceCreateWithData(
        data: &CFData,
        options: Option<&Properties>,
    ) -> Option<NonNull<CGImageSource>>;
    fn CGImageSourceGetCount(source: &CGImageSource) -> usize;
    fn CGImageSourceCopyProperties(
        source: &CGImageSource,
        options: Option<&Properties>,
    ) -> Option<NonNull<Properties>>;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: &CGImageSource,
        index: usize,
        options: Option<&Properties>,
    ) -> Option<NonNull<Properties>>;
    fn CGImageSourceCreateImageAtIndex(
        source: &CGImageSource,
        index: usize,
        options: Option<&Properties>,
    ) -> Option<NonNull<CGImage>>;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: &CGColorSpace,
        bitmap_info: u32,
    ) -> Option<NonNull<CGContext>>;
}

fn brands(bytes: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    if bytes.get(4..8)? != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?);
    let (header, size) = if size == 1 {
        let size = u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?);
        (16, usize::try_from(size).ok()?)
    } else {
        (8, size as usize)
    };
    // Real file-type boxes hold only a handful of brands. Keep this scan cheap on the UI thread.
    let contents = bytes.get(header..size.min(4096))?;
    let major = contents.get(..4)?;
    let compatible = contents
        .get(8..)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(<[u8; 4]>::as_slice);
    Some(std::iter::once(major).chain(compatible))
}

pub(crate) fn is_avif(bytes: &[u8]) -> bool {
    brands(bytes).is_some_and(|mut brands| brands.any(|brand| matches!(brand, b"avif" | b"avis")))
}

pub(crate) fn is_animated(bytes: &[u8]) -> bool {
    brands(bytes).is_some_and(|mut brands| brands.any(|brand| brand == b"avis"))
}

fn number(properties: &Properties, key: &CFString) -> Option<CFRetained<CFNumber>> {
    properties.get(key)?.downcast().ok()
}

fn animation(properties: &Properties) -> Option<CFRetained<Properties>> {
    let dictionary = properties
        .get(unsafe { kCGImagePropertyAVISDictionary })?
        .downcast::<CFDictionary>()
        .ok()?;
    // ImageIO's AVIS metadata uses string keys and Core Foundation values.
    Some(unsafe { CFRetained::cast_unchecked(dictionary) })
}

fn valid_dimensions(width: u32, height: u32) -> Option<(u32, u32)> {
    let pixels = width.checked_mul(height)?;
    (pixels > 0 && pixels <= MAX_CANVAS_PIXELS).then_some((width, height))
}

fn dimensions(properties: &Properties) -> Option<(u32, u32)> {
    let width = number(properties, unsafe { kCGImagePropertyPixelWidth })?.as_i64()?;
    let height = number(properties, unsafe { kCGImagePropertyPixelHeight })?.as_i64()?;
    valid_dimensions(u32::try_from(width).ok()?, u32::try_from(height).ok()?)
}

pub(crate) struct Decoder {
    source: CFRetained<CGImageSource>,
    decode_options: CFRetained<Properties>,
    dimensions: (u32, u32),
    frames: usize,
    plays: Option<u32>,
}

impl Decoder {
    pub(crate) fn new(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_ENCODED_BYTES || !is_avif(bytes) {
            return None;
        }
        let data = CFData::from_bytes(bytes);
        let decode_options = Properties::from_slices(
            &[unsafe { kCGImageSourceShouldCache }],
            &[CFBoolean::new(false)],
        );
        // Core Foundation retains the input data for the life of the source.
        let source = unsafe {
            CFRetained::from_raw(CGImageSourceCreateWithData(&data, Some(&decode_options))?)
        };
        let frames = unsafe { CGImageSourceGetCount(&source) };
        if !(1..=MAX_FRAMES).contains(&frames) {
            return None;
        }
        let first = properties(&source, 0)?;
        let dimensions = dimensions(&first)?;
        let plays = (frames > 1)
            .then(|| unsafe {
                CGImageSourceCopyProperties(&source, None)
                    .map(|properties| CFRetained::from_raw(properties))
            })
            .flatten()
            .and_then(|properties| animation(&properties))
            .and_then(|metadata| number(&metadata, &CFString::from_static_str("LoopCount")))
            .and_then(|count| u32::try_from(count.as_i64()?).ok())
            .filter(|&count| count > 0);
        Some(Self {
            source,
            decode_options,
            dimensions,
            frames,
            plays,
        })
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }

    pub(crate) fn frames(&self) -> usize {
        self.frames
    }

    /// `None` means an indefinite loop for a sequence.
    pub(crate) fn plays(&self) -> Option<u32> {
        self.plays
    }

    pub(crate) fn frame(&self, index: usize, max: (u32, u32)) -> Option<(Duration, RgbaImage)> {
        if index >= self.frames || max.0 == 0 || max.1 == 0 {
            return None;
        }
        let properties = properties(&self.source, index)?;
        dimensions(&properties)?;
        let image = unsafe {
            CFRetained::from_raw(CGImageSourceCreateImageAtIndex(
                &self.source,
                index,
                Some(&self.decode_options),
            )?)
        };
        let (width, height) = valid_dimensions(
            u32::try_from(CGImage::width(Some(&image))).ok()?,
            u32::try_from(CGImage::height(Some(&image))).ok()?,
        )?;
        let scale = (f64::from(max.0) / f64::from(width))
            .min(f64::from(max.1) / f64::from(height))
            .min(1.);
        let width = (f64::from(width) * scale).floor().max(1.) as u32;
        let height = (f64::from(height) * scale).floor().max(1.) as u32;
        let pixels = render(&image, width, height)?;
        Some((delay(&properties), pixels))
    }
}

fn properties(source: &CGImageSource, index: usize) -> Option<CFRetained<Properties>> {
    unsafe {
        Some(CFRetained::from_raw(CGImageSourceCopyPropertiesAtIndex(
            source, index, None,
        )?))
    }
}

fn delay(properties: &Properties) -> Duration {
    animation(properties)
        .and_then(|metadata| {
            number(&metadata, &CFString::from_static_str("UnclampedDelayTime"))
                .or_else(|| number(&metadata, &CFString::from_static_str("DelayTime")))
        })
        .and_then(|seconds| seconds.as_f64())
        .filter(|&seconds| seconds > 0. && seconds <= 3600.)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .unwrap_or(DEFAULT_DELAY)
}

fn render(image: &CGImage, width: u32, height: u32) -> Option<RgbaImage> {
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let stride = 4 * width as usize;
    let mut pixels = vec![0u8; stride * height as usize];
    let layout = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // The context is dropped before the backing buffer is accessed or moved.
    let context = unsafe {
        CFRetained::from_raw(CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width as usize,
            height as usize,
            8,
            stride,
            &space,
            layout,
        )?)
    };
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let bounds = CGRect::new(
        CGPoint::new(0., 0.),
        CGSize::new(f64::from(width), f64::from(height)),
    );
    CGContext::draw_image(Some(&context), bounds, Some(image));
    drop(context);

    // Core Graphics draws premultiplied RGBA. The existing image pipeline takes straight RGBA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if (1..255).contains(&alpha) {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    RgbaImage::from_raw(width, height, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STILL: &[u8] = include_bytes!("../../tests/fixtures/avif_still.avif");
    const ANIMATED: &[u8] = include_bytes!("../../tests/fixtures/avif_two_frames.avif");

    #[test]
    fn detects_avif_brands_without_accepting_video_or_truncated_boxes() {
        assert!(is_avif(STILL));
        assert!(!is_animated(STILL));
        assert!(is_avif(ANIMATED));
        assert!(is_animated(ANIMATED));
        assert!(!is_avif(include_bytes!(
            "../../tests/fixtures/av1_clip.mp4"
        )));
        assert!(!is_avif(&ANIMATED[..12]));
    }

    #[test]
    fn decodes_a_still_with_bounds() {
        let decoder = Decoder::new(STILL).unwrap();
        assert_eq!(decoder.dimensions(), (32, 16));
        assert_eq!(decoder.frames(), 1);
        let (_, still) = decoder.frame(0, (16, 16)).unwrap();
        assert_eq!(still.dimensions(), (16, 8));
        assert!(decoder.frame(0, (0, 16)).is_none());
        assert!(decoder.frame(1, (16, 16)).is_none());
        let red = still.get_pixel(8, 1).0;
        let blue = still.get_pixel(8, 6).0;
        assert!(red[0] > 180 && red[1] < 80 && red[2] < 80 && red[3] == 255);
        assert!(blue[2] > 180 && blue[0] < 80 && blue[1] < 80 && blue[3] == 255);
    }

    #[test]
    fn reads_distinct_sequence_frames_and_their_durations() {
        let decoder = Decoder::new(ANIMATED).unwrap();
        assert_eq!(decoder.dimensions(), (32, 16));
        assert_eq!(decoder.frames(), 2);
        assert_eq!(decoder.plays(), None);
        let (first_delay, first) = decoder.frame(0, (32, 16)).unwrap();
        let (second_delay, second) = decoder.frame(1, (32, 16)).unwrap();
        assert_eq!(first_delay, Duration::from_millis(250));
        assert_eq!(first_delay, second_delay);
        assert_ne!(first, second);
        let green = second.get_pixel(16, 2).0;
        assert!(green[1] > 180 && green[0] < 80 && green[2] < 80 && green[3] == 255);
    }
}
