//! BetterDiscord / Vencord `.theme.css`, Online Theme Links, QuickCSS, Theme Store,
//! custom fonts (`@font-face` / Google Fonts), and wallpaper/gradient backdrop runtime.
//!
//! When no local theme, online theme URL, or QuickCSS is active, `color_override()` short-circuits
//! on a single relaxed `AtomicBool` load (zero per-frame overhead, zero extra RAM).

use dc_themes::settings::ThemeCustomisation;
use dc_themes::{
    FontFaceSpec, GradientSpec, PanelLabel, PanelLabelSlot, ResolvedTheme, ThemeBackground,
    ThemeDiagnostics, ThemeLayout, ThemeMeta, ThemeRadii, ThemeSurfaces, compile_themes,
    extract_imports, parse_meta,
};
use dc_tokens::Theme;
use gpui::{RenderImage, Rgba, rgba};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

const STORAGE_KEY: &str = "custom_themes";
const MAX_IMPORT_DEPTH: usize = 4;
/// Bounds the requests one theme can start; the bytes are bounded by [`MAX_IMPORTED_CSS_BYTES`].
const MAX_IMPORTS_TOTAL: usize = 256;
/// One stylesheet: EmojiReplace's emoji sheet, imported by several themes, is 2.7 MB.
const MAX_CSS_BYTES: usize = 8 * 1024 * 1024;
/// The active themes' stylesheets and their imports together. A sheet not fetched yet counts as [`MAX_CSS_BYTES`].
const MAX_IMPORTED_CSS_BYTES: usize = 32 * 1024 * 1024;
/// The most stylesheet fetches one compile starts; the rest wait for a compile after those land.
const MAX_QUEUED_CSS_FETCHES: usize = 16;
const MAX_FONT_BYTES: usize = 8 * 1024 * 1024;
const MAX_BG_BYTES: usize = 12 * 1024 * 1024;
const FONT_FAMILY_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

pub const BETTERDISCORD_STORE_URL: &str = "https://api.betterdiscord.app/v3/store/themes";

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HAS_BACKDROP: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(1);
/// [`ThemeRuntime::fetched_since_compile`], for a reader without the lock.
static FETCHED_SINCE_COMPILE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundMaterial {
    Acrylic,
    Mica,
    #[default]
    #[serde(other)]
    Opaque,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemesConfig {
    #[serde(default)]
    pub background_material: BackgroundMaterial,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub enabled_files: Vec<String>,
    #[serde(default)]
    pub online_urls: Vec<String>,
    #[serde(default)]
    pub quick_css_enabled: bool,
    #[serde(default)]
    pub quick_css: String,
    /// The values the user gave local themes' settings and variables, by file name and then by property.
    #[serde(default)]
    pub theme_values: BTreeMap<String, BTreeMap<String, String>>,
}

fn default_true() -> bool {
    true
}

impl ThemesConfig {
    pub fn has_any_active(&self) -> bool {
        self.enabled
            && (!self.enabled_files.is_empty()
                || !self.online_urls.is_empty()
                || (self.quick_css_enabled && !self.quick_css.trim().is_empty()))
    }
}

/// One `.theme.css` or `.css` file discovered inside `%LOCALAPPDATA%\gravecord\themes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTheme {
    pub filename: String,
    pub path: PathBuf,
    pub meta: ThemeMeta,
    pub enabled: bool,
    /// Whether the file has settings or documented variables, which give its card a settings button.
    pub customisable: bool,
    modified_ns: u128,
    file_size: u64,
}

/// Kind of external resource the UI should fetch asynchronously via `Request::PluginFetchBytes`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FetchKind {
    Css,
    Font,
    Background,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PendingFetch {
    pub kind: FetchKind,
    pub url: String,
}

impl PendingFetch {
    pub fn request_key(&self) -> String {
        let prefix = match self.kind {
            FetchKind::Css => "theme:css:",
            FetchKind::Font => "theme:font:",
            FetchKind::Background => "theme:bg:",
        };
        format!("{prefix}{}", self.url)
    }
}

/// One installable theme in Settings -> Themes -> Store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreEntry {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub download_url: String,
    pub thumbnail: Option<String>,
    pub tags: Vec<String>,
    pub curated: bool,
    pub downloads: u64,
}

/// Reuse the square until the stylesheet, base theme or image cache changes.
#[derive(Clone)]
pub(crate) enum HomeBackground {
    Solid(u32),
    Image(Arc<RenderImage>),
}

#[derive(Default)]
struct PanelFills {
    home: Option<HomeBackground>,
    messages: HashMap<&'static str, MessageGradient>,
}

impl PanelFills {
    fn compile(resolved: &ResolvedTheme) -> Self {
        if resolved.layout.is_none() {
            return Self::default();
        }
        let var = |name: &str| resolved.vars.get(name).map_or("", |v| v.trim());
        let gradient = |name: &str| {
            let value = var(name);
            dc_themes::color::strip_func(value, "linear-gradient")?;
            dc_themes::parse_linear_gradient(value)
        };
        let home = match resolved.home_fill.as_ref() {
            Some(dc_themes::parser::HomeFill::Solid(color)) => Some(HomeBackground::Solid(*color)),
            Some(dc_themes::parser::HomeFill::Gradient(spec)) => {
                build_gradient_render_image::<80>(spec).map(HomeBackground::Image)
            }
            Some(dc_themes::parser::HomeFill::Image { url, contain }) if home_image_url(url) => {
                cached_bg_path(url)
                    .filter(|path| {
                        path.metadata()
                            .is_ok_and(|m| m.len() <= MAX_BG_BYTES as u64)
                    })
                    .and_then(|path| std::fs::read(path).ok())
                    .and_then(|bytes| home_image(&bytes, *contain))
                    .map(HomeBackground::Image)
            }
            _ => None,
        };
        let messages = [
            "--message-highlight-background-default",
            "--message-highlight-background-hover",
            "--message-mentioned-background-default",
            "--message-mentioned-background-hover",
        ]
        .into_iter()
        .filter_map(|name| {
            // The native background shader takes two stops and divides by their distance.
            let spec = gradient(name)?;
            let stops: [(u32, f32); 2] = spec.stops.try_into().ok()?;
            (stops[1].1 > stops[0].1).then_some((
                name,
                MessageGradient {
                    angle_deg: spec.angle_deg,
                    stops,
                },
            ))
        })
        .collect();
        Self { home, messages }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MessageGradient {
    angle_deg: f32,
    stops: [(u32, f32); 2],
}

impl MessageGradient {
    pub(crate) fn background(self, tint: fn(Rgba) -> Rgba) -> gpui::Background {
        let (a, from) = self.stops[0];
        let (b, to) = self.stops[1];
        // The shader interpolates straight RGB. A fade to CSS transparent
        // should retain the opaque stop's hue all the way to zero alpha.
        let stop = |color: u32, other: u32, pos| {
            let packed = if color & 0xff == 0 {
                other & !0xff
            } else {
                color
            };
            gpui::linear_color_stop(tint(rgba(packed)), pos)
        };
        gpui::linear_gradient(
            self.angle_deg.rem_euclid(360.),
            stop(a, b, from),
            stop(b, a, to),
        )
    }
}

struct CompiledCache {
    generation: u64,
    base_theme: Theme,
    resolved: Arc<ResolvedTheme>,
    fills: PanelFills,
    server_list: Option<dc_themes::layout::HorizontalServerList>,
    pending_fetches: Vec<PendingFetch>,
    /// The import walk held stylesheets back for lack of budget, so a sheet that fails makes room for them.
    imports_held_back: bool,
    fonts: FontFiles,
}

/// The compiled theme's `@font-face` files for the font pass that runs every frame: each one's cache file, worked out
/// once per compile so no frame hashes a link, and once every file is registered or has failed, the families left
/// with a usable face, after which the pass has nothing to do until the next compile.
struct FontFiles {
    /// By the index of the face in `ResolvedTheme::font_faces`; `None` for a source the engine doesn't load.
    paths: Vec<Option<PathBuf>>,
    settled: Option<HashSet<String>>,
}

/// The wallpaper or gradient drawn for one compile and what it was drawn from. A frame of the same compile takes it
/// as it is; a new compile that draws the same picture with the same blur takes it over without drawing it again.
struct BackdropCache {
    generation: u64,
    base_theme: Theme,
    source: BackdropSource,
    /// The picture on show: the wallpaper's own, or while it plays the last frame of `animation`, which is transient.
    image: Option<Arc<RenderImage>>,
    animation: Option<Arc<AnimatedPicture>>,
}

#[derive(PartialEq)]
enum BackdropSource {
    Picture { url: String, blur_key: i32 },
    Gradient(GradientSpec),
}

impl BackdropSource {
    fn of(bg: &ThemeBackground) -> Option<Self> {
        Some(match &bg.image_url {
            Some(url) => Self::Picture { url: url.clone(), blur_key: blur_key(bg) },
            None => Self::Gradient(bg.gradient.clone()?),
        })
    }

    fn draws(&self, bg: &ThemeBackground) -> bool {
        match (self, &bg.image_url) {
            (Self::Picture { url, blur_key: blur }, Some(image_url)) => url == image_url && *blur == blur_key(bg),
            (Self::Gradient(gradient), None) => bg.gradient.as_ref() == Some(gradient),
            _ => false,
        }
    }
}

fn blur_key(bg: &ThemeBackground) -> i32 {
    (bg.blur_px * 10.0).round() as i32
}

/// The theme wallpaper for one frame.
pub struct Backdrop {
    pub image: Arc<RenderImage>,
    pub opacity: f32,
    pub shading: Option<u32>,
    /// What plays in place of `image`, when its file has more than one frame.
    pub animation: Option<Arc<AnimatedPicture>>,
}

struct ThemeRuntime {
    config: ThemesConfig,
    loaded_from_storage: bool,
    local_themes: Vec<LocalTheme>,
    local_fingerprint: u64,
    compiled: Option<CompiledCache>,
    in_flight: HashSet<String>,
    failed_urls: HashMap<String, String>,
    font_wait_started: HashMap<String, Instant>,
    registered_font_paths: HashSet<PathBuf>,
    backdrop_cache: Option<BackdropCache>,
    /// A fetched stylesheet, font or picture landed since the last compile. The next compile starts a new
    /// generation, so files that land together cost one compile.
    fetched_since_compile: bool,
    store_catalog: Option<Arc<[StoreEntry]>>,
    store_loading: bool,
    store_error: Option<String>,
    /// The settings and variables last read for a settings panel, by file name, time and size.
    customisation: Option<(String, u128, u64, Arc<ThemeCustomisation>)>,
}

impl Default for ThemeRuntime {
    fn default() -> Self {
        Self {
            config: ThemesConfig {
                enabled: true,
                ..Default::default()
            },
            loaded_from_storage: false,
            local_themes: Vec::new(),
            local_fingerprint: 0,
            compiled: None,
            in_flight: HashSet::new(),
            failed_urls: HashMap::new(),
            font_wait_started: HashMap::new(),
            registered_font_paths: HashSet::new(),
            backdrop_cache: None,
            fetched_since_compile: false,
            store_catalog: None,
            store_loading: false,
            store_error: None,
            customisation: None,
        }
    }
}

impl ThemeRuntime {
    fn set_fetched(&mut self, fetched: bool) {
        self.fetched_since_compile = fetched;
        FETCHED_SINCE_COMPILE.store(fetched, Ordering::Relaxed);
    }
}

fn runtime() -> &'static Mutex<ThemeRuntime> {
    static RT: OnceLock<Mutex<ThemeRuntime>> = OnceLock::new();
    RT.get_or_init(|| Mutex::new(ThemeRuntime::default()))
}

fn lock_rt() -> std::sync::MutexGuard<'static, ThemeRuntime> {
    runtime()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Directory storing user `.theme.css` files: `%LOCALAPPDATA%\gravecord\themes`.
pub fn themes_dir() -> Option<PathBuf> {
    let dir = crate::storage::data_dir()?.join("themes");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn cache_subdir(sub: &str) -> Option<PathBuf> {
    let dir = themes_dir()?.join(".cache").join(sub);
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

#[cfg(test)]
thread_local! {
    /// How many links [`url_hash`] has hashed on this thread.
    static URL_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn url_hash(url: &str) -> String {
    #[cfg(test)]
    URL_HASHES.with(|count| count.set(count.get() + 1));
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn cached_css_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("css")?.join(format!("{}.css", url_hash(url))))
}

fn cached_font_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("fonts")?.join(format!("{}.ttf", url_hash(url))))
}

fn cached_bg_path(url: &str) -> Option<PathBuf> {
    Some(cache_subdir("bg")?.join(format!("{}.img", url_hash(url))))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Ensures persisted config + local themes directory are loaded once at startup.
pub fn init() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
}

fn ensure_loaded_locked(rt: &mut ThemeRuntime) {
    if rt.loaded_from_storage {
        return;
    }
    rt.loaded_from_storage = true;
    if let Some(val) = crate::storage::get(STORAGE_KEY)
        && let Ok(cfg) = serde_json::from_value::<ThemesConfig>(val)
    {
        rt.config = cfg;
    }
    rescan_local_locked(rt);
    sync_flags_locked(rt);
}

fn persist_locked(rt: &ThemeRuntime) {
    if let Ok(val) = serde_json::to_value(&rt.config) {
        crate::storage::set(STORAGE_KEY, val);
    }
}

fn bump_generation_locked(rt: &mut ThemeRuntime) {
    rt.compiled = None;
    rt.backdrop_cache = None;
    rt.set_fetched(false);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    sync_flags_locked(rt);
}

fn sync_flags_locked(rt: &ThemeRuntime) {
    let active = rt.config.has_any_active();
    ACTIVE.store(active, Ordering::Relaxed);
    if !active {
        HAS_BACKDROP.store(false, Ordering::Relaxed);
        crate::ui::emoji_sets::set_theme(&Arc::default());
    }
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Changes with every colour [`color_override`] gives: the generation, and whether a theme is active here. `None` while
/// the next lookup starts a new generation.
pub(crate) fn look() -> Option<(u64, bool)> {
    let active = is_active();
    (!active || !FETCHED_SINCE_COMPILE.load(Ordering::Relaxed)).then(|| (generation(), active))
}

pub fn is_active() -> bool {
    #[cfg(test)]
    if TEST_THEME_OWNER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some_and(|owner| owner != std::thread::current().id())
    {
        return false;
    }
    ACTIVE.load(Ordering::Relaxed)
}

/// The thread of the test whose stylesheet is installed ([`TestQuickCssGuard`]): window tests on other threads keep the
/// stock look, which the stylesheet would otherwise move under them.
#[cfg(test)]
static TEST_THEME_OWNER: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);

#[cfg(test)]
fn set_test_theme_owner(owner: Option<std::thread::ThreadId>) {
    *TEST_THEME_OWNER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = owner;
}

pub fn has_backdrop() -> bool {
    is_active() && HAS_BACKDROP.load(Ordering::Relaxed)
}

pub fn config_snapshot() -> ThemesConfig {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.clone()
}

/// What is in use of the themes, for the memory report.
#[derive(Default)]
pub(crate) struct InUse {
    pub themes: usize,
    /// Bytes of Quick CSS.
    pub quick_css: usize,
    /// Bytes of the decoded wallpaper, when there is one.
    pub wallpaper: Option<usize>,
}

pub(crate) fn in_use() -> InUse {
    let rt = lock_rt();
    let config = &rt.config;
    if !config.enabled {
        return InUse::default();
    }
    InUse {
        themes: config.enabled_files.len() + config.online_urls.len(),
        quick_css: if config.quick_css_enabled { config.quick_css.len() } else { 0 },
        wallpaper: rt
            .backdrop_cache
            .as_ref()
            .map(|cache| cache.image.as_ref().map_or(0, |image| crate::mem_size::render_bytes(image))),
    }
}

pub fn local_themes_snapshot() -> Vec<LocalTheme> {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.local_themes.clone()
}

#[cfg(target_os = "windows")]
pub(crate) fn background_material() -> BackgroundMaterial {
    if !is_active() {
        return BackgroundMaterial::Opaque;
    }
    lock_rt().config.background_material
}

#[cfg(target_os = "windows")]
pub(crate) fn set_background_material(material: BackgroundMaterial) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.background_material != material {
        rt.config.background_material = material;
        persist_locked(&rt);
    }
}

