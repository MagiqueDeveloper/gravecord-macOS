//! Colour themes (client themes): a gradient behind the app with the surfaces drawn as translucent black or white
//! layers over it, the Preview Theme mode a free account gets from the Appearance page, and applying and saving a
//! theme for Nitro.
//!
//! Read in the bundle: the presets (`385803`: id, base theme, angle, stops), the stylesheet rules of
//! `.custom-theme-background` (`419070`: the opacity of each surface level over the gradient) and the token
//! definitions (`646514`: `gradient: {light, dark}`). Measured on `appearance-theme-preview-dark-darker-cozy@1.png`:
//! the sidebar is the gradient's start colour at 0.75 black (`--custom-background-gradient-high-opacity`) and the title
//! bar at 0.70 (`higher`).

use super::model::Swatch;
use super::swatches::SWATCHES;
use super::{Root, color, mask_icon};
use crate::ui::{set_theme, theme};
use dc_tokens::Theme;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, IntoElement, MouseButton, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, Window, div, img, prelude::*, px, rgba,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

/// The colour theme drawn now: an index into `SWATCHES` plus one, 0 for none.
#[cfg(not(test))]
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static ACTIVE: ThreadActive = ThreadActive;

/// In a test the colour theme is its thread's own, as the palette is: the windows of other tests keep the plain look.
#[cfg(test)]
struct ThreadActive;

#[cfg(test)]
thread_local! {
    static THREAD_ACTIVE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl ThreadActive {
    fn load(&self, _: Ordering) -> usize {
        THREAD_ACTIVE.get()
    }

    fn store(&self, active: usize, _: Ordering) {
        THREAD_ACTIVE.set(active);
    }
}
/// Preview Theme mode is on (a free account trying a colour theme; nothing is saved).
static PREVIEW: AtomicBool = AtomicBool::new(false);
/// The Custom Theme editor is open (a preview mode of its own: the panel on the right is the editor).
static EDITING: AtomicBool = AtomicBool::new(false);
/// Counts every change of the custom theme, so the pictures and mixes made from it are made again.
static GENERATION: AtomicUsize = AtomicUsize::new(0);
/// `ACTIVE` while the custom theme of the editor is the one on screen.
const CUSTOM_ACTIVE: usize = usize::MAX;
/// The name of the swatch the editor builds.
pub(in crate::ui) const CUSTOM_NAME: &str = "Custom Theme";
/// What Exit Preview restores: the palette and the colour theme from before the preview.
static SAVED_THEME: AtomicU8 = AtomicU8::new(2);
static SAVED_ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// `BackgroundGradientPresetId` (module 873298) of each colour swatch, by the name the page shows.
pub(in crate::ui) const PRESET_IDS: &[(&str, u64)] = &[
    ("Mint Apple", 0),
    ("Citrus Sherbert", 1),
    ("Retro Raincloud", 2),
    ("Hanami", 3),
    ("Sunrise", 4),
    ("Cotton Candy", 5),
    ("LoFi Vibes", 6),
    ("Desert Khaki", 7),
    ("Sunset", 8),
    ("Chroma Glow", 9),
    ("Forest", 10),
    ("Crimson Moon", 11),
    ("Midnight Blurple", 12),
    ("Mars", 13),
    ("Dusk", 14),
    ("Under the Sea", 15),
    ("Retro Storm", 17),
    ("Neon Nights", 18),
    ("Sepia", 19),
    ("Strawberry Lemonade", 20),
    ("Aurora", 21),
    ("Blurple Twilight", 22),
];

pub(in crate::ui) fn preset_id(name: &str) -> Option<u64> {
    PRESET_IDS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, id)| *id)
}

fn swatch_of_preset(id: u64) -> Option<usize> {
    let name = PRESET_IDS.iter().find(|(_, known)| *known == id)?.0;
    SWATCHES.iter().position(|swatch| swatch.name == name)
}

/// What the editor's colours, direction and intensity make (`customUserThemeSettings`: colours, gradientAngle, baseMix).
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct Custom {
    /// 0xRRGGBB.
    pub colors: Vec<u32>,
    pub angle: f32,
    /// `baseMix` / `chassisMixAmount`, 0 to 100 (74 by default).
    pub base_mix: f32,
    /// The editor's Appearance pair: light mode, or dark.
    pub light: bool,
}

thread_local! {
    static CUSTOM: std::cell::RefCell<Option<(&'static Swatch, Custom)>> =
        const { std::cell::RefCell::new(None) };
}

/// Puts the editor's theme on screen: a swatch built from its colours (`linear-gradient(<angle>deg, <colours>)`, one
/// colour doubled, the stops evenly spaced). The swatch is leaked: one per change, a few bytes.
pub(in crate::ui) fn show_custom(custom: &Custom) {
    let mut colors = custom.colors.clone();
    if colors.len() == 1 {
        colors.push(colors[0]);
    }
    let last = colors.len().saturating_sub(1).max(1) as f32;
    let stops: Vec<(u32, f32)> = colors
        .iter()
        .enumerate()
        .map(|(index, colour)| (colour << 8, index as f32 / last))
        .collect();
    let layers: Vec<super::model::Layer> = vec![super::model::Layer {
        angle: custom.angle,
        stops: Box::leak(stops.into_boxed_slice()),
    }];
    let swatch: &'static Swatch = Box::leak(Box::new(Swatch {
        name: CUSTOM_NAME,
        group: "custom",
        base: None,
        layers: Box::leak(layers.into_boxed_slice()),
    }));
    CUSTOM.with(|slot| *slot.borrow_mut() = Some((swatch, custom.clone())));
    ACTIVE.store(CUSTOM_ACTIVE, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
    set_theme(base_of(swatch));
}

fn custom_params() -> Option<Custom> {
    CUSTOM.with(|slot| slot.borrow().as_ref().map(|(_, custom)| custom.clone()))
}

/// The custom theme editor's text fields (hex, intensity, direction) while it is open, for the test harness to find
/// the focused one.
#[cfg(feature = "capture")]
pub(in crate::ui) fn editor_fields() -> Vec<gpui::Entity<crate::editor::Editor>> {
    super::custom_theme::editors()
}

pub(in crate::ui) fn editing() -> bool {
    EDITING.load(Ordering::Relaxed)
}

/// What the regions' cache has to key on besides the preset: changes with every edit of the custom theme.
pub(in crate::ui) fn generation() -> usize {
    GENERATION.load(Ordering::Relaxed)
}

/// Counts a change of the custom theme, as a test on another thread does while it shows one.
#[cfg(all(test, feature = "capture"))]
pub(in crate::ui) fn count_change_for_test() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// What [`overlay`] reads besides the name: changes with the colour theme and with every edit of the custom one.
pub(in crate::ui) fn look() -> (usize, usize) {
    (ACTIVE.load(Ordering::Relaxed), generation())
}

/// Width of the panel on the right of the preview modes.
pub(in crate::ui) fn panel_width() -> f32 {
    if editing() {
        super::custom_theme::PANEL_WIDTH
    } else {
        PANEL_WIDTH
    }
}

/// The key the pictures and mixes of the active theme are kept under.
fn cache_id() -> usize {
    ACTIVE
        .load(Ordering::Relaxed)
        .wrapping_add(GENERATION.load(Ordering::Relaxed).wrapping_mul(1000))
}

/// `--custom-background-gradient-opacity-mix-amount` of a custom theme: (30 + 0.7 * (100 - baseMix)) / 100. A preset
/// has none, also while the custom theme shown before it is still held.
fn custom_mix_amount() -> Option<f32> {
    mix_amount(ACTIVE.load(Ordering::Relaxed), custom_params().as_ref())
}

fn mix_amount(active: usize, held: Option<&Custom>) -> Option<f32> {
    held.filter(|_| active == CUSTOM_ACTIVE)
        .map(|custom| (30. + 0.7 * (100. - custom.base_mix)) / 100.)
}

pub(in crate::ui) fn active() -> Option<&'static Swatch> {
    let index = ACTIVE.load(Ordering::Relaxed);
    if index == CUSTOM_ACTIVE {
        return CUSTOM.with(|slot| slot.borrow().as_ref().map(|(swatch, _)| *swatch));
    }
    SWATCHES.get(index.checked_sub(1)?)
}

/// Puts a colour theme on screen by its preset id (none: the plain palette).
pub(in crate::ui) fn show_preset(id: Option<u64>) {
    ACTIVE.store(
        id.and_then(swatch_of_preset).map_or(0, |index| index + 1),
        Ordering::Relaxed,
    );
}

/// Clears active Nitro/custom client themes, preview/editor flags, and high-contrast overrides
/// when returning to the standalone login screen so session themes cannot bleed into login.
pub(in crate::ui) fn reset_for_login() {
    ACTIVE.store(0, Ordering::Relaxed);
    PREVIEW.store(false, Ordering::Relaxed);
    EDITING.store(false, Ordering::Relaxed);
    set_high_contrast(false);
    CUSTOM.with(|slot| *slot.borrow_mut() = None);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub(in crate::ui) fn previewing() -> bool {
    PREVIEW.load(Ordering::Relaxed)
}

/// The presets of `385803` with `theme: LIGHT` are the first eight (Mint Apple to Desert Khaki); their tile carries
/// a white layer over the gradient, the dark ones a black one.
pub(in crate::ui) fn is_light(swatch: &Swatch) -> bool {
    if swatch.name == CUSTOM_NAME {
        return custom_params().is_some_and(|custom| custom.light);
    }
    swatch
        .layers
        .first()
        .and_then(|layer| layer.stops.first())
        .is_some_and(|(value, _)| value >> 8 == 0xff_ffff)
}

/// The palette under a colour theme (`theme` of the preset: LIGHT, or DARK which is this client's `Darker`).
pub(in crate::ui) fn base_of(swatch: &Swatch) -> Theme {
    if is_light(swatch) {
        Theme::Light
    } else {
        Theme::Darker
    }
}

/// The opacity of the black (dark) or white (light) layer a surface token gets over the gradient while a colour
/// theme is on: `--custom-background-gradient-*-opacity` of `.custom-theme-background.custom-client-theme` with the
/// mix amount 1 (`419070`). The surfaces that read `--background-gradient-high` (sidebar), `chat` (chat, member list)
/// and `highest` (chat input, user panel) use the token each is built from here.
fn level(name: &str, light: bool) -> Option<f32> {
    level_for(name, light, custom_mix_amount())
}

/// [`level`] for the mix amount `custom` of the user's own colours, or `None` for a preset.
fn level_for(name: &str, light: bool, custom: Option<f32>) -> Option<f32> {
    // (dark, light)
    // (dark offset, dark factor, light offset, light factor): opacity = offset + mix amount * 0.4 * factor; a preset's
    // mix amount is 1, a custom theme's comes from its intensity.
    let (dark, light_opacity) = match name {
        // `lowest` is the frame behind everything and the sidebars (`high`: 0.45 + 0.4 * 0.75, light 0.42 + 0.4 * 0.7).
        "--background-base-lowest" => ((0.45, 0.75), (0.42, 0.70)),
        // `chat`: 0.48 + 0.4 * 0.8, light 0.85 * (0.6 + 0.4). `highest`: 0.39 + 0.4 * 0.65, light
        // 0.95 * (0.8 + amount * 0.2) = 0.76 + 0.4 * 0.475. Under the user's own colours module 162772 (`dY`) raises
        // the two light factors to 0.95 and 1.
        "--background-base-lower" | "--channel-background-default" => (
            (0.48, 0.80),
            if custom.is_some() { (0.57, 0.95) } else { (0.51, 0.85) },
        ),
        "--background-base-low" | "--chat-background-default" | "--chat-background" => (
            (0.39, 0.65),
            if custom.is_some() { (0.80, 0.50) } else { (0.76, 0.475) },
        ),
        _ => return None,
    };
    let amount = custom.unwrap_or(1.);
    let (offset, factor) = if light { light_opacity } else { dark };
    Some(offset + amount * 0.4 * factor)
}

/// The colour a surface token resolves to while a colour theme is on, or `None` to use the palette's own.
#[cfg(test)]
fn overlay_opacity(name: &str, light: bool) -> Option<f32> {
    level(name, light)
}

pub(in crate::ui) fn overlay(name: &str) -> Option<Rgba> {
    let swatch = active()?;
    let light = is_light(swatch);
    if name == "--background-surface-high" {
        return Some(mid_surface(swatch, light));
    }
    let Some(opacity) = level(name, light) else {
        return mixed(name, swatch);
    };
    Some(layer(opacity, light))
}

/// "High Contrast Mode" (`contrastMode` "high" of the accessibility store): the colour resolver of module 646514 swaps
/// the listed semantic tokens for the raw colour of `high_contrast_tokens`.
#[cfg(not(test))]
static HIGH_CONTRAST: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
thread_local! {
    static HIGH_CONTRAST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// "Show on/off indicators" (`switchIconsEnabled`): the switch thumb carries a cross (off) or a tick (on), module 489718.
static SWITCH_ICONS: AtomicBool = AtomicBool::new(false);

pub(in crate::ui) fn switch_icons() -> bool {
    SWITCH_ICONS.load(Ordering::Relaxed)
}

pub(in crate::ui) fn high_contrast_enabled() -> bool {
    #[cfg(not(test))]
    {
        HIGH_CONTRAST.load(Ordering::Relaxed)
    }
    #[cfg(test)]
    {
        HIGH_CONTRAST.with(std::cell::Cell::get)
    }
}

fn set_high_contrast(on: bool) {
    #[cfg(not(test))]
    HIGH_CONTRAST.store(on, Ordering::Relaxed);
    #[cfg(test)]
    HIGH_CONTRAST.with(|slot| slot.set(on));
}

#[cfg(test)]
pub(in crate::ui) fn set_high_contrast_for_test(on: bool) {
    set_high_contrast(on);
}

/// `.slider_OnqacX .grabber_OnqacX` (`436803`) and `.slider_p3RiOL .grabber_p3RiOL` (`985768`):
/// `--border-normal` normally, `--border-strong` under `.high-contrast-mode`.
pub(in crate::ui) fn slider_grabber_border_token() -> &'static str {
    if high_contrast_enabled() {
        "--border-strong"
    } else {
        "--border-normal"
    }
}

pub(in crate::ui) fn high_contrast(name: &str, theme: dc_tokens::Theme) -> Option<Rgba> {
    if !high_contrast_enabled() {
        return None;
    }
    let table = super::high_contrast_tokens::TOKENS;
    let index = table.binary_search_by(|(key, _)| (*key).cmp(name)).ok()?;
    let column = match theme {
        dc_tokens::Theme::Dark => 0,
        dc_tokens::Theme::Light => 1,
        dc_tokens::Theme::Darker => 2,
        dc_tokens::Theme::Midnight => 3,
    };
    Some(rgba(table[index].1[column]))
}

/// The cards of the member list and the like (`--background-surface-high`) while a colour theme is on: the official
/// card paints the preset's gradient over its own box under a 0.70 white (light) or 0.75 black (dark) layer
/// (`background-image` of `container_g7esM5` in both preview captures). A flat colour stands in for the gradient:
/// the layer over the middle of the preset's first and last colour.
fn mid_surface(swatch: &Swatch, light: bool) -> Rgba {
    let stops = swatch.layers.last().map_or(&[][..], |layer| layer.stops);
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return rgba(0);
    };
    let mid = |shift: u32| ((first.0 >> shift) & 0xff).midpoint((last.0 >> shift) & 0xff);
    let under = [mid(24), mid(16), mid(8)].map(|channel| channel as f32 / 255.);
    let amount = custom_mix_amount().unwrap_or(1.);
    let (over, opacity) = if light {
        (1., 0.42 + amount * 0.28)
    } else {
        (0., 0.45 + amount * 0.3)
    };
    let mixed = under.map(|channel| channel * (1. - opacity) + over * opacity);
    Rgba {
        r: mixed[0],
        g: mixed[1],
        b: mixed[2],
        a: 1.,
    }
}

