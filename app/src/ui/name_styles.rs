//! Display name styles on screen: the Nitro name fonts, colours and effects (module 16371 `UserNameWithEffects`, 73392
//! `useDisplayNameStylesFont`, 824994 `useDisplayNameStylesEnabled`; the effect rules are the stylesheet of 658385).
//!
//! The font files are fetched from the official asset host the first time a name needs one and cached on disk; until a
//! font arrives its names show in the normal font, as the web page does while a `@font-face` loads. Names with an
//! effect that gpui's flat-colour text cannot draw (gradient fill, stroke, shadow) are rasterised off the UI thread
//! into a small image by [`raster`], one image per name, with frames for the animated effects.

mod kerning;
mod raster;
#[cfg(feature = "capture")]
mod sheet;
#[cfg(feature = "capture")]
pub(in crate::ui) use sheet::layer as sheet_layer;

use super::{color, joined_text, role_gradient};
pub(in crate::ui) use raster::Slide;
use crate::parity::Parity;
use dc_state::RoleColors;
use dc_state::display_name_styles::{
    DisplayNameStyles, Effect, Font as NameFont, FontFace, Palette, Rgb, adjusted_colors,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Corners, Element, ElementId, EntityId, Font,
    FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId,
    IntoElement, LayoutId, ParentElement as _, Pixels, RenderImage, ShapedLine, SharedString, Size,
    Style, Styled as _, TextAlign, TextOverflow, TextRun, Window, WindowTextSystem, point, px,
    size,
};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The accessibility setting "Display Name Styles" (`AccessibilityStore.displayNameStylesEnabled`, default on).
static ENABLED: AtomicBool = AtomicBool::new(true);
/// `useReducedMotion`: effects show but do not animate.
static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);

/// Set each frame from the settings, like the clock format, for the code that has no `Root` at hand.
pub(in crate::ui) fn set_preferences(enabled: bool, reduced_motion: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
    REDUCED_MOTION.store(reduced_motion, Ordering::Relaxed);
}

pub(in crate::ui) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// What a place shows of a style (the `effectDisplayType` of 922301, and when it switches on hover).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Display {
    /// `PLAIN`: the font only; the name keeps its normal colour.
    Font,
    /// `STATIC`: font and the effect at rest.
    Static,
    /// `ANIMATED` always (a profile's name, or `loop: true`).
    Animated,
    /// `ANIMATED` with `loop: false` (16371): one cycle, then the resting effect frame.
    AnimatedOnce,
}

