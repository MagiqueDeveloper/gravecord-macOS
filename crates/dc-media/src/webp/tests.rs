//! Made-up files: a valid header around random bits, which give every mode, value and filter. The `image` crate has to
//! give the same picture for each one that is taken.

use super::*;

/// SplitMix64.
pub(crate) struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ mixed >> 31
    }

    pub fn below(&mut self, end: usize) -> usize {
        (((self.next() >> 32) * end as u64) >> 32) as usize
    }

    pub fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }

    /// Pixels like those of a picture: each near the last one, with a jump now and then.
    pub fn pixels(&mut self, out: &mut [u8]) {
        let reach = [2, 8, 40][self.below(3)];
        let mut last = self.next() as u8;
        for pixel in out {
            let step = self.below(2 * reach + 1) as i32 - reach as i32;
            last = if self.below(20) == 0 { self.next() as u8 } else { (i32::from(last) + step).clamp(0, 255) as u8 };
            *pixel = last;
        }
    }
}

/// The boolean encoder (RFC 6386, section 7.3).
struct Writer {
    out: Vec<u8>,
    range: u32,
    bottom: u32,
    left: u32,
}

impl Writer {
    fn put(&mut self, no: u8, yes: bool) {
        let split = 1 + (((self.range - 1) * u32::from(no)) >> 8);
        if yes {
            let (bottom, over) = self.bottom.overflowing_add(split);
            self.bottom = bottom;
            self.range -= split;
            if over {
                self.carry();
            }
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            if self.bottom >> 31 == 1 {
                self.carry();
            }
            self.bottom <<= 1;
            self.left -= 1;
            if self.left == 0 {
                self.out.push((self.bottom >> 24) as u8);
                self.bottom &= 0xff_ffff;
                self.left = 8;
            }
        }
    }