/// `--custom-background-gradient-highest-opacity` of `.custom-theme-background.custom-client-theme` (`419070`): dark
/// `0.39 + amount * 0.4 * 0.65`, light `0.95 * (0.8 + amount * 0.2)`, `amount` being the mix amount (1 for a preset).
/// The user's own colours (`custom`: their mix amount) have 1 for the light 0.95 (module 162772, `dY`).
fn highest_opacity(light: bool, custom: Option<f32>) -> f32 {
    let amount = custom.unwrap_or(1.);
    if light {
        (if custom.is_some() { 1. } else { 0.95 }) * (0.8 + amount * 0.2)
    } else {
        0.39 + amount * 0.4 * 0.65
    }
}

/// A surface that repaints the gradient instead of lying over the surface behind it: the chat input
/// (`--background-gradient-highest`: the window's gradient under the highest layer). It fills its parent out to the
/// outer edge of its `border`, so the parent has to be positioned, and it is drawn first.
pub(in crate::ui) fn cover(radius: f32, border: f32) -> Option<AnyElement> {
    let custom = custom_mix_amount();
    cover_with(
        radius,
        border,
        highest_opacity(true, custom),
        highest_opacity(false, custom),
    )
}

/// The user panel at the bottom of the sidebar (`.panels_pog62O`, module 4396's stylesheet): its background is
/// `var(--background-gradient-highest, var(--background-base-low))`, so under a colour theme it is opaque: the
/// window's gradient at its own place under the highest layer, out to the outer edge of its 1px border (CSS paints a
/// background under the border) with the 8px corners. Nothing of the channel list or the guild rail running behind
/// it shows through, and the sidebar's own layer does not add to it.
pub(in crate::ui) fn panels_cover() -> Option<AnyElement> {
    let custom = custom_mix_amount();
    cover_with(
        8.,
        1.,
        highest_opacity(true, custom),
        highest_opacity(false, custom),
    )
}

/// A surface filled with a level token (`--background-base-low`, `-lower`, `-lowest` and the chat ones) under a colour
/// theme, painted the way the official paints its `--background-gradient-*` surfaces: the window's gradient at its own
/// place under that level's layer, so it is opaque and comes out the colour of the surface of that level around it.
/// The token's flat colour is a translucent layer that lets whatever lies under it show through: an avatar under its
/// status ring, the rows under a floating panel. `None` while no colour theme is on or for a token that is no level.
pub(in crate::ui) fn token_cover(name: &str, radius: f32) -> Option<AnyElement> {
    let swatch = active()?;
    let light = is_light(swatch);
    let opacity = level(name, light)?;
    cover_with(radius, 0., opacity, opacity)
}

/// `background: var(--background-gradient-high, …)` (`.mainCard_BkGrJJ`): the gradient under its `high` layer, which
/// is the opacity `level` gives `--background-base-lowest`. A gradient is an image, so the plain colours an element
/// takes on hover or while open stay under it. `None` while no colour theme is on.
pub(in crate::ui) fn high_cover(radius: f32) -> Option<AnyElement> {
    token_cover("--background-base-lowest", radius)
}

/// The fill of a panel laid over the chat's own surface whose background is the chat's as well
/// (`var(--background-gradient-chat, var(--background-base-lower))`, such as `.aside_HbUF2J`). The official repaints
/// the window's gradient there, so the panel comes out the colour of the chat around it; the token's flat colour is a
/// translucent layer that would darken that surface a second time. `None` under a colour theme: the chat's shows.
pub(in crate::ui) fn over_chat_fill() -> Option<Rgba> {
    active().is_none().then(|| color("--background-base-lower"))
}

/// The header bar of a page that already lies on the chat's surface, in place of [`header_bar_background`]'s
/// translucent layer. It goes under the bar's 1px bottom border too, which is translucent. `None` while no colour
/// theme is on.
pub(in crate::ui) fn header_bar_cover() -> Option<AnyElement> {
    active()?;
    bar_cover(header_bar_opacity(custom_mix_amount().unwrap_or(1.)))
}

/// [`header_bar_cover`] for a channel's own header (`.title_z_gUBg`), see [`chat_header_bar_background`].
pub(in crate::ui) fn chat_header_bar_cover() -> Option<AnyElement> {
    bar_cover(chat_header_opacity(is_light(active()?), custom_mix_amount()))
}

fn bar_cover(opacity: f32) -> Option<AnyElement> {
    let cover = cover_with(0., 0., opacity, opacity)?;
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom(px(-1.))
            .child(cover)
            .into_any_element(),
    )
}

/// What a page's 1px top border (`border-top: 1px solid var(--app-frame-border)`) lies on. The border alone is
/// translucent, and under a colour theme nothing covers the window's gradient in the content column: over it, the
/// border came out as a bright line under the title bar.
#[derive(Clone, Copy)]
pub(in crate::ui) enum BorderOver {
    /// The element's own background, already painted under the row.
    Painted,
    /// The chat's surface (`.chat_z_gUBg`, 264141; `.container_zrUwGA`, 599618): `--background-gradient-chat`, else
    /// `--background-base-lowest`.
    Chat,
    /// The chat's surface on a page whose own colour is `--background-base-lower` without a theme
    /// (`.container_nMe-a6`, dda4d7: `background-color: var(--background-gradient-chat, var(--background-base-lower))`).
    ChatOnLower,
    /// No background of the page: the window's own, `.bg_Fd0FEH` (555956):
    /// `var(--background-gradient-app-frame, var(--background-base-lowest))` (`.container_I4BhVZ`, 228393).
    Frame,
}

/// `--custom-background-gradient-higher-opacity`, the app frame's (`--custom-background-gradient-opacity-app-frame`)
/// of `.custom-client-theme` (419070): dark `0.42 + amount * 0.4 * 0.7`, light `0.325 + amount * 0.5 * 0.65`.
fn frame_opacity(light: bool, amount: f32) -> f32 {
    if light {
        0.325 + amount * 0.5 * 0.65
    } else {
        0.42 + amount * 0.4 * 0.7
    }
}

/// `--background-gradient-app-frame` over the bare window gradient while a colour theme is on: what the window shows
/// where no surface of a page lies (`.bg_Fd0FEH`, 555956). `None` without a colour theme.
pub(in crate::ui) fn app_frame_layer() -> Option<Rgba> {
    let swatch = active()?;
    let light = is_light(swatch);
    Some(layer(
        frame_opacity(light, custom_mix_amount().unwrap_or(1.)),
        light,
    ))
}

/// Which top corner of a surface is rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Side {
    Left,
    Right,
}

/// What shows outside a rounded top corner of a surface beside the app's frame: the frame, over whatever the surface or
/// the window painted in that corner. The gradient changes too little over the corner's few pixels to be drawn there, so
/// it is one colour. `None` while no colour theme is on.
pub(in crate::ui) fn frame_corner(radius: f32, side: Side) -> Option<AnyElement> {
    let swatch = active()?;
    let frame = app_frame_layer()?;
    let corner = gpui::canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let size = window.viewport_size();
            let at = match side {
                Side::Left => bounds.origin,
                Side::Right => bounds.top_right(),
            };
            let behind = gradient_at(
                swatch,
                (f32::from(at.x), f32::from(at.y)),
                (f32::from(size.width), f32::from(size.height)),
            );
            let sign = if side == Side::Left { 1. } else { -1. };
            crate::ui::clips::paint_corner_cut(
                window,
                (f32::from(at.x), f32::from(at.y)),
                (sign, 1.),
                radius,
                under_layer(behind, frame),
            );
        },
    )
    .absolute()
    .top_0()
    .size(px(radius));
    Some(match side {
        Side::Left => corner.left_0().into_any_element(),
        Side::Right => corner.right_0().into_any_element(),
    })
}

/// `behind` as it comes out under the translucent `layer`, opaque.
fn under_layer(behind: [u8; 3], layer: Rgba) -> Rgba {
    let mix = |behind: u8, over: f32| f32::from(behind) / 255. * (1. - layer.a) + over * layer.a;
    Rgba {
        r: mix(behind[0], layer.r),
        g: mix(behind[1], layer.g),
        b: mix(behind[2], layer.b),
        a: 1.,
    }
}

/// A header bar's background, `.themed_ybUK7Z` (436803): `--background-gradient-lower` in a dark theme,
/// `--background-gradient-lowest` in a light one. Under `.custom-client-theme` (419070) both are the window's gradient
/// under `0.51 + amount * 0.4 * 0.85`, darker than the chat surface below the header in a dark theme. Without a colour
/// theme, the fill a CSS theme gives the bar, else `--__header-bar-background`: `--background-base-lower`.
pub(in crate::ui) fn header_bar_background() -> Rgba {
    header_background(|_, custom| header_bar_opacity(custom.unwrap_or(1.)))
}

/// The header of a channel (`title_z_gUBg`, module 408593): [`header_bar_background`], but in a light theme its
/// `--background-gradient-lowest` is `--background-gradient-chat` (264141), so it is the chat's surface.
pub(in crate::ui) fn chat_header_bar_background() -> Rgba {
    header_background(chat_header_opacity)
}

/// The opacity of a channel header's layer over the gradient, `custom` as in [`level_for`].
fn chat_header_opacity(light: bool, custom: Option<f32>) -> f32 {
    level_for("--background-base-lower", true, custom)
        .filter(|_| light)
        .unwrap_or_else(|| header_bar_opacity(custom.unwrap_or(1.)))
}

fn header_background(opacity: impl FnOnce(bool, Option<f32>) -> f32) -> Rgba {
    crate::ui::theme_header_bar_bg()
        .filter(|fill| fill.a > 0. || active().is_none())
        .or_else(|| crate::ui::theme_chat_card().and_then(|_| crate::ui::theme_chat_bg()))
        .unwrap_or_else(|| match active() {
            Some(swatch) => {
                let light = is_light(swatch);
                layer(opacity(light, custom_mix_amount()), light)
            }
            None => color("--background-base-lower"),
        })
}

fn header_bar_opacity(amount: f32) -> f32 {
    0.51 + amount * 0.4 * 0.85
}

fn border_surface(over: BorderOver) -> Option<Rgba> {
    let themed = active().is_some();
    match over {
        BorderOver::Painted => None,
        BorderOver::Chat if themed => Some(color("--background-base-lower")),
        BorderOver::Chat => Some(color("--background-base-lowest")),
        BorderOver::ChatOnLower => Some(color("--background-base-lower")),
        BorderOver::Frame => app_frame_layer().or_else(|| Some(color("--background-base-lowest"))),
    }
}

/// The 1px top border of a page beside the channel list as a row in the flow, over `over`. The border is a fill of
/// its own over the background: the quad shader mirrors a pixel about the quad's centre to pick its border, so a 1px
/// quad's single row reads the bottom border (none).
pub(in crate::ui) fn frame_border_row(over: BorderOver) -> gpui::Div {
    div()
        .flex_none()
        .h(px(1.))
        .when_some(border_surface(over), |row, surface| row.bg(surface))
        .child(div().size_full().bg(color("--app-frame-border")))
}

