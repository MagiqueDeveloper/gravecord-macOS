//! BetterDiscord / Vencord `.theme.css`, Online Theme Links, QuickCSS, Theme Store,
//! custom fonts (`@font-face` / Google Fonts), and wallpaper/gradient backdrop runtime.
//!
//! When no local theme, online theme URL, or QuickCSS is active, `color_override()` short-circuits
//! on a single relaxed `AtomicBool` load (zero per-frame overhead, zero extra RAM).

use dc_themes::{
    FontFaceSpec, GradientSpec, ResolvedTheme, ThemeBackground, ThemeDiagnostics, ThemeLayout,
    ThemeMeta, compile_stylesheets, extract_imports, parse_meta,
};
use dc_tokens::Theme;
use gpui::{RenderImage, Rgba, rgba};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

const STORAGE_KEY: &str = "custom_themes";
const MAX_IMPORT_DEPTH: usize = 4;
const MAX_IMPORTS_TOTAL: usize = 32;
const MAX_CSS_BYTES: usize = 2 * 1024 * 1024;
const MAX_FONT_BYTES: usize = 8 * 1024 * 1024;
const MAX_BG_BYTES: usize = 12 * 1024 * 1024;

pub const BETTERDISCORD_STORE_URL: &str = "https://api.betterdiscord.app/v3/store/themes";

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HAS_BACKDROP: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(1);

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
}

struct BackdropCache {
    key: String,
    image: Arc<RenderImage>,
}

struct ThemeRuntime {
    config: ThemesConfig,
    loaded_from_storage: bool,
    local_themes: Vec<LocalTheme>,
    local_fingerprint: u64,
    compiled: Option<CompiledCache>,
    in_flight: HashSet<String>,
    failed_urls: HashMap<String, String>,
    registered_font_paths: HashSet<PathBuf>,
    backdrop_cache: Option<BackdropCache>,
    store_catalog: Option<Arc<[StoreEntry]>>,
    store_loading: bool,
    store_error: Option<String>,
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
            registered_font_paths: HashSet::new(),
            backdrop_cache: None,
            store_catalog: None,
            store_loading: false,
            store_error: None,
        }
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

fn url_hash(url: &str) -> String {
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
    GENERATION.fetch_add(1, Ordering::Relaxed);
    sync_flags_locked(rt);
}

