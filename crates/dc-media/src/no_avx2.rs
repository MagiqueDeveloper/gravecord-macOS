//! `avx2.rs` for processors that never have it: there is no `Avx2`, so nothing here ever runs.

#[derive(Clone, Copy)]
pub(crate) enum Avx2 {}

type Columns<'a> = &'a [(usize, usize, usize)];

impl Avx2 {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn add_rows(self, _: &mut [f32], _: &[u8], _: &[f32]) {
        match self {}
    }

    pub fn add_columns(self, _: &mut [[u8; 4]], _: &[[f32; 4]], _: Columns, _: &[f32]) {
        match self {}
    }

    pub fn blend_pairs(self, _: &mut [i16], _: &mut [i16], _: &[u8], _: &[u8]) -> usize {
        match self {}
    }

    pub fn blend_plane(self, _: &mut [i16], _: &[u8], _: &[u8]) -> usize {
        match self {}
    }

    pub fn across(self, _: &[i16], _: &mut [i16], _: bool) -> usize {
        match self {}
    }

    pub fn colours(self, _: &mut [u8], _: &[u8], _: &[i16], _: &[i16], _: [i32; 6]) -> usize {
        match self {}
    }

    pub fn scale_across(self, _: &mut [[u16; 4]], _: &[[u8; 4]], _: &[(usize, usize, u16, u16)]) {
        match self {}
    }

    pub fn blend_rows(self, _: &mut [[u8; 4]], _: &[[u16; 4]], _: &[[u16; 4]], _: [u32; 2]) -> usize {
        match self {}
    }

    pub fn add_row(self, _: &mut [[u32; 4]], _: &[[u16; 4]], _: u32) -> usize {
        match self {}
    }

    pub fn round_sums(self, _: &mut [[u8; 4]], _: &[[u32; 4]]) -> usize {
        match self {}
    }

    pub fn luma(self, _: &mut [u8], _: &[[u8; 4]], _: [i32; 3]) -> usize {
        match self {}
    }

    pub fn chroma(self, _: &mut [u8], _: &[[u8; 4]], _: &[[u8; 4]], _: [i32; 3], _: [i32; 3]) -> usize {
        match self {}
    }

    pub fn average_rows(self, _: &mut [i16], _: &[u8], _: &[i16]) -> usize {
        match self {}
    }

    pub fn average_columns(self, _: &mut [[u8; 4]], _: &[i16], _: Columns, _: &[[i16; 2]]) {
        match self {}
    }

    pub fn add_bytes(self, _: &mut [u32], _: &[u8]) -> usize {
        match self {}
    }

    pub fn add_pairs(self, _: &mut [u32], _: &mut [u32], _: &[u8]) -> usize {
        match self {}
    }

    pub fn sums_before(self, _: &mut [u32]) -> (usize, u32) {
        match self {}
    }

    pub fn premultiply(self, _: &mut [[u8; 32]]) -> bool {
        match self {}
    }

    pub fn straighten(self, _: &mut [[u8; 32]]) {
        match self {}
    }

    pub fn means(self, _: &mut [i32], _: &[u32], _: [&[u32]; 2], _: &[f32], _: f32) -> usize {
        match self {}
    }

    pub fn limited_colours(self, _: &mut [[u8; 4]], _: &[i32], _: &[i32], _: &[i32], _: bool) -> usize {
        match self {}
    }
}
