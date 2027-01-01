//! The video picture-in-picture window: the call's video in a small window over the app while another channel is on
//! screen.
//!
//! - When (`Pc` of module 596339, the PiP manager): in a call that is not popped out, with a stream we watch or send
//!   or someone's camera on, while User Settings or another full layer is not open and the selected channel is not
//!   the call's own.
//! - Who (`getSpeaker` of module 94247, `VideoSpeakerStore`): the focused tile, else the stream we watch or send,
//!   else the camera of whoever speaks, else the first camera of someone else, else our own.
//! - The window (module 806911 on the frame of module 271195, CSS of module 967481): 320 by 180 (`fG` of module
//!   806931, 16:9) on `--primary-800`, 80px from the right and 132px from the bottom of the window (`I` of module
//!   457864, the default `BOTTOM_RIGHT`), its corners 8px. Over the picture, the controls on a black gradient (black,
//!   clear from 30% to 60%, black): the back arrow and the channel's name (Open in Theater: back to the call's
//!   channel; so does a double click), the switcher between watched streams (module 6155: "Switch to {username}'s
//!   Stream" for every other stream, when there are two or more), and at the bottom the person's name (`body-md`)
//!   with, on the right 16px apart, a stream's viewers (the eye and their count, `stream_viewers.rs`), the stream's
//!   settings (our own stream), Pop Out, Stop Streaming or Stop Watching
//!   (a stream), or Disconnect (a camera). The controls fade out 1.8 seconds after the pointer stopped over the
//!   window (`idle_qOjco6`).
//! - Moved and resized as module 457864 does it: a press anywhere starts a drag once the pointer has gone over 3 px
//!   (the squared distance above 9); the window follows the pointer inside the app's window; on release the corner is
//!   the quarter the pointer would reach in 200 ms at its speed (`calculateDecayingPosition`), and the window docks
//!   there at the corner's edge offsets (`PICTURE_IN_PICTURE_MOVE`). The 20 px handle at the corner facing the
//!   window's middle (stylesheet 155819 `resizeHandle*`, 7 px outside the window) resizes it sideways, between 200 and
//!   980 px while held and snapped to 40 px (200 to 960) on release (`T`, `PICTURE_IN_PICTURE_RESIZE`), never wider
//!   than the window allows (`ensureWidth`). Corner and width are kept as `PictureInPictureStore` keeps them
//!   (`openPosition`, `pipWidths`).
//!
//! The running activity's window (`activity_host.rs`) is the same kind of window: [`PipWindowKind`] says which of the
//! two a place, a drag or a frame ([`Root::pip_frame`]) is for. They share the corner; only one shows at a time.

use super::lottie_icon::{self, Anim};
use super::tooltip::{Side, Tip};
use super::video_tiles::TileKind;
use super::{Root, avatar_source, color};
use crate::parity::Parity;
use dc_state::Id;
use dc_tokens::Theme;
use dc_voice::VideoSource;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, Rgba, SharedString, Window, deferred, div, img,
    prelude::*, px, rgba, svg,
};
use std::time::{Duration, Instant};

/// `.videoControls_qOjco6` carries `theme-dark` (module 271195), whatever the app's own theme is.
pub(super) fn dark(name: &str) -> Rgba {
    rgba(Theme::Dark.color(name))
}

pub(super) fn dark_icon(name: &str, size: f32, token: &str) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(dark(token))
}

/// `.controlIcon_K9Xq13` (module 693409 `A`, stylesheet 491899): bottom-right PiP icons read
/// `--interactive-text-default` and `--interactive-text-active` on hover inside `theme-dark`.
fn control_icon_color() -> Rgba {
    dark("--interactive-text-default")
}

fn control_icon_hover_color() -> Rgba {
    dark("--interactive-text-active")
}

fn popout_icon() -> gpui::Svg {
    control_icon("voice_view_popout")
}

pub(super) fn control_icon(name: &str) -> gpui::Svg {
    dark_icon(name, 24., "--interactive-text-default")
        .hover(|style| style.text_color(control_icon_hover_color()))
}

/// `fG[VIDEO]` (module 806931), the default width; the height is the 16:9 of `pictureInPictureVideo_qOjco6`.
const WIDTH: f32 = 320.;
/// `mn[VIDEO]` and `cF[VIDEO]` (module 806931): the resize limits.
const MIN_WIDTH: f32 = 200.;
const MAX_WIDTH: f32 = 960.;
/// `I` of module 457864: the edge offsets of the corners.
const TOP: f32 = 80.;
/// Origami spring constants for PiP follow (`PIP_DRAG_SPRING`) and corner docking (`PIP_DOCK_SPRING`).
pub(super) const PIP_DRAG_SPRING: super::motion::SpringConfig =
    super::motion::SpringConfig::new(375., 25.);
pub(super) const PIP_DOCK_SPRING: super::motion::SpringConfig =
    super::motion::SpringConfig::new(230.2, 22.);
const BOTTOM: f32 = 132.;
const LEFT: f32 = 80.;
const RIGHT: f32 = 80.;
/// `borderRadius_69M0s9`.
pub(super) const RADIUS: f32 = 8.;
/// `pipMode*_t1zeBE` (module 411801): the activity's window at its default width, and expanded.
const ACTIVITY_HEIGHT: f32 = 180.;
const ACTIVITY_TALL: f32 = 410.;
/// `resizeHandle_69M0s9`: 20 px, 7 px outside the window.
const HANDLE: f32 = 20.;
const HANDLE_OUT: f32 = 7.;
/// `timeout: 1800` of the idle wrapper, and the `2e3` of the activity's window (module 449571).
const IDLE: Duration = Duration::from_millis(1800);
const ACTIVITY_IDLE: Duration = Duration::from_millis(2000);
/// `persistKey` of `PictureInPictureStore` (module 334463).
pub(super) const STORE: &str = "PictureInPictureStore";

/// `CUs` of module 652215: where the window docks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl Corner {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Corner::TopLeft => "top-left",
            Corner::TopRight => "top-right",
            Corner::BottomLeft => "bottom-left",
            Corner::BottomRight => "bottom-right",
        }
    }

    pub(super) fn from_wire(value: &str) -> Option<Self> {
        Some(match value {
            "top-left" => Corner::TopLeft,
            "top-right" => Corner::TopRight,
            "bottom-left" => Corner::BottomLeft,
            "bottom-right" => Corner::BottomRight,
            _ => return None,
        })
    }

    pub(super) fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    pub(super) fn top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }
}

