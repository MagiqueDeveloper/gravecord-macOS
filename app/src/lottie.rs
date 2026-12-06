//! Lottie sticker art (`format_type` 3). The official client plays these with lottie-web on a canvas (module 148355);
//! here `rasterlottie` (pure Rust, MIT OR Apache-2.0, over tiny-skia) renders a frame to a PNG, off the UI thread.
//! The approach follows Serein's avatar worker, which uses the same crate.

use image::ImageEncoder;
use rasterlottie::{Animation, RasterFrame, RenderConfig, Renderer, Rgba8};

/// Microseconds spent parsing and preparing files, microseconds spent rendering frames, and how many of each, for the
/// capture log (`sticker state`).
pub static PARSE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static PARSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static RENDER_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static RENDERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A prepared animation. It holds its own copy of the parsed file (expressions resolved), which is what its frames are
/// drawn from; the parsed file itself is dropped once it is prepared.
type Prepared = rasterlottie::PreparedAnimation;

/// Render workers. A single worker caps total prepared animation memory at `WORKER_BUDGET`, saves a worker thread,
/// and keeps every batch for a file on the thread holding its `!Send` prepared animation.
const WORKERS: usize = 1;
/// Estimated bytes of prepared animations one worker keeps (a prepared animation is about thirty times its JSON), and
/// how long an unused one stays.
const WORKER_BUDGET: usize = 12 * 1024 * 1024;
const PREPARED_IDLE: std::time::Duration = std::time::Duration::from_secs(10);
/// Serializes `rasterlottie` `parse()` + `prepare()` across still decoders and the render worker so at most one
/// thread holds the temporary multi-copy AST clone at once. Per-frame `render_frame()` runs outside this lock.
static LOTTIE_PREPARE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

type Reply = Vec<(usize, Option<image::RgbaImage>)>;

struct Task {
    id: u64,
    json: std::sync::Arc<Vec<u8>>,
    frames: usize,
    indices: Vec<usize>,
    size: u32,
    reply: std::sync::mpsc::Sender<Reply>,
}

/// What a worker is asked: frames of a file, or to let go of every prepared animation it keeps.
enum Job {
    Render(Task),
    Release,
}

static POOL: std::sync::OnceLock<Vec<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();

fn workers() -> &'static [std::sync::mpsc::Sender<Job>] {
    POOL.get_or_init(|| {
        (0..WORKERS)
            .map(|index| {
                let (send, receive) = std::sync::mpsc::channel::<Job>();
                std::thread::Builder::new()
                    .name(format!("lottie-{index}"))
                    .spawn(move || worker(receive))
                    .expect("a lottie worker thread");
                send
            })
            .collect()
    })
}

struct Kept {
    id: u64,
    bytes: usize,
    used: std::time::Instant,
    prepared: Prepared,
}

/// Drops the prepared animations every worker keeps (`ui::memory_release`): a file asked for again is prepared again.
/// Starts no worker.
pub fn release_prepared() {
    #[cfg(feature = "capture")]
    if crate::perf::legacy("lottie") {
        return;
    }
    for worker in POOL.get().into_iter().flatten() {
        let _ = worker.send(Job::Release);
    }
}

fn prepare_locked(json: &[u8]) -> Option<Prepared> {
    let _guard = LOTTIE_PREPARE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let animation = parse(json)?;
    Renderer::default().prepare(&animation).ok()
}

/// Drops the oldest cached entries until adding `needed` bytes fits within `budget` (or `kept` is empty when
/// `needed` exceeds `budget`), freeing old ASTs before parsing the next file.
fn evict_before_prepare(kept: &mut Vec<Kept>, needed: usize, budget: usize) {
    let limit = budget.saturating_sub(needed);
    while kept.iter().map(|entry| entry.bytes).sum::<usize>() > limit {
        let Some(oldest) = (0..kept.len()).min_by_key(|index| kept[*index].used) else {
            break;
        };
        kept.remove(oldest);
    }
}

