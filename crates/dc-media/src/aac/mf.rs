//! The AAC decoder transform of Media Foundation (`CMSAACDecMFT`). It takes SBR for granted in a track of 24 kHz or
//! less and changes its output to the stored rate at the first packet without. It always holds one packet back.
#![allow(unsafe_code)]

use super::{Config, Format};
use crate::mfrt::Runtime;
use crate::{Error, Result};
use std::sync::{
    Mutex, PoisonError,
    mpsc::{Receiver, SyncSender, sync_channel},
};
use windows::Win32::{
    Media::MediaFoundation::*,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
};

fn unavailable(what: &str, error: impl std::fmt::Display) -> Error {
    Error::unavailable(format!("Media Foundation AAC decoder: {what}: {error}"))
}

fn failed(what: &str, error: impl std::fmt::Display) -> Error {
    Error::failed(format!("Media Foundation AAC decoder: {what}: {error}"))
}

/// What the decoder's thread is asked: to decode a packet, or without one to give what it held back. The samples go
/// to the end of the list, which goes back and forth so that it is not allocated anew.
type Request = (Option<Vec<u8>>, Vec<f32>);
type Reply = (Result<Format>, Vec<f32>);

/// The transform on a thread of its own, since its COM objects belong to the thread that made them and a sound moves
/// between threads. The thread ends when this is dropped.
pub(super) struct Decoder {
    format: Format,
    link: Mutex<(SyncSender<Request>, Receiver<Reply>)>,
}

impl Decoder {
    pub(super) fn open(config: &Config, first: &[u8]) -> Result<Self> {
        let (requests, inbox) = sync_channel::<Request>(1);
        let (outbox, replies) = sync_channel::<Reply>(1);
        let (config, first) = (config.clone(), first.to_vec());
        std::thread::Builder::new()
            .name("dc-media-aac".into())
            .spawn(move || {
                let opened = first_format(&config, &first)
                    .and_then(|format| Ok((Transform::open(&config)?, format)));
                let mut transform = match opened {
                    Ok((transform, format)) => {
                        let _ = outbox.send((Ok(format), Vec::new()));
                        transform
                    }
                    Err(error) => {
                        let _ = outbox.send((Err(error), Vec::new()));
                        return;
                    }
                };
                while let Ok((packet, mut samples)) = inbox.recv() {
                    let result = match packet {
                        Some(packet) => transform.decode(&packet, &mut samples),
                        None => transform.finish(&mut samples),
                    };
                    if outbox.send((result, samples)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| unavailable("thread", e))?;
        let (format, _) = replies.recv().map_err(|e| unavailable("thread", e))?;
        Ok(Self {
            format: format?,
            link: Mutex::new((requests, replies)),
        })
    }

    pub(super) fn format(&self) -> Format {
        self.format
    }

    pub(super) fn decode(&mut self, packet: &[u8], samples: &mut Vec<f32>) -> Result<Format> {
        self.ask(Some(packet.to_vec()), samples)
    }

    pub(super) fn finish(&mut self, samples: &mut Vec<f32>) -> Result<Format> {
        self.ask(None, samples)
    }

    fn ask(&mut self, packet: Option<Vec<u8>>, samples: &mut Vec<f32>) -> Result<Format> {
        let (requests, replies) = self.link.get_mut().unwrap_or_else(PoisonError::into_inner);
        requests
            .send((packet, std::mem::take(samples)))
            .map_err(|e| failed("thread", e))?;
        let (format, filled) = replies.recv().map_err(|e| failed("thread", e))?;
        *samples = filled;
        format
    }
}

/// The format of a track by one of its packets. Draining makes the transform give it at once, but loses the overlap
/// with the next packet, so this transform is of no more use.
fn first_format(config: &Config, packet: &[u8]) -> Result<Format> {
    let mut transform = Transform::open(config)?;
    let mut samples = Vec::new();
    transform.decode(packet, &mut samples)?;
    let format = transform.finish(&mut samples)?;
    if samples.is_empty() {
        return Err(failed("first packet", "no sound"));
    }
    Ok(format)
}

// Field order: the transform releases before the runtime shuts down.
struct Transform {
    transform: IMFTransform,
    format: Format,
    _runtime: Runtime,
}

impl Transform {
    fn open(config: &Config) -> Result<Self> {
        let runtime = Runtime::open()?;
        // What follows the WAVEFORMATEX in a HEAACWAVEINFO: payload type 0 (raw access units), profile and level not
        // given (0xfe), struct type 0 (an AudioSpecificConfig follows) and the reserved fields.
        let mut user_data = vec![0, 0, 0xfe, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        user_data.extend_from_slice(&config.specific);
        // SAFETY: plain COM and Media Foundation calls on the thread that started the runtime.
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CMSAACDecMFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| unavailable("create", e))?;
            let input = MFCreateMediaType().map_err(|e| unavailable("media type", e))?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .and_then(|()| input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC))
                .and_then(|()| input.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0))
                .and_then(|()| input.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0xfe))
                .and_then(|()| input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, config.rate))
                .and_then(|()| input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, config.channels))
                .and_then(|()| input.SetBlob(&MF_MT_USER_DATA, &user_data))
                .map_err(|e| unavailable("input format", e))?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| unavailable("input type", e))?;
            let format = choose_output(&transform)?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .and_then(|()| transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0))
                .map_err(|e| unavailable("start", e))?;
            Ok(Self {
                transform,
                format,
                _runtime: runtime,
            })
        }
    }

    fn decode(&mut self, packet: &[u8], samples: &mut Vec<f32>) -> Result<Format> {
        let input = sample_of(packet)?;
        // SAFETY: the sample is initialized and the transform lives on this thread.
        unsafe { self.transform.ProcessInput(0, &input, 0) }.map_err(|e| failed("packet", e))?;
        self.take(samples)?;
        Ok(self.format)
    }

    fn finish(&mut self, samples: &mut Vec<f32>) -> Result<Format> {
        // SAFETY: a plain call on this thread's transform.
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| failed("drain", e))?;
        self.take(samples)?;
        Ok(self.format)
    }

    fn take(&mut self, samples: &mut Vec<f32>) -> Result<()> {
        // SAFETY: every out-pointer refers to an initialized local; the output buffer has the size the transform asks
        // for, and the lock is balanced by the unlock.
        unsafe {
            loop {
                let info = self
                    .transform
                    .GetOutputStreamInfo(0)
                    .map_err(|e| failed("output info", e))?;
                let buffer = MFCreateMemoryBuffer(info.cbSize.max(8 * 4 * 2048))
                    .map_err(|e| failed("buffer", e))?;
                let sample = MFCreateSample().map_err(|e| failed("sample", e))?;
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| failed("add buffer", e))?;
                let mut output = [MFT_OUTPUT_DATA_BUFFER {
                    pSample: std::mem::ManuallyDrop::new(Some(sample)),
                    ..Default::default()
                }];
                let mut status = 0;
                let result = self.transform.ProcessOutput(0, &mut output, &mut status);
                let [output] = output;
                drop(std::mem::ManuallyDrop::into_inner(output.pSample));
                drop(std::mem::ManuallyDrop::into_inner(output.pEvents));
                match result {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.format = choose_output(&self.transform)?;
                        continue;
                    }
                    Err(e) => return Err(failed("output", e)),
                }
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer
                    .Lock(&mut data, None, Some(&mut length))
                    .map_err(|e| failed("lock", e))?;
                if !data.is_null() {
                    let bytes = std::slice::from_raw_parts(data, length as usize);
                    samples.extend(
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|&bytes| f32::from_le_bytes(bytes)),
                    );
                }
                buffer.Unlock().map_err(|e| failed("unlock", e))?;
            }
        }
    }
}