fn sync_flags_locked(rt: &ThemeRuntime) {
    let active = rt.config.has_any_active();
    ACTIVE.store(active, Ordering::Relaxed);
    if !active {
        HAS_BACKDROP.store(false, Ordering::Relaxed);
    }
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn has_backdrop() -> bool {
    ACTIVE.load(Ordering::Relaxed) && HAS_BACKDROP.load(Ordering::Relaxed)
}

pub fn config_snapshot() -> ThemesConfig {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    rt.config.clone()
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

pub fn toggle_local_theme(filename: &str, enable: bool) {
    let mut rt = lock_rt();
    ensure_loaded_locked(&mut rt);
    if enable {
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
        "Choose a CSS file up to 8 MB."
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
        "No CSS rules or imports found."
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
        "This file already exists. Manage it in Installed."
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
            let meta = std::fs::read_to_string(&path)
                .map(|css| parse_meta(&css, fallback))
                .unwrap_or_else(|_| ThemeMeta {
                    name: fallback.to_owned(),
                    ..Default::default()
                });
            list.push(LocalTheme {
                filename: name.to_owned(),
                path,
                meta,
                enabled,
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

fn collect_with_imports(
    css: String,
    source_url: Option<&str>,
    depth: usize,
    visited: &mut HashSet<String>,
    out_sources: &mut Vec<String>,
    pending: &mut Vec<PendingFetch>,
    failed: &HashMap<String, String>,
) {
    if depth < MAX_IMPORT_DEPTH && visited.len() < MAX_IMPORTS_TOTAL {
        for raw_imp in extract_imports(&css) {
            if visited.len() >= MAX_IMPORTS_TOTAL {
                break;
            }
            let Some(abs_url) = resolve_import_url(&raw_imp, source_url) else {
                continue;
            };
            if !visited.insert(abs_url.clone()) {
                continue;
            }
            if let Some(path) = cached_css_path(&abs_url)
                && let Ok(imported_css) = std::fs::read_to_string(&path)
            {
                collect_with_imports(
                    imported_css,
                    Some(&abs_url),
                    depth + 1,
                    visited,
                    out_sources,
                    pending,
                    failed,
                );
            } else if !failed.contains_key(&abs_url) {
                pending.push(PendingFetch {
                    kind: FetchKind::Css,
                    url: abs_url,
                });
            }
        }
    }
    out_sources.push(css);
}

fn ensure_compiled_locked(rt: &mut ThemeRuntime, base_theme: Theme) -> Arc<ResolvedTheme> {
    ensure_loaded_locked(rt);
    let current_gen = GENERATION.load(Ordering::Relaxed);
    if let Some(cache) = &rt.compiled
        && cache.generation == current_gen
        && cache.base_theme == base_theme
    {
        return cache.resolved.clone();
    }

    let mut sources: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut pending: Vec<PendingFetch> = Vec::new();

    if rt.config.enabled {
        // 1. Enabled local `.theme.css` files in user order
        if let Some(dir) = themes_dir() {
            for filename in &rt.config.enabled_files {
                let path = dir.join(filename);
                if let Ok(css) = std::fs::read_to_string(&path) {
                    collect_with_imports(
                        css,
                        None,
                        0,
                        &mut visited,
                        &mut sources,
                        &mut pending,
                        &rt.failed_urls,
                    );
                }
            }
        }

        // 2. Online Theme Links (Vencord-style remote URLs)
        for url in &rt.config.online_urls {
            if !is_safe_https_url(url) || !visited.insert(url.clone()) {
                continue;
            }
            if let Some(path) = cached_css_path(url)
                && let Ok(css) = std::fs::read_to_string(&path)
            {
                collect_with_imports(
                    css,
                    Some(url),
                    0,
                    &mut visited,
                    &mut sources,
                    &mut pending,
                    &rt.failed_urls,
                );
            } else if !rt.failed_urls.contains_key(url) {
                pending.push(PendingFetch {
                    kind: FetchKind::Css,
                    url: url.clone(),
                });
            }
        }

        // 3. QuickCSS (always last so it overrides any enabled theme!)
        if rt.config.quick_css_enabled && !rt.config.quick_css.trim().is_empty() {
            collect_with_imports(
                rt.config.quick_css.clone(),
                None,
                0,
                &mut visited,
                &mut sources,
                &mut pending,
                &rt.failed_urls,
            );
        }
    }

    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let resolved = Arc::new(compile_stylesheets(&refs, base_theme));

    // Queue missing `@font-face` files (Phase 4) and wallpaper images (Phase 5)
    for face in &resolved.font_faces {
        if is_safe_https_url(&face.url)
            && !rt.failed_urls.contains_key(&face.url)
            && cached_font_path(&face.url).is_some_and(|p| !p.is_file())
        {
            pending.push(PendingFetch {
                kind: FetchKind::Font,
                url: face.url.clone(),
            });
        }
    }
    let tile_url = match &resolved.home_fill {
        Some(dc_themes::parser::HomeFill::Image { url, .. }) if home_image_url(url) => Some(url),
        _ => None,
    };
    for img_url in resolved.background.image_url.iter().chain(tile_url) {
        if is_safe_https_url(img_url)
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
        server_list: dc_themes::layout::HorizontalServerList::resolve(
            &resolved.vars,
            resolved
                .diagnostics
                .import_urls
                .iter()
                .chain(rt.config.online_urls.iter().filter(|_| rt.config.enabled))
                .map(String::as_str),
        ),
        pending_fetches: pending,
    });
    resolved
}

/// Fast-path color override consulted by `ui::color(name)` on every styled element.
pub fn color_override(name: &str, base_theme: Theme) -> Option<Rgba> {
    if !ACTIVE.load(Ordering::Relaxed) {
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

/// Active UI font override from CSS themes (`--font-primary`, `--font`, `body { font-family }`).
pub fn active_ui_font(base_theme: Theme) -> Option<String> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.ui_font.clone()
}

/// Active code/monospace font override from CSS themes (`--font-code`, `--code-font`).
pub fn active_code_font(base_theme: Theme) -> Option<String> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    resolved.code_font.clone()
}

/// Active wallpaper/gradient backdrop specification for `theme_backdrop`.
pub fn active_background(base_theme: Theme) -> Option<ThemeBackground> {
    if !ACTIVE.load(Ordering::Relaxed) {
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
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme).layout
}

pub(crate) fn horizontal_server_list(
    base_theme: Theme,
) -> Option<dc_themes::layout::HorizontalServerList> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    ensure_compiled_locked(&mut rt, base_theme);
    rt.compiled.as_ref()?.server_list
}

fn panel_fill<T>(base_theme: Theme, get: impl FnOnce(&PanelFills) -> Option<T>) -> Option<T> {
    if !ACTIVE.load(Ordering::Relaxed) {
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
    if !ACTIVE.load(Ordering::Relaxed) {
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
        let key = item.request_key();
        if rt.in_flight.insert(key) {
            to_send.push(item);
        }
    }
    to_send
}

/// Returns any cached `@font-face` files that haven't been registered into GPUI's `text_system` yet.
pub fn take_unregistered_font_bytes(base_theme: Theme) -> Vec<Vec<u8>> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    let faces: Vec<FontFaceSpec> = resolved.font_faces.clone();
    let mut out = Vec::new();
    for face in faces {
        let Some(path) = cached_font_path(&face.url) else {
            continue;
        };
        if !path.is_file() || rt.registered_font_paths.contains(&path) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path)
            && !bytes.is_empty()
        {
            rt.registered_font_paths.insert(path);
            out.push(bytes);
        }
    }
    out
}

/// Handles a completed `Request::PluginFetchBytes` response for `theme:css:`, `theme:font:`, or `theme:bg:`.
/// Returns `Ok(true)` if the key belonged to themes and updated state, `Ok(false)` if not a theme key.
pub fn handle_fetched_bytes(key: &str, bytes: Option<&[u8]>, err: Option<&str>) -> bool {
    let (kind, url) = if let Some(u) = key.strip_prefix("theme:css:") {
        (FetchKind::Css, u)
    } else if let Some(u) = key.strip_prefix("theme:font:") {
        (FetchKind::Font, u)
    } else if let Some(u) = key.strip_prefix("theme:bg:") {
        (FetchKind::Background, u)
    } else {
        return false;
    };

    let mut rt = lock_rt();
    rt.in_flight.remove(key);

    let Some(data) = bytes.filter(|b| !b.is_empty()) else {
        rt.failed_urls.insert(
            url.to_owned(),
            err.unwrap_or("Failed to fetch theme asset").to_owned(),
        );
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
                bump_generation_locked(&mut rt);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), "CSS file invalid or too large".to_owned());
            }
        }
        FetchKind::Font => {
            if data.len() <= MAX_FONT_BYTES
                && let Some(path) = cached_font_path(url)
            {
                // Decompress WOFF2 (`wOF2` magic) to TTF/OTF for DirectWrite / GPUI
                let decoded = if data.starts_with(b"wOF2") {
                    wuff::decompress_woff2(data).ok()
                } else {
                    Some(data.to_vec())
                };
                if let Some(font_bytes) = decoded
                    && !font_bytes.is_empty()
                    && write_atomic(&path, &font_bytes).is_ok()
                {
                    rt.failed_urls.remove(url);
                    bump_generation_locked(&mut rt);
                } else {
                    rt.failed_urls
                        .insert(url.to_owned(), "Font decode failed".to_owned());
                }
            }
        }
        FetchKind::Background => {
            if data.len() <= MAX_BG_BYTES
                && let Some(path) = cached_bg_path(url)
                && write_atomic(&path, data).is_ok()
            {
                rt.failed_urls.remove(url);
                rt.backdrop_cache = None;
                bump_generation_locked(&mut rt);
            } else {
                rt.failed_urls
                    .insert(url.to_owned(), "Background image too large".to_owned());
            }
        }
    }
    true
}