pub fn set_master_enabled(enabled: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.enabled != enabled {
        rt.config.enabled = enabled;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

/// Turning a theme on also ends the pause of the switch over all custom themes: with it off the theme's own switch
/// would show it on and nothing would change.
pub fn toggle_local_theme(filename: &str, enable: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if enable {
        rt.config.enabled = true;
        if !rt.config.enabled_files.iter().any(|f| f == filename) {
            rt.config.enabled_files.push(filename.to_owned());
        }
    } else {
        rt.config.enabled_files.retain(|f| f != filename);
    }
    {
        let ThemeRuntime {
            config,
            local_themes,
            ..
        } = &mut *rt;
        for item in local_themes.iter_mut() {
            item.enabled = config.enabled_files.iter().any(|f| f == &item.filename);
        }
    }
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
}

/// Reject a bad line before replacing any of the user's working links.
pub fn parse_online_links(raw: &str) -> Result<Vec<String>, usize> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in raw.lines().enumerate() {
        let link = line.trim();
        if link.is_empty() {
            continue;
        }
        if !is_safe_https_url(link)
            || !url::Url::parse(link).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
            })
        {
            return Err(index + 1);
        }
        if seen.insert(link) {
            urls.push(link.to_owned());
        }
    }
    Ok(urls)
}

pub fn set_online_urls(urls: Vec<String>) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.online_urls != urls {
        rt.config.online_urls = urls;
        rt.failed_urls.clear();
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_quick_css_enabled(enabled: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.quick_css_enabled != enabled {
        rt.config.quick_css_enabled = enabled;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn set_quick_css(css: String) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.quick_css != css {
        rt.config.quick_css = css;
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

/// Clears cached remote stylesheets & triggers fresh re-downloads on the next tick.
pub fn refresh_remote_cache() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if let Some(dir) = cache_subdir("css")
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    rt.failed_urls.clear();
    rt.in_flight.clear();
    rt.font_wait_started.clear();
    bump_generation_locked(&mut rt);
}

pub fn theme_filename(slug: &str) -> String {
    let clean: String = slug
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let stem = clean.trim_matches('-');
    let stem = if stem.is_empty() { "theme" } else { stem };
    format!("{stem}.theme.css")
}

/// File pickers can return any file. Leave the original in its folder
/// and copy only a UTF-8 stylesheet that can be loaded by the engine.
pub fn read_import(path: &Path) -> anyhow::Result<(String, String)> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let name = filename.to_ascii_lowercase();
    let Some(slug) = name
        .strip_suffix(".theme.css")
        .or_else(|| name.strip_suffix(".css"))
    else {
        anyhow::bail!("Choose a .theme.css or .css file.");
    };
    let meta = std::fs::metadata(path)?;
    anyhow::ensure!(
        meta.is_file() && meta.len() <= 8 * 1024 * 1024,
        dc_intl::tr("Choose a CSS file up to 8 MB.")
    );
    let css = std::fs::read_to_string(path)?;
    Ok((slug.to_owned(), css))
}

fn validate_css(css: &str) -> anyhow::Result<()> {
    let source = css.trim_start_matches('\u{feff}').trim();
    anyhow::ensure!(
        !source.starts_with('<')
            && !source.contains('\0')
            && (source.contains("@import") || (source.contains('{') && source.contains('}'))),
        dc_intl::tr("No CSS rules or imports found.")
    );
    Ok(())
}

pub fn install_local_theme(slug: &str, css: &str, replace: bool) -> anyhow::Result<String> {
    validate_css(css)?;
    let dir = themes_dir().ok_or_else(|| anyhow::anyhow!("Themes folder unavailable."))?;
    let filename = theme_filename(slug);
    let path = dir.join(&filename);
    anyhow::ensure!(
        replace || !path.try_exists()?,
        dc_intl::tr("This file already exists. Manage it in Installed.")
    );
    if replace {
        write_atomic(&path, css.as_bytes())?;
    } else {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path)?;
        if let Err(err) = file.write_all(css.as_bytes()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(err.into());
        }
    }

    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if !rt.config.enabled_files.iter().any(|f| f == &filename) {
        rt.config.enabled_files.push(filename.clone());
    }
    rescan_local_locked(&mut rt);
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    Ok(filename)
}

/// The stylesheet that applies the values stored for a theme to it, or `None` when there are none.
fn theme_value_sheet(css: &str, values: Option<&BTreeMap<String, String>>) -> Option<String> {
    let values = values.filter(|values| !values.is_empty())?;
    let customisation = dc_themes::settings::read_customisation(css);
    dc_themes::settings::override_css(
        &customisation,
        values.iter().map(|(property, value)| (property.as_str(), value.as_str())),
    )
}

/// A local theme's settings and variables, read from its file, and the values stored for them.
pub fn theme_customisation(filename: &str) -> Option<(Arc<ThemeCustomisation>, BTreeMap<String, String>)> {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    let item = rt.local_themes.iter().find(|item| item.filename == filename)?;
    let (modified_ns, file_size, path) = (item.modified_ns, item.file_size, item.path.clone());
    let cached = rt
        .customisation
        .as_ref()
        .filter(|(name, at, size, _)| name == filename && *at == modified_ns && *size == file_size)
        .map(|(_, _, _, customisation)| customisation.clone());
    let customisation = match cached {
        Some(customisation) => customisation,
        None => {
            let css = std::fs::read_to_string(&path).ok()?;
            let customisation = Arc::new(dc_themes::settings::read_customisation(&css));
            rt.customisation = Some((filename.to_owned(), modified_ns, file_size, customisation.clone()));
            customisation
        }
    };
    let saved = rt.config.theme_values.get(filename).cloned().unwrap_or_default();
    Some((customisation, saved))
}

/// Stores `value` for a local theme's setting or variable, or with `None` puts the theme's own value back. A value
/// that could break out of its declaration is not stored, and `false` says so.
pub fn set_theme_value(filename: &str, property: &str, value: Option<&str>) -> bool {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    match value.map(str::trim) {
        Some(value) => {
            if !dc_themes::settings::is_safe_value(value) {
                return false;
            }
            let values = rt.config.theme_values.entry(filename.to_owned()).or_default();
            if values.get(property).is_some_and(|stored| stored == value) {
                return true;
            }
            values.insert(property.to_owned(), value.to_owned());
        }
        None => {
            let Some(values) = rt.config.theme_values.get_mut(filename) else {
                return true;
            };
            if values.remove(property).is_none() {
                return true;
            }
            if values.is_empty() {
                rt.config.theme_values.remove(filename);
            }
        }
    }
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    true
}

/// Puts every setting and variable of a local theme back to the theme's own value.
pub fn reset_theme_values(filename: &str) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if rt.config.theme_values.remove(filename).is_some() {
        persist_locked(&rt);
        bump_generation_locked(&mut rt);
    }
}

pub fn delete_local_theme(filename: &str) -> anyhow::Result<()> {
    let dir = themes_dir().ok_or_else(|| anyhow::anyhow!("LOCALAPPDATA is not set"))?;
    let safe_name = Path::new(filename)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow::anyhow!("invalid theme filename"))?;
    let path = dir.join(safe_name);
    if path.is_file() {
        std::fs::remove_file(&path)?;
    }
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.enabled_files.retain(|f| f != safe_name);
    rt.config.theme_values.remove(safe_name);
    rescan_local_locked(&mut rt);
    persist_locked(&rt);
    bump_generation_locked(&mut rt);
    Ok(())
}

/// Scans `themes/` for `.theme.css` / `.css` files. Returns `true` if any file was added, removed, or modified.
pub fn check_hot_reload() -> bool {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    let prev = rt.local_fingerprint;
    rescan_local_locked(&mut rt);
    if rt.local_fingerprint != prev {
        bump_generation_locked(&mut rt);
        true
    } else {
        false
    }
}

/// A manual reload also picks up a file with preserved size and timestamp.
pub fn reload_all_local() {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.local_themes.clear();
    rescan_local_locked(&mut rt);
    bump_generation_locked(&mut rt);
}

fn rescan_local_locked(rt: &mut ThemeRuntime) {
    let Some(dir) = themes_dir() else {
        return;
    };
    let mut list = Vec::new();
    let mut fp: u64 = 0xcbf2_9ce4_8422_2325;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".css") || lower.ends_with(".part") {
                continue;
            }
            let metadata = entry.metadata().ok();
            let modified_ns = metadata
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            let file_size = metadata.map_or(0, |m| m.len());
            // Polling the open settings page should not reread every
            // stylesheet on every pass. Subsecond edits still count.
            let enabled = rt.config.enabled_files.iter().any(|f| f == name);
            if modified_ns != 0
                && let Some(item) = rt.local_themes.iter().find(|item| {
                    item.filename == name
                        && item.modified_ns == modified_ns
                        && item.file_size == file_size
                })
            {
                list.push(LocalTheme {
                    enabled,
                    ..item.clone()
                });
                continue;
            }
            let fallback = name
                .strip_suffix(".theme.css")
                .or_else(|| name.strip_suffix(".css"))
                .unwrap_or(name);
            let css = std::fs::read_to_string(&path).ok();
            let meta = css.as_deref().map_or_else(
                || ThemeMeta {
                    name: fallback.to_owned(),
                    ..Default::default()
                },
                |css| parse_meta(css, fallback),
            );
            let customisable = css
                .as_deref()
                .is_some_and(|css| !dc_themes::settings::read_customisation(css).is_empty());
            list.push(LocalTheme {
                filename: name.to_owned(),
                path,
                meta,
                enabled,
                customisable,
                modified_ns,
                file_size,
            });
        }
    }
    list.sort_by_key(|a| a.meta.name.to_lowercase());
    for item in &list {
        for b in item.filename.as_bytes() {
            fp ^= u64::from(*b);
            fp = fp.wrapping_mul(0x0100_0000_01b3);
        }
        fp ^= item.modified_ns as u64 ^ item.file_size.rotate_left(17);
        fp = fp.wrapping_mul(0x0100_0000_01b3);
    }
    rt.local_themes = list;
    rt.local_fingerprint = fp;
}

pub fn is_safe_https_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.starts_with("https://") && trimmed.len() <= 2048 && !trimmed.contains(char::is_whitespace)
}

/// Whether `url` is a `data:` URL: the stylesheet carries the bytes, nothing is requested.
fn is_data_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

/// A font or picture source the engine loads: HTTPS, or a `data:` URL the parser kept (a base64 font or raster image).
fn is_theme_asset_url(url: &str) -> bool {
    is_safe_https_url(url) || is_data_url(url)
}

/// The bytes of a base64 `data:` URL. Whitespace in the payload and missing padding are accepted, as a browser does.
fn data_url_bytes(url: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let (meta, payload) = url.get(5..)?.split_once(',')?;
    if !meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"))
    {
        return None;
    }
    let payload: String = payload
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
    )
    .decode(payload)
    .ok()
}

/// Writes the font or picture a `data:` URL carries into `path`, its file in the cache fetched ones land in, so both
/// load the same way.
fn store_data_url(rt: &mut ThemeRuntime, url: &str, path: &Path, kind: &FetchKind) {
    let limit = match kind {
        FetchKind::Font => MAX_FONT_BYTES,
        FetchKind::Background => MAX_BG_BYTES,
        FetchKind::Css => return,
    };
    if path.is_file() || rt.failed_urls.contains_key(url) {
        return;
    }
    let stored = data_url_bytes(url)
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= limit)
        .and_then(|bytes| match kind {
            FetchKind::Font => decode_font_bytes(&bytes),
            _ => Some(bytes),
        })
        .is_some_and(|bytes| write_atomic(path, &bytes).is_ok());
    if !stored {
        rt.failed_urls.insert(
            url.to_owned(),
            dc_intl::tr("Embedded asset invalid or too large").to_owned(),
        );
    }
}

