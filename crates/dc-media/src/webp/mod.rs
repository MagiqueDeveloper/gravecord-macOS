//! Decodes lossy WebP pictures (VP8, with or without an alpha chunk) to the same RGBA bytes as the `image` crate
//! (0.25.10 with image-webp 0.2.4), in less than half the time: still ones with [`decode`], animated ones with
//! [`Animation`].
//!
//! Both leave everything else to the caller, who then uses the `image` crate: lossless pictures, alpha that is not a
//! plain palette, broken files, and values no encoder writes. Where this gives a picture, that crate gives the same one.

mod alpha;
mod animation;
mod bits;
mod blocks;
#[cfg(any(test, not(target_arch = "x86_64")))]
mod plain;
#[cfg(target_arch = "x86_64")]
mod sse2;
mod tables;
mod vp8;

pub use animation::{Animation, Next};

/// What the `image` crate lets a picture take.
const MOST_BYTES: usize = 512 << 20;

/// A decoded picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// RGBA, row after row, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

/// Where the parts of a file are.
struct Parts<'a> {
    vp8: &'a [u8],
    alpha: Option<&'a [u8]>,
    /// The size the file's own header gives, when it has one.
    canvas: Option<(usize, usize)>,
}

fn u24(bytes: &[u8]) -> Option<usize> {
    let [a, b, c] = *bytes.first_chunk()?;
    Some(usize::from(a) | usize::from(b) << 8 | usize::from(c) << 16)
}

fn chunk_header(file: &[u8], at: usize) -> Option<([u8; 4], usize)> {
    let header = file.get(at..)?.first_chunk::<8>()?;
    let [a, b, c, d, size @ ..] = *header;
    Some(([a, b, c, d], u32::from_le_bytes(size) as usize))
}

/// The content of a chunk, as far as the file goes.
fn content(file: &[u8], start: usize, size: usize) -> &[u8] {
    let rest = file.get(start..).unwrap_or_default();
    &rest[..size.min(rest.len())]
}

fn parts(file: &[u8]) -> Option<Parts<'_>> {
    let (riff, riff_size) = chunk_header(file, 0)?;
    if &riff != b"RIFF" || file.get(8..12)? != b"WEBP" {
        return None;
    }
    let (kind, size) = chunk_header(file, 12)?;
    if &kind == b"VP8 " {
        return Some(Parts { vp8: content(file, 20, size), alpha: None, canvas: None });
    }
    if &kind != b"VP8X" {
        return None;
    }
    let header = file.get(20..)?.first_chunk::<10>()?;
    let [flags, ..] = *header;
    if flags & 0b10 != 0 {
        return None;
    }
    let canvas = (u24(&header[4..])? + 1, u24(&header[7..])? + 1);
    let mut at = 20usize.checked_add(size.checked_add(size & 1)?)?;
    let end = at.checked_add(riff_size.saturating_sub(12))?;
    let (mut vp8, mut alpha, mut exif, mut xmp) = (None, None, false, false);
    while at < end {
        let Some((kind, size)) = chunk_header(file, at) else {
            break;
        };
        let start = at + 8;
        match &kind {
            b"VP8 " => vp8 = vp8.or(Some(content(file, start, size))),
            b"ALPH" => alpha = alpha.or(Some(content(file, start, size))),
            b"VP8L" | b"ANMF" => return None,
            b"EXIF" => exif = true,
            b"XMP " => xmp = true,
            _ => {}
        }
        at = start.checked_add(size.checked_add(size & 1)?)?;
    }
    // The flags promise chunks. Without them the `image` crate refuses the file.
    if flags & 0b1000 != 0 && !exif || flags & 0b100 != 0 && !xmp {
        return None;
    }
    let alpha = if flags & 0b1_0000 != 0 { Some(alpha?) } else { None };
    Some(Parts { vp8: vp8?, alpha, canvas: Some(canvas) })
}

/// The picture in a WebP file, or `None` when the caller has to use the `image` crate.
pub fn decode(file: &[u8]) -> Option<Picture> {
    let parts = parts(file)?;
    let header = vp8::Header::read(parts.vp8)?;
    let (width, height) = (header.width, header.height);
    if parts.canvas.is_some_and(|canvas| canvas != (width, height)) || width * height * 4 > MOST_BYTES {
        return None;
    }
    let alpha = match parts.alpha {
        Some(chunk) => Some(alpha::decode(chunk, width, height)?),
        None => None,
    };
    let rgba = picture(header, alpha.as_deref())?;
    Some(Picture { width: width as u32, height: height as u32, rgba })
}

fn picture(header: vp8::Header, alpha: Option<&[u8]>) -> Option<Vec<u8>> {
    let decoder = vp8::Decoder::new(header);
    #[cfg(target_arch = "x86_64")]
    return sse2::picture(decoder, alpha);
    #[cfg(not(target_arch = "x86_64"))]
    decoder.picture(alpha)
}

#[cfg(test)]
pub(crate) mod tests;
