//! Video Background: the person stays, the room behind them is blurred or replaced, before the picture reaches the
//! encoder and the local preview.
//!
//! The official client does this in its native voice module (`discord_voice.node` with `mediapipe.dll`): a MediaPipe
//! graph runs the Selfie Segmentation model shipped beside it (`selfie_segmentation.tflite`, 256x256, and
//! `selfie_segmentation_landscape.tflite`, 256x144; MediaPipe, Apache-2.0), smooths the mask and mixes. Here the same
//! model runs on [`tflite`]'s CPU interpreter and the same smoothing and mixing run in [`composite`].
//!
//! The app ships Google's unmodified MediaPipe models under `app/assets/models`. Manual model folders take
//! priority. A worker loads only the model it needs. If neither shape can load, the grid is hidden and frames
//! pass through unchanged.
//!
//! Capture never waits for the model (the graph's `FlowLimiterCalculator`): each frame hands its downscaled copy to a
//! worker thread, replacing one not yet taken, and is mixed with the newest mask the worker has finished. Until the
//! first mask exists the whole frame counts as background, so the room never shows unprocessed.

pub mod animated;
pub mod composite;
pub mod tflite;

use crate::Picture;
use animated::Animation;
use composite::{BlurBuffers, Mask};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

/// The model file names, as the official build ships them.
pub const MODEL_GENERAL: &str = "selfie_segmentation.tflite";
pub const MODEL_LANDSCAPE: &str = "selfie_segmentation_landscape.tflite";

/// What is behind the person.
#[derive(Clone, Debug, Default)]
pub enum Background {
    #[default]
    None,
    Blur,
    /// An RGBA picture, scaled to cover the frame.
    Image(Arc<Picture>),
    /// A clip playing on its own thread (an MP4 preset, a GIF or MP4 custom background), its frame on show scaled to
    /// cover the frame.
    Animated(Arc<Animation>),
}

