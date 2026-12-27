//! The alpha chunk of a lossy picture: raw, or packed like a lossless picture whose green is the alpha. Of the packed
//! ones only those are read that are a palette or nothing special, as nearly all are.

/// The largest number of bits of a code.
const LONGEST: usize = 15;
/// Codes up to this many bits are found in one step.
const QUICK: usize = 8;

/// Bits from the lowest up, loaded in the same steps as in image-webp: it refuses a file whose next value needs more
/// than one load gives, and so does this.
struct Bits<'a> {
    data: &'a [u8],
    value: u64,
    count: u32,
}

impl Bits<'_> {
    #[inline(always)]
    fn load(&mut self) {
        if let Some(next) = self.data.first_chunk::<8>() {
            self.value |= u64::from_le_bytes(*next) << self.count;
            self.data = &self.data[(63 - self.count as usize) / 8..];
            self.count |= 56;
        } else {
            while self.count < 56
                && let Some((next, rest)) = self.data.split_first()
            {
                self.value |= u64::from(*next) << self.count;
                self.count += 8;
                self.data = rest;
            }
        }
    }

    #[inline(always)]
    fn skip(&mut self, count: u32) -> Option<()> {
        self.count = self.count.checked_sub(count)?;
        self.value >>= count;
        Some(())
    }

    /// The next bits, without loading.
    #[inline(always)]
    fn take(&mut self, count: u32) -> Option<usize> {
        let value = self.value & ((1 << count) - 1);
        self.skip(count)?;
        Some(value as usize)
    }

    fn number(&mut self, count: u32) -> Option<usize> {
        if self.count < count {
            self.load();
        }
        self.take(count)
    }
}

/// The codes of an alphabet.
enum Codes {
    /// One symbol, which takes no bits.
    One(u16),
    Many(Box<Table>),
}

struct Table {
    /// By the next bits: the symbol and, above it, the length of its code. 0 when that is longer than the index.
    quick: [u16; 1 << QUICK],
    /// The symbols with longer codes, in the order of their codes.
    symbols: Vec<u16>,
    /// By length: the first code, and where in `symbols` its symbol is.
    long: [(u32, u32, usize); LONGEST + 1],
}

const LENGTH: u32 = 12;

impl Codes {
    /// From the length of each symbol's code. `None` when the codes leave gaps or run into each other.
    fn new(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u32; LONGEST + 1];
        for length in lengths {
            counts[usize::from(*length & 15)] += 1;
        }
        counts[0] = 0;
        match counts.iter().sum::<u32>() {
            0 => return None,
            1 => return Some(Self::One(lengths.iter().position(|length| *length > 0)? as u16)),
            _ => {}
        }
        let mut table = Box::new(Table {
            quick: [0; 1 << QUICK],
            symbols: Vec::new(),
            long: [(0, 0, 0); LONGEST + 1],
        });
        let mut code = 0u32;
        let mut next = [0; LONGEST + 1];
        let mut long = 0;
        for length in 1..=LONGEST {
            code = (code + counts[length - 1]) << 1;
            next[length] = code;
            if length > QUICK {
                table.long[length] = (code, counts[length], long);
                long += counts[length] as usize;
            }
        }
        if code + counts[LONGEST] != 1 << LONGEST {
            return None;
        }
        table.symbols = vec![0; long];
        for (symbol, length) in lengths.iter().enumerate().filter(|(_, length)| **length > 0) {
            let length = usize::from(*length);
            let code = next[length];
            next[length] += 1;
            if length <= QUICK {
                let first = (code.reverse_bits() >> (32 - length)) as usize;
                for entry in table.quick[first..].iter_mut().step_by(1 << length) {
                    *entry = (length << LENGTH | symbol) as u16;
                }
            } else {
                let (first, _, start) = table.long[length];
                table.symbols[start + (code - first) as usize] = symbol as u16;
            }
        }
        Some(Self::Many(table))
    }

    /// The next symbol from the loaded bits.
    #[inline(always)]
    fn read(&self, bits: &mut Bits) -> Option<usize> {
        let table = match self {
            Self::One(symbol) => return Some(usize::from(*symbol)),
            Self::Many(table) => table,
        };
        let entry = table.quick[bits.value as usize & ((1 << QUICK) - 1)];
        if entry > 0 {
            bits.skip(u32::from(entry >> LENGTH))?;
            return Some(usize::from(entry & ((1 << LENGTH) - 1)));
        }
        table.read_long(bits)
    }
}

impl Table {
    #[inline(never)]
    fn read_long(&self, bits: &mut Bits) -> Option<usize> {
        let mut code = 0;
        for length in 1..=LONGEST {
            code = code << 1 | (bits.value >> (length - 1)) as u32 & 1;
            let (first, count, start) = self.long[length];
            if count > 0 && code >= first && code - first < count {
                bits.skip(length as u32)?;
                return Some(usize::from(self.symbols[start + (code - first) as usize]));
            }
        }
        None
    }
}

