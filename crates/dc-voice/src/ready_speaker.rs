//! A stream on the default speaker that stays open while a short sound has to be heard at once: push to talk going
//! down and up in a call. Without it every sound opens a stream of its own, which takes a while, longer still behind a
//! game, and a speaker that slept in between swallows the start of a sound this short.
//!
//! The official client's UI sounds are the browser's, whose audio output stays open in the same way.
use crate::audio::{Beat, id_of, is_fatal, output_config, prefs};
use crate::sound::{Decoded, Handle, gain_with_multiplier, render};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// A longer sound gets a stream of its own: it is rendered whole on the thread that asks.
const LONGEST: Duration = Duration::from_secs(2);
/// How often the open stream is looked at.
const TURN: Duration = Duration::from_millis(250);
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A sound that still plays when the stream is no longer wanted may end, for this long at most.
const LINGER: Duration = Duration::from_secs(3);

struct Voice {
    samples: Vec<f32>,
    position: usize,
    handle: Handle,
}

impl Voice {
    fn is_over(&self) -> bool {
        self.handle.is_stopped() || self.position >= self.samples.len()
    }
}

/// The open stream: what plays on it, and how it is doing.
struct Line {
    rate: u32,
    channels: usize,
    voices: Mutex<Vec<Voice>>,
    /// The calls the device made for sound.
    beats: AtomicU64,
    failed: AtomicBool,
}

impl Line {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            channels,
            voices: Mutex::new(Vec::with_capacity(16)),
            beats: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        }
    }

    fn voices(&self) -> MutexGuard<'_, Vec<Voice>> {
        self.voices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, sound: &Decoded, gain: f32, handle: &Handle) {
        let samples = render(sound, self.rate, self.channels, gain);
        self.voices().push(Voice {
            samples,
            position: 0,
            handle: handle.clone(),
        });
    }

    /// The next stretch of everything that plays. Nothing is freed here, on the device's thread: see [`Self::clear`].
    fn fill<T: cpal::Sample + cpal::FromSample<f32>>(&self, out: &mut [T]) {
        self.beats.fetch_add(1, Ordering::AcqRel);
        let mut voices = self.voices();
        if voices.iter().all(Voice::is_over) {
            out.fill(T::from_sample(0.0));
            return;
        }
        for (index, slot) in out.iter_mut().enumerate() {
            let sum: f32 = voices
                .iter()
                .filter(|voice| !voice.handle.is_stopped())
                .filter_map(|voice| {
                    let sample = voice.samples.get(voice.position + index)?;
                    Some(sample * voice.handle.live_gain())
                })
                .sum();
            *slot = T::from_sample(sum.clamp(-1.0, 1.0));
        }
        for voice in voices.iter_mut() {
            voice.position = voice.position.saturating_add(out.len());
        }
    }

    /// Takes out the sounds that are over; whether any still plays.
    fn clear(&self) -> bool {
        let over: Vec<Voice> = self.voices().extract_if(.., |voice| voice.is_over()).collect();
        for voice in &over {
            voice.handle.finish();
        }
        !self.voices().is_empty()
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        for voice in self.voices().iter() {
            voice.handle.finish();
        }
    }
}

#[derive(Default)]
struct State {
    wanted: bool,
    running: bool,
    /// The stream sounds go to, while one is open.
    line: Option<Arc<Line>>,
}

static STATE: Mutex<State> = Mutex::new(State {
    wanted: false,
    running: false,
    line: None,
});
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens the stream and keeps it open, or lets go of it. Returns at once.
pub fn keep_ready(on: bool) {
    let mut state = state();
    if state.wanted == on {
        return;
    }
    state.wanted = on;
    CHANGED.notify_all();
    if on && !state.running {
        state.running = std::thread::Builder::new()
            .name("dc-voice-ready".into())
            .spawn(run)
            .is_ok();
    }
}

/// Plays `sound` on the open stream. False when there is none, or the sound is too long for it.
pub(crate) fn play(sound: &Decoded, volume: f32, multiplier: f32, handle: &Handle) -> bool {
    // Held to the end, so that no sound reaches a stream that was just given up.
    let state = state();
    let Some(line) = &state.line else {
        return false;
    };
    if sound.duration() > LONGEST || line.failed.load(Ordering::Acquire) {
        return false;
    }
    let gain = gain_with_multiplier(prefs().output_gain(), volume, multiplier);
    line.add(sound, gain, handle);
    true
}

