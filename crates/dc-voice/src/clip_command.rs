//! "Gravecord, clip that": listens for the phrase in the sound of a microphone that is already open, for the call or
//! for the clips' own track.
//!
//! The device callback copies its samples into a ring, before the call's mute; a low-priority thread takes them out
//! and looks for the phrase. Nothing else reads that ring, so what is said while muted reaches neither the call nor a
//! clip. While no [`ClipCommand`] exists there is no ring, no thread and no model.

use dc_keyword::Spotter;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::Duration;

/// Samples the ring holds: two seconds at 48 kHz. When the thread falls behind, newer ones are dropped.
const RING: usize = 96_000;
/// How often the thread looks into the ring.
const POLL: Duration = Duration::from_millis(100);

/// Where the open microphones copy their sound to.
pub(crate) static TAP: Tap = Tap::new();

pub(crate) struct Tap {
    on: AtomicBool,
    /// Samples a second of the sound in the ring.
    rate: AtomicU32,
    /// With what says that the listener it belongs to has stopped.
    ring: Mutex<Option<(Arc<AtomicBool>, rtrb::Producer<f32>)>>,
}

impl Tap {
    pub(crate) const fn new() -> Self {
        Self {
            on: AtomicBool::new(false),
            rate: AtomicU32::new(0),
            ring: Mutex::new(None),
        }
    }

    /// Called by the device callback with each buffer of mono samples. Never waits.
    pub(crate) fn copy(&self, rate: u32, samples: impl Iterator<Item = f32>) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let Ok(mut ring) = self.ring.try_lock() else {
            return;
        };
        let Some((_, ring)) = ring.as_mut() else {
            return;
        };
        self.rate.store(rate, Ordering::Release);
        for sample in samples {
            if ring.push(sample).is_err() {
                return;
            }
        }
    }

    pub(crate) fn connect(&self, stopped: &Arc<AtomicBool>) -> rtrb::Consumer<f32> {
        let (write, read) = rtrb::RingBuffer::new(RING);
        *self.ring.lock().unwrap_or_else(PoisonError::into_inner) = Some((stopped.clone(), write));
        self.on.store(true, Ordering::Release);
        read
    }

    /// A listener that was already replaced takes nothing away from the new one.
    fn disconnect(&self, stopped: &Arc<AtomicBool>) {
        let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        if ring
            .as_ref()
            .is_some_and(|(owner, _)| Arc::ptr_eq(owner, stopped))
        {
            self.on.store(false, Ordering::Release);
            *ring = None;
        }
    }
}

/// Listens while it lives.
pub struct ClipCommand {
    tap: &'static Tap,
    stopped: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl ClipCommand {
    /// Calls `said` on the listening thread when the phrase was said, at most once in five seconds.
    pub fn start(said: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        Self::start_with(&TAP, Spotter::new, said)
    }

    fn start_with<S: Listen>(
        tap: &'static Tap,
        open: impl Fn(u32) -> S + Send + 'static,
        said: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let sound = tap.connect(&stopped);
        let stop = stopped.clone();
        let thread = std::thread::Builder::new()
            .name("dc-voice-command".into())
            .spawn(move || listen(tap, sound, &stop, open, said))
            .inspect_err(|_| tap.disconnect(&stopped))?;
        Ok(Self {
            tap,
            stopped,
            thread,
        })
    }
}

impl Drop for ClipCommand {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.tap.disconnect(&self.stopped);
        self.thread.thread().unpark();
    }
}

/// What looks for the phrase: [`Spotter`], or a test's stand-in.
trait Listen {
    fn hear(&mut self, samples: &[f32]) -> bool;
}

impl Listen for Spotter {
    fn hear(&mut self, samples: &[f32]) -> bool {
        Spotter::hear(self, samples)
    }
}