/// `T` of module 457864: a width snapped to 40 px inside the limits.
pub(super) fn snap_width(width: f32) -> f32 {
    ((width / 40.).round() * 40.).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// `ensureWidth`: the widest the window may be in an app window `max_x` wide.
pub(super) fn widest(max_x: f32) -> f32 {
    snap_width(max_x - (LEFT + RIGHT))
}

/// `getPosition`: the window's top left corner docked at a corner of a `max_x` by `max_y` area.
pub(super) fn docked(corner: Corner, size: (f32, f32), max: (f32, f32)) -> (f32, f32) {
    let top = TOP.round();
    let bottom = (max.1 - BOTTOM - size.1).round();
    let left = LEFT.round();
    let right = (max.0 - RIGHT - size.0).round();
    match corner {
        Corner::TopLeft => (left, top),
        Corner::BottomLeft => (left, bottom),
        Corner::TopRight => (right, top),
        Corner::BottomRight => (right, bottom),
    }
}

/// `translate` of the draggable: the window kept inside the area.
pub(super) fn kept_inside(at: (f32, f32), size: (f32, f32), max: (f32, f32)) -> (f32, f32) {
    let x = if at.0 < 0. {
        0.
    } else if at.0 > max.0 - size.0 {
        max.0 - size.0
    } else {
        at.0
    };
    let y = if at.1 < 0. {
        0.
    } else if at.1 > max.1 - size.1 {
        max.1 - size.1
    } else {
        at.1
    };
    (x, y)
}

/// `handleDragEnd`: the corner of the quarter the pointer reaches in 200 ms at its speed (px per ms).
pub(super) fn settle(release: (f32, f32), velocity: (f32, f32), max: (f32, f32)) -> Corner {
    let x = release.0 + 200. * velocity.0;
    let y = release.1 + 200. * velocity.1;
    match (y <= max.1 / 2., x <= max.0 / 2.) {
        (true, true) => Corner::TopLeft,
        (true, false) => Corner::TopRight,
        (false, true) => Corner::BottomLeft,
        (false, false) => Corner::BottomRight,
    }
}

/// The width while the handle is held (module 761929 with `maxDimension: maxWidth + 20`): a right corner's handle is
/// on the window's left, so moving left widens it.
pub(super) fn resized(corner: Corner, start_width: f32, start_x: f32, x: f32) -> f32 {
    let delta = if corner.right() {
        start_x - x
    } else {
        x - start_x
    };
    (start_width + delta).clamp(MIN_WIDTH, MAX_WIDTH + 20.)
}

/// A press on the window, until it is let go.
#[derive(Clone, Copy, Debug)]
pub(super) struct Drag {
    start: (f32, f32),
    /// The pointer's offset from the window's corner.
    offset: (f32, f32),
    /// Where the window is drawn while dragged.
    pub(super) at: (f32, f32),
    /// Past the 3 px threshold.
    pub(super) dragging: bool,
    last: (f32, f32, Instant),
    pub(super) velocity: (f32, f32),
}

impl Drag {
    /// A press at `pointer` on a window whose top left corner is `at`.
    pub(super) fn new(pointer: (f32, f32), at: (f32, f32)) -> Self {
        Self {
            start: pointer,
            offset: (pointer.0 - at.0, pointer.1 - at.1),
            at,
            dragging: false,
            last: (pointer.0, pointer.1, Instant::now()),
            velocity: (0., 0.),
        }
    }

    /// A move with the button held: past 3 px the window follows the pointer. Whether it is dragged now.
    pub(super) fn follow(
        &mut self,
        pointer: (f32, f32),
        size: (f32, f32),
        max: (f32, f32),
    ) -> bool {
        let distance = (pointer.0 - self.start.0).powi(2) + (pointer.1 - self.start.1).powi(2);
        if !self.dragging && distance > 9. {
            self.dragging = true;
            self.velocity = (0., 0.);
            self.last = (pointer.0, pointer.1, Instant::now());
        }
        if !self.dragging {
            return false;
        }
        // `handleDrag`: the speed between two moves, in px per ms.
        let now = Instant::now();
        let elapsed = now.duration_since(self.last.2).as_secs_f32() * 1000.;
        if elapsed > 0. {
            self.velocity = (
                (pointer.0 - self.last.0) / elapsed,
                (pointer.1 - self.last.1) / elapsed,
            );
            self.last = (pointer.0, pointer.1, now);
        }
        self.at = kept_inside(
            (pointer.0 - self.offset.0, pointer.1 - self.offset.1),
            size,
            max,
        );
        true
    }
}

/// The resize handle held.
#[derive(Clone, Copy, Debug)]
struct Resize {
    start_x: f32,
    start_width: f32,
    width: f32,
}

/// Which PiP window is selected when both Video and Activity PiP exist (`PictureInPictureStore`, module 31728 `mf` / 6155).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PipWindowKind {
    #[default]
    Video,
    Activity,
}

impl PipWindowKind {
    fn id(self) -> &'static str {
        match self {
            PipWindowKind::Video => "video-pip",
            PipWindowKind::Activity => "activity-pip",
        }
    }

    /// How long the controls stay after the pointer stopped.
    fn idle_after(self) -> Duration {
        match self {
            PipWindowKind::Video => IDLE,
            PipWindowKind::Activity => ACTIVITY_IDLE,
        }
    }

    /// The key of its width in `pipWidths`: the official activity window keeps none.
    fn width_key(self) -> &'static str {
        match self {
            PipWindowKind::Video => "0",
            PipWindowKind::Activity => "activity",
        }
    }
}

/// The activity window's height at `width`: 320 by 180, or 320 by 410 expanded as far as the app's window has room
/// between the edge offsets.
pub(super) fn activity_height(width: f32, tall: bool, max_y: f32) -> f32 {
    let short = (width * ACTIVITY_HEIGHT / WIDTH).round();
    if tall {
        (width * ACTIVITY_TALL / WIDTH)
            .round()
            .min(max_y - TOP - BOTTOM)
            .max(short)
    } else {
        short
    }
}

