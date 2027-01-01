//! The connecting screen (`NM`, module 596339; styles `container_oDjP9R`, measured in
//! `design/dom/loading/connecting.json`): the spinner over a "Did you know" tip, on `--background-base-lowest`, over
//! the whole window. It shows from the first frame of a session until READY is applied and the first content is in,
//! then fades out (`data-fade`: the container over 200ms, the content over 150ms, the spinner scaling to half).
//! After ten seconds the "Connection problems?" links slide up from the bottom (`problems_oDjP9R`).

use super::{Root, SANS, color};
use crate::parity::Parity;
use crate::spinner::{self, Clip};
use gpui::{
    AnyElement, FontWeight, IntoElement, RenderImage, Window, div, img, prelude::*, px, svg,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// `--connecting-container-fade-duration`.
const CONTAINER_FADE: Duration = Duration::from_millis(200);
/// `--connecting-content-fade-duration`.
const CONTENT_FADE: Duration = Duration::from_millis(150);
/// `setProblemsTimeout`.
const PROBLEMS_AFTER: Duration = Duration::from_secs(10);
/// `.full-motion .problems_oDjP9R { transition: transform .2s ease-out }`.
const PROBLEMS_SLIDE: Duration = Duration::from_millis(200);
/// `H.qF7.STATUS` and `H.qF7.TWITTER_SUPPORT` (CONSTANTS.md).
const STATUS_URL: &str = "https://discordstatus.com";
const TWITTER_SUPPORT_URL: &str = "https://twitter.com/discord_support";

/// One piece of a tip: the intl message's text, its `$b` and `$del` rich parts, and its keybind hooks (`NO.e`).
#[derive(Clone, Debug, PartialEq)]
enum Seg {
    Text(String),
    Bold(String),
    Strike(String),
    /// The names of the keys, a space between them.
    Keys(String),
}

/// `_loadingText`: the 59 tips of `NM`, as the en-US catalog words them, in the bundle's order. The last is English
/// only (`locale.startsWith("en-")`). Keybind hooks name the keys of their shortcut (`mod` is ctrl on Windows).
pub(super) const TIPS: &[&str] = &[
    "Ex79K6", "+v5zsT", "RLx6+Y", "Q1PZkN", "x7sfVg", "PHuQsQ", "il/GZt", "FVVp79", "5qAKlq",
    "XpshBc", "7Y1hFH", "UcCW71", "E5Ghfc", "bANqo8", "yOEVDr", "u0Ra/G", "un4cQ7", "2cyYx1",
    "KCmze1", "I98MEE", "c0YCIx", "z8AvIN", "IjX3P1", "lg3Ckc", "4GaLhY", "qHKbUw", "mJxKDw",
    "iiQBXF", "YPD46Q", "O8Bpga", "xzFwfi", "4G3fsX", "/jPyKC", "8x7D5c", "G6Q8H3", "9Cx+xL",
    "WsZ8dW", "btoe7M", "E6Y0j7", "7KZ81/", "hm7OKu", "H535i+", "08WJUR", "hhtfyi", "on980U",
    "AL6c01", "iLTeF6", "b3vSu7", "f8ao58", "1v1h8o", "MUlAVW", "aes5VI", "md9Svv", "X0Tu+u",
    "AkoeIY", "P9sfAH", "3Ox33f", "enCV6b", "dQ9Wqk",
];

/// How many of [`TIPS`] the interface language has.
fn tips_here() -> usize {
    TIPS.len() - usize::from(!dc_intl::locale().starts_with("en-"))
}

/// The keys each keybind hook of the tips names.
const HOOK_KEYS: &[(&str, &str)] = &[
    ("tabHook", "tab"),
    ("F6Hook", "f6"),
    ("quickSwitcherHook", "ctrl k"),
    ("markUnreadHook", "alt click"),
    ("markServerUnreadHook", "shift esc"),
    ("navigateUnreadHook", "shift alt up"),
    ("downHook", "down"),
    ("keyboardShortcutsHook", "ctrl /"),
    ("messageNewlineHook", "shift enter"),
    ("shiftHook", "shift"),
    ("upHook", "up"),
];

/// The pieces of the tip `key` in the interface language.
fn tip_segs(key: &str) -> Vec<Seg> {
    let mut values = vec![("asterisks", dc_intl::Arg::from("**"))];
    values.extend(
        HOOK_KEYS
            .iter()
            .map(|(hook, keys)| (*hook, dc_intl::Arg::from(*keys))),
    );
    let mut out: Vec<Seg> = Vec::new();
    for (text, tag) in dc_intl::format_runs(key, &values) {
        match (tag.as_deref(), out.last_mut()) {
            (Some("$b"), _) => out.push(Seg::Bold(text)),
            (Some("$del"), _) => out.push(Seg::Strike(text)),
            (Some(_), _) => out.push(Seg::Keys(text)),
            (None, Some(Seg::Text(last))) => last.push_str(&text),
            (None, _) => out.push(Seg::Text(text)),
        }
    }
    out
}

/// Whether a line may break after this character without a space: Chinese and Japanese are written without any.
fn breaks_anywhere(letter: char) -> bool {
    matches!(letter, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

/// The pieces of `text` a line can break between, each with whether a space follows it.
fn wrap_pieces(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut open = false;
    for letter in text.chars() {
        if letter.is_whitespace() {
            if let Some(last) = out.last_mut() {
                last.1 = true;
            }
            open = false;
        } else if let Some((word, _)) = out.last_mut().filter(|_| open && !breaks_anywhere(letter)) {
            word.push(letter);
        } else {
            out.push((letter.to_string(), false));
            open = !breaks_anywhere(letter);
        }
    }
    out
}

/// The screen's own state. Frames arrive once the bundled spinner has been decoded.
pub(super) struct Splash {
    started: Instant,
    /// When the first content was in; the fade runs from here.
    loaded_at: Option<Instant>,
    /// The screen is gone: it faded out, and its frames are dropped.
    done: bool,
    /// A capture holds the screen up (`splash hold`), whatever has loaded.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    hold: bool,
    tip: usize,
    /// Optional replacement tip string supplied by `LoadingQuotes`.
    custom_tip: Option<String>,
    /// The spinner's loop, as alpha planes, and the one frame turned into a picture right now.
    clip: Option<Arc<Clip>>,
    shown: Option<(usize, Arc<RenderImage>)>,
    /// The width of a space in the tip's 16px text, for tips that flow as words.
    space: Option<f32>,
    /// The redraw asked for the spinner's next frame (or the problems' slide), while none is due sooner.
    /// Its moment: a redraw due sooner (the clip came in while the slide's was pending) replaces it.
    tick: Option<(Instant, gpui::Task<()>)>,
}

impl Splash {
    pub(super) fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos() as usize);
        let (tip, custom_tip) =
            match super::plugin_hooks::loading_quotes::select_tip(tips_here(), nanos) {
                Ok(idx) => (idx, None),
                Err(custom) => (0, Some(custom)),
            };
        Self {
            started: Instant::now(),
            loaded_at: None,
            done: true,
            hold: false,
            tip,
            custom_tip,
            clip: None,
            shown: None,
            space: None,
            tick: None,
        }
    }
}

/// `cubic-bezier(0, 0, .58, 1)`, CSS `ease-out`, at time fraction `x`.
pub(super) fn ease_out(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    let (x1, y1, x2, y2) = (0.0_f32, 0.0_f32, 0.58_f32, 1.0_f32);
    let at = |t: f32, a: f32, b: f32| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let slope = |t: f32| {
        let u = 1. - t;
        3. * u * u * x1 + 6. * u * t * (x2 - x1) + 3. * t * t * (1. - x2)
    };
    let mut t = x;
    for _ in 0..8 {
        let error = at(t, x1, x2) - x;
        let rate = slope(t);
        if rate.abs() < 1e-6 {
            break;
        }
        t = (t - error / rate).clamp(0., 1.);
    }
    at(t, y1, y2)
}

/// How far a `duration` fade has run `since` its start, 0 to 1, eased.
fn fade(since: Duration, duration: Duration) -> f32 {
    ease_out(since.as_secs_f32() / duration.as_secs_f32())
}

/// What the screen draws at `elapsed` since it appeared and `faded` since the content was in.
#[derive(Debug, PartialEq)]
pub(super) struct Look {
    pub container: f32,
    pub content: f32,
    pub spinner_scale: f32,
    pub spinner_opacity: f32,
    /// Slide of the problems panel: 1 below the window, 0 in place.
    pub problems: f32,
    pub gone: bool,
}

pub(super) fn look(elapsed: Duration, faded: Option<Duration>, hold: bool) -> Look {
    let slid = if elapsed >= PROBLEMS_AFTER {
        1. - fade(elapsed - PROBLEMS_AFTER, PROBLEMS_SLIDE)
    } else {
        1.
    };
    let Some(since) = faded.filter(|_| !hold) else {
        return Look {
            container: 1.,
            content: 1.,
            spinner_scale: 1.,
            spinner_opacity: 1.,
            problems: slid,
            gone: false,
        };
    };
    Look {
        container: 1. - fade(since, CONTAINER_FADE),
        content: 1. - fade(since, CONTENT_FADE),
        spinner_scale: 1. - 0.5 * fade(since, CONTENT_FADE),
        spinner_opacity: 1. - fade(since, CONTENT_FADE),
        problems: slid,
        gone: since >= CONTAINER_FADE,
    }
}

/// One key of a keybind hook (`NO.e`): `.key_dMUH0f`, upper-cased by `text-transform`; arrows are the 10px glyph.
fn keycap(key: &str) -> AnyElement {
    div()
        .flex_none()
        .h(px(23.))
        .min_w(px(14.))
        .px(px(6.))
        .pt(px(3.))
        .pb(px(4.))
        .mr(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(color("--border-subtle"))
        .bg(color("--background-mod-muted"))
        .text_color(color("--interactive-text-active"))
        .text_size(px(12.))
        .line_height(px(12.))
        .font_weight(FontWeight(600.))
        .flex()
        .items_center()
        .justify_center()
        .child(match key {
            "up" | "down" => svg()
                .path("icons/key_arrow.svg")
                .size(px(10.))
                .flex_none()
                .text_color(color("--interactive-text-active"))
                .when(key == "up", |this| {
                    this.with_transformation(gpui::Transformation::rotate(gpui::radians(
                        std::f32::consts::PI,
                    )))
                })
                .into_any_element(),
            other => other.to_uppercase().into_any_element(),
        })
        .into_any_element()
}

/// The tip, 16px / 20px, centred in 300px. A plain tip is one wrapped text; one with keycaps or rich parts flows as
/// words so the keycaps sit inline.
fn tip_body(tip: &[Seg], space: f32) -> AnyElement {
    let base = div()
        .max_w(px(300.))
        .text_size(px(16.))
        .line_height(px(20.))
        .text_color(color("--text-default"))
        .text_center();
    if let [Seg::Text(text)] = tip {
        return base.child(text.clone()).into_any_element();
    }
    let mut words: Vec<AnyElement> = Vec::new();
    for seg in tip {
        match seg {
            Seg::Text(text) | Seg::Bold(text) | Seg::Strike(text) => {
                // A word is followed by a space unless the text ends on it without one (it joins the next piece).
                for (word, spaced) in wrap_pieces(text) {
                    let piece = div()
                        .flex_none()
                        .max_w(px(300.))
                        .mr(px(if spaced { space } else { 0. }))
                        .child(word);
                    words.push(match seg {
                        Seg::Bold(_) => piece.font_weight(FontWeight(700.)).into_any_element(),
                        Seg::Strike(_) => piece.line_through().into_any_element(),
                        _ => piece.into_any_element(),
                    });
                }
            }
            Seg::Keys(keys) => {
                for key in keys.split(' ') {
                    words.push(keycap(key));
                }
            }
        }
    }
    base.flex()
        .flex_wrap()
        .justify_center()
        .children(words)
        .into_any_element()
}

fn measure(window: &mut Window, text: &str, size: f32) -> f32 {
    let mut run_font: gpui::Font = gpui::font(SANS);
    run_font.weight = FontWeight(400.);
    run_font.features = super::kerning();
    let run = gpui::TextRun {
        len: text.len(),
        font: run_font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(
                gpui::SharedString::from(text.to_owned()),
                px(size),
                &[run],
                None,
            )
            .width,
    )
}

/// What the generic `monospace` family is in Electron on Windows (`webPreferences.defaultFontFamily`).
#[cfg(target_os = "windows")]
const MONOSPACE: &str = "Courier New";
#[cfg(not(target_os = "windows"))]
const MONOSPACE: &str = super::MONO;

/// One run per character of `line`, each in the colour the gradient has at its middle. `middles` are the characters'
/// middles from the start of the text's box, `y` the line's own.
fn shine_runs(
    line: &str,
    middles: &[f32],
    y: f32,
    area: [f32; 2],
    shine: &dc_themes::LoaderShine,
    seconds: f32,
    face: &gpui::Font,
) -> Vec<gpui::TextRun> {
    line.chars()
        .zip(middles)
        .map(|(ch, x)| gpui::TextRun {
            len: ch.len_utf8(),
            font: face.clone(),
            color: gpui::rgba(shine.color_at([*x, y], area, seconds)).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        })
        .collect()
}

/// The text a theme writes in `.content_oDjP9R::before`, `seconds` into its animation.
fn loader_art(art: &dc_themes::LoaderArt, seconds: f32, window: &mut Window) -> AnyElement {
    let mut face = gpui::font(match &art.font {
        dc_themes::LoaderFont::Inherit => super::ui_font(),
        dc_themes::LoaderFont::Monospace => gpui::SharedString::new_static(MONOSPACE),
        dc_themes::LoaderFont::Family(family) => family.clone().into(),
    });
    face.weight = art
        .font_weight
        .map(|weight| FontWeight(f32::from(weight)))
        .or_else(super::ui_font_weight)
        .unwrap_or_default();
    face.letter_spacing = super::ui_letter_spacing();
    let plain = art.color.map_or_else(|| color("--text-default"), gpui::rgba);
    let shaped: Vec<gpui::ShapedLine> = art
        .lines
        .iter()
        .map(|line| {
            let run = gpui::TextRun {
                len: line.len(),
                font: face.clone(),
                color: plain.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().shape_line(
                line.clone().into(),
                px(art.font_size),
                &[run],
                None,
            )
        })
        .collect();
    let width = shaped.iter().map(|line| f32::from(line.width)).fold(0., f32::max);
    let area = [width, art.line_height * art.lines.len() as f32];
    div()
        .parity("loading-art")
        .flex_none()
        .w(px(width.ceil()))
        .text_size(px(art.font_size))
        .line_height(px(art.line_height))
        .children(art.lines.iter().zip(shaped).enumerate().map(|(index, (line, shaped))| {
            let row = div().h(px(art.line_height)).whitespace_nowrap();
            let text = gpui::StyledText::new(line.clone());
            let Some(shine) = &art.shine else {
                return row
                    .font(face.clone())
                    .text_color(plain)
                    .child(text);
            };
            let middles: Vec<f32> = line
                .char_indices()
                .map(|(at, ch)| {
                    f32::from(shaped.x_for_index(at) + shaped.x_for_index(at + ch.len_utf8())) / 2.
                })
                .collect();
            let y = (index as f32 + 0.5) * art.line_height;
            row.child(text.with_runs(shine_runs(line, &middles, y, area, shine, seconds, &face)))
        }))
        .into_any_element()
}

/// A space in the 16px text: "a a" less "aa".
fn space_width(window: &mut Window) -> f32 {
    measure(window, "a a", 16.) - measure(window, "aa", 16.)
}

/// A link of the problems panel: `links_oDjP9R`, 16px medium, the icon 16px with 4px after it.
fn problem_link(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    url: &'static str,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(16.))
        .text_size(px(16.))
        .line_height(px(16.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-link"))
        .cursor_pointer()
        .hover(|style| style.opacity(0.8))
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(
            svg()
                .path(format!("icons/{glyph}.svg"))
                .size(px(16.))
                .flex_none()
                .mr(px(4.))
                .text_color(color("--text-link")),
        )
        .child(div().min_w_0().truncate().child(label))
}

/// Whether the loop is kept once the screen is gone. A capture can hold the screen up again (`splash hold`); a
/// measuring run, like the app itself, lets it go.
fn keeps_frames_after_done() -> bool {
    #[cfg(feature = "capture")]
    {
        !crate::perf::measuring()
    }
    #[cfg(not(feature = "capture"))]
    {
        false
    }
}

/// When the connecting screen must be drawn again.
#[derive(Debug, PartialEq)]
pub(super) enum Redraw {
    EveryFrame,
    After(Duration),
}

/// What the screen needs next at `elapsed`: every frame while it fades or its problems slide in, else the spinner's
/// next frame (when the clip is in) or the slide's start, whichever comes first.
pub(super) fn next_redraw(elapsed: Duration, fading: bool, clip: bool) -> Redraw {
    let sliding_until = PROBLEMS_AFTER + PROBLEMS_SLIDE;
    if fading || (elapsed >= PROBLEMS_AFTER && elapsed < sliding_until) {
        return Redraw::EveryFrame;
    }
    let slide = (elapsed < PROBLEMS_AFTER).then(|| PROBLEMS_AFTER - elapsed);
    let frame = clip.then(|| {
        let period = 1. / spinner::FPS as f64;
        let into = elapsed.as_secs_f64() % period;
        // At least a millisecond, so a redraw that lands on the boundary does not ask for itself again.
        Duration::from_secs_f64((period - into).max(0.001))
    });
    match (slide, frame) {
        (Some(slide), Some(frame)) => Redraw::After(slide.min(frame)),
        (Some(delay), None) | (None, Some(delay)) => Redraw::After(delay),
        // Slid in, no clip: nothing moves until the fade.
        (None, None) => Redraw::After(Duration::from_secs(3600)),
    }
}

impl Root {
    pub(crate) fn ready_for_capture(&self) -> bool {
        // Home has no page to wait for: READY (or the cache's) is its content.
        (self.ready || (self.channel.is_none() && self.content_ready())) && self.splash.done
    }

    /// Whether the connecting screen hides the whole window right now: up, and not fading yet.
    pub(super) fn splash_covers(&self) -> bool {
        !self.splash.done && self.splash.loaded_at.is_none()
    }

    /// Whether the connecting screen is still mounted (either opaque or fading out).
    pub(super) fn splash_active(&self) -> bool {
        !self.splash.done
    }

    /// A start with nothing kept from the last run: the screen shows from the first frame until the first content is
    /// in. A start from the start cache draws the cached screen instead (it starts done).
    pub(crate) fn show_connecting_screen(&mut self) {
        self.splash.done = false;
        self.splash.started = Instant::now();
        self.splash.loaded_at = None;
    }

    /// The spinner's loop came in. Its frames become pictures one at a time as they are drawn at 200px.
    pub(super) fn splash_clip(&mut self, clip: Arc<Clip>) {
        if self.splash.done && !keeps_frames_after_done() {
            return;
        }
        self.splash.clip = Some(clip);
    }

    /// The picture of the spinner frame to draw at `elapsed`, made when the frame changes; the one before it is
    /// released from the atlas.
    fn splash_frame(
        &mut self,
        elapsed: std::time::Duration,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<Arc<RenderImage>> {
        let clip = self.splash.clip.clone()?;
        let at = (elapsed.as_secs_f32() * spinner::FPS) as usize % clip.len();
        if let Some((shown, image)) = &self.splash.shown
            && *shown == at
        {
            return Some(image.clone());
        }
        let buffer = clip.bgra(at)?;
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        if let Some((_, old)) = self.splash.shown.replace((at, image.clone())) {
            cx.drop_image(old, Some(window));
        }
        Some(image)
    }

    /// Whether the first content is in: READY is applied, and the channel it opened has its first messages (or none
    /// was opened).
    pub(super) fn content_ready(&self) -> bool {
        self.stores.current_user.is_some() && (self.channel.is_none() || self.ready)
    }

    /// Called after every update: starts the fade once READY is in. Module 596339's `NM` sets `hide` from `connected`
    /// (`GatewayConnectionStore.isConnected`, the session established by READY), not from the channel's messages:
    /// the official screen fades as READY lands and the channel shows its own loading state after that.
    pub(super) fn splash_check(&mut self) {
        #[cfg(feature = "capture")]
        if self.stores.current_user.is_some() {
            crate::perf::mark(&crate::perf::READY_MS);
        }
        #[cfg(feature = "capture")]
        if self.content_ready() {
            crate::perf::mark(&crate::perf::CONTENT_MS);
        }
        if self.splash.loaded_at.is_none() && self.stores.current_user.is_some() {
            self.splash.loaded_at = Some(Instant::now());
        }
    }

    /// `splash hold`, `splash release` and `splash tip <n>` of the capture harness.
    #[cfg(feature = "capture")]
    pub(crate) fn script_splash(&mut self, words: &[&str]) -> String {
        match words {
            ["hold"] => {
                self.splash.done = false;
                self.splash.hold = true;
                if self.splash.clip.is_none() {
                    let updates = self.updates.clone();
                    std::thread::spawn(move || {
                        if let Some(clip) = crate::spinner::load_cached() {
                            let _ = updates.send(crate::net::Update::Spinner(Arc::new(clip)));
                        }
                    });
                }
                "splash held".to_owned()
            }
            ["release"] => {
                self.splash.hold = false;
                "splash released".to_owned()
            }
            ["tip", index] => {
                if let Ok(index) = index.parse::<usize>() {
                    self.splash.tip = index % TIPS.len();
                }
                format!("splash tip {}", self.splash.tip)
            }
            ["offline", secs] => {
                if let Ok(secs) = secs.parse::<u64>() {
                    self.vv.notices.reconnect_at = (secs > 0)
                        .then(|| Instant::now() + Duration::from_secs(secs));
                    self.vv.notices.retrying_now = false;
                }
                format!("splash offline {secs}")
            }
            _ => "usage: splash hold | release | tip <n> | offline <secs>".to_owned(),
        }
    }

    pub(super) fn splash_layer(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        if self.splash.done {
            return None;
        }
        let elapsed = self.splash.started.elapsed();
        let faded = self.splash.loaded_at.map(|at| at.elapsed());
        let look = look(elapsed, faded, self.splash.hold);
        if look.gone {
            #[cfg(feature = "capture")]
            crate::perf::mark(&crate::perf::SPLASH_DONE_MS);
            self.splash.done = true;
            if self.tutorial_tips.should_show_any() {
                cx.defer(|cx| {
                    let _ = super::regions::wake_kinds(cx, &[super::regions::Kind::Sidebar]);
                });
            }
            if !keeps_frames_after_done() {
                // Dropping the picture leaves it in the GPU atlas for the session: release it there.
                self.splash.clip = None;
                let shown = self.splash.shown.take();
                // The window is back in App's window map when deferred effects run.
                cx.defer(move |cx| {
                    if let Some((_, image)) = shown {
                        cx.drop_image(image, None);
                    }
                });
            }
            return None;
        }
        // The fade and the problems' slide move every frame. Otherwise the only change is the spinner's next frame (the
        // official `<video>` repaints at the clip's 60 fps, not at the display's rate): a redraw is asked for when it is
        // due, and none at all while the clip is not in, until the slide starts. Every redraw builds the whole window.
        let fading = faded.is_some() && !self.splash.hold;
        let loader = super::theme_loader();
        let clip_moves = self.splash.clip.is_some() && !loader.as_ref().is_some_and(|loader| loader.spinner_hidden);
        let art_moves = loader
            .as_ref()
            .and_then(|loader| loader.art.as_ref()?.shine.as_ref()?.motion.as_ref())
            .is_some();
        match next_redraw(elapsed, fading, clip_moves || art_moves) {
            Redraw::EveryFrame => window.request_animation_frame(),
            Redraw::After(delay) => {
                let due = Instant::now() + delay;
                if self.splash.tick.as_ref().is_none_or(|(at, _)| due < *at) {
                    let task = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = this.update(cx, |this, cx| {
                            this.splash.tick = None;
                            cx.notify();
                        });
                    });
                    self.splash.tick = Some((due, task));
                }
            }
        }
        let space = *self.splash.space.get_or_insert_with(|| space_width(window));
        let spinner_shown = !loader.as_ref().is_some_and(|loader| loader.spinner_hidden);
        let frame = spinner_shown
            .then(|| self.splash_frame(elapsed, window, cx))
            .flatten();
        let art = loader
            .as_ref()
            .and_then(|loader| loader.art.as_ref())
            .map(|art| loader_art(art, elapsed.as_secs_f32(), window));
        let gap = loader.as_ref().map_or(0., |loader| loader.gap);
        let tip_top = match &loader {
            Some(loader) if loader.tip_in_place => 0.,
            Some(_) => -20.,
            None => -20. + 3.,
        };
        let tip = tip_segs(TIPS[self.splash.tip]);
        let offline_label = self.vv.notices.reconnect_at.map(|at| {
            super::notice_bar::offline_status_text(
                at,
                Instant::now(),
                self.vv.notices.retrying_now,
                self.vv.notices.no_network,
            )
        });
        let problems_slide = if offline_label.is_some() {
            0.
        } else {
            look.problems
        };
        let spinner_visual: AnyElement = match frame {
            Some(frame) => img(frame)
                .size(px(200. * look.spinner_scale))
                .into_any_element(),
            None => div()
                .size(px(96. * look.spinner_scale))
                .rounded_full()
                .bg(color("--background-mod-subtle"))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path("icons/gravecord_mark.svg")
                        .size(px(52. * look.spinner_scale))
                        .text_color(color("--text-default")),
                )
                .into_any_element(),
        };
        // The content is 292px tall, centred in the window less the 22px the official bar keeps. The tip block rides
        // 20px up (`top: -20px`) from where the inline video's line box leaves it, 3px below the spinner.
        let content = div()
            .parity("loading-content")
            .w(px(300.))
            .when(loader.is_none(), |content| content.min_h(px(292.328)))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(gap))
            .children(art)
            .children(spinner_shown.then(|| {
                div()
                    .parity("loading-spinner")
                    .size(px(200.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(look.spinner_opacity)
                    .child(spinner_visual)
            }))
            .child(
                div()
                    .w(px(300.))
                    .mt(px(tip_top))
                    .opacity(look.content)
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .parity("loading-tip-title")
                            .w(px(300.))
                            .h(px(21.328))
                            .mb(px(8.))
                            .text_size(px(16.))
                            .line_height(px(21.3333))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-subtle"))
                            .text_center()
                            .child(dc_intl::tr("Did you know")),
                    )
                    .child(
                        div()
                            .parity("loading-tip")
                            .child(match self.splash.custom_tip.as_ref() {
                                Some(text) => div()
                                    .max_w(px(300.))
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-default"))
                                    .text_center()
                                    .child(text.clone())
                                    .into_any_element(),
                                None => tip_body(&tip, space),
                            }),
                    )
                    .children(offline_label.map(|text| {
                        div()
                            .id("loading-offline-status")
                            .mt(px(18.))
                            .px(px(14.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-high"))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-feedback-warning"))
                                    .child(super::icon(
                                        "warning_triangle",
                                        14.,
                                        "--text-feedback-warning",
                                    ))
                                    .child(div().min_w_0().child(text)),
                            )
                            .child(
                                div()
                                    .id("loading-offline-retry")
                                    .h(px(28.))
                                    .px(px(14.))
                                    .rounded(px(6.))
                                    .bg(color("--control-secondary-background-default"))
                                    .hover(|s| s.bg(color("--control-secondary-background-hover")))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.retry_gateway_reconnect(cx);
                                    }))
                                    .child(dc_intl::tr("Retry now")),
                            )
                    })),
            );
        // `problems_oDjP9R`: 71.23px tall (39.23 of content, 32 below), pushed below the window until it slides in.
        let problems = div()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .bottom(px(-71.23 * problems_slide))
            .pb(px(32.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(14.))
                    .mb(px(8.))
                    .text_color(color("--text-default"))
                    .child(dc_intl::tr("Connection problems? Let us know!")),
            )
            .child(
                div()
                    .flex()
                    .child(problem_link(
                        "loading-twitter",
                        "loading_x",
                        dc_intl::tr("Tweet Us"),
                        TWITTER_SUPPORT_URL,
                    ))
                    .child(div().ml(px(20.)).child(problem_link(
                        "loading-status",
                        "loading_status",
                        dc_intl::tr("Server Status"),
                        STATUS_URL,
                    ))),
            );
        Some(
            div()
                .id("loading-screen")
                .parity("loading-container")
                .absolute()
                .top(px(-22.))
                .left(px(0.))
                .w_full()
                .h(window.viewport_size().height + px(22.))
                .overflow_hidden()
                .bg(color("--background-base-lowest"))
                .opacity(look.container)
                .flex()
                .items_center()
                .justify_center()
                .pt(px(22.))
                // The screen is above everything and takes the pointer.
                .occlude()
                .child(content)
                .child(problems)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_runs_from_zero_to_one_and_leads_a_straight_line() {
        assert_eq!(ease_out(0.), 0.);
        assert!((ease_out(1.) - 1.).abs() < 1e-4);
        assert!(ease_out(0.5) > 0.5);
        assert!(ease_out(0.25) < ease_out(0.75));
    }

    #[test]
    fn the_screen_holds_until_the_content_is_in_then_fades_in_200ms() {
        let up = look(Duration::from_secs(2), None, false);
        assert_eq!((up.container, up.content, up.gone), (1., 1., false));
        let half = look(
            Duration::from_secs(3),
            Some(Duration::from_millis(75)),
            false,
        );
        assert!(half.container < 1. && half.container > 0.);
        assert!(
            half.content < half.container,
            "the 150ms content fades faster"
        );
        assert!(half.spinner_scale < 1. && half.spinner_scale > 0.5);
        let end = look(
            Duration::from_secs(3),
            Some(Duration::from_millis(200)),
            false,
        );
        assert!(end.gone);
        assert!(end.container.abs() < 1e-4);
        // A capture's hold keeps it up whatever loaded.
        assert!(!look(Duration::from_secs(3), Some(Duration::from_secs(5)), true).gone);
    }

    #[test]
    fn the_screen_redraws_at_the_clips_rate_not_the_displays() {
        // Waiting with the clip in: the next of its 60 frames a second.
        let Redraw::After(delay) = next_redraw(Duration::from_millis(1000), false, true) else {
            panic!("a still screen waits");
        };
        assert!(delay > Duration::ZERO && delay <= Duration::from_secs_f64(1. / 60.));
        // Without the clip nothing moves until the problems slide at ten seconds.
        assert_eq!(
            next_redraw(Duration::from_secs(4), false, false),
            Redraw::After(Duration::from_secs(6))
        );
        // The slide and the fade are drawn every frame.
        assert_eq!(
            next_redraw(Duration::from_millis(10_100), false, false),
            Redraw::EveryFrame
        );
        assert_eq!(
            next_redraw(Duration::from_secs(2), true, true),
            Redraw::EveryFrame
        );
    }

    #[test]
    fn a_themes_loader_text_takes_the_gradient_character_by_character_and_moves_on() {
        let css = ".content_oDjP9R::before { content: 'ab\\A cd'; white-space: pre; background: linear-gradient(to right, \
                   #ff0000 0%, #0000ff 100%); background-clip: text; -webkit-text-fill-color: transparent; \
                   background-size: 200% auto; animation: slide 2s linear infinite; } \
                   @keyframes slide { from { background-position: 0% 50% } to { background-position: 100% 50% } }";
        let loader = dc_themes::compile_stylesheets(&[css], dc_tokens::Theme::Darker).loader.unwrap();
        let art = loader.art.unwrap();
        assert_eq!(art.lines, ["ab", "cd"]);
        let shine = art.shine.unwrap();
        let runs = |seconds| {
            shine_runs("ab", &[5., 15.], 8., [20., 32.], &shine, seconds, &gpui::font("Test"))
        };
        let start = runs(0.);
        assert_eq!(start.iter().map(|run| run.len).collect::<Vec<_>>(), [1, 1]);
        assert_ne!(start[0].color, start[1].color, "each character has its own colour");
        assert_ne!(start[0].color, runs(1.)[0].color, "and the colours slide");
    }

    #[test]
    fn the_problems_slide_in_after_ten_seconds() {
        assert_eq!(look(Duration::from_secs(9), None, false).problems, 1.);
        assert!(look(Duration::from_millis(10_300), None, false).problems < 1e-4);
        let between = look(Duration::from_millis(10_050), None, false).problems;
        assert!(between < 1. && between > 0.);
    }

    #[test]
    fn tips_are_the_bundles_fifty_nine_and_each_has_words() {
        assert_eq!(TIPS.len(), 59);
        let tips: Vec<Vec<Seg>> = TIPS.iter().map(|key| tip_segs(key)).collect();
        assert!(tips.iter().all(|tip| !tip.is_empty()));
        assert!(
            tips.iter()
                .any(|tip| matches!(&tip[..], [Seg::Text(text)] if text.contains("secret ringtone")))
        );
        // Hooked tips keep their keys: "mod+k" is ctrl and k.
        assert_eq!(
            tip_segs("MUlAVW"),
            [
                Seg::Keys("ctrl k".to_owned()),
                Seg::Text(" to quickly find a previous conversation or channel.".to_owned()),
            ]
        );
    }

    #[test]
    fn a_tip_breaks_between_words_and_between_chinese_letters() {
        let piece = |word: &str, spaced| (word.to_owned(), spaced);
        assert_eq!(
            wrap_pieces(" to get started."),
            [piece("to", true), piece("get", true), piece("started.", false)]
        );
        assert_eq!(
            wrap_pieces("使用 Tab"),
            [piece("使", false), piece("用", true), piece("Tab", false)]
        );
    }
}
