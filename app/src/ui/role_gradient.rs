//! A name in a role's gradient colours (the "enhanced role styles"). Module 36075 `Wq` puts the role's colours in
//! `--custom-gradient-color-1..3` and picks `twoColorGradient`/`threeColorGradient` (stylesheet 447505):
//! `linear-gradient(to right, c1, c2, c1)` or `(c1, c2, c3, c1)`, drawn on the name with `background-size: 100px auto`
//! (repeating) and `background-clip: text` (`usernameGradient`). While the pointer is on the name (or its message) the
//! background slides 100px in 1.5s, linear, forever (`gradientUsernameAnimation`).
//!
//! gpui paints one flat colour per text run, so each character takes the gradient's colour at its own centre (a
//! character is under 10px of the 100px period). Letters that join share a run (`joined_text`): the text system shapes
//! each run alone. The layout is the plain text's.

use super::joined_text;
use dc_state::RoleColors;
use gpui::{
    App, EntityId, Font, IntoElement, RenderImage, Rgba, SharedString, StyledText, TextRun,
    Window, prelude::*, rgb,
};
use image::Frame;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `background-size: 100px auto`.
const PERIOD: f32 = 100.;
/// `gradientUsernameAnimation 1.5s linear infinite`.
const ANIMATION_SECONDS: f32 = 1.5;
/// Frame interval when role gradient animation is active (~30 FPS).
const TICK_INTERVAL: Duration = Duration::from_millis(33);
const CENTER_CACHE_CAP: usize = 512;

/// The gradient's stops on the stack, evenly spaced, ending on the first colour again.
fn stops(colors: &RoleColors) -> ([Rgba; 4], usize) {
    let first = rgb(colors.primary);
    let second = rgb(colors.secondary.unwrap_or(colors.primary));
    if let Some(third) = colors.tertiary {
        ([first, second, rgb(third), first], 4)
    } else {
        ([first, second, first, first], 3)
    }
}

/// The colour `x` px into the name (plus the animation's offset): the repeating gradient sampled there.
pub(super) fn color_at(colors: &RoleColors, x: f32) -> Rgba {
    let (list, len) = stops(colors);
    let list = &list[..len];
    let position = x.rem_euclid(PERIOD) / PERIOD * (len - 1) as f32;
    let index = (position.floor() as usize).min(len - 2);
    let t = position - index as f32;
    let (from, to) = (list[index], list[index + 1]);
    Rgba {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: 1.,
    }
}

/// The offset of the sliding background `seconds` after the animation began.
pub(super) fn slide(seconds: f32) -> f32 {
    seconds.rem_euclid(ANIMATION_SECONDS) / ANIMATION_SECONDS * PERIOD
}

/// `text` in the gradient. It takes the font, size and weight of the place it sits in.
#[derive(IntoElement)]
pub(super) struct GradientName {
    text: SharedString,
    colors: RoleColors,
    animate: bool,
}

pub(super) fn name(text: impl Into<SharedString>, colors: RoleColors) -> GradientName {
    GradientName {
        text: text.into(),
        colors,
        animate: false,
    }
}

impl GradientName {
    /// The background slides (the pointer is on the name or its message); not with reduced motion.
    pub(super) fn animate(mut self, animate: bool) -> Self {
        self.animate = animate;
        self
    }
}

fn started() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// The sliding background's offset now, for text drawn outside `GradientName` (the inline engine's mentions).
pub(crate) fn offset_now() -> f32 {
    slide(started().elapsed().as_secs_f32())
}

/// One run per character or joined letters, each in the gradient's colour at its centre (`offset` px of slide).
/// `plain` is the text shaped in one colour: colour does not change the layout, so its positions are the result's.
pub(crate) fn runs_for(
    text: &str,
    plain: &gpui::ShapedLine,
    base: &TextRun,
    colors: &RoleColors,
    offset: f32,
) -> Vec<TextRun> {
    centers(text, plain)
        .map(|(len, middle)| TextRun {
            len,
            color: color_at(colors, middle - offset).into(),
            ..base.clone()
        })
        .collect()
}

