//! Voice Invite Suggestions row (module 220995), popover (module 778768), candidate filter/ranker
//! (module 582904 `kt`), dismiss store (modules 366251 & 605431), hover guards (module 713517),
//! second-line voice/activity subtitle (modules 566903, 835072, 864436, 714114, 10862), sending
//! dots (modules 863610 & 704038), and invite creation/reuse + DM delivery (modules 774300 & 958590).

use super::invite::InviteTarget;
use super::member_avatars::{AvatarOptions, Size as AvatarSize, member_row_avatar_status};
use super::voice_view::{INVITE_ROW_TIMEOUT, invite_ring_wants_frame, paint_invite_ring};
use super::{Root, color, icon, shadow_high};
use crate::net::Request;
use dc_state::{ChannelKind, Id, now_playing, permissions};
use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, Bounds, Context, FocusHandle, FontWeight,
    IntoElement, MouseMoveEvent, Pixels, Point, SharedString, Size, Window, anchored, canvas,
    deferred, div, point, prelude::*, px,
};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Module 582904 (`kt`): maximum number of suggested members in the popover.
pub(super) const MAX_SUGGESTIONS: usize = 5;
/// Module 220995: row height (`32px`), open/close spring duration (`200ms`), and popover leave delay (`150ms`).
pub(super) const ROW_HEIGHT: f32 = 32.;
pub(super) const ROW_ANIM_MS: u64 = 200;
pub(super) const POPOVER_CLOSE_DELAY_MS: u64 = 150;
/// Module 220995 (`spacing: 17`) & module 469640 (`.popover_d8EjQE { width: 260px }`).
pub(super) const POPOVER_SPACING: f32 = 17.;
pub(super) const POPOVER_WIDTH: f32 = 260.;
pub(super) const POPOVER_MARGIN: f32 = 8.;
/// Key prefix for per-channel instant invite creation (`POST /channels/{channel}/invites`).
pub(super) const CREATE_KEY_PREFIX: &str = "voice-invite-create:";
/// Anchor key recorded in `Root::tip_anchors` by the sidebar row.
pub(super) const ROW_ANCHOR_KEY: &str = "voice-invite-row";
/// Stage activity application id (`516607.SS` referenced by `82149.Cy`).
const STAGE_APPLICATION_ID: &str = "834488117758001152";
/// `ActivityFlags.EMBEDDED` (module 652215 `jUm.EMBEDDED`).
const ACTIVITY_FLAG_EMBEDDED: u64 = 1 << 8;

/// Module 778768 (`VoiceInviteSuggestionsPopover`): per-user invite row send state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SendState {
    Sending,
    Sent,
}

/// Second line of a suggestion row (modules 714114, 10862, 566903, 835072, 864436).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SubLabel {
    pub icon: Option<&'static str>,
    pub text: String,
}

/// State of the "Invite to Voice" row and suggestions popover for the active call session.
#[derive(Default)]
pub(super) struct State {
    /// Channel this row session belongs to (`366251` `d`).
    pub channel: Option<Id>,
    /// Dismissed for the current channel session (`366251` `a[channel]`), after collapse completes.
    pub dismissed: bool,
    /// When the row first appeared for this session (drives the 0 -> 32px 200ms open animation).
    pub appeared_at: Option<Instant>,
    /// Pointer position when the row first rendered; real motion clears it (`713517`).
    pub resting_pointer: Rc<Cell<Option<Point<Pixels>>>>,
    /// Whether `resting_pointer` has been sampled for the current row appearance.
    pub resting_recorded: Rc<Cell<bool>>,
    /// Pointer is hovering the sidebar row (`q` in `220995`), set only after real pointer motion.
    pub row_hovered: bool,
    /// Pointer is hovering the popover (`H` in `220995`).
    pub popover_hovered: bool,
    /// Opened via chevron/keyboard (`Z` in `220995`): keeps popover open and enables focus lock.
    pub force_open: bool,
    /// Popover is currently shown (`k` in `220995`).
    pub open: bool,
    /// Bumped on every hover/open/close change so stale 150ms close timers are ignored.
    pub close_gen: u64,
    /// Start of the current 10s auto-dismiss countdown (`el.current` in `220995`); `None` while paused or reduced motion.
    pub timer_started: Option<Instant>,
    /// Bumped whenever the 10s timer is paused/restarted so stale timeouts are ignored.
    pub timer_gen: u64,
    /// Active collapse animation (`B`/`en` in `220995`): `(started_at, starting_height_px)`.
    pub closing: Option<(Instant, f32)>,
    /// Bumped whenever a collapse starts or resets.
    pub closing_gen: u64,
    /// Per-user invite send state (`A` in `778768`).
    pub sent: HashMap<Id, SendState>,
    /// Users waiting on an in-flight `POST /channels/{channel}/invites` for `channel`.
    pub pending_invite_users: HashMap<Id, Vec<Id>>,
    /// Channels with an in-flight `POST /channels/{channel}/invites` from this popover.
    pub creating_invite_for: HashSet<Id>,
    /// In-flight DM send nonces mapped back to recipient user ids (`774300`).
    pub sending_nonces: HashMap<String, Id>,
    /// Suggestion row currently hovered (for avatar/decoration animation, `778768`).
    pub hovered_user: Option<Id>,
    /// Focus handle for the sidebar row (`P` in `220995`).
    pub row_focus: Option<FocusHandle>,
    /// Focus handle for the popover dialog (`p` in `778768`).
    pub popover_focus: Option<FocusHandle>,
    /// Capture harness preview flag (`voice-invite-suggestions open`).
    #[cfg(feature = "capture")]
    pub script_open: bool,
}

impl State {
    /// `X = q || H || Z` in module 220995: row hovered, popover hovered, or force-opened.
    pub(super) fn is_active(&self) -> bool {
        self.row_hovered || self.popover_hovered || self.force_open
    }

    /// Resets every field when leaving voice or switching to a new voice channel.
    pub(super) fn clear(&mut self) {
        self.channel = None;
        self.dismissed = false;
        self.appeared_at = None;
        self.resting_pointer.set(None);
        self.resting_recorded.set(false);
        self.row_hovered = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.open = false;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.timer_started = None;
        self.timer_gen = self.timer_gen.wrapping_add(1);
        self.closing = None;
        self.closing_gen = self.closing_gen.wrapping_add(1);
        self.sent.clear();
        self.pending_invite_users.clear();
        self.creating_invite_for.clear();
        self.sending_nonces.clear();
        self.hovered_user = None;
        #[cfg(feature = "capture")]
        {
            self.script_open = false;
        }
    }

    /// Resets transient popover/hover state on a same-channel voice reconnect without auto-opening.
    pub(super) fn on_disconnect_for_reconnect(&mut self) {
        self.resting_pointer.set(None);
        self.resting_recorded.set(false);
        self.row_hovered = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.open = false;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.timer_started = None;
        self.timer_gen = self.timer_gen.wrapping_add(1);
        self.hovered_user = None;
    }

    /// Initializes or refreshes the session when a call reaches `Connected`.
    /// Returns `true` if a 10-second auto-dismiss timer should be scheduled.
    pub(super) fn on_connected(
        &mut self,
        channel: Id,
        first_connect: bool,
        now: Instant,
        reduced_motion: bool,
    ) -> bool {
        let same_channel_reconnect = !first_connect && self.channel == Some(channel);
        self.resting_pointer.set(None);
        self.resting_recorded.set(false);
        self.row_hovered = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.open = false;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.hovered_user = None;

        if same_channel_reconnect {
            if self.dismissed || self.closing.is_some() {
                return false;
            }
            if !reduced_motion {
                self.timer_started = Some(now);
                self.timer_gen = self.timer_gen.wrapping_add(1);
                return true;
            }
            return false;
        }

        self.channel = Some(channel);
        self.dismissed = false;
        self.appeared_at = Some(now);
        self.closing = None;
        self.closing_gen = self.closing_gen.wrapping_add(1);
        self.sent.clear();
        self.pending_invite_users.clear();
        self.creating_invite_for.clear();
        self.sending_nonces.clear();
        if reduced_motion {
            self.timer_started = None;
            self.timer_gen = self.timer_gen.wrapping_add(1);
            false
        } else {
            self.timer_started = Some(now);
            self.timer_gen = self.timer_gen.wrapping_add(1);
            true
        }
    }

    /// Records a real pointer movement onto or within the sidebar row (`713517`).
    /// Ignores events at the initial resting pointer position so laying out the row under a
    /// stationary cursor never opens the popover. Returns `true` if `row_hovered` became `true`.
    pub(super) fn on_row_pointer_move(&mut self, position: Point<Pixels>) -> bool {
        if self.closing.is_some() || self.dismissed {
            return false;
        }
        if self.resting_pointer.get() == Some(position) {
            return false;
        }
        self.resting_pointer.set(None);
        self.resting_recorded.set(true);
        if self.row_hovered {
            return false;
        }
        self.row_hovered = true;
        self.open = true;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.timer_started = None;
        self.timer_gen = self.timer_gen.wrapping_add(1);
        true
    }

