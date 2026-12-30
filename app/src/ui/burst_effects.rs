//! The effect of a super reaction: a 150px Lottie burst around the pill's emoji, which draws the emoji itself, and a
//! short shake of the pill.
//!
//! * Module 900210: which effects play (`Playing`), five of a kind in a channel at most.
//! * Module 30492: the pointer on the pill starts one (`HOVER`), and a pill in view rolls the dice every five seconds
//!   until it has played once (`RANDOM`). Module 730276 plays one for every super reaction that arrives (`EXTERNAL`).
//!   None play with "Play animated emoji" off or with reduced motion.
//! * Module 865703: one of 18 files, chosen by the message and the emoji, played once.
//! * Module 60317: the file's red and blue become two colours made from the pill's accent, and its picture the emoji.
//!
//! The files are `app/assets/lottie/burst/<name>.json.z`: the JSON of those modules, zlib-compressed.
//!
//! An effect plays only while its pill is in view in a focused window; it ends when the window loses focus.

use super::{Root, memory_release, motion, profile_effects, regions};
use crate::lottie;
use dc_state::Id;
use gpui::{
    AnyElement, App, Context, Entity, EntityId, Image, IntoElement, RenderImage, RenderOnce, Task,
    Window, canvas, div, img, point, prelude::*, px,
};
use image::RgbaImage;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Module 865703 `d`, in its order.
const FILES: [&[u8]; 18] = [
    include_bytes!("../../assets/lottie/burst/blast_off.json.z"),
    include_bytes!("../../assets/lottie/burst/arcade.json.z"),
    include_bytes!("../../assets/lottie/burst/black_holes.json.z"),
    include_bytes!("../../assets/lottie/burst/crystal.json.z"),
    include_bytes!("../../assets/lottie/burst/fireworks.json.z"),
    include_bytes!("../../assets/lottie/burst/fusion.json.z"),
    include_bytes!("../../assets/lottie/burst/pop.json.z"),
    include_bytes!("../../assets/lottie/burst/power_up.json.z"),
    include_bytes!("../../assets/lottie/burst/star_blast.json.z"),
    include_bytes!("../../assets/lottie/burst/bubbles.json.z"),
    include_bytes!("../../assets/lottie/burst/slime.json.z"),
    include_bytes!("../../assets/lottie/burst/portal.json.z"),
    include_bytes!("../../assets/lottie/burst/anime.json.z"),
    include_bytes!("../../assets/lottie/burst/puzzle.json.z"),
    include_bytes!("../../assets/lottie/burst/spotlight.json.z"),
    include_bytes!("../../assets/lottie/burst/tube.json.z"),
    include_bytes!("../../assets/lottie/burst/ufo.json.z"),
    include_bytes!("../../assets/lottie/burst/whirlwind.json.z"),
];

/// Module 865703 `p`: `7.5 * emojiSize` for the 20px emoji of a pill.
const SIZE: f32 = 7.5 * 20.;
/// The middle of the pill's emoji from the pill's top left corner: its 1px border, its 6px padding and half of 20px,
/// and half of its 30px. `translateY((h + size) / 2)` with `margin-bottom: -2px` puts the effect's middle there.
const CENTRE: (f32, f32) = (17., 15.);
/// Module 30492 `ew`: `setInterval(e, 5e3)`.
const ROLL_EVERY: Duration = Duration::from_secs(5);
/// Module 900210: how many effects of one kind play in a channel.
const LIMIT: usize = 5;
/// `.shakeReaction_UNkajC`: `shake_UNkajC .5s`, once.
const SHAKE_MS: f32 = 500.;
/// The frame clock of the app's other moving names and pictures.
const TICK: Duration = Duration::from_millis(33);
/// Frames drawn ahead of the one shown, and how many of them one job draws.
const LOOKAHEAD: usize = 8;
const BATCH: usize = 4;

/// Module 900210 `W`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Hover,
    External,
    Random,
}

/// One pill's super reaction: `${messageId}:${emoji.id ?? emoji.name}` in its channel (module 900210 `u`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Target {
    channel: Id,
    pill: String,
}

impl Target {
    pub(super) fn new(channel: Id, message: Id, emoji: Option<Id>, name: &str) -> Self {
        Self {
            channel,
            pill: match emoji {
                Some(id) => format!("{message}:{id}"),
                None => format!("{message}:{name}"),
            },
        }
    }
}

/// `BurstReactionEffectsStore` (module 900210): the effects that play, oldest first.
#[derive(Default)]
pub(in crate::ui) struct Playing(Vec<(Target, Kind)>);

impl Playing {
    fn count(&self, channel: Id, kind: Kind) -> usize {
        self.0
            .iter()
            .filter(|(target, playing)| target.channel == channel && *playing == kind)
            .count()
    }

    fn kind(&self, target: &Target) -> Option<Kind> {
        self.0
            .iter()
            .find(|(playing, _)| playing == target)
            .map(|(_, kind)| *kind)
    }