    fn carry(&mut self) {
        for byte in self.out.iter_mut().rev() {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    fn number(&mut self, bits: u32, value: usize) {
        for bit in (0..bits).rev() {
            self.put(128, value >> bit & 1 == 1);
        }
    }

    /// Yes or no, with a chance of one in `chances` for yes.
    fn flag(&mut self, random: &mut Random, chances: usize) -> bool {
        let yes = random.below(chances) == 0;
        self.put(128, yes);
        yes
    }

    fn signed(&mut self, random: &mut Random, bits: u32) {
        if self.flag(random, 2) {
            self.number(bits, random.below(1 << bits));
            self.flag(random, 2);
        }
    }
}

fn frame(random: &mut Random, width: usize, height: usize) -> Vec<u8> {
    let mut header = Writer { out: Vec::new(), range: 255, bottom: 0, left: 24 };
    header.number(2, 0);
    if header.flag(random, 2) {
        let numbered = header.flag(random, 2);
        if header.flag(random, 2) {
            header.flag(random, 2);
            (0..4).for_each(|_| header.signed(random, 7));
            (0..4).for_each(|_| header.signed(random, 6));
        }
        for _ in 0..if numbered { 3 } else { 0 } {
            if header.flag(random, 2) {
                header.number(8, random.below(256));
            }
        }
    }
    header.flag(random, 4);
    header.number(6, random.below(64));
    let sharpness = random.below(2) * random.below(8);
    header.number(3, sharpness);
    if header.flag(random, 2) && header.flag(random, 2) {
        (0..8).for_each(|_| header.signed(random, 6));
    }
    let parts = random.below(4);
    header.number(2, parts);
    let most = [30, 128][random.below(2)];
    header.number(7, random.below(most));
    (0..5).for_each(|_| header.signed(random, 4));
    header.number(1, 0);
    for update in tables::TOKEN_UPDATES.as_flattened().as_flattened().as_flattened() {
        let yes = random.below(400) == 0;
        header.put(*update, yes);
        if yes {
            header.number(8, 1 + random.below(255));
        }
    }
    if header.flag(random, 2) {
        header.number(8, random.below(256));
    }
    header.number(32, 0);
    let mut first = header.out;
    // What the encoder left open. From here on the bits are random.
    first.truncate(first.len() - 4);
    let macroblocks = width.div_ceil(16) * height.div_ceil(16);
    first.extend(random.bytes(macroblocks * 12 + 8));

    let mut out = (first.len() as u32 * 32).to_le_bytes()[..3].to_vec();
    out.extend([0x9d, 0x01, 0x2a]);
    out.extend((width as u16).to_le_bytes());
    out.extend((height as u16).to_le_bytes());
    out.extend(first);
    let parts = 1 << parts;
    let size = macroblocks.div_ceil(parts) * 700 + 40;
    for _ in 1..parts {
        out.extend(&(size as u32).to_le_bytes()[..3]);
    }
    out.extend(random.bytes(size * parts));
    out
}

/// Bits from the lowest up.
fn pack(numbers: &[(u32, usize)]) -> Vec<u8> {
    let mut out = Vec::new();
    let bits = numbers.iter().flat_map(|(bits, value)| (0..*bits).map(move |bit| value >> bit & 1));
    for (count, bit) in bits.enumerate() {
        if count % 8 == 0 {
            out.push(0);
        }
        *out.last_mut().unwrap() |= (bit as u8) << (count % 8);
    }
    out
}

/// A palette and random pixels, some of them as copies of earlier ones; or raw alpha.
fn alpha(random: &mut Random, width: usize, height: usize) -> Vec<u8> {
    let filter = (random.below(4) << 2) as u8;
    if random.below(4) == 0 {
        let mut out = vec![filter];
        out.extend(random.bytes(width * height));
        return out;
    }
    let colours = [1, 2, 3, 4, 9, 16, 17, 256][random.below(8)];
    let mut bits = vec![(1, 1), (2, 3), (8, colours - 1), (1, 0)];
    // Codes with two symbols of eight bits for each channel of the palette, and one for the distances.
    for _ in 0..4 {
        bits.extend([(3, 0b111), (8, random.below(256)), (8, random.below(256))]);
    }
    bits.extend([(4, 0b0001)]);
    bits.extend((0..4 * colours).map(|_| (1, random.below(2))));
    bits.extend([(1, 0), (1, 0), (1, 0)]);
    // Green: a code of eight bits for each of 240 values and 16 lengths of copies. The lengths of the codes are 8 or 0,
    // each with one bit.
    bits.extend([(1, 0), (4, 8)]);
    bits.extend([17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8].map(|length| (3, usize::from(length == 0 || length == 8))));
    bits.push((1, 0));
    bits.extend((0..280).map(|symbol| (1, usize::from(symbol < 240 || (256..272).contains(&symbol)))));
    // The other channels take no bits. The distances are one of two: the pixel above, the one to the left.
    bits.extend([(4, 0b0001); 3]);
    bits.extend([(3, 0b011), (1, 0), (8, 1)]);
    bits.extend((0..width * height / 2 + 8).map(|_| (32, random.next() as usize & 0xffff_ffff)));
    let mut out = vec![filter | 1];
    out.extend(pack(&bits));
    out
}

fn chunk(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend(name);
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out.resize(out.len().next_multiple_of(2), 0);
}

fn file(random: &mut Random, width: usize, height: usize) -> Vec<u8> {
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    if random.below(2) == 0 {
        let mut header = vec![16, 0, 0, 0];
        header.extend(&(width as u32 - 1).to_le_bytes()[..3]);
        header.extend(&(height as u32 - 1).to_le_bytes()[..3]);
        chunk(&mut out, b"VP8X", &header);
        chunk(&mut out, b"ALPH", &alpha(random, width, height));
    }
    chunk(&mut out, b"VP8 ", &frame(random, width, height));
    let size = out.len() as u32 - 8;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out
}

/// Whether the file was taken. Then the `image` crate has to give the same.
fn compare(file: &[u8]) -> bool {
    let Some(picture) = decode(file) else {
        return false;
    };
    let other = image::load_from_memory(file).expect("the image crate takes it too").to_rgba8();
    assert_eq!((picture.width, picture.height), other.dimensions());
    assert!(picture.rgba == other.into_raw());
    true
}

#[test]
fn made_up_files_give_the_same_picture_as_the_image_crate() {
    let mut random = Random(7);
    let (mut plain, mut with_alpha) = (0, 0);
    for _ in 0..1500 {
        let (width, height) = (1 + random.below(70), 1 + random.below(70));
        let file = file(&mut random, width, height);
        if compare(&file) {
            *(if &file[12..16] == b"VP8X" { &mut with_alpha } else { &mut plain }) += 1;
        }
    }
    assert!(plain > 400 && with_alpha > 200, "{plain} {with_alpha}");
}

#[test]
fn broken_files_give_nothing_or_the_same_picture() {
    let mut random = Random(8);
    for _ in 0..60 {
        let whole = file(&mut random, 40, 20);
        for _ in 0..20 {
            let mut broken = whole.clone();
            let end = [60, broken.len()][random.below(2)];
            let place = random.below(end);
            broken[place] ^= 1 << random.below(8);
            compare(&broken);
            broken.truncate(random.below(broken.len()));
            compare(&broken);
        }
    }
    assert!(decode(&[]).is_none());
}

#[test]
fn a_small_file_cannot_claim_a_huge_picture() {
    let mut file = file(&mut Random(9), 16, 16);
    let start = file.windows(3).position(|bytes| bytes == [0x9d, 0x01, 0x2a]).unwrap() + 3;
    file[start..start + 4].fill(0xff);
    let vp8 = &file[start - 6..];
    assert!(vp8::Header::read(vp8).is_none());
}

fn numbers(values: &[usize]) -> Vec<u8> {
    values.iter().flat_map(|value| (*value as u32).to_le_bytes().into_iter().take(3)).collect()
}

/// A file of up to six frames in any place, with and without alpha, drawn over the last ones or in their place.
fn animated_file(random: &mut Random) -> Vec<u8> {
    let (width, height) = (2 + random.below(50), 2 + random.below(50));
    let mut body = b"WEBP".to_vec();
    let mut header = vec![2 | (random.below(2) << 4) as u8, 0, 0, 0];
    header.extend(numbers(&[width - 1, height - 1]));
    chunk(&mut body, b"VP8X", &header);
    chunk(&mut body, b"ANIM", &[1, 2, 3, 4, 0, 0]);
    for _ in 0..1 + random.below(6) {
        let (mut x, mut y, mut wide, mut high) = (0, 0, width, height);
        if random.below(3) > 0 {
            (x, y) = (random.below(width / 2), random.below(height / 2));
            (wide, high) = (1 + random.below(width - 2 * x), 1 + random.below(height - 2 * y));
        }
        let mut one = numbers(&[x, y, wide - 1, high - 1, 10 + random.below(300)]);
        one.push(random.below(4) as u8);
        if random.below(2) == 0 {
            chunk(&mut one, b"ALPH", &alpha(random, wide, high));
        }
        chunk(&mut one, b"VP8 ", &frame(random, wide, high));
        chunk(&mut body, b"ANMF", &one);
    }
    let mut out = b"RIFF".to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// How many frames were taken. The `image` crate has to give the same ones, and as many when all were taken.
fn compare_frames(file: &[u8]) -> usize {
    use image::{AnimationDecoder as _, codecs::webp::WebPDecoder};
    let Some(mut ours) = Animation::new(file) else {
        return 0;
    };
    let mut theirs = WebPDecoder::new(std::io::Cursor::new(file)).expect("the image crate takes it too");
    theirs.set_background_color(image::Rgba([0; 4])).unwrap();
    let mut theirs = theirs.into_frames();
    let mut count = 0;
    loop {
        match ours.advance() {
            Next::Frame { rgba, delay } => {
                let other = theirs.next().unwrap().expect("the image crate reads this frame too");
                assert_eq!(other.delay().numer_denom_ms(), (delay, 1));
                assert_eq!(other.buffer().dimensions(), ours.size());
                assert!(other.into_buffer().into_raw() == rgba, "frame {count}");
                count += 1;
            }
            Next::End => {
                assert!(theirs.next().is_none());
                return count;
            }
            Next::Unknown => return count,
        }
    }
}

#[test]
fn made_up_animations_give_the_same_frames_as_the_image_crate() {
    let mut random = Random(21);
    let count: usize = (0..500).map(|_| compare_frames(&animated_file(&mut random))).sum();
    assert!(count > 700, "{count}");
}

#[test]
fn broken_animations_give_nothing_or_the_same_frames() {
    let mut random = Random(22);
    for _ in 0..80 {
        let whole = animated_file(&mut random);
        for _ in 0..12 {
            let mut broken = whole.clone();
            let end = [90, broken.len()][random.below(2)];
            let place = random.below(end);
            broken[place] ^= 1 << random.below(8);
            compare_frames(&broken);
            broken.truncate(random.below(broken.len()));
            compare_frames(&broken);
        }
    }
    assert!(Animation::new(&[][..]).is_none());
}
