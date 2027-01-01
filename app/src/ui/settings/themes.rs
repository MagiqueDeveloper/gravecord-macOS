//! Settings -> Themes page (Local `.theme.css`, Theme Store, Online Theme Links, QuickCSS)
//! and runtime hooks for remote `@import`/font/wallpaper fetches, hot-reload, and font registration.

use super::client_theme::solid;
use super::{color, render};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::themes::{self, StoreEntry};
use crate::ui::{MONO, Root, editor_style, icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use serde_json::Value;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

mod custom;
mod preview;
mod store;

#[cfg(target_os = "windows")]
fn material_supported(material: themes::BackgroundMaterial) -> bool {
    use std::sync::OnceLock;
    use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    static BUILD: OnceLock<u32> = OnceLock::new();
    let build = *BUILD.get_or_init(|| {
        if std::env::var("GPUI_DISABLE_DIRECT_COMPOSITION").is_ok_and(|v| v == "1" || v == "true") {
            return 0;
        }
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: the initialized structure has the size and lifetime RtlGetVersion requires.
        if unsafe { windows::Wdk::System::SystemServices::RtlGetVersion(&mut info) }.is_ok() {
            info.dwBuildNumber
        } else {
            0
        }
    });
    match material {
        Opaque => true,
        Acrylic => build >= 17763,
        Mica => build >= 22621,
    }
}

#[cfg(target_os = "windows")]
fn native_handle(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _))
}

/// Gives a window that is dark whatever the theme is a dark title bar. Windows draws the bar in the colors of its own
/// mode otherwise, white over a call.
pub(in crate::ui) fn dark_title_bar(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
        let Some(hwnd) = native_handle(window) else {
            return;
        };
        let value = windows::core::BOOL::from(true);
        // SAFETY: the handle belongs to this live window and the typed value remains alive for the synchronous DWM call.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&value).cast(),
                size_of_val(&value) as u32,
            )
        };
    }
    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

#[cfg(target_os = "windows")]
fn clear_mica(window: &Window) {
    use windows::Win32::Graphics::Dwm::{DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_NONE, DwmSetWindowAttribute};
    let Some(hwnd) = native_handle(window) else {
        return;
    };
    // The GPUI Opaque and Blurred paths change the accent policy only.
    // SAFETY: the handle belongs to this live window and the typed value
    // remains alive for the synchronous DWM call.
    let value = DWMSBT_NONE;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&value).cast(),
            size_of_val(&value) as u32,
        )
    };
}

// GPUI extends the client into the caption. With a translucent frame Windows can
// still paint its own buttons under ours. Keep WS_BORDER: removing both halves
// of WS_CAPTION changes the client insets, even on a maximized window.
#[cfg(target_os = "windows")]
fn glass_style(style: u32, glass: bool) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{WS_BORDER, WS_DLGFRAME, WS_THICKFRAME};
    let required = WS_BORDER.0 | WS_THICKFRAME.0;
    if style & required != required {
        return None;
    }
    let next = if glass {
        style & !WS_DLGFRAME.0
    } else {
        style | WS_DLGFRAME.0
    };
    (next != style).then_some(next)
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MaterialPlan {
    next: themes::BackgroundMaterial,
    clear_mica: bool,
    clear_acrylic_first: bool,
    apply_appearance: bool,
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptionAction {
    /// Fullscreen or non-standard window style: leave styles and tracked state alone.
    Ignore,
    /// Window already matches desired glass caption state: mark settled with no Win32 writes.
    Settle(bool),
    /// Write the new `GWL_STYLE` and refresh the frame; mark settled if `SetWindowLongW` succeeds.
    Update { next_style: u32, glass: bool },
}

#[cfg(target_os = "windows")]
fn caption_action(style: u32, glass: bool, is_fullscreen: bool) -> CaptionAction {
    use windows::Win32::UI::WindowsAndMessaging::{WS_BORDER, WS_THICKFRAME};
    let required = WS_BORDER.0 | WS_THICKFRAME.0;
    if is_fullscreen || style & required != required {
        return CaptionAction::Ignore;
    }
    match glass_style(style, glass) {
        Some(next_style) => CaptionAction::Update { next_style, glass },
        None => CaptionAction::Settle(glass),
    }
}

/// Per-HWND backdrop and caption state. Kept with the window rather than `Root` so switching accounts,
/// adding an account, or logging out onto the login screen reuses the real window state on the same HWND.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowSurfaceState {
    material: themes::BackgroundMaterial,
    suppressed_caption: bool,
    caption_sync_queued: bool,
}

#[cfg(target_os = "windows")]
impl WindowSurfaceState {
    fn wants_glass(&self) -> bool {
        self.material != themes::BackgroundMaterial::Opaque
    }

    fn sync_material(
        &mut self,
        translucent: bool,
        configured: themes::BackgroundMaterial,
        supported: bool,
    ) -> MaterialPlan {
        use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        let next = if translucent && configured != Opaque && supported {
            configured
        } else {
            Opaque
        };
        if self.material == next {
            return MaterialPlan {
                next,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            };
        }
        let prev = self.material;
        self.material = next;
        MaterialPlan {
            next,
            clear_mica: prev == Mica,
            clear_acrylic_first: prev == Acrylic && next == Mica,
            apply_appearance: true,
        }
    }

    fn queue_caption_sync(&mut self, is_fullscreen: bool) -> bool {
        if is_fullscreen
            || self.caption_sync_queued
            || self.wants_glass() == self.suppressed_caption
        {
            return false;
        }
        self.caption_sync_queued = true;
        true
    }

    fn finish_caption_sync(&mut self, action: CaptionAction, style_written: bool) {
        self.caption_sync_queued = false;
        match action {
            CaptionAction::Ignore => {}
            CaptionAction::Settle(glass) => self.suppressed_caption = glass,
            CaptionAction::Update { glass, .. } if style_written => {
                self.suppressed_caption = glass;
            }
            CaptionAction::Update { .. } => {}
        }
    }
}

#[cfg(target_os = "windows")]
thread_local! {
    static WINDOW_SURFACES: RefCell<std::collections::HashMap<usize, WindowSurfaceState>> =
        RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "windows")]