    /// `BURST_REACTION_EFFECT_PLAY`: says whether an effect starts. `limit` is how many of a kind may play.
    pub(super) fn play(&mut self, target: &Target, kind: Kind, limit: usize) -> bool {
        // The oldest effect of an arrived reaction makes room for the next one.
        if kind == Kind::External && self.count(target.channel, kind) >= LIMIT {
            let oldest = self
                .0
                .iter()
                .position(|(playing, of)| playing.channel == target.channel && *of == kind);
            if let Some(oldest) = oldest {
                self.0.remove(oldest);
            }
        }
        if self.count(target.channel, kind) >= limit {
            return false;
        }
        match self.kind(target) {
            None => {}
            // An arrived reaction starts the effect anew in place of the pointer's.
            Some(Kind::Hover) if kind == Kind::External => self.clear(target),
            Some(_) => return false,
        }
        self.0.push((target.clone(), kind));
        true
    }

    /// `BURST_REACTION_EFFECT_CLEAR`.
    fn clear(&mut self, target: &Target) {
        self.0.retain(|(playing, _)| playing != target);
    }
}

/// How many effects of one kind may play now.
/// Not in the pinned client: SuperReactionTweaks' own limit (`plugin_hooks/super_reaction_tweaks.rs`).
fn limit() -> usize {
    super::plugin_hooks::super_reaction_limit().unwrap_or(LIMIT)
}

/// Module 297494 `H`: the string's hash, with the 32-bit wrap of the shift only.
fn hash(text: &str) -> u64 {
    text.encode_utf16()
        .fold(0i64, |hash, unit| {
            i64::from((hash as i32) << 5) - hash + i64::from(unit)
        })
        .unsigned_abs()
}

/// Module 865703 `m`: which file plays for an emoji of a message.
fn file_of(channel: Id, message: Id, name: &str) -> usize {
    (hash(&format!("{channel}{message}{name}")) % FILES.len() as u64) as usize
}

/// Module 30492 `ew`: whether the dice of `now` (milliseconds since 1970) play the effect of a pill counting `count`.
fn rolls(now: u128, channel: Id, message: Id, name: &str, count: u64) -> bool {
    let dice = hash(&format!("{now}{channel}{message}{name}")) % 10;
    dice + if count > 4 { 4 } else { count.saturating_sub(1) } > 7
}

/// Module 998304 `Q7(color, 2)`: two colours a third of the colour wheel apart from each other and from the given one,
/// neither too light nor too dark.
fn two_colors(rgb: [u8; 3]) -> [[u8; 3]; 2] {
    let [r, g, b] = rgb.map(|channel| f64::from(channel) / 255.);
    let (least, most) = (r.min(g).min(b), r.max(g).max(b));
    let spread = most - least;
    let turn = if spread == 0. {
        0.
    } else if most == r {
        ((g - b) / spread) % 6.
    } else if most == g {
        (b - r) / spread + 2.
    } else {
        (r - g) / spread + 4.
    };
    let tenth = |value: f64| (value * 10.).round() / 10.;
    let mut hue = (60. * turn).round();
    if hue < 0. {
        hue += 360.;
    }
    let middle = (most + least) / 2.;
    let mut saturation = if spread == 0. {
        0.
    } else {
        tenth(100. * spread / (1. - (2. * middle - 1.).abs()))
    };
    let mut lightness = tenth(100. * middle);
    if saturation < 30. {
        saturation += 30.;
    }
    if lightness > 80. {
        lightness -= 40.;
    }
    if lightness < 20. {
        lightness += 15.;
    }
    let light = lightness / 100.;
    let reach = saturation * light.min(1. - light) / 100.;
    [0, 1].map(|_| {
        hue -= 120.;
        if hue < 0. {
            hue += 360.;
        }
        [0., 8., 4.].map(|offset| {
            let at = (offset + hue / 30.) % 12.;
            (255. * (light - reach * (at - 3.).min(9. - at).clamp(-1., 1.))).round() as u8
        })
    })
}

/// Module 297494 `v`: the file's pure red and pure blue in the two colours of `accent`.
fn recolor(json: &str, accent: [u8; 3]) -> String {
    let [first, second] = two_colors(accent).map(|color| {
        let [r, g, b] = color.map(|channel| f64::from(channel) / 255.);
        format!("[{r},{g},{b},")
    });
    json.replace("[1,0,0,", &first)
        .replace("[0,0,1,", &second)
}

/// The emoji's picture: the first frame of a server emoji, or a standard one's SVG drawn 128px wide, as the files
/// place it.
fn emoji_picture(bytes: &[u8]) -> Option<RgbaImage> {
    if let Some(picture) = crate::clipboard_image::decode(bytes) {
        return Some(picture);
    }
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let scale = 128. / tree.size().width();
    let height = (tree.size().height() * scale).round() as u32;
    let mut drawn = tiny_skia::Pixmap::new(128, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut drawn.as_mut(),
    );
    let mut picture = RgbaImage::from_raw(128, height, drawn.take())?;
    dc_media::scale::straighten(&mut picture);
    Some(picture)
}