/// The length and the centre of each part of `text` that takes a colour of its own.
fn centers(text: &str, plain: &gpui::ShapedLine) -> impl Iterator<Item = (usize, f32)> {
    let mut at = 0;
    joined_text::parts(text).into_iter().map(move |part| {
        let from = f32::from(plain.x_for_index(at));
        at += part.len();
        (part.len(), (from + f32::from(plain.x_for_index(at))) / 2.)
    })
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct CenterKey {
    text: SharedString,
    font: Font,
    size_bits: u32,
}

type CharCenters = Arc<[(usize, f32)]>;
type CenterCache = HashMap<CenterKey, CharCenters>;

thread_local! {
    static CENTERS: RefCell<CenterCache> = RefCell::new(HashMap::new());
    static GRADIENT_VIEWS: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    static TICK_ARMED: Cell<bool> = const { Cell::new(false) };
}

fn char_centers(
    text: &SharedString,
    style: &gpui::TextStyle,
    window: &mut Window,
) -> CharCenters {
    let size = style.font_size.to_pixels(window.rem_size());
    let key = CenterKey {
        text: text.clone(),
        font: style.font(),
        size_bits: f32::from(size).to_bits(),
    };
    if let Some(cached) = CENTERS.with(|cache| cache.borrow().get(&key).cloned()) {
        return cached;
    }
    let whole = style.to_run(text.len());
    let line = window.text_system().shape_line(
        text.clone(),
        size,
        std::slice::from_ref(&whole),
        None,
    );
    let centers: CharCenters = centers(text, &line).collect();
    CENTERS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CENTER_CACHE_CAP {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&centers));
    });
    centers
}

fn wake_gradient_views(cx: &mut App) {
    TICK_ARMED.set(false);
    let views: Vec<EntityId> = GRADIENT_VIEWS.with(|views| views.borrow_mut().drain().collect());
    if !views.is_empty() {
        super::regions::wake_views(cx, &views);
    }
}

fn schedule_gradient_tick(view: EntityId, cx: &mut App) {
    GRADIENT_VIEWS.with(|views| {
        views.borrow_mut().insert(view);
    });
    if TICK_ARMED.replace(true) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TICK_INTERVAL).await;
        cx.update(wake_gradient_views);
    })
    .detach();
}

pub(super) fn should_animate_gradient(
    animate: bool,
    focused: bool,
    visible: bool,
    always: bool,
    capture: bool,
) -> bool {
    animate && (capture || super::motion::effective_focus(focused, visible, always))
}

/// How far the background of a name in `view` has slid now; a sliding one asks for the next tick.
/// Not in the pinned client: AlwaysAnimate's `roleGradients` slides every one (`plugin_hooks/always_animate.rs`).
pub(super) fn offset(
    animate: bool,
    view: EntityId,
    window: &Window,
    cx: &mut App,
) -> f32 {
    let animate = (animate
        || super::plugin_hooks::always_animate(super::plugin_hooks::AnimatePart::RoleGradients))
        && !super::motion::reduced();
    let visible = super::memory_release::window_effectively_visible(window);
    let always = (super::plugin_hooks::always_animate(
        super::plugin_hooks::AnimatePart::RoleGradients,
    ) || super::plugin_hooks::always_animate(
        super::plugin_hooks::AnimatePart::ChatAndMemberGradients,
    ) || super::plugin_hooks::show_me_your_name::always_animate_effects())
        && !super::voice_video::is_fake_unfocused();
    if should_animate_gradient(
        animate,
        window.is_window_active(),
        visible,
        always,
        cfg!(feature = "capture"),
    ) {
        schedule_gradient_tick(view, cx);
        slide(started().elapsed().as_secs_f32())
    } else {
        0.
    }
}

impl RenderOnce for GradientName {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = window.text_style();
        let whole = style.to_run(self.text.len());
        let centers = char_centers(&self.text, &style, window);
        let offset = offset(self.animate, window.current_view(), window, cx);
        let runs: Vec<TextRun> = centers
            .iter()
            .map(|&(len, middle)| TextRun {
                len,
                // The background slides to the right, so the colours move that way.
                color: color_at(&self.colors, middle - offset).into(),
                ..whole.clone()
            })
            .collect();
        // Not in the pinned client: the emoji as a set's pictures (`emoji_names.rs`).
        let runs = if super::emoji_names::has_pictures(&self.text) {
            crate::emoji_font::split_runs(&self.text, runs)
        } else {
            runs
        };
        super::emoji_names::drawn(
            &self.text,
            StyledText::new(self.text.clone()).with_runs(runs),
        )
    }
}