fn sync_window_material_for_window(window: &Window, translucent: bool) -> bool {
    use gpui::WindowBackgroundAppearance as Appearance;
    use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
    let Some(hwnd) = native_handle(window) else {
        return false;
    };
    let key = hwnd.0 as usize;
    let configured = if translucent {
        themes::background_material()
    } else {
        Opaque
    };
    let supported = configured != Opaque && material_supported(configured);
    let plan = WINDOW_SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        let state = surfaces.entry(key).or_default();
        state.sync_material(translucent, configured, supported)
    });
    if plan.apply_appearance {
        if plan.clear_mica {
            clear_mica(window);
        }
        if plan.clear_acrylic_first {
            window.set_background_appearance(Appearance::Opaque);
        }
        window.set_background_appearance(match plan.next {
            Opaque => Appearance::Opaque,
            Acrylic => Appearance::Blurred,
            Mica => Appearance::MicaBackdrop,
        });
    }
    plan.next != Opaque
}

#[cfg(target_os = "windows")]
fn sync_glass_caption_for_window(window: &Window, cx: &mut gpui::App) {
    let Some(hwnd) = native_handle(window) else {
        return;
    };
    let key = hwnd.0 as usize;
    let should_defer = WINDOW_SURFACES.with(|surfaces| {
        let mut surfaces = surfaces.borrow_mut();
        let state = surfaces.entry(key).or_default();
        state.queue_caption_sync(window.is_fullscreen())
    });
    if !should_defer {
        return;
    }
    // Applying a frame change can synchronously send a resize. Do it outside
    // the render pass and never modify GPUI's temporary fullscreen styles.
    window.defer(cx, move |window, _| {
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_NOZORDER, SetWindowLongW, SetWindowPos,
        };
        let Some(hwnd) = native_handle(window) else {
            WINDOW_SURFACES.with(|surfaces| {
                if let Some(state) = surfaces.borrow_mut().get_mut(&key) {
                    state.finish_caption_sync(CaptionAction::Ignore, false);
                }
            });
            return;
        };
        let is_fullscreen = window.is_fullscreen();
        let glass = WINDOW_SURFACES.with(|surfaces| {
            surfaces
                .borrow()
                .get(&key)
                .is_some_and(WindowSurfaceState::wants_glass)
        });
        let action = if is_fullscreen {
            CaptionAction::Ignore
        } else {
            // SAFETY: synchronous style access for our live main window on its UI thread.
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            caption_action(style, glass, false)
        };
        let style_written = match action {
            CaptionAction::Update { next_style, .. } => {
                // SAFETY: modify one style bit only. The original style is nonzero.
                unsafe { SetWindowLongW(hwnd, GWL_STYLE, next_style as i32) != 0 }
            }
            CaptionAction::Ignore | CaptionAction::Settle(_) => false,
        };
        WINDOW_SURFACES.with(|surfaces| {
            let mut surfaces = surfaces.borrow_mut();
            let state = surfaces.entry(key).or_default();
            state.finish_caption_sync(action, style_written);
        });
        if style_written {
            // SAFETY: refresh the same frame without moving, resizing or activating it.
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER;
            let _ = unsafe { SetWindowPos(hwnd, None, 0, 0, 0, 0, flags) };
        }
    });
}

/// Restores an opaque backdrop and standard caption style on screens without a `Root` (such as the login screen).
#[cfg(target_os = "windows")]
pub(in crate::ui) fn sync_opaque_window(window: &Window, cx: &mut gpui::App) {
    sync_window_material_for_window(window, false);
    sync_glass_caption_for_window(window, cx);
}

#[cfg(target_os = "windows")]
impl Root {
    pub(in crate::ui) fn sync_glass_caption(&self, window: &Window, cx: &mut Context<Self>) {
        sync_glass_caption_for_window(window, cx);
    }

    fn sync_window_material(&mut self, window: &Window, translucent: bool) -> bool {
        sync_window_material_for_window(window, translucent)
    }
}

// A transparent theme on an opaque swap chain exposes the white DirectX
// clear. Fill it with the current base palette, including while a wallpaper
// loads. Under native glass keep enough tint for readable foreground text.
fn frame_tint(base: gpui::Rgba, mut surface: gpui::Rgba, glass: bool) -> gpui::Rgba {
    if surface.a >= 1. {
        return surface;
    }
    let backing = if glass { 0.62 } else { 1. };
    let alpha = surface.a + (1. - surface.a) * backing;
    surface.a /= alpha;
    let mut frame = base.blend(surface);
    frame.a = alpha;
    frame
}

impl Root {
    pub(in crate::ui) fn frame_background(&mut self, window: &Window) -> gpui::Rgba {
        let base = crate::ui::theme();
        let fallback = gpui::rgba(base.color("--background-base-lowest"));
        let surface = if super::client_theme::active().is_some() || themes::has_backdrop() {
            fallback
        } else if let Some(fill) = themes::active_window_fill(base) {
            crate::ui::with_saturation(fill)
        } else if let Some(frame) = crate::ui::theme_layout()
            .and_then(|_| themes::color_override("--app-frame-background", base))
        {
            crate::ui::with_saturation(frame)
        } else {
            color("--background-base-lowest")
        };
        #[cfg(target_os = "windows")]
        let glass = self.sync_window_material(window, surface.a < 1.);
        #[cfg(not(target_os = "windows"))]
        let glass = {
            let _ = window;
            false
        };
        frame_tint(fallback, surface, glass)
    }
}

const STORE_FETCH_KEY: &str = "theme:store:bd";
const STORE_REPLACE_PREFIX: &str = "theme:store:replace:";
const STORE_INSTALL_PREFIX: &str = "theme:store:install:";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ThemesTab {
    #[default]
    Local,
    Store,
    Online,
    QuickCss,
}

impl ThemesTab {
    const ALL: &'static [Self] = &[Self::Local, Self::Store, Self::Online, Self::QuickCss];

    fn label(self) -> &'static str {
        match self {
            Self::Local => dc_intl::t("word.installed"),
            Self::Store => dc_intl::tr("Store"),
            Self::Online => dc_intl::tr("Links"),
            Self::QuickCss => "QuickCSS",
        }
    }
}

