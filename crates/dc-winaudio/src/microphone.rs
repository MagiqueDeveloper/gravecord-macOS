//! A microphone without the processing Windows and the sound driver put on it (noise suppression, beam forming and
//! automatic gain of the driver's own): "Bypass System Audio Input Processing". Discord's voice module opens its
//! microphone the same way: `AudioClientProperties` with the category Other and `AUDCLNT_STREAMOPTIONS_RAW`, and again
//! without the option when the device refuses it. cpal has no way to ask for it, so the stream is opened here; the
//! caller falls back to cpal, which leaves the processing on, when this fails.
#![allow(unsafe_code)]

use crate::endpoints::{Com, EndpointWatch};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDCLNT_STREAMOPTIONS_RAW, AudioCategory_Other, AudioClientProperties, IAudioCaptureClient,
    IAudioClient2, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0, eCapture, eConsole,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::core::HSTRING;

/// What every stream delivers; Windows converts other devices' rates.
pub const RATE: u32 = 48_000;
const MAX_CHANNELS: u16 = 8;
/// Room for a late reader, in 100 ns units: 100 ms. The delay stays one device period.
const BUFFER: i64 = 1_000_000;
/// How long one wait for sound lasts before the default device is looked at again.
const WAIT_MS: u32 = 200;

/// An open microphone; dropping it closes it.
pub struct RawMicrophone {
    stop: Arc<AtomicBool>,
    event: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
    channels: usize,
}

impl RawMicrophone {
    /// Opens the endpoint with this id, or the system's default microphone, which it then follows. `sound` gets
    /// interleaved 48 kHz samples and their channel count on the stream's own thread; `lost` is called once when the
    /// device goes away.
    pub fn open(
        endpoint: Option<String>,
        mut sound: impl FnMut(&[f32], usize) + Send + 'static,
        lost: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        // SAFETY: plain event creation; the handle is owned from here on.
        let event = unsafe {
            let event = CreateEventW(None, false, false, None).map_err(at("event"))?;
            Arc::new(OwnedHandle::from_raw_handle(event.0))
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (started, ready) = mpsc::sync_channel(1);
        let (thread_stop, thread_event) = (stop.clone(), event.clone());
        let thread = std::thread::Builder::new()
            .name("dc-voice-raw-microphone".into())
            .spawn(move || {
                let mut started = Some(started);
                let result = run(
                    endpoint.as_deref(),
                    &thread_stop,
                    &thread_event,
                    &mut sound,
                    &mut started,
                );
                let Err(error) = result else { return };
                match started {
                    // It never ran: the caller hears why and opens the device another way.
                    Some(started) => drop(started.send(Err(error))),
                    None => {
                        tracing::debug!("raw microphone lost: {error}");
                        lost();
                    }
                }
            })
            .map_err(|error| format!("thread: {error}"))?;
        // Owned before the wait, so a thread that failed is joined.
        let mut microphone = Self {
            stop,
            event,
            thread: Some(thread),
            channels: 0,
        };
        microphone.channels = ready
            .recv()
            .map_err(|_| "the thread ended".to_owned())??;
        Ok(microphone)
    }

    /// The channels it opened with; a default that moved may have others.
    pub fn channels(&self) -> usize {
        self.channels
    }
}

impl Drop for RawMicrophone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // SAFETY: the event is open; this only wakes the thread.
        let _ = unsafe { SetEvent(handle(&self.event)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(event: &OwnedHandle) -> HANDLE {
    HANDLE(event.as_raw_handle())
}

fn at(step: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |error| format!("{step}: {error}")
}

/// Why the packets of one stream ended.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Stopped,
    /// Another microphone is the default now.
    DefaultMoved,
}

type Started = Option<mpsc::SyncSender<Result<usize, String>>>;

fn run(
    endpoint: Option<&str>,
    stop: &AtomicBool,
    event: &OwnedHandle,
    sound: &mut dyn FnMut(&[f32], usize),
    started: &mut Started,
) -> Result<(), String> {
    let _com = Com::start()?;
    // SAFETY: COM is up on this thread for as long as the interfaces below live.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(at("device enumerator"))?;
    // A default microphone is followed; a chosen one stays until it is gone.
    let moved = Arc::new(AtomicBool::new(false));
    let _watch = match endpoint {
        Some(_) => None,
        None => {
            let moved = moved.clone();
            EndpointWatch::new(move || moved.store(true, Ordering::Release)).ok()
        }
    };
    loop {
        let id = match endpoint {
            Some(id) => id.to_owned(),
            None => default_id(&enumerator)?,
        };
        let stream = Stream::open(&enumerator, &id, event)?;
        if let Some(started) = started.take() {
            let _ = started.send(Ok(stream.channels));
        }
        let end = stream.packets(stop, event, sound, || {
            moved.swap(false, Ordering::AcqRel)
                && default_id(&enumerator).is_ok_and(|default| default != id)
        });
        match end {
            Ok(End::Stopped) => return Ok(()),
            Ok(End::DefaultMoved) => tracing::debug!("raw microphone follows the new default"),
            // The device went away, and Windows may already have another default.
            Err(_)
                if endpoint.is_none()
                    && default_id(&enumerator).is_ok_and(|default| default != id) => {}
            Err(error) => return Err(error),
        }
    }
}

fn default_id(enumerator: &IMMDeviceEnumerator) -> Result<String, String> {
    // SAFETY: plain queries; the id's memory is freed after it was copied.
    unsafe {
        let device = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .map_err(at("default microphone"))?;
        let id = device.GetId().map_err(at("endpoint id"))?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0 as *const _));
        text.map_err(|error| format!("endpoint id: {error}"))
    }
}

