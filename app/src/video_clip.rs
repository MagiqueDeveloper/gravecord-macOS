//! Bounded, silent video clips for GIFV and first-frame thumbnails. Audio tracks are never opened.
use crate::video_container::{VideoTrack, VideoTransform};
use dc_media::{
    Picture,
    decode::{VodConfig, VodDecoder},
};
use image::RgbaImage;
use std::{
    sync::{Weak, mpsc::SyncSender},
    time::Duration,
};

pub const MAX_ENCODED: usize = 16 * 1024 * 1024;
/// The inline cache reserves this much for each pending clip. A clip whose pictures need more is
/// decoded while it plays ([`stream`]).
pub const MAX_DECODED: usize = 16 * 1024 * 1024;
const MAX_FRAMES: usize = 600;

pub struct Clip<F = RgbaImage> {
    pub frames: Vec<(Duration, F)>,
    /// Raw size, so compressibility never changes the number of concurrent decodes.
    pub bytes: usize,
}

/// The size a `width` by `height` picture is kept at: inside `maximum`, never enlarged.
fn fitted(width: u32, height: u32, maximum: (u32, u32)) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || maximum.0 == 0 || maximum.1 == 0 {
        return None;
    }
    let scale = (f64::from(maximum.0) / f64::from(width))
        .min(f64::from(maximum.1) / f64::from(height))
        .min(1.);
    Some((
        (f64::from(width) * scale).round().max(1.) as u32,
        (f64::from(height) * scale).round().max(1.) as u32,
    ))
}

fn picture_to_rgba(picture: &Picture) -> Option<RgbaImage> {
    let pixels = (picture.width as usize).checked_mul(picture.height as usize)?;
    if pixels == 0 || pixels > 4096 * 4096 {
        return None;
    }
    let rgba = picture.to_rgba()?;
    RgbaImage::from_raw(picture.width, picture.height, rgba)
}

/// The picture upright and inside `maximum`, as BGRA.
fn drawn(
    picture: &Picture,
    transform: VideoTransform,
    maximum: (u32, u32),
) -> Result<RgbaImage, String> {
    let pixels = (picture.width as usize)
        .checked_mul(picture.height as usize)
        .ok_or("frame size overflow")?;
    if pixels > 4096 * 4096 {
        return Err("decoded frame exceeds canvas budget".into());
    }
    let frame = picture
        .to_bgra()
        .and_then(|bgra| RgbaImage::from_raw(picture.width, picture.height, bgra))
        .ok_or("invalid frame")?;
    let frame = transform.apply_rgba(frame);
    let (width, height) = fitted(frame.width(), frame.height(), maximum).ok_or("empty frame")?;
    if (width, height) == frame.dimensions() {
        return Ok(frame);
    }
    dc_media::shrink_packed(
        frame.as_raw(),
        frame.width() as usize,
        frame.height() as usize,
        width as usize,
        height as usize,
    )
    .and_then(|bgra| RgbaImage::from_raw(width, height, bgra))
    .ok_or_else(|| "invalid frame".into())
}

/// How long each picture of a clip that is too large to keep decoded is shown, and the bytes of
/// one picture. `None` for a clip that [`decode_while`] can keep whole, unless there is no room for
/// that (`always`).
pub(crate) fn streamed(
    bytes: &[u8],
    maximum: (u32, u32),
    always: bool,
) -> Result<Option<(Vec<Duration>, usize)>, String> {
    if bytes.len() > MAX_ENCODED {
        return Err("encoded clip exceeds budget".into());
    }
    let track = VideoTrack::read(bytes).map_err(|e| e.to_string())?;
    let (width, height) = track
        .display_dimensions()
        .and_then(|(width, height)| fitted(width, height, maximum))
        .unwrap_or(maximum);
    let picture = width as usize * height as usize * 4;
    if !always
        && track.len() <= MAX_FRAMES
        && picture.saturating_mul(track.len()) <= MAX_DECODED
    {
        return Ok(None);
    }
    let durations = track.durations().ok_or("invalid clip timing")?;
    Ok(Some((durations, picture)))
}