impl Display {
    /// `effectDisplayType: moves ? ANIMATED : rest` with `loop: true`.
    pub(in crate::ui) fn moving(moves: bool, rest: Self) -> Self {
        if moves { Self::Animated } else { rest }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Fonts

type GlyphEntry = Option<(u16, Option<u16>)>;
type FetchedFont = (Option<std::path::PathBuf>, Vec<u8>);

struct Loaded {
    family: SharedString,
    /// On-disk `.ttf` registered via `add_font_files` (zero DirectWrite / heap copy).
    path: Option<std::path::PathBuf>,
    /// In-memory font bytes used only when no disk cache file is available.
    fallback_data: Option<Arc<Vec<u8>>>,
    /// Pre-extracted `(units_per_em, ascender, descender)` so `face_metrics` needs no font bytes.
    metrics: Option<(u16, i16, i16)>,
    /// Cached `(glyph_id, hor_advance)` per character (pre-seeded with printable ASCII before bytes are dropped).
    glyphs: Mutex<HashMap<char, GlyphEntry>>,
    face: FontFace,
    kerning: kerning::Kerning,
}

impl Loaded {
    fn from_bytes(
        family: SharedString,
        face: FontFace,
        path: Option<std::path::PathBuf>,
        bytes: Vec<u8>,
    ) -> Self {
        let kerning = kerning_of(&bytes);
        let parsed = ttf_parser::Face::parse(&bytes, 0).ok();
        let metrics = parsed
            .as_ref()
            .map(|f| (f.units_per_em(), f.ascender(), f.descender()));
        let mut glyphs = HashMap::with_capacity(96);
        if let Some(parsed) = parsed {
            for code in 0x20u8..=0x7eu8 {
                let c = code as char;
                let entry = parsed
                    .glyph_index(c)
                    .map(|g| (g.0, parsed.glyph_hor_advance(g)));
                glyphs.insert(c, entry);
            }
        }
        let fallback_data = if path.is_some() {
            None
        } else {
            Some(Arc::new(bytes))
        };
        Self {
            family,
            path,
            fallback_data,
            metrics,
            glyphs: Mutex::new(glyphs),
            face,
            kerning,
        }
    }

    fn load_bytes(&self) -> Option<Arc<Vec<u8>>> {
        if let Some(data) = &self.fallback_data {
            return Some(data.clone());
        }
        let path = self.path.as_ref()?;
        std::fs::read(path).ok().map(Arc::new)
    }

    /// Resolves `(glyph_id, hor_advance)` for every character in `chars`, reading the font file at most
    /// once only if an uncached (typically non-ASCII) character is encountered.
    fn glyph_entries(&self, text: &str) -> Option<Vec<(char, GlyphEntry)>> {
        let cache = self.glyphs.lock().ok()?;
        let mut missing = Vec::new();
        for c in text.chars() {
            if !cache.contains_key(&c) && !missing.contains(&c) {
                missing.push(c);
            }
        }
        if !missing.is_empty() {
            drop(cache);
            let bytes = self.load_bytes()?;
            let parsed = ttf_parser::Face::parse(&bytes, 0).ok()?;
            let resolved: Vec<(char, GlyphEntry)> = missing
                .into_iter()
                .map(|c| {
                    let entry = parsed
                        .glyph_index(c)
                        .map(|g| (g.0, parsed.glyph_hor_advance(g)));
                    (c, entry)
                })
                .collect();
            let mut cache = self.glyphs.lock().ok()?;
            for (c, entry) in resolved {
                cache.insert(c, entry);
            }
            return Some(
                text.chars()
                    .map(|c| (c, cache.get(&c).copied().flatten()))
                    .collect(),
            );
        }
        Some(
            text.chars()
                .map(|c| (c, cache.get(&c).copied().flatten()))
                .collect(),
        )
    }
}

/// The `kern` pairs of a font file's GPOS table.
fn kerning_of(data: &[u8]) -> kerning::Kerning {
    ttf_parser::Face::parse(data, 0)
        .ok()
        .and_then(|face| {
            face.raw_face()
                .table(ttf_parser::Tag::from_bytes(b"GPOS"))
                .map(kerning::Kerning::new)
        })
        .unwrap_or_else(|| kerning::Kerning::new(&[]))
}

enum FontState {
    Loading,
    Ready(Arc<Loaded>),
    Failed(Instant),
}

const FONT_RETRY_AFTER: Duration = Duration::from_secs(15);

fn fonts() -> &'static Mutex<HashMap<NameFont, FontState>> {
    static FONTS: OnceLock<Mutex<HashMap<NameFont, FontState>>> = OnceLock::new();
    FONTS.get_or_init(Mutex::default)
}

fn loaded(font: NameFont) -> Option<Arc<Loaded>> {
    match fonts().lock().ok()?.get(&font)? {
        FontState::Ready(loaded) => Some(loaded.clone()),
        _ => None,
    }
}

fn existing_font_path(hash: &str) -> Option<std::path::PathBuf> {
    let filename = format!("{hash}.ttf");
    for dir in [crate::storage::cache_dir(), crate::storage::data_dir()]
        .into_iter()
        .flatten()
    {
        let candidate = dir.join("fonts").join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn cache_path(hash: &str) -> Option<std::path::PathBuf> {
    let base = crate::storage::cache_dir().or_else(crate::storage::data_dir)?;
    let dir = base.join("fonts");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(format!("{hash}.ttf")))
}

/// The decoded font file and its persisted disk path (when available): from the disk cache, else
/// downloaded from the official asset host and saved to `cache_dir()/fonts/<hash>.ttf`.
fn fetch(hash: &str) -> Option<(Option<std::path::PathBuf>, Vec<u8>)> {
    if let Some(path) = existing_font_path(hash)
        && let Ok(bytes) = std::fs::read(&path)
    {
        return Some((Some(path), bytes));
    }
    let cached = cache_path(hash);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let client = dc_http::Client::new(
        dc_proto::secrets::Token::new(""),
        dc_proto::identity::Identity::new(),
    )
    .ok()?;
    let url = format!("{}/assets/{hash}.woff2", dc_proto::pin::WEBAPP_ORIGIN);
    let compressed = runtime.block_on(client.fetch_public(&url)).ok()?;
    let bytes = wuff::decompress_woff2(&compressed).ok()?;
    let persisted = cached.and_then(|path| {
        let partial = path.with_extension("part");
        if std::fs::write(&partial, &bytes).is_ok() && std::fs::rename(&partial, &path).is_ok() {
            Some(path)
        } else {
            let _ = std::fs::remove_file(&partial);
            path.is_file().then_some(path)
        }
    });
    Some((persisted, bytes))
}

/// The family name gpui will find the face under: the typographic family of the file, else the plain one.
fn family_names(data: &[u8]) -> Vec<String> {
    let Ok(face) = ttf_parser::Face::parse(data, 0) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for wanted in [
        ttf_parser::name_id::TYPOGRAPHIC_FAMILY,
        ttf_parser::name_id::FAMILY,
    ] {
        for name in face.names() {
            if name.name_id == wanted
                && let Some(text) = name.to_string()
                && !names.contains(&text)
            {
                names.push(text);
            }
        }
    }
    names
}

/// Fonts wanted by code that draws text without an element of its own (a mention in a message); fetched on the next
/// frame by [`pump`].
fn wanted() -> &'static Mutex<Vec<NameFont>> {
    static WANTED: OnceLock<Mutex<Vec<NameFont>>> = OnceLock::new();
    WANTED.get_or_init(Mutex::default)
}

/// The face a style's font draws with, once it is loaded, for text laid out outside [`StyledName`]; asks for the
/// font otherwise.
pub(in crate::ui) fn run_font(styles: &DisplayNameStyles) -> Option<(SharedString, f32)> {
    if !enabled() {
        return None;
    }
    let font = styles.font();
    font.face()?;
    match loaded(font) {
        Some(loaded) => Some((loaded.family.clone(), f32::from(loaded.face.weight))),
        None => {
            if let Ok(mut wanted) = wanted().lock()
                && !wanted.contains(&font)
            {
                wanted.push(font);
            }
            None
        }
    }
}

/// Starts the fetches [`run_font`] asked for. Called every frame.
pub(in crate::ui) fn pump(cx: &mut App) {
    let fonts: Vec<NameFont> = wanted()
        .lock()
        .map(|mut wanted| std::mem::take(&mut *wanted))
        .unwrap_or_default();
    for font in fonts {
        request_font(font, cx);
    }
}

/// Starts fetching a font the first time a name needs it.
fn request_font(font: NameFont, cx: &mut App) {
    let Some(face) = font.face() else {
        return;
    };
    {
        let Ok(mut known) = fonts().lock() else {
            return;
        };
        match known.get(&font) {
            Some(FontState::Loading | FontState::Ready(_)) => return,
            Some(FontState::Failed(at)) if at.elapsed() < FONT_RETRY_AFTER => return,
            _ => {}
        }
        known.insert(font, FontState::Loading);
    }
    let slot: Arc<Mutex<Option<Option<FetchedFont>>>> = Arc::default();
    let worker = slot.clone();
    std::thread::spawn(move || {
        let fetched = fetch(face.hash);
        if let Ok(mut slot) = worker.lock() {
            *slot = Some(fetched);
        }
    });
    cx.spawn(async move |cx| {
        let fetched = loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            if let Some(done) = slot.lock().ok().and_then(|mut slot| slot.take()) {
                break done;
            }
        };
        cx.update(|cx| {
            let state = fetched
                .and_then(|(path, bytes)| register(&face, path, bytes, cx))
                .map_or_else(|| FontState::Failed(Instant::now()), FontState::Ready);
            if let Ok(mut known) = fonts().lock() {
                known.insert(font, state);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn register(
    face: &FontFace,
    path: Option<std::path::PathBuf>,
    bytes: Vec<u8>,
    cx: &mut App,
) -> Option<Arc<Loaded>> {
    let names = family_names(&bytes);
    let registered_from_file = path
        .as_ref()
        .is_some_and(|p| cx.text_system().add_font_files(vec![p.clone()]).is_ok());
    if !registered_from_file {
        cx.text_system()
            .add_fonts(vec![Cow::Owned(bytes.clone())])
            .ok()?;
    }
    let known = cx.text_system().all_font_names();
    let family = names.into_iter().find(|name| known.contains(name))?;
    tracing::debug!(
        family = face.family,
        registered = %family,
        file_backed = registered_from_file,
        "display name font ready"
    );
    Some(Arc::new(Loaded::from_bytes(
        family.into(),
        *face,
        path,
        bytes,
    )))
}

/// The normal font (gg sans) carrying an effect: the rasteriser needs its outlines, which the text system holds but does
/// not hand out, so the file is read from the same disk cache the app's fonts come from, one weight at a time.
fn default_hash(weight: f32) -> (&'static str, u16) {
    match weight as u16 {
        0..=449 => ("66d715454104d24e", 400),
        450..=549 => ("b272b33815319bae", 500),
        550..=649 => ("2df2c3ff74408972", 600),
        650..=749 => ("189422196a4f8b53", 700),
        _ => ("b2fdbe507d6ce9ef", 800),
    }
}

fn default_faces() -> &'static Mutex<HashMap<u16, FontState>> {
    static FACES: OnceLock<Mutex<HashMap<u16, FontState>>> = OnceLock::new();
    FACES.get_or_init(Mutex::default)
}

/// gg sans at `weight` for an effect on the normal font; starts the read the first time and answers once it is done.
fn default_face(weight: FontWeight, cx: &mut App) -> Option<Arc<Loaded>> {
    let (hash, weight) = default_hash(weight.0);
    {
        let mut known = default_faces().lock().ok()?;
        match known.get(&weight) {
            Some(FontState::Ready(loaded)) => return Some(loaded.clone()),
            Some(FontState::Loading) => return None,
            Some(FontState::Failed(at)) if at.elapsed() < FONT_RETRY_AFTER => return None,
            _ => {}
        }
        known.insert(weight, FontState::Loading);
    }
    let slot: Arc<Mutex<Option<Option<FetchedFont>>>> = Arc::default();
    let worker = slot.clone();
    std::thread::spawn(move || {
        let fetched = fetch(hash);
        if let Ok(mut slot) = worker.lock() {
            *slot = Some(fetched);
        }
    });
    cx.spawn(async move |cx| {
        let fetched = loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            if let Some(done) = slot.lock().ok().and_then(|mut slot| slot.take()) {
                break done;
            }
        };
        cx.update(|cx| {
            let state = match fetched {
                Some((path, bytes)) => FontState::Ready(Arc::new(Loaded::from_bytes(
                    "gg sans".into(),
                    FontFace {
                        family: "gg sans",
                        weight,
                        letter_spacing_em: 0.,
                        hash,
                    },
                    path,
                    bytes,
                ))),
                None => FontState::Failed(Instant::now()),
            };
            if let Ok(mut known) = default_faces().lock() {
                known.insert(weight, state);
            }
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

// ---------------------------------------------------------------------------------------------------------------
// Layout

/// Characters that continue the cluster before them: marks, joiners, variation selectors and skin tones.
fn continues_cluster(c: char, previous: Option<char>) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x200D | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0x20D0..=0x20FF)
        || previous == Some('\u{200D}')
}

/// The text split into the units letter-spacing separates.
fn clusters(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut previous = None;
    for (at, c) in text.char_indices() {
        if at > 0 && !continues_cluster(c, previous) {
            out.push(&text[start..at]);
            start = at;
        }
        previous = Some(c);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
struct Cluster {
    text: SharedString,
    x: Pixels,
    advance: Pixels,
}

struct Plan {
    clusters: Vec<Cluster>,
    width: Pixels,
    ascent: Pixels,
    descent: Pixels,
    /// The line box's ascent and descent as the browser takes them from the face: each rounded from the `hhea` table.
    /// `None` for the normal font, which the text system measures the same way.
    metrics: Option<(Pixels, Pixels)>,
    font: Font,
    font_size: Pixels,
    spacing: Pixels,
    /// The id of the face in gpui's text system, to tell its glyphs from fallback ones.
    font_id: gpui::FontId,
}

impl Plan {
    /// The name as `fitted` leaves it: the clusters drawn whole, the start of the next one, then the ellipsis.
    fn cut(&self, fitted: &Fit, ellipsis: Pixels) -> Self {
        let mut clusters = self.clusters[..fitted.whole].to_vec();
        if let Some((len, width)) = fitted.part {
            let cluster = &self.clusters[fitted.whole];
            clusters.push(Cluster {
                text: SharedString::from(cluster.text[..len].to_owned()),
                x: cluster.x,
                advance: width,
            });
        }
        let x = clusters
            .last()
            .map_or(px(0.), |last| last.x + last.advance);
        clusters.push(Cluster {
            text: "\u{2026}".into(),
            x,
            advance: ellipsis,
        });
        Self {
            clusters,
            width: x + ellipsis,
            font: self.font.clone(),
            ..*self
        }
    }
}

fn shape(text: &str, font: &Font, font_size: Pixels, color: Hsla, window: &Window) -> ShapedLine {
    shape_in(window.text_system(), text, font, font_size, color)
}

fn shape_in(
    text_system: &WindowTextSystem,
    text: &str,
    font: &Font,
    font_size: Pixels,
    color: Hsla,
) -> ShapedLine {
    text_system.shape_line(
        SharedString::from(text.to_owned()),
        font_size,
        &[text_run(text, font, color)],
        None,
    )
}

fn text_run(text: &str, font: &Font, color: Hsla) -> TextRun {
    TextRun {
        len: text.len(),
        font: font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Whether two font ids name the same face. The text system can hand a run of the name's face back under another id
/// than the one the name's font resolves to: every font description (weight, features, fallbacks) that selects the
/// face gets an id of its own, and a run is reported under whichever of them claimed the face last. Fallback faces
/// (system fonts, emoji) differ from the name's face in their metrics.
fn same_face(text_system: &WindowTextSystem, a: gpui::FontId, b: gpui::FontId) -> bool {
    if a == b {
        return true;
    }
    // A large size keeps the rounded metrics apart for faces that differ in a few font units.
    let size = px(1000.);
    text_system.units_per_em(a) == text_system.units_per_em(b)
        && text_system.ascent(a, size) == text_system.ascent(b, size)
        && text_system.descent(a, size) == text_system.descent(b, size)
        && text_system.cap_height(a, size) == text_system.cap_height(b, size)
        && text_system.x_height(a, size) == text_system.x_height(b, size)
        && text_system.bounding_box(a, size) == text_system.bounding_box(b, size)
}

/// The glyphs of the planned name that come from its own face, each where its cluster puts it, for the rasteriser,
/// which draws them from the outlines of `face`. A letter's glyph number is the file's own: the text system may shape
/// the normal font with another one (a custom interface font), whose numbers mean other letters in this file. Glyphs of
/// fallback faces are left out.
#[cfg(test)]
fn face_glyphs(
    plan: &Plan,
    face: &Loaded,
    text_system: &WindowTextSystem,
) -> Option<Vec<raster::GlyphAt>> {
    face_split(plan, face, text_system).map(|(glyphs, _)| glyphs)
}

/// Characters a fallback face draws, each with its place in the name. Those of a script that is shaped whole are
/// together as long as they stand beside each other.
type LeftOut = Vec<(Pixels, SharedString)>;

/// [`face_glyphs`], and beside them the characters a fallback face draws (a heart, CJK, emoji), each with its place
/// in the name: the text system paints those over the picture.
fn face_split(
    plan: &Plan,
    face: &Loaded,
    text_system: &WindowTextSystem,
) -> Option<(Vec<raster::GlyphAt>, LeftOut)> {
    let mut glyphs = Vec::new();
    let mut left_out: LeftOut = Vec::new();
    let mut letter = 0usize;
    let mut faces: Vec<(gpui::FontId, bool)> = Vec::new();
    for cluster in &plan.clusters {
        let line = shape_in(
            text_system,
            &cluster.text,
            &plan.font,
            plan.font_size,
            Hsla::black(),
        );
        let entries = face.glyph_entries(&cluster.text)?;
        let mut starts: Vec<usize> = line
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index))
            .collect();
        starts.sort_unstable();
        let whole = joined_text::is_shaped_whole(&cluster.text);
        // The part of the cluster that the last piece left out is.
        let mut beside: Option<std::ops::Range<usize>> = None;
        for run in line.runs.iter() {
            let ours = match faces.iter().find(|(id, _)| *id == run.font_id) {
                Some(&(_, ours)) => ours,
                None => {
                    let ours = same_face(text_system, run.font_id, plan.font_id);
                    faces.push((run.font_id, ours));
                    ours
                }
            };
            for (at, glyph) in run.glyphs.iter().enumerate() {
                let next = run
                    .glyphs
                    .get(at + 1)
                    .map_or(line.width, |next| next.position.x);
                let character = cluster.text[glyph.index..].chars().next();
                let colored = character.is_some_and(|c| !c.is_whitespace()) && !glyph.is_emoji;
                // One glyph for exactly this character, not a ligature or a letter with its marks.
                let first = starts.partition_point(|start| *start < glyph.index);
                let after = starts.partition_point(|start| *start <= glyph.index);
                let end = starts.get(after).copied().unwrap_or(cluster.text.len());
                let alone = character
                    .filter(|c| after - first == 1 && end - glyph.index == c.len_utf8())
                    .and_then(|c| entries.iter().find(|(known, _)| *known == c));
                let id = match alone {
                    Some((_, Some((id, _)))) => *id,
                    None if ours => u16::try_from(glyph.id.0).ok()?,
                    _ => {
                        let x = cluster.x + glyph.position.x;
                        let part = glyph.index..end.max(glyph.index);
                        if whole
                            && let Some(last) = &mut beside
                            && let Some((_, piece)) = left_out.last_mut()
                            && part.start <= last.end
                            && last.start <= part.end
                        {
                            *last = last.start.min(part.start)..last.end.max(part.end);
                            *piece = cluster.text[last.clone()].to_owned().into();
                            continue;
                        }
                        beside = Some(part);
                        if left_out.last().is_none_or(|(last, _)| *last != x) {
                            let piece = cluster.text[glyph.index..end.max(glyph.index)].to_owned();
                            if !piece.is_empty() {
                                left_out.push((x, piece.into()));
                            }
                        }
                        continue;
                    }
                };
                beside = None;
                glyphs.push(raster::GlyphAt {
                    id,
                    x: f32::from(cluster.x + glyph.position.x),
                    advance: f32::from(next - glyph.position.x),
                    letter: colored.then(|| {
                        letter += 1;
                        letter - 1
                    }),
                });
            }
        }
    }
    Some((glyphs, left_out))
}

/// The face's ascent and descent for a line, rounded one by one the way the browser rounds them.
fn face_metrics(face: &Loaded, font_size: Pixels) -> Option<(Pixels, Pixels)> {
    let (units_per_em, ascender, descender) = face.metrics?;
    let scale = f32::from(font_size) / f32::from(units_per_em);
    Some((
        px((f32::from(ascender) * scale).round()),
        px((-f32::from(descender) * scale).round()),
    ))
}

/// A name whose letters all have glyphs in the face, laid out from the font file: each glyph's advance, the pair
/// kerning, then the letter-spacing after every glyph. `None` when some letter is missing or joins its neighbour.
fn direct_layout(
    text: &str,
    face: &Loaded,
    font_size: Pixels,
    spacing: Pixels,
) -> Option<Vec<Cluster>> {
    let (units_per_em, _, _) = face.metrics?;
    let scale = f32::from(font_size) / f32::from(units_per_em);
    let mut previous = None;
    for c in text.chars() {
        if continues_cluster(c, previous) || c.is_control() {
            return None;
        }
        previous = Some(c);
    }
    let entries = face.glyph_entries(text)?;
    let mut glyphs = Vec::with_capacity(entries.len());
    for (c, entry) in entries {
        let (glyph_id, advance) = entry?;
        glyphs.push((c, glyph_id, f32::from(advance?) * scale));
    }
    let mut x = 0.;
    let mut out = Vec::with_capacity(glyphs.len());
    for (at, (c, glyph, advance)) in glyphs.iter().enumerate() {
        let kern = glyphs
            .get(at + 1)
            .map_or(0., |next| face.kerning.pair(*glyph, next.1) as f32 * scale);
        let total = advance + kern + f32::from(spacing);
        out.push(Cluster {
            text: SharedString::from(c.to_string()),
            x: px(x),
            advance: px(total),
        });
        x += total;
    }
    Some(out)
}

/// Whether every letter of `text` has a glyph in the face's file.
fn covers(text: &str, face: &Loaded) -> bool {
    face.glyph_entries(text)
        .is_some_and(|entries| entries.into_iter().all(|(_, entry)| entry.is_some()))
}

fn plan(
    text: &str,
    font: Font,
    font_size: Pixels,
    spacing: Pixels,
    face: Option<&Loaded>,
    window: &Window,
) -> Plan {
    let metrics = face.and_then(|face| face_metrics(face, font_size));
    // Letters that join or run from right to left keep their neighbours, without the space between them.
    let whole = joined_text::is_shaped_whole(text);
    let direct = face
        .filter(|_| !whole)
        .and_then(|face| direct_layout(text, face, font_size, spacing));
    let parts: Vec<&str> = if direct.is_some() {
        clusters(text)
    } else if whole || spacing == px(0.) {
        vec![text]
    } else {
        clusters(text)
    };
    let (mut ascent, mut descent) = (px(0.), px(0.));
    for part in &parts {
        let line = shape(part, &font, font_size, Hsla::black(), window);
        ascent = ascent.max(line.ascent);
        descent = descent.max(line.descent);
    }
    let out = match direct {
        Some(laid) => laid,
        None => {
            let mut x = px(0.);
            let mut out = Vec::with_capacity(parts.len());
            for part in parts {
                let line = shape(part, &font, font_size, Hsla::black(), window);
                let advance = line.width + spacing;
                out.push(Cluster {
                    text: SharedString::from(part.to_owned()),
                    x,
                    advance,
                });
                x += advance;
            }
            out
        }
    };
    let width = out.last().map_or(px(0.), |last| last.x + last.advance);
    Plan {
        clusters: out,
        width,
        ascent,
        descent,
        metrics,
        font_id: window.text_system().resolve_font(&font),
        font,
        font_size,
        spacing,
    }
}

/// What of a planned name is drawn when it overflows its box and ends in an ellipsis (`text-overflow: ellipsis`): the
/// clusters that fit whole before the ellipsis, then as many characters of the next cluster as fit. A name the face
/// does not fully cover is planned as one cluster, so cutting only between clusters would leave the ellipsis alone.
#[derive(Debug, PartialEq)]
struct Fit {
    /// How many clusters are drawn whole.
    whole: usize,
    /// The drawn start of the cluster after them: its length in bytes and its width.
    part: Option<(usize, Pixels)>,
}

/// Fits `planned` into `limit` with an ellipsis `ellipsis` wide after it. `width_of` shapes the start of a cluster.
fn fit(
    planned: &[Cluster],
    spacing: Pixels,
    ellipsis: Pixels,
    limit: Pixels,
    mut width_of: impl FnMut(&str) -> Pixels,
) -> Fit {
    for (whole, cluster) in planned.iter().enumerate() {
        if cluster.x + cluster.advance - spacing + ellipsis <= limit {
            continue;
        }
        let mut ends: Vec<usize> = Vec::new();
        let mut end = 0;
        for piece in clusters(&cluster.text) {
            end += piece.len();
            ends.push(end);
        }
        ends.pop();
        let part = ends.into_iter().rev().find_map(|end| {
            let width = width_of(&cluster.text[..end]);
            (cluster.x + width + ellipsis <= limit).then_some((end, width))
        });
        return Fit { whole, part };
    }
    Fit {
        whole: planned.len(),
        part: None,
    }
}

/// How far the text system's own baseline for `line` sits from the browser's for a line box of `line_height`. The
/// text system rounds the ascent and descent of its own measurement and floors the half-leading (the browser's rule);
/// the browser applies it to the face file's metrics, so the two differ only when the measurements differ.
fn baseline_shift(plan: &Plan, line: &ShapedLine, line_height: Pixels) -> Pixels {
    let Some((ascent, descent)) = plan.metrics else {
        return px(0.);
    };
    let baseline = |ascent: Pixels, descent: Pixels| {
        px(f32::from((line_height - ascent - descent) / 2.).floor()) + ascent
    };
    baseline(ascent, descent) - baseline(line.ascent.round(), line.descent.round())
}

// ---------------------------------------------------------------------------------------------------------------
// Images

const FRAMES_PER_SECOND: f32 = 30.;
const IDLE_AFTER: Duration = Duration::from_secs(30);

struct Entry {
    image: Option<Arc<RenderImage>>,
    pending: bool,
    touched: Instant,
}

fn image_cache() -> &'static Mutex<HashMap<(u64, bool), Entry>> {
    static IMAGES: OnceLock<Mutex<HashMap<(u64, bool), Entry>>> = OnceLock::new();
    IMAGES.get_or_init(Mutex::default)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveAnimation {
    looping: bool,
    started: Option<Instant>,
}

impl ActiveAnimation {
    fn once_done(self, cycle: f32, now: Instant) -> bool {
        !self.looping
            && self
                .started
                .is_some_and(|start| now.saturating_duration_since(start).as_secs_f32() >= cycle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FramePick {
    Frame(usize),
    Resting,
}

/// Active `ANIMATED` names keyed by `StyledName::key`, so entering `Animated` or `AnimatedOnce` (including from a
/// parent row's hover state where the text's own hitbox is not hovered) starts from frame 0 and `loop: false` rests
/// once one cycle finishes.
fn active_animations() -> &'static Mutex<HashMap<SharedString, ActiveAnimation>> {
    static ACTIVE: OnceLock<Mutex<HashMap<SharedString, ActiveAnimation>>> = OnceLock::new();
    ACTIVE.get_or_init(Mutex::default)
}

/// Capture only: the animation clock held at this many seconds (the comparison sheet's `at`); NaN bits when running.
#[cfg(feature = "capture")]
static FROZEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);

#[cfg(feature = "capture")]
fn set_frozen(seconds: Option<f32>) {
    FROZEN.store(seconds.map_or(u32::MAX, f32::to_bits), Ordering::Relaxed);
}

fn frozen_time() -> Option<f32> {
    #[cfg(feature = "capture")]
    {
        let bits = FROZEN.load(Ordering::Relaxed);
        (bits != u32::MAX).then(|| f32::from_bits(bits))
    }
    #[cfg(not(feature = "capture"))]
    {
        None
    }
}

fn next_animation_state(
    prev: Option<ActiveAnimation>,
    shown: Shown,
    cycle: f32,
    now: Instant,
) -> Option<ActiveAnimation> {
    match shown {
        Shown::Plain | Shown::Resting => None,
        Shown::Animated => {
            let keep_start = prev.and_then(|state| {
                if state.looping || !state.once_done(cycle, now) {
                    state.started
                } else {
                    None
                }
            });
            Some(ActiveAnimation {
                looping: true,
                started: keep_start,
            })
        }
        Shown::AnimatedOnce => Some(ActiveAnimation {
            looping: false,
            started: prev.and_then(|state| state.started),
        }),
    }
}

fn advance_animation(
    state: &mut ActiveAnimation,
    cycle: f32,
    frame_count: Option<usize>,
    now: Instant,
) -> Option<FramePick> {
    if state.once_done(cycle, now) {
        return Some(FramePick::Resting);
    }
    let count = frame_count.filter(|&count| count > 0)?;
    let start = *state.started.get_or_insert(now);
    let elapsed = now.saturating_duration_since(start).as_secs_f32();
    if state.looping {
        let t = elapsed % cycle;
        let at = ((t * FRAMES_PER_SECOND) as usize).min(count - 1);
        Some(FramePick::Frame(at))
    } else if elapsed < cycle {
        let at = ((elapsed * FRAMES_PER_SECOND) as usize).min(count - 1);
        Some(FramePick::Frame(at))
    } else {
        Some(FramePick::Resting)
    }
}

fn fingerprint(spec: &raster::Spec, text: &str, family: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (text, family).hash(&mut hasher);
    for value in [
        spec.size,
        spec.line_height,
        spec.scale,
        spec.width,
        spec.shift_x,
    ] {
        value.to_bits().hash(&mut hasher);
    }
    spec.effect.hash(&mut hasher);
    spec.slide
        .map(|slide| (slide.seconds.to_bits(), slide.glow))
        .hash(&mut hasher);
    for rgb in &spec.colors {
        (rgb.0, rgb.1, rgb.2).hash(&mut hasher);
    }
    // The glyphs themselves: a picture drawn while some letters were missing must not stand in for the whole name.
    for glyph in &spec.glyphs {
        (glyph.id, glyph.x.to_bits(), glyph.letter).hash(&mut hasher);
    }
    hasher.finish()
}

/// Drops the images nobody painted for a while.
fn evict_idle(window: &mut Window, cx: &mut App) {
    static LAST: OnceLock<Mutex<Instant>> = OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(Instant::now()));
    let Ok(mut last) = last.lock() else {
        return;
    };
    if last.elapsed() < Duration::from_secs(1) {
        return;
    }
    *last = Instant::now();
    let Ok(mut images) = image_cache().lock() else {
        return;
    };
    let idle: Vec<_> = images
        .iter()
        .filter(|(_, entry)| !entry.pending && entry.touched.elapsed() >= IDLE_AFTER)
        .map(|(key, _)| *key)
        .collect();
    for key in idle {
        if let Some(Entry {
            image: Some(image), ..
        }) = images.remove(&key)
        {
            cx.drop_image(image, Some(window));
        }
    }
}

/// The image of a name's effect, if it is ready; asks for it when it is not. `animated` asks for the whole loop.
fn image(
    key: u64,
    animated: bool,
    held: Option<f32>,
    spec: &raster::Spec,
    face: &Arc<Loaded>,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    // A clock held at one moment (capture) renders only that frame, under its own key.
    let key = held.map_or(key, |at| key ^ u64::from(at.to_bits()).rotate_left(32));
    let mut images = image_cache().lock().ok()?;
    let entry = images.entry((key, animated)).or_insert(Entry {
        image: None,
        pending: false,
        touched: Instant::now(),
    });
    entry.touched = Instant::now();
    if entry.image.is_none() && !entry.pending {
        entry.pending = true;
        let mut spec = spec.clone();
        let face = Arc::clone(face);
        let task = cx.background_executor().spawn(async move {
            let font_bytes = face.load_bytes().or_else(|| {
                (!crate::inert::on())
                    .then(|| fetch(face.face.hash))
                    .flatten()
                    .map(|(_, bytes)| Arc::new(bytes))
            });
            let Some(font_bytes) = font_bytes else {
                return Vec::new();
            };
            spec.font = font_bytes;
            if let Some(at) = held {
                raster::render(&spec, Some(at)).into_iter().collect()
            } else if animated {
                let cycle = raster::cycle(spec.effect, spec.slide);
                let count = (cycle * FRAMES_PER_SECOND).round() as usize;
                (0..count)
                    .filter_map(|at| raster::render(&spec, Some(at as f32 / FRAMES_PER_SECOND)))
                    .collect()
            } else {
                raster::render(&spec, None).into_iter().collect()
            }
        });
        cx.spawn(async move |cx| {
            let frames: Vec<raster::Frame> = task.await;
            cx.update(|cx| {
                let frames: Vec<image::Frame> = frames
                    .into_iter()
                    .filter_map(|frame| {
                        image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
                    })
                    .map(image::Frame::new)
                    .collect();
                if let Ok(mut images) = image_cache().lock()
                    && let Some(entry) = images.get_mut(&(key, animated))
                {
                    entry.pending = false;
                    entry.image = (!frames.is_empty()).then(|| Arc::new(RenderImage::new(frames)));
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
    entry.image.clone()
}

// ---------------------------------------------------------------------------------------------------------------
// The element

/// A display name with its style. Without a style, or with the setting off, it is the plain text.
pub(in crate::ui) struct StyledName {
    key: SharedString,
    text: SharedString,
    styles: Option<DisplayNameStyles>,
    display: Display,
    opacity: f32,
    light: bool,
    gradient: Option<(RoleColors, bool)>,
    slide: Option<raster::Slide>,
}

/// `text` drawn with `styles`. `key` tells names apart for the hover animation.
pub(in crate::ui) fn name(
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    styles: Option<&DisplayNameStyles>,
    display: Display,
) -> StyledName {
    StyledName {
        key: key.into(),
        text: text.into(),
        styles: styles.cloned(),
        display,
        opacity: 1.,
        light: false,
        gradient: None,
        slide: None,
    }
}

/// `name` in a box as wide as the text, carrying the parity probe `id` when the name is styled.
pub(in crate::ui) fn probed(name: StyledName, id: &'static str) -> gpui::Div {
    let styled = name.styles.is_some() && enabled();
    let holder = gpui::div().flex().flex_none().self_start();
    if styled {
        holder.parity(id).child(name)
    } else {
        holder.child(name)
    }
}

impl StyledName {
    /// The name sits on the light theme's panel (the style editor's light preview): its colours are adjusted for
    /// that background rather than the app theme's.
    pub(in crate::ui) fn light(mut self, light: bool) -> Self {
        self.light = light;
        self
    }

    /// `boldFontOpacity`: how opaque the Cherry Bomb and Chicle fonts draw when no effect shows.
    pub(in crate::ui) fn bold_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }

    /// The name's role gradient (315934, 463930: the font's class and the gradient's sit on the same element). It
    /// colours the name while no effect shows, and slides while it `moves`.
    pub(in crate::ui) fn role_gradient(mut self, gradient: Option<(RoleColors, bool)>) -> Self {
        self.gradient = gradient;
        self
    }

    /// Not in the pinned client: ShowMeYourName moves the Gradient and Glow effects too.
    pub(in crate::ui) fn slide(mut self, slide: Option<Slide>) -> Self {
        self.slide = slide;
        self
    }
}

impl IntoElement for StyledName {
    type Element = AnyElement;

    fn into_element(self) -> AnyElement {
        match self.styles {
            Some(styles) if enabled() => NameText {
                key: self.key,
                text: self.text,
                styles,
                display: self.display,
                opacity: self.opacity,
                light: self.light,
                gradient: self.gradient,
                slide: self.slide,
                plan: Rc::default(),
            }
            .into_any_element(),
            _ => match self.gradient {
                Some((colors, moves)) => role_gradient::name(self.text, colors)
                    .animate(moves)
                    .into_any_element(),
                None => self.text.into_any_element(),
            },
        }
    }
}

struct NameText {
    key: SharedString,
    text: SharedString,
    styles: DisplayNameStyles,
    display: Display,
    opacity: f32,
    light: bool,
    gradient: Option<(RoleColors, bool)>,
    slide: Option<raster::Slide>,
    plan: Rc<RefCell<Option<Plan>>>,
}

const TICK_INTERVAL: Duration = Duration::from_millis(33);

thread_local! {
    static ANIMATED_VIEWS: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    static TICK_ARMED: Cell<bool> = const { Cell::new(false) };
}

fn wake_animated_views(cx: &mut App) {
    TICK_ARMED.set(false);
    let views: Vec<EntityId> = ANIMATED_VIEWS.with(|views| views.borrow_mut().drain().collect());
    if !views.is_empty() {
        super::regions::wake_views(cx, &views);
    }
}

/// Redraws the view `owner` at the next tick of the moving names' clock.
pub(super) fn schedule_name_style_tick(owner: EntityId, cx: &mut App) {
    ANIMATED_VIEWS.with(|views| {
        views.borrow_mut().insert(owner);
    });
    if TICK_ARMED.replace(true) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TICK_INTERVAL).await;
        cx.update(wake_animated_views);
    })
    .detach();
}

fn should_animate_window(
    shown: Shown,
    effect_animates: bool,
    window_active: bool,
    window_visible: bool,
    always_animate: bool,
    frozen: bool,
) -> bool {
    let active = super::motion::effective_focus(
        window_active,
        window_visible,
        shown == Shown::Animated && always_animate,
    );
    matches!(shown, Shown::Animated | Shown::AnimatedOnce) && effect_animates && (active || frozen)
}

impl IntoElement for NameText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// How the name is drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Plain,
    Resting,
    Animated,
    AnimatedOnce,
}

impl NameText {
    fn shown(&self) -> Shown {
        self.shown_with(REDUCED_MOTION.load(Ordering::Relaxed))
    }

    fn shown_with(&self, reduced: bool) -> Shown {
        let animated = if reduced {
            Shown::Resting
        } else {
            Shown::Animated
        };
        match self.display {
            Display::Font => Shown::Plain,
            Display::Static => Shown::Resting,
            Display::Animated => animated,
            Display::AnimatedOnce => {
                if reduced {
                    Shown::Resting
                } else {
                    Shown::AnimatedOnce
                }
            }
        }
    }
}

fn background(light: bool) -> Rgb {
    let token = if light {
        gpui::rgba(dc_tokens::Theme::Light.color("--background-base-low"))
    } else {
        color("--background-base-low")
    };
    let channel = |value: f32| (value * 255.).round().clamp(0., 255.) as u8;
    Rgb(channel(token.r), channel(token.g), channel(token.b))
}

fn hsla_of(rgb: Rgb, alpha: f32) -> Hsla {
    gpui::Rgba {
        r: f32::from(rgb.0) / 255.,
        g: f32::from(rgb.1) / 255.,
        b: f32::from(rgb.2) / 255.,
        a: alpha,
    }
    .into()
}

impl Element for NameText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let font = self.styles.font();
        if font.face().is_some() {
            request_font(font, cx);
        }
        let inherited = window.text_style();
        let rem = window.rem_size();
        let font_size = inherited.font_size.to_pixels(rem);
        let line_height = inherited.line_height_in_pixels(rem);
        let face_loaded = loaded(font);
        let (face_font, spacing) = match &face_loaded {
            Some(loaded) => (
                Font {
                    family: loaded.family.clone(),
                    features: super::kerning(),
                    fallbacks: None,
                    // `.dnsFont_OAgVZM { font-synthesis: none }`: keep the face's own weight when every character
                    // is covered so DirectWrite never synthesizes faux-bold.
                    weight: if covers(&self.text, loaded) {
                        FontWeight(f32::from(loaded.face.weight))
                    } else {
                        inherited.font_weight
                    },
                    style: FontStyle::Normal,
                    letter_spacing: px(0.),
                },
                font_size * loaded.face.letter_spacing_em,
            ),
            None => (inherited.font(), px(0.)),
        };
        let text = self.text.clone();
        let shared = self.plan.clone();
        let id =
            window.request_measured_layout(Style::default(), move |known, available, window, _| {
                let planned = plan(
                    &text,
                    face_font.clone(),
                    font_size,
                    spacing,
                    face_loaded.as_deref(),
                    window,
                );
                let limit = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let width = limit.map_or(planned.width, |limit| planned.width.min(limit));
                let measured: Size<Pixels> = size(known.width.unwrap_or(width), line_height);
                *shared.borrow_mut() = Some(planned);
                measured
            });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let plan_ref = self.plan.borrow();
        let Some(plan) = plan_ref.as_ref() else {
            return;
        };
        let inherited = window.text_style();
        let rem = window.rem_size();
        let line_height = inherited.line_height_in_pixels(rem);
        let shown = self.shown();
        let effect = self.styles.effect();
        let cycle = raster::cycle(effect, self.slide);
        let now = Instant::now();
        let active_state = active_animations().lock().ok().and_then(|mut active| {
            let next = next_animation_state(active.get(&self.key).copied(), shown, cycle, now);
            match next {
                Some(state) => {
                    active.insert(self.key.clone(), state);
                    Some(state)
                }
                None => {
                    active.remove(&self.key);
                    None
                }
            }
        });

        let colors = adjusted_colors(&self.styles, background(self.light), 1.);
        let main = colors.first().copied();
        let palette = main.map(Palette::of);
        let font = self.styles.font();
        let wants_effect = shown != Shown::Plain && raster::needs_image(effect);
        let face = loaded(font).or_else(|| {
            (font.face().is_none() && wants_effect)
                .then(|| default_face(inherited.font_weight, cx))
                .flatten()
        });
        let effect_shown =
            shown != Shown::Plain && (face.is_some() || !raster::needs_image(effect));

        // The ellipsis the parent asked for (`text-overflow: ellipsis`), when the name does not fit.
        let overflow = matches!(inherited.text_overflow, Some(TextOverflow::Truncate(_)))
            && plan.width > bounds.size.width + px(0.01);
        let limit = bounds.size.width;
        let ellipsis_width = if overflow {
            shape(
                "\u{2026}",
                &plan.font,
                plan.font_size,
                Hsla::black(),
                window,
            )
            .width
        } else {
            px(0.)
        };
        let fitted = if overflow {
            fit(
                &plan.clusters,
                plan.spacing,
                ellipsis_width,
                limit,
                |text| shape(text, &plan.font, plan.font_size, Hsla::black(), window).width,
            )
        } else {
            Fit {
                whole: plan.clusters.len(),
                part: None,
            }
        };
        let cut = (overflow && fitted.whole < plan.clusters.len())
            .then(|| plan.cut(&fitted, ellipsis_width));
        let plan = cut.as_ref().unwrap_or(plan);

        // Plain text colour: the parent's, as opaque as `boldFontOpacity` says for the two bold fonts.
        let mut text_color = inherited.color;
        if shown == Shown::Plain && font.takes_bold_opacity() {
            text_color.a *= self.opacity;
        }
        if let (true, Some(main)) = (effect_shown && effect == Effect::Solid, main) {
            text_color = hsla_of(main, 1.);
        }

        let raster_effect = effect_shown && raster::needs_image(effect);
        let mut drawn = false;
        if raster_effect
            && let (Some(face), Some(palette)) = (face.as_ref(), palette)
            && let Some((mut spec, left_out)) =
                self.spec(plan, face, &colors, palette, line_height, window)
        {
            // Chromium puts a line's baseline on a whole device pixel but positions glyphs along it to a fraction;
            // the picture is placed on whole pixels and carries the fraction in its glyph positions.
            let scale = window.scale_factor();
            let geometry = raster::geometry(&spec);
            let want_x = f32::from(bounds.origin.x) + geometry.left;
            let want_y = f32::from(bounds.origin.y) + geometry.top;
            let snapped_x = (want_x * scale).floor() / scale;
            let snapped_y = (want_y * scale).round() / scale;
            spec.shift_x = want_x - snapped_x;
            let key = fingerprint(&spec, &self.text, &face.family);
            let visible = super::memory_release::window_effectively_visible(window);
            let always = (super::plugin_hooks::always_animate(
                super::plugin_hooks::AnimatePart::ChatAndMemberGradients,
            ) || super::plugin_hooks::show_me_your_name::always_animate_effects())
                && !super::voice_video::is_fake_unfocused();
            let wants_animation = should_animate_window(
                shown,
                raster::animates(effect, self.slide),
                window.is_window_active() && !super::voice_video::is_fake_unfocused(),
                visible,
                always,
                frozen_time().is_some(),
            );
            let held = frozen_time().filter(|&seconds| {
                raster::animates(effect, self.slide)
                    && (shown == Shown::Animated
                        || (shown == Shown::AnimatedOnce && seconds < cycle))
            });
            let once_done = active_state.is_some_and(|state| state.once_done(cycle, now));
            let resting = image(key, false, held, &spec, face, cx);
            let frames = if wants_animation && !once_done && held.is_none() {
                image(key, true, None, &spec, face, cx)
            } else {
                None
            };
            let (pixels_w, pixels_h) = raster::image_size(&spec);
            let target = Bounds::new(
                point(px(snapped_x), px(snapped_y)),
                size(px(pixels_w as f32 / scale), px(pixels_h as f32 / scale)),
            );
            let frame_pick = if wants_animation && held.is_none() {
                let mut local = active_state.unwrap_or(ActiveAnimation {
                    looping: shown == Shown::Animated,
                    started: None,
                });
                let pick = advance_animation(
                    &mut local,
                    cycle,
                    frames.as_ref().map(|frames| frames.frame_count()),
                    now,
                );
                if local.started != active_state.and_then(|state| state.started)
                    && let Ok(mut active) = active_animations().lock()
                {
                    active.insert(self.key.clone(), local);
                }
                pick
            } else {
                Some(FramePick::Resting)
            };
            let picked = match (frame_pick, &frames, &resting) {
                (Some(FramePick::Frame(at)), Some(frames), _) => Some((frames.clone(), at, true)),
                (_, _, Some(resting)) => Some((resting.clone(), 0, false)),
                _ => None,
            };
            if let Some((picked, at, keep_ticking)) = picked {
                let _ = window.paint_image(target, target, Corners::default(), picked, at, false);
                drawn = true;
                // Characters of other faces are not in the picture: plain text in the style's first colour.
                let other_color = main.map_or(text_color, |main| hsla_of(main, 1.));
                for (x, piece) in &left_out {
                    let line = shape(piece, &plan.font, plan.font_size, other_color, window);
                    let lift = baseline_shift(plan, &line, line_height);
                    let _ = line.paint(
                        point(bounds.origin.x + *x, bounds.origin.y + lift),
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                if keep_ticking {
                    if cfg!(feature = "capture") {
                        window.request_animation_frame();
                    } else {
                        schedule_name_style_tick(window.current_view(), cx);
                    }
                }
            }
        }
        if drawn {
            evict_idle(window, cx);
            return;
        }
        evict_idle(window, cx);

        let gradient = self
            .gradient
            .filter(|_| shown == Shown::Plain)
            .map(|(colors, moves)| {
                (
                    colors,
                    role_gradient::offset(moves, window.current_view(), window, cx),
                )
            });
        // Plain text: the font's face, one cluster at a time so the letter-spacing applies.
        for cluster in &plan.clusters {
            let mut line = shape(
                &cluster.text,
                &plan.font,
                plan.font_size,
                text_color,
                window,
            );
            if let Some((colors, offset)) = &gradient {
                let runs = role_gradient::runs_for(
                    &cluster.text,
                    &line,
                    &text_run(&cluster.text, &plan.font, text_color),
                    colors,
                    offset - f32::from(cluster.x),
                );
                line = window.text_system().shape_line(
                    cluster.text.clone(),
                    plan.font_size,
                    &runs,
                    None,
                );
            }
            let lift = baseline_shift(plan, &line, line_height);
            let _ = line.paint(
                point(bounds.origin.x + cluster.x, bounds.origin.y + lift),
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

impl NameText {
    /// The glyphs of the laid-out name and the style, for the rasteriser.
    fn spec(
        &self,
        plan: &Plan,
        face: &Loaded,
        colors: &[Rgb],
        palette: Palette,
        line_height: Pixels,
        window: &Window,
    ) -> Option<(raster::Spec, LeftOut)> {
        let (glyphs, left_out) = face_split(plan, face, window.text_system())?;
        let zero = shape("0", &plan.font, plan.font_size, Hsla::black(), window).width;
        let spec = raster::Spec {
            // Loaded lazily off the UI thread inside `image()` only on a raster cache miss.
            font: Arc::new(Vec::new()),
            size: f32::from(plan.font_size),
            glyphs,
            width: f32::from(plan.width),
            line_height: f32::from(line_height),
            ascent: f32::from(
                plan.metrics
                    .map_or(plan.ascent, |metrics| metrics.0)
                    .round(),
            ),
            descent: f32::from(
                plan.metrics
                    .map_or(plan.descent, |metrics| metrics.1)
                    .round(),
            ),
            effect: self.styles.effect(),
            palette,
            colors: colors.to_vec(),
            name_len: self.text.encode_utf16().count(),
            zero_width: f32::from(zero),
            scale: window.scale_factor(),
            shift_x: 0.,
            slide: self.slide,
        };
        Some((spec, left_out))
    }
}

impl super::Root {
    /// `displayNameStylesFont`: the family and weight of the font a user's name takes in this server, for a name inside
    /// a line of other text.
    pub(in crate::ui) fn name_font(&self, user: &dc_state::User) -> Option<(SharedString, f32)> {
        if super::plugin_hooks::declutter::hides_display_name_styles() {
            return None;
        }
        run_font(&self.name_styles(user, self.guild)?)
    }

    /// 609425: the style a user's name draws with in a server (`None` outside one): the member's own first, then
    /// the user's. The accessibility setting off hides both.
    pub(in crate::ui) fn name_styles(
        &self,
        user: &dc_state::User,
        guild: Option<dc_state::Id>,
    ) -> Option<DisplayNameStyles> {
        if !enabled() {
            return None;
        }
        let member = guild
            .and_then(|guild| self.stores.members.get(guild, user.id))
            .and_then(|member| member.display_name_styles.as_ref());
        if let Some(found) =
            dc_state::display_name_styles::effective(member, user.display_name_styles.as_deref())
        {
            return Some(found.clone());
        }
        let body = self.fetched.get(&format!("profile:{}", user.id))?;
        let fetched_member = guild.and_then(|guild| {
            let matches = body["guild_member_profile"]["guild_id"].as_str()
                == Some(guild.to_string().as_str())
                || body["guild_member"]["guild_id"].as_str() == Some(guild.to_string().as_str());
            matches
                .then(|| {
                    DisplayNameStyles::from_value(&body["guild_member"]["display_name_styles"])
                })
                .flatten()
        });
        fetched_member
            .or_else(|| DisplayNameStyles::from_value(&body["user"]["display_name_styles"]))
    }
}

/// The rasters of styled names the cache holds, for the memory report and the perf harness.
pub(super) fn perf_size() -> crate::mem_size::Size {
    let mut size = crate::mem_size::Size::default();
    if let Ok(images) = image_cache().lock() {
        for entry in images.values() {
            size.add(
                1,
                entry
                    .image
                    .as_ref()
                    .map_or(0, |image| crate::mem_size::render_bytes(image)),
            );
        }
    }
    size
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME_FACE: &str = "Name Face";

    /// A text system with a name face and a fallback face that reports runs the way DirectWrite does: every font
    /// description gets an id of its own, and a run of a face comes back under the id of the description that
    /// selected that face last. Letters outside ASCII come from the fallback face.
    #[derive(Default)]
    struct SharedFaces {
        fonts: Mutex<Vec<(Font, u8)>>,
        claimed: Mutex<HashMap<u8, gpui::FontId>>,
    }

    impl SharedFaces {
        fn select(&self, descriptor: &Font) -> gpui::FontId {
            let mut fonts = self.fonts.lock().unwrap();
            if let Some(at) = fonts.iter().position(|(font, _)| font == descriptor) {
                return gpui::FontId(at);
            }
            let face = if descriptor.family.as_ref() == NAME_FACE {
                1
            } else {
                2
            };
            let id = gpui::FontId(fonts.len());
            fonts.push((descriptor.clone(), face));
            self.claimed.lock().unwrap().insert(face, id);
            id
        }
    }

    impl gpui::PlatformTextSystem for SharedFaces {
        fn add_fonts(&self, _: Vec<Cow<'static, [u8]>>) -> anyhow::Result<()> {
            Ok(())
        }

        fn all_font_names(&self) -> Vec<String> {
            vec![NAME_FACE.to_owned()]
        }

        fn font_id(&self, descriptor: &Font) -> anyhow::Result<gpui::FontId> {
            Ok(self.select(descriptor))
        }

        fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
            let face = self.fonts.lock().unwrap()[font_id.0].1;
            let (units, ascent) = if face == 1 {
                (1000, 800.)
            } else {
                (2048, 1900.)
            };
            gpui::FontMetrics {
                units_per_em: units,
                ascent,
                descent: -200.,
                line_gap: 0.,
                underline_position: -100.,
                underline_thickness: 50.,
                cap_height: 700.,
                x_height: 500.,
                bounding_box: Bounds::new(point(0., -200.), size(1000., ascent + 200.)),
            }
        }

        fn typographic_bounds(
            &self,
            _: gpui::FontId,
            _: gpui::GlyphId,
        ) -> anyhow::Result<Bounds<f32>> {
            Ok(Bounds::default())
        }

        fn advance(&self, _: gpui::FontId, _: gpui::GlyphId) -> anyhow::Result<Size<f32>> {
            Ok(size(500., 0.))
        }

        fn glyph_for_char(&self, _: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
            Some(gpui::GlyphId(ch as u32))
        }

        fn glyph_raster_bounds(
            &self,
            _: &gpui::RenderGlyphParams,
        ) -> anyhow::Result<Bounds<gpui::DevicePixels>> {
            Ok(Bounds::default())
        }

        fn rasterize_glyph(
            &self,
            _: &gpui::RenderGlyphParams,
            _: Bounds<gpui::DevicePixels>,
        ) -> anyhow::Result<(Size<gpui::DevicePixels>, Vec<u8>)> {
            Ok((Size::default(), Vec::new()))
        }

        fn layout_line(
            &self,
            text: &str,
            font_size: Pixels,
            runs: &[gpui::FontRun],
        ) -> gpui::LineLayout {
            let fallback = self.select(&gpui::font("Fallback Face"));
            let fonts = self.fonts.lock().unwrap();
            let mut claimed = self.claimed.lock().unwrap();
            let mut shaped: Vec<gpui::ShapedRun> = Vec::new();
            let mut x = 0.;
            let mut offset = 0;
            for run in runs {
                let requested = fonts[run.font_id.0].1;
                for (at, ch) in text[offset..offset + run.len].char_indices() {
                    let face = if ch.is_ascii() { requested } else { 2 };
                    let font_id = *claimed.entry(face).or_insert(fallback);
                    let glyph = gpui::ShapedGlyph {
                        id: gpui::GlyphId(ch as u32),
                        position: point(px(x), px(0.)),
                        index: offset + at,
                        is_emoji: false,
                    };
                    match shaped.last_mut() {
                        Some(last) if last.font_id == font_id => last.glyphs.push(glyph),
                        _ => shaped.push(gpui::ShapedRun {
                            font_id,
                            glyphs: vec![glyph],
                            rtl: false,
                        }),
                    }
                    x += 10.;
                }
                offset += run.len;
            }
            gpui::LineLayout {
                font_size,
                width: px(x),
                ascent: px(12.),
                descent: px(4.),
                runs: shaped,
                len: text.len(),
            }
        }

        fn recommended_rendering_mode(
            &self,
            _: gpui::FontId,
            _: Pixels,
        ) -> gpui::TextRenderingMode {
            gpui::TextRenderingMode::Grayscale
        }
    }

    fn name_font() -> Font {
        Font {
            family: NAME_FACE.into(),
            features: super::super::kerning(),
            fallbacks: None,
            weight: FontWeight(400.),
            style: FontStyle::Normal,
            letter_spacing: px(0.),
        }
    }

    fn plan_of(parts: &[&str], font: Font, font_id: gpui::FontId) -> Plan {
        let clusters: Vec<Cluster> = parts
            .iter()
            .enumerate()
            .map(|(at, part)| Cluster {
                text: SharedString::from((*part).to_owned()),
                x: px(10. * at as f32),
                advance: px(10.),
            })
            .collect();
        Plan {
            width: px(10. * clusters.len() as f32),
            clusters,
            ascent: px(12.),
            descent: px(4.),
            metrics: None,
            font,
            font_size: px(16.),
            spacing: px(0.),
            font_id,
        }
    }

    /// A font file with the printable ASCII letters, numbered `shift` after their code.
    fn face_file(shift: u16) -> Loaded {
        Loaded {
            family: NAME_FACE.into(),
            path: None,
            fallback_data: None,
            metrics: None,
            glyphs: Mutex::new(
                (0x20u8..=0x7e)
                    .map(|code| (code as char, Some((u16::from(code) + shift, Some(500)))))
                    .chain([('\u{4e2d}', None)])
                    .collect(),
            ),
            face: NameFont::Hexagon.face().unwrap(),
            kerning: kerning::Kerning::new(&[]),
        }
    }

    /// With a custom interface font the normal font's names are shaped by that font and drawn from the gg sans file:
    /// "blubbll" came out as "\u{ce}\u{134}M\u{ce}\u{ce}\u{134}\u{134}".
    #[test]
    fn effect_picture_takes_the_glyph_numbers_of_the_file_it_draws() {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(SharedFaces::default())));
        let layouts = WindowTextSystem::new(text_system.clone());
        let font = name_font();
        let font_id = text_system.resolve_font(&font);
        let text = "blubbll";
        for parts in [clusters(text), vec![text]] {
            let plan = plan_of(&parts, font.clone(), font_id);
            let glyphs = face_glyphs(&plan, &face_file(144), &layouts).unwrap();
            let ids: Vec<u16> = glyphs.iter().map(|glyph| glyph.id).collect();
            let expected: Vec<u16> = text.bytes().map(|code| u16::from(code) + 144).collect();
            assert_eq!(ids, expected);
        }
    }

    /// A name's letters are shaped one at a time and kept in the line layout cache. Once another description of the
    /// name's face (a mention's font with fallbacks) has been resolved, the text system reports runs of that face
    /// under the newer id: letters shaped afterwards came back under it while the cached ones kept the name's id,
    /// and the effect picture kept only those, so "lawleis" drew as "a e s".
    #[test]
    fn effect_picture_keeps_every_letter_after_another_font_claims_the_face() {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(SharedFaces::default())));
        let layouts = WindowTextSystem::new(text_system.clone());
        let font = name_font();
        let font_id = text_system.resolve_font(&font);
        // Letters another name in the same font keeps shaped from earlier frames.
        for letter in ["a", "e", "s"] {
            shape_in(&layouts, letter, &font, px(16.), Hsla::black());
        }
        let mention = Font {
            fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                "Fallback Face".into(),
            ])),
            ..font.clone()
        };
        assert_ne!(text_system.resolve_font(&mention), font_id);

        let text = "lawleis";
        let plan = plan_of(&clusters(text), font, font_id);
        let glyphs =
            face_glyphs(&plan, &face_file(0), &layouts).expect("glyph ids fit the rasteriser");
        let drawn: Vec<(u16, f32)> = glyphs.iter().map(|glyph| (glyph.id, glyph.x)).collect();
        let expected: Vec<(u16, f32)> = text
            .chars()
            .enumerate()
            .map(|(at, ch)| (ch as u16, 10. * at as f32))
            .collect();
        assert_eq!(drawn, expected);
        assert_eq!(
            glyphs
                .iter()
                .filter_map(|glyph| glyph.letter)
                .collect::<Vec<_>>(),
            (0..text.len()).collect::<Vec<_>>()
        );
    }

    /// Glyphs of a fallback face stay out of the picture, which draws only the name's own face.
    #[test]
    fn effect_picture_leaves_out_fallback_glyphs() {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(SharedFaces::default())));
        let layouts = WindowTextSystem::new(text_system.clone());
        let font = name_font();
        let font_id = text_system.resolve_font(&font);
        let plan = plan_of(&["a", "\u{4e2d}", "b"], font, font_id);
        let (glyphs, left_out) =
            face_split(&plan, &face_file(0), &layouts).expect("glyph ids fit the rasteriser");
        let drawn: Vec<(u16, f32)> = glyphs.iter().map(|glyph| (glyph.id, glyph.x)).collect();
        assert_eq!(drawn, vec![(u16::from(b'a'), 0.), (u16::from(b'b'), 20.)]);
        assert_eq!(left_out, vec![(px(10.), SharedString::from("\u{4e2d}"))]);
    }

    /// The letters of a word that a fallback face draws are painted as one piece, or each would take the form it has
    /// alone.
    #[test]
    fn effect_picture_leaves_out_joined_letters_as_a_word() {
        let text_system = Arc::new(gpui::TextSystem::new(Arc::new(SharedFaces::default())));
        let layouts = WindowTextSystem::new(text_system.clone());
        let font = name_font();
        let font_id = text_system.resolve_font(&font);
        let word = "\u{647}\u{634}\u{645}";
        let plan = plan_of(&[&format!("{word} a")], font, font_id);
        let face = face_file(0);
        if let Ok(mut known) = face.glyphs.lock() {
            known.extend(word.chars().map(|c| (c, None)));
        }
        let (glyphs, left_out) = face_split(&plan, &face, &layouts).unwrap();
        let drawn: Vec<u16> = glyphs.iter().map(|glyph| glyph.id).collect();
        assert_eq!(drawn, [u16::from(b' '), u16::from(b'a')]);
        let pieces: Vec<&str> = left_out.iter().map(|(_, piece)| piece.as_ref()).collect();
        assert_eq!(pieces, [word]);
    }

    /// A picture made while letters were missing is not reused for the whole name.
    #[test]
    fn fingerprint_follows_the_glyphs() {
        let glyph = |id: u16, x: f32| raster::GlyphAt {
            id,
            x,
            advance: 10.,
            letter: Some(0),
        };
        let spec = |glyphs: Vec<raster::GlyphAt>| raster::Spec {
            font: Arc::new(Vec::new()),
            size: 16.,
            glyphs,
            width: 70.,
            line_height: 20.,
            ascent: 15.,
            descent: 4.,
            effect: Effect::Solid,
            palette: Palette::of(Rgb(255, 0, 0)),
            colors: vec![Rgb(255, 0, 0)],
            name_len: 7,
            zero_width: 9.,
            scale: 1.,
            shift_x: 0.,
            slide: None,
        };
        let partial = spec(vec![glyph(1, 10.), glyph(2, 40.)]);
        let whole = spec(vec![glyph(3, 0.), glyph(1, 10.), glyph(2, 40.)]);
        assert_ne!(
            fingerprint(&partial, "lawleis", NAME_FACE),
            fingerprint(&whole, "lawleis", NAME_FACE)
        );
    }

    #[test]
    fn clusters_keep_marks_and_joiners_together() {
        assert_eq!(clusters("ab"), vec!["a", "b"]);
        assert_eq!(clusters("e\u{301}x"), vec!["e\u{301}", "x"]);
        assert_eq!(
            clusters("\u{1F468}\u{200D}\u{1F469}!"),
            vec!["\u{1F468}\u{200D}\u{1F469}", "!"]
        );
        assert!(clusters("").is_empty());
    }

    /// A name cut with an ellipsis is planned as what is drawn, so its effect's picture is made of the same letters.
    #[test]
    fn a_cut_name_ends_in_the_ellipsis_that_the_picture_draws_too() {
        let font = name_font();
        let plan = plan_of(&["a", "b", "cd"], font.clone(), gpui::FontId(0));
        let letters = |plan: &Plan| {
            plan.clusters
                .iter()
                .map(|cluster| (cluster.text.to_string(), f32::from(cluster.x)))
                .collect::<Vec<_>>()
        };
        let whole = plan.cut(&Fit { whole: 1, part: None }, px(6.));
        assert_eq!(
            letters(&whole),
            [("a".to_owned(), 0.), ("\u{2026}".to_owned(), 10.)]
        );
        assert_eq!(whole.width, px(16.));
        let part = plan.cut(
            &Fit {
                whole: 2,
                part: Some((1, px(4.))),
            },
            px(6.),
        );
        assert_eq!(
            letters(&part),
            [
                ("a".to_owned(), 0.),
                ("b".to_owned(), 10.),
                ("c".to_owned(), 20.),
                ("\u{2026}".to_owned(), 24.)
            ]
        );
        assert_eq!(part.width, px(30.));
    }

    #[test]
    fn modes_follow_the_places() {
        let name = |display| NameText {
            key: SharedString::default(),
            text: SharedString::default(),
            styles: DisplayNameStyles::default(),
            display,
            opacity: 1.,
            light: false,
            gradient: None,
            slide: None,
            plan: Rc::default(),
        };
        assert_eq!(name(Display::Font).shown_with(false), Shown::Plain);
        assert_eq!(name(Display::Static).shown_with(false), Shown::Resting);
        assert_eq!(name(Display::Animated).shown_with(false), Shown::Animated);
        assert_eq!(name(Display::Animated).shown_with(true), Shown::Resting);
        assert_eq!(
            name(Display::AnimatedOnce).shown_with(false),
            Shown::AnimatedOnce
        );
        assert_eq!(name(Display::AnimatedOnce).shown_with(true), Shown::Resting);
        assert_eq!(Display::moving(true, Display::Font), Display::Animated);
        assert_eq!(Display::moving(false, Display::Static), Display::Static);
    }

    #[test]
    fn animated_once_progresses_one_cycle_then_rests() {
        let cycle = 2.0_f32;
        let count = (cycle * FRAMES_PER_SECOND).round() as usize;
        let t0 = Instant::now();

        let mut state = next_animation_state(None, Shown::AnimatedOnce, cycle, t0)
            .expect("AnimatedOnce tracks state");
        // Cold cache (`None` frames) holds off starting the clock so frame 0 is never skipped.
        assert_eq!(advance_animation(&mut state, cycle, None, t0), None);
        assert!(state.started.is_none());

        // `t = 0`: first ready paint starts at frame 0 and keeps ticking.
        let t_start = t0 + Duration::from_millis(20);
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t_start),
            Some(FramePick::Frame(0))
        );
        assert!(!state.once_done(cycle, t_start));

        // Mid-cycle (`0.5s < 2.0s`): advances proportionally and keeps ticking.
        let t_mid = t_start + Duration::from_millis(500);
        state = next_animation_state(Some(state), Shown::AnimatedOnce, cycle, t_mid)
            .expect("stays active mid-cycle");
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t_mid),
            Some(FramePick::Frame((0.5 * FRAMES_PER_SECOND) as usize))
        );
        assert!(!state.once_done(cycle, t_mid));

        // At and past `cycle`: switches to resting and stops requesting animation frames, even without `frames`.
        let t_end = t_start + Duration::from_secs(2);
        state = next_animation_state(Some(state), Shown::AnimatedOnce, cycle, t_end)
            .expect("retains completion timestamp while selected");
        assert!(state.once_done(cycle, t_end));
        assert_eq!(
            advance_animation(&mut state, cycle, None, t_end),
            Some(FramePick::Resting)
        );
        let t_later = t_end + Duration::from_secs(5);
        assert!(state.once_done(cycle, t_later));
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t_later),
            Some(FramePick::Resting)
        );
    }

    #[test]
    fn parent_hover_tracks_start_without_text_hitbox_hover() {
        let cycle = 2.0_f32;
        let count = (cycle * FRAMES_PER_SECOND).round() as usize;
        let name = NameText {
            key: SharedString::from("dm-name-42"),
            text: SharedString::from("alice"),
            styles: DisplayNameStyles::default(),
            display: Display::Animated,
            opacity: 1.,
            light: false,
            gradient: None,
            slide: None,
            plan: Rc::default(),
        };
        let t0 = Instant::now();

        // Pointer enters the DM row over the avatar: `Display::Animated` starts at 0.
        let shown = name.shown_with(false);
        assert_eq!(shown, Shown::Animated);
        let mut state = next_animation_state(None, shown, cycle, t0).expect("Animated tracks");
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t0),
            Some(FramePick::Frame(0))
        );

        // 500ms later the pointer is on the text, still inside the row: the animation continues.
        let t1 = t0 + Duration::from_millis(500);
        let shown_on_text = name.shown_with(false);
        state = next_animation_state(Some(state), shown_on_text, cycle, t1).expect("continues");
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t1),
            Some(FramePick::Frame((0.5 * FRAMES_PER_SECOND) as usize))
        );

        // Loops past one full cycle (`2.25s % 2.0s = 0.25s`).
        let t_loop = t0 + Duration::from_millis(2250);
        state = next_animation_state(Some(state), Shown::Animated, cycle, t_loop).expect("loops");
        assert_eq!(
            advance_animation(&mut state, cycle, Some(count), t_loop),
            Some(FramePick::Frame((0.25 * FRAMES_PER_SECOND) as usize))
        );

        // Leaving hover on a selected row after >= 1 cycle (`Animated -> AnimatedOnce`) rests immediately.
        let once_after =
            next_animation_state(Some(state), Shown::AnimatedOnce, cycle, t_loop).expect("once");
        assert!(once_after.once_done(cycle, t_loop));

        // Re-hovering that resting selected row (`AnimatedOnce (done) -> Animated`) restarts cleanly from frame 0.
        let t_rehover = t_loop + Duration::from_secs(1);
        let mut restarted =
            next_animation_state(Some(once_after), Shown::Animated, cycle, t_rehover)
                .expect("restarts");
        assert_eq!(
            advance_animation(&mut restarted, cycle, Some(count), t_rehover),
            Some(FramePick::Frame(0))
        );

        // Returning to `Plain` clears state completely.
        assert!(next_animation_state(Some(restarted), Shown::Plain, cycle, t_rehover).is_none());
    }

    #[test]
    fn unfocused_window_pauses_name_style_animation_unless_visible_with_always_animate() {
        // AlwaysAnimate OFF: pauses whenever unfocused.
        assert!(!should_animate_window(
            Shown::Animated,
            true,
            false,
            true,
            false,
            false
        ));
        assert!(!should_animate_window(
            Shown::AnimatedOnce,
            true,
            false,
            true,
            false,
            false
        ));
        // AlwaysAnimate ON + visible: continuous Shown::Animated keeps playing; Shown::AnimatedOnce stays paused.
        assert!(should_animate_window(
            Shown::Animated,
            true,
            false,
            true,
            true,
            false
        ));
        assert!(!should_animate_window(
            Shown::AnimatedOnce,
            true,
            false,
            true,
            true,
            false
        ));
        // AlwaysAnimate ON + hidden: pauses cleanly.
        assert!(!should_animate_window(
            Shown::Animated,
            true,
            false,
            false,
            true,
            false
        ));
        // Focused or frozen.
        assert!(should_animate_window(
            Shown::Animated,
            true,
            true,
            true,
            false,
            false
        ));
        assert!(should_animate_window(
            Shown::Animated,
            true,
            false,
            false,
            false,
            true
        ));
        assert!(!should_animate_window(
            Shown::Resting,
            true,
            true,
            true,
            true,
            false
        ));
        assert!(!should_animate_window(
            Shown::Animated,
            false,
            true,
            true,
            true,
            false
        ));
    }

    /// One cluster holding the whole name, as `plan` makes it for a name the face does not fully cover.
    fn one_cluster(text: &str, advance: f32) -> Vec<Cluster> {
        vec![Cluster {
            text: SharedString::from(text.to_owned()),
            x: px(0.),
            advance: px(advance),
        }]
    }

    /// Every character 10px wide, emoji sequences counted once.
    fn ten_per_character(text: &str) -> Pixels {
        px(10. * clusters(text).len() as f32)
    }

    /// A name in a style font without letter-spacing (Pricedown) that has a character the font lacks (a letter of a
    /// decorative Unicode alphabet, an emoji) is planned as one cluster. When it overflowed, the whole name was
    /// dropped and only the ellipsis was drawn; characters are kept up to the last one that fits before the ellipsis,
    /// as `text-overflow: ellipsis` does.
    #[test]
    fn an_overflowing_name_in_one_cluster_keeps_the_characters_that_fit() {
        for (name, kept) in [
            ("𝔊𝔗𝔄 𝔙𝔍 𝔙𝔢𝔯𝔠𝔢𝔱𝔱𝔦", "𝔊𝔗𝔄 "),
            ("𝐆𝐓𝐀 𝟔 𝐕𝐞𝐫𝐜𝐞𝐭𝐭𝐢", "𝐆𝐓𝐀 "),
            ("𝓖𝓣𝓐 𝓥𝓘 𝓥𝓮𝓻𝓬𝓮𝓽𝓽𝓲", "𝓖𝓣𝓐 "),
            ("ＧＴＡ６ＶＥＲＣＥＴＴＩ", "ＧＴＡ６"),
            ("ɢᴛᴀ ᴠɪ ᴠᴇʀᴄᴇᴛᴛɪ", "ɢᴛᴀ "),
            ("GTA VI ✨ Vercetti", "GTA "),
            ("👨‍👩‍👧🅶🆃🅰 🆅🅸", "👨‍👩‍👧🅶🆃🅰"),
        ] {
            let planned = one_cluster(name, f32::from(ten_per_character(name)));
            // Room for four characters and a 10px ellipsis, with a few pixels to spare.
            let fitted = fit(&planned, px(0.), px(10.), px(53.), ten_per_character);
            assert_eq!(fitted.whole, 0, "{name}");
            let (len, width) = fitted
                .part
                .unwrap_or_else(|| panic!("{name}: nothing kept"));
            assert_eq!(&name[..len], kept, "{name}");
            assert_eq!(width, px(40.), "{name}");
        }
    }

    #[test]
    fn a_family_emoji_is_kept_or_dropped_whole() {
        let name = "👨‍👩‍👧👨‍👩‍👧👨‍👩‍👧";
        let planned = one_cluster(name, 30.);
        let fitted = fit(&planned, px(0.), px(10.), px(25.), ten_per_character);
        let (len, _) = fitted.part.expect("one emoji fits");
        assert_eq!(&name[..len], "👨‍👩‍👧");
    }

    #[test]
    fn a_name_that_fits_is_drawn_whole() {
        let planned = one_cluster("𝔊𝔗𝔄 𝔙𝔍", 60.);
        assert_eq!(
            fit(&planned, px(0.), px(10.), px(70.), ten_per_character),
            Fit {
                whole: 1,
                part: None
            }
        );
    }

    #[test]
    fn letter_spaced_clusters_are_cut_between_clusters() {
        let planned: Vec<Cluster> = ["G", "T", "A", " ", "V", "I"]
            .iter()
            .enumerate()
            .map(|(at, letter)| Cluster {
                text: SharedString::from(*letter),
                x: px(12. * at as f32),
                advance: px(12.),
            })
            .collect();
        // Each cluster is 10px of glyph and 2px of letter-spacing; the ellipsis follows the glyph.
        assert_eq!(
            fit(&planned, px(2.), px(10.), px(45.), ten_per_character),
            Fit {
                whole: 3,
                part: None
            }
        );
    }

    #[test]
    fn only_the_ellipsis_when_not_one_character_fits() {
        let planned = one_cluster("𝔊𝔗𝔄", 30.);
        assert_eq!(
            fit(&planned, px(0.), px(10.), px(15.), ten_per_character),
            Fit {
                whole: 0,
                part: None
            }
        );
    }

    /// The interface font's fallback chain (the locale's `--font-primary` families, then the system fallback) finds
    /// a face with glyphs for Mathematical Alphanumeric Symbols, fullwidth forms and small capitals, also when Arial
    /// is the only listed family installed. Shaped with the system's DirectWrite.
    #[cfg(target_os = "windows")]
    #[test]
    fn interface_fallbacks_cover_decorative_alphabets() {
        let platform = gpui_platform::current_platform(false);
        let text_system = Arc::new(gpui::TextSystem::new(platform.text_system()));
        let layouts = WindowTextSystem::new(text_system.clone());
        for fallbacks in [
            crate::intl::font_fallbacks(),
            gpui::FontFallbacks::from_fonts(vec!["Arial".to_owned()]),
        ] {
            let font = Font {
                family: "Arial".into(),
                features: super::super::kerning(),
                fallbacks: Some(fallbacks),
                weight: FontWeight(500.),
                style: FontStyle::Normal,
                letter_spacing: px(0.),
            };
            let primary = text_system.resolve_font(&font);
            for name in ["𝔊𝔗𝔄", "𝐆𝐓𝐀𝟔", "𝓖𝓣𝓐", "𝙂𝙏𝘼", "ＧＴＡ６", "ɢᴛᴀ"]
            {
                let line = shape_in(&layouts, name, &font, px(16.), Hsla::black());
                let glyphs: Vec<_> = line.runs.iter().flat_map(|run| run.glyphs.iter()).collect();
                assert_eq!(glyphs.len(), name.chars().count(), "{name}");
                assert!(
                    glyphs.iter().all(|glyph| glyph.id.0 != 0),
                    "{name}: a character has no glyph"
                );
                assert!(line.width > px(name.chars().count() as f32 * 4.), "{name}");
            }
            let math = shape_in(&layouts, "𝔊", &font, px(16.), Hsla::black());
            assert!(
                math.runs.iter().all(|run| run.font_id != primary),
                "Arial has no Fraktur letters: a fallback face draws them"
            );
        }
    }
}