struct ThemesUiState {
    tab: ThemesTab,
    store_page: usize,
    store_filter: store::Filter,
    detail: Option<String>,
    advanced: bool,
    confirm: Option<String>,
    /// The local theme whose settings are unfolded under its card.
    customising: Option<String>,
    /// The text boxes of the setting or variable values being typed, by property.
    custom_fields: HashMap<String, custom::CustomField>,
    /// Properties whose last typed value did not fit and was not stored.
    refused: HashSet<String>,
    /// Properties whose Custom choice was picked with nothing typed yet.
    custom_waiting: HashSet<String>,
    store_search: Option<Entity<Editor>>,
    online_editor: Option<Entity<Editor>>,
    quick_css_editor: Option<Entity<Editor>>,
    installing_ids: HashSet<String>,
    last_hot_reload: Instant,
    fallback_fonts_requested: HashSet<String>,
    /// Fonts a theme names without an `@font-face` whose files were looked for on disk ([`cached_theme_faces`]).
    fallback_fonts_looked: HashSet<String>,
    font_wait_timer_armed: bool,
}

impl Default for ThemesUiState {
    fn default() -> Self {
        Self {
            tab: ThemesTab::Local,
            store_page: 0,
            store_filter: store::Filter::All,
            detail: None,
            advanced: false,
            confirm: None,
            customising: None,
            custom_fields: HashMap::new(),
            refused: HashSet::new(),
            custom_waiting: HashSet::new(),
            store_search: None,
            online_editor: None,
            quick_css_editor: None,
            installing_ids: HashSet::new(),
            last_hot_reload: Instant::now() - Duration::from_secs(10),
            fallback_fonts_requested: HashSet::new(),
            fallback_fonts_looked: HashSet::new(),
            font_wait_timer_armed: false,
        }
    }
}

thread_local! {
    static UI_STATE: RefCell<ThemesUiState> = RefCell::new(ThemesUiState::default());
}

/// The files `look` finds for a font that a theme names without an `@font-face`; none once they were looked for, until
/// a download of the font ends ([`forget_theme_faces`]). Called on every render, so it must not reach the disk each time.
fn cached_theme_faces(
    family: &str,
    look: impl FnOnce(&str) -> Vec<Vec<u8>>,
) -> Option<Vec<Vec<u8>>> {
    if UI_STATE.with(|s| s.borrow().fallback_fonts_looked.contains(family)) {
        return None;
    }
    UI_STATE.with(|s| s.borrow_mut().fallback_fonts_looked.insert(family.to_owned()));
    Some(look(family))
}

/// The files of `family` were downloaded: the next render looks for them again.
fn forget_theme_faces(family: &str) {
    UI_STATE.with(|s| s.borrow_mut().fallback_fonts_looked.remove(family));
}

fn open_themes_folder() {
    let Some(dir) = themes::themes_dir() else {
        return;
    };
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
}

fn title(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(21.))
        .font_weight(FontWeight(600.))
        .text_color(color("--text-strong"))
        .child(text.into())
}

fn subtle(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(19.))
        .text_color(color("--text-subtle"))
        .child(text.into())
}

fn column() -> gpui::Div {
    div().flex().flex_col().min_w(px(0.)).gap(px(6.))
}

fn row() -> gpui::Div {
    div().flex().items_center().min_w(px(0.)).gap(px(8.))
}

fn field() -> gpui::Div {
    div()
        .rounded(px(8.))
        .bg(solid("--input-background-default"))
        .border_1()
        .border_color(color("--input-border-default"))
}

fn control(id: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    crate::ui::keyboard::inset_ring_when_focused(div().id(id))
        .focusable()
        .tab_index(0)
        .cursor_pointer()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .text_size(px(14.))
        .line_height(px(18.))
        .font_weight(FontWeight(500.))
        .text_color(color("--interactive-text-default"))
}

fn action(
    id: impl Into<SharedString>,
    label: &'static str,
    symbol: Option<&'static str>,
    primary: bool,
) -> gpui::Stateful<gpui::Div> {
    let (fg, base, hover) = if primary {
        (
            "--control-primary-text-default",
            "--control-primary-background-default",
            "--control-primary-background-hover",
        )
    } else {
        (
            "--control-secondary-text-default",
            "--control-secondary-background-default",
            "--control-secondary-background-hover",
        )
    };
    control(id)
        .px(px(12.))
        .h(px(34.))
        .rounded(px(8.))
        .bg(color(base))
        .text_color(color(fg))
        .hover(move |s| s.bg(color(hover)))
        .when_some(symbol, |item, glyph| item.child(icon(glyph, 16., fg)))
        .child(label)
}

fn quiet(id: impl Into<SharedString>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    control(id)
        .h(px(32.))
        .rounded(px(6.))
        .px(px(8.))
        .text_color(color("--text-subtle"))
        .hover(|s| {
            s.bg(color("--background-mod-subtle"))
                .text_color(color("--text-strong"))
        })
        .child(label)
}

fn segment(
    id: impl Into<SharedString>,
    label: &'static str,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    control(id)
        .h(px(30.))
        .px(px(10.))
        .rounded(px(6.))
        .when(selected, |item| {
            item.bg(color("--background-mod-strong"))
                .text_color(color("--text-strong"))
        })
        .when(!selected, |item| {
            item.text_color(color("--text-subtle"))
                .hover(|s| s.bg(color("--background-mod-subtle")))
        })
        .child(label)
}

fn confirm(key: Option<String>) {
    UI_STATE.with(|s| s.borrow_mut().confirm = key);
}

fn cancel(cx: &mut Context<Root>) -> gpui::Stateful<gpui::Div> {
    quiet("themes-cancel", dc_intl::tr("Cancel")).on_click(cx.listener(|_, _, _, cx| {
        confirm(None);
        cx.notify();
    }))
}