/// 48 kHz float with the device's own channels, which is all the shared engine takes.
fn wanted(channels: u16, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let frame = channels * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

struct Stream {
    client: IAudioClient2,
    capture: IAudioCaptureClient,
    channels: usize,
}

impl Stream {
    fn open(
        enumerator: &IMMDeviceEnumerator,
        id: &str,
        event: &OwnedHandle,
    ) -> Result<Self, String> {
        // SAFETY: the structures outlive the calls that read them, the mix format is freed after its fields were
        // copied, and the event outlives the stream (`run` borrows it for longer).
        unsafe {
            let device = enumerator
                .GetDevice(&HSTRING::from(id))
                .map_err(at("device"))?;
            let client: IAudioClient2 =
                device.Activate(CLSCTX_ALL, None).map_err(at("activate"))?;
            client
                .SetClientProperties(&AudioClientProperties {
                    cbSize: size_of::<AudioClientProperties>() as u32,
                    bIsOffload: false.into(),
                    eCategory: AudioCategory_Other,
                    Options: AUDCLNT_STREAMOPTIONS_RAW,
                })
                .map_err(at("raw mode"))?;
            // Asked after the raw mode was set: the raw stream may have other channels than the processed one.
            let mix = client.GetMixFormat().map_err(at("mix format"))?;
            let format = mix.read_unaligned();
            let (tag, extra, channels) = (format.wFormatTag, format.cbSize, format.nChannels);
            let mask = if u32::from(tag) == WAVE_FORMAT_EXTENSIBLE && extra >= 22 {
                mix.cast::<WAVEFORMATEXTENSIBLE>()
                    .read_unaligned()
                    .dwChannelMask
            } else {
                0
            };
            CoTaskMemFree(Some(mix as *const _));
            if !(1..=MAX_CHANNELS).contains(&channels) {
                return Err(format!("{channels} channels"));
            }
            let format = wanted(channels, mask);
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    BUFFER,
                    0,
                    (&raw const format).cast(),
                    None,
                )
                .map_err(at("initialize"))?;
            client
                .SetEventHandle(handle(event))
                .map_err(at("event handle"))?;
            let capture: IAudioCaptureClient = client.GetService().map_err(at("capture client"))?;
            client.Start().map_err(at("start"))?;
            Ok(Self {
                client,
                capture,
                channels: usize::from(channels),
            })
        }
    }

    fn packets(
        &self,
        stop: &AtomicBool,
        event: &OwnedHandle,
        sound: &mut dyn FnMut(&[f32], usize),
        mut moved: impl FnMut() -> bool,
    ) -> Result<End, String> {
        let mut silence = Vec::new();
        loop {
            // SAFETY: the event is open for the whole loop.
            if unsafe { WaitForSingleObject(handle(event), WAIT_MS) } == WAIT_FAILED {
                return Err("the wait for sound failed".to_owned());
            }
            if stop.load(Ordering::Acquire) {
                return Ok(End::Stopped);
            }
            if moved() {
                return Ok(End::DefaultMoved);
            }
            loop {
                // SAFETY: each packet is read between its GetBuffer and ReleaseBuffer, for the frames it says it has;
                // the samples are 32-bit floats, as the stream was initialised.
                unsafe {
                    if self.capture.GetNextPacketSize().map_err(at("packet"))? == 0 {
                        break;
                    }
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    self.capture
                        .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                        .map_err(at("buffer"))?;
                    let samples = frames as usize * self.channels;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        silence.clear();
                        silence.resize(samples, 0.0);
                        sound(&silence, self.channels);
                    } else {
                        sound(
                            std::slice::from_raw_parts(data.cast::<f32>(), samples),
                            self.channels,
                        );
                    }
                    self.capture
                        .ReleaseBuffer(frames)
                        .map_err(at("release buffer"))?;
                }
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: stops the stream started in `open`.
        let _ = unsafe { self.client.Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_48_khz_float_with_the_devices_channels() {
        let format = wanted(2, 3);
        // The structure is packed: its fields are copied out before they are compared.
        let (tag, channels, rate, bytes, align, extra, mask) = (
            format.Format.wFormatTag,
            format.Format.nChannels,
            format.Format.nSamplesPerSec,
            format.Format.nAvgBytesPerSec,
            format.Format.nBlockAlign,
            format.Format.cbSize,
            format.dwChannelMask,
        );
        assert_eq!((tag, channels, rate), (0xFFFE, 2, 48_000));
        assert_eq!((bytes, align, extra, mask), (384_000, 8, 22, 3));
    }

    /// No device is opened: an endpoint that does not exist is refused, and the caller is told instead of waiting.
    #[test]
    fn a_microphone_that_does_not_exist_is_refused() {
        let opened = RawMicrophone::open(
            Some("{0.0.1.00000000}.{00000000-0000-0000-0000-000000000000}".to_owned()),
            |_, _| panic!("no sound can come"),
            || panic!("it never ran, so it cannot be lost"),
        );
        assert!(opened.is_err());
    }
}