    /// Handles pointer leaving the sidebar row (`on_hover(false)`).
    /// Returns `true` if `is_active()` became `false` (caller should schedule the 150ms close and restart 10s timer).
    pub(super) fn on_row_leave(&mut self, now: Instant, reduced_motion: bool) -> bool {
        self.resting_pointer.set(None);
        if !self.row_hovered {
            return false;
        }
        self.row_hovered = false;
        self.on_maybe_inactive(now, reduced_motion)
    }

    /// Handles pointer entering or leaving the popover (`H` in `220995`).
    /// Returns `(opened_or_kept, became_inactive)`.
    pub(super) fn on_popover_hover(
        &mut self,
        inside: bool,
        now: Instant,
        reduced_motion: bool,
    ) -> (bool, bool) {
        if self.popover_hovered == inside {
            return (false, false);
        }
        self.popover_hovered = inside;
        if inside {
            self.open = true;
            self.close_gen = self.close_gen.wrapping_add(1);
            self.timer_started = None;
            self.timer_gen = self.timer_gen.wrapping_add(1);
            (true, false)
        } else {
            self.hovered_user = None;
            (false, self.on_maybe_inactive(now, reduced_motion))
        }
    }

    /// Force-opens the popover (chevron click, `J(!0)` in `220995`).
    pub(super) fn force_open_popover(&mut self) {
        if self.closing.is_some() || self.dismissed {
            return;
        }
        self.force_open = true;
        self.open = true;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.timer_started = None;
        self.timer_gen = self.timer_gen.wrapping_add(1);
    }

    /// Closes the popover immediately (Escape, click outside, or opening the invite modal).
    /// Returns `(was_force_open, should_restart_timer)`.
    pub(super) fn close_popover_now(&mut self, now: Instant, reduced_motion: bool) -> (bool, bool) {
        let was_force = self.force_open;
        self.open = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.hovered_user = None;
        self.close_gen = self.close_gen.wrapping_add(1);
        #[cfg(feature = "capture")]
        {
            self.script_open = false;
        }
        let restart = if !self.is_active() && !reduced_motion && !self.dismissed && self.closing.is_none() {
            if self.timer_started.is_none() {
                self.timer_started = Some(now);
                self.timer_gen = self.timer_gen.wrapping_add(1);
                true
            } else {
                false
            }
        } else {
            false
        };
        (was_force, restart)
    }

    fn on_maybe_inactive(&mut self, now: Instant, reduced_motion: bool) -> bool {
        if self.is_active() {
            return false;
        }
        self.close_gen = self.close_gen.wrapping_add(1);
        if !reduced_motion && !self.dismissed && self.closing.is_none() {
            self.timer_started = Some(now);
            self.timer_gen = self.timer_gen.wrapping_add(1);
        }
        true
    }

    /// Current animated row height in logical pixels and whether the height spring is still moving.
    pub(super) fn row_height_at(&self, now: Instant, reduced_motion: bool) -> (f32, bool) {
        if let Some((started, from_h)) = self.closing {
            if reduced_motion {
                return (0., false);
            }
            let t = (now.saturating_duration_since(started).as_secs_f32()
                / (ROW_ANIM_MS as f32 / 1000.))
                .clamp(0., 1.);
            let height = (from_h * (1. - row_ease_out_quart(t))).max(0.);
            return (height, t < 1.);
        }
        if let Some(appeared) = self.appeared_at {
            if reduced_motion {
                return (ROW_HEIGHT, false);
            }
            let t = (now.saturating_duration_since(appeared).as_secs_f32()
                / (ROW_ANIM_MS as f32 / 1000.))
                .clamp(0., 1.);
            let height = ROW_HEIGHT * row_ease_out_quart(t);
            return (height, t < 1.);
        }
        (ROW_HEIGHT, false)
    }

    /// Begins dismissing the row (`en` in `220995`): collapses over 200ms (or immediately if reduced motion).
    /// Returns `true` if a 200ms completion timer should be scheduled.
    pub(super) fn begin_dismiss(&mut self, now: Instant, reduced_motion: bool) -> bool {
        if self.dismissed || self.closing.is_some() {
            return false;
        }
        self.open = false;
        self.row_hovered = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.hovered_user = None;
        self.close_gen = self.close_gen.wrapping_add(1);
        self.timer_started = None;
        self.timer_gen = self.timer_gen.wrapping_add(1);
        if reduced_motion {
            self.dismissed = true;
            return false;
        }
        let (from_h, _) = self.row_height_at(now, false);
        self.closing = Some((now, from_h));
        self.closing_gen = self.closing_gen.wrapping_add(1);
        true
    }

    /// Completes the collapse animation (`Q` in `220995`).
    pub(super) fn finish_dismiss(&mut self) {
        self.closing = None;
        self.dismissed = true;
        self.open = false;
        self.row_hovered = false;
        self.popover_hovered = false;
        self.force_open = false;
        self.hovered_user = None;
    }
}

/// Current ring countdown progress in `0.0..=1.0`, or `0.0` while paused (`X` active).
pub(super) fn timer_progress(paused: bool, timer_started: Option<Instant>, now: Instant) -> f32 {
    if paused {
        return 0.;
    }
    timer_started.map_or(0., |started| {
        (now.saturating_duration_since(started).as_secs_f32()
            / INVITE_ROW_TIMEOUT.as_secs_f32())
            .clamp(0., 1.)
    })
}

/// Module 220995 `V(e) = 1 - (1 - e)^4` (ease-out quartic).
pub(super) fn row_ease_out_quart(t: f32) -> f32 {
    let u = 1. - t.clamp(0., 1.);
    1. - u * u * u * u
}

/// Computes the top-left position for the suggestions popover: right of `anchor`, top-aligned,
/// `17px` spacing (`220995`), clamped within `viewport` leaving an `8px` margin when viewport
/// dimensions are known.
pub(super) fn popover_position(
    anchor: Bounds<Pixels>,
    popover_size: Size<Pixels>,
    viewport: (f32, f32),
) -> Point<Pixels> {
    let (vw, vh) = viewport;
    let raw_x = f32::from(anchor.right()) + POPOVER_SPACING;
    let raw_y = f32::from(anchor.top());
    if vw <= 0. || vh <= 0. {
        return point(px(raw_x), px(raw_y));
    }
    let max_x = (vw - f32::from(popover_size.width) - POPOVER_MARGIN).max(POPOVER_MARGIN);
    let max_y = (vh - f32::from(popover_size.height) - POPOVER_MARGIN).max(POPOVER_MARGIN);
    point(
        px(raw_x.clamp(POPOVER_MARGIN, max_x)),
        px(raw_y.clamp(POPOVER_MARGIN, max_y)),
    )
}

/// Module 765379 (`EMBEDDED` flag) or module 189117 (`Conjuring` without application id).
fn is_embedded_or_conjuring(activity: &Value) -> bool {
    let flags = activity["flags"].as_u64().unwrap_or(0);
    if flags & ACTIVITY_FLAG_EMBEDDED != 0 {
        return true;
    }
    activity["type"].as_u64() == Some(0)
        && activity["name"].as_str() == Some("Conjuring")
        && activity["application_id"].is_null()
}

/// Module 82149 `Cy`: Stage activity (`application_id === "834488117758001152"`).
fn is_stage_activity(activity: &Value) -> bool {
    activity["application_id"].as_str() == Some(STAGE_APPLICATION_ID)
}

/// Module 566903 `A(activity, false)`: activity status text for the suggestion row second line.
pub(super) fn activity_sublabel_text(activity: &Value) -> Option<String> {
    let kind = activity["type"].as_u64()?;
    let name = activity["name"].as_str().filter(|s| !s.is_empty());
    let details = activity["details"].as_str().filter(|s| !s.is_empty());
    let state = activity["state"].as_str().filter(|s| !s.is_empty());

    let mut chosen = if kind == 1 { details.or(name) } else { name };
    match activity["status_display_type"].as_u64() {
        Some(0) if name.is_some() => chosen = name,
        Some(1) if state.is_some() => chosen = state,
        Some(2) if details.is_some() => chosen = details,
        _ => {}
    }

    if is_embedded_or_conjuring(activity) {
        return Some(
            name.map(str::to_owned)
                .unwrap_or_else(|| dc_intl::t("2YCamo").to_owned()),
        );
    }
    if is_stage_activity(activity) {
        return name.map(str::to_owned);
    }
    match kind {
        0 | 1 | 2 | 3 | 5 => chosen.map(str::to_owned),
        _ => None,
    }
}

/// Module 835072 `f(activity, false)`: activity status icon glyph for the suggestion row second line.
pub(super) fn activity_sublabel_icon(activity: &Value) -> Option<&'static str> {
    if is_stage_activity(activity) {
        return Some("stage_channel");
    }
    if is_embedded_or_conjuring(activity) {
        return Some("apps");
    }
    match activity["type"].as_u64()? {
        0 | 5 => Some("activity_game"),
        2 => Some("activity_music"),
        1 | 3 => Some("activity_tv"),
        _ => None,
    }
}