impl Root {
    /// Called each frame from `Root::render`: drives remote CSS/font/wallpaper fetches,
    /// registers newly downloaded `@font-face` fonts into GPUI, and hot-reloads local `.theme.css`
    /// files when the Themes page is open.
    pub(in crate::ui) fn themes_sync_runtime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Hot-reload local `.theme.css` files every 1.5s while the Themes settings page is open.
        let on_themes_page = self
            .settings
            .as_ref()
            .is_some_and(|open| open.page == super::Page::Themes);
        if on_themes_page {
            let should_scan = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.last_hot_reload.elapsed() >= Duration::from_millis(1500) {
                    st.last_hot_reload = Instant::now();
                    true
                } else {
                    false
                }
            });
            if should_scan && themes::check_hot_reload() {
                cx.notify();
            }
        }

        if !themes::is_active() {
            return;
        }
        let base_theme = crate::ui::theme();

        // 1. Dispatch any pending remote CSS `@import` / Online URL / `@font-face` / wallpaper fetches
        for fetch in themes::take_pending_fetches(base_theme) {
            let key = fetch.request_key();
            let _ = self.requests.send(Request::PluginFetchBytes {
                key,
                url: fetch.url,
            });
        }

        // 2. Register any newly downloaded `@font-face` files into GPUI's DirectWrite/text system.
        //    If a batch fails (e.g. one malformed face), register remaining faces individually so
        //    a single bad file never blocks the rest of the theme's fonts.
        let (new_fonts, next_wait) = themes::take_unregistered_font_bytes(base_theme);
        if !new_fonts.is_empty() {
            let cows: Vec<Cow<'static, [u8]>> = new_fonts.iter().cloned().map(Cow::Owned).collect();
            if window.text_system().add_fonts(cows).is_err() {
                for face in new_fonts {
                    let _ = window.text_system().add_fonts(vec![Cow::Owned(face)]);
                }
            }
        }
        if let Some(delay) = next_wait {
            let arm = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.font_wait_timer_armed {
                    false
                } else {
                    st.font_wait_timer_armed = true;
                    true
                }
            });
            if arm {
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(delay + Duration::from_millis(50))
                        .await;
                    UI_STATE.with(|s| s.borrow_mut().font_wait_timer_armed = false);
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }

        // 3. Fallback: if a theme sets `--font: 'Figtree'` or `--code-font: 'JetBrains Mono'` without
        //    an `@font-face` rule, reuse the built-in Google Fonts downloader & cache seamlessly!
        for maybe_family in [
            themes::active_ui_font(base_theme),
            themes::active_code_font(base_theme),
        ] {
            let Some(family) = maybe_family else {
                continue;
            };
            if themes::has_font_faces_for(base_theme, &family) {
                continue;
            }
            let Some(cached) =
                cached_theme_faces(&family, crate::plugins::font_loader::load_cached_faces)
            else {
                continue;
            };
            if !cached.is_empty() {
                let cows: Vec<Cow<'static, [u8]>> = cached.into_iter().map(Cow::Owned).collect();
                let _ = window.text_system().add_fonts(cows);
                continue;
            }
            let should_req = UI_STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.fallback_fonts_requested.insert(family.clone())
            });
            if should_req {
                let _ = self.requests.send(Request::PluginFontLoad {
                    key: format!("theme:gfont:{family}"),
                    family,
                });
            }
        }
    }

    /// Handles `Update::Fetched` responses belonging to custom themes, `@import`s, fonts, wallpapers, and Store.
    pub(in crate::ui) fn themes_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == STORE_FETCH_KEY {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::apply_store_catalog_response(bytes.as_deref(), err);
            cx.notify();
            return true;
        }
        if let Some(slug) = key
            .strip_prefix(STORE_INSTALL_PREFIX)
            .or_else(|| key.strip_prefix(STORE_REPLACE_PREFIX))
        {
            UI_STATE.with(|s| {
                s.borrow_mut().installing_ids.remove(slug);
            });
            let Some(bytes) = decode_b64_field(body) else {
                let msg = body["error"]
                    .as_str()
                    .unwrap_or(dc_intl::tr("Failed to download theme file."));
                self.put_app_toast(msg.to_owned(), false, cx);
                cx.notify();
                return true;
            };
            match std::str::from_utf8(&bytes) {
                Ok(css) => {
                    self.themes_install(slug, css, key.starts_with(STORE_REPLACE_PREFIX), cx)
                }
                Err(_) => {
                    self.put_app_toast(dc_intl::tr("Downloaded theme is not valid UTF-8 CSS.").to_owned(), false, cx);
                }
            }
            cx.notify();
            return true;
        }
        if let Some(family) = key.strip_prefix("theme:gfont:") {
            if body["ok"].as_bool() == Some(true) {
                forget_theme_faces(family);
                cx.notify();
            }
            return true;
        }
        if key.starts_with("theme:css:")
            || key.starts_with("theme:font:")
            || key.starts_with("theme:bg:")
        {
            let bytes = decode_b64_field(body);
            let err = body["error"].as_str();
            themes::handle_fetched_bytes(key, bytes.as_deref(), err);
            cx.notify();
            return true;
        }
        false
    }

    #[cfg(feature = "capture")]
    pub(in crate::ui) fn themes_field(&self) -> Option<Entity<Editor>> {
        if self.settings.as_ref()?.page != super::Page::Themes {
            return None;
        }
        UI_STATE.with(|s| {
            let st = s.borrow();
            match st.tab {
                ThemesTab::Store if st.detail.is_none() => st.store_search.clone(),
                ThemesTab::Online => st.online_editor.clone(),
                ThemesTab::QuickCss => st.quick_css_editor.clone(),
                _ => None,
            }
        })
    }

    fn themes_top(&self) {
        if let Some(open) = self.settings.as_ref() {
            open.content_spring.borrow_mut().abort();
            open.content.set_offset(gpui::Point::default());
        }
    }

    fn themes_select(&mut self, tab: ThemesTab, cx: &mut Context<Self>) {
        UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.tab = tab;
            st.detail = None;
            st.confirm = None;
        });
        if tab == ThemesTab::Store {
            self.request_catalog(false);
        }
        self.themes_top();
        cx.notify();
    }

    pub(super) fn themes_page(&mut self, width: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        themes::init();
        let cfg = themes::config_snapshot();
        let active_tab = UI_STATE.with(|s| s.borrow().tab);
        let master = render::plugin_switch(
            "themes-master-switch".into(),
            cfg.enabled,
            |_, on| {
                themes::set_master_enabled(on);
            },
            cx,
        );
        let top = row()
            .gap(px(16.))
            .child(
                column()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        title(dc_intl::tr("Custom themes"))
                            .text_size(px(20.))
                            .line_height(px(26.)),
                    )
                    .child(subtle(if cfg.enabled {
                        dc_intl::tr("Use theme files, online stylesheets and QuickCSS.")
                    } else {
                        dc_intl::tr("Styles are paused. Your selections are saved.")
                    })),
            )
            .child(master);
        let compact = width < 385.;
        let tabs = row()
            .w_full()
            .gap(px(if compact { 12. } else { 24. }))
            .flex_wrap()
            .border_b_1()
            .border_color(color("--border-subtle"))
            .children(ThemesTab::ALL.iter().copied().map(|tab| {
                let selected = tab == active_tab;
                control(format!("themes-tab-{tab:?}"))
                    .text_size(px(if compact { 13. } else { 15. }))
                    .h(px(39.))
                    .border_b_2()
                    .font_weight(FontWeight(600.))
                    .border_color(if selected {
                        color("--background-brand")
                    } else {
                        gpui::rgba(0)
                    })
                    .text_color(color(if selected {
                        "--text-strong"
                    } else {
                        "--text-subtle"
                    }))
                    .hover(|s| s.text_color(color("--text-strong")))
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.themes_select(tab, cx)))
            }));
        let panel = match active_tab {
            ThemesTab::Local => self.themes_local_tab(&cfg, width, cx),
            ThemesTab::Store => self.themes_store_tab(width, cx),
            ThemesTab::Online => self.themes_online_tab(&cfg, cx),
            ThemesTab::QuickCss => self.themes_quick_css_tab(&cfg, cx),
        };
        vec![
            column()
                .gap(px(16.))
                .w_full()
                .child(top)
                .child(tabs)
                .child(panel)
                .into_any_element(),
        ]
    }

    #[cfg(target_os = "windows")]
    fn material_picker(
        &self,
        selected: themes::BackgroundMaterial,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        let choices = [(Opaque, dc_intl::t("nrUzFL")), (Acrylic, dc_intl::tr("Acrylic")), (Mica, dc_intl::tr("Mica"))];
        let buttons = row()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(9.))
            .bg(solid("--input-background-default"))
            .flex_none()
            .children(
                choices
                    .into_iter()
                    .filter(|(value, _)| material_supported(*value))
                    .map(|(value, label)| {
                        segment(
                            format!("theme-material-{value:?}"),
                            label,
                            value == selected,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            themes::set_background_material(value);
                            cx.notify();
                        }))
                    }),
            );
        let description = match selected {
            Acrylic => dc_intl::tr("Blur the windows behind transparent themes."),
            Mica => dc_intl::tr("Tint transparent themes with your desktop wallpaper."),
            Opaque => dc_intl::tr("Choose a Windows effect for transparent themes."),
        };
        let stacked = width < 532.;
        row()
            .gap(px(12.))
            .justify_between()
            .when(stacked, |r| r.flex_col().items_start())
            .child(
                column()
                    .gap(px(3.))
                    .when(!stacked, |r| r.flex_1())
                    .child(title(dc_intl::tr("Background material")))
                    .child(subtle(description)),
            )
            .child(buttons)
            .into_any_element()
    }

    fn themes_pick_file(&mut self, cx: &mut Context<Self>) {
        if crate::inert::skip("theme file picker") {
            return;
        }
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { themes::read_import(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((slug, css)) => this.themes_install(&slug, &css, false, cx),
                    Err(err) => this.put_app_toast(dc_intl::msg!("themes.import-failed", err = err), false, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn themes_install(&mut self, slug: &str, css: &str, replace: bool, cx: &mut Context<Self>) {
        match themes::install_local_theme(slug, css, replace) {
            Ok(_) => {
                let meta = dc_themes::parse_meta(css, slug);
                let message = if themes::config_snapshot().enabled {
                    dc_intl::msg!("themes.installed-on", name = meta.name)
                } else {
                    dc_intl::msg!("themes.installed-paused", name = meta.name)
                };
                self.show_success_toast(message, cx);
            }
            Err(err) => self.put_app_toast(dc_intl::msg!("themes.install-failed", err = err), false, cx),
        }
    }

    fn themes_local_tab(
        &mut self,
        cfg: &themes::ThemesConfig,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let local = themes::local_themes_snapshot();
        let (expanded, pending, customising) = UI_STATE.with(|s| {
            let st = s.borrow();
            (st.advanced, st.confirm.clone(), st.customising.clone())
        });
        let import = action("themes-import", dc_intl::tr("Import file"), Some("inbox_upload"), false)
            .on_click(cx.listener(|this, _, _, cx| this.themes_pick_file(cx)));
        let folder = control("themes-open-folder")
            .h(px(30.))
            .text_color(color("--text-link"))
            .hover(|s| s.underline())
            .child(icon("plugin_folder", 16., "--text-link"))
            .child(dc_intl::tr("Open folder"))
            .on_click(cx.listener(|_, _, _, _| open_themes_folder()));
        let mut page = column().gap(px(22.));
        if local.is_empty() {
            let stacked = width < 500.;
            let browse = action("themes-go-store", dc_intl::tr("Browse themes"), None, true)
                .on_click(cx.listener(|this, _, _, cx| this.themes_select(ThemesTab::Store, cx)));
            let buttons = row().flex_wrap().mt(px(6.)).child(browse).child(import);
            let sample = div()
                .flex_none()
                .w(px(168.))
                .h(px(105.))
                .rounded(px(10.))
                .overflow_hidden()
                .border_1()
                .border_color(color("--border-subtle"))
                .child(preview::sample("catppuccin-mocha", true));
            let empty=row().gap(px(22.)).p(px(if stacked{14.}else{24.})).rounded(px(12.))
                .bg(solid("--background-surface-high")).border_1().border_color(color("--border-subtle"))
                .when(!stacked,|r|r.child(sample))
                .child(column().flex_1().child(title(dc_intl::tr("No themes installed")))
                    .child(subtle(dc_intl::tr("Find a theme in the store or import a .theme.css file from your computer.")))
                    .child(buttons));
            page = page.child(empty);
        } else {
            let count = local.len();
            let mut list = column().gap(px(0.)).child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(title(dc_intl::msg!("themes.installed", count = count)))
                    .child(import),
            );
            for item in local {
                let filename = item.filename.clone();
                let selected = pending.as_ref() == Some(&filename);
                let enabled = item.enabled;
                let unfolded = item.customisable && customising.as_ref() == Some(&filename);
                // A theme with settings or documented variables: the cog unfolds them under the card.
                let cog = item.customisable.then(|| {
                    let name = filename.clone();
                    let selector = format!("theme-settings-{filename}");
                    control(format!("theme-settings-{filename}"))
                        .size(px(32.))
                        .rounded(px(8.))
                        .when(unfolded, |cog| cog.bg(color("--background-mod-normal")))
                        .hover(|s| s.bg(color("--control-icon-only-background-hover")))
                        .debug_selector(move || selector)
                        .child(icon("settings", 20., "--interactive-text-default"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            // A box still open keeps what was typed in it, as leaving it would.
                            let open = UI_STATE.with(|s| std::mem::take(&mut s.borrow_mut().custom_fields));
                            for field in open.values() {
                                field.store(cx);
                            }
                            UI_STATE.with(|s| {
                                let mut st = s.borrow_mut();
                                st.customising = (!unfolded).then(|| name.clone());
                                st.refused.clear();
                                st.custom_waiting.clear();
                            });
                            cx.notify();
                        }))
                });
                let toggle = render::plugin_switch(
                    format!("theme-toggle-{filename}").into(),
                    item.enabled,
                    move |_, on| themes::toggle_local_theme(&item.filename, on),
                    cx,
                )
                .into_any_element();
                let mut byline = Vec::new();
                if !item.meta.author.is_empty() {
                    byline.push(dc_intl::msg!("uU9le8", artists = item.meta.author));
                }
                if !item.meta.version.is_empty() {
                    byline.push(format!("v{}", item.meta.version));
                }
                byline.push(filename.clone());
                let mut details = column()
                    .gap(px(2.))
                    .flex_1()
                    .child(title(item.meta.name).truncate())
                    .child(subtle(byline.join("  ·  ")).text_size(px(13.)).truncate());
                if !item.meta.description.is_empty() && width >= 460. {
                    details = details.child(subtle(item.meta.description).truncate());
                }
                let mut entry = column()
                    .gap(px(10.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(color("--border-subtle"));
                if selected {
                    let label = dc_intl::msg!("themes.delete-ask", filename = filename);
                    entry = entry
                        .child(subtle(label).text_color(color("--text-strong")))
                        .child(
                            row().flex_wrap().child(cancel(cx)).child(
                                action(
                                    "themes-delete-confirm",
                                    dc_intl::tr("Delete file"),
                                    Some("plugin_trash"),
                                    false,
                                )
                                .text_color(color("--text-feedback-critical"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        confirm(None);
                                        match themes::delete_local_theme(&filename) {
                                            Ok(()) => this.show_success_toast(
                                                dc_intl::msg!("themes.deleted", filename = filename),
                                                cx,
                                            ),
                                            Err(err) => this.put_app_toast(
                                                dc_intl::msg!("themes.delete-failed", err = err),
                                                false,
                                                cx,
                                            ),
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                        );
                } else {
                    let file = filename.clone();
                    let remove = quiet(format!("theme-del-{filename}"), dc_intl::t("oyYWHE")).on_click(
                        cx.listener(move |_, _, _, cx| {
                            confirm(Some(filename.clone()));
                            cx.notify();
                        }),
                    );
                    entry = entry.child(
                        row()
                            .gap(px(12.))
                            .child(details)
                            .children(cog)
                            .child(remove)
                            .child(toggle),
                    );
                    if unfolded {
                        entry = entry.child(self.themes_custom_panel(&file, enabled, cx));
                    }
                }
                list = list.child(entry);
            }
            page = page.child(list);
        }
        page = page.child(
            row()
                .justify_between()
                .flex_wrap()
                .child(
                    column()
                        .gap(px(2.))
                        .child(title(dc_intl::tr("Themes folder")))
                        .child(subtle(
                            dc_intl::tr("File changes load automatically while this page is open."),
                        )),
                )
                .child(folder),
        );
        #[cfg(target_os = "windows")]
        if material_supported(themes::BackgroundMaterial::Acrylic) {
            page = page.child(self.material_picker(cfg.background_material, width, cx));
        }
        let expand = control("themes-advanced")
            .h(px(36.))
            .text_color(color("--text-subtle"))
            .hover(|s| s.text_color(color("--text-strong")))
            .child(icon(
                if expanded {
                    "chevron_down"
                } else {
                    "plugin_chevron_right"
                },
                16.,
                "--text-subtle",
            ))
            .child(dc_intl::t("yb+9s7"))
            .on_click(cx.listener(move |_, _, _, cx| {
                UI_STATE.with(|s| s.borrow_mut().advanced = !expanded);
                cx.notify();
            }));
        let mut tools = column()
            .pt(px(9.))
            .border_t_1()
            .border_color(color("--border-subtle"))
            .child(row().child(expand));
        if expanded {
            let rescan = action(
                "themes-reload-local",
                dc_intl::tr("Reload files"),
                Some("mod_refresh"),
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                themes::reload_all_local();
                this.show_success_toast(dc_intl::tr("Reloaded theme files").to_owned(), cx);
                cx.notify();
            }));
            tools = tools.child(
                row()
                    .flex_wrap()
                    .child(rescan)
                    .child(Self::themes_refresh(cx)),
            );
            if cfg.has_any_active() {
                let theme = crate::ui::theme();
                tools =
                    tools.child(self.themes_diagnostics_card(theme, &themes::diagnostics(theme)));
            }
        }
        page.child(tools).into_any_element()
    }

    fn themes_refresh(cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        action("themes-refresh-cache", dc_intl::tr("Refresh imports"), None, false).on_click(cx.listener(
            |this, _, _, cx| {
                themes::refresh_remote_cache();
                this.show_success_toast(dc_intl::tr("Cleared cached theme imports").to_owned(), cx);
                cx.notify();
            },
        ))
    }
    fn themes_editor(
        &self,
        tab: ThemesTab,
        initial: &str,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let quick = tab == ThemesTab::QuickCss;
        UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            let slot = if quick {
                &mut st.quick_css_editor
            } else {
                &mut st.online_editor
            };
            if let Some(ed) = slot.as_ref() {
                return ed.clone();
            }
            let ed =
                cx.new(|cx| {
                    let mut e = Editor::new(editor_style(), cx);
                    e.set_single_line(false);
                    e.set_enter_inserts_newline(true);
                    e.set_spellcheck(false);
                    e.set_tab_stop(true, cx);
                    e.set_placeholder(if quick {
                    ":root {\n  --background-base-low: #1e1e2e;\n  --text-default: #cdd6f4;\n}"
                }else{
                    "https://example.org/my.theme.css"
                }.to_owned());
                    e.set_text(initial);
                    e
                });
            cx.subscribe(&ed, move |_, entity, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited) {
                    confirm(None);
                    if quick {
                        themes::set_quick_css(entity.read(cx).text().to_owned());
                    }
                    cx.notify();
                }
            })
            .detach();
            *slot = Some(ed.clone());
            ed
        })
    }

    fn themes_clear(
        &self,
        tab: ThemesTab,
        editor: Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = tab.label();
        let pending = UI_STATE.with(|s| s.borrow().confirm.as_deref() == Some(key));
        if pending {
            let label = if tab == ThemesTab::QuickCss {
                dc_intl::tr("Delete CSS")
            } else {
                dc_intl::tr("Remove all links")
            };
            return row()
                .flex_wrap()
                .child(cancel(cx))
                .child(
                    action("themes-clear-confirm", label, None, false)
                        .text_color(color("--text-feedback-critical"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            confirm(None);
                            editor.update(cx, |e, cx| {
                                e.set_text("");
                                cx.notify();
                            });
                            if tab == ThemesTab::QuickCss {
                                themes::set_quick_css(String::new());
                            } else {
                                themes::set_online_urls(Vec::new());
                            }
                            cx.notify();
                        })),
                )
                .into_any_element();
        }
        quiet("themes-clear", dc_intl::tr("Clear"))
            .on_click(cx.listener(move |_, _, _, cx| {
                confirm(Some(key.to_owned()));
                cx.notify();
            }))
            .into_any_element()
    }

    fn themes_online_tab(&self, cfg: &themes::ThemesConfig, cx: &mut Context<Self>) -> AnyElement {
        let saved = cfg.online_urls.join("\n");
        let editor = self.themes_editor(ThemesTab::Online, &saved, cx);
        let input = editor.read(cx).text();
        let parsed = themes::parse_online_links(input);
        let changes = parsed.as_ref().is_ok_and(|urls| urls != &cfg.online_urls);
        let show_clear = !input.is_empty() || !saved.is_empty();
        let apply = editor.clone();
        let mut panel=column().gap(px(12.)).child(column().gap(px(4.))
            .child(title(dc_intl::tr("Online themes")))
            .child(subtle(dc_intl::tr("Paste one HTTPS link to a CSS file per line. Later themes override earlier ones."))))
            .child(field().p(px(12.)).min_h(px(148.)).font_family(MONO).child(editor.clone()));
        if let Err(line) = parsed {
            panel = panel.child(
                subtle(dc_intl::msg!("themes.online-wrong", line = line))
                .text_color(color("--text-feedback-critical")),
            );
        }
        let mut actions = row().flex_wrap();
        if changes {
            actions = actions.child(
                action("themes-online-apply", dc_intl::tr("Save links"), None, true).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Ok(urls) = themes::parse_online_links(apply.read(cx).text()) {
                            let normalized = urls.join("\n");
                            themes::set_online_urls(urls);
                            apply.update(cx, |e, cx| {
                                e.set_text(&normalized);
                                cx.notify();
                            });
                            confirm(None);
                            this.show_success_toast(dc_intl::tr("Saved online themes").to_owned(), cx);
                            cx.notify();
                        }
                    },
                )),
            );
        } else if !cfg.online_urls.is_empty() && parsed.is_ok() {
            actions = actions.child(Self::themes_refresh(cx));
        }
        if show_clear {
            actions = actions.child(self.themes_clear(ThemesTab::Online, editor, cx));
        }
        panel.child(actions).into_any_element()
    }

    fn themes_quick_css_tab(
        &self,
        cfg: &themes::ThemesConfig,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor = self.themes_editor(ThemesTab::QuickCss, &cfg.quick_css, cx);
        let toggle = render::plugin_switch(
            "themes-quickcss-switch".into(),
            cfg.quick_css_enabled,
            |_, on| themes::set_quick_css_enabled(on),
            cx,
        );
        let header = row()
            .gap(px(14.))
            .child(
                column()
                    .flex_1()
                    .gap(px(4.))
                    .child(title(dc_intl::tr("Apply QuickCSS")))
                    .child(subtle(if cfg.enabled && cfg.quick_css_enabled {
                        dc_intl::tr("Changes save as you type and override other themes.")
                    } else {
                        dc_intl::tr("Changes save as you type. Your CSS is currently paused.")
                    })),
            )
            .child(toggle);
        let mut panel = column().gap(px(12.)).child(header).child(
            field()
                .p(px(12.))
                .min_h(px(212.))
                .font_family(MONO)
                .child(editor.clone()),
        );
        if !cfg.quick_css.is_empty() {
            panel = panel.child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(Self::themes_refresh(cx))
                    .child(self.themes_clear(ThemesTab::QuickCss, editor, cx)),
            );
        }
        panel.into_any_element()
    }

    fn themes_diagnostics_card(
        &self,
        base_theme: dc_tokens::Theme,
        diag: &dc_themes::ThemeDiagnostics,
    ) -> AnyElement {
        let ui_font = themes::active_ui_font(base_theme).unwrap_or_else(|| dc_intl::tr("Default (gg sans)").to_owned());
        let code_font = themes::active_code_font(base_theme).unwrap_or_else(|| dc_intl::tr("Default (gg mono)").to_owned());
        let bg_label = match themes::active_background(base_theme) {
            Some(bg) if bg.image_url.is_some() => {
                if bg.blur_px > 0.5 {
                    dc_intl::msg!("themes.wallpaper-blur", blur = format!("{:.0}", bg.blur_px))
                } else {
                    dc_intl::tr("Wallpaper image").to_owned()
                }
            }
            Some(bg) if bg.gradient.is_some() => dc_intl::tr("CSS linear-gradient").to_owned(),
            _ => dc_intl::tr("None").to_owned(),
        };

        let summary = dc_intl::msg!(
            "themes.summary",
            colors = diag.resolved_tokens,
            variables = diag.custom_vars_count,
            imports = diag.import_urls.len(),
            fonts = diag.font_faces_count
        );

        let mut card = div()
            .p(px(14.))
            .rounded(px(8.))
            .bg(solid("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::tr("Active styles")),
            )
            .child(subtle(summary))
            .child(subtle(dc_intl::msg!("themes.fonts", ui = ui_font, code = code_font, backdrop = bg_label)));

        if diag.unsupported_rules > 0 {
            let samples = diag.unsupported_samples.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
            let rules = diag.unsupported_rules;
            card = card.child(subtle(if samples.is_empty() {
                dc_intl::msg!("themes.skipped", rules = rules)
            } else {
                dc_intl::msg!("themes.skipped-such", rules = rules, samples = samples)
            }));
        }

        card.into_any_element()
    }
}

