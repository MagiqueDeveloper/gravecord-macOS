//! Plays the wallpaper of a CSS theme when its file is an animated GIF, WebP or PNG.
//!
//! A thread of its own decodes the file, one frame each time it is asked: the frame on show and the next one are all
//! that is held, however long the loop is. A frame is written over the pixels of the one before it in the atlas, and
//! the window's last drawn frame is presented again with it, so nothing is rendered, laid out or painted for it.
//!
//! It plays while the window has the focus. Without it no timer runs and nothing is decoded, and the frame on show
//! stays; the decoder goes once it rested for [`REST`]. Reduced motion and the setting for playing GIFs bring the still
//! picture back.
use super::{Root, gif_tiles, memory_release, motion, theme};
use crate::themes::{self, AnimatedPicture, Backdrop};
use gpui::{Context, RenderImage, Task, Window};
use image::RgbaImage;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::Receiver;

/// The shortest time between two frames shown, what a GIF of about 30 a second asks for. Those between are decoded, as
/// the next ones build on them, and left out.
const SHORTEST: Duration = Duration::from_millis(30);
/// A frame later than this starts the clock again; the lateness of one below it is taken off the next.
const LATE: Duration = Duration::from_millis(50);
/// How long a decoder is kept while the window is not used.
const REST: Duration = Duration::from_secs(30);
/// The most time saved up by frames that were quick to decode, for slower ones after them.
const SPARE: Duration = Duration::from_millis(500);

/// A frame ready for the renderer (BGRA, at the size of the still picture) and how long it shows.
struct Frame {
    pixels: RgbaImage,
    lasts: Duration,
}

/// The frames of a file, from the start again as often as it says.
struct Clip {
    file: Arc<gpui::Image>,
    size: (u32, u32),
    /// `None` once the last play is over.
    frames: Option<gif_tiles::Frames>,
    /// Plays left, this one among them; `None` for ever.
    plays: Option<u32>,
    /// The play under way had a frame.
    any: bool,
}

impl Clip {
    fn open(bytes: Vec<u8>, size: (u32, u32)) -> Option<Self> {
        let plays = gif_tiles::plays(&bytes);
        // The decoders go by the bytes; the format is not read.
        let file = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Gif, bytes));
        Some(Self {
            frames: Some(gif_tiles::frames_of(&file)?),
            file,
            size,
            plays,
            any: false,
        })
    }

    fn decode(&mut self) -> Option<(RgbaImage, Duration)> {
        loop {
            if let Some(Ok(frame)) = self.frames.as_mut()?.next() {
                self.any = true;
                let lasts = gif_tiles::browser_delay(Duration::from(frame.delay()));
                return Some((frame.into_buffer(), lasts));
            }
            let again = std::mem::take(&mut self.any)
                && self.plays.as_mut().is_none_or(|plays| {
                    *plays -= 1;
                    *plays > 0
                });
            self.frames = if again {
                gif_tiles::frames_of(&self.file)
            } else {
                None
            };
        }
    }

    fn next(&mut self) -> Option<Frame> {
        let (mut pixels, mut lasts) = self.decode()?;
        while lasts < SHORTEST {
            let Some((next, more)) = self.decode() else {
                break;
            };
            pixels = next;
            lasts += more;
        }
        if pixels.dimensions() != self.size {
            let (width, height) = self.size;
            pixels = crate::pictures::resize(&pixels, width, height, dc_media::scale::Filter::Triangle);
        }
        for pixel in pixels.as_mut().as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(Frame { pixels, lasts })
    }
}

/// Keeps the decoding to half of a processor core: a loop that needs more, as a large GIF of 50 frames a second does,
/// plays slower. Leaving frames out would not help, as they are decoded all the same.
#[derive(Default)]
struct Pace {
    spare: Duration,
}

impl Pace {
    /// How long a frame shows that asks for `lasts` and took `work` to decode.
    fn lasts(&mut self, lasts: Duration, work: Duration) -> Duration {
        let had = self.spare + lasts;
        let needed = work * 2;
        self.spare = had.saturating_sub(needed).min(SPARE);
        lasts + needed.saturating_sub(had)
    }
}

/// The decoding thread. It works on one frame when asked and ends when this is dropped, or after the last frame.
struct Decoder {
    ask: Sender<()>,
    /// Holds the one frame asked for.
    frames: Rc<RefCell<Receiver<Frame>>>,
    asked: bool,
    #[cfg(feature = "capture")]
    work: Arc<Work>,
}