impl PartialEq for Background {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) | (Self::Blur, Self::Blur) => true,
            (Self::Image(a), Self::Image(b)) => Arc::ptr_eq(a, b),
            (Self::Animated(a), Self::Animated(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

struct Setting {
    background: Mutex<Background>,
    generation: AtomicU64,
    models: Mutex<Models>,
}

fn setting() -> &'static Setting {
    static SETTING: OnceLock<Setting> = OnceLock::new();
    SETTING.get_or_init(|| Setting {
        background: Mutex::new(Background::None),
        generation: AtomicU64::new(0),
        models: Mutex::new(Models::default()),
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Chooses the background every running and future camera uses. Takes effect on the next frame.
pub fn set_background(background: Background) {
    let setting = setting();
    *lock(&setting.background) = background;
    setting.generation.fetch_add(1, Ordering::AcqRel);
}

/// The background chosen now.
pub fn background() -> Background {
    lock(&setting().background).clone()
}

/// Register manual locations and the packaged fallback in priority order.
pub fn set_model_dirs(dirs: Vec<PathBuf>) {
    *lock(&setting().models) = Models::new(dirs);
}

/// The first file found for each shape, before validation.
pub fn model_paths() -> Vec<PathBuf> {
    let dirs = lock(&setting().models).dirs.clone();
    [MODEL_LANDSCAPE, MODEL_GENERAL]
        .iter()
        .filter_map(|name| {
            dirs.iter()
                .map(|dir| dir.join(name))
                .find(|path| path.is_file())
        })
        .collect()
}

/// Remember a failed lookup so an unavailable filter never reads files on every frame.
/// A camera interpreter owns the weights. The last one releases them when it stops.
#[derive(Default)]
enum Slot {
    #[default]
    Unchecked,
    Missing,
    Ready(std::sync::Weak<tflite::Model>),
}

impl Slot {
    fn resolve(&mut self, dirs: &[PathBuf], name: &str) -> Option<Arc<tflite::Model>> {
        match self {
            Self::Missing => return None,
            Self::Ready(model) => {
                if let Some(model) = model.upgrade() {
                    return Some(model);
                }
            }
            Self::Unchecked => {}
        }
        for path in dirs
            .iter()
            .map(|dir| dir.join(name))
            .filter(|p| p.is_file())
        {
            // A broken override must not hide a good copy later in the search path.
            let loaded = std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    std::panic::catch_unwind(|| tflite::Model::parse(&bytes))
                        .map_err(|_| "invalid segmentation model".to_owned())?
                        .map_err(|e| e.0)
                });
            match loaded {
                Ok(model) => {
                    let model = Arc::new(model);
                    *self = Self::Ready(Arc::downgrade(&model));
                    return Some(model);
                }
                Err(error) => {
                    tracing::warn!("segmentation model {} refused: {error}", path.display())
                }
            }
        }
        *self = Self::Missing;
        None
    }
}

/// Load just the model for this camera's shape. Either can stand in for the other.
#[derive(Default)]
pub struct Models {
    dirs: Vec<PathBuf>,
    general: Slot,
    landscape: Slot,
}

impl Models {
    fn new(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs,
            ..Self::default()
        }
    }

    fn pick(&mut self, width: usize, height: usize) -> Option<Arc<tflite::Model>> {
        if width as f32 >= height as f32 * 1.5 {
            self.landscape
                .resolve(&self.dirs, MODEL_LANDSCAPE)
                .or_else(|| self.general.resolve(&self.dirs, MODEL_GENERAL))
        } else {
            self.general
                .resolve(&self.dirs, MODEL_GENERAL)
                .or_else(|| self.landscape.resolve(&self.dirs, MODEL_LANDSCAPE))
        }
    }

    fn available(&mut self) -> bool {
        matches!(self.landscape, Slot::Ready(_))
            || matches!(self.general, Slot::Ready(_))
            || self.pick(16, 9).is_some()
    }
}

/// Whether a model could be loaded from the configured folders.
pub fn available() -> bool {
    lock(&setting().models).available()
}

/// Turns a model input (RGB 0..1 at the model's size) into a mask at the model's output size.
pub type Segment = Box<dyn FnMut(&[f32]) -> Vec<f32> + Send>;

/// A segmenter with its input and output sizes, each (width, height).
pub type Segmenter = (Segment, (usize, usize), (usize, usize));

/// Makes a [`Segmenter`] when a worker starts.
type MakeSegmenter = Box<dyn FnMut() -> Segmenter + Send>;

struct Job {
    rgb: Vec<f32>,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Option<Job>>,
    wake: Condvar,
    latest: Mutex<Option<Arc<Mask>>>,
    stop: AtomicBool,
    /// The thread is gone (the model faulted on a frame, or it never started): no mask will come.
    dead: AtomicBool,
    /// Finished masks, for tests and the debug log.
    finished: AtomicU64,
}

/// The inference thread. Dropping it stops and joins it.
struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    input: (usize, usize),
}