fn decode_b64_field(body: &Value) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let b64 = body["b64"].as_str()?;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()
}

#[cfg(test)]
mod font_tests {
    use super::{cached_theme_faces, forget_theme_faces};

    #[test]
    fn a_theme_font_is_looked_for_once_until_its_download_ends() {
        let looks = std::cell::Cell::new(0);
        let render = |found: &[Vec<u8>]| {
            cached_theme_faces("Figtree", |_| {
                looks.set(looks.get() + 1);
                found.to_vec()
            })
        };
        assert_eq!(render(&[]), Some(Vec::new()), "nothing on disk: asks for a download");
        for _ in 0..50 {
            assert_eq!(render(&[]), None);
        }
        assert_eq!(looks.get(), 1);

        forget_theme_faces("Figtree");
        assert_eq!(render(&[vec![1]]), Some(vec![vec![1]]), "the downloaded file is registered");
        assert_eq!(render(&[vec![1]]), None, "and only once");
        assert_eq!(looks.get(), 2);
    }
}

#[cfg(test)]
mod material_tests {
    use super::frame_tint;
    use gpui::rgba;

    #[cfg(target_os = "windows")]
    #[test]
    fn glass_hides_only_the_caption_and_restores_even_when_cleared_by_earlier_root() {
        use super::{CaptionAction, caption_action, glass_style};
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_MAXIMIZE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
            WS_SYSMENU, WS_THICKFRAME,
        };
        let controls = WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
        for state in [0, WS_MAXIMIZE.0] {
            let normal = controls.0 | WS_CAPTION.0 | state;
            let hidden = glass_style(normal, true).unwrap();
            assert_eq!(normal ^ hidden, WS_DLGFRAME.0);
            assert_eq!(hidden, controls.0 | WS_BORDER.0 | state);
            // Already cleared by an earlier Root: asking for glass is a no-op, asking for opaque restores WS_DLGFRAME.
            assert_eq!(glass_style(hidden, true), None);
            assert_eq!(glass_style(hidden, false), Some(normal));
            assert_eq!(glass_style(normal, false), None);
            // Fullscreen / missing frame bits are never modified.
            assert_eq!(glass_style(0, false), None);
            assert_eq!(glass_style(0, true), None);
            assert_eq!(caption_action(hidden, false, true), CaptionAction::Ignore);
            assert_eq!(
                caption_action(hidden, true, false),
                CaptionAction::Settle(true)
            );
            assert_eq!(
                caption_action(hidden, false, false),
                CaptionAction::Update {
                    next_style: normal,
                    glass: false,
                }
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn window_surface_state_transitions_across_roots_and_settles() {
        use super::{CaptionAction, MaterialPlan, WindowSurfaceState, caption_action};
        use crate::themes::BackgroundMaterial::{Acrylic, Mica, Opaque};
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_BORDER, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        };
        let normal = (WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CAPTION).0;
        let hidden = (WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_BORDER).0;

        // Shared HWND state survives across Root replacements (account switch / logout).
        let mut surface = WindowSurfaceState::default();
        // Cold start on opaque screen: settled, does nothing.
        assert_eq!(
            surface.sync_material(false, Opaque, false),
            MaterialPlan {
                next: Opaque,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            }
        );
        assert!(!surface.queue_caption_sync(false));

        // First Root applies Mica and clears WS_DLGFRAME.
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        assert!(surface.queue_caption_sync(false));
        // Duplicate render before defer runs does not re-queue.
        assert!(!surface.queue_caption_sync(false));
        let action = caption_action(normal, surface.wants_glass(), false);
        assert_eq!(
            action,
            CaptionAction::Update {
                next_style: hidden,
                glass: true,
            }
        );
        surface.finish_caption_sync(action, true);
        // Settled Mica state does nothing on subsequent frames (including a second Root wanting Mica).
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: false,
            }
        );
        assert!(!surface.queue_caption_sync(false));