/// Module 60317 `f` and module 865703: file `index` in the colours of `accent`, drawing `emoji`.
fn document(index: usize, accent: [u8; 3], emoji: &RgbaImage) -> Option<String> {
    use base64::Engine as _;
    use std::io::Read as _;
    let mut json = String::new();
    flate2::read::ZlibDecoder::new(FILES[index])
        .read_to_string(&mut json)
        .ok()?;
    // `128 / width * height`: a picture that is not square keeps its shape.
    let height = 128. / f64::from(emoji.width().max(1)) * f64::from(emoji.height());
    let picture = base64::engine::general_purpose::STANDARD.encode(crate::clipboard_image::png(emoji)?);
    let json = recolor(&json, accent)
        .replacen(
            "\"w\":128,\"h\":128",
            &format!("\"w\":128,\"h\":{}", height.round().max(1.)),
            1,
        )
        .replacen(
            "\"a\":{\"a\":0,\"k\":[64,64",
            &format!("\"a\":{{\"a\":0,\"k\":[64,{}", height / 2.),
            1,
        )
        .replacen(
            "\"p\":\"\"",
            &format!("\"p\":\"data:image/png;base64,{picture}\""),
            1,
        );
    let mut json = serde_json::from_str(&json).ok()?;
    super::lottie_icon::for_rasterlottie(&mut json);
    Some(json.to_string())
}

/// `@keyframes shake_UNkajC`: how far the pill is moved `elapsed` into its shake. Its turns of one degree are left out.
fn shake(elapsed: Duration) -> Option<(f32, f32)> {
    let at = elapsed.as_secs_f32() * 1000. / SHAKE_MS;
    if at >= 1. {
        return None;
    }
    const X: [f32; 11] = [1., -1., -2., 2., 1., -1., -2., 2., -1., 1., 1.];
    const Y: [f32; 11] = [1., -1., 0., 1., -1., 1., 1., 1., -1., 1., -1.];
    let read = |track: [f32; 11]| {
        let stops: [(f32, f32); 11] = std::array::from_fn(|index| (index as f32 / 10., track[index]));
        motion::keyframes(&stops, motion::Ease::Ease, at)
    };
    Some((read(X), read(Y)))
}

/// A file being played: the frames around the one shown.
struct Clip {
    source: Arc<lottie::Source>,
    /// Pixels a side.
    pixels: u32,
    /// The file's frames between two of the clock's.
    step: usize,
    frames: BTreeMap<usize, Arc<RenderImage>>,
    drawing: Option<Task<()>>,
    /// Set when the first frames are there.
    started: Option<Instant>,
}

impl Clip {
    fn new(source: lottie::Source, pixels: u32) -> Self {
        let step = (source.frame_rate() * TICK.as_secs_f32()).round().max(1.) as usize;
        Self {
            source: Arc::new(source),
            pixels,
            step,
            frames: BTreeMap::new(),
            drawing: None,
            started: None,
        }
    }

    /// The frame the clock is at, `None` once the file has played.
    fn position(&self, now: Instant) -> Option<usize> {
        let elapsed = self
            .started
            .map_or(0., |started| now.saturating_duration_since(started).as_secs_f32());
        let frame = (elapsed * self.source.frame_rate()) as usize;
        (frame < self.source.frame_count()).then_some(frame / self.step * self.step)
    }

    /// The next frames to draw at `position`.
    fn missing(&self, position: usize) -> Vec<usize> {
        (0..LOOKAHEAD)
            .map(|ahead| position + ahead * self.step)
            .filter(|frame| *frame < self.source.frame_count() && !self.frames.contains_key(frame))
            .take(BATCH)
            .collect()
    }
}

/// What a super reaction's pill shows of its effect, kept while the pill is drawn.
struct PillEffect {
    target: Target,
    playing: Rc<RefCell<Playing>>,
    owner: EntityId,
    props: Props,
    /// Whether part of the pill was in view when it was last painted.
    in_view: Rc<Cell<bool>>,
    kind: Option<Kind>,
    since: Instant,
    loading: Option<Task<()>>,
    clip: Option<Clip>,
    _dice: Task<()>,
}

/// What the pill says of its reaction now.
#[derive(Clone)]
struct Props {
    channel: Id,
    message: Id,
    name: String,
    count: u64,
    accent: [u8; 3],
    image: Option<Arc<Image>>,
    allowed: bool,
}

/// What is drawn this frame.
#[derive(Default)]
struct Drawn {
    frame: Option<Arc<RenderImage>>,
    shift: (f32, f32),
}