/// A filled circle of `diameter` px whose fill is the gradient across its width (the role circle of module 545442
/// `R`, `roleCircle_7RsUnm`: 12px, `linear-gradient(to right, c1, c2, c1)` on the element's own box, and the dot
/// svg's circles, whose gradient is `objectBoundingBox`), at `opacity`. Anti-aliased by 4x4 coverage.
pub(super) fn circle(colors: &RoleColors, diameter: u32, opacity: f32) -> Arc<RenderImage> {
    type Key = (u32, Option<u32>, Option<u32>, u32, u32);
    thread_local! {
        static CACHE: RefCell<HashMap<Key, Arc<RenderImage>>> = RefCell::new(HashMap::new());
    }
    let key = (
        colors.primary,
        colors.secondary,
        colors.tertiary,
        diameter,
        opacity.to_bits(),
    );
    CACHE.with(|cache| {
        cache
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                Arc::new(RenderImage::new(vec![Frame::new(circle_pixels(
                    colors, diameter, opacity,
                ))]))
            })
            .clone()
    })
}

fn circle_pixels(colors: &RoleColors, diameter: u32, opacity: f32) -> image::RgbaImage {
    const SAMPLES: u32 = 4;
    let radius = diameter as f32 / 2.;
    let mut pixels = image::RgbaImage::new(diameter, diameter);
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let mut inside = 0;
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - radius;
                let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - radius;
                if px * px + py * py <= radius * radius {
                    inside += 1;
                }
            }
        }
        let coverage = inside as f32 / (SAMPLES * SAMPLES) as f32;
        let fill = color_at(colors, (x as f32 + 0.5) / diameter as f32 * PERIOD);
        let channel = |value: f32| (value * 255. + 0.5) as u8;
        // BGRA, straight alpha: the layout the atlas takes (as `channel_status::gradient_pixels`).
        *pixel = image::Rgba([
            channel(fill.b),
            channel(fill.g),
            channel(fill.r),
            channel(coverage * opacity),
        ]);
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Letters that were coloured one by one came out in the form they have alone. Shaped with the system's DirectWrite.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_gradient_leaves_the_letters_of_a_name_joined() {
        let platform = gpui_platform::current_platform(false);
        let text_system = Arc::new(gpui::TextSystem::new(platform.text_system()));
        let layouts = gpui::WindowTextSystem::new(text_system);
        let base = |len: usize| TextRun {
            len,
            font: gpui::font("Arial"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        for name in ["\u{627}\u{64a}\u{627}\u{62f} \u{647}\u{634}\u{627}\u{645}", "Ann"] {
            let shape = |runs: &[TextRun]| layouts.shape_line(name.into(), gpui::px(16.), runs, None);
            let glyphs = |line: &gpui::ShapedLine| -> Vec<(usize, u32)> {
                let glyphs = line.runs.iter().flat_map(|run| run.glyphs.iter());
                glyphs.map(|glyph| (glyph.index, glyph.id.0)).collect()
            };
            let plain = shape(&[base(name.len())]);
            let runs = runs_for(name, &plain, &base(0), &two(), 0.);
            assert!(runs.len() > 2, "{name}");
            assert_eq!(glyphs(&shape(&runs)), glyphs(&plain), "{name}");
        }
    }

    #[test]
    fn a_circle_is_clear_in_its_corners_and_runs_from_the_first_colour_to_the_second() {
        let pixels = circle_pixels(&two(), 12, 1.);
        assert_eq!(pixels.get_pixel(0, 0).0[3], 0);
        let left = pixels.get_pixel(1, 6).0;
        let middle = pixels.get_pixel(6, 6).0;
        // BGRA: red on the left, blue in the middle (the pair reflects at 50%).
        assert!(left[2] > 170 && left[0] < 90, "{left:?}");
        assert!(middle[0] > 200 && middle[2] < 80, "{middle:?}");
        assert_eq!(middle[3], 255);
    }

    fn two() -> RoleColors {
        RoleColors {
            primary: 0xff0000,
            secondary: Some(0x0000ff),
            tertiary: None,
        }
    }

    #[test]
    fn two_colours_run_there_and_back_over_one_hundred_pixels() {
        let colors = two();
        assert_eq!(color_at(&colors, 0.), rgb(0xff0000));
        let middle = color_at(&colors, 50.);
        assert!((middle.b - 1.).abs() < 1e-4 && middle.r.abs() < 1e-4);
        let quarter = color_at(&colors, 25.);
        assert!((quarter.r - 0.5).abs() < 1e-4 && (quarter.b - 0.5).abs() < 1e-4);
        // The background repeats.
        assert_eq!(color_at(&colors, 100.), color_at(&colors, 0.));
        assert_eq!(color_at(&colors, 125.), color_at(&colors, 25.));
    }

    #[test]
    fn three_colours_take_a_third_each() {
        let colors = RoleColors {
            tertiary: Some(0x00ff00),
            ..two()
        };
        let a = color_at(&colors, 100. / 3.);
        assert!((a.b - 1.).abs() < 1e-4);
        let b = color_at(&colors, 200. / 3.);
        assert!((b.g - 1.).abs() < 1e-4);
        assert_eq!(color_at(&colors, 99.99).r.round(), 1.);
    }

    #[test]
    fn the_slide_is_one_period_per_animation_cycle() {
        assert_eq!(slide(0.), 0.);
        assert!((slide(0.75) - 50.).abs() < 1e-3);
        assert!(slide(1.5) < 1e-3);
    }

    #[test]
    fn stack_stops_match_two_and_three_colour_roles() {
        let two_colors = two();
        let (s2, len2) = stops(&two_colors);
        assert_eq!(len2, 3);
        assert_eq!(s2[0], rgb(0xff0000));
        assert_eq!(s2[1], rgb(0x0000ff));
        assert_eq!(s2[2], rgb(0xff0000));

        let three_colors = RoleColors {
            tertiary: Some(0x00ff00),
            ..two_colors
        };
        let (s3, len3) = stops(&three_colors);
        assert_eq!(len3, 4);
        assert_eq!(s3[2], rgb(0x00ff00));
        assert_eq!(s3[3], rgb(0xff0000));
    }

    #[test]
    fn gradient_animation_follows_focus_visibility_and_always_animate() {
        assert!(!should_animate_gradient(false, true, true, true, false));
        assert!(should_animate_gradient(true, true, true, false, false));
        assert!(!should_animate_gradient(true, false, true, false, false));
        assert!(should_animate_gradient(true, false, true, true, false));
        assert!(!should_animate_gradient(true, false, false, true, false));
        assert!(should_animate_gradient(true, false, false, false, true));
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::ui::{motion, name_styles};
    use gpui::{Render, TestAppContext, div};

    /// A name with a font of its own, or without.
    struct Names(bool);

    impl Render for Names {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let styles = dc_state::display_name_styles::DisplayNameStyles {
                font_id: 4,
                ..Default::default()
            };
            let colors = RoleColors {
                primary: 0xff4848,
                secondary: Some(0x4870ff),
                tertiary: None,
            };
            // Built where no view is known, as a row of a list is.
            motion::leave_view();
            let styles = self.0.then_some(&styles);
            div().child(
                name_styles::name("name", "Ann", styles, name_styles::Display::Font)
                    .role_gradient(Some((colors, true))),
            )
        }
    }

    /// A sliding name draws the view it is painted in again, not the whole window.
    #[test]
    fn a_sliding_name_wakes_its_own_view() {
        let mut cx = TestAppContext::single();
        motion::force_reduced(Some(false));
        motion::set_window_visible(true);
        for styled in [true, false] {
            GRADIENT_VIEWS.with(|views| views.borrow_mut().clear());
            let (names, _) = cx.add_window_view(|_, _| Names(styled));
            let woken: Vec<_> = GRADIENT_VIEWS.with(|views| views.borrow().iter().copied().collect());
            assert_eq!(woken, [names.entity_id()], "styled: {styled}");
        }
    }
}
