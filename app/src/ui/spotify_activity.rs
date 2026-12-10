//! Profile playback controls (960549/353411), device actions (981616), Listen Along status bar,
//! and premium dialog (990726).
use super::live_activity::Surface;
use super::motion::{self, Transitions as _};
use super::{Root, avatar_source, color, icon, modal, tooltip};
use crate::{
    net::Request,
    parity::Parity,
    spotify::{Command, FailureReason, Operation, Reply},
};
use dc_state::{
    Id,
    presence::PresenceStore,
    spotify::{PARTY_PREFIX, Resource, StopAction, SyncStep},
};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, div, img, prelude::*, px, svg,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub(super) const ICON_KEY: &str = "text:spotify-user-play-icon";
const METADATA_KEY: &str = "spotify-activity-metadata:";
const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(750);
const DEVICE_POLL_MAX_ATTEMPTS: usize = 36;
/// Support article opened by the host's "What is this?" (`U7N2Hs`) icon in Phoenix (`596339.js` `pX`).
const SPOTIFY_CONNECTION_HELP_URL: &str =
    "https://support.discord.com/hc/articles/360000167212-Discord-Spotify-Connection";

#[derive(Default)]
pub(super) struct Actions {
    next: u64,
    pending: HashMap<u64, Pending>,
    pub premium_dialog: bool,
    /// Active refcounted op 37 non-friend member subscription `(guild_id, user_id)`.
    pub(super) subscribed_member: Option<(Id, Id)>,
    /// Generation counter for the 1.5s device polling loop while waiting after `spotify:` launch.
    device_poll_turn: u64,
    /// Since when the account has been speaking in a voice channel with Spotify playing (`V`), and the count of
    /// speaking changes, so a stale timer knows it is stale.
    speaking_since: Option<std::time::Instant>,
    speaking_turn: u64,
    /// Last `(account_id, syncing, host_end_ms)` sent to the Spotify worker via `Command::SetSyncing`.
    last_sync_hint: Option<(String, bool, Option<i64>)>,
}