/// A floating window as [`Root::pip_frame`] draws it.
pub(super) struct PipFrame {
    pub(super) kind: PipWindowKind,
    /// Left, top, width and height ([`Root::pip_drawn`]).
    pub(super) rect: (f32, f32, f32, f32),
    /// How far the card reaches above the window (the activity's open header).
    pub(super) lift: f32,
    pub(super) inside: Vec<AnyElement>,
    /// Drawn over the window and over what catches a drag, in the app window's coordinates.
    pub(super) over: Vec<AnyElement>,
    pub(super) max: (f32, f32),
}

/// Target entry in the PiP window switcher menu (module 6155 `C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PipSwitchTarget<'a> {
    Activity(Option<&'a str>),
    GoLive,
    Stream(&'a str),
}

/// Label formatter for module 6155 `C` (`a9+V+V`, `8raC1P`, `ng/Kwl`, `sqmFRg`).
pub(super) fn pip_switch_label(target: PipSwitchTarget<'_>) -> String {
    match target {
        PipSwitchTarget::Activity(Some(name)) if !name.is_empty() => {
            dc_intl::format("a9+V+V", &[("activityName", name.into())])
        }
        PipSwitchTarget::Activity(_) => dc_intl::t("8raC1P").to_owned(),
        PipSwitchTarget::GoLive => dc_intl::t("ng/Kwl").to_owned(),
        PipSwitchTarget::Stream(username) => {
            dc_intl::format("sqmFRg", &[("username", username.into())])
        }
    }
}

/// The window's state between frames.
#[derive(Default)]
pub(super) struct VideoPip {
    /// When the pointer last moved over the window.
    moved: Option<Instant>,
    /// The switcher menu of module 6155 is open.
    pub(super) switcher: bool,
    /// Selected PiP window kind when both Video and Activity PiP exist (`PictureInPictureStore`).
    pub(super) selected: PipWindowKind,
    /// An idle check is waiting.
    idle_check: bool,
    /// `openPosition` and the width of each kind of window, read from storage the first time.
    place: std::cell::Cell<Option<(Corner, [f32; 2])>>,
    /// Last rendered top-left corner so mid-flight re-grabs never jump.
    drawn_at: std::cell::Cell<Option<(f32, f32)>>,
    drag: Option<Drag>,
    resize: Option<Resize>,
    /// The pointer is over the activity window's header, and over the resize handle.
    pub(super) over_header: bool,
    over_handle: bool,
}

/// What the window shows (`participantOnScreen`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OnScreen {
    Stream(Id),
    Camera(Id),
}

/// `getSpeaker` of module 94247 over plain facts: the focused tile when it has video, else a stream (`getLastActiveStream`),
/// else whoever of the cameras of others speaks, else the first camera of someone else, else ourselves.
pub(super) fn speaker(
    focused: Option<(Id, TileKind)>,
    streams: &[Id],
    cameras: &[Id],
    speaking: impl Fn(Id) -> bool,
    me: Id,
) -> OnScreen {
    match focused {
        Some((owner, TileKind::Stream)) if streams.contains(&owner) => {
            return OnScreen::Stream(owner);
        }
        Some((user, TileKind::User)) if cameras.contains(&user) => return OnScreen::Camera(user),
        _ => {}
    }
    if let Some(owner) = streams.first() {
        return OnScreen::Stream(*owner);
    }
    let others: Vec<Id> = cameras.iter().copied().filter(|user| *user != me).collect();
    if let Some(user) = others.iter().find(|user| speaking(**user)) {
        return OnScreen::Camera(*user);
    }
    OnScreen::Camera(others.first().copied().unwrap_or(me))
}

impl Root {
    /// The call's channel when the window shows (`Pc`), with the streams and cameras it can show.
    fn video_pip_sources(&self) -> Option<(Id, Id, Vec<Id>, Vec<Id>)> {
        let call = self.call.as_ref()?;
        if !call.connected || self.call_popped_out() {
            return None;
        }
        // A full layer hides it, as does the call's own channel on screen.
        if self.pip_under_layer() || self.channel == Some(call.channel) {
            return None;
        }
        let streams: Vec<Id> = self.video.held_owners();
        let cameras: Vec<Id> = self
            .stores
            .voice_members(call.guild, call.channel)
            .into_iter()
            .filter(|state| state.self_video && !super::call_menus::video_disabled(state.user_id))
            .map(|state| state.user_id)
            .collect();
        if streams.is_empty() && cameras.is_empty() {
            return None;
        }
        Some((call.guild, call.channel, streams, cameras))
    }

    /// `m5.hasLayers()`: a full layer of the app is open, which hides the floating windows.
    pub(super) fn pip_under_layer(&self) -> bool {
        self.settings.is_some()
            || self.profile_editor.is_some()
            || self.server_settings.is_some()
            || self.channel_settings.is_some()
    }

    /// Whether an embedded Activity PiP window is active alongside video.
    pub(super) fn activity_pip_available(&self) -> bool {
        self.activities.pip && self.activities.running.is_some()
    }

    /// Whether the window is up (for the activity window, which gives way to it unless switched, and the harness).
    pub(super) fn video_pip_shown(&self) -> bool {
        self.video_pip_sources().is_some()
            && !(self.activity_pip_available()
                && self.video_pip.selected == PipWindowKind::Activity)
    }

    pub(super) fn pip_idle(&self, kind: PipWindowKind) -> bool {
        self.video_pip
            .moved
            .is_none_or(|moved| moved.elapsed() >= kind.idle_after())
    }