impl Worker {
    /// `input` and `output` are (width, height) of the model's picture and mask; `frame` is the frame's size, which
    /// sets the bilateral filters' reach in mask pixels.
    fn start(
        mut segment: Segment,
        input: (usize, usize),
        output: (usize, usize),
        frame: (usize, usize),
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("dc-media-segment".into())
            .spawn(move || {
                let mut previous: Option<Arc<Mask>> = None;
                let scale = output.0 as f32 / frame.0.max(1) as f32;
                loop {
                    let job = {
                        let mut pending = lock(&worker.pending);
                        loop {
                            if worker.stop.load(Ordering::Acquire) {
                                return;
                            }
                            if let Some(job) = pending.take() {
                                break job;
                            }
                            pending = worker.wake.wait(pending).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        segment(&job.rgb)
                    }));
                    let Ok(values) = ran else {
                        worker.dead.store(true, Ordering::Release);
                        return;
                    };
                    if values.len() != output.0 * output.1 {
                        continue;
                    }
                    let mut mask = Mask {
                        width: output.0,
                        height: output.1,
                        values,
                    };
                    for (space, color) in composite::BILATERAL {
                        composite::bilateral(&mut mask, space * scale, color);
                    }
                    if let Some(previous) = &previous {
                        composite::smooth_with_previous(
                            &mut mask.values,
                            &previous.values,
                            composite::SMOOTHING_RATIO,
                        );
                    }
                    let mask = Arc::new(mask);
                    previous = Some(mask.clone());
                    *lock(&worker.latest) = Some(mask);
                    worker.finished.fetch_add(1, Ordering::AcqRel);
                }
            })
            .ok();
        if thread.is_none() {
            shared.dead.store(true, Ordering::Release);
        }
        Self {
            shared,
            thread,
            input,
        }
    }

    /// Hands a frame's model input over, replacing one the worker has not taken yet. Never waits for inference.
    fn submit(&self, rgb: Vec<f32>) {
        *lock(&self.shared.pending) = Some(Job { rgb });
        self.shared.wake.notify_one();
    }

    fn latest(&self) -> Option<Arc<Mask>> {
        lock(&self.shared.latest).clone()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Change the stop condition under the waiter's lock so a wake cannot be lost between the check and wait.
        {
            let mut pending = lock(&self.shared.pending);
            self.shared.stop.store(true, Ordering::Release);
            *pending = None;
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Keep only the buffers for the active effect. A cached fitted photo is one
/// full RGBA frame, in addition to any storage the blur or player needs.
#[derive(Default)]
enum Scratch {
    #[default]
    Empty,
    Blur(BlurBuffers, Vec<u8>),
    Image(Arc<Picture>, Vec<u8>),
    Waiting(Vec<u8>),
}

/// Applies the chosen background to one camera's frames. Owned by the camera pipeline.
pub struct Processor {
    worker: Option<Worker>,
    frame: (usize, usize),
    scratch: Scratch,
    /// A stand-in segmenter for tests.
    segment: Option<MakeSegmenter>,
}

impl Default for Processor {
    fn default() -> Self {
        Self::new()
    }
}

impl Processor {
    pub fn new() -> Self {
        Self {
            worker: None,
            frame: (0, 0),
            scratch: Scratch::Empty,
            segment: None,
        }
    }

    /// A processor whose masks come from `make` (segmenter, input size, output size) instead of the model files.
    pub fn with_segmenter(make: impl FnMut() -> Segmenter + Send + 'static) -> Self {
        Self {
            segment: Some(Box::new(make)),
            ..Self::new()
        }
    }

    fn ensure_worker(&mut self, width: usize, height: usize) -> bool {
        if self.worker.is_some() && self.frame == (width, height) {
            return true;
        }
        self.worker = None;
        self.scratch = Scratch::Empty;
        self.frame = (width, height);
        let made = match self.segment.as_mut() {
            Some(make) => Some(make()),
            None => {
                let model = lock(&setting().models).pick(width, height);
                model.map(|model| {
                    let (ih, iw) = model.input_size();
                    let (oh, ow) = model.output_size();
                    let mut interpreter = tflite::Interpreter::new(model);
                    let segment: Segment = Box::new(move |rgb| interpreter.run(rgb).to_vec());
                    (segment, (iw, ih), (ow, oh))
                })
            }
        };
        match made {
            Some((segment, input, output)) => {
                self.worker = Some(Worker::start(segment, input, output, (width, height)));
                true
            }
            None => false,
        }
    }

    /// Masks the worker has finished so far.
    pub fn masks_done(&self) -> u64 {
        self.worker
            .as_ref()
            .map_or(0, |worker| worker.shared.finished.load(Ordering::Acquire))
    }

    /// Applies the current background to an RGBA frame in place. Returns whether it changed anything.
    pub fn apply(&mut self, rgba: &mut [u8], width: usize, height: usize) -> bool {
        self.apply_with(&background(), rgba, width, height)
    }

    /// [`Self::apply`] with an explicit background.
    pub fn apply_with(
        &mut self,
        background: &Background,
        rgba: &mut [u8],
        width: usize,
        height: usize,
    ) -> bool {
        if matches!(background, Background::None)
            || rgba.len() < width * height * 4
            || width == 0
            || height == 0
        {
            self.worker = None;
            self.scratch = Scratch::Empty;
            return false;
        }
        if !self.ensure_worker(width, height) {
            return false;
        }
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        if worker.shared.dead.load(Ordering::Acquire) {
            // Without masks the picture goes out as the camera gave it, not with the person blurred away.
            return false;
        }
        let (iw, ih) = worker.input;
        let mut input = Vec::new();
        composite::model_input(rgba, width, height, iw, ih, &mut input);
        worker.submit(input);
        let mask = worker
            .latest()
            .unwrap_or_else(|| Arc::new(Mask::background(1, 1)));
        let frame = &mut rgba[..width * height * 4];
        let animated;
        let behind: &[u8] = match background {
            Background::None => return false,
            Background::Blur => {
                if !matches!(self.scratch, Scratch::Blur(..)) {
                    self.scratch = Scratch::Blur(BlurBuffers::default(), Vec::new());
                }
                let Scratch::Blur(buffers, pixels) = &mut self.scratch else {
                    unreachable!()
                };
                composite::blur(
                    frame,
                    width,
                    height,
                    &mask,
                    composite::BLUR_ITERATIONS,
                    buffers,
                    pixels,
                );
                pixels
            }
            Background::Image(picture) => {
                // A change of frame dimensions also resets scratch in ensure_worker.
                if !matches!(&self.scratch, Scratch::Image(source, _) if Arc::ptr_eq(source, picture))
                {
                    let rgba_source = picture.to_rgba().unwrap_or_default();
                    let fitted = composite::cover(
                        &rgba_source,
                        picture.width as usize,
                        picture.height as usize,
                        width,
                        height,
                    );
                    self.scratch = Scratch::Image(picture.clone(), fitted);
                }
                let Scratch::Image(_, pixels) = &self.scratch else {
                    unreachable!()
                };
                pixels
            }
            Background::Animated(animation) => {
                animation.want(width, height);
                if let Some((_, size, pixels)) = animation.current() {
                    self.scratch = Scratch::Empty;
                    // Borrow this frame only until it has been composited.
                    animated = if size == (width, height) {
                        pixels
                    } else {
                        Arc::new(composite::cover(&pixels, size.0, size.1, width, height))
                    };
                    &animated
                } else {
                    // No decoded frame yet. Keep the room black.
                    if !matches!(self.scratch, Scratch::Waiting(_)) {
                        self.scratch = Scratch::Waiting(vec![0; width * height * 4]);
                    }
                    let Scratch::Waiting(black) = &self.scratch else {
                        unreachable!()
                    };
                    black
                }
            }
        };
        composite::light_wrap(
            frame,
            width,
            height,
            behind,
            &mask,
            composite::CONFIDENCE_THRESHOLD,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const W: usize = 64;
    const H: usize = 48;

    /// Synchronization gate for deterministic worker-stall tests.
    struct Gate {
        open: std::sync::Mutex<bool>,
        cv: std::sync::Condvar,
    }

    impl Gate {
        fn closed() -> Arc<Self> {
            Arc::new(Self {
                open: std::sync::Mutex::new(false),
                cv: std::sync::Condvar::new(),
            })
        }

        fn wait(&self) {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            while !*open {
                open = self.cv.wait(open).unwrap_or_else(|e| e.into_inner());
            }
        }

        fn release(&self) {
            *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.cv.notify_all();
        }
    }

    struct OpenOnDrop(Arc<Gate>);

    impl Drop for OpenOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }

    /// A segmenter that calls the left half of its 16x16 input the person, optionally stalling calls starting at
    /// `block_from` on `gate` and notifying `entered` before blocking.
    fn gated_halves(
        block_from: Option<u32>,
        gate: Option<Arc<Gate>>,
        entered: Option<std::sync::mpsc::Sender<u32>>,
    ) -> Processor {
        Processor::with_segmenter(move || {
            let mut calls = 0u32;
            let gate = gate.clone();
            let entered = entered.clone();
            let segment: Segment = Box::new(move |rgb: &[f32]| {
                calls += 1;
                if block_from.is_some_and(|from| calls >= from) {
                    if let Some(tx) = &entered {
                        let _ = tx.send(calls);
                    }
                    if let Some(gate) = &gate {
                        gate.wait();
                    }
                }
                assert_eq!(rgb.len(), 16 * 16 * 3);
                (0..16 * 16)
                    .map(|i| if i % 16 < 8 { 1.0 } else { 0.0 })
                    .collect()
            });
            (segment, (16, 16), (16, 16))
        })
    }

    fn halves() -> Processor {
        gated_halves(None, None, None)
    }

    fn frame(rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(W * H * 4);
        for _ in 0..W * H {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    }

    fn picture(rgb: [u8; 3], width: u32, height: u32) -> Arc<Picture> {
        let mut data = Vec::new();
        for _ in 0..width * height {
            data.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        Arc::new(Picture::rgba(width, height, data).unwrap())
    }

    fn wait_for_mask(processor: &mut Processor, background: &Background) {
        let started = Instant::now();
        while processor.masks_done() == 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "no mask arrived"
            );
            let mut scratch = frame([0, 0, 0]);
            processor.apply_with(background, &mut scratch, W, H);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn none_leaves_the_frame_alone_and_starts_nothing() {
        let mut processor = halves();
        let mut pixels = frame([1, 2, 3]);
        assert!(!processor.apply_with(&Background::None, &mut pixels, W, H));
        assert_eq!(pixels, frame([1, 2, 3]));
        assert!(processor.worker.is_none());
    }

    #[test]
    fn replacement_keeps_the_person_and_swaps_the_room() {
        let image = Background::Image(picture([0, 0, 255], 32, 18));
        let mut processor = halves();
        wait_for_mask(&mut processor, &image);
        let mut pixels = frame([200, 50, 0]);
        assert!(processor.apply_with(&image, &mut pixels, W, H));
        let at = |x: usize, y: usize| pixels[(y * W + x) * 4..(y * W + x) * 4 + 3].to_vec();
        assert_eq!(at(2, 24), vec![200, 50, 0], "person");
        assert_eq!(at(W - 3, 24), vec![0, 0, 255], "room");
        // The edge between them is feathered, not a hard cut.
        let blue: Vec<u8> = (0..W).map(|x| at(x, 24)[2]).collect();
        assert!(blue.iter().any(|b| *b > 20 && *b < 235), "{blue:?}");
    }

    #[test]
    fn before_the_first_mask_everything_is_room() {
        let image = Background::Image(picture([9, 9, 9], 4, 4));
        let gate = Gate::closed();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let mut processor = gated_halves(Some(1), Some(gate.clone()), Some(entered_tx));
        let _release = OpenOnDrop(gate);
        let mut pixels = frame([200, 50, 0]);
        assert!(processor.apply_with(&image, &mut pixels, W, H));
        assert_eq!(
            entered_rx.recv_timeout(Duration::from_secs(5)),
            Ok(1),
            "worker started call #1 while apply_with did not wait for it"
        );
        assert_eq!(processor.masks_done(), 0);
        assert!(pixels.chunks_exact(4).all(|p| p == [9, 9, 9, 255]));
    }

    #[test]
    fn a_late_model_never_stalls_capture_and_its_last_mask_is_reused() {
        let image = Background::Image(picture([0, 0, 255], 32, 18));
        let gate = Gate::closed();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let mut processor = gated_halves(Some(2), Some(gate.clone()), Some(entered_tx));
        let _release = OpenOnDrop(gate);
        wait_for_mask(&mut processor, &image);
        let done = processor.masks_done();
        assert_eq!(done, 1);

        // Kick off call #2 and wait until the worker is blocked inside it so every frame below runs while the model
        // is genuinely stalled.
        let mut scratch = frame([255, 255, 255]);
        assert!(processor.apply_with(&image, &mut scratch, W, H));
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)), Ok(2));

        for _ in 0..10 {
            let mut pixels = frame([255, 255, 255]);
            assert!(processor.apply_with(&image, &mut pixels, W, H));
            let at = |x: usize, y: usize| pixels[(y * W + x) * 4..(y * W + x) * 4 + 3].to_vec();
            assert_eq!(at(2, 24), vec![255, 255, 255], "person keeps camera");
            assert_eq!(at(W - 3, 24), vec![0, 0, 255], "room reuses last mask");
        }
        assert_eq!(
            processor.masks_done(),
            done,
            "the model remained stalled across all 10 frames"
        );
    }

    #[test]
    fn the_choice_is_global() {
        set_background(Background::Blur);
        assert_eq!(background(), Background::Blur);
        set_background(Background::None);
        assert_eq!(background(), Background::None);
    }

    #[test]
    fn models_only_live_while_in_use_and_reload_for_the_next_camera() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/assets/models");
        let mut models = Models::new(vec![path]);
        let wide = models.pick(1280, 720).unwrap();
        assert_eq!(wide.input_size(), (144, 256));
        assert!(matches!(models.general, Slot::Unchecked));
        assert!(Arc::ptr_eq(&wide, &models.pick(1920, 1080).unwrap()));
        let weak = Arc::downgrade(&wide);
        drop(wide);
        assert!(weak.upgrade().is_none());
        assert!(models.available());
        assert_eq!(models.pick(640, 480).unwrap().input_size(), (256, 256));
        assert_eq!(models.pick(1920, 1080).unwrap().input_size(), (144, 256));
    }

    #[test]
    fn invalid_override_falls_back_and_either_shape_can_stand_in() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/assets/models");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temporary =
            std::env::temp_dir().join(format!("dc-models-{}-{unique}", std::process::id()));
        std::fs::create_dir(&temporary).unwrap();
        std::fs::write(temporary.join(MODEL_LANDSCAPE), b"broken").unwrap();
        std::fs::copy(root.join(MODEL_GENERAL), temporary.join(MODEL_GENERAL)).unwrap();
        let mut models = Models::new(vec![temporary.clone(), root]);
        assert_eq!(models.pick(1920, 1080).unwrap().input_size(), (144, 256));
        let mut manual = Models::new(vec![temporary.clone()]);
        assert_eq!(manual.pick(1920, 1080).unwrap().input_size(), (256, 256));
        std::fs::remove_file(temporary.join(MODEL_LANDSCAPE)).unwrap();
        std::fs::remove_file(temporary.join(MODEL_GENERAL)).unwrap();
        std::fs::remove_dir(temporary).unwrap();
    }

    #[test]
    fn switching_effects_releases_previous_frames_and_none_stops_the_worker() {
        let mut processor = halves();
        let image = picture([0, 0, 255], 32, 18);
        let mut pixels = frame([120, 90, 80]);
        assert!(processor.apply_with(&Background::Image(image.clone()), &mut pixels, W, H));
        assert!(
            matches!(&processor.scratch, Scratch::Image(_, pixels) if pixels.len() == W * H * 4)
        );
        assert_eq!(Arc::strong_count(&image), 2);
        assert!(processor.apply_with(&Background::Blur, &mut pixels, W, H));
        assert!(
            matches!(&processor.scratch, Scratch::Blur(_, pixels) if pixels.len() == W * H * 4)
        );
        assert_eq!(Arc::strong_count(&image), 1);
        assert!(!processor.apply_with(&Background::None, &mut pixels, W, H));
        assert!(processor.worker.is_none());
        assert!(matches!(processor.scratch, Scratch::Empty));
        assert!(processor.apply_with(&Background::Image(image.clone()), &mut pixels, W, H));
        let mut small = vec![0; W * H];
        assert!(processor.apply_with(&Background::Image(image), &mut small, W / 2, H / 2));
        assert!(matches!(&processor.scratch, Scratch::Image(_, pixels) if pixels.len() == W * H));
    }

    #[test]
    fn without_model_files_nothing_is_available_and_frames_pass() {
        set_model_dirs(vec![std::env::temp_dir().join("dc-media-no-models-here")]);
        assert!(!available());
        assert!(model_paths().is_empty());
        let mut processor = Processor::new();
        let mut pixels = frame([5, 6, 7]);
        assert!(!processor.apply_with(&Background::Blur, &mut pixels, W, H));
        assert_eq!(pixels, frame([5, 6, 7]));
    }

    /// Milliseconds per frame `apply_with` takes on the capture thread at `fw` x `fh`, the mask coming from a stand-in
    /// at the model size the official graph would pick for that shape.
    fn ms_per_frame(background: &Background, fw: usize, fh: usize) -> f64 {
        let camera = test_camera(fw, fh);
        let (mw, mh) = if fw as f32 >= fh as f32 * 1.5 {
            (256, 144)
        } else {
            (256, 256)
        };
        let mut processor = Processor::with_segmenter(move || {
            let segment: Segment = Box::new(move |_: &[f32]| {
                (0..mw * mh)
                    .map(|i| if (i % mw) < mw / 2 { 1.0 } else { 0.0 })
                    .collect()
            });
            (segment, (mw, mh), (mw, mh))
        });
        let started = Instant::now();
        while processor.masks_done() == 0 && started.elapsed() < Duration::from_secs(5) {
            let mut pixels = camera.clone();
            processor.apply_with(background, &mut pixels, fw, fh);
        }
        // Warm the buffers, then time.
        for _ in 0..3 {
            let mut pixels = camera.clone();
            processor.apply_with(background, &mut pixels, fw, fh);
        }
        let frames = 20;
        let mut total = Duration::ZERO;
        for _ in 0..frames {
            let mut pixels = camera.clone();
            let started = Instant::now();
            processor.apply_with(background, &mut pixels, fw, fh);
            total += started.elapsed();
        }
        total.as_secs_f64() * 1000.0 / f64::from(frames)
    }

    fn test_camera(fw: usize, fh: usize) -> Vec<u8> {
        let mut camera = Vec::with_capacity(fw * fh * 4);
        for i in 0..fw * fh {
            let (x, y) = (i % fw, i / fw);
            camera.extend_from_slice(&[
                (x % 256) as u8,
                (y % 256) as u8,
                ((x + y) % 256) as u8,
                255,
            ]);
        }
        camera
    }

    #[test]
    fn bench_ms_per_frame() {
        for (fw, fh) in [(640, 480), (1280, 720)] {
            for (name, background) in [
                ("blur", Background::Blur),
                (
                    "image",
                    Background::Image(picture([30, 60, 90], 1920, 1080)),
                ),
            ] {
                let ms = ms_per_frame(&background, fw, fh);
                eprintln!("video background {name} at {fw}x{fh}: {ms:.2} ms per frame");
            }
        }
        // The model itself, when the local snapshot holds it.
        const FW: usize = 1280;
        const FH: usize = 720;
        let camera = test_camera(FW, FH);
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../design/snapshot/desktop/modules/discord_voice-1/discord_voice")
            .join(MODEL_LANDSCAPE);
        if let Ok(bytes) = std::fs::read(path) {
            let model = Arc::new(tflite::Model::parse(&bytes).unwrap());
            let mut interpreter = tflite::Interpreter::new(model);
            let mut input = Vec::new();
            composite::model_input(&camera, FW, FH, 256, 144, &mut input);
            interpreter.run(&input);
            let started = Instant::now();
            for _ in 0..5 {
                interpreter.run(&input);
            }
            eprintln!(
                "segmentation model (landscape): {:.2} ms per inference on its own thread",
                started.elapsed().as_secs_f64() * 200.0
            );
        }
    }
}