impl Actions {
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

struct Pending {
    user: Id,
    activity: Value,
    sync: bool,
    surface: Surface,
    account: Option<String>,
    track_before: Option<String>,
    waiting_auth: bool,
    waiting_devices: Option<HashSet<String>>,
    launched_protocol: bool,
    waiting_metadata: bool,
    resolved_metadata: Option<Value>,
    loading: bool,
    /// The listen-along's play went out (`ACTIVITY_SYNC`): its reply only completes the click.
    synced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReplyOutcome {
    BeginSync,
    OpenPremium,
    RemovePending,
    Toast { message: String },
    Ignore,
}

fn failure_toast_message(reason: FailureReason) -> String {
    match reason {
        FailureReason::NoActiveDevice => {
            "No active Spotify device found — open Spotify and try again.".to_owned()
        }
        FailureReason::PremiumRequired => "Spotify Premium is required to Listen Along.".to_owned(),
        FailureReason::Restricted => {
            "This Spotify device does not allow remote playback control.".to_owned()
        }
        FailureReason::DeviceIgnored => {
            "Spotify device did not start playback — try switching devices.".to_owned()
        }
        FailureReason::RateLimited(wait) => {
            let secs = wait.as_secs().max(1);
            format!("Spotify is rate limiting requests — try again in {secs}s.")
        }
        FailureReason::Revoked => {
            "Spotify connection expired — reconnect Spotify in Settings.".to_owned()
        }
        FailureReason::Transport | FailureReason::Status(_) => {
            "Could not reach Spotify — please try again.".to_owned()
        }
    }
}

/// Pure decision function for `Root::spotify_reply` of a click that has not synced:
/// - `Reply::Played` and `Reply::Refused` remove the completed `Pending` entry.
/// - `premium_dialog` opens ONLY on `Reply::Premium(false)`, `Reply::PremiumRequired`, or
///   `Reply::Failed(FailureReason::PremiumRequired)`, never on transient 429/502/timeout errors.
fn resolve_reply_outcome(reply: Reply) -> ReplyOutcome {
    match reply {
        Reply::Premium(true) => ReplyOutcome::BeginSync,
        Reply::Premium(false)
        | Reply::PremiumRequired
        | Reply::Failed(FailureReason::PremiumRequired) => ReplyOutcome::OpenPremium,
        Reply::Played | Reply::Refused => ReplyOutcome::RemovePending,
        Reply::RateLimited(wait) => ReplyOutcome::Toast {
            message: failure_toast_message(FailureReason::RateLimited(wait)),
        },
        Reply::Failed(reason) => ReplyOutcome::Toast {
            message: failure_toast_message(reason),
        },
        Reply::Paused | Reply::Controlled => ReplyOutcome::Ignore,
    }
}

/// What leaving a listen-along sends to the Spotify worker, and the clicks it drops. The shared track is paused on
/// the active account when it still plays it (`es` of module 655116); the session's own account always loses its
/// in-flight sync command, so a play sent just before leaving cannot land after it. Pending listen-along clicks
/// are dropped so that a late reply cannot start the session again.
fn leave_operations(
    pending: &mut HashMap<u64, Pending>,
    action: Option<&StopAction>,
    pause_device: Option<String>,
) -> Vec<Operation> {
    pending.retain(|_, pending| !pending.sync);
    let Some(action) = action else {
        return Vec::new();
    };
    let mut operations = Vec::new();
    if let Some(account) = &action.pause_account {
        operations.push(Operation::SyncPause {
            account: account.clone(),
            device: pause_device,
        });
    }
    if action.pause_account.as_deref() != Some(action.account_id.as_str()) {
        operations.push(Operation::SyncStop {
            account: action.account_id.clone(),
        });
    }
    operations
}

/// The `SetSyncing` commands that bring the worker's probe hint from `last` to `desired`.
fn sync_hint_commands(
    last: &mut Option<(String, bool, Option<i64>)>,
    desired: Option<(String, bool, Option<i64>)>,
) -> Vec<Command> {
    if *last == desired {
        return Vec::new();
    }
    let mut commands = Vec::new();
    if let Some((prev_account, true, _)) = last.take()
        && desired
            .as_ref()
            .is_none_or(|(next_account, _, _)| next_account != &prev_account)
    {
        commands.push(Command::SetSyncing {
            account: prev_account,
            syncing: false,
            host_end_ms: None,
        });
    }
    if let Some((account, syncing, host_end_ms)) = desired.clone() {
        commands.push(Command::SetSyncing {
            account,
            syncing,
            host_end_ms,
        });
    }
    *last = desired;
    commands
}

/// Resolves the host's freshest Spotify activity from merged multi-guild presence, falling back
/// to the click-time activity only if presence currently lacks a Spotify entry.
fn resolve_latest_sync_activity(
    presence: &PresenceStore,
    user: Id,
    fallback: &Value,
) -> (Option<Id>, Value) {
    presence
        .spotify_activity_merged(user)
        .map(|(scope, act)| (scope, act.clone()))
        .unwrap_or_else(|| (None, fallback.clone()))
}

fn metadata_route(user: Id, activity: &Value) -> Option<String> {
    let session = activity["session_id"].as_str()?;
    let application = activity["application_id"].as_str().unwrap_or("0");
    let encode = |s: &str| {
        percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
    };
    Some(format!(
        "/users/{user}/sessions/{}/activities/{}/metadata",
        encode(session),
        encode(application)
    ))
}

/// Read only the two SVG paths from the pinned icon module; no downloaded code is executed.
fn user_play_icon(chunk: &str) -> Option<Vec<u8>> {
    if chunk.len() > 16 * 1024 {
        return None;
    }
    let module = chunk
        .split_once("835723(t,n,e)")?
        .1
        .split_once(",711589(")?
        .0;
    let paths: Vec<&str> = module
        .split("d:\"")
        .skip(1)
        .map(|part| part.split('"').next().unwrap_or_default())
        .collect();
    if paths.len() != 2
        || paths.iter().any(|path| {
            path.is_empty()
                || !path.bytes().all(|b| {
                    b.is_ascii_digit() || b"MmZzLlHhVvCcSsQqTtAaEe+-. ,\t\n\r".contains(&b)
                })
        })
    {
        return None;
    }
    Some(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"{}\"/><path fill-rule=\"evenodd\" clip-rule=\"evenodd\" d=\"{}\"/></svg>", paths[0], paths[1]).into_bytes())
}

fn metadata_valid(metadata: &Value) -> bool {
    metadata["album_id"].is_string()
        && metadata["artist_ids"]
            .as_array()
            .is_none_or(|values| values.iter().all(Value::is_string))
        && metadata["button_urls"]
            .as_array()
            .is_none_or(|values| values.iter().all(Value::is_string))
        && Resource::parse(metadata["type"].as_str().unwrap_or("track")).is_some()
        && (metadata["type"].is_null() || metadata["type"].is_string())
}

/// 193433's ellipsis, scaled by .75 for the small button in 384209.
fn loading_dots(key: &str, tint: gpui::Rgba) -> AnyElement {
    use gpui::{Animation, AnimationExt as _};
    let dot = |index: usize| {
        div()
            .size(px(4.5))
            .mr(px(1.5))
            .flex()
            .items_center()
            .justify_center()
            .child(div().rounded_full().bg(tint).size(px(4.5)).with_animation(
                SharedString::from(format!("{key}-dot-{index}")),
                Animation::new(Duration::from_millis(1400)).repeat(),
                move |element, delta| {
                    let wave = super::nitro_purchase::pulse_wave(delta - 0.2 / 1.4 * index as f32);
                    element
                        .size(px(4.5 * (1. - 0.2 * wave)))
                        .opacity(1. - 0.7 * wave)
                },
            ))
    };
    div()
        .w(px(21.))
        .flex()
        .justify_center()
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
        .into_any_element()
}

impl Root {
    #[cfg(feature = "capture")]
    pub(crate) fn script_spotify_state(&self) -> String {
        format!(
            "pending={} loading={} premium={} connected={} active-device={} profile={}",
            self.spotify_actions.pending.len(),
            self.spotify_actions
                .pending
                .values()
                .filter(|pending| pending.loading)
                .count(),
            self.spotify_actions.premium_dialog,
            self.stores.spotify.has_connected_account(),
            self.stores.spotify.active_device().is_some(),
            self.profile.is_some()
        )
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_spotify_premium(&mut self, cx: &mut Context<Self>) {
        self.spotify_actions.premium_dialog = true;
        cx.notify();
    }

    fn spotify_sync_hint(&mut self) {
        let desired = self
            .stores
            .spotify
            .syncing_with()
            .map(|sync| (sync.account_id.clone(), true, sync.host_end_ms));
        for command in sync_hint_commands(&mut self.spotify_actions.last_sync_hint, desired) {
            let _ = self.requests.send(Request::Spotify(command));
        }
    }

    pub(super) fn spotify_socket_changed(
        &mut self,
        account: &str,
        connected: bool,
        cx: &mut Context<Self>,
    ) {
        self.stores.spotify.set_socket_connected(account, connected);
        self.spotify_devices_changed(cx);
        cx.notify();
    }

    fn handle_sync_step(&mut self, step: SyncStep, cx: &mut Context<Self>) {
        match step {
            SyncStep::Nothing => {}
            SyncStep::HostBack | SyncStep::HostGone => {
                self.spotify_presence_changed(cx);
                cx.notify();
            }
            SyncStep::Replay(plan) => {
                self.spotify_perform(0, Operation::SyncPlay(plan));
                self.spotify_presence_changed(cx);
                cx.notify();
            }
        }
    }

    /// Evaluates the listened-to host's presence on `PRESENCE_UPDATE` using the merged `PresenceStore`
    /// so per-guild `activity_restricted_guild_ids` updates never hide the host's activity.
    pub(super) fn listen_along_presence(&mut self, event: &Value, cx: &mut Context<Self>) {
        let Some(host_id) = self.stores.spotify.syncing_with().map(|sync| sync.user_id) else {
            return;
        };
        let event_user = event["user"]["id"]
            .as_str()
            .and_then(|s| s.parse::<Id>().ok())
            .or_else(|| event["user"]["id"].as_u64());
        if event_user != Some(host_id) {
            return;
        }
        let offline = matches!(event["status"].as_str(), Some("offline" | "invisible"));
        if event.get("activities").is_none() && !offline {
            return;
        }
        self.listen_along_recheck(cx);
    }

    /// Re-evaluates the active Listen Along host against all merged scopes in `PresenceStore`.
    pub(super) fn listen_along_recheck(&mut self, cx: &mut Context<Self>) {
        if self.stores.spotify.syncing_with().is_none() {
            return;
        }
        let step = self
            .stores
            .spotify
            .evaluate_host_presence(&self.stores.presence, dc_http::spotify::server_now_ms());
        self.handle_sync_step(step, cx);
    }

    /// The stop button (`ACTIVITY_SYNC_STOP`).
    pub(super) fn stop_listen_along(&mut self, cx: &mut Context<Self>) {
        let action = self.stores.spotify.end_sync();
        self.end_listen_along(action, cx);
    }

    /// Every way a listen-along ends (the stop button, `Y`, `j`, playing something else) comes through here, so
    /// none of them leaves a session, a timer, a worker command, a member subscription or the bar behind.
    fn end_listen_along(&mut self, action: Option<StopAction>, cx: &mut Context<Self>) {
        if action.is_some() {
            tracing::info!("Spotify listen along stopped");
        }
        let pause_device = action
            .as_ref()
            .and_then(|action| action.pause_account.as_deref())
            .and_then(|account| {
                self.stores
                    .spotify
                    .active_device()
                    .filter(|(a, _)| *a == account)
                    .map(|(_, d)| d.id.clone())
            });
        for operation in leave_operations(
            &mut self.spotify_actions.pending,
            action.as_ref(),
            pause_device,
        ) {
            self.spotify_perform(0, operation);
        }
        self.spotify_loading_changed();
        self.update_spotify_member_subscription();
        self.spotify_sync_hint();
        self.spotify_presence_changed(cx);
        cx.notify();
    }

    /// `ed` of module 655116, on the account's own `SPEAKING`: speaking in a voice channel while a Spotify track is
    /// playing starts a 30-second timer (`U`) that pauses it (`eo`, "Playback auto paused"); 100ms of silence (`H`)
    /// stops the timer.
    pub(super) fn spotify_speaking(&mut self, speaking: bool, cx: &mut Context<Self>) {
        // Not in the pinned client: SpotifyCrack's `noSpotifyAutoPause` (`plugin_hooks/spotify_crack.rs`).
        if super::plugin_hooks::spotify_no_auto_pause() {
            return;
        }
        self.spotify_actions.speaking_turn += 1;
        let turn = self.spotify_actions.speaking_turn;
        let playing = self.call.is_some() && self.stores.spotify.player().is_some();
        if speaking && playing {
            if self.spotify_actions.speaking_since.is_some() {
                return;
            }
            let since = std::time::Instant::now();
            self.spotify_actions.speaking_since = Some(since);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(dc_state::spotify::AUTO_PAUSE_MS))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.spotify_actions.speaking_since != Some(since) {
                        return;
                    }
                    this.spotify_actions.speaking_since = None;
                    // Re-check call membership, playback state, and plugin toggle when the 30s timer fires.
                    if super::plugin_hooks::spotify_no_auto_pause()
                        || this.call.is_none()
                        || this.stores.spotify.player().is_none()
                    {
                        return;
                    }
                    let target = this
                        .stores
                        .spotify
                        .active_device()
                        .map(|(account, device)| (account.to_owned(), Some(device.id.clone())));
                    if let Some((account, device)) = target {
                        tracing::info!("Spotify playback auto paused");
                        this.spotify_perform(0, Operation::Pause { account, device });
                        this.put_app_toast(
                            "Spotify playback auto-paused after 30s of speaking.".to_owned(),
                            false,
                            cx,
                        );
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let _ = this.update(cx, |this, _| {
                if this.spotify_actions.speaking_turn == turn {
                    this.spotify_actions.speaking_since = None;
                }
            });
        })
        .detach();
    }