fn resolve_import_url(raw: &str, parent_url: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if is_safe_https_url(trimmed) {
        return Some(trimmed.to_owned());
    }
    if let Some(base) = parent_url
        && let Ok(base_url) = url::Url::parse(base)
        && let Ok(joined) = base_url.join(trimmed)
        && joined.scheme() == "https"
    {
        return Some(joined.into());
    }
    None
}

/// The stylesheets an import walk has reached, the bytes it has taken in, its own sheets included, the fetches it
/// has queued, and whether it held one back for lack of budget.
#[derive(Default)]
struct ImportWalk {
    visited: HashSet<String>,
    bytes: usize,
    queued: usize,
    held_back: bool,
}

impl ImportWalk {
    /// Takes a stylesheet fetch out of the budget: a sheet of [`MAX_CSS_BYTES`], since its size isn't known yet, and
    /// one of the [`MAX_QUEUED_CSS_FETCHES`]. `false` when either has run out; the sheet waits for a later compile,
    /// when the ones fetched now count at their own size and the ones that failed count nothing.
    fn reserve_fetch(&mut self) -> bool {
        if self.queued >= MAX_QUEUED_CSS_FETCHES
            || self.bytes.saturating_add(MAX_CSS_BYTES) > MAX_IMPORTED_CSS_BYTES
        {
            self.held_back = true;
            return false;
        }
        self.queued += 1;
        self.bytes += MAX_CSS_BYTES;
        true
    }
}

fn collect_with_imports(
    css: String,
    source_url: Option<&str>,
    depth: usize,
    walk: &mut ImportWalk,
    out_sources: &mut Vec<String>,
    pending: &mut Vec<PendingFetch>,
    failed: &HashMap<String, String>,
) {
    walk.bytes = walk.bytes.saturating_add(css.len());
    if depth < MAX_IMPORT_DEPTH && walk.visited.len() < MAX_IMPORTS_TOTAL {
        for raw_imp in extract_imports(&css) {
            if walk.visited.len() >= MAX_IMPORTS_TOTAL {
                break;
            }
            let Some(abs_url) = resolve_import_url(&raw_imp, source_url) else {
                continue;
            };
            if !walk.visited.insert(abs_url.clone()) {
                continue;
            }
            let Some(path) = cached_css_path(&abs_url) else {
                continue;
            };
            if !path.is_file() {
                if !failed.contains_key(&abs_url) && walk.reserve_fetch() {
                    pending.push(PendingFetch {
                        kind: FetchKind::Css,
                        url: abs_url,
                    });
                }
                continue;
            }
            // A cached sheet past the budget is left out, and not fetched again.
            let fits = path.metadata().is_ok_and(|m| {
                usize::try_from(m.len())
                    .is_ok_and(|len| walk.bytes.saturating_add(len) <= MAX_IMPORTED_CSS_BYTES)
            });
            if fits && let Ok(imported_css) = std::fs::read_to_string(&path) {
                collect_with_imports(
                    imported_css,
                    Some(&abs_url),
                    depth + 1,
                    walk,
                    out_sources,
                    pending,
                    failed,
                );
            }
        }
    }
    out_sources.push(css);
}

fn ensure_compiled_locked(rt: &mut ThemeRuntime, base_theme: Theme) -> Arc<ResolvedTheme> {
    ensure_loaded_locked(rt);
    if rt.fetched_since_compile {
        bump_generation_locked(rt);
    }
    let current_gen = GENERATION.load(Ordering::Relaxed);
    if let Some(cache) = &rt.compiled
        && cache.generation == current_gen
        && cache.base_theme == base_theme
    {
        return cache.resolved.clone();
    }

    let mut sources: Vec<String> = Vec::new();
    // Where in `sources` each theme ends.
    let mut theme_ends: Vec<usize> = Vec::new();
    let mut walk = ImportWalk::default();
    let mut pending: Vec<PendingFetch> = Vec::new();
    let mut value_sheets: Vec<String> = Vec::new();

    if rt.config.enabled {
        // 1. Enabled local `.theme.css` files in user order
        if let Some(dir) = themes_dir() {
            for filename in &rt.config.enabled_files {
                let path = dir.join(filename);
                if let Ok(css) = std::fs::read_to_string(&path) {
                    value_sheets.extend(theme_value_sheet(&css, rt.config.theme_values.get(filename)));
                    collect_with_imports(
                        css,
                        None,
                        0,
                        &mut walk,
                        &mut sources,
                        &mut pending,
                        &rt.failed_urls,
                    );
                    theme_ends.push(sources.len());
                }
            }
        }

        // 2. Online Theme Links (Vencord-style remote URLs)
        for url in &rt.config.online_urls {
            if !is_safe_https_url(url) || !walk.visited.insert(url.clone()) {
                continue;
            }
            if let Some(path) = cached_css_path(url)
                && let Ok(css) = std::fs::read_to_string(&path)
            {
                collect_with_imports(
                    css,
                    Some(url),
                    0,
                    &mut walk,
                    &mut sources,
                    &mut pending,
                    &rt.failed_urls,
                );
                theme_ends.push(sources.len());
            } else if !rt.failed_urls.contains_key(url) && walk.reserve_fetch() {
                pending.push(PendingFetch {
                    kind: FetchKind::Css,
                    url: url.clone(),
                });
            }
        }

        // 3. The values stored for the enabled themes' settings and variables: after every theme, as BetterDiscord
        // puts `bd-theme-settings` after `bd-themes`, and before QuickCSS, as its `customcss` comes last.
        sources.append(&mut value_sheets);
        theme_ends.push(sources.len());

        // 4. QuickCSS (always last so it overrides any enabled theme!)
        if rt.config.quick_css_enabled && !rt.config.quick_css.trim().is_empty() {
            collect_with_imports(
                rt.config.quick_css.clone(),
                None,
                0,
                &mut walk,
                &mut sources,
                &mut pending,
                &rt.failed_urls,
            );
        }
    }

    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    theme_ends.push(refs.len());
    let mut start = 0;
    let themes: Vec<&[&str]> = theme_ends.iter().map(|&end| &refs[std::mem::replace(&mut start, end)..end]).collect();
    let resolved = Arc::new(compile_themes(&themes, base_theme));
    crate::ui::emoji_sets::set_theme(&resolved.emoji);

    // Queue missing `@font-face` files (Phase 4) and wallpaper images (Phase 5)
    let mut font_paths = Vec::with_capacity(resolved.font_faces.len());
    for face in &resolved.font_faces {
        let path = if is_theme_asset_url(&face.url) {
            cached_font_path(&face.url)
        } else {
            None
        };
        if let Some(path) = &path {
            if is_data_url(&face.url) {
                store_data_url(rt, &face.url, path, &FetchKind::Font);
            } else if !rt.failed_urls.contains_key(&face.url) && !path.is_file() {
                pending.push(PendingFetch {
                    kind: FetchKind::Font,
                    url: face.url.clone(),
                });
            }
        }
        font_paths.push(path);
    }
    let tile_url = match &resolved.home_fill {
        Some(dc_themes::parser::HomeFill::Image { url, .. }) if home_image_url(url) => Some(url),
        _ => None,
    };
    for img_url in resolved.background.image_url.iter().chain(tile_url) {
        if is_data_url(img_url) {
            if let Some(path) = cached_bg_path(img_url) {
                store_data_url(rt, img_url, &path, &FetchKind::Background);
            }
        } else if is_safe_https_url(img_url)
            && !rt.failed_urls.contains_key(img_url)
            && cached_bg_path(img_url).is_some_and(|p| !p.is_file())
        {
            pending.push(PendingFetch {
                kind: FetchKind::Background,
                url: img_url.clone(),
            });
        }
    }

    HAS_BACKDROP.store(resolved.background.is_active(), Ordering::Relaxed);

    rt.compiled = Some(CompiledCache {
        generation: current_gen,
        base_theme,
        resolved: resolved.clone(),
        fills: PanelFills::compile(&resolved),
        server_list: dc_themes::layout::HorizontalServerList::resolve_with_rotated(
            &resolved.vars,
            resolved
                .diagnostics
                .import_urls
                .iter()
                .chain(rt.config.online_urls.iter().filter(|_| rt.config.enabled))
                .map(String::as_str),
            resolved.horizontal_guilds,
        ),
        pending_fetches: pending,
        imports_held_back: walk.held_back,
        fonts: FontFiles {
            paths: font_paths,
            settled: None,
        },
    });
    resolved
}

/// Fast-path color override consulted by `ui::color(name)` on every styled element.
pub fn color_override(name: &str, base_theme: Theme) -> Option<Rgba> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if let Some(&packed) = resolved.tokens.get(name) {
        return Some(rgba(packed));
    }
    // Phase 5: when a theme specifies a wallpaper/gradient backdrop without explicitly making
    // base surfaces translucent, gently open the main window/chat/sidebar surfaces so the wallpaper shows through!
    if resolved.background.is_active() {
        let base_packed = base_theme.get(name)?;
        let alpha_factor = match name {
            "--background-base-lowest" | "--app-frame-background" => Some(0.58_f32),
            "--background-base-lower" | "--channel-background-default" => Some(0.68_f32),
            "--background-base-low" | "--chat-background-default" | "--chat-background" => {
                Some(0.76_f32)
            }
            _ => None,
        }?;
        let mut c = rgba(base_packed);
        c.a = (c.a * alpha_factor).clamp(0.15, 0.92);
        return Some(c);
    }
    None
}

/// The colour the active CSS theme declares for `name` itself: neither a legacy variable mapped onto it nor the
/// opened surface of a wallpaper theme, so it reads as the official stylesheet's `var(name)` would.
pub fn declared_color(name: &str, base_theme: Theme) -> Option<Rgba> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if !resolved.vars.contains_key(name) {
        return None;
    }
    resolved.tokens.get(name).map(|&packed| rgba(packed))
}

/// Active UI font override from CSS themes (`--font-primary`, `--font`, `body { font-family }`).
pub fn active_ui_font(base_theme: Theme) -> Option<String> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.ui_font.clone()
}

/// Active base UI font weight override from CSS themes (`body { font-weight }`).
pub fn active_ui_font_weight(base_theme: Theme) -> Option<u16> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.ui_font_weight
}

/// The letter spacing the active CSS themes give the page (`body { letter-spacing }`).
pub fn active_ui_letter_spacing(base_theme: Theme) -> Option<dc_themes::LetterSpacing> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).ui_letter_spacing
}

/// What the active CSS themes make of the loading screen (module 805955).
pub fn active_loader(base_theme: Theme) -> Option<dc_themes::ThemeLoader> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).loader.clone()
}

/// Active code/monospace font override from CSS themes (`--font-code`, `--code-font`).
pub fn active_code_font(base_theme: Theme) -> Option<String> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.code_font.clone()
}

/// Whether the active theme defines at least one usable `@font-face` rule for `family`
/// (safe `https://` URL that has not failed to fetch or decode).
pub fn has_font_faces_for(base_theme: Theme, family: &str) -> bool {
    if !is_active() {
        return false;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if let Some(usable) = rt.compiled.as_ref().and_then(|c| c.fonts.settled.as_ref()) {
        return usable.contains(&family.to_ascii_lowercase());
    }
    has_usable_font_face(&resolved.font_faces, family, &rt.failed_urls)
}

fn has_usable_font_face(
    faces: &[FontFaceSpec],
    family: &str,
    failed_urls: &HashMap<String, String>,
) -> bool {
    faces.iter().any(|f| {
        f.family.eq_ignore_ascii_case(family)
            && is_theme_asset_url(&f.url)
            && !failed_urls.contains_key(&f.url)
    })
}

/// Active corner radius overrides (`--radius-*`, universal `border-radius`, avatar/rail masks).
pub fn active_radii(base_theme: Theme) -> ThemeRadii {
    if !is_active() {
        return ThemeRadii::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).radii
}

/// Active component-level surface and text colour overrides (settings sidebar/search/nav, DM list items).
pub fn active_surfaces(base_theme: Theme) -> ThemeSurfaces {
    if !is_active() {
        return ThemeSurfaces::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).surfaces
}

/// Fill, corner and border the active theme gives the server list, channel list and account panel.
pub fn active_frame(base_theme: Theme) -> dc_themes::ThemeFrame {
    if !is_active() {
        return dc_themes::ThemeFrame::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).frame
}

/// The surfaces, frame and icon colours of the active theme that hold while a colour theme draws the window.
pub fn active_under_colour_theme(base_theme: Theme) -> dc_themes::UnderColourTheme {
    if !is_active() {
        return dc_themes::UnderColourTheme::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).colour_theme
}

/// The title the active theme writes over the member list's column in the chat header.
pub fn active_members_title(base_theme: Theme) -> Option<String> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).members_title.clone()
}

/// The card the active theme draws a message's text on (`.messageContent_2i8Bfm`, 738015).
pub fn active_message_card(base_theme: Theme) -> Option<dc_themes::MessageCard> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).message_card
}

/// An inset rounded chat panel painted behind messages (`chatContent_*::before`).
pub fn active_chat_card(base_theme: Theme) -> Option<dc_themes::ChatCard> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).chat_card
}

/// Floating user-controls dock (`panels_*` transparent/borderless with pill `.buttons_*`).
pub fn active_user_dock(base_theme: Theme) -> Option<dc_themes::UserDock> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).user_dock
}

/// The icon colours the active CSS theme gives inside the boxes of [`dc_themes::IconBox`].
pub fn active_icon_tints(base_theme: Theme) -> dc_themes::IconTints {
    if !is_active() {
        return dc_themes::IconTints::default();
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).icons
}

/// Active border label for a main-window panel slot (`::before`/`::after { content }`), if any.
pub fn active_panel_label(base_theme: Theme, slot: PanelLabelSlot) -> Option<PanelLabel> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.panel_labels.get(slot).cloned()
}

/// Whether the active theme defines any panel border labels.
pub fn has_panel_labels(base_theme: Theme) -> bool {
    if !is_active() {
        return false;
    }
    let mut rt = lock_rt();
    !ensure_compiled_locked(&mut rt, base_theme)
        .panel_labels
        .is_empty()
}