        // Account switch or logout to Opaque on the same HWND clears Mica and restores WS_DLGFRAME.
        assert_eq!(
            surface.sync_material(false, Opaque, false),
            MaterialPlan {
                next: Opaque,
                clear_mica: true,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        // While fullscreen, caption style is not queued or touched.
        assert!(!surface.queue_caption_sync(true));
        // Once out of fullscreen, caption restore queues and settles.
        assert!(surface.queue_caption_sync(false));
        let restore = caption_action(hidden, surface.wants_glass(), false);
        assert_eq!(
            restore,
            CaptionAction::Update {
                next_style: normal,
                glass: false,
            }
        );
        surface.finish_caption_sync(restore, true);
        // Settled Opaque state does nothing on subsequent frames.
        assert!(!surface.queue_caption_sync(false));
        assert!(!surface.sync_material(false, Opaque, false).apply_appearance);

        // Acrylic -> Mica clears acrylic first, and Mica -> Acrylic clears mica.
        assert_eq!(
            surface.sync_material(true, Acrylic, true),
            MaterialPlan {
                next: Acrylic,
                clear_mica: false,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );
        assert_eq!(
            surface.sync_material(true, Mica, true),
            MaterialPlan {
                next: Mica,
                clear_mica: false,
                clear_acrylic_first: true,
                apply_appearance: true,
            }
        );
        assert_eq!(
            surface.sync_material(true, Acrylic, true),
            MaterialPlan {
                next: Acrylic,
                clear_mica: true,
                clear_acrylic_first: false,
                apply_appearance: true,
            }
        );

        // If WS_DLGFRAME was already cleared by an earlier Root while state says not suppressed,
        // caption_action settles without rewriting styles so later frames do nothing.
        let mut fresh = WindowSurfaceState::default();
        fresh.sync_material(true, Mica, true);
        assert!(fresh.queue_caption_sync(false));
        let already_clear = caption_action(hidden, fresh.wants_glass(), false);
        assert_eq!(already_clear, CaptionAction::Settle(true));
        fresh.finish_caption_sync(already_clear, false);
        assert!(!fresh.queue_caption_sync(false));
    }

    #[test]
    fn transparent_themes_have_a_readable_base_without_whitening_opaque_themes() {
        for token in [0x18191cff, 0xfdfdfdff] {
            let base = rgba(token);
            assert_eq!(frame_tint(base, rgba(0), false), base);
            let opaque = rgba(0x42aaffff);
            assert_eq!(frame_tint(base, opaque, true), opaque);
            let clear = frame_tint(base, rgba(0), true);
            assert_eq!(clear.r, base.r);
            assert!(clear.a > 0.5 && clear.a < 1.);
            let tint = rgba(0x55222244);
            assert_eq!(frame_tint(base, tint, false), base.blend(tint));
            let composed = frame_tint(base, tint, true);
            assert!(composed.a > clear.a && composed.a < 1.);
            assert!(
                (composed.r * composed.a - (tint.r * tint.a + base.r * (1. - tint.a) * clear.a))
                    .abs()
                    < 0.0001
            );
        }
    }
}