/// Builds or returns the cached `RenderImage` for the active CSS wallpaper or `linear-gradient(...)`.
pub fn backdrop_image(base_theme: Theme) -> Option<(Arc<RenderImage>, ThemeBackground)> {
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let mut rt = lock_rt();
    let resolved = ensure_compiled_locked(&mut rt, base_theme);
    let bg = resolved.background.clone();
    if !bg.is_active() {
        return None;
    }

    let blur_key = (bg.blur_px * 10.0).round() as i32;
    let cache_key = if let Some(ref url) = bg.image_url {
        format!("img:{url}:b{blur_key}")
    } else {
        let grad = bg.gradient.as_ref()?;
        format!("grad:{:.1}:{:?}", grad.angle_deg, grad.stops)
    };

    if let Some(cache) = &rt.backdrop_cache
        && cache.key == cache_key
    {
        return Some((cache.image.clone(), bg));
    }

    let rendered = if let Some(ref url) = bg.image_url {
        let path = cached_bg_path(url)?;
        let bytes = std::fs::read(&path).ok()?;
        build_wallpaper_render_image(&bytes, bg.blur_px)?
    } else {
        let grad = bg.gradient.as_ref()?;
        build_gradient_render_image::<256>(grad)?
    };

    rt.backdrop_cache = Some(BackdropCache {
        key: cache_key,
        image: rendered.clone(),
    });
    Some((rendered, bg))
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

fn build_wallpaper_render_image(bytes: &[u8], blur_px: f32) -> Option<Arc<RenderImage>> {
    let img = image::load_from_memory(bytes).ok()?;
    // Keep GPU/RAM footprint lean: cap wallpaper to 1920x1080
    let img = if img.width() > 1920 || img.height() > 1080 {
        img.resize(1920, 1080, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let mut rgba = img.to_rgba8();
    if blur_px > 0.5 {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