fn run() {
    let mut retry = RETRY_MIN;
    loop {
        let opened = open();
        let wait = match opened {
            Ok((stream, line, device)) => {
                state().line = Some(line.clone());
                let failed = watch(&line, device);
                state().line = None;
                drop(stream);
                line.clear();
                if !failed {
                    retry = RETRY_MIN;
                    Duration::ZERO
                } else if line.beats.load(Ordering::Acquire) > 0 {
                    retry = RETRY_MIN;
                    TURN
                } else {
                    retry
                }
            }
            Err(error) => {
                debug!("no speaker is kept ready for short sounds: {error}");
                retry
            }
        };
        let mut state = state();
        let until = Instant::now() + wait;
        while state.wanted {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = CHANGED
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        if !state.wanted {
            state.running = false;
            return;
        }
        if wait == retry {
            retry = (retry * 2).min(RETRY_MAX);
        }
    }
}

/// Looks after the open stream until it is no longer wanted (false) or has to be opened again (true).
fn watch(line: &Line, device: Option<String>) -> bool {
    let mut beat = Beat::new(Instant::now());
    let mut changes = crate::devices::changes();
    loop {
        let wanted = {
            let mut state = state();
            if state.wanted {
                state = CHANGED
                    .wait_timeout(state, TURN)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if !state.wanted {
                // The next sound opens a stream of its own; what plays here may end.
                state.line = None;
            }
            state.wanted
        };
        let playing = line.clear();
        if line.failed.load(Ordering::Acquire) {
            return true;
        }
        if !wanted {
            let began = Instant::now();
            while playing && line.clear() && began.elapsed() < LINGER {
                std::thread::sleep(Duration::from_millis(20));
            }
            // The last of it is still in the device's buffer.
            std::thread::sleep(Duration::from_millis(120));
            return false;
        }
        if beat.stalled(line.beats.load(Ordering::Acquire), Instant::now()) {
            warn!("the speaker kept ready stopped asking for sound; reopening it");
            return true;
        }
        let now = crate::devices::changes();
        if std::mem::replace(&mut changes, now) != now
            && let Some(current) = crate::devices::kept().and_then(|list| list.default_output_id)
            && device.as_ref().is_some_and(|device| *device != current)
        {
            return true;
        }
    }
}

type Open = (cpal::Stream, Arc<Line>, Option<String>);

fn open() -> Result<Open, &'static str> {
    let began = Instant::now();
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("No speaker is available")?;
    let config = output_config(&device)?;
    let line = Arc::new(Line::new(
        config.sample_rate(),
        usize::from(config.channels()),
    ));
    let stream_config = crate::audio::pulse_buffer(&host, config.config());
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => stream::<f32>(&device, &stream_config, &line),
        cpal::SampleFormat::I16 => stream::<i16>(&device, &stream_config, &line),
        cpal::SampleFormat::I32 => stream::<i32>(&device, &stream_config, &line),
        cpal::SampleFormat::U16 => stream::<u16>(&device, &stream_config, &line),
        _ => Err("Speaker sample format is not supported"),
    }?;
    stream
        .play()
        .map_err(|_| "Could not start speaker playback")?;
    debug!(
        ms = began.elapsed().as_millis() as u64,
        "a speaker is kept ready for short sounds"
    );
    Ok((stream, line, id_of(&device)))
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    line: &Arc<Line>,
) -> Result<cpal::Stream, &'static str>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let (filled, failing) = (line.clone(), line.clone());
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _| filled.fill(data),
            move |error| {
                if is_fatal(&error) {
                    debug!("the speaker kept ready ended: {error}");
                    failing.failed.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|_| "Could not open the speaker")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(value: f32, frames: usize) -> Decoded {
        Decoded {
            rate: 48_000,
            channels: 1,
            samples: vec![value; frames],
        }
    }

    fn filled(line: &Line, samples: usize) -> Vec<f32> {
        let mut out = vec![9.0f32; samples];
        line.fill(&mut out);
        out
    }

    #[test]
    fn a_sound_starts_with_the_next_call_of_the_device_and_ends_by_itself() {
        let line = Line::new(48_000, 2);
        assert_eq!(filled(&line, 4), [0.0; 4]);
        let handle = Handle::new();
        line.add(&tone(0.5, 3), 1.0, &handle);
        assert_eq!(filled(&line, 4), [0.5; 4]);
        assert!(line.clear());
        assert!(!handle.is_finished());
        assert_eq!(filled(&line, 4), [0.5, 0.5, 0.0, 0.0]);
        assert!(!line.clear());
        assert!(handle.is_finished());
        assert_eq!(filled(&line, 4), [0.0; 4]);
        assert_eq!(line.beats.load(Ordering::Acquire), 4);
    }

    #[test]
    fn a_press_and_its_release_sound_together() {
        let line = Line::new(48_000, 1);
        let (down, up) = (Handle::new(), Handle::new());
        line.add(&tone(0.25, 6), 1.0, &down);
        assert_eq!(filled(&line, 2), [0.25; 2]);
        line.add(&tone(0.5, 4), 0.5, &up);
        assert_eq!(filled(&line, 2), [0.5; 2]);
        down.stop();
        assert_eq!(filled(&line, 2), [0.25; 2]);
        assert!(!line.clear());
        assert!(down.is_finished() && up.is_finished());
    }

    #[test]
    fn a_closed_stream_ends_what_played_on_it() {
        let handle = Handle::new();
        let line = Line::new(48_000, 1);
        line.add(&tone(0.5, 100), 1.0, &handle);
        drop(line);
        assert!(handle.is_finished());
    }
}