/// The same border laid over the top row of a positioned parent (its padding box), for a page that keeps the row as
/// 1px of top padding.
pub(in crate::ui) fn frame_border_overlay(over: BorderOver) -> gpui::Div {
    frame_border_row(over)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
}

/// `.custom-theme-background .panels_pog62O { border-color: var(--app-frame-border) }`: the user panel's border while
/// a colour theme is on, `--border-muted` otherwise.
pub(in crate::ui) fn panels_border() -> &'static str {
    if active().is_some() {
        "--app-frame-border"
    } else {
        "--border-muted"
    }
}

/// `.custom-theme-background .menu_M3qk4j{border:1px solid var(--border-strong)}` (stylesheet 952007): a menu's
/// border while a colour theme is on, `--border-subtle` (`.menu_M3qk4j`) otherwise. The chat's date divider
/// (`.custom-theme-background .divider_4TfzT5`, `560338`) changes between the same two.
pub(in crate::ui) fn menu_border() -> &'static str {
    menu_border_for(active().is_some())
}

fn menu_border_for(themed: bool) -> &'static str {
    if themed {
        "--border-strong"
    } else {
        "--border-subtle"
    }
}

/// The fill of the cards of a message: the translucent `--background-mod-subtle` while a colour theme is on
/// (`.custom-theme-background` with `.embedFull_XyW1ZT`, `.file_-9z-XO` and `.container_rc97-L`),
/// `--background-surface-high` otherwise.
pub(in crate::ui) fn card_fill() -> &'static str {
    if active().is_some() {
        "--background-mod-subtle"
    } else {
        "--background-surface-high"
    }
}

/// The fill of a box of the user panel (`.custom-theme-background .panel_8eCwJY`, `.panel_JnchWv`, `.panel_UQqFnR` and
/// `.quickBar_y2dW7E`: `background: unset`): none while a colour theme is on, so the panel's own surface shows.
pub(in crate::ui) fn panel_fill() -> Option<Rgba> {
    active()
        .is_none()
        .then(|| color("--background-surface-high"))
}

/// The surface of the user panel again, over something drawn on it, with only the top left corner rounded: what a cut
/// out corner of a picture shows. `None` while no colour theme is on.
pub(in crate::ui) fn panel_corner_cover(top_left: f32) -> Option<AnyElement> {
    let custom = custom_mix_amount();
    cover_corners(
        gpui::Corners {
            top_left: px(top_left),
            ..gpui::Corners::default()
        },
        0.,
        highest_opacity(true, custom),
        highest_opacity(false, custom),
    )
}

/// The wide buttons of the voice panel (`.custom-theme-background .button_9U6LUN .buttonColor_9U6LUN`): the window's
/// gradient under its `low` layer, and under the `high` one while the pointer is over the `group` they are in. They
/// go first in a positioned box with a 1px border. `None` while no colour theme is on.
pub(in crate::ui) fn wide_button_covers(radius: f32, group: &'static str) -> Option<[AnyElement; 2]> {
    active()?;
    let amount = custom_mix_amount().unwrap_or(1.);
    let low = cover_with(radius, 1., 0.45 + amount * 0.3, 0.48 + amount * 0.32)?;
    let high = cover_with(radius, 1., 0.42 + amount * 0.28, 0.45 + amount * 0.3)?;
    let hovered = div()
        .absolute()
        .inset_0()
        .invisible()
        .group_hover(group, |style| style.visible())
        .child(high);
    Some([low, hovered.into_any_element()])
}

/// Whether the CSS theme sets the variable `name` itself, which then wins over the rule of the colour theme. Messages
/// ask while they are drawn, so the answers are kept until the stylesheet or the palette changes.
fn css_sets(name: &str) -> bool {
    /// The variables asked for.
    const CSS_OWN: [&str; 5] = [
        "--reaction-background-default",
        "--reaction-background-reacted-default",
        "--reaction-text-reacted-default",
        "--channel-text-area-placeholder",
        "--spoiler-hidden-background",
    ];
    type Known = ((u64, bool), Theme, [bool; CSS_OWN.len()]);
    thread_local! {
        static KNOWN: std::cell::Cell<Option<Known>> = const { std::cell::Cell::new(None) };
    }
    let sets = |name: &str| crate::ui::theme_declared(name).is_some();
    let (Some(css), Some(at)) = (
        crate::themes::look(),
        CSS_OWN.iter().position(|own| *own == name),
    ) else {
        return sets(name);
    };
    // No CSS theme is on.
    if !css.1 {
        return false;
    }
    let palette = theme();
    if let Some((of, on, known)) = KNOWN.get()
        && of == css
        && on == palette
    {
        return known[at];
    }
    let known = CSS_OWN.map(sets);
    KNOWN.set(Some((css, palette, known)));
    known[at]
}

/// Fill and border of a reaction (`mine`: the user's own) while a colour theme is on, with the pointer over it or not:
/// `.custom-theme-background .reaction_MmKct8`, `.reactionMe_MmKct8` and `.reactionBtn_MmKct8` (17256). `None`
/// without a colour theme, or when the CSS theme sets the reaction's own colour.
pub(in crate::ui) fn reaction_look(mine: bool) -> Option<(Rgba, Rgba)> {
    active()?;
    let own = if mine {
        "--reaction-background-reacted-default"
    } else {
        "--reaction-background-default"
    };
    if css_sets(own) {
        return None;
    }
    Some(if mine {
        let brand = color("--brand-500");
        (Rgba { a: 0.15, ..brand }, brand)
    } else {
        (color("--background-mod-subtle"), color("--border-strong"))
    })
}

/// The count of the user's own reaction: `.custom-theme-background .reactionMe_MmKct8 .reactionCount_MmKct8` (17256).
pub(in crate::ui) fn own_reaction_count() -> Rgba {
    const OWN: &str = "--reaction-text-reacted-default";
    let themed = active().is_some() && !css_sets(OWN);
    color(if themed { "--text-brand" } else { OWN })
}

/// The fill of code in a message: `.custom-theme-background .markup_ku1OHH code` (`color-mix(in oklab,
/// var(--background-code) 95%, var(--white))`), or `--background-code` without a colour theme.
pub(in crate::ui) fn code_fill() -> Rgba {
    thread_local! {
        /// The two colours last mixed and what they made.
        static MIX: std::cell::Cell<Option<[Rgba; 3]>> = const { std::cell::Cell::new(None) };
    }
    let own = color("--background-code");
    if active().is_none() {
        return own;
    }
    let white = color("--white");
    if let Some([code, with, mixed]) = MIX.get()
        && code == own
        && with == white
    {
        return mixed;
    }
    let mixed = crate::ui::profile_theme::mix_oklab_fraction(own, white, 0.95);
    MIX.set(Some([own, white, mixed]));
    mixed
}

/// The user's own colours are on over a dark palette: `.theme-dark.custom-theme-background.custom-client-theme`. A
/// preset has only the first two classes (modules 590703 and 162772).
fn dark_custom() -> bool {
    ACTIVE.load(Ordering::Relaxed) == CUSTOM_ACTIVE && theme() != Theme::Light
}

/// `color-mix(in oklab, <colour> 40%, transparent)`.
fn faint(colour: Rgba) -> Rgba {
    Rgba {
        a: colour.a * 0.4,
        ..colour
    }
}

/// The icon and name of a muted channel under the user's own colours in dark
/// (`.custom-client-theme .modeMuted_TNyK-N .name_TNyK-N`, f4b2f93f); under the pointer they are
/// `--interactive-text-hover`. `None` otherwise.
pub(in crate::ui) fn muted_channel_color() -> Option<Rgba> {
    dark_custom().then(|| faint(color("--text-muted")))
}

/// The hint of a message box (`.placeholder_SHcSVi`): fainter text under the user's own colours in dark,
/// `--channel-text-area-placeholder` otherwise and when the CSS theme sets that.
pub(crate) fn message_placeholder() -> Rgba {
    const OWN: &str = "--channel-text-area-placeholder";
    if dark_custom() && !css_sets(OWN) {
        faint(color("--text-default"))
    } else {
        color(OWN)
    }
}

/// The colour a hidden spoiler in the text of an embed takes: `.theme-dark.custom-theme-background .embedFull_XyW1ZT`
/// sets `--__spoiler-background-color--hidden` to `--primary-760`.
pub(in crate::ui) fn embed_spoiler() -> &'static str {
    const OWN: &str = "--spoiler-hidden-background";
    if active().is_some() && theme() != Theme::Light && !css_sets(OWN) {
        "--primary-760"
    } else {
        OWN
    }
}

/// The cards of the member list (`--background-surface-high`): the window's gradient at the card's own place under a
/// 0.70 white (light) or 0.75 black (dark) layer; the Citrus capture's first card is `251,232,194` at the top, which
/// is the first stop under 0.70 white.
pub(in crate::ui) fn surface_cover(radius: f32) -> Option<AnyElement> {
    let amount = custom_mix_amount().unwrap_or(1.);
    cover_with(radius, 0., 0.42 + amount * 0.28, 0.45 + amount * 0.3)
}

/// A hovered member list card (`--background-gradient-higher` of `.custom-client-theme`, 419070): the window's gradient
/// under a `0.325 + amount * 0.5 * 0.65` white (light) or `0.42 + amount * 0.4 * 0.7` black (dark) layer.
pub(in crate::ui) fn surface_higher_cover(radius: f32) -> Option<AnyElement> {
    bordered_higher_cover(radius, 0.)
}

/// The same under a border `border` px wide: the card of an attached file (`.upload_JyxBSo`, 331249).
pub(in crate::ui) fn bordered_higher_cover(radius: f32, border: f32) -> Option<AnyElement> {
    let amount = custom_mix_amount().unwrap_or(1.);
    cover_with(radius, border, 0.325 + amount * 0.325, 0.42 + amount * 0.28)
}

/// The bars stacked on the text area (`.custom-theme-background .stackedBars_2x8-Qn`): the window's gradient under the
/// `lowest` layer in a dark theme (`0.54 + amount * 0.4 * 0.9`) and the `lower` one in a light theme
/// (`0.48 + amount * 0.4 * 0.8`), with the top corners rounded.
pub(in crate::ui) fn stacked_bar_cover(radius: f32) -> Option<AnyElement> {
    let amount = custom_mix_amount().unwrap_or(1.);
    let corners = gpui::Corners {
        top_left: px(radius),
        top_right: px(radius),
        bottom_left: px(0.),
        bottom_right: px(0.),
    };
    cover_corners(corners, 0., 0.48 + amount * 0.32, 0.54 + amount * 0.36)
}

/// How much of a surface covers the rows at `y` px down a fade that becomes the surface at `solid_at` px: the
/// complement of the scroller's mask (`linear-gradient(180deg, #000, transparent <solid_at>)` at the bottom).
pub(in crate::ui) fn fade_coverage(y: f32, solid_at: f32) -> f32 {
    if solid_at <= 0. {
        1.
    } else {
        (y / solid_at).clamp(0., 1.)
    }
}

/// The opacities that paint a surface of level `level` at `coverage` over what is already drawn, in two layers: the
/// window's gradient, then the black or white layer. Over content `c`, the gradient at `a` and the layer at `b` give
/// `b*L + (1-b)*a*G + (1-b)*(1-a)*c`, which is `coverage` times the surface (`level*L + (1-level)*G`) over the rows.
pub(in crate::ui) fn fade_opacities(coverage: f32, level: f32) -> (f32, f32) {
    let layer = coverage * level;
    let gradient = if layer >= 1. {
        0.
    } else {
        coverage * (1. - level) / (1. - layer)
    };
    (gradient, layer)
}

