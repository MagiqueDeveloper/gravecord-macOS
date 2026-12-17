//! Rewindable libopus decoder state for the clip editor. State lives only in this
//! process, for the life of an open clip. It never crosses library versions.
#![allow(unsafe_code)]

use libopus_sys::{opus_decode_float, opus_decoder_get_size, opus_decoder_init};
use std::mem::{MaybeUninit, size_of};

/// The current decoder, or an independent checkpoint taken between packets.
///
/// [Opus Decoder](https://opus-codec.org/docs/opus_api-1.5/group__opus__decoder.html)
/// documents that the state is contiguous and position
/// independent, a shallow copy suffices. The storage includes opaque padding.
/// Never read it as initialized Rust values, compare it or serialize it.
pub struct ClipOpusDecoder {
    storage: Box<[MaybeUninit<u128>]>,
}

// Copy opaque storage byte for byte, including any padding. The library
// explicitly permits snapshots between packets. Only the copy will be
// passed to a decoder, so readers can share a checkpoint through &self.
impl Clone for ClipOpusDecoder {
    fn clone(&self) -> Self {
        let mut storage = Box::<[u128]>::new_uninit_slice(self.storage.len());
        storage.copy_from_slice(&self.storage);
        Self { storage }
    }
}

impl ClipOpusDecoder {
    /// Clip tracks are always decoded at 48 kHz.
    pub fn new(stereo: bool) -> Option<Self> {
        let channels = if stereo { 2 } else { 1 };
        // SAFETY: accepts 1 or 2, returns the byte count for this libopus.
        let bytes = usize::try_from(unsafe { opus_decoder_get_size(channels) }).ok()?;
        if bytes == 0 {
            return None;
        }
        let mut storage = Box::<[u128]>::new_uninit_slice(bytes.div_ceil(size_of::<u128>()));
        // SAFETY: this private, aligned storage is at least the requested size.
        // Only expose a decoder after successful initialization. Caller-provided
        // storage needs no opus_decoder_destroy (that would call free).
        let rc = unsafe { opus_decoder_init(storage.as_mut_ptr().cast(), 48_000, channels) };
        (rc == 0).then_some(Self { storage })
    }

    /// Decode a packet of at most 20 ms into a stereo-sized scratch buffer.
    /// The returned length is per channel. Empty input requests loss concealment.
    pub fn decode(&mut self, packet: &[u8], frame: &mut [f32; 1920]) -> Option<usize> {
        let len = i32::try_from(packet.len()).ok()?;
        let data = if len == 0 {
            std::ptr::null()
        } else {
            packet.as_ptr()
        };
        // SAFETY: exclusive access to a valid initialized decoder, a packet
        // valid for len bytes (null requests PLC), and 960 frames for up to
        // two channels. libopus keeps none of the input or output pointers.
        let frames = unsafe {
            opus_decode_float(
                self.storage.as_mut_ptr().cast(),
                data,
                len,
                frame.as_mut_ptr(),
                960,
                0,
            )
        };
        usize::try_from(frames).ok().filter(|&n| n <= 960)
    }
}