const LENGTH_ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn read_codes(bits: &mut Bits, symbols: usize) -> Option<Codes> {
    if bits.number(1)? == 1 {
        let two = bits.number(1)? == 1;
        let wide = bits.number(1)? as u32;
        let first = bits.number(1 + 7 * wide)?;
        let second = if two { Some(bits.number(8)?) } else { None };
        if first >= symbols || second.is_some_and(|second| second >= symbols) {
            return None;
        }
        let Some(second) = second else {
            return Some(Codes::One(first as u16));
        };
        let quick = std::array::from_fn(|bits| (1 << LENGTH | if bits % 2 == 0 { first } else { second }) as u16);
        return Some(Codes::Many(Box::new(Table {
            quick,
            symbols: Vec::new(),
            long: [(0, 0, 0); LONGEST + 1],
        })));
    }
    let mut lengths = [0; 19];
    let count = 4 + bits.number(4)?;
    for place in LENGTH_ORDER.iter().take(count) {
        lengths[*place] = bits.number(3)? as u8;
    }
    let codes = Codes::new(&lengths)?;
    let mut left = symbols;
    if bits.number(1)? == 1 {
        let size = 2 + 2 * bits.number(3)? as u32;
        left = 2 + bits.number(size)?;
        if left > symbols {
            return None;
        }
    }
    let mut lengths = Vec::with_capacity(symbols);
    let mut last = 8;
    while lengths.len() < symbols && left > 0 {
        left -= 1;
        bits.load();
        let (length, times) = match codes.read(bits)? {
            16 => (last, 3 + bits.number(2)?),
            17 => (0, 3 + bits.number(3)?),
            18 => (0, 11 + bits.number(7)?),
            length => {
                let length = length as u8;
                if length > 0 {
                    last = length;
                }
                (length, 1)
            }
        };
        if lengths.len() + times > symbols {
            return None;
        }
        lengths.extend(std::iter::repeat_n(length, times));
    }
    Codes::new(&lengths)
}

/// The places that short distances stand for: columns to the left and rows up.
const NEAR: [(i8, u8); 120] = [
    (0, 1), (1, 0), (1, 1), (-1, 1), (0, 2), (2, 0), (1, 2), (-1, 2), (2, 1), (-2, 1), (2, 2), (-2, 2), (0, 3), (3, 0),
    (1, 3), (-1, 3), (3, 1), (-3, 1), (2, 3), (-2, 3), (3, 2), (-3, 2), (0, 4), (4, 0), (1, 4), (-1, 4), (4, 1),
    (-4, 1), (3, 3), (-3, 3), (2, 4), (-2, 4), (4, 2), (-4, 2), (0, 5), (3, 4), (-3, 4), (4, 3), (-4, 3), (5, 0),
    (1, 5), (-1, 5), (5, 1), (-5, 1), (2, 5), (-2, 5), (5, 2), (-5, 2), (4, 4), (-4, 4), (3, 5), (-3, 5), (5, 3),
    (-5, 3), (0, 6), (6, 0), (1, 6), (-1, 6), (6, 1), (-6, 1), (2, 6), (-2, 6), (6, 2), (-6, 2), (4, 5), (-4, 5),
    (5, 4), (-5, 4), (3, 6), (-3, 6), (6, 3), (-6, 3), (0, 7), (7, 0), (1, 7), (-1, 7), (5, 5), (-5, 5), (7, 1),
    (-7, 1), (4, 6), (-4, 6), (6, 4), (-6, 4), (2, 7), (-2, 7), (7, 2), (-7, 2), (3, 7), (-3, 7), (7, 3), (-7, 3),
    (5, 6), (-5, 6), (6, 5), (-6, 5), (8, 0), (4, 7), (-4, 7), (7, 4), (-7, 4), (8, 1), (8, 2), (6, 6), (-6, 6),
    (8, 3), (5, 7), (-5, 7), (7, 5), (-7, 5), (8, 4), (6, 7), (-6, 7), (7, 6), (-7, 6), (8, 5), (7, 7), (-7, 7),
    (8, 6), (8, 7),
];

/// The number a length or distance symbol starts, from the loaded bits.
#[inline(always)]
fn read_span(bits: &mut Bits, symbol: usize) -> Option<usize> {
    if symbol < 4 {
        return Some(symbol + 1);
    }
    let more = (symbol as u32 - 2) >> 1;
    Some(((2 + (symbol & 1)) << more) + bits.take(more)? + 1)
}