/// Module 863610 `A(phase)`: triangle wave in `0..=1` mapped onto `[0.4..0.8]` ramp.
fn three_dots_factor(phase: f32) -> f32 {
    let m = phase.rem_euclid(2.);
    let tri = if m > 1. { 2. - m } else { m };
    ((tri - 0.4) / 0.4).clamp(0., 1.)
}

/// Module 863610 (`dotRadius: 2, themed: true`) + module 469640 (`.dots_d8EjQE`):
/// three 4px pulsing dots (`1px` gap, `--text-default`, 2400ms cycle).
fn sending_dots(uid: Id) -> AnyElement {
    const CYCLE_MS: u64 = 2400;
    let reduced = super::motion::reduced();
    let dot = |index: usize| {
        let base = div()
            .size(px(4.))
            .rounded_full()
            .bg(color("--text-default"));
        let inner: AnyElement = if reduced {
            base.into_any_element()
        } else {
            base.with_animation(
                SharedString::from(format!("voice-invite-dot-{uid}-{index}")),
                Animation::new(Duration::from_millis(CYCLE_MS)).repeat(),
                move |el, delta| {
                    let t = three_dots_factor(delta * 4. - 0.25 * index as f32);
                    let size = 4. * (0.8 + 0.2 * t);
                    let opacity = 0.3 + 0.7 * t;
                    el.size(px(size)).opacity(opacity)
                },
            )
            .into_any_element()
        };
        div()
            .size(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .child(inner)
    };
    div()
        .h(px(16.))
        .my(px(2.))
        .px(px(4.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(1.))
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
        .into_any_element()
}

impl Root {
    /// Called when the voice connection enters `Connected` (module 366251 & 220995).
    pub(super) fn voice_invite_on_connected(
        &mut self,
        channel: Id,
        first_connect: bool,
        cx: &mut Context<Self>,
    ) {
        self.vv
            .invite_suggestions
            .row_focus
            .get_or_insert_with(|| cx.focus_handle());
        self.vv
            .invite_suggestions
            .popover_focus
            .get_or_insert_with(|| cx.focus_handle());
        let reduced = super::motion::reduced();
        let should_schedule =
            self.vv
                .invite_suggestions
                .on_connected(channel, first_connect, Instant::now(), reduced);
        self.ensure_affinities_fetched();
        if should_schedule {
            self.schedule_voice_invite_timeout(cx);
        }
    }

    fn schedule_voice_invite_timeout(&mut self, cx: &mut Context<Self>) {
        let generation = self.vv.invite_suggestions.timer_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(INVITE_ROW_TIMEOUT).await;
            let _ = this.update(cx, |this, cx| {
                if this.vv.invite_suggestions.timer_gen == generation
                    && !this.vv.invite_suggestions.is_active()
                    && !this.vv.invite_suggestions.dismissed
                    && this.vv.invite_suggestions.closing.is_none()
                    && !super::motion::reduced()
                {
                    this.voice_invite_begin_dismiss(cx);
                }
            });
        })
        .detach();
    }

    fn schedule_voice_invite_popover_close(&mut self, cx: &mut Context<Self>) {
        let generation = self.vv.invite_suggestions.close_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(POPOVER_CLOSE_DELAY_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.vv.invite_suggestions.close_gen == generation
                    && !this.vv.invite_suggestions.is_active()
                    && this.vv.invite_suggestions.open
                {
                    this.vv.invite_suggestions.open = false;
                    this.vv.invite_suggestions.hovered_user = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Starts the 200ms collapse animation (or dismisses immediately under reduced motion).
    pub(super) fn voice_invite_begin_dismiss(&mut self, cx: &mut Context<Self>) {
        let reduced = super::motion::reduced();
        let needs_timer = self
            .vv
            .invite_suggestions
            .begin_dismiss(Instant::now(), reduced);
        if needs_timer {
            let generation = self.vv.invite_suggestions.closing_gen;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(ROW_ANIM_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.vv.invite_suggestions.closing_gen == generation
                        && this.vv.invite_suggestions.closing.is_some()
                    {
                        this.vv.invite_suggestions.finish_dismiss();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Closes the suggestions popover immediately, restoring focus to the row when `force_open` was set.
    pub(super) fn voice_invite_close_popover(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let (was_force, restart_timer) = self
            .vv
            .invite_suggestions
            .close_popover_now(Instant::now(), super::motion::reduced());
        if was_force
            && let Some(window) = window
            && let Some(row_focus) = self.vv.invite_suggestions.row_focus.as_ref()
        {
            window.focus(row_focus, cx);
        }
        if restart_timer {
            self.schedule_voice_invite_timeout(cx);
        }
        cx.notify();
    }

    /// Opens the popover with focus (`forceOpen: true`, chevron click in module 220995).
    fn voice_invite_force_open(
        &mut self,
        guild: Id,
        channel: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vv.invite_suggestions.force_open_popover();
        let focus = self
            .vv
            .invite_suggestions
            .popover_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        window.focus(&focus, cx);
        self.ensure_affinities_fetched();
        self.request_voice_invite_images_for(guild, channel);
        cx.notify();
    }

    /// Whether the "Invite to Voice" row can currently render in the sidebar (`366251` & `582904.Ln`).
    pub(super) fn voice_invite_row_eligible(&self, guild: Id, channel: Id) -> bool {
        let Some(call) = self.call.as_ref() else {
            return false;
        };
        if !call.connected
            || call.connected_at.is_none()
            || call.guild != guild
            || call.channel != channel
            || self.vv.invite_suggestions.dismissed
        {
            return false;
        }
        self.stores.guild(guild).is_some_and(|known| {
            known
                .channels
                .iter()
                .find(|ch| ch.id == channel)
                .is_some_and(|found| {
                    self.my_permission(guild, Some(found), permissions::CREATE_INSTANT_INVITE)
                })
        })
    }

    /// The height of [`Self::voice_invite_row`] now and whether it is still moving; none without the row.
    fn voice_invite_row_height_now(&self, guild: Id, channel: Id) -> Option<(f32, bool)> {
        if !self.voice_invite_row_eligible(guild, channel) {
            return None;
        }
        let suggestions = &self.vv.invite_suggestions;
        let (height, animating) =
            suggestions.row_height_at(Instant::now(), super::motion::reduced());
        // A row without any height is never painted, so it could not ask for its next frame.
        let height = if suggestions.closing.is_some() {
            height
        } else {
            height.max(1.)
        };
        Some((height, animating))
    }

    /// The height of [`Self::voice_invite_row`]; none without the row.
    pub(super) fn voice_invite_row_height(&self, guild: Id, channel: Id) -> Option<f32> {
        self.voice_invite_row_height_now(guild, channel)
            .map(|(height, _)| height)
    }

    /// Module 220995: "Invite to Voice" sidebar row under the active voice channel's members.
    pub(super) fn voice_invite_row(
        &self,
        guild: Id,
        channel: Id,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (height, height_animating) = self.voice_invite_row_height_now(guild, channel)?;
        let reduced = super::motion::reduced();
        let closing = self.vv.invite_suggestions.closing.is_some();
        let row_hovered = self.vv.invite_suggestions.row_hovered;
        let paused = self.vv.invite_suggestions.is_active();
        let timer_started = self.vv.invite_suggestions.timer_started;
        let row_focus = self.vv.invite_suggestions.row_focus.clone();

        let anchors = self.tip_anchors.clone();
        let resting_pointer = self.vv.invite_suggestions.resting_pointer.clone();
        let resting_recorded = self.vv.invite_suggestions.resting_recorded.clone();

        let trailing: AnyElement = if row_hovered {
            div()
                .id("voice-invite-dismiss")
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .when(!closing, |el| el.cursor_pointer())
                .child(icon("close", 16., "--channels-default"))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.voice_invite_begin_dismiss(cx);
                }))
                .into_any_element()
        } else {
            div()
                .id("voice-invite-chevron")
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .when(!closing, |el| el.cursor_pointer())
                .child(icon("menu_caret", 16., "--channels-default"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.voice_invite_force_open(guild, channel, window, cx);
                }))
                .into_any_element()
        };

        let mut row = div()
            .id("voice-invite-row")
            .group("voice-invite-row")
            .relative()
            .h(px(ROW_HEIGHT))
            .ml(px(36.))
            .mr(px(9.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .when(!closing, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(color("--interactive-background-hover")))
                    .active(|s| s.bg(color("--interactive-background-active")))
            })
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if this
                    .vv
                    .invite_suggestions
                    .on_row_pointer_move(event.position)
                {
                    this.ensure_affinities_fetched();
                    this.request_voice_invite_images_for(guild, channel);
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered
                    && this
                        .vv
                        .invite_suggestions
                        .on_row_leave(Instant::now(), super::motion::reduced())
                {
                    this.schedule_voice_invite_popover_close(cx);
                    if !super::motion::reduced() {
                        this.schedule_voice_invite_timeout(cx);
                    }
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.vv.invite_suggestions.closing.is_some() {
                    return;
                }
                this.voice_invite_close_popover(Some(window), cx);
                this.open_invite_for(channel, InviteTarget::Server, cx);
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        anchors
                            .borrow_mut()
                            .insert(SharedString::from(ROW_ANCHOR_KEY), bounds);
                        if !resting_recorded.get() {
                            resting_recorded.set(true);
                            resting_pointer.set(Some(window.mouse_position()));
                        }
                    },
                    move |bounds, _, window, cx| {
                        if height_animating
                            && window.content_mask().bounds.intersects(&bounds)
                            && window.is_window_active()
                            && !cx.reduce_motion()
                        {
                            window.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(
                div()
                    .relative()
                    .size(px(24.))
                    .flex_none()
                    .when(!reduced, |ring_box| {
                        ring_box.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, cx| {
                                    let progress =
                                        timer_progress(paused, timer_started, Instant::now());
                                    paint_invite_ring(bounds, progress, window);
                                    if !paused
                                        && invite_ring_wants_frame(
                                            progress,
                                            window.content_mask().bounds.intersects(&bounds),
                                            window.is_window_active(),
                                            cx.reduce_motion(),
                                        )
                                    {
                                        window.request_animation_frame();
                                    }
                                },
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                "voice_view_invite_button",
                                14.,
                                if row_hovered {
                                    "--interactive-text-hover"
                                } else {
                                    "--channels-default"
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .id("voice-invite-row-label")
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(color(if row_hovered {
                        "--interactive-text-hover"
                    } else {
                        "--channels-default"
                    }))
                    .child(dc_intl::t("EE+P0H")),
            )
            .child(trailing);

        if let Some(handle) = row_focus {
            row = row.track_focus(&handle);
        }

        Some(
            div()
                .flex_none()
                .h(px(height))
                .overflow_hidden()
                .child(row)
                .into_any_element(),
        )
    }

    /// Module 582904 (`kt`): up to 5 members of `guild` not currently in `channel`'s voice states,
    /// excluding self, who may connect to (and view) `channel`, sorted stably by `vcProbability`
    /// descending from `UserAffinitiesStoreV2` (excluding blocked/ignored users from affinities,
    /// module 812020).
    pub(super) fn voice_invite_suggestions_for(&self, guild: Id, channel: Id) -> Vec<Id> {
        let Some(guild_data) = self.stores.guild(guild) else {
            return Vec::new();
        };
        let Some(ch) = guild_data.channels.iter().find(|c| c.id == channel) else {
            return Vec::new();
        };
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let in_vc: HashSet<Id> = self
            .stores
            .voice_members(guild, channel)
            .into_iter()
            .map(|vs| vs.user_id)
            .collect();

        // Module 95701 `TA`: vocal channels require CONNECT | VIEW_CHANNEL; others require VIEW_CHANNEL.
        let vocal = matches!(ch.kind, ChannelKind::Voice | ChannelKind::Other(13));
        let required_perm = if vocal {
            permissions::CONNECT | permissions::VIEW_CHANNEL
        } else {
            permissions::VIEW_CHANNEL
        };

        // Module 812020: affinities map excludes blocked and ignored users.
        let affinities: HashMap<Id, f64> = now_playing::affinities(self.affinities_body())
            .into_iter()
            .filter(|a| !self.is_blocked(a.user) && !self.stores.is_ignored(a.user))
            .map(|a| (a.user, a.voice_probability))
            .collect();

        let mut candidates: Vec<(Id, f64)> = Vec::new();
        for member in self.stores.members.of(guild) {
            let uid = member.user.id;
            if Some(uid) == me || in_vc.contains(&uid) {
                continue;
            }
            let perms = permissions::member_channel_permissions(guild_data, ch, uid, &member.roles);
            // Module 488926 `w`: pending members keep only LURKER (VIEW_CHANNEL | READ_MESSAGE_HISTORY),
            // which lacks CONNECT; guild owner bypasses `w`.
            let pending_blocks_connect =
                vocal && member.pending && guild_data.owner_id != Some(uid);
            if pending_blocks_connect || (perms & required_perm) != required_perm {
                continue;
            }
            let prob = affinities.get(&uid).copied().unwrap_or(0.);
            candidates.push((uid, prob));
        }

        // Stable descending sort by `vcProbability`, matching JS `d.sort((a, b) => A(b.id) - A(a.id))`.
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        candidates
            .into_iter()
            .take(MAX_SUGGESTIONS)
            .map(|(uid, _)| uid)
            .collect()
    }

    /// Requests guild avatars and avatar decorations for the currently suggested members (`778768`).
    pub(super) fn request_voice_invite_images(&mut self) {
        if !self.vv.invite_suggestions.open {
            return;
        }
        let Some((guild, channel)) = self.voice_invite_popover_target() else {
            return;
        };
        self.request_voice_invite_images_for(guild, channel);
    }

    pub(super) fn request_voice_invite_images_for(&mut self, guild: Id, channel: Id) {
        let suggestions = self.voice_invite_suggestions_for(guild, channel);
        let side = super::cdn::side_for(24., self.ui_scale.get());
        for uid in suggestions {
            let user = self
                .stores
                .users
                .get(&uid)
                .cloned()
                .or_else(|| self.stores.members.get(guild, uid).map(|m| m.user.clone()));
            let Some(user) = user else {
                continue;
            };
            let (avatar_key, avatar_url) = self.guild_avatar_source_at(&user, Some(guild), side);
            self.request_image(avatar_key, avatar_url);
            if let Some(deco) = self.equipped_decoration_in(&user, Some(guild)).cloned() {
                self.request_image(
                    super::member_avatars::decoration_static_key(&deco),
                    deco.static_url(),
                );
            }
        }
    }

    /// Second line of a suggestion row (modules 778768, 714114, 10862, 566903, 835072, 864436):
    /// discoverable visible voice channel with its icon, else first non-custom/non-hang activity
    /// text with its icon.
    pub(super) fn voice_invite_sublabel(&self, guild: Id, uid: Id) -> Option<SubLabel> {
        if let Some(voice) = self.voice_invite_user_voice_sublabel(uid) {
            return Some(voice);
        }
        let presence = self.stores.presence.get(uid, Some(guild))?;
        let activity = presence
            .activities
            .as_slice()
            .iter()
            .find(|a| !matches!(a["type"].as_u64(), Some(4 | 6)))?;
        let text = activity_sublabel_text(activity)?;
        let glyph = activity_sublabel_icon(activity);
        Some(SubLabel { icon: glyph, text })
    }

    /// Module 714114 (`useUserVoiceChannel`) + module 10862 (`VoiceChannelIcon`) + module 47167 (channel name).
    fn voice_invite_user_voice_sublabel(&self, uid: Id) -> Option<SubLabel> {
        for (&vs_guild, states) in &self.stores.voice_states {
            let Some(state) = states
                .iter()
                .find(|vs| vs.user_id == uid && vs.channel_id != 0 && vs.discoverable != Some(false))
            else {
                continue;
            };
            if vs_guild == 0 {
                let dm = self
                    .stores
                    .private_channels
                    .iter()
                    .find(|dm| dm.id == state.channel_id)?;
                let name = if let Some(custom) = dm.name.as_deref().filter(|s| !s.is_empty()) {
                    custom.to_owned()
                } else {
                    let names: Vec<String> = dm
                        .recipients
                        .iter()
                        .filter_map(|id| self.stores.users.get(id))
                        .map(|u| u.display_name().to_owned())
                        .collect();
                    if names.is_empty() {
                        continue;
                    }
                    names.join(", ")
                };
                return Some(SubLabel {
                    icon: Some("dm_call"),
                    text: name,
                });
            }
            let vg = self.stores.guild(vs_guild)?;
            let vc = vg.channels.iter().find(|ch| ch.id == state.channel_id)?;
            if !self.my_permission(vs_guild, Some(vc), permissions::VIEW_CHANNEL) {
                continue;
            }
            let can_connect = self.my_permission(vs_guild, Some(vc), permissions::CONNECT);
            let glyph = super::voice_badge::vocal_glyph(vg, vc, can_connect);
            return Some(SubLabel {
                icon: Some(glyph),
                text: vc.name.clone(),
            });
        }
        None
    }

    /// Click handler on a suggestion row (modules 778768, 958590, 774300):
    /// reuses any cached invite for `channel`, or creates one once per channel, then sends the invite
    /// link to `uid` as a DM. Marks the row `Sent` only after the DM send succeeds.
    pub(super) fn voice_invite_send_to_user(
        &mut self,
        guild: Id,
        channel: Id,
        uid: Id,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.vv.invite_suggestions.sent.get(&uid),
            Some(SendState::Sending | SendState::Sent)
        ) {
            return;
        }
        self.vv
            .invite_suggestions
            .sent
            .insert(uid, SendState::Sending);

        if let Some(code) = self.invite_codes.get(&channel).cloned() {
            let link = format!("https://discord.gg/{code}");
            if !self.send_voice_invite_dm(uid, link) {
                self.vv.invite_suggestions.sent.remove(&uid);
            }
            cx.notify();
            return;
        }

        let can_create = self.stores.guild(guild).is_some_and(|g| {
            g.channels
                .iter()
                .find(|c| c.id == channel)
                .is_some_and(|ch| {
                    self.my_permission(guild, Some(ch), permissions::CREATE_INSTANT_INVITE)
                })
        });
        if !can_create {
            self.vv.invite_suggestions.sent.remove(&uid);
            cx.notify();
            return;
        }

        self.vv
            .invite_suggestions
            .pending_invite_users
            .entry(channel)
            .or_default()
            .push(uid);

        if self
            .vv
            .invite_suggestions
            .creating_invite_for
            .insert(channel)
        {
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("{CREATE_KEY_PREFIX}{channel}")),
                method: reqwest::Method::POST,
                route: format!("/channels/{channel}/invites"),
                body: Some(json!({})),
            });
        }
        cx.notify();
    }

    /// Handles `Update::Fetched` for `voice-invite-create:{channel}`: caches the invite code and
    /// dispatches DM sends for every waiting user, or resets rows back to normal on failure.
    pub(super) fn voice_invite_create_answered(
        &mut self,
        rest: &str,
        report: &Value,
        cx: &mut Context<Self>,
    ) {
        let Ok(channel) = rest.parse::<Id>() else {
            return;
        };
        self.vv
            .invite_suggestions
            .creating_invite_for
            .remove(&channel);
        let waiting = self
            .vv
            .invite_suggestions
            .pending_invite_users
            .remove(&channel)
            .unwrap_or_default();
        let code = (report["ok"].as_bool() == Some(true))
            .then(|| report["body"]["code"].as_str())
            .flatten()
            .filter(|c| !c.is_empty())
            .map(str::to_owned);

        if let Some(code) = code {
            self.invite_codes.insert(channel, code.clone());
            let link = format!("https://discord.gg/{code}");
            for uid in waiting {
                if !self.send_voice_invite_dm(uid, link.clone()) {
                    self.vv.invite_suggestions.sent.remove(&uid);
                }
            }
        } else {
            for uid in waiting {
                self.vv.invite_suggestions.sent.remove(&uid);
            }
        }
        cx.notify();
    }

    /// Sends the invite text in an already-known DM channel and tracks its nonce.
    pub(super) fn send_voice_invite_dm_in_channel(
        &mut self,
        user: Id,
        dm_channel: Id,
        content: String,
    ) -> bool {
        let Some(nonce) = self.start_local_text_nonce(dm_channel, content) else {
            return false;
        };
        self.vv
            .invite_suggestions
            .sending_nonces
            .insert(nonce, user);
        true
    }

    /// Called if creating the recipient's DM failed before any message was sent.
    pub(super) fn voice_invite_send_failed(&mut self, user: Id) {
        self.vv.invite_suggestions.sent.remove(&user);
    }

    /// Called from `send_finished` when a DM message send finishes (`774300` callback).
    pub(super) fn voice_invite_dm_send_ended(
        &mut self,
        nonce: &str,
        ok: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(uid) = self.vv.invite_suggestions.sending_nonces.remove(nonce) else {
            return;
        };
        if ok {
            self.vv
                .invite_suggestions
                .sent
                .insert(uid, SendState::Sent);
        } else {
            self.vv.invite_suggestions.sent.remove(&uid);
        }
        cx.notify();
    }

    fn voice_invite_popover_target(&self) -> Option<(Id, Id)> {
        if let Some(call) = self.call.as_ref()
            && call.connected
            && call.guild != 0
        {
            return Some((call.guild, call.channel));
        }
        #[cfg(feature = "capture")]
        if self.vv.invite_suggestions.script_open {
            return self.guild.zip(self.channel);
        }
        None
    }

    /// Module 778768 (`popover_d8EjQE`): 260px popover to the right of the "Invite to Voice" row
    /// (`align: "top"`, `spacing: 17`), top 5 suggestions + `"See more..."` (`NOP3Ry`) footer.
    pub(super) fn voice_invite_suggestions_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.vv.invite_suggestions.open {
            return None;
        }
        let (guild, channel) = self.voice_invite_popover_target()?;
        let suggestions = self.voice_invite_suggestions_for(guild, channel);
        let row_count = suggestions.len() + 1;
        let est_height = 16. + row_count as f32 * 40. + row_count.saturating_sub(1) as f32 * 2.;
        let anchor = self.tip_anchors.borrow().get(ROW_ANCHOR_KEY).copied();
        let position = match anchor {
            Some(bounds) => popover_position(
                bounds,
                gpui::size(px(POPOVER_WIDTH), px(est_height)),
                self.viewport,
            ),
            None => {
                #[cfg(feature = "capture")]
                if self.vv.invite_suggestions.script_open {
                    point(px(329.), px(140.))
                } else {
                    return None;
                }
                #[cfg(not(feature = "capture"))]
                return None;
            }
        };

        let rows: Vec<AnyElement> = suggestions
            .into_iter()
            .filter_map(|uid| {
                let member = self.stores.members.get(guild, uid)?;
                let user = self.stores.users.get(&uid).unwrap_or(&member.user);
                // Module 778768: `Q = F.Ay.getName(t)` (global display name / username).
                let name = user.display_name().to_owned();
                let raw_status = self
                    .stores
                    .presence
                    .get(uid, Some(guild))
                    .map_or("offline", |p| p.status.as_str());
                let avatar_status = member_row_avatar_status(raw_status);
                let row_hovered = self.vv.invite_suggestions.hovered_user == Some(uid);
                let avatar = self.decorated_avatar_custom(
                    user,
                    AvatarOptions {
                        guild: Some(guild),
                        status: avatar_status,
                        size: AvatarSize::Small24,
                        probe: false,
                        hovered: row_hovered,
                        only_animate_decoration_on_hover: true,
                        typing: false,
                        avatar_override: None,
                        decoration_override: None,
                        speaking_ring: None,
                        tile_scope: "voice-invite-sugg",
                    },
                    cx,
                );
                let sublabel = self.voice_invite_sublabel(guild, uid);
                let send_state = self.vv.invite_suggestions.sent.get(&uid).copied();
                let disabled = send_state.is_some();
                let row_group = SharedString::from(format!("voice-invite-sugg-grp-{uid}"));

                let trailing: AnyElement = match send_state {
                    None => div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(
                            "user_plus",
                            18.,
                            if row_hovered {
                                "--icon-subtle"
                            } else {
                                "--channels-default"
                            },
                        ))
                        .into_any_element(),
                    Some(SendState::Sending) => sending_dots(uid),
                    Some(SendState::Sent) => div()
                        .px(px(4.))
                        .flex_none()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::t("8BEiNn"))
                        .into_any_element(),
                };

                Some(
                    div()
                        .id(SharedString::from(format!("voice-invite-sugg-{uid}")))
                        .group(row_group)
                        .h(px(40.))
                        .w_full()
                        .p(px(8.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .when(!disabled, |row| {
                            row.cursor_pointer()
                                .hover(|s| s.bg(color("--background-mod-subtle")))
                        })
                        .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                            if *inside {
                                if this.vv.invite_suggestions.hovered_user != Some(uid) {
                                    this.vv.invite_suggestions.hovered_user = Some(uid);
                                    cx.notify();
                                }
                            } else if this.vv.invite_suggestions.hovered_user == Some(uid) {
                                this.vv.invite_suggestions.hovered_user = None;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !disabled {
                                this.voice_invite_send_to_user(guild, channel, uid, cx);
                            }
                        }))
                        .child(avatar)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-default"))
                                        .child(crate::emoji_font::name(name)),
                                )
                                .when_some(sublabel, |col, sub| {
                                    col.child(
                                        div()
                                            .min_w(px(0.))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .when_some(sub.icon, |row, glyph| {
                                                row.child(icon(glyph, 12., "--green-new-38"))
                                            })
                                            .child(
                                                div()
                                                    .min_w(px(0.))
                                                    .truncate()
                                                    .text_size(px(12.))
                                                    .line_height(px(16.))
                                                    .font_weight(FontWeight(500.))
                                                    .text_color(color("--text-status-online"))
                                                    .child(sub.text),
                                            ),
                                    )
                                }),
                        )
                        .child(trailing)
                        .into_any_element(),
                )
            })
            .collect();

        let mut card = div()
            .id("voice-invite-suggestions-popover")
            .occlude()
            .w(px(POPOVER_WIDTH))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .shadow(vec![shadow_high()])
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                let (entered, became_inactive) = this.vv.invite_suggestions.on_popover_hover(
                    *inside,
                    Instant::now(),
                    super::motion::reduced(),
                );
                if entered {
                    cx.notify();
                } else if became_inactive {
                    this.schedule_voice_invite_popover_close(cx);
                    if !super::motion::reduced() {
                        this.schedule_voice_invite_timeout(cx);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.voice_invite_close_popover(Some(window), cx);
            }))
            .children(rows)
            .child(
                div()
                    .id("voice-invite-see-more")
                    .h(px(40.))
                    .w_full()
                    .p(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color("--background-mod-subtle")))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("audit_group", 18., "--channels-default")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-default"))
                            .child(dc_intl::t("NOP3Ry")),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.voice_invite_close_popover(Some(window), cx);
                        this.open_invite_for(channel, InviteTarget::Server, cx);
                    })),
            );

        if let Some(handle) = self.vv.invite_suggestions.popover_focus.as_ref() {
            card = card.track_focus(handle);
        }

        Some(
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(position)
                    .snap_to_window_with_margin(px(POPOVER_MARGIN))
                    .child(card),
            )
            .with_priority(60)
            .into_any_element(),
        )
    }

    /// Capture harness: `voice-invite-suggestions [open|close]` (module 778768).
    #[cfg(feature = "capture")]
    pub(crate) fn script_voice_invite_suggestions(
        &mut self,
        arg: &str,
        cx: &mut Context<Self>,
    ) -> String {
        if arg.eq_ignore_ascii_case("close") {
            self.vv.invite_suggestions.script_open = false;
            self.vv.invite_suggestions.open = false;
            self.vv.invite_suggestions.force_open = false;
            cx.notify();
            return "voice-invite-suggestions: closed".to_owned();
        }
        self.vv.invite_suggestions.script_open = true;
        self.vv.invite_suggestions.open = true;
        self.request_voice_invite_images();
        cx.notify();
        "voice-invite-suggestions: open".to_owned()
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use crate::net::{Request, RequestQueue, Update, request_channel};
    use dc_state::{Guild, User, VoiceState, permissions};
    use gpui::{Bounds, Entity, VisualTestContext, size};

    const GUILD: Id = 100;
    const VC_A: Id = 200;
    const VC_B: Id = 201;
    const TEXT_CH: Id = 202;
    const ME: Id = 1;

    fn make_guild(guild_id: Id, owner_id: Id, everyone_perms: u64) -> Guild {
        Guild::from_value(&json!({
            "id": guild_id.to_string(),
            "name": "Test Server",
            "owner_id": owner_id.to_string(),
            "channels": [
                {"id": TEXT_CH.to_string(), "type": 0, "name": "general"},
                {"id": VC_A.to_string(), "type": 2, "name": "Lounge"},
                {"id": VC_B.to_string(), "type": 2, "name": "Gaming"}
            ],
            "roles": [{
                "id": guild_id.to_string(),
                "name": "@everyone",
                "permissions": everyone_perms.to_string()
            }]
        }))
        .unwrap()
    }

    fn add_member(
        root: &mut Root,
        guild: Id,
        uid: Id,
        username: &str,
        pending: bool,
        server_avatar: Option<&str>,
        deco_asset: Option<&str>,
    ) {
        let mut user_val = json!({
            "id": uid.to_string(),
            "username": username,
            "global_name": username,
            "discriminator": "0",
            "avatar": format!("global_{uid}"),
        });
        if let Some(asset) = deco_asset {
            user_val["avatar_decoration_data"] = json!({
                "asset": asset,
                "sku_id": format!("{}", 9000 + uid),
            });
        }
        let mut member_val = json!({
            "user": user_val,
            "roles": [],
            "pending": pending,
        });
        if let Some(hash) = server_avatar {
            member_val["avatar"] = json!(hash);
        }
        if let Some(user) = User::from_value(&user_val) {
            root.stores.users.insert(uid, user);
        }
        root.stores.members.apply_member(guild, &member_val, None);
    }

    fn setup_root(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, _| {
            root.stores.current_user = Some(User {
                id: ME,
                username: "me".to_owned(),
                ..User::default()
            });
            let perms = permissions::VIEW_CHANNEL
                | permissions::CONNECT
                | permissions::CREATE_INSTANT_INVITE;
            root.stores.guilds = vec![make_guild(GUILD, ME, perms)];
            root.guild = Some(GUILD);
            root.channel = Some(TEXT_CH);
        });
        (root, queue, cx)
    }

    fn with_app(
        f: impl FnOnce(Entity<Root>, RequestQueue, &mut VisualTestContext) + Send + 'static,
    ) {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || {
                let mut app = gpui::TestAppContext::single();
                let (root, queue, cx) = setup_root(&mut app);
                f(root, queue, cx);
            })
            .expect("spawn voice_invite_suggestions test thread")
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
    }

    fn drain_requests(queue: &mut RequestQueue) -> Vec<Request> {
        let mut out = Vec::new();
        while let Some(req) = queue.try_recv() {
            out.push(req);
        }
        out
    }

    #[test]
    fn resting_pointer_does_not_open_on_join_rejoin_move_or_reconnect() {
        let mut state = State::default();
        let t0 = Instant::now();
        let rest = point(px(120.), px(240.));

        // 1. Initial join: popover stays closed; resting pointer and zero-delta moves do not open it.
        assert!(state.on_connected(VC_A, true, t0, false));
        assert!(!state.open);
        assert!(!state.row_hovered);
        state.resting_recorded.set(true);
        state.resting_pointer.set(Some(rest));
        assert!(!state.on_row_pointer_move(rest));
        assert!(!state.open);

        // Real pointer movement within the row opens it.
        assert!(state.on_row_pointer_move(point(px(124.), px(240.))));
        assert!(state.open);
        assert!(state.row_hovered);

        // 2. Reconnect on same channel: closes popover and re-arms resting pointer guard.
        state.on_disconnect_for_reconnect();
        assert!(!state.open);
        assert!(!state.row_hovered);
        state.on_connected(VC_A, false, t0 + Duration::from_secs(1), false);
        assert!(!state.open);
        state.resting_recorded.set(true);
        state.resting_pointer.set(Some(rest));
        assert!(!state.on_row_pointer_move(rest));
        assert!(!state.open);

        // 3. Channel move (VC_A -> VC_B): resets state, popover stays closed.
        state.clear();
        assert!(state.on_connected(VC_B, true, t0 + Duration::from_secs(2), false));
        assert!(!state.open);
        state.resting_recorded.set(true);
        state.resting_pointer.set(Some(rest));
        assert!(!state.on_row_pointer_move(rest));
        assert!(!state.open);

        // 4. Leave and rejoin VC_A: fresh row, popover stays closed.
        state.clear();
        assert!(state.on_connected(VC_A, true, t0 + Duration::from_secs(3), false));
        assert!(!state.open);
    }

    #[test]
    fn popover_closes_150ms_after_leaving_both_row_and_popover() {
        with_app(|root, _queue, cx| {
            root.update(cx, |root, cx| {
                root.voice_invite_on_connected(VC_A, true, cx);
                assert!(root
                    .vv
                    .invite_suggestions
                    .on_row_pointer_move(point(px(100.), px(200.))));
                assert!(root.vv.invite_suggestions.open);

                // Leave row -> schedule 150ms close.
                let inactive = root
                    .vv
                    .invite_suggestions
                    .on_row_leave(Instant::now(), false);
                assert!(inactive);
                root.schedule_voice_invite_popover_close(cx);
            });

            // 80ms later, pointer enters the popover -> cancels the 150ms close.
            cx.background_executor
                .advance_clock(Duration::from_millis(80));
            cx.run_until_parked();
            root.update(cx, |root, _| {
                assert!(root.vv.invite_suggestions.open);
                let (entered, inactive) = root
                    .vv
                    .invite_suggestions
                    .on_popover_hover(true, Instant::now(), false);
                assert!(entered && !inactive);
            });

            // Even after another 200ms, popover remains open while hovered.
            cx.background_executor
                .advance_clock(Duration::from_millis(200));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.vv.invite_suggestions.open);
            });

            // Leave popover -> closes 150ms later, not immediately.
            root.update(cx, |root, cx| {
                let (_, inactive) = root
                    .vv
                    .invite_suggestions
                    .on_popover_hover(false, Instant::now(), false);
                assert!(inactive);
                root.schedule_voice_invite_popover_close(cx);
                assert!(root.vv.invite_suggestions.open);
            });

            cx.background_executor
                .advance_clock(Duration::from_millis(100));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.vv.invite_suggestions.open);
            });

            cx.background_executor
                .advance_clock(Duration::from_millis(60));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(!root.vv.invite_suggestions.open);
            });
        });
    }

    #[test]
    fn chevron_force_opens_with_focus_and_escape_restores_row_focus() {
        with_app(|root, _queue, cx| {
            root.update(cx, |root, cx| {
                root.voice_invite_on_connected(VC_A, true, cx);
                assert!(!root.vv.invite_suggestions.open);
                assert!(!root.vv.invite_suggestions.force_open);
            });

            // Force-open via chevron sets open + force_open and focuses the popover handle.
            cx.update(|window, app| {
                root.update(app, |root, cx| {
                    root.voice_invite_force_open(GUILD, VC_A, window, cx);
                    assert!(root.vv.invite_suggestions.open);
                    assert!(root.vv.invite_suggestions.force_open);
                    let pop_focus = root.vv.invite_suggestions.popover_focus.as_ref().unwrap();
                    assert!(pop_focus.is_focused(window));

                    // Closing returns focus to the sidebar row handle.
                    root.voice_invite_close_popover(Some(window), cx);
                    assert!(!root.vv.invite_suggestions.open);
                    assert!(!root.vv.invite_suggestions.force_open);
                    let row_focus = root.vv.invite_suggestions.row_focus.as_ref().unwrap();
                    assert!(row_focus.is_focused(window));

                    // Opening the invite modal from the row targets VC_A, not TEXT_CH.
                    root.open_invite_for(VC_A, InviteTarget::Server, cx);
                    assert_eq!(root.invite.as_ref().map(|inv| inv.channel), Some(VC_A));
                });
            });
        });
    }

    #[test]
    fn timer_restarts_after_hover_and_row_height_animates_200ms() {
        let mut state = State::default();
        let t0 = Instant::now();
        assert!(state.on_connected(VC_A, true, t0, false));

        // Opening height animation: 0 -> 32px in 200ms with ease-out quart.
        let (h0, anim0) = state.row_height_at(t0, false);
        assert_eq!(h0, 0.);
        assert!(anim0);
        let (h_mid, anim_mid) = state.row_height_at(t0 + Duration::from_millis(100), false);
        assert!(h_mid > 29. && h_mid < 31., "ease-out quart at 0.5 is 30px, got {h_mid}");
        assert!(anim_mid);
        let (h_end, anim_end) = state.row_height_at(t0 + Duration::from_millis(200), false);
        assert_eq!(h_end, ROW_HEIGHT);
        assert!(!anim_end);

        // 7 seconds pass -> timer progress is 0.7.
        let t7 = t0 + Duration::from_secs(7);
        assert!(
            (timer_progress(state.is_active(), state.timer_started, t7) - 0.7).abs() < 0.01
        );

        // Hover pauses and resets timer progress to 0.
        assert!(state.on_row_pointer_move(point(px(50.), px(50.))));
        assert!(state.timer_started.is_none());
        assert_eq!(
            timer_progress(
                state.is_active(),
                state.timer_started,
                t7 + Duration::from_secs(5)
            ),
            0.
        );

        // Leaving at t12 restarts a FULL 10-second countdown from t12 (not t0).
        let t12 = t0 + Duration::from_secs(12);
        assert!(state.on_row_leave(t12, false));
        assert_eq!(state.timer_started, Some(t12));
        assert_eq!(
            timer_progress(state.is_active(), state.timer_started, t12),
            0.
        );
        assert!(
            (timer_progress(
                state.is_active(),
                state.timer_started,
                t12 + Duration::from_secs(5)
            ) - 0.5)
                .abs()
                < 0.01
        );

        // Dismiss collapse animation: 32 -> 0px over 200ms.
        let t22 = t12 + Duration::from_secs(10);
        assert!(state.begin_dismiss(t22, false));
        assert!(!state.dismissed);
        let (hc0, canim0) = state.row_height_at(t22, false);
        assert_eq!(hc0, ROW_HEIGHT);
        assert!(canim0);
        let (hc_mid, canim_mid) = state.row_height_at(t22 + Duration::from_millis(100), false);
        assert!(hc_mid > 1. && hc_mid < 3., "got {hc_mid}");
        assert!(canim_mid);
        let (hc_end, canim_end) = state.row_height_at(t22 + Duration::from_millis(200), false);
        assert_eq!(hc_end, 0.);
        assert!(!canim_end);

        // Under reduced motion, height is instant and dismiss is immediate.
        let mut rm = State::default();
        assert!(!rm.on_connected(VC_A, true, t0, true));
        assert_eq!(rm.row_height_at(t0, true), (ROW_HEIGHT, false));
        assert!(!rm.begin_dismiss(t0, true));
        assert!(rm.dismissed);
    }

    #[test]
    fn popover_placement_right_top_17px_clamped_in_viewport() {
        let pop = size(px(POPOVER_WIDTH), px(250.));

        // Standard sidebar (right=280, top=160): placed at x = 297, y = 160.
        let anchor = Bounds::new(point(px(108.), px(160.)), size(px(172.), px(32.)));
        assert_eq!(
            popover_position(anchor, pop, (1280., 800.)),
            point(px(297.), px(160.))
        );

        // Resized wide sidebar (right=420, top=320): follows right edge + 17px.
        let wide = Bounds::new(point(px(108.), px(320.)), size(px(312.), px(32.)));
        assert_eq!(
            popover_position(wide, pop, (1280., 800.)),
            point(px(437.), px(320.))
        );

        // Scrolled near bottom of window (top=700 in 800px viewport): clamped to 800 - 250 - 8 = 542.
        let low = Bounds::new(point(px(108.), px(700.)), size(px(172.), px(32.)));
        assert_eq!(
            popover_position(low, pop, (1280., 800.)),
            point(px(297.), px(542.))
        );

        // Narrow window where right + 17 + 260 > vw - 8: clamped inside right margin.
        let narrow_pos = popover_position(wide, pop, (520., 800.));
        assert_eq!(narrow_pos, point(px(520. - POPOVER_WIDTH - POPOVER_MARGIN), px(320.)));
    }

    #[test]
    fn suggestions_filter_guild_members_connect_perm_and_sort_by_vc_probability() {
        with_app(|root, _queue, cx| {
            root.update(cx, |root, _| {
                // Deny CONNECT to user 30 and VIEW_CHANNEL to user 31 on VC_A.
                if let Some(ch) = root.stores.guilds[0]
                    .channels
                    .iter_mut()
                    .find(|c| c.id == VC_A)
                {
                    ch.overwrites.push(permissions::Overwrite {
                        id: 30,
                        kind: 1,
                        allow: 0,
                        deny: permissions::CONNECT,
                    });
                    ch.overwrites.push(permissions::Overwrite {
                        id: 31,
                        kind: 1,
                        allow: 0,
                        deny: permissions::VIEW_CHANNEL,
                    });
                }

                // Current user and members of this guild.
                add_member(root, GUILD, ME, "me", false, None, None);
                add_member(root, GUILD, 10, "alice", false, None, None);
                add_member(root, GUILD, 11, "bob", false, None, None);
                add_member(root, GUILD, 12, "carol", false, None, None);
                add_member(root, GUILD, 13, "dave", false, None, None);
                add_member(root, GUILD, 14, "erin", false, None, None);
                add_member(root, GUILD, 15, "frank", false, None, None);
                add_member(root, GUILD, 20, "in_call", false, None, None);
                add_member(root, GUILD, 30, "no_connect", false, None, None);
                add_member(root, GUILD, 31, "no_view", false, None, None);
                add_member(root, GUILD, 32, "pending_user", true, None, None);

                // Non-member in `stores.users` with huge vcProbability: must NOT appear.
                root.stores.users.insert(
                    99,
                    User {
                        id: 99,
                        username: "outsider".to_owned(),
                        ..User::default()
                    },
                );

                // User 20 is already in VC_A.
                root.stores.voice_states.insert(
                    GUILD,
                    vec![VoiceState {
                        user_id: 20,
                        channel_id: VC_A,
                        ..VoiceState::default()
                    }],
                );

                // Affinities from Active Now (`vc_probability`): 14 > 12 > 10 > 15 > 11 > 13.
                // User 13 is blocked so its affinity is ignored (module 812020).
                root.stores.relationships.insert(13, 2);
                root.active_now_fetched(
                    super::super::active_now::AFFINITIES,
                    &json!({
                        "user_affinities": [
                            {"other_user_id": "99", "vc_probability": 0.99},
                            {"other_user_id": "20", "vc_probability": 0.98},
                            {"other_user_id": "30", "vc_probability": 0.97},
                            {"other_user_id": "13", "vc_probability": 0.95},
                            {"other_user_id": "14", "vc_probability": 0.90},
                            {"other_user_id": "12", "vc_probability": 0.70},
                            {"other_user_id": "10", "vc_probability": 0.50},
                            {"other_user_id": "15", "vc_probability": 0.30},
                            {"other_user_id": "11", "vc_probability": 0.10}
                        ]
                    }),
                );

                let list = root.voice_invite_suggestions_for(GUILD, VC_A);
                assert_eq!(list, vec![14, 12, 10, 15, 11]);
                assert!(!list.contains(&ME));
                assert!(!list.contains(&99));
                assert!(!list.contains(&20));
                assert!(!list.contains(&30));
                assert!(!list.contains(&31));
                assert!(!list.contains(&32));
            });
        });
    }

    #[test]
    fn opening_popover_requests_server_avatars_and_decorations() {
        with_app(|root, mut queue, cx| {
            root.update(cx, |root, _| {
                add_member(
                    root,
                    GUILD,
                    10,
                    "alice",
                    false,
                    Some("srv_hash_10"),
                    Some("deco_asset_10"),
                );
                add_member(root, GUILD, 11, "bob", false, None, None);
                drain_requests(&mut queue);

                root.request_voice_invite_images_for(GUILD, VC_A);
                let reqs = drain_requests(&mut queue);
                let urls: Vec<String> = reqs
                    .into_iter()
                    .filter_map(|r| match r {
                        Request::Image { url, .. } => Some(url),
                        _ => None,
                    })
                    .collect();

                assert!(
                    urls.iter()
                        .any(|u| u.contains("/guilds/100/users/10/avatars/srv_hash_10")),
                    "expected server avatar request for user 10, got {urls:?}"
                );
                assert!(
                    urls.iter().any(|u| u.contains("/collectibles-shop/9010/static")),
                    "expected decoration request for user 10, got {urls:?}"
                );
                assert!(
                    urls.iter().any(|u| u.contains("/avatars/11/global_11")),
                    "expected global avatar request for user 11, got {urls:?}"
                );
                // Offline members hide status dot; online members show it.
                assert_eq!(member_row_avatar_status("offline"), "hidden");
                assert_eq!(member_row_avatar_status("online"), "online");
            });
        });
    }

    #[test]
    fn sublabel_prefers_discoverable_voice_channel_over_activity_with_icons() {
        with_app(|root, _queue, cx| {
            root.update(cx, |root, _| {
                add_member(root, GUILD, 10, "alice", false, None, None);
                // Presence with custom status (type 4), hang status (type 6), and playing game (type 0).
                root.stores.presence.dispatch(
                    "PRESENCE_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(),
                        "user": {"id": "10"},
                        "status": "online",
                        "activities": [
                            {"type": 4, "name": "Custom Status", "state": "chilling"},
                            {"type": 6, "name": "Hang Status", "state": "eating"},
                            {"type": 0, "name": "Hollow Knight"}
                        ]
                    }),
                );
                // Without voice state, shows game activity + GameControllerIcon.
                assert_eq!(
                    root.voice_invite_sublabel(GUILD, 10),
                    Some(SubLabel {
                        icon: Some("activity_game"),
                        text: "Hollow Knight".to_owned(),
                    })
                );

                // In a discoverable viewable voice channel, voice channel wins over game activity.
                root.stores.voice_states.insert(
                    GUILD,
                    vec![VoiceState {
                        user_id: 10,
                        channel_id: VC_B,
                        discoverable: Some(true),
                        ..VoiceState::default()
                    }],
                );
                assert_eq!(
                    root.voice_invite_sublabel(GUILD, 10),
                    Some(SubLabel {
                        icon: Some("voice_channel"),
                        text: "Gaming".to_owned(),
                    })
                );

                // Non-discoverable voice state falls back to activity.
                root.stores.voice_states.get_mut(&GUILD).unwrap()[0].discoverable = Some(false);
                assert_eq!(
                    root.voice_invite_sublabel(GUILD, 10),
                    Some(SubLabel {
                        icon: Some("activity_game"),
                        text: "Hollow Knight".to_owned(),
                    })
                );
            });
        });

        // Activity type icon & display_type mapping (566903 / 835072).
        assert_eq!(
            activity_sublabel_icon(&json!({"type": 2, "name": "Spotify"})),
            Some("activity_music")
        );
        assert_eq!(
            activity_sublabel_icon(&json!({"type": 3, "name": "YouTube"})),
            Some("activity_tv")
        );
        assert_eq!(
            activity_sublabel_icon(&json!({"type": 0, "name": "Watch Together", "flags": 256})),
            Some("apps")
        );
        assert_eq!(
            activity_sublabel_text(&json!({
                "type": 2,
                "name": "Spotify",
                "details": "Song Title",
                "state": "Artist",
                "status_display_type": 2
            })),
            Some("Song Title".to_owned())
        );
    }

    #[test]
    fn invite_created_once_reused_and_sent_as_dm_with_failure_reset() {
        with_app(|root, mut queue, cx| {
            let dm_b: Id = 5002;
            let dm_a: Id = 5001;

            root.update(cx, |root, cx| {
                add_member(root, GUILD, 10, "alice", false, None, None);
                add_member(root, GUILD, 11, "bob", false, None, None);
                add_member(root, GUILD, 12, "carol", false, None, None);

                // Bob (11) and Carol (12) already have 1:1 DM channels; Alice (10) does not.
                root.stores.add_private_channel(&json!({
                    "id": dm_b.to_string(),
                    "type": 1,
                    "recipients": [{"id": "11", "username": "bob"}]
                }));
                root.stores.add_private_channel(&json!({
                    "id": "5003",
                    "type": 1,
                    "recipients": [{"id": "12", "username": "carol"}]
                }));

                // Connecting & hovering queues ZERO invite/DM requests.
                root.voice_invite_on_connected(VC_A, true, cx);
                root.vv
                    .invite_suggestions
                    .on_row_pointer_move(point(px(100.), px(100.)));
                let reqs = drain_requests(&mut queue);
                assert!(
                    reqs.iter().all(|r| !matches!(
                        r,
                        Request::Rest { .. } | Request::Send { .. } | Request::SendLocal { .. }
                    )),
                    "nothing may be sent without a click"
                );

                // Click Alice (10) and Bob (11) before invite creation finishes: ONLY ONE invite POST.
                root.voice_invite_send_to_user(GUILD, VC_A, 10, cx);
                root.voice_invite_send_to_user(GUILD, VC_A, 11, cx);
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&10),
                    Some(&SendState::Sending)
                );
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&11),
                    Some(&SendState::Sending)
                );
                let reqs = drain_requests(&mut queue);
                let invite_posts: Vec<_> = reqs
                    .iter()
                    .filter(|r| matches!(r, Request::Rest { route, .. } if route == "/channels/200/invites"))
                    .collect();
                assert_eq!(invite_posts.len(), 1, "expected exactly 1 invite creation POST");

                // Invite creation succeeds -> caches code, opens DM for Alice, sends DM to Bob.
                root.voice_invite_create_answered(
                    &VC_A.to_string(),
                    &json!({"ok": true, "status": 200, "body": {"code": "vcCode1"}}),
                    cx,
                );
                assert_eq!(root.invite_codes.get(&VC_A).map(String::as_str), Some("vcCode1"));
                // Neither row is Sent yet because DMs haven't finished sending!
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&10),
                    Some(&SendState::Sending)
                );
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&11),
                    Some(&SendState::Sending)
                );

                let reqs = drain_requests(&mut queue);
                let open_dm_key = reqs.iter().find_map(|r| match r {
                    Request::Rest { key, route, .. } if route == "/users/@me/channels" => key.clone(),
                    _ => None,
                });
                assert!(open_dm_key.is_some(), "expected POST /users/@me/channels for Alice");
                let bob_send = reqs.iter().find_map(|r| match r {
                    Request::SendLocal {
                        channel,
                        nonce,
                        content,
                        ..
                    } if *channel == dm_b => Some((nonce.clone(), content.clone())),
                    _ => None,
                });
                let (bob_nonce, bob_content) = bob_send.expect("expected DM send for Bob");
                assert_eq!(bob_content, "https://discord.gg/vcCode1");

                // Complete DM creation for Alice -> enqueues Alice's DM send behind Bob's in-flight send.
                root.apply_update(
                    Update::Fetched {
                        key: open_dm_key.unwrap(),
                        body: json!({
                            "ok": true,
                            "status": 200,
                            "body": {
                                "id": dm_a.to_string(),
                                "type": 1,
                                "recipients": [{"id": "10", "username": "alice"}]
                            }
                        }),
                    },
                    cx,
                );

                // Bob's DM succeeds -> Bob becomes Sent and send_pump dispatches Alice's queued DM send.
                root.apply_update(
                    Update::SendResult {
                        channel: dm_b,
                        nonce: bob_nonce,
                        outcome: crate::send_policy::Outcome::Sent(json!({
                            "id": "9001",
                            "channel_id": dm_b.to_string(),
                            "content": "https://discord.gg/vcCode1",
                            "timestamp": "2026-01-01T00:00:00Z",
                            "author": {"id": ME.to_string(), "username": "me"}
                        })),
                    },
                    cx,
                );
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&11),
                    Some(&SendState::Sent)
                );

                let reqs = drain_requests(&mut queue);
                let alice_nonce = reqs
                    .iter()
                    .find_map(|r| match r {
                        Request::SendLocal {
                            channel,
                            nonce,
                            content,
                            ..
                        } if *channel == dm_a => {
                            assert_eq!(content, "https://discord.gg/vcCode1");
                            Some(nonce.clone())
                        }
                        _ => None,
                    })
                    .expect("expected DM send for Alice after DM creation");

                // Alice's DM fails -> Alice resets to None (normal clickable state).
                root.apply_update(
                    Update::SendResult {
                        channel: dm_a,
                        nonce: alice_nonce,
                        outcome: crate::send_policy::Outcome::Dropped,
                    },
                    cx,
                );
                assert_eq!(root.vv.invite_suggestions.sent.get(&10), None);

                // Clicking Carol (12) reuses cached "vcCode1" with ZERO new invite creation POSTs.
                root.voice_invite_send_to_user(GUILD, VC_A, 12, cx);
                let reqs = drain_requests(&mut queue);
                assert!(
                    reqs.iter()
                        .all(|r| !matches!(r, Request::Rest { route, .. } if route.ends_with("/invites"))),
                    "should reuse cached channel invite instead of creating another"
                );
                assert!(reqs.iter().any(|r| matches!(
                    r,
                    Request::SendLocal { channel: 5003, content, .. } if content == "https://discord.gg/vcCode1"
                )));

                // Failure on a fresh channel's invite creation resets the row back to normal.
                root.voice_invite_send_to_user(GUILD, VC_B, 10, cx);
                assert_eq!(
                    root.vv.invite_suggestions.sent.get(&10),
                    Some(&SendState::Sending)
                );
                root.voice_invite_create_answered(
                    &VC_B.to_string(),
                    &json!({"ok": false, "status": 403, "body": {"message": "Missing Permissions"}}),
                    cx,
                );
                assert_eq!(root.vv.invite_suggestions.sent.get(&10), None);
            });
        });
    }
}
