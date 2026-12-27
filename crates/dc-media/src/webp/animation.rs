//! Animated WebP files whose frames are lossy, frame by frame, to the same RGBA bytes as the `image` crate gives with a
//! transparent background.

use super::{MOST_BYTES, alpha, chunk_header, picture, u24, vp8};

/// What comes next in a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// The whole picture as it now is, RGBA, and for how many milliseconds.
    Frame { rgba: Vec<u8>, delay: u32 },
    End,
    /// From this frame on the caller has to use the `image` crate.
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

/// The place of a frame, how long it shows, and what becomes of it.
struct Info {
    area: Area,
    delay: u32,
    blend: bool,
    clear_after: bool,
}

pub struct Animation<B> {
    file: B,
    width: usize,
    height: usize,
    /// The file says that nothing shows through, whatever its frames hold.
    opaque: bool,
    canvas: Vec<u8>,
    /// Where the next frame's chunk starts, and how many are left.
    at: usize,
    left: usize,
    last: Area,
    clear: bool,
    never_clear: bool,
}

/// The first frame's place and the number of frames.
struct Outline {
    first: usize,
    frames: usize,
}

/// Walks the chunks as the `image` crate does. `None` for what it refuses, and for lossless frames.
fn outline(file: &[u8], flags: u8, start: usize, end: usize) -> Option<Outline> {
    let mut at = start;
    let mut first = None;
    let mut frames = 0;
    let (mut loops, mut exif, mut xmp) = (false, false, false);
    while at < end {
        let Some((kind, size)) = chunk_header(file, at) else {
            break;
        };
        let start = at + 8;
        match &kind {
            b"ANMF" => {
                let (inner, _) = chunk_header(file, start + 16)?;
                if size < 24 || &inner == b"VP8L" {
                    return None;
                }
                if first.is_none() {
                    file.get(start..start.checked_add(size)?)?;
                    first = Some(at);
                }
                frames += 1;
            }
            b"ANIM" if !loops => {
                if size != 6 || file.len() < start + size {
                    return None;
                }
                loops = true;
            }
            b"EXIF" => exif = true,
            b"XMP " => xmp = true,
            _ => {}
        }
        at = start.checked_add(size.checked_add(size & 1)?)?;
    }
    if !loops || flags & 0b1000 != 0 && !exif || flags & 0b100 != 0 && !xmp {
        return None;
    }
    Some(Outline { first: first?, frames })
}

impl<B: AsRef<[u8]>> Animation<B> {
    /// `None` when the caller has to use the `image` crate.
    pub fn new(file: B) -> Option<Self> {
        let bytes = file.as_ref();
        let (riff, riff_size) = chunk_header(bytes, 0)?;
        let (kind, size) = chunk_header(bytes, 12)?;
        if &riff != b"RIFF" || bytes.get(8..12)? != b"WEBP" || &kind != b"VP8X" {
            return None;
        }
        let header = bytes.get(20..)?.first_chunk::<10>()?;
        let [flags, ..] = *header;
        if flags & 0b10 == 0 {
            return None;
        }
        let (width, height) = (u24(&header[4..])? + 1, u24(&header[7..])? + 1);
        if width.checked_mul(height)? > MOST_BYTES / 4 {
            return None;
        }
        let start = 20usize.checked_add(size.checked_add(size & 1)?)?;
        let end = start.checked_add(riff_size.saturating_sub(12))?;
        let Outline { first, frames } = outline(bytes, flags, start, end)?;
        Some(Self {
            file,
            width,
            height,
            opaque: flags & 0b1_0000 == 0,
            canvas: Vec::new(),
            at: first,
            left: frames,
            last: Area::default(),
            clear: false,
            never_clear: false,
        })
    }