/// Active wallpaper/gradient backdrop specification for `theme_backdrop`.
pub fn active_background(base_theme: Theme) -> Option<ThemeBackground> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved
        .background
        .is_active()
        .then(|| resolved.background.clone())
}

/// Floating-panel geometry of the active CSS themes (`dc_themes::layout`), when they space the panels apart.
pub fn active_layout(base_theme: Theme) -> Option<ThemeLayout> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).layout
}

/// The opaque colour the active CSS themes give the window's own background boxes.
pub fn active_window_fill(base_theme: Theme) -> Option<Rgba> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme)
        .background
        .fill
        .map(rgba)
}

/// The page header height the active CSS themes set with `--custom-channel-header-height`.
pub fn active_channel_header_height(base_theme: Theme) -> Option<f32> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).channel_header_height
}

/// The member list's width the active CSS themes set with `--custom-member-list-width`.
pub fn active_member_list_width(base_theme: Theme) -> Option<f32> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).member_list_width
}

/// The space the active CSS themes keep round the settings window with `--custom-viewport-padding`.
pub fn active_viewport_padding(base_theme: Theme) -> Option<f32> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).viewport_padding
}

/// The title bar height the active CSS themes set with `--custom-app-top-bar-height`.
pub fn active_top_bar_height(base_theme: Theme) -> Option<f32> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).top_bar_height
}

pub(crate) fn horizontal_server_list(
    base_theme: Theme,
) -> Option<dc_themes::layout::HorizontalServerList> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme);
    rt.compiled.as_ref()?.server_list
}

fn panel_fill<T>(base_theme: Theme, get: impl FnOnce(&PanelFills) -> Option<T>) -> Option<T> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme);
    get(&rt.compiled.as_ref()?.fills)
}

pub(crate) fn home_background(base_theme: Theme) -> Option<HomeBackground> {
    panel_fill(base_theme, |fills| fills.home.clone())
}

pub(crate) fn message_gradient(base_theme: Theme, token: &str) -> Option<MessageGradient> {
    panel_fill(base_theme, |fills| fills.messages.get(token).copied())
}

/// Diagnostics for Settings -> Themes.
pub fn diagnostics(base_theme: Theme) -> ThemeDiagnostics {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if !rt.config.has_any_active() {
        return ThemeDiagnostics::default();
    }
    ensure_compiled_locked(&mut rt, base_theme)
        .diagnostics
        .clone()
}

/// Returns newly-needed remote fetches (deduped against `in_flight`) and marks them in-flight.
pub fn take_pending_fetches(base_theme: Theme) -> Vec<PendingFetch> {
    if !is_active() {
        return Vec::new();
    }
    let mut rt = lock_rt();
    let _ = ensure_compiled_locked(&mut rt, base_theme);
    let pending = rt
        .compiled
        .as_ref()
        .map(|c| c.pending_fetches.clone())
        .unwrap_or_default();
    let mut to_send = Vec::new();
    for item in pending {
        if rt.failed_urls.contains_key(&item.url) {
            continue;
        }
        let key = item.request_key();
        if rt.in_flight.insert(key) {
            to_send.push(item);
        }
    }
    to_send
}

#[derive(Debug, PartialEq, Eq)]
enum FamilyFontReady<F> {
    Wait {
        started: Instant,
        remaining: Duration,
    },
    Ready {
        faces: Vec<F>,
        still_pending: bool,
    },
}

/// A compiled `@font-face` and where it sits in `ResolvedTheme::font_faces`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FaceAt<'a> {
    index: usize,
    face: &'a FontFaceSpec,
}

impl std::borrow::Borrow<FontFaceSpec> for FaceAt<'_> {
    fn borrow(&self) -> &FontFaceSpec {
        self.face
    }
}

/// Decides whether a font family's cached faces can be registered now or should wait briefly so
/// Basic Latin upright faces register ahead of non-Latin and italic subsets.
fn select_ready_family_faces<F: std::borrow::Borrow<FontFaceSpec> + Clone>(
    family_faces: &[F],
    is_failed: impl Fn(&F) -> bool,
    is_cached: impl Fn(&F) -> bool,
    wait_started: Option<Instant>,
    now: Instant,
) -> FamilyFontReady<F> {
    fn spec<F: std::borrow::Borrow<FontFaceSpec>>(face: &F) -> &FontFaceSpec {
        face.borrow()
    }
    let has_pending = family_faces.iter().any(|face| {
        is_theme_asset_url(&spec(face).url) && !is_cached(face) && !is_failed(face)
    });
    if has_pending {
        let started = wait_started.unwrap_or(now);
        let elapsed = now.saturating_duration_since(started);
        if elapsed < FONT_FAMILY_WAIT_TIMEOUT {
            return FamilyFontReady::Wait {
                started,
                remaining: FONT_FAMILY_WAIT_TIMEOUT.saturating_sub(elapsed),
            };
        }
    }
    let mut ready: Vec<F> = family_faces
        .iter()
        .filter(|face| is_theme_asset_url(&spec(*face).url) && is_cached(*face))
        .cloned()
        .collect();
    // Register Basic Latin ahead of non-Latin subsets, upright ahead of italic, closest to 400 first.
    ready.sort_by_key(|f| {
        let f = spec(f);
        (
            !f.covers_basic_latin,
            f.italic,
            f.weight.abs_diff(400),
            f.weight,
        )
    });
    FamilyFontReady::Ready {
        faces: ready,
        still_pending: has_pending,
    }
}

/// Returns any cached `@font-face` files that haven't been registered into GPUI's `text_system` yet,
/// plus the shortest remaining wait duration if any family is still waiting within the bounded window.
/// Waits up to `FONT_FAMILY_WAIT_TIMEOUT` for remaining faces so Basic Latin upright faces register
/// before non-Latin and italic subsets, then registers whatever has arrived in that order.
pub fn take_unregistered_font_bytes(base_theme: Theme) -> (Vec<Vec<u8>>, Option<Duration>) {
    if !is_active() {
        return (Vec::new(), None);
    }
    let mut guard = lock_rt();
    let resolved = ensure_compiled_locked(&mut guard, base_theme);
    let rt = &mut *guard;
    let Some(compiled) = rt.compiled.as_ref() else {
        return (Vec::new(), None);
    };
    if compiled.fonts.settled.is_some() {
        return (Vec::new(), None);
    }
    let paths = &compiled.fonts.paths;
    let faces = &resolved.font_faces;
    let mut by_family: HashMap<String, Vec<FaceAt<'_>>> = HashMap::new();
    for (index, face) in faces.iter().enumerate() {
        by_family
            .entry(face.family.to_ascii_lowercase())
            .or_default()
            .push(FaceAt { index, face });
    }
    rt.font_wait_started
        .retain(|family, _| by_family.contains_key(family));

    let now = Instant::now();
    let mut out = Vec::new();
    let mut next_wait: Option<Duration> = None;
    for (family_key, family_faces) in by_family {
        let wait_started = rt.font_wait_started.get(&family_key).copied();
        let decision = select_ready_family_faces(
            &family_faces,
            |at| rt.failed_urls.contains_key(&at.face.url),
            |at| paths[at.index].as_ref().is_some_and(|p| p.is_file()),
            wait_started,
            now,
        );
        let ready_faces = match decision {
            FamilyFontReady::Wait { started, remaining } => {
                rt.font_wait_started.entry(family_key).or_insert(started);
                next_wait = Some(next_wait.map_or(remaining, |cur| cur.min(remaining)));
                continue;
            }
            FamilyFontReady::Ready {
                faces,
                still_pending,
            } => {
                if !still_pending {
                    rt.font_wait_started.remove(&family_key);
                }
                faces
            }
        };
        for at in ready_faces {
            let Some(path) = &paths[at.index] else {
                continue;
            };
            if !path.is_file() || rt.registered_font_paths.contains(path) {
                continue;
            }
            if let Ok(raw) = std::fs::read(path) {
                if let Some(bytes) = decode_font_bytes(&raw) {
                    if bytes.as_slice() != raw.as_slice() {
                        let _ = write_atomic(path, &bytes);
                    }
                    rt.registered_font_paths.insert(path.clone());
                    out.push(bytes);
                } else {
                    rt.failed_urls
                        .insert(at.face.url.clone(), dc_intl::tr("Cached font decode failed").to_owned());
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
    // Once every file is registered or has failed, nothing changes for the pass until the next compile.
    let settled = faces.iter().zip(paths).all(|(face, path)| {
        path.as_ref().is_none_or(|path| {
            rt.registered_font_paths.contains(path) || rt.failed_urls.contains_key(&face.url)
        })
    });
    if settled {
        let usable = faces
            .iter()
            .filter(|face| is_theme_asset_url(&face.url) && !rt.failed_urls.contains_key(&face.url))
            .map(|face| face.family.to_ascii_lowercase())
            .collect();
        if let Some(compiled) = rt.compiled.as_mut() {
            compiled.fonts.settled = Some(usable);
        }
    }
    if !out.is_empty() {
        // The text views hold is laid out again with the new faces. What the stylesheets compiled to stays.
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(compiled) = rt.compiled.as_mut() {
            compiled.generation = generation;
        }
    }
    (out, next_wait)
}

/// Decodes WOFF2 (`wOF2`) and WOFF1 (`wOFF`) font containers to raw SFNT (TTF/OTF) bytes and
/// validates the SFNT/TTC header so unsupported containers or error pages never reach the text system.
pub(crate) fn decode_font_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let decoded = if data.starts_with(b"wOF2") {
        wuff::decompress_woff2(data).ok()?
    } else if data.starts_with(b"wOFF") {
        if !woff1_decoded_size_ok(data) {
            return None;
        }
        wuff::decompress_woff1(data).ok()?
    } else {
        data.to_vec()
    };
    is_sfnt_font(&decoded).then_some(decoded)
}

/// The most a WOFF1 file may decode to.
const MAX_DECODED_FONT_BYTES: u64 = 64 * 1024 * 1024;

/// Whether the table directory of a WOFF1 file promises no more than [`MAX_DECODED_FONT_BYTES`], so a small file
/// cannot ask for gigabytes.
fn woff1_decoded_size_ok(data: &[u8]) -> bool {
    let Some(count) = data.get(12..14) else {
        return false;
    };
    let tables = usize::from(u16::from_be_bytes([count[0], count[1]]));
    let Some(directory) = data.get(44..44 + tables * 20) else {
        return false;
    };
    let mut total = 12 + 16 * tables as u64;
    for entry in directory.as_chunks::<20>().0 {
        let compressed = u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let original = u32::from_be_bytes([entry[12], entry[13], entry[14], entry[15]]);
        total += (u64::from(compressed.max(original)) + 3) & !3;
        if total > MAX_DECODED_FONT_BYTES {
            return false;
        }
    }
    true
}

fn is_sfnt_font(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    matches!(
        &bytes[..4],
        [0x00, 0x01, 0x00, 0x00] | b"OTTO" | b"true" | b"typ1" | b"ttcf"
    )
}

/// Handles a completed `Request::PluginFetchBytes` response for `theme:css:`, `theme:font:`, or `theme:bg:`.
/// Returns `Ok(true)` if the key belonged to themes and updated state, `Ok(false)` if not a theme key.
pub fn handle_fetched_bytes(key: &str, bytes: Option<&[u8]>, err: Option<&str>) -> bool {
    handle_fetched_bytes_locked(&mut lock_rt(), key, bytes, err)
}

/// A stylesheet that failed frees its share of the import budget: when the compile held imports back for lack of it,
/// the next compile queues them.
fn css_fetch_failed_locked(rt: &mut ThemeRuntime) {
    if rt.compiled.as_ref().is_some_and(|c| c.imports_held_back) {
        rt.set_fetched(true);
    }
}

fn handle_fetched_bytes_locked(rt: &mut ThemeRuntime, key: &str, bytes: Option<&[u8]>, err: Option<&str>) -> bool {
    let (kind, url) = if let Some(u) = key.strip_prefix("theme:css:") {
        (FetchKind::Css, u)
    } else if let Some(u) = key.strip_prefix("theme:font:") {
        (FetchKind::Font, u)
    } else if let Some(u) = key.strip_prefix("theme:bg:") {
        (FetchKind::Background, u)
    } else {
        return false;
    };
    rt.in_flight.remove(key);

    let Some(data) = bytes.filter(|b| !b.is_empty()) else {
        rt.failed_urls.insert(
            url.to_owned(),
            err.unwrap_or_else(|| dc_intl::tr("Failed to fetch theme asset")).to_owned(),
        );
        if matches!(kind, FetchKind::Css) {
            css_fetch_failed_locked(rt);
        }
        return true;
    };

    match kind {
        FetchKind::Css => {
            if data.len() <= MAX_CSS_BYTES
                && let Ok(text) = std::str::from_utf8(data)
                && let Some(path) = cached_css_path(url)
                && write_atomic(&path, text.as_bytes()).is_ok()
            {
                rt.failed_urls.remove(url);
                rt.set_fetched(true);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), dc_intl::tr("CSS file invalid or too large").to_owned());
                css_fetch_failed_locked(rt);
            }
        }
        FetchKind::Font => {
            if data.len() <= MAX_FONT_BYTES
                && let Some(path) = cached_font_path(url)
            {
                if let Some(font_bytes) = decode_font_bytes(data)
                    && write_atomic(&path, &font_bytes).is_ok()
                {
                    rt.failed_urls.remove(url);
                    rt.set_fetched(true);
                } else {
                    rt.failed_urls
                        .insert(url.to_owned(), dc_intl::tr("Font decode failed").to_owned());
                }
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), dc_intl::tr("Font file too large").to_owned());
            }
        }
        FetchKind::Background => {
            if data.len() <= MAX_BG_BYTES
                && let Some(path) = cached_bg_path(url)
                && write_atomic(&path, data).is_ok()
            {
                rt.failed_urls.remove(url);
                rt.backdrop_cache = None;
                rt.set_fetched(true);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), dc_intl::tr("Background image too large").to_owned());
            }
        }
    }
    true
}

