//! The platform's decoder for AAC tracks with SBR and Parametric Stereo (HE-AAC): Media Foundation's on Windows,
//! GStreamer's on Linux. Both decode in software, in this process.

use crate::Result;

#[cfg(target_os = "linux")]
mod gst;
#[cfg(target_os = "linux")]
use gst as platform;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
use mf as platform;
#[cfg(not(any(windows, target_os = "linux")))]
mod none;
#[cfg(not(any(windows, target_os = "linux")))]
use none as platform;

/// What a track's packets are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The AudioSpecificConfig.
    pub specific: Vec<u8>,
    /// The rate and the channels it stores, before SBR and Parametric Stereo.
    pub rate: u32,
    pub channels: u32,
}

/// What a decoder makes of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
}

/// A decoder of raw AAC packets.
pub struct Decoder(platform::Decoder);

impl Decoder {
    /// Opens a decoder for the track, which `first` is a packet of. It is decoded to see its format, and still has to
    /// be given to [`Self::decode`].
    pub fn open(config: &Config, first: &[u8]) -> Result<Self> {
        platform::Decoder::open(config, first).map(Self)
    }

    /// The format of the packet [`Self::open`] got.
    pub fn format(&self) -> Format {
        self.0.format()
    }

    /// Adds interleaved samples to `samples`: those of `packet`, or of the one before while the decoder holds one back
    /// (none, then, for the first).
    pub fn decode(&mut self, packet: &[u8], samples: &mut Vec<f32>) -> Result<Format> {
        self.0.decode(packet, samples)
    }

    /// Adds the samples still held back after the last packet.
    pub fn finish(&mut self, samples: &mut Vec<f32>) -> Result<Format> {
        self.0.finish(samples)
    }
}