    /// The pointer moved over the window: the controls show, and fade [`PipWindowKind::idle_after`] later.
    fn pip_moved(&mut self, kind: PipWindowKind, cx: &mut Context<Self>) {
        let was_idle = self.pip_idle(kind);
        self.video_pip.moved = Some(Instant::now());
        if !self.video_pip.idle_check {
            self.video_pip.idle_check = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(kind.idle_after()).await;
                    let again = this
                        .update(cx, |this, cx| {
                            let waiting = !this.pip_idle(kind);
                            if !waiting {
                                this.video_pip.idle_check = false;
                                // Module 6155 `C`: closes the switcher menu when idle becomes true.
                                this.video_pip.switcher = false;
                            }
                            cx.notify();
                            waiting
                        })
                        .unwrap_or(false);
                    if !again {
                        break;
                    }
                }
            })
            .detach();
        }
        if was_idle {
            cx.notify();
        }
    }

    /// `openPosition` and the widths of `PictureInPictureStore` (the defaults when nothing is stored), read once: from
    /// then on only a drag or a resize of this window changes them.
    fn pip_places(&self) -> (Corner, [f32; 2]) {
        if let Some(place) = self.video_pip.place.get() {
            return place;
        }
        let stored = crate::storage::get(STORE).unwrap_or(serde_json::Value::Null);
        let corner = stored["openPosition"]
            .as_str()
            .and_then(Corner::from_wire)
            .unwrap_or_default();
        let width = |kind: PipWindowKind| {
            stored["pipWidths"][kind.width_key()]
                .as_f64()
                .map_or(WIDTH, |w| w as f32)
        };
        let place = (
            corner,
            [width(PipWindowKind::Video), width(PipWindowKind::Activity)],
        );
        self.video_pip.place.set(Some(place));
        place
    }

    fn pip_place(&self, kind: PipWindowKind) -> (Corner, f32) {
        let (corner, widths) = self.pip_places();
        (corner, widths[kind as usize])
    }

    fn pip_store(&mut self, kind: PipWindowKind, corner: Corner, width: f32) {
        let (_, mut widths) = self.pip_places();
        widths[kind as usize] = width;
        self.video_pip.place.set(Some((corner, widths)));
        let stored = crate::storage::get(STORE).unwrap_or(serde_json::Value::Null);
        let camera = stored["pipWidths"]["1"].as_f64().unwrap_or(160.);
        crate::storage::set(
            STORE,
            serde_json::json!({
                "openPosition": corner.wire(),
                "pipWidths": {
                    (PipWindowKind::Video.width_key()): widths[0],
                    "1": camera,
                    (PipWindowKind::Activity.width_key()): widths[1],
                },
            }),
        );
    }

    fn pip_height(&self, kind: PipWindowKind, width: f32, max_y: f32) -> f32 {
        match kind {
            PipWindowKind::Video => (width * 9. / 16.).round(),
            PipWindowKind::Activity => activity_height(width, self.activities.pip_tall, max_y),
        }
    }

    /// The window's size and top left corner in an app window of `max`.
    pub(super) fn pip_rect(
        &self,
        kind: PipWindowKind,
        max: (f32, f32),
    ) -> ((f32, f32), (f32, f32)) {
        let (corner, stored) = self.pip_place(kind);
        let width = match self.video_pip.resize {
            Some(resize) => resize.width,
            None => stored.min(widest(max.0)),
        };
        let size = (width, self.pip_height(kind, width, max.1));
        let at = match self.video_pip.drag.filter(|drag| drag.dragging) {
            Some(drag) => drag.at,
            None => docked(corner, size, max),
        };
        (size, at)
    }

    /// Where the window is drawn this frame (left, top, width, height): its size on the way to a new one, its corner
    /// on the springs of a drag and of the docking after it.
    pub(super) fn pip_drawn(&self, kind: PipWindowKind, max: (f32, f32)) -> (f32, f32, f32, f32) {
        let ((target_width, target_height), _) = self.pip_rect(kind, max);
        let id = kind.id();
        let (width, height) = if self.video_pip.resize.is_some() {
            (target_width, target_height)
        } else {
            let css = super::motion::css(200., super::motion::Ease::EaseInOut).full_motion();
            let width = super::motion::value(super::motion::key(&(id, "width")), target_width, css);
            let height = match kind {
                PipWindowKind::Video => (width * 9. / 16.).round(),
                PipWindowKind::Activity => {
                    super::motion::value(super::motion::key(&(id, "height")), target_height, css)
                        .round()
                }
            };
            (width, height)
        };
        let (corner, _) = self.pip_place(kind);
        let docked_at = docked(corner, (width, height), max);
        let (target_at, spring) = match self.video_pip.drag.filter(|drag| drag.dragging) {
            Some(drag) => (drag.at, PIP_DRAG_SPRING),
            None => (docked_at, PIP_DOCK_SPRING),
        };
        let x = super::motion::spring_from(
            super::motion::key(&(id, "x")),
            docked_at.0,
            target_at.0,
            spring,
        );
        let y = super::motion::spring_from(
            super::motion::key(&(id, "y")),
            docked_at.1,
            target_at.1,
            spring,
        );
        self.video_pip.drawn_at.set(Some((x, y)));
        (x, y, width, height)
    }

    /// A press on the window or its resize handle is held.
    pub(super) fn pip_held(&self) -> bool {
        self.video_pip.resize.is_some() || self.video_pip.drag.is_some()
    }

    /// The pointer is on what opens the activity window's header. The page is a window of its own: a pointer that
    /// went onto it left this one without a last move, which `is_window_hovered` tells.
    pub(super) fn pip_pointed(&self, window: &Window) -> bool {
        (self.video_pip.over_header || self.video_pip.over_handle) && window.is_window_hovered()
    }

    /// The press on the window (`handleMouseDown` with `dragAnywhere`).
    fn pip_press(&mut self, kind: PipWindowKind, pointer: (f32, f32), max: (f32, f32)) {
        let (_, rect_at) = self.pip_rect(kind, max);
        let at = self.video_pip.drawn_at.get().unwrap_or(rect_at);
        self.video_pip.drag = Some(Drag::new(pointer, at));
    }

    /// A move with the button held: the drag starts past 3 px, then the window follows; the handle resizes.
    fn pip_drag_to(&mut self, kind: PipWindowKind, pointer: (f32, f32), max: (f32, f32)) -> bool {
        let (corner, _) = self.pip_place(kind);
        if let Some(resize) = self.video_pip.resize.as_mut() {
            resize.width = resized(corner, resize.start_width, resize.start_x, pointer.0);
            return true;
        }
        let (size, _) = self.pip_rect(kind, max);
        let headed = kind == PipWindowKind::Activity && self.activity_pip_interactive();
        let Some(drag) = self.video_pip.drag.as_mut() else {
            return false;
        };
        let dragging = drag.follow(pointer, size, max);
        if headed {
            // The open header stays inside the app's window too.
            drag.at.1 = drag.at.1.max(super::activity_host::HEADER_LIFT);
        }
        dragging
    }

    /// The button let go: a drag docks at its corner, a resize snaps to 40 px.
    fn pip_release(&mut self, kind: PipWindowKind, pointer: (f32, f32), max: (f32, f32)) {
        let (corner, width) = self.pip_place(kind);
        if let Some(resize) = self.video_pip.resize.take() {
            let width = snap_width(resize.width).min(widest(max.0));
            self.pip_store(kind, corner, width);
            return;
        }
        if let Some(drag) = self.video_pip.drag.take()
            && drag.dragging
        {
            let next = settle(pointer, drag.velocity, max);
            self.pip_store(kind, next, width);
        }
    }

    /// Open in Theater (`handleJumpToChannel`): the call's channel, with the stream on screen selected.
    fn video_pip_jump(&mut self, on_screen: OnScreen, cx: &mut Context<Self>) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let (guild, channel) = (call.guild, call.channel);
        if let OnScreen::Stream(owner) = on_screen {
            self.vv.focus.tile = Some((owner, TileKind::Stream));
        }
        self.video_pip.switcher = false;
        if guild == 0 {
            self.select_home(Some(channel));
        } else {
            self.open_voice_view(guild, channel, cx);
        }
        cx.notify();
    }

    pub(super) fn video_pip_button(
        &self,
        id: &'static str,
        label: String,
        (margin, side): (f32, Side),
        child: AnyElement,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // `margin`: 16px from the one before (`rightTrayIcon_ScIiLS`); `.controlIcon_K9Xq13` is `md` (24px) in
        // `currentColor`.
        self.with_tip(
            format!("{id}-tip"),
            Tip::body(super::tooltip::Body::Text(label.into()), side),
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .ml(px(margin))
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(child)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    run(this, window, cx);
                    cx.notify();
                })),
            cx,
        )
        .into_any_element()
    }

    /// The switcher of the activity window's header, and its menu under `top_right` while it is open, when a video
    /// window is also available (module 6155 `A` / `C` + `31728.mf`).
    pub(super) fn activity_pip_switcher(
        &self,
        top_right: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Option<AnyElement>)> {
        let (_, _, streams, _) = self.video_pip_sources()?;
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        let others: Vec<Id> = streams
            .iter()
            .copied()
            .filter(|owner| *owner != me)
            .collect();
        let menu = self.video_pip.switcher.then(|| {
            let mut rows: Vec<AnyElement> = others
                .iter()
                .copied()
                .map(|owner| {
                    let name = self.user_of(owner).display_name().to_owned();
                    div()
                        .id(SharedString::from(format!("activity-pip-switch-{owner}")))
                        .min_h(px(32.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .child(pip_switch_label(PipSwitchTarget::Stream(&name)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.video_pip.selected = PipWindowKind::Video;
                            this.vv.focus.tile = Some((owner, TileKind::Stream));
                            this.video_pip.switcher = false;
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
            if rows.is_empty() {
                rows.push(
                    div()
                        .id("activity-pip-switch-golive")
                        .min_h(px(32.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .child(pip_switch_label(PipSwitchTarget::GoLive))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.video_pip.selected = PipWindowKind::Video;
                            this.video_pip.switcher = false;
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            div()
                .id("activity-pip-switch-menu")
                .occlude()
                .absolute()
                .left(px(top_right.0 - 196.))
                .top(px(top_right.1))
                .w(px(188.))
                .p(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-surface-higher"))
                .children(rows)
        });
        let button = div()
            .id("activity-pip-switcher")
            .flex_none()
            .cursor_pointer()
            .child(dark_icon("more_dots", 24., "--white"))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.video_pip.switcher = !this.video_pip.switcher;
                cx.notify();
            }));
        Some((
            button.into_any_element(),
            menu.map(IntoElement::into_any_element),
        ))
    }

    pub(super) fn video_pip_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.activity_pip_available() && self.video_pip.selected == PipWindowKind::Activity {
            return None;
        }
        let (guild, channel, streams, cameras) = self.video_pip_sources()?;
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        let on_screen = speaker(
            self.vv.focus.tile,
            &streams,
            &cameras,
            |user| self.speaking.contains(&user),
            me,
        );
        let (person, key) = match on_screen {
            OnScreen::Stream(owner) => (owner, (owner, VideoSource::Stream(owner))),
            OnScreen::Camera(user) => (user, (user, VideoSource::Camera)),
        };
        // An NV12 picture is drawn by the GPU as the call view draws it, and new ones are presented in place; otherwise
        // the BGRA image, kept whole while it shows.
        let nv12 = self.video.nv12.get(&key).map(|(_, frame)| frame.clone());
        let picture = if nv12.is_some() {
            self.video_nv12_shown(key);
            None
        } else {
            self.video_shown_unmasked(key, super::video_tiles::Shown::Whole);
            self.video.images.image(&key).cloned()
        };
        let user = self.user_of(person);
        let avatar = {
            let (key, url) = avatar_source(&user);
            let image = self.images.get(&key).cloned();
            if image.is_none() {
                self.want_image(key, url, cx);
            }
            image
        };
        // `m1` of module 47167: the channel's name, a DM's by its people.
        let title = if guild == 0 {
            self.stores
                .private_channels
                .iter()
                .find(|known| known.id == channel)
                .map(|known| self.private_channel_name(known))
                .unwrap_or_default()
        } else {
            self.stores
                .guild(guild)
                .and_then(|known| known.channels.iter().find(|known| known.id == channel))
                .map(|known| known.name.clone())
                .unwrap_or_default()
        };
        let idle = self.pip_idle(PipWindowKind::Video) && !self.video_pip.switcher;
        let own_stream = on_screen == OnScreen::Stream(me);
        let size = window.viewport_size();
        let max = (f32::from(size.width), f32::from(size.height));
        let (x, y, width, height) = self.pip_drawn(PipWindowKind::Video, max);
        // The picture, or the person's 80px avatar (module 806911 renders the video component's avatar fallback).
        let content = match (nv12, picture) {
            (Some(frame), _) => Self::video_nv12_view_rounded(frame, px(8.))
                .size_full()
                .into_any_element(),
            (None, Some(picture)) => img(picture)
                .size_full()
                .rounded(px(8.))
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            (None, None) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .children(avatar.map(|avatar| img(avatar).size(px(80.)).rounded_full()))
                .into_any_element(),
        };
        // Module 6155: shown with two or more streams of others in the channel, or when both Video and Activity PiP
        // windows exist simultaneously.
        let activity_available = self.activity_pip_available();
        let others: Vec<Id> = streams
            .iter()
            .copied()
            .filter(|owner| *owner != me)
            .collect();
        let switcher = (others.len() > 1 || activity_available).then(|| {
            div()
                .id("video-pip-switcher")
                .flex_none()
                .cursor_pointer()
                .child(dark_icon("more_dots", 24., "--white"))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.video_pip.switcher = !this.video_pip.switcher;
                    cx.notify();
                }))
        });
        let header = div()
            .flex()
            .justify_between()
            .overflow_hidden()
            .child(self.pip_title(
                "video-pip-title",
                title,
                move |this, cx| this.video_pip_jump(on_screen, cx),
                cx,
            ))
            .children(switcher);
        let stop_label = if own_stream {
            dc_intl::t("S5anIc")
        } else {
            dc_intl::t("q3O3J8")
        };
        let mut right: Vec<AnyElement> = Vec::new();
        if let OnScreen::Stream(owner) = on_screen {
            // `canSeeViewers`: who watches comes first (module 525788 compact). GAP: our own stream's settings popout
            // (module 352018) is not drawn here.
            right.extend(self.stream_viewers_compact(owner, channel, cx));
            if !own_stream {
                right.push(self.video_pip_button(
                    "video-pip-popout",
                    dc_intl::t("JzWezz").to_owned(),
                    (16., Side::Top),
                    popout_icon().into_any_element(),
                    |this, window, cx| {
                        if !this.call_popped_out() {
                            this.toggle_call_popout(window, cx);
                        }
                    },
                    cx,
                ));
            }
            right.push(
                self.video_pip_button(
                    "video-pip-stop",
                    stop_label.to_owned(),
                    (16., Side::Top),
                    lottie_icon::icon(
                        "video-pip-stop-icon",
                        Anim::ScreenShare,
                        Some("disable"),
                        24.,
                        control_icon_color(),
                    )
                    .into_any_element(),
                    move |this, _, cx| {
                        if own_stream {
                            this.stream_stop(cx);
                        } else {
                            this.unwatch_stream_of(owner, cx);
                        }
                    },
                    cx,
                ),
            );
        } else {
            right.push(
                self.video_pip_button(
                    "video-pip-disconnect",
                    dc_intl::t("6vrfgt").to_owned(),
                    (16., Side::Top),
                    lottie_icon::icon(
                        "video-pip-disconnect-icon",
                        Anim::Disconnect,
                        None,
                        24.,
                        control_icon_color(),
                    )
                    .into_any_element(),
                    |this, _, cx| this.disconnect_from_call(cx),
                    cx,
                ),
            );
        }
        // `canSeeParticipantName`: a stream's or a camera's person, not in a DM.
        let name = (guild != 0).then(|| {
            div()
                .ml(px(8.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(16.))
                .line_height(px(20.))
                .text_color(dark("--text-overlay-light"))
                .child(crate::emoji_font::name(user.display_name().to_owned()))
        });
        let controls_vis = super::motion::value(
            super::motion::key("video-pip:controls"),
            if idle { 0. } else { 1. },
            super::motion::css(200., super::motion::Ease::EaseInOut).full_motion(),
        );
        let shift = (1. - controls_vis) * 8.;
        let controls = div()
            .rounded(px(8.))
            .absolute()
            .inset_0()
            .p(px(8.))
            .rounded(px(8.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .opacity(controls_vis)
            .bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(gpui::hsla(0., 0., 0., 1.), 0.),
                gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.3),
            ))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(height * 0.4))
                    .rounded_b(px(8.))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.),
                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 1.), 1.),
                    )),
            )
            .child(div().relative().mt(px(-shift)).child(header))
            .child(
                div()
                    .relative()
                    .mb(px(-shift))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().min_w(px(0.)).flex_1().children(name))
                    .child(div().flex().items_center().children(right)),
            );
        let menu = self.video_pip.switcher.then(|| {
            let mut rows: Vec<AnyElement> = others
                .iter()
                .copied()
                .filter(|owner| on_screen != OnScreen::Stream(*owner))
                .map(|owner| {
                    let name = self.user_of(owner).display_name().to_owned();
                    div()
                        .id(SharedString::from(format!("video-pip-switch-{owner}")))
                        .min_h(px(32.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .child(pip_switch_label(PipSwitchTarget::Stream(&name)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // `selectParticipant`: the stream goes on screen.
                            this.video_pip.selected = PipWindowKind::Video;
                            this.vv.focus.tile = Some((owner, TileKind::Stream));
                            this.video_pip.switcher = false;
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect();
            if activity_available {
                let app_name = self.activities.running.as_ref().and_then(|running| {
                    if !running.name.is_empty() {
                        Some(running.name.as_str())
                    } else {
                        self.activities
                            .names
                            .get(&running.application_id)
                            .map(String::as_str)
                    }
                });
                rows.push(
                    div()
                        .id("video-pip-switch-activity")
                        .min_h(px(32.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .child(pip_switch_label(PipSwitchTarget::Activity(app_name)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.video_pip.selected = PipWindowKind::Activity;
                            this.video_pip.switcher = false;
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            div()
                .id("video-pip-switch-menu")
                .occlude()
                .absolute()
                .left(px(x + width - 196.))
                .top(px(y + 36.))
                .w(px(188.))
                .p(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-surface-higher"))
                .children(rows)
        });
        Some(self.pip_frame(
            PipFrame {
                kind: PipWindowKind::Video,
                rect: (x, y, width, height),
                lift: 0.,
                inside: vec![content, controls.into_any_element()],
                over: menu.into_iter().map(IntoElement::into_any_element).collect(),
                max,
            },
            move |this, cx| this.video_pip_jump(on_screen, cx),
            cx,
        ))
    }

    /// `X` of module 271195: the back arrow and the name.
    pub(super) fn pip_title(
        &self,
        id: &'static str,
        title: String,
        jump: impl Fn(&mut Root, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .group(id)
            .flex()
            .items_center()
            .overflow_hidden()
            .border_b_1()
            .border_color(gpui::transparent_black())
            .hover(|style| style.border_color(dark("--white")))
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                jump(this, cx);
            }))
            .child(
                div().flex_none().mr(px(2.)).child(
                    dark_icon("clips_arrow_small_left", 20., "--primary-300")
                        .group_hover(id, |style| style.text_color(dark("--white"))),
                ),
            )
            .child(
                div()
                    .flex_shrink(1.)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(dark("--text-overlay-light"))
                    .child(title),
            )
            .into_any_element()
    }

    /// The frame of a floating window: its card, the resize handle, and the drag that moves it from corner to corner.
    /// A double click on the card does `jump`.
    pub(super) fn pip_frame(
        &self,
        frame: PipFrame,
        jump: impl Fn(&mut Root, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PipFrame {
            kind,
            rect: (x, y, width, height),
            lift,
            inside,
            over,
            max,
        } = frame;
        let id = kind.id();
        let (corner, _) = self.pip_place(kind);
        let point = |event_position: gpui::Point<gpui::Pixels>| {
            (f32::from(event_position.x), f32::from(event_position.y))
        };
        // `resizeHandle*`: at the window's corner that faces the middle of the app's window.
        let handle = div()
            .id((id, 1_usize))
            .debug_selector(move || format!("{id}-resize"))
            .occlude()
            .absolute()
            .size(px(HANDLE))
            .when(corner.top(), |this| this.bottom(px(-HANDLE_OUT)))
            .when(!corner.top(), |this| this.top(px(-HANDLE_OUT - lift)))
            .when(corner.right(), |this| this.left(px(-HANDLE_OUT)))
            .when(!corner.right(), |this| this.right(px(-HANDLE_OUT)))
            .cursor(if corner.top() == corner.right() {
                gpui::CursorStyle::ResizeUpRightDownLeft
            } else {
                gpui::CursorStyle::ResizeUpLeftDownRight
            })
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.video_pip.over_handle = *over;
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.video_pip.drag = None;
                    this.video_pip.resize = Some(Resize {
                        start_x: f32::from(event.position.x),
                        start_width: width,
                        width,
                    });
                    cx.notify();
                }),
            );
        // `.pictureInPicture.dragging`: while dragged or resized the layer covers the app's window and takes the
        // pointer, so the moves and the release reach it wherever they are.
        let held = self.video_pip.resize.is_some()
            || self.video_pip.drag.is_some_and(|drag| drag.dragging);
        let catcher = held.then(|| {
            div()
                .id((id, 2_usize))
                .occlude()
                .absolute()
                .inset_0()
                .cursor(if self.video_pip.resize.is_some() {
                    gpui::CursorStyle::ResizeLeftRight
                } else {
                    gpui::CursorStyle::PointingHand
                })
                .on_mouse_move(
                    cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                        if this.pip_drag_to(kind, point(event.position), max) {
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                        this.pip_release(kind, point(event.position), max);
                        cx.notify();
                    }),
                )
        });
        let card = div()
            .id(id)
            .touch_drag()
            .occlude()
            .absolute()
            .top(px(-lift))
            .left_0()
            .right_0()
            .bottom_0()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .bg(match kind {
                PipWindowKind::Video => color("--primary-800"),
                PipWindowKind::Activity => dark("--black"),
            })
            .cursor(gpui::CursorStyle::PointingHand)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                    this.pip_press(kind, point(event.position), max);
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.pip_moved(kind, cx);
                    if event.dragging() && this.pip_drag_to(kind, point(event.position), max) {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    this.pip_release(kind, point(event.position), max);
                    cx.notify();
                }),
            )
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                // `onMouseLeave` of module 449571: the activity's controls go at once.
                if !over && kind == PipWindowKind::Activity {
                    this.video_pip.moved = None;
                    cx.notify();
                }
            }))
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, _| {
                    if this.video_pip.drag.is_some_and(|d| !d.dragging) {
                        this.video_pip.drag = None;
                    }
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    jump(this, cx);
                }
            }))
            .children(inside);
        deferred(
            div()
                .absolute()
                .inset_0()
                .on_mouse_move(
                    cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                        // A fast first move can already be outside the tile.
                        if event.dragging()
                            && this.video_pip.drag.is_some_and(|d| !d.dragging)
                            && this.pip_drag_to(kind, point(event.position), max)
                        {
                            cx.notify();
                        }
                    }),
                )
                .child(
                    div()
                        .parity(id)
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(RADIUS))
                        .shadow(vec![super::shadow_high()])
                        .child(card)
                        .child(handle),
                )
                .children(catcher)
                .children(over),
        )
        .into_any_element()
    }

    /// Capture only: `pip state` names what the window shows.
    #[cfg(feature = "capture")]
    pub(crate) fn script_pip(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["state"] => match self.video_pip_sources() {
                Some((_, _, streams, cameras)) => {
                    let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
                    let on = speaker(
                        self.vv.focus.tile,
                        &streams,
                        &cameras,
                        |user| self.speaking.contains(&user),
                        me,
                    );
                    format!(
                        "pip shown, streams {} cameras {} on screen {}",
                        streams.len(),
                        cameras.len(),
                        match on {
                            OnScreen::Stream(owner) if owner == me => "our stream",
                            OnScreen::Stream(_) => "a stream",
                            OnScreen::Camera(user) if user == me => "our camera",
                            OnScreen::Camera(_) => "a camera",
                        }
                    )
                }
                None => "pip hidden".to_owned(),
            },
            ["wake"] => {
                self.pip_moved(PipWindowKind::Video, cx);
                "controls shown".to_owned()
            }
            // `pip place <w> <h>`: the corner, the stored width and the window's rect in an app window that size.
            ["place", w, h] => {
                let max = (w.parse().unwrap_or(1280.), h.parse().unwrap_or(720.));
                let (corner, width) = self.pip_place(PipWindowKind::Video);
                let (size, at) = self.pip_rect(PipWindowKind::Video, max);
                format!("pip place {corner:?} width {width} rect {at:?} {size:?}")
            }
            _ => "usage: pip state|wake|place <w> <h>".to_owned(),
        }
    }
}

