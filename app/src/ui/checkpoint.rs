//! Checkpoint 2026 full-screen interactive year-in-review experience, guild-rail entrypoint,
//! intro & relaunch coachmarks, account popout item, user profile popout card, and chat share
//! card renderers (V2026 & V2025).
//!
//! Server-driven visibility and auto-expiry match official Discord build 685495 (`142617`, `193408`,
//! `338803`, `395377`, `402102`, `407905`, `503235`, `713235`, `719718`, `796104`, `817379`,
//! `819648`, `847011`, `878358`, `913417`, `323692`):
//! - Account popout item (`913417.ti`), user profile popout card (`395377.ex`), and V2026 share
//!   card CTA button (`878358.A`): gated solely by `2026-09-build-a-bear` == variant 1.
//! - Guild rail button & intro coachmark (`193408.K`, `338803.$L`): `2026-11-checkpoint-intro`
//!   == variant 1 AND `DismissibleContent.BUILD_A_BEAR_INTRO` (875) undismissed.
//! - Avatar relaunch coachmark (`913417.iQ`, `ec`): `2026-11-checkpoint-intro` == variant 1,
//!   bit 875 dismissed, `BUILD_A_BEAR_RELAUNCH_COACHMARK` (913) undismissed, and the full-screen
//!   layer transitioned open -> closed in this session.
//! - Chat share cards (`713235.tm`, component type 20): V2025 (`version == 0`) always renders;
//!   V2026 (`version == 1`) is gated strictly by `2026-09-build-a-bear-cards` == variant 1.
//! - There are zero hardcoded end dates anywhere in the official client: Checkpoint disappears the
//!   instant the server turns off those experiments.

use super::checkpoint_data::{
    self as data, AUDIO_MUSIC_LOOP, AUDIO_SFX_BACK, BG_VIDEO_URL, AUDIO_SFX_BEAM_OUT, AUDIO_SFX_FORWARD,
    AUDIO_SFX_HOVER, AUDIO_SFX_SAVE, AUDIO_SFX_SELECT, AUDIO_STINGER_M, AUDIO_STINGER_N,
    AUDIO_STINGER_O, AUDIO_STINGER_R, AUDIO_STINGER_T, AUDIO_STINGER_Y, AURAS, BASES, CARD_TEXTURE_KEY, CARD_TEXTURE_URL,
    COACHMARK_GRAPHIC_KEY, COACHMARK_GRAPHIC_URL, DISMISS_INTRO, DISMISS_RELAUNCH, EXP_CARDS,
    EXP_INTRO, EXP_MAIN, FACES, GAME_TIME_APNG_URL, GAME_TIME_STATIC_URL, GLOBE_APNG_URL,
    GLOBE_STATIC_URL, HATS, LAB_TEX_BASE_SHADOW_URL, LAB_TEX_BG_URL, LAB_TEX_MG_BOTTOM_URL,
    LAB_TEX_MG_LIGHT_URL, LAB_TEX_MG_TOP_URL,
    LAB_TEX_SKY_URL, MESSAGES_APNG_URL, MESSAGES_STATIC_URL, OUTFITS, Rarity, SHOES, TraitOption,
    V2025_ASSET_BG_KEY, V2025_ASSET_BG_URL, VOICE_BG_APNG_URL, VOICE_BG_STATIC_URL, WEARABLES,
    cp_fmt, cp_str, palette_for_id, palette_id_for_base, v2025_persona, wearable_behind_body,
};
use super::motion::{self, Ease, PopKind, PopSide, Popout as _, Posed as _, Pose};
use super::tooltip::{Body, Side, Tip};
use super::{Root, color, unwrap_rest_response};
use crate::net::Request;
use gpui::{
    AnyElement, BoxShadow, Context, FontWeight, ImageSource, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, RenderImage,
    SharedString, canvas, deferred, div, hsla, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgba, svg,
};
use image::AnimationDecoder as _;
use serde_json::{Value, json};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CYAN_PRIMARY: u32 = 0x34e2f1ff;
const BTN_BORDER_DEFAULT: u32 = 0x1482a7ff;
const BTN_SHADOW_DEFAULT: u32 = 0x3fc7d2ff;
const CARD_SERVER_BG: u32 = 0x04363abf;
const CHECKPOINT_WHITE: u32 = 0xdfdfdfff;
/// Help article behind the Home disclaimer's link (`652215.js` `CHECKPOINT:"36415877391511"`).
const CHECKPOINT_ARTICLE_URL: &str = "https://support.discord.com/hc/articles/36415877391511";
const LAB_TILE_BG: u32 = 0x0c1e24ee;

/// Persisted store key for volume and mute (`719718` `Checkpoint2026Store`, cleared on logout).
pub(crate) const STORE_KEY: &str = "Checkpoint2026Store";
/// Image cache prefix for decoded Checkpoint 2026 APNG animations (`323692.js`).
pub(crate) const APNG_PREFIX: &str = "cp-apng:";
/// Hard download-size cap for Checkpoint APNG fetches (8 MiB).
pub(crate) const APNG_MAX_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Most frames one APNG loop may declare before it falls back to static art.
pub(crate) const APNG_MAX_FRAMES: usize = 300;

pub(crate) const KEY_GET: &str = "checkpoint:get";
pub(crate) const KEY_COMPLETE: &str = "checkpoint:complete";
pub(crate) const KEY_RESET: &str = "checkpoint:reset";
pub(crate) const KEY_SHARE: &str = "checkpoint:share";
pub(crate) const KEY_SIDEKICK_DM_CHANNEL: &str = "checkpoint:sidekick-dm-channel";
pub(crate) const KEY_SIDEKICK_DM_SEND: &str = "checkpoint:sidekick-dm-send";

/// A Checkpoint card share in flight: one post per picked destination, answered as one result
/// (`323692.js` `iC` awaits `796104.js` `jA`, which uses `Promise.allSettled` and throws on the first rejection).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShareBatch {
    pub id: u64,
    pub pending: usize,
    pub failed: bool,
}

/// A fresh id for the next share batch.
pub(crate) fn next_share_batch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Full-screen overlay transition duration (`361158.js` / `535978.css`: `150ms ease-in-out`).
const OVERLAY_TRANSITION_MS: f64 = 150.0;
/// Content layer enter timing when crossing between stats and lab screens (`1437.js` `I7`: delay 200ms, duration 125ms).
const CONTENT_ENTER_DELAY_MS: f64 = 200.0;
const CONTENT_ENTER_MS: f64 = 125.0;
/// Character save beam-out duration (`323692.js` exit animation).
const BEAM_OUT_MS: f64 = 750.0;
/// Keyboard arrow throttle (`323692.js` `aX`: `500ms`).
const ARROW_THROTTLE_MS: u64 = 500;
/// Emoji 3D cube auto-rotation speeds (`323692.js` `rc`: `70 deg/s` X, `40 deg/s` Y).
const CUBE_ROT_X_DEG_PER_SEC: f64 = 70.0;
const CUBE_ROT_Y_DEG_PER_SEC: f64 = 40.0;
/// Redraw step for the auto-rotating emoji cube.
const CUBE_FRAME_MS: f64 = 33.0;
/// Maximum character count for the sidekick message textarea (`323692.js` `ry`).
const SIDEKICK_MAX_CHARS: usize = 250;

/// Renders an app SVG icon tinted with an explicit `Rgba` color.
fn icon(name: &str, sz: f32, tint: gpui::Rgba) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(sz))
        .text_color(tint)
}

/// Frames kept waiting between the decode worker of a streamed loop and the UI (the shown frame is one more).
const APNG_STREAM_RING: usize = 1;
/// A loop whose frames fit in this many bytes at their stored size is decoded once and kept whole; a larger one
/// is streamed from its compressed bytes.
const APNG_KEEP_ALL_BYTES: u64 = 8 * 1024 * 1024;
/// Largest canvas one decoded frame may have (`width * height * 4`).
const APNG_MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

/// An APNG loop playing on the motion clock from the moment its first frame is ready. Small loops hold every
/// frame; large ones hold only the shown frame plus at most [`APNG_STREAM_RING`] decoded ahead by a worker that
/// owns the compressed bytes and restarts its decoder at the loop point.
pub(crate) struct ApngAnim {
    delays: Vec<u32>,
    total_ms: u32,
    frames: ApngFrames,
    started_ms: std::cell::Cell<Option<f64>>,
    /// Frames replaced on screen, waiting for `drop_image`.
    retired: std::cell::RefCell<Vec<Arc<RenderImage>>>,
}

enum ApngFrames {
    All(Vec<Arc<RenderImage>>),
    Stream {
        rx: std::sync::mpsc::Receiver<(usize, Arc<RenderImage>)>,
        shown: std::cell::RefCell<Option<(usize, Arc<RenderImage>)>>,
        /// The worker stopped before its first frame (a decoder this system lacks).
        failed: std::cell::Cell<bool>,
    },
}

/// The frame of a loop with these `delays` (summing to `total_ms`) shown `elapsed_ms` after it started.
fn loop_frame_index(delays: &[u32], total_ms: u32, elapsed_ms: f64) -> usize {
    if delays.len() <= 1 || total_ms == 0 {
        return 0;
    }
    let t = (elapsed_ms.max(0.0) as u64 % u64::from(total_ms)) as u32;
    let mut acc = 0u32;
    for (index, dur) in delays.iter().enumerate() {
        acc = acc.saturating_add(*dur);
        if t < acc {
            return index;
        }
    }
    0
}

impl ApngAnim {
    fn frame_index_at(&self, elapsed_ms: f64) -> usize {
        loop_frame_index(&self.delays, self.total_ms, elapsed_ms)
    }

    fn elapsed(&self, now_ms: f64) -> f64 {
        self.started_ms.get().map_or(0.0, |start| now_ms - start)
    }

    pub(crate) fn frame_at(&self, now_ms: f64) -> Option<Arc<RenderImage>> {
        match &self.frames {
            ApngFrames::All(frames) => {
                if self.started_ms.get().is_none() {
                    self.started_ms.set(Some(now_ms));
                }
                let index = if motion::reduced() {
                    0
                } else {
                    self.frame_index_at(self.elapsed(now_ms))
                };
                frames.get(index).or_else(|| frames.first()).cloned()
            }
            ApngFrames::Stream { rx, shown, failed } => {
                let mut shown = shown.borrow_mut();
                let count = self.delays.len().max(1);
                loop {
                    if let Some((index, image)) = shown.as_ref() {
                        let want = self.frame_index_at(self.elapsed(now_ms));
                        // Frames arrive in play order: pull until the wanted one, and hold a frame that is ahead
                        // of the clock (more than half a loop "behind" means it is ahead).
                        let behind = (want + count - index) % count;
                        if behind == 0 || behind > count / 2 || motion::reduced() {
                            return Some(image.clone());
                        }
                    }
                    match rx.try_recv() {
                        Ok(next) => {
                            if self.started_ms.get().is_none() {
                                self.started_ms.set(Some(now_ms));
                            }
                            if let Some((_, old)) = shown.replace(next) {
                                self.retired.borrow_mut().push(old);
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) if shown.is_none() => {
                            failed.set(true);
                            return None;
                        }
                        Err(_) => return shown.as_ref().map(|(_, image)| image.clone()),
                    }
                }
            }
        }
    }

    /// Milliseconds until the next frame boundary, or `None` if static.
    pub(crate) fn next_frame_in_ms(&self, now_ms: f64) -> Option<f64> {
        if motion::reduced() {
            return None;
        }
        if let ApngFrames::Stream { failed, .. } = &self.frames
            && failed.get()
        {
            return None;
        }
        if self.started_ms.get().is_none() && matches!(self.frames, ApngFrames::Stream { .. }) {
            // A streamed loop whose first frame is still being decoded.
            return Some(16.0);
        }
        if self.delays.len() <= 1 || self.total_ms == 0 {
            return None;
        }
        let t = (self.elapsed(now_ms).max(0.0) as u64 % u64::from(self.total_ms)) as u32;
        let mut acc = 0u32;
        for dur in &self.delays {
            acc = acc.saturating_add(*dur);
            if t < acc {
                return Some(f64::from((acc - t).max(16)));
            }
        }
        Some(16.0)
    }

    /// Frames this loop no longer shows, for `drop_image`.
    /// A streamed loop whose worker ended before its first frame.
    fn stream_failed(&self) -> bool {
        matches!(&self.frames, ApngFrames::Stream { failed, .. } if failed.get())
    }

    pub(crate) fn take_retired(&self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut *self.retired.borrow_mut())
    }

    /// Every frame this loop holds, for `drop_image` when it is released; a stream worker ends once its
    /// receiver is gone.
    pub(crate) fn into_images(self) -> Vec<Arc<RenderImage>> {
        let mut images = self.retired.into_inner();
        match self.frames {
            ApngFrames::All(frames) => images.extend(frames),
            ApngFrames::Stream { shown, .. } => images.extend(shown.into_inner().map(|(_, image)| image)),
        }
        images
    }

    /// Decoded bytes held on the UI side right now (the stream's waiting frames are not counted).
    #[cfg(test)]
    fn held_bytes(&self) -> u64 {
        let size = |image: &Arc<RenderImage>| {
            let s = image.size(0);
            u64::from(s.width.0.max(0) as u32) * u64::from(s.height.0.max(0) as u32) * 4
        };
        match &self.frames {
            ApngFrames::All(frames) => frames.iter().map(size).sum(),
            ApngFrames::Stream { shown, .. } => shown.borrow().as_ref().map_or(0, |(_, i)| size(i)),
        }
    }
}

thread_local! {
    /// APNG keys whose decode was refused (unreadable, too large a canvas or too many frames) in this session:
    /// they stay on the static image and are not downloaded again.
    static APNG_STATIC_ONLY: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

/// Every size of the backdrop clip shares one entry: a clip this system cannot decode fails at any size.
fn apng_static_only_key(key: &str) -> &str {
    if key
        .strip_prefix(APNG_PREFIX)
        .is_some_and(|rest| rest.starts_with(BG_VIDEO_PREFIX))
    {
        "cp-apng:bg-video"
    } else {
        key
    }
}

fn mark_apng_static_only(key: &str) {
    let key = apng_static_only_key(key).to_owned();
    APNG_STATIC_ONLY.with(|keys| {
        keys.borrow_mut().insert(key);
    });
}

fn apng_is_static_only(key: &str) -> bool {
    let key = apng_static_only_key(key);
    APNG_STATIC_ONLY.with(|keys| keys.borrow().contains(key))
}

/// The card wordmark's mask art (`34494.css` `.full_53vI71` / `.short_53vI71`: `mask-image:url("/assets/<hash>.svg")`),
/// fetched from the web app the first time a V2026 card is drawn and kept as outlines.
const WORDMARK_FULL: &str = "0bf5537ed55246e9";
const WORDMARK_SHORT: &str = "f93f1b48604a8834";

/// One wordmark outline: its viewBox size and its closed subpaths in viewBox units.
#[derive(Debug, PartialEq)]
struct WordmarkShape {
    view: (f32, f32),
    subpaths: Vec<Vec<(f32, f32)>>,
}

fn wordmark_shapes() -> &'static std::sync::Mutex<std::collections::HashMap<&'static str, Arc<WordmarkShape>>> {
    static SHAPES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<&'static str, Arc<WordmarkShape>>>,
    > = std::sync::OnceLock::new();
    SHAPES.get_or_init(Default::default)
}

static WORDMARKS_ATTEMPTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Line segments each quadratic or cubic curve of a wordmark outline is cut into.
const WORDMARK_CURVE_STEPS: usize = 8;

/// The points along a quadratic (`c2` is `None`) or cubic curve from `from`, after it, ending on `to`.
fn flatten_curve(
    from: (f32, f32),
    c1: (f32, f32),
    c2: Option<(f32, f32)>,
    to: (f32, f32),
    out: &mut Vec<(f32, f32)>,
) {
    for step in 1..=WORDMARK_CURVE_STEPS {
        let t = step as f32 / WORDMARK_CURVE_STEPS as f32;
        let u = 1. - t;
        let (a, b, c, d) = match c2 {
            None => (u * u, 2. * u * t, 0., t * t),
            Some(_) => (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t),
        };
        let c2 = c2.unwrap_or_default();
        out.push((
            a * from.0 + b * c1.0 + c * c2.0 + d * to.0,
            a * from.1 + b * c1.1 + c * c2.1 + d * to.1,
        ));
    }
}

/// The outline of an SVG's paths: moves and lines, curves cut into `WORDMARK_CURVE_STEPS` lines.
fn parse_wordmark(svg: &[u8]) -> Option<WordmarkShape> {
    use resvg::usvg;
    use usvg::tiny_skia_path::PathSegment;
    fn collect(group: &usvg::Group, out: &mut Vec<Vec<(f32, f32)>>) {
        for node in group.children() {
            match node {
                usvg::Node::Group(inner) => collect(inner, out),
                usvg::Node::Path(path) => {
                    let Some(data) = path.data().clone().transform(path.abs_transform()) else {
                        continue;
                    };
                    let mut current: Vec<(f32, f32)> = Vec::new();
                    for segment in data.segments() {
                        match segment {
                            PathSegment::MoveTo(p) => {
                                if current.len() > 2 {
                                    out.push(std::mem::take(&mut current));
                                }
                                current = vec![(p.x, p.y)];
                            }
                            PathSegment::LineTo(p) => current.push((p.x, p.y)),
                            PathSegment::QuadTo(c, p) => {
                                let from = current.last().copied().unwrap_or((p.x, p.y));
                                flatten_curve(from, (c.x, c.y), None, (p.x, p.y), &mut current);
                            }
                            PathSegment::CubicTo(c1, c2, p) => {
                                let from = current.last().copied().unwrap_or((p.x, p.y));
                                flatten_curve(
                                    from,
                                    (c1.x, c1.y),
                                    Some((c2.x, c2.y)),
                                    (p.x, p.y),
                                    &mut current,
                                );
                            }
                            PathSegment::Close => {
                                if current.len() > 2 {
                                    out.push(std::mem::take(&mut current));
                                }
                            }
                        }
                    }
                    if current.len() > 2 {
                        out.push(current);
                    }
                }
                _ => {}
            }
        }
    }
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let mut subpaths = Vec::new();
    collect(tree.root(), &mut subpaths);
    (!subpaths.is_empty()).then(|| WordmarkShape {
        view: (size.width(), size.height()),
        subpaths,
    })
}

fn fetch_wordmarks_blocking() -> Option<Vec<(&'static str, Arc<WordmarkShape>)>> {
    let client = dc_http::Client::new(
        dc_proto::secrets::Token::new(""),
        dc_proto::identity::Identity::new(),
    )
    .ok()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let mut shapes = Vec::new();
    for hash in [WORDMARK_FULL, WORDMARK_SHORT] {
        let url = format!("{}/assets/{hash}.svg", dc_proto::pin::WEBAPP_ORIGIN);
        let bytes = rt.block_on(client.fetch_public(&url)).ok()?;
        shapes.push((hash, Arc::new(parse_wordmark(&bytes)?)));
    }
    Some(shapes)
}

fn ensure_wordmarks_loaded_with<F>(
    attempted: &'static std::sync::atomic::AtomicBool,
    fetch: F,
    cx: &mut gpui::App,
) where
    F: FnOnce() -> Option<Vec<(&'static str, Arc<WordmarkShape>)>> + Send + 'static,
{
    use std::sync::atomic::Ordering;
    if attempted.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        let loaded = cx.background_executor().spawn(async move { fetch() }).await;
        if let Some(shapes) = loaded {
            if let Ok(mut known) = wordmark_shapes().lock() {
                known.extend(shapes);
            }
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
}

/// Fetches both wordmark masks at most once per run, off the UI thread (no account involved), and redraws when
/// they land. A failed attempt stays marked so later renders do not retry on every frame.
fn ensure_wordmarks_loaded(cx: &mut gpui::App) {
    if crate::storage::is_capture_run() || std::env::var_os("GRAVECORD_INERT").is_some() {
        return;
    }
    ensure_wordmarks_loaded_with(&WORDMARKS_ATTEMPTED, fetch_wordmarks_blocking, cx);
}

/// The wordmark mask painted in `color`, stretched over its box (`mask-size:100% 100%`); nothing until it has loaded.
fn wordmark_element(full: bool, color: gpui::Rgba) -> Option<AnyElement> {
    let hash = if full { WORDMARK_FULL } else { WORDMARK_SHORT };
    let shape = wordmark_shapes().lock().ok()?.get(hash).cloned()?;
    Some(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let sx = f32::from(bounds.size.width) / shape.view.0.max(1.0);
                let sy = f32::from(bounds.size.height) / shape.view.1.max(1.0);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let mut pb = PathBuilder::fill();
                for subpath in &shape.subpaths {
                    for (i, (x, y)) in subpath.iter().enumerate() {
                        let pt = point(px(ox + x * sx), px(oy + y * sy));
                        if i == 0 {
                            pb.move_to(pt);
                        } else {
                            pb.line_to(pt);
                        }
                    }
                    pb.close();
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full()
        .into_any_element(),
    )
}

/// The id of one rendered chat card: its message and its component.
fn checkpoint_card_id(message_id: dc_state::Id, component_id: &str) -> String {
    format!("cp26-chat-card-{message_id}-{component_id}")
}

/// Releases decoded frames from the GPU atlas once the current frame is done with them.
fn drop_checkpoint_images(images: Vec<Arc<RenderImage>>, cx: &mut Context<Root>) {
    if images.is_empty() {
        return;
    }
    cx.defer(move |cx| {
        for image in images {
            cx.drop_image(image, None);
        }
    });
}

/// The size a loop is stored at. The Clyde logo is painted in a 46px slot (`.logo_W1eFn-{height:46px;width:46px}`),
/// so it keeps 92px frames (2x) instead of its 256px canvas; the other loops are painted at or above their canvas.
fn apng_target_size(key: &str) -> Option<(u32, u32)> {
    key.strip_prefix(APNG_PREFIX)
        .is_some_and(|name| name.starts_with("clyde-"))
        .then_some((92, 92))
}

/// Per-frame delays (ms) of an APNG read from its `fcTL` chunks without decoding pixels, in play order.
fn apng_frame_delays(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut delays = Vec::new();
    let mut pos = 8usize;
    while pos.checked_add(12).is_some_and(|end| end <= bytes.len()) {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        if data_end.checked_add(4)? > bytes.len() {
            break;
        }
        if kind == b"fcTL" && len >= 26 {
            let num = u32::from(u16::from_be_bytes([bytes[data_start + 20], bytes[data_start + 21]]));
            let den = u32::from(u16::from_be_bytes([bytes[data_start + 22], bytes[data_start + 23]]));
            // A zero denominator means hundredths of a second (APNG spec).
            let ms = num * 1000 / if den == 0 { 100 } else { den };
            delays.push(if ms == 0 { 33 } else { ms.max(16) });
            if delays.len() > APNG_MAX_FRAMES {
                return None;
            }
        }
        if kind == b"IEND" {
            break;
        }
        pos = data_end + 4;
    }
    Some(delays)
}

/// One decoded RGBA frame as a BGRA `RenderImage`, scaled down to `target` (smoothed, as a browser scales an
/// `<img>`) when it is larger.
fn apng_render_image(mut rgba: image::RgbaImage, target: Option<(u32, u32)>) -> Arc<RenderImage> {
    if let Some((tw, th)) = target
        && tw > 0
        && th > 0
        && (rgba.width() > tw || rgba.height() > th)
    {
        rgba = image::imageops::resize(&rgba, tw, th, image::imageops::FilterType::Triangle);
    }
    for px_chunk in rgba.as_chunks_mut::<4>().0 {
        px_chunk.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

/// The size a loop's frames are stored at: `target` when smaller than the canvas, else the canvas.
fn apng_stored_size(canvas: (u32, u32), target: Option<(u32, u32)>) -> (u32, u32) {
    match target {
        Some((tw, th)) if tw > 0 && th > 0 && (canvas.0 > tw || canvas.1 > th) => (tw, th),
        _ => canvas,
    }
}

/// Decodes raw PNG/APNG bytes (off the UI thread) into a loop. A loop whose frames fit
/// [`APNG_KEEP_ALL_BYTES`] at their stored size keeps them all; a larger one becomes a stream whose worker
/// thread decodes frame by frame into a bounded channel, so at most [`APNG_STREAM_RING`] frames wait at once.
fn decode_apng_frames(bytes: &[u8], target: Option<(u32, u32)>) -> Option<ApngAnim> {
    if bytes.is_empty() || bytes.len() > APNG_MAX_DOWNLOAD_BYTES {
        return None;
    }
    use image::ImageDecoder as _;
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) * 4 > APNG_MAX_FRAME_BYTES {
        return None;
    }
    let anim = |delays: Vec<u32>, frames: ApngFrames| {
        let total_ms = delays.iter().fold(0u32, |acc, d| acc.saturating_add(*d));
        ApngAnim {
            delays,
            total_ms,
            frames,
            started_ms: std::cell::Cell::new(None),
            retired: std::cell::RefCell::new(Vec::new()),
        }
    };
    if !decoder.is_apng().unwrap_or(false) {
        let dyn_img = image::load_from_memory(bytes).ok()?;
        let frame = apng_render_image(dyn_img.to_rgba8(), target);
        return Some(anim(vec![100], ApngFrames::All(vec![frame])));
    }
    let delays = apng_frame_delays(bytes).filter(|d| !d.is_empty())?;
    let (sw, sh) = apng_stored_size((w, h), target);
    let whole = u64::from(sw) * u64::from(sh) * 4 * delays.len() as u64;
    if whole <= APNG_KEEP_ALL_BYTES {
        let mut frames = Vec::with_capacity(delays.len());
        for decoded in decoder.apng().ok()?.into_frames() {
            let Ok(frame) = decoded else { return None };
            if frames.len() == delays.len() {
                break;
            }
            frames.push(apng_render_image(frame.into_buffer(), target));
        }
        if frames.len() != delays.len() {
            return None;
        }
        return Some(anim(delays, ApngFrames::All(frames)));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(APNG_STREAM_RING);
    let source: Arc<[u8]> = Arc::from(bytes);
    let frame_count = delays.len();
    std::thread::Builder::new()
        .name("gravecord-apng-stream".into())
        .spawn(move || apng_stream_worker(&source, target, frame_count, &tx))
        .ok()?;
    Some(anim(
        delays,
        ApngFrames::Stream {
            rx,
            shown: std::cell::RefCell::new(None),
            failed: std::cell::Cell::new(false),
        },
    ))
}

/// Decodes `source` frame by frame into `tx` for as long as the receiver lives, starting over at the loop point
/// (the decoder only goes forward). Ends on a decode error or when the receiver is dropped.
fn apng_stream_worker(
    source: &[u8],
    target: Option<(u32, u32)>,
    frame_count: usize,
    tx: &std::sync::mpsc::SyncSender<(usize, Arc<RenderImage>)>,
) {
    loop {
        let Ok(decoder) = image::codecs::png::PngDecoder::new(Cursor::new(source)) else {
            return;
        };
        let Ok(apng) = decoder.apng() else {
            return;
        };
        let mut sent = 0usize;
        for (index, decoded) in apng.into_frames().enumerate().take(frame_count) {
            let Ok(frame) = decoded else {
                return;
            };
            if tx
                .send((index, apng_render_image(frame.into_buffer(), target)))
                .is_err()
            {
                return;
            }
            sent += 1;
        }
        if sent == 0 {
            return;
        }
    }
}

/// The backdrop layer's fade (`1437.js` `Jl`: delay 0, 350ms).
const BG_VIDEO_FADE_MS: f64 = 350.0;
/// Where the video rests under reduced motion (`er` sets `currentTime = 1`).
const BG_VIDEO_STILL_MS: f64 = 1000.0;
/// Debounce before restarting the backdrop stream after a window resize or scale change.
const BG_VIDEO_RESIZE_DEBOUNCE_MS: u64 = 150;
/// `--custom-checkpoint-background-gradient-start` outside Summary and Share (`ah`, `Q.bI`).
const BG_GRADIENT_DEFAULT_START: u32 = 0x3bd4f2ff;
/// `.gradient_1i8KgA`: `linear-gradient(166.25deg, start 13.52%, #11333e 79.19%)`.
const BG_GRADIENT_END: u32 = 0x11333eff;
const BG_GRADIENT_ANGLE_DEG: f32 = 166.25;
const BG_GRADIENT_STOPS: (f32, f32) = (0.1352, 0.7919);
const BG_VIDEO_PREFIX: &str = "bg-video-";
/// The clip's own size (`BG_VIDEO_URL`, VP9 1440x1260): frames are never made larger.
const BG_VIDEO_NATURAL: (u32, u32) = (1440, 1260);

/// Official `A` in `323692.js`: the video layer shows on Home and on every route with a stats screen.
fn bg_video_visible(slide: CheckpointSlide) -> bool {
    slide == CheckpointSlide::Home || has_stats_screen(slide)
}

/// `et`: Summary and Share start the gradient at the card palette's primary background, the rest at `Q.bI`.
fn bg_video_gradient_start(cp: &CheckpointState) -> u32 {
    if matches!(cp.slide, CheckpointSlide::Summary | CheckpointSlide::Share) {
        cp.palette_for_slide().primary
    } else {
        BG_GRADIENT_DEFAULT_START
    }
}

/// When the backdrop's fade starts: when the layer became visible, or later when a restarted loop shows its first
/// frame. Shown from the start (`-inf`) it does not fade.
fn bg_video_fade_start(shown_ms: f64, first_frame_ms: Option<f64>) -> f64 {
    if shown_ms == f64::NEG_INFINITY {
        return shown_ms;
    }
    first_frame_ms.map_or(shown_ms, |first| first.max(shown_ms))
}

/// Logical viewport converted to device pixels for backdrop sizing (`(0, 0)` before first layout).
fn bg_video_device_viewport(logical: (f32, f32), scale: f32) -> (u32, u32) {
    if logical.0 <= 0.0 || logical.1 <= 0.0 {
        return (0, 0);
    }
    let scale = scale.max(1.0);
    (
        (logical.0 * scale).round().max(1.0) as u32,
        (logical.1 * scale).round().max(1.0) as u32,
    )
}

/// The viewport the backdrop frames are made for: the device-pixel viewport, shrunk with its aspect ratio kept until
/// the clip at its own size just covers it. Frames and gradient depend only on this, so every window at least that
/// large with the same shape shares one stream (`(0, 0)` before the first layout).
fn bg_video_viewport(logical: (f32, f32), scale: f32) -> (u32, u32) {
    let (w, h) = bg_video_device_viewport(logical, scale);
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let cover = (w as f32 / BG_VIDEO_NATURAL.0 as f32).max(h as f32 / BG_VIDEO_NATURAL.1 as f32);
    if cover <= 1.0 {
        return (w, h);
    }
    (
        (w as f32 / cover).round().max(1.0) as u32,
        (h as f32 / cover).round().max(1.0) as u32,
    )
}

/// The gradient, the cover size and the reduced-motion still are baked into the frames, so each
/// `(start, viewport, still)` is its own key.
fn bg_video_key(start: u32, viewport: (u32, u32), still: bool) -> String {
    let still = if still { "-still" } else { "" };
    apng_key(&format!(
        "{BG_VIDEO_PREFIX}{start:08x}-{}x{}{still}",
        viewport.0, viewport.1
    ))
}

/// The backdrop stream the current route and window ask for.
fn bg_video_current_key(cp: &CheckpointState) -> String {
    bg_video_key(bg_video_gradient_start(cp), cp.bg_video_viewport, cp.bg_video_still)
}

fn bg_video_spec_from_key(key: &str) -> Option<(u32, (u32, u32), bool)> {
    let rest = key.strip_prefix(APNG_PREFIX)?.strip_prefix(BG_VIDEO_PREFIX)?;
    let (rest, still) = match rest.strip_suffix("-still") {
        Some(rest) => (rest, true),
        None => (rest, false),
    };
    let (hex, dims) = rest.split_once('-')?;
    let (w, h) = dims.split_once('x')?;
    let start = u32::from_str_radix(hex, 16).ok()?;
    let w = w.parse::<u32>().ok()?;
    let h = h.parse::<u32>().ok()?;
    Some((start, (w, h), still))
}

/// The size frames are kept at: just large enough to cover the device-pixel viewport (`object-fit: cover`),
/// never above the clip's own size.
fn bg_video_size(natural: (u32, u32), viewport: (f32, f32)) -> (u32, u32) {
    let (nw, nh) = (natural.0.max(1) as f32, natural.1.max(1) as f32);
    if viewport.0 <= 0.0 || viewport.1 <= 0.0 {
        return (nw as u32, nh as u32);
    }
    let scale = (viewport.0 / nw).max(viewport.1 / nh).min(1.0);
    (
        (nw * scale).round().max(1.0) as u32,
        (nh * scale).round().max(1.0) as u32,
    )
}

/// How far along the 166.25deg gradient line a viewport point lies (CSS gradient-line length), 0 at its start.
fn bg_gradient_position(x: f32, y: f32, width: f32, height: f32) -> f32 {
    let (sin, cos) = BG_GRADIENT_ANGLE_DEG.to_radians().sin_cos();
    let length = (width * sin).abs() + (height * cos).abs();
    if length <= 0.0 {
        return 0.5;
    }
    ((x - width / 2.0) * sin - (y - height / 2.0) * cos) / length + 0.5
}

/// The gradient colour at a gradient-line position as RGB (reference for unit tests).
#[cfg(test)]
fn bg_gradient_color(position: f32, start: u32) -> [f32; 3] {
    let (from, to) = BG_GRADIENT_STOPS;
    let t = ((position - from) / (to - from)).clamp(0.0, 1.0);
    let channel = |shift: u32| {
        let a = ((start >> shift) & 0xff) as f32;
        let b = ((BG_GRADIENT_END >> shift) & 0xff) as f32;
        a + (b - a) * t
    };
    [channel(24), channel(16), channel(8)]
}

/// `mix-blend-mode: multiply` of the gradient over one BGRA frame drawn with `object-fit: cover` in `viewport`.
/// Uses Q14 fixed-point channel stepping (`* 257` baked in) and integer rounding `((p * c + 0x8000) >> 16)` with
/// no float math, division, or `round` inside the pixel loop.
fn multiply_bg_gradient(frame: &mut image::RgbaImage, viewport: (f32, f32), start: u32) {
    const SHIFT: u32 = 14;
    const SCALE: f64 = (1u32 << SHIFT) as f64 * 257.0;

    let width = frame.width() as usize;
    let (fw, fh) = (frame.width() as f32, frame.height() as f32);
    let (vw, vh) = if viewport.0 > 0.0 && viewport.1 > 0.0 {
        viewport
    } else {
        (fw, fh)
    };
    let k = (vw / fw).max(vh / fh);
    let (ox, oy) = ((fw * k - vw) / 2.0, (fh * k - vh) / 2.0);
    let (from, to) = BG_GRADIENT_STOPS;
    let inv_span = 1.0 / (to - from);
    let step =
        (bg_gradient_position(k, 0.0, vw, vh) - bg_gradient_position(0.0, 0.0, vw, vh)) * inv_span;

    let r0 = (start >> 24) & 0xff;
    let g0 = (start >> 16) & 0xff;
    let b0 = (start >> 8) & 0xff;
    let r1 = (BG_GRADIENT_END >> 24) & 0xff;
    let g1 = (BG_GRADIENT_END >> 16) & 0xff;
    let b1 = (BG_GRADIENT_END >> 8) & 0xff;

    let dr_f = r1 as f64 - r0 as f64;
    let dg_f = g1 as f64 - g0 as f64;
    let db_f = b1 as f64 - b0 as f64;
    let dr_fp = (dr_f * f64::from(step) * SCALE).round() as i32;
    let dg_fp = (dg_f * f64::from(step) * SCALE).round() as i32;
    let db_fp = (db_f * f64::from(step) * SCALE).round() as i32;

    let (r0_257, g0_257, b0_257) = (r0 * 257, g0 * 257, b0 * 257);
    let (r1_257, g1_257, b1_257) = (r1 * 257, g1 * 257, b1 * 257);

    for (row, line) in frame.as_mut().chunks_exact_mut(width * 4).enumerate() {
        let vy = (row as f32 + 0.5) * k - oy;
        let t0 = (bg_gradient_position(0.5 * k - ox, vy, vw, vh) - from) * inv_span;
        let (left_end, mid_end) = if step > 0.0 {
            let le = if t0 >= 0.0 {
                0
            } else {
                ((-t0) / step).ceil().clamp(0.0, width as f32) as usize
            };
            let me = if t0 >= 1.0 {
                0
            } else {
                ((1.0 - t0) / step).ceil().clamp(0.0, width as f32) as usize
            };
            (le.min(width), me.min(width))
        } else {
            (0, width)
        };

        let (left_bytes, rest) = line.split_at_mut(left_end * 4);
        for px in left_bytes.as_chunks_mut::<4>().0 {
            px[0] = ((u32::from(px[0]) * b0_257 + 0x8000) >> 16) as u8;
            px[1] = ((u32::from(px[1]) * g0_257 + 0x8000) >> 16) as u8;
            px[2] = ((u32::from(px[2]) * r0_257 + 0x8000) >> 16) as u8;
        }

        let mid_cols = mid_end.saturating_sub(left_end);
        let (mid_bytes, right_bytes) = rest.split_at_mut(mid_cols * 4);
        if mid_cols > 0 {
            let t_start = (f64::from(t0) + f64::from(step) * left_end as f64).clamp(0.0, 1.0);
            let mut r_fp = ((r0 as f64 + dr_f * t_start) * SCALE).round() as i32;
            let mut g_fp = ((g0 as f64 + dg_f * t_start) * SCALE).round() as i32;
            let mut b_fp = ((b0 as f64 + db_f * t_start) * SCALE).round() as i32;
            for px in mid_bytes.as_chunks_mut::<4>().0 {
                let cr = (r_fp.max(0) >> SHIFT) as u32;
                let cg = (g_fp.max(0) >> SHIFT) as u32;
                let cb = (b_fp.max(0) >> SHIFT) as u32;
                r_fp += dr_fp;
                g_fp += dg_fp;
                b_fp += db_fp;
                px[0] = ((u32::from(px[0]) * cb + 0x8000) >> 16) as u8;
                px[1] = ((u32::from(px[1]) * cg + 0x8000) >> 16) as u8;
                px[2] = ((u32::from(px[2]) * cr + 0x8000) >> 16) as u8;
            }
        }

        for px in right_bytes.as_chunks_mut::<4>().0 {
            px[0] = ((u32::from(px[0]) * b1_257 + 0x8000) >> 16) as u8;
            px[1] = ((u32::from(px[1]) * g1_257 + 0x8000) >> 16) as u8;
            px[2] = ((u32::from(px[2]) * r1_257 + 0x8000) >> 16) as u8;
        }
    }
}

/// Opens the backdrop clip (off the UI thread). Under reduced motion it decodes up to the still frame once and
/// keeps only that picture; no decoder or thread stays behind. Otherwise one thread decodes at cover size (the CPU
/// decoder, so hardware decoders stay free for calls and videos) and another multiplies the gradient in, keeping
/// at most [`APNG_STREAM_RING`] frames ready; both end once the loop is dropped.
fn decode_bg_video(
    bytes: &[u8],
    viewport: (f32, f32),
    start: u32,
    reduced: bool,
) -> Option<ApngAnim> {
    if bytes.is_empty() || bytes.len() > APNG_MAX_DOWNLOAD_BYTES {
        return None;
    }
    let track = crate::video_container::VideoTrack::read(bytes).ok()?;
    let size = bg_video_size(track.display_dimensions()?, viewport);
    let delays: Vec<u32> = track
        .durations()?
        .iter()
        .map(|d| u32::try_from(d.as_millis()).unwrap_or(u32::MAX).max(1))
        .collect();
    if delays.is_empty() {
        return None;
    }
    let total_ms = delays.iter().fold(0u32, |acc, d| acc.saturating_add(*d));
    if reduced {
        let still = loop_frame_index(&delays, total_ms, BG_VIDEO_STILL_MS);
        let mut frame = crate::video_clip::still_bgra(bytes, size, still).ok()?;
        multiply_bg_gradient(&mut frame, viewport, start);
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(frame)]));
        return Some(ApngAnim {
            delays: vec![1],
            total_ms: 1,
            frames: ApngFrames::All(vec![image]),
            started_ms: std::cell::Cell::new(None),
            retired: std::cell::RefCell::new(Vec::new()),
        });
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(APNG_STREAM_RING);
    let anim = ApngAnim {
        delays,
        total_ms,
        frames: ApngFrames::Stream {
            rx,
            shown: std::cell::RefCell::new(None),
            failed: std::cell::Cell::new(false),
        },
        started_ms: std::cell::Cell::new(None),
        retired: std::cell::RefCell::new(Vec::new()),
    };
    let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel::<(usize, image::RgbaImage)>(0);
    let ticket = Arc::new(());
    let live = Arc::downgrade(&ticket);
    let source: Arc<[u8]> = Arc::from(bytes);
    std::thread::Builder::new()
        .name("gravecord-cp-backdrop".into())
        .spawn(move || {
            if let Err(error) = crate::video_clip::stream(&source, size, 0, &live, &raw_tx)
                && live.strong_count() != 0
            {
                tracing::debug!("checkpoint backdrop stopped: {error}");
            }
        })
        .ok()?;
    std::thread::Builder::new()
        .name("gravecord-cp-backdrop-blend".into())
        .spawn(move || {
            let _ticket = ticket;
            for (index, mut frame) in raw_rx {
                multiply_bg_gradient(&mut frame, viewport, start);
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(frame)]));
                if tx.send((index, image)).is_err() {
                    return;
                }
            }
        })
        .ok()?;
    Some(anim)
}

/// Persisted Checkpoint 2026 audio preferences (`Checkpoint2026Store`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct CheckpointPrefs {
    volume: f32,
    muted: bool,
}

impl Default for CheckpointPrefs {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl CheckpointPrefs {
    fn load() -> Self {
        let Some(v) = crate::storage::get(STORE_KEY) else {
            return Self::default();
        };
        Self {
            volume: v["volume"]
                .as_f64()
                .map(|f| (f as f32).clamp(0.0, 1.0))
                .unwrap_or(1.0),
            muted: v["isMuted"].as_bool().unwrap_or(false),
        }
    }

    fn save(self) {
        crate::storage::set(
            STORE_KEY,
            json!({
                "volume": self.volume.clamp(0.0, 1.0),
                "isMuted": self.muted,
            }),
        );
    }
}

/// Tracks an in-flight `GET /checkpoint` request launched from a specific entrypoint (`323692.n2`).
#[derive(Clone, Debug)]
pub(crate) struct PendingOpen {
    pub close_status_popout: bool,
    pub close_profile_popout: bool,
    pub dismiss_relaunch_on_success: bool,
    pub card: Option<SharedString>,
}

/// Server availability mode from `GET /checkpoint` (`402102.u`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CheckpointAvailability {
    #[default]
    Full,
    NoCharacter,
    Unavailable,
}

impl CheckpointAvailability {
    pub(crate) fn from_str(raw: Option<&str>) -> Self {
        match raw {
            Some("no_character") => Self::NoCharacter,
            Some("unavailable") => Self::Unavailable,
            _ => Self::Full,
        }
    }

    pub(crate) fn creator_enabled(self) -> bool {
        matches!(self, Self::Full)
    }
}

/// Data flow (`847011.bL`, `201779.Np`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CheckpointFlow {
    #[default]
    SharedData,
    NoSharedData,
}

/// Ordered Checkpoint 2026 routes matching `201779.gr` and `847011.p5`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CheckpointSlide {
    #[default]
    Home,
    CharacterUnavailable,
    Introduction,
    VoiceIntro,
    VoiceStats,
    VoiceFace,
    MessagesIntro,
    MessagesStats,
    MessagesOutfit,
    ServersIntro,
    ServersStats,
    TopServerStats,
    ServersHeadwear,
    EmojiIntro,
    EmojiStats,
    EmojiShoes,
    GamesIntro,
    GamesStats,
    GamesWearable,
    GameTimeStats,
    GameTimeAura,
    SquadTransition,
    Squad,
    Sidekick,
    /// `sidekick_leave`: the sidekick pair leaves for 1000 ms before Finalize.
    SidekickLeave,
    FinalizeCharacter,
    Summary,
    Share,
}

impl CheckpointSlide {
    pub(crate) fn is_lab(self) -> bool {
        matches!(
            self,
            Self::VoiceFace
                | Self::MessagesOutfit
                | Self::ServersHeadwear
                | Self::EmojiShoes
                | Self::GamesWearable
                | Self::GameTimeAura
                | Self::FinalizeCharacter
        )
    }

    pub(crate) fn stage(self) -> Option<CheckpointStage> {
        match self {
            Self::Home | Self::CharacterUnavailable | Self::Introduction => None,
            Self::VoiceIntro | Self::VoiceStats | Self::VoiceFace => Some(CheckpointStage::Voice),
            Self::MessagesIntro | Self::MessagesStats | Self::MessagesOutfit => {
                Some(CheckpointStage::Messages)
            }
            Self::ServersIntro
            | Self::ServersStats
            | Self::TopServerStats
            | Self::ServersHeadwear => Some(CheckpointStage::Servers),
            Self::EmojiIntro | Self::EmojiStats | Self::EmojiShoes => Some(CheckpointStage::Emoji),
            Self::GamesIntro | Self::GamesStats | Self::GamesWearable => {
                Some(CheckpointStage::Games)
            }
            Self::GameTimeStats | Self::GameTimeAura => Some(CheckpointStage::GameTime),
            Self::SquadTransition | Self::Squad | Self::Sidekick | Self::SidekickLeave => {
                Some(CheckpointStage::Squad)
            }
            Self::FinalizeCharacter => Some(CheckpointStage::Finalize),
            Self::Summary | Self::Share => Some(CheckpointStage::Summary),
        }
    }

    pub(crate) fn trait_tab(self) -> Option<TraitTab> {
        match self {
            Self::VoiceFace => Some(TraitTab::Face),
            Self::MessagesOutfit => Some(TraitTab::Outfit),
            Self::ServersHeadwear => Some(TraitTab::Hat),
            Self::EmojiShoes => Some(TraitTab::Shoes),
            Self::GamesWearable => Some(TraitTab::Wearable),
            Self::GameTimeAura => Some(TraitTab::Aura),
            _ => None,
        }
    }
}

/// 9-stage bottom progress indicator (`323692.js` `nZ`, `428692.css`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CheckpointStage {
    Voice = 0,
    Messages = 1,
    Servers = 2,
    Emoji = 3,
    Games = 4,
    GameTime = 5,
    Squad = 6,
    Finalize = 7,
    Summary = 8,
}

impl CheckpointStage {
    pub(crate) const ALL: [Self; 9] = [
        Self::Voice,
        Self::Messages,
        Self::Servers,
        Self::Emoji,
        Self::Games,
        Self::GameTime,
        Self::Squad,
        Self::Finalize,
        Self::Summary,
    ];

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Voice => "mic",
            Self::Messages => "chat_bubble",
            Self::Servers => "discover_header_servers",
            Self::Emoji => "reaction",
            Self::Games => "overlay_game_controller",
            // Official `nY`: CalendarIcon for the aura stage, PaintPaletteIcon for finalize.
            Self::GameTime => "field_calendar",
            Self::Squad => "home_friends",
            Self::Finalize => "theme_palette",
            Self::Summary => "checkpoint",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Voice => cp_str("MSrV9z"),
            Self::Messages => cp_str("J0fVII"),
            Self::Servers => cp_str("FroqRf"),
            Self::Emoji => cp_str("ef+B+T"),
            Self::Games => cp_str("qbCgI7"),
            Self::GameTime => cp_str("y2Y1DD"),
            Self::Squad => cp_str("OSo1fB"),
            Self::Finalize => cp_str("gmMD2I"),
            Self::Summary => cp_str("y4M1na"),
        }
    }
}

/// Shareable card format (`675970.Q`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CheckpointCardType {
    #[default]
    Default = 0,
    CharacterOnly = 1,
    StatsOnly = 2,
}

impl CheckpointCardType {
    pub(crate) fn wire(self) -> u64 {
        self as u64
    }
}

/// Character builder trait tabs (`503235.js` `v7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TraitTab {
    #[default]
    Base,
    OutfitColor,
    Outfit,
    Aura,
    Wearable,
    Shoes,
    Hat,
    Face,
}

impl TraitTab {
    pub(crate) const PRIMARY: [Self; 3] = [Self::Base, Self::OutfitColor, Self::Outfit];
    pub(crate) const MORE: [Self; 5] = [
        Self::Aura,
        Self::Wearable,
        Self::Shoes,
        Self::Hat,
        Self::Face,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Base => cp_str("bbQzr1"),
            Self::OutfitColor => cp_str("Yzaoit"),
            Self::Outfit => cp_str("R4kQz6"),
            Self::Aura => cp_str("35nXwl"),
            Self::Wearable => cp_str("KrhX/b"),
            Self::Shoes => cp_str("Yt3O/L"),
            Self::Hat => cp_str("ZUGgI7"),
            Self::Face => cp_str("QQsnUi"),
        }
    }

    pub(crate) fn shows_rarity_badge(self) -> bool {
        !matches!(self, Self::Base | Self::OutfitColor)
    }

    pub(crate) fn kind_key(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Face => "face",
            Self::Outfit | Self::OutfitColor => "outfit",
            Self::Hat => "hat",
            Self::Shoes => "shoes",
            Self::Wearable => "wearable",
            Self::Aura => "aura",
        }
    }

    pub(crate) fn earned_header_key(self) -> &'static str {
        match self {
            Self::Base => "SMXZXX",
            Self::OutfitColor => "IgiEDV",
            Self::Outfit => "xGh/fq",
            Self::Aura => "fYp+yq",
            Self::Wearable => "l57q3i",
            Self::Shoes => "BaI4wD",
            Self::Hat => "QqeBEO",
            Self::Face => "q8GA6h",
        }
    }
}

/// Unlock status of a trait option (`461872.eP`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TraitStatus {
    Unlocked,
    Locked,
    NitroLocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckpointTraits {
    pub base: u32,
    pub face: u32,
    pub outfit: u32,
    pub hat: u32,
    pub shoes: u32,
    pub wearable: u32,
    pub aura: u32,
}

impl Default for CheckpointTraits {
    fn default() -> Self {
        Self {
            base: 1,
            face: 1,
            outfit: 0,
            hat: 0,
            shoes: 0,
            wearable: 0,
            aura: 0,
        }
    }
}

impl CheckpointTraits {
    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            base: obj.get("base").and_then(Value::as_u64).unwrap_or(1) as u32,
            face: obj.get("face").and_then(Value::as_u64).unwrap_or(1) as u32,
            outfit: obj.get("outfit").and_then(Value::as_u64).unwrap_or(0) as u32,
            hat: obj.get("hat").and_then(Value::as_u64).unwrap_or(0) as u32,
            shoes: obj.get("shoes").and_then(Value::as_u64).unwrap_or(0) as u32,
            wearable: obj.get("wearable").and_then(Value::as_u64).unwrap_or(0) as u32,
            aura: obj.get("aura").and_then(Value::as_u64).unwrap_or(0) as u32,
        })
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "base": self.base,
            "face": self.face,
            "outfit": self.outfit,
            "hat": self.hat,
            "shoes": self.shoes,
            "wearable": self.wearable,
            "aura": self.aura,
        })
    }

    pub(crate) fn get(&self, tab: TraitTab) -> u32 {
        match tab {
            TraitTab::Base => self.base,
            TraitTab::Face => self.face,
            TraitTab::Outfit | TraitTab::OutfitColor => self.outfit,
            TraitTab::Hat => self.hat,
            TraitTab::Shoes => self.shoes,
            TraitTab::Wearable => self.wearable,
            TraitTab::Aura => self.aura,
        }
    }

    pub(crate) fn set(&mut self, tab: TraitTab, id: u32) {
        match tab {
            TraitTab::Base => self.base = id,
            TraitTab::Face => self.face = id,
            TraitTab::Outfit | TraitTab::OutfitColor => self.outfit = id,
            TraitTab::Hat => self.hat = id,
            TraitTab::Shoes => self.shoes = id,
            TraitTab::Wearable => self.wearable = id,
            TraitTab::Aura => self.aura = id,
        }
    }

    pub(crate) fn palette_id(&self) -> u32 {
        palette_id_for_base(self.base)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointGuild {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub days: u64,
    pub days_percentile: Option<f64>,
    pub voice_minutes: u64,
    pub messages: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointEmoji {
    pub id: Option<String>,
    pub name: String,
    pub animated: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointGame {
    pub id: String,
    pub name: String,
    pub icon_hash: Option<String>,
    pub cover_hash: Option<String>,
    pub sessions: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointPerson {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub discriminator: String,
}

impl CheckpointPerson {
    /// The user record the avatar helpers take (`getUserAvatarURL` reads the id, avatar hash and discriminator).
    pub(crate) fn as_user(&self) -> Option<dc_state::User> {
        Some(dc_state::User {
            id: self.id.parse().ok()?,
            username: self.username.clone(),
            global_name: self.global_name.clone(),
            avatar: self.avatar.clone(),
            discriminator: self.discriminator.clone(),
            ..dc_state::User::default()
        })
    }

    pub(crate) fn display_name(&self) -> &str {
        self.global_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.username)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointSidekick {
    pub user: CheckpointPerson,
    pub messages: u64,
    pub voice_minutes: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointGlobalStats {
    pub voice_peak_hour_utc: Option<u32>,
    pub words_sent: u64,
    pub guilds: Vec<CheckpointGuild>,
    pub emojis_sent: u64,
    pub emojis: Vec<CheckpointEmoji>,
    pub games_popular: Option<CheckpointGame>,
    pub games_new: Option<CheckpointGame>,
    pub games_indie: Option<CheckpointGame>,
    pub games_watched: Option<CheckpointGame>,
    pub users_played_every_day: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CheckpointStats {
    pub has_personal: bool,
    pub voice_minutes: u64,
    pub voice_percentile: Option<f64>,
    pub messages_sent: u64,
    pub messages_percentile: Option<f64>,
    pub guilds: Vec<CheckpointGuild>,
    pub emojis_sent: u64,
    pub emojis_percentile: Option<f64>,
    pub emojis: Vec<CheckpointEmoji>,
    pub total_games_played: u64,
    pub games_percentile: Option<f64>,
    pub games: Vec<CheckpointGame>,
    pub total_days_played: u64,
    pub days_played_percentile: Option<f64>,
    pub sidekick: Option<CheckpointSidekick>,
    pub squad: Vec<CheckpointPerson>,
    pub power_level: u64,
    pub power_percentile: f64,
    pub global: CheckpointGlobalStats,
}

impl CheckpointStats {
    pub(crate) fn has_voice(&self) -> bool {
        self.has_personal && self.voice_minutes > 0
    }
    pub(crate) fn has_messages(&self) -> bool {
        self.has_personal && self.messages_sent > 0
    }
    pub(crate) fn has_guilds(&self) -> bool {
        self.has_personal && !self.guilds.is_empty()
    }
    pub(crate) fn has_emojis(&self) -> bool {
        self.has_personal && self.emojis_sent > 0 && !self.emojis.is_empty()
    }
    pub(crate) fn has_games(&self) -> bool {
        self.has_personal && self.total_games_played > 0 && !self.games.is_empty()
    }
    pub(crate) fn has_game_time(&self) -> bool {
        self.has_personal && self.total_days_played > 0
    }
    pub(crate) fn has_sidekick(&self) -> bool {
        self.has_personal && self.sidekick.is_some()
    }
    pub(crate) fn has_squad(&self) -> bool {
        self.has_sidekick() && !self.squad.is_empty()
    }

    pub(crate) fn percentile_for_tab(&self, tab: TraitTab) -> Option<f64> {
        if !self.has_personal {
            return None;
        }
        match tab {
            TraitTab::Face => self.has_voice().then_some(self.voice_percentile.unwrap_or(0.0)),
            TraitTab::Outfit | TraitTab::OutfitColor => self
                .has_messages()
                .then_some(self.messages_percentile.unwrap_or(0.0)),
            TraitTab::Hat => self
                .has_guilds()
                .then_some(self.guilds.first().and_then(|g| g.days_percentile).unwrap_or(0.0)),
            TraitTab::Shoes => self
                .has_emojis()
                .then_some(self.emojis_percentile.unwrap_or(0.0)),
            TraitTab::Wearable => self
                .has_games()
                .then_some(self.games_percentile.unwrap_or(0.0)),
            TraitTab::Aura => self
                .has_game_time()
                .then_some(self.days_played_percentile.unwrap_or(0.0)),
            TraitTab::Base => Some(100.0),
        }
    }

    pub(crate) fn from_response(body: &Value) -> Self {
        let mut out = Self::default();
        if let Some(stats) = body.get("stats").filter(|v| v.is_object()) {
            out.has_personal = true;
            out.voice_minutes = json_count(&stats["voice"]["total_voice_minutes"]);
            out.voice_percentile = stats["voice"]["total_voice_minutes_percentile"].as_f64();
            out.messages_sent = json_count(&stats["messages"]["num_messages_sent"]);
            out.messages_percentile = stats["messages"]["num_messages_sent_percentile"].as_f64();
            if let Some(arr) = stats["guilds"]["guilds"].as_array() {
                for g in arr {
                    let gobj = &g["guild"];
                    out.guilds.push(CheckpointGuild {
                        id: json_id_str(&gobj["id"]),
                        name: gobj["name"].as_str().unwrap_or("").to_owned(),
                        icon: gobj["icon"].as_str().map(str::to_owned),
                        days: json_count(&g["num_days_interacted"]),
                        days_percentile: g["num_days_interacted_percentile"].as_f64(),
                        voice_minutes: json_count(&g["num_voice_minutes"]),
                        messages: json_count(&g["num_messages_sent"]),
                    });
                }
            }
            out.emojis_sent = json_count(&stats["emojis"]["num_emojis_sent"]);
            out.emojis_percentile = stats["emojis"]["num_emojis_sent_percentile"].as_f64();
            if let Some(arr) = stats["emojis"]["emojis"].as_array() {
                for e in arr {
                    out.emojis.push(parse_emoji(e));
                }
            }
            out.total_games_played = json_count(&stats["games"]["total_games_played"]);
            out.games_percentile = stats["games"]["total_games_played_percentile"].as_f64();
            out.total_days_played = json_count(&stats["games"]["total_days_played"]);
            out.days_played_percentile = stats["games"]["total_days_played_percentile"].as_f64();
            if let Some(arr) = stats["games"]["games"].as_array() {
                for entry in arr {
                    let mut g = parse_game(&entry["game"]);
                    g.sessions = json_count(&entry["num_sessions"]);
                    out.games.push(g);
                }
            }
            if let Some(sk) = stats.get("sidekick").filter(|v| v.is_object()) {
                out.sidekick = Some(CheckpointSidekick {
                    user: parse_person(&sk["user"]),
                    messages: json_count(&sk["num_messages_sent"]),
                    voice_minutes: json_count(&sk["num_voice_minutes"]),
                });
            }
            if let Some(arr) = stats["users"].as_array() {
                for u in arr {
                    let obj = if u.get("user").is_some() { &u["user"] } else { u };
                    out.squad.push(parse_person(obj));
                }
            }
            out.power_level = json_count(&stats["power"]["power_level"]);
            out.power_percentile = stats["power"]["power_level_percentile"]
                .as_f64()
                .unwrap_or(0.0);
        }
        if let Some(gs) = body.get("global_stats").filter(|v| v.is_object()) {
            out.global.voice_peak_hour_utc =
                json_count_opt(&gs["voice"]["peak_hour_utc"]).map(|h| h as u32);
            out.global.words_sent = json_count(&gs["messages"]["num_words_sent"]);
            if let Some(arr) = gs["guilds"]["guilds_by_members"].as_array() {
                for g in arr {
                    let gobj = if g.get("guild").is_some() { &g["guild"] } else { g };
                    out.global.guilds.push(CheckpointGuild {
                        id: json_id_str(&gobj["id"]),
                        name: gobj["name"].as_str().unwrap_or("").to_owned(),
                        icon: gobj["icon"].as_str().map(str::to_owned),
                        days: 0,
                        days_percentile: None,
                        voice_minutes: 0,
                        messages: 0,
                    });
                }
            }
            out.global.emojis_sent = json_count(&gs["emojis"]["num_emojis_sent"]);
            if let Some(arr) = gs["emojis"]["emojis"].as_array() {
                for e in arr {
                    let eobj = if e.get("emoji").is_some() { &e["emoji"] } else { e };
                    out.global.emojis.push(parse_emoji(eobj));
                }
            }
            out.global.games_popular = gs["games"]["games_by_players"]
                .as_array()
                .and_then(|a| a.first())
                .map(|e| parse_game(if e.get("game").is_some() { &e["game"] } else { e }));
            out.global.games_new = gs["games"]["new_games_by_players"]
                .as_array()
                .and_then(|a| a.first())
                .map(|e| parse_game(if e.get("game").is_some() { &e["game"] } else { e }));
            out.global.games_indie = gs["games"]["indie_games_by_players"]
                .as_array()
                .and_then(|a| a.first())
                .map(|e| parse_game(if e.get("game").is_some() { &e["game"] } else { e }));
            out.global.games_watched = gs["games"]["games_by_stream_watch_minutes"]
                .as_array()
                .and_then(|a| a.first())
                .map(|e| parse_game(if e.get("game").is_some() { &e["game"] } else { e }));
            out.global.users_played_every_day =
                json_count(&gs["games"]["num_users_played_every_day"]);
        }
        out
    }
}

fn json_count(v: &Value) -> u64 {
    v.as_u64()
        .or_else(|| {
            v.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.round().max(0.0) as u64)
        })
        .unwrap_or(0)
}

fn json_count_opt(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.round().max(0.0) as u64)
    })
}

/// Official `819648` / `7584.js` `convertSurrogateToName`: `:name:` for custom emoji,
/// `:{surrogate_name}:` for unicode surrogates.
fn top_emoji_label(name: &str, has_id: bool) -> String {
    if has_id {
        format!(":{name}:")
    } else {
        format!(
            ":{}:",
            super::server_sounds::surrogate_name(name).unwrap_or("")
        )
    }
}

/// Resolves a unicode emoji surrogate to its app twemoji `(cache_key, url)` pair if known.
fn unicode_emoji_asset(surrogates: &str) -> Option<(String, String)> {
    let file = dc_tokens::emoji_file(surrogates)?;
    Some((
        format!("emoji:{surrogates}"),
        format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN),
    ))
}

fn json_id_str(v: &Value) -> String {
    v.as_str()
        .map(str::to_owned)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
        .unwrap_or_default()
}

fn parse_emoji(v: &Value) -> CheckpointEmoji {
    let id = v["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_owned);
    CheckpointEmoji {
        id,
        name: v["name"].as_str().unwrap_or("").to_owned(),
        animated: v["animated"].as_bool().unwrap_or(false),
    }
}

fn parse_game(v: &Value) -> CheckpointGame {
    CheckpointGame {
        id: json_id_str(&v["id"]),
        name: v["name"].as_str().unwrap_or("").to_owned(),
        icon_hash: v["icon_hash"].as_str().map(str::to_owned),
        cover_hash: v["cover_image_hash"].as_str().map(str::to_owned),
        sessions: 0,
    }
}

fn parse_person(v: &Value) -> CheckpointPerson {
    CheckpointPerson {
        id: json_id_str(&v["id"]),
        username: v["username"].as_str().unwrap_or("").to_owned(),
        global_name: v["global_name"].as_str().map(str::to_owned),
        avatar: v["avatar"].as_str().map(str::to_owned),
        discriminator: v["discriminator"].as_str().unwrap_or("0").to_owned(),
    }
}

/// Pure slide sequence builder matching official `847011.js` (`p5`).
pub(crate) fn active_slides(
    flow: CheckpointFlow,
    stats: &CheckpointStats,
    has_character: bool,
    availability: CheckpointAvailability,
) -> Vec<CheckpointSlide> {
    let creator = availability.creator_enabled();
    let has_summary = creator || has_character || stats.has_personal;
    let raw: &[CheckpointSlide] = match flow {
        CheckpointFlow::SharedData => &[
            CheckpointSlide::Home,
            CheckpointSlide::CharacterUnavailable,
            CheckpointSlide::Introduction,
            CheckpointSlide::VoiceIntro,
            CheckpointSlide::VoiceStats,
            CheckpointSlide::VoiceFace,
            CheckpointSlide::MessagesIntro,
            CheckpointSlide::MessagesStats,
            CheckpointSlide::MessagesOutfit,
            CheckpointSlide::ServersIntro,
            CheckpointSlide::ServersStats,
            CheckpointSlide::TopServerStats,
            CheckpointSlide::ServersHeadwear,
            CheckpointSlide::EmojiIntro,
            CheckpointSlide::EmojiStats,
            CheckpointSlide::EmojiShoes,
            CheckpointSlide::GamesIntro,
            CheckpointSlide::GamesStats,
            CheckpointSlide::GamesWearable,
            CheckpointSlide::GameTimeStats,
            CheckpointSlide::GameTimeAura,
            CheckpointSlide::SquadTransition,
            CheckpointSlide::Squad,
            CheckpointSlide::Sidekick,
            CheckpointSlide::SidekickLeave,
            CheckpointSlide::FinalizeCharacter,
            CheckpointSlide::Summary,
            CheckpointSlide::Share,
        ],
        CheckpointFlow::NoSharedData => &[
            CheckpointSlide::Home,
            CheckpointSlide::CharacterUnavailable,
            CheckpointSlide::Introduction,
            CheckpointSlide::VoiceStats,
            CheckpointSlide::VoiceFace,
            CheckpointSlide::MessagesStats,
            CheckpointSlide::MessagesOutfit,
            CheckpointSlide::ServersStats,
            CheckpointSlide::ServersHeadwear,
            CheckpointSlide::EmojiStats,
            CheckpointSlide::EmojiShoes,
            CheckpointSlide::GamesStats,
            CheckpointSlide::GamesWearable,
            CheckpointSlide::GameTimeStats,
            CheckpointSlide::GameTimeAura,
            CheckpointSlide::FinalizeCharacter,
            CheckpointSlide::Summary,
        ],
    };

    raw.iter()
        .copied()
        .filter(|&slide| {
            if slide == CheckpointSlide::CharacterUnavailable {
                return !creator;
            }
            if !creator && (slide == CheckpointSlide::Introduction || slide.is_lab()) {
                return false;
            }
            if slide == CheckpointSlide::Summary {
                return has_summary;
            }
            match slide {
                CheckpointSlide::VoiceIntro => stats.has_personal && !stats.has_voice(),
                CheckpointSlide::MessagesIntro => stats.has_personal && !stats.has_messages(),
                CheckpointSlide::ServersIntro => stats.has_personal && !stats.has_guilds(),
                CheckpointSlide::EmojiIntro => stats.has_personal && !stats.has_emojis(),
                CheckpointSlide::GamesIntro => stats.has_personal && !stats.has_games(),
                CheckpointSlide::TopServerStats => stats.has_guilds(),
                CheckpointSlide::SquadTransition | CheckpointSlide::Squad => stats.has_squad(),
                CheckpointSlide::Sidekick | CheckpointSlide::SidekickLeave => stats.has_sidekick(),
                _ => true,
            }
        })
        .collect()
}

/// Official `713235.js` (`tm`) share card version gate.
pub(crate) fn card_version_allowed(version: Option<u64>, cards_exp_enabled: bool) -> bool {
    match version {
        Some(0) => true,
        Some(1) => cards_exp_enabled,
        _ => false,
    }
}

/// Official `193408.js` (`K`) / `338803.js` (`$L`) guild rail visibility gate.
pub(crate) fn should_show_rail(intro_exp_enabled: bool, intro_dismissed: bool) -> bool {
    intro_exp_enabled && !intro_dismissed
}

/// Official `913417.js` (`ec`) relaunch coachmark visibility gate.
pub(crate) fn should_show_relaunch(
    intro_exp_enabled: bool,
    intro_dismissed: bool,
    relaunch_dismissed: bool,
    closed_this_session: bool,
    layer_open: bool,
) -> bool {
    intro_exp_enabled && intro_dismissed && !relaunch_dismissed && closed_this_session && !layer_open
}

/// Active Checkpoint 2026 full-screen experience state.
pub(crate) struct CheckpointState {
    pub slide: CheckpointSlide,
    /// The route before the current one; the squad and sidekick layers fade by it (`rT`).
    pub route_before: CheckpointSlide,
    /// Bumped on every route change, so a `sidekick_leave` timer from an earlier visit stays idle.
    pub route_generation: u64,
    pub content_enter_ms: f64,
    /// When the current slide was entered; the stat counters count up from here.
    pub slide_enter_ms: f64,
    pub opened_at_ms: f64,
    pub closing_at_ms: Option<f64>,
    pub beam_out_started_ms: Option<f64>,
    pub highest_stage_reached: usize,
    pub flow: CheckpointFlow,
    pub availability: CheckpointAvailability,
    pub traits: CheckpointTraits,
    pub saved_character: bool,
    pub stats: CheckpointStats,
    pub saving: bool,
    pub has_nitro: bool,
    pub card_type: CheckpointCardType,
    pub active_finalize_tab: TraitTab,
    pub more_dropdown_open: bool,
    pub hovered_trait_id: Option<u32>,
    pub hovered_stage: Option<CheckpointStage>,
    pub active_emoji_idx: usize,
    pub cube_yaw_offset: f64,
    pub cube_pitch_offset: f64,
    pub cube_drag_origin: Option<(f32, f32)>,
    pub sidekick_text: String,
    pub sidekick_editing: bool,
    pub sidekick_dm_sending: bool,
    pub sidekick_dm_sent: bool,
    pub volume: f32,
    pub muted: bool,
    pub volume_slider_open: bool,
    /// Last slider change; official keeps the slider shown for 1000 ms after it.
    pub volume_changed_ms: f64,
    pub volume_dragging: bool,
    /// When the backdrop video layer last became visible, for its 350ms fade and scale.
    pub bg_video_shown_ms: f64,
    /// The viewport the active backdrop stream is made for ([`bg_video_viewport`]).
    pub bg_video_viewport: (u32, u32),
    /// Whether the active backdrop is the reduced-motion still rather than the playing loop.
    pub bg_video_still: bool,
    /// Pending device-pixel viewport awaiting resize debounce.
    pub bg_video_pending_viewport: Option<(u32, u32)>,
    /// Generation bumped on each resize debounce timer.
    pub bg_video_resize_gen: u64,
    /// The backdrop stream a resize replaced, drawn until the new one shows its first frame.
    pub bg_video_outgoing: Option<String>,
    pub bgm_handle: Option<dc_voice::sound::Handle>,
    /// Bumped on every route change and on close so stingers still waiting on their delay stay silent.
    pub stinger_generation: u64,
    pub stingers: Vec<dc_voice::sound::Handle>,
    pub last_arrow_nav: Option<Instant>,
}

impl CheckpointState {
    fn new(
        body: &Value,
        has_nitro: bool,
        prefs: CheckpointPrefs,
        now_ms: f64,
    ) -> Self {
        let stats = CheckpointStats::from_response(body);
        let flow = if stats.has_personal {
            CheckpointFlow::SharedData
        } else {
            CheckpointFlow::NoSharedData
        };
        let availability = CheckpointAvailability::from_str(body["availability"].as_str());
        let saved_traits = CheckpointTraits::from_json(&body["character"]);
        let saved_character = saved_traits.is_some();
        let traits = saved_traits.unwrap_or_default();
        let initial_slide = if saved_character {
            CheckpointSlide::Summary
        } else {
            CheckpointSlide::Home
        };
        let highest_stage_reached = if saved_character {
            CheckpointStage::Summary as usize
        } else {
            0
        };
        Self {
            slide: initial_slide,
            route_before: initial_slide,
            route_generation: 0,
            content_enter_ms: now_ms - CONTENT_ENTER_DELAY_MS - CONTENT_ENTER_MS,
            slide_enter_ms: now_ms,
            opened_at_ms: now_ms,
            closing_at_ms: None,
            beam_out_started_ms: None,
            highest_stage_reached,
            flow,
            availability,
            traits,
            saved_character,
            stats,
            saving: false,
            has_nitro,
            card_type: if flow == CheckpointFlow::NoSharedData {
                CheckpointCardType::CharacterOnly
            } else {
                CheckpointCardType::Default
            },
            active_finalize_tab: TraitTab::Base,
            more_dropdown_open: false,
            hovered_trait_id: None,
            hovered_stage: None,
            active_emoji_idx: 0,
            cube_yaw_offset: 0.0,
            cube_pitch_offset: 0.0,
            cube_drag_origin: None,
            sidekick_text: String::new(),
            sidekick_editing: false,
            sidekick_dm_sending: false,
            sidekick_dm_sent: false,
            volume: prefs.volume,
            muted: prefs.muted,
            volume_slider_open: false,
            volume_changed_ms: f64::NEG_INFINITY,
            volume_dragging: false,
            bg_video_shown_ms: f64::NEG_INFINITY,
            bg_video_viewport: (0, 0),
            bg_video_still: false,
            bg_video_pending_viewport: None,
            bg_video_resize_gen: 0,
            bg_video_outgoing: None,
            bgm_handle: None,
            stinger_generation: 0,
            stingers: Vec::new(),
            last_arrow_nav: None,
        }
    }

    pub(crate) fn slides(&self) -> Vec<CheckpointSlide> {
        active_slides(self.flow, &self.stats, self.saved_character, self.availability)
    }

    pub(crate) fn next_slide(&self) -> Option<CheckpointSlide> {
        let list = self.slides();
        let idx = list.iter().position(|&s| s == self.slide)?;
        list.get(idx + 1).copied()
    }

    /// Back, ArrowLeft and the progress dots do nothing while a save is in flight or the character beams out
    /// (`323692.js` `a6`: `disabled:s||a||i` with `s=isSaving`, `i=isCharacterExiting`; `nZ` likewise).
    pub(crate) fn nav_locked(&self) -> bool {
        self.saving || self.beam_out_started_ms.is_some()
    }

    pub(crate) fn prev_slide(&self) -> Option<CheckpointSlide> {
        let list = self.slides();
        let idx = list.iter().position(|&s| s == self.slide)?;
        idx.checked_sub(1).and_then(|i| list.get(i).copied())
    }

    pub(crate) fn effective_gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume.clamp(0.0, 1.0) }
    }

    /// Stops the music and every stinger, including ones still waiting on their delay.
    pub(crate) fn stop_audio(&mut self) {
        if let Some(handle) = self.bgm_handle.take() {
            handle.stop();
        }
        self.stop_stingers();
    }

    /// Official `ei`: pauses every stinger and clears pending timeouts before the next list plays.
    fn stop_stingers(&mut self) {
        static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.stinger_generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for handle in self.stingers.drain(..) {
            handle.stop();
        }
    }

    pub(crate) fn palette_for_slide(&self) -> data::CardPalette {
        if matches!(self.slide, CheckpointSlide::Summary | CheckpointSlide::Share) {
            palette_for_id(self.traits.palette_id())
        } else {
            palette_for_id(1)
        }
    }
}

/// Official `201779.js` route table: every route with a `statsScreen` (the `D` check in `323692.js`).
pub(crate) fn has_stats_screen(slide: CheckpointSlide) -> bool {
    !matches!(
        slide,
        CheckpointSlide::Home | CheckpointSlide::Introduction | CheckpointSlide::FinalizeCharacter
    ) && !slide.is_lab()
}

/// `rT` `setTimeout(i, 1e3)`: how long `sidekick_leave` shows before the next route.
const SIDEKICK_LEAVE_MS: u64 = 1000;
/// The MAIN artboard of the `rT` Rive scene (`360450`), drawn with `fit: "contain"` over the screen.
const SQUAD_ARTBOARD: (f32, f32) = (1440., 1108.);
/// Avatar centres in the scene's "Friends 01 Rotation" artboard (origin at its centre): Avatar01 (the sidekick),
/// Avatar02 (`users[1]`) and Avatar03 (`users[0]`).
const SQUAD_TRIO_AT: [(f32, f32); 3] = [(449.5, 63.), (-128.5, 307.), (-204.5, -283.)];
/// "2Friends Entry" (fewer than two users) moves Avatar01 here and keeps Avatar02 hidden.
const SQUAD_TWO_FRIENDS_AT: (f32, f32) = (334.5, 299.);
/// Avatar centres in the scene's "Sidekick" artboard: Avatar04 (the sidekick) and Avatar05 (the current user).
const SQUAD_PAIR_AT: [(f32, f32); 2] = [(-400., 0.), (400., 0.)];
/// The pair's connector in "Sidekick", drawn under both avatars: a straight path from Avatar05's centre to just past
/// Avatar04's, stroked 2 units wide with round caps in `ConnectorColor` (the primary, `rC`). "Friends Entry" moves
/// its trim end from 0 to 1 over frames 3 to 27 with this cubic.
const SQUAD_CONNECTOR_FROM: (f32, f32) = (400., 0.);
const SQUAD_CONNECTOR_LEN: f32 = 800.885_4;
const SQUAD_CONNECTOR_WIDTH: f32 = 2.;
const SQUAD_CONNECTOR_TRIM_MS: (f64, f64) = (50., 450.);
const SQUAD_CONNECTOR_EASE: Ease = Ease::Bezier(0.182_117, 0., 0.232_944_4, 1.);
/// The nested "Avatar" artboards: 120 units wide, placed at scale 1.25.
const SQUAD_AVATAR_SCALE: f32 = 1.25;
const SQUAD_AVATAR_UNITS: f32 = 120.;
/// `rN`: `getUserAvatarURL(user, false, 160, "png")`.
const SQUAD_AVATAR_PX: u32 = 160;

/// The text layers `rT` fades with `ed`: `rR` on squad_transition, the squad header, and the sidekick details
/// (kept on `sidekick_leave`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SquadLayer {
    Transition,
    Squad,
    Sidekick,
}

fn squad_layer(slide: CheckpointSlide) -> Option<SquadLayer> {
    match slide {
        CheckpointSlide::SquadTransition => Some(SquadLayer::Transition),
        CheckpointSlide::Squad => Some(SquadLayer::Squad),
        CheckpointSlide::Sidekick | CheckpointSlide::SidekickLeave => Some(SquadLayer::Sidekick),
        _ => None,
    }
}

/// `rw`: how long `rT` hides both text layers while the avatars move from the squad to the sidekick pair
/// (1100 ms) or back (1000 ms). None under reduced motion.
fn squad_transition_ms(prev: CheckpointSlide, next: CheckpointSlide, reduced: bool) -> f64 {
    match (prev, next) {
        _ if reduced => 0.,
        (CheckpointSlide::Squad, CheckpointSlide::Sidekick) => 1100.,
        (CheckpointSlide::Sidekick, CheckpointSlide::Squad) => 1000.,
        _ => 0.,
    }
}

/// `1437.js` `VI`: the replaced layer fades out over 125 ms.
const SQUAD_LAYER_LEAVE_MS: f64 = 125.;

/// `1437.js` enter timing as (delay, duration) ms: `Mj` for the sidekick details, `aw` for the squad layers.
fn squad_layer_enter(layer: SquadLayer) -> (f64, f64) {
    if layer == SquadLayer::Sidekick {
        (700., 175.)
    } else {
        (175., 175.)
    }
}

/// The `rT` scene timelines in `squad.riv` run at 60 fps, and each Enter and Exit is 60 frames long.
const SQUAD_MOVE_MS: f64 = 1000.;
/// The Exit timelines hold the group's opacity at 1 and key it to 0 on their last frame (59).
const SQUAD_EXIT_HIDDEN_MS: f64 = 59. * 1000. / 60.;
/// "3Friends 01 Enter" and "Sidekick Enter" scale the group from 0.5 to 1 with this cubic.
const SQUAD_ENTER_EASE: Ease = Ease::Bezier(0.257_435_6, 0., 0.102_118_6, 1.);
/// The Exit timelines scale the group from 1 to 2.5 with this cubic.
const SQUAD_EXIT_EASE: Ease = Ease::Bezier(0.8, 0., 0.97, 0.61);
/// The Enter timelines slow "Looping Rotation Slow" from speed 30 to 1 with these cubics (trio, pair).
const SQUAD_TRIO_SPIN_EASE: Ease = Ease::Bezier(0.26, 0., 0.1, 1.);
const SQUAD_PAIR_SPIN_EASE: Ease = Ease::Bezier(0.206_418_7, 0., 0.175_429_7, 1.);
const SQUAD_ENTER_SPEED: f64 = 30.;
/// The Exit timelines raise the loop speed linearly from 1: to 30 for the trio, to 20 for the pair.
const SQUAD_TRIO_EXIT_SPEED: f64 = 30.;
const SQUAD_PAIR_EXIT_SPEED: f64 = 20.;
/// "Looping Rotation Slow": the group turns once in 1200 frames (20 s at speed 1) while each avatar turns back by
/// as much, so the avatars stay upright. The pair's group starts the loop at -5π/4.
const SQUAD_LOOP_S: f64 = 20.;
const SQUAD_PAIR_LOOP_START: f64 = -3.926_990_7;
/// "Friends Entry" shows each avatar on a hold key: Avatar01, Avatar02 and Avatar03 of the trio on frames 3, 18 and
/// 31; the pair's Avatar04 (the sidekick) on frame 27 and Avatar05 on frame 3.
const SQUAD_TRIO_SHOWS_MS: [f64; 3] = [50., 300., 31. * 1000. / 60.];
const SQUAD_PAIR_SHOWS_MS: [f64; 2] = [450., 50.];

/// A step of the `rT` state machine in `squad.riv` that moves the avatars.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SquadMove {
    /// "3Friends 01 Enter": the trio grows from half its size while its loop slows from 30 to 1.
    TrioEnter,
    /// "3Friends 01 Exit", mixed in over its whole second from the trio at rest.
    TrioExit,
    /// "Sidekick Enter".
    PairEnter,
    /// "Sidekick Exit", mixed in over its whole second from the pair at rest (the way back to the squad).
    PairExit,
    /// "Sidekick Exit" at once (`sidekick_leave`).
    PairLeave,
}

/// The avatars' group in the `rT` scene: the trio or the pair, its scale and opacity, its turn in radians, and how
/// far "Friends Entry" has run in ms.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SquadPose {
    pair: bool,
    scale: f64,
    opacity: f64,
    angle: f64,
    entry_ms: f64,
}

/// The steps the `rT` state machine takes after a route change, as (start ms, step). `AnimationState` 2 mixes the
/// trio out and 3, once `rw` is over, enters the pair; 1 from the pair mixes the pair out and enters the trio once
/// that is over; 4 on `sidekick_leave` sends the pair out at once; 5 on the way back to squad_transition mixes the
/// trio out. Reduced motion and the step back to the sidekick move nothing.
fn squad_moves(
    prev: CheckpointSlide,
    slide: CheckpointSlide,
    reduced: bool,
) -> [Option<(f64, SquadMove)>; 2] {
    use CheckpointSlide as S;
    if reduced {
        return [None, None];
    }
    let hold = squad_transition_ms(prev, slide, reduced);
    match (prev, slide) {
        (S::Squad, S::Sidekick) => [Some((0., SquadMove::TrioExit)), Some((hold, SquadMove::PairEnter))],
        (S::Sidekick, S::Squad) => [Some((0., SquadMove::PairExit)), Some((hold, SquadMove::TrioEnter))],
        (S::Sidekick, S::SidekickLeave) => [Some((0., SquadMove::PairLeave)), None],
        (S::Squad, S::SquadTransition) => [Some((0., SquadMove::TrioExit)), None],
        (_, S::Squad) => [Some((0., SquadMove::TrioEnter)), None],
        _ => [None, None],
    }
}

/// How many seconds "Looping Rotation Slow" has run `ms` into an Enter timeline: the integral of its speed, which
/// eases from 30 down to 1 (Simpson's rule over 32 steps).
fn squad_enter_loop_s(pair: bool, ms: f64) -> f64 {
    const STEPS: u32 = 32;
    let ease = if pair { SQUAD_PAIR_SPIN_EASE } else { SQUAD_TRIO_SPIN_EASE };
    let end = (ms / SQUAD_MOVE_MS).clamp(0., 1.);
    let speed = |u: f64| SQUAD_ENTER_SPEED - (SQUAD_ENTER_SPEED - 1.) * ease.apply(u);
    let step = end / f64::from(STEPS);
    let sum: f64 = (0..=STEPS)
        .map(|i| {
            let weight = if i == 0 || i == STEPS {
                1.
            } else if i % 2 == 1 {
                4.
            } else {
                2.
            };
            weight * speed(f64::from(i) * step)
        })
        .sum();
    sum * step / 3. * SQUAD_MOVE_MS / 1000.
}

/// The group's turn after its loop ran `loop_s` seconds.
fn squad_angle(pair: bool, loop_s: f64) -> f64 {
    let start = if pair { SQUAD_PAIR_LOOP_START } else { 0. };
    start + std::f64::consts::TAU * loop_s / SQUAD_LOOP_S
}

/// The group at rest: where its Enter left it, or where the loop starts under reduced motion (the REDUCED states
/// never play it).
fn squad_rest(pair: bool, reduced: bool) -> SquadPose {
    let loop_s = if reduced { 0. } else { squad_enter_loop_s(pair, SQUAD_MOVE_MS) };
    SquadPose {
        pair,
        scale: 1.,
        opacity: 1.,
        angle: squad_angle(pair, loop_s),
        entry_ms: SQUAD_MOVE_MS,
    }
}

/// The group `ms` into `step`. A mixed Exit weighs the rest pose by `1 - u` and the Exit's keys by `u` over the
/// whole timeline, so its loop speed runs `1 + (top - 1)·u²`; `sidekick_leave` plays the Exit alone, `1 + (top - 1)·u`.
fn squad_move_pose(step: SquadMove, ms: f64) -> SquadPose {
    let u = (ms / SQUAD_MOVE_MS).clamp(0., 1.);
    let hidden = ms >= SQUAD_EXIT_HIDDEN_MS;
    match step {
        SquadMove::TrioEnter | SquadMove::PairEnter => {
            let pair = step == SquadMove::PairEnter;
            if ms >= SQUAD_MOVE_MS {
                return squad_rest(pair, false);
            }
            SquadPose {
                pair,
                scale: 0.5 + 0.5 * SQUAD_ENTER_EASE.apply(u),
                opacity: 1.,
                angle: squad_angle(pair, squad_enter_loop_s(pair, ms)),
                entry_ms: ms,
            }
        }
        SquadMove::TrioExit | SquadMove::PairExit => {
            let pair = step == SquadMove::PairExit;
            let top = if pair { SQUAD_PAIR_EXIT_SPEED } else { SQUAD_TRIO_EXIT_SPEED };
            let loop_s = squad_enter_loop_s(pair, SQUAD_MOVE_MS) + u + (top - 1.) * u.powi(3) / 3.;
            SquadPose {
                pair,
                scale: 1. + 1.5 * u * SQUAD_EXIT_EASE.apply(u),
                opacity: if hidden { 1. - u } else { 1. },
                angle: squad_angle(pair, loop_s),
                entry_ms: SQUAD_MOVE_MS,
            }
        }
        SquadMove::PairLeave => {
            let loop_s =
                squad_enter_loop_s(true, SQUAD_MOVE_MS) + u + (SQUAD_PAIR_EXIT_SPEED - 1.) * u * u / 2.;
            SquadPose {
                pair: true,
                scale: 1. + 1.5 * SQUAD_EXIT_EASE.apply(u),
                opacity: if hidden { 0. } else { 1. },
                angle: squad_angle(true, loop_s),
                entry_ms: SQUAD_MOVE_MS,
            }
        }
    }
}

/// The avatars' group `elapsed_ms` after a route change: the latest step that started, or the group of the route
/// at rest. `None` where the scene shows no avatars (squad_transition and the other routes).
fn squad_pose(
    prev: CheckpointSlide,
    slide: CheckpointSlide,
    elapsed_ms: f64,
    reduced: bool,
) -> Option<SquadPose> {
    let started = squad_moves(prev, slide, reduced)
        .into_iter()
        .flatten()
        .rev()
        .find(|(start, _)| *start <= elapsed_ms);
    if let Some((start, step)) = started {
        return Some(squad_move_pose(step, elapsed_ms - start));
    }
    match slide {
        CheckpointSlide::Squad => Some(squad_rest(false, reduced)),
        CheckpointSlide::Sidekick | CheckpointSlide::SidekickLeave => Some(squad_rest(true, reduced)),
        _ => None,
    }
}

/// When the squad screens next change after a route change at `enter_ms`: 60 Hz while the avatars move or a text
/// layer fades, one wake-up at the start of the next of those, `None` once all of it is over.
fn squad_next_frame_ms(
    prev: CheckpointSlide,
    slide: CheckpointSlide,
    enter_ms: f64,
    now_ms: f64,
    reduced: bool,
) -> Option<f64> {
    let elapsed = now_ms - enter_ms;
    let mut spans: Vec<(f64, f64)> = squad_moves(prev, slide, reduced)
        .into_iter()
        .flatten()
        .map(|(start, _)| (start, start + SQUAD_MOVE_MS))
        .collect();
    if let (Some(layer), Some(before)) = (squad_layer(slide), squad_layer(prev))
        && layer != before
        && !reduced
    {
        let hold = squad_transition_ms(prev, slide, reduced);
        let (delay, duration) = squad_layer_enter(layer);
        spans.push((0., SQUAD_LAYER_LEAVE_MS));
        spans.push((hold + delay, hold + delay + duration));
    }
    if spans.iter().any(|(from, to)| (*from..*to).contains(&elapsed)) {
        return Some(now_ms + 16.);
    }
    spans
        .iter()
        .map(|(from, _)| *from)
        .filter(|from| *from > elapsed)
        .min_by(f64::total_cmp)
        .map(|from| enter_ms + from)
}

/// `ed` opacities `elapsed_ms` after a route change, as (the current layer, the layer it replaced), with the
/// `1437.js` timings: the squad layers enter with `aw` (175 ms delay, 175 ms), the sidekick details with `Mj`
/// (700 ms delay, 175 ms), both once the transition is over; the replaced layer leaves with `VI` (125 ms). A layer
/// already showing when `rT` mounts, or kept across the change, shows at once.
fn squad_layer_opacity(
    prev: CheckpointSlide,
    slide: CheckpointSlide,
    elapsed_ms: f64,
    reduced: bool,
) -> (f32, f32) {
    let (Some(layer), Some(before)) = (squad_layer(slide), squad_layer(prev)) else {
        return (1., 0.);
    };
    if layer == before || reduced {
        return (1., 0.);
    }
    let (delay, duration) = squad_layer_enter(layer);
    let hold = squad_transition_ms(prev, slide, reduced);
    let enter = ((elapsed_ms - hold - delay) / duration).clamp(0., 1.);
    let leave = (elapsed_ms / SQUAD_LAYER_LEAVE_MS).clamp(0., 1.);
    (
        Ease::EaseInOut.apply(enter) as f32,
        1. - Ease::EaseInOut.apply(leave) as f32,
    )
}

/// How much of the connector shows `entry_ms` into "Friends Entry": its trim end.
fn squad_connector_trim(entry_ms: f64) -> f64 {
    let (from, to) = SQUAD_CONNECTOR_TRIM_MS;
    if entry_ms <= from {
        0.
    } else {
        SQUAD_CONNECTOR_EASE.apply((entry_ms - from) / (to - from))
    }
}

/// An avatar of the `rT` scene: the user, its centre in its artboard (units, origin at the centre), its name tag
/// (`iK.tx`, uppercase; none for the current user) and when "Friends Entry" shows it.
#[derive(Clone, Debug)]
struct SquadAvatar {
    user: dc_state::User,
    at: (f32, f32),
    tag: Option<String>,
    shows_ms: f64,
}

/// The users the `rT` scene binds, bottom first as the artboards draw them: `users[0]`, `users[1]` and the sidekick
/// on the squad (`twoFriends`, fewer than two users, hides `users[1]` and moves the sidekick); the sidekick and the
/// current user, who has no tag, as the pair.
fn squad_avatars(stats: &CheckpointStats, me: Option<&dc_state::User>, pair: bool) -> Vec<SquadAvatar> {
    let sidekick = stats.sidekick.as_ref().map(|sk| &sk.user);
    let tagged = |person: &CheckpointPerson, at: (f32, f32), shows_ms: f64| {
        Some(SquadAvatar {
            user: person.as_user()?,
            at,
            tag: Some(person.display_name().to_uppercase()),
            shows_ms,
        })
    };
    if pair {
        let me = me.map(|me| SquadAvatar {
            user: me.clone(),
            at: SQUAD_PAIR_AT[1],
            tag: None,
            shows_ms: SQUAD_PAIR_SHOWS_MS[1],
        });
        return sidekick
            .and_then(|person| tagged(person, SQUAD_PAIR_AT[0], SQUAD_PAIR_SHOWS_MS[0]))
            .into_iter()
            .chain(me)
            .collect();
    }
    let squad = &stats.squad;
    let trio = [sidekick, squad.get(1), squad.first()];
    let mut at = SQUAD_TRIO_AT;
    if squad.len() < 2 {
        at[0] = SQUAD_TWO_FRIENDS_AT;
    }
    let mut list: Vec<SquadAvatar> = trio
        .into_iter()
        .zip(at)
        .zip(SQUAD_TRIO_SHOWS_MS)
        .filter_map(|((person, at), shows_ms)| tagged(person?, at, shows_ms))
        .collect();
    list.reverse();
    list
}

/// Official `323692.js` `eu`: the stingers a route change plays, as `(url, delay ms)`. `k` is a route
/// other than Home without a stats screen, `D` one with a stats screen. `None` (the step back from
/// `sidekick_leave` to the sidekick) leaves the playing stingers alone; an empty list stops them.
pub(crate) fn route_stingers(
    prev: CheckpointSlide,
    next: CheckpointSlide,
) -> Option<Vec<(&'static str, u64)>> {
    let k = |s: CheckpointSlide| s != CheckpointSlide::Home && !has_stats_screen(s);
    if prev == CheckpointSlide::SidekickLeave && next == CheckpointSlide::Sidekick {
        return None;
    }
    if prev == CheckpointSlide::FinalizeCharacter && next == CheckpointSlide::Summary {
        return Some(vec![(AUDIO_STINGER_R, 0)]);
    }
    Some(if next == CheckpointSlide::Introduction {
        vec![(AUDIO_STINGER_N, 0), (AUDIO_STINGER_Y, 2500), (AUDIO_STINGER_T, 2800)]
    } else if k(prev) && has_stats_screen(next) {
        vec![(AUDIO_STINGER_O, 0)]
    } else if has_stats_screen(prev) && k(next) {
        vec![(AUDIO_STINGER_M, 0), (AUDIO_STINGER_Y, 0)]
    } else {
        Vec::new()
    })
}

/// Pointer-down listener for the forward buttons: official `aJ` plays on press, not on release.
fn advance_sound(
    cx: &mut Context<Root>,
) -> impl Fn(&MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(|this, _, _, _| {
        if let Some(url) = this.checkpoint_advance_sound() {
            this.play_checkpoint_sfx(url);
        }
    })
}

/// Cache name for a Checkpoint sound, under the `cp26-` prefix evicted on close.
fn checkpoint_sound_name(url: &str) -> String {
    format!("cp26-{}", url.rsplit('/').next().unwrap_or("sound"))
}

/// Official `817379.js` unlock check for a trait option.
pub(crate) fn trait_status(
    tab: TraitTab,
    opt: &TraitOption,
    stats: &CheckpointStats,
    has_nitro: bool,
) -> TraitStatus {
    match opt.rarity {
        None | Some(Rarity::Default) => TraitStatus::Unlocked,
        Some(Rarity::Nitro) => {
            if has_nitro {
                TraitStatus::Unlocked
            } else {
                TraitStatus::NitroLocked
            }
        }
        Some(rarity) => {
            let Some(min_pct) = rarity.min_percentile() else {
                return TraitStatus::Unlocked;
            };
            let Some(user_pct) = stats.percentile_for_tab(tab) else {
                return TraitStatus::Locked;
            };
            if user_pct >= min_pct {
                TraitStatus::Unlocked
            } else {
                TraitStatus::Locked
            }
        }
    }
}

/// Official `503235.js` (`Cz`) toast message when user tries to advance/save with a Nitro-locked trait.
pub(crate) fn nitro_locked_toast_for(tab: TraitTab) -> &'static str {
    match tab {
        TraitTab::Face => cp_str("4IdR/H"),
        TraitTab::Outfit | TraitTab::OutfitColor => cp_str("NuujPd"),
        TraitTab::Hat => cp_str("o1Zign"),
        TraitTab::Wearable => cp_str("C0CzoH"),
        TraitTab::Aura => cp_str("+9TbTS"),
        TraitTab::Shoes => cp_str("sTG4TS"),
        TraitTab::Base => cp_str("fEptJP"),
    }
}

/// Checks if any equipped trait is currently Nitro-locked; returns the first offending tab.
pub(crate) fn first_nitro_locked_tab(
    traits: &CheckpointTraits,
    stats: &CheckpointStats,
    has_nitro: bool,
) -> Option<TraitTab> {
    if has_nitro {
        return None;
    }
    let checks = [
        (TraitTab::Face, FACES, traits.face),
        (TraitTab::Outfit, OUTFITS, traits.outfit),
        (TraitTab::Hat, HATS, traits.hat),
        (TraitTab::Shoes, SHOES, traits.shoes),
        (TraitTab::Wearable, WEARABLES, traits.wearable),
        (TraitTab::Aura, AURAS, traits.aura),
    ];
    for (tab, opts, id) in checks {
        if let Some(opt) = opts.iter().find(|o| o.id == id)
            && trait_status(tab, opt, stats, false) == TraitStatus::NitroLocked
        {
            return Some(tab);
        }
    }
    None
}

/// Auto-selects the highest unlocked non-Nitro option for a trait step (`323692.js`).
pub(crate) fn highest_unlocked_option(
    tab: TraitTab,
    stats: &CheckpointStats,
    has_nitro: bool,
) -> Option<u32> {
    let opts = options_for_tab(tab, 0);
    opts.into_iter()
        .filter(|opt| {
            opt.id != 0
                && opt.rarity != Some(Rarity::Nitro)
                && trait_status(tab, opt, stats, has_nitro) == TraitStatus::Unlocked
        })
        .max_by_key(|opt| opt.rarity.unwrap_or(Rarity::Default))
        .map(|opt| opt.id)
}

/// Exact unlock/locked description per option (`503235.js` `Oq`).
pub(crate) fn trait_description(tab: TraitTab, opt: &TraitOption, status: TraitStatus) -> String {
    if opt.id == 0 {
        return match tab {
            TraitTab::Outfit | TraitTab::OutfitColor => cp_str("kcAWvo").to_owned(),
            TraitTab::Hat => cp_str("RYvRmE").to_owned(),
            TraitTab::Wearable => cp_str("lbzScK").to_owned(),
            TraitTab::Aura => cp_str("mRPtBV").to_owned(),
            TraitTab::Shoes => cp_str("KHsJlD").to_owned(),
            _ => String::new(),
        };
    }
    match opt.rarity {
        None => String::new(),
        Some(Rarity::Default) => cp_str("4aaADG").to_owned(),
        Some(Rarity::Nitro) => {
            if status == TraitStatus::NitroLocked {
                cp_str("vic5bB").to_owned()
            } else {
                cp_str("sQ1bDT").to_owned()
            }
        }
        Some(rarity) => {
            if tab == TraitTab::Base {
                return String::new();
            }
            let locked = status == TraitStatus::Locked;
            let (common_k, top_k, l_common_k, l_top_k) = match tab {
                TraitTab::Face => ("mmlFSp", "PNMVaH", "Yi9yiQ", "ZHmprE"),
                TraitTab::Outfit | TraitTab::OutfitColor => ("7ycqkx", "stpl+C", "Wpd6ol", "tU2fxW"),
                TraitTab::Hat => ("TTkbUY", "2UDofx", "5+8d3J", "X9NBcv"),
                TraitTab::Shoes => ("vX6Vdt", "cbssIC", "cyJktg", "Yjz+5u"),
                TraitTab::Wearable => ("ZHs2bR", "yoZxcn", "2tBPVn", "HPCBcH"),
                TraitTab::Aura => ("m9gYwn", "mCmdPk", "uT5tyB", "5Mc39J"),
                TraitTab::Base => return String::new(),
            };
            if rarity == Rarity::Common {
                cp_str(if locked { l_common_k } else { common_k }).to_owned()
            } else {
                let pct = 100 - rarity.min_percentile().unwrap_or(0.0) as u32;
                cp_fmt(
                    if locked { l_top_k } else { top_k },
                    &[("percent", &pct.to_string())],
                )
            }
        }
    }
}

pub(crate) fn options_for_tab(tab: TraitTab, current_outfit: u32) -> Vec<&'static TraitOption> {
    match tab {
        TraitTab::Base => BASES.iter().collect(),
        TraitTab::Face => FACES.iter().collect(),
        TraitTab::Outfit => {
            let mut seen_groups = Vec::new();
            let mut out = Vec::new();
            for o in OUTFITS {
                if o.id == 0 {
                    out.push(o);
                } else if !seen_groups.contains(&o.outfit_group) {
                    seen_groups.push(o.outfit_group);
                    out.push(o);
                }
            }
            out
        }
        TraitTab::OutfitColor => {
            let group = OUTFITS
                .iter()
                .find(|o| o.id == current_outfit)
                .map(|o| o.outfit_group)
                .unwrap_or(0);
            if group == 0 {
                Vec::new()
            } else {
                OUTFITS.iter().filter(|o| o.outfit_group == group).collect()
            }
        }
        TraitTab::Hat => HATS.iter().collect(),
        TraitTab::Shoes => SHOES.iter().collect(),
        TraitTab::Wearable => WEARABLES.iter().collect(),
        TraitTab::Aura => AURAS.iter().collect(),
    }
}

pub(crate) fn outfit_group_display_name(outfit_id: u32) -> Option<&'static str> {
    let opt = OUTFITS.iter().find(|o| o.id == outfit_id && o.id != 0)?;
    let first = OUTFITS
        .iter()
        .find(|o| o.outfit_group == opt.outfit_group)?;
    Some(first.display_name())
}

fn layer_key(kind: &str, id: u32) -> String {
    format!("cp-layer:{kind}:{id}")
}

fn thumb_key(kind: &str, id: u32) -> String {
    format!("cp-thumb:{kind}:{id}")
}

/// Ordered character layers matching `817379.js` (`fA`):
/// aura -> (back wearable) -> base -> face -> shoes -> outfit -> hat -> (front wearable).
pub(crate) fn character_layers(traits: &CheckpointTraits) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    let push_if = |out: &mut Vec<(String, &'static str)>,
                   kind: &str,
                   list: &[TraitOption],
                   id: u32| {
        if id == 0 {
            return;
        }
        if let Some(opt) = list.iter().find(|o| o.id == id)
            && !opt.layer_url.is_empty()
        {
            out.push((layer_key(kind, id), opt.layer_url));
        }
    };
    push_if(&mut out, "aura", AURAS, traits.aura);
    if wearable_behind_body(traits.wearable) {
        push_if(&mut out, "wearable", WEARABLES, traits.wearable);
    }
    push_if(&mut out, "base", BASES, traits.base);
    push_if(&mut out, "face", FACES, traits.face);
    push_if(&mut out, "shoes", SHOES, traits.shoes);
    push_if(&mut out, "outfit", OUTFITS, traits.outfit);
    push_if(&mut out, "hat", HATS, traits.hat);
    if !wearable_behind_body(traits.wearable) {
        push_if(&mut out, "wearable", WEARABLES, traits.wearable);
    }
    out
}

/// Official `407905.js` (`bD`): returns `Top N%` only when percentile >= 50.
pub(crate) fn top_percent(percentile: Option<f64>) -> Option<u32> {
    let p = percentile?;
    if p < 50.0 {
        return None;
    }
    Some(((100.0 - p).ceil() as i64).clamp(1, 50) as u32)
}

pub(crate) fn format_num(n: u64) -> String {
    dc_intl::count(n)
}

/// `notation: "compact"` with one decimal (module 819648).
pub(crate) fn format_compact(n: u64) -> String {
    dc_intl::compact_in(dc_intl::locale(), n as f64, Some(1))
}

/// Formats voice minutes for V2026 share cards (`819648.js` `R8`).
pub(crate) fn format_card_voice(minutes: u64) -> String {
    if minutes == 0 {
        return cp_fmt("x7PkHm", &[("minutes", "0")]);
    }
    if minutes >= 60 {
        let hours = ((minutes as f64) / 60.0).round() as u64;
        cp_fmt("CQfBsB", &[("hours", &format_num(hours))])
    } else {
        cp_fmt("yRfTht", &[("minutes", &minutes.to_string())])
    }
}

/// Formats voice minutes for V2025 share cards (`989238.js` `oO`).
pub(crate) fn format_v2025_voice(minutes: u64) -> String {
    if minutes >= 60 {
        let hours = ((minutes as f64) / 60.0).round() as u64;
        cp_fmt("i5nVyC", &[("count", &format_num(hours))])
    } else {
        cp_fmt("Gobn4e", &[("count", &minutes.to_string())])
    }
}

/// Official `407905.js` (`XF`): the peak hour as the language writes the time, without blanks.
pub(crate) fn format_peak_hour(hour_utc: u32) -> String {
    let time = chrono::NaiveTime::from_hms_opt(hour_utc % 24, 0, 0).unwrap_or_default();
    let words: String = super::timestamps::time_words(time).split_whitespace().collect();
    format!("{words} UTC")
}

/// Parsed V2026 chat share card payload (`819648.js` `q6`, with fallback for legacy nested shapes).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ParsedCardStats {
    pub total_voice_minutes: u64,
    pub num_messages_sent: u64,
    pub num_emojis_sent: u64,
    pub total_days_played: u64,
    pub top_guild_id: Option<String>,
    pub top_guild_name: Option<String>,
    pub top_guild_icon: Option<String>,
    pub top_guild_days: u64,
    pub top_emoji_id: Option<String>,
    pub top_emoji_name: Option<String>,
    pub top_game_id: Option<String>,
    pub top_game_name: Option<String>,
    pub top_game_icon: Option<String>,
    pub power_level: u64,
    pub power_percentile: f64,
}

impl ParsedCardStats {
    pub(crate) fn from_json(stats: &Value) -> Option<Self> {
        let obj = stats.as_object()?;
        // Official flat wire format (`819648.q6`):
        let total_voice_minutes = obj
            .get("total_voice_minutes")
            .and_then(json_count_opt)
            .or_else(|| json_count_opt(&stats["voice"]["total_voice_minutes"]))
            .unwrap_or(0);
        let num_messages_sent = obj
            .get("num_messages_sent")
            .and_then(json_count_opt)
            .or_else(|| json_count_opt(&stats["messages"]["num_messages_sent"]))
            .unwrap_or(0);
        let num_emojis_sent = obj
            .get("num_emojis_sent")
            .and_then(json_count_opt)
            .or_else(|| json_count_opt(&stats["emojis"]["num_emojis_sent"]))
            .unwrap_or(0);
        let total_days_played = obj
            .get("total_days_played")
            .and_then(json_count_opt)
            .or_else(|| json_count_opt(&stats["games"]["total_days_played"]))
            .unwrap_or(0);

        let top_guild = obj.get("top_guild").filter(|v| v.is_object());
        let top_guild_id = top_guild
            .map(|g| json_id_str(&g["guild_id"]))
            .filter(|s| !s.is_empty());
        let top_guild_name = top_guild
            .and_then(|g| g["guild_name"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let top_guild_icon = top_guild
            .and_then(|g| g["guild_icon"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let top_guild_days = obj
            .get("top_guild_num_days_interacted")
            .map(json_count)
            .unwrap_or(0);

        let top_emoji = obj.get("top_emoji").filter(|v| v.is_object());
        let top_emoji_id = top_emoji
            .and_then(|e| e["emoji_id"].as_str())
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_owned);
        let top_emoji_name = top_emoji
            .and_then(|e| e["emoji_name"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let top_game = obj.get("top_game").filter(|v| v.is_object());
        let top_game_id = top_game
            .map(|g| json_id_str(&g["application_id"]))
            .filter(|s| !s.is_empty());
        let top_game_name = top_game
            .and_then(|g| g["application_name"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let top_game_icon = top_game
            .and_then(|g| g["application_image_id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let power_level = obj.get("power_level").map(json_count).unwrap_or(0);
        let power_percentile = obj
            .get("power_level_percentile")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);

        Some(Self {
            total_voice_minutes,
            num_messages_sent,
            num_emojis_sent,
            total_days_played,
            top_guild_id,
            top_guild_name,
            top_guild_icon,
            top_guild_days,
            top_emoji_id,
            top_emoji_name,
            top_game_id,
            top_game_name,
            top_game_icon,
            power_level,
            power_percentile,
        })
    }

    pub(crate) fn from_checkpoint_stats(stats: &CheckpointStats) -> Self {
        let top_g = stats.guilds.first();
        let top_e = stats.emojis.first();
        let top_game = stats.games.first();
        Self {
            total_voice_minutes: stats.voice_minutes,
            num_messages_sent: stats.messages_sent,
            num_emojis_sent: stats.emojis_sent,
            total_days_played: stats.total_days_played,
            top_guild_id: top_g.map(|g| g.id.clone()),
            top_guild_name: top_g.map(|g| g.name.clone()),
            top_guild_icon: top_g.and_then(|g| g.icon.clone()),
            top_guild_days: top_g.map(|g| g.days).unwrap_or(0),
            top_emoji_id: top_e.and_then(|e| e.id.clone()),
            top_emoji_name: top_e.map(|e| e.name.clone()),
            top_game_id: top_game.map(|g| g.id.clone()),
            top_game_name: top_game.map(|g| g.name.clone()),
            top_game_icon: top_game.and_then(|g| g.icon_hash.clone()),
            power_level: stats.power_level,
            power_percentile: stats.power_percentile,
        }
    }
}

/// `privacy.allow_game_friend_dms_in_discord` (field 26, a `BoolValue`) read as `e?.value ?? true`
/// (`253932.js` `eJ`): unset (None, also before settings load) is on; an empty wrapper (Some(0)) is off.
fn game_friend_dms_allowed(setting: Option<u64>) -> bool {
    setting != Some(0)
}

/// REST request builders (`796104.js`, `138399`).
pub(crate) fn get_checkpoint_request() -> Request {
    Request::Rest {
        key: Some(KEY_GET.to_owned()),
        method: reqwest::Method::GET,
        route: "/checkpoint".to_owned(),
        body: None,
    }
}

pub(crate) fn save_character_request(traits: &CheckpointTraits) -> Request {
    Request::Rest {
        key: Some(KEY_COMPLETE.to_owned()),
        method: reqwest::Method::POST,
        route: "/checkpoint/complete".to_owned(),
        body: Some(traits.to_json()),
    }
}

#[cfg(test)]
pub(crate) fn reset_checkpoint_request() -> Request {
    Request::Rest {
        key: Some(KEY_RESET.to_owned()),
        method: reqwest::Method::DELETE,
        route: "/checkpoint/reset".to_owned(),
        body: None,
    }
}

/// One card post of a share batch (`796104.js` `jA` -> `138399` `_sendMessage`): the ordinary message body, so a
/// leading `@silent` becomes SUPPRESS_NOTIFICATIONS, plus `checkpoint_card_type`. The key carries the batch so a
/// late reply from an earlier picker is told apart from the current one.
pub(crate) fn share_checkpoint_request(
    channel_id: dc_state::Id,
    content: &str,
    card_type: CheckpointCardType,
    batch: u64,
) -> Request {
    let mut body = crate::net::send_body(channel_id, content, None);
    body["checkpoint_card_type"] = json!(card_type.wire());
    Request::Rest {
        key: Some(format!("{KEY_SHARE}:{batch}")),
        method: reqwest::Method::POST,
        route: format!("/channels/{channel_id}/messages"),
        body: Some(body),
    }
}

/// The sidekick message post (`796104.js` `fr` -> `sendMessage(..., {location:"checkpoint-sidekick"})`): the
/// ordinary message body, so `@silent` and the nonce follow the normal send path.
fn sidekick_message_request(channel: dc_state::Id, content: &str) -> Request {
    Request::Rest {
        key: Some(KEY_SIDEKICK_DM_SEND.to_owned()),
        method: reqwest::Method::POST,
        route: format!("/channels/{channel}/messages"),
        body: Some(crate::net::send_body(channel, content, None)),
    }
}

fn checkpoint_emoji_key(e: &CheckpointEmoji) -> String {
    match &e.id {
        Some(id) => format!("cp-emoji:{id}"),
        None => format!("cp-emoji-u:{}", e.name),
    }
}

/// Where an emoji's picture is kept: a custom emoji's under its own key, a Unicode emoji's under its web asset's.
fn checkpoint_emoji_picture_key(e: &CheckpointEmoji) -> Option<String> {
    if e.id.is_some() {
        Some(checkpoint_emoji_key(e))
    } else {
        unicode_emoji_asset(&e.name).map(|(key, _)| key)
    }
}

fn checkpoint_emoji_url(e: &CheckpointEmoji) -> Option<String> {
    e.id.as_ref().map(|id| {
        let ext = if e.animated { "webp" } else { "png" };
        format!("https://cdn.discordapp.com/emojis/{id}.{ext}?size=128")
    })
}

fn checkpoint_game_cover_url(g: &CheckpointGame) -> Option<String> {
    if let Some(hash) = g.cover_hash.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!(
            "https://cdn.discordapp.com/app-assets/{}/{hash}.webp?size=512",
            g.id
        ));
    }
    if let Some(hash) = g.icon_hash.as_deref().filter(|s| !s.is_empty()) {
        return Some(format!(
            "https://cdn.discordapp.com/app-icons/{}/{hash}.webp?size=256",
            g.id
        ));
    }
    None
}

fn apng_key(name: &str) -> String {
    format!("{APNG_PREFIX}{name}")
}

fn static_key(name: &str) -> String {
    format!("cp-static:{name}")
}

/// Official `289873` `SPINNING_CIRCLE_SIMPLE` 16x16 spinner driven by `motion::now()`.
/// The turning spinner (`SPINNING_CIRCLE_SIMPLE`). It asks the view drawing it for its next frame, so it turns
/// wherever it is shown for as long as it is shown.
pub(super) fn checkpoint_spinner(stroke_color: gpui::Rgba) -> AnyElement {
    let reduced = motion::reduced();
    let now_ms = motion::now();
    if !reduced && motion::window_visible() && motion::window_active() && !motion::is_frozen() {
        motion::keep_animating_here_from(now_ms + 33.0);
    }
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let cx = f32::from(bounds.center().x);
            let cy = f32::from(bounds.center().y);
            let r = (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.5 - 1.5)
                .max(2.0);
            let start_angle = if reduced {
                0.0_f32
            } else {
                ((now_ms % 1000.0) / 1000.0 * std::f64::consts::TAU) as f32
            };
            let sweep = std::f32::consts::PI * 1.45;
            let segments = 18;
            let mut pb = PathBuilder::stroke(px(2.0));
            for i in 0..=segments {
                let t = i as f32 / segments as f32;
                let a = start_angle + t * sweep;
                let pt = point(px(cx + r * a.cos()), px(cy + r * a.sin()));
                if i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, stroke_color);
            }
        },
    )
    .size(px(16.))
    .into_any_element()
}

fn brighten_rgba(c: u32, factor: f32) -> gpui::Rgba {
    let r = (((c >> 24) & 0xff) as f32 * factor).min(255.0) as u8;
    let g = (((c >> 16) & 0xff) as f32 * factor).min(255.0) as u8;
    let b = (((c >> 8) & 0xff) as f32 * factor).min(255.0) as u8;
    let a = (c & 0xff) as u8;
    rgba(
        ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32),
    )
}

/// Official `994641.js` (`en.l` / `.button_5QfLe8`): transparent outline button, 1px currentColor border, no shadow.
fn outline_button(
    id: impl Into<gpui::ElementId>,
    primary_rgba: u32,
) -> gpui::Stateful<gpui::Div> {
    let hover_border = brighten_rgba(primary_rgba, 1.2);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(rgba(primary_rgba))
        .text_color(rgba(primary_rgba))
        .cursor_pointer()
        .hover(move |s| s.border_color(hover_border).text_color(hover_border))
}

/// Official `994641.js` (`en.f` / `.shadow_5QfLe8`): sharp shadow button (`0px` radius, `2px` border, `4px 4px` hard shadow).
/// Filled variant uses `primary_rgba` background and black 2px border (`.filled_vDbele`); disabled drops the shadow
/// and switches to `--border-normal` / `--text-subtle`.
fn brutalist_button(
    id: impl Into<gpui::ElementId>,
    primary_rgba: u32,
    border_rgba: u32,
    shadow_rgba: u32,
    filled: bool,
    disabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let bg = if disabled {
        rgba(0x000000ff)
    } else if filled {
        rgba(primary_rgba)
    } else {
        rgba(0x000000ff)
    };
    let fg = if disabled {
        color("--text-subtle")
    } else if filled {
        rgba(0x000000ff)
    } else {
        rgba(primary_rgba)
    };
    let border_col = if disabled {
        color("--border-normal")
    } else if filled {
        rgba(0x000000ff)
    } else {
        rgba(border_rgba)
    };
    // `filter: brightness(1.2)` on hover: black stays black, colours scale by 1.2.
    let hover_bg = if filled {
        brighten_rgba(primary_rgba, 1.2)
    } else {
        rgba(0x000000ff)
    };
    let hover_fg = if filled {
        rgba(0x000000ff)
    } else {
        brighten_rgba(primary_rgba, 1.2)
    };
    let hover_border = if filled {
        rgba(0x000000ff)
    } else {
        brighten_rgba(border_rgba, 1.2)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .border_2()
        .border_color(border_col)
        .when(!disabled, |d| {
            d.shadow(vec![BoxShadow {
                color: rgba(shadow_rgba).into(),
                offset: point(px(4.), px(4.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }])
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg).border_color(hover_border))
            .active(|s| {
                s.shadow(Vec::new())
                    .ml(px(4.))
                    .mt(px(4.))
                    .mr(px(-4.))
                    .mb(px(-4.))
            })
        })
}

/// Top-right sharp 32x32 control button (`994641` `en.l` size `sm`).
fn top_control_button(
    id: impl Into<gpui::ElementId>,
    primary_rgba: u32,
) -> gpui::Stateful<gpui::Div> {
    outline_button(id, primary_rgba).size(px(32.))
}

/// Paints a solid polygon with one chamfered corner (used for `.logo_frvJop`, `.footer_bcgTHb`, `.powerContainer_YGli6m`).
fn chamfered_fill(
    fill: gpui::Rgba,
    corner: ChamferCorner,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x0 = f32::from(bounds.origin.x);
            let y0 = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let x1 = x0 + w;
            let y1 = y0 + h;
            let mut pb = PathBuilder::fill();
            match corner {
                ChamferCorner::BottomRightQuarter => {
                    pb.move_to(point(px(x0), px(y0)));
                    pb.line_to(point(px(x1), px(y0)));
                    pb.line_to(point(px(x1), px(y0 + h * 0.75)));
                    pb.line_to(point(px(x0 + w * 0.75), px(y1)));
                    pb.line_to(point(px(x0), px(y1)));
                }
                ChamferCorner::TopRightPx(dx, dy) => {
                    pb.move_to(point(px(x0), px(y0)));
                    pb.line_to(point(px((x1 - dx).max(x0)), px(y0)));
                    pb.line_to(point(px(x1), px((y0 + dy).min(y1))));
                    pb.line_to(point(px(x1), px(y1)));
                    pb.line_to(point(px(x0), px(y1)));
                }
                ChamferCorner::BottomRightTriangle => {
                    pb.move_to(point(px(x0), px(y0)));
                    pb.line_to(point(px(x1), px(y0)));
                    pb.line_to(point(px(x0), px(y1)));
                }
                ChamferCorner::BottomRightPx(dx, dy) => {
                    pb.move_to(point(px(x0), px(y0)));
                    pb.line_to(point(px(x1), px(y0)));
                    pb.line_to(point(px(x1), px((y1 - dy).max(y0))));
                    pb.line_to(point(px((x1 - dx).max(x0)), px(y1)));
                    pb.line_to(point(px(x0), px(y1)));
                }
            }
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, fill);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

#[derive(Clone, Copy)]
enum ChamferCorner {
    BottomRightQuarter,
    TopRightPx(f32, f32),
    BottomRightPx(f32, f32),
    /// `polygon(0 0, 100% 0, 0 100%)`.
    BottomRightTriangle,
}

/// Splits a sentence at its `[[...]]` part, the official `percentHook`.
pub(crate) fn hook_parts(text: &str) -> (&str, Option<&str>, &str) {
    text.split_once("[[")
        .and_then(|(before, rest)| rest.split_once("]]").map(|(hook, after)| (before, Some(hook), after)))
        .unwrap_or((text, None, ""))
}

/// Official `i$` count-up: 0 to `value` linearly over 500 ms, the final value at once under reduced motion.
pub(crate) fn count_up_value(value: u64, elapsed_ms: f64, reduced: bool) -> u64 {
    if reduced {
        return value;
    }
    (value as f64 * (elapsed_ms / 500.0).clamp(0.0, 1.0)).round() as u64
}

/// Official finalize tab (`tR`): inactive tabs are primary with black text, a 1px black border and a 4px
/// #1482A7 hard shadow; the active tab is black with primary text and border and no shadow. Label
/// heading-sm/semibold (16px), padded 3px 8px.
fn finalize_tab(id: impl Into<gpui::ElementId>, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .py(px(3.))
        .px(px(8.))
        .border_1()
        .cursor_pointer()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .map(|d| {
            if active {
                d.bg(rgba(0x000000ff))
                    .border_color(rgba(CYAN_PRIMARY))
                    .text_color(rgba(CYAN_PRIMARY))
            } else {
                d.bg(rgba(CYAN_PRIMARY))
                    .border_color(rgba(0x000000ff))
                    .text_color(rgba(0x000000ff))
                    .shadow(vec![BoxShadow {
                        color: rgba(BTN_BORDER_DEFAULT).into(),
                        offset: point(px(4.), px(4.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
            }
        })
}

/// `.picker` width in `616090.css`: `clamp(248px, min(48.7vw - 15.4vh, 40vw) - 16px, 424px)`.
pub(crate) fn lab_picker_width(viewport_w: f32, viewport_h: f32) -> f32 {
    ((viewport_w * 0.487 - viewport_h * 0.154).min(viewport_w * 0.4) - 16.).clamp(248., 424.)
}

/// Official `tx` stat block over the picker on the six trait steps: the optional `t_` "Top n%" tag, then
/// the value (Munro 64/48) beside the xs icon and label (weight 800, line-height 14, max 10ch).
fn lab_stat_block(cp: &CheckpointState) -> AnyElement {
    let s = &cp.stats;
    let (icon_name, label, value, percentile) = match cp.slide {
        CheckpointSlide::VoiceFace => ("mic", "3/T12E", s.voice_minutes, s.voice_percentile),
        CheckpointSlide::MessagesOutfit => ("chat_bubble", "wWKySP", s.messages_sent, s.messages_percentile),
        CheckpointSlide::ServersHeadwear => (
            "discover_header_servers",
            "M+a+t1",
            s.guilds.first().map_or(0, |g| g.days),
            s.guilds.first().and_then(|g| g.days_percentile),
        ),
        CheckpointSlide::EmojiShoes => ("reaction", "ZTDCIv", s.emojis_sent, s.emojis_percentile),
        CheckpointSlide::GamesWearable => {
            ("overlay_game_controller", "HM2fjf", s.total_games_played, s.games_percentile)
        }
        _ => ("field_calendar", "4N5p4D", s.total_days_played, s.days_played_percentile),
    };
    let primary = CYAN_PRIMARY;
    div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(12.))
        .children(top_percent(percentile).map(|p| {
            div()
                .relative()
                .px(px(8.))
                .py(px(2.))
                .child(chamfered_fill(rgba(primary), ChamferCorner::TopRightPx(10., 7.)))
                .child(
                    div()
                        .relative()
                        .font_family(super::ui_code_font())
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(0x000000ff))
                        .child(dc_intl::uppercase(&cp_fmt("fOGKA4", &[("percent", &p.to_string())]))),
                )
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_color(rgba(primary))
                .child(
                    div()
                        .font_family(crate::fonts::MUNRO_FONT)
                        .text_size(px(64.))
                        .line_height(px(48.))
                        .font_weight(FontWeight::NORMAL)
                        .child(format_num(value)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(icon(icon_name, 16., rgba(primary)))
                        .child(
                            div()
                                .max_w(px(80.))
                                .text_size(px(14.))
                                .line_height(px(14.))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .child(dc_intl::uppercase(cp_str(label))),
                        ),
                ),
        )
        .into_any_element()
}

/// How long the volume slider stays shown after a change (official `aU`).
const VOLUME_SLIDER_HOLD_MS: f64 = 1000.;

/// Official `aU` slider: 0-100 across the 100px track from the pointer position.
pub(crate) fn volume_from_pointer(x: f32, track_left: f32) -> f32 {
    ((x - track_left) / 100.).clamp(0., 1.)
}

/// Official `aU` icon: VoiceX at 0, VoiceLow up to 50, VoiceNormal above.
pub(crate) fn volume_icon(muted: bool, gain: f32) -> &'static str {
    let percent = if muted { 0. } else { (gain * 100.).round() };
    if percent <= 0. {
        "vm_voice_x"
    } else if percent <= 50. {
        "vm_voice_low"
    } else {
        "plugin_uvs_speaker"
    }
}

const INTRO_FADE_DELAY_MS: f64 = 1800.0;
const INTRO_FADE_DURATION_MS: f64 = 1000.0;

/// Official intro fade (`fadeIn_ZjlY6O`): 1800 ms delay, then 1000 ms `cubic-bezier(.33,1,.68,1)`, which is
/// the ease-out cubic curve.
pub(crate) fn intro_fade(elapsed_ms: f64) -> f32 {
    let t = ((elapsed_ms - INTRO_FADE_DELAY_MS) / INTRO_FADE_DURATION_MS).clamp(0.0, 1.0) as f32;
    1.0 - (1.0 - t).powi(3)
}

/// Next frame timestamp for the intro fade: waits directly until `enter + 1800 ms` during the delay, steps at
/// 60 Hz while fading, and returns `None` once shown or under reduced/frozen motion.
pub(crate) fn intro_fade_next_frame_ms(slide_enter_ms: f64, now_ms: f64, still: bool) -> Option<f64> {
    if still {
        return None;
    }
    let elapsed = now_ms - slide_enter_ms;
    if elapsed < INTRO_FADE_DELAY_MS {
        Some(slide_enter_ms + INTRO_FADE_DELAY_MS)
    } else if elapsed < INTRO_FADE_DELAY_MS + INTRO_FADE_DURATION_MS {
        Some(now_ms + 16.0)
    } else {
        None
    }
}

/// `.screen_Y-_cgw` inline padding: `clamp(16px, 4vw, 32px)`.
pub(crate) fn screen_inline_padding(viewport_w: f32) -> f32 {
    (viewport_w * 0.04).clamp(16.0, 32.0)
}

/// `.loop_jZ6fSl` / `.loop_jRrOR4` max width: `min(546px, 64.98195vh - 88px*2*720/1108)`.
pub(crate) fn stat_loop_max_width(viewport_h: f32) -> f32 {
    (0.649_819_5 * viewport_h - 88.0 * 2.0 * 720.0 / 1108.0).clamp(0.0, 546.0)
}

/// Official `ir` screen (`.screen_Y-_cgw`): a centred column padded 88px (the `ii` inset) top and bottom.
fn checkpoint_screen(viewport_w: f32) -> gpui::Div {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .py(px(88.))
        .px(px(screen_inline_padding(viewport_w)))
}

/// The words beside the server cards. A title of one word keeps to one line, as a browser does not break words, and the
/// cards give it the room.
fn servers_column(title: &str) -> gpui::Div {
    div()
        .flex_1()
        .when(title.contains(' '), |column| column.min_w_0().max_w(px(510.)))
        .flex()
        .flex_col()
        .gap(px(12.))
}

/// The size of the title beside the server cards: `clamp(44px, 8vw, 84px)`, less for a long word that would leave the
/// cards under 300px, where the counts of the first one are cut. A capital of the display face is up to .85em wide.
fn servers_title_size(title: &str, viewport_w: f32) -> f32 {
    let row = (viewport_w - 2. * screen_inline_padding(viewport_w)).min(1152.);
    let longest = title.split_whitespace().map(|word| word.chars().count()).max();
    let room = (row - 80. - 300.) / (0.85 * longest.unwrap_or(1).max(1) as f32);
    (viewport_w * 0.08).clamp(44., 84.).min(room.max(44.))
}

/// Official `iy`: md icon and a heading-lg/semibold label at weight 800, uppercase, in the primary colour.
fn stat_label(icon_name: &str, text: &str, primary: u32) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(rgba(primary))
        .child(icon(icon_name, 24., rgba(primary)))
        .child(
            div()
                .min_w_0()
                .text_size(px(20.))
                .line_height(px(20.))
                .font_weight(FontWeight::EXTRA_BOLD)
                .child(dc_intl::uppercase(text)),
        )
}

/// Official `i$` number: Munro at 179.2px in a 200px box (scaled with the box where the CSS shortens it).
fn stat_number_box(text: &str, primary: u32, box_h: f32) -> gpui::Div {
    div()
        .h(px(box_h))
        .flex()
        .items_center()
        .font_family(crate::fonts::MUNRO_FONT)
        .text_size(px(179.2 * box_h / 200.0))
        .line_height(px(box_h))
        .font_weight(FontWeight::NORMAL)
        .text_color(rgba(primary))
        .whitespace_nowrap()
        .child(text.to_owned())
}

/// Official `i$` counting up from the moment the slide was entered.
fn stat_counter(value: u64, entered_ms: f64, now_ms: f64, primary: u32, box_h: f32) -> gpui::Div {
    let still = motion::reduced() || motion::is_frozen();
    let shown = count_up_value(value, now_ms - entered_ms, still);
    if shown != value && motion::window_visible() {
        motion::keep_animating_here_from(now_ms + 16.0);
    }
    stat_number_box(&format_num(shown), primary, box_h)
}

/// Official `iY` tag: mono 20px bold, black on primary, uppercase, padded 4/8, top-right corner cut 10x7.
fn percent_tag(text: &str, primary: u32) -> gpui::Div {
    div()
        .relative()
        .mx(px(6.))
        .px(px(8.))
        .py(px(4.))
        .child(chamfered_fill(rgba(primary), ChamferCorner::TopRightPx(10., 7.)))
        .child(
            div()
                .relative()
                .font_family(super::ui_code_font())
                .text_size(px(20.))
                .line_height(px(20.))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(0x000000ff))
                .whitespace_nowrap()
                .child(dc_intl::uppercase(text)),
        )
}

/// Official `iT`: heading-xxl/medium (32px, weight 500, line-height 1.2) in the primary colour, with the
/// `percentHook` part drawn inline as the `iY` tag.
fn stat_description(text: &str, primary: u32, centered: bool) -> gpui::Div {
    let (before, hook, after) = hook_parts(text);
    let word = |w: &str| div().child(w.to_owned()).into_any_element();
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .when(centered, |d| d.justify_center())
        .gap_x(px(8.))
        .text_size(px(32.))
        .line_height(px(38.4))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgba(primary))
        .children(before.split_whitespace().map(word))
        .children(hook.map(|h| percent_tag(h, primary).into_any_element()))
        .children(after.split_whitespace().map(word))
}

/// Official `rV` rank tag (`.rank_DeLaSu`): `#n` in mono 20/24 bold, black on primary, padded 4 / 8 12, the
/// bottom-right corner cut 12px.
fn rank_tag(rank: usize, primary: u32) -> gpui::Div {
    div()
        .relative()
        .flex_none()
        .self_start()
        .pt(px(4.))
        .pb(px(4.))
        .pl(px(8.))
        .pr(px(12.))
        .child(chamfered_fill(rgba(primary), ChamferCorner::BottomRightPx(12., 12.)))
        .child(
            div()
                .relative()
                .font_family(super::ui_code_font())
                .text_size(px(20.))
                .line_height(px(24.))
                .font_weight(FontWeight::BOLD)
                .text_color(rgba(0x000000ff))
                .child(format!("#{rank}")),
        )
}

/// Official `nf` (`.stats_SuVJJW`): microphone + voice minutes and chat + messages, mono 24/24 bold.
fn guild_stats_row(voice_minutes: u64, messages: u64, primary: u32) -> gpui::Div {
    let stat = |icon_name: &str, value: u64| {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(icon(icon_name, 24., rgba(primary)))
            .child(
                div()
                    .font_family(super::ui_code_font())
                    .text_size(px(24.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::BOLD)
                    .child(format_num(value)),
            )
    };
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(32.))
        .text_color(rgba(primary))
        .child(stat("mic", voice_minutes))
        .child(stat("chat_bubble", messages))
}

/// Game art size (`ao` / `au` in `323692.js`): `clamp(135px, 17.5vh, 180px)` at 180/240, and for the first
/// game `clamp(165px, 21.5vh, 220px)` at 220/293.
pub(crate) fn game_art_size(first: bool, viewport_h: f32) -> (f32, f32) {
    if first {
        let w = (viewport_h * 0.215).clamp(165., 220.);
        (w, w * 293. / 220.)
    } else {
        let w = (viewport_h * 0.175).clamp(135., 180.);
        (w, w * 240. / 180.)
    }
}

/// Official game frame paths `rQ` (180x240) and `rJ` (220x293, with stripes) from `323692.js`.
const GAME_FRAME_OUTLINE: &str = "M-2 -2L183.811 -2L194 9.029L194 253L8.24 253L-2 242.84ZM0 242.007L9.064 251L192 251L192 9.811L182.936 0L0 0ZM-2 -2L182 -2L182 242L-2 242ZM0 240L180 240L180 0L0 0Z";
const GAME_FRAME_CORNER: &str = "M179.582 239.13L192.002 251.508";
const FIRST_GAME_FRAME_OUTLINE: &str = "M-2 -2L221.452 -2L233.503 11.103L233.503 306.01L10.103 306.01L-2 293.947ZM0 293.117L10.929 304.01L231.503 304.01L231.503 11.883L220.574 0L0 0ZM-2 -2L222 -2L222 295L-2 295ZM0 293L220 293L220 0L0 0Z";
const FIRST_GAME_FRAME_CORNER: &str = "M219.582 291.133L232.002 303.511";

/// The `rJ` stripes: 21 along the bottom edge and 28 down the right edge, each a short diagonal.
fn first_game_frame_stripes() -> Vec<[(f32, f32); 2]> {
    const BOTTOM: [f32; 21] = [
        10.93, 20.863, 30.801, 40.738, 50.672, 60.609, 70.543, 80.481, 90.414, 100.352, 110.285, 120.223,
        130.16, 140.094, 150.031, 159.965, 169.902, 179.836, 189.773, 199.707, 209.645,
    ];
    const RIGHT: [f32; 28] = [
        13.867, 23.766, 33.672, 43.57, 53.477, 63.375, 73.281, 83.18, 93.086, 102.984, 112.891, 122.789,
        132.695, 142.594, 152.5, 162.406, 172.305, 182.211, 192.109, 202.016, 211.914, 221.82, 231.719,
        241.625, 251.523, 261.43, 271.328, 281.234,
    ];
    BOTTOM
        .iter()
        .map(|&x| [(x, 291.133), (x + 13.91, 291.133 + 13.863)])
        .chain(RIGHT.iter().map(|&y| [(219.582, y), (219.582 + 12.42, y + 12.378)]))
        .collect()
}

/// Absolute `M`/`L`/`Z` subpaths of an SVG path string.
fn svg_subpaths(d: &str) -> Vec<Vec<(f32, f32)>> {
    let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut nums = Vec::new();
    let mut command = 'M';
    let flush = |command: char, nums: &mut Vec<f32>, out: &mut Vec<Vec<(f32, f32)>>| {
        for pair in nums.chunks(2).filter(|p| p.len() == 2) {
            if command == 'M' || out.is_empty() {
                out.push(Vec::new());
            }
            if let Some(last) = out.last_mut() {
                last.push((pair[0], pair[1]));
            }
        }
        nums.clear();
    };
    let mut token = String::new();
    for ch in d.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() || ch == '.' || (ch == '-' && token.is_empty()) {
            token.push(ch);
            continue;
        }
        if let Ok(n) = token.parse::<f32>() {
            nums.push(n);
        }
        token.clear();
        if ch == '-' {
            token.push(ch);
        } else if matches!(ch, 'M' | 'L' | 'Z') {
            flush(command, &mut nums, &mut out);
            command = ch;
        }
    }
    flush(command, &mut nums, &mut out);
    out
}

/// Official `r$` frame drawn over the game art, stretched like `preserveAspectRatio="none"`: the outline
/// (each pair of subpaths a filled ring), the 2px corner stroke and, on the first game, the stripes.
fn game_frame(first: bool, primary: u32) -> AnyElement {
    let (view_w, view_h, outline, corner) = if first {
        (220., 293., FIRST_GAME_FRAME_OUTLINE, FIRST_GAME_FRAME_CORNER)
    } else {
        (180., 240., GAME_FRAME_OUTLINE, GAME_FRAME_CORNER)
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let sx = f32::from(bounds.size.width) / view_w;
            let sy = f32::from(bounds.size.height) / view_h;
            let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let at = |(x, y): (f32, f32)| point(px(ox + x * sx), px(oy + y * sy));
            let color = rgba(primary);
            for ring in svg_subpaths(outline).chunks(2) {
                let mut pb = PathBuilder::fill();
                for shape in ring {
                    for (i, &p) in shape.iter().enumerate() {
                        if i == 0 { pb.move_to(at(p)) } else { pb.line_to(at(p)) }
                    }
                    pb.close();
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
            let stroke = |a: (f32, f32), b: (f32, f32), width: f32, color: gpui::Rgba, window: &mut gpui::Window| {
                let mut pb = PathBuilder::stroke(px(width));
                pb.move_to(at(a));
                pb.line_to(at(b));
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            };
            if let Some(line) = svg_subpaths(corner).first()
                && let [a, b] = line[..]
            {
                stroke(a, b, 2., color, window);
            }
            if first {
                let faded = gpui::Rgba { a: color.a * 0.8, ..color };
                for [a, b] in first_game_frame_stripes() {
                    stroke(a, b, 1., faded, window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

/// `.display_hbCisT`: display-lg at `clamp(44px, 8vw, 84px)`, line-height 1, uppercase.
fn display_title(text: &str, viewport_w: f32, primary: u32) -> gpui::Div {
    let size = (viewport_w * 0.08).clamp(44., 84.);
    div()
        .font_family(super::nitro::NITRO_FONT)
        .text_size(px(size))
        .line_height(px(size))
        .font_weight(FontWeight::BOLD)
        .text_color(rgba(primary))
        .child(dc_intl::uppercase(text))
}

/// Corner bracket frame used on Share card previews (`34494.css` `.frame`, inset `-2px`).
fn corner_frame(primary_rgba: u32, active: bool) -> impl FnOnce(gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    move |el| {
        if !active {
            return el;
        }
        let c = rgba(primary_rgba);
        el.child(div().absolute().top(px(-2.)).left(px(-2.)).w(px(12.)).h(px(2.)).bg(c))
            .child(div().absolute().top(px(-2.)).left(px(-2.)).w(px(2.)).h(px(12.)).bg(c))
            .child(div().absolute().top(px(-2.)).right(px(-2.)).w(px(12.)).h(px(2.)).bg(c))
            .child(div().absolute().top(px(-2.)).right(px(-2.)).w(px(2.)).h(px(12.)).bg(c))
            .child(div().absolute().bottom(px(-2.)).left(px(-2.)).w(px(12.)).h(px(2.)).bg(c))
            .child(div().absolute().bottom(px(-2.)).left(px(-2.)).w(px(2.)).h(px(12.)).bg(c))
            .child(div().absolute().bottom(px(-2.)).right(px(-2.)).w(px(12.)).h(px(2.)).bg(c))
            .child(div().absolute().bottom(px(-2.)).right(px(-2.)).w(px(2.)).h(px(12.)).bg(c))
    }
}

/// The gift button's accessible name (`ry`: `aria-label` `Ve9Ge6`, "Gift Nitro" in en-US).
fn sidekick_gift_label() -> &'static str {
    dc_intl::t("Ve9Ge6")
}

/// The counts of the earned line for a tab: the options other than None that the stats or Nitro unlock, and all
/// of them.
fn lab_earned_counts(
    tab: TraitTab,
    opts: &[&TraitOption],
    stats: &CheckpointStats,
    has_nitro: bool,
) -> (usize, usize) {
    let real = || opts.iter().filter(|o| o.id != 0);
    let earned = real()
        .filter(|o| trait_status(tab, o, stats, has_nitro) == TraitStatus::Unlocked)
        .count();
    (earned, real().count())
}

/// The earned line over the trait tiles in runs, `true` on the `countHook` part ("3/8").
fn earned_header_runs(tab: TraitTab, earned: usize, total: usize) -> Vec<(String, bool)> {
    let text = cp_fmt(
        tab.earned_header_key(),
        &[
            ("earnedCount", &earned.to_string()),
            ("totalCount", &total.to_string()),
        ],
    );
    let (before, count, after) = hook_parts(&text);
    [(before, false), (count.unwrap_or(""), true), (after, false)]
        .into_iter()
        .map(|(text, count)| (text.trim().to_owned(), count))
        .filter(|(text, _)| !text.is_empty())
        .collect()
}

/// `filter: saturate(.3)` on locked and Nitro-locked tile pictures.
const TILE_SATURATION: f32 = 0.3;

/// CSS `saturate(s)` on one RGBA pixel: the Filter Effects matrix on its colour, its alpha as it was.
fn saturate_pixel(pixel: &mut [u8; 4], s: f32) {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(f32::from);
    let mix = |kr: f32, kg: f32, kb: f32| (kr * r + kg * g + kb * b).round().clamp(0., 255.) as u8;
    let colour = [
        mix(0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s),
        mix(0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s),
        mix(0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s),
    ];
    pixel[..3].copy_from_slice(&colour);
}

/// A locked tile's picture: the thumbnail with `saturate(.3)` applied, as a BGRA `RenderImage`.
fn dimmed_tile_picture(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        saturate_pixel(pixel, TILE_SATURATION);
    }
    Some(apng_render_image(rgba, None))
}

/// Distance of the eye from the cube centre in half-edges; the perspective divides by it.
const CUBE_EYE_Z: f32 = 4.2;

/// `rc` draws the cube with `CULL_FACE`: a face shows when it turns toward the eye, i.e. its rotated centre (one
/// half-edge out along its normal) has `z` above `1 / CUBE_EYE_Z`.
fn cube_face_visible(centre_z: f32) -> bool {
    centre_z > 1. / CUBE_EYE_Z
}

/// `rc` face texture: a 512px canvas filled black with the emoji drawn over it and 2px `Q.Kr` edges, so the edge is
/// 2/512 of a face (at least 1px here).
fn cube_edge_width(face_px: f32) -> f32 {
    (face_px * 2. / 512.).max(1.)
}

/// Side of the cube's face texture. `rc` draws its face canvas at 512px; a face is never drawn much above 200
/// device pixels here, so the texture is kept at half that.
const CUBE_FACE_PX: u32 = 256;
/// Each face is drawn as a 4x4 grid of affine-mapped cells, which follows the perspective `rc` gets from WebGL.
const CUBE_FACE_GRID: usize = 4;

/// The cube's corners, with x to the right, y down and z toward the eye.
const CUBE_VERTS: [[f32; 3]; 8] = [
    [-1.0, -1.0, -1.0],
    [1.0, -1.0, -1.0],
    [1.0, 1.0, -1.0],
    [-1.0, 1.0, -1.0],
    [-1.0, -1.0, 1.0],
    [1.0, -1.0, 1.0],
    [1.0, 1.0, 1.0],
    [-1.0, 1.0, 1.0],
];
/// The cube's faces as corners of [`CUBE_VERTS`], each starting at the face texture's top left and turning clockwise
/// as seen from outside the cube.
const CUBE_FACES: [[usize; 4]; 6] = [
    [4, 5, 6, 7], // front
    [1, 0, 3, 2], // back
    [0, 4, 7, 3], // left
    [5, 1, 2, 6], // right
    [7, 6, 2, 3], // bottom
    [0, 1, 5, 4], // top
];

/// What a painted cube frame shows: the two angles, the frame's device size and the face texture. Holding the
/// texture keeps a newer one from being taken for it.
type CubeFrameKey = (u64, u64, u32, u32, Arc<tiny_skia::Pixmap>);

thread_local! {
    /// The cube frame painted last, painted again while nothing it shows changes. It is dropped from the atlas once
    /// another frame replaces it, or when the cube leaves the screen.
    static CUBE_FRAME: std::cell::RefCell<Option<(CubeFrameKey, Arc<RenderImage>)>> =
        const { std::cell::RefCell::new(None) };
}

/// The `rc` face texture: a canvas filled black with the emoji drawn over all of it
/// (`drawImage(d.current, 0, 0, s.width, s.height)`), from the emoji's SVG or raster bytes. Every pixel is opaque.
fn cube_face_texture(bytes: &[u8]) -> Option<Arc<tiny_skia::Pixmap>> {
    let side = CUBE_FACE_PX;
    let data = if bytes.trim_ascii_start().starts_with(b"<") {
        use resvg::{tiny_skia as skia, usvg};
        let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
        let mut canvas = skia::Pixmap::new(side, side)?;
        canvas.fill(skia::Color::BLACK);
        let size = tree.size();
        let scale = skia::Transform::from_scale(side as f32 / size.width(), side as f32 / size.height());
        resvg::render(&tree, scale, &mut canvas.as_mut());
        canvas.take()
    } else {
        let emoji = image::load_from_memory(bytes).ok()?.into_rgba8();
        let emoji = image::imageops::resize(&emoji, side, side, image::imageops::FilterType::Triangle);
        let mut data = emoji.into_raw();
        // Over black: each colour keeps its alpha's share, and the pixel turns opaque.
        for pixel in data.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
            pixel[3] = 255;
        }
        data
    };
    let face = tiny_skia::Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(side, side)?)?;
    Some(Arc::new(face))
}

/// Fills a triangle of `target` with `texture` under the affine map that takes the texture points `uv` to the
/// pixmap points `xy`.
fn fill_textured_triangle(
    target: &mut tiny_skia::Pixmap,
    texture: &tiny_skia::Pixmap,
    xy: [(f32, f32); 3],
    uv: [(f32, f32); 3],
) {
    let [(u0, v0), (u1, v1), (u2, v2)] = uv;
    let [(x0, y0), (x1, y1), (x2, y2)] = xy;
    let (du1, dv1, du2, dv2) = (u1 - u0, v1 - v0, u2 - u0, v2 - v0);
    let det = du1 * dv2 - du2 * dv1;
    if det.abs() < 1e-6 {
        return;
    }
    let (dx1, dy1, dx2, dy2) = (x1 - x0, y1 - y0, x2 - x0, y2 - y0);
    let a = (dx1 * dv2 - dx2 * dv1) / det;
    let c = (dx2 * du1 - dx1 * du2) / det;
    let b = (dy1 * dv2 - dy2 * dv1) / det;
    let d = (dy2 * du1 - dy1 * du2) / det;
    let map = tiny_skia::Transform::from_row(a, b, c, d, x0 - a * u0 - c * v0, y0 - b * u0 - d * v0);
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(x0, y0);
    path.line_to(x1, y1);
    path.line_to(x2, y2);
    path.close();
    let Some(path) = path.finish() else {
        return;
    };
    let shader = tiny_skia::Pattern::new(
        texture.as_ref(),
        tiny_skia::SpreadMode::Pad,
        tiny_skia::FilterQuality::Bilinear,
        1.,
        map,
    );
    // Without anti-aliasing the cells meet without seams; the primary edges cover the face's outline.
    let paint = tiny_skia::Paint {
        shader,
        anti_alias: false,
        ..tiny_skia::Paint::default()
    };
    target.fill_path(&path, &paint, tiny_skia::FillRule::Winding, tiny_skia::Transform::identity(), None);
}

/// Draws `texture` over a face: `at(s, t)` is the pixmap point of the face at the texture fractions (s, t), with
/// (0, 0) the texture's top left. The face is cut into a grid whose cells are each mapped affinely.
fn fill_textured_face(target: &mut tiny_skia::Pixmap, texture: &tiny_skia::Pixmap, at: impl Fn(f32, f32) -> (f32, f32)) {
    let (w, h) = (texture.width() as f32, texture.height() as f32);
    let steps = CUBE_FACE_GRID as f32;
    for row in 0..CUBE_FACE_GRID {
        for col in 0..CUBE_FACE_GRID {
            let (s0, t0) = (col as f32 / steps, row as f32 / steps);
            let (s1, t1) = ((col + 1) as f32 / steps, (row + 1) as f32 / steps);
            let corners = [(s0, t0), (s1, t0), (s1, t1), (s0, t1)];
            let xy = corners.map(|(s, t)| at(s, t));
            let uv = corners.map(|(s, t)| (s * w, t * h));
            fill_textured_triangle(target, texture, [xy[0], xy[1], xy[2]], [uv[0], uv[1], uv[2]]);
            fill_textured_triangle(target, texture, [xy[0], xy[2], xy[3]], [uv[0], uv[2], uv[3]]);
        }
    }
}

/// Renders the interactive 3D-projected rotating Emoji Cube (`323692.js` `rc`): every face that turns toward the eye
/// shows the face texture (the emoji over black) with primary edges. Until the texture is made the faces are black
/// and the emoji is drawn once over the cube centre.
fn emoji_cube_canvas(
    now_ms: f64,
    yaw_offset: f64,
    pitch_offset: f64,
    emoji_label: String,
    emoji_img: Option<ImageSource>,
    face_texture: Option<Arc<tiny_skia::Pixmap>>,
    reduced: bool,
) -> AnyElement {
    let textured = face_texture.is_some();
    let t_sec = if reduced { 0.0 } else { now_ms / 1000.0 };
    let rx = (t_sec * CUBE_ROT_X_DEG_PER_SEC).to_radians() + pitch_offset + 0.45;
    let ry = (t_sec * CUBE_ROT_Y_DEG_PER_SEC).to_radians() + yaw_offset + 0.65;
    let cube_canvas = canvas(
        |_, _, _| (),
        move |bounds, _, window, app| {
            let cx = f32::from(bounds.center().x);
            let cy = f32::from(bounds.center().y);
            let half = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.27;
            let (sx, cx_r) = (rx.sin() as f32, rx.cos() as f32);
            let (sy, cy_r) = (ry.sin() as f32, ry.cos() as f32);
            let project = |[x0, y0, z0]: [f32; 3]| {
                // Rotate around Y then X
                let x1 = x0 * cy_r + z0 * sy;
                let z1 = -x0 * sy + z0 * cy_r;
                let y2 = y0 * cx_r - z1 * sx;
                let z2 = y0 * sx + z1 * cx_r;
                let persp = CUBE_EYE_Z / (CUBE_EYE_Z - z2);
                (cx + x1 * half * persp, cy + y2 * half * persp, z2)
            };

            let (verts, faces) = (CUBE_VERTS, CUBE_FACES);
            let proj: [(f32, f32, f32); 8] = verts.map(project);
            let mut order: Vec<(usize, f32)> = faces
                .iter()
                .enumerate()
                .map(|(idx, f)| {
                    let avg_z = (proj[f[0]].2 + proj[f[1]].2 + proj[f[2]].2 + proj[f[3]].2) * 0.25;
                    (idx, avg_z)
                })
                .collect();
            order.sort_by(|a, b| a.1.total_cmp(&b.1));

            let visible: Vec<usize> = order
                .iter()
                .filter(|(_, avg_z)| cube_face_visible(*avg_z))
                .map(|(idx, _)| *idx)
                .collect();
            // The textured faces, drawn into a frame of the canvas at device pixels; each face's (s, t) point is the
            // bilinear blend of its corners in space, projected as the corners are. No face shows the emoji mirrored
            // (see `CUBE_FACES`).
            if let Some(texture) = face_texture.as_ref() {
                let scale = window.scale_factor();
                let (w, h) = (
                    ((f32::from(bounds.size.width) * scale).ceil() as u32).max(1),
                    ((f32::from(bounds.size.height) * scale).ceil() as u32).max(1),
                );
                let key: CubeFrameKey = (rx.to_bits(), ry.to_bits(), w, h, texture.clone());
                let same = CUBE_FRAME.with_borrow(|last| {
                    last.as_ref()
                        .filter(|((x, y, lw, lh, shown), _)| {
                            (*x, *y, *lw, *lh) == (key.0, key.1, w, h) && Arc::ptr_eq(shown, texture)
                        })
                        .map(|(_, picture)| picture.clone())
                });
                if let Some(picture) = same {
                    let _ = window.paint_image(bounds, bounds, gpui::Corners::default(), picture, 0, false);
                } else if let Some(mut frame) = tiny_skia::Pixmap::new(w, h) {
                    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    for &idx in &visible {
                        let corners = faces[idx].map(|v| verts[v]);
                        fill_textured_face(&mut frame, texture, |s, t| {
                            let weights = [(1. - s) * (1. - t), s * (1. - t), s * t, (1. - s) * t];
                            let point: [f32; 3] = std::array::from_fn(|axis| {
                                (0..4).map(|k| weights[k] * corners[k][axis]).sum()
                            });
                            let (x, y, _) = project(point);
                            ((x - ox) * scale, (y - oy) * scale)
                        });
                    }
                    if let Some(rgba) = image::RgbaImage::from_raw(w, h, frame.take()) {
                        let picture = apng_render_image(rgba, None);
                        let _ = window.paint_image(bounds, bounds, gpui::Corners::default(), picture.clone(), 0, false);
                        if let Some((_, previous)) = CUBE_FRAME.with(|last| last.replace(Some((key, picture)))) {
                            app.drop_image(previous, Some(&mut *window));
                        }
                    }
                }
            }

            let edge = cube_edge_width(half * 2.);
            for idx in visible {
                let f = faces[idx];
                let pts = [
                    point(px(proj[f[0]].0), px(proj[f[0]].1)),
                    point(px(proj[f[1]].0), px(proj[f[1]].1)),
                    point(px(proj[f[2]].0), px(proj[f[2]].1)),
                    point(px(proj[f[3]].0), px(proj[f[3]].1)),
                ];
                if !textured {
                    let mut fp = PathBuilder::fill();
                    fp.move_to(pts[0]);
                    fp.line_to(pts[1]);
                    fp.line_to(pts[2]);
                    fp.line_to(pts[3]);
                    fp.close();
                    if let Ok(path) = fp.build() {
                        window.paint_path(path, rgba(0x000000ff));
                    }
                }

                let mut sp = PathBuilder::stroke(px(edge));
                sp.move_to(pts[0]);
                sp.line_to(pts[1]);
                sp.line_to(pts[2]);
                sp.line_to(pts[3]);
                sp.close();
                if let Ok(path) = sp.build() {
                    window.paint_path(path, rgba(CYAN_PRIMARY));
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();

    div()
        .relative()
        .size(px(260.))
        .flex()
        .items_center()
        .justify_center()
        .child(cube_canvas)
        .when(!textured, |d| {
            d.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(72.))
                .when_some(emoji_img, |d, im| {
                    d.child(img(im).flex_none().size(px(64.)).object_fit(ObjectFit::Contain))
                })
                .when(!emoji_label.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_size(px(46.))
                            .line_height(px(52.))
                            .text_color(rgba(0xffffffff))
                            .child(emoji_label),
                    )
                }),
            )
        })
        .into_any_element()
}

type CardCta = Box<dyn Fn(&mut Root, &mut Context<Root>) + 'static>;

struct CardSurfaceSpec<'a> {
    traits: Option<&'a CheckpointTraits>,
    stats: Option<&'a ParsedCardStats>,
    palette: data::CardPalette,
    large: bool,
    cta_click: Option<CardCta>,
    id_prefix: String,
}

impl Root {
    /// Server-driven main Checkpoint 2026 gate (`2026-09-build-a-bear` == variant 1).
    pub(crate) fn checkpoint_main_enabled(&self) -> bool {
        self.stores.experiments.variant(EXP_MAIN) == Some(1)
    }

    /// Server-driven Guild Rail entrypoint gate (`2026-11-checkpoint-intro` == variant 1 AND bit 875 undismissed).
    pub(crate) fn checkpoint_rail_visible(&self) -> bool {
        should_show_rail(
            self.stores.experiments.variant(EXP_INTRO) == Some(1),
            self.stores.content_dismissed(DISMISS_INTRO),
        )
    }

    /// Server-driven Checkpoint 2026 chat share cards gate (`2026-09-build-a-bear-cards` == variant 1).
    pub(crate) fn checkpoint_cards_enabled(&self) -> bool {
        self.stores.experiments.variant(EXP_CARDS) == Some(1)
    }

    /// Server-driven avatar relaunch coachmark gate (`913417.js` `ec`).
    pub(crate) fn checkpoint_relaunch_visible(&self) -> bool {
        should_show_relaunch(
            self.stores.experiments.variant(EXP_INTRO) == Some(1),
            self.stores.content_dismissed(DISMISS_INTRO),
            self.stores.content_dismissed(DISMISS_RELAUNCH),
            self.checkpoint_relaunch_coachmark,
            self.checkpoint_2026.is_some(),
        )
    }

    /// Prefetches the official coachmark illustration when the guild rail entrypoint is active.
    pub(crate) fn prefetch_checkpoint_coachmark(&mut self, cx: &mut Context<Self>) {
        if self.checkpoint_rail_visible() && self.images.get(COACHMARK_GRAPHIC_KEY).is_none() {
            self.want_image(
                COACHMARK_GRAPHIC_KEY.to_owned(),
                COACHMARK_GRAPHIC_URL.to_owned(),
                cx,
            );
        }
    }

    /// Returns the APNG keys currently painted on the active Checkpoint slide.
    fn active_checkpoint_apng_keys(&self) -> Vec<String> {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return Vec::new();
        };
        let pal = cp.palette_for_slide();
        let mut keys = vec![apng_key(&format!("clyde-{}", pal.id))];
        match cp.slide {
            CheckpointSlide::Introduction => keys.push(apng_key("globe")),
            CheckpointSlide::VoiceStats => keys.push(apng_key("voice-bg")),
            CheckpointSlide::MessagesStats => keys.push(apng_key("messages")),
            CheckpointSlide::GameTimeStats => keys.push(apng_key("gametime")),
            _ => {}
        }
        if bg_video_visible(cp.slide) {
            keys.push(bg_video_current_key(cp));
            keys.extend(cp.bg_video_outgoing.clone());
        }
        keys
    }

    /// Restarts the backdrop stream (debounced) when the viewport its frames are made for changes, and at once when
    /// reduced motion turns on or off. The stream it replaces stays on screen until the new one shows its first frame.
    pub(super) fn note_checkpoint_viewport(&mut self, cx: &mut Context<Self>) {
        self.hand_off_checkpoint_backdrop(cx);
        self.note_checkpoint_reduced_motion(cx);
        let now_vp = bg_video_viewport(self.viewport, self.ui_scale.get());
        if now_vp == (0, 0) {
            return;
        }
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        if cp.bg_video_viewport == now_vp {
            cp.bg_video_pending_viewport = None;
            return;
        }
        if cp.bg_video_viewport == (0, 0) {
            cp.bg_video_viewport = now_vp;
            cp.bg_video_pending_viewport = None;
            if bg_video_visible(cp.slide) {
                self.evict_unused_checkpoint_apng(cx);
                self.request_checkpoint_assets(cx);
            }
            return;
        }
        if cp.bg_video_pending_viewport == Some(now_vp) {
            return;
        }
        cp.bg_video_pending_viewport = Some(now_vp);
        cp.bg_video_resize_gen = cp.bg_video_resize_gen.wrapping_add(1);
        let generation = cp.bg_video_resize_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(BG_VIDEO_RESIZE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |root, cx| {
                let apply = root.checkpoint_2026.as_ref().is_some_and(|cp| {
                    cp.bg_video_resize_gen == generation
                        && cp.bg_video_pending_viewport == Some(now_vp)
                });
                if !apply {
                    return;
                }
                let shown = root.shown_checkpoint_backdrop();
                if let Some(cp) = root.checkpoint_2026.as_mut() {
                    cp.bg_video_viewport = now_vp;
                    cp.bg_video_pending_viewport = None;
                    if shown.is_some() {
                        cp.bg_video_outgoing = shown;
                    }
                }
                root.evict_unused_checkpoint_apng(cx);
                root.request_checkpoint_assets(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Switches the backdrop between the reduced-motion still and the playing loop when reduced motion changes.
    fn note_checkpoint_reduced_motion(&mut self, cx: &mut Context<Self>) {
        let still = motion::reduced();
        if self.checkpoint_2026.as_ref().is_none_or(|cp| cp.bg_video_still == still) {
            return;
        }
        let shown = self.shown_checkpoint_backdrop();
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        cp.bg_video_still = still;
        if shown.is_some() {
            cp.bg_video_outgoing = shown;
        }
        if bg_video_visible(cp.slide) {
            self.evict_unused_checkpoint_apng(cx);
            self.request_checkpoint_assets(cx);
        }
        cx.notify();
    }

    /// The current backdrop stream's key once it has shown a frame.
    fn shown_checkpoint_backdrop(&self) -> Option<String> {
        let key = bg_video_current_key(self.checkpoint_2026.as_ref()?);
        self.checkpoint_apng
            .get(&key)
            .is_some_and(|anim| anim.started_ms.get().is_some())
            .then_some(key)
    }

    /// Drops the backdrop stream a resize replaced once its successor has shown a frame (or it is gone). The layer
    /// was already faded in, so the successor does not fade again.
    fn hand_off_checkpoint_backdrop(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        let Some(outgoing) = cp.bg_video_outgoing.clone() else {
            return;
        };
        let current = bg_video_current_key(cp);
        let successor_shown = self
            .checkpoint_apng
            .get(&current)
            .is_some_and(|anim| anim.started_ms.get().is_some());
        let outgoing_live = self.checkpoint_apng.contains_key(&outgoing);
        if outgoing_live && !successor_shown {
            return;
        }
        if let Some(cp) = self.checkpoint_2026.as_mut() {
            cp.bg_video_outgoing = None;
            if outgoing_live {
                cp.bg_video_shown_ms = f64::NEG_INFINITY;
            }
        }
        if outgoing_live {
            self.evict_unused_checkpoint_apng(cx);
        }
    }

    /// Releases all decoded Checkpoint APNG frames, drops their GPU textures, and clears their
    /// `requested` entries so reopening Checkpoint can fetch them again.
    pub(crate) fn release_checkpoint_apng(&mut self, cx: &mut Context<Self>) {
        let cube = self.release_checkpoint_cube();
        let dimmed = self
            .checkpoint_dimmed_thumbs
            .drain()
            .filter_map(|(_, picture)| picture)
            .chain(cube);
        let images: Vec<_> = self
            .checkpoint_apng
            .drain()
            .flat_map(|(_, anim)| anim.into_images())
            .chain(dimmed)
            .collect();
        self.requested.retain(|k| !k.starts_with(APNG_PREFIX));
        drop_checkpoint_images(images, cx);
    }

    /// Lets the emoji cube's face texture and last frame go, returning the frame for the atlas to drop.
    fn release_checkpoint_cube(&mut self) -> Option<Arc<RenderImage>> {
        self.checkpoint_cube_face = None;
        CUBE_FRAME.with(std::cell::RefCell::take).map(|(_, picture)| picture)
    }

    /// Evicts decoded Checkpoint APNG animations that are not painted on the current slide.
    fn evict_unused_checkpoint_apng(&mut self, cx: &mut Context<Self>) {
        if self.checkpoint_2026.as_ref().is_some_and(|cp| cp.slide != CheckpointSlide::EmojiStats)
            && let Some(frame) = self.release_checkpoint_cube()
        {
            drop_checkpoint_images(vec![frame], cx);
        }
        let keep = self.active_checkpoint_apng_keys();
        let removed_keys: Vec<String> = self
            .checkpoint_apng
            .keys()
            .filter(|k| !keep.iter().any(|wanted| wanted == *k))
            .cloned()
            .collect();
        let mut retired = Vec::new();
        for k in removed_keys {
            if let Some(anim) = self.checkpoint_apng.remove(&k) {
                // A clip this system cannot decode is not downloaded again on the next visit.
                if anim.stream_failed() {
                    mark_apng_static_only(&k);
                }
                retired.extend(anim.into_images());
            }
            self.requested.remove(&k);
        }
        drop_checkpoint_images(retired, cx);
    }

    /// Makes the emoji cube's face texture for the emoji under `key` off the UI thread.
    fn prepare_cube_face(&mut self, key: String, cx: &mut Context<Self>) {
        if self.checkpoint_2026.is_none() || self.checkpoint_cube_face.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let Some(emoji) = self.images.get(&key).cloned() else {
            return;
        };
        self.checkpoint_cube_face = Some((key.clone(), None));
        cx.spawn(async move |this, cx| {
            let face = cx
                .background_executor()
                .spawn(async move { cube_face_texture(emoji.bytes()) })
                .await;
            let _ = this.update(cx, |root, cx| {
                if let Some((k, slot @ None)) = root.checkpoint_cube_face.as_mut()
                    && *k == key
                    && face.is_some()
                {
                    *slot = face;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Makes the `saturate(.3)` copy of a locked tile's thumbnail off the UI thread.
    fn dim_checkpoint_thumb(&mut self, key: String, cx: &mut Context<Self>) {
        if self.checkpoint_2026.is_none() || self.checkpoint_dimmed_thumbs.contains_key(&key) {
            return;
        }
        let Some(thumb) = self.images.get(&key).cloned() else {
            return;
        };
        self.checkpoint_dimmed_thumbs.insert(key.clone(), None);
        cx.spawn(async move |this, cx| {
            let dimmed = cx
                .background_executor()
                .spawn(async move { dimmed_tile_picture(thumb.bytes()) })
                .await;
            let _ = this.update(cx, |root, cx| {
                let open = root.checkpoint_2026.is_some();
                match (root.checkpoint_dimmed_thumbs.get_mut(&key), dimmed) {
                    (Some(slot @ None), Some(picture)) if open => {
                        *slot = Some(picture);
                        cx.notify();
                    }
                    (_, picture) => drop_checkpoint_images(picture.into_iter().collect(), cx),
                }
            });
        })
        .detach();
    }

    /// Receives raw bytes for a Checkpoint 2026 APNG asset and decodes it off the UI thread.
    pub(crate) fn checkpoint_apng_fetched(
        &mut self,
        key: &str,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        // Nothing to decode when the overlay is closed, the slide that wanted it was left, or the loop is already
        // playing (a second download after a quick close and reopen).
        let active = self.active_checkpoint_apng_keys().iter().any(|k| k == key);
        if self.checkpoint_2026.is_none()
            || !active
            || self.checkpoint_apng.contains_key(key)
            || bytes.len() > APNG_MAX_DOWNLOAD_BYTES
        {
            if !self.checkpoint_apng.contains_key(key) {
                self.requested.remove(key);
            }
            return;
        }
        let key_owned = key.to_owned();
        let target = apng_target_size(key);
        let backdrop = bg_video_spec_from_key(key);
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    match backdrop {
                        Some((start, vp, still)) => {
                            decode_bg_video(&bytes, (vp.0 as f32, vp.1 as f32), start, still)
                        }
                        None => decode_apng_frames(&bytes, target),
                    }
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                let needed = root.checkpoint_2026.is_some()
                    && root
                        .active_checkpoint_apng_keys()
                        .iter()
                        .any(|k| k == &key_owned)
                    && !root.checkpoint_apng.contains_key(&key_owned);
                if !needed {
                    if !root.checkpoint_apng.contains_key(&key_owned) {
                        root.requested.remove(&key_owned);
                    }
                    if let Some(anim) = decoded {
                        drop_checkpoint_images(anim.into_images(), cx);
                    }
                    return;
                }
                match decoded {
                    Some(anim) => {
                        root.checkpoint_apng.insert(key_owned, anim);
                        cx.notify();
                    }
                    None => mark_apng_static_only(&key_owned),
                }
            });
        })
        .detach();
    }

    /// One-shot timer that finalizes the 150ms close transition started at `close_at`. The motion clock only
    /// moves when a frame is drawn, so the timer matches the close it was scheduled for instead of reading it.
    fn schedule_checkpoint_close_finalize(&self, close_at: f64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(OVERLAY_TRANSITION_MS as u64 + 16))
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.checkpoint_2026.as_ref().and_then(|cp| cp.closing_at_ms) == Some(close_at) {
                    root.finalize_close_checkpoint_2026(cx);
                }
            });
        })
        .detach();
    }

    /// One-shot timer to finish the 750ms save beam-out animation after `POST /checkpoint/complete` succeeds.
    fn schedule_checkpoint_beam_finish(&self, beam_at: f64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(BEAM_OUT_MS as u64 + 16))
                .await;
            let _ = this.update(cx, |root, cx| {
                let should_finish = root
                    .checkpoint_2026
                    .as_ref()
                    .is_some_and(|cp| {
                        cp.beam_out_started_ms == Some(beam_at)
                            && cp.slide == CheckpointSlide::FinalizeCharacter
                            && cp.saved_character
                    });
                if should_finish {
                    if let Some(cp) = root.checkpoint_2026.as_mut() {
                        cp.beam_out_started_ms = None;
                    }
                    root.complete_checkpoint_save_transition(cx);
                }
            });
        })
        .detach();
    }

    fn want_apng_or_static(
        &mut self,
        name: &str,
        apng_url: &str,
        static_url: &str,
        cx: &mut Context<Self>,
    ) {
        let sk = static_key(name);
        if self.images.get(&sk).is_none() {
            self.want_image(sk, static_url.to_owned(), cx);
        }
        if !motion::reduced() {
            let ak = apng_key(name);
            if !self.checkpoint_apng.contains_key(&ak) && !apng_is_static_only(&ak) {
                self.want_image(ak, apng_url.to_owned(), cx);
            }
        }
    }

    /// Requests all official CDN images, APNGs, Lab backdrops, character layers, and stat icons.
    pub(super) fn request_checkpoint_assets(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        let pal = cp.palette_for_slide();
        let logo_name = format!("clyde-{}", pal.id);
        let logo_apng = pal.clyde_logo_apng_url;
        let logo_static = pal.clyde_logo_static_url;

        let mut wanted: Vec<(String, String)> = character_layers(&cp.traits)
            .into_iter()
            .map(|(k, u)| (k, format!("{u}?width=512&height=512&format=webp")))
            .collect();

        wanted.push((CARD_TEXTURE_KEY.to_owned(), CARD_TEXTURE_URL.to_owned()));
        wanted.push((
            format!("cp-recap-bg:{}", pal.id),
            pal.recap_card_bg_url.to_owned(),
        ));

        // Lab night desktop backdrop textures (`323692.js` `e_`), also behind the Introduction text.
        if cp.slide.is_lab() || cp.slide == CheckpointSlide::Introduction {
            for (k, u) in [
                ("cp-lab:sky", LAB_TEX_SKY_URL),
                ("cp-lab:bg", LAB_TEX_BG_URL),
                ("cp-lab:mg-light", LAB_TEX_MG_LIGHT_URL),
                ("cp-lab:mg-bottom", LAB_TEX_MG_BOTTOM_URL),
                ("cp-lab:mg-top", LAB_TEX_MG_TOP_URL),
                ("cp-lab:shadow", LAB_TEX_BASE_SHADOW_URL),
            ] {
                wanted.push((k.to_owned(), u.to_owned()));
            }
        }

        let active_tab = cp
            .slide
            .trait_tab()
            .or_else(|| (cp.slide == CheckpointSlide::FinalizeCharacter).then_some(cp.active_finalize_tab));
        if let Some(tab) = active_tab {
            let kind = tab.kind_key();
            for opt in options_for_tab(tab, cp.traits.outfit) {
                if !opt.thumb_url.is_empty() {
                    wanted.push((
                        thumb_key(kind, opt.id),
                        format!("{}?width=160&height=160&format=webp", opt.thumb_url),
                    ));
                }
            }
        }

        let guilds_to_load: Vec<&CheckpointGuild> = if cp.stats.has_guilds() {
            cp.stats.guilds.iter().collect()
        } else {
            cp.stats.global.guilds.iter().collect()
        };
        for g in guilds_to_load {
            if g.id.is_empty() {
                continue;
            }
            let icon_hash = g.icon.as_deref().filter(|s| !s.is_empty()).or_else(|| {
                let gid = g.id.parse::<dc_state::Id>().ok()?;
                self.stores
                    .guilds
                    .iter()
                    .find(|guild| guild.id == gid)
                    .and_then(|guild| guild.icon.as_deref())
            });
            if let Some(icon_hash) = icon_hash {
                wanted.push((
                    format!("cp-guild:{}", g.id),
                    format!("https://cdn.discordapp.com/icons/{}/{icon_hash}.webp?size=256", g.id),
                ));
            }
        }

        let emojis_to_load: Vec<&CheckpointEmoji> = if cp.stats.has_emojis() {
            cp.stats.emojis.iter().collect()
        } else {
            cp.stats.global.emojis.iter().collect()
        };
        for e in emojis_to_load {
            if let Some(url) = checkpoint_emoji_url(e) {
                wanted.push((checkpoint_emoji_key(e), url));
            } else if let Some(pair) = unicode_emoji_asset(&e.name) {
                wanted.push(pair);
            }
        }

        let games_to_load: Vec<&CheckpointGame> = if cp.stats.has_games() {
            cp.stats.games.iter().collect()
        } else {
            [
                cp.stats.global.games_popular.as_ref(),
                cp.stats.global.games_new.as_ref(),
                cp.stats.global.games_indie.as_ref(),
                cp.stats.global.games_watched.as_ref(),
            ]
            .into_iter()
            .flatten()
            .collect()
        };
        for g in games_to_load {
            if let Some(url) = checkpoint_game_cover_url(g) {
                wanted.push((format!("cp-game:{}", g.id), url));
            }
        }

        let slide = cp.slide;
        if bg_video_visible(slide) {
            let key = bg_video_current_key(cp);
            if !self.checkpoint_apng.contains_key(&key) && !apng_is_static_only(&key) {
                self.want_image(key, BG_VIDEO_URL.to_owned(), cx);
            }
        }
        self.want_apng_or_static(&logo_name, logo_apng, logo_static, cx);
        match slide {
            CheckpointSlide::Introduction => {
                self.want_apng_or_static("globe", GLOBE_APNG_URL, GLOBE_STATIC_URL, cx);
            }
            CheckpointSlide::VoiceStats => {
                self.want_apng_or_static("voice-bg", VOICE_BG_APNG_URL, VOICE_BG_STATIC_URL, cx);
            }
            CheckpointSlide::MessagesStats => {
                self.want_apng_or_static("messages", MESSAGES_APNG_URL, MESSAGES_STATIC_URL, cx);
            }
            CheckpointSlide::GameTimeStats => {
                self.want_apng_or_static("gametime", GAME_TIME_APNG_URL, GAME_TIME_STATIC_URL, cx);
            }
            _ => {}
        }

        for (key, url) in wanted {
            if self.images.get(&key).is_none() {
                self.want_image(key, url, cx);
            }
        }
    }

    /// The one music loop for the whole session, at the stored volume and muted with the mute button. It starts
    /// only once something would be heard and while the window is shown; a loop already playing follows the gain.
    fn sync_checkpoint_bgm(&mut self) {
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        let gain = cp.effective_gain();
        // Official sets `muted` and `volume` on every stinger element too, so a playing one follows.
        for handle in &cp.stingers {
            handle.set_live_gain(gain);
        }
        match cp.bgm_handle.as_ref() {
            Some(handle) => handle.set_live_gain(gain),
            None if cp.closing_at_ms.is_some()
                || gain <= 0.0
                || !super::memory_release::window_shown() => {}
            None => {
                cp.bgm_handle = Some(crate::sounds::play_external_loop(
                    &checkpoint_sound_name(AUDIO_MUSIC_LOOP),
                    AUDIO_MUSIC_LOOP,
                    gain,
                ));
            }
        }
    }

    /// The main window was hidden (minimised or to the tray) or shown again. Hidden, the music and every stinger
    /// stop and their decoded audio is let go; shown, the music starts again.
    pub(crate) fn checkpoint_window_shown(&mut self, shown: bool) {
        if shown {
            self.sync_checkpoint_bgm();
            return;
        }
        if let Some(cp) = self.checkpoint_2026.as_mut() {
            cp.stop_audio();
            crate::sounds::evict_external_cache_prefix("cp26-");
        }
    }

    /// Plays one sound at the stored volume; nothing while muted or at volume 0 (official `ee`), nor while the
    /// window is hidden.
    fn play_checkpoint_sfx(&self, url: &str) -> Option<dc_voice::sound::Handle> {
        let gain = self.checkpoint_2026.as_ref()?.effective_gain();
        if gain <= 0.0 || !super::memory_release::window_shown() {
            return None;
        }
        let handle = crate::sounds::play_external_cached(&checkpoint_sound_name(url), url, 1.0);
        handle.set_live_gain(gain);
        Some(handle)
    }

    /// Stops the previous route's stingers and plays the ones for `prev -> next`, delayed ones on a timer
    /// that is dropped by the next route change or by closing.
    fn play_route_stingers(
        &mut self,
        prev: CheckpointSlide,
        next: CheckpointSlide,
        cx: &mut Context<Self>,
    ) {
        let Some(list) = route_stingers(prev, next) else {
            return;
        };
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        cp.stop_stingers();
        let generation = cp.stinger_generation;
        for (url, delay) in list {
            if delay == 0 {
                if let Some(handle) = self.play_checkpoint_sfx(url)
                    && let Some(cp) = self.checkpoint_2026.as_mut()
                {
                    cp.stingers.push(handle);
                }
                continue;
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let _ = this.update(cx, |root, _| {
                    if root.checkpoint_2026.as_ref().map(|cp| cp.stinger_generation)
                        == Some(generation)
                        && let Some(handle) = root.play_checkpoint_sfx(url)
                        && let Some(cp) = root.checkpoint_2026.as_mut()
                    {
                        cp.stingers.push(handle);
                    }
                });
            })
            .detach();
        }
    }

    /// Official `323692.js` (`n2`) launch flow: awaits `GET /checkpoint` before opening the overlay;
    /// shows spinner on entrypoint while fetching, critical toast on error.
    pub(crate) fn open_checkpoint_2026(
        &mut self,
        close_status_popout: bool,
        close_profile_popout: bool,
        dismiss_relaunch_on_success: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_checkpoint_2026_with_card(
            close_status_popout,
            close_profile_popout,
            dismiss_relaunch_on_success,
            None,
            cx,
        );
    }

    pub(crate) fn open_checkpoint_2026_from_card(
        &mut self,
        card_id: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.open_checkpoint_2026_with_card(false, false, false, Some(card_id), cx);
    }

    fn open_checkpoint_2026_with_card(
        &mut self,
        close_status_popout: bool,
        close_profile_popout: bool,
        dismiss_relaunch_on_success: bool,
        card: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        if self.checkpoint_fetching || self.checkpoint_2026.is_some() {
            return;
        }
        self.checkpoint_fetching = true;
        self.checkpoint_pending_open = Some(PendingOpen {
            close_status_popout,
            close_profile_popout,
            dismiss_relaunch_on_success,
            card,
        });
        let _ = self.requests.send(get_checkpoint_request());
        cx.notify();
    }

    /// Begins the 150ms close fade (`361158.js`, kept under reduced motion without scale),
    /// or closes immediately when the clock is frozen.
    pub(crate) fn close_checkpoint_2026(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        cp.stop_audio();
        if motion::is_frozen() {
            self.finalize_close_checkpoint_2026(cx);
        } else if cp.closing_at_ms.is_none() {
            let close_at = motion::now();
            cp.closing_at_ms = Some(close_at);
            self.schedule_checkpoint_close_finalize(close_at, cx);
            cx.notify();
        }
    }

    fn finalize_close_checkpoint_2026(&mut self, cx: &mut Context<Self>) {
        if let Some(cp) = self.checkpoint_2026.as_mut() {
            cp.stop_audio();
        }
        self.checkpoint_2026 = None;
        self.release_checkpoint_apng(cx);
        crate::sounds::evict_external_cache_prefix("cp26-");
        if self.stores.content_dismissed(DISMISS_INTRO)
            && !self.stores.content_dismissed(DISMISS_RELAUNCH)
        {
            self.checkpoint_relaunch_coachmark = true;
        }
        cx.notify();
    }

    fn open_checkpoint_with_body(&mut self, body: &Value, cx: &mut Context<Self>) {
        let pending = self.checkpoint_pending_open.take();
        self.checkpoint_fetching = false;
        if let Some(p) = &pending {
            if p.close_status_popout {
                self.status_popout = None;
            }
            if p.close_profile_popout {
                self.profile = None;
            }
            if p.dismiss_relaunch_on_success {
                self.dismiss_profile_content(DISMISS_RELAUNCH);
                self.checkpoint_relaunch_coachmark = false;
            }
        }
        // Opening Checkpoint from any entrypoint dismisses the guild rail intro (`338803.rX`).
        self.dismiss_profile_content(DISMISS_INTRO);
        crate::fonts::ensure_munro_loaded(cx);

        let has_nitro = self.stores.account.premium_type.unwrap_or(0) > 0;
        let prefs = CheckpointPrefs::load();
        let now_ms = motion::now();
        let mut state = CheckpointState::new(body, has_nitro, prefs, now_ms);
        state.bg_video_viewport = bg_video_viewport(self.viewport, self.ui_scale.get());
        state.bg_video_still = motion::reduced();
        self.checkpoint_2026 = Some(state);
        self.sync_checkpoint_bgm();
        self.request_checkpoint_assets(cx);
        cx.notify();
    }

    /// Handles REST replies for `/checkpoint`, `/checkpoint/complete`, `/checkpoint/reset`, share, and sidekick DM.
    pub(crate) fn handle_checkpoint_response(
        &mut self,
        key: &str,
        envelope: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let (ok, body) = unwrap_rest_response(envelope);
        if let Some(batch) = key
            .strip_prefix(KEY_SHARE)
            .and_then(|rest| rest.strip_prefix(':'))
            .and_then(|id| id.parse::<u64>().ok())
        {
            let failed = !ok || body.get("_error").is_some() || body.get("code").is_some();
            self.handle_checkpoint_share_reply(batch, failed, cx);
            return true;
        }
        match key {
            KEY_GET => {
                if !self.checkpoint_fetching || self.checkpoint_2026.is_some() {
                    return true;
                }
                let is_err = !ok
                    || body.get("_error").is_some()
                    || body.get("code").is_some()
                    || (!body.is_object()
                        || (body.get("stats").is_none()
                            && body.get("global_stats").is_none()
                            && body.get("character").is_none()
                            && body.get("availability").is_none()));
                if is_err {
                    self.checkpoint_fetching = false;
                    if let Some(p) = self.checkpoint_pending_open.take() {
                        if p.close_status_popout {
                            self.status_popout = None;
                        }
                        if p.close_profile_popout {
                            self.profile = None;
                        }
                    }
                    self.put_critical_toast(cp_str("fEptJP").to_owned(), cx);
                    cx.notify();
                    return true;
                }
                self.open_checkpoint_with_body(body, cx);
                true
            }
            KEY_COMPLETE => {
                if let Some(cp) = self.checkpoint_2026.as_mut() {
                    cp.saving = false;
                    if !ok || body.get("_error").is_some() || body.get("code").is_some() {
                        cp.beam_out_started_ms = None;
                        self.put_critical_toast(cp_str("fEptJP").to_owned(), cx);
                    } else {
                        cp.saved_character = true;
                        if cp.slide == CheckpointSlide::FinalizeCharacter {
                            if motion::reduced() || motion::is_frozen() {
                                self.complete_checkpoint_save_transition(cx);
                            } else {
                                let beam_at = motion::now();
                                cp.beam_out_started_ms = Some(beam_at);
                                self.play_checkpoint_sfx(AUDIO_SFX_BEAM_OUT);
                                self.schedule_checkpoint_beam_finish(beam_at, cx);
                            }
                        }
                    }
                    cx.notify();
                }
                true
            }
            KEY_RESET => {
                if let Some(cp) = self.checkpoint_2026.as_mut() {
                    cp.saved_character = false;
                    cp.traits = CheckpointTraits::default();
                    self.goto_checkpoint_slide(CheckpointSlide::Home, cx);
                }
                true
            }
            KEY_SIDEKICK_DM_CHANNEL => {
                // The text lives on Root, so a send clicked before Checkpoint closed still goes out
                // (`796104.js` `fr` holds it in its closure until `sendMessage`).
                let msg = self.checkpoint_sidekick_pending.take();
                if ok
                    && let Some(cid) = body["id"]
                        .as_str()
                        .and_then(|s| s.parse::<dc_state::Id>().ok())
                {
                    if let Some(msg) = msg {
                        let _ = self.requests.send(sidekick_message_request(cid, &msg));
                    } else if let Some(cp) = self.checkpoint_2026.as_mut() {
                        cp.sidekick_dm_sending = false;
                        cx.notify();
                    }
                } else {
                    if let Some(cp) = self.checkpoint_2026.as_mut() {
                        cp.sidekick_dm_sending = false;
                    }
                    self.put_critical_toast(cp_str("fEptJP").to_owned(), cx);
                    cx.notify();
                }
                true
            }
            KEY_SIDEKICK_DM_SEND => {
                if let Some(cp) = self.checkpoint_2026.as_mut() {
                    cp.sidekick_dm_sending = false;
                    if ok && body.get("_error").is_none() && body.get("code").is_none() {
                        cp.sidekick_dm_sent = true;
                        cp.sidekick_editing = false;
                        cp.sidekick_text.clear();
                    } else {
                        self.put_critical_toast(cp_str("fEptJP").to_owned(), cx);
                    }
                } else if !ok || body.get("_error").is_some() || body.get("code").is_some() {
                    self.put_critical_toast(cp_str("fEptJP").to_owned(), cx);
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn goto_checkpoint_slide(&mut self, next: CheckpointSlide, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        let was_lab = cp.slide.is_lab();
        let prev = cp.slide;
        cp.slide = next;
        cp.route_before = prev;
        cp.route_generation = cp.route_generation.wrapping_add(1);
        cp.slide_enter_ms = motion::now();
        if !bg_video_visible(prev) && bg_video_visible(next) {
            cp.bg_video_shown_ms = cp.slide_enter_ms;
        }
        cp.beam_out_started_ms = None;
        if was_lab != next.is_lab() {
            cp.content_enter_ms = motion::now();
        }
        cp.hovered_trait_id = None;
        cp.more_dropdown_open = false;
        cp.sidekick_editing = false;
        if let Some(stage) = next.stage() {
            cp.highest_stage_reached = cp.highest_stage_reached.max(stage as usize);
        }
        // Auto-select highest unlocked non-Nitro trait on entering a trait lab step if unset (`323692.js`).
        if let Some(tab) = next.trait_tab()
            && cp.traits.get(tab) == 0
            && let Some(best) = highest_unlocked_option(tab, &cp.stats, cp.has_nitro)
        {
            cp.traits.set(tab, best);
        }
        self.play_route_stingers(prev, next, cx);
        self.evict_unused_checkpoint_apng(cx);
        self.request_checkpoint_assets(cx);
        cx.notify();
        if next == CheckpointSlide::SidekickLeave {
            self.run_sidekick_leave(prev, cx);
        }
    }

    /// Official `rT` effect on `sidekick_leave`: reached from outside the squad screens (Back from Finalize) it
    /// returns to the sidekick at once, under reduced motion it moves on at once, otherwise after 1000 ms.
    fn run_sidekick_leave(&mut self, prev: CheckpointSlide, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        if squad_layer(prev).is_none() {
            if let Some(back) = cp.prev_slide() {
                self.goto_checkpoint_slide(back, cx);
            }
            return;
        }
        if motion::reduced() {
            self.leave_sidekick_leave(cx);
            return;
        }
        let generation = cp.route_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(SIDEKICK_LEAVE_MS))
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.checkpoint_2026.as_ref().is_some_and(|cp| {
                    cp.route_generation == generation
                        && cp.slide == CheckpointSlide::SidekickLeave
                        && cp.closing_at_ms.is_none()
                }) {
                    root.leave_sidekick_leave(cx);
                }
            });
        })
        .detach();
    }

    /// `onNextStep` from `sidekick_leave`: the next route, or the end of the flow when there is none.
    fn leave_sidekick_leave(&mut self, cx: &mut Context<Self>) {
        match self.checkpoint_2026.as_ref().and_then(CheckpointState::next_slide) {
            Some(next) => self.goto_checkpoint_slide(next, cx),
            None => self.close_checkpoint_2026(cx),
        }
    }

    fn checkpoint_advance(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        // Check Nitro-locked trait on active trait lab step before advancing (`503235.js` `Cz`).
        if let Some(tab) = cp.slide.trait_tab() {
            let current = cp.traits.get(tab);
            if let Some(opt) = options_for_tab(tab, cp.traits.outfit)
                .into_iter()
                .find(|o| o.id == current)
                && trait_status(tab, opt, &cp.stats, cp.has_nitro) == TraitStatus::NitroLocked
            {
                self.put_critical_toast(nitro_locked_toast_for(tab).to_owned(), cx);
                return;
            }
        }
        if cp.slide == CheckpointSlide::FinalizeCharacter {
            self.trigger_checkpoint_save(cx);
            return;
        }
        if let Some(next) = cp.next_slide() {
            self.goto_checkpoint_slide(next, cx);
        } else {
            self.close_checkpoint_2026(cx);
        }
    }

    /// Official `aJ` sound for the back button and ArrowLeft (`aG`); none while the button is disabled.
    fn checkpoint_back_sound(&self) -> Option<&'static str> {
        let cp = self.checkpoint_2026.as_ref()?;
        (!cp.nav_locked() && cp.prev_slide().is_some()).then_some(AUDIO_SFX_BACK)
    }

    /// Official `aJ` sound for the forward button and ArrowRight: Save on the finalize step (`a5`), the
    /// next sound (`aH`) for Start, Next and the summary share button. None while the button is disabled.
    fn checkpoint_advance_sound(&self) -> Option<&'static str> {
        let cp = self.checkpoint_2026.as_ref()?;
        if cp.slide == CheckpointSlide::FinalizeCharacter {
            return (!cp.nav_locked()).then_some(AUDIO_SFX_SAVE);
        }
        cp.next_slide().map(|_| AUDIO_SFX_FORWARD)
    }

    /// Slider change (`onChange`): the volume follows at once, saving waits for the release.
    fn set_checkpoint_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        if let Some(cp) = self.checkpoint_2026.as_mut() {
            cp.volume = volume;
            cp.muted = false;
            cp.volume_changed_ms = motion::now();
            self.sync_checkpoint_bgm();
            cx.notify();
        }
    }

    /// Slider release (`onChangeEnd`): stores the volume.
    fn end_checkpoint_volume_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(cp) = self.checkpoint_2026.as_mut()
            && cp.volume_dragging
        {
            cp.volume_dragging = false;
            cp.volume_changed_ms = motion::now();
            CheckpointPrefs {
                volume: cp.volume,
                muted: cp.muted,
            }
            .save();
            cx.notify();
        }
    }

    /// A press on the overlay outside the sidekick box ends typing there.
    fn leave_sidekick_box(&mut self, cx: &mut Context<Self>) {
        if let Some(cp) = self.checkpoint_2026.as_mut()
            && cp.sidekick_editing
        {
            cp.sidekick_editing = false;
            cx.notify();
        }
    }

    fn checkpoint_go_back(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        if cp.nav_locked() {
            return;
        }
        if let Some(prev) = cp.prev_slide() {
            self.goto_checkpoint_slide(prev, cx);
        }
    }

    fn trigger_checkpoint_save(&mut self, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return;
        };
        if cp.saving || cp.beam_out_started_ms.is_some() {
            return;
        }
        if let Some(bad_tab) = first_nitro_locked_tab(&cp.traits, &cp.stats, cp.has_nitro) {
            self.put_critical_toast(nitro_locked_toast_for(bad_tab).to_owned(), cx);
            return;
        }
        cp.saving = true;
        let traits = cp.traits.clone();
        let _ = self.requests.send(save_character_request(&traits));
        cx.notify();
    }

    fn complete_checkpoint_save_transition(&mut self, cx: &mut Context<Self>) {
        let next = self
            .checkpoint_2026
            .as_ref()
            .and_then(|cp| {
                let slides = cp.slides();
                slides
                    .into_iter()
                    .find(|&s| s == CheckpointSlide::Summary)
            });
        if let Some(summary) = next {
            self.goto_checkpoint_slide(summary, cx);
        }
    }

    fn checkpoint_jump_to_stage(&mut self, stage: CheckpointStage, cx: &mut Context<Self>) {
        let Some(cp) = self.checkpoint_2026.as_ref() else {
            return;
        };
        if (stage as usize) > cp.highest_stage_reached || cp.nav_locked() {
            return;
        }
        if let Some(target) = cp
            .slides()
            .into_iter()
            .find(|s| s.stage() == Some(stage))
        {
            self.goto_checkpoint_slide(target, cx);
        }
    }

    /// `ry` gift button: Send a Gift with the sidekick as the recipient. It only opens the gift flow, which sends
    /// nothing until a gift is bought there.
    fn open_sidekick_gift(&mut self, cx: &mut Context<Self>) {
        let sidekick = self
            .checkpoint_2026
            .as_ref()
            .and_then(|cp| cp.stats.sidekick.as_ref())
            .and_then(|sk| sk.user.as_user());
        if let Some(user) = sidekick {
            self.open_gift_for(user.id, cx);
        }
    }

    /// Official keyboard handler (`323692.js` `aX`): ArrowLeft/ArrowRight (500ms throttle, skipped while typing).
    /// Escape is handled in `Root::close_top_overlay_modal`.
    pub(crate) fn checkpoint_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        // The forward modal, Send a Gift and its claim and verify gates take the keys while they are open over
        // Checkpoint.
        if self.forward.is_some()
            || self.nitro.purchase.is_some()
            || self.claim_before_purchase_modal.is_some()
            || self.verify_email_modal.is_some()
        {
            return false;
        }
        let Some(cp) = self.checkpoint_2026.as_mut() else {
            return false;
        };
        let key = event.keystroke.key.as_str();

        // Editable sidekick special message textarea (`323692.js` `ry`: maxLength 250, Enter inserts newline).
        if matches!(cp.slide, CheckpointSlide::Sidekick | CheckpointSlide::SidekickLeave)
            && cp.sidekick_editing
            && !cp.sidekick_dm_sent
            && !cp.sidekick_dm_sending
        {
            if key == "backspace" {
                cp.sidekick_text.pop();
                cx.notify();
                return true;
            }
            if key == "enter" {
                if cp.sidekick_text.chars().count() < SIDEKICK_MAX_CHARS {
                    cp.sidekick_text.push('\n');
                    cx.notify();
                }
                return true;
            }
            if let Some(ch) = &event.keystroke.key_char
                && !event.keystroke.modifiers.control
                && !event.keystroke.modifiers.alt
                && !event.keystroke.modifiers.platform
                && cp.sidekick_text.chars().count() < SIDEKICK_MAX_CHARS
            {
                cp.sidekick_text.push_str(ch);
                cx.notify();
                return true;
            }
            return true;
        }

        if key == "left" || key == "right" {
            let now = Instant::now();
            if let Some(last) = cp.last_arrow_nav
                && now.duration_since(last) < Duration::from_millis(ARROW_THROTTLE_MS)
            {
                return true;
            }
            cp.last_arrow_nav = Some(now);
            let sound = if key == "left" {
                self.checkpoint_back_sound()
            } else {
                self.checkpoint_advance_sound()
            };
            if let Some(url) = sound {
                self.play_checkpoint_sfx(url);
            }
            if key == "left" {
                self.checkpoint_go_back(cx);
            } else {
                self.checkpoint_advance(cx);
            }
            return true;
        }
        false
    }

    /// Official `570287.js` (`A`): whether the sidekick can be messaged from Checkpoint.
    pub(crate) fn can_dm_sidekick(&self, user_id: &str) -> bool {
        let Ok(uid) = user_id.parse::<dc_state::Id>() else {
            return false;
        };
        if self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == uid)
        {
            return false;
        }
        if self.stores.relationships.get(&uid) == Some(&1) {
            return true;
        }
        let restricted = self
            .stores
            .proto_ids(&dc_proto::settings::DM_RESTRICTED_GUILDS);
        if self
            .stores
            .guilds
            .iter()
            .any(|g| !restricted.contains(&g.id) && self.stores.members.get(g.id, uid).is_some())
        {
            return true;
        }
        game_friend_dms_allowed(self.stores.proto_varint(&[8, 26], 1))
            && !self
                .stores
                .game_relationships
                .applications_for_user(uid, dc_state::game_relationships::FRIEND)
                .is_empty()
    }

    fn send_sidekick_dm(&mut self, cx: &mut Context<Self>) {
        let (recipient_id, trimmed) = {
            let Some(cp) = self.checkpoint_2026.as_ref() else {
                return;
            };
            if cp.sidekick_dm_sent || cp.sidekick_dm_sending {
                return;
            }
            let Some(sk) = cp.stats.sidekick.as_ref() else {
                return;
            };
            let trimmed = cp.sidekick_text.trim().to_owned();
            let count = trimmed.chars().count();
            if count == 0 || count > SIDEKICK_MAX_CHARS || sk.user.id.is_empty() {
                return;
            }
            // `_sendMessage` strips a leading `@silent`; a message that is nothing else has no content to post.
            if dc_state::split_silent_prefix(&trimmed).1.trim().is_empty() {
                return;
            }
            (sk.user.id.clone(), trimmed)
        };
        if !self.can_dm_sidekick(&recipient_id) {
            return;
        }
        let Ok(recipient) = recipient_id.parse::<dc_state::Id>() else {
            return;
        };
        if let Some(cp) = self.checkpoint_2026.as_mut() {
            cp.sidekick_dm_sending = true;
        }
        // `308528.js` `getOrEnsurePrivateChannel`: an existing 1:1 DM is used as is; otherwise
        // `POST /users/@me/channels {recipients:[id]}` first.
        if let Some(channel) = self.dm_channel_for_user(recipient) {
            let _ = self
                .requests
                .send(sidekick_message_request(channel, &trimmed));
        } else {
            self.checkpoint_sidekick_pending = Some(trimmed);
            let _ = self.requests.send(Request::Rest {
                key: Some(KEY_SIDEKICK_DM_CHANNEL.to_owned()),
                method: reqwest::Method::POST,
                route: "/users/@me/channels".to_owned(),
                body: Some(json!({ "recipients": [recipient_id] })),
            });
        }
        cx.notify();
    }

    /// One reply of a card share batch: the batch shows one toast when its last reply is in (critical
    /// `iufib1` if any post failed, else success `kwmYkt`) and closes its picker only when all succeeded.
    fn handle_checkpoint_share_reply(&mut self, batch: u64, failed: bool, cx: &mut Context<Self>) {
        let Some(state) = self.checkpoint_share_batch.as_mut().filter(|b| b.id == batch) else {
            return;
        };
        state.pending = state.pending.saturating_sub(1);
        state.failed |= failed;
        if state.pending > 0 {
            return;
        }
        let any_failed = state.failed;
        self.checkpoint_share_batch = None;
        let picker_of_batch = self
            .forward
            .as_ref()
            .and_then(|f| f.checkpoint.as_ref())
            .is_some_and(|c| c.batch == Some(batch));
        if any_failed {
            if picker_of_batch
                && let Some(forward) = self.forward.as_mut()
                && let Some(c) = forward.checkpoint.as_mut()
            {
                c.batch = None;
                let note_editor = forward.note.clone();
                let saved = c.submitted_note.take();
                super::forward::restore_submitted_note(&note_editor, saved.as_deref(), cx);
            }
            self.put_critical_toast(dc_intl::t("iufib1").to_owned(), cx);
        } else {
            if picker_of_batch {
                self.close_forward(cx);
            }
            self.show_success_toast(dc_intl::t("kwmYkt").to_owned(), cx);
        }
        cx.notify();
    }

    /// True while the Checkpoint share started from this picker is waiting for replies.
    pub(super) fn checkpoint_share_sending(&self, forward: &super::forward::Forward) -> bool {
        let Some(batch) = forward.checkpoint.as_ref().and_then(|c| c.batch) else {
            return false;
        };
        self.checkpoint_share_batch.is_some_and(|b| b.id == batch)
    }

    /// Official Account Popout Entry (`913417.js` `ti`, `306695.css` `menuOverlay_nitlyF` / `menuItemInner_nitlyF`, `477235.css`).
    /// Uses the EXACT same `nv.A.Overlay` card background/border as the other menu groups in `status_menu.rs`.
    pub(super) fn checkpoint_status_menu_card(
        &self,
        palette: &super::dm_profile::Palette,
        themed: bool,
        menu_bg: gpui::Rgba,
        menu_border: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.checkpoint_main_enabled() {
            return None;
        }
        let default_color = palette.token("--interactive-text-default");
        let hover_color = palette.token("--interactive-text-hover");
        let hover_bg = palette.token(if themed {
            "--user-profile-background-hover"
        } else {
            "--interactive-background-hover"
        });
        let fetching = self.checkpoint_fetching;

        let leading: AnyElement = if fetching {
            checkpoint_spinner(default_color)
        } else {
            icon("checkpoint", 16., default_color).into_any_element()
        };

        Some(
            div()
                .id("checkpoint-status-menu-overlay")
                .p(px(8.))
                .rounded(px(8.))
                .bg(menu_bg)
                .when(themed, |this| this.border_1().border_color(menu_border))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("checkpoint-status-menu-entry")
                        .w_full()
                        .p(px(8.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .text_color(default_color)
                        .hover(move |s| s.bg(hover_bg).text_color(hover_color))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_checkpoint_2026(true, false, false, cx);
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .size(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(leading),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(cp_str("8hclXY")),
                                )
                                .child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(cp_str("BFc4lY")),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Official User Profile Popout Card (`395377.js` `ex`, `4fd9c7518893cdec.css` `.card_R97S5z` / `.inner_R97S5z`).
    /// Shown inside the user's own profile popout when `2026-09-build-a-bear` == variant 1.
    pub(super) fn checkpoint_user_profile_popout_card(
        &self,
        palette: &super::dm_profile::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.checkpoint_main_enabled() {
            return None;
        }
        let overlay_bg = palette.token(if palette.themed {
            "--user-profile-overlay-background"
        } else {
            "--background-surface-highest"
        });
        let hover_bg = palette.token(if palette.themed {
            "--user-profile-overlay-background-hover"
        } else {
            "--interactive-background-hover"
        });
        let strong = palette.token("--text-strong");
        let muted = palette.token("--text-muted");
        let fetching = self.checkpoint_fetching;
        let leading: AnyElement = if fetching {
            checkpoint_spinner(strong)
        } else {
            icon("checkpoint", 16., strong).into_any_element()
        };

        Some(
            div()
                .id("checkpoint-user-profile-popout-card")
                .debug_selector(|| "checkpoint-user-profile-popout-card".into())
                .w_full()
                .rounded(px(8.))
                .bg(overlay_bg)
                .when(palette.themed, |d| {
                    d.border_1().border_color(palette.token("--user-profile-border"))
                })
                .overflow_hidden()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_checkpoint_2026(false, true, false, cx);
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .p(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_color(strong)
                        .child(
                            div()
                                .size(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(leading),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(strong)
                                        .child(cp_str("8hclXY")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(muted)
                                        .child(cp_str("BFc4lY")),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Official Guild Rail Button (`193408.js` `K`, `31537.css` `.introButton_5W92_n`).
    pub(crate) fn checkpoint_rail_tile(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.checkpoint_rail_visible() {
            return None;
        }
        let coachmark_visible = self.checkpoint_intro_coachmark_visible();
        let btn = div()
            .id("checkpoint-intro-rail-tile")
            .relative()
            .size(px(40.))
            .rounded_full()
            .overflow_hidden()
            .bg(rgba(CYAN_PRIMARY))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            // `.introButton_5W92_n`: `linear-gradient(-45deg, #000, rgba(0,0,0,.5) 50%, #000)` over `#34E2F1`.
            // Composites to alpha 1.0 at both corners and 0.5 along the center diagonal.
            .child(div().absolute().inset_0().rounded_full().bg(rgba(0x00000080)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(linear_gradient(
                        315.,
                        linear_color_stop(rgba(0x000000ff), 0.0),
                        linear_color_stop(rgba(0x00000000), 0.5),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(linear_gradient(
                        135.,
                        linear_color_stop(rgba(0x000000ff), 0.0),
                        linear_color_stop(rgba(0x00000000), 0.5),
                    )),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("checkpoint", 24., rgba(0xffffffff))),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_checkpoint_2026(false, false, false, cx);
                cx.stop_propagation();
            }));

        let wrapped = if coachmark_visible {
            btn.into_any_element()
        } else {
            self.with_tip(
                "checkpoint-rail-tip",
                Tip::rail(Body::Text(cp_str("8hclXY").into())),
                btn,
                cx,
            )
            .into_any_element()
        };

        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .mb(px(8.))
                .child(wrapped)
                .into_any_element(),
        )
    }

    fn checkpoint_intro_coachmark_visible(&self) -> bool {
        self.checkpoint_rail_visible()
            && self.checkpoint_2026.is_none()
            && self.status_popout.is_none()
            && self.profile.is_none()
            && self.settings.is_none()
            && !self.layers_open()
    }

    /// Official Intro Coachmark popout beside Guild Rail (`193408.js` `L.A`, mana popover `43105` / `81IzEA`).
    pub(crate) fn checkpoint_coachmark_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.checkpoint_intro_coachmark_visible() {
            return None;
        }
        let graphic = self.images.get(COACHMARK_GRAPHIC_KEY).cloned();
        let bg = color("--background-surface-high");
        let border = color("--border-subtle");
        let strong = color("--text-strong");
        let subtle = color("--text-subtle");

        // Module 31188 left-pointing caret (`caretConfig: { align: "start" }`).
        let left_caret = div()
            .absolute()
            .left(px(-17.))
            .top(px(16.))
            .w(px(22.))
            .h(px(14.))
            .child(
                svg()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(22.))
                    .h(px(14.))
                    .path("icons/popout_caret_down.svg")
                    .text_color(bg)
                    .with_transformation(gpui::Transformation::rotate(gpui::Radians(
                        std::f32::consts::FRAC_PI_2,
                    ))),
            )
            .child(
                svg()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(22.))
                    .h(px(14.))
                    .path("icons/popover_caret_stroke.svg")
                    .text_color(border)
                    .with_transformation(gpui::Transformation::rotate(gpui::Radians(
                        std::f32::consts::FRAC_PI_2,
                    ))),
            );

        let close_btn = div()
            .id("checkpoint-intro-coachmark-close")
            .group("checkpoint-intro-coachmark-close")
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .size(px(32.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| {
                style
                    .bg(color("--control-icon-only-background-hover"))
                    .border_color(color("--border-subtle"))
            })
            .active(|style| {
                style
                    .bg(color("--control-icon-only-background-active"))
                    .border_color(color("--border-subtle"))
            })
            .child(
                icon("modal_close", 16., color("--icon-strong")).group_hover(
                    "checkpoint-intro-coachmark-close",
                    |style| style.text_color(color("--control-icon-only-icon-hover")),
                ),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_profile_content(DISMISS_INTRO);
                cx.notify();
                cx.stop_propagation();
            }));

        let card = div()
            .id("checkpoint-intro-coachmark")
            .popout("checkpoint-intro-coachmark", PopKind::Translate, PopSide::Right)
            .absolute()
            .left(px(76.))
            .top(px(84.))
            .w(px(240.))
            // The 16px padding, less the 1px ring drawn as a border here.
            .p(px(15.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(vec![super::shadow_high()])
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .occlude()
            .child(left_caret)
            .child(close_btn)
            // `.graphic` margin 16px auto 20px, `.graphic--md` max-width 144px, 16:9 (144x81)
            .child(
                div()
                    .mt(px(16.))
                    .mb(px(20.))
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w(px(144.))
                            .h(px(81.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .when_some(graphic, |d, im| {
                                d.child(
                                    img(im)
                                        .w(px(144.))
                                        .h(px(81.))
                                        .object_fit(ObjectFit::Contain),
                                )
                            }),
                    ),
            )
            // `.header`: heading-sm/semibold 16/20 + body-sm/normal 14/18 in --text-subtle, mb 20
            .child(
                div()
                    .mb(px(20.))
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(strong)
                            .child(cp_str("tgYaeZ")),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(subtle)
                            .child(cp_str("BFc4lY")),
                    ),
            )
            // Full-width size sm primary button (`UjtEWE`)
            .child(
                div()
                    .id("checkpoint-intro-coachmark-launch")
                    .w_full()
                    .h(px(32.))
                    .px(px(11.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--control-primary-border-default"))
                    .bg(color("--control-primary-background-default"))
                    .hover(|s| {
                        s.bg(color("--control-primary-background-hover"))
                            .border_color(color("--control-primary-border-hover"))
                    })
                    .active(|s| {
                        s.bg(color("--control-primary-background-active"))
                            .border_color(color("--control-primary-border-active"))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color("--control-primary-text-default"))
                    .child(cp_str("UjtEWE"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_checkpoint_2026(false, false, false, cx);
                        cx.stop_propagation();
                    })),
            );

        Some(deferred(card).with_priority(6).into_any_element())
    }

    /// Official Relaunch Coachmark above User Avatar (`913417.js` `iQ` & `ec`).
    pub(crate) fn checkpoint_relaunch_coachmark_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.checkpoint_relaunch_visible() || self.status_popout.is_some() {
            return None;
        }
        let bg = color("--background-surface-highest");
        let border = color("--border-subtle");
        let strong = color("--text-strong");
        let muted = color("--text-muted");

        let card = div()
            .id("checkpoint-relaunch-coachmark")
            .popout("checkpoint-relaunch-coachmark", PopKind::Translate, PopSide::Top)
            .absolute()
            .left(px(12.))
            .bottom(px(74.))
            .w(px(280.))
            .p(px(16.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(vec![BoxShadow {
                color: hsla(0., 0., 0., 0.36),
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .occlude()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(strong)
                            .child(cp_str("gY1STb")),
                    )
                    .child(
                        div()
                            .id("checkpoint-relaunch-close")
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(icon("close", 14., muted))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_profile_content(DISMISS_RELAUNCH);
                                this.checkpoint_relaunch_coachmark = false;
                                cx.notify();
                                cx.stop_propagation();
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(muted)
                    .child(cp_str("Vlu+rH")),
            )
            .child(
                div()
                    .id("checkpoint-relaunch-btn")
                    .mt(px(4.))
                    .h(px(34.))
                    .w_full()
                    .rounded(px(8.))
                    .bg(color("--control-primary-background-default"))
                    .hover(|s| s.bg(color("--control-primary-background-hover")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color("--control-primary-text-default"))
                    .child(cp_str("e3fPDg"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_checkpoint_2026(false, false, true, cx);
                        cx.stop_propagation();
                    })),
            );

        Some(deferred(card).with_priority(6).into_any_element())
    }

    fn checkpoint_backdrop_fade_start(&self, cp: &CheckpointState) -> f64 {
        // While a resize hands over, the fade belongs to the stream already on screen.
        let key = cp
            .bg_video_outgoing
            .clone()
            .filter(|key| self.checkpoint_apng.contains_key(key))
            .unwrap_or_else(|| bg_video_current_key(cp));
        let first_frame = self
            .checkpoint_apng
            .get(&key)
            .and_then(|anim| anim.started_ms.get());
        bg_video_fade_start(cp.bg_video_shown_ms, first_frame)
    }

    /// The backdrop frame to draw: the current stream's, or the one a resize replaced until the new one has a frame.
    fn checkpoint_backdrop_frame(&self, cp: &CheckpointState, now_ms: f64) -> Option<Arc<RenderImage>> {
        self.checkpoint_apng
            .get(&bg_video_current_key(cp))
            .and_then(|anim| anim.frame_at(now_ms))
            .or_else(|| {
                cp.bg_video_outgoing
                    .as_ref()
                    .and_then(|key| self.checkpoint_apng.get(key))
                    .and_then(|anim| anim.frame_at(now_ms))
            })
    }

    fn apng_or_static_image(&self, name: &str, now_ms: f64) -> Option<ImageSource> {
        if !motion::reduced()
            && let Some(anim) = self.checkpoint_apng.get(&apng_key(name))
            && let Some(frame) = anim.frame_at(now_ms)
        {
            return Some(ImageSource::Render(frame));
        }
        self.images
            .get(&static_key(name))
            .cloned()
            .map(ImageSource::Image)
    }

    fn render_character_stack(&self, traits: &CheckpointTraits, px_size: f32) -> AnyElement {
        let layers = character_layers(traits);
        let mut container = div().relative().size(px(px_size)).flex_none();
        let mut any_loaded = false;
        for (key, _) in &layers {
            if let Some(im) = self.images.get(key).cloned() {
                any_loaded = true;
                container = container.child(
                    img(im)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                );
            }
        }
        if !any_loaded {
            container = container.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(px_size * 0.42))
                            .rounded_full()
                            .border_2()
                            .border_color(rgba(CYAN_PRIMARY))
                            .bg(rgba(0x062028cc))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("checkpoint", px_size * 0.18, rgba(0xffffffff))),
                    ),
            );
        }
        container.into_any_element()
    }

    /// Official Checkpoint 2026 Recap Card (`878358.js` + `34494.css`), used for Chat Share Cards (SM),
    /// Summary (LG `408x544`), and Share Format Previews (SM).
    fn render_checkpoint_card_surface(
        &self,
        spec: CardSurfaceSpec<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let CardSurfaceSpec {
            traits,
            stats,
            palette,
            large,
            cta_click,
            id_prefix,
        } = spec;
        let has_char = traits.is_some();
        let has_stats = stats.is_some();
        let char_and_stats = has_char && has_stats;

        let width: f32 = if large {
            408.0
        } else if char_and_stats {
            432.0
        } else {
            200.0
        };
        let min_height = if large { 544.0 } else { 284.0 };
        let logo_size = if large { 88.0 } else { 44.0 };
        let logo_icon = if large { 60.0 } else { 30.0 };
        let footer_h = 28.0;
        let char_size = if large { 448.0 } else { 224.0 };
        let has_cta = cta_click.is_some();

        let texture_img = self
            .images
            .get(&format!("cp-recap-bg:{}", palette.id))
            .or_else(|| self.images.get(CARD_TEXTURE_KEY))
            .cloned();

        let black = rgba(0x000000ff);
        let stat_row = |lead: AnyElement, text: String| -> AnyElement {
            div()
                .h(px(16.))
                .px(px(4.))
                .bg(rgba(palette.tertiary))
                .flex()
                .items_center()
                .gap(px(8.))
                .overflow_hidden()
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lead),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(black)
                        .child(text),
                )
                .into_any_element()
        };

        let stats_col = stats.map(|st| {
            let mut rows: Vec<AnyElement> = Vec::new();
            rows.push(stat_row(
                icon("mic", 16., black).into_any_element(),
                format_card_voice(st.total_voice_minutes),
            ));
            let msg_txt = if st.num_messages_sent > 0 {
                format_num(st.num_messages_sent)
            } else {
                cp_fmt("foKBCN", &[("count", "0")])
            };
            rows.push(stat_row(
                icon("chat_bubble", 16., black).into_any_element(),
                msg_txt,
            ));

            if let Some(gname) = &st.top_guild_name {
                let g_lead: AnyElement = st
                    .top_guild_id
                    .as_deref()
                    .and_then(|gid| self.images.get(&format!("cp-guild:{gid}")).cloned())
                    .map(|im| img(im).size(px(16.)).object_fit(ObjectFit::Cover).into_any_element())
                    .unwrap_or_else(|| {
                        let initial = gname
                            .chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_else(|| "?".to_owned());
                        div()
                            .size(px(16.))
                            .bg(rgba(0x00000033))
                            .border_1()
                            .border_color(black)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.))
                            .text_color(black)
                            .child(initial)
                            .into_any_element()
                    });
                rows.push(stat_row(g_lead, gname.clone()));
            }
            let days_txt = if st.top_guild_name.is_some() {
                cp_fmt("cQXIkj", &[("days", &st.top_guild_days.to_string())])
            } else {
                cp_str("GultYJ").to_owned()
            };
            rows.push(stat_row(
                icon("discover_header_servers", 16., black).into_any_element(),
                days_txt,
            ));

            let emo_txt = if st.num_emojis_sent > 0 {
                format_num(st.num_emojis_sent)
            } else {
                cp_fmt("RHYx1k", &[("count", "0")])
            };
            rows.push(stat_row(
                icon("reaction", 16., black).into_any_element(),
                emo_txt,
            ));
            if st.num_emojis_sent > 0
                && let Some(ename) = &st.top_emoji_name
            {
                let e_lead: AnyElement = if let Some(eid) = st.top_emoji_id.as_deref() {
                    self.images
                        .get(&format!("cp-emoji:{eid}"))
                        .cloned()
                        .map(|im| {
                            img(im)
                                .size(px(16.))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element()
                        })
                        .unwrap_or_else(|| icon("reaction", 16., black).into_any_element())
                } else {
                    self.images
                        .get(&format!("emoji:{ename}"))
                        .cloned()
                        .map(|im| {
                            img(im)
                                .size(px(16.))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element()
                        })
                        .unwrap_or_else(|| {
                            div()
                                .size(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.))
                                .line_height(px(16.))
                                .child(ename.clone())
                                .into_any_element()
                        })
                };
                let label = top_emoji_label(ename, st.top_emoji_id.is_some());
                rows.push(stat_row(e_lead, label));
            }

            let played_txt = if st.total_days_played > 0 {
                cp_fmt("cQXIkj", &[("days", &st.total_days_played.to_string())])
            } else {
                cp_str("mg1NPe").to_owned()
            };
            rows.push(stat_row(
                icon("overlay_game_controller", 16., black).into_any_element(),
                played_txt,
            ));
            if st.total_days_played > 0
                && let Some(game_name) = &st.top_game_name
            {
                let gm_lead: AnyElement = st
                    .top_game_id
                    .as_deref()
                    .and_then(|gid| self.images.get(&format!("cp-game-icon:{gid}")).cloned())
                    .map(|im| img(im).size(px(16.)).object_fit(ObjectFit::Cover).into_any_element())
                    .unwrap_or_else(|| icon("overlay_game_controller", 16., black).into_any_element());
                rows.push(stat_row(gm_lead, game_name.clone()));
            }

            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .when(char_and_stats && !has_cta, |d| {
                    d.justify_center()
                        .gap(px(14.))
                        .py(px(12.))
                        .pl(px(16.))
                        .pr(px(24.))
                })
                .when(char_and_stats && has_cta, |d| {
                    d.justify_center()
                        .gap(px(12.))
                        .pt(px(12.))
                        .pb(px(52.))
                        .px(px(16.))
                })
                .when(!char_and_stats, |d| {
                    d.gap(px(8.))
                        .pt(px(logo_size + 12.))
                        .pb(px(footer_h + 16.))
                        .px(px(12.))
                })
                .children(rows)
        });

        let char_pb = if large {
            24.0
        } else if has_cta {
            28.0
        } else {
            12.0
        };
        let char_col = traits.map(|tr| {
            div()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .flex()
                .items_end()
                .justify_center()
                .pb(px(char_pb))
                .child(self.render_character_stack(tr, char_size))
        });

        // Official `.wordmark_53vI71`: 44px (88 lg) wide, aspect 44/103 (full) or 44/49 (short), flush top-right
        // or inset-inline-end `min(50% + 16px, 100% - logo - 4px - wordmark_w)` on char+stats.
        let wm_w: f32 = if large { 88.0 } else { 44.0 };
        let wm_h = if has_char {
            if large { 206.0 } else { 103.0 }
        } else {
            49.0
        };
        let wm_right = if char_and_stats {
            (width * 0.5 + 16.0).min(width - logo_size - 4.0 - wm_w)
        } else {
            0.0
        };
        // The primary colour shows only through the mask art (`834109.js` draws an empty div; no text).
        ensure_wordmarks_loaded(cx);
        let wordmark = div()
            .absolute()
            .top_0()
            .right(px(wm_right))
            .w(px(wm_w))
            .h(px(wm_h))
            .children(wordmark_element(has_char, rgba(palette.primary)));

        let cta_el = cta_click.map(|cb| {
            let fetching = self.checkpoint_fetching
                && self
                    .checkpoint_pending_open
                    .as_ref()
                    .and_then(|p| p.card.as_deref())
                    == Some(id_prefix.as_str());
            let lead: AnyElement = if fetching {
                checkpoint_spinner(black)
            } else {
                icon("arrow_large_right", 14., black).into_any_element()
            };
            div()
                .id(SharedString::from(format!("{id_prefix}-cta")))
                .absolute()
                .bottom(px(10.))
                .right(px(10.))
                .size(px(28.))
                .bg(rgba(palette.primary))
                .border_2()
                .border_color(black)
                .shadow(vec![BoxShadow {
                    color: black.into(),
                    offset: point(px(2.), px(2.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(lead)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cb(this, cx);
                    cx.stop_propagation();
                }))
        });

        let footer_el = (!large).then(|| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .h(px(footer_h))
                .pl(px(12.))
                .pr(px(20.))
                .flex()
                .items_center()
                .child(chamfered_fill(
                    rgba(palette.primary),
                    ChamferCorner::TopRightPx(13.0, 12.0),
                ))
                .child(
                    div()
                        .relative()
                        .font_family(super::nitro::NITRO_FONT)
                        .text_size(px(12.))
                        .line_height(px(14.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(black)
                        .child(dc_intl::uppercase(cp_str("CdU/PF"))),
                )
        });

        div()
            .id(SharedString::from(id_prefix))
            .relative()
            .w(px(width))
            .min_h(px(min_height))
            .bg(rgba(palette.secondary))
            .overflow_hidden()
            .flex()
            .when_some(texture_img, |d, im| {
                d.child(
                    img(im)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .opacity(0.45)
                        .object_fit(ObjectFit::Cover),
                )
            })
            // Content columns
            .children(char_col)
            .children(stats_col)
            // Top-left chamfered Clyde logo corner badge (`192339.js`, `.logo_frvJop`)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(logo_size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(chamfered_fill(
                        rgba(palette.primary),
                        ChamferCorner::BottomRightQuarter,
                    ))
                    .child(div().relative().child(icon("sb_discord", logo_icon, black))),
            )
            .child(wordmark)
            // Bottom-left chamfered `"CHECKPOINT"` footer ribbon (`.footer_bcgTHb`; omitted on large Summary card)
            .children(footer_el)
            .children(cta_el)
            .into_any_element()
    }

    /// Renders a shared V2026 `CHECKPOINT_CARD` (component type 20, `version == 1`) in chat (`878358`).
    /// The card's busy state is its own (`878358.js` `K` keeps `useState` per card), so the id names the
    /// message and the component.
    pub(crate) fn render_checkpoint_card_component(
        &self,
        message_id: dc_state::Id,
        component_id: &str,
        data_val: &Value,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let traits = CheckpointTraits::from_json(&data_val["character"]);
        let stats = ParsedCardStats::from_json(&data_val["stats"]);
        let pal_id = data_val["card_color_palette"]
            .as_u64()
            .map(|v| v as u32)
            .filter(|&v| v > 0)
            .or_else(|| traits.as_ref().map(CheckpointTraits::palette_id))
            .unwrap_or(1);
        let palette = palette_for_id(pal_id);
        let id = checkpoint_card_id(message_id, component_id);
        let cta: Option<CardCta> = if self.checkpoint_main_enabled() {
            let card_id = SharedString::from(id.clone());
            Some(Box::new(move |this, cx| {
                this.open_checkpoint_2026_from_card(card_id.clone(), cx);
            }))
        } else {
            None
        };
        self.render_checkpoint_card_surface(
            CardSurfaceSpec {
                traits: traits.as_ref(),
                stats: stats.as_ref(),
                palette,
                large: false,
                cta_click: cta,
                id_prefix: id,
            },
            cx,
        )
    }

    /// Renders a shared V2025 `CHECKPOINT_CARD` (component type 20, `version == 0`) in chat (`713235.js` `tu` + `816348.css`).
    pub(crate) fn render_checkpoint_card_v2025(
        &self,
        data_val: &Value,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let card_id = data_val["card_id"].as_u64().unwrap_or(0) as u32;
        let persona = v2025_persona(card_id);
        let black = rgba(0x000000ff);

        let msgs = json_count(&data_val["num_messages_sent"]);
        let voice_min = json_count(&data_val["total_voice_minutes"]);
        let emojis = json_count(&data_val["num_emojis_sent"]);
        let power_lvl = json_count(&data_val["power_level"]);
        let power_pct = data_val["power_level_percentile"].as_f64().unwrap_or(0.0);
        let power_bars = ((power_pct / 10.0).round() as usize).clamp(1, 9);

        let top_emoji = data_val.get("top_emoji").filter(|v| v.is_object());
        let top_game = data_val.get("top_game").filter(|v| v.is_object());
        let top_guild = data_val.get("top_guild").filter(|v| v.is_object());

        let art_key = format!("cp-v2025-art:{card_id}");
        let art_img = self.images.get(&art_key).cloned();
        let bg_img = self.images.get(V2025_ASSET_BG_KEY).cloned();

        let stat_img_box = |inner: AnyElement| -> AnyElement {
            div()
                .size(px(14.))
                .bg(black)
                .border_1()
                .border_color(black)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(inner)
                .into_any_element()
        };

        let row = |lead: AnyElement, label: String| -> AnyElement {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(lead),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(black)
                        .child(label),
                )
                .into_any_element()
        };

        let (emoji_lead, emoji_label): (AnyElement, String) = if let Some(te) = top_emoji
            && let Some(ename) = te["emoji_name"].as_str().filter(|s| !s.is_empty())
        {
            let eid = te["emoji_id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()));
            let lead = if let Some(id) = eid {
                self.images
                    .get(&format!("cp-emoji:{id}"))
                    .cloned()
                    .map(|im| stat_img_box(img(im).size_full().object_fit(ObjectFit::Contain).into_any_element()))
                    .unwrap_or_else(|| icon("reaction", 16., black).into_any_element())
            } else {
                self.images
                    .get(&format!("emoji:{ename}"))
                    .cloned()
                    .map(|im| stat_img_box(img(im).size_full().object_fit(ObjectFit::Contain).into_any_element()))
                    .unwrap_or_else(|| {
                        stat_img_box(
                            div()
                                .text_size(px(11.))
                                .line_height(px(12.))
                                .child(ename.to_owned())
                                .into_any_element(),
                        )
                    })
            };
            (lead, top_emoji_label(ename, eid.is_some()))
        } else {
            (
                icon("inventory_unknown_game", 16., black).into_any_element(),
                cp_str("fn+gnp").to_owned(),
            )
        };

        let (game_lead, game_label): (AnyElement, String) = if let Some(tg) = top_game
            && let Some(gname) = tg["application_name"].as_str().filter(|s| !s.is_empty())
        {
            let aid = json_id_str(&tg["application_id"]);
            let lead = (!aid.is_empty())
                .then(|| self.images.get(&format!("cp-game-icon:{aid}")).cloned())
                .flatten()
                .map(|im| stat_img_box(img(im).size_full().object_fit(ObjectFit::Cover).into_any_element()))
                .unwrap_or_else(|| icon("inventory_unknown_game", 16., black).into_any_element());
            (lead, gname.to_owned())
        } else {
            (
                icon("inventory_unknown_game", 16., black).into_any_element(),
                cp_str("26V/4h").to_owned(),
            )
        };

        let (guild_lead, guild_label): (AnyElement, String) = if let Some(tg) = top_guild
            && let Some(gname) = tg["guild_name"].as_str().filter(|s| !s.is_empty())
        {
            let gid = json_id_str(&tg["guild_id"]);
            let cached_icon = gid
                .parse::<dc_state::Id>()
                .ok()
                .and_then(|id| self.stores.guild(id))
                .and_then(|g| {
                    g.icon.as_ref()?;
                    self.images
                        .get(&format!("guild:{}", g.id))
                        .or_else(|| self.images.get(&format!("cp-guild:{}", g.id)))
                        .cloned()
                });
            let lead = cached_icon
                .map(|im| stat_img_box(img(im).size_full().object_fit(ObjectFit::Cover).into_any_element()))
                .unwrap_or_else(|| icon("discover_header_servers", 16., black).into_any_element());
            (lead, gname.to_owned())
        } else {
            (
                icon("inventory_unknown_game", 16., black).into_any_element(),
                cp_str("eoLmk1").to_owned(),
            )
        };

        div()
            .id(SharedString::from(format!("cp25-chat-card-{card_id}-{msgs}")))
            .relative()
            .w(px(380.))
            .bg(rgba(persona.primary))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(8.))
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .relative()
                            .w(px(136.))
                            .h(px(152.))
                            .flex_none()
                            .px(px(8.))
                            .py(px(16.))
                            .bg(rgba(persona.primary))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(bg_img, |d, im| {
                                d.child(
                                    img(im)
                                        .absolute()
                                        .inset_0()
                                        .size_full()
                                        .opacity(0.35)
                                        .object_fit(ObjectFit::Cover),
                                )
                            })
                            .when_some(art_img, |d, im| {
                                d.child(img(im).h(px(120.)).object_fit(ObjectFit::Contain))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap(px(8.))
                            .child(row(
                                icon("chat_bubble", 16., black).into_any_element(),
                                format_compact(msgs),
                            ))
                            .child(row(
                                icon("mic", 16., black).into_any_element(),
                                format_v2025_voice(voice_min),
                            ))
                            .child(row(
                                icon("reaction", 16., black).into_any_element(),
                                format_compact(emojis),
                            ))
                            .child(row(emoji_lead, emoji_label))
                            .child(row(game_lead, game_label))
                            .child(row(guild_lead, guild_label)),
                    ),
            )
            // Top-left chamfered power bar container (`.powerContainer_YGli6m`: 12px bottom-right cut)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .pt(px(8.))
                    .pb(px(4.))
                    .pl(px(8.))
                    .pr(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(chamfered_fill(
                        rgba(persona.primary),
                        ChamferCorner::BottomRightPx(12.0, 12.0),
                    ))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .gap(px(2.))
                            .children((0..10).map(|i| {
                                div()
                                    .w(px(4.))
                                    .h(px(10.))
                                    .bg(black)
                                    .opacity(if i >= power_bars { 0.3 } else { 1.0 })
                            })),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .gap(px(4.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(black)
                            .child(dc_intl::tr("LVL"))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format_compact(power_lvl)),
                            ),
                    ),
            )
            // Bottom footer (`.footer_YGli6m`: display-sm `font-nitro` 700 at 16px)
            .child(
                div()
                    .p(px(8.))
                    .bg(rgba(persona.secondary_20))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(super::nitro::NITRO_FONT)
                            .text_size(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(black)
                            .child(dc_intl::uppercase(cp_str("CdU/PF"))),
                    ),
            )
            .into_any_element()
    }

    /// Requests all official CDN images needed for a V2026 or V2025 `CHECKPOINT_CARD` in chat (`components::wanted`).
    /// Returns empty when the card version is gated off or unsupported (`713235.tm`).
    pub(crate) fn checkpoint_card_wanted_images(
        data_val: &Value,
        cards_enabled: bool,
    ) -> Vec<(String, String)> {
        let version = data_val["version"].as_u64();
        if !card_version_allowed(version, cards_enabled) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if version == Some(0) {
            let card_id = data_val["card_id"].as_u64().unwrap_or(0) as u32;
            let persona = v2025_persona(card_id);
            out.push((V2025_ASSET_BG_KEY.to_owned(), V2025_ASSET_BG_URL.to_owned()));
            out.push((format!("cp-v2025-art:{card_id}"), persona.art_url.to_owned()));
            if let Some(te) = data_val.get("top_emoji").filter(|v| v.is_object()) {
                if let Some(eid) = te["emoji_id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                {
                    out.push((
                        format!("cp-emoji:{eid}"),
                        format!("https://cdn.discordapp.com/emojis/{eid}.png?size=64"),
                    ));
                } else if let Some(ename) = te["emoji_name"].as_str()
                    && let Some(pair) = unicode_emoji_asset(ename)
                {
                    out.push(pair);
                }
            }
            if let Some(tg) = data_val.get("top_game").filter(|v| v.is_object()) {
                let aid = json_id_str(&tg["application_id"]);
                if !aid.is_empty()
                    && let Some(hash) = tg["application_image_id"].as_str().filter(|s| !s.is_empty())
                {
                    out.push((
                        format!("cp-game-icon:{aid}"),
                        format!("https://cdn.discordapp.com/app-icons/{aid}/{hash}.webp?size=64"),
                    ));
                }
            }
            return out;
        }
        out.push((CARD_TEXTURE_KEY.to_owned(), CARD_TEXTURE_URL.to_owned()));
        let traits = CheckpointTraits::from_json(&data_val["character"]);
        let pal_id = data_val["card_color_palette"]
            .as_u64()
            .map(|v| v as u32)
            .filter(|&v| v > 0)
            .or_else(|| traits.as_ref().map(CheckpointTraits::palette_id))
            .unwrap_or(1);
        let pal = palette_for_id(pal_id);
        out.push((
            format!("cp-recap-bg:{}", pal.id),
            pal.recap_card_bg_url.to_owned(),
        ));
        if let Some(tr) = &traits {
            for (k, u) in character_layers(tr) {
                out.push((k, format!("{u}?width=512&height=512&format=webp")));
            }
        }
        if let Some(st) = ParsedCardStats::from_json(&data_val["stats"]) {
            if let (Some(gid), Some(hash)) = (&st.top_guild_id, &st.top_guild_icon) {
                out.push((
                    format!("cp-guild:{gid}"),
                    format!("https://cdn.discordapp.com/icons/{gid}/{hash}.webp?size=64"),
                ));
            }
            if let Some(eid) = &st.top_emoji_id {
                out.push((
                    format!("cp-emoji:{eid}"),
                    format!("https://cdn.discordapp.com/emojis/{eid}.png?size=64"),
                ));
            } else if let Some(ename) = &st.top_emoji_name
                && let Some(pair) = unicode_emoji_asset(ename)
            {
                out.push(pair);
            }
            if let (Some(aid), Some(hash)) = (&st.top_game_id, &st.top_game_icon) {
                out.push((
                    format!("cp-game-icon:{aid}"),
                    format!("https://cdn.discordapp.com/app-icons/{aid}/{hash}.webp?size=64"),
                ));
            }
        }
        out
    }

    /// Official Checkpoint 2026 Full-Screen Interactive Layer (`323692.js`, `361158.js`, `535978.css`).
    /// Uses `.with_priority(15)` so it renders cleanly above app chrome and reminder pills (`toast_layer` is priority 3).
    pub(crate) fn checkpoint_2026_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cp = self.checkpoint_2026.as_ref()?;
        let now_ms = motion::now();
        let reduced = motion::reduced();
        let pal = cp.palette_for_slide();
        let primary = pal.primary;
        let shadow = pal.shadow;

        // 150ms ease-in-out open/close transition (`361158.js` / `535978.css`: reduced motion keeps the
        // opacity fade and only drops the scale(1.1) ramp).
        let open_elapsed = now_ms - cp.opened_at_ms;
        let open_t = Ease::EaseInOut
            .apply((open_elapsed / OVERLAY_TRANSITION_MS).clamp(0.0, 1.0))
            as f32;
        let layer_t = if let Some(close_at) = cp.closing_at_ms {
            1.0 - Ease::EaseInOut
                .apply(((now_ms - close_at) / OVERLAY_TRANSITION_MS).clamp(0.0, 1.0))
                as f32
        } else {
            open_t
        };
        let layer_pose = Pose {
            scrim: layer_t,
            opacity: layer_t.clamp(0.0, 1.0),
            scale: if reduced { 1.0 } else { 1.1 - 0.1 * layer_t },
        };

        // Content layer transition (`1437.js` `I7`: delay 200ms, duration 125ms, ease-in-out,
        // hiddenScale 1.02; runs only when crossing between stats screens and lab screens).
        let content_elapsed = now_ms - cp.content_enter_ms;
        let content_t = if reduced {
            1.0
        } else {
            Ease::EaseInOut
                .apply(((content_elapsed - CONTENT_ENTER_DELAY_MS) / CONTENT_ENTER_MS).clamp(0.0, 1.0))
                as f32
        };
        let content_pose = Pose {
            scrim: content_t,
            opacity: content_t.clamp(0.0, 1.0),
            scale: if reduced {
                1.0
            } else {
                1.02 - 0.02 * content_t
            },
        };

        // Streamed loop frames replaced on screen during the last draw leave the GPU atlas.
        let retired: Vec<_> = self
            .checkpoint_apng
            .values()
            .flat_map(ApngAnim::take_retired)
            .collect();
        drop_checkpoint_images(retired, cx);

        // Schedule the next local animation frame only while the window is visible & active
        // and something on the current slide is genuinely animating (no 33ms background loop).
        if motion::window_visible() && motion::window_active() && !motion::is_frozen() {
            let layer_animating =
                open_elapsed < OVERLAY_TRANSITION_MS || cp.closing_at_ms.is_some();
            let content_animating =
                !reduced && content_elapsed < CONTENT_ENTER_DELAY_MS + CONTENT_ENTER_MS;
            let beam_animating = !reduced && cp.beam_out_started_ms.is_some();
            let backdrop_animating = !reduced
                && now_ms - self.checkpoint_backdrop_fade_start(cp) < BG_VIDEO_FADE_MS;
            let cube_animating = !reduced && cp.slide == CheckpointSlide::EmojiStats;
            if layer_animating || content_animating || beam_animating || backdrop_animating {
                motion::keep_animating_here();
            } else if cube_animating {
                // The cube turns at a constant 70/40 deg/s: a 30 Hz step keeps it smooth at half the redraws.
                motion::keep_animating_here_from(now_ms + CUBE_FRAME_MS);
            } else {
                // Under reduced motion only a stream still waiting for its first (still) frame answers.
                let mut next_wait: Option<f64> = None;
                for key in self.active_checkpoint_apng_keys() {
                    if let Some(wait) = self
                        .checkpoint_apng
                        .get(&key)
                        .and_then(|anim| anim.next_frame_in_ms(now_ms))
                    {
                        next_wait = Some(match next_wait {
                            Some(cur) => cur.min(wait),
                            None => wait,
                        });
                    }
                }
                if let Some(wait) = next_wait {
                    motion::keep_animating_here_from(now_ms + wait);
                }
            }
        }

        // Top-left 46x46 APNG Clyde logo (`top: 29px, left: 29px`).
        let logo_name = format!("clyde-{}", pal.id);
        let logo_img = self.apng_or_static_image(&logo_name, now_ms);
        let top_left_logo = div()
            .id("cp26-clyde-logo")
            .absolute()
            .top(px(29.))
            .left(px(29.))
            .size(px(46.))
            .flex()
            .items_center()
            .justify_center()
            .when_some(logo_img, |d, im| {
                d.child(img(im).size(px(46.)).object_fit(ObjectFit::Contain))
            })
            .when(self.apng_or_static_image(&logo_name, now_ms).is_none(), |d| {
                d.child(icon("checkpoint", 32., rgba(primary)))
            });

        // Top-right 32x32 sharp controls (`top: 32px, right: 32px, gap: 10px`) + flush 120x32 volume slider.
        let gain = cp.effective_gain();
        let slider_open = cp.volume_slider_open
            || cp.volume_dragging
            || now_ms - cp.volume_changed_ms < VOLUME_SLIDER_HOLD_MS;
        if !cp.volume_slider_open && now_ms - cp.volume_changed_ms < VOLUME_SLIDER_HOLD_MS {
            motion::keep_animating_here_from(cp.volume_changed_ms + VOLUME_SLIDER_HOLD_MS);
        }
        // The track's left edge: controls sit 32px from the right, then close (32), gap 10, mute (32), and
        // the 120px slider padded 10px.
        let track_left = self.viewport.0 - 32. - 32. - 10. - 32. - 120. + 10.;
        let muted = cp.muted;
        let top_right_controls = div()
            .absolute()
            .top(px(32.))
            .right(px(32.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .id("cp26-volume-wrap")
                    .flex()
                    .items_center()
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                            cp.volume_slider_open = *inside;
                            cx.notify();
                        }
                    }))
                    .when(slider_open, |d| {
                        let fill_w = (100.0 * gain).clamp(0.0, 100.0);
                        d.child(
                            div()
                                .id("cp26-volume-slider")
                                .w(px(120.))
                                .h(px(32.))
                                .px(px(10.))
                                .bg(rgba(0x000000cc))
                                .border_t_1()
                                .border_b_1()
                                .border_l_1()
                                .border_color(rgba(primary))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                                            cp.volume_dragging = true;
                                        }
                                        this.set_checkpoint_volume(
                                            volume_from_pointer(f32::from(ev.position.x), track_left),
                                            cx,
                                        );
                                        cx.stop_propagation();
                                    }),
                                )
                                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                                    if this.checkpoint_2026.as_ref().is_some_and(|cp| cp.volume_dragging)
                                        && ev.pressed_button == Some(MouseButton::Left)
                                    {
                                        this.set_checkpoint_volume(
                                            volume_from_pointer(f32::from(ev.position.x), track_left),
                                            cx,
                                        );
                                    }
                                }))
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_checkpoint_volume_drag(cx)),
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_checkpoint_volume_drag(cx)),
                                )
                                .child(
                                    div()
                                        .w(px(100.))
                                        .h(px(4.))
                                        .bg(rgba(0xffffff33))
                                        .child(div().h_full().w(px(fill_w)).bg(rgba(primary))),
                                ),
                        )
                    })
                    .child(
                        top_control_button("cp26-mute-btn", primary)
                            .child(icon(volume_icon(muted, gain), 16., rgba(primary)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(cp) = this.checkpoint_2026.as_mut() {
                                    cp.muted = !cp.muted;
                                    CheckpointPrefs {
                                        volume: cp.volume,
                                        muted: cp.muted,
                                    }
                                    .save();
                                    this.sync_checkpoint_bgm();
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            })),
                    ),
            )
            .child(
                top_control_button("cp26-close-btn", primary)
                    .child(icon("close", 16., rgba(primary)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_checkpoint_2026(cx);
                        cx.stop_propagation();
                    })),
            );

        // Slide content
        let slide_body: AnyElement = match cp.slide {
            CheckpointSlide::Home => self.render_slide_home(cp, cx),
            CheckpointSlide::CharacterUnavailable => self.render_slide_unavailable(cp),
            CheckpointSlide::Introduction => self.render_slide_intro(cp, now_ms),
            CheckpointSlide::VoiceIntro
            | CheckpointSlide::MessagesIntro
            | CheckpointSlide::ServersIntro
            | CheckpointSlide::EmojiIntro
            | CheckpointSlide::GamesIntro => self.render_slide_bridge(cp),
            CheckpointSlide::VoiceStats => self.render_slide_voice(cp, now_ms),
            CheckpointSlide::MessagesStats => self.render_slide_messages(cp, now_ms),
            CheckpointSlide::ServersStats => self.render_slide_servers(cp, now_ms),
            CheckpointSlide::TopServerStats => self.render_slide_top_server(cp, now_ms),
            CheckpointSlide::EmojiStats => self.render_slide_emoji(cp, now_ms, cx),
            CheckpointSlide::GamesStats => self.render_slide_games(cp, now_ms),
            CheckpointSlide::GameTimeStats => self.render_slide_game_time(cp, now_ms),
            CheckpointSlide::SquadTransition
            | CheckpointSlide::Squad
            | CheckpointSlide::Sidekick
            | CheckpointSlide::SidekickLeave => self.render_squad_screens(cp, now_ms, reduced, cx),
            CheckpointSlide::VoiceFace
            | CheckpointSlide::MessagesOutfit
            | CheckpointSlide::ServersHeadwear
            | CheckpointSlide::EmojiShoes
            | CheckpointSlide::GamesWearable
            | CheckpointSlide::GameTimeAura
            | CheckpointSlide::FinalizeCharacter => self.render_slide_lab(cp, now_ms, cx),
            CheckpointSlide::Summary => self.render_slide_summary(cp, cx),
            CheckpointSlide::Share => self.render_slide_share(cp, cx),
        };

        // 9-step icon-morphing progress bar (`nZ`, `.progress_Csz0CI`, hidden on Home / Intro / Unavailable).
        let progress_bar = cp.slide.stage().map(|active_stage| {
            let slides = cp.slides();
            let locked_dot = color("--border-normal");
            let items = CheckpointStage::ALL
                .into_iter()
                .filter(|&st| slides.iter().any(|s| s.stage() == Some(st)))
                .map(|stage| {
                    let is_active = stage == active_stage;
                    let is_hovered = cp.hovered_stage == Some(stage);
                    let unlocked = (stage as usize) <= cp.highest_stage_reached && !cp.nav_locked();
                    let show_icon = is_active || (is_hovered && unlocked);
                    let dot_color = if is_active || unlocked {
                        rgba(primary)
                    } else {
                        locked_dot
                    };
                    let icon_t = motion::value(
                        motion::key(&("cp26-stage-icon", stage as usize)),
                        if show_icon { 1.0 } else { 0.0 },
                        motion::css(150., Ease::EaseOut),
                    )
                    .clamp(0.0, 1.0);
                    let dot_t = 1.0 - icon_t;
                    let dot_scale = if reduced { 1.0 } else { dot_t };
                    let icon_scale = if reduced { 1.0 } else { 0.5 + 0.5 * icon_t };
                    let icon_opacity = if reduced {
                        icon_t
                    } else {
                        (icon_t / 0.6).clamp(0.0, 1.0)
                    };
                    let btn = div()
                        .id(SharedString::from(format!("cp26-stage-{}", stage as usize)))
                        .relative()
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(unlocked, |d| d.cursor_pointer())
                        .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                            if let Some(cp) = this.checkpoint_2026.as_mut() {
                                cp.hovered_stage = if *inside { Some(stage) } else { None };
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, _| {
                                // Official `nX`: `aG` towards an earlier stage, `aH` otherwise; no sound
                                // on the active or a locked stage.
                                if unlocked && !is_active {
                                    this.play_checkpoint_sfx(if stage < active_stage {
                                        AUDIO_SFX_BACK
                                    } else {
                                        AUDIO_SFX_FORWARD
                                    });
                                }
                            }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.checkpoint_jump_to_stage(stage, cx);
                            cx.stop_propagation();
                        }))
                        .when(dot_t > 0.01, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(dot_color)
                                    .opacity(dot_t)
                                    .paint_scale(dot_scale, point(0.5, 0.5)),
                            )
                        })
                        .when(icon_t > 0.01, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(icon_opacity)
                                    .paint_scale(icon_scale, point(0.5, 0.5))
                                    .child(icon(stage.icon_name(), 16., rgba(primary))),
                            )
                        });
                    if unlocked {
                        self.with_tip(
                            format!("cp26-stage-tip-{}", stage as usize),
                            Tip::text(stage.label(), Side::Top),
                            btn,
                            cx,
                        )
                        .into_any_element()
                    } else {
                        btn.into_any_element()
                    }
                });
            div()
                .absolute()
                .bottom(px(32.))
                .left_0()
                .right_0()
                .h(px(48.))
                .flex()
                .items_center()
                .justify_center()
                .child(div().flex().items_center().gap(px(8.)).children(items))
        });

        // Bottom controls (`a4`, `994641` `en.l` / `en.f`, `616090.css`): hidden on Home.
        let on_summary_or_share = matches!(cp.slide, CheckpointSlide::Summary | CheckpointSlide::Share);
        let btn_border = if on_summary_or_share {
            primary
        } else {
            BTN_BORDER_DEFAULT
        };
        let btn_shadow = if on_summary_or_share {
            shadow
        } else {
            BTN_SHADOW_DEFAULT
        };
        // The nav hides while the character beams out (`ie`: `visible:!e.isCharacterExiting`).
        let show_bottom_nav =
            cp.slide != CheckpointSlide::Home && cp.beam_out_started_ms.is_none();
        let has_prev = cp.prev_slide().is_some();
        let back_locked = cp.nav_locked();
        let bottom_left = show_bottom_nav.then(|| {
            div()
                .absolute()
                .bottom(px(32.))
                .left(px(32.))
                .flex()
                .items_center()
                .gap(px(10.))
                .when(has_prev, |d| {
                    d.child(
                        outline_button("cp26-back-btn", primary)
                            .size(px(48.))
                            .when(back_locked, |d| d.cursor_default())
                            .child(icon(
                                "arrow_large_left",
                                20.,
                                if back_locked {
                                    color("--text-subtle")
                                } else {
                                    rgba(primary)
                                },
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, _| {
                                    if let Some(url) = this.checkpoint_back_sound() {
                                        this.play_checkpoint_sfx(url);
                                    }
                                }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.checkpoint_go_back(cx);
                                cx.stop_propagation();
                            })),
                    )
                })
                .when(cp.slide == CheckpointSlide::Summary, |d| {
                    let replay_btn = outline_button("cp26-replay-btn", primary)
                        .size(px(48.))
                        .child(icon("clips_retry", 20., rgba(primary)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| {
                                this.play_checkpoint_sfx(AUDIO_SFX_FORWARD);
                            }),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto_checkpoint_slide(CheckpointSlide::Home, cx);
                            cx.stop_propagation();
                        }));
                    d.child(self.with_tip(
                        "cp26-replay-tip",
                        Tip::text(cp_str("cWdGf9"), Side::Top),
                        replay_btn,
                        cx,
                    ))
                })
        });

        let make_done_btn = |cx: &mut Context<Self>| -> AnyElement {
            brutalist_button("cp26-done-btn", primary, btn_border, btn_shadow, false, false)
                .h(px(48.))
                .px(px(16.))
                .gap(px(8.))
                .child(
                    div()
                        .font_family(super::ui_code_font())
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .child(dc_intl::uppercase(cp_str("i4jeWR"))),
                )
                .child(icon("arrow_large_right", 20., rgba(primary)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_checkpoint_2026(cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
        };

        let bottom_right = show_bottom_nav.then(|| {
            let right_btn: Option<AnyElement> = match cp.slide {
                CheckpointSlide::FinalizeCharacter => {
                    let disabled = cp.saving || cp.beam_out_started_ms.is_some();
                    let trail: AnyElement = if cp.saving {
                        checkpoint_spinner(if disabled {
                            color("--text-subtle")
                        } else {
                            rgba(primary)
                        })
                    } else {
                        icon(
                            "arrow_large_right",
                            20.,
                            if disabled {
                                color("--text-subtle")
                            } else {
                                rgba(primary)
                            },
                        )
                        .into_any_element()
                    };
                    Some(
                        brutalist_button(
                            "cp26-save-btn",
                            primary,
                            btn_border,
                            btn_shadow,
                            false,
                            disabled,
                        )
                        .h(px(48.))
                        .px(px(16.))
                        .gap(px(8.))
                        .child(
                            div()
                                .font_family(super::ui_code_font())
                                .text_size(px(18.))
                                .line_height(px(24.))
                                .child(dc_intl::uppercase(cp_str("R3BPH+"))),
                        )
                        .child(trail)
                        .on_mouse_down(MouseButton::Left, advance_sound(cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_checkpoint_save(cx);
                            cx.stop_propagation();
                        }))
                        .into_any_element(),
                    )
                }
                CheckpointSlide::Summary => {
                    if cp.next_slide().is_some() {
                        Some(
                            brutalist_button(
                                "cp26-share-cta-btn",
                                primary,
                                btn_border,
                                btn_shadow,
                                true,
                                false,
                            )
                            .h(px(48.))
                            .px(px(16.))
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(super::ui_code_font())
                                    .text_size(px(18.))
                                    .line_height(px(24.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(dc_intl::uppercase(cp_str("RDE0Sc"))),
                            )
                            .child(icon("clips_share", 20., rgba(0x000000ff)))
                            .on_mouse_down(MouseButton::Left, advance_sound(cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.checkpoint_advance(cx);
                                cx.stop_propagation();
                            }))
                            .into_any_element(),
                        )
                    } else {
                        Some(make_done_btn(cx))
                    }
                }
                CheckpointSlide::Share => Some(make_done_btn(cx)),
                _ => cp.next_slide().map(|_| {
                    brutalist_button("cp26-next-btn", primary, btn_border, btn_shadow, false, false)
                        .size(px(48.))
                        .child(icon("arrow_large_right", 20., rgba(primary)))
                        .on_mouse_down(MouseButton::Left, advance_sound(cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.checkpoint_advance(cx);
                            cx.stop_propagation();
                        }))
                        .into_any_element()
                }),
            };
            div()
                .absolute()
                .bottom(px(32.))
                .right(px(32.))
                .children(right_btn)
        });

        // `.container_AJis7Y` is black; on Home and the stats screens the looping video fades in over it
        // (`ed` with `1437.js` `Jl`: 350ms ease-in-out from scale 1.02, instant under reduced motion).
        let backdrop = bg_video_visible(cp.slide).then(|| {
            let frame = self.checkpoint_backdrop_frame(cp, now_ms);
            let t = if reduced {
                1.0
            } else {
                Ease::EaseInOut.apply(
                    ((now_ms - self.checkpoint_backdrop_fade_start(cp)) / BG_VIDEO_FADE_MS).clamp(0.0, 1.0),
                ) as f32
            };
            div()
                .id("cp26-backdrop-video")
                .absolute()
                .inset_0()
                .posed(Pose {
                    scrim: t,
                    opacity: t,
                    scale: 1.02 - 0.02 * t,
                })
                .children(frame.map(|frame| {
                    img(ImageSource::Render(frame))
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                }))
        });

        let overlay = div()
            .id("checkpoint-2026-overlay")
            .posed(layer_pose)
            .absolute()
            .inset_0()
            .bg(rgba(0x000000ff))
            .occlude()
            // A press anywhere outside the sidekick box leaves it, so the arrows navigate again (`aX` skips keys
            // only while the textarea is the event target).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.leave_sidekick_box(cx);
                    cx.stop_propagation();
                }),
            )
            .children(backdrop)
            .child(
                div()
                    .id("cp26-content-layer")
                    .posed(content_pose)
                    .absolute()
                    .inset_0()
                    .child(slide_body),
            )
            .child(top_left_logo)
            .child(top_right_controls)
            .children(progress_bar)
            .children(bottom_left)
            .children(bottom_right);

        Some(deferred(overlay).with_priority(15).into_any_element())
    }

    /// Official `iV` (`.content_d6Z3Ps` grid `1fr auto 1fr`): the header centred in the middle row, the
    /// Start button 64px into the last row, and the three-column footer 32px from the bottom.
    fn render_slide_home(&self, _cp: &CheckpointState, cx: &mut Context<Self>) -> AnyElement {
        let username = self
            .stores
            .current_user
            .as_ref()
            .map(|u| {
                u.global_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&u.username)
                    .to_owned()
            })
            .unwrap_or_else(|| "friend".to_owned());
        let primary = CYAN_PRIMARY;
        let title_size = (self.viewport.0 * 0.11).min(144.);
        let (disclaimer, learn_more, disclaimer_tail) = hook_parts(cp_str("hcNhyq"));
        let header = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .text_center()
                    .text_color(rgba(primary))
                    .child(
                        div()
                            .font_family(super::nitro::NITRO_FONT)
                            .text_size(px(title_size))
                            .line_height(px(title_size))
                            .font_weight(FontWeight::BOLD)
                            .child(dc_intl::uppercase(cp_str("CdU/PF"))),
                    )
                    .child(
                        div()
                            .text_size(px(32.))
                            .line_height(px(40.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(cp_fmt("xhZ23b", &[("username", &username)])),
                    ),
            )
            // `.knickKnacks_d6Z3Ps`: the 200x44 slot of the Rive "Entry" artboard.
            .child(div().w(px(200.)).h(px(44.)));
        let start = brutalist_button(
            "cp26-home-start",
            primary,
            BTN_BORDER_DEFAULT,
            BTN_SHADOW_DEFAULT,
            false,
            false,
        )
        .mt(px(64.))
        .h(px(56.))
        .px(px(56.))
        .gap(px(8.))
        .child(icon("clips_play", 20., rgba(primary)))
        .child(
            div()
                .font_family(super::ui_code_font())
                .text_size(px(18.))
                .line_height(px(24.))
                .font_weight(FontWeight::NORMAL)
                .child(dc_intl::uppercase(cp_str("I0v0Qv"))),
        )
        .on_mouse_down(MouseButton::Left, advance_sound(cx))
        .on_click(cx.listener(|this, _, _, cx| {
            this.checkpoint_advance(cx);
            cx.stop_propagation();
        }));
        let footer = div()
            .absolute()
            .left(px(32.))
            .right(px(32.))
            .bottom(px(32.))
            .flex()
            .items_end()
            .gap(px(16.))
            .text_color(rgba(primary))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_x(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(disclaimer.trim_end().to_owned())
                    .children(learn_more.map(|text| {
                        div()
                            .id("cp26-learn-more")
                            .underline()
                            .cursor_pointer()
                            .child(text.to_owned())
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(CHECKPOINT_ARTICLE_URL);
                                cx.stop_propagation();
                            }))
                    }))
                    .when(!disclaimer_tail.trim().is_empty(), |d| {
                        d.child(disclaimer_tail.trim().to_owned())
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(cp_fmt("g476ZL", &[("name", "Exyl")])),
            );
        checkpoint_screen(self.viewport.0)
            .child(div().flex_1())
            .child(header)
            .child(div().flex_1().flex().flex_col().items_center().child(start))
            .child(footer)
            .into_any_element()
    }

    fn render_slide_unavailable(&self, cp: &CheckpointState) -> AnyElement {
        let msg = if cp.flow == CheckpointFlow::SharedData {
            cp_str("vcRnnQ")
        } else {
            cp_str("crKDpM")
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .px(px(64.))
            .child(
                div()
                    .font_family(crate::fonts::MUNRO_FONT)
                    .text_size(px(144.))
                    .line_height(px(144.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgba(CYAN_PRIMARY))
                    .child("2026"),
            )
            .child(
                div()
                    .max_w(px(640.))
                    .text_center()
                    .text_size(px(20.))
                    .line_height(px(28.))
                    .text_color(rgba(CHECKPOINT_WHITE))
                    .child(msg),
            )
            .into_any_element()
    }

    /// Official `id` (`.content_ZjlY6O`): a left-anchored block (max 400, gap 12) over the lab backdrop: the
    /// year in Munro 144px with the globe after it when there are no personal stats, then the paragraphs
    /// (heading-xl/medium, gap 32). Under full motion it fades in after 1800 ms over 1000 ms.
    fn render_slide_intro(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let primary = CYAN_PRIMARY;
        let no_stats = cp.flow == CheckpointFlow::NoSharedData;
        let globe_img = no_stats
            .then(|| self.apng_or_static_image("globe", now_ms))
            .flatten();
        let still = motion::reduced() || motion::is_frozen();
        let shown = if still { 1.0 } else { intro_fade(now_ms - cp.slide_enter_ms) };
        if let Some(next_ms) = intro_fade_next_frame_ms(cp.slide_enter_ms, now_ms, still)
            && motion::window_visible()
        {
            motion::keep_animating_here_from(next_ms);
        }
        let (vw, _) = self.viewport;
        let inner_w = vw - 2. * screen_inline_padding(vw);
        let subtitle = if no_stats { cp_str("Fyr+NW") } else { cp_str("7YmUVu") };
        let mut screen = checkpoint_screen(vw);
        for key in ["cp-lab:sky", "cp-lab:bg", "cp-lab:mg-light", "cp-lab:mg-bottom", "cp-lab:mg-top"] {
            if let Some(im) = self.images.get(key).cloned() {
                screen = screen.child(img(im).absolute().inset_0().size_full().object_fit(ObjectFit::Cover));
            }
        }
        screen
            .child(
                div()
                    .relative()
                    .self_start()
                    .ml(px((inner_w * 0.08).min(108.)))
                    .mt(px((1.0 - shown) * 12.))
                    .opacity(shown)
                    .max_w(px(400.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .text_color(rgba(primary))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .font_family(crate::fonts::MUNRO_FONT)
                            .text_size(px(144.))
                            .line_height(px(144.))
                            .font_weight(FontWeight::NORMAL)
                            .child("2026")
                            .when_some(globe_img, |d, im| {
                                d.child(img(im).h(px(108.)).w(px(108. * 256. / 190.)).object_fit(ObjectFit::Contain))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(32.))
                            .text_size(px(24.))
                            .line_height(px(32.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(subtitle)
                            .when(no_stats, |d| d.child(cp_str("2GRr6H"))),
                    ),
            )
            .into_any_element()
    }

    /// Official `nw`: the category label (`iy`) over the 32px sentence (`iT`), centred, max 686, gap 12.
    fn render_slide_bridge(&self, cp: &CheckpointState) -> AnyElement {
        let (icon_name, title, text) = match cp.slide {
            CheckpointSlide::VoiceIntro => ("mic", "/7XYsa", "X8/G/o"),
            CheckpointSlide::MessagesIntro => ("chat_bubble", "2BuyVC", "kF+Y3a"),
            CheckpointSlide::ServersIntro => ("discover_header_servers", "F0fkrh", "Xg82Gy"),
            CheckpointSlide::EmojiIntro => ("reaction", "ZTDCIv", "y8Sr8J"),
            _ => ("overlay_game_controller", "HM2fjf", "LQiFqJ"),
        };
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .max_w(px(686.))
                    .child(stat_label(icon_name, cp_str(title), CYAN_PRIMARY))
                    .child(stat_description(cp_str(text), CYAN_PRIMARY, true)),
            )
            .into_any_element()
    }

    /// Official `nz`: the voice loop as a full-bleed cover background (`.background_KCSazX`) under a centred
    /// column (`.content_KCSazX`, max 620, gap 12) of the stat (`.stat_KCSazX`, gap 4) and the sentence.
    fn render_slide_voice(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let bg_anim = self.apng_or_static_image("voice-bg", now_ms);
        let primary = CYAN_PRIMARY;
        let (label, number, text) = if cp.stats.has_voice() {
            let minutes = cp.stats.voice_minutes;
            let text = match top_percent(cp.stats.voice_percentile) {
                Some(p) => cp_fmt("RqXsIs", &[("percent", &p.to_string())]),
                None => cp_str("Y3poDW").to_owned(),
            };
            let number = stat_counter(minutes, cp.slide_enter_ms, now_ms, primary, 200.);
            (cp_str("3/T12E"), number, text)
        } else {
            let peak = format_peak_hour(cp.stats.global.voice_peak_hour_utc.unwrap_or(20));
            (cp_str("ZCwB8J"), stat_number_box(&peak, primary, 200.), cp_str("huiTne").to_owned())
        };
        checkpoint_screen(self.viewport.0)
            .when_some(bg_anim, |d, im| {
                d.child(img(im).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .max_w(px(620.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(stat_label("mic", label, primary))
                            .child(number),
                    )
                    .child(stat_description(&text, primary, true)),
            )
            .into_any_element()
    }

    /// Official `nc` / `rP` row (`.container_jZ6fSl`): the loop column (aspect 720/1108) beside the
    /// left-aligned copy (`.copy_jZ6fSl`, max 510, gap 12), gap `clamp(24px, 6vw, 96px)`.
    fn stat_loop_slide(
        &self,
        anim: Option<ImageSource>,
        label: gpui::Div,
        number: gpui::Div,
        text: &str,
    ) -> AnyElement {
        let (vw, vh) = self.viewport;
        let gap = (vw * 0.06).clamp(24., 96.);
        let row_w = (vw - 2. * screen_inline_padding(vw)).min(1200.);
        let loop_w = stat_loop_max_width(vh).min(row_w - gap - 320.).max(0.);
        checkpoint_screen(vw)
            .child(
                div()
                    .w_full()
                    .max_w(px(1200.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(gap))
                    .child(
                        div()
                            .flex_none()
                            .w(px(loop_w))
                            .h(px(loop_w * 1108. / 720.))
                            .when_some(anim, |d, im| {
                                d.child(img(im).size_full().object_fit(ObjectFit::Cover))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .max_w(px(510.))
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(div().flex().flex_col().gap(px(4.)).child(label).child(number))
                            .child(stat_description(text, CYAN_PRIMARY, false)),
                    ),
            )
            .into_any_element()
    }

    /// Official `nc`: `nn` (personal) or `ns` (global) beside the messages loop.
    fn render_slide_messages(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let anim_img = self.apng_or_static_image("messages", now_ms);
        let primary = CYAN_PRIMARY;
        let (label, number, text) = if cp.stats.has_messages() {
            let sent = cp.stats.messages_sent;
            let text = match top_percent(cp.stats.messages_percentile) {
                Some(p) => cp_fmt("TOMBAW", &[("percent", &p.to_string())]),
                None => cp_str("cYCqz8").to_owned(),
            };
            let number = stat_counter(sent, cp.slide_enter_ms, now_ms, primary, 200.);
            (cp_str("wWKySP"), number, text)
        } else {
            let words = cp.stats.global.words_sent.max(1);
            let text = cp_fmt(
                "bAxEs2",
                &[("numWords", &format_compact(words)), ("numCopies", &format_compact(words / 87_765))],
            );
            (cp_str("2BuyVC"), stat_number_box(&format_num(words), primary, 200.), text)
        };
        self.stat_loop_slide(anim_img, stat_label("chat_bubble", label, primary), number, &text)
    }

    /// Official guild icon (`nu`): the square icon, or the name's first letter when there is none.
    fn checkpoint_guild_icon(&self, g: &CheckpointGuild, size: f32) -> gpui::Div {
        let initial = g
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        div()
            .flex_none()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .bg(rgba(0x000000ff))
            .text_size(px(size * 0.4))
            .font_weight(FontWeight::BOLD)
            .text_color(rgba(CYAN_PRIMARY))
            .map(|d| match self.images.get(&format!("cp-guild:{}", g.id)).cloned() {
                Some(im) => d.child(img(im).size_full().object_fit(ObjectFit::Cover)),
                None => d.child(initial),
            })
    }

    /// Official `n_` card (`.guildCard_f4otTL`): rank tag and name (plus `nf` stats on the first) beside the
    /// icon, 100px or 140px for the first.
    fn checkpoint_guild_card(
        &self,
        g: &CheckpointGuild,
        rank: usize,
        stats: Option<(u64, u64)>,
    ) -> gpui::Div {
        let primary = CYAN_PRIMARY;
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .bg(rgba(CARD_SERVER_BG))
            .border_1()
            .border_color(rgba(primary))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .self_stretch()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(rank_tag(rank, primary))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .px(px(16.))
                            .pb(px(12.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(32.))
                                    .line_height(px(40.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgba(CHECKPOINT_WHITE))
                                    .child(g.name.clone()),
                            )
                            .children(stats.map(|(voice, messages)| guild_stats_row(voice, messages, primary))),
                    ),
            )
            .child(self.checkpoint_guild_icon(g, if stats.is_some() { 140. } else { 100. }))
    }

    /// Official `nA`: `nx` (personal: Favorite heading, the guilds as returned, stats on the first) or `ng`
    /// (global: globe heading, plain cards) in `.container_f4otTL`.
    fn render_slide_servers(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let primary = CYAN_PRIMARY;
        let personal = cp.stats.has_guilds();
        let guilds: &[CheckpointGuild] = if personal { &cp.stats.guilds } else { &cp.stats.global.guilds };
        let size = px(servers_title_size(cp_str("F0fkrh"), self.viewport.0));
        let title = display_title(cp_str("F0fkrh"), self.viewport.0, primary)
            .text_size(size)
            .line_height(size);
        let heading = if personal {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(stat_label("discover_header_servers", cp_str("Mb5E6r"), primary))
                .child(title)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(
                    self.apng_or_static_image("globe", now_ms)
                        .map(|im| img(im).w(px(112.)).h(px(84.)).object_fit(ObjectFit::Contain)),
                )
                .child(title)
        };
        let text = if personal { cp_str("IN1DaS") } else { cp_str("bhnqop") };
        let cards = guilds.iter().enumerate().map(|(i, g)| {
            let stats = (personal && i == 0).then_some((g.voice_minutes, g.messages));
            self.checkpoint_guild_card(g, i + 1, stats)
        });
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(1152.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(80.))
                    .child(
                        servers_column(cp_str("F0fkrh"))
                            .child(heading)
                            .child(stat_description(text, primary, false).max_w(px(510.))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .max_w(px(460.))
                            .flex()
                            .flex_col()
                            .gap(px(32.))
                            .children(cards),
                    ),
            )
            .into_any_element()
    }

    /// Official `nH` (`.container_mfjrmV`): the days counter and sentence on the left, the spotlight card
    /// (`.card_mfjrmV`: 360px icon, name and `nf` stats, zoom .75 at 700px or less) on the right.
    fn render_slide_top_server(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let Some(top) = cp.stats.guilds.first() else {
            return div().into_any_element();
        };
        let primary = CYAN_PRIMARY;
        let days = top.days.to_string();
        let text = match top_percent(top.days_percentile) {
            Some(p) => cp_fmt(
                "sIDTV1",
                &[
                    ("numDays", &days),
                    ("days", if top.days == 1 { "day" } else { "days" }),
                    ("percent", &p.to_string()),
                ],
            ),
            None => cp_fmt("nLCUQ4", &[("numDays", &days)]),
        };
        let zoom = if self.viewport.1 <= 700. { 0.75 } else { 1.0 };
        let card = div()
            .flex()
            .flex_col()
            .gap(px(24. * zoom))
            .w(px(360. * zoom))
            .bg(rgba(CARD_SERVER_BG))
            .border_1()
            .border_color(rgba(primary))
            .child(self.checkpoint_guild_icon(top, 360. * zoom))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16. * zoom))
                    .px(px(24. * zoom))
                    .pb(px(24. * zoom))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(32. * zoom))
                            .line_height(px(40. * zoom))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(CHECKPOINT_WHITE))
                            .child(top.name.clone()),
                    )
                    .child(guild_stats_row(top.voice_minutes, top.messages, primary)),
            );
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(1152.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(80.))
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(510.))
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(stat_label("discover_header_servers", cp_str("M+a+t1"), primary))
                                    .child(stat_counter(top.days, cp.slide_enter_ms, now_ms, primary, 200.)),
                            )
                            .child(stat_description(&text, primary, false)),
                    )
                    .child(div().flex_1().max_w(px(460.)).flex().justify_center().child(card)),
            )
            .into_any_element()
    }

    fn render_slide_emoji(
        &self,
        cp: &CheckpointState,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let personal = cp.stats.has_emojis();
        let emojis: &[CheckpointEmoji] = if personal {
            &cp.stats.emojis
        } else {
            &cp.stats.global.emojis
        };
        let active_idx = cp.active_emoji_idx.min(emojis.len().saturating_sub(1));
        let active = emojis.get(active_idx);
        let active_img = active
            .and_then(|e| self.images.get(&checkpoint_emoji_key(e)).cloned())
            .map(ImageSource::Image);
        let active_unicode = active
            .filter(|e| e.id.is_none())
            .map(|e| e.name.clone())
            .unwrap_or_default();
        // The cube's face texture for the active emoji, made once its picture is here.
        let face_key = active.and_then(checkpoint_emoji_picture_key);
        let face_texture = self
            .checkpoint_cube_face
            .as_ref()
            .filter(|(key, _)| Some(key) == face_key.as_ref())
            .and_then(|(_, face)| face.clone());
        if let Some(key) = face_key
            && self.checkpoint_cube_face.as_ref().is_none_or(|(k, _)| *k != key)
            && self.images.get(&key).is_some()
        {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = this.update(cx, |root, cx| root.prepare_cube_face(key, cx));
            });
        }

        let primary = CYAN_PRIMARY;
        let (number, text) = if personal {
            let text = match top_percent(cp.stats.emojis_percentile) {
                Some(p) => cp_fmt("o7vDrk", &[("percent", &p.to_string())]),
                None => cp_str("NFptic").to_owned(),
            };
            (stat_counter(cp.stats.emojis_sent, cp.slide_enter_ms, now_ms, primary, 200.), text)
        } else {
            let total = cp.stats.global.emojis_sent.max(1);
            (
                stat_number_box(&format_num(total), primary, 200.),
                cp_fmt("660/Rr", &[("numEmojis", &format_compact(total))]),
            )
        };

        let cube = div()
            .id("cp26-emoji-cube")
            .touch_drag()
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, _| {
                    if let Some(cp) = this.checkpoint_2026.as_mut() {
                        cp.cube_drag_origin =
                            Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some(cp) = this.checkpoint_2026.as_mut()
                    && let Some((ox, oy)) = cp.cube_drag_origin
                {
                    let dx = f32::from(ev.position.x) - ox;
                    let dy = f32::from(ev.position.y) - oy;
                    cp.cube_yaw_offset += (dx as f64) * 0.012;
                    cp.cube_pitch_offset += (dy as f64) * 0.012;
                    cp.cube_drag_origin =
                        Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    // The overlay is part of the main view: redraw it without waking every region under it.
                    super::regions::wake_main(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    if let Some(cp) = this.checkpoint_2026.as_mut() {
                        cp.cube_drag_origin = None;
                    }
                }),
            )
            .child(emoji_cube_canvas(
                now_ms,
                cp.cube_yaw_offset,
                cp.cube_pitch_offset,
                active_unicode,
                active_img,
                face_texture,
                motion::reduced(),
            ));

        // Official `rf` chips: the emoji (28x28) then the bare rank in mono 20/20 bold on black with a 1px
        // primary border and a 4px #1482A7 hard shadow that the selected chip loses.
        let chips = emojis.iter().enumerate().map(|(i, e)| {
            let selected = i == active_idx;
            let e_img = self.images.get(&checkpoint_emoji_key(e)).cloned();
            div()
                .id(SharedString::from(format!("cp26-emoji-pill-{i}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .py(px(6.))
                .px(px(8.))
                .bg(rgba(0x000000ff))
                .border_1()
                .border_color(rgba(primary))
                .cursor_pointer()
                .when(!selected, |d| {
                    d.shadow(vec![BoxShadow {
                        color: rgba(BTN_BORDER_DEFAULT).into(),
                        offset: point(px(4.), px(4.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .when(selected, |d| d.ml(px(4.)).mt(px(4.)).mr(px(-4.)).mb(px(-4.)))
                .map(|d| match e_img {
                    Some(im) => d.child(img(im).size(px(28.)).object_fit(ObjectFit::Contain)),
                    None => d.child(
                        div()
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(22.))
                            .child(e.name.clone()),
                    ),
                })
                .child(
                    div()
                        .font_family(super::ui_code_font())
                        .text_size(px(20.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(primary))
                        .child((i + 1).to_string()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(cp) = this.checkpoint_2026.as_mut() {
                        cp.active_emoji_idx = i;
                        this.play_checkpoint_sfx(AUDIO_SFX_SELECT);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
        });

        // `.cube_XsJs9t` (max `min(546px, 100vh - 2 * 88px)`) beside `.copy_XsJs9t` (max 510, gap 12).
        let (vw, vh) = self.viewport;
        checkpoint_screen(vw)
            .child(
                div()
                    .w_full()
                    .max_w(px(1200.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px((vw * 0.06).clamp(24., 96.)))
                    .child(div().flex_none().max_w(px((vh - 176.).clamp(0., 546.))).child(cube))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .max_w(px(510.))
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(stat_label("reaction", cp_str("ZTDCIv"), primary))
                                    .child(number),
                            )
                            .child(stat_description(&text, primary, false))
                            .child(div().mt(px(20.)).flex().flex_wrap().gap(px(16.)).children(chips)),
                    ),
            )
            .into_any_element()
    }

    /// Official `r3` game card (`.game_M5fVqw`): the art inside the `r$` frame with the `rV` rank tag at its
    /// top-left, then the name (heading-xl/medium, one line) and the label (mono 24/24 bold, uppercase).
    fn checkpoint_game_card(
        &self,
        g: &CheckpointGame,
        rank: Option<usize>,
        label: String,
        first: bool,
        global: bool,
    ) -> AnyElement {
        let primary = CYAN_PRIMARY;
        let (art_w, art_h) = game_art_size(first, self.viewport.1);
        let cover = self.images.get(&format!("cp-game:{}", g.id)).cloned();
        let card_w = art_w + 12. + if global { 80. } else { 0. };
        div()
            .flex_none()
            .w(px(card_w))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div().h(px(art_h + 12.)).child(
                    div()
                        .relative()
                        .w(px(art_w))
                        .h(px(art_h))
                        .map(|d| match cover {
                            Some(im) => d.child(
                                img(im)
                                    .absolute()
                                    .top(px(-1.))
                                    .left(px(-1.))
                                    .w(px(art_w + 2.))
                                    .h(px(art_h + 2.))
                                    .object_fit(ObjectFit::Cover),
                            ),
                            None => d.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(rgba(0x000000ff))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon("overlay_game_controller", 32., rgba(primary))),
                            ),
                        })
                        .child(game_frame(first, primary))
                        .children(rank.map(|n| rank_tag(n, primary).absolute().top(px(-1.)).left(px(-1.)))),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(global, |d| d.pr(px(16.)))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(24.))
                            .line_height(px(32.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(CHECKPOINT_WHITE))
                            .child(g.name.clone()),
                    )
                    .child(
                        div()
                            .font_family(super::ui_code_font())
                            .text_size(px(24.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgba(primary))
                            .child(dc_intl::uppercase(&label)),
                    ),
            )
            .into_any_element()
    }

    /// Official `ni`: `nt` (personal: counter header, every game as a ranked card with its session count)
    /// or `na` (global: globe header, one card per list) in `.container_eVi7eB`.
    fn render_slide_games(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let primary = CYAN_PRIMARY;
        let short = self.viewport.1 <= 800.;
        let personal = cp.stats.has_games();
        let (header, cards): (gpui::Div, Vec<AnyElement>) = if personal {
            let text = match top_percent(cp.stats.games_percentile) {
                Some(p) => cp_fmt("hc0/yJ", &[("percent", &p.to_string())]),
                None => cp_fmt("aJMJ6b", &[("numGames", &cp.stats.total_games_played.to_string())]),
            };
            let header = div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(px(20.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(stat_label("overlay_game_controller", cp_str("HM2fjf"), primary))
                        .child(stat_counter(
                            cp.stats.total_games_played,
                            cp.slide_enter_ms,
                            now_ms,
                            primary,
                            if short { 160. } else { 200. },
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(280.))
                        .max_w(px(433.))
                        .pb(px(30.))
                        .child(stat_description(&text, primary, false)),
                );
            let cards = cp
                .stats
                .games
                .iter()
                .enumerate()
                .map(|(i, g)| self.checkpoint_game_card(g, Some(i + 1), format_num(g.sessions), i == 0, false))
                .collect();
            (header, cards)
        } else {
            let header = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(40.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .children(
                            self.apng_or_static_image("globe", now_ms)
                                .map(|im| img(im).w(px(128.)).h(px(96.)).object_fit(ObjectFit::Contain)),
                        )
                        .child(display_title(cp_str("qbCgI7"), self.viewport.0, primary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(280.))
                        .max_w(px(461.))
                        .child(stat_description(cp_str("0oDeiM"), primary, false)),
                );
            let lists = [
                ("b4s18j", cp.stats.global.games_popular.as_ref()),
                ("DcxpNj", cp.stats.global.games_new.as_ref()),
                ("OAUTki", cp.stats.global.games_indie.as_ref()),
                ("M1L00s", cp.stats.global.games_watched.as_ref()),
            ];
            let cards = lists
                .into_iter()
                .filter_map(|(label, g)| {
                    g.map(|g| self.checkpoint_game_card(g, None, cp_str(label).to_owned(), false, true))
                })
                .collect();
            (header, cards)
        };
        let games = div()
            .id("cp26-games-list")
            .self_stretch()
            .flex()
            .p(px(2.))
            .map(|d| {
                if personal {
                    d.items_end().gap(px(40.)).overflow_x_scroll()
                } else {
                    d.items_start().flex_wrap().gap_x(px(16.)).gap_y(px(40.))
                }
            })
            .children(cards);
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(1164.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(if !personal {
                        72.
                    } else if short {
                        32.
                    } else {
                        56.
                    }))
                    .when(!personal, |d| d.py(px(24.)))
                    .child(header)
                    .child(games),
            )
            .into_any_element()
    }

    /// Official `rP`: `rk` (personal, CalendarIcon + 4N5p4D) or `rD` (global) beside the game time loop.
    fn render_slide_game_time(&self, cp: &CheckpointState, now_ms: f64) -> AnyElement {
        let anim_img = self.apng_or_static_image("gametime", now_ms);
        let primary = CYAN_PRIMARY;
        let (label, number, text) = if cp.stats.has_game_time() {
            let days = cp.stats.total_days_played;
            let text = match top_percent(cp.stats.days_played_percentile) {
                Some(p) => cp_fmt("4FXB/m", &[("percent", &p.to_string())]),
                None => cp_fmt("iCKjh6", &[("numDays", &days.to_string())]),
            };
            let number = stat_counter(days, cp.slide_enter_ms, now_ms, primary, 200.);
            (cp_str("4N5p4D"), number, text)
        } else {
            let users = cp.stats.global.users_played_every_day;
            (
                cp_str("dx4+NI"),
                stat_number_box(&format_num(users), primary, 200.),
                cp_str("7nfXWu").to_owned(),
            )
        };
        self.stat_loop_slide(anim_img, stat_label("field_calendar", label, primary), number, &text)
    }

    /// Official `rR` (`.content_Gv2-5Z.transition_Gv2-5Z`, max 686): the 32px sentence alone.
    fn render_slide_squad_transition(&self) -> AnyElement {
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(686.))
                    .child(stat_description(cp_str("6RSp5q"), CYAN_PRIMARY, true)),
            )
            .into_any_element()
    }

    /// Official `rO` header (`.header_Gv2-5Z`, gap 12): FriendsIcon + "Your Discord" over the display-lg
    /// title (gap 8), then the 32px sentence.
    fn squad_header(&self, title: &str, text: &str) -> gpui::Div {
        let primary = CYAN_PRIMARY;
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .text_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .child(stat_label("home_friends", cp_str("ZQakPR"), primary))
                    .child(
                        div()
                            .font_family(super::nitro::NITRO_FONT)
                            .text_size(px(44.))
                            .line_height(px(44.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgba(primary))
                            .child(dc_intl::uppercase(title)),
                    ),
            )
            .child(stat_description(text, primary, true))
    }

    /// Official `rT`: the Rive scene's avatars behind the text layer of the route, the layer it replaced fading
    /// out over it (`ed` keeps the old children while it leaves; `inert`, so it takes no clicks).
    fn render_squad_screens(
        &self,
        cp: &CheckpointState,
        now_ms: f64,
        reduced: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let elapsed = now_ms - cp.slide_enter_ms;
        let (shown, leaving) = squad_layer_opacity(cp.route_before, cp.slide, elapsed, reduced);
        if let Some(next_ms) =
            squad_next_frame_ms(cp.route_before, cp.slide, cp.slide_enter_ms, now_ms, reduced)
            && motion::window_visible()
        {
            motion::keep_animating_here_from(next_ms);
        }
        let body_of = |layer: SquadLayer, root: &Self, cx: &mut Context<Self>| match layer {
            SquadLayer::Transition => root.render_slide_squad_transition(),
            SquadLayer::Squad => root.render_slide_squad(),
            SquadLayer::Sidekick => root.render_slide_sidekick(cp, cx),
        };
        let outgoing = squad_layer(cp.route_before)
            .filter(|_| leaving > 0.)
            .map(|before| {
                let body = body_of(before, self, cx);
                div()
                    .absolute()
                    .inset_0()
                    .opacity(leaving)
                    .child(body)
                    .child(div().id("cp26-squad-leaving").absolute().inset_0().occlude())
            });
        let current = squad_layer(cp.slide).filter(|_| shown > 0.).map(|current| {
            let body = body_of(current, self, cx);
            div().absolute().inset_0().opacity(shown).child(body)
        });
        div()
            .relative()
            .size_full()
            .children(self.render_squad_avatars(cp, elapsed, reduced, cx))
            .children(outgoing)
            .children(current)
            .into_any_element()
    }

    /// The avatars of the `rT` Rive scene, drawn as elements where the scene's timelines put them: the trio of
    /// "Friends 01 Rotation" on the squad, the "Sidekick" pair and its connector on the sidekick routes, each group
    /// turned, scaled and faded as a whole and each avatar shown once "Friends Entry" reaches it. Each is a 120-unit circle at scale
    /// 1.25 with a black 2-unit stroke over the primary fill (`rC`) and a 70% black copy 10 units down and right;
    /// the name tag (`Username` artboard, 18-unit uppercase name on the primary fill) starts 27 units right and 35
    /// down from the centre. The avatars turn back against their group, so they and their tags stay upright. The
    /// current user has no tag.
    fn render_squad_avatars(
        &self,
        cp: &CheckpointState,
        elapsed_ms: f64,
        reduced: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let me = self.stores.current_user.as_ref();
        // The scene binds every avatar when it mounts, so the pair's are loaded before the pair enters.
        for pair in [false, true] {
            for avatar in squad_avatars(&cp.stats, me, pair) {
                let (key, url) = super::avatar_source_at(&avatar.user, SQUAD_AVATAR_PX);
                if self.images.get(&key).is_none() {
                    self.want_image(key, url, cx);
                }
            }
        }
        let pose = squad_pose(cp.route_before, cp.slide, elapsed_ms, reduced).filter(|pose| pose.opacity > 0.)?;
        let avatars = squad_avatars(&cp.stats, me, pose.pair);
        let (vw, vh) = (self.viewport.0, self.viewport.1);
        let fit = (vw / SQUAD_ARTBOARD.0).min(vh / SQUAD_ARTBOARD.1);
        let scale = pose.scale as f32 * fit;
        let unit = SQUAD_AVATAR_SCALE * scale;
        let side = SQUAD_AVATAR_UNITS * unit;
        let (sin, cos) = (pose.angle as f32).sin_cos();
        let place = move |(x, y): (f32, f32)| (vw / 2. + (cos * x - sin * y) * scale, vh / 2. + (sin * x + cos * y) * scale);
        let primary = CYAN_PRIMARY;
        let trim = if pose.pair { squad_connector_trim(pose.entry_ms) as f32 } else { 0. };
        let connector = (trim > 0.).then(|| {
            let (from_x, from_y) = SQUAD_CONNECTOR_FROM;
            let ends = [place((from_x, from_y)), place((from_x - SQUAD_CONNECTOR_LEN * trim, from_y))];
            let width = SQUAD_CONNECTOR_WIDTH * scale;
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let at = |(x, y): (f32, f32)| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                    let mut line = PathBuilder::stroke(px(width));
                    line.move_to(at(ends[0]));
                    line.line_to(at(ends[1]));
                    if let Ok(path) = line.build() {
                        window.paint_path(path, rgba(primary));
                    }
                    // Round caps: a disc of the stroke's width at each end.
                    let radius = px(width / 2.);
                    for end in ends.map(at) {
                        let disc = gpui::Bounds::new(
                            point(end.x - radius, end.y - radius),
                            gpui::size(radius * 2., radius * 2.),
                        );
                        window.paint_quad(gpui::fill(disc, rgba(primary)).corner_radii(radius));
                    }
                },
            )
            .absolute()
            .inset_0()
        });
        let shown = avatars.into_iter().filter(|avatar| pose.entry_ms >= avatar.shows_ms);
        let layer = div().absolute().inset_0().opacity(pose.opacity as f32).children(connector).children(shown.map(|avatar| {
            let picture = self.images.get(&super::avatar_source_at(&avatar.user, SQUAD_AVATAR_PX).0).cloned();
            let centre = place(avatar.at);
            div()
                .absolute()
                .left(px(centre.0 - side / 2.))
                .top(px(centre.1 - side / 2.))
                .size(px(side))
                .child(
                    div()
                        .absolute()
                        .left(px(10. * unit))
                        .top(px(10. * unit))
                        .size(px(side))
                        .rounded_full()
                        .bg(rgba(0x000000b3)),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgba(primary))
                        .children(picture.map(|picture| img(picture).size_full().rounded_full())),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_full()
                        .border(px(2. * unit))
                        .border_color(rgba(0x000000ff)),
                )
                .children(avatar.tag.map(|label| {
                    div()
                        .absolute()
                        .left(px(side / 2. + 27. * unit))
                        .top(px(side / 2. + 35. * unit))
                        .max_w(px(240. * unit))
                        .px(px(8. * unit))
                        .py(px(2. * unit))
                        .bg(rgba(primary))
                        .border(px(1.75 * unit))
                        .border_color(rgba(0x000000ff))
                        .shadow(vec![BoxShadow {
                            color: rgba(0x0000006b).into(),
                            offset: point(px(7. * unit), px(7. * unit)),
                            blur_radius: px(0.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .font_family(crate::fonts::MUNRO_FONT)
                        .text_size(px(18. * unit))
                        .line_height(px(24.85 * unit))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_color(rgba(0x000000ff))
                        .child(label)
                }))
        }));
        Some(layer)
    }

    /// Official `rT` Squad layer (`.content_Gv2-5Z`, max 570): the header; the names are only in a visually
    /// hidden list there, the scene draws them on the avatars.
    fn render_slide_squad(&self) -> AnyElement {
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(570.))
                    .child(self.squad_header(cp_str("OzY5Ns"), cp_str("EqdLDd"))),
            )
            .into_any_element()
    }

    /// Official `rT` Sidekick layer (`.sidekick_Gv2-5Z`, gap 56): header and `rM` stats (Munro 40/32), then
    /// the `ry` message box when the sidekick can be messaged.
    fn render_slide_sidekick(&self, cp: &CheckpointState, cx: &mut Context<Self>) -> AnyElement {
        let Some(sk) = &cp.stats.sidekick else {
            return div().into_any_element();
        };
        let primary = CYAN_PRIMARY;
        let stat = |icon_name: &str, value: u64| {
            div()
                .flex()
                .items_end()
                .gap(px(8.))
                .text_color(rgba(primary))
                .child(icon(icon_name, 24., rgba(primary)))
                .child(
                    div()
                        .font_family(crate::fonts::MUNRO_FONT)
                        .text_size(px(40.))
                        .line_height(px(32.))
                        .font_weight(FontWeight::NORMAL)
                        .child(format_num(value)),
                )
        };
        let details = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(24.))
            .child(self.squad_header(cp_str("+uwOHt"), cp_str("/ctmGw")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(40.))
                    .child(stat("chat_bubble", sk.messages))
                    .child(stat("mic", sk.voice_minutes)),
            );
        let message_box = self.can_dm_sidekick(&sk.user.id).then(|| {
            let trimmed_len = cp.sidekick_text.trim().chars().count();
            let can_send = trimmed_len > 0
                && trimmed_len <= SIDEKICK_MAX_CHARS
                && !cp.sidekick_dm_sent
                && !cp.sidekick_dm_sending;
            let disabled_input = cp.sidekick_dm_sent || cp.sidekick_dm_sending;
            let placeholder = if cp.sidekick_dm_sent {
                cp_str("fjcCk5").to_owned()
            } else {
                cp_fmt("0ZQw/X", &[("name", sk.user.display_name())])
            };
            div()
                .w_full()
                .max_w(px(420.))
                .min_h(px(96.))
                .p(px(12.))
                .bg(rgba(0x000000ff))
                .border_2()
                .border_color(rgba(primary))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .id("cp26-sidekick-input")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex_1()
                        .min_w(px(0.))
                        .when(!disabled_input, |el| el.cursor_text())
                        .text_size(px(16.))
                        .line_height(px(19.2))
                        .text_color(rgba(if cp.sidekick_text.is_empty() {
                            CHECKPOINT_WHITE
                        } else {
                            primary
                        }))
                        .child(if cp.sidekick_text.is_empty() {
                            placeholder
                        } else if cp.sidekick_editing && !disabled_input {
                            format!("{}|", cp.sidekick_text)
                        } else {
                            cp.sidekick_text.clone()
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(cp) = this.checkpoint_2026.as_mut()
                                && !cp.sidekick_dm_sent
                                && !cp.sidekick_dm_sending
                            {
                                cp.sidekick_editing = true;
                                cx.notify();
                            }
                            cx.stop_propagation();
                        })),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(12.))
                        // `ry` GiftIcon button: Send a Gift for the sidekick (`rg.A` with `giftRecipient`).
                        .child(
                            div()
                                .id("cp26-sidekick-gift")
                                .debug_selector(|| "cp26-sidekick-gift".into())
                                .aria_label(SharedString::from(sidekick_gift_label()))
                                .flex()
                                .cursor_pointer()
                                .child(icon("gift", 20., rgba(primary)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_sidekick_gift(cx);
                                    cx.stop_propagation();
                                })),
                        )
                        .child(
                            div()
                                .id("cp26-sidekick-send")
                                .flex()
                                .when(can_send, |d| d.cursor_pointer())
                                .when(!can_send, |d| d.opacity(0.5))
                                .child(icon("send_message", 20., rgba(primary)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.send_sidekick_dm(cx);
                                    cx.stop_propagation();
                                })),
                        ),
                )
        });
        checkpoint_screen(self.viewport.0)
            .child(
                div()
                    .w_full()
                    .max_w(px(570.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(56.))
                    .child(details)
                    .children(message_box),
            )
            .into_any_element()
    }

    /// Official Character Builder & Finalize Lab (`tU`, `tX`, `ag`, `am`, `616090.css`).
    /// Picker is on the LEFT (`padding-left: max(32px, 10%)`), Lab backdrop + Character is on the RIGHT!
    fn render_slide_lab(
        &self,
        cp: &CheckpointState,
        now_ms: f64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_finalize = cp.slide == CheckpointSlide::FinalizeCharacter;
        let active_tab = cp.slide.trait_tab().unwrap_or(cp.active_finalize_tab);
        let opts = options_for_tab(active_tab, cp.traits.outfit);
        let selected_id = cp.traits.get(active_tab);

        let (earned_count, total_count) = lab_earned_counts(active_tab, &opts, &cp.stats, cp.has_nitro);

        let focused_opt = cp
            .hovered_trait_id
            .and_then(|hid| opts.iter().copied().find(|o| o.id == hid))
            .or_else(|| opts.iter().copied().find(|o| o.id == selected_id))
            .or_else(|| opts.first().copied());

        // Finalize tab strip: BASE, COLORWAY, OUTFIT, MORE > dropdown (`503235.js` `IS`, `kB`).
        let finalize_tabs = is_finalize.then(|| {
            let more_selected = TraitTab::MORE.contains(&active_tab);
            let more_label = if more_selected {
                active_tab.label()
            } else {
                cp_str("iXpQc+")
            };
            div()
                .relative()
                .flex()
                .items_center()
                .gap(px(16.))
                .children(TraitTab::PRIMARY.into_iter().map(|tab| {
                    let on = tab == active_tab;
                    finalize_tab(SharedString::from(format!("cp26-tab-{}", tab.kind_key())), on)
                        .child(dc_intl::uppercase(tab.label()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                            cp.active_finalize_tab = tab;
                            cp.more_dropdown_open = false;
                            cp.hovered_trait_id = None;
                            this.request_checkpoint_assets(cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }))
                }))
                .child(
                    finalize_tab("cp26-tab-more", more_selected)
                    .gap(px(4.))
                    .child(dc_intl::uppercase(more_label))
                    .child(icon(
                        "bot_chevron_small_right",
                        16.,
                        rgba(if more_selected { CYAN_PRIMARY } else { 0x000000ff }),
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                            cp.more_dropdown_open = !cp.more_dropdown_open;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    })),
                )
                .when(cp.more_dropdown_open, |d| {
                    d.child(
                        div()
                            .id("cp26-more-dropdown")
                            .absolute()
                            .top(px(40.))
                            .right_0()
                            .w(px(164.))
                            .bg(rgba(0x000000f2))
                            .border_2()
                            .border_color(rgba(BTN_BORDER_DEFAULT))
                            .shadow(vec![BoxShadow {
                                color: rgba(BTN_SHADOW_DEFAULT).into(),
                                offset: point(px(4.), px(4.)),
                                blur_radius: px(0.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .flex()
                            .flex_col()
                            .children(TraitTab::MORE.into_iter().map(|tab| {
                                let on = tab == active_tab;
                                div()
                                    .id(SharedString::from(format!("cp26-more-{}", tab.kind_key())))
                                    .h(px(34.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .bg(rgba(if on { CYAN_PRIMARY } else { 0x00000000 }))
                                    .text_color(rgba(if on { 0x000000ff } else { CYAN_PRIMARY }))
                                    .hover(|s| s.bg(rgba(0x34e2f133)))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(dc_intl::uppercase(tab.label())),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                                            cp.active_finalize_tab = tab;
                                            cp.more_dropdown_open = false;
                                            cp.hovered_trait_id = None;
                                            this.request_checkpoint_assets(cx);
                                            cx.notify();
                                        }
                                        cx.stop_propagation();
                                    }))
                            })),
                    )
                })
        });

        // Sharp 72x80 trait tiles (`gap: 12px`) with top-left rarity triangle / Nitro icon (`616090.css`).
        let kind = active_tab.kind_key();
        let tiles = opts.iter().map(|&opt| {
            let status = trait_status(active_tab, opt, &cp.stats, cp.has_nitro);
            let is_selected = opt.id == selected_id
                || (active_tab == TraitTab::Outfit
                    && opt.id != 0
                    && OUTFITS
                        .iter()
                        .find(|o| o.id == selected_id)
                        .map(|o| o.outfit_group == opt.outfit_group)
                        .unwrap_or(false));
            let dimmed = matches!(status, TraitStatus::Locked | TraitStatus::NitroLocked);
            let tile_key = thumb_key(kind, opt.id);
            let thumb = self.images.get(&tile_key).cloned();
            // A locked tile draws its `saturate(.3)` copy, made once the thumbnail is here; greyed until then.
            let dimmed_copy = dimmed.then(|| self.checkpoint_dimmed_thumbs.get(&tile_key).cloned());
            if let Some(None) = dimmed_copy
                && thumb.is_some()
            {
                let this = cx.weak_entity();
                let key = tile_key.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |root, cx| root.dim_checkpoint_thumb(key, cx));
                });
            }
            let dimmed_copy = dimmed_copy.flatten().flatten();
            let opt_id = opt.id;

            let badge: Option<AnyElement> = if !active_tab.shows_rarity_badge() {
                None
            } else {
                match opt.rarity {
                    Some(Rarity::Nitro) => Some(
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(px(4.))
                            .child(icon("nitro_wheel", 14., rgba(Rarity::Nitro.color_rgba())))
                            .into_any_element(),
                    ),
                    // `.rarity_1lwQ1X`: an 8px triangle, `clip-path: polygon(0 0, 100% 0, 0 100%)`.
                    Some(r) => Some(
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(px(4.))
                            .size(px(8.))
                            .child(chamfered_fill(rgba(r.color_rgba()), ChamferCorner::BottomRightTriangle))
                            .into_any_element(),
                    ),
                    None => None,
                }
            };

            div()
                .id(SharedString::from(format!("cp26-tile-{kind}-{opt_id}")))
                .relative()
                .w(px(72.))
                .h(px(80.))
                .bg(rgba(if is_selected { 0x0b3640ff } else { LAB_TILE_BG }))
                .border_2()
                .border_color(rgba(if is_selected {
                    CYAN_PRIMARY
                } else {
                    0x34e2f144
                }))
                .when(is_selected, |d| {
                    d.shadow(vec![BoxShadow {
                        color: rgba(BTN_SHADOW_DEFAULT).into(),
                        offset: point(px(3.), px(3.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .when(dimmed, |d| d.opacity(0.4))
                .when(status != TraitStatus::Locked, |d| d.cursor_pointer())
                .flex()
                .items_center()
                .justify_center()
                .p(px(4.))
                .when_some(thumb, |d, im| {
                    let (picture, grey) = match dimmed_copy {
                        Some(copy) => (ImageSource::Render(copy), false),
                        None => (ImageSource::from(im), dimmed),
                    };
                    d.child(
                        div()
                            .absolute()
                            .top(px(4.))
                            .left(px(4.))
                            .right(px(4.))
                            .bottom(px(4.))
                            .child(img(picture).size_full().object_fit(ObjectFit::Contain).grayscale(grey)),
                    )
                })
                .when(self.images.get(&thumb_key(kind, opt.id)).is_none(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .text_center()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0xffffffff))
                            .child(opt.display_name()),
                    )
                })
                .children(badge)
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    if let Some(cp) = this.checkpoint_2026.as_mut() {
                        cp.hovered_trait_id = if *inside { Some(opt_id) } else { None };
                        if *inside {
                            this.play_checkpoint_sfx(AUDIO_SFX_HOVER);
                        }
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if status == TraitStatus::Locked {
                        return;
                    }
                    if let Some(cp) = this.checkpoint_2026.as_mut() {
                        cp.traits.set(active_tab, opt_id);
                        this.play_checkpoint_sfx(AUDIO_SFX_SELECT);
                        this.request_checkpoint_assets(cx);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
        });

        // Bottom 116px details box (`616090.css`).
        let details_box = {
            let (title, rarity_pill, desc) = if active_tab == TraitTab::OutfitColor && opts.is_empty() {
                (
                    cp_str("zsYYN1").to_owned(),
                    None,
                    cp_str("BkuqWx").to_owned(),
                )
            } else if let Some(opt) = focused_opt {
                let status = trait_status(active_tab, opt, &cp.stats, cp.has_nitro);
                let title = if active_tab == TraitTab::OutfitColor {
                    if let Some(group_name) = outfit_group_display_name(opt.id) {
                        format!("{} / {group_name}", opt.display_name())
                    } else {
                        opt.display_name().to_owned()
                    }
                } else {
                    opt.display_name().to_owned()
                };
                // Official `tq` badge: the rarity name only.
                let pill = opt
                    .rarity
                    .filter(|_| active_tab.shows_rarity_badge())
                    .map(|r| (r.color_rgba(), cp_str(r.label_key()).to_owned()));
                (title, pill, trait_description(active_tab, opt, status))
            } else {
                (String::new(), None, String::new())
            };

            div()
                .h(px(116.))
                .pt(px(16.))
                .pb(px(16.))
                .pl(px(16.))
                .pr(px(40.))
                .bg(rgba(0x00000099))
                .border_1()
                .border_color(rgba(0x34e2f155))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color("--text-strong"))
                                .child(title),
                        )
                        .when_some(rarity_pill, |d, (col, lbl)| {
                            d.child(
                                div()
                                    .px(px(8.))
                                    .py(px(3.))
                                    .bg(rgba(col))
                                    .font_family(super::ui_code_font())
                                    .text_size(px(14.))
                                    .line_height(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgba(0x000000ff))
                                    .child(dc_intl::uppercase(&lbl)),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color("--text-subtle"))
                        .child(desc),
                )
        };

        // Beam-out animation on character during Save (`750ms`).
        let beam_p = cp
            .beam_out_started_ms
            .map(|start| ((now_ms - start) / BEAM_OUT_MS).clamp(0.0, 1.0) as f32)
            .unwrap_or(0.0);

        // Lab Night backdrop layers behind the character on the RIGHT (`323692.js` `e_`).
        let lab_layers = [
            "cp-lab:sky",
            "cp-lab:bg",
            "cp-lab:mg-light",
            "cp-lab:mg-bottom",
            "cp-lab:mg-top",
            "cp-lab:shadow",
        ];
        let mut right_stage = div()
            .relative()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden();

        for lk in lab_layers {
            if let Some(im) = self.images.get(lk).cloned() {
                right_stage = right_stage.child(
                    img(im)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                );
            }
        }
        right_stage = right_stage
            .child(
                div()
                    .relative()
                    .opacity((1.0 - beam_p * 0.95).clamp(0.05, 1.0))
                    .when(beam_p > 0.0 && !motion::reduced(), |d| {
                        d.mt(px(-beam_p * 120.0))
                    })
                    .child(self.render_character_stack(&cp.traits, 380.0)),
            )
            .when(beam_p > 0.0, |d| {
                d.child(
                    div()
                        .absolute()
                        .w(px((1.0 - beam_p * 0.7) * 140.0))
                        .h_full()
                        .bg(rgba(0x34e2f166))
                        .opacity(1.0 - beam_p),
                )
            });

        // LEFT column (`616090.css`): no panel box; the screen pads 32 (bottom 48, start max(32px, 10%)) and
        // the picker is `clamp(248px, min(48.7vw - 15.4vh, 40vw) - 16px, 424px)` wide, gap 32.
        let (vw, vh) = self.viewport;
        let picker_w = lab_picker_width(vw, vh);
        let lab_stat = cp.slide.trait_tab().map(|_| lab_stat_block(cp));
        let left_picker = div()
            .w(px(picker_w + (vw * 0.1).max(32.) + 32.))
            .flex_none()
            .pl(px((vw * 0.1).max(32.)))
            .pr(px(32.))
            .pt(px(32.))
            .pb(px(48.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(32.))
            .children(lab_stat)
            .child(
                div()
                    .w(px(picker_w))
                    .flex()
                    .flex_col()
                    .gap(px(32.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .when(is_finalize, |d| {
                                d.child(
                                    div()
                                        .text_size(px(24.))
                                        .line_height(px(32.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgba(CYAN_PRIMARY))
                                        .child(cp_str("q2nj/Z")),
                                )
                            })
                            .children(finalize_tabs)
                            .when(total_count > 0, |d| {
                                // `.container_Ed-dxR`: a nowrap flex row, gap 4; the `countHook` part is
                                // mono-md/bold in the primary colour (`.count_Ed-dxR`, 16/20).
                                let runs = earned_header_runs(active_tab, earned_count, total_count);
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .whitespace_nowrap()
                                        .text_size(px(16.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(color("--text-subtle"))
                                        .children(runs.into_iter().map(|(text, count)| {
                                            div().when(count, |d| {
                                                d.font_family(super::ui_code_font())
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgba(CYAN_PRIMARY))
                                            })
                                            .child(text)
                                        })),
                                )
                            })
                            .child(super::tile_rows::tile_rows(
                                super::tile_rows::columns_in(picker_w, 72., 16.),
                                16.,
                                tiles,
                            )),
                    )
                    .child(details_box),
            );

        div()
            .size_full()
            .flex()
            .items_center()
            .child(left_picker)
            .child(right_stage)
            .into_any_element()
    }

    /// Official Summary Slide (`323692.js` `nM`, `ny`, `nk`, `nD`, `nP`, `nL`; `34494.css` `.summary_NgozOX`).
    fn render_slide_summary(&self, cp: &CheckpointState, cx: &mut Context<Self>) -> AnyElement {
        let pal = cp.palette_for_slide();
        let primary = rgba(pal.primary);
        let card_stats = ParsedCardStats::from_checkpoint_stats(&cp.stats);
        let lg_card = self.render_checkpoint_card_surface(
            CardSurfaceSpec {
                traits: Some(&cp.traits),
                stats: None,
                palette: pal,
                large: true,
                cta_click: None,
                id_prefix: "cp26-summary-card".to_owned(),
            },
            cx,
        );

        let heading = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_color(primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("checkpoint", 24., primary))
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child(dc_intl::uppercase(cp_str("ir6nEQ"))),
                    ),
            )
            .child(
                div()
                    .font_family(super::nitro::NITRO_FONT)
                    .text_size(px(44.))
                    .line_height(px(44.))
                    .font_weight(FontWeight::BOLD)
                    .child(dc_intl::uppercase(cp_str("y4M1na"))),
            );

        if cp.flow == CheckpointFlow::NoSharedData {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(136.))
                .px(px(64.))
                .child(lg_card)
                .child(
                    div()
                        .max_w(px(510.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .text_color(primary)
                        .child(heading)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap(px(32.))
                                .child(
                                    div()
                                        .text_size(px(32.))
                                        .line_height(px(38.4))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(primary)
                                        .child(cp_str("GL+yOs")),
                                )
                                .when(cp.saved_character, |d| {
                                    d.child(self.checkpoint_forward_button(
                                        "cp26-summary-forward",
                                        pal,
                                        CheckpointCardType::CharacterOnly,
                                        cp_str("tUU3fe").to_owned(),
                                        cx,
                                    ))
                                }),
                        ),
                )
                .into_any_element();
        }

        let number_stat = |label: &str, value: u64| -> AnyElement {
            div()
                .min_h(px(76.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_color(primary)
                .child(
                    div()
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MUNRO_FONT)
                        .text_size(px(56.))
                        .line_height(px(48.))
                        .font_weight(FontWeight::NORMAL)
                        .child(format_num(value)),
                )
                .into_any_element()
        };

        let unknown_item_icon = || -> AnyElement {
            div()
                .size(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("inventory_unknown_game", 32., primary))
                .into_any_element()
        };

        let item_stat = |label: &str, lead: AnyElement, name: String| -> AnyElement {
            div()
                .min_h(px(76.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_color(primary)
                .child(
                    div()
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .min_w(px(0.))
                        .child(lead)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(24.))
                                .line_height(px(32.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        ),
                )
                .into_any_element()
        };

        let (guild_icon, guild_name) = if let Some(gname) = &card_stats.top_guild_name {
            let lead = card_stats
                .top_guild_id
                .as_deref()
                .and_then(|gid| self.images.get(&format!("cp-guild:{gid}")).cloned())
                .map(|im| {
                    img(im)
                        .size(px(40.))
                        .flex_none()
                        .rounded(px(8.))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                })
                .unwrap_or_else(|| {
                    let initial = gname
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_else(|| "?".to_owned());
                    div()
                        .size(px(40.))
                        .flex_none()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(primary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(initial)
                        .into_any_element()
                });
            (lead, gname.clone())
        } else {
            (unknown_item_icon(), cp_str("PoWNfe").to_owned())
        };

        let (emoji_icon, emoji_name) = if let Some(ename) = &card_stats.top_emoji_name {
            let lead = if let Some(eid) = card_stats.top_emoji_id.as_deref() {
                self.images
                    .get(&format!("cp-emoji:{eid}"))
                    .cloned()
                    .map(|im| {
                        img(im)
                            .size(px(40.))
                            .flex_none()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    })
                    .unwrap_or_else(unknown_item_icon)
            } else {
                self.images
                    .get(&format!("emoji:{ename}"))
                    .cloned()
                    .map(|im| {
                        img(im)
                            .size(px(40.))
                            .flex_none()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    })
                    .unwrap_or_else(|| {
                        div()
                            .size(px(40.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(30.))
                            .line_height(px(36.))
                            .child(ename.clone())
                            .into_any_element()
                    })
            };
            (lead, top_emoji_label(ename, card_stats.top_emoji_id.is_some()))
        } else {
            (unknown_item_icon(), cp_str("PoWNfe").to_owned())
        };

        let (game_icon, game_name) = if let Some(gname) = &card_stats.top_game_name {
            let lead = card_stats
                .top_game_id
                .as_deref()
                .and_then(|aid| {
                    self.images
                        .get(&format!("cp-game-icon:{aid}"))
                        .or_else(|| self.images.get(&format!("cp-game:{aid}")))
                        .cloned()
                })
                .map(|im| {
                    img(im)
                        .size(px(40.))
                        .flex_none()
                        .rounded(px(8.))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                })
                .unwrap_or_else(unknown_item_icon);
            (lead, gname.clone())
        } else {
            (unknown_item_icon(), cp_str("PoWNfe").to_owned())
        };

        // 2-column `.stats_NgozOX` (`grid-template-columns: max-content minmax(0, max-content); gap: 42px 96px`)
        // Order: (voice, messages), (top-server days, top server), (emoji sent, top emoji), (game days, top game).
        let left_col = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(42.))
            .child(number_stat(cp_str("MSrV9z"), card_stats.total_voice_minutes))
            .child(number_stat(cp_str("f5S+pt"), card_stats.top_guild_days))
            .child(number_stat(cp_str("xVSlv3"), card_stats.num_emojis_sent))
            .child(number_stat(cp_str("y2Y1DD"), card_stats.total_days_played));

        let right_col = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(42.))
            .child(number_stat(cp_str("hhh11L"), card_stats.num_messages_sent))
            .child(item_stat(cp_str("8XPMJj"), guild_icon, guild_name))
            .child(item_stat(cp_str("3sARW7"), emoji_icon, emoji_name))
            .child(item_stat(cp_str("RbT4Zq"), game_icon, game_name));

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(136.))
            .px(px(64.))
            .child(lg_card)
            .child(
                div()
                    .max_w(px(510.))
                    .flex()
                    .flex_col()
                    .gap(px(32.))
                    .text_color(primary)
                    .child(heading)
                    .child(div().flex().gap(px(96.)).child(left_col).child(right_col)),
            )
            .into_any_element()
    }

    /// Official `323692.js` `iC` (`.forward_lAjMnK`): 40px filled forward button opening `ForwardModal`.
    fn checkpoint_forward_button(
        &self,
        id: &'static str,
        pal: data::CardPalette,
        card_type: CheckpointCardType,
        card_label: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        brutalist_button(id, pal.primary, pal.primary, pal.shadow, true, false)
            .h(px(40.))
            .px(px(20.))
            .gap(px(8.))
            .child(
                div()
                    .font_family(super::ui_code_font())
                    .text_size(px(18.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::BOLD)
                    .child(dc_intl::uppercase(cp_str("I3ltXO"))),
            )
            .child(icon("shop_share", 20., rgba(0x000000ff)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.play_checkpoint_sfx(AUDIO_SFX_FORWARD);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_share_checkpoint(
                    super::forward::ShareCheckpoint {
                        card_type,
                        label: card_label.clone(),
                        batch: None,
                        submitted_note: None,
                    },
                    window,
                    cx,
                );
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    /// Official Share Slide (`323692.js` `iP`, `ik`, `iC`; `34494.css` `.share_xvJRtY`).
    fn render_slide_share(&self, cp: &CheckpointState, cx: &mut Context<Self>) -> AnyElement {
        let pal = cp.palette_for_slide();
        let primary = rgba(pal.primary);
        let card_stats = ParsedCardStats::from_checkpoint_stats(&cp.stats);
        // `iP`: all three formats with a saved character, only stats-only without one.
        let formats: Vec<(CheckpointCardType, &str, bool, bool)> = if cp.saved_character {
            vec![
                (CheckpointCardType::CharacterOnly, cp_str("tUU3fe"), true, false),
                (CheckpointCardType::Default, cp_str("DZQzJn"), true, true),
                (CheckpointCardType::StatsOnly, cp_str("e2UHGT"), false, true),
            ]
        } else {
            vec![(CheckpointCardType::StatsOnly, cp_str("e2UHGT"), false, true)]
        };
        let active = if formats.iter().any(|(ct, _, _, _)| *ct == cp.card_type) {
            cp.card_type
        } else {
            formats[0].0
        };

        let active_label = formats
            .iter()
            .find(|(ct, _, _, _)| *ct == active)
            .map(|(_, l, _, _)| (*l).to_owned())
            .unwrap_or_else(|| cp_str("DZQzJn").to_owned());

        let previews = formats.into_iter().map(|(ct, label, show_c, show_s)| {
            let selected = ct == active;
            let preview_card = self.render_checkpoint_card_surface(
                CardSurfaceSpec {
                    traits: show_c.then_some(&cp.traits),
                    stats: show_s.then_some(&card_stats),
                    palette: pal,
                    large: false,
                    cta_click: None,
                    id_prefix: format!("cp26-share-preview-{}", ct.wire()),
                },
                cx,
            );
            corner_frame(pal.primary, selected)(
                div()
                    .id(SharedString::from(format!("cp26-share-opt-{}", ct.wire())))
                    .aria_label(SharedString::from(label.to_owned()))
                    .relative()
                    .p(px(12.))
                    .cursor_pointer()
                    .child(
                        div()
                            .opacity(if selected { 1.0 } else { 0.8 })
                            .child(preview_card),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(cp) = this.checkpoint_2026.as_mut() {
                            cp.card_type = ct;
                            this.play_checkpoint_sfx(AUDIO_SFX_SELECT);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    })),
            )
        });

        let heading = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_color(primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("checkpoint", 24., primary))
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child(dc_intl::uppercase(cp_str("ir6nEQ"))),
                    ),
            )
            .child(
                div()
                    .font_family(super::nitro::NITRO_FONT)
                    .text_size(px(44.))
                    .line_height(px(44.))
                    .font_weight(FontWeight::BOLD)
                    .child(dc_intl::uppercase(cp_str("RDE0Sc"))),
            );

        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px(px(64.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(60.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_end()
                            .gap_x(px(96.))
                            .gap_y(px(16.))
                            .child(heading)
                            .child(
                                div()
                                    .max_w(px(459.))
                                    .pb(px(4.))
                                    .text_size(px(32.))
                                    .line_height(px(38.4))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(primary)
                                    .child(cp_str("KXDPot")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(16.))
                            .children(previews),
                    )
                    .child(div().flex().items_center().gap(px(16.)).child(
                        self.checkpoint_forward_button(
                            "cp26-share-forward",
                            pal,
                            active,
                            active_label,
                            cx,
                        ),
                    )),
            )
            .into_any_element()
    }
}

/// Realistic recorded-shape `GET /checkpoint` reply fixture for capture & tests (`407905.BF`/`_R`).
#[cfg(any(test, feature = "capture"))]
pub(crate) fn realistic_checkpoint_fixture() -> Value {
    json!({
        "availability": "full",
        "stats": {
            "voice": {
                "total_voice_minutes": 4820,
                "total_voice_minutes_percentile": 84.0
            },
            "messages": {
                "num_messages_sent": 14392,
                "num_messages_sent_percentile": 76.0
            },
            "guilds": {
                "guilds": [
                    {
                        "guild": { "id": "1001", "name": "gravecord fixture", "icon": null },
                        "num_messages_sent": 6420,
                        "num_voice_minutes": 2100,
                        "num_days_interacted": 248,
                        "num_days_interacted_percentile": 88.0
                    },
                    {
                        "guild": { "id": "1002", "name": "Rust & GPUI Lab", "icon": null },
                        "num_messages_sent": 3210,
                        "num_voice_minutes": 920,
                        "num_days_interacted": 162,
                        "num_days_interacted_percentile": 61.0
                    },
                    {
                        "guild": { "id": "1003", "name": "Late Night Co-op", "icon": null },
                        "num_messages_sent": 1950,
                        "num_voice_minutes": 1100,
                        "num_days_interacted": 119,
                        "num_days_interacted_percentile": 54.0
                    }
                ]
            },
            "emojis": {
                "num_emojis_sent": 3891,
                "num_emojis_sent_percentile": 72.0,
                "emojis": [
                    { "id": null, "name": "🔥", "animated": false },
                    { "id": null, "name": "💀", "animated": false },
                    { "id": null, "name": "🎉", "animated": false },
                    { "id": null, "name": "⚡", "animated": false },
                    { "id": null, "name": "👀", "animated": false }
                ]
            },
            "games": {
                "total_games_played": 19,
                "total_games_played_percentile": 79.0,
                "total_days_played": 214,
                "total_days_played_percentile": 81.0,
                "games": [
                    { "game": { "id": "2001", "name": "Hades II", "icon_hash": null, "cover_image_hash": null }, "num_sessions": 112 },
                    { "game": { "id": "2002", "name": "Balatro", "icon_hash": null, "cover_image_hash": null }, "num_sessions": 84 },
                    { "game": { "id": "2003", "name": "Elden Ring", "icon_hash": null, "cover_image_hash": null }, "num_sessions": 47 },
                    { "game": { "id": "2004", "name": "Factorio", "icon_hash": null, "cover_image_hash": null }, "num_sessions": 31 }
                ]
            },
            "sidekick": {
                "user": { "id": "3001", "username": "nova_dev", "global_name": "Nova", "avatar": null },
                "num_messages_sent": 2840,
                "num_voice_minutes": 1640
            },
            "users": [
                { "user": { "id": "3001", "username": "nova_dev", "global_name": "Nova", "avatar": null } },
                { "user": { "id": "3002", "username": "kestrel", "global_name": "Kestrel", "avatar": null } },
                { "user": { "id": "3003", "username": "milo_gg", "global_name": "Milo", "avatar": null } },
                { "user": { "id": "3004", "username": "sable", "global_name": "Sable", "avatar": null } }
            ],
            "power": {
                "power_level": 4280,
                "power_level_percentile": 83.0
            }
        },
        "global_stats": {
            "voice": { "peak_hour_utc": 20 },
            "messages": { "num_words_sent": 982000000000u64 },
            "guilds": {
                "guilds_by_members": [
                    { "guild": { "id": "9001", "name": "Midjourney", "icon": null } },
                    { "guild": { "id": "9002", "name": "Genshin Impact", "icon": null } }
                ]
            },
            "emojis": {
                "num_emojis_sent": 45000000000u64,
                "num_reactions_added": 18000000000u64,
                "emojis": [
                    { "emoji": { "id": null, "name": "❤️", "animated": false } },
                    { "emoji": { "id": null, "name": "😂", "animated": false } }
                ]
            },
            "games": {
                "games_by_players": [{ "game": { "id": "9101", "name": "League of Legends" } }],
                "new_games_by_players": [{ "game": { "id": "9102", "name": "Hades II" } }],
                "indie_games_by_players": [{ "game": { "id": "9103", "name": "Balatro" } }],
                "games_by_stream_watch_minutes": [{ "game": { "id": "9104", "name": "VALORANT" } }],
                "num_users_played_every_day": 142850
            }
        }
    })
}

#[cfg(feature = "capture")]
impl Root {
    /// Capture harness driver (`checkpoint-2026 <subcommand>`).
    pub(crate) fn script_checkpoint_2026(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        let parts: Vec<&str> = arg.split_whitespace().collect();
        match parts.as_slice() {
            ["enable"] => {
                self.stores.experiments.set_override(EXP_MAIN, Some(1));
                self.stores.experiments.set_override(EXP_INTRO, Some(1));
                self.stores.experiments.set_override(EXP_CARDS, Some(1));
                self.prefetch_checkpoint_coachmark(cx);
                cx.notify();
                "checkpoint experiments enabled".to_owned()
            }
            ["disable"] => {
                self.stores.experiments.set_override(EXP_MAIN, Some(0));
                self.stores.experiments.set_override(EXP_INTRO, Some(0));
                self.stores.experiments.set_override(EXP_CARDS, Some(0));
                self.checkpoint_2026 = None;
                self.release_checkpoint_apng(cx);
                crate::sounds::evict_external_cache_prefix("cp26-");
                self.checkpoint_relaunch_coachmark = false;
                self.rebuild_rows();
                cx.notify();
                "checkpoint experiments disabled".to_owned()
            }
            ["close"] => {
                self.finalize_close_checkpoint_2026(cx);
                "checkpoint closed".to_owned()
            }
            ["relaunch-coachmark"] => {
                self.stores.experiments.set_override(EXP_MAIN, Some(1));
                self.stores.experiments.set_override(EXP_INTRO, Some(1));
                self.dismiss_profile_content(DISMISS_INTRO);
                self.checkpoint_2026 = None;
                self.release_checkpoint_apng(cx);
                crate::sounds::evict_external_cache_prefix("cp26-");
                self.checkpoint_relaunch_coachmark = true;
                cx.notify();
                "checkpoint relaunch coachmark shown".to_owned()
            }
            ["inject-cards"] => {
                let Some(cid) = self.channel else {
                    return "no active channel".to_owned();
                };
                self.stores.experiments.set_override(EXP_MAIN, Some(1));
                self.stores.experiments.set_override(EXP_CARDS, Some(1));
                let author = self
                    .stores
                    .current_user
                    .as_ref()
                    .map(|u| u.id)
                    .unwrap_or(1);
                let base_id = self
                    .stores
                    .messages
                    .get(&cid)
                    .and_then(|msgs| msgs.last())
                    .map(|m| m.id)
                    .unwrap_or(1_550_000_000_000_000_000);
                self.checkpoint_relaunch_coachmark = false;
                let cards = [
                    (
                        base_id + 1,
                        json!({
                            "type": 20,
                            "id": 1,
                            "checkpoint_data": {
                                "version": 1,
                                "card_color_palette": 1,
                                "character": { "base": 1, "face": 8, "outfit": 2, "hat": 3, "shoes": 2, "wearable": 1, "aura": 2 },
                                "stats": {
                                    "total_voice_minutes": 4820,
                                    "num_messages_sent": 14392,
                                    "num_emojis_sent": 3891,
                                    "total_days_played": 214,
                                    "top_guild": { "guild_id": "1001", "guild_name": "gravecord fixture", "guild_icon": null },
                                    "top_guild_num_days_interacted": 248,
                                    "top_emoji": { "emoji_id": null, "emoji_name": "🔥" },
                                    "top_game": { "application_id": "2001", "application_name": "Hades II", "application_image_id": null },
                                    "power_level": 4280,
                                    "power_level_percentile": 83.0
                                }
                            }
                        }),
                    ),
                    (
                        base_id + 2,
                        json!({
                            "type": 20,
                            "id": 2,
                            "checkpoint_data": {
                                "version": 0,
                                "card_id": 2,
                                "num_messages_sent": 9821,
                                "total_voice_minutes": 1860,
                                "num_emojis_sent": 2104,
                                "top_emoji": { "emoji_id": null, "emoji_name": "🎉" },
                                "top_game": { "application_id": "2002", "application_name": "Balatro", "application_image_id": null },
                                "top_guild": { "guild_id": "1001", "guild_name": "gravecord fixture" },
                                "power_level": 3100,
                                "power_level_percentile": 72.0
                            }
                        }),
                    ),
                ];
                let mut wanted_imgs = Vec::new();
                for (mid, comp_json) in cards {
                    let msg_json = json!({
                        "id": mid.to_string(),
                        "channel_id": cid.to_string(),
                        "author": { "id": author.to_string(), "username": "onugeccen" },
                        "content": "",
                        "timestamp": "2026-12-04T18:00:00.000000+00:00",
                        "components": [comp_json]
                    });
                    wanted_imgs.extend(Self::checkpoint_card_wanted_images(
                        &comp_json["checkpoint_data"],
                        true,
                    ));
                    self.stores.dispatch("MESSAGE_CREATE", &msg_json);
                }
                for (k, u) in wanted_imgs {
                    if self.images.get(&k).is_none() {
                        self.want_image(k, u, cx);
                    }
                }
                self.rebuild_rows();
                cx.notify();
                "checkpoint V2026 and V2025 share cards injected".to_owned()
            }
            ["fixture"] => {
                let body = realistic_checkpoint_fixture();
                self.open_checkpoint_with_body(&body, cx);
                "checkpoint fixture opened (home)".to_owned()
            }
            ["slide", target] | [target] => {
                if self.checkpoint_2026.is_none() {
                    let body = realistic_checkpoint_fixture();
                    self.open_checkpoint_with_body(&body, cx);
                }
                let slide = match *target {
                    "home" => CheckpointSlide::Home,
                    "unavailable" => {
                        if let Some(cp) = self.checkpoint_2026.as_mut() {
                            cp.availability = CheckpointAvailability::NoCharacter;
                        }
                        CheckpointSlide::CharacterUnavailable
                    }
                    "intro" => CheckpointSlide::Introduction,
                    "voice" => CheckpointSlide::VoiceStats,
                    "voice_face" => CheckpointSlide::VoiceFace,
                    "messages" => CheckpointSlide::MessagesStats,
                    "messages_outfit" => CheckpointSlide::MessagesOutfit,
                    "servers" => CheckpointSlide::ServersStats,
                    "top_server" => CheckpointSlide::TopServerStats,
                    "servers_headwear" => CheckpointSlide::ServersHeadwear,
                    "emoji" => CheckpointSlide::EmojiStats,
                    "emoji_shoes" => CheckpointSlide::EmojiShoes,
                    "games" => CheckpointSlide::GamesStats,
                    "games_wearable" => CheckpointSlide::GamesWearable,
                    "game_time" => CheckpointSlide::GameTimeStats,
                    "game_time_aura" => CheckpointSlide::GameTimeAura,
                    "squad_transition" => CheckpointSlide::SquadTransition,
                    "squad" => CheckpointSlide::Squad,
                    "sidekick" => CheckpointSlide::Sidekick,
                    "sidekick_leave" => CheckpointSlide::SidekickLeave,
                    "finalize" => CheckpointSlide::FinalizeCharacter,
                    "summary" => CheckpointSlide::Summary,
                    "share" => CheckpointSlide::Share,
                    "beam_out" => {
                        self.goto_checkpoint_slide(CheckpointSlide::FinalizeCharacter, cx);
                        if let Some(cp) = self.checkpoint_2026.as_mut() {
                            cp.beam_out_started_ms = Some(motion::now());
                        }
                        cx.notify();
                        return "checkpoint beam_out started".to_owned();
                    }
                    other => return format!("unknown checkpoint slide: {other}"),
                };
                if let Some(cp) = self.checkpoint_2026.as_mut() {
                    cp.highest_stage_reached = CheckpointStage::Summary as usize;
                    cp.traits = CheckpointTraits {
                        base: 1,
                        face: 8,
                        outfit: 2,
                        hat: 3,
                        shoes: 2,
                        wearable: 1,
                        aura: 2,
                    };
                }
                self.goto_checkpoint_slide(slide, cx);
                format!("checkpoint opened ({target})")
            }
            _ => {
                let body = realistic_checkpoint_fixture();
                self.open_checkpoint_with_body(&body, cx);
                "checkpoint opened (home)".to_owned()
            }
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod servers_title_tests {
    use super::*;

    #[test]
    fn a_long_title_is_smaller_only_where_it_would_squeeze_the_cards() {
        for (title, viewport, size) in [("Servers", 940., 75.2), ("Servers", 1280., 84.), ("Sunucular", 1280., 84.)] {
            let drawn = servers_title_size(title, viewport);
            assert!((drawn - size).abs() < 0.01, "{title} {viewport}: {drawn}");
        }
        let narrow = servers_title_size("Sunucular", 940.);
        assert!((44. ..66.).contains(&narrow), "{narrow}");
    }

    #[gpui::test]
    fn a_title_of_one_word_gets_its_width_from_the_cards(cx: &mut gpui::TestAppContext) {
        // 1152px at most: 460px of cards, 80px between, the rest for the words.
        for (title, wide, words) in [("ONE", 300., 612.), ("ONE", 640., 640.), ("TWO WORDS", 640., 510.)] {
            let (_, cx) = crate::harness::overflow::sticking_out(cx, move || {
                div()
                    .w(px(1152.))
                    .flex()
                    .gap(px(80.))
                    .child(
                        servers_column(title)
                            .debug_selector(|| "words".into())
                            .child(div().w(px(wide)).child(title)),
                    )
                    .child(div().flex_1().min_w_0().max_w(px(460.)).h(px(20.)))
                    .into_any_element()
            });
            let column = cx.debug_bounds("words").expect("the words");
            assert_eq!(column.size.width, px(words), "{title} {wide}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "capture")]
    use gpui::{Entity, Render, Window};

    /// Draws Root's profile popout layer on its own, as the popout stack does.
    #[cfg(feature = "capture")]
    struct ProfileHost {
        root: Entity<Root>,
    }

    #[cfg(feature = "capture")]
    impl Render for ProfileHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let layer = self
                .root
                .update(cx, |root, cx| root.profile_layer(window, cx));
            div().size_full().children(layer)
        }
    }

    /// The Checkpoint card is laid out in the own profile popout (`395377.js`: `I&&(0,s.jsx)(ex,...)` with
    /// `I=i.id===l.id`) and not in someone else's.
    #[cfg(feature = "capture")]
    #[test]
    fn own_profile_popout_lays_out_the_checkpoint_card() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                const ME: dc_state::Id = 7001;
                const OTHER: dc_state::Id = 7002;
                let anchor = gpui::Bounds::new(gpui::point(px(40.), px(40.)), gpui::size(px(8.), px(8.)));
                root.update(&mut app, |root, cx| {
                    root.stores.current_user = Some(dc_state::User {
                        id: ME,
                        username: "me".to_owned(),
                        ..dc_state::User::default()
                    });
                    root.stores.experiments.set_override(EXP_MAIN, Some(1));
                    root.open_profile(ME, anchor, false, cx);
                });
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ProfileHost { root: shown }
                });
                cx.run_until_parked();
                assert!(cx.debug_bounds("checkpoint-user-profile-popout-card").is_some());

                root.update(cx, |root, cx| root.open_profile(OTHER, anchor, false, cx));
                cx.run_until_parked();
                assert!(cx.debug_bounds("checkpoint-user-profile-popout-card").is_none());

                root.update(cx, |root, cx| {
                    root.stores.experiments.set_override(EXP_MAIN, Some(0));
                    root.open_profile(ME, anchor, false, cx);
                });
                cx.run_until_parked();
                assert!(cx.debug_bounds("checkpoint-user-profile-popout-card").is_none());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn visibility_gates_and_end_conditions_follow_official_experiments_and_bits() {
        // Guild rail button + intro coachmark (`193408.K`, `338803.$L`)
        assert!(should_show_rail(true, false));
        assert!(!should_show_rail(false, false));
        assert!(!should_show_rail(true, true));
        assert!(!should_show_rail(false, true));

        // Avatar relaunch coachmark (`913417.ec`)
        assert!(should_show_relaunch(true, true, false, true, false));
        assert!(!should_show_relaunch(false, true, false, true, false));
        assert!(!should_show_relaunch(true, false, false, true, false));
        assert!(!should_show_relaunch(true, true, true, true, false));
        assert!(!should_show_relaunch(true, true, false, false, false));
        assert!(!should_show_relaunch(true, true, false, true, true));

        // Chat share cards (`713235.tm`): V2025 always renders; V2026 strictly requires experiment.
        assert!(card_version_allowed(Some(0), false));
        assert!(card_version_allowed(Some(0), true));
        assert!(!card_version_allowed(Some(1), false));
        assert!(card_version_allowed(Some(1), true));
        assert!(!card_version_allowed(Some(2), true));
        assert!(!card_version_allowed(None, true));
    }

    #[test]
    fn slide_filtering_matches_official_847011_rules() {
        // Full personal data
        let body = realistic_checkpoint_fixture();
        let full_stats = CheckpointStats::from_response(&body);
        let slides = active_slides(
            CheckpointFlow::SharedData,
            &full_stats,
            false,
            CheckpointAvailability::Full,
        );
        assert!(slides.contains(&CheckpointSlide::Introduction));
        assert!(slides.contains(&CheckpointSlide::TopServerStats));
        assert!(slides.contains(&CheckpointSlide::SquadTransition));
        assert!(slides.contains(&CheckpointSlide::Squad));
        assert!(slides.contains(&CheckpointSlide::Sidekick));
        assert!(slides.contains(&CheckpointSlide::FinalizeCharacter));
        assert!(slides.contains(&CheckpointSlide::Share));
        assert!(!slides.contains(&CheckpointSlide::VoiceIntro));
        assert!(!slides.contains(&CheckpointSlide::CharacterUnavailable));

        // Zero personal voice/messages inserts intro bridge slides (`847011.p5`)
        let mut partial = full_stats.clone();
        partial.voice_minutes = 0;
        partial.messages_sent = 0;
        partial.guilds.clear();
        let partial_slides = active_slides(
            CheckpointFlow::SharedData,
            &partial,
            false,
            CheckpointAvailability::Full,
        );
        assert!(partial_slides.contains(&CheckpointSlide::VoiceIntro));
        assert!(partial_slides.contains(&CheckpointSlide::MessagesIntro));
        assert!(partial_slides.contains(&CheckpointSlide::ServersIntro));
        assert!(!partial_slides.contains(&CheckpointSlide::TopServerStats));

        // NoSharedData (privacy off / stats == null) skips squad, top server, sidekick, share
        let no_data = CheckpointStats::default();
        let no_shared_slides = active_slides(
            CheckpointFlow::NoSharedData,
            &no_data,
            false,
            CheckpointAvailability::Full,
        );
        assert!(no_shared_slides.contains(&CheckpointSlide::Introduction));
        assert!(no_shared_slides.contains(&CheckpointSlide::Summary));
        assert!(!no_shared_slides.contains(&CheckpointSlide::TopServerStats));
        assert!(!no_shared_slides.contains(&CheckpointSlide::Squad));
        assert!(!no_shared_slides.contains(&CheckpointSlide::Sidekick));
        assert!(!no_shared_slides.contains(&CheckpointSlide::Share));

        // Availability != Full skips creator lab slides and inserts CharacterUnavailable
        let no_char_slides = active_slides(
            CheckpointFlow::SharedData,
            &full_stats,
            false,
            CheckpointAvailability::NoCharacter,
        );
        assert!(no_char_slides.contains(&CheckpointSlide::CharacterUnavailable));
        assert!(!no_char_slides.contains(&CheckpointSlide::Introduction));
        assert!(!no_char_slides.contains(&CheckpointSlide::VoiceFace));
        assert!(!no_char_slides.contains(&CheckpointSlide::FinalizeCharacter));
    }

    #[test]
    fn parses_official_flat_v2026_card_wire_shape_819648() {
        let flat = json!({
            "total_voice_minutes": 185,
            "num_messages_sent": 4201,
            "num_emojis_sent": 512,
            "total_days_played": 99,
            "top_guild": {
                "guild_id": "12345",
                "guild_name": "My Server",
                "guild_icon": "abc"
            },
            "top_guild_num_days_interacted": 77,
            "top_emoji": {
                "emoji_id": "555555",
                "emoji_name": "party"
            },
            "top_game": {
                "application_id": "999",
                "application_name": "Hades II",
                "application_image_id": "img1"
            },
            "power_level": 1200,
            "power_level_percentile": 65.0
        });
        let parsed = ParsedCardStats::from_json(&flat).expect("parses flat wire stats");
        assert_eq!(parsed.total_voice_minutes, 185);
        assert_eq!(parsed.num_messages_sent, 4201);
        assert_eq!(parsed.num_emojis_sent, 512);
        assert_eq!(parsed.total_days_played, 99);
        assert_eq!(parsed.top_guild_name.as_deref(), Some("My Server"));
        assert_eq!(parsed.top_guild_days, 77);
        assert_eq!(parsed.top_emoji_id.as_deref(), Some("555555"));
        assert_eq!(parsed.top_emoji_name.as_deref(), Some("party"));
        assert_eq!(parsed.top_game_name.as_deref(), Some("Hades II"));
        assert_eq!(format_card_voice(185), "3h");
        assert_eq!(format_card_voice(45), "45m");
        assert_eq!(format_card_voice(0), "0 minutes");
    }

    #[test]
    fn nitro_locked_and_percentile_unlocks_match_official_rules() {
        let stats = CheckpointStats::from_response(&realistic_checkpoint_fixture());
        // Voice percentile is 84.0 => Default, Common (0), Rare (70), Epic (80) unlocked; Ultra (95) locked.
        let epic = FACES.iter().find(|o| o.rarity == Some(Rarity::Epic)).unwrap();
        let ultra = FACES.iter().find(|o| o.rarity == Some(Rarity::Ultra)).unwrap();
        let nitro = FACES.iter().find(|o| o.rarity == Some(Rarity::Nitro)).unwrap();
        assert_eq!(trait_status(TraitTab::Face, epic, &stats, false), TraitStatus::Unlocked);
        assert_eq!(trait_status(TraitTab::Face, ultra, &stats, false), TraitStatus::Locked);
        assert_eq!(trait_status(TraitTab::Face, nitro, &stats, false), TraitStatus::NitroLocked);
        assert_eq!(trait_status(TraitTab::Face, nitro, &stats, true), TraitStatus::Unlocked);

        // Equipped Nitro face blocks non-Nitro save with face-specific toast
        let traits = CheckpointTraits {
            face: nitro.id,
            ..Default::default()
        };
        assert_eq!(first_nitro_locked_tab(&traits, &stats, false), Some(TraitTab::Face));
        assert_eq!(first_nitro_locked_tab(&traits, &stats, true), None);
        assert!(!nitro_locked_toast_for(TraitTab::Face).is_empty());

        // Auto-select highest unlocked non-Nitro picks Epic (not Nitro, not locked Ultra)
        let best = highest_unlocked_option(TraitTab::Face, &stats, false).unwrap();
        let best_opt = FACES.iter().find(|o| o.id == best).unwrap();
        assert_eq!(best_opt.rarity, Some(Rarity::Epic));
    }

    #[test]
    fn rest_requests_and_bgm_mapping_match_official_snapshot() {
        assert!(matches!(
            get_checkpoint_request(),
            Request::Rest { method, route, body: None, .. }
                if method == reqwest::Method::GET && route == "/checkpoint"
        ));
        let default_traits = CheckpointTraits::default();
        assert!(matches!(
            save_character_request(&default_traits),
            Request::Rest { method, route, body: Some(b), .. }
                if method == reqwest::Method::POST
                    && route == "/checkpoint/complete"
                    && b["base"] == default_traits.base
                    && b["shoes"] == default_traits.shoes
                    && b["outfit"] == default_traits.outfit
                    && b["face"] == default_traits.face
                    && b["hat"] == default_traits.hat
                    && b["wearable"] == default_traits.wearable
                    && b["aura"] == default_traits.aura
                    && b.get("character").is_none()
        ));
        assert!(matches!(
            reset_checkpoint_request(),
            Request::Rest { method, route, body: None, .. }
                if method == reqwest::Method::DELETE && route == "/checkpoint/reset"
        ));
        assert!(matches!(
            share_checkpoint_request(123, "look at my year", CheckpointCardType::CharacterOnly, 7),
            Request::Rest { key: Some(key), method, route, body: Some(b) }
                if key == "checkpoint:share:7"
                    && method == reqwest::Method::POST
                    && route == "/channels/123/messages"
                    && b["content"] == "look at my year"
                    && b["flags"] == 0
                    && b["mobile_network_type"] == "unknown"
                    && b["checkpoint_card_type"] == 1
        ));
        // `_sendMessage` turns a leading `@silent` into SUPPRESS_NOTIFICATIONS for card posts too.
        let (Request::Rest { body: Some(a), .. }, Request::Rest { body: Some(b), .. }) = (
            share_checkpoint_request(5, "@silent my year", CheckpointCardType::Default, 1),
            share_checkpoint_request(6, "@silent my year", CheckpointCardType::Default, 1),
        ) else {
            panic!("share posts carry a body");
        };
        assert_eq!(a["content"], "my year");
        assert_eq!(a["flags"], dc_state::SUPPRESS_NOTIFICATIONS_FLAG);
        assert_ne!(a["nonce"], b["nonce"], "each destination gets its own nonce");
        assert!(matches!(
            sidekick_message_request(9, "@silent gg"),
            Request::Rest { key: Some(key), route, body: Some(b), .. }
                if key == KEY_SIDEKICK_DM_SEND
                    && route == "/channels/9/messages"
                    && b["content"] == "gg"
                    && b["flags"] == dc_state::SUPPRESS_NOTIFICATIONS_FLAG
        ));

        assert_eq!(format_v2025_voice(120), "2 hours");
        assert_eq!(format_v2025_voice(45), "45 minutes");
        assert_eq!(format_peak_hour(0), "12:00AM UTC");
        assert_eq!(format_peak_hour(20), "8:00PM UTC");
        assert_eq!(CheckpointPrefs::default().volume, 1.0);
        assert!(!CheckpointPrefs::default().muted);
    }

    #[test]
    fn route_changes_play_the_official_stingers_and_buttons_use_the_official_sounds() {
        use CheckpointSlide as S;
        type Route = (S, S, Vec<(&'static str, u64)>);
        let table: [Route; 11] = [
            (
                S::Home,
                S::Introduction,
                vec![(AUDIO_STINGER_N, 0), (AUDIO_STINGER_Y, 2500), (AUDIO_STINGER_T, 2800)],
            ),
            (S::Introduction, S::VoiceIntro, vec![(AUDIO_STINGER_O, 0)]),
            (S::VoiceIntro, S::VoiceStats, vec![]),
            (S::VoiceStats, S::VoiceFace, vec![(AUDIO_STINGER_M, 0), (AUDIO_STINGER_Y, 0)]),
            (S::VoiceFace, S::MessagesIntro, vec![(AUDIO_STINGER_O, 0)]),
            (S::Sidekick, S::SidekickLeave, vec![]),
            (S::SidekickLeave, S::FinalizeCharacter, vec![(AUDIO_STINGER_M, 0), (AUDIO_STINGER_Y, 0)]),
            (S::FinalizeCharacter, S::SidekickLeave, vec![(AUDIO_STINGER_O, 0)]),
            (S::FinalizeCharacter, S::Summary, vec![(AUDIO_STINGER_R, 0)]),
            (S::Summary, S::Share, vec![]),
            (S::Summary, S::Home, vec![]),
        ];
        for (prev, next, want) in table {
            assert_eq!(route_stingers(prev, next), Some(want), "{prev:?} -> {next:?}");
        }
        // Back from `sidekick_leave` to the sidekick neither plays nor stops a stinger.
        assert_eq!(route_stingers(S::SidekickLeave, S::Sidekick), None);
        assert!(has_stats_screen(S::CharacterUnavailable) && !has_stats_screen(S::Home));
        assert!(AUDIO_SFX_BACK.contains("/914f6f5e"));
        assert!(AUDIO_SFX_FORWARD.contains("/d1dfc828"));
        assert!(AUDIO_SFX_SELECT.contains("/48cbcb92"));
        assert!(AUDIO_SFX_HOVER.contains("/fc5527a1"));
        assert!(AUDIO_MUSIC_LOOP.contains("/d271231f"));

        let mut cp = CheckpointState::new(
            &serde_json::json!({}),
            false,
            CheckpointPrefs::default(),
            0.0,
        );
        let (music, stinger) = (dc_voice::sound::Handle::new(), dc_voice::sound::Handle::new());
        cp.bgm_handle = Some(music.clone());
        cp.stingers.push(stinger.clone());
        let pending = cp.stinger_generation;
        cp.stop_audio();
        assert!(music.is_stopped() && stinger.is_stopped());
        assert_ne!(cp.stinger_generation, pending, "a delayed stinger from before is dropped");
        let mut reopened = CheckpointState::new(
            &serde_json::json!({}),
            false,
            CheckpointPrefs::default(),
            0.0,
        );
        reopened.stop_stingers();
        assert_ne!(
            reopened.stinger_generation, cp.stinger_generation,
            "a timer from a closed session never matches a reopened one"
        );
    }

    #[test]
    fn game_friend_dms_default_to_allowed_when_unset() {
        assert!(game_friend_dms_allowed(None));
        assert!(!game_friend_dms_allowed(Some(0)));
        assert!(game_friend_dms_allowed(Some(1)));
    }

    #[test]
    fn apng_loops_keep_small_ones_whole_and_stream_large_ones() {
        assert!(decode_apng_frames(&[], None).is_none());

        // A real two-frame APNG decodes to two frames with their fcTL delays.
        let small = test_apng(2, 2, 2, 2);
        assert_eq!(apng_frame_delays(&small), Some(vec![33, 33]));
        let anim = decode_apng_frames(&small, None).expect("a small APNG decodes");
        assert!(matches!(&anim.frames, ApngFrames::All(frames) if frames.len() == 2));
        assert_eq!(anim.total_ms, 66);
        assert_eq!(anim.frame_index_at(0.0), 0);
        assert_eq!(anim.frame_index_at(40.0), 1);
        assert_eq!(anim.frame_index_at(70.0), 0);
        // acTL/fcTL declaring more frames than the cap is refused before any frame is decoded.
        let many = test_apng(1, 1, APNG_MAX_FRAMES as u32 + 1, APNG_MAX_FRAMES as u32 + 1);
        assert!(decode_apng_frames(&many, None).is_none());
        // Only the download cap can refuse a valid image padded past it.
        let mut padded = small.clone();
        padded.resize(APNG_MAX_DOWNLOAD_BYTES + 1, 0);
        assert!(decode_apng_frames(&padded, None).is_none());

        // The Clyde logo is stored at its 92px slot size (2x of 46), not its 256px canvas.
        assert_eq!(apng_target_size(&apng_key("clyde-3")), Some((92, 92)));
        assert_eq!(apng_target_size(&apng_key("voice-bg")), None);
        let logo = decode_apng_frames(&test_apng(256, 256, 3, 3), Some((92, 92))).unwrap();
        let ApngFrames::All(frames) = &logo.frames else {
            panic!("a 92px logo loop is kept whole");
        };
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.size(0) == gpui::size(gpui::DevicePixels(92), gpui::DevicePixels(92))));

        // Past APNG_KEEP_ALL_BYTES (256*256*4*40 = 10 MiB) the loop streams and holds one frame on screen.
        let big = test_apng(256, 256, 40, 40);
        let anim = decode_apng_frames(&big, None).unwrap();
        assert!(matches!(anim.frames, ApngFrames::Stream { .. }));
        let mut first = None;
        for _ in 0..500 {
            first = anim.frame_at(1000.0);
            if first.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(first.is_some(), "the worker delivers the first frame");
        assert_eq!(anim.held_bytes(), 256 * 256 * 4);
        // The clock starts at the first frame; 99 ms later frame 3 is wanted and the frames before it retire.
        for _ in 0..500 {
            let _ = anim.frame_at(1099.0);
            let ApngFrames::Stream { shown, .. } = &anim.frames else {
                unreachable!()
            };
            if shown.borrow().as_ref().is_some_and(|(i, _)| *i == 3) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(anim.take_retired().len(), 3);
        assert_eq!(anim.into_images().len(), 1);
    }

    /// The worker decodes in play order, starts over at the loop point, waits while its channel is full, and
    /// ends when the receiver is dropped.
    #[test]
    fn apng_stream_worker_loops_and_stops_with_its_receiver() {
        let bytes: Arc<[u8]> = Arc::from(test_apng(8, 8, 3, 3));
        let (tx, rx) = std::sync::mpsc::sync_channel(APNG_STREAM_RING);
        let source = bytes.clone();
        let worker = std::thread::spawn(move || apng_stream_worker(&source, None, 3, &tx));
        let order: Vec<usize> = (0..7)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap().0)
            .collect();
        assert_eq!(order, [0, 1, 2, 0, 1, 2, 0]);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!worker.is_finished(), "a full channel holds the worker");
        drop(rx);
        for _ in 0..500 {
            if worker.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.is_finished(), "dropping the receiver ends the worker");
    }

    #[test]
    fn wordmark_outline_parses_and_card_ids_are_per_component() {
        let svg = br#"<svg width="4" height="8" viewBox="0 0 4 8" xmlns="http://www.w3.org/2000/svg"><path d="M0,0L4,0L4,8L0,8ZM1,1L1,2L2,2L2,1Z" fill="black"/></svg>"#;
        let shape = parse_wordmark(svg).unwrap();
        assert_eq!(shape.view, (4.0, 8.0));
        assert_eq!(shape.subpaths.len(), 2);
        assert_eq!(shape.subpaths[0], vec![(0.0, 0.0), (4.0, 0.0), (4.0, 8.0), (0.0, 8.0)]);
        assert!(parse_wordmark(b"not svg").is_none());
        // Two cards of one palette and message count in different messages or components are told apart.
        assert_ne!(checkpoint_card_id(1, "c1"), checkpoint_card_id(2, "c1"));
        assert_ne!(checkpoint_card_id(1, "c1"), checkpoint_card_id(1, "c2"));
    }

    /// The earned line counts the face options `trait_status` unlocks (Default always, Common with any voice
    /// percentile, Rare, Epic and Ultra from 70, 80 and 95, Nitro with Nitro) and keeps the count apart for its
    /// mono bold primary style. Locked tiles show their picture at 30% saturation with its alpha untouched.
    #[test]
    fn lab_earned_count_and_locked_tile_saturation_follow_the_official_css() {
        let faces = options_for_tab(TraitTab::Face, 0);
        let counts = |stats: &CheckpointStats, nitro| lab_earned_counts(TraitTab::Face, &faces, stats, nitro);
        let mut stats = CheckpointStats::default();
        assert_eq!(counts(&stats, false), (5, 15));
        assert_eq!(counts(&stats, true), (7, 15));
        stats.has_personal = true;
        stats.voice_minutes = 30;
        assert_eq!(counts(&stats, false), (7, 15));
        stats.voice_percentile = Some(75.);
        assert_eq!(counts(&stats, false), (9, 15));
        stats.voice_percentile = Some(96.);
        assert_eq!(counts(&stats, false), (13, 15));
        assert_eq!(counts(&stats, true), (15, 15));

        let (earned, total) = counts(&stats, false);
        let runs = earned_header_runs(TraitTab::Face, earned, total);
        let counts: Vec<&str> = runs
            .iter()
            .filter(|(_, count)| *count)
            .map(|(text, _)| text.as_str())
            .collect();
        assert_eq!(counts, ["13/15"]);
        assert!(runs.iter().any(|(text, count)| !count && !text.is_empty()));

        // `saturate(.3)` keeps every pixel's alpha, a semi-transparent edge's too, and moves its colour 70% of the
        // way to its luma; a grey pixel stays as it is.
        let mut edge = [200, 40, 40, 128];
        saturate_pixel(&mut edge, TILE_SATURATION);
        assert_eq!(edge, [112, 64, 64, 128]);
        let mut grey = [90, 90, 90, 255];
        saturate_pixel(&mut grey, TILE_SATURATION);
        assert_eq!(grey, [90, 90, 90, 255]);
        let mut png = Vec::new();
        let source = image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([200, 40, 40, if x == 0 { 255 } else { 77 }]));
        source
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let picture = dimmed_tile_picture(&png).expect("the thumbnail decodes");
        let bgra = picture.as_bytes(0).unwrap();
        assert_eq!(bgra, [64, 64, 112, 255, 64, 64, 112, 77]);
    }

    /// The cube culls the faces turned away from the eye and edges its opaque faces at 2/512 of a face (`rc`).
    #[test]
    fn emoji_cube_culls_back_faces_and_scales_edges_to_the_texture() {
        assert!(cube_face_visible(1.));
        assert!(!cube_face_visible(-1.));
        assert!(!cube_face_visible(0.));
        // Turned slightly toward the viewer's plane but still away from the eye under the perspective.
        assert!(!cube_face_visible(0.2));
        assert!(cube_face_visible(0.3));
        assert_eq!(cube_edge_width(512.), 2.);
        assert_eq!(cube_edge_width(140.), 1.);
    }

    /// Every face shows the emoji texture the right way round from outside the cube: the texture's right (corner 0
    /// to 1) crossed with its down (corner 0 to 3) points out of the cube.
    #[test]
    fn emoji_cube_faces_show_the_texture_unmirrored_from_outside() {
        for face in CUBE_FACES {
            let [a, b, _, d] = face.map(|v| CUBE_VERTS[v]);
            let right = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let down = [d[0] - a[0], d[1] - a[1], d[2] - a[2]];
            let normal = [
                right[1] * down[2] - right[2] * down[1],
                right[2] * down[0] - right[0] * down[2],
                right[0] * down[1] - right[1] * down[0],
            ];
            let centre: [f32; 3] = std::array::from_fn(|axis| face.iter().map(|&v| CUBE_VERTS[v][axis]).sum::<f32>() / 4.);
            let outward: f32 = (0..3).map(|axis| normal[axis] * centre[axis]).sum();
            assert!(outward > 0., "face {face:?} shows the emoji mirrored");
        }
    }

    /// The face texture is the emoji stretched over a black square (`drawImage(d.current, 0, 0, s.width,
    /// s.height)` after a black fill), from SVG or raster bytes, and each face takes it corner to corner.
    #[test]
    fn emoji_cube_face_texture_covers_every_face() {
        let side = CUBE_FACE_PX as usize;
        let at = |face: &tiny_skia::Pixmap, x: usize, y: usize| {
            let i = (y * face.width() as usize + x) * 4;
            <[u8; 4]>::try_from(&face.data()[i..i + 4]).unwrap()
        };
        // A half-covered SVG: the red left half is stretched over the left of the face, the rest is black.
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="2" height="4" fill="#ff0000"/></svg>"##;
        let face = cube_face_texture(svg).expect("the SVG emoji renders");
        assert_eq!((face.width() as usize, face.height() as usize), (side, side));
        assert_eq!(at(&face, 10, side / 2), [255, 0, 0, 255]);
        assert_eq!(at(&face, side - 10, side / 2), [0, 0, 0, 255]);
        // A half-transparent raster emoji is drawn over black, so the face stays opaque.
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 128]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let face = cube_face_texture(&png).expect("the PNG emoji decodes");
        let [r, g, b, a] = at(&face, side / 2, side / 2);
        assert_eq!((r, g, a), (0, 0, 255));
        assert!(b.abs_diff(128) <= 1, "blue {b}");

        // A 2x2 texture (red, green / blue, white) on a 20px face at (10, 10): each corner of the face shows its
        // corner of the texture, and nothing is drawn outside the face.
        let texture = tiny_skia::Pixmap::from_vec(
            vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255],
            tiny_skia::IntSize::from_wh(2, 2).unwrap(),
        )
        .unwrap();
        let mut frame = tiny_skia::Pixmap::new(40, 40).unwrap();
        fill_textured_face(&mut frame, &texture, |s, t| (10. + 20. * s, 10. + 20. * t));
        assert_eq!(at(&frame, 12, 12), [255, 0, 0, 255]);
        assert_eq!(at(&frame, 27, 12), [0, 255, 0, 255]);
        assert_eq!(at(&frame, 12, 27), [0, 0, 255, 255]);
        assert_eq!(at(&frame, 27, 27), [255, 255, 255, 255]);
        assert_eq!(at(&frame, 5, 5), [0, 0, 0, 0]);
        assert_eq!(at(&frame, 35, 20), [0, 0, 0, 0]);
        // A face turned in space keeps the texture on its corners.
        let mut frame = tiny_skia::Pixmap::new(40, 40).unwrap();
        fill_textured_face(&mut frame, &texture, |s, t| (30. - 20. * t, 10. + 20. * s));
        assert_eq!(at(&frame, 27, 12), [255, 0, 0, 255]);
        assert_eq!(at(&frame, 27, 27), [0, 255, 0, 255]);
        assert_eq!(at(&frame, 12, 12), [0, 0, 255, 255]);
    }

    /// Curves in the wordmark outline follow the curve instead of cutting straight to its end point.
    #[test]
    fn wordmark_curves_are_flattened_along_the_curve() {
        let svg = br#"<svg width="10" height="10" viewBox="0 0 10 10" xmlns="http://www.w3.org/2000/svg"><path d="M0,10Q5,-10 10,10ZM0,0C0,10 10,10 10,0Z" fill="black"/></svg>"#;
        let shape = parse_wordmark(svg).unwrap();
        assert_eq!(shape.subpaths.len(), 2);
        let (quad, cubic) = (&shape.subpaths[0], &shape.subpaths[1]);
        assert_eq!(quad.len(), 1 + WORDMARK_CURVE_STEPS);
        assert_eq!(cubic.len(), 1 + WORDMARK_CURVE_STEPS);
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        // The quadratic's midpoint is at (5, 0), the cubic's at (5, 7.5).
        assert!(near(quad[WORDMARK_CURVE_STEPS / 2], (5., 0.)));
        assert!(near(cubic[WORDMARK_CURVE_STEPS / 2], (5., 7.5)));
        assert!(near(*quad.last().unwrap(), (10., 10.)) && near(*cubic.last().unwrap(), (10., 0.)));
    }

    /// An RGBA APNG of `written` frames (each 33 ms) whose acTL declares `declared` frames.
    fn test_apng(width: u32, height: u32, declared: u32, written: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(declared, 0).unwrap();
            encoder.set_frame_delay(33, 1000).unwrap();
            let mut writer = encoder.write_header().unwrap();
            let pixels = vec![0x80u8; (width * height * 4) as usize];
            for _ in 0..written {
                writer.write_image_data(&pixels).unwrap();
            }
            let _ = writer.finish();
        }
        out
    }

    /// One real 1x1 frame, so release paths run `drop_image` on something.
    #[cfg(feature = "capture")]
    fn one_frame_anim() -> ApngAnim {
        let buffer = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        ApngAnim {
            delays: vec![100],
            total_ms: 100,
            frames: ApngFrames::All(vec![Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))]),
            started_ms: std::cell::Cell::new(None),
            retired: std::cell::RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn float_encoded_stats_gated_card_images_and_unicode_emoji_labels() {
        let body = json!({
            "stats": {
                "voice": { "total_voice_minutes": 120.6 },
                "messages": { "num_messages_sent": 1234.0 },
                "guilds": {
                    "guilds": [{
                        "guild": { "id": "10", "name": "Club" },
                        "num_days_interacted": 12.0
                    }]
                },
                "emojis": { "num_emojis_sent": 45.4, "emojis": [] },
                "games": {
                    "total_games_played": 3.0,
                    "total_days_played": 19.0,
                    "games": [{ "game": { "id": "20", "name": "Hades" }, "num_sessions": 7.0 }]
                },
                "sidekick": {
                    "user": { "id": "30", "username": "ally" },
                    "num_messages_sent": 88.0,
                    "num_voice_minutes": 42.2
                },
                "power": { "power_level": 900.0, "power_level_percentile": 75.0 }
            },
            "global_stats": {
                "voice": { "peak_hour_utc": 20.0 },
                "messages": { "num_words_sent": 50000.0 },
                "emojis": { "num_emojis_sent": 999.0 },
                "games": { "num_users_played_every_day": 42.0 }
            }
        });
        let parsed = CheckpointStats::from_response(&body);
        assert_eq!(parsed.voice_minutes, 121);
        assert_eq!(parsed.messages_sent, 1234);
        assert_eq!(parsed.guilds[0].days, 12);
        assert_eq!(parsed.emojis_sent, 45);
        assert_eq!(parsed.total_games_played, 3);
        assert_eq!(parsed.total_days_played, 19);
        assert_eq!(parsed.games[0].sessions, 7);
        assert_eq!(parsed.sidekick.as_ref().unwrap().messages, 88);
        assert_eq!(parsed.sidekick.as_ref().unwrap().voice_minutes, 42);
        assert_eq!(parsed.power_level, 900);
        assert_eq!(parsed.global.voice_peak_hour_utc, Some(20));
        assert_eq!(parsed.global.words_sent, 50000);
        assert_eq!(parsed.global.emojis_sent, 999);
        assert_eq!(parsed.global.users_played_every_day, 42);

        let card_stats = ParsedCardStats::from_json(&json!({
            "total_voice_minutes": 99.6,
            "num_messages_sent": 500.0,
            "num_emojis_sent": 15.0,
            "total_days_played": 8.0,
            "top_guild_num_days_interacted": 11.0,
            "power_level": 400.0
        }))
        .unwrap();
        assert_eq!(card_stats.total_voice_minutes, 100);
        assert_eq!(card_stats.num_messages_sent, 500);
        assert_eq!(card_stats.num_emojis_sent, 15);
        assert_eq!(card_stats.total_days_played, 8);
        assert_eq!(card_stats.top_guild_days, 11);
        assert_eq!(card_stats.power_level, 400);

        // Gated-off V2026 and unknown versions must fetch zero CDN images.
        let v2026 = json!({
            "version": 1,
            "card_color_palette": 1,
            "character": { "base": 1, "face": 1, "outfit": 1, "hat": 0, "shoes": 1, "wearable": 0, "aura": 0 }
        });
        assert!(Root::checkpoint_card_wanted_images(&v2026, false).is_empty());
        assert!(!Root::checkpoint_card_wanted_images(&v2026, true).is_empty());
        assert!(Root::checkpoint_card_wanted_images(&json!({ "version": 99 }), true).is_empty());
        assert!(Root::checkpoint_card_wanted_images(&json!({}), true).is_empty());

        // V2025 cards always fetch their assets including top_emoji and top_game icons.
        let v2025 = json!({
            "version": 0,
            "card_id": 2,
            "top_emoji": { "emoji_id": "12345", "emoji_name": "party" },
            "top_game": { "application_id": "2002", "application_image_id": "abchash" }
        });
        let wanted_v25 = Root::checkpoint_card_wanted_images(&v2025, false);
        assert!(wanted_v25.iter().any(|(k, _)| k == "cp-emoji:12345"));
        assert!(wanted_v25.iter().any(|(k, _)| k == "cp-game-icon:2002"));

        // Unicode top emoji labels resolve surrogate names to `:name:`.
        assert_eq!(top_emoji_label("🔥", false), ":fire:");
        assert_eq!(top_emoji_label("custom_smile", true), ":custom_smile:");
    }

    #[cfg(feature = "capture")]
    #[test]
    fn account_popout_entry_respects_experiment_and_renders_with_overlay_surface() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                // 1. Disabled by default: account popout entry & user profile popout card return None.
                root.update(cx, |root, cx| {
                    root.stores.experiments.set_override(EXP_MAIN, Some(0));
                    let me_id = root.stores.current_user.as_ref().map(|u| u.id).unwrap_or(1);
                    let palette = root.profile_palette(me_id, None, false);
                    assert!(
                        root.checkpoint_status_menu_card(
                            &palette,
                            false,
                            rgba(0x2b2d31ff),
                            rgba(0x00000000),
                            cx
                        )
                        .is_none()
                    );
                    assert!(
                        root.checkpoint_user_profile_popout_card(&palette, cx)
                            .is_none()
                    );
                    // 2. Enabled: renders inside the themed overlay card surface + user profile card.
                    root.stores.experiments.set_override(EXP_MAIN, Some(1));
                    assert!(
                        root.checkpoint_status_menu_card(
                            &palette,
                            false,
                            rgba(0x2b2d31ff),
                            rgba(0x00000000),
                            cx
                        )
                        .is_some()
                    );
                    assert!(
                        root.checkpoint_user_profile_popout_card(&palette, cx)
                            .is_some()
                    );
                    // 3. Clicking triggers fetch-before-open (sets checkpoint_fetching = true, layer not open yet).
                    root.open_checkpoint_2026(true, false, false, cx);
                    assert!(root.checkpoint_fetching);
                    assert!(root.checkpoint_2026.is_none());
                    // 4. Error response clears fetching and does NOT open the layer.
                    assert!(root.handle_checkpoint_response(
                        KEY_GET,
                        &json!({ "_error": "500" }),
                        cx
                    ));
                    assert!(!root.checkpoint_fetching);
                    assert!(root.checkpoint_2026.is_none());
                });
                cx.refresh().unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "capture")]
    #[test]
    fn checkpoint_slide_opens_navigates_and_draws_in_capture_window() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    let body = realistic_checkpoint_fixture();
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    assert_eq!(
                        root.checkpoint_2026.as_ref().map(|c| c.slide),
                        Some(CheckpointSlide::Home)
                    );
                    root.checkpoint_advance(cx);
                    assert_eq!(
                        root.checkpoint_2026.as_ref().map(|c| c.slide),
                        Some(CheckpointSlide::Introduction)
                    );
                    root.goto_checkpoint_slide(CheckpointSlide::EmojiStats, cx);
                    assert_eq!(
                        root.checkpoint_2026.as_ref().map(|c| c.slide),
                        Some(CheckpointSlide::EmojiStats)
                    );
                });
                // Draw frame with animated clock frozen at t=0 and t=500ms, ensuring zero panics.
                motion::freeze(Some(0.0));
                cx.refresh().unwrap();
                motion::freeze(Some(500.0));
                cx.refresh().unwrap();
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "capture")]
    #[test]
    fn sidekick_dm_send_guards_capture_text_and_respect_eligibility() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let drain = |q: &mut crate::net::RequestQueue| -> Vec<Request> {
                    let mut out = Vec::new();
                    while let Some(r) = q.try_recv() {
                        out.push(r);
                    }
                    out
                };

                root.update(cx, |root, cx| {
                    let body = realistic_checkpoint_fixture();
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    root.goto_checkpoint_slide(CheckpointSlide::Sidekick, cx);
                    let _ = drain(&mut queue);

                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    let sidekick_id = cp.stats.sidekick.as_ref().unwrap().user.id.clone();
                    // Starts empty; empty text never sends.
                    assert!(cp.sidekick_text.is_empty());
                    assert!(!root.can_dm_sidekick(&sidekick_id));
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // Even with non-empty text, ineligible user never sends.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "hi".to_owned();
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // Mark sidekick as friend -> now eligible.
                    let uid: dc_state::Id = sidekick_id.parse().unwrap();
                    root.stores.relationships.insert(uid, 1);
                    assert!(root.can_dm_sidekick(&sidekick_id));

                    // Whitespace-only still never sends.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "   \n ".to_owned();
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // Enter key inserts newline and never sends.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "hello".to_owned();
                    root.checkpoint_2026.as_mut().unwrap().sidekick_editing = true;
                    let enter_ev = KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    assert!(root.checkpoint_key_down(&enter_ev, cx));
                    assert_eq!(root.checkpoint_2026.as_ref().unwrap().sidekick_text, "hello\n");
                    assert!(drain(&mut queue).is_empty());

                    // `@silent` alone leaves nothing to post.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = " @silent ".to_owned();
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // First send captures trimmed text and opens DM channel once, with the official body.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "  gg this year  ".to_owned();
                    root.send_sidekick_dm(cx);
                    let reqs = drain(&mut queue);
                    assert_eq!(reqs.len(), 1);
                    assert!(matches!(
                        &reqs[0],
                        Request::Rest { route, body: Some(b), .. }
                            if route == "/users/@me/channels"
                                && b["recipients"] == json!([sidekick_id])
                                && b.get("recipient_id").is_none()
                    ));
                    assert!(root.checkpoint_2026.as_ref().unwrap().sidekick_dm_sending);

                    // Second click while in flight is ignored; mutating text does not alter captured payload.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "mutated".to_owned();
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // Channel reply posts the captured trimmed message.
                    assert!(root.handle_checkpoint_response(
                        KEY_SIDEKICK_DM_CHANNEL,
                        &json!({ "id": "999001" }),
                        cx
                    ));
                    let reqs = drain(&mut queue);
                    assert_eq!(reqs.len(), 1);
                    assert!(matches!(
                        &reqs[0],
                        Request::Rest { route, body: Some(b), .. }
                            if route == "/channels/999001/messages" && b["content"] == "gg this year"
                    ));

                    // Message send ok clears text and arms the already-sent guard.
                    assert!(root.handle_checkpoint_response(
                        KEY_SIDEKICK_DM_SEND,
                        &json!({ "id": "1" }),
                        cx
                    ));
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(cp.sidekick_dm_sent);
                    assert!(!cp.sidekick_dm_sending);
                    assert!(cp.sidekick_text.is_empty());

                    // Even if text were set again, sent guard prevents duplicate DM.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "again".to_owned();
                    root.send_sidekick_dm(cx);
                    assert!(drain(&mut queue).is_empty());

                    // With a 1:1 DM already open, the message goes straight to it.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_dm_sent = false;
                    root.stores.private_channels.push(dc_state::PrivateChannel {
                        id: 424242,
                        kind: 1,
                        recipients: vec![uid],
                        last_message_id: 0,
                        name: None,
                        icon: None,
                        application_id: None,
                        owner_id: None,
                        flags: 0,
                        message_request: false,
                        spam: false,
                        request_timestamp: None,
                        blocked_user_warning_dismissed: false,
                    });
                    root.send_sidekick_dm(cx);
                    let reqs = drain(&mut queue);
                    assert_eq!(reqs.len(), 1);
                    assert!(matches!(
                        &reqs[0],
                        Request::Rest { key: Some(key), route, body: Some(b), .. }
                            if key == KEY_SIDEKICK_DM_SEND
                                && route == "/channels/424242/messages"
                                && b["content"] == "again"
                    ));
                    root.stores.private_channels.retain(|dm| dm.id != 424242);
                    assert!(root.handle_checkpoint_response(KEY_SIDEKICK_DM_SEND, &json!({ "id": "2" }), cx));

                    // A send clicked just before Checkpoint closes still goes out once the channel opens.
                    root.checkpoint_2026.as_mut().unwrap().sidekick_dm_sent = false;
                    root.checkpoint_2026.as_mut().unwrap().sidekick_text = "late".to_owned();
                    root.send_sidekick_dm(cx);
                    assert_eq!(drain(&mut queue).len(), 1);
                    root.checkpoint_2026 = None;
                    assert!(root.handle_checkpoint_response(
                        KEY_SIDEKICK_DM_CHANNEL,
                        &json!({ "id": "999002" }),
                        cx
                    ));
                    let reqs = drain(&mut queue);
                    assert!(matches!(
                        reqs.as_slice(),
                        [Request::Rest { route, body: Some(b), .. }]
                            if route == "/channels/999002/messages" && b["content"] == "late"
                    ));
                    assert!(root.checkpoint_sidekick_pending.is_none());
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "capture")]
    #[test]
    fn save_waits_for_response_escape_substates_and_close_cleans_up_state() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));

                root.update(cx, |root, cx| {
                    // 1. Popout closes when GET /checkpoint fails.
                    root.status_popout = Some(Default::default());
                    root.open_checkpoint_2026(true, false, false, cx);
                    assert!(root.handle_checkpoint_response(
                        KEY_GET,
                        &json!({ "_error": "500" }),
                        cx
                    ));
                    assert!(root.status_popout.is_none());
                    assert!(root.checkpoint_2026.is_none());

                    // 2. Late GET reply with no fetch pending is ignored.
                    let body = realistic_checkpoint_fixture();
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    assert!(root.checkpoint_2026.is_none());

                    // 3. Normal open -> FinalizeCharacter -> save waits for response.
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    root.goto_checkpoint_slide(CheckpointSlide::FinalizeCharacter, cx);
                    while queue.try_recv().is_some() {}

                    root.trigger_checkpoint_save(cx);
                    assert_eq!(
                        root.checkpoint_2026.as_ref().map(|c| c.slide),
                        Some(CheckpointSlide::FinalizeCharacter)
                    );
                    assert!(root.checkpoint_2026.as_ref().unwrap().saving);
                    let req = queue.try_recv().expect("save request");
                    assert!(matches!(
                        req,
                        Request::Rest { method, route, .. }
                            if method == reqwest::Method::POST && route == "/checkpoint/complete"
                    ));

                    // Save failure keeps user on FinalizeCharacter with saved_character == false.
                    assert!(root.handle_checkpoint_response(
                        KEY_COMPLETE,
                        &json!({ "_error": "500" }),
                        cx
                    ));
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::FinalizeCharacter);
                    assert!(!cp.saving);
                    assert!(!cp.saved_character);

                    // Save success advances to Summary.
                    root.trigger_checkpoint_save(cx);
                    let _ = queue.try_recv();
                    assert!(root.handle_checkpoint_response(KEY_COMPLETE, &json!({}), cx));
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::Summary);
                    assert!(cp.saved_character);

                    // 4. Escape closes More dropdown and volume slider before closing Checkpoint.
                    root.checkpoint_2026.as_mut().unwrap().more_dropdown_open = true;
                    root.checkpoint_2026.as_mut().unwrap().volume_slider_open = true;
                    assert!(root.close_top_overlay_modal(cx));
                    assert!(!root.checkpoint_2026.as_ref().unwrap().more_dropdown_open);
                    assert!(root.checkpoint_2026.as_ref().unwrap().volume_slider_open);
                    assert!(root.close_top_overlay_modal(cx));
                    assert!(!root.checkpoint_2026.as_ref().unwrap().volume_slider_open);
                    assert!(root.checkpoint_2026.is_some());

                    // 5. Closing Checkpoint drops APNG frames and removes cp-apng:* keys from requested.
                    let key = apng_key("clyde-1");
                    root.checkpoint_apng.insert(
                        key.clone(),
                        one_frame_anim(),
                    );
                    root.requested.insert(key.clone());
                    assert!(root.close_top_overlay_modal(cx));
                    assert!(root.checkpoint_2026.is_none());
                    assert!(root.checkpoint_apng.is_empty());
                    assert!(!root.requested.contains(&key));
                });
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A late or duplicate APNG download is not decoded; hiding the window releases the loops; navigation waits
    /// for a save and the beam; a press outside the sidekick box ends typing there.
    #[cfg(feature = "capture")]
    #[test]
    fn apng_guards_memory_release_nav_lock_and_sidekick_click_away() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let logo = root.update(cx, |root, cx| {
                    let body = realistic_checkpoint_fixture();
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    while queue.try_recv().is_some() {}
                    let logo = root
                        .active_checkpoint_apng_keys()
                        .into_iter()
                        .find(|k| k.contains("clyde-"))
                        .unwrap();
                    // A loop that is already playing is not decoded again.
                    root.checkpoint_apng.insert(logo.clone(), one_frame_anim());
                    root.checkpoint_apng_fetched(&logo, test_apng(4, 4, 2, 2), cx);
                    // A loop for a slide that is no longer shown is not decoded and may be asked for again.
                    let globe = apng_key("voice-bg");
                    root.requested.insert(globe.clone());
                    root.checkpoint_apng_fetched(&globe, test_apng(4, 4, 2, 2), cx);
                    assert!(!root.requested.contains(&globe));
                    logo
                });
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(matches!(
                        &root.checkpoint_apng[&logo].frames,
                        ApngFrames::All(frames) if frames.len() == 1
                    ));
                    assert!(!root.checkpoint_apng.contains_key(&apng_key("voice-bg")));

                    // Hidden: the kept loops go with the other animation loops.
                    root.release_memory(super::super::memory_release::Reason::Hidden, cx);
                    assert!(root.checkpoint_apng.is_empty());
                    assert!(!root.requested.iter().any(|k| k.starts_with(APNG_PREFIX)));

                    // Back, ArrowLeft and the dots wait for the save and the beam.
                    root.goto_checkpoint_slide(CheckpointSlide::FinalizeCharacter, cx);
                    root.checkpoint_2026.as_mut().unwrap().saving = true;
                    root.checkpoint_go_back(cx);
                    root.checkpoint_jump_to_stage(CheckpointStage::Voice, cx);
                    assert_eq!(
                        root.checkpoint_2026.as_ref().unwrap().slide,
                        CheckpointSlide::FinalizeCharacter
                    );
                    let cp = root.checkpoint_2026.as_mut().unwrap();
                    cp.saving = false;
                    cp.beam_out_started_ms = Some(1000.0);
                    root.checkpoint_go_back(cx);
                    assert_eq!(
                        root.checkpoint_2026.as_ref().unwrap().slide,
                        CheckpointSlide::FinalizeCharacter
                    );
                    root.checkpoint_2026.as_mut().unwrap().beam_out_started_ms = None;
                    root.checkpoint_go_back(cx);
                    assert_ne!(
                        root.checkpoint_2026.as_ref().unwrap().slide,
                        CheckpointSlide::FinalizeCharacter
                    );

                    // Typing in the sidekick box ends on a press elsewhere, so the arrows work again.
                    root.goto_checkpoint_slide(CheckpointSlide::Sidekick, cx);
                    root.checkpoint_2026.as_mut().unwrap().sidekick_editing = true;
                    root.leave_sidekick_box(cx);
                    assert!(!root.checkpoint_2026.as_ref().unwrap().sidekick_editing);
                    let right = KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("right").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    assert!(root.checkpoint_key_down(&right, cx));
                    assert_ne!(root.checkpoint_2026.as_ref().unwrap().slide, CheckpointSlide::Sidekick);
                });
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// The close and beam-out timers finish on their own with a running clock and no frame drawn, and closing drops
    /// the decoded APNG frames and their `requested` keys.
    #[cfg(feature = "capture")]
    #[test]
    fn close_and_save_timers_finish_without_a_drawn_frame() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(None);
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    let body = realistic_checkpoint_fixture();
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    root.goto_checkpoint_slide(CheckpointSlide::FinalizeCharacter, cx);
                    while queue.try_recv().is_some() {}
                    root.trigger_checkpoint_save(cx);
                    // A second click while the save is in flight sends nothing.
                    let _ = queue.try_recv();
                    root.trigger_checkpoint_save(cx);
                    assert!(queue.try_recv().is_none());
                    assert!(root.handle_checkpoint_response(KEY_COMPLETE, &json!({}), cx));
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::FinalizeCharacter);
                    assert!(cp.beam_out_started_ms.is_some());
                    // Save is still blocked while the beam runs.
                    root.trigger_checkpoint_save(cx);
                    assert!(queue.try_recv().is_none());
                });
                cx.executor().advance_clock(Duration::from_millis(BEAM_OUT_MS as u64 + 50));
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::Summary);
                    assert!(cp.beam_out_started_ms.is_none());
                    let key = apng_key("clyde-1");
                    root.checkpoint_apng.insert(
                        key.clone(),
                        one_frame_anim(),
                    );
                    root.requested.insert(key);
                    root.close_checkpoint_2026(cx);
                    assert!(root.checkpoint_2026.is_some(), "the 150ms fade runs first");
                });
                cx.executor()
                    .advance_clock(Duration::from_millis(OVERLAY_TRANSITION_MS as u64 + 50));
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    assert!(root.checkpoint_2026.is_none());
                    assert!(root.checkpoint_apng.is_empty());
                    assert!(!root.requested.iter().any(|k| k.starts_with(APNG_PREFIX)));
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn backdrop_video_follows_the_official_layer() {
        use CheckpointSlide as S;
        assert!(bg_video_visible(S::Home) && bg_video_visible(S::VoiceStats) && bg_video_visible(S::Share));
        assert!(!bg_video_visible(S::Introduction) && !bg_video_visible(S::VoiceFace));
        assert!(!bg_video_visible(S::FinalizeCharacter));
        assert!(BG_VIDEO_URL.contains("/a7a4300630ed2733") && BG_VIDEO_URL.ends_with(".webm"));

        let mut cp = CheckpointState::new(&serde_json::json!({}), false, CheckpointPrefs::default(), 0.0);
        assert_eq!(cp.bg_video_shown_ms, f64::NEG_INFINITY, "visible from the start: no fade");
        cp.slide = S::VoiceStats;
        assert_eq!(bg_video_gradient_start(&cp), 0x3bd4f2ff);
        cp.slide = S::Summary;
        assert_eq!(bg_video_gradient_start(&cp), cp.palette_for_slide().primary);
        let key = bg_video_key(0x3bd4f2ff, (1440, 810), false);
        assert!(key.starts_with(APNG_PREFIX));
        assert_eq!(bg_video_spec_from_key(&key), Some((0x3bd4f2ff, (1440, 810), false)));
        let still = bg_video_key(0x3bd4f2ff, (1440, 810), true);
        assert_ne!(still, key, "the reduced-motion still is a stream of its own");
        assert_eq!(bg_video_spec_from_key(&still), Some((0x3bd4f2ff, (1440, 810), true)));
        assert_eq!(bg_video_spec_from_key(&apng_key("clyde-1")), None);
        assert_eq!(bg_video_device_viewport((1280., 720.), 1.5), (1920, 1080));
        assert_eq!(bg_video_device_viewport((0., 0.), 1.5), (0, 0));
        // Under the clip's size the frames follow the device pixels; above it only the shape counts.
        assert_eq!(bg_video_viewport((1280., 720.), 1.), (1280, 720));
        assert_eq!(bg_video_viewport((1280., 720.), 1.5), (1440, 810));
        assert_eq!(bg_video_viewport((1920., 1080.), 1.), (1440, 810));
        assert_eq!(bg_video_viewport((2560., 1440.), 1.), (1440, 810));
        assert_eq!(bg_video_viewport((1000., 2000.), 1.), (630, 1260));
        assert_eq!(bg_video_viewport((0., 0.), 1.5), (0, 0));
        for logical in [(1920., 1080.), (2560., 1440.), (1000., 2000.)] {
            let device = bg_video_device_viewport(logical, 1.);
            let capped = bg_video_viewport(logical, 1.);
            let (dw, dh) = (device.0 as f32, device.1 as f32);
            assert_eq!(
                bg_video_size(BG_VIDEO_NATURAL, (dw, dh)),
                bg_video_size(BG_VIDEO_NATURAL, (capped.0 as f32, capped.1 as f32)),
                "{logical:?}: the same frame size"
            );
            assert!((dw / dh - capped.0 as f32 / capped.1 as f32).abs() < 1e-3, "{logical:?}: the same shape");
        }

        // `object-fit: cover`, never above the clip's own size.
        assert_eq!(bg_video_size((1440, 1260), (1280., 720.)), (1280, 1120));
        assert_eq!(bg_video_size((1440, 1260), (2560., 1440.)), (1440, 1260));
        assert_eq!(bg_video_size((1440, 1260), (0., 0.)), (1440, 1260));

        // 166.25deg runs from the top-left corner (0) to the bottom-right one (1), the stops at 13.52% and 79.19%.
        assert!(bg_gradient_position(0., 0., 1000., 800.).abs() < 1e-4);
        assert!((bg_gradient_position(1000., 800., 1000., 800.) - 1.).abs() < 1e-4);
        assert!((bg_gradient_position(500., 400., 1000., 800.) - 0.5).abs() < 1e-4);
        assert!(bg_gradient_position(1000., 0., 1000., 800.) < bg_gradient_position(0., 800., 1000., 800.));
        assert_eq!(bg_gradient_color(0.1, 0x3bd4f2ff), [59., 212., 242.]);
        assert_eq!(bg_gradient_color(0.9, 0x3bd4f2ff), [17., 51., 62.]);

        let mut frame = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]));
        multiply_bg_gradient(&mut frame, (4., 4.), 0x3bd4f2ff);
        let corner = frame.get_pixel(0, 0).0;
        assert_eq!(corner, [242, 212, 59, 255], "BGRA, start colour in the top-left corner");
        let far = frame.get_pixel(3, 3).0;
        assert!(far[0] < 100 && far[3] == 255, "dark end colour bottom-right: {far:?}");
    }

    #[test]
    fn backdrop_video_streams_blended_frames_and_rests_under_reduced_motion() {
        let clip = include_bytes!("../../../tests/fixtures/av1_clip.webm");
        let recv = |anim: &ApngAnim| {
            let ApngFrames::Stream { rx, .. } = &anim.frames else {
                panic!("the backdrop is streamed");
            };
            rx.recv_timeout(Duration::from_secs(20)).expect("a frame")
        };
        let anim = decode_bg_video(clip, (32., 24.), 0x000000ff, false).expect("clip opens");
        assert_eq!(anim.delays.len(), 6);
        let (index, frame) = recv(&anim);
        assert_eq!(index, 0);
        let size = frame.size(0);
        assert_eq!((size.width.0, size.height.0), (32, 24), "kept at cover size");
        let pixels = frame.as_bytes(0).unwrap();
        assert_eq!(&pixels[..3], &[0, 0, 0], "a black gradient start multiplies the corner to black");
        let (next, _) = recv(&anim);
        assert_eq!(next, 1);
        drop(anim);

        // Under reduced motion only the picture the loop shows 1 s in is kept: no stream, no decoder thread.
        let still = decode_bg_video(clip, (32., 24.), 0x3bd4f2ff, true).expect("clip opens");
        let ApngFrames::All(kept) = &still.frames else {
            panic!("the still is one decoded picture");
        };
        assert_eq!(kept.len(), 1);
        assert_eq!(still.next_frame_in_ms(0.), None);
        let played = decode_bg_video(clip, (32., 24.), 0x3bd4f2ff, false).expect("clip opens");
        let frames: Vec<_> = (0..played.delays.len()).map(|_| recv(&played)).collect();
        let want = played.frame_index_at(BG_VIDEO_STILL_MS);
        assert_eq!(frames[want].0, want);
        assert_eq!(kept[0].as_bytes(0), frames[want].1.as_bytes(0), "the still is the 1 s frame");
        let mut third = crate::video_clip::still_bgra(clip, (32, 24), 3).expect("a picture");
        multiply_bg_gradient(&mut third, (32., 24.), 0x3bd4f2ff);
        assert_eq!(Some(third.as_raw().as_slice()), frames[3].1.as_bytes(0));
        drop(played);
        assert!(decode_bg_video(&[1, 2, 3], (32., 24.), 0x3bd4f2ff, false).is_none());
    }

    #[test]
    fn failed_stream_stops_asking_for_frames() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        drop(tx);
        let anim = ApngAnim {
            delays: vec![40, 40],
            total_ms: 80,
            frames: ApngFrames::Stream {
                rx,
                shown: std::cell::RefCell::new(None),
                failed: std::cell::Cell::new(false),
            },
            started_ms: std::cell::Cell::new(None),
            retired: std::cell::RefCell::new(Vec::new()),
        };
        assert_eq!(anim.next_frame_in_ms(0.), Some(16.), "waiting for the first frame");
        assert!(anim.frame_at(0.).is_none());
        assert_eq!(anim.next_frame_in_ms(0.), None, "a decoder that never started does not keep redrawing");
        assert!(anim.stream_failed());

        // The fade runs from the slide change, or from a restarted loop's first frame; not on open.
        assert_eq!(bg_video_fade_start(f64::NEG_INFINITY, Some(500.)), f64::NEG_INFINITY);
        assert_eq!(bg_video_fade_start(100., None), 100.);
        assert_eq!(bg_video_fade_start(100., Some(400.)), 400.);
        assert_eq!(bg_video_fade_start(100., Some(50.)), 100.);
    }

    /// The backdrop is asked for on Home, decoded into a loop, let go on a lab step and when hidden, and a clip
    /// this system cannot decode is not downloaded again.
    #[cfg(feature = "capture")]
    #[test]
    fn backdrop_video_is_kept_only_while_its_layer_shows() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.run_until_parked();
                let mut key = String::new();
                let asked = |root: &mut Root, key: &String| {
                    let asked = root.avatar_wants.borrow().iter().any(|(k, _)| k == key);
                    root.avatar_wants.borrow_mut().clear();
                    asked
                };
                root.update(cx, |root, cx| {
                    let body = realistic_checkpoint_fixture();
                    root.open_checkpoint_2026(false, false, false, cx);
                    assert!(root.handle_checkpoint_response(KEY_GET, &body, cx));
                    while queue.try_recv().is_some() {}
                    key = current_backdrop_key(root);
                    assert!(asked(root, &key), "Home asks for the backdrop");
                    let clip = include_bytes!("../../../tests/fixtures/av1_clip.webm").to_vec();
                    root.checkpoint_apng_fetched(&key, clip, cx);
                });
                let asked = |root: &mut Root| asked(root, &key);
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(root.checkpoint_apng.contains_key(&key));
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceFace, cx);
                    assert!(!root.checkpoint_apng.contains_key(&key), "a lab step lets it go");
                    assert!(!root.requested.contains(&key));
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceStats, cx);
                    assert!(asked(root), "a stats screen asks again");
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.bg_video_shown_ms, cp.slide_enter_ms, "and fades it in");

                    root.checkpoint_apng.insert(key.clone(), one_frame_anim());
                    root.release_memory(super::super::memory_release::Reason::Hidden, cx);
                    assert!(!root.checkpoint_apng.contains_key(&key), "hiding lets it go");

                    // A worker that ended before its first frame: not downloaded again.
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    drop(tx);
                    let failed = ApngAnim {
                        delays: vec![40],
                        total_ms: 40,
                        frames: ApngFrames::Stream {
                            rx,
                            shown: std::cell::RefCell::new(None),
                            failed: std::cell::Cell::new(false),
                        },
                        started_ms: std::cell::Cell::new(None),
                        retired: std::cell::RefCell::new(Vec::new()),
                    };
                    assert!(failed.frame_at(1000.).is_none());
                    root.checkpoint_apng.insert(key.clone(), failed);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceFace, cx);
                    asked(root);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceStats, cx);
                    assert!(!asked(root));
                    assert!(apng_is_static_only(&key));
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A message the catalog has is read there in every language; the texts it leaves out are English or Turkish. The
    /// language is the whole process's, so the check runs in one of its own.
    #[test]
    fn the_messages_of_the_catalog_follow_any_language() {
        const CHILD: &str = "GRAVECORD_TEST_CHECKPOINT_LANGUAGE";
        const NAME: &str = "the_messages_of_the_catalog_follow_any_language";
        assert_eq!(cp_fmt("i5nVyC", &[("count", "1,234")]), "1,234 hours");
        if std::env::var_os(CHILD).is_none() {
            let path = module_path!().split_once("::").unwrap().1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{path}::{NAME}")])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        dc_intl::install("lt", &["{\"y4M1na\":[\"Santrauka\"]}"]).unwrap();
        dc_intl::set_locale("lt");
        assert_eq!(cp_str("y4M1na"), "Santrauka");
        assert_eq!(cp_str("UjtEWE"), "Launch Checkpoint");
    }

    #[test]
    fn official_layout_helpers_match_the_css() {
        assert_eq!(hook_parts("Only you. [[Learn More]]"), ("Only you. ", Some("Learn More"), ""));
        assert_eq!(hook_parts("a [[b]] c"), ("a ", Some("b"), " c"));
        assert_eq!(hook_parts("plain"), ("plain", None, ""));
        assert_eq!(count_up_value(1000, 0., false), 0);
        assert_eq!(count_up_value(1000, 250., false), 500);
        assert_eq!(count_up_value(1000, 900., false), 1000);
        assert_eq!(count_up_value(1000, 0., true), 1000);
        assert_eq!(intro_fade(1800.), 0.);
        assert!((intro_fade(2300.) - 0.875).abs() < 1e-6);
        assert_eq!(intro_fade(4000.), 1.);
        assert_eq!(screen_inline_padding(200.), 16.);
        assert_eq!(screen_inline_padding(600.), 24.);
        assert_eq!(screen_inline_padding(2000.), 32.);
        assert_eq!(stat_loop_max_width(2000.), 546.);
        assert!((stat_loop_max_width(800.) - (519.855_6 - 114.368_23)).abs() < 0.01);
        assert_eq!(game_art_size(false, 400.), (135., 180.));
        assert_eq!(game_art_size(false, 2000.), (180., 240.));
        assert_eq!(game_art_size(true, 2000.), (220., 293.));
        assert_eq!(lab_picker_width(600., 600.), 248.);
        assert_eq!(lab_picker_width(2400., 900.), 424.);
        assert!((lab_picker_width(1000., 900.) - (1000. * 0.487 - 900. * 0.154 - 16.)).abs() < 0.01);
        let outline = svg_subpaths(GAME_FRAME_OUTLINE);
        assert_eq!(outline.len(), 4);
        assert_eq!(outline[0].len(), 6);
        assert_eq!(outline[0][1], (183.811, -2.));
        assert!(!first_game_frame_stripes().is_empty());
    }

    #[test]
    fn volume_slider_and_stage_icons_match_the_official_controls() {
        assert_eq!(volume_from_pointer(50., 100.), 0.);
        assert_eq!(volume_from_pointer(150., 100.), 0.5);
        assert_eq!(volume_from_pointer(400., 100.), 1.);
        assert_eq!(volume_icon(true, 1.), "vm_voice_x");
        assert_eq!(volume_icon(false, 0.), "vm_voice_x");
        assert_eq!(volume_icon(false, 0.5), "vm_voice_low");
        assert_eq!(volume_icon(false, 0.51), "plugin_uvs_speaker");
        assert_eq!(CheckpointStage::GameTime.icon_name(), "field_calendar");
        assert_eq!(CheckpointStage::Finalize.icon_name(), "theme_palette");
        assert_eq!(CheckpointStage::Emoji.icon_name(), "reaction");
    }

    #[test]
    fn guild_stats_keep_voice_and_messages() {
        let stats = CheckpointStats::from_response(&realistic_checkpoint_fixture());
        let first = &stats.guilds[0];
        assert_eq!((first.voice_minutes, first.messages, first.days), (2100, 6420, 248));
        assert_eq!((stats.guilds[1].voice_minutes, stats.guilds[1].messages), (920, 3210));
    }

    #[test]
    fn every_checkpoint_string_used_resolves() {
        let source = include_str!("checkpoint.rs");
        let mut missing = Vec::new();
        for call in ["cp_str(\"", "cp_fmt(\""] {
            for piece in source.split(call).skip(1) {
                let Some((key, _)) = piece.split_once('"') else { continue };
                if key.is_empty() || key.contains(' ') {
                    continue;
                }
                if cp_str(key).is_empty() {
                    missing.push(key.to_owned());
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "no text for {missing:?}");
    }

    #[cfg(feature = "capture")]
    #[test]
    fn wordmark_fetch_attempts_at_most_once_after_failure() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        static ATTEMPTED: AtomicBool = AtomicBool::new(false);
        let attempts = Arc::new(AtomicUsize::new(0));
        let app = gpui::TestAppContext::single();
        for _ in 0..3 {
            let counter = Arc::clone(&attempts);
            app.update(|cx| {
                ensure_wordmarks_loaded_with(
                    &ATTEMPTED,
                    move || {
                        counter.fetch_add(1, Ordering::SeqCst);
                        None
                    },
                    cx,
                );
            });
            app.run_until_parked();
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn intro_fade_schedules_first_frame_at_delay_end() {
        assert_eq!(intro_fade_next_frame_ms(1000.0, 1000.0, false), Some(2800.0));
        assert_eq!(intro_fade_next_frame_ms(1000.0, 2200.0, false), Some(2800.0));
        assert_eq!(intro_fade_next_frame_ms(1000.0, 2800.0, false), Some(2816.0));
        assert_eq!(intro_fade_next_frame_ms(1000.0, 3200.0, false), Some(3216.0));
        assert_eq!(intro_fade_next_frame_ms(1000.0, 3800.0, false), None);
        assert_eq!(intro_fade_next_frame_ms(1000.0, 1000.0, true), None);
    }

    #[cfg(feature = "capture")]
    #[test]
    fn lab_asset_requests_omit_unused_foreground_textures() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) =
                    app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    root.avatar_wants.borrow_mut().clear();
                    root.goto_checkpoint_slide(CheckpointSlide::Introduction, cx);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceFace, cx);
                    let image_keys: Vec<String> = root
                        .avatar_wants
                        .borrow()
                        .iter()
                        .map(|(k, _)| k.clone())
                        .collect();
                    assert!(image_keys.iter().any(|k| k == "cp-lab:sky"));
                    assert!(!image_keys.iter().any(|k| k == "cp-lab:fg-left"));
                    assert!(!image_keys.iter().any(|k| k == "cp-lab:fg-right"));
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn multiply_bg_gradient_fixed_point_matches_float_reference() {
        let mut reference = image::RgbaImage::from_fn(128, 72, |x, y| {
            image::Rgba([
                ((x * 13 + y * 7) & 0xff) as u8,
                ((x * 5 + y * 19) & 0xff) as u8,
                ((x * 23 + y * 3) & 0xff) as u8,
                255,
            ])
        });
        let mut actual = reference.clone();
        let viewport = (160.0, 90.0);
        let start = 0x3bd4f2ff;
        // Float reference matching the original formula.
        let (fw, fh) = (reference.width() as f32, reference.height() as f32);
        let k = (viewport.0 / fw).max(viewport.1 / fh);
        let (ox, oy) = ((fw * k - viewport.0) / 2.0, (fh * k - viewport.1) / 2.0);
        let step = bg_gradient_position(k, 0.0, viewport.0, viewport.1)
            - bg_gradient_position(0.0, 0.0, viewport.0, viewport.1);
        for (row, line) in reference.as_mut().as_chunks_mut::<{ 128 * 4 }>().0.iter_mut().enumerate() {
            let vy = (row as f32 + 0.5) * k - oy;
            let mut pos = bg_gradient_position(0.5 * k - ox, vy, viewport.0, viewport.1);
            for px in line.as_chunks_mut::<4>().0 {
                let [r, g, b] = bg_gradient_color(pos, start);
                pos += step;
                px[0] = (f32::from(px[0]) * b / 255.0).round() as u8;
                px[1] = (f32::from(px[1]) * g / 255.0).round() as u8;
                px[2] = (f32::from(px[2]) * r / 255.0).round() as u8;
            }
        }
        multiply_bg_gradient(&mut actual, viewport, start);
        let max_diff = reference
            .as_raw()
            .iter()
            .zip(actual.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 1, "fixed-point blend drifted by {max_diff}");
    }

    #[test]
    fn reduced_motion_stream_schedules_no_frames() {
        let (_tx, rx) = std::sync::mpsc::sync_channel(1);
        let pending = ApngAnim {
            delays: vec![40, 40],
            total_ms: 80,
            frames: ApngFrames::Stream {
                rx,
                shown: std::cell::RefCell::new(None),
                failed: std::cell::Cell::new(false),
            },
            started_ms: std::cell::Cell::new(None),
            retired: std::cell::RefCell::new(Vec::new()),
        };
        motion::begin_frame(true);
        let wait = pending.next_frame_in_ms(0.0);
        motion::begin_frame(false);
        assert_eq!(wait, None, "reduced motion must not poll at 60 Hz while a still is pending");
        assert_eq!(pending.next_frame_in_ms(0.0), Some(16.0), "a playing stream still waits for its first frame");
    }

    /// The backdrop key the open Checkpoint draws now.
    #[cfg(feature = "capture")]
    fn current_backdrop_key(root: &Root) -> String {
        bg_video_current_key(root.checkpoint_2026.as_ref().expect("Checkpoint is open"))
    }

    /// Whether `key` waits for the next frame's request or was already requested by a draw.
    #[cfg(feature = "capture")]
    fn asked_for(root: &Root, key: &String) -> bool {
        root.avatar_wants.borrow().iter().any(|(k, _)| k == key) || root.requested.contains(key)
    }

    /// A resize that changes the frames restarts the backdrop at the new size once the debounce has passed. The
    /// stream it replaces stays drawn until the new one shows a frame, and the layer does not fade in again.
    #[cfg(feature = "capture")]
    #[test]
    fn backdrop_restarts_at_device_px_on_debounced_resize() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.simulate_resize(gpui::size(px(1280.), px(720.)));
                cx.run_until_parked();
                let initial_key = root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    // Shown after a lab step, so the layer fades in once (from 1000 ms).
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceFace, cx);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceStats, cx);
                    let key = current_backdrop_key(root);
                    let viewport = bg_video_viewport((1280., 720.), root.ui_scale.get());
                    assert_eq!(bg_video_spec_from_key(&key).map(|(_, size, _)| size), Some(viewport));
                    assert!(asked_for(root, &key));
                    root.checkpoint_apng.insert(key.clone(), one_frame_anim());
                    key
                });
                cx.run_until_parked();
                let scale = root.update(cx, |root, _| {
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(root.checkpoint_backdrop_frame(cp, 1000.).is_some());
                    assert_eq!(root.checkpoint_backdrop_fade_start(cp), 1000.);
                    root.ui_scale.get()
                });
                motion::freeze(Some(3000.0));

                cx.simulate_resize(gpui::size(px(1600.), px(1000.)));
                cx.run_until_parked();
                let resized_key =
                    bg_video_key(BG_GRADIENT_DEFAULT_START, bg_video_viewport((1600., 1000.), scale), false);
                assert_ne!(resized_key, initial_key);
                root.update(cx, |root, _| {
                    assert!(root.checkpoint_apng.contains_key(&initial_key));
                    assert!(!asked_for(root, &resized_key), "nothing restarts before the debounce");
                });
                cx.executor()
                    .advance_clock(Duration::from_millis(BG_VIDEO_RESIZE_DEBOUNCE_MS + 20));
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(asked_for(root, &resized_key), "the new size is asked for");
                    assert!(root.checkpoint_apng.contains_key(&initial_key), "the old stream stays meanwhile");
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(root.checkpoint_backdrop_frame(cp, 3000.).is_some(), "no black gap");
                    assert_eq!(root.checkpoint_backdrop_fade_start(cp), 1000., "the first fade still counts");

                    root.checkpoint_apng.insert(resized_key.clone(), one_frame_anim());
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(root.checkpoint_backdrop_frame(cp, 3000.).is_some());
                    root.note_checkpoint_viewport(cx);
                    assert!(!root.checkpoint_apng.contains_key(&initial_key), "let go once replaced");
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.bg_video_outgoing, None);
                    assert_eq!(root.checkpoint_backdrop_fade_start(cp), f64::NEG_INFINITY, "no second fade");
                });
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Above the clip's own size a window of the same shape gets the same frames: maximise and restore there keep
    /// the stream instead of restarting the decoder.
    #[cfg(feature = "capture")]
    #[test]
    fn backdrop_keeps_its_stream_across_resizes_above_the_clip_size() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.simulate_resize(gpui::size(px(1920.), px(1080.)));
                cx.run_until_parked();
                let key = root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceStats, cx);
                    let key = current_backdrop_key(root);
                    root.checkpoint_apng.insert(key.clone(), one_frame_anim());
                    key
                });
                for size in [(2560., 1440.), (1920., 1080.)] {
                    cx.simulate_resize(gpui::size(px(size.0), px(size.1)));
                    cx.run_until_parked();
                    cx.executor()
                        .advance_clock(Duration::from_millis(BG_VIDEO_RESIZE_DEBOUNCE_MS + 20));
                    cx.run_until_parked();
                    root.update(cx, |root, _| {
                        assert_eq!(current_backdrop_key(root), key, "{size:?}: the same stream");
                        assert!(root.checkpoint_apng.contains_key(&key), "{size:?}: not restarted");
                    });
                }
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Turning reduced motion on switches the playing backdrop to the 1 s still at once, and turning it off switches
    /// back to the loop; the picture on screen stays until its successor has a frame.
    #[cfg(feature = "capture")]
    #[test]
    fn backdrop_follows_reduced_motion_at_once() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    root.goto_checkpoint_slide(CheckpointSlide::VoiceStats, cx);
                    let live = current_backdrop_key(root);
                    assert_eq!(bg_video_spec_from_key(&live).map(|(_, _, still)| still), Some(false));
                    root.checkpoint_apng.insert(live.clone(), one_frame_anim());
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(root.checkpoint_backdrop_frame(cp, 1000.).is_some());

                    motion::force_reduced(Some(true));
                    motion::begin_frame(false);
                    root.note_checkpoint_viewport(cx);
                    let still = current_backdrop_key(root);
                    assert_eq!(bg_video_spec_from_key(&still).map(|(_, _, still)| still), Some(true));
                    assert!(asked_for(root, &still), "the still is asked for at once");
                    assert!(root.checkpoint_apng.contains_key(&live), "the loop stays until the still shows");
                    root.checkpoint_apng.insert(still.clone(), one_frame_anim());
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(root.checkpoint_backdrop_frame(cp, 1000.).is_some());
                    root.note_checkpoint_viewport(cx);
                    assert!(!root.checkpoint_apng.contains_key(&live), "the loop is let go once the still shows");

                    motion::force_reduced(Some(false));
                    motion::begin_frame(false);
                    root.avatar_wants.borrow_mut().clear();
                    root.requested.remove(&live);
                    root.note_checkpoint_viewport(cx);
                    assert_eq!(current_backdrop_key(root), live);
                    assert!(asked_for(root, &live), "the loop is asked for again at once");
                });
                motion::force_reduced(None);
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A memory-pressure release while the window shows asks for Checkpoint's loops again once the cooldown has
    /// passed with no other release since, and after a `Critical` one only once the pressure is over. One while
    /// hidden asks for nothing.
    #[cfg(feature = "capture")]
    #[test]
    fn pressure_release_restores_checkpoint_assets_after_the_cooldown() {
        use super::super::memory_release::{CHECKPOINT_PRESSURE_RESTORE_COOLDOWN, Reason};
        use crate::memory_pressure::{Level, set_current};
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(1000.0));
                let half = CHECKPOINT_PRESSURE_RESTORE_COOLDOWN / 2;
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.run_until_parked();
                let bg_key = root.update(cx, |root, cx| {
                    motion::set_window_visible(true);
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    let bg_key = current_backdrop_key(root);
                    root.avatar_wants.borrow_mut().clear();
                    root.checkpoint_apng.insert(bg_key.clone(), one_frame_anim());
                    root.release_memory(Reason::Moderate, cx);
                    assert!(root.checkpoint_apng.is_empty());
                    assert!(!asked_for(root, &bg_key), "the release does not ask for the backdrop again at once");
                    bg_key
                });
                cx.executor().advance_clock(half);
                cx.run_until_parked();
                root.update(cx, |root, cx| root.release_memory(Reason::Moderate, cx));
                cx.executor().advance_clock(half + Duration::from_millis(50));
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    assert!(!asked_for(root, &bg_key), "a second release starts the wait again");
                });
                cx.executor().advance_clock(half);
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(asked_for(root, &bg_key), "and asks once a cooldown has passed since the latest");
                    root.requested.remove(&bg_key);
                    root.avatar_wants.borrow_mut().clear();
                    set_current(Level::Critical);
                    root.release_memory(Reason::Critical, cx);
                });
                for _ in 0..3 {
                    cx.executor()
                        .advance_clock(CHECKPOINT_PRESSURE_RESTORE_COOLDOWN + Duration::from_millis(50));
                    cx.run_until_parked();
                    root.update(cx, |root, _| {
                        assert!(!asked_for(root, &bg_key), "nothing while the critical pressure lasts");
                    });
                }
                set_current(Level::Normal);
                cx.executor()
                    .advance_clock(CHECKPOINT_PRESSURE_RESTORE_COOLDOWN + Duration::from_millis(50));
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(asked_for(root, &bg_key), "asked for once the pressure is over");
                    root.requested.remove(&bg_key);
                    root.avatar_wants.borrow_mut().clear();
                    motion::set_window_visible(false);
                    root.release_memory(Reason::Hidden, cx);
                    root.avatar_wants.borrow_mut().clear();
                    root.release_memory(Reason::Moderate, cx);
                });
                cx.executor()
                    .advance_clock(CHECKPOINT_PRESSURE_RESTORE_COOLDOWN + Duration::from_millis(50));
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    assert!(!asked_for(root, &bg_key), "nothing is asked for while hidden");
                });
                motion::set_window_visible(true);
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Muted or at volume 0 the music loop does not start; it starts once something would be heard, and a loop
    /// already playing follows the gain down to 0.
    #[cfg(feature = "capture")]
    #[test]
    fn music_loop_starts_only_at_an_audible_gain() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    let music = |root: &Root| root.checkpoint_2026.as_ref().unwrap().bgm_handle.clone();
                    let cp = root.checkpoint_2026.as_mut().unwrap();
                    cp.stop_audio();
                    cp.muted = true;
                    root.sync_checkpoint_bgm();
                    assert!(music(root).is_none(), "muted: no loop");

                    root.checkpoint_2026.as_mut().unwrap().muted = false;
                    root.set_checkpoint_volume(0.0, cx);
                    assert!(music(root).is_none(), "volume 0: no loop");

                    root.set_checkpoint_volume(0.4, cx);
                    let playing = music(root).expect("starts once it can be heard");
                    assert_eq!(playing.live_gain(), 0.4);

                    root.set_checkpoint_volume(0.0, cx);
                    assert!(music(root).is_some_and(|handle| !handle.is_stopped()));
                    assert_eq!(playing.live_gain(), 0.0);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Hiding the window (minimised or to the tray) stops the music and the stingers, delayed ones included, and
    /// showing it again starts the music.
    #[cfg(feature = "capture")]
    #[test]
    fn hiding_the_window_stops_checkpoint_audio_until_shown() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.update(|window, cx| {
                    super::super::memory_release::watch_window(&root, window, cx)
                });
                let (music, stinger) = root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    let cp = root.checkpoint_2026.as_mut().unwrap();
                    cp.muted = false;
                    cp.volume = 1.0;
                    root.sync_checkpoint_bgm();
                    // Introduction plays one stinger now and two after 2500 and 2800 ms.
                    root.goto_checkpoint_slide(CheckpointSlide::Introduction, cx);
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    (cp.bgm_handle.clone().expect("music"), cp.stingers.first().cloned().expect("stinger"))
                });

                cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
                cx.run_until_parked();
                assert!(music.is_stopped() && stinger.is_stopped());
                root.update(cx, |root, _| {
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(cp.bgm_handle.is_none());
                    assert!(cp.stingers.is_empty());
                    root.sync_checkpoint_bgm();
                    assert!(root.checkpoint_2026.as_ref().unwrap().bgm_handle.is_none(), "nothing starts while hidden");
                });
                cx.executor().advance_clock(Duration::from_millis(3000));
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    assert!(root.checkpoint_2026.as_ref().unwrap().stingers.is_empty(), "delayed stingers stay silent");
                });

                cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert!(cp.bgm_handle.as_ref().is_some_and(|handle| !handle.is_stopped()), "music again");
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// `rT` hides both text layers for the squad/sidekick transition (`rw`), fades the new layer in with `aw` or
    /// `Mj` after it and the old one out with `VI`; kept or freshly mounted layers and reduced motion show at once.
    #[test]
    fn squad_layers_follow_the_official_transitions_and_fades() {
        use CheckpointSlide as S;
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let at = |prev, next, ms| squad_layer_opacity(prev, next, ms, false);
        let (shown, leaving) = at(S::SquadTransition, S::Squad, 0.);
        assert!(near(shown, 0.) && near(leaving, 1.));
        let (shown, leaving) = at(S::SquadTransition, S::Squad, 125.);
        assert!(near(shown, 0.) && near(leaving, 0.));
        assert!(near(at(S::SquadTransition, S::Squad, 175.).0, 0.));
        let mid = at(S::SquadTransition, S::Squad, 262.5).0;
        assert!(mid > 0.1 && mid < 0.9);
        assert!(near(at(S::SquadTransition, S::Squad, 350.).0, 1.));
        // Squad to sidekick: 1100 ms transition, then `Mj` (700 ms delay, 175 ms).
        assert!(near(at(S::Squad, S::Sidekick, 1799.).0, 0.));
        let mid = at(S::Squad, S::Sidekick, 1887.5).0;
        assert!(mid > 0.1 && mid < 0.9);
        assert!(near(at(S::Squad, S::Sidekick, 1975.).0, 1.));
        // Sidekick to squad: 1000 ms, then `aw`.
        assert!(near(at(S::Sidekick, S::Squad, 1174.).0, 0.));
        assert!(near(at(S::Sidekick, S::Squad, 1350.).0, 1.));
        for (prev, next, reduced) in [
            (S::Sidekick, S::SidekickLeave, false),
            (S::SidekickLeave, S::Sidekick, false),
            (S::GameTimeAura, S::SquadTransition, false),
            (S::FinalizeCharacter, S::SidekickLeave, false),
            (S::Squad, S::Sidekick, true),
        ] {
            assert_eq!(squad_layer_opacity(prev, next, 0., reduced), (1., 0.), "{prev:?} -> {next:?}");
        }
        // The trio leaves until the way to the sidekick is over, the pair until the way back is.
        let pair = |prev, next, ms, reduced| squad_pose(prev, next, ms, reduced).map(|pose| pose.pair);
        assert_eq!(pair(S::Squad, S::Sidekick, 1099., false), Some(false));
        assert_eq!(pair(S::Squad, S::Sidekick, 1100., false), Some(true));
        assert_eq!(pair(S::Sidekick, S::Squad, 999., false), Some(true));
        assert_eq!(pair(S::Sidekick, S::Squad, 1000., false), Some(false));
        assert_eq!(pair(S::Squad, S::Sidekick, 0., true), Some(true));
        assert_eq!(pair(S::Sidekick, S::SidekickLeave, 0., false), Some(true));
        assert_eq!(pair(S::Squad, S::SquadTransition, 0., false), Some(false));
        assert_eq!(pair(S::Squad, S::SquadTransition, 0., true), None);
        assert_eq!(pair(S::GameTimeAura, S::SquadTransition, 0., false), None);
    }

    /// The groups follow the `squad.riv` timelines: the Enter grows the group from half size over a second while
    /// "Friends Entry" shows the avatars one by one and the loop spins down from speed 30; the Exit grows it to 2.5
    /// and drops it on its last frame; `sidekick_leave` plays the pair's Exit alone. The group rests where its Enter
    /// left it, and at the loop start under reduced motion and on the step back to the sidekick from the rest.
    #[test]
    fn squad_scene_follows_the_riv_timelines() {
        use CheckpointSlide as S;
        let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
        let pose = |prev, next, ms| squad_pose(prev, next, ms, false).unwrap();
        let rest_trio = squad_rest(false, false);
        let rest_pair = squad_rest(true, false);
        // The loop runs ~9.93 s (trio) and ~10.12 s (pair) of its 20 s turn while the Enter slows it.
        assert!(near(squad_enter_loop_s(false, SQUAD_MOVE_MS), 9.932));
        assert!(near(squad_enter_loop_s(true, SQUAD_MOVE_MS), 10.122));
        assert!(near(rest_trio.angle, std::f64::consts::TAU * 9.932 / 20.));
        assert!(near(squad_rest(false, true).angle, 0.));
        assert!(near(squad_rest(true, true).angle, SQUAD_PAIR_LOOP_START));

        // Squad from squad_transition: the trio grows in and the avatars show on frames 3, 18 and 31.
        let start = pose(S::SquadTransition, S::Squad, 0.);
        assert!(!start.pair && near(start.scale, 0.5) && near(start.angle, 0.) && near(start.opacity, 1.));
        let mid = pose(S::SquadTransition, S::Squad, 400.);
        assert!(mid.scale > 0.5 && mid.scale < 1. && mid.angle > 0. && mid.angle < rest_trio.angle);
        assert!(near(mid.entry_ms, 400.));
        let shown = |pose: SquadPose| SQUAD_TRIO_SHOWS_MS.iter().filter(|ms| pose.entry_ms >= **ms).count();
        assert_eq!(shown(pose(S::SquadTransition, S::Squad, 49.)), 0);
        assert_eq!(shown(pose(S::SquadTransition, S::Squad, 300.)), 2);
        assert_eq!(shown(mid), 2);
        assert_eq!(shown(pose(S::SquadTransition, S::Squad, 517.)), 3);
        assert_eq!(pose(S::SquadTransition, S::Squad, 1000.), rest_trio);
        assert_eq!(pose(S::SquadTransition, S::Squad, 5000.), rest_trio);

        // Squad to sidekick: the trio grows and turns away, hidden on frame 59; the pair enters after `rw`.
        let leaving = pose(S::Squad, S::Sidekick, 600.);
        assert!(!leaving.pair && leaving.scale > 1. && leaving.scale < 2.5 && near(leaving.opacity, 1.));
        assert!(leaving.angle > rest_trio.angle);
        assert!(pose(S::Squad, S::Sidekick, 990.).opacity < 0.02);
        assert!(near(pose(S::Squad, S::Sidekick, 1050.).opacity, 0.));
        assert!(near(pose(S::Squad, S::Sidekick, 1000.).scale, 2.5));
        let entering = pose(S::Squad, S::Sidekick, 1100.);
        assert!(entering.pair && near(entering.scale, 0.5) && near(entering.angle, SQUAD_PAIR_LOOP_START));
        assert_eq!(pose(S::Squad, S::Sidekick, 2100.), rest_pair);

        // Back to the squad: the pair leaves over 1000 ms, then the trio enters.
        assert!(pose(S::Sidekick, S::Squad, 500.).pair);
        let back = pose(S::Sidekick, S::Squad, 1000.);
        assert!(!back.pair && near(back.scale, 0.5));

        // sidekick_leave: the Exit alone, hidden on its last frame.
        let gone = pose(S::Sidekick, S::SidekickLeave, 500.);
        assert!(gone.pair && gone.scale > 1. && near(gone.opacity, 1.) && gone.angle > rest_pair.angle);
        assert!(near(pose(S::Sidekick, S::SidekickLeave, 990.).opacity, 0.));

        // The step back to the sidekick and reduced motion show the group at rest at once.
        assert_eq!(pose(S::SidekickLeave, S::Sidekick, 0.), rest_pair);
        assert_eq!(squad_pose(S::Squad, S::Sidekick, 0., true), Some(squad_rest(true, true)));
        assert_eq!(squad_pose(S::SquadTransition, S::Squad, 0., true), Some(squad_rest(false, true)));
    }

    /// The squad screens ask for 60 Hz frames while the avatars move or a layer fades and wake once at the start of
    /// the next of those (the pair's Enter after the hold), and ask for nothing once all of it is over.
    #[test]
    fn squad_screens_schedule_frames_through_the_moves_and_fades() {
        use CheckpointSlide as S;
        let next = |prev, slide, now| squad_next_frame_ms(prev, slide, 1000., now, false);
        assert_eq!(next(S::Squad, S::Sidekick, 1000.), Some(1016.), "the squad header fades out");
        assert_eq!(next(S::Squad, S::Sidekick, 1125.), Some(1141.), "the trio leaves through the hold");
        assert_eq!(next(S::Squad, S::Sidekick, 1999.), Some(2015.));
        assert_eq!(next(S::Squad, S::Sidekick, 2000.), Some(2100.), "the pair enters at the end of the hold");
        assert_eq!(next(S::Squad, S::Sidekick, 2100.), Some(2116.));
        assert_eq!(next(S::Squad, S::Sidekick, 2900.), Some(2916.), "the pair and the details move together");
        assert_eq!(next(S::Squad, S::Sidekick, 3100.), None);
        assert_eq!(next(S::Sidekick, S::Squad, 1500.), Some(1516.), "the pair leaves");
        assert_eq!(next(S::Sidekick, S::Squad, 2500.), Some(2516.), "the trio enters");
        assert_eq!(next(S::Sidekick, S::Squad, 3000.), None);
        assert_eq!(next(S::SquadTransition, S::Squad, 1125.), Some(1141.));
        assert_eq!(next(S::SquadTransition, S::Squad, 1999.), Some(2015.));
        assert_eq!(next(S::SquadTransition, S::Squad, 2000.), None);
        assert_eq!(next(S::Sidekick, S::SidekickLeave, 1000.), Some(1016.), "the pair leaves on sidekick_leave");
        assert_eq!(next(S::Sidekick, S::SidekickLeave, 1999.), Some(2015.));
        assert_eq!(next(S::Sidekick, S::SidekickLeave, 2000.), None);
        assert_eq!(next(S::SidekickLeave, S::Sidekick, 1000.), None, "the step back moves nothing");
        assert_eq!(next(S::GameTimeAura, S::SquadTransition, 1000.), None);
        assert_eq!(squad_next_frame_ms(S::Squad, S::Sidekick, 1000., 1000., true), None);
        assert_eq!(squad_next_frame_ms(S::Sidekick, S::SidekickLeave, 1000., 1000., true), None);
    }

    /// Draws the open Checkpoint once on the live clock, `elapsed_ms` into the route `slide` reached from `prev`
    /// (opened, its content and backdrop shown a minute before), and counts the frames that draw asked for.
    #[cfg(feature = "capture")]
    fn frames_asked_after(
        root: &gpui::Entity<Root>,
        cx: &mut gpui::VisualTestContext,
        prev: CheckpointSlide,
        slide: CheckpointSlide,
        elapsed_ms: f64,
    ) -> u64 {
        // The test window draws as the update ends, so the count starts before it.
        let before = motion::frames_requested();
        root.update(cx, |root, cx| {
            let now = motion::now();
            let cp = root.checkpoint_2026.as_mut().expect("Checkpoint is open");
            cp.route_before = prev;
            cp.slide = slide;
            cp.slide_enter_ms = now - elapsed_ms;
            cp.content_enter_ms = now - 60_000.;
            cp.opened_at_ms = now - 60_000.;
            cp.bg_video_shown_ms = now - 60_000.;
            cx.notify();
        });
        cx.run_until_parked();
        motion::frames_requested() - before
    }

    /// The draws of the squad routes ask for frames while the avatars move (the trio's Enter, the way to the
    /// sidekick and its hold, `sidekick_leave`) and for none once they settled; the intro asks for its first frame
    /// during its delay. None of them would ask if the draw stopped scheduling its frames.
    #[cfg(feature = "capture")]
    #[test]
    fn checkpoint_draws_ask_for_frames_through_the_waits() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                use CheckpointSlide as S;
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.simulate_resize(gpui::size(px(1280.), px(720.)));
                root.update(cx, |root, cx| root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx));
                cx.run_until_parked();
                for (prev, slide) in [
                    (S::SquadTransition, S::Squad),
                    (S::Squad, S::Sidekick),
                    (S::Sidekick, S::SidekickLeave),
                ] {
                    assert!(frames_asked_after(&root, cx, prev, slide, 500.) > 0, "{prev:?} -> {slide:?} moves");
                    assert_eq!(frames_asked_after(&root, cx, prev, slide, 5000.), 0, "{prev:?} -> {slide:?} rests");
                }
                assert!(
                    frames_asked_after(&root, cx, S::Squad, S::Sidekick, 1050.) > 0,
                    "the hold wakes for the pair's Enter"
                );
                assert!(
                    frames_asked_after(&root, cx, S::Home, S::Introduction, 500.) > 0,
                    "the intro wakes at the end of its delay"
                );
                assert_eq!(frames_asked_after(&root, cx, S::Home, S::Introduction, 5000.), 0);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// The scene binds `users[0]`, `users[1]` and the sidekick with uppercase tags on the squad at the `squad.riv`
    /// centres, the sidekick and the current user (untagged) as the pair, bottom first. With fewer than two users the
    /// "2Friends Entry" layout leaves Avatar02 out and moves the sidekick. The avatar hash comes through to the 160px
    /// CDN address.
    #[test]
    fn squad_scene_binds_the_official_avatars_and_tags() {
        let mut stats = CheckpointStats::from_response(&realistic_checkpoint_fixture());
        let me = dc_state::User {
            id: 42,
            username: "me".to_owned(),
            ..dc_state::User::default()
        };
        assert_eq!(SQUAD_ARTBOARD, (1440., 1108.));
        assert_eq!(SQUAD_TRIO_AT, [(449.5, 63.), (-128.5, 307.), (-204.5, -283.)]);
        let summary = |list: Vec<SquadAvatar>| {
            list.into_iter()
                .map(|avatar| (avatar.user.id, avatar.at, avatar.tag, avatar.shows_ms))
                .collect::<Vec<_>>()
        };
        let tag = |name: &str| Some(name.to_owned());
        assert_eq!(
            summary(squad_avatars(&stats, Some(&me), false)),
            vec![
                (3001, SQUAD_TRIO_AT[2], tag("NOVA"), SQUAD_TRIO_SHOWS_MS[2]),
                (3002, SQUAD_TRIO_AT[1], tag("KESTREL"), SQUAD_TRIO_SHOWS_MS[1]),
                (3001, SQUAD_TRIO_AT[0], tag("NOVA"), SQUAD_TRIO_SHOWS_MS[0]),
            ]
        );
        assert_eq!(
            summary(squad_avatars(&stats, Some(&me), true)),
            vec![(3001, (-400., 0.), tag("NOVA"), 450.), (42, (400., 0.), None, 50.)]
        );
        stats.squad.truncate(1);
        assert_eq!(
            summary(squad_avatars(&stats, None, false)),
            vec![
                (3001, SQUAD_TRIO_AT[2], tag("NOVA"), SQUAD_TRIO_SHOWS_MS[2]),
                (3001, (334.5, 299.), tag("NOVA"), SQUAD_TRIO_SHOWS_MS[0]),
            ]
        );

        let person = parse_person(&json!({ "id": "5", "username": "x", "avatar": "abc", "discriminator": "0" }));
        let (key, url) = super::super::avatar_source_at(&person.as_user().unwrap(), SQUAD_AVATAR_PX);
        assert_eq!(key, "avatar:5:abc@160");
        assert!(url.contains("/avatars/5/abc.") && url.contains("size=160"));
    }

    /// `sidekick_leave` moves on after 1000 ms, at once under reduced motion, and sends back to the sidekick at once
    /// when Back from Finalize lands on it, without touching the stinger Finalize started. A timer from an earlier
    /// visit does nothing once the route moved on, so it never saves the character.
    #[cfg(feature = "capture")]
    #[test]
    fn sidekick_leave_moves_on_after_a_second_and_returns_on_back() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let slide = |root: &Root| root.checkpoint_2026.as_ref().unwrap().slide;
                let after = root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    let cp = root.checkpoint_2026.as_mut().unwrap();
                    cp.muted = false;
                    cp.volume = 1.0;
                    root.goto_checkpoint_slide(CheckpointSlide::Sidekick, cx);
                    root.checkpoint_advance(cx);
                    assert_eq!(slide(root), CheckpointSlide::SidekickLeave);
                    root.checkpoint_2026.as_ref().unwrap().next_slide().expect("a route after sidekick_leave")
                });
                cx.executor().advance_clock(Duration::from_millis(999));
                cx.run_until_parked();
                root.update(cx, |root, _| assert_eq!(slide(root), CheckpointSlide::SidekickLeave));
                cx.executor().advance_clock(Duration::from_millis(1));
                cx.run_until_parked();
                root.update(cx, |root, _| assert_eq!(slide(root), after));

                // Back from Finalize returns to the sidekick at once; the stinger Finalize to sidekick_leave started
                // keeps playing.
                let stinger = root.update(cx, |root, cx| {
                    root.checkpoint_go_back(cx);
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::Sidekick);
                    assert_eq!(cp.route_before, CheckpointSlide::SidekickLeave);
                    cp.stingers.first().cloned().expect("the stinger of the step back")
                });
                assert!(!stinger.is_stopped());

                // Next twice inside the second: the old timer finds Finalize and leaves it alone.
                root.update(cx, |root, cx| {
                    root.checkpoint_advance(cx);
                    assert_eq!(slide(root), CheckpointSlide::SidekickLeave);
                    root.checkpoint_advance(cx);
                    assert_eq!(slide(root), after);
                    while queue.try_recv().is_some() {}
                });
                cx.executor().advance_clock(Duration::from_millis(1500));
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, after);
                    assert!(!cp.saving);
                });
                let mut sent = Vec::new();
                while let Some(request) = queue.try_recv() {
                    sent.push(request);
                }
                assert!(!sent.iter().any(|r| matches!(r, Request::Rest { route, .. } if route == "/checkpoint/complete")));

                // Reduced motion moves on at once.
                root.update(cx, |root, cx| {
                    motion::begin_frame(true);
                    root.goto_checkpoint_slide(CheckpointSlide::Sidekick, cx);
                    root.checkpoint_advance(cx);
                    assert_eq!(slide(root), after);
                    motion::begin_frame(false);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Every avatar the scene binds, the pair's too, is asked for at 160px when the squad shows; the sidekick
    /// details wait for the squad-to-sidekick transition. The sidekick box has the gift button ("Gift Nitro")
    /// beside Send; pressing it opens Send a Gift for the sidekick over Checkpoint, which only reads (plans,
    /// billing, art) and sends nothing, and leaves the route and the box as they were. The arrows stay with the
    /// gift flow while it is open.
    #[cfg(feature = "capture")]
    #[test]
    fn sidekick_gift_button_sends_nothing_and_avatars_are_requested() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(0.));
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let mut body = realistic_checkpoint_fixture();
                body["stats"]["sidekick"]["user"]["avatar"] = json!("side1");
                root.update(cx, |root, cx| {
                    root.stores.current_user = Some(dc_state::User {
                        id: 42,
                        username: "me".to_owned(),
                        avatar: Some("mine".to_owned()),
                        ..dc_state::User::default()
                    });
                    root.stores.relationships.insert(3001, 1);
                    root.open_checkpoint_with_body(&body, cx);
                    root.goto_checkpoint_slide(CheckpointSlide::Squad, cx);
                });
                cx.run_until_parked();
                let mine = "avatar:42:mine@160".to_owned();
                root.update(cx, |root, cx| {
                    assert!(asked_for(root, &"avatar:3001:side1@160".to_owned()));
                    assert!(asked_for(root, &mine), "the pair's avatars load with the scene");
                    root.goto_checkpoint_slide(CheckpointSlide::Sidekick, cx);
                });
                cx.run_until_parked();
                assert!(cx.debug_bounds("cp26-sidekick-gift").is_none(), "the details wait for the transition");
                motion::freeze(Some(1975.));
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                while queue.try_recv().is_some() {}
                assert_eq!(sidekick_gift_label(), "Gift Nitro");
                let gift = cx.debug_bounds("cp26-sidekick-gift").expect("the gift button is drawn");
                cx.simulate_click(gift.center(), gpui::Modifiers::none());
                cx.run_until_parked();
                // The official user-offer fetch is a POST (`user_offer_request`); every Nitro and gift entry sends it.
                let write = |request: &Request| match request {
                    Request::Rest { route, .. } if route == "/users/@me/billing/user-offer" => None,
                    Request::Rest { method, route, .. }
                    | Request::RestWithCaptcha { method, route, .. }
                    | Request::RestWithContext { method, route, .. } => {
                        (*method != reqwest::Method::GET).then(|| format!("{method} {route}"))
                    }
                    Request::Send { channel, .. }
                    | Request::SendLocal { channel, .. }
                    | Request::SendVoice { channel, .. } => Some(format!("a message to {channel}")),
                    Request::RestForm { route, .. } => Some(route.clone()),
                    _ => None,
                };
                while let Some(request) = queue.try_recv() {
                    assert_eq!(write(&request), None, "the gift button sends nothing");
                }
                root.update(cx, |root, cx| {
                    let purchase = root.nitro.purchase.as_ref().expect("Send a Gift opens");
                    assert!(purchase.gift && purchase.recipient && purchase.direct_gift);
                    assert_eq!(purchase.recipient_user, Some(3001));
                    let cp = root.checkpoint_2026.as_ref().unwrap();
                    assert_eq!(cp.slide, CheckpointSlide::Sidekick);
                    assert!(!cp.sidekick_editing && !cp.sidekick_dm_sending);
                    let right = KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("right").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    assert!(!root.checkpoint_key_down(&right, cx));
                    assert_eq!(root.checkpoint_2026.as_ref().unwrap().slide, CheckpointSlide::Sidekick);
                    // An unverified account meets the verify-email gate first: it takes the arrows, and Escape
                    // closes it before Checkpoint.
                    root.nitro.purchase = None;
                    root.open_verify_email_before_purchase(cx);
                    assert!(!root.checkpoint_key_down(&right, cx));
                    assert!(root.close_top_overlay_modal(cx));
                    assert!(root.verify_email_modal.is_none());
                    assert_eq!(root.checkpoint_2026.as_ref().unwrap().slide, CheckpointSlide::Sidekick);
                });
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A Unicode emoji's picture is kept under its web asset's key: the cube makes its face texture from that
    /// picture, paints its faces with it, and lets both go when the emoji slide is left.
    #[cfg(feature = "capture")]
    #[test]
    fn emoji_cube_takes_its_faces_from_the_unicode_emoji_picture() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(0.));
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36"><rect width="36" height="36" fill="#f4900c"/></svg>"##;
                let (key, _) = unicode_emoji_asset("🔥").expect("the flame has a web asset");
                root.update(cx, |root, cx| {
                    let picture = gpui::Image::from_bytes(gpui::ImageFormat::Svg, svg.to_vec());
                    root.images.insert(key.clone(), Arc::new(picture));
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    root.goto_checkpoint_slide(CheckpointSlide::EmojiStats, cx);
                });
                motion::freeze(Some(10_000.));
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    let (made_for, face) = root.checkpoint_cube_face.as_ref().expect("the face texture is asked for");
                    assert_eq!(*made_for, key);
                    let face = face.as_ref().expect("the face texture is made");
                    let centre = ((face.height() / 2 * face.width() + face.width() / 2) * 4) as usize;
                    assert_eq!(face.data()[centre..centre + 4], [0xf4, 0x90, 0x0c, 0xff]);
                });
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                assert!(CUBE_FRAME.with_borrow(Option::is_some), "the faces are painted with the texture");
                root.update(cx, |root, cx| root.goto_checkpoint_slide(CheckpointSlide::EmojiShoes, cx));
                cx.run_until_parked();
                root.update(cx, |root, _| assert!(root.checkpoint_cube_face.is_none()));
                assert!(CUBE_FRAME.with_borrow(Option::is_none));
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// The pair's connector grows with "Friends Entry"'s trim: none of it until frame 3, all of it from frame 27,
    /// along the riv's cubic in between, and all of it once the pair has settled.
    #[test]
    fn squad_connector_trims_in_with_the_pair() {
        assert_eq!(squad_connector_trim(0.), 0.);
        assert_eq!(squad_connector_trim(50.), 0.);
        let mid = squad_connector_trim(250.);
        assert!((mid - SQUAD_CONNECTOR_EASE.apply(0.5)).abs() < 1e-12);
        assert!(mid > 0.75, "the riv's cubic is fast early: {mid}");
        assert!((squad_connector_trim(450.) - 1.).abs() < 1e-4);
        assert!((squad_connector_trim(SQUAD_MOVE_MS) - 1.).abs() < 1e-4);
    }

    /// A locked tile draws the `saturate(.3)` copy of its thumbnail, made from the WebP the tile asks for under the
    /// key it reads, with a semi-transparent edge keeping its alpha.
    #[cfg(feature = "capture")]
    #[test]
    fn locked_lab_tiles_draw_their_saturated_thumbnail() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                motion::freeze(Some(0.));
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                let mut webp = Vec::new();
                image::RgbaImage::from_fn(2, 1, |x, _| image::Rgba([200, 40, 40, if x == 0 { 255 } else { 77 }]))
                    .write_to(&mut Cursor::new(&mut webp), image::ImageFormat::WebP)
                    .unwrap();
                let key = root.update(cx, |root, cx| {
                    root.open_checkpoint_with_body(&realistic_checkpoint_fixture(), cx);
                    root.goto_checkpoint_slide(CheckpointSlide::FinalizeCharacter, cx);
                    let cp = root.checkpoint_2026.as_mut().unwrap();
                    cp.has_nitro = false;
                    let (tab, opt) = TraitTab::PRIMARY
                        .into_iter()
                        .chain(TraitTab::MORE)
                        .find_map(|tab| {
                            options_for_tab(tab, cp.traits.outfit)
                                .into_iter()
                                .find(|opt| {
                                    matches!(
                                        trait_status(tab, opt, &cp.stats, cp.has_nitro),
                                        TraitStatus::Locked | TraitStatus::NitroLocked
                                    )
                                })
                                .map(|opt| (tab, opt))
                        })
                        .expect("a tab has a locked trait");
                    cp.active_finalize_tab = tab;
                    let key = thumb_key(tab.kind_key(), opt.id);
                    let thumb = gpui::Image::from_bytes(gpui::ImageFormat::Webp, webp.clone());
                    root.images.insert(key.clone(), Arc::new(thumb));
                    key
                });
                motion::freeze(Some(10_000.));
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                root.update(cx, |root, _| {
                    let picture = root
                        .checkpoint_dimmed_thumbs
                        .get(&key)
                        .cloned()
                        .flatten()
                        .expect("the locked tile's saturated copy is made");
                    assert_eq!(picture.as_bytes(0).unwrap(), [64, 64, 112, 255, 64, 64, 112, 77]);
                });
                motion::freeze(None);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