/// One picture of `width` columns, only its green. `None` for one that remembers colours.
fn read_green(bits: &mut Bits, width: usize, height: usize, whole: bool) -> Option<Vec<u8>> {
    if bits.number(1)? == 1 {
        return None;
    }
    // Different codes for different parts.
    if whole && bits.number(1)? == 1 {
        return None;
    }
    let mut codes = [const { None }; 5];
    for (codes, symbols) in codes.iter_mut().zip([256 + 24, 256, 256, 256, 40]) {
        *codes = Some(read_codes(bits, symbols)?);
    }
    let [Some(green), Some(red), Some(blue), Some(alpha), Some(distances)] = &codes else {
        return None;
    };
    let count = width * height;
    if let [Codes::One(value @ 0..256), Codes::One(_), Codes::One(_), Codes::One(_)] = [green, red, blue, alpha] {
        return Some(vec![*value as u8; count]);
    }
    let plain = matches!([red, blue, alpha], [Codes::One(_), Codes::One(_), Codes::One(_)]);
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        bits.load();
        let symbol = green.read(bits)?;
        if symbol < 256 {
            if !plain {
                red.read(bits)?;
                blue.read(bits)?;
                if bits.count < 15 {
                    bits.load();
                }
                alpha.read(bits)?;
            }
            out.push(symbol as u8);
            continue;
        }
        let length = read_span(bits, symbol - 256)?;
        let distance = distances.read(bits)?;
        let distance = read_span(bits, distance)?;
        let distance = match NEAR.get(distance - 1) {
            Some((left, up)) => (isize::from(*left) + isize::from(*up) * width as isize).max(1) as usize,
            None => distance - NEAR.len(),
        };
        let start = out.len().checked_sub(distance)?;
        if count - out.len() < length {
            return None;
        }
        if distance == 1 {
            out.resize(out.len() + length, out[start]);
        } else if distance >= length {
            out.extend_from_within(start..start + length);
        } else {
            for index in start..start + length {
                out.push(out[index]);
            }
        }
    }
    Some(out)
}

fn unpack(data: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut bits = Bits { data, value: 0, count: 0 };
    if bits.number(1)? == 0 {
        return read_green(&mut bits, width, height, true);
    }
    // Only a palette, and nothing else before the picture.
    if bits.number(2)? != 3 {
        return None;
    }
    let colours = bits.number(8)? + 1;
    let steps = read_green(&mut bits, colours, 1, false)?;
    let mut palette = [0; 256];
    let mut colour = 0u8;
    for (place, step) in palette.iter_mut().zip(steps) {
        colour = colour.wrapping_add(step);
        *place = colour;
    }
    if bits.number(1)? == 1 {
        return None;
    }
    // Several pixels in one value when the palette is small.
    let size = match colours {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    };
    let together = 8 / size;
    let packed = width.div_ceil(together);
    let mut out = read_green(&mut bits, packed, height, true)?;
    if size == 8 {
        for pixel in &mut out {
            *pixel = palette[usize::from(*pixel)];
        }
        return Some(out);
    }
    let mut pixels = vec![0; width * height];
    for (row, packed) in pixels.chunks_exact_mut(width).zip(out.chunks_exact(packed)) {
        for (pixels, packed) in row.chunks_mut(together).zip(packed) {
            let mut packed = usize::from(*packed);
            for pixel in pixels {
                *pixel = palette[packed & ((1 << size) - 1)];
                packed >>= size;
            }
        }
    }
    Some(pixels)
}

/// The alpha of every pixel. `None` when the caller has to use the `image` crate.
pub(super) fn decode(chunk: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let (info, data) = chunk.split_first()?;
    if info >> 4 & 3 > 1 {
        return None;
    }
    let mut alpha = match info & 3 {
        0 => data.get(..width * height)?.to_vec(),
        1 => unpack(data, width, height)?,
        _ => return None,
    };
    match info >> 2 & 3 {
        0 => {}
        filter => add_steps(&mut alpha, width, filter),
    }
    Some(alpha)
}

/// Every pixel holds the step from the one to its left (1), the one above (2) or a mean of the edge (3).
fn add_steps(alpha: &mut [u8], width: usize, filter: u8) {
    let (first, mut rest) = alpha.split_at_mut(width);
    let mut last = 0u8;
    for pixel in &mut *first {
        last = last.wrapping_add(*pixel);
        *pixel = last;
    }
    let mut above = first;
    while !rest.is_empty() {
        let (row, next) = rest.split_at_mut(width);
        let mut left = above[0];
        let mut corner = above[0];
        for (pixel, above) in row.iter_mut().zip(&*above) {
            let guess = match filter {
                1 => left,
                2 => *above,
                _ => (i16::from(left) + i16::from(*above) - i16::from(corner)).clamp(0, 255) as u8,
            };
            *pixel = pixel.wrapping_add(guess);
            (left, corner) = (*pixel, *above);
        }
        (above, rest) = (row, next);
    }
}