/// The scroller's bottom mask under a colour theme (`.gradientDefault_8AE1Qq` and the typing variants of module
/// 33176): the official client fades the rows out to show the surface behind them instead of laying a colour over
/// them. Here the surface of `name` (the window's gradient under that level's layer) is painted over the rows in 1px
/// bands, each at the mask's complement. `None` while no colour theme is on.
pub(in crate::ui) fn fade_cover(name: &str, solid_at: f32) -> Option<AnyElement> {
    let swatch = active()?;
    let light = is_light(swatch);
    let level = level(name, light)?;
    Some(
        gpui::canvas(
            move |_, window, _| {
                let size = window.viewport_size();
                backdrop_for(swatch, f32::from(size.width), f32::from(size.height))
            },
            move |bounds, picture, window, _| {
                let size = window.viewport_size();
                let whole = gpui::Bounds::new(gpui::point(px(0.), px(0.)), size);
                let height = f32::from(bounds.size.height);
                let mut y = 0.;
                while y < height {
                    let band = (height - y).min(1.);
                    let (gradient, layer_opacity) =
                        fade_opacities(fade_coverage(y + band / 2., solid_at), level);
                    let strip = gpui::Bounds::new(
                        gpui::point(bounds.origin.x, bounds.origin.y + px(y)),
                        gpui::size(bounds.size.width, px(band)),
                    );
                    window.with_element_opacity(Some(gradient), |window| {
                        let _ = window.paint_image(
                            strip,
                            whole,
                            gpui::Corners::default(),
                            picture.clone(),
                            0,
                            false,
                        );
                    });
                    window.paint_quad(gpui::fill(strip, layer(layer_opacity, light)));
                    y += band;
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element(),
    )
}

/// `outset`: how far the cover reaches past its parent's padding box on every side (a border's width, so it lies
/// under the border as a CSS background does).
fn cover_with(
    radius: f32,
    outset: f32,
    light_opacity: f32,
    dark_opacity: f32,
) -> Option<AnyElement> {
    cover_corners(
        gpui::Corners::all(px(radius)),
        outset,
        light_opacity,
        dark_opacity,
    )
}

/// The corners the gradient of a cover at `bounds` is drawn with. gpui rounds the part of a picture that lies inside
/// it, and the gradient ends at the window's edges: a card that ran past the window's bottom was rounded there, and
/// its layer showed black in the two gaps. A corner loses as much of its radius as its sides reach past the window.
fn corners_in_window(
    bounds: gpui::Bounds<gpui::Pixels>,
    window: gpui::Size<gpui::Pixels>,
    corners: gpui::Corners<gpui::Pixels>,
) -> gpui::Corners<gpui::Pixels> {
    let none = px(0.);
    let left = (-bounds.left()).max(none);
    let top = (-bounds.top()).max(none);
    let right = (bounds.right() - window.width).max(none);
    let bottom = (bounds.bottom() - window.height).max(none);
    gpui::Corners {
        top_left: (corners.top_left - left.max(top)).max(none),
        top_right: (corners.top_right - right.max(top)).max(none),
        bottom_right: (corners.bottom_right - right.max(bottom)).max(none),
        bottom_left: (corners.bottom_left - left.max(bottom)).max(none),
    }
}

fn cover_corners(
    corners: gpui::Corners<gpui::Pixels>,
    outset: f32,
    light_opacity: f32,
    dark_opacity: f32,
) -> Option<AnyElement> {
    let swatch = active()?;
    let light = is_light(swatch);
    let opacity = if light { light_opacity } else { dark_opacity };
    Some(
        gpui::canvas(
            move |_, window, _| {
                let size = window.viewport_size();
                backdrop_for(swatch, f32::from(size.width), f32::from(size.height))
            },
            move |bounds, picture, window, _| {
                let size = window.viewport_size();
                let _ = window.paint_image(
                    bounds,
                    gpui::Bounds::new(gpui::point(px(0.), px(0.)), size),
                    corners_in_window(bounds, size, corners),
                    picture,
                    0,
                    false,
                );
                let mut layer = gpui::fill(bounds, layer(opacity, light));
                layer.corner_radii = corners;
                window.paint_quad(layer);
            },
        )
        .absolute()
        .top(px(-outset))
        .left(px(-outset))
        .right(px(-outset))
        .bottom(px(-outset))
        .into_any_element(),
    )
}

/// The backdrop picture for the active theme and window size, made once per size.
fn backdrop_for(swatch: &'static Swatch, width: f32, height: f32) -> Arc<gpui::RenderImage> {
    BACKDROP.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (cache_id(), width as u32, height as u32);
        if cache.as_ref().map(|(known, _)| *known) != Some(key) {
            *cache = Some((key, backdrop_image(swatch, width, height)));
        }
        cache.as_ref().map(|(_, picture)| picture.clone()).unwrap()
    })
}

/// One shaded rectangle of the window's backdrop.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shade {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
}

/// The frame around the chat over the gradient: the title bar and the guild list (`--background-gradient-app-frame`:
/// `higher`, 0.42 + amount * 0.28 black, 0.325 + amount * 0.325 white) and the channel list (`guildSidebar_iar92T`
/// and `privateChannels_u88IQl`: `high`, 0.45 + amount * 0.3 black, 0.42 + amount * 0.28 white), both down to the
/// window's bottom edge. The captures (`appearance-theme-preview-dark`, `custom-theme-editor-nonnitro`) show the rail's
/// and the sidebar's colours unchanged in the 8px around the user panel and under it; the panel paints its own opaque
/// cover over them (`panels_cover`), so nothing is cut out for it here.
/// Three panels sit darker than the wall behind them: the title bar and guild rail share one opacity, and the
/// channel list has its own. Widths track collapsible bars and optional folder columns so dragged splits stay shaded.
fn backdrop_shades(
    width: f32,
    height: f32,
    title_h: f32,
    rail_w: f32,
    side_w: f32,
    light: bool,
    amount: f32,
) -> [Shade; 3] {
    let frame = frame_opacity(light, amount);
    let side = if light {
        0.42 + amount * 0.4 * 0.7
    } else {
        0.45 + amount * 0.4 * 0.75
    };
    let below_title = (height - title_h).max(0.);
    [
        Shade {
            x: 0.,
            y: 0.,
            w: width,
            h: title_h,
            opacity: frame,
        },
        Shade {
            x: 0.,
            y: title_h,
            w: rail_w,
            h: below_title,
            opacity: frame,
        },
        Shade {
            x: rail_w,
            y: title_h,
            w: side_w,
            h: below_title,
            opacity: side,
        },
    ]
}

fn position_horizontal_rail(shades: &mut [Shade; 3], top: f32, bottom: f32) {
    if top + bottom <= 0. {
        return;
    }
    let [title, rail, sidebar] = shades;
    rail.w = title.w;
    if bottom > 0. {
        rail.y += (rail.h - bottom).max(0.);
    }
    rail.h = top + bottom;
    sidebar.y += top;
    sidebar.h = (sidebar.h - rail.h).max(0.);
}

/// A black (dark) or white (light) layer of `opacity`.
fn layer(opacity: f32, light: bool) -> Rgba {
    let base = if light {
        0xffff_ff00_u32
    } else {
        0x0000_0000_u32
    };
    rgba(base | (opacity * 255.).round() as u32)
}

/// The gradient painted behind the whole window, `width` by `height` pixels: the preset's last layer, CSS angle and
/// stop positions (`--custom-theme-background`).
pub(in crate::ui) fn gradient_pixels(swatch: &Swatch, width: u32, height: u32) -> image::RgbaImage {
    let mut picture = image::RgbaImage::new(width.max(1), height.max(1));
    let Some(layer) = swatch.layers.last() else {
        return picture;
    };
    let along = along_gradient(layer.angle, width as f32, height as f32);
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let [r, g, b] = colour_at(layer.stops, along(x as f32 + 0.5, y as f32 + 0.5));
        *pixel = image::Rgba([r, g, b, 255]);
    }
    picture
}

/// Where a point of a `w` by `h` box lies on the line of a CSS gradient of `angle` degrees, from 0 to 1.
fn along_gradient(angle: f32, w: f32, h: f32) -> impl Fn(f32, f32) -> f32 {
    let radians = angle.to_radians();
    let (dx, dy) = (radians.sin(), -radians.cos());
    let length = (w * dx).abs() + (h * dy).abs();
    move |x, y| ((x - w / 2.) * dx + (y - h / 2.) * dy) / length + 0.5
}

/// The colour of the window's gradient at `at`.
fn gradient_at(swatch: &Swatch, at: (f32, f32), window: (f32, f32)) -> [u8; 3] {
    swatch.layers.last().map_or([0; 3], |layer| {
        colour_at(
            layer.stops,
            along_gradient(layer.angle, window.0, window.1)(at.0, at.1),
        )
    })
}

fn colour_at(stops: &[(u32, f32)], at: f32) -> [u8; 3] {
    let channels = |value: u32| [(value >> 24) as u8, (value >> 16) as u8, (value >> 8) as u8];
    let Some(first) = stops.first() else {
        return [0; 3];
    };
    if at <= first.1 {
        return channels(first.0);
    }
    for pair in stops.windows(2) {
        let ((from, start), (to, end)) = (pair[0], pair[1]);
        if at <= end {
            let t = if end > start {
                (at - start) / (end - start)
            } else {
                1.
            };
            let (a, b) = (channels(from), channels(to));
            return [0, 1, 2]
                .map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round() as u8);
        }
    }
    channels(stops.last().map_or(0, |last| last.0))
}

/// The window's backdrop: the active colour theme's gradient, one pixel per four of the window.
fn backdrop_image(swatch: &'static Swatch, width: f32, height: f32) -> Arc<gpui::RenderImage> {
    let picture = gradient_pixels(
        swatch,
        (width / 4.).ceil() as u32,
        (height / 4.).ceil() as u32,
    );
    // `RenderImage` frames are BGRA.
    let mut picture = picture;
    for pixel in picture.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new(vec![image::Frame::new(picture)]))
}

/// `--custom-theme-base-color` and `--custom-theme-text-color` of a preset (module 345815 `i`, fed by `162772` `m`
/// with the preset's first and last colour): the lighter and the darker of the two by luminance, the darker one
/// standing in for the lighter when it has no hue; the base is the darker (dark theme, lightness .05) or lighter (light
/// theme, .9) one at full saturation, the text colour the lighter (dark) or darker (light) one at full saturation and
/// a lightness of .8 or .95 (dark) or .25 or .15 (light), the first for hues from 200 to 300.
struct ThemeMix {
    base: Rgba,
    text: Rgba,
    /// `--custom-theme-base-color-amount` and `--custom-theme-text-color-amount`, in percent.
    base_amount: f32,
    text_amount: f32,
    /// `--custom-theme-border-color-amount`: 5% for a custom theme (module 162772 `u`); a preset leaves it unset and
    /// the border tokens fall back to the base amount.
    border_amount: f32,
}

fn luminance(colour: Rgba) -> f32 {
    let linear = |c: f32| {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
}

/// The variables of a custom theme (module 162772 `u`, fed by the editor's colours, direction, `baseMix` and theme):
/// the dark theme mixes `darkest` at saturation 1 and lightness .05 into the base tokens by 60 + 0.4 * (100 - mix)
/// percent and `darkest` at lightness (100 - 0.1 * (100 - mix)) / 100 into the text tokens by 30 percent; the light
/// theme mixes `lightest` at saturation 1 and lightness .9 by 30 - 0.2 * mix percent and `lightest` at lightness
/// 0.05 * (100 - mix) / 100 into the text by 40 percent. Lightness is written with `toFixed(2)`.
fn custom_theme_mix(custom: &Custom) -> ThemeMix {
    let colours: Vec<Rgba> = custom
        .colors
        .iter()
        .map(|rgb| rgba(rgb << 8 | 0xff))
        .collect();
    let by_luminance = |pick_max: bool| {
        let mut best = colours.first().copied().unwrap_or(rgba(0x5865f2ff));
        for colour in &colours {
            let better = if pick_max {
                luminance(*colour) > luminance(best)
            } else {
                luminance(*colour) < luminance(best)
            };
            if better {
                best = *colour;
            }
        }
        best
    };
    let rounded = |lightness: f32| (lightness * 100.).round() / 100.;
    let hsl = |colour: Rgba| -> Hsla { colour.into() };
    let with = |colour: Rgba, saturation: Option<f32>, lightness: f32| -> Rgba {
        let own = hsl(colour);
        Hsla {
            s: saturation.unwrap_or(own.s),
            l: lightness,
            a: 1.,
            ..own
        }
        .into()
    };
    let inverse = 100. - custom.base_mix;
    if custom.light {
        let lightest = by_luminance(true);
        ThemeMix {
            base: with(lightest, Some(1.), 0.9),
            text: with(lightest, None, rounded(0.05 * inverse / 100.)),
            base_amount: 30. - 0.2 * custom.base_mix,
            text_amount: 40.,
            border_amount: CUSTOM_BORDER_AMOUNT,
        }
    } else {
        let darkest = by_luminance(false);
        ThemeMix {
            base: with(darkest, Some(1.), 0.05),
            text: with(darkest, None, rounded((100. - 0.1 * inverse) / 100.)),
            base_amount: 60. + 0.4 * inverse,
            text_amount: 30.,
            border_amount: CUSTOM_BORDER_AMOUNT,
        }
    }
}

fn theme_mix(swatch: &Swatch) -> ThemeMix {
    if swatch.name == CUSTOM_NAME
        && let Some(custom) = custom_params()
    {
        return custom_theme_mix(&custom);
    }
    let stops = swatch.layers.last().map_or(&[][..], |layer| layer.stops);
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return ThemeMix {
            base: rgba(0x000000ff),
            text: rgba(0xffffffff),
            base_amount: BASE_AMOUNT,
            text_amount: TEXT_AMOUNT,
            border_amount: BASE_AMOUNT,
        };
    };
    let (primary, secondary) = (rgba(first.0 | 0xff), rgba(last.0 | 0xff));
    let (lighter, mut darker) = if luminance(primary) > luminance(secondary) {
        (primary, secondary)
    } else {
        (secondary, primary)
    };
    let dark = !is_light(swatch);
    let hsl = |colour: Rgba| -> Hsla { colour.into() };
    if hsl(darker).s == 0. {
        darker = lighter;
    }
    let with = |colour: Rgba, lightness: f32| -> Rgba {
        Hsla {
            s: 1.,
            l: lightness,
            a: 1.,
            ..hsl(colour)
        }
        .into()
    };
    let text_source = if dark { lighter } else { darker };
    let hue = hsl(text_source).h * 360.;
    let blue = (200. ..=300.).contains(&hue);
    let text_lightness = match (dark, blue) {
        (true, true) => 0.8,
        (true, false) => 0.95,
        (false, true) => 0.25,
        (false, false) => 0.15,
    };
    ThemeMix {
        base: if dark {
            with(darker, 0.05)
        } else {
            with(lighter, 0.9)
        },
        text: with(text_source, text_lightness),
        base_amount: BASE_AMOUNT,
        text_amount: TEXT_AMOUNT,
        border_amount: BASE_AMOUNT,
    }
}