fn drop_kept(kept: &mut Vec<Kept>) {
    if !kept.is_empty() || kept.capacity() > 0 {
        *kept = Vec::new();
        crate::heap_trim::wake();
    }
}

fn worker(receive: std::sync::mpsc::Receiver<Job>) {
    let mut kept: Vec<Kept> = Vec::new();
    loop {
        match receive.recv_timeout(PREPARED_IDLE) {
            Ok(Job::Render(task)) => {
                let reply = task.reply.clone();
                let _ = reply.send(render_task(&mut kept, &task));
            }
            Ok(Job::Release) => drop_kept(&mut kept),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => drop_kept(&mut kept),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn render_task(kept: &mut Vec<Kept>, task: &Task) -> Reply {
    use std::sync::atomic::Ordering::Relaxed;
    let now = std::time::Instant::now();
    kept.retain(|entry| now.duration_since(entry.used) < PREPARED_IDLE);
    let at = match kept.iter().position(|entry| entry.id == task.id) {
        Some(at) => {
            kept[at].used = now;
            Some(at)
        }
        None => {
            let bytes = task.json.len().saturating_mul(30);
            evict_before_prepare(kept, bytes, WORKER_BUDGET);
            let started = std::time::Instant::now();
            let built = prepare_locked(&task.json);
            PARSE_US.fetch_add(started.elapsed().as_micros() as u64, Relaxed);
            PARSES.fetch_add(1, Relaxed);
            built.map(|prepared| {
                kept.push(Kept {
                    id: task.id,
                    bytes,
                    used: now,
                    prepared,
                });
                kept.len() - 1
            })
        }
    };
    task.indices
        .iter()
        .map(|index| {
            let started = std::time::Instant::now();
            let frame = at.and_then(|at| {
                let prepared = &kept[at].prepared;
                let animation = prepared.animation();
                let frame_at = animation.in_point + (*index).min(task.frames - 1) as f32;
                let rendered = prepared
                    .render_frame(frame_at, config_for(animation, task.size))
                    .ok()?;
                let (pixels, width, height) = unpremultiply(rendered);
                image::RgbaImage::from_raw(width, height, pixels)
            });
            RENDER_US.fetch_add(started.elapsed().as_micros() as u64, Relaxed);
            RENDERS.fetch_add(1, Relaxed);
            (*index, frame)
        })
        .collect()
}

/// The largest sticker file read (the official files are a few tens of KiB).
const MAX_JSON: usize = 512 * 1024;
/// The largest canvas an animation may declare.
const MAX_DIMENSION: u32 = 1024;

/// The first frame of a Lottie file, `size` pixels on its longer side, as PNG bytes.
pub fn first_frame_png(json: &[u8], size: u32) -> Option<Vec<u8>> {
    frame_png(json, size, None)
}

/// Frame `frame` (in the animation's own frame numbers; `None` is its in point) as PNG bytes.
pub fn frame_png(json: &[u8], size: u32, frame: Option<f32>) -> Option<Vec<u8>> {
    let prepared = prepare_locked(json)?;
    let animation = prepared.animation();
    let at = frame.unwrap_or(animation.in_point);
    let rendered = prepared
        .render_frame(at, config_for(animation, size))
        .ok()?;
    drop(prepared);
    let (pixels, width, height) = unpremultiply(rendered);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

/// The top-level fields of a Lottie file, as `rasterlottie::Animation` names them; the layers and assets are skipped
/// without being kept.
#[derive(serde::Deserialize)]
struct Header {
    #[serde(rename = "fr")]
    frame_rate: f32,
    #[serde(rename = "ip")]
    in_point: f32,
    #[serde(rename = "op")]
    out_point: f32,
    #[serde(rename = "w")]
    width: u32,
    #[serde(rename = "h")]
    height: u32,
}

impl Header {
    /// The header of a file [`parse`] would take: no larger than [`MAX_JSON`], with a canvas of 1 to
    /// [`MAX_DIMENSION`] pixels a side.
    fn read(json: &[u8]) -> Option<Self> {
        if json.len() > MAX_JSON {
            return None;
        }
        let header: Header = serde_json::from_slice(json).ok()?;
        ((1..=MAX_DIMENSION).contains(&header.width)
            && (1..=MAX_DIMENSION).contains(&header.height))
        .then_some(header)
    }
}

fn parse(json: &[u8]) -> Option<Animation> {
    if json.len() > MAX_JSON {
        return None;
    }
    let animation = Animation::from_json_str(std::str::from_utf8(json).ok()?).ok()?;
    if animation.width == 0
        || animation.height == 0
        || animation.width > MAX_DIMENSION
        || animation.height > MAX_DIMENSION
    {
        return None;
    }
    Some(animation)
}

fn config_for(animation: &Animation, size: u32) -> RenderConfig {
    let scale = size as f32 / animation.width.max(animation.height) as f32;
    RenderConfig::new(Rgba8::TRANSPARENT, scale)
}

/// The renderer returns premultiplied pixels; PNG and GPUI's images hold straight alpha.
fn unpremultiply(rendered: RasterFrame) -> (Vec<u8>, u32, u32) {
    let mut pixels = rendered.pixels;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    (pixels, rendered.width, rendered.height)
}

/// A Lottie file played frame by frame. The official player (module 445972, rlottie) reads the frame count
/// and rate from the file: `lottie_frame_count` is the in point to the out point, and frame `i` is drawn at the in
/// point plus `i`.
///
/// Only the file itself is kept. The parsed animation is about thirty times the size of the JSON, so it lives for
/// one render job and is dropped with it.
pub struct Source {
    /// Key of this file in its worker's prepared-animation cache.
    id: u64,
    json: std::sync::Arc<Vec<u8>>,
    frames: usize,
    frame_rate: f32,
}

impl Source {
    /// The file's frame count and rate, from its top-level fields only. Parsing the whole animation here (as the
    /// worker does again when it renders) took some 30 MB for a moment per sticker, on as many threads as a picker
    /// opened stickers at once. A file whose layers do not parse is caught by the worker, whose frames then fail.
    pub fn parse(json: &[u8]) -> Option<Self> {
        let header = Header::read(json)?;
        let frames = ((header.out_point - header.in_point).max(0.).floor() as usize).max(1);
        (header.frame_rate > 0.).then(|| Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            json: std::sync::Arc::new(json.to_vec()),
            frames,
            frame_rate: header.frame_rate,
        })
    }

    pub fn frame_count(&self) -> usize {
        self.frames
    }

    /// The file's frame rate in frames per second.
    pub fn frame_rate(&self) -> f32 {
        self.frame_rate
    }

    #[cfg(test)]
    /// Frame `index` as straight-alpha RGBA pixels, `size` on the longer side.
    pub fn render(&self, index: usize, size: u32) -> Option<image::RgbaImage> {
        self.render_many(&[index], size).pop()?.1
    }

    /// The frames `indices`, each as straight-alpha RGBA pixels, `size` on the longer side. The file is parsed and
    /// prepared once for the whole batch.
    pub fn render_many(
        &self,
        indices: &[usize],
        size: u32,
    ) -> Vec<(usize, Option<image::RgbaImage>)> {
        let (reply, answer) = std::sync::mpsc::channel();
        let pool = workers();
        let sent = pool[self.id as usize % pool.len()].send(Job::Render(Task {
            id: self.id,
            json: self.json.clone(),
            frames: self.frames,
            indices: indices.to_vec(),
            size,
            reply,
        }));
        match sent.ok().and_then(|()| answer.recv().ok()) {
            Some(frames) => frames,
            None => indices.iter().map(|index| (*index, None)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One 100 by 100 layer holding a filled red rectangle.
    const SQUARE: &str = include_str!("../../tests/fixtures/sticker_square.json");

    #[test]
    fn a_frame_renders_to_a_png_with_transparent_corners() {
        let png = first_frame_png(SQUARE.as_bytes(), 50).expect("renders");
        let decoded = image::load_from_memory(&png).expect("png").to_rgba8();
        assert_eq!(decoded.dimensions(), (50, 50));
        assert_eq!(decoded.get_pixel(0, 0)[3], 0);
        let middle = decoded.get_pixel(25, 25);
        assert!(middle[0] > 240 && middle[1] < 15 && middle[3] == 255);
    }

    /// `GRAVECORD_LOTTIE_FILE=<json> cargo test -p gravecord lottie::tests::frame_cost -- --ignored --nocapture`
    /// prints what one frame of a real sticker costs at the picker's and the message list's device sizes.
    #[test]
    #[ignore]
    fn frame_cost() {
        let path = std::env::var("GRAVECORD_LOTTIE_FILE").expect("GRAVECORD_LOTTIE_FILE");
        let json = std::fs::read(path).expect("read");
        let source = Source::parse(&json).expect("parses");
        println!(
            "frames={} fps={}",
            source.frame_count(),
            source.frame_rate()
        );
        for size in [96, 192, 160, 320] {
            let _ = source.render(0, size);
            let started = std::time::Instant::now();
            let runs = source.frame_count().min(60);
            for index in 0..runs {
                source.render(index, size).expect("renders");
            }
            let each = started.elapsed() / runs as u32;
            println!("size={size} per_frame={each:?} bytes={}", size * size * 4);
        }
    }

    #[test]
    fn the_header_reads_what_the_whole_file_says() {
        let source = Source::parse(SQUARE.as_bytes()).expect("parses");
        let animation = parse(SQUARE.as_bytes()).expect("parses");
        assert_eq!(
            source.frame_count(),
            (animation.duration_frames().floor() as usize).max(1)
        );
        assert_eq!(source.frame_rate(), animation.frame_rate);
        assert!(Source::parse(b"not json").is_none());
        assert!(Source::parse(br#"{"fr":30,"ip":0,"op":30,"w":0,"h":100}"#).is_none());
        assert!(Source::parse(br#"{"fr":30,"ip":0,"op":30,"w":100,"h":2000}"#).is_none());
        assert!(Source::parse(br#"{"fr":0,"ip":0,"op":30,"w":100,"h":100}"#).is_none());
        // Layers that do not parse pass the header; the worker's frames then fail.
        let broken = br#"{"fr":30,"ip":0,"op":30,"w":100,"h":100,"layers":5}"#;
        assert!(parse(broken).is_none());
        let source = Source::parse(broken).expect("the header reads");
        assert!(source.render(0, 50).is_none());
    }
    /// A file whose prepared animation was released renders again (its worker prepares it anew).
    #[test]
    fn a_released_file_renders_again() {
        let source = Source::parse(SQUARE.as_bytes()).expect("parses");
        assert!(source.render(0, 50).is_some());
        release_prepared();
        assert!(source.render(0, 50).is_some());
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(first_frame_png(b"not json", 50).is_none());
        assert!(first_frame_png(&vec![b' '; MAX_JSON + 1], 50).is_none());
    }

    #[test]
    fn evict_before_prepare_drops_oldest_entries_to_make_room() {
        let now = std::time::Instant::now();
        let entry = |id: u64, bytes: usize, age_secs: u64| Kept {
            id,
            bytes,
            used: now - std::time::Duration::from_secs(age_secs),
            prepared: prepare_locked(SQUARE.as_bytes()).expect("prepares"),
        };
        let mut kept = vec![entry(1, 5, 30), entry(2, 5, 10), entry(3, 2, 20)];
        // Adding 6 bytes under a 12-byte budget requires existing entries <= 6 bytes.
        evict_before_prepare(&mut kept, 6, 12);
        let ids: Vec<u64> = kept.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, vec![2]);
        // An entry larger than the whole budget empties the cache before parsing.
        evict_before_prepare(&mut kept, 15, 12);
        assert!(kept.is_empty());
    }
}