fn may_play(allowed: bool, focused: bool, visible: bool) -> bool {
    allowed && focused && visible
}

fn window_may_play(allowed: bool, window: &Window) -> bool {
    may_play(
        allowed && !motion::reduced(),
        window.is_window_active(),
        memory_release::window_effectively_visible(window),
    )
}

impl PillEffect {
    fn new(
        target: Target,
        playing: Rc<RefCell<Playing>>,
        props: Props,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            this.stop(cx);
            this.playing.borrow_mut().clear(&this.target);
        })
        .detach();
        // The first roll waits for the pill to be painted, which says whether it is in view.
        let dice = cx.spawn_in(window, async move |this, cx| {
            let mut wait = TICK;
            loop {
                cx.background_executor().timer(wait).await;
                wait = ROLL_EVERY;
                let done = this.update_in(cx, |this, window, cx| this.roll(window, cx));
                if done.unwrap_or(true) {
                    break;
                }
            }
        });
        Self {
            target,
            playing,
            owner: window.current_view(),
            props,
            in_view: Rc::default(),
            kind: None,
            since: Instant::now(),
            loading: None,
            clip: None,
            _dice: dice,
        }
    }

    /// Rolls the dice; says whether they won, which ends the rolling.
    fn roll(&mut self, window: &Window, cx: &mut App) -> bool {
        if !self.in_view.get() || !window_may_play(self.props.allowed, window) {
            return false;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let Props {
            channel,
            message,
            name,
            count,
            ..
        } = &self.props;
        if !rolls(now, *channel, *message, name, *count) {
            return false;
        }
        if self
            .playing
            .borrow_mut()
            .play(&self.target, Kind::Random, limit())
        {
            regions::wake_views(cx, &[self.owner]);
        }
        true
    }

    /// Lets go of what plays and of its pictures.
    fn stop(&mut self, cx: &mut App) {
        self.kind = None;
        self.loading = None;
        if let Some(clip) = self.clip.take() {
            retire(clip.frames.into_values().collect(), cx);
        }
    }

    /// Starts reading the pill's file.
    fn start(&mut self, pixels: u32, cx: &mut Context<Self>) {
        let Some(image) = self.props.image.clone() else {
            return;
        };
        let index = file_of(self.props.channel, self.props.message, &self.props.name);
        let accent = self.props.accent;
        self.loading = Some(cx.spawn(async move |this, cx| {
            let source = cx
                .background_executor()
                .spawn(async move {
                    let json = document(index, accent, &emoji_picture(image.bytes())?)?;
                    lottie::Source::parse(json.as_bytes())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                match source {
                    Some(source) => this.clip = Some(Clip::new(source, pixels)),
                    None => this.playing.borrow_mut().clear(&this.target),
                }
                regions::wake_views(cx, &[this.owner]);
            });
        }));
    }

    /// Asks for the frames after `position` that are not drawn yet.
    fn draw_ahead(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(clip) = &mut self.clip else { return };
        if clip.drawing.is_some() {
            return;
        }
        let missing = clip.missing(position);
        if missing.is_empty() {
            return;
        }
        let (source, pixels) = (clip.source.clone(), clip.pixels);
        clip.drawing = Some(cx.spawn(async move |this, cx| {
            let frames: Vec<_> = cx
                .background_executor()
                .spawn(async move {
                    source
                        .render_many(&missing, pixels)
                        .into_iter()
                        .map(|(index, frame)| (index, frame.map(profile_effects::render_image)))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(clip) = &mut this.clip else { return };
                clip.drawing = None;
                if frames.iter().any(|(_, frame)| frame.is_none()) {
                    // A file that cannot be drawn is not tried again.
                    this.playing.borrow_mut().clear(&this.target);
                }
                for (index, frame) in frames {
                    clip.frames.extend(frame.map(|frame| (index, frame)));
                }
                if clip.started.is_none() {
                    clip.started = Some(Instant::now());
                    regions::wake_views(cx, &[this.owner]);
                }
            });
        }));
    }

    /// Brings the effect to now and says what the pill draws of it.
    fn advance(&mut self, window: &Window, cx: &mut Context<Self>) -> Drawn {
        let wanted = self.playing.borrow().kind(&self.target);
        if wanted.is_some() && !window_may_play(self.props.allowed, window) {
            self.playing.borrow_mut().clear(&self.target);
            self.stop(cx);
            return Drawn::default();
        }
        if wanted != self.kind {
            self.stop(cx);
            self.kind = wanted;
            self.since = Instant::now();
        }
        if wanted.is_none() {
            return Drawn::default();
        }
        // The emoji's picture may still be on its way.
        if self.loading.is_none() && self.clip.is_none() {
            self.start((SIZE * window.scale_factor()).round().max(1.) as u32, cx);
        }
        let now = Instant::now();
        let mut frame = None;
        if let Some(clip) = &mut self.clip {
            let Some(position) = clip.position(now) else {
                self.playing.borrow_mut().clear(&self.target);
                self.stop(cx);
                return Drawn::default();
            };
            let shown = clip.frames.range(..=position).next_back();
            if let Some((shown, picture)) = shown.map(|(at, picture)| (*at, picture.clone())) {
                frame = Some(picture);
                let kept = clip.frames.split_off(&shown);
                retire(std::mem::replace(&mut clip.frames, kept).into_values().collect(), cx);
            }
            if clip.started.is_none() || self.in_view.get() {
                self.draw_ahead(position, cx);
            }
        }
        let shift = shake(now.saturating_duration_since(self.since));
        let moves = shift.is_some() || self.loading.is_some() || self.clip.is_some();
        if moves && self.in_view.get() {
            super::name_styles::schedule_name_style_tick(self.owner, cx);
        }
        Drawn {
            frame,
            shift: shift.unwrap_or_default(),
        }
    }
}