fn to_oklab(colour: Rgba) -> [f32; 3] {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (linear(colour.r), linear(colour.g), linear(colour.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn from_oklab(lab: [f32; 3], alpha: f32) -> Rgba {
    let l = (lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2]).powi(3);
    let m = (lab[0] - 0.105_561_346 * lab[1] - 0.063_854_17 * lab[2]).powi(3);
    let s = (lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2]).powi(3);
    let channel = |linear: f32| {
        let linear = linear.clamp(0., 1.);
        if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1. / 2.4) - 0.055
        }
    };
    Rgba {
        r: channel(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_93 * s),
        g: channel(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s),
        b: channel(-0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s),
        a: alpha,
    }
}

/// `color-mix(in oklab, <own> 100%, <with> <amount>%)`: the percentages add to more than 100, so they are scaled to
/// share it, `with` getting `amount / (100 + amount)`.
fn mix_oklab(own: Rgba, with: Rgba, amount_percent: f32) -> Rgba {
    let weight = amount_percent / (100. + amount_percent);
    let (a, b) = (to_oklab(own), to_oklab(with));
    from_oklab([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * weight), own.a)
}

/// The default amounts of a preset (`Zk`): 50% base, 38% text.
const BASE_AMOUNT: f32 = 50.;
const TEXT_AMOUNT: f32 = 38.;
/// `--custom-theme-border-color-amount: 5%` of a custom theme (module 162772 `u`).
const CUSTOM_BORDER_AMOUNT: f32 = 5.;

/// The mix of the active theme, made once per theme.
fn active_mix(swatch: &'static Swatch) -> std::rc::Rc<ThemeMix> {
    thread_local! {
        static CACHE: std::cell::RefCell<Option<(usize, std::rc::Rc<ThemeMix>)>> = const { std::cell::RefCell::new(None) };
    }
    let index = cache_id();
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.as_ref().map(|(known, _)| *known) != Some(index) {
            *cache = Some((index, std::rc::Rc::new(theme_mix(swatch))));
        }
        cache.as_ref().map(|(_, mix)| mix.clone()).unwrap()
    })
}

/// A token the theme mixes with its base colour or its text colour (see `theme_mix_tokens`), mixed.
fn mixed(name: &str, swatch: &'static Swatch) -> Option<Rgba> {
    use super::theme_mix_tokens as tokens;
    let light = is_light(swatch);
    let (base, text) = if light {
        (tokens::BASE_LIGHT, tokens::TEXT_LIGHT)
    } else {
        (tokens::BASE_DARK, tokens::TEXT_DARK)
    };
    if tokens::BORDER.binary_search(&name).is_ok() {
        let mix = active_mix(swatch);
        return Some(mix_oklab(
            rgba(theme().color(name)),
            mix.base,
            mix.border_amount,
        ));
    }
    let is_base = base.binary_search(&name).is_ok() || tokens::TRANSLUCENT.binary_search(&name).is_ok();
    if !is_base && text.binary_search(&name).is_err() {
        return None;
    }
    let own = rgba(theme().color(name));
    let mix = active_mix(swatch);
    Some(if is_base {
        mix_oklab(own, mix.base, mix.base_amount)
    } else {
        mix_oklab(own, mix.text, mix.text_amount)
    })
}

/// A token as an element's plain `background-color` reads it (`background-color: var(--background-base-lower)`), not
/// as one of the gradient surfaces (`background: var(--background-gradient-chat, var(--background-base-lower))`).
/// Under a colour theme the official's palette token is opaque: the palette colour with the theme's base colour mixed
/// in (`theme_mix_tokens`). `color()` gives the level tokens as the translucent layer of the gradient surface, which
/// is right for the surfaces laid on the window's gradient and doubles up on a card inside one of them (the audio
/// player's `wrapperAudio_FJ99sr` came out nearly black in the chat). Without a colour theme this is `color()`.
pub(in crate::ui) fn solid(name: &str) -> Rgba {
    if let Some(swatch) = active()
        && let Some(mixed) = mixed(name, swatch)
    {
        return mixed;
    }
    crate::ui::color(name)
}

/// A panel colour of the palette with the theme's base colour mixed in, as the preview panel of the captures.
pub(super) fn tinted(name: &str) -> Rgba {
    let own = rgba(theme().color(name));
    let Some(swatch) = active() else {
        return own;
    };
    let mix = active_mix(swatch);
    mix_oklab(own, mix.base, mix.base_amount)
}

fn theme_value(theme: Theme) -> u8 {
    match theme {
        Theme::Dark => 0,
        Theme::Light => 1,
        Theme::Darker => 2,
        Theme::Midnight => 3,
    }
}

fn theme_from(value: u8) -> Theme {
    match value {
        0 => Theme::Dark,
        1 => Theme::Light,
        3 => Theme::Midnight,
        _ => Theme::Darker,
    }
}

const PANEL_WIDTH: f32 = 298.;

impl Root {
    /// A colour tile or "Preview Theme": Nitro applies and saves the theme, any other account previews it.
    pub(super) fn pick_client_theme(&mut self, name: &'static str, cx: &mut Context<Self>) {
        let Some(index) = SWATCHES.iter().position(|swatch| swatch.name == name) else {
            return;
        };
        if self.premium() == dc_state::premium::PremiumType::None {
            self.enter_theme_preview(index, cx);
            return;
        }
        self.apply_client_theme(index, cx);
    }

    /// Settings close and the whole app takes the colour theme, with the panel on the right (`Preview Theme`).
    fn enter_theme_preview(&mut self, index: usize, cx: &mut Context<Self>) {
        if !previewing() {
            SAVED_THEME.store(theme_value(theme()), Ordering::Relaxed);
            SAVED_ACTIVE.store(ACTIVE.load(Ordering::Relaxed), Ordering::Relaxed);
            PREVIEW.store(true, Ordering::Relaxed);
        }
        ACTIVE.store(index + 1, Ordering::Relaxed);
        set_theme(base_of(&SWATCHES[index]));
        self.close_settings(cx);
        cx.refresh_windows();
    }

    /// Settings close and the whole app takes the editor's theme, with the editor panel on the right.
    pub(super) fn enter_custom_theme_editor(&mut self, custom: &Custom, cx: &mut Context<Self>) {
        if !previewing() {
            SAVED_THEME.store(theme_value(theme()), Ordering::Relaxed);
            SAVED_ACTIVE.store(ACTIVE.load(Ordering::Relaxed), Ordering::Relaxed);
            PREVIEW.store(true, Ordering::Relaxed);
        }
        EDITING.store(true, Ordering::Relaxed);
        show_custom(custom);
        self.close_settings(cx);
        cx.refresh_windows();
    }

    /// "Apply" of the custom theme editor: the preview mode ends and the theme it showed is the one kept (the next
    /// frame puts the saved theme on screen), where "Exit Preview" would put the old one back.
    pub(super) fn end_custom_theme_editor(&mut self, cx: &mut Context<Self>) {
        PREVIEW.store(false, Ordering::Relaxed);
        EDITING.store(false, Ordering::Relaxed);
        self.custom_theme_closed();
        cx.refresh_windows();
        cx.notify();
    }

    /// "Exit Preview": the palette and colour theme from before.
    pub(in crate::ui) fn exit_theme_preview(&mut self, cx: &mut Context<Self>) {
        if !PREVIEW.swap(false, Ordering::Relaxed) {
            return;
        }
        EDITING.store(false, Ordering::Relaxed);
        self.custom_theme_closed();
        // The saved theme (a custom one included) is put on screen again by the next frame.
        self.reset_theme_sync();
        ACTIVE.store(SAVED_ACTIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        set_theme(theme_from(SAVED_THEME.load(Ordering::Relaxed)));
        cx.refresh_windows();
        cx.notify();
    }

    /// Nitro: the colour theme is drawn now and saved as `appearance.theme` and the gradient preset id.
    fn apply_client_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        let swatch = &SWATCHES[index];
        let Some(id) = preset_id(swatch.name) else {
            return;
        };
        let theme = super::theme_state::proto_of(base_of(swatch));
        self.theme_choose_preset(super::theme_state::Pick {
            theme,
            preset: Some(id),
        });
        cx.refresh_windows();
        cx.notify();
    }