/// Capture only: what a decoder did.
#[cfg(feature = "capture")]
#[derive(Default)]
struct Work {
    frames: std::sync::atomic::AtomicU64,
    micros: std::sync::atomic::AtomicU64,
}

impl Decoder {
    fn start(picture: Arc<AnimatedPicture>) -> Option<Self> {
        let (ask, asked) = std::sync::mpsc::channel();
        let (send, frames) = tokio::sync::mpsc::channel(1);
        #[cfg(feature = "capture")]
        let work = Arc::new(Work::default());
        #[cfg(feature = "capture")]
        let done = work.clone();
        std::thread::Builder::new()
            .name("wallpaper".into())
            .spawn(move || {
                let Some(mut clip) = std::fs::read(&picture.file)
                    .ok()
                    .and_then(|bytes| Clip::open(bytes, picture.size))
                else {
                    return;
                };
                let mut pace = Pace::default();
                while asked.recv().is_ok() {
                    let started = Instant::now();
                    let Some(mut frame) = clip.next() else {
                        return;
                    };
                    let work = started.elapsed();
                    frame.lasts = pace.lasts(frame.lasts, work);
                    #[cfg(feature = "capture")]
                    {
                        use std::sync::atomic::Ordering::Relaxed;
                        done.micros.fetch_add(work.as_micros() as u64, Relaxed);
                        done.frames.fetch_add(1, Relaxed);
                    }
                    if send.blocking_send(frame).is_err() {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self {
            ask,
            frames: Rc::new(RefCell::new(frames)),
            asked: false,
            #[cfg(feature = "capture")]
            work,
        })
    }

    /// Has the next frame decoded, unless one is already on its way or waiting.
    fn ask(&mut self) {
        if !self.asked {
            self.asked = self.ask.send(()).is_ok();
        }
    }
}

enum State {
    /// Shows the frames as they are due.
    Running { _task: Task<()> },
    /// The window is not used, or what it last drew has no wallpaper in it.
    Resting(Instant),
    /// The file has no more frames; the last one stays.
    Ended,
}

struct Playing {
    picture: Arc<AnimatedPicture>,
    decoder: Option<Decoder>,
    state: State,
    /// When the next frame shows.
    due: Instant,
    shown: Option<Arc<RenderImage>>,
    /// The window was asked to draw the frame on show and has not drawn a wallpaper since.
    undrawn: bool,
}

#[derive(Default)]
pub(super) struct Player {
    playing: Option<Playing>,
    /// Capture only: frames shown without drawing the window, and with.
    #[cfg(feature = "capture")]
    in_place: u64,
    #[cfg(feature = "capture")]
    redrawn: u64,
}

impl Player {
    /// Lets go of a decoder that rested for [`REST`]; the loop then starts from its beginning.
    pub(super) fn release_rested(&mut self, now: Instant) {
        if let Some(playing) = &mut self.playing
            && let State::Resting(since) = playing.state
            && now.saturating_duration_since(since) >= REST
        {
            playing.decoder = None;
        }
    }

    /// Asks for the next frame: where it arrives and when it shows. `None` when there is nothing to decode it.
    fn next(&mut self) -> Option<(Rc<RefCell<Receiver<Frame>>>, Instant)> {
        let playing = self.playing.as_mut()?;
        let decoder = playing.decoder.as_mut()?;
        decoder.ask();
        Some((decoder.frames.clone(), playing.due))
    }
}

/// Whether the wallpaper of `window` can be in use: it has the focus and is not hidden.
fn in_use(window: &Window) -> bool {
    window.is_window_active()
        && memory_release::window_effectively_visible(window)
        && !super::voice_video::is_fake_unfocused()
}

impl Root {
    /// The wallpaper to draw now, which starts, rests or stops playing by what holds now.
    pub(super) fn playing_backdrop(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Backdrop> {
        let backdrop = themes::backdrop_image(theme());
        let picture = backdrop
            .as_ref()
            .filter(|backdrop| backdrop.opacity > 0.)
            .and_then(|backdrop| backdrop.animation.clone());
        let moves = picture.is_some() && self.wallpaper_moves();
        let goes_on = moves
            && self
                .wallpaper
                .playing
                .as_ref()
                .zip(picture.as_ref())
                .is_some_and(|(playing, picture)| Arc::ptr_eq(&playing.picture, picture));
        if !goes_on {
            self.stop_wallpaper(Some(window), cx);
        }
        let backdrop = backdrop?;
        let Some(picture) = picture else {
            return Some(backdrop);
        };
        if !moves {
            if backdrop.image.is_transient() {
                themes::still_backdrop();
                return themes::backdrop_image(theme());
            }
            return Some(backdrop);
        }
        let now = Instant::now();
        let playing = self.wallpaper.playing.get_or_insert_with(|| Playing {
            picture,
            decoder: None,
            state: State::Resting(now),
            due: now,
            shown: None,
            undrawn: false,
        });
        playing.undrawn = false;
        let used = in_use(window);
        if used && matches!(playing.state, State::Resting(_)) {
            self.run_wallpaper(window, cx);
        } else if !used && matches!(playing.state, State::Running { .. }) {
            playing.state = State::Resting(now);
        }
        Some(backdrop)
    }

    fn wallpaper_moves(&self) -> bool {
        self.pref_on("animate_gifs", true) && !motion::reduced() && !gif_tiles::held_still()
    }

    fn run_wallpaper(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(playing) = &mut self.wallpaper.playing else {
            return;
        };
        if playing.decoder.is_none() {
            playing.decoder = Decoder::start(playing.picture.clone());
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(Some((frames, due))) = this.update(cx, |root, _| root.wallpaper.next())
                else {
                    return;
                };
                let wait = due.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
                let frame = std::future::poll_fn(|cx| frames.borrow_mut().poll_recv(cx)).await;
                let goes_on = this.update_in(cx, |root, window, cx| {
                    root.show_wallpaper_frame(frame, window, cx)
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        });
        playing.state = State::Running { _task: task };
    }

    /// Shows a frame that is due, `None` after the last one. Whether another follows.
    fn show_wallpaper_frame(
        &mut self,
        frame: Option<Frame>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(playing) = &mut self.wallpaper.playing else {
            return false;
        };
        let Some(frame) = frame else {
            playing.decoder = None;
            playing.state = State::Ended;
            return false;
        };
        if let Some(decoder) = &mut playing.decoder {
            decoder.asked = false;
        }
        let now = Instant::now();
        if !in_use(window) {
            playing.state = State::Resting(now);
            return false;
        }
        let Some((old, new)) = themes::show_backdrop_frame(&playing.picture, frame.pixels) else {
            self.stop_wallpaper(Some(window), cx);
            return false;
        };
        let start = if now.saturating_duration_since(playing.due) > LATE {
            now
        } else {
            playing.due
        };
        playing.due = start + frame.lasts;
        playing.shown = Some(new.clone());
        if old.id != new.id {
            cx.drop_image(old, Some(window));
        } else if window.replace_shown_image(&new) {
            #[cfg(feature = "capture")]
            {
                self.wallpaper.in_place += 1;
            }
            return true;
        }
        if playing.undrawn {
            // It was drawn without a wallpaper, or not at all: the next draw that has one goes on.
            playing.state = State::Resting(now);
            return false;
        }
        playing.undrawn = true;
        #[cfg(feature = "capture")]
        {
            self.wallpaper.redrawn += 1;
        }
        cx.notify();
        true
    }

    /// Stops playing and lets go of the decoder and the frame on show.
    pub(super) fn stop_wallpaper(&mut self, window: Option<&mut Window>, cx: &mut gpui::App) {
        if let Some(shown) = self.wallpaper.playing.take().and_then(|playing| playing.shown) {
            cx.drop_image(shown, window);
        }
    }

    /// Capture only: what the wallpaper does and what it cost so far.
    #[cfg(feature = "capture")]
    pub(crate) fn wallpaper_status(&self) -> String {
        use std::sync::atomic::Ordering::Relaxed;
        let Player {
            playing,
            in_place,
            redrawn,
        } = &self.wallpaper;
        let state = playing.as_ref().map_or("still", |playing| match playing.state {
            State::Running { .. } => "running",
            State::Resting(_) => "resting",
            State::Ended => "ended",
        });
        let work = playing
            .as_ref()
            .and_then(|playing| playing.decoder.as_ref())
            .map(|decoder| (decoder.work.frames.load(Relaxed), decoder.work.micros.load(Relaxed)));
        let (decoded, micros) = work.unwrap_or_default();
        format!(
            "state={state} decoder={} in_place={in_place} redrawn={redrawn} decoded={decoded} decode_ms={:.2}",
            work.is_some(),
            micros as f64 / 1000. / decoded.max(1) as f64,
        )
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests;