/// Sets the transform's own rate and channels as 32-bit float.
fn choose_output(transform: &IMFTransform) -> Result<Format> {
    // SAFETY: plain calls on a transform of this thread.
    unsafe {
        for index in 0.. {
            let kind = transform
                .GetOutputAvailableType(0, index)
                .map_err(|e| unavailable("no float output", e))?;
            if kind.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFAudioFormat_Float) {
                continue;
            }
            let number = |key| kind.GetUINT32(key).unwrap_or(0);
            let format = Format {
                rate: number(&MF_MT_AUDIO_SAMPLES_PER_SECOND),
                channels: number(&MF_MT_AUDIO_NUM_CHANNELS) as usize,
            };
            transform
                .SetOutputType(0, &kind, 0)
                .map_err(|e| unavailable("output type", e))?;
            return Ok(format);
        }
        Err(Error::unavailable(
            "Media Foundation AAC decoder: no output",
        ))
    }
}

fn sample_of(packet: &[u8]) -> Result<IMFSample> {
    let length = u32::try_from(packet.len()).map_err(|e| failed("size", e))?;
    // SAFETY: the buffer is as long as the packet; the lock is balanced by the unlock.
    unsafe {
        let buffer = MFCreateMemoryBuffer(length).map_err(|e| failed("buffer", e))?;
        let mut data = std::ptr::null_mut();
        buffer
            .Lock(&mut data, None, None)
            .map_err(|e| failed("lock", e))?;
        if !data.is_null() {
            std::ptr::copy_nonoverlapping(packet.as_ptr(), data, packet.len());
        }
        buffer.Unlock().map_err(|e| failed("unlock", e))?;
        buffer
            .SetCurrentLength(length)
            .map_err(|e| failed("length", e))?;
        let sample = MFCreateSample().map_err(|e| failed("sample", e))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| failed("add buffer", e))?;
        Ok(sample)
    }
}