#[cfg(all(test, feature = "capture"))]
#[path = "video_pip/window_tests.rs"]
mod window_tests;

#[cfg(all(test, feature = "capture"))]
#[path = "video_pip/activity_tests.rs"]
mod activity_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speaker_is_the_focus_then_a_stream_then_a_speaking_camera() {
        let me = 1;
        let quiet = |_: Id| false;
        // The focused stream wins.
        assert_eq!(
            speaker(Some((7, TileKind::Stream)), &[5, 7], &[9], quiet, me),
            OnScreen::Stream(7)
        );
        // A focused tile without video does not.
        assert_eq!(
            speaker(Some((3, TileKind::User)), &[5], &[9], quiet, me),
            OnScreen::Stream(5)
        );
        // No stream: the camera of whoever speaks, else the first camera of someone else.
        assert_eq!(
            speaker(None, &[], &[1, 9, 4], |u| u == 4, me),
            OnScreen::Camera(4)
        );
        assert_eq!(
            speaker(None, &[], &[1, 9, 4], quiet, me),
            OnScreen::Camera(9)
        );
        // Only our own camera: ourselves.
        assert_eq!(speaker(None, &[], &[1], quiet, me), OnScreen::Camera(1));
    }

    #[test]
    fn the_window_docks_at_the_corner_its_throw_reaches() {
        let max = (1280., 720.);
        assert_eq!(docked(Corner::BottomRight, (320., 180.), max), (880., 408.));
        assert_eq!(docked(Corner::TopLeft, (320., 180.), max), (80., 80.));
        assert_eq!(docked(Corner::TopRight, (320., 180.), max), (880., 80.));
        assert_eq!(docked(Corner::BottomLeft, (320., 180.), max), (80., 408.));
        // Released left of the middle and still: the left; a fast throw to the right crosses it.
        assert_eq!(settle((300., 200.), (0., 0.), max), Corner::TopLeft);
        assert_eq!(settle((600., 200.), (0.5, 0.), max), Corner::TopRight);
        assert_eq!(settle((640., 360.), (0., 0.), max), Corner::TopLeft);
        assert_eq!(settle((900., 600.), (0., 0.), max), Corner::BottomRight);
        assert_eq!(settle((100., 500.), (0., -1.), max), Corner::TopLeft);
        assert_eq!(kept_inside((-5., 900.), (320., 180.), max), (0., 540.));
        assert_eq!(kept_inside((1100., 10.), (320., 180.), max), (960., 10.));
    }

    #[test]
    fn the_width_snaps_to_40_px_inside_its_limits() {
        assert_eq!(snap_width(339.), 320.);
        assert_eq!(snap_width(341.), 360.);
        assert_eq!(snap_width(150.), 200.);
        assert_eq!(snap_width(2000.), 960.);
        // Held, the handle goes to 980; a right corner's handle widens to the left.
        assert_eq!(resized(Corner::BottomRight, 320., 500., 400.), 420.);
        assert_eq!(resized(Corner::BottomLeft, 320., 500., 400.), 220.);
        assert_eq!(resized(Corner::TopLeft, 320., 0., 2000.), 980.);
        assert_eq!(resized(Corner::TopRight, 320., 0., 2000.), 200.);
        assert_eq!(widest(1280.), 960.);
        assert_eq!(widest(600.), 440.);
        assert_eq!(
            Corner::from_wire(Corner::TopRight.wire()),
            Some(Corner::TopRight)
        );
        assert_eq!(Corner::from_wire("x"), None);
    }

    #[test]
    fn pip_switch_labels_cover_all_four_module_6155_branches() {
        assert_eq!(
            pip_switch_label(PipSwitchTarget::Activity(Some("Watch Together"))),
            "Switch to Watch Together"
        );
        assert_eq!(
            pip_switch_label(PipSwitchTarget::Activity(Some(""))),
            "Switch to Activity"
        );
        assert_eq!(
            pip_switch_label(PipSwitchTarget::Activity(None)),
            "Switch to Activity"
        );
        assert_eq!(
            pip_switch_label(PipSwitchTarget::GoLive),
            "Switch to Go Live"
        );
        assert_eq!(
            pip_switch_label(PipSwitchTarget::Stream("Lorean")),
            "Switch to Lorean's Stream"
        );
    }

    #[test]
    fn pip_drag_and_dock_springs_converge_to_target() {
        let mut drag = super::super::motion::Spring::new(PIP_DRAG_SPRING, 0., 0.);
        drag.retarget(240., 0.);
        for ms in (16..=150).step_by(16) {
            drag.step_to(ms as f64);
        }
        drag.step_to(150.);
        let mid = drag.position();
        assert!(mid > 100. && mid < 280., "mid={mid}");
        for ms in (166..=2000).step_by(16) {
            drag.step_to(ms as f64);
        }
        assert!((drag.position() - 240.).abs() < 1.0);

        let mut dock = super::super::motion::Spring::new(PIP_DOCK_SPRING, 240., 0.);
        dock.retarget(880., 0.);
        for ms in (16..=200).step_by(16) {
            dock.step_to(ms as f64);
        }
        dock.step_to(200.);
        let settle = dock.position();
        assert!(settle > 500., "settle={settle}");
        for ms in (216..=2500).step_by(16) {
            dock.step_to(ms as f64);
        }
        assert!((dock.position() - 880.).abs() < 1.0);
    }

    #[test]
    fn pip_controls_use_dark_scope_tokens_even_when_theme_darkens_white() {
        let dark_white_css = r#"
            :root { --colors: on; --bg-4: #16191d; --text-0: var(--bg-4); }
            @container root style(--colors: on) {
                body, .theme-dark:not(.custom-user-profile-theme) {
                    --white: var(--text-0);
                    --text-overlay-light: var(--text-0);
                }
            }
        "#;
        let _guard = crate::themes::TestQuickCssGuard::install(dark_white_css);
        assert_eq!(color("--white"), rgba(0x1619_1dff));

        // `.controlIcon_K9Xq13` (popout, stop-stream, disconnect) uses `--interactive-text-default`
        // and `--interactive-text-active` in `.videoControls_qOjco6`'s forced `theme-dark`.
        let expected_default = rgba(Theme::Dark.color("--interactive-text-default"));
        let expected_hover = rgba(Theme::Dark.color("--interactive-text-active"));
        assert_eq!(control_icon_color(), expected_default);
        assert_eq!(control_icon_hover_color(), expected_hover);
        assert_eq!(popout_icon().style().text.color, Some(expected_default.into()));
        assert_ne!(control_icon_color(), color("--white"));
        assert_eq!(dark("--text-overlay-light"), rgba(0xffff_ffff));
        assert_eq!(dark("--white"), rgba(0xffff_ffff));
    }
}