    /// Capture only: a colour theme on screen for this run, nothing saved or sent. `preset <name or id>`,
    /// `custom <rrggbb[,rrggbb...]> <angle> <base mix> dark|light`, `off`. Run it after the start has settled: a later
    /// change of the account's theme puts the saved one back.
    #[cfg(feature = "capture")]
    pub(crate) fn script_client_theme(&mut self, words: &[&str]) -> String {
        match words {
            ["off"] => {
                show_preset(None);
                set_theme(Theme::Darker);
                "off".to_owned()
            }
            ["preset", name @ ..] if !name.is_empty() => {
                let name = name.join(" ");
                let id = name.parse::<u64>().ok().or_else(|| preset_id(&name));
                let Some(index) = id.and_then(swatch_of_preset) else {
                    return format!("no preset {name}");
                };
                set_theme(base_of(&SWATCHES[index]));
                show_preset(id);
                format!("preset {}", SWATCHES[index].name)
            }
            ["custom", colours, angle, base_mix, mode] => {
                let colors: Result<Vec<u32>, _> = colours
                    .split(',')
                    .map(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16))
                    .collect();
                let (Ok(colors), Ok(angle), Ok(base_mix)) =
                    (colors, angle.parse::<f32>(), base_mix.parse::<f32>())
                else {
                    return "cannot read the custom theme".to_owned();
                };
                show_custom(&Custom {
                    colors,
                    angle,
                    base_mix,
                    light: *mode == "light",
                });
                format!("custom {colours} {angle} {base_mix} {mode}")
            }
            _ => "usage: client-theme preset <name|id> | custom <rrggbb,...> <angle> <base mix> dark|light | off"
                .to_owned(),
        }
    }

    /// Every frame: the theme rules of `theme_state` put the palette and colour theme on screen.
    pub(in crate::ui) fn sync_client_theme(&mut self) {
        set_high_contrast(self.pref_on("high_contrast_mode", false));
        SWITCH_ICONS.store(
            self.pref_on("enable_switch_icons", false),
            Ordering::Relaxed,
        );
        self.theme_frame();
    }

    /// The gradient or CSS theme wallpaper behind the app, painted first in the window.
    pub(in crate::ui) fn theme_backdrop(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(bg) = self.playing_backdrop(window, cx) {
            let mut backdrop = div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(rgba(theme().color("--background-base-lowest")))
                .child(
                    img(bg.image)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .opacity(bg.opacity),
                );
            if let Some(shading) = bg.shading {
                backdrop = backdrop.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgba(shading)),
                );
            }
            return Some(backdrop.into_any_element());
        }
        let swatch = active()?;
        let picture = backdrop_for(swatch, width, height);
        let light = is_light(swatch);
        let amount = custom_mix_amount().unwrap_or(1.);
        let title_h = if crate::ui::plugin_hooks::collapsible_ui::title_bar_collapsed() {
            0.
        } else {
            32.
        };
        let rail_w = Self::side_rail_width();
        let side_w = if crate::ui::plugin_hooks::collapsible_ui::channel_list_collapsed() {
            0.
        } else {
            self.sidebar_width()
        };
        let mut shades = backdrop_shades(width, height, title_h, rail_w, side_w, light, amount);
        position_horizontal_rail(
            &mut shades,
            crate::ui::rail_inset(false),
            crate::ui::rail_inset(true),
        );
        let mut backdrop = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(img(picture).size_full().object_fit(gpui::ObjectFit::Fill));
        for shade in shades {
            backdrop = backdrop.child(
                div()
                    .absolute()
                    .left(px(shade.x))
                    .top(px(shade.y))
                    .w(px(shade.w))
                    .h(px(shade.h))
                    .bg(layer(shade.opacity, light)),
            );
        }
        Some(backdrop.into_any_element())
    }

    /// The right panel of Preview Theme mode (`design/golden/windows/settings/appearance-theme-preview-*`): 298 wide.
    pub(in crate::ui) fn theme_preview_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !previewing() || editing() {
            return None;
        }
        let chosen = ACTIVE.load(Ordering::Relaxed);
        let tiles: Vec<AnyElement> = SWATCHES
            .iter()
            .enumerate()
            .filter(|(_, swatch)| swatch.group == "client" && !swatch.layers.is_empty())
            .map(|(index, swatch)| {
                let picture = super::appearance::swatch_image(swatch);
                let selected = chosen == index + 1;
                div()
                    .id(SharedString::from(format!("preview-tile-{}", swatch.name)))
                    .relative()
                    .flex_none()
                    .size(px(60.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .child(img(picture).size(px(60.)).rounded(px(8.)))
                    .when(selected, |tile| {
                        // The page's selected tile: a brand ring 4px out and the tick disc over the top edge.
                        tile.child(
                            div()
                                .absolute()
                                .top(px(-4.))
                                .left(px(-4.))
                                .size(px(68.))
                                .rounded(px(10.))
                                .border_4()
                                .border_color(color("--background-brand")),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(-10.))
                                .right(px(-10.))
                                .size(px(24.))
                                .child(div().absolute().child(mask_icon(
                                    "theme_check_disc",
                                    24.,
                                    "--white",
                                )))
                                .child(div().absolute().child(mask_icon(
                                    "theme_check",
                                    24.,
                                    "--background-brand",
                                ))),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        ACTIVE.store(index + 1, Ordering::Relaxed);
                        set_theme(base_of(&SWATCHES[index]));
                        cx.refresh_windows();
                        cx.notify();
                        let _ = this;
                    }))
                    .into_any_element()
            })
            .collect();
        // The first tile is "Custom Theme" with its NEW badge (`badgeContainer_lUEm2A`).
        let custom = div()
            .id("preview-tile-custom")
            .relative()
            .flex_none()
            .size(px(60.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-strong"))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.open_custom_theme_editor(cx)))
            .child(mask_icon("theme_palette", 24., "--text-default"))
            .child(div().absolute().top(px(-5.)).left(px(-5.)).child(mask_icon(
                "theme_new_ring",
                70.,
                "--background-brand",
            )))
            .child(
                div()
                    .absolute()
                    .top(px(-9.))
                    .left(px(8.))
                    .child(super::new_badge()),
            )
            .into_any_element();
        let tiles: Vec<AnyElement> = std::iter::once(custom).chain(tiles).collect();
        let on_unlock = if matches!(theme(), Theme::Light) {
            "--control-primary-text-default"
        } else {
            "--black"
        };
        let text = |size: f32, weight: f32, tint: &'static str| {
            div()
                .text_size(px(size))
                .line_height(px(size + 4.))
                .font_weight(FontWeight(weight))
                .text_color(color(tint))
        };
        // Beside the app like the editor's panel (`custom_theme_panel`): drawn after every page, under every layer.
        Some(
            gpui::deferred(div()
                .id("theme-preview-panel")
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(PANEL_WIDTH))
                .flex()
                .flex_col()
                .bg(tinted("--background-base-lower"))
                .occlude()
                .child(
                    div()
                        .h(px(56.))
                        .flex_none()
                        .pl(px(34.))
                        .pr(px(18.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(20., 600., "--text-strong").child(dc_intl::tr("Preview Theme")))
                        .child(
                            div()
                                .id("theme-preview-close")
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.exit_theme_preview(cx)))
                                .child(mask_icon(
                                    "circle_x_small",
                                    20.,
                                    "--interactive-text-default",
                                )),
                        ),
                )
                .child(
                    div()
                        .ml(px(22.))
                        .mr(px(8.))
                        .mt(px(9.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(tinted("--background-base-low"))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .gap(px(12.))
                                .child(
                                    // `bannerImage_tE9t7v`: 57.2 by 33.8, centred in the 58px row.
                                    div()
                                        .flex_none()
                                        .w(px(57.2))
                                        .flex()
                                        .items_center()
                                        .children(
                                            self.images.get("theme_upsell_banner").cloned().map(
                                                |picture| img(picture).w(px(57.2)).h(px(33.8)),
                                            ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                        .child(
                                            text(16., 600., "--text-strong")
                                                .child(dc_intl::tr("Create your own theme")),
                                        )
                                        // `body-sm/medium`, 2px under the title.
                                        .child(text(14., 500., "--text-default").mt(px(2.)).child(
                                            dc_intl::tr(
                                                "Style your space with endless color combinations.",
                                            ),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .id("theme-preview-try")
                                .h(px(32.))
                                .rounded(px(8.))
                                .bg(color("--control-secondary-background-default"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.open_custom_theme_editor(cx);
                                    }),
                                )
                                .child(
                                    text(14., 500., "--control-secondary-text-default")
                                        .child(dc_intl::tr("Try It Out")),
                                ),
                        ),
                )
                .child(
                    div()
                        .pl(px(34.))
                        .pr(px(18.))
                        .pt(px(16.))
                        .child(
                            text(16., 600., "--text-strong")
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(dc_intl::tr("Color Themes"))
                                .child(mask_icon("nitro_wheel", 16., "--text-strong")),
                        )
                        .child(
                            text(14., 400., "--text-default")
                                .pt(px(8.))
                                .child(dc_intl::t("G8yQXi")),
                        ),
                )
                .child(
                    div()
                        .id("theme-preview-tiles")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .pl(px(34.))
                        .pr(px(18.))
                        .pt(px(16.))
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .content_start()
                        .children(tiles),
                )
                .child(
                    div()
                        .flex_none()
                        .pl(px(34.))
                        .pr(px(28.))
                        .pb(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .size(px(40.))
                                        .rounded(px(8.))
                                        .bg(color("--control-secondary-background-default"))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(mask_icon("golive_heart", 20., "--icon-default")),
                                )
                                .child(
                                    div()
                                        .id("theme-preview-unlock")
                                        .flex_1()
                                        .h(px(40.))
                                        .rounded(px(8.))
                                        .bg(if matches!(theme(), Theme::Light) {
                                            color("--control-primary-background-default")
                                        } else {
                                            color("--white")
                                        })
                                        .shadow(Self::nitro_glow())
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(8.))
                                        .cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.exit_theme_preview(cx);
                                                this.open_purchase(false, cx);
                                            }),
                                        )
                                        .child(mask_icon("nitro_wheel", 20., on_unlock))
                                        .child(
                                            text(16., 600., on_unlock)
                                                .child(dc_intl::tr("Unlock with Nitro")),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("theme-preview-exit")
                                .h(px(40.))
                                .rounded(px(8.))
                                .bg(color("--control-secondary-background-default"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.exit_theme_preview(cx)))
                                .child(
                                    text(16., 600., "--control-secondary-text-default")
                                        .child(dc_intl::tr("Exit Preview")),
                                ),
                        ),
                ))
                .with_priority(0)
                .into_any_element(),
        )
    }
}

/// The gradient picture kept for the theme and window size it was made for.
type Backdrop = ((usize, u32, u32), Arc<gpui::RenderImage>);