fn config(track: &VideoTrack<'_>) -> VodConfig {
    let dims = track.dimensions();
    VodConfig {
        codec: track.codec(),
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
        extra_data: track.extra_data(),
    }
}

/// Every picture of the track once, in the order shown.
fn pass(
    track: &VideoTrack<'_>,
    decoder: &mut VodDecoder,
    check: &impl Fn() -> Result<(), String>,
    mut keep: impl FnMut(&Picture) -> Result<(), String>,
) -> Result<(), String> {
    for sample in track.vod_timing().0 {
        check()?;
        let unit = track.vod_sample(sample.index)?;
        let decoded = decoder
            .decode(&unit, sample.pts_100ns, sample.is_sync)
            .map_err(|error| error.to_string())?;
        for (_, picture) in decoded {
            keep(&picture)?;
        }
    }
    check()?;
    for (_, picture) in decoder.finish().map_err(|error| error.to_string())? {
        keep(&picture)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn decode(bytes: &[u8], maximum: (u32, u32)) -> Result<Clip, String> {
    decode_while(bytes, maximum, || true, |pixels| pixels)
}

/// Decodes a whole clip, its pictures as BGRA. It can leave the viewport while a worker is busy.
/// Check before allocating the decoder, reading another sample, or scaling a picture.
pub(crate) fn decode_while<F>(
    bytes: &[u8],
    maximum: (u32, u32),
    live: impl Fn() -> bool,
    mut store: impl FnMut(RgbaImage) -> F,
) -> Result<Clip<F>, String> {
    let check = || {
        if live() {
            Ok(())
        } else {
            Err("clip no longer visible".to_owned())
        }
    };
    check()?;
    if bytes.len() > MAX_ENCODED {
        return Err("encoded clip exceeds budget".into());
    }
    let track = VideoTrack::read(bytes).map_err(|e| e.to_string())?;
    if track.len() == 0 || track.len() > MAX_FRAMES {
        return Err("clip exceeds frame budget".into());
    }
    let durations = track.durations().ok_or("invalid clip timing")?;
    check()?;
    let mut decoder = VodDecoder::new(config(&track)).map_err(|error| error.to_string())?;
    decoder.set_reorder(track.vod_timing().2);

    let mut frames = Vec::new();
    let mut total = 0usize;
    pass(&track, &mut decoder, &check, |picture| {
        check()?;
        let frame = drawn(picture, track.transform(), maximum)?;
        total = total
            .checked_add(frame.as_raw().len())
            .ok_or("clip size overflow")?;
        if total > MAX_DECODED {
            return Err("decoded clip exceeds budget".into());
        }
        frames.push(store(frame));
        Ok(())
    })?;
    if frames.len() != durations.len() {
        return Err("decoded frame count differs from timing table".into());
    }
    Ok(Clip {
        frames: durations.into_iter().zip(frames).collect(),
        bytes: total,
    })
}

/// Plays a clip round after round into `sender`, from the picture `first` on: the index of each
/// picture and its BGRA pixels. Blocks while the queue is full and ends once the receiver or
/// `ticket` is gone. These pictures are small and the decoder stays open for as long as the clip
/// plays, so it leaves the hardware decoders to calls and videos.
pub(crate) fn stream(
    bytes: &[u8],
    maximum: (u32, u32),
    first: usize,
    ticket: &Weak<()>,
    sender: &SyncSender<(usize, RgbaImage)>,
) -> Result<(), String> {
    let check = || {
        if ticket.strong_count() != 0 {
            Ok(())
        } else {
            Err("clip no longer visible".to_owned())
        }
    };
    check()?;
    let track = VideoTrack::read(bytes).map_err(|e| e.to_string())?;
    let mut decoder = VodDecoder::new_cpu(config(&track)).map_err(|error| error.to_string())?;
    decoder.set_reorder(track.vod_timing().2);
    let mut skip = first;
    loop {
        let mut index = 0;
        pass(&track, &mut decoder, &check, |picture| {
            if index >= skip {
                let frame = drawn(picture, track.transform(), maximum)?;
                sender
                    .send((index, frame))
                    .map_err(|_| "clip no longer visible")?;
            }
            index += 1;
            Ok(())
        })?;
        if index != track.len() {
            return Err("decoded frame count differs from timing table".into());
        }
        skip = 0;
        decoder.flush().map_err(|error| error.to_string())?;
    }
}

/// Decodes a clip up to its picture `wanted` (in the order shown; the last one when the clip is shorter) and
/// returns only that picture, upright and inside `maximum` as BGRA. The decoder is dropped on return.
pub(crate) fn still_bgra(
    bytes: &[u8],
    maximum: (u32, u32),
    wanted: usize,
) -> Result<RgbaImage, String> {
    let track = VideoTrack::read(bytes).map_err(|e| e.to_string())?;
    let wanted = wanted.min(track.len().saturating_sub(1));
    let (samples, _, reorder_depth) = track.vod_timing();
    let mut decoder = VodDecoder::new_cpu(config(&track)).map_err(|error| error.to_string())?;
    decoder.set_reorder(reorder_depth);
    let mut index = 0;
    for sample in samples {
        let unit = track.vod_sample(sample.index)?;
        let decoded = decoder
            .decode(&unit, sample.pts_100ns, sample.is_sync)
            .map_err(|error| error.to_string())?;
        for (_, picture) in decoded {
            if index == wanted {
                return drawn(&picture, track.transform(), maximum);
            }
            index += 1;
        }
    }
    for (_, picture) in decoder.finish().map_err(|error| error.to_string())? {
        if index == wanted {
            return drawn(&picture, track.transform(), maximum);
        }
        index += 1;
    }
    Err("clip produced no frames".to_owned())
}

/// Decodes the first video frame from an MP4, WebM, or MKV payload into RGBA pixels.
pub(crate) fn mp4_first_frame_rgba(bytes: &[u8]) -> Option<RgbaImage> {
    let track = VideoTrack::read(bytes).ok()?;
    let (samples, _, reorder_depth) = track.vod_timing();
    let limit = samples.len().min(16);
    if limit == 0 {
        return None;
    }
    let dims = track.dimensions();
    let transform = track.transform();
    let mut decoder = VodDecoder::new_cpu(VodConfig {
        codec: track.codec(),
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
        extra_data: track.extra_data(),
    })
    .ok()?;
    decoder.set_reorder(reorder_depth);
    for sample in &samples[..limit] {
        let unit = track.vod_sample(sample.index).ok()?;
        if let Ok(decoded) = decoder.decode(&unit, sample.pts_100ns, sample.is_sync)
            && let Some((_, picture)) = decoded.into_iter().next()
            && let Some(frame) = picture_to_rgba(&picture)
        {
            return Some(transform.apply_rgba(frame));
        }
    }
    if let Ok(remaining) = decoder.finish()
        && let Some((_, picture)) = remaining.into_iter().next()
    {
        return picture_to_rgba(&picture).map(|frame| transform.apply_rgba(frame));
    }
    None
}

/// Decodes the first video frame from an MP4, WebM, or MKV payload as a bounded PNG thumbnail.
pub(crate) fn mp4_first_frame_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let rgba = mp4_first_frame_rgba(bytes)?;
    let image = image::DynamicImage::ImageRgba8(rgba);
    let thumb = if image.width() > 480 || image.height() > 480 {
        image.thumbnail(480, 480)
    } else {
        image
    };
    let mut png = Vec::new();
    thumb
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_keeps_its_drawn_size_however_long_it_is() {
        assert_eq!(fitted(498, 498, (400, 300)), Some((300, 300)));
        assert_eq!(fitted(640, 210, (400, 300)), Some((400, 131)));
        assert_eq!(fitted(64, 48, (400, 300)), Some((64, 48)));
        assert_eq!(fitted(64, 0, (400, 300)), None);
        assert!(decode(b"not an MP4", (400, 300)).is_err());

        let size = (360, 300);
        let clip = |frames: usize| {
            crate::video_vod::synthetic_mp4(size.0, size.1, 30, &vec![[90, 40, 55]; frames], 30)
                .unwrap()
        };
        let picture = 360 * 300 * 4;
        let most = MAX_DECODED / picture;
        let short = clip(most);
        assert!(streamed(&short, size, false).unwrap().is_none());
        assert!(streamed(&short, size, true).unwrap().is_some());
        let kept = decode(&short, size).unwrap();
        assert!(kept.frames.iter().all(|(_, f)| f.dimensions() == size));
        let (durations, bytes) = streamed(&clip(most + 1), size, false).unwrap().unwrap();
        assert_eq!((durations.len(), bytes), (most + 1, picture));
    }

    #[test]
    fn a_streamed_clip_repeats_every_picture_of_the_whole_decode() {
        let bytes = include_bytes!("../../tests/fixtures/gifv_high_bframes.mp4");
        let whole = decode(bytes, (32, 24)).unwrap();
        let count = whole.frames.len();
        let ticket = std::sync::Arc::new(());
        let live = std::sync::Arc::downgrade(&ticket);
        let (sender, frames) = std::sync::mpsc::sync_channel(3);
        let worker = std::thread::spawn(move || stream(bytes, (32, 24), 5, &live, &sender));
        for position in 5..count * 3 {
            let (index, picture) = frames.recv().unwrap();
            assert_eq!(index, position % count);
            assert_eq!(picture.dimensions(), (32, 24));
            // The whole decode may run on the GPU, whose pictures differ by rounding.
            let off = picture
                .as_raw()
                .iter()
                .zip(whole.frames[index].1.as_raw())
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(off <= Some(3), "picture {position} differs by {off:?}");
        }
        drop(frames);
        drop(ticket);
        assert!(worker.join().unwrap().is_err());
    }

    #[test]
    fn a_cancelled_preview_stops_before_and_during_decode() {
        let sample = include_bytes!("../../tests/fixtures/gifv_high_bframes.mp4");
        for limit in [0, 4, 10] {
            let calls = std::cell::Cell::new(0);
            let result = decode_while(
                sample,
                (64, 48),
                || {
                    calls.set(calls.get() + 1);
                    calls.get() <= limit
                },
                |_| (),
            );
            assert_eq!(result.err().as_deref(), Some("clip no longer visible"));
            assert_eq!(calls.get(), limit + 1);
        }
    }

    /// A High-profile clip with B-frames (Klipy's, Tenor's and Giphy's GIFVs are encoded so): every picture comes
    /// out with the track's frame times.
    #[test]
    fn a_high_profile_clip_with_b_frames_decodes() {
        let bytes = include_bytes!("../../tests/fixtures/gifv_high_bframes.mp4");
        let clip = decode(bytes, (64, 48)).unwrap();
        assert_eq!(clip.frames.len(), 20);
        assert!(
            clip.frames
                .iter()
                .all(|(duration, _)| *duration == Duration::from_millis(100))
        );
        assert_eq!(mp4_first_frame_rgba(bytes).unwrap().dimensions(), (64, 48));
    }

    #[test]
    fn av1_mp4_and_webm_clips_and_thumbnails_decode() {
        for bytes in [
            include_bytes!("../../tests/fixtures/av1_clip.mp4").as_slice(),
            include_bytes!("../../tests/fixtures/av1_clip.webm").as_slice(),
            include_bytes!("../../tests/fixtures/av1_10bit.mp4").as_slice(),
        ] {
            let clip = decode(bytes, (64, 48)).unwrap();
            assert_eq!(clip.frames.len(), 6);
            assert_eq!(mp4_first_frame_rgba(bytes).unwrap().dimensions(), (64, 48));
        }
    }

    #[test]
    #[ignore = "requires a local H.264 clip in GRAVECORD_GIFV_TEST_FILE"]
    fn local_clip_decodes_colored_timed_frames() {
        let path = std::env::var("GRAVECORD_GIFV_TEST_FILE").unwrap();
        let clip = decode(&std::fs::read(path).unwrap(), (400, 300)).unwrap();
        assert!(clip.frames.len() > 1);
        assert!(clip.frames.windows(2).any(|pair| pair[0].1 != pair[1].1));
        let duration: Duration = clip.frames.iter().map(|(duration, _)| *duration).sum();
        assert!(!duration.is_zero());
        eprintln!(
            "decoded {} frames, {:.3}s, {} bytes",
            clip.frames.len(),
            duration.as_secs_f64(),
            clip.bytes
        );
    }
}
