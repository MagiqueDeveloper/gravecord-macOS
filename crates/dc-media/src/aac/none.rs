//! No decoder on this platform.

use super::{Config, Format};
use crate::{Error, Result};

pub(super) enum Decoder {}

impl Decoder {
    pub(super) fn open(_: &Config, _: &[u8]) -> Result<Self> {
        Err(Error::Unsupported("HE-AAC decoding"))
    }

    pub(super) fn format(&self) -> Format {
        match *self {}
    }

    pub(super) fn decode(&mut self, _: &[u8], _: &mut Vec<f32>) -> Result<Format> {
        match *self {}
    }

    pub(super) fn finish(&mut self, _: &mut Vec<f32>) -> Result<Format> {
        match *self {}
    }
}