thread_local! {
    static BACKDROP: std::cell::RefCell<Option<Backdrop>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swatch(name: &str) -> &'static Swatch {
        SWATCHES.iter().find(|swatch| swatch.name == name).unwrap()
    }

    #[test]
    fn oklab_round_trips_and_mixes_by_the_shared_percentage() {
        let colour = rgba(0x3a7bd5ff);
        let back = from_oklab(to_oklab(colour), 1.);
        assert!((back.r - colour.r).abs() < 0.003 && (back.b - colour.b).abs() < 0.003);
        // 50% on top of 100% is a third of the way: black mixed with white lands at a third of the lightness.
        let third = mix_oklab(rgba(0x000000ff), rgba(0xffffffff), 50.);
        assert!(
            (to_oklab(third)[0] - 1. / 3.).abs() < 0.01,
            "{:?}",
            to_oklab(third)
        );
        // Nothing mixed in leaves the colour as it was, and its alpha stays.
        let same = mix_oklab(rgba(0x12345680), rgba(0xffffffff), 0.);
        assert!((same.a - 128. / 255.).abs() < 0.01);
    }

    #[test]
    fn a_preset_takes_nothing_from_the_custom_theme_shown_before_it() {
        let custom = Custom {
            colors: vec![0x5348ca, 0x140730],
            angle: 48.,
            base_mix: 100.,
            light: false,
        };
        assert_eq!(mix_amount(CUSTOM_ACTIVE, Some(&custom)), Some(0.3));
        assert_eq!(mix_amount(13, Some(&custom)), None);
        assert_eq!(mix_amount(CUSTOM_ACTIVE, None), None);
    }

    #[test]
    fn a_dark_theme_mixes_in_its_darker_colour_and_a_light_one_its_lighter() {
        let dark = theme_mix(swatch("Sunset"));
        let dark_base: Hsla = dark.base.into();
        assert!((dark_base.l - 0.05).abs() < 0.01 && (dark_base.s - 1.).abs() < 0.01);
        let light = theme_mix(swatch("Mint Apple"));
        let light_base: Hsla = light.base.into();
        assert!((light_base.l - 0.9).abs() < 0.01);
        // Dark text is light, light text is dark.
        let (dark_text, light_text): (Hsla, Hsla) = (dark.text.into(), light.text.into());
        assert!(dark_text.l >= 0.8 && light_text.l <= 0.25);
    }

    #[test]
    fn a_preset_mixes_its_borders_by_the_base_amount_and_keeps_their_alpha() {
        let mix = theme_mix(swatch("Sunset"));
        assert_eq!(mix.border_amount, BASE_AMOUNT);
        // `--app-frame-border` of the dark palette: 151,151,159 at 0.12, pulled a third of the way to the near-black
        // base, so the line over a dark theme is dimmer than the plain palette's.
        let own = rgba(0x97979f1f);
        let mixed = mix_oklab(own, mix.base, mix.border_amount);
        assert!((mixed.a - own.a).abs() < 1e-4);
        assert!(luminance(mixed) < luminance(own));
    }

    #[test]
    fn a_translucent_token_takes_the_base_colour_and_keeps_its_alpha() {
        // `.mentioned_SY_P2T` under a violet dark theme: `color-mix(in oklab, <yellow at 0.0392> 100%, <base at 0.0392>
        // 50%)` is a dim brown, not the plain palette's yellow.
        use super::super::theme_mix_tokens::{BORDER, TRANSLUCENT};
        for name in [
            "--message-mentioned-background-default",
            "--message-mentioned-background-hover",
            "--interactive-background-hover",
            "--message-background-hover",
        ] {
            assert!(TRANSLUCENT.contains(&name), "{name}");
        }
        assert!(BORDER.contains(&"--border-normal") && !TRANSLUCENT.contains(&"--border-normal"));
        let base: Rgba = Hsla { h: 248. / 360., s: 1., l: 0.05, a: 1. }.into();
        let mixed = mix_oklab(rgba(0xf8a3000a), base, 50.);
        assert_eq!(u32::from(mixed) >> 8, 0x986732);
        assert_eq!(u32::from(mixed) & 0xff, 0x0a);
    }

    #[test]
    fn the_token_lists_are_sorted_for_the_search() {
        use super::super::theme_mix_tokens::*;
        for list in [BASE_DARK, TEXT_DARK, BASE_LIGHT, TEXT_LIGHT, BORDER, TRANSLUCENT] {
            assert!(list.windows(2).all(|pair| pair[0] < pair[1]));
        }
        assert!(BASE_DARK.contains(&"--modal-background"));
        assert!(TEXT_DARK.contains(&"--icon-default"));
    }

    #[test]
    fn a_cover_cut_off_by_the_window_is_not_rounded_at_the_cut() {
        let window = gpui::size(px(800.), px(600.));
        let at = |x: f32, y: f32| {
            let bounds =
                gpui::Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(300.), px(100.)));
            let of = corners_in_window(bounds, window, gpui::Corners::all(px(11.)));
            [of.top_left, of.top_right, of.bottom_right, of.bottom_left].map(f32::from)
        };
        assert_eq!(at(20., 40.), [11.; 4]);
        assert_eq!(at(20., 500.), [11.; 4]);
        assert_eq!(at(20., 560.), [11., 11., 0., 0.]);
        assert_eq!(at(20., 504.), [11., 11., 7., 7.]);
        assert_eq!(at(-40., 40.), [0., 11., 11., 0.]);
        assert_eq!(at(600., -20.), [0., 0., 0., 11.]);
    }

    #[test]
    fn the_backdrop_leaves_no_hole_under_the_user_panel() {
        // The captures keep the rail's and the sidebar's colours down to the bottom edge, around and under the user
        // panel; the old hole for a 48px panel put a near-black band over the top of the 58px one.
        for light in [false, true] {
            let shades = backdrop_shades(1280., 720., 32., 72., 303., light, 0.482);
            for shade in &shades[1..] {
                assert_eq!(shade.y + shade.h, 720.);
            }
            assert_eq!(shades[1].x + shades[1].w, shades[2].x);
            assert_eq!(shades[2].x + shades[2].w, 375.);
        }
    }

    #[test]
    fn a_header_bar_lies_under_the_lower_layer_not_the_chat_one() {
        // A custom theme of #5865f2 at base mix 74: the official Friends header is (29,33,79), the chat surface under
        // it (32,37,88).
        let amount = (30. + 0.7 * (100. - 74.)) / 100.;
        // `layer` keeps the opacity as an 8-bit alpha.
        let over = |opacity: f32| {
            let alpha = (opacity * 255.).round() / 255.;
            [88., 101., 242.].map(|c: f32| (c * (1. - alpha)).round() as u8)
        };
        assert_eq!(over(header_bar_opacity(amount)), [29, 33, 79]);
        assert_eq!(over(0.48 + amount * 0.4 * 0.8), [32, 37, 88]);
    }

    #[test]
    fn the_backdrop_shades_track_sidebar_width_and_collapsed_bars() {
        // Widened sidebar (432 combined = 72 rail + 360 sidebar) with BetterFolders (+72 -> 144 rail) leaves no unshaded strip.
        let wide = backdrop_shades(1400., 900., 32., 144., 360., false, 1.0);
        assert_eq!(wide[0], Shade { x: 0., y: 0., w: 1400., h: 32., opacity: wide[0].opacity });
        assert_eq!(wide[1].w, 144.);
        assert_eq!(wide[2].x, 144.);
        assert_eq!(wide[2].w, 360.);
        assert_eq!(wide[2].y + wide[2].h, 900.);

        // Collapsed title bar and rail pull shades flush to the edges.
        let collapsed = backdrop_shades(1280., 720., 0., 0., 220., true, 0.5);
        assert_eq!(collapsed[0].h, 0.);
        assert_eq!(collapsed[1].y, 0.);
        assert_eq!(collapsed[1].w, 0.);
        assert_eq!(collapsed[2].x, 0.);
        assert_eq!(collapsed[2].w, 220.);
        assert_eq!(collapsed[2].h, 720.);
    }

    #[test]
    fn the_rail_shade_tracks_a_top_or_bottom_list_without_covering_the_sidebar() {
        for (top, bottom, y) in [(72., 0., 32.), (0., 72., 648.)] {
            let mut shades = backdrop_shades(1280., 720., 32., 0., 231., false, 1.);
            position_horizontal_rail(&mut shades, top, bottom);
            assert_eq!((shades[1].w, shades[1].h, shades[1].y), (1280., 72., y));
            assert_eq!(
                (shades[2].x, shades[2].y, shades[2].h),
                (0., 32. + top, 616.)
            );
        }
    }

    #[test]
    fn the_highest_level_follows_the_intensity_in_both_bases() {
        // A preset (amount 1): 0.65 black, 0.95 white.
        assert!((highest_opacity(false, None) - 0.65).abs() < 1e-6);
        assert!((highest_opacity(true, None) - 0.95).abs() < 1e-6);
        // The custom editor's default (74%: amount 0.482): the user panel over #5865F2 is (43, 49, 117) on
        // `custom-theme-editor-nonnitro-darker-cozy@1.png` at (200, 680).
        let opacity = highest_opacity(false, Some((30. + 0.7 * 26.) / 100.));
        let panel = [88., 101., 242.].map(|channel: f32| (channel * (1. - opacity)).round());
        assert_eq!(panel, [43., 49., 117.]);
        // Light: 0.8 + 0.2 * amount, all white at 100% intensity.
        assert!((highest_opacity(true, Some(0.3)) - 0.86).abs() < 1e-6);
        assert!((highest_opacity(true, Some(1.)) - 1.).abs() < 1e-6);
        // The token layer of `--background-base-low` is the same number.
        assert!((overlay_opacity("--background-base-low", true).unwrap() - 0.95).abs() < 1e-6);
    }

    /// Module 162772 `dY` sets `--custom-background-gradient-chat-opacity-base-light: 0.95` and
    /// `--custom-background-gradient-highest-opacity-base-light: 1.0` for the user's own colours.
    #[test]
    fn ones_own_light_colours_have_a_whiter_chat_than_a_preset() {
        let at = |name: &str, custom| level_for(name, true, custom).unwrap();
        let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-6, "{a} {b}");
        for amount in [0.3, 0.482, 1.] {
            close(at("--background-base-lower", Some(amount)), 0.95 * (0.6 + amount * 0.4));
            close(at("--background-base-low", Some(amount)), 0.8 + amount * 0.2);
            close(at("--background-base-low", Some(amount)), highest_opacity(true, Some(amount)));
            // A channel's header is the chat's surface; the other pages keep the `lowest` layer.
            close(chat_header_opacity(true, Some(amount)), at("--background-base-lower", Some(amount)));
            close(chat_header_opacity(false, Some(amount)), header_bar_opacity(amount));
        }
        close(at("--background-base-lower", None), 0.85);
        close(at("--background-base-low", None), 0.95);
        close(chat_header_opacity(true, None), 0.85);
        close(chat_header_opacity(false, None), header_bar_opacity(1.));
    }

    #[test]
    fn code_is_mixed_with_a_twentieth_of_white() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        let _themes = crate::themes::test_theme_lock();
        crate::ui::leave_login_theme();
        let plain = color("--background-code");
        assert_eq!(code_fill(), plain);
        show_preset(Some(8));
        let themed = color("--background-code");
        let fill = code_fill();
        assert!((fill.a - (themed.a * 0.95 + 0.05)).abs() < 0.003, "{fill:?} over {themed:?}");
        assert!(luminance(fill) > luminance(themed));
        // The kept mix goes with the theme.
        show_preset(None);
        assert_eq!(code_fill(), plain);
    }

    #[test]
    fn a_css_theme_that_sets_the_colour_itself_keeps_it_under_a_colour_theme() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        crate::ui::set_theme(Theme::Darker);
        let sheet = |css: &str| {
            let sheet = crate::themes::TestQuickCssGuard::install(css);
            crate::ui::leave_login_theme();
            sheet
        };
        {
            // A sheet that sets something else leaves the rules of the colour theme.
            let _css = sheet(".theme-dark { --background-code: #101010; }");
            show_preset(Some(8));
            assert!(reaction_look(true).is_some() && reaction_look(false).is_some());
            assert_eq!(own_reaction_count(), color("--text-brand"));
            assert_eq!(embed_spoiler(), "--primary-760");
        }
        let _css = sheet(
            ".theme-dark { --reaction-background-default: #010203; --reaction-text-reacted-default: #040506; \
             --spoiler-hidden-background: #070809; }",
        );
        assert!(reaction_look(false).is_none());
        assert_eq!(own_reaction_count(), rgba(0x040506ff));
        assert_eq!(embed_spoiler(), "--spoiler-hidden-background");
        // One it does not set stays with the colour theme.
        assert!(reaction_look(true).is_some());
        show_preset(None);
    }

    #[test]
    fn a_box_of_the_user_panel_has_no_fill_of_its_own_under_a_colour_theme() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        let _themes = crate::themes::test_theme_lock();
        crate::ui::leave_login_theme();
        assert_eq!(panel_fill(), Some(color("--background-surface-high")));
        assert_eq!(card_fill(), "--background-surface-high");
        assert!(panel_corner_cover(4.).is_none() && wide_button_covers(8., "x").is_none());
        show_preset(Some(8));
        assert_eq!(panel_fill(), None);
        assert_eq!(card_fill(), "--background-mod-subtle");
        assert!(panel_corner_cover(4.).is_some() && wide_button_covers(8., "x").is_some());
        show_preset(None);
    }

    #[test]
    fn plain_level_backgrounds_are_opaque_under_a_colour_theme() {
        // `standardSidebarView_jnk11m`, `contentRegion_jnk11m` and `sidebar_cR4ic2` read the palette token itself,
        // which a colour theme mixes with its base colour: opaque, unlike the translucent layer `overlay` gives.
        for name in ["Sunset", "Mint Apple", "Citrus Sherbert"] {
            for token in [
                "--background-base-lowest",
                "--background-base-lower",
                "--background-base-low",
            ] {
                let mixed = mixed(token, swatch(name)).unwrap();
                assert!((mixed.a - 1.).abs() < 1e-6, "{name} {token} {mixed:?}");
                let layer = overlay_opacity(token, is_light(swatch(name))).unwrap();
                assert!(layer < 1.);
            }
        }
    }

    #[test]
    fn floating_surfaces_take_the_mixed_palette_colour_not_the_card_gradient() {
        // `container_dvN-MP` (modals), `tooltip_ZDdyhE`, `messagesPopoutWrap_6bgemo` (pins), `container_uTMZTY`
        // (inbox) and `contentWrapper_58b0l2` (pickers) set `background-color: var(--background-surface-high)`, with
        // no gradient: the palette colour mixed with the theme's base colour, not the member card's gradient layer.
        for name in ["Sunset", "Mint Apple", "Citrus Sherbert"] {
            let swatch = swatch(name);
            let mixed = mixed("--background-surface-high", swatch).unwrap();
            assert!((mixed.a - 1.).abs() < 1e-6, "{name} {mixed:?}");
            let card = mid_surface(swatch, is_light(swatch));
            assert!(
                (mixed.r - card.r).abs() + (mixed.g - card.g).abs() + (mixed.b - card.b).abs()
                    > 0.01,
                "{name}"
            );
        }
    }

    #[test]
    fn a_menu_takes_the_strong_border_under_a_colour_theme() {
        assert_eq!(menu_border_for(true), "--border-strong");
        assert_eq!(menu_border_for(false), "--border-subtle");
    }

    #[test]
    fn presets_know_their_base_theme() {
        assert!(is_light(swatch("Citrus Sherbert")));
        assert!(!is_light(swatch("Sunset")));
        assert_eq!(base_of(swatch("Sunset")), Theme::Darker);
        assert_eq!(base_of(swatch("Mint Apple")), Theme::Light);
    }

    #[test]
    fn every_colour_tile_has_its_preset_id() {
        for swatch in SWATCHES.iter().filter(|swatch| swatch.group == "client") {
            if !swatch.layers.is_empty() {
                assert!(preset_id(swatch.name).is_some(), "{}", swatch.name);
            }
        }
        assert_eq!(preset_id("Sunset"), Some(8));
        assert_eq!(
            swatch_of_preset(8),
            SWATCHES.iter().position(|s| s.name == "Sunset")
        );
    }

    #[test]
    fn the_sidebar_over_sunset_is_the_capture_colour() {
        // Sidebar (200, 300) of the capture is (18, 10, 35): the gradient's start colour #48288c under 0.75 black.
        let start = colour_at(swatch("Sunset").layers.last().unwrap().stops, 0.0);
        assert_eq!(start, [0x48, 0x28, 0x8c]);
        let covered = start.map(|channel| (channel as f32 * (1. - 0.75)).round() as u8);
        assert_eq!(covered, [18, 10, 35]);
        // The title bar is 0.70 (`higher`): (22, 12, 42).
        let frame = start.map(|channel| (channel as f32 * (1. - 0.70)).round() as u8);
        assert_eq!(frame, [22, 12, 42]);
    }

    #[test]
    fn a_corner_takes_the_colour_the_window_has_there() {
        let sunset = swatch("Sunset");
        let picture = gradient_pixels(sunset, 400, 200);
        for (x, y) in [(0, 0), (399, 0), (210, 37), (12, 199)] {
            let [r, g, b] =
                gradient_at(sunset, (x as f32 + 0.5, y as f32 + 0.5), (400., 200.));
            assert_eq!(picture.get_pixel(x, y).0, [r, g, b, 255]);
        }
        let half = under_layer([200, 100, 0], layer(0.5, false));
        assert!((half.r - 100. / 255.).abs() < 0.01 && half.a == 1.);
    }

    #[test]
    fn the_gradient_runs_along_its_angle() {
        // Sunset is 141.68 degrees: the top left is before the first stop, the bottom right after the last.
        let picture = gradient_pixels(swatch("Sunset"), 40, 20);
        assert_eq!(picture.get_pixel(0, 0).0[..3], [0x48, 0x28, 0x8c]);
        assert_eq!(picture.get_pixel(39, 19).0[..3], [0xdb, 0x7f, 0x4b]);
    }

    #[test]
    fn citrus_sherbert_surfaces_match_the_capture() {
        // `appearance-theme-preview-citrus-darker-cozy@1.png`: 180deg, #f3b336 31.1%, #ee8558 67.09%.
        let stops = swatch("Citrus Sherbert").layers.last().unwrap().stops;
        let at = |y: f32| colour_at(stops, y / 720.);
        let over = |colour: [u8; 3], opacity: f32| {
            colour.map(|channel| (channel as f32 * (1. - opacity) + 255. * opacity).round() as i32)
        };
        let close =
            |got: [i32; 3], want: [i32; 3]| got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 2);
        // Rail (36, 300): the app frame, 0.65 white.
        assert!(
            close(over(at(300.), 0.65), [249, 223, 187]),
            "{:?}",
            over(at(300.), 0.65)
        );
        // Sidebar (200, 600): 0.70 white.
        assert!(
            close(over(at(600.), 0.70), [250, 218, 205]),
            "{:?}",
            over(at(600.), 0.70)
        );
        // Chat (500, 600) is an image; the member list (900, 420) is the chat level, 0.85 white.
        assert!(
            close(over(at(420.), 0.85), [252, 237, 228]),
            "{:?}",
            over(at(420.), 0.85)
        );
        // Title bar (300, 10): 0.65 white.
        assert!(
            close(over(at(10.), 0.65), [250, 227, 184]),
            "{:?}",
            over(at(10.), 0.65)
        );
        // The chat input (500, 690) repaints the gradient under 0.95 white.
        assert!(
            close(over(at(690.), 0.95), [254, 249, 246]),
            "{:?}",
            over(at(690.), 0.95)
        );
        // The levels the token layer uses for a light preset.
        assert_eq!(overlay_opacity("--background-base-lower", true), Some(0.85));
    }

    /// The two layers of the themed fade make the surface at the mask's complement over any content: a band painted
    /// over content `c` comes out `coverage * surface + (1 - coverage) * c`.
    #[test]
    fn fade_layers_mix_the_surface_by_the_mask() {
        assert_eq!(fade_coverage(0., 16.), 0.);
        assert_eq!(fade_coverage(8., 16.), 0.5);
        assert_eq!(fade_coverage(40., 8.), 1.);
        let (gradient, black) = (0.3_f32, 0.0_f32);
        let level = 0.8;
        let content = 0.9;
        for coverage in [0., 0.25, 0.5, 0.75, 1.] {
            let (a, b) = fade_opacities(coverage, level);
            let painted = b * black + (1. - b) * (a * gradient + (1. - a) * content);
            let surface = level * black + (1. - level) * gradient;
            let wanted = coverage * surface + (1. - coverage) * content;
            assert!(
                (painted - wanted).abs() < 1e-5,
                "{coverage}: {painted} vs {wanted}"
            );
        }
    }

    #[test]
    fn enter_login_theme_clears_client_theme_and_suspends_overrides() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        // The suspension and the client-theme preset are process-wide: no stylesheet test may read colours meanwhile.
        let _themes = crate::themes::test_theme_lock();
        let token = "--background-base-lower";
        let default_darker = rgba(Theme::Darker.color(token));

        // Activate a light client theme preset (Mint Apple = preset 0) and light palette.
        crate::ui::leave_login_theme();
        set_theme(Theme::Light);
        show_preset(Some(0));
        assert!(active().is_some());
        assert_ne!(color(token), default_darker);

        // Entering login resets theme to Darker, clears the active client theme, and suppresses overlays.
        crate::ui::enter_login_theme();
        assert_eq!(theme(), Theme::Darker);
        assert!(active().is_none());
        assert_eq!(color(token), default_darker);

        // Even if an overlay is set while suspended, login stays on the default Darker palette.
        show_preset(Some(0));
        assert_eq!(color(token), default_darker);

        // Leaving login re-enables overlays cleanly, then restore default state for other tests.
        crate::ui::leave_login_theme();
        assert_ne!(color(token), default_darker);
        reset_for_login();
        set_theme(Theme::Darker);
    }

    /// The chat under a full profile does not show through the window of somebody without profile colours.
    #[test]
    fn the_full_profile_window_is_opaque_under_a_colour_theme() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        let _themes = crate::themes::test_theme_lock();
        crate::ui::leave_login_theme();
        show_preset(Some(0));
        let layer = color("--background-base-lower");
        let window = crate::ui::full_profile::plain_modal_fill();
        reset_for_login();
        assert!(layer.a < 1.);
        assert_eq!(window.a, 1.);
    }

    static HIGH_CONTRAST_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn high_contrast_token_mapping_and_shadow_border_follow_all_four_themes() {
        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        let previous_theme = theme();
        let previous_hc = high_contrast_enabled();
        reset_for_login();
        crate::ui::leave_login_theme();

        let themes = [Theme::Dark, Theme::Light, Theme::Darker, Theme::Midnight];
        let expected_border_strong = [0xffffffff_u32, 0x2e2e34ff, 0xefeff1ff, 0xd4d5d8ff];
        let expected_mod_strong = [0x97979f3d_u32, 0x97979f47, 0x97979f3d, 0x97979f47];
        let expected_secondary_bg = [0x97979f1f_u32, 0x97979f29, 0x97979f1f, 0x97979f29];

        // Default mode (high contrast off): `high_contrast` returns `None`, `--shadow-border` is 8% white/black,
        // and slider grabber uses `--border-normal`.
        set_high_contrast_for_test(false);
        assert_eq!(slider_grabber_border_token(), "--border-normal");
        for &palette in &themes {
            set_theme(palette);
            assert!(high_contrast("--border-strong", palette).is_none());
            assert!(high_contrast("--background-mod-strong", palette).is_none());
            let ring = crate::ui::shadow_border();
            let expected_l = if palette == Theme::Light { 0. } else { 1. };
            assert!((ring.color.l - expected_l).abs() < 1e-4);
            assert!((ring.color.a - 0.08).abs() < 1e-4);
        }

        // High contrast mode on: translucent alphas match `952007`/`646514` directly (not squared),
        // `--shadow-border` switches to 1px `--border-strong` (`419070`), and slider grabber uses `--border-strong`.
        set_high_contrast_for_test(true);
        assert_eq!(slider_grabber_border_token(), "--border-strong");
        for (index, &palette) in themes.iter().enumerate() {
            set_theme(palette);
            assert_eq!(
                high_contrast("--border-strong", palette),
                Some(rgba(expected_border_strong[index])),
                "{palette:?}"
            );
            assert_eq!(
                high_contrast("--background-mod-strong", palette),
                Some(rgba(expected_mod_strong[index])),
                "{palette:?}"
            );
            assert_eq!(
                high_contrast("--control-secondary-background-default", palette),
                Some(rgba(expected_secondary_bg[index])),
                "{palette:?}"
            );
            let ring = crate::ui::shadow_border();
            let want: Hsla = rgba(expected_border_strong[index]).into();
            assert!((ring.color.l - want.l).abs() < 1e-3, "{palette:?}");
            assert!((ring.color.a - 1.).abs() < 1e-3, "{palette:?}");
            // `shadow_border_in(true)` resolves Light's high-contrast `--border-strong` even on a dark app theme.
            let light_ring = crate::ui::shadow_border_in(true);
            let want_light: Hsla = rgba(expected_border_strong[1]).into();
            assert!((light_ring.color.l - want_light.l).abs() < 1e-3);
            assert!((light_ring.color.a - 1.).abs() < 1e-3);
        }

        set_high_contrast_for_test(previous_hc);
        set_theme(previous_theme);
    }

    #[cfg(feature = "capture")]
    #[test]
    fn high_contrast_window_paints_borders_and_dividers_on_dm_and_channel() {
        use crate::net::request_channel;
        use gpui::TestAppContext;
        use serde_json::json;

        let _guard = HIGH_CONTRAST_TEST_LOCK.lock().unwrap();
        // No stylesheet from another test may change the colours this test compares.
        let _themes = crate::themes::test_theme_lock();
        let previous_theme = theme();
        let previous_hc = high_contrast_enabled();

        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));

                let guild_id: dc_state::Id = 500_000_000_000_000_001;
                let channel_id: dc_state::Id = 500_000_000_000_000_002;
                let dm_id: dc_state::Id = 500_000_000_000_000_003;

                let close_hsla = |a: Hsla, b: Rgba| {
                    let target: Hsla = b.into();
                    (a.h - target.h).abs() < 0.03
                        && (a.s - target.s).abs() < 0.03
                        && (a.l - target.l).abs() < 0.03
                        && (a.a - target.a).abs() < 0.03
                };

                root.update(cx, |root, cx| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "1", "username": "me"},
                            "user_settings_proto": "",
                            "guilds": [{
                                "id": guild_id.to_string(),
                                "properties": {"name": "Test Guild", "owner_id": "1"},
                                "roles": [{"id": guild_id.to_string(), "name": "@everyone", "permissions": "3072"}],
                                "channels": [{"id": channel_id.to_string(), "name": "general", "type": 0}]
                            }],
                            "private_channels": [{
                                "id": dm_id.to_string(),
                                "type": 1,
                                "recipients": [{
                                    "id": "2",
                                    "username": "peer",
                                    "primary_guild": {
                                        "identity_guild_id": guild_id.to_string(),
                                        "identity_enabled": true,
                                        "tag": "TAG",
                                        "badge": null
                                    }
                                }]
                            }]
                        }),
                    );
                    root.stores.load_messages(
                        channel_id,
                        &json!([
                            {
                                "id": "1600000000000000011",
                                "channel_id": channel_id.to_string(),
                                "type": 0,
                                "content": "second day",
                                "author": {"id": "2", "username": "peer"},
                                "timestamp": "2026-11-24T12:00:00Z"
                            },
                            {
                                "id": "1600000000000000010",
                                "channel_id": channel_id.to_string(),
                                "type": 0,
                                "content": "first day",
                                "author": {"id": "2", "username": "peer"},
                                "timestamp": "2026-11-23T12:00:00Z",
                                "reactions": [{
                                    "count": 1,
                                    "me": false,
                                    "emoji": {"id": null, "name": "\u{1F44D}"}
                                }]
                            }
                        ]),
                    );
                    root.script_pref(&["local", "reduced_motion", "on"]);
                    root.script_pref(&["set", "theme", "4"]);
                    root.select(guild_id, Some(channel_id));
                    root.rebuild_rows();
                    root.show_members = true;
                    root.show_dm_profile = true;
                    cx.notify();
                });

                let draw_quads = |cx: &mut gpui::VisualTestContext| {
                    // Two passes so `regions::sync_look`'s `on_next_frame` invalidation repaints every region.
                    for _ in 0..2 {
                        cx.update(|window, _| window.refresh());
                        cx.run_until_parked();
                    }
                    cx.update(|window, _| (window.painted_quads(), window.scale_factor()))
                };

                // Channel view in Midnight: high contrast OFF vs ON.
                let hc_border_subtle = rgba(0xa4a5abff);
                let hc_input_border = rgba(0x84858dff);
                let hc_secondary_bg = rgba(0x97979f29);
                let hc_selected_bg = rgba(0x97979f47);

                let (quads_off, scale) = draw_quads(cx);
                let has_hc_reaction_border = |quads: &[gpui::Quad]| {
                    quads.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        (20.0..=120.0).contains(&w)
                            && (20.0..=36.0).contains(&h)
                            && q.border_widths.top.as_f32() / scale >= 0.9
                            && close_hsla(q.border_color, hc_border_subtle)
                    })
                };
                let has_hc_page_divider = |quads: &[gpui::Quad]| {
                    quads.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        (0.5..=2.0).contains(&w)
                            && h > 300.0
                            && q.background
                                .as_solid()
                                .is_some_and(|c| close_hsla(c, hc_border_subtle))
                    })
                };
                assert!(
                    !has_hc_reaction_border(&quads_off),
                    "normal mode must not draw high-contrast reaction border"
                );
                assert!(
                    !has_hc_page_divider(&quads_off),
                    "normal mode must not draw high-contrast page divider"
                );

                // Enable high contrast mode on the guild channel view.
                root.update(cx, |root, cx| {
                    root.script_pref(&["local", "high_contrast_mode", "on"]);
                    cx.notify();
                });
                // Prime and settle `Rule::Reaction` / `Rule::Button` 100-150ms CSS transitions.
                let _ = draw_quads(cx);
                std::thread::sleep(std::time::Duration::from_millis(200));
                let (quads_on, _) = draw_quads(cx);
                assert!(
                    has_hc_page_divider(&quads_on),
                    "high-contrast mode must draw 1px --border-subtle page/member dividers"
                );
                assert!(
                    has_hc_reaction_border(&quads_on),
                    "high-contrast mode must draw 1px --border-subtle border on non-reacted reactions"
                );
                // Date divider line (`Row::Divider`): 1px tall horizontal quad in `--border-subtle`.
                assert!(
                    quads_on.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        w > 150.0
                            && (0.5..=2.0).contains(&h)
                            && q.background
                                .as_solid()
                                .is_some_and(|c| close_hsla(c, hc_border_subtle))
                    }),
                    "high-contrast mode must draw date divider line in --border-subtle"
                );
                // Header search box (`searchBar_i16Ad0`): 1px border in `--input-border-default`.
                assert!(
                    quads_on.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        (60.0..=260.0).contains(&w)
                            && (26.0..=34.0).contains(&h)
                            && q.border_widths.top.as_f32() / scale >= 0.9
                            && close_hsla(q.border_color, hc_input_border)
                    }),
                    "high-contrast mode must draw header search box border in --input-border-default"
                );

                // Switch to Home DM view and verify "Find or start a conversation" button border + fill
                // and selected DM row fill (GPUI paints background and border as separate quads sharing bounds).
                root.update(cx, |root, cx| {
                    root.select_home(Some(dm_id));
                    cx.notify();
                });
                let (dm_quads_on, _) = draw_quads(cx);
                let find_border = dm_quads_on.iter().find(|q| {
                    let w = q.bounds.size.width.as_f32() / scale;
                    let h = q.bounds.size.height.as_f32() / scale;
                    w > 140.0
                        && (30.0..=34.0).contains(&h)
                        && q.border_widths.top.as_f32() / scale >= 0.9
                        && close_hsla(q.border_color, hc_input_border)
                });
                assert!(
                    find_border.is_some(),
                    "Find or start a conversation must draw 1px --control-secondary-border-default in high contrast"
                );
                let find_bounds = find_border.unwrap().bounds;
                assert!(
                    dm_quads_on.iter().any(|q| {
                        q.bounds == find_bounds
                            && q.background
                                .as_solid()
                                .is_some_and(|c| close_hsla(c, hc_secondary_bg))
                    }),
                    "Find or start a conversation must fill with --control-secondary-background-default in high contrast"
                );
                assert!(
                    dm_quads_on.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        w > 140.0
                            && (40.0..=46.0).contains(&h)
                            && q.background
                                .as_solid()
                                .is_some_and(|c| close_hsla(c, hc_selected_bg))
                    }),
                    "selected DM row must fill with --interactive-background-selected (27.8% alpha, not squared)"
                );

                // Turning high contrast off again drops the high-contrast Find button border.
                root.update(cx, |root, cx| {
                    root.script_pref(&["local", "high_contrast_mode", "off"]);
                    cx.notify();
                });
                let _ = draw_quads(cx);
                std::thread::sleep(std::time::Duration::from_millis(200));
                let (dm_quads_off, _) = draw_quads(cx);
                assert!(
                    !dm_quads_off.iter().any(|q| {
                        let w = q.bounds.size.width.as_f32() / scale;
                        let h = q.bounds.size.height.as_f32() / scale;
                        w > 140.0
                            && (30.0..=34.0).contains(&h)
                            && q.border_widths.top.as_f32() / scale >= 0.9
                            && close_hsla(q.border_color, hc_input_border)
                    }),
                    "default mode must not draw high-contrast Find button border"
                );
            })
            .expect("spawn window test thread")
            .join()
            .expect("high contrast window test panicked");

        set_high_contrast_for_test(previous_hc);
        set_theme(previous_theme);
    }
}