/// Lets go of pictures the window may still show in the frame on screen.
fn retire(pictures: Vec<Arc<RenderImage>>, cx: &mut App) {
    if !pictures.is_empty() {
        cx.defer(move |cx| {
            for picture in pictures {
                cx.drop_image(picture, None);
            }
        });
    }
}

/// A super reaction's pill with its effect.
#[derive(IntoElement)]
struct Pill {
    target: Target,
    playing: Rc<RefCell<Playing>>,
    props: Props,
    hides_emoji: Rc<Cell<bool>>,
    child: AnyElement,
}

impl RenderOnce for Pill {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = gpui::SharedString::from(format!("burst-{}", self.target.pill));
        let (target, playing, props) = (self.target, self.playing, self.props);
        let first = props.clone();
        let state: Entity<PillEffect> = window.use_keyed_state(key, cx, move |window, cx| {
            PillEffect::new(target, playing, first, window, cx)
        });
        let owner = window.current_view();
        let (drawn, in_view) = state.update(cx, |state, cx| {
            state.props = props;
            state.owner = owner;
            (state.advance(window, cx), state.in_view.clone())
        });
        self.hides_emoji.set(drawn.frame.is_some());
        div()
            .relative()
            .flex_none()
            .left(px(drawn.shift.0))
            .top(px(drawn.shift.1))
            .debug_selector(|| "burst-pill".to_owned())
            .child(self.child)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let shown = bounds.intersect(&window.content_mask().bounds);
                        let now = shown.size.width > px(0.) && shown.size.height > px(0.);
                        if now && !in_view.replace(now) {
                            // A pill that comes back into view goes on with its effect.
                            window.on_next_frame(move |_, cx| regions::wake_views(cx, &[owner]));
                        }
                        in_view.set(now);
                        // `z-index: 1`: over the messages around it, inside the list.
                        if let Some(frame) = drawn.frame {
                            let mut effect = img(frame).size(px(SIZE)).into_any_element();
                            effect.layout_as_root(
                                gpui::size(px(SIZE), px(SIZE)).map(gpui::AvailableSpace::Definite),
                                window,
                                cx,
                            );
                            let origin = bounds.origin
                                + point(px(CENTRE.0 - SIZE / 2.), px(CENTRE.1 - SIZE / 2.));
                            window.defer_draw(effect, origin, 0, Some(window.content_mask()));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// The pill's emoji, not drawn while the effect draws it (`.hideEmoji_UNkajC`).
#[derive(IntoElement)]
struct Emoji {
    hidden: Rc<Cell<bool>>,
    child: AnyElement,
}

impl RenderOnce for Emoji {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .flex_none()
            .when(self.hidden.get(), |this| this.opacity(0.))
            .child(self.child)
    }
}

/// The two parts of a super reaction's pill that its effect changes.
pub(super) struct Effect {
    hides_emoji: Rc<Cell<bool>>,
    target: Target,
    playing: Rc<RefCell<Playing>>,
    props: Props,
}

impl Effect {
    pub(super) fn target(&self) -> Target {
        self.target.clone()
    }

    pub(super) fn emoji(&self, emoji: AnyElement) -> AnyElement {
        Emoji {
            hidden: self.hides_emoji.clone(),
            child: emoji,
        }
        .into_any_element()
    }

    pub(super) fn pill(self, pill: AnyElement) -> AnyElement {
        Pill {
            target: self.target,
            playing: self.playing,
            props: self.props,
            hides_emoji: self.hides_emoji,
            child: pill,
        }
        .into_any_element()
    }
}

impl Root {
    /// The effect of `reaction`'s super reactions under `message`, whose pill draws `accent` and `image`.
    pub(super) fn burst_effect(
        &self,
        message: &dc_state::Message,
        reaction: &dc_state::Reaction,
        accent: [u8; 3],
        image: Option<Arc<Image>>,
    ) -> Effect {
        Effect {
            hides_emoji: Rc::default(),
            target: Target::new(
                message.channel_id,
                message.id,
                reaction.emoji_id,
                &reaction.name,
            ),
            playing: self.burst_playing.clone(),
            props: Props {
                channel: message.channel_id,
                message: message.id,
                name: reaction.name.clone(),
                count: reaction.burst_count,
                accent,
                image,
                allowed: self.pref_on("animate_emojis", true),
            },
        }
    }

