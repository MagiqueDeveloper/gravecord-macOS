//! The boolean decoder of VP8 (RFC 6386, section 7).

/// Reads yes-or-no values with given probabilities. Behind the end it reads zeros: [`Self::ran_out`] tells.
#[derive(Clone, Copy)]
pub(super) struct Bits<'a> {
    data: &'a [u8],
    /// The next byte to load. Goes on counting behind the end.
    at: usize,
    /// The loaded bits, from the top.
    value: u64,
    /// 128 to 255.
    range: u32,
    /// How many bits are loaded beside the eight that the next value needs. Below 0: load first.
    spare: i32,
}

impl<'a> Bits<'a> {
    /// `None` for data that no encoder writes: what it starts with has to be below the range.
    pub fn new(data: &'a [u8]) -> Option<Self> {
        (data.first() != Some(&255)).then_some(Self { data, at: 0, value: 0, range: 255, spare: -8 })
    }

    /// Whether values were read that the data does not hold. The `image` crate allows one bit more than this in
    /// places, which only makes this one stricter.
    pub fn ran_out(&self) -> bool {
        self.at as i64 * 8 - 8 - i64::from(self.spare) > self.data.len() as i64 * 8
    }

    #[inline(always)]
    fn load(&mut self) {
        let kept = self.spare + 8;
        if let Some(next) = self.data.get(self.at..).and_then(|rest| rest.first_chunk::<8>()) {
            // The bits behind the 56 that are counted come again with the next load, the same ones.
            self.value |= u64::from_be_bytes(*next) >> kept;
            self.at += 7;
            self.spare += 56;
        } else {
            self.load_last(kept);
        }
    }

    #[cold]
    #[inline(never)]
    fn load_last(&mut self, kept: i32) {
        let next = u64::from(self.data.get(self.at).copied().unwrap_or(0));
        self.value &= !(u64::MAX >> kept);
        self.value |= next << (56 - kept);
        self.at += 1;
        self.spare += 8;
    }

    /// Whether the next value, which is no with a probability of `no` / 256, is yes.
    #[inline(always)]
    pub fn read(&mut self, no: u8) -> bool {
        if self.spare < 0 {
            self.load();
        }
        let split = 1 + (((self.range - 1) * u32::from(no)) >> 8);
        let border = u64::from(split) << 56;
        let yes = self.value >= border;
        if yes {
            self.value -= border;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - 24;
        self.range <<= shift;
        self.value <<= shift;
        self.spare -= shift as i32;
        yes
    }

    /// `value`, or `-value` when the next even chance says so. Nothing can foresee that one: it takes no jump.
    #[inline(always)]
    pub fn sign(&mut self, value: i32) -> i32 {
        if self.spare < 0 {
            self.load();
        }
        let split = (self.range + 1) >> 1;
        let border = u64::from(split) << 56;
        let yes = self.value >= border;
        self.value -= border & u64::from(yes).wrapping_neg();
        self.range = if yes { self.range - split } else { split };
        let shift = self.range.leading_zeros() - 24;
        self.range <<= shift;
        self.value <<= shift;
        self.spare -= shift as i32;
        let minus = -i32::from(yes);
        (value ^ minus) - minus
    }

    pub fn flag(&mut self) -> bool {
        self.read(128)
    }

    pub fn number(&mut self, bits: u32) -> i32 {
        (0..bits).fold(0, |number, _| number << 1 | i32::from(self.flag()))
    }

    /// 0, or a number of `bits` bits with a sign.
    pub fn signed(&mut self, bits: u32) -> i32 {
        if !self.flag() {
            return 0;
        }
        let number = self.number(bits);
        if self.flag() { -number } else { number }
    }
}