/// Builds or returns the cached `RenderImage` for the active CSS wallpaper or `linear-gradient(...)`.
pub fn backdrop_image(base_theme: Theme) -> Option<Backdrop> {
    if !is_active() {
        return None;
    }
    let mut guard = lock_rt();
    let resolved = ensure_compiled_locked(&mut guard, base_theme);
    let rt = &mut *guard;
    let bg = &resolved.background;
    if !bg.is_active() {
        return None;
    }
    let generation = rt.compiled.as_ref().map_or(0, |c| c.generation);
    let shown = |image: &Arc<RenderImage>, animation: &Option<Arc<AnimatedPicture>>| Backdrop {
        image: image.clone(),
        opacity: bg.opacity,
        shading: bg.shading,
        animation: animation.clone(),
    };
    if let Some(cache) = &mut rt.backdrop_cache {
        if cache.generation == generation && cache.base_theme == base_theme {
            return cache.image.as_ref().map(|image| shown(image, &cache.animation));
        }
        // Once per compile: a picture drawn before is kept when this compile draws the same one.
        if let Some(image) = &cache.image
            && cache.source.draws(bg)
        {
            cache.generation = generation;
            cache.base_theme = base_theme;
            return Some(shown(image, &cache.animation));
        }
    }

    let mut animation = None;
    let image = if let Some(ref url) = bg.image_url {
        cached_bg_path(url)
            .and_then(|path| Some((std::fs::read(&path).ok()?, path)))
            .and_then(|(bytes, path)| {
                let image = build_wallpaper_render_image(&bytes, bg.blur_px)?;
                // Blurring every frame costs too much: a blurred wallpaper stays still.
                if !blurs(bg.blur_px) {
                    animation = AnimatedPicture::read(&bytes, path, &image).map(Arc::new);
                }
                Some(image)
            })
    } else {
        bg.gradient.as_ref().and_then(build_gradient_render_image::<256>)
    };
    // A picture that isn't there yet is tried again when its fetch lands, which starts a new compile.
    rt.backdrop_cache = BackdropSource::of(bg).map(|source| BackdropCache {
        generation,
        base_theme,
        source,
        image: image.clone(),
        animation: animation.clone(),
    });
    image.as_ref().map(|image| shown(image, &animation))
}

/// Puts a frame of `animation` (BGRA) on show as the wallpaper. Returns the picture it takes the place of and its own:
/// one image from frame to frame, so its pixels go over the old ones. `None` when the wallpaper is another by now.
pub(crate) fn show_backdrop_frame(
    animation: &Arc<AnimatedPicture>,
    frame: image::RgbaImage,
) -> Option<(Arc<RenderImage>, Arc<RenderImage>)> {
    let mut rt = lock_rt();
    let cache = rt.backdrop_cache.as_mut()?;
    if !cache.animation.as_ref().is_some_and(|on_show| Arc::ptr_eq(on_show, animation)) {
        return None;
    }
    let old = cache.image.take()?;
    let frame = vec![image::Frame::new(frame)];
    let new = Arc::new(if old.is_transient() {
        old.succeed(frame)
    } else {
        RenderImage::new(frame).transient()
    });
    cache.image = Some(new.clone());
    Some((old, new))
}

/// Lets go of the frame on show: the next [`backdrop_image`] is the still picture again.
pub(crate) fn still_backdrop() {
    lock_rt().backdrop_cache = None;
}

/// The most pixels a frame of an animated wallpaper may have; a larger one stays still. While it plays, its decoder
/// holds a frame of the file's own size or two, 15 MB each at this size.
const MAX_ANIMATED_PIXELS: u64 = 2560 * 1440;

/// A wallpaper file with more than one frame, for its player (`ui::wallpaper`).
#[derive(Debug)]
pub struct AnimatedPicture {
    pub file: PathBuf,
    /// The size of the still picture, which the frames are scaled to.
    pub size: (u32, u32),
}

impl AnimatedPicture {
    fn read(bytes: &[u8], file: PathBuf, still: &RenderImage) -> Option<Self> {
        if crate::ui::gif_tiles::frame_count(bytes)? < 2 {
            return None;
        }
        let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        let size = still.size(0);
        (u64::from(width) * u64::from(height) <= MAX_ANIMATED_PIXELS).then_some(Self {
            file,
            size: (size.width.0 as u32, size.height.0 as u32),
        })
    }
}

/// Only explicit HTTPS raster backgrounds enter the existing public
/// theme image cache. A CSS mask or a local file is never a tile request.
fn home_image_url(raw: &str) -> bool {
    is_safe_https_url(raw)
        && url::Url::parse(raw).is_ok_and(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.domain().is_some_and(|name| {
                    let name = name.trim_end_matches('.');
                    name.contains('.')
                        && ![".localhost", ".local", ".internal", ".lan"]
                            .iter()
                            .any(|suffix| name.ends_with(suffix))
                })
        })
}

fn home_image(bytes: &[u8], contain: bool) -> Option<Arc<RenderImage>> {
    if bytes.len() > MAX_BG_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
        )
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let source = reader.decode().ok()?;
    let (w, h) = (source.width(), source.height());
    let side = w.min(h);
    if side == 0 {
        return None;
    }
    // Crop before resizing for cover so even an extremely thin source
    // cannot expand to a wide intermediate image.
    let mut tile = image::RgbaImage::new(80, 80);
    let fit = if contain || w == h {
        source
    } else {
        source.crop_imm((w - side) / 2, (h - side) / 2, side, side)
    };
    let scaled = fit
        .resize(80, 80, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let left = i64::from((80 - scaled.width()) / 2);
    let top = i64::from((80 - scaled.height()) / 2);
    image::imageops::replace(&mut tile, &scaled, left, top);
    for pixel in tile.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(tile)])))
}

fn blurs(blur_px: f32) -> bool {
    blur_px > 0.5
}

fn build_wallpaper_render_image(bytes: &[u8], blur_px: f32) -> Option<Arc<RenderImage>> {
    let img = image::load_from_memory(bytes).ok()?;
    // Keep GPU/RAM footprint lean: cap wallpaper to 1920x1080
    let img = if img.width() > 1920 || img.height() > 1080 {
        img.resize(1920, 1080, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = img.to_rgba8();
    if blurs(blur_px) {
        // Scale down slightly before Gaussian blur for crisp, instant real-time blur!
        let small_w = (rgba.width() / 2).max(16);
        let small_h = (rgba.height() / 2).max(16);
        let small = image::imageops::resize(
            &rgba,
            small_w,
            small_h,
            image::imageops::FilterType::Triangle,
        );
        rgba = image::imageops::blur(&small, (blur_px * 0.6).clamp(0.5, 20.0));
    }
    // GPUI `RenderImage` expects straight BGRA
    for px in rgba.as_mut().as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

fn build_gradient_render_image<const SIDE: u32>(grad: &GradientSpec) -> Option<Arc<RenderImage>> {
    if grad.stops.len() < 2 || SIDE < 2 {
        return None;
    }
    let rad = (grad.angle_deg.rem_euclid(360.) - 90.).to_radians();
    let (dy, dx) = rad.sin_cos();
    // The projection of a square on the gradient axis spans this length.
    let span = dx.abs() + dy.abs();
    let buf = image::RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let nx = x as f32 / (SIDE - 1) as f32 - 0.5;
        let ny = y as f32 / (SIDE - 1) as f32 - 0.5;
        let t = ((nx * dx + ny * dy) / span + 0.5).clamp(0., 1.);
        let [r, g, b, a] = sample_gradient(&grad.stops, t);
        image::Rgba([b, g, r, a])
    });
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

fn sample_gradient(stops: &[(u32, f32)], t: f32) -> [u8; 4] {
    let next = stops.partition_point(|&(_, pos)| pos <= t);
    if next == 0 || next == stops.len() {
        return unpack_bytes(stops[next.saturating_sub(1)].0);
    }
    let (c0, p0) = stops[next - 1];
    let (c1, p1) = stops[next];
    let f = (t - p0) / (p1 - p0);
    let a = unpack_bytes(c0);
    let b = unpack_bytes(c1);
    // Interpolate premultiplied channels, then return straight RGBA for packing.
    let alpha = a[3] as f32 * (1. - f) + b[3] as f32 * f;
    if alpha == 0. {
        return [0; 4];
    }
    let weight = b[3] as f32 * f / alpha;
    [
        lerp_u8(a[0], b[0], weight),
        lerp_u8(a[1], b[1], weight),
        lerp_u8(a[2], b[2], weight),
        alpha.round() as u8,
    ]
}

fn unpack_bytes(packed: u32) -> [u8; 4] {
    [
        ((packed >> 24) & 0xff) as u8,
        ((packed >> 16) & 0xff) as u8,
        ((packed >> 8) & 0xff) as u8,
        (packed & 0xff) as u8,
    ]
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

// ---- Theme Store (Curated Vencord/GitHub Catalog + BetterDiscord Store API) ----

pub fn curated_store_entries() -> Vec<StoreEntry> {
    type CuratedRow = (&'static str, &'static str, &'static str, &'static str, &'static str, &'static [&'static str]);
    let entries: &[CuratedRow] = &[
        (
            "catppuccin-mocha",
            "Catppuccin Mocha",
            "Catppuccin",
            "Soothing pastel dark theme for Discord (Mocha flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-mocha.theme.css",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-macchiato",
            "Catppuccin Macchiato",
            "Catppuccin",
            "Warm mid-dark pastel palette for Discord (Macchiato flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-macchiato.theme.css",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-frappe",
            "Catppuccin Frappe",
            "Catppuccin",
            "Muted, soft dark pastel palette for Discord (Frappe flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-frappe.theme.css",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "catppuccin-latte",
            "Catppuccin Latte",
            "Catppuccin",
            "Crisp pastel light theme for Discord (Latte flavor).",
            "https://catppuccin.github.io/discord/dist/catppuccin-latte.theme.css",
            &["Light", "Pastel", "Vencord"],
        ),
        (
            "midnight",
            "Midnight",
            "refact0r",
            "Modern customizable dark Discord theme with rounded accents.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/midnight.theme.css",
            &["Dark", "Modern", "Vencord"],
        ),
        (
            "midnight-catppuccin-mocha",
            "Midnight (Catppuccin Mocha)",
            "refact0r",
            "Midnight theme flavored with the Catppuccin Mocha palette.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-catppuccin-mocha.theme.css",
            &["Dark", "Pastel", "Vencord"],
        ),
        (
            "midnight-tokyo-night",
            "Midnight (Tokyo Night)",
            "refact0r",
            "Midnight theme flavored with deep Tokyo Night blues and purples.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-tokyo-night.theme.css",
            &["Dark", "Blue", "Vencord"],
        ),
        (
            "midnight-rose-pine",
            "Midnight (Rose Pine)",
            "refact0r",
            "All natural pine, faux fur and a bit of soho vibes.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-rose-pine.theme.css",
            &["Dark", "Minimal", "Vencord"],
        ),
        (
            "midnight-nord",
            "Midnight (Nord)",
            "refact0r",
            "Arctic, north-bluish clean dark color palette.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-nord.theme.css",
            &["Dark", "Blue", "Vencord"],
        ),
        (
            "midnight-background",
            "Midnight (Wallpaper)",
            "refact0r",
            "Midnight theme with translucent panels over a custom background image.",
            "https://raw.githubusercontent.com/refact0r/midnight-discord/master/themes/flavors/midnight-background.theme.css",
            &["Dark", "Wallpaper", "Vencord"],
        ),
        (
            "system24",
            "System24",
            "refact0r",
            "TUI-inspired monospace dark theme with crisp contrast.",
            "https://raw.githubusercontent.com/refact0r/system24/main/theme/system24.theme.css",
            &["Dark", "Minimal", "Vencord"],
        ),
        (
            "clearvision-v7",
            "ClearVision v7",
            "ClearVision Team",
            "Classic customizable translucent theme with wallpaper backdrop.",
            "https://raw.githubusercontent.com/ClearVision/ClearVision-v7/master/ClearVision-v7-BetterDiscord.theme.css",
            &["Wallpaper", "Glass", "BetterDiscord"],
        ),
    ];
    entries
        .iter()
        .map(|&(id, name, author, desc, url, tags)| StoreEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            author: author.to_owned(),
            version: String::new(),
            description: desc.to_owned(),
            download_url: url.to_owned(),
            thumbnail: None,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            curated: true,
            downloads: 0,
        })
        .collect()
}

fn store_thumbnail(path: Option<&str>) -> Option<String> {
    let number = path?.strip_prefix("/image/")?;
    (!number.is_empty() && number.len() <= 20 && number.bytes().all(|c| c.is_ascii_digit()))
        .then(|| format!("https://betterdiscord.app/image/{number}"))
}

fn catalog(remote: Vec<StoreEntry>) -> Arc<[StoreEntry]> {
    let mut entries = curated_store_entries();
    // Give the different collections a spot before showing their variants.
    entries.sort_by_key(|entry| match entry.id.as_str() {
        "catppuccin-mocha" => 0,
        "midnight" => 1,
        "catppuccin-latte" => 2,
        "midnight-rose-pine" => 3,
        "system24" => 4,
        "clearvision-v7" => 5,
        _ => 6,
    });
    // The store can list the same file at a pinned revision while the
    // built-in link follows its branch. Preserve the installed filename.
    fn github_file(url: &str) -> Option<(&str, &str, &str)> {
        let mut parts = url
            .strip_prefix("https://raw.githubusercontent.com/")?
            .splitn(4, '/');
        let owner = parts.next()?;
        let repo = parts.next()?;
        parts.next()?;
        Some((owner, repo, parts.next()?))
    }
    let mut ids = HashSet::new();
    for item in remote {
        if !ids.insert(item.id.clone()) {
            continue;
        }
        let path = github_file(&item.download_url);
        if let Some(local) = entries.iter_mut().take_while(|e| e.curated).find(|e| {
            path.is_some_and(|p| Some(p) == github_file(&e.download_url))
                || (e.name.eq_ignore_ascii_case(&item.name)
                    && e.author.eq_ignore_ascii_case(&item.author))
        }) {
            local.thumbnail = item.thumbnail;
            local.downloads = item.downloads;
            for tag in item.tags {
                if !local.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    local.tags.push(tag);
                }
            }
        } else {
            entries.push(item);
        }
    }
    entries.into()
}

pub fn store_snapshot() -> (Arc<[StoreEntry]>, bool, Option<String>) {
    static BUILT_IN: std::sync::LazyLock<Arc<[StoreEntry]>> =
        std::sync::LazyLock::new(|| catalog(Vec::new()));
    let rt = lock_rt();
    (
        rt.store_catalog.as_ref().unwrap_or(&BUILT_IN).clone(),
        rt.store_loading,
        rt.store_error.clone(),
    )
}

pub fn mark_store_loading(refresh: bool) -> bool {
    let mut rt = lock_rt();
    if rt.store_loading || (!refresh && rt.store_catalog.is_some()) {
        return false;
    }
    rt.store_loading = true;
    rt.store_error = None;
    true
}

pub fn parse_betterdiscord_store_json(bytes: &[u8]) -> anyhow::Result<Vec<StoreEntry>> {
    let list: Vec<serde_json::Value> = serde_json::from_slice(bytes)?;
    let mut out = Vec::new();
    for item in list {
        if item["type"].as_str().is_some_and(|kind| kind != "theme") {
            continue;
        }
        let Some(name) = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let id = item["id"]
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| item["id"].as_str().map(str::to_owned))
            .unwrap_or_else(|| name.to_ascii_lowercase().replace(' ', "-"));
        let author = item["author"]["display_name"]
            .as_str()
            .or_else(|| item["author"]["github_name"].as_str())
            .or_else(|| item["author"].as_str())
            .unwrap_or("Unknown")
            .to_owned();
        let version = item["version"].as_str().unwrap_or("").to_owned();
        let description = item["description"].as_str().unwrap_or("").to_owned();
        let download_url = item["latest_source_url"]
            .as_str()
            .filter(|u| is_safe_https_url(u))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("https://betterdiscord.app/Download?id={id}"));
        let downloads = item["downloads"].as_u64().unwrap_or(0);
        let tags: Vec<String> = item["tags"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .take(16)
                    .collect()
            })
            .unwrap_or_else(|| vec!["BetterDiscord".to_owned()]);
        out.push(StoreEntry {
            id: format!("bd-{id}"),
            thumbnail: store_thumbnail(item["thumbnail_url"].as_str()),
            name: name.to_owned(),
            author,
            version,
            description,
            download_url,
            tags,
            curated: false,
            downloads,
        });
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.downloads));
    Ok(out)
}