    /// Module 30492 `eP`: the pointer reached a super reaction's pill.
    pub(super) fn burst_hovered(&self, target: &Target, cx: &mut Context<Self>) {
        if self.burst_plays(target, Kind::Hover) {
            cx.notify();
        }
    }

    /// Module 730276: a super reaction arrived. The original plays it for any channel; one that no chat shows is left out
    /// here, so it costs no redraw and does not play late when the channel opens.
    pub(super) fn burst_dispatch(&self, name: &str, data: &serde_json::Value, cx: &mut Context<Self>) {
        let id = |value: &serde_json::Value| value.as_str().and_then(|id| id.parse::<Id>().ok());
        let burst = data["burst"].as_bool().unwrap_or(false) || data["type"].as_u64() == Some(1);
        if name != "MESSAGE_REACTION_ADD" || !burst {
            return;
        }
        let (Some(channel), Some(message)) = (id(&data["channel_id"]), id(&data["message_id"])) else {
            return;
        };
        if !self.burst_channel_shown(channel) {
            return;
        }
        let emoji = &data["emoji"];
        let target = Target::new(
            channel,
            message,
            id(&emoji["id"]),
            emoji["name"].as_str().unwrap_or_default(),
        );
        if self.burst_plays(&target, Kind::External) {
            cx.notify();
        }
    }

    fn burst_channel_shown(&self, channel: Id) -> bool {
        self.active_translation_channels()
            .is_some_and(|shown| shown.contains(&Some(channel)))
            || super::plugin_hooks::sidebar_chat::active_sidebar_channel()
                .is_some_and(|(_, shown)| shown == channel)
    }