    /// `SPOTIFY_PLAYER_STATE`, `SPOTIFY_PLAYER_PLAY`, `USER_CONNECTIONS_UPDATE`, and revoke events:
    /// refreshes own presence, syncs the op 37 member subscription, and runs the track-end (`W`), own-playback
    /// (`Y`) and host-gone (`j`) timers of module 655116.
    pub(super) fn spotify_presence_changed(&mut self, cx: &mut Context<Self>) {
        self.update_spotify_member_subscription();
        self.spotify_sync_hint();
        self.refresh_own_presence();
        self.schedule_presence_retry(cx);
        let now = dc_http::spotify::server_now_ms();
        let due = [
            self.stores.spotify.track_end_ms(),
            self.stores.spotify.listen_along_stop_ms(),
            self.stores.spotify.host_gone_ms(),
        ];
        for (slot, at) in due.into_iter().enumerate() {
            if self.detect.spotify_timers[slot] == at {
                continue;
            }
            self.detect.spotify_timers[slot] = at;
            let Some(at) = at else { continue };
            let wait = Duration::from_millis(u64::try_from(at.saturating_sub(now)).unwrap_or(0));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    if this.detect.spotify_timers[slot] != Some(at) {
                        return;
                    }
                    this.detect.spotify_timers[slot] = None;
                    let now = dc_http::spotify::server_now_ms().max(at);
                    match slot {
                        0 => {
                            if !this.stores.spotify.expire_track(now) {
                                return;
                            }
                        }
                        1 => {
                            if let Some(action) = this.stores.spotify.expire_listen_along(now) {
                                tracing::info!(
                                    "Spotify listen along active but playback stopped or track changed"
                                );
                                this.end_listen_along(Some(action), cx);
                                return;
                            }
                        }
                        2 => {
                            if let Some(action) = this.stores.spotify.expire_host_gone(now) {
                                this.end_listen_along(Some(action), cx);
                                return;
                            }
                        }
                        _ => return,
                    }
                    this.spotify_presence_changed(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn spotify_perform(&self, request: u64, operation: Operation) {
        let _ = self
            .requests
            .send(Request::Spotify(Command::Perform { request, operation }));
    }

    fn start_spotify_device_poll(&mut self, cx: &mut Context<Self>) {
        self.spotify_actions.device_poll_turn =
            self.spotify_actions.device_poll_turn.wrapping_add(1);
        let turn = self.spotify_actions.device_poll_turn;
        cx.spawn(async move |this, cx| {
            for _ in 0..DEVICE_POLL_MAX_ATTEMPTS {
                cx.background_executor().timer(DEVICE_POLL_INTERVAL).await;
                let keep_going = this
                    .update(cx, |this, _| {
                        if this.spotify_actions.device_poll_turn != turn
                            || !this
                                .spotify_actions
                                .pending
                                .values()
                                .any(|p| p.waiting_devices.is_some())
                        {
                            return false;
                        }
                        for account in this.stores.spotify.connected_account_ids() {
                            this.spotify_perform(0, Operation::RefreshDevices(account));
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn spotify_clicked(
        &mut self,
        user: Id,
        activity: &Value,
        sync: bool,
        surface: Surface,
        cx: &mut Context<Self>,
    ) {
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        let controls = self.stores.spotify.controls(me, user, activity);
        if if sync {
            controls.sync_disabled()
        } else {
            controls.play_disabled()
        } {
            return;
        }
        self.spotify_actions.next += 1;
        let request = self.spotify_actions.next;
        let account = self
            .stores
            .spotify
            .active_device()
            .map(|(account, _)| account.to_owned());
        self.spotify_actions.pending.insert(
            request,
            Pending {
                user,
                activity: activity.clone(),
                sync,
                surface,
                account,
                track_before: self.stores.spotify.current_track_id().map(str::to_owned),
                waiting_auth: !controls.has_account,
                waiting_devices: None,
                launched_protocol: false,
                waiting_metadata: false,
                resolved_metadata: None,
                loading: true,
                synced: false,
            },
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.spotify_actions.pending.remove(&request);
                cx.notify();
            });
        })
        .detach();
        if !controls.has_account {
            self.connection_authorize("spotify", cx);
        } else if self.stores.spotify.active_device().is_some() {
            self.spotify_device_ready(request, cx);
        } else {
            self.spotify_wait_or_activate_device(request, true, cx);
        }
        cx.notify();
    }

    fn spotify_wait_or_activate_device(
        &mut self,
        request: u64,
        launch_protocol: bool,
        cx: &mut Context<Self>,
    ) {
        let already_launched = self
            .spotify_actions
            .pending
            .get(&request)
            .is_some_and(|pending| pending.launched_protocol);
        let computers: Vec<(String, String)> = self
            .stores
            .spotify
            .playable_computers()
            .into_iter()
            .map(|(account, device)| (account.to_owned(), device.id.clone()))
            .collect();
        let unrestricted: Vec<(String, String)> = self
            .stores
            .spotify
            .unrestricted_devices()
            .into_iter()
            .map(|(account, device)| (account.to_owned(), device.id.clone()))
            .collect();
        // If Spotify Desktop already has a playable Computer device registered (even while idle/paused
        // or when game detection is off), activate it immediately without requiring manual playback.
        // If a previously tried device turned out stale (`already_launched`), skip straight to launching `spotify:`.
        if !already_launched
            && let Some((account, device)) = computers.first()
        {
            self.stores.spotify.dispatch(
                "SPOTIFY_SET_ACTIVE_DEVICE",
                &json!({"accountId": account, "deviceId": device}),
                dc_http::spotify::server_now_ms(),
            );
            self.spotify_device_ready(request, cx);
            return;
        }
        if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
            // Track non-computer devices that existed before launching `spotify:`, so when Spotify
            // Desktop boots and registers its Computer device we pick it immediately (even if it
            // reuses its hardware device id).
            pending.waiting_devices = Some(
                unrestricted
                    .into_iter()
                    .filter(|(_, id)| !computers.iter().any(|(_, cid)| cid == id))
                    .map(|(_, device)| device)
                    .collect(),
            );
            if launch_protocol {
                pending.launched_protocol = true;
            }
        }
        if launch_protocol {
            if crate::storage::is_capture_run() {
                crate::inert::note("skipped launch Spotify protocol handler");
            } else {
                cx.open_url("spotify:");
            }
        }
        for account in self.stores.spotify.connected_account_ids() {
            self.spotify_perform(0, Operation::RefreshDevices(account));
        }
        self.start_spotify_device_poll(cx);
    }

    /// Resumes any `Pending` Play / Listen Along action that triggered Spotify OAuth once the credential arrives.
    pub(super) fn spotify_account_authorized(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<u64> = self
            .spotify_actions
            .pending
            .iter()
            .filter_map(|(&id, pending)| pending.waiting_auth.then_some(id))
            .collect();
        if waiting.is_empty() {
            return;
        }
        for request in waiting {
            if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
                pending.waiting_auth = false;
            }
            if self.stores.spotify.active_device().is_some() {
                self.spotify_device_ready(request, cx);
            } else {
                // Do not auto-launch `spotify:` yet — the new session's initial device scan is on its way.
                self.spotify_wait_or_activate_device(request, false, cx);
            }
        }
        cx.notify();
    }

    fn spotify_device_ready(&mut self, request: u64, cx: &mut Context<Self>) {
        let Some((account, _)) = self.stores.spotify.active_device() else {
            return;
        };
        let Some(pending) = self.spotify_actions.pending.get_mut(&request) else {
            return;
        };
        pending.account = Some(account.to_owned());
        pending.waiting_devices = None;
        let sync = pending.sync;
        let activity = pending.activity.clone();
        let user = pending.user;
        if sync {
            if self.stores.spotify.active_premium() == Some(true) {
                self.spotify_begin_sync(request, cx);
            } else if let Some(account) = self.spotify_actions.pending[&request].account.clone() {
                self.spotify_perform(request, Operation::Premium(account));
            }
        } else {
            let metadata = activity["metadata"].clone();
            if metadata
                .as_object()
                .is_some_and(|object| !object.is_empty())
            {
                self.spotify_metadata(request, &metadata, cx);
            } else if let Some(route) = metadata_route(user, &activity) {
                let _ = self.requests.send(Request::Fetch {
                    key: format!("{METADATA_KEY}{request}"),
                    route,
                });
            } else {
                self.spotify_metadata(request, &Value::Null, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn spotify_devices_changed(&mut self, cx: &mut Context<Self>) {
        if !self
            .spotify_actions
            .pending
            .values()
            .any(|pending| pending.waiting_devices.is_some())
        {
            return;
        }
        let active = self
            .stores
            .spotify
            .active_device()
            .filter(|(_, device)| !device.restricted)
            .map(|(account, device)| (account.to_owned(), device.id.clone()));
        let computers: Vec<(String, String)> = self
            .stores
            .spotify
            .playable_computers()
            .into_iter()
            .map(|(account, device)| (account.to_owned(), device.id.clone()))
            .collect();
        let unrestricted: Vec<(String, String)> = self
            .stores
            .spotify
            .unrestricted_devices()
            .into_iter()
            .map(|(account, device)| (account.to_owned(), device.id.clone()))
            .collect();
        let ready: Vec<(u64, String, String)> = self
            .spotify_actions
            .pending
            .iter()
            .filter_map(|(request, pending)| {
                let previous = pending.waiting_devices.as_ref()?;
                let picked = active
                    .clone()
                    .or_else(|| {
                        computers
                            .iter()
                            .find(|(_, device)| !previous.contains(device))
                            .cloned()
                    })
                    .or_else(|| {
                        unrestricted
                            .iter()
                            .find(|(_, device)| !previous.contains(device))
                            .cloned()
                    })
                    .or_else(|| previous.is_empty().then(|| unrestricted.first().cloned()).flatten());
                picked.map(|(account, device)| (*request, account, device))
            })
            .collect();
        for (request, account, device) in ready {
            self.stores.spotify.dispatch(
                "SPOTIFY_SET_ACTIVE_DEVICE",
                &json!({"accountId": account, "deviceId": device}),
                dc_http::spotify::server_now_ms(),
            );
            self.spotify_device_ready(request, cx);
        }
    }

    fn spotify_begin_sync(&mut self, request: u64, cx: &mut Context<Self>) {
        let Some((user, fallback_activity, expected_account, resolved_metadata, waiting_metadata)) =
            self.spotify_actions.pending.get(&request).map(|p| {
                (
                    p.user,
                    p.activity.clone(),
                    p.account.clone(),
                    p.resolved_metadata.clone(),
                    p.waiting_metadata,
                )
            })
        else {
            return;
        };
        if self
            .stores
            .spotify
            .active_device()
            .map(|(account, _)| account)
            != expected_account.as_deref()
        {
            self.spotify_actions.pending.remove(&request);
            return;
        }
        // Always re-read the host's latest Spotify presence rather than using a stale click-time clone.
        let (scope_guild, latest_activity) =
            resolve_latest_sync_activity(&self.stores.presence, user, &fallback_activity);
        let missing_type = latest_activity["metadata"]
            .get("type")
            .is_none_or(Value::is_null);
        if missing_type
            && resolved_metadata.is_none()
            && !waiting_metadata
            && let Some(route) = metadata_route(user, &latest_activity)
        {
            if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
                pending.activity = latest_activity;
                pending.waiting_metadata = true;
            }
            let _ = self.requests.send(Request::Fetch {
                key: format!("{METADATA_KEY}{request}"),
                route,
            });
            cx.notify();
            return;
        }
        let meta = resolved_metadata
            .as_ref()
            .filter(|m| metadata_valid(m))
            .unwrap_or(&latest_activity["metadata"]);
        let host_guild = scope_guild.or(self.guild);
        if let Some(plan) = self.stores.spotify.start_sync_with_metadata(
            user,
            &latest_activity,
            meta,
            host_guild,
            dc_http::spotify::server_now_ms(),
        ) {
            if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
                pending.synced = true;
            }
            self.spotify_perform(request, Operation::SyncPlay(plan));
            self.update_spotify_member_subscription();
            self.spotify_sync_hint();
            self.spotify_presence_changed(cx);
        } else {
            // `ea` returns without a session: nothing is shown.
            self.spotify_actions.pending.remove(&request);
        }
        self.spotify_loading_changed();
        cx.notify();
    }

    fn spotify_metadata(&mut self, request: u64, metadata: &Value, cx: &mut Context<Self>) {
        let Some(is_sync) = self
            .spotify_actions
            .pending
            .get(&request)
            .map(|p| p.sync)
        else {
            return;
        };
        if is_sync {
            if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
                pending.waiting_metadata = false;
                pending.resolved_metadata = Some(metadata.clone());
            }
            self.spotify_begin_sync(request, cx);
            return;
        }
        let Some(pending) = self.spotify_actions.pending.get(&request) else {
            return;
        };
        let plan = metadata_valid(metadata)
            .then(|| self.stores.spotify.plan_play(&pending.activity, metadata))
            .flatten();
        if self.stores.spotify.syncing_with().is_some() {
            self.stop_listen_along(cx);
        }
        if let Some(plan) = plan {
            self.spotify_perform(request, Operation::Play(plan));
        } else {
            self.spotify_actions.pending.remove(&request);
        }
        cx.notify();
    }

    pub(super) fn spotify_metadata_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(request) = key
            .strip_prefix(METADATA_KEY)
            .and_then(|id| id.parse().ok())
        else {
            return false;
        };
        self.spotify_metadata(request, body, cx);
        true
    }

    pub(super) fn spotify_reply(&mut self, request: u64, reply: Reply, cx: &mut Context<Self>) {
        if request == 0 {
            // Background commands share request 0 (the listen-along's plays when the host moves, its pause on
            // leaving, device refreshes, player controls). Like `ZH` in module 655116, a failed play neither retries
            // nor ends the listen-along nor shows anything.
            cx.notify();
            return;
        }
        let Some(synced) = self
            .spotify_actions
            .pending
            .get(&request)
            .map(|pending| pending.synced)
        else {
            return;
        };
        // The listen-along's play is fire and forget (`ea` never catches `ZH`): whatever it answers, the session
        // stays as it is and only the click completes.
        if synced {
            self.spotify_actions.pending.remove(&request);
            self.spotify_loading_changed();
            cx.notify();
            return;
        }
        // If an optimistic play hit `404 NoActiveDevice` (e.g. stale Computer device after Spotify closed)
        // and the `spotify:` protocol is registered, auto-launch Spotify Desktop and wait for its device.
        if matches!(reply, Reply::Failed(FailureReason::NoActiveDevice))
            && self.stores.spotify.protocol_registered()
            && self
                .spotify_actions
                .pending
                .get(&request)
                .is_some_and(|pending| !pending.launched_protocol && !pending.sync)
        {
            if let Some(pending) = self.spotify_actions.pending.get_mut(&request) {
                pending.launched_protocol = true;
            }
            self.spotify_wait_or_activate_device(request, true, cx);
            cx.notify();
            return;
        }
        match resolve_reply_outcome(reply) {
            ReplyOutcome::BeginSync => self.spotify_begin_sync(request, cx),
            ReplyOutcome::OpenPremium => {
                self.spotify_actions.pending.remove(&request);
                self.spotify_actions.premium_dialog = true;
            }
            ReplyOutcome::RemovePending => {
                self.spotify_actions.pending.remove(&request);
            }
            ReplyOutcome::Toast { message } => {
                self.spotify_actions.pending.remove(&request);
                self.put_app_toast(message, false, cx);
            }
            ReplyOutcome::Ignore => {}
        }
        cx.notify();
    }

    pub(super) fn spotify_loading_changed(&mut self) {
        let track = self.stores.spotify.current_track_id();
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        for pending in self.spotify_actions.pending.values_mut() {
            let controls = self
                .stores
                .spotify
                .controls(me, pending.user, &pending.activity);
            if track != pending.track_before.as_deref() || controls.same_user || controls.same_party
            {
                pending.loading = false;
            }
        }
    }

    pub(super) fn spotify_render_lifecycle(&mut self) {
        let mut visible = Vec::new();
        if self.settings.is_none() {
            if let Some(profile) = &self.profile {
                visible.push((profile.user, Surface::Popout));
            }
            if let Some(profile) = &self.full_profile {
                visible.push((profile.user, Surface::Modal));
            }
            if self.show_dm_profile
                && let Some(user) = self
                    .current_dm()
                    .and_then(|channel| self.stores.dm_recipient(channel))
            {
                visible.push((user.id, Surface::Sidebar));
            }
        }
        for pending in self.spotify_actions.pending.values_mut() {
            if !visible.contains(&(pending.user, pending.surface))
                || !self
                    .stores
                    .presence
                    .get(pending.user, self.guild)
                    .is_some_and(|presence| {
                        presence
                            .visible_activities()
                            .iter()
                            .any(|activity| activity["sync_id"] == pending.activity["sync_id"])
                    })
            {
                pending.loading = false;
            }
        }
    }

    /// Native Phoenix `PartyAvatars` (`636585.js` + `621531.js` `_1n_2Do` + `970111.js` `avatar_Zar2Rk`):
    /// 20×20 circular overlapped avatars (host first, then friends) with Host/Listener tooltips, click-to-profile,
    /// right-click user context menu, and `+N` overflow pill (`moreUsers_1n_2Do`).
    fn party_avatar_stack(
        &self,
        members: &[Id],
        host_id: Option<Id>,
        max_slots: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut ordered: Vec<Id> = members.to_vec();
        ordered.sort_by_key(|&uid| {
            let is_host = host_id == Some(uid);
            let is_friend = self.stores.relationships.get(&uid) == Some(&1);
            (!is_host, !is_friend)
        });
        let take_count = if ordered.len() == max_slots {
            ordered.len()
        } else {
            max_slots.saturating_sub(1)
        };
        let shown: Vec<Id> = ordered.iter().copied().take(take_count).collect();
        let extra = ordered.len().saturating_sub(shown.len()).min(99);
        let last = shown.len().saturating_sub(1);

        div()
            .flex_1()
            .min_w(px(0.))
            .ml(px(8.))
            .flex()
            .items_center()
            .justify_end()
            .children(shown.into_iter().enumerate().map(|(index, uid)| {
                let user = self
                    .stores
                    .users
                    .get(&uid)
                    .or_else(|| {
                        self.stores
                            .current_user
                            .as_ref()
                            .filter(|me| me.id == uid)
                    });
                let picture = user.and_then(|u| self.images.get(&avatar_source(u).0).cloned());
                let initial = user
                    .and_then(|u| u.display_name().chars().next())
                    .map(|c| c.to_ascii_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_owned());
                let role_tip = if host_id == Some(uid) {
                    dc_intl::t("N9bqD+")
                } else {
                    dc_intl::t("Z2Y4c9")
                };
                let avatar = div()
                    .id(SharedString::from(format!("listen-along-avatar-{uid}")))
                    .size(px(20.))
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(color("--background-base-low"))
                    .bg(color("--background-mod-strong"))
                    .overflow_hidden()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(index != last || extra > 0, |d| d.mr(px(-4.)))
                    .map(|d| match picture {
                        Some(pic) => d.child(img(pic).size(px(20.)).rounded_full()),
                        None => d.child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight(700.))
                                .text_color(color("--text-strong"))
                                .child(initial),
                        ),
                    })
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        let pos = event.position();
                        let bounds = gpui::Bounds::new(pos, gpui::size(px(20.), px(20.)));
                        this.open_profile(uid, bounds, false, cx);
                        cx.stop_propagation();
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.open_context_menu(
                                super::context_menu::Target::User {
                                    user: uid,
                                    guild: None,
                                },
                                event.position,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    );
                self.with_tip(
                    format!("listen-along-avatar-tip-{uid}"),
                    tooltip::Tip::text(role_tip, tooltip::Side::Top),
                    avatar,
                    cx,
                )
            }))
            .when(extra > 0, |row| {
                let pill = div()
                    .id("listen-along-more-users")
                    .h(px(20.))
                    .pl(px(6.))
                    .pr(px(8.))
                    .rounded(px(10.))
                    .bg(color("--background-mod-strong"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--text-subtle"))
                    .child(format!("+{extra}"));
                row.child(self.with_tip(
                    "listen-along-more-tip",
                    tooltip::Tip::text(dc_intl::t("Zf4NPe"), tooltip::Side::Top),
                    pill,
                    cx,
                ))
            })
            .into_any_element()
    }

    /// Native Discord Phoenix Listen Along panel (`596339.js` `pX`/`pQ`/`pZ`, `970111.js` `listeningAlong_Zar2Rk`,
    /// `158821.js` `title_1hp6hz`, `98950.js` `subtext_yc3axZ`, `484555.js` `button_Y-8oZW`), mounted above
    /// the voice/account panels inside `.panels_pog62O`.
    /// Visible while listening along to a host, or while hosting an active listening party with `> 1` member.
    pub(super) fn spotify_listen_along_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = self.stores.current_user.as_ref().map(|me| me.id);

        // Native 32×32 `.button_Y-8oZW` panel icon button (matching Mute / Deafen / Settings below it).
        let panel_btn = |id: &'static str, glyph: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .flex_none()
                .rounded(px(8.))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(color("--control-secondary-background-hover")))
                .child(icon(glyph, 20., "--icon-subtle"))
        };

        if let Some(sync) = self.stores.spotify.syncing_with() {
            // `pZ`: the party of the shared party id; `pQ` shows the bar only while it has more than one member.
            let mut party_members = self.stores.presence.party_members(&sync.party_id);
            if let Some(my_id) = me
                && !party_members.contains(&my_id)
            {
                party_members.push(my_id);
            }
            if party_members.len() <= 1 {
                return None;
            }

            let stop_btn = self.with_tip(
                "listen-along-stop-tip",
                tooltip::Tip::text(dc_intl::t("LeZSpz"), tooltip::Side::Top),
                panel_btn("listen-along-stop", "close").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.stop_listen_along(cx);
                    },
                )),
                cx,
            );

            return Some(
                div()
                    .id("spotify-listen-along-bar")
                    .w_full()
                    .px(px(8.))
                    .py(px(8.))
                    .bg(color("--background-base-low"))
                    .border_b_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(dc_intl::t("RZufbH")),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-subtle"))
                                    .child(dc_intl::t("0ZHLIi")),
                            ),
                    )
                    .child(self.party_avatar_stack(&party_members, Some(sync.user_id), 4, cx))
                    .child(
                        div()
                            .flex_none()
                            .ml(px(4.))
                            .flex()
                            .items_center()
                            .child(stop_btn),
                    )
                    .into_any_element(),
            );
        }

        // Hosting mode (`isHost()` in `596339.js` `pX`): visible when our own Spotify listening party has > 1 member.
        let me = me?;
        let _player = self.stores.spotify.player()?;
        let own_party = format!("{PARTY_PREFIX}{me}");
        let party_members = self.stores.presence.party_members(&own_party);
        if party_members.len() <= 1 {
            return None;
        }
        let title = dc_intl::format("6UJ7mh", &[("count", (party_members.len() as i64).into())]);
        let help_btn = self.with_tip(
            "listen-along-help-tip",
            tooltip::Tip::text(dc_intl::t("U7N2Hs"), tooltip::Side::Top),
            panel_btn("listen-along-help", "circle_info").on_click(cx.listener(|_, _, _, cx| {
                cx.open_url(SPOTIFY_CONNECTION_HELP_URL);
            })),
            cx,
        );
        Some(
            div()
                .id("spotify-hosting-bar")
                .w_full()
                .px(px(8.))
                .py(px(8.))
                .bg(color("--background-base-low"))
                .border_b_1()
                .border_color(color("--border-subtle"))
                .flex()
                .items_center()
                .child(
                    div()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(14.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-subtle"))
                                .child(dc_intl::t("0ZHLIi")),
                        ),
                )
                .child(self.party_avatar_stack(&party_members, Some(me), 5, cx))
                .child(
                    div()
                        .flex_none()
                        .ml(px(4.))
                        .flex()
                        .items_center()
                        .child(help_btn),
                )
                .into_any_element(),
        )
    }

    pub(super) fn spotify_buttons(
        &self,
        user: Id,
        activity: &Value,
        surface: Surface,
        palette: &super::dm_profile::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let large = surface == Surface::Modal;
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        let controls = self.stores.spotify.controls(me, user, activity);
        let name = self
            .stores
            .users
            .get(&user)
            .map_or("", |u| u.display_name());
        let make = |sync: bool, cx: &mut Context<Self>| {
            let key = format!("spotify-action-{user}-{sync}-{surface:?}");
            let loading = self.spotify_actions.pending.values().any(|p| {
                p.loading
                    && p.surface == surface
                    && p.user == user
                    && p.sync == sync
                    && p.activity["sync_id"] == activity["sync_id"]
            });
            let disabled = !loading
                && if sync {
                    controls.sync_disabled()
                } else {
                    controls.play_disabled()
                };
            let text = if sync {
                dc_intl::string("eU3inB").into_owned()
            } else {
                dc_intl::format(
                    if controls.has_account {
                        "LEgD7t"
                    } else {
                        "XWSHTb"
                    },
                    &[("platform", "Spotify".into())],
                )
            };
            let tip = if controls.own {
                Some(dc_intl::string(if sync { "AOU/CR" } else { "ZpDeUC" }).into_owned())
            } else if sync && (controls.same_user || controls.same_party) {
                Some(dc_intl::string("m8CScv").into_owned())
            } else if !sync && controls.same_track {
                Some(dc_intl::string("TYSymS").into_owned())
            } else if controls.not_playable {
                Some(dc_intl::format("SqJBnN", &[("name", "Spotify".into())]))
            } else if sync {
                Some(dc_intl::format("CT9xYI", &[("name", name.into())]))
            } else {
                None
            };
            let clicked = activity.clone();
            let keyboard = activity.clone();
            let focus = self
                .stop(&key, cx)
                .tab_index(0)
                .tab_stop(!disabled && !loading);
            let clicked_focus = focus.clone();
            let key_focus = focus.clone();
            let mut button =
                super::keyboard::ring_when_focused(div().id(SharedString::from(key.clone())))
                    .track_focus(&focus)
                    .h_full()
                    // In the full profile (`user-profile-modal-v2 .actions`, wrapping) the buttons are as wide as
                    // their text: Listen Along 99px, Connect Spotify 122px at 1280x720.
                    .when(!large, |b| b.w_full())
                    .when(!sync || large, |b| b.px(px(11.)))
                    .border_1()
                    .border_color(palette.token("--control-secondary-border-default"))
                    .rounded(px(8.))
                    .bg(palette.token("--control-secondary-background-default"))
                    .text_color(palette.token("--control-secondary-text-default"))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .when(disabled, |b| b.opacity(0.5).cursor_not_allowed())
                    .when(!disabled && !loading, |b| {
                        b.cursor_pointer()
                            .hover(|s| {
                                s.bg(palette.token("--control-secondary-background-hover"))
                                    .border_color(palette.token("--control-secondary-border-hover"))
                                    .text_color(palette.token("--control-secondary-text-hover"))
                            })
                            .active(|s| {
                                s.bg(palette.token("--control-secondary-background-active"))
                                    .border_color(
                                        palette.token("--control-secondary-border-active"),
                                    )
                                    .text_color(palette.token("--control-secondary-text-active"))
                            })
                    })
                    .rule(motion::Rule::Button)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if !disabled && !loading {
                            clicked_focus.focus(window, cx);
                            this.spotify_clicked(user, &clicked, sync, surface, cx);
                        }
                    }))
                    .on_key_down(cx.listener(
                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                            if key_focus.is_focused(window)
                                && matches!(event.keystroke.key.as_str(), "enter" | "space")
                            {
                                cx.stop_propagation();
                                if !disabled && !loading {
                                    this.spotify_clicked(user, &keyboard, sync, surface, cx);
                                }
                            }
                        },
                    ));
            if loading {
                button = button.child(loading_dots(
                    &key,
                    palette.token("--control-secondary-text-default"),
                ));
            } else if sync && !large {
                let icon_el = if let Some(bytes) = self
                    .texts
                    .get(ICON_KEY)
                    .and_then(|text| user_play_icon(text))
                {
                    svg().data(&bytes)
                } else {
                    // Module 835723 (`UserPlayIcon`) fallback so the button is never blank before
                    // the chunk fetch completes or when offline.
                    svg().path("icons/user_play.svg")
                };
                button = button.child(
                    icon_el
                        .size(px(16.))
                        .text_color(palette.token("--control-secondary-text-default")),
                );
            } else {
                if !large {
                    button = button.child(
                        svg()
                            .path("icons/active_now_spotify.svg")
                            .size(px(16.))
                            .text_color(palette.token("--control-secondary-text-default")),
                    );
                }
                button = button.child(text);
            }
            let content = match tip {
                Some(tip) => self
                    .with_tip(
                        key,
                        tooltip::Tip::body(tooltip::Body::Text(tip.into()), tooltip::Side::Top),
                        button,
                        cx,
                    )
                    .h_full()
                    .when(!large, |tip| tip.w_full())
                    .into_any_element(),
                None => button.into_any_element(),
            };
            div()
                .parity(if sync {
                    "live-spotify-sync"
                } else {
                    "live-spotify-play"
                })
                .h(px(32.))
                .when(sync && !large, |b| b.w(px(32.)).flex_none())
                .when(!sync && !large, |b| b.flex_1().min_w_0())
                .when(large, |b| b.flex_none())
                .child(content)
                .into_any_element()
        };
        let mut row = div().flex().gap(px(8.)).when(large, |row| row.flex_wrap());
        if large {
            row = row.child(make(true, cx)).child(make(false, cx));
        } else {
            row = row.child(make(false, cx)).child(make(true, cx));
        }
        row.into_any_element()
    }

    pub(super) fn spotify_premium_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.spotify_actions.premium_dialog {
            return None;
        }
        Some(modal::render_small_over_popouts(
            modal::Spec {
                id: "spotify-premium",
                title: dc_intl::string("DQsSGr").into_owned().into(),
                subtitle: Some(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .parity("spotify-premium-subtitle")
                        .text_color(color("--text-subtle"))
                        .child(dc_intl::string("xGMwi9").into_owned())
                        .into_any_element(),
                ),
                body: None,
                buttons: vec![
                    modal::button(
                        "spotify-premium-cancel",
                        dc_intl::string("ETE/oC").into_owned(),
                        modal::Tone::Secondary,
                        |this, _, cx| {
                            this.spotify_actions.premium_dialog = false;
                            cx.notify();
                        },
                    ),
                    modal::button(
                        "spotify-premium-upgrade",
                        dc_intl::string("n8U5jd").into_owned(),
                        modal::Tone::Primary,
                        |this, _, cx| {
                            this.spotify_actions.premium_dialog = false;
                            this.follow_link("https://www.spotify.com/premium/?utm_source=discord&utm_medium=desktop", "Spotify", cx);
                            cx.notify();
                        },
                    ),
                ],
                close: Box::new(|this, _, cx| {
                    this.spotify_actions.premium_dialog = false;
                    cx.notify();
                }),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloaded_icon_is_data_only_and_requires_the_two_pinned_paths() {
        let chunk = "835723(t,n,e){d:\"M0 0L1 1Z\",d:\"M2 2Z\"},711589(";
        let svg = String::from_utf8(user_play_icon(chunk).unwrap()).unwrap();
        assert!(svg.contains("fill-rule=\"evenodd\""));
        assert!(user_play_icon(&chunk.replace("M2 2Z", "<script>")).is_none());
        assert!(user_play_icon("835723(t,n,e){d:\"M0 0Z\"},711589(").is_none());
    }

    #[test]
    fn bundled_user_play_icon_contains_both_paths() {
        let icon = include_str!("../../assets/icons/user_play.svg");
        assert!(icon.contains("viewBox=\"0 0 24 24\""));
        assert!(icon.contains("fill-rule=\"evenodd\""));
        assert_eq!(icon.matches("<path ").count(), 2);
    }

    #[test]
    fn metadata_requires_the_source_types_before_a_play_request() {
        assert!(metadata_valid(&json!({"album_id":"a","artist_ids":["b"]})));
        assert!(!metadata_valid(&json!({"album_id":"a","type":"invalid"})));
        assert!(!metadata_valid(
            &json!({"album_id":"a","artist_ids":[null]})
        ));
        assert!(!metadata_valid(&Value::Null));
    }

    #[test]
    fn transient_premium_check_error_does_not_open_premium_modal() {
        for transient in [
            Reply::RateLimited(Duration::from_secs(4)),
            Reply::Failed(FailureReason::Status(502)),
            Reply::Failed(FailureReason::Transport),
            Reply::Failed(FailureReason::DeviceIgnored),
        ] {
            let outcome = resolve_reply_outcome(transient);
            assert!(
                matches!(outcome, ReplyOutcome::Toast { .. }),
                "transient error {transient:?} must show toast, not open premium modal: {outcome:?}"
            );
        }
        for premium in [
            Reply::Premium(false),
            Reply::PremiumRequired,
            Reply::Failed(FailureReason::PremiumRequired),
        ] {
            assert_eq!(resolve_reply_outcome(premium), ReplyOutcome::OpenPremium);
        }
        assert_eq!(
            resolve_reply_outcome(Reply::Played),
            ReplyOutcome::RemovePending
        );
    }

    fn pending(user: Id, sync: bool, synced: bool) -> Pending {
        Pending {
            user,
            activity: Value::Null,
            sync,
            surface: Surface::Popout,
            account: Some("a".to_owned()),
            track_before: None,
            waiting_auth: false,
            waiting_devices: None,
            launched_protocol: false,
            waiting_metadata: false,
            resolved_metadata: None,
            loading: true,
            synced,
        }
    }

    fn store_in(state: &str) -> dc_state::spotify::SpotifyStore {
        let mut store = dc_state::spotify::SpotifyStore::default();
        store.dispatch(
            "READY",
            &json!({"connected_accounts":[{"id":"a","type":"spotify","show_activity":true}]}),
            0,
        );
        store.dispatch("SPOTIFY_ACCOUNT_ACCESS_TOKEN", &json!({"accountId":"a"}), 0);
        store.dispatch(
            "SPOTIFY_SET_DEVICES",
            &json!({"accountId":"a","devices":[{"id":"pc","type":"Computer","is_active":true}]}),
            0,
        );
        let host = json!({"type":2,"name":"Spotify","sync_id":"trk","party":{"id":"spotify:2"},
            "timestamps":{"start":1_000,"end":201_000}});
        store.start_sync(2, &host, 2_000).unwrap();
        let frame = |track: &str, playing: bool, position: i64| {
            json!({"accountId":"a","isPlaying":playing,"track":{"id":track,"duration":200_000},
                "position":position,"device":{"id":"pc","type":"Computer"}})
        };
        let gone = json!({"user":{"id":"2"},"status":"online","activities":[]});
        match state {
            "playing" => store.dispatch("SPOTIFY_PLAYER_STATE", &frame("trk", true, 1_000), 2_000),
            "host paused" => {
                store.dispatch("SPOTIFY_PLAYER_STATE", &frame("trk", true, 1_000), 2_000);
                store.presence_step(&gone, 3_000);
            }
            "host gone" => {
                store.presence_step(&json!({"user":{"id":"2"},"status":"offline"}), 3_000);
            }
            // The play was refused or rate limited: the listener's player stayed on its own paused track.
            "play failed" | "rate limited" => {
                store.dispatch("SPOTIFY_PLAYER_STATE", &frame("mine", false, 40_000), 3_000);
            }
            other => panic!("{other}"),
        }
        store
    }

    /// Leaving from every state ends the session, drops both timers, sends the worker what ends its in-flight sync
    /// command, clears the worker's probe hint, and drops pending listen-along clicks so a late reply cannot start
    /// it again.
    #[test]
    fn leaving_from_every_state_tears_down_session_worker_and_bar() {
        for state in [
            "playing",
            "host paused",
            "host gone",
            "play failed",
            "rate limited",
        ] {
            let mut store = store_in(state);
            let mut hint = None;
            let desired = store
                .syncing_with()
                .map(|sync| (sync.account_id.clone(), true, sync.host_end_ms));
            assert_eq!(sync_hint_commands(&mut hint, desired).len(), 1, "{state}");
            let mut clicks = HashMap::new();
            clicks.insert(1, pending(2, true, true));
            clicks.insert(2, pending(3, true, false));
            clicks.insert(3, pending(4, false, false));

            let action = store.end_sync();
            assert!(action.is_some(), "{state}");
            let operations = leave_operations(&mut clicks, action.as_ref(), Some("pc".to_owned()));

            assert!(store.syncing_with().is_none(), "{state}");
            assert_eq!(store.listen_along_stop_ms(), None, "{state}");
            assert_eq!(store.host_gone_ms(), None, "{state}");
            let mut keys: Vec<_> = clicks.keys().copied().collect();
            keys.sort_unstable();
            assert_eq!(keys, [3], "{state}: only the plain play click is left");
            let pauses_shared = matches!(state, "playing" | "host paused");
            match operations.as_slice() {
                [Operation::SyncPause { account, device }] if pauses_shared => {
                    assert_eq!((account.as_str(), device.as_deref()), ("a", Some("pc")));
                }
                [Operation::SyncStop { account }] if !pauses_shared => assert_eq!(account, "a"),
                other => panic!("{state}: {} operations", other.len()),
            }
            match sync_hint_commands(&mut hint, None).as_slice() {
                [
                    Command::SetSyncing {
                        account,
                        syncing: false,
                        host_end_ms: None,
                    },
                ] => assert_eq!(account, "a", "{state}"),
                other => panic!("{state}: {} hint commands", other.len()),
            }
            assert!(hint.is_none(), "{state}");
            // Leaving again finds nothing and sends nothing.
            assert!(store.end_sync().is_none(), "{state}");
            assert!(
                leave_operations(&mut clicks, None, None).is_empty(),
                "{state}"
            );
        }
    }

    #[test]
    fn begin_sync_reads_latest_merged_presence_instead_of_stale_clone() {
        let mut presence = PresenceStore::default();
        let stale = json!({"type":2,"name":"Spotify","sync_id":"oldTrack","party":{"id":"spotify:2"},"timestamps":{"start":1000}});
        let fresh = json!({"type":2,"name":"Spotify","sync_id":"freshTrack","party":{"id":"spotify:2"},"timestamps":{"start":50000}});
        presence.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"77","user":{"id":"2"},"status":"online","activities":[fresh]}),
        );
        // A newer restricted guild update with empty activities must not hide guild 77's fresh track.
        presence.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"88","user":{"id":"2"},"status":"online","activities":[]}),
        );
        let (scope, picked) = resolve_latest_sync_activity(&presence, 2, &stale);
        assert_eq!(scope, Some(77));
        assert_eq!(picked["sync_id"], "freshTrack");
    }
}