fn listen<S: Listen>(
    tap: &Tap,
    mut ring: rtrb::Consumer<f32>,
    stopped: &AtomicBool,
    open: impl Fn(u32) -> S,
    said: impl Fn(),
) {
    let _priority = dc_media::throttle::BackgroundPriority::acquire();
    // The model is only read once a microphone delivers sound.
    let mut spotter: Option<(u32, S)> = None;
    let mut sound = Vec::new();
    while !stopped.load(Ordering::Acquire) {
        sound.clear();
        while let Ok(sample) = ring.pop() {
            sound.push(sample);
        }
        if !sound.is_empty() {
            let rate = tap.rate.load(Ordering::Acquire);
            if spotter.as_ref().is_none_or(|(known, _)| *known != rate) {
                spotter = Some((rate, open(rate)));
            }
            if let Some((_, spotter)) = &mut spotter
                && spotter.hear(&sound)
                && !stopped.load(Ordering::Acquire)
            {
                said();
            }
        }
        std::thread::park_timeout(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    /// Says yes to every sample above one half, and counts how many of its kind there are.
    struct Loud(Arc<AtomicUsize>);

    impl Loud {
        fn new(alive: &Arc<AtomicUsize>) -> Self {
            alive.fetch_add(1, Ordering::AcqRel);
            Self(alive.clone())
        }
    }

    impl Drop for Loud {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl Listen for Loud {
        fn hear(&mut self, samples: &[f32]) -> bool {
            samples.iter().any(|sample| *sample > 0.5)
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn it_exists_only_while_it_is_on() {
        let tap: &'static Tap = Box::leak(Box::new(Tap::new()));
        let alive = Arc::new(AtomicUsize::new(0));
        let hits = Arc::new(AtomicUsize::new(0));
        let has_ring = || tap.ring.lock().unwrap().is_some();
        tap.copy(48_000, [0.9; 480].into_iter());
        assert!(!has_ring() && !tap.on.load(Ordering::Acquire));
        for round in 1..=2 {
            let (made, said) = (alive.clone(), hits.clone());
            let command = ClipCommand::start_with(
                tap,
                move |_| Loud::new(&made),
                move || {
                    said.fetch_add(1, Ordering::AcqRel);
                },
            )
            .unwrap();
            assert!(has_ring());
            // Nothing is loaded before there is sound.
            assert_eq!(alive.load(Ordering::Acquire), 0);
            tap.copy(48_000, [0.9; 480].into_iter());
            until("the phrase was heard", || {
                hits.load(Ordering::Acquire) == round
            });
            assert_eq!(alive.load(Ordering::Acquire), 1);
            let (stopped, thread) = (command.stopped.clone(), command.thread.thread().clone());
            drop(command);
            assert!(!has_ring() && !tap.on.load(Ordering::Acquire));
            assert!(stopped.load(Ordering::Acquire));
            thread.unpark();
            until("the thread let go of the model", || {
                alive.load(Ordering::Acquire) == 0
            });
            // The thread held the other clone.
            drop(thread);
            until("the thread ended", || Arc::strong_count(&stopped) == 1);
            tap.copy(48_000, [0.9; 480].into_iter());
        }
        assert_eq!(hits.load(Ordering::Acquire), 2);
    }

    #[test]
    fn a_full_ring_drops_sound_and_never_waits() {
        let tap = Tap::new();
        let mut ring = tap.connect(&Arc::default());
        tap.copy(48_000, std::iter::repeat_n(0.1, 3 * RING));
        assert_eq!(ring.slots(), RING);
        while ring.pop().is_ok() {}
        // Someone else holds the ring: the callback goes on without it.
        let held = tap.ring.lock().unwrap();
        tap.copy(48_000, [0.1; 480].into_iter());
        drop(held);
        assert_eq!(ring.slots(), 0);
    }

    #[test]
    fn a_replaced_listener_leaves_the_new_one_connected() {
        let tap = Tap::new();
        let (first, second) = (Arc::default(), Arc::default());
        let _old = tap.connect(&first);
        let mut new = tap.connect(&second);
        tap.disconnect(&first);
        tap.copy(48_000, [0.1; 480].into_iter());
        assert_eq!(new.slots(), 480);
        tap.disconnect(&second);
        tap.copy(48_000, [0.1; 480].into_iter());
        assert_eq!(new.slots(), 480);
        while new.pop().is_ok() {}
    }

    #[test]
    fn another_rate_starts_another_spotter() {
        let tap: &'static Tap = Box::leak(Box::new(Tap::new()));
        let rates = Arc::new(Mutex::new(Vec::new()));
        let (opened, alive) = (rates.clone(), Arc::new(AtomicUsize::new(0)));
        let _command = ClipCommand::start_with(
            tap,
            move |rate| {
                opened.lock().unwrap().push(rate);
                Loud::new(&alive)
            },
            || {},
        )
        .unwrap();
        for (n, rate) in [48_000, 16_000].into_iter().enumerate() {
            tap.copy(rate, [0.1; 480].into_iter());
            until("the sound was taken", || {
                rates.lock().unwrap().len() == n + 1
            });
        }
        assert_eq!(*rates.lock().unwrap(), [48_000, 16_000]);
    }

    /// Silence and a tone through the real model: it loads, runs and finds nothing.
    #[test]
    fn the_real_spotter_runs_on_the_thread() {
        let tap: &'static Tap = Box::leak(Box::new(Tap::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let said = hits.clone();
        let ran = Arc::new(AtomicBool::new(false));
        struct Watched(Spotter, Arc<AtomicBool>);
        impl Listen for Watched {
            fn hear(&mut self, samples: &[f32]) -> bool {
                let hit = self.0.hear(samples);
                self.1.store(true, Ordering::Release);
                hit
            }
        }
        let done = ran.clone();
        let _command = ClipCommand::start_with(
            tap,
            move |rate| Watched(Spotter::new(rate), done.clone()),
            move || {
                said.fetch_add(1, Ordering::AcqRel);
            },
        )
        .unwrap();
        tap.copy(48_000, (0..48_000).map(|n| 0.2 * (n as f32 * 0.05).sin()));
        until("the model ran", || ran.load(Ordering::Acquire));
        assert_eq!(hits.load(Ordering::Acquire), 0);
    }
}