pub fn apply_store_catalog_response(bytes: Option<&[u8]>, err: Option<&str>) {
    let mut rt = lock_rt();
    rt.store_loading = false;
    let Some(data) = bytes else {
        rt.store_error = Some(
            err.unwrap_or("Could not load BetterDiscord Theme Store.")
                .to_owned(),
        );
        return;
    };
    match parse_betterdiscord_store_json(data) {
        Ok(entries) => {
            if entries.is_empty() {
                rt.store_error = Some("BetterDiscord returned an empty catalog.".to_owned());
                return;
            }
            rt.store_catalog = Some(catalog(entries));
            rt.store_error = None;
        }
        Err(e) => {
            rt.store_error = Some(format!("Failed to parse Theme Store catalog: {e}"));
        }
    }
}

/// Capture-only: installs or clears an in-memory QuickCSS stylesheet for the current capture run
/// without reading or writing user storage.
#[cfg(feature = "capture")]
pub(crate) fn script_quick_css(css: Option<String>) {
    let mut rt = lock_rt();
    rt.loaded_from_storage = true;
    rt.local_themes.clear();
    rt.failed_urls.clear();
    rt.in_flight.clear();
    rt.font_wait_started.clear();
    rt.config = match css {
        Some(css) => ThemesConfig {
            enabled: true,
            quick_css_enabled: true,
            quick_css: css,
            ..Default::default()
        },
        None => ThemesConfig::default(),
    };
    bump_generation_locked(&mut rt);
}

/// Capture-only: dumps the resolved token table (base palette merged with active theme overrides)
/// as `#rrggbb` / `#rrggbbaa` hex strings for theme parity comparison.
#[cfg(feature = "capture")]
pub(crate) fn dump_tokens(base_theme: Theme) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let format_hex = |packed: u32| {
        let [r, g, b, a] = packed.to_be_bytes();
        if a == 0xff {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
    };
    for &(name, packed) in base_theme.all() {
        out.insert(name.to_owned(), format_hex(packed));
    }
    if is_active() {
        let mut rt = lock_rt();
        let resolved = ensure_compiled_locked(&mut rt, base_theme);
        for (name, &packed) in &resolved.tokens {
            out.insert(name.clone(), format_hex(packed));
        }
    }
    out
}

/// Capture-only: returns a CSS-like `background-image` description if the active theme paints a backdrop.
#[cfg(feature = "capture")]
pub(crate) fn active_backdrop_css(base_theme: Theme) -> Option<String> {
    if !is_active() {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    if !resolved.background.is_active() {
        return None;
    }
    if let Some(url) = &resolved.background.image_url {
        return Some(format!("url(\"{url}\")"));
    }
    if resolved.background.gradient.is_some() {
        return Some("linear-gradient(...)".to_owned());
    }
    None
}

#[cfg(test)]
pub(crate) struct TestQuickCssGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_config: ThemesConfig,
    prev_loaded: bool,
    prev_local: Vec<LocalTheme>,
    prev_failed: HashMap<String, String>,
    prev_in_flight: HashSet<String>,
    prev_font_wait: HashMap<String, Instant>,
}

/// Serialises the process-wide theme state between tests: taken by [`TestQuickCssGuard::install`] for the guard's
/// lifetime, by the login-theme test that switches the client theme and suspends overrides, and by window tests that
/// measure text, which a stylesheet's `--font-primary` would change. Not re-entrant: a test holding it must not install
/// a stylesheet.
#[cfg(test)]
pub(crate) fn test_theme_lock() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
impl TestQuickCssGuard {
    /// Installs an in-memory QuickCSS stylesheet for the guard's lifetime without reading or writing storage.
    pub(crate) fn install(css: &str) -> Self {
        let lock = test_theme_lock();
        set_test_theme_owner(Some(std::thread::current().id()));
        let mut rt = lock_rt();
        let prev_config = rt.config.clone();
        let prev_loaded = rt.loaded_from_storage;
        let prev_local = std::mem::take(&mut rt.local_themes);
        let prev_failed = std::mem::take(&mut rt.failed_urls);
        let prev_in_flight = std::mem::take(&mut rt.in_flight);
        let prev_font_wait = std::mem::take(&mut rt.font_wait_started);
        rt.loaded_from_storage = true;
        rt.config = ThemesConfig {
            enabled: true,
            quick_css_enabled: true,
            quick_css: css.to_owned(),
            ..Default::default()
        };
        bump_generation_locked(&mut rt);
        Self {
            _lock: lock,
            prev_config,
            prev_loaded,
            prev_local,
            prev_failed,
            prev_in_flight,
            prev_font_wait,
        }
    }
}