    fn burst_plays(&self, target: &Target, kind: Kind) -> bool {
        self.pref_on("animate_emojis", true)
            && !motion::reduced()
            && self.burst_playing.borrow_mut().play(target, kind, limit())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(channel: Id, message: Id) -> Target {
        Target::new(channel, message, None, "\u{1f525}")
    }

    fn square(color: [u8; 4], width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_pixel(width, height, image::Rgba(color))
    }

    /// The values are those of the functions of modules 297494 and 998304.
    #[test]
    fn the_hash_and_the_two_colours_are_the_clients() {
        assert_eq!(hash(""), 0);
        assert_eq!(hash("abc"), 96354);
        assert_eq!(
            hash("a long string that wraps the shift many times over"),
            234927556
        );
        assert_eq!(
            hash("20000000000000000103000000000000000000\u{1f525}"),
            7742236150
        );
        assert_eq!(
            file_of(2000000000000000010, 3000000000000000000, "\u{1f525}"),
            10
        );
        for (from, to) in [
            ([255, 77, 141], [[77, 142, 255], [142, 255, 77]]),
            ([122, 92, 255], [[92, 255, 122], [255, 122, 92]]),
            ([255, 255, 255], [[122, 122, 184], [122, 184, 122]]),
            ([10, 10, 10], [[34, 34, 63], [34, 63, 34]]),
            ([0, 200, 30], [[200, 30, 0], [30, 0, 200]]),
            ([128, 128, 128], [[90, 90, 166], [90, 166, 90]]),
            ([255, 122, 0], [[123, 0, 255], [0, 255, 123]]),
        ] {
            assert_eq!(two_colors(from), to, "{from:?}");
        }
    }

    #[test]
    fn a_colour_replaces_the_files_red_and_blue() {
        assert_eq!(
            recolor(
                r#"{"k":[1,0,0,1]},{"k":[0,0,1,1]},{"k":[0,1,0,1]}"#,
                [255, 122, 0]
            ),
            format!(
                r#"{{"k":[{},0,1,1]}},{{"k":[0,1,{},1]}},{{"k":[0,1,0,1]}}"#,
                123. / 255.,
                123. / 255.
            )
        );
    }

    #[test]
    fn five_effects_of_a_kind_play_in_a_channel() {
        let mut playing = Playing::default();
        for message in 0..5 {
            assert!(playing.play(&target(1, message), Kind::Hover, LIMIT));
        }
        assert!(!playing.play(&target(1, 5), Kind::Hover, LIMIT));
        // Another kind and another channel have their own five.
        assert!(playing.play(&target(1, 5), Kind::Random, LIMIT));
        assert!(playing.play(&target(2, 5), Kind::Hover, LIMIT));
        // The plugin's number takes the place of the client's.
        assert!(playing.play(&target(1, 6), Kind::Hover, 20));
        assert!(!playing.play(&target(3, 1), Kind::Hover, 0));
        playing.clear(&target(1, 0));
        assert_eq!(playing.kind(&target(1, 0)), None);
    }

    #[test]
    fn an_arrived_reaction_takes_over_and_makes_room() {
        let mut playing = Playing::default();
        assert!(playing.play(&target(1, 0), Kind::Hover, LIMIT));
        assert!(
            !playing.play(&target(1, 0), Kind::Hover, LIMIT),
            "the pointer does not start a playing effect again"
        );
        assert!(!playing.play(&target(1, 0), Kind::Random, LIMIT));
        assert!(playing.play(&target(1, 0), Kind::External, LIMIT));
        assert_eq!(playing.kind(&target(1, 0)), Some(Kind::External));
        for message in 1..6 {
            assert!(playing.play(&target(1, message), Kind::External, LIMIT));
        }
        assert_eq!(playing.kind(&target(1, 0)), None, "the oldest made room");
        assert_eq!(playing.count(1, Kind::External), LIMIT);
    }

    #[test]
    fn more_super_reactions_play_more_often() {
        let won = |count| {
            (0..1000u128)
                .filter(|now| rolls(1_700_000_000_000 + now, 1, 2, "blob", count))
                .count()
        };
        // `hash % 10 + min(count - 1, 4) > 7`: two rolls in ten for one, six in ten from five on.
        assert!((150..250).contains(&won(1)), "{}", won(1));
        assert!((550..650).contains(&won(5)), "{}", won(5));
        assert_eq!(won(5), won(500));
    }

    #[test]
    fn effects_need_the_setting_and_a_focused_window_in_view() {
        assert!(may_play(true, true, true));
        assert!(!may_play(false, true, true));
        assert!(!may_play(true, false, true));
        assert!(!may_play(true, true, false));
    }

    #[test]
    fn the_pill_shakes_for_half_a_second() {
        assert_eq!(shake(Duration::ZERO), Some((1., 1.)));
        let (x, y) = shake(Duration::from_millis(100)).unwrap();
        assert!((x + 2.).abs() < 0.01 && y.abs() < 0.01, "{x} {y}");
        assert_eq!(shake(Duration::from_millis(500)), None);
    }

    /// Every file is drawn with the emoji in it, and with neither pure red nor pure blue left.
    #[test]
    fn every_file_draws_the_emoji() {
        for index in 0..FILES.len() {
            let json = document(index, [255, 122, 0], &square([3, 250, 7, 255], 64, 64)).unwrap();
            assert!(!json.contains("[1,0,0,") && !json.contains("[0,0,1,"));
            let source = lottie::Source::parse(json.as_bytes()).unwrap();
            assert_eq!(source.frame_rate(), 60.);
            let drawn = (0..source.frame_count()).step_by(20).any(|frame| {
                let picture = source.render(frame, 150).expect("a frame");
                assert_eq!(picture.dimensions(), (150, 150));
                picture
                    .pixels()
                    .filter(|pixel| pixel.0 == [3, 250, 7, 255])
                    .count()
                    > 50
            });
            assert!(drawn, "file {index} never shows the emoji");
        }
    }

    #[test]
    fn a_wide_emoji_keeps_its_shape() {
        let json = document(0, [255, 122, 0], &square([3, 250, 7, 255], 64, 32)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        let picture = &json["assets"][0];
        assert_eq!((&picture["w"], &picture["h"]), (&128.into(), &64.into()));
        // Its layer turns around the middle of the picture.
        let layers = json["assets"].as_array().unwrap().iter();
        let layer = layers
            .filter_map(|asset| asset["layers"].as_array())
            .flatten()
            .find(|layer| layer["refId"] == picture["id"])
            .unwrap();
        assert_eq!(layer["ks"]["a"]["k"], serde_json::json!([64, 32, 0]));
    }

    #[test]
    fn a_standard_emoji_is_drawn_from_its_svg() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36"><path fill="#ff0000" d="M0 0h36v36H0z"/></svg>"##;
        let picture = emoji_picture(svg).unwrap();
        assert_eq!(picture.dimensions(), (128, 128));
        assert_eq!(picture.get_pixel(64, 64).0, [255, 0, 0, 255]);
        assert!(emoji_picture(b"neither").is_none());
    }

    #[test]
    fn the_frames_around_the_clock_are_drawn_in_batches() {
        let json = document(0, [255, 122, 0], &square([3, 250, 7, 255], 64, 64)).unwrap();
        let mut clip = Clip::new(lottie::Source::parse(json.as_bytes()).unwrap(), 150);
        assert_eq!(clip.step, 2, "a 60 fps file on a 33 ms clock");
        let start = Instant::now();
        assert_eq!(clip.position(start), Some(0), "the clock waits for the first frames");
        assert_eq!(clip.missing(0), [0, 2, 4, 6]);
        clip.started = Some(start);
        assert_eq!(clip.position(start + Duration::from_millis(50)), Some(2));
        let end = clip.source.frame_count();
        assert_eq!(clip.missing(end - 1).len(), 1);
        assert_eq!(clip.position(start + Duration::from_secs(5)), None);
    }

    /// `cargo test -p gravecord burst_effects::tests::frame_cost -- --ignored --nocapture` prints what a frame of each
    /// file costs.
    #[test]
    #[ignore]
    fn frame_cost() {
        for index in 0..FILES.len() {
            let json = document(index, [255, 122, 0], &square([3, 250, 7, 255], 64, 64)).unwrap();
            let source = lottie::Source::parse(json.as_bytes()).unwrap();
            let frames: Vec<usize> = (0..source.frame_count()).step_by(2).collect();
            let started = Instant::now();
            for batch in frames.chunks(BATCH) {
                source.render_many(batch, 150);
            }
            println!(
                "{index}: {:?} a frame of {}",
                started.elapsed() / frames.len() as u32,
                json.len()
            );
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::{Update, request_channel};
    use gpui::{Modifiers, TestAppContext, VisualTestContext, size};
    use serde_json::json;

    const CHANNEL: Id = 50001;
    const MESSAGE: Id = 1440000000000000001;

    /// A super reaction in an open DM: the pointer starts its effect, an arriving one starts it too, and a window
    /// without focus ends it.
    #[test]
    fn the_pointer_and_an_arriving_super_reaction_start_the_effect() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = TestAppContext::single();
                effect_starts(&mut app);
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn effect_starts(cx: &mut TestAppContext) {
        motion::force_reduced(Some(false));
        motion::freeze(Some(1000.));
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let window = cx.open_window(size(px(1280.), px(900.)), |_, cx| {
            Root::new(requests, updates, cx)
        });
        let root = window.entity(cx).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let cx = &mut cx;
        let author = json!({"id": "700", "username": "ann", "discriminator": "0"});
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "me", "discriminator": "0"},
                    "guilds": [],
                    "private_channels": [
                        {"id": CHANNEL.to_string(), "type": 1, "recipients": [author.clone()]},
                    ],
                }),
            );
            root.ready = true;
            root.select_home(Some(CHANNEL));
            let page = Update::Messages {
                channel: CHANNEL,
                page: json!([]),
                started_ms: 0,
            };
            root.update(page, cx);
            let message = Update::Dispatch {
                name: "MESSAGE_CREATE".into(),
                data: json!({
                    "id": MESSAGE.to_string(), "channel_id": CHANNEL.to_string(), "content": "hi", "type": 0,
                    "timestamp": "2026-12-18T00:00:00+00:00", "author": author,
                }),
            };
            root.update(message, cx);
            let picture = crate::clipboard_image::png(&RgbaImage::new(8, 8)).unwrap();
            root.images.insert(
                "emoji:\u{1f525}".to_owned(),
                Arc::new(Image::from_bytes(gpui::ImageFormat::Png, picture)),
            );
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let target = target_of_the_fire();
        let kind = |cx: &mut VisualTestContext| {
            root.read_with(cx, |root, _| root.burst_playing.borrow().kind(&target))
        };
        assert_eq!(kind(cx), None);
        let arrive_in = |channel: Id, kind: u64| Update::Dispatch {
            name: "MESSAGE_REACTION_ADD".into(),
            data: json!({
                "user_id": "700", "channel_id": channel.to_string(), "message_id": MESSAGE.to_string(),
                "emoji": {"id": null, "name": "\u{1f525}"}, "type": kind, "burst": kind == 1,
                "burst_colors": ["#ff7a00"],
            }),
        };
        let arrive = |kind| arrive_in(CHANNEL, kind);
        root.update(cx, |root, cx| root.update(arrive_in(CHANNEL + 1, 1), cx));
        root.read_with(cx, |root, _| {
            assert!(
                root.burst_playing.borrow().0.is_empty(),
                "a chat that is not open plays nothing"
            );
        });
        root.update(cx, |root, cx| root.update(arrive(0), cx));
        assert_eq!(kind(cx), None, "a plain reaction plays nothing");
        root.update(cx, |root, cx| root.update(arrive(1), cx));
        assert_eq!(kind(cx), Some(Kind::External));
        root.update(cx, |root, _| root.burst_playing.borrow_mut().clear(&target));
        // The pill has come in.
        for now in [5000., 9000.] {
            motion::freeze(Some(now));
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let pill = cx.debug_bounds("burst-pill").expect("the pill is drawn");
        cx.simulate_mouse_move(pill.center(), None, Modifiers::default());
        assert_eq!(kind(cx), Some(Kind::Hover));
        cx.deactivate_window();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(kind(cx), None, "a window without focus plays nothing");
    }

    fn target_of_the_fire() -> Target {
        Target::new(CHANNEL, MESSAGE, None, "\u{1f525}")
    }
}