    /// Leaves every frame on the canvas, also those that the file wants cleared, as the `image` crate does when it is
    /// given no background.
    pub fn never_clear(&mut self) {
        self.never_clear = true;
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// The next frame. After [`Next::Unknown`] it gives the same again.
    pub fn advance(&mut self) -> Next {
        if self.left == 0 {
            return Next::End;
        }
        match self.draw() {
            Some(delay) => {
                self.left -= 1;
                let mut rgba = self.canvas.clone();
                if self.opaque {
                    for pixel in rgba.as_chunks_mut::<4>().0 {
                        pixel[3] = 255;
                    }
                }
                Next::Frame { rgba, delay }
            }
            None => Next::Unknown,
        }
    }

    /// Reads the next frame and draws it on the canvas.
    fn draw(&mut self) -> Option<u32> {
        let file = self.file.as_ref();
        let (kind, size) = chunk_header(file, self.at)?;
        let start = self.at + 8;
        if &kind != b"ANMF" || size < 32 {
            return None;
        }
        let chunk = file.get(start..start.checked_add(size)?)?;
        let flags = chunk[15];
        let info = Info {
            area: Area {
                x: u24(chunk)? * 2,
                y: u24(&chunk[3..])? * 2,
                width: u24(&chunk[6..])? + 1,
                height: u24(&chunk[9..])? + 1,
            },
            delay: u24(&chunk[12..])? as u32,
            blend: flags & 0b10 == 0,
            clear_after: flags & 1 != 0,
        };
        let area = info.area;
        if area.x + area.width > self.width || area.y + area.height > self.height {
            return None;
        }
        let (rgba, has_alpha) = frame(&chunk[16..], area.width, area.height)?;
        if self.canvas.is_empty() {
            self.canvas = vec![0; self.width * self.height * 4];
        }
        self.compose(&rgba, has_alpha, &info);
        self.last = area;
        self.clear = info.clear_after && !self.never_clear;
        self.at = start + size;
        Some(info.delay)
    }

    fn compose(&mut self, rgba: &[u8], has_alpha: bool, info: &Info) {
        let Area { x, y, width, height } = info.area;
        let whole = (width, height) == (self.width, self.height);
        if whole && !(info.blend && has_alpha) {
            self.canvas.copy_from_slice(rgba);
            return;
        }
        let line = self.width * 4;
        if self.clear {
            if whole {
                self.canvas.fill(0);
            } else {
                // For a frame without alpha the `image` crate counts three bytes a pixel here, though there are four.
                let bytes = if has_alpha { 4 } else { 3 };
                let last = self.last;
                for y in last.y..last.y + last.height {
                    self.canvas[(last.x + y * self.width) * bytes..][..last.width * bytes].fill(0);
                }
            }
        }
        let rows = self.canvas[y * line..].chunks_exact_mut(line);
        for (row, new) in rows.zip(rgba.chunks_exact(width * 4)) {
            let row = &mut row[x * 4..][..width * 4];
            if info.blend && has_alpha {
                for (pixel, new) in row.as_chunks_mut::<4>().0.iter_mut().zip(new.as_chunks::<4>().0) {
                    blend(pixel, *new);
                }
            } else {
                row.copy_from_slice(new);
            }
        }
    }
}

/// The pixels of a frame, and whether it has alpha.
fn frame(chunks: &[u8], width: usize, height: usize) -> Option<(Vec<u8>, bool)> {
    let (kind, size) = chunk_header(chunks, 0)?;
    let next = 8 + size.checked_add(size & 1)?;
    if next > chunks.len() {
        return None;
    }
    let data = &chunks[8..8 + size];
    let (vp8, alpha) = match &kind {
        b"VP8 " => (data, None),
        b"ALPH" => {
            let (kind, more) = chunk_header(chunks, next)?;
            if &kind != b"VP8 " {
                return None;
            }
            (chunks.get(next + 8..(next + 8).checked_add(more)?)?, Some(data))
        }
        _ => return None,
    };
    let header = vp8::Header::read(vp8)?;
    if (header.width, header.height) != (width, height) {
        return None;
    }
    let alpha = match alpha {
        Some(alpha) => Some(alpha::decode(alpha, width, height)?),
        None => None,
    };
    Some((picture(header, alpha.as_deref())?, alpha.is_some()))
}

/// Draws a pixel over another, both with straight alpha, the way the `image` crate rounds it.
#[inline(always)]
fn blend(under: &mut [u8; 4], over: [u8; 4]) {
    let [.., alpha] = over;
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        // The factor below is a little under one.
        *under = [over[0].saturating_sub(1), over[1].saturating_sub(1), over[2].saturating_sub(1), 255];
        return;
    }
    let alpha = u32::from(alpha);
    let product = u32::from(under[3]) * (255 - alpha) + 128;
    let rest = (product + (product >> 8)) >> 8;
    let whole = alpha + rest;
    let factor = (1 << 24) / whole;
    for (under, over) in under[..3].iter_mut().zip(over) {
        *under = (((u32::from(over) * alpha + u32::from(*under) * rest) * factor) >> 24) as u8;
    }
    under[3] = whole as u8;
}