#[cfg(test)]
impl Drop for TestQuickCssGuard {
    fn drop(&mut self) {
        let mut rt = lock_rt();
        rt.config = std::mem::take(&mut self.prev_config);
        rt.loaded_from_storage = self.prev_loaded;
        rt.local_themes = std::mem::take(&mut self.prev_local);
        rt.failed_urls = std::mem::take(&mut self.prev_failed);
        rt.in_flight = std::mem::take(&mut self.prev_in_flight);
        rt.font_wait_started = std::mem::take(&mut self.prev_font_wait);
        bump_generation_locked(&mut rt);
        set_test_theme_owner(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_themes::compile_stylesheets;

    /// Deletes a file a test wrote when the test ends, passed or failed.
    struct RemoveOnDrop(PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn a_theme_turned_on_ends_the_pause_and_one_turned_off_does_not() {
        let _guard = TestQuickCssGuard::install("");
        set_master_enabled(false);
        toggle_local_theme("a.theme.css", false);
        assert!(!config_snapshot().enabled);
        toggle_local_theme("a.theme.css", true);
        let config = config_snapshot();
        assert!(config.enabled);
        assert_eq!(config.enabled_files, ["a.theme.css"]);
    }

    /// A theme's stored values come after every theme and before QuickCSS, and a theme without stored values adds
    /// no stylesheet.
    #[test]
    fn stored_values_apply_after_every_theme_and_before_quick_css() {
        let _guard = TestQuickCssGuard::install("");
        let dir = themes_dir().expect("a themes folder");
        let filename = format!("values-{}.theme.css", std::process::id());
        let path = dir.join(&filename);
        let _file = RemoveOnDrop(path.clone());
        let css = "@property --accent { syntax: '<color>'; inherits: true; initial-value: #112233; name: 'Accent'; }\n\
                   :root { --text-default: var(--accent); }\n\
                   :root {\n    --brand: #445566; /* the brand colour */\n}\n\
                   .theme-dark { --background-brand: var(--brand); }\n";
        std::fs::write(&path, css).expect("the theme file");
        let compiled = |values: &[(&str, &str)], quick: &str| {
            let mut rt = lock_rt();
            rt.config.enabled_files = vec![filename.clone()];
            rt.config.quick_css = quick.to_owned();
            rt.config.theme_values.clear();
            for (property, value) in values {
                rt.config
                    .theme_values
                    .entry(filename.clone())
                    .or_default()
                    .insert((*property).to_owned(), (*value).to_owned());
            }
            bump_generation_locked(&mut rt);
            let resolved = ensure_compiled_locked(&mut rt, Theme::Darker);
            (resolved.tokens.get("--text-default").copied(), resolved.tokens.get("--background-brand").copied())
        };
        assert_eq!(compiled(&[], ""), (Some(0x1122_33ff), Some(0x4455_66ff)));
        assert_eq!(
            compiled(&[("--accent", "#ff0000"), ("--brand", "#00ff00")], ""),
            (Some(0xff00_00ff), Some(0x00ff_00ff))
        );
        let quick = ":root { --accent: #0000ff; }";
        assert_eq!(compiled(&[("--accent", "#ff0000")], quick).0, Some(0x0000_ffff), "QuickCSS still wins");
        assert_eq!(theme_value_sheet(css, None), None);
        assert_eq!(theme_value_sheet(css, Some(&BTreeMap::new())), None);
    }

    #[test]
    fn theme_catalog_accepts_v3_metadata_and_excludes_plugins() {
        let items = parse_betterdiscord_store_json(br#"[
            {"type":"plugin","id":12,"name":"Other","file_name":"Other.plugin.js"},
            {"type":"theme","id":15,"name":"River","file_name":"River.theme.css","author":{"display_name":"Amy"},"latest_source_url":"https://raw.githubusercontent.com/demo/river/v1/River.theme.css","downloads":4000}
        ]"#).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "River");
        assert_eq!(items[0].id, "bd-15");
        assert_eq!(items[0].author, "Amy");
        assert!(items[0].download_url.ends_with("/River.theme.css"));
    }

    #[test]
    fn the_catalog_is_complete_and_thumbnails_stay_on_the_store_host() {
        let mut entries = Vec::new();
        for n in 0..118 {
            entries.push(
                serde_json::json!({"type":"theme","id":n,"name":format!("Preview {n}"),
            "thumbnail_url":format!("/image/{n}"),"downloads":n}),
            );
        }
        entries.push(serde_json::json!({"type":"theme","id":129,"name":"midnight","author":"refact0r","tags":["customizable"],"thumbnail_url":"/image/129"}));
        entries.push(entries[2].clone());
        let remote =
            parse_betterdiscord_store_json(&serde_json::to_vec(&entries).unwrap()).unwrap();
        let all = catalog(remote);
        assert_eq!(all.len(), curated_store_entries().len() + 118);
        let midnight = all.iter().find(|entry| entry.id == "midnight").unwrap();
        assert!(midnight.tags.iter().any(|t| t == "customizable"));
        assert_eq!(
            midnight.thumbnail.as_deref(),
            Some("https://betterdiscord.app/image/129")
        );
        assert_eq!(
            all.last().unwrap().thumbnail.as_deref(),
            Some("https://betterdiscord.app/image/0")
        );
        for path in [
            "/image/",
            "/image/abc",
            "https://example.org/image/5",
            "/image/3?val",
            "/image/12/../3",
        ] {
            assert_eq!(store_thumbnail(Some(path)), None);
        }
    }

    #[test]
    fn links_validate_every_row_before_saving_and_keep_cascade_order() {
        let a = "https://example.org/first.css";
        let b = "https://example.org/second.css?v=8";
        assert_eq!(
            parse_online_links(&format!(" {a}\n\n{b}\r\n{a} ")).unwrap(),
            [a, b]
        );
        for link in [
            "http://example.org",
            "https://",
            "https://x y",
            "https://foo@bar/x",
        ] {
            assert_eq!(parse_online_links(&format!("{a}\n\n{link}\n{b}")), Err(3));
        }
        assert!(parse_online_links("").unwrap().is_empty());
    }

    #[test]
    fn downloads_and_local_imports_use_the_same_filename_and_css_guard() {
        assert_eq!(theme_filename("Moon / Sun"), "moon---sun.theme.css");
        assert_eq!(theme_filename("bd-56"), "bd-56.theme.css");
        for css in [
            "",
            "NOT_FOUND",
            "<html><style>body{}</style></html>",
            "{}\0",
        ] {
            assert!(validate_css(css).is_err());
        }
        assert!(validate_css("body { --test: 1; }").is_ok());
        assert!(validate_css("@import url('https://example.org/index.css');").is_ok());
    }

    #[test]
    fn parses_betterdiscord_store_payload_sorted_by_downloads() {
        let json = br#"[
            {"id": 10, "name": "Alpha", "author": {"display_name": "DevA"}, "version": "1.0", "description": "Desc A", "downloads": 500, "tags": ["Dark"], "latest_source_url": "https://raw.githubusercontent.com/a/b/main/alpha.theme.css"},
            {"id": 20, "name": "Beta", "author": {"github_name": "DevB"}, "version": "2.1", "description": "Desc B", "downloads": 2500, "tags": ["Light"]}
        ]"#;
        let entries = parse_betterdiscord_store_json(json).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "Beta");
        assert_eq!(entries[0].author, "DevB");
        assert_eq!(entries[0].download_url, "https://betterdiscord.app/Download?id=20");
        assert_eq!(entries[1].name, "Alpha");
        assert_eq!(
            entries[1].download_url,
            "https://raw.githubusercontent.com/a/b/main/alpha.theme.css"
        );
    }

    #[test]
    fn curated_store_catalog_has_valid_https_urls() {
        let entries = curated_store_entries();
        assert!(entries.len() >= 10);
        for e in &entries {
            assert!(is_safe_https_url(&e.download_url), "bad url: {}", e.download_url);
        }
    }

    const PANELS: &str = ".guilds_pog62O { margin-right: 10px; }";

    #[test]
    fn tile_images_are_public_https_only_and_reject_invalid_data() {
        assert!(home_image_url("https://example.org/icon.png"));
        for invalid in [
            "http://example.org/a.png",
            "https://user:pass@example.org/a.png",
            "https://127.0.0.1/a.png",
            "https://[::1]/a.png",
            "https://test.local./a.png",
            "https://localhost/a.png",
            "file:///a.png",
            "data:image/png;base64,",
        ] {
            assert!(!home_image_url(invalid), "{invalid}");
        }
        assert!(home_image(b"<svg/>", true).is_none());
        assert!(home_image(b"bad png", false).is_none());
    }

    #[test]
    fn tile_images_center_cover_or_contain_and_use_bgra() {
        let encoded = |w, h| {
            let img = image::RgbaImage::from_pixel(w, h, image::Rgba([223, 89, 20, 255]));
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let input = encoded(48, 24);
        let cover = home_image(&input, false).unwrap();
        let contain = home_image(&input, true).unwrap();
        assert_eq!(&cover.as_bytes(0).unwrap()[..4], &[20, 89, 223, 255]);
        let pixels = contain.as_bytes(0).unwrap();
        assert_eq!(pixels.len(), 80 * 80 * 4);
        assert_eq!(pixels[19 * 80 * 4 + 3], 0);
        assert_eq!(pixels[20 * 80 * 4 + 3], 255);
        assert_eq!(pixels[59 * 80 * 4 + 3], 255);
        assert_eq!(pixels[60 * 80 * 4 + 3], 0);
        assert!(home_image(&encoded(2049, 1), false).is_none());
    }

    #[test]
    fn a_window_effect_is_local_and_opt_in_and_cannot_activate_css() {
        let old: ThemesConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert_eq!(old.background_material, BackgroundMaterial::Opaque);
        for (name, want) in [
            ("mica", BackgroundMaterial::Mica),
            ("acrylic", BackgroundMaterial::Acrylic),
            ("unknown", BackgroundMaterial::Opaque),
        ] {
            let cfg: ThemesConfig = serde_json::from_value(
                serde_json::json!({"enabled":true, "background_material":name}),
            )
            .unwrap();
            assert_eq!(cfg.background_material, want);
            assert!(!cfg.has_any_active());
            let roundtrip: ThemesConfig =
                serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
            assert_eq!(roundtrip, cfg);
        }
    }

    #[test]
    fn only_active_color_tiles_use_the_resolved_background() {
        let source = "body { --custom-dms-background: color; --fill: #641893; --dms-background-color: var(--fill); }";
        let fills = |css: &[&str]| PanelFills::compile(&compile_stylesheets(css, Theme::Darker));
        assert!(fills(&[source]).home.is_none());
        assert!(matches!(
            fills(&[PANELS, source]).home,
            Some(HomeBackground::Solid(0x641893ff))
        ));
        for extra in [
            "body { --custom-dms-background: off; }",
            "body { --custom-dms-background: image; }",
            "body { --fill: url(not-an-image); }",
            "body { --fill: linear-gradient(NaNdeg, red, blue); }",
            "body { --fill: linear-gradient(red, blue), url(other); }",
        ] {
            assert!(fills(&[PANELS, source, extra]).home.is_none(), "{extra}");
        }
        let stripe = "body { --fill: linear-gradient(90deg, red, #00ff00, blue); }";
        let Some(HomeBackground::Image(image)) = fills(&[PANELS, source, stripe]).home else {
            panic!("missing multicolor tile");
        };
        let bytes = image.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 80 * 80 * 4);
        assert_eq!(&bytes[0..4], &[0, 0, 255, 255]);
        assert!(bytes[40 * 4 + 1] > 250);
        assert_eq!(&bytes[79 * 4..80 * 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn reply_and_mention_fades_use_their_own_stops_and_preserve_hue() {
        let source = r#"body {
            --mention: linear-gradient(to right, color-mix(in hsl, #00ff00, transparent 90%) 40%, transparent);
            --message-mentioned-background-default: var(--mention);
            --message-mentioned-background-hover: linear-gradient(to right, red 80%, blue 80%);
            --message-highlight-background-default: linear-gradient(-90deg, transparent, #abc);
            --message-highlight-background-hover: linear-gradient(red, blue, white);
        }"#;
        let fills = PanelFills::compile(&compile_stylesheets(&[PANELS, source], Theme::Darker));
        assert_eq!(fills.messages.len(), 2);
        let mention = fills.messages["--message-mentioned-background-default"];
        assert_eq!(
            mention.background(std::convert::identity),
            gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(rgba(0x00ff001a), 0.4),
                gpui::linear_color_stop(rgba(0x00ff0000), 1.),
            )
        );
        let reply = fills.messages["--message-highlight-background-default"];
        assert_eq!(
            reply.background(std::convert::identity),
            gpui::linear_gradient(
                270.,
                gpui::linear_color_stop(rgba(0xaabbcc00), 0.),
                gpui::linear_color_stop(rgba(0xaabbccff), 1.),
            )
        );
    }

    #[test]
    fn diagonal_projection_and_transparent_stops_use_the_entire_tile() {
        let grad =
            dc_themes::parse_linear_gradient("linear-gradient(135deg, red, transparent)").unwrap();
        let image = build_gradient_render_image::<5>(&grad).unwrap();
        let pixels = image.as_bytes(0).unwrap();
        assert_eq!(&pixels[6 * 4..7 * 4], &[0, 0, 255, 191]);
        assert_eq!(&pixels[12 * 4..13 * 4], &[0, 0, 255, 128]);
    }

    #[test]
    fn gradient_render_image_builds_clean_bgra_frame() {
        let grad = GradientSpec {
            angle_deg: 135.0,
            stops: vec![(0x1e1e_2eff, 0.0), (0xcba6_f7ff, 1.0)],
        };
        let img = build_gradient_render_image::<256>(&grad);
        assert!(img.is_some());
    }

    #[test]
    fn oversized_font_is_marked_failed_and_unblocks_family() {
        let big_url = "https://example.org/oversized-font.woff2";
        let css = format!(
            r#"@font-face {{ font-family: 'OversizedFont'; src: url('{big_url}') format('woff2'); }}"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        assert!(has_font_faces_for(Theme::Darker, "OversizedFont"));

        let oversized = vec![0u8; MAX_FONT_BYTES + 1];
        assert!(handle_fetched_bytes(
            &format!("theme:font:{big_url}"),
            Some(&oversized),
            None,
        ));
        assert!(lock_rt().failed_urls.contains_key(big_url));
        // Failed face no longer claims a usable face and is not re-queued for fetching.
        assert!(!has_font_faces_for(Theme::Darker, "OversizedFont"));
        assert!(take_pending_fetches(Theme::Darker).is_empty());
        // No pending wait remains for the family.
        let (bytes, wait) = take_unregistered_font_bytes(Theme::Darker);
        assert!(bytes.is_empty());
        assert_eq!(wait, None);
    }

    #[test]
    fn has_usable_font_face_requires_safe_https_and_non_failed_urls() {
        let face = |url: &str| FontFaceSpec {
            family: "DemoFont".to_owned(),
            url: url.to_owned(),
            weight: 400,
            italic: false,
            covers_basic_latin: true,
        };
        let empty = HashMap::new();
        // Relative and http: URLs never load.
        assert!(!has_usable_font_face(
            &[
                face("/local/demo.woff2"),
                face("http://example.org/demo.woff2"),
            ],
            "DemoFont",
            &empty,
        ));
        // An embedded face loads from the stylesheet itself until its bytes turn out bad.
        let embedded = "data:font/woff2;base64,AAAA";
        assert!(has_usable_font_face(&[face(embedded)], "DemoFont", &empty));
        let bad = HashMap::from([(embedded.to_owned(), "decode".to_owned())]);
        assert!(!has_usable_font_face(&[face(embedded)], "DemoFont", &bad));

        // One safe https face alongside unusable faces counts as usable until it fails.
        let url = "https://example.org/demo.woff2";
        let faces = vec![face("http://example.org/demo.woff2"), face(url)];
        assert!(has_usable_font_face(&faces, "demofont", &empty));

        let mut failed = HashMap::new();
        failed.insert(url.to_owned(), "404".to_owned());
        assert!(!has_usable_font_face(&faces, "DemoFont", &failed));

        // End-to-end check through the theme runtime: when the last face fails, fallback becomes eligible.
        let css = format!(
            r#"@font-face {{ font-family: 'FailingFont'; src: url('{url}') format('woff2'); }}"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        assert!(has_font_faces_for(Theme::Darker, "FailingFont"));
        assert!(handle_fetched_bytes(
            &format!("theme:font:{url}"),
            None,
            Some("network error"),
        ));
        assert!(!has_font_faces_for(Theme::Darker, "FailingFont"));
    }

    #[test]
    fn an_embedded_font_or_wallpaper_loads_from_the_stylesheet_without_a_request() {
        use base64::Engine as _;
        // The smallest header `decode_font_bytes` accepts as a font.
        let font = [0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0xe5, 0x8b];
        let font_url = format!(
            "data:application/font-ttf;charset=utf-8;base64,{}",
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(font)
        );
        let bad_url = "data:font/woff2;base64,bm90IGEgZm9udA==";
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let png_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        let css = format!(
            r#"@font-face {{ font-family: 'EmbeddedIcons'; src: url({font_url}) format('truetype'); }}
@font-face {{ font-family: 'EmbeddedBroken'; src: url("{bad_url}"); }}
.bg_Fd0FEH {{ background-image: url("{png_url}"); }}"#
        );
        let font_path = cached_font_path(&font_url).unwrap();
        let png_path = cached_bg_path(&png_url).unwrap();
        let _ = std::fs::remove_file(&font_path);
        let _ = std::fs::remove_file(&png_path);
        {
            let _guard = TestQuickCssGuard::install(&css);
            assert!(take_pending_fetches(Theme::Darker).is_empty());
            assert!(has_font_faces_for(Theme::Darker, "EmbeddedIcons"));
            assert!(!has_font_faces_for(Theme::Darker, "EmbeddedBroken"));
            let (fonts, _) = take_unregistered_font_bytes(Theme::Darker);
            assert_eq!(fonts, vec![font.to_vec()]);
            assert_eq!(std::fs::read(&png_path).unwrap(), png);
            assert!(backdrop_image(Theme::Darker).is_some());
        }
        lock_rt().registered_font_paths.remove(&font_path);
        let _ = std::fs::remove_file(&font_path);
        let _ = std::fs::remove_file(&png_path);
    }

    /// The font pass and the wallpaper work out each file's place in the cache once per compile: the frames after
    /// that hash no link, however long an embedded one is.
    #[test]
    fn frames_after_a_compile_hash_no_links() {
        use base64::Engine as _;
        let font = [0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0x5c, 0x1e];
        let font_url = format!(
            "data:font/ttf;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(font)
        );
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([40, 50, 60, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let png_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        let css = format!(
            r#"@font-face {{ font-family: 'HashOnce'; src: url("{font_url}"); }}
:root {{ --font-primary: 'HashOnce'; }}
.bg_Fd0FEH {{ background-image: url("{png_url}"); }}"#
        );
        let font_path = cached_font_path(&font_url).unwrap();
        let _font_file = RemoveOnDrop(font_path.clone());
        let _png_file = RemoveOnDrop(cached_bg_path(&png_url).unwrap());
        let _guard = TestQuickCssGuard::install(&css);
        let frame = || {
            let _ = take_pending_fetches(Theme::Darker);
            let fonts = take_unregistered_font_bytes(Theme::Darker).0;
            assert!(has_font_faces_for(Theme::Darker, "HashOnce"));
            assert!(backdrop_image(Theme::Darker).is_some());
            fonts
        };
        // The first frames register the font, here or in another test's window that draws while the theme is on.
        let registered: Vec<Vec<u8>> = (0..3).flat_map(|_| frame()).collect();
        assert!(registered.is_empty() || registered == [font.to_vec()]);
        assert!(lock_rt().registered_font_paths.contains(&font_path));
        // Three frames that no compile came between: a window drawing on another base theme compiles again, and a
        // compile works out each file's place once.
        let hashes = (0..20)
            .find_map(|_| {
                let compiled = ensure_compiled_locked(&mut lock_rt(), Theme::Darker);
                URL_HASHES.with(|count| count.set(0));
                for _ in 0..3 {
                    assert!(frame().is_empty());
                }
                let hashes = URL_HASHES.with(std::cell::Cell::get);
                Arc::ptr_eq(&compiled, &ensure_compiled_locked(&mut lock_rt(), Theme::Darker)).then_some(hashes)
            })
            .expect("three frames without a compile between them");
        assert_eq!(hashes, 0);
        lock_rt().registered_font_paths.remove(&font_path);
    }

    /// The stylesheet fetches the compile asks for, read before another test's window that draws while the theme is
    /// on can hand them out.
    fn queued_urls() -> Vec<String> {
        let mut rt = lock_rt();
        ensure_compiled_locked(&mut rt, Theme::Darker);
        rt.compiled
            .as_ref()
            .map(|c| c.pending_fetches.iter().map(|fetch| fetch.url.clone()).collect())
            .unwrap_or_default()
    }

    /// Imports not fetched yet each count as a sheet of the largest size, so a theme with hundreds of them asks for
    /// no more at once than the budget holds; the rest wait until those land.
    #[test]
    fn a_theme_with_hundreds_of_imports_fetches_no_more_than_the_budget_holds() {
        let url = |i: usize| format!("https://example.org/import-budget-{}-{i}.css", std::process::id());
        let css: String = (0..MAX_IMPORTS_TOTAL)
            .map(|i| format!("@import url(\"{}\");\n", url(i)))
            .collect();
        let _guard = TestQuickCssGuard::install(&css);
        let budget = (MAX_IMPORTED_CSS_BYTES - css.len()) / MAX_CSS_BYTES;
        assert!(budget < MAX_QUEUED_CSS_FETCHES);
        assert_eq!(queued_urls(), (0..budget).map(url).collect::<Vec<_>>());
    }

    /// Imports held back by the budget are fetched as the earlier ones land or fail, a few per compile.
    #[test]
    fn imports_held_back_are_fetched_as_earlier_ones_land_or_fail() {
        let url = |i: usize| format!("https://example.org/import-rounds-{}-{i}.css", std::process::id());
        let _files: Vec<RemoveOnDrop> = (0..2).map(|i| RemoveOnDrop(cached_css_path(&url(i)).unwrap())).collect();
        let css: String = (0..8).map(|i| format!("@import url(\"{}\");\n", url(i))).collect();
        let _guard = TestQuickCssGuard::install(&css);
        let land = |i: usize, sheet: Option<&str>| {
            let key = format!("theme:css:{}", url(i));
            assert!(handle_fetched_bytes(&key, sheet.map(str::as_bytes), sheet.is_none().then_some("unreachable")));
        };
        assert_eq!(queued_urls(), (0..3).map(url).collect::<Vec<_>>());
        // Two land and one fails: the next compile asks for the next three.
        land(0, Some(":root { --round-0: 1px; }"));
        land(1, Some(":root { --round-1: 1px; }"));
        land(2, None);
        assert_eq!(queued_urls(), (3..6).map(url).collect::<Vec<_>>());
        // All three fail: the last two are asked for all the same.
        for i in 3..6 {
            land(i, None);
        }
        assert_eq!(queued_urls(), (6..8).map(url).collect::<Vec<_>>());
    }

    /// Sheets that land before the next compile are applied by that one compile, not one compile each.
    #[test]
    fn sheets_that_land_together_start_one_generation() {
        let url = |i: usize| format!("https://example.org/landing-together-{}-{i}.css", std::process::id());
        let _files: Vec<RemoveOnDrop> = (0..2).map(|i| RemoveOnDrop(cached_css_path(&url(i)).unwrap())).collect();
        let css = format!("@import url(\"{}\");\n@import url(\"{}\");", url(0), url(1));
        let _guard = TestQuickCssGuard::install(&css);
        assert_eq!(queued_urls(), [url(0), url(1)]);
        // Both land and the next compile runs in one hold of the lock, so no other test's window compiles between.
        let mut rt = lock_rt();
        let before = generation();
        for i in 0..2 {
            let sheet = format!(":root {{ --landed-{i}: #00000{i}; }}");
            let key = format!("theme:css:{}", url(i));
            assert!(handle_fetched_bytes_locked(&mut rt, &key, Some(sheet.as_bytes()), None));
        }
        let vars = ensure_compiled_locked(&mut rt, Theme::Darker).vars.clone();
        let started = generation() - before;
        drop(rt);
        assert_eq!(started, 1);
        assert!(vars.contains_key("--landed-0") && vars.contains_key("--landed-1"));
    }

    #[test]
    fn imports_past_thirty_two_load_and_a_sheet_past_the_budget_is_left_out_without_a_refetch() {
        let url = |i: usize| format!("https://example.org/import-walk-{i}.css");
        let mut written = Vec::new();
        let mut css = String::new();
        for i in 0..40 {
            let path = cached_css_path(&url(i)).unwrap();
            write_atomic(&path, format!(":root {{ --import-walk-{i}: #0000{i:02x}; }}").as_bytes())
                .unwrap();
            written.push(path);
            css.push_str(&format!("@import url(\"{}\");\n", url(i)));
        }
        let huge_url = "https://example.org/import-walk-huge.css";
        let huge = cached_css_path(huge_url).unwrap();
        let mut body = ":root { --import-walk-huge: #123456; }\n/*".to_owned();
        body.push_str(&"x".repeat(MAX_IMPORTED_CSS_BYTES));
        body.push_str("*/");
        write_atomic(&huge, body.as_bytes()).unwrap();
        written.push(huge);
        css.push_str(&format!("@import url(\"{huge_url}\");\n"));
        {
            let _guard = TestQuickCssGuard::install(&css);
            let vars = ensure_compiled_locked(&mut lock_rt(), Theme::Darker).vars.clone();
            assert!(vars.contains_key("--import-walk-0"));
            assert!(vars.contains_key("--import-walk-39"));
            assert!(!vars.contains_key("--import-walk-huge"));
            assert!(take_pending_fetches(Theme::Darker).is_empty());
        }
        for path in written {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_fetched_sheet_larger_than_two_mebibytes_is_kept() {
        let url = "https://example.org/large-emoji-sheet.css";
        let path = cached_css_path(url).unwrap();
        let _ = std::fs::remove_file(&path);
        let mut sheet = ":root { --large-sheet: #123456; }\n/*".to_owned();
        sheet.push_str(&"x".repeat(3 * 1024 * 1024));
        sheet.push_str("*/");
        {
            let _guard = TestQuickCssGuard::install(&format!("@import url(\"{url}\");"));
            assert!(handle_fetched_bytes(&format!("theme:css:{url}"), Some(sheet.as_bytes()), None));
            assert!(!lock_rt().failed_urls.contains_key(url));
            let vars = ensure_compiled_locked(&mut lock_rt(), Theme::Darker).vars.clone();
            assert_eq!(vars.get("--large-sheet").map(String::as_str), Some("#123456"));
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn data_urls_decode_like_a_browser() {
        assert_eq!(
            data_url_bytes("data:font/ttf;base64,AA EA\nAA").as_deref(),
            Some(&[0x00, 0x01, 0x00, 0x00][..])
        );
        assert_eq!(data_url_bytes("data:font/ttf,AAEAAA"), None);
        assert_eq!(data_url_bytes("https://example.org/a.ttf"), None);
        assert!(is_theme_asset_url("DATA:font/ttf;base64,AAEAAA"));
        assert!(!is_theme_asset_url("file:///font.ttf"));
    }

    #[test]
    fn family_font_wait_is_bounded_and_orders_basic_latin_first() {
        let mk = |url: &str, weight: u16, italic: bool, latin: bool| FontFaceSpec {
            family: "Demo".to_owned(),
            url: url.to_owned(),
            weight,
            italic,
            covers_basic_latin: latin,
        };
        let faces = vec![
            mk("https://example.org/cyrillic.woff2", 400, false, false),
            mk("https://example.org/italic.woff2", 400, true, true),
            mk("https://example.org/latin.woff2", 400, false, true),
            mk("https://example.org/bold-ext.woff2", 700, false, false),
        ];
        let t0 = Instant::now();

        // While one face is still downloading and within the wait bound, hold registration.
        let cached_subset = |f: &FontFaceSpec| f.url != "https://example.org/bold-ext.woff2";
        let d0 = select_ready_family_faces(&faces, |_| false, cached_subset, None, t0);
        assert_eq!(
            d0,
            FamilyFontReady::Wait {
                started: t0,
                remaining: FONT_FAMILY_WAIT_TIMEOUT,
            }
        );

        let d1 = select_ready_family_faces(
            &faces,
            |_| false,
            cached_subset,
            Some(t0),
            t0 + Duration::from_secs(1),
        );
        assert_eq!(
            d1,
            FamilyFontReady::Wait {
                started: t0,
                remaining: FONT_FAMILY_WAIT_TIMEOUT - Duration::from_secs(1),
            }
        );

        // Once the bound elapses, emit what has arrived with Basic Latin upright first, then italic,
        // then non-Latin subsets.
        let d2 = select_ready_family_faces(
            &faces,
            |_| false,
            cached_subset,
            Some(t0),
            t0 + FONT_FAMILY_WAIT_TIMEOUT,
        );
        let FamilyFontReady::Ready {
            faces: ready,
            still_pending,
        } = d2
        else {
            panic!("expected Ready after wait timeout");
        };
        assert!(still_pending);
        let urls: Vec<&str> = ready.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.org/latin.woff2",
                "https://example.org/italic.woff2",
                "https://example.org/cyrillic.woff2",
            ]
        );

        // When the slow face either fails or finishes, the family is no longer pending.
        let d3 = select_ready_family_faces(
            &faces,
            |f: &FontFaceSpec| f.url == "https://example.org/bold-ext.woff2",
            cached_subset,
            Some(t0),
            t0 + Duration::from_millis(100),
        );
        assert!(matches!(
            d3,
            FamilyFontReady::Ready {
                still_pending: false,
                ..
            }
        ));
    }

    fn minimal_woff1_bytes() -> Vec<u8> {
        // Minimal valid WOFF1 container with 1 uncompressed 4-byte SFNT table (`head`).
        let table_data = [0x01u8, 0x02, 0x03, 0x04];
        let header_len: u32 = 44;
        let dir_len: u32 = 20;
        let data_offset = header_len + dir_len;
        let total_woff_len = data_offset + table_data.len() as u32;
        let total_sfnt_size: u32 = 12 + 16 + table_data.len() as u32;
        let mut buf = Vec::with_capacity(total_woff_len as usize);
        buf.extend_from_slice(b"wOFF");
        buf.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // flavor (TrueType)
        buf.extend_from_slice(&total_woff_len.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // numTables
        buf.extend_from_slice(&0u16.to_be_bytes()); // reserved
        buf.extend_from_slice(&total_sfnt_size.to_be_bytes());
        buf.extend_from_slice(&1u16.to_be_bytes()); // majorVersion
        buf.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaOffset
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaLength
        buf.extend_from_slice(&0u32.to_be_bytes()); // metaOrigLength
        buf.extend_from_slice(&0u32.to_be_bytes()); // privOffset
        buf.extend_from_slice(&0u32.to_be_bytes()); // privLength
        // TableDirectoryEntry (20 bytes)
        buf.extend_from_slice(b"head");
        buf.extend_from_slice(&data_offset.to_be_bytes());
        buf.extend_from_slice(&(table_data.len() as u32).to_be_bytes()); // compLength
        buf.extend_from_slice(&(table_data.len() as u32).to_be_bytes()); // origLength
        buf.extend_from_slice(&0x0102_0304u32.to_be_bytes()); // origChecksum
        buf.extend_from_slice(&table_data);
        buf
    }

    #[test]
    fn decode_font_bytes_handles_woff1_sfnt_and_rejects_invalid_data() {
        let woff1 = minimal_woff1_bytes();
        let sfnt = decode_font_bytes(&woff1).expect("WOFF1 should decompress to SFNT");
        assert_eq!(&sfnt[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(decode_font_bytes(&sfnt).as_deref(), Some(sfnt.as_slice()));
        assert!(decode_font_bytes(b"<!doctype html><html>404</html>").is_none());
        assert!(decode_font_bytes(b"wOFFtruncated").is_none());
        // One table that claims 4 GB.
        let mut huge = minimal_woff1_bytes();
        huge[44 + 12..44 + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(decode_font_bytes(&huge).is_none());
        assert!(decode_font_bytes(b"wOF2truncated").is_none());
    }

    #[test]
    fn cached_woff1_is_healed_and_corrupt_cache_is_rejected() {
        let woff_url = "https://example.org/test-woff1-cached.woff";
        let bad_url = "https://example.org/test-woff1-corrupt.woff";
        let css = format!(
            r#"
@font-face {{ font-family: 'TestWoff1'; src: url('{woff_url}') format('woff'); }}
@font-face {{ font-family: 'TestCorrupt'; src: url('{bad_url}') format('woff'); }}
"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        let woff_path = cached_font_path(woff_url).expect("woff cache path");
        let bad_path = cached_font_path(bad_url).expect("bad cache path");
        let _ = write_atomic(&woff_path, &minimal_woff1_bytes());
        let _ = write_atomic(&bad_path, b"not a font");

        let (fonts, _) = take_unregistered_font_bytes(Theme::Darker);
        assert_eq!(fonts.len(), 1);
        assert_eq!(&fonts[0][..4], &[0x00, 0x01, 0x00, 0x00]);

        let healed = std::fs::read(&woff_path).expect("healed file");
        assert_eq!(&healed[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert!(!bad_path.exists());
        assert!(!has_font_faces_for(Theme::Darker, "TestCorrupt"));

        let _ = std::fs::remove_file(&woff_path);
    }

    #[test]
    fn fetched_woff1_is_decompressed_and_invalid_font_is_marked_failed() {
        let woff_url = "https://example.org/test-woff1-fetched.woff";
        let bad_url = "https://example.org/test-woff1-fetched-404.woff";
        let css = format!(
            r#"
@font-face {{ font-family: 'FetchedWoff1'; src: url('{woff_url}') format('woff'); }}
@font-face {{ font-family: 'FetchedBad'; src: url('{bad_url}') format('woff'); }}
"#
        );
        let _guard = TestQuickCssGuard::install(&css);
        let woff_path = cached_font_path(woff_url).expect("woff cache path");
        let bad_path = cached_font_path(bad_url).expect("bad cache path");
        let _ = std::fs::remove_file(&woff_path);
        let _ = std::fs::remove_file(&bad_path);

        assert!(handle_fetched_bytes(
            &format!("theme:font:{woff_url}"),
            Some(&minimal_woff1_bytes()),
            None,
        ));
        assert!(handle_fetched_bytes(
            &format!("theme:font:{bad_url}"),
            Some(b"<!doctype html>404"),
            None,
        ));

        let stored = std::fs::read(&woff_path).expect("decoded SFNT should be cached");
        assert_eq!(&stored[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert!(!bad_path.exists());
        assert!(has_font_faces_for(Theme::Darker, "FetchedWoff1"));
        assert!(!has_font_faces_for(Theme::Darker, "FetchedBad"));

        let _ = std::fs::remove_file(&woff_path);
    }
}
