//! The app's side of the Clips engine (`crates/dc-clips`): the save keybind, the save itself with the official limits and
//! outcomes, the clips found in the storage folder, and the settings pushed to the recorder.
//!
//! Two sources feed the buffer: the stream's own encoder (Go Live) and, with no stream, the capture of the visible
//! game's window (`crate::clips_capture`, the decoupled branch of `yd`). Auto clips are not here; the gallery, the
//! editor and the toast are in `ui::clips`. What follows module 489496 `yd` (the save), module 419490 (the store's counters and its handling of
//! `CLIPS_SAVE_CLIP_*` and `CLIPS_LOAD_DIRECTORY_SUCCESS`) and module 596339 (the keybind).
use super::*;
use crate::net::Update;
use crate::ui::plugin_hooks::plugin_notifications::{Action, Notification};
use dc_clips::{Clip, ClipMetadata, SnapshotError, SourceInfo};
use dc_voice::sound::Output;
use std::collections::BTreeMap;
use std::time::Duration;

/// `getIsAtMaxSaveClipOperations`: the counter at which a new save is refused.
pub(super) const MAX_SAVES_IN_FLIGHT: u32 = 15;
/// `ut`: how long a save may run before `CLIPS_SAVE_CLIP_TIMEOUT` is dispatched.
const SAVE_TIMEOUT: Duration = Duration::from_millis(60_000);
/// The volume of `clip_save` and `clip_error` (`Ak("clip_save", .5)`).
const SAVE_SOUND_VOLUME: f32 = 0.5;
/// How many lines of the engine's own trace are kept, for the harness.
const TRACE_LINES: usize = 64;

/// `R.RC`: why a save did nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum NoOp {
    MaxConcurrentSaves,
    NoEligibleSource,
    BufferWarmingUp,
    RecordingNotReady,
}

impl NoOp {
    pub(in crate::ui) fn code(self) -> &'static str {
        match self {
            NoOp::MaxConcurrentSaves => "max_concurrent_saves",
            NoOp::NoEligibleSource => "no_eligible_source",
            NoOp::BufferWarmingUp => "buffer_warming_up",
            NoOp::RecordingNotReady => "recording_not_ready",
        }
    }
}

/// What the user is told when the save key saved nothing. The pinned client says nothing at all; someone in a game then
/// presses again and again and finds out afterwards that no clip exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Silence {
    NoFolder,
    /// "Record clips without streaming" is off and nothing of ours streams.
    OnlyStreams,
    /// No game is known and the program in front is not one either.
    NoGame,
    /// The program in front was on no list: it is recorded from now on.
    NowRecordingUnknown(String),
    /// The game is known and its recording had not started: it starts now.
    NowRecording(String),
    /// Recording, but no picture of the game arrives.
    NoPicture(String),
    /// Recording, with nothing to cut a clip from yet.
    JustStarted,
    /// The recording could not start, and why.
    Failed(String),
    TooManySaves,
}

impl Silence {
    /// The notice's title and body. `keys` is the save keybind.
    pub(super) fn text(&self, keys: &str) -> (String, String) {
        let nothing = "No clip saved".to_owned();
        match self {
            Silence::NoFolder => (nothing, "Choose where clips are saved in Settings, Clips.".to_owned()),
            Silence::OnlyStreams => (
                nothing,
                "You are not streaming. Turn on \"Record clips without streaming\" in Settings, Clips to clip any game."
                    .to_owned(),
            ),
            #[cfg(target_os = "macos")]
            Silence::NoGame => (
                nothing,
                "No game detected. Open your game, then choose “Add it!” in Settings → Registered Games.".to_owned(),
            ),
            #[cfg(not(target_os = "macos"))]
            Silence::NoGame => (
                nothing,
                format!("There is no game in front. Press {keys} while you are in the game."),
            ),
            Silence::NowRecordingUnknown(name) => (
                format!("Recording {name} from now on"),
                format!(
                    "It is not on the game list, so nothing was recorded until now. Press {keys} again to save a clip. Click here to always record it."
                ),
            ),
            Silence::NowRecording(name) => (
                format!("Recording {name} from now on"),
                format!("The recording had not started yet. Press {keys} again to save a clip."),
            ),
            Silence::NoPicture(name) => (
                nothing,
                format!("No picture of {name} arrives. Set the game to borderless or windowed and try again."),
            ),
            Silence::JustStarted => (
                nothing,
                "The recording has only just started. Try again in a few seconds.".to_owned(),
            ),
            Silence::Failed(why) => (nothing, format!("The recording could not start: {why}")),
            Silence::TooManySaves => (nothing, "The clips before it are still being saved.".to_owned()),
        }
    }
}

/// What the save key's silence is about, from what is known at that moment (`None` in `game`: no game is known).
pub(super) struct SilenceFacts<'a> {
    pub reason: NoOp,
    pub location_set: bool,
    pub streaming: bool,
    pub decoupled: bool,
    pub game: Option<&'a str>,
    /// `game` is on no list: the program in front, picked by this very key press.
    pub picked_now: bool,
    pub recording: bool,
    /// The recording should have a picture by now and has none, or was given up for that.
    pub sees_nothing: bool,
    pub last_error: Option<&'a str>,
}

pub(super) fn silence(facts: &SilenceFacts) -> Silence {
    if facts.reason == NoOp::MaxConcurrentSaves {
        return Silence::TooManySaves;
    }
    if !facts.location_set {
        return Silence::NoFolder;
    }
    if facts.sees_nothing
        && !facts.streaming
        && let Some(game) = facts.game
    {
        return Silence::NoPicture(game.to_owned());
    }
    if facts.streaming || facts.recording {
        return Silence::JustStarted;
    }
    if !facts.decoupled {
        return Silence::OnlyStreams;
    }
    let Some(game) = facts.game.map(str::to_owned) else {
        return Silence::NoGame;
    };
    if facts.picked_now {
        return Silence::NowRecordingUnknown(game);
    }
    match facts.last_error {
        Some(error) => Silence::Failed(error.to_owned()),
        None => Silence::NowRecording(game),
    }
}

/// What pressing the keybind came to at once; the save itself finishes later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum SaveStart {
    Started,
    NoOp(NoOp),
}

#[cfg(target_os = "macos")]
struct CaptureRequest {
    game: crate::clips_capture::Game,
    quality: (u32, u32, u32),
}

#[cfg(target_os = "macos")]
impl CaptureRequest {
    fn still_wanted(
        &self,
        wanted: bool,
        game: Option<&crate::clips_capture::Game>,
        quality: (u32, u32, u32),
    ) -> bool {
        wanted && game == Some(&self.game) && quality == self.quality
    }
}

#[cfg(target_os = "macos")]
fn stop_game_capture(
    mut capture: crate::clips_capture::GameCapture,
    background: &gpui::BackgroundExecutor,
) {
    capture.release_buffer();
    background.spawn(async move { drop(capture) }).detach();
}

#[cfg(any(windows, target_os = "macos"))]
fn capture_quality(settings: &ClipsSettings) -> (u32, u32, u32) {
    let quality = &settings.clips_quality;
    (
        quality.resolution.height() as u32,
        quality.frame_rate.fps() as u32,
        quality.bitrate_percent as u32,
    )
}

/// The engine's part of the Clips state: the store's non-persisted fields (`clips`, `newClipIds`, `hasClips`, the save
/// counter, `lastClipsError`), the keybind hook, and a short trace of what happened.
#[derive(Default)]
pub(in crate::ui) struct Engine {
    /// `m` in the store: every clip loaded from the folder or saved since, by id.
    pub clips: BTreeMap<String, Clip>,
    /// `newClipIds`.
    pub new_clip_ids: Vec<String>,
    pub has_clips: bool,
    /// `S`: saves started and not finished.
    pub in_flight: u32,
    /// `L`: the last engine error, shown in the entry points' tooltip.
    pub last_error: Option<String>,
    /// Whether an auto-clip failure (bad location or write error) has already been reported once
    /// since the last successful save or location change.
    pub auto_error_reported: bool,
    /// The account is listed for Clips (Nitro): the settings the recorder gets depend on it.
    listed: std::cell::Cell<bool>,
    #[cfg(any(windows, target_os = "macos"))]
    hook: Option<dc_hotkey::Hook>,
    /// What the engine did, newest last: dispatches, sounds and the texts of the notifications.
    pub trace: Vec<String>,
    /// `getVisibleGame()` with its `windowHandle`: the game the decoupled path records.
    #[cfg(any(windows, target_os = "macos"))]
    pub game: Option<crate::clips_capture::Game>,
    /// A program on no list the save key was pressed in: recorded until it ends while no game is known. It is not a
    /// game to the rest of the app, so the status says nothing about it.
    #[cfg(windows)]
    picked: Option<crate::clips_capture::Game>,
    /// The running capture of that game.
    #[cfg(any(windows, target_os = "macos"))]
    pub capture: Option<crate::clips_capture::GameCapture>,
    #[cfg(any(windows, target_os = "macos"))]
    pub capture_starting: bool,
    #[cfg(target_os = "macos")]
    capture_request: Option<CaptureRequest>,
    /// The last capture of this game ended without a single picture.
    #[cfg(any(windows, target_os = "macos"))]
    saw_nothing: bool,
    /// What the capture runs with, so a change of the page's quality restarts it: height, frame rate, percent.
    #[cfg(any(windows, target_os = "macos"))]
    pub capture_quality: Option<(u32, u32, u32)>,
    /// The one-second loop that keeps the capture in step with the game, the settings and the stream runs.
    pub ticking: bool,
    /// Set by the harness: the visible game is given by a script, and the scan does not replace it.
    pub test_game: bool,
    /// The Quick Bar state and picture cache (`ui::clips`).
    pub ui: crate::ui::clips::State,
    /// When the visible game became the visible one, and how long it is left alone before its window is captured.
    #[cfg(any(windows, target_os = "macos"))]
    pub game_since: Option<std::time::Instant>,
    #[cfg(any(windows, target_os = "macos"))]
    pub game_delay: Duration,
    /// When each running game's process was first detected (`RUNNING_GAMES_CHANGE` `added`), by pid.
    #[cfg(any(windows, target_os = "macos"))]
    pub detected: std::collections::HashMap<u32, std::time::Instant>,
    /// Debounces brief visible-game flaps while an active capture is still alive.
    #[cfg(any(windows, target_os = "macos"))]
    pub game_change_debounce: crate::clips_capture::GameChangeDebounce,
    /// Standalone microphone capture for no-stream clips outside a voice call.
    pub mic: Option<dc_voice::ClipMic>,
    /// "Gravecord, clip that", while it listens.
    pub voice_command: Option<dc_voice::ClipCommand>,
    /// The account session ended (logout, account switch, or quit): never reopen the clip mic on this view.
    pub session_ended: bool,
    /// Whether a clip mic worker-start error was already reported for the current failure streak.
    pub mic_error_reported: bool,
    /// Earliest instant to retry starting the clip mic worker after a spawn error.
    pub mic_retry_at: Option<std::time::Instant>,
}

impl Engine {
    /// `setClipsRecordingEnabled` and `setClipBufferLength`: the recorder keeps the stream's last `clipsLength` while
    /// clipping is on for this account, and nothing otherwise.
    pub(super) fn configure(&self, settings: &ClipsSettings) {
        dc_clips::recorder().configure(
            settings.clips_enabled && self.listed.get(),
            settings.clips_length.millis(),
        );
    }

    /// [`Engine::picked`] with its window as it is now, while it has one.
    #[cfg(windows)]
    pub(in crate::ui) fn picked_game(&mut self) -> Option<crate::clips_capture::Game> {
        let picked = self.picked.as_mut()?;
        match dc_detect::main_window(picked.pid) {
            Some(window) => picked.window = window,
            None => self.picked = None,
        }
        self.picked.clone()
    }

    fn note(&mut self, line: impl Into<String>) {
        let line = line.into();
        tracing::debug!("clips: {line}");
        self.trace.push(line);
        if self.trace.len() > TRACE_LINES {
            self.trace.remove(0);
        }
    }

    /// `CLIPS_LOAD_DIRECTORY_SUCCESS`: the loaded clips replace the known ones; `hasClips` follows.
    fn directory_loaded(&mut self, clips: Vec<Clip>) {
        self.clips = clips
            .into_iter()
            .filter(|clip| clip.meta.is_candidate != Some(true))
            .map(|clip| (clip.meta.id.clone(), clip))
            .collect();
        self.has_clips = !self.clips.is_empty();
    }

    /// Records an auto-clip failure and returns `true` only once until cleared by a successful
    /// save or storage-location update.
    pub(super) fn report_auto_error(&mut self, message: String) -> bool {
        self.last_error = Some(message);
        if self.auto_error_reported {
            false
        } else {
            self.auto_error_reported = true;
            true
        }
    }

    pub(super) fn clear_auto_error(&mut self) {
        self.auto_error_reported = false;
    }

    /// `CLIPS_SAVE_CLIP`: the counter goes down, the clip is stored with its new-clip mark.
    fn clip_saved(&mut self, clip: Clip) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if clip.meta.is_candidate != Some(true) {
            self.new_clip_ids.push(clip.meta.id.clone());
            self.clips.insert(clip.meta.id.clone(), clip);
            self.has_clips = true;
        }
    }
}

/// The wall clock in milliseconds since the Unix epoch.
fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// A data URL for the clip's first picture, made as the official client makes it when the engine returns none
/// (module 956050: the picture scaled to fit 640 x 360, JPEG at 0.9). Empty when the picture cannot be decoded (the
/// document allows an empty thumbnail).
fn thumbnail(first_unit: &[u8]) -> String {
    use base64::Engine as _;
    use image::{DynamicImage, RgbaImage, codecs::jpeg::JpegEncoder};
    let Some(picture) = crate::ui::clips::decode_keyframe(first_unit) else {
        return String::new();
    };
    let Some((width, height, rgba)) = dc_clips::preview::scaled_rgba_area(&picture, 640, 360)
    else {
        return String::new();
    };
    let Some(image) = RgbaImage::from_raw(width, height, rgba) else {
        return String::new();
    };
    let rgb = DynamicImage::ImageRgba8(image).to_rgb8();
    let mut jpeg = Vec::new();
    if JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&rgb)
        .is_err()
    {
        return String::new();
    }
    format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    )
}

/// What the save thread hands back.
struct Saved {
    clip: Clip,
}

enum SaveFailure {
    /// `buffer_warming_up`: no keyframe held yet.
    WarmingUp,
    Error(String),
}

/// Cuts the window, populates speaking participants/timeline/auto-clip metadata, makes the thumbnail,
/// and writes the file. Runs off the interface thread.
fn run_save(
    dir: PathBuf,
    mut meta: ClipMetadata,
    auto_trigger: Option<dc_clips::AutoClipTrigger>,
) -> Result<Saved, SaveFailure> {
    let snapshot = match dc_clips::recorder().snapshot() {
        Ok(snapshot) => snapshot,
        Err(SnapshotError::WarmingUp) => return Err(SaveFailure::WarmingUp),
        Err(other) => return Err(SaveFailure::Error(other.to_string())),
    };
    meta.application_name = snapshot.source.name.clone();
    meta.application_id = snapshot.source.application_id.clone();
    // Union existing participants (`[me]`) with everyone who spoke or contributed a voice track.
    for uid in &snapshot.speaking_users {
        let id_str = uid.to_string();
        if !meta.users.contains(&id_str) {
            meta.users.push(id_str);
        }
    }
    // Prepend speaking transitions and anchor `decision.timestamp = snapshot.end_ms` so the
    // speaking overlay aligns exactly with `[snapshot.start_ms, snapshot.end_ms]`.
    let mut timeline = snapshot.speaking_timeline.clone();
    if let Some(trigger) = auto_trigger {
        meta.clip_method = "auto".to_owned();
        let decision = trigger.decision_json(snapshot.end_ms);
        timeline.push(decision.clone());
        meta.decision = Some(decision);
        meta.audio_events =
            Some(trigger.audio_events_json(snapshot.start_ms, snapshot.duration_ms));
        let duration_s = snapshot.duration_ms as f64 / 1000.0;
        let start_s = trigger.trim_start_ms.saturating_sub(snapshot.start_ms) as f64 / 1000.0;
        let end_s =
            (trigger.trim_end_ms.saturating_sub(snapshot.start_ms) as f64 / 1000.0).min(duration_s);
        if end_s >= start_s + 5.0 && (start_s > 0.5 || end_s + 0.5 < duration_s) {
            meta.edit_metadata = Some(serde_json::json!({
                "start": start_s,
                "end": end_s,
                "applicationAudio": true,
                "voiceAudio": true,
                "soundboardAudio": true,
                "crop": {"preset": "original"},
            }));
        }
    } else {
        let signal = serde_json::json!({"type": "manual"});
        let decision = serde_json::json!({"signal": signal, "timestamp": snapshot.end_ms});
        timeline.push(decision.clone());
        meta.decision = Some(decision);
    }
    meta.timeline = timeline;
    meta.thumbnail = thumbnail(&snapshot.first_keyframe);
    let path = dir.join(dc_clips::file_name(&meta.application_name, &meta.id));
    let size = snapshot
        .write(&path, &mut meta)
        .map_err(|error| SaveFailure::Error(format!("could not write the clip: {error}")))?;
    Ok(Saved {
        clip: Clip {
            meta,
            filepath: path,
            size_bytes: size,
        },
    })
}

/// Quiet toast shown when an auto clip finishes saving.
fn auto_clip_toast(kind: dc_clips::SignalKind) -> &'static str {
    match kind {
        dc_clips::SignalKind::Shouting => "Auto Clip saved (Shouting)",
        dc_clips::SignalKind::Laughter => "Auto Clip saved (LOL)",
    }
}

/// Whether manual clip saving has an eligible source: clipping is enabled, and either our own
/// stream is active or no-stream game recording is enabled with an active game capture.
pub(super) fn save_eligible(
    clips_enabled: bool,
    streaming: bool,
    decoupled_enabled: bool,
    has_game_capture: bool,
) -> bool {
    clips_enabled && (streaming || (decoupled_enabled && has_game_capture))
}

/// Inputs to [`should_open_clip_mic`]: whether standalone no-stream clip capture should open the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClipMicSituation {
    /// Enable Clipping is on and the account is listed for it.
    pub clips_enabled: bool,
    /// "Record clips without streaming" is on.
    pub decoupled_enabled: bool,
    /// "Record my microphone" is on.
    pub mic_enabled: bool,
    /// Standalone game capture is actively running (not starting, stopped, or handed over to a stream).
    pub game_capture_running: bool,
    /// A voice call is connecting or connected.
    pub in_voice_call: bool,
    /// An account session is active with a known user id (not logged out, switching, or quitting).
    pub session_active: bool,
}

/// Whether standalone no-stream clip capture should hold the user's microphone open.
///
/// Opens only while Clips, "Record clips without streaming", and "Record my microphone" are all
/// enabled, standalone game capture is really running, no voice call is connecting or connected,
/// and the account session is active.
pub(super) fn should_open_clip_mic(s: &ClipMicSituation) -> bool {
    s.clips_enabled
        && s.decoupled_enabled
        && s.mic_enabled
        && s.game_capture_running
        && !s.in_voice_call
        && s.session_active
}

/// Inputs to [`should_listen`]: whether "gravecord, clip that" is listened for.
#[derive(Clone, Copy)]
pub(super) struct VoiceCommandSituation {
    /// "Save clips with your voice" is on.
    pub wanted: bool,
    pub clips_enabled: bool,
    /// A stream or a game is being recorded into the clip buffer.
    pub buffer_running: bool,
    /// The call or the clips' own track has a microphone open.
    pub microphone_open: bool,
    /// The account session is active.
    pub session_active: bool,
}

/// Never a reason to open a microphone: without an open one it does not listen.
pub(super) fn should_listen(s: &VoiceCommandSituation) -> bool {
    s.wanted && s.clips_enabled && s.buffer_running && s.microphone_open && s.session_active
}

/// What the save keybind does on key down, and the voice command when it hears its phrase.
fn save_signal(updates: tokio::sync::mpsc::UnboundedSender<Update>) -> impl Fn() + Send + 'static {
    move || {
        let _ = updates.send(Update::ClipSaveKey);
    }
}

impl Root {
    /// Whether Nitro Tier 2 Auto Clipping is active for this account.
    pub(in crate::ui) fn clips_autoclip_active(&self) -> bool {
        self.stores.account.premium_type == Some(2)
            && self.clips_enabled()
            && self
                .clips
                .store
                .settings
                .enable_autoclipping
                .unwrap_or(false)
    }

    /// The account's tier decides whether the recorder may keep anything; it is read where it can change (the
    /// connection opening, a stream starting, a setting changing).
    pub(in crate::ui) fn clips_sync_engine(&mut self) {
        self.clips.engine.listed.set(self.clips_listed());
        self.clips.engine.configure(&self.clips.store.settings);
        dc_clips::recorder().set_autoclip_enabled(self.clips_autoclip_active());
        if !self.clips_enabled()
            || !self.clips_decoupled_enabled()
            || !self.clips_decoupled_mic_enabled()
        {
            self.clips_stop_mic();
        }
        let listen = should_listen(&self.clips_voice_command_situation());
        self.clips_listen(listen);
    }

    fn clips_voice_command_situation(&self) -> VoiceCommandSituation {
        VoiceCommandSituation {
            wanted: self.clips_voice_command_enabled(),
            clips_enabled: self.clips_enabled(),
            buffer_running: dc_clips::recorder().has_source(),
            microphone_open: self.call.is_some() || self.clips_mic_active(),
            session_active: !self.clips.engine.session_ended,
        }
    }

    /// Starts or stops listening for "gravecord, clip that".
    fn clips_listen(&mut self, listen: bool) {
        if listen == self.clips.engine.voice_command.is_some() {
            return;
        }
        if !listen {
            self.clips.engine.voice_command = None;
            self.clips.engine.note("voice command stopped");
            return;
        }
        match dc_voice::ClipCommand::start(save_signal(self.updates.clone())) {
            Ok(command) => {
                self.clips.engine.voice_command = Some(command);
                self.clips.engine.note("voice command started");
            }
            Err(error) => tracing::warn!("clip voice command not started: {error}"),
        }
    }

    /// Whether the standalone no-stream clip microphone is currently open.
    pub(in crate::ui) fn clips_mic_active(&self) -> bool {
        self.clips.engine.mic.is_some()
    }

    /// Applies account-panel mute/deafen immediately to an active standalone clip microphone.
    pub(in crate::ui) fn clips_sync_mic_muted(&self) {
        if let Some(mic) = &self.clips.engine.mic {
            mic.set_muted(self.self_mute || self.self_deaf || self.temporary_mute);
        }
    }

    /// Closes the standalone clip microphone immediately and updates the push-to-talk hook.
    pub(in crate::ui) fn clips_stop_mic(&mut self) {
        if self.clips.engine.mic.take().is_some() {
            tracing::debug!("clips: standalone microphone stopped");
            self.clips.engine.note("clip mic stopped");
            self.sync_ptt_hook();
        }
        self.clips.engine.mic_error_reported = false;
        self.clips.engine.mic_retry_at = None;
    }

    /// Ends clip microphone capture permanently for this view (logout, account switch, or quit).
    pub(in crate::ui) fn clips_end_session(&mut self) {
        self.clips.engine.session_ended = true;
        self.clips_stop_mic();
        self.clips_listen(false);
    }

    fn clips_mic_situation(&self) -> ClipMicSituation {
        #[cfg(any(windows, target_os = "macos"))]
        let own_stream = self.own_stream_active() && dc_clips::recorder().is_stream_attached();
        #[cfg(any(windows, target_os = "macos"))]
        let game_capture_running = !own_stream
            && self
                .clips
                .engine
                .capture
                .as_ref()
                .is_some_and(|capture| capture.ended().is_none());
        #[cfg(not(any(windows, target_os = "macos")))]
        let game_capture_running = false;
        let has_user_id = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|user| user.id != 0);
        ClipMicSituation {
            clips_enabled: self.clips_enabled(),
            decoupled_enabled: self.clips_decoupled_enabled(),
            mic_enabled: self.clips_decoupled_mic_enabled(),
            game_capture_running,
            in_voice_call: self.call.is_some(),
            session_active: !self.clips.engine.session_ended && has_user_id,
        }
    }

    /// Opens or closes the standalone clip microphone to match [`should_open_clip_mic`], syncs
    /// mute state, and surfaces any once-per-outage open failure as a toast.
    pub(in crate::ui) fn clips_sync_mic(&mut self, cx: &mut Context<Self>) {
        let situation = self.clips_mic_situation();
        if !should_open_clip_mic(&situation) {
            self.clips_stop_mic();
            return;
        }
        let Some(user_id) = self.stores.current_user.as_ref().map(|user| user.id) else {
            self.clips_stop_mic();
            return;
        };
        let muted = self.self_mute || self.self_deaf || self.temporary_mute;
        if let Some(mic) = &self.clips.engine.mic {
            if mic.user_id() == user_id {
                mic.set_muted(muted);
                if let Some(error) = mic.take_failure() {
                    self.clips
                        .engine
                        .note(format!("clip mic unavailable: {error}"));
                    if !crate::storage::is_capture_run() {
                        self.show_app_toast(
                            "Could not open microphone; clips will continue without your voice",
                            cx,
                        );
                    }
                }
                return;
            }
            self.clips_stop_mic();
        }
        #[cfg(windows)]
        let is_test_game = self
            .clips
            .engine
            .capture
            .as_ref()
            .is_some_and(|capture| capture.game.window == crate::clips_capture::TEST_WINDOW);
        #[cfg(not(windows))]
        let is_test_game = false;
        if is_test_game
            || crate::storage::is_capture_run()
            || crate::inert::skip("clip microphone")
        {
            return;
        }
        let now = std::time::Instant::now();
        if self
            .clips
            .engine
            .mic_retry_at
            .is_some_and(|retry| now < retry)
        {
            return;
        }
        match dc_voice::ClipMic::start(user_id, muted) {
            Ok(mic) => {
                tracing::debug!("clips: standalone microphone started");
                self.clips.engine.note("clip mic started");
                self.clips.engine.mic = Some(mic);
                self.clips.engine.mic_error_reported = false;
                self.clips.engine.mic_retry_at = None;
                self.sync_ptt_hook();
            }
            Err(error) => {
                self.clips.engine.mic_retry_at = Some(now + dc_voice::CLIP_MIC_RETRY_DELAY);
                if !self.clips.engine.mic_error_reported {
                    self.clips.engine.mic_error_reported = true;
                    tracing::warn!("clip microphone unavailable: {error}");
                    self.clips
                        .engine
                        .note(format!("clip mic could not start: {error}"));
                    if !crate::storage::is_capture_run() {
                        self.show_app_toast(
                            "Could not open microphone; clips will continue without your voice",
                            cx,
                        );
                    }
                }
            }
        }
    }

    /// The game the decoupled path records changed (`getVisibleGame()`): `None` when there is none or it has no window.
    #[cfg(any(windows, target_os = "macos"))]
    pub(in crate::ui) fn clips_game_changed(
        &mut self,
        game: Option<crate::clips_capture::Game>,
        cx: &mut Context<Self>,
    ) {
        if self.clips.engine.game != game {
            let same_target = match (&self.clips.engine.game, &game) {
                (Some(prev), Some(next)) => prev.same_target(next),
                _ => false,
            };
            if same_target {
                if let Some(ref next) = game {
                    if let Some(capture) = self.clips.engine.capture.as_mut()
                        && capture.game.same_target(next)
                    {
                        capture.game.name = next.name.clone();
                        capture.game.application_id = next.application_id.clone();
                        dc_clips::recorder().update_source(SourceInfo {
                            name: next.name.clone(),
                            application_id: next.application_id.clone(),
                        });
                    }
                    self.clips.engine.game = game;
                }
            } else {
                // A game newly added to the running list waits 30 s from its detection before its window is captured;
                // one that was already running starts at once (module 516130). A test game does not wait.
                let new_process = self.clips.engine.game.as_ref().map(|game| game.pid)
                    != game.as_ref().map(|game| game.pid);
                if new_process {
                    let now = std::time::Instant::now();
                    self.clips.engine.saw_nothing = false;
                    self.clips.engine.game_since = Some(
                        game.as_ref()
                            .and_then(|game| self.clips.engine.detected.get(&game.pid).copied())
                            .unwrap_or(now),
                    );
                    self.clips.engine.game_delay = if self.clips.engine.test_game {
                        Duration::ZERO
                    } else {
                        crate::clips_capture::NEW_GAME_DELAY
                    };
                }
                self.clips.engine.note(match &game {
                    Some(game) => format!(
                        "visible game {} pid {} window {:#x}",
                        game.name, game.pid, game.window
                    ),
                    None => "visible game none".to_owned(),
                });
                // `CLIPS_SESSION_STOP` / `CLIPS_SESSION_START` (module 516130): the game that was running offers its
                // clips, and a session that starts with no game before it closes the panel.
                let previous = self.clips.engine.game.take();
                match previous.and_then(|previous| {
                    crate::ui::clips::clip_session_key(
                        previous.application_id.as_deref(),
                        &previous.name,
                    )
                }) {
                    Some(id) => self.clips_session_stop(Some(id), cx),
                    None => self.clips_session_start(cx),
                }
                self.clips.engine.game = game;
            }
        }
        self.clips_ensure_ticking(cx);
        self.clips_sync_capture(cx);
    }

    /// The one-second loop also runs without a recording while something waits for one to start.
    pub(in crate::ui) fn clips_tick_if_needed(&mut self, cx: &mut Context<Self>) {
        if (self.clips_autoclip_active()
            || self.clips_enabled() && self.clips_voice_command_enabled())
            && !crate::storage::is_capture_run()
        {
            self.clips_ensure_ticking(cx);
        }
    }

    /// Starts the one-second loop once.
    pub(in crate::ui) fn clips_ensure_ticking(&mut self, cx: &mut Context<Self>) {
        if self.clips.engine.ticking {
            return;
        }
        self.clips.engine.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this
                    .update(cx, |this, cx| {
                        #[cfg(any(windows, target_os = "macos"))]
                        this.clips_sync_capture(cx);
                        #[cfg(not(any(windows, target_os = "macos")))]
                        this.clips_sync_engine();
                        this.clips_poll_autoclip(cx);
                        this.clips_ui_tick(cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// The decoupled path (module 489496 `yd`, `B = U && x && k`): while Enable Clipping is on, a visible game has a
    /// window and no stream of ours feeds the buffer, the game's window is captured with the page's quality. It stops
    /// when the game goes, Clipping is turned off, a stream takes the buffer (its sender feeds the same clips: one
    /// capture serves both) or the quality changes (it restarts).
    #[cfg(any(windows, target_os = "macos"))]
    pub(in crate::ui) fn clips_sync_capture(&mut self, cx: &mut Context<Self>) {
        self.clips_sync_engine();
        self.clips_tick_if_needed(cx);
        let wanted_quality = capture_quality(&self.clips.store.settings);
        let location = &self.clips.store.settings.storage_location;
        let location_set = !location.is_empty() && location != DEFAULT_LOCATION;
        let enabled = self.clips_enabled();
        let decoupled = self.clips_decoupled_enabled();
        let own_stream = self.own_stream_active() && dc_clips::recorder().is_stream_attached();
        // The timer also services reminders. It needn't enumerate windows or
        // query fullscreen state when no standalone capture can run.
        let standalone = enabled && decoupled && location_set && !own_stream;
        if !standalone && self.clips.engine.capture.is_none() {
            self.clips_sync_mic(cx);
            return;
        }
        let engine = &mut self.clips.engine;
        if standalone
            && !engine.test_game
            && let Some(current) = engine.game.as_mut()
            && let Some(fresh) = dc_detect::main_window(current.pid)
        {
            current.window = fresh;
        }
        let now = std::time::Instant::now();
        let game = engine.game.clone();
        #[cfg(target_os = "macos")]
        if engine.capture_request.as_ref().is_some_and(|request| {
            !request.still_wanted(
                enabled && decoupled && !own_stream && location_set,
                game.as_ref(),
                wanted_quality,
            )
        }) {
            engine.capture_request = None;
        }
        let ended = engine.capture.as_ref().and_then(|capture| capture.ended());
        if ended.is_some()
            && let Some(capture) = &engine.capture
        {
            engine.saw_nothing = capture.sees_nothing();
            if engine.saw_nothing {
                // Try again in ten seconds, not at once.
                engine.game_since = Some(now);
                engine.game_delay = Duration::from_secs(10);
            }
        }
        let planned_game = engine.game_change_debounce.resolve(
            engine.capture.as_ref().map(|capture| &capture.game),
            ended.is_some(),
            game.as_ref(),
            now,
        );
        let plan = crate::clips_capture::plan(&crate::clips_capture::Situation {
            enabled,
            decoupled,
            own_stream,
            location_set,
            game: planned_game,
            game_age: crate::clips_capture::game_age(engine.game_since, now),
            delay: engine.game_delay,
            quality: wanted_quality,
            running: engine
                .capture
                .as_ref()
                .zip(engine.capture_quality)
                .map(|(capture, quality)| (&capture.game, quality, ended)),
            starting: engine.capture_starting,
        });
        let mut capture_stopped = false;
        if let Some(why) = plan.stop
            && let Some(capture) = engine.capture.take()
        {
            engine.game_change_debounce.clear();
            let (captured, encoded) = capture.counts();
            let line = format!(
                "clip buffer stopped for {}: {why} ({captured} pictures captured, {encoded} encoded)",
                capture.game.name
            );
            tracing::info!("{line}");
            engine.note(line);
            #[cfg(target_os = "macos")]
            stop_game_capture(capture, cx.background_executor());
            #[cfg(not(target_os = "macos"))]
            drop(capture);
            capture_stopped = true;
        }
        if let Some(capture) = engine.capture.as_mut() {
            if let Some(latest) = game.as_ref()
                && capture.game.same_target(latest)
                && (capture.game.name != latest.name
                    || capture.game.application_id != latest.application_id)
            {
                capture.game.name = latest.name.clone();
                capture.game.application_id = latest.application_id.clone();
                dc_clips::recorder().update_source(SourceInfo {
                    name: latest.name.clone(),
                    application_id: latest.application_id.clone(),
                });
            }
            capture.tick_keyframe();
        }
        if capture_stopped {
            self.update_power_mode(cx);
        }
        self.clips_sync_mic(cx);
        if !plan.start {
            return;
        }
        let engine = &mut self.clips.engine;
        let Some(mut game) = game else { return };
        if !engine.test_game
            && let Some(fresh) = dc_detect::main_window(game.pid)
        {
            if let Some(current) = engine.game.as_mut() {
                current.window = fresh;
            }
            game.window = fresh;
        }
        engine.capture_starting = true;
        #[cfg(target_os = "macos")]
        {
            engine.capture_request = Some(CaptureRequest {
                game: game.clone(),
                quality: wanted_quality,
            });
        }
        let (height, fps, percent) = wanted_quality;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::clips_capture::GameCapture::start(game, height, fps, percent)
                })
                .await;
            let mut result = Some(result);
            let _ = this.update(cx, |this, cx| {
                // A slow device can finish opening after the user has switched
                // clipping or no-stream game recording off. Drop it here instead of running until the next tick.
                this.clips.engine.capture_starting = false;
                if !this.clips_enabled() || !this.clips_decoupled_enabled() {
                    #[cfg(target_os = "macos")]
                    {
                        this.clips.engine.capture_request = None;
                        if let Some(Ok(capture)) = result.take() {
                            stop_game_capture(capture, cx.background_executor());
                        }
                    }
                    return;
                }
                let mut started_ok = false;
                #[cfg(target_os = "macos")]
                let (wanted, wanted_quality) = {
                    let settings = &this.clips.store.settings;
                    let wanted = this.clips_enabled()
                        && this.clips_decoupled_enabled()
                        && !this.own_stream_active()
                        && !settings.storage_location.is_empty()
                        && settings.storage_location != DEFAULT_LOCATION;
                    (wanted, capture_quality(settings))
                };
                {
                    let engine = &mut this.clips.engine;
                    let Some(result) = result.take() else { return };
                    #[cfg(target_os = "macos")]
                    let result = {
                        if !engine.capture_request.take().is_some_and(|request| {
                            request.still_wanted(wanted, engine.game.as_ref(), wanted_quality)
                        }) {
                            if let Ok(capture) = result {
                                stop_game_capture(capture, cx.background_executor());
                            }
                            return;
                        }
                        match result {
                            Ok(mut capture) => {
                                if engine.game.as_ref() != Some(&capture.game)
                                    || !capture.claim_buffer(dc_clips::recorder())
                                {
                                    stop_game_capture(capture, cx.background_executor());
                                    return;
                                }
                                Ok(capture)
                            }
                            Err(error) => Err(error),
                        }
                    };
                    match result {
                        Ok(capture) => {
                            let line = format!(
                                "clip buffer started for {}: {}x{} at {} fps, {} b/s, encoder {}, game sound {}",
                                capture.game.name,
                                capture.settings.width,
                                capture.settings.height,
                                capture.settings.fps,
                                capture.settings.bitrate,
                                capture.backend(),
                                capture.audio_error.as_deref().unwrap_or("recorded")
                            );
                            tracing::info!("{line}");
                            engine.capture = Some(capture);
                            engine.capture_quality = Some((height, fps, percent));
                            engine.game_change_debounce.clear();
                            engine.last_error = None;
                            engine.note(line);
                            started_ok = true;
                        }
                        Err(error) => {
                            let line = format!("clip buffer could not start: {error}");
                            tracing::info!("{line}");
                            engine.note(line);
                            engine.last_error = Some(error);
                            // Try again in ten seconds, not every second.
                            engine.game_since = Some(std::time::Instant::now());
                            engine.game_delay = Duration::from_secs(10);
                        }
                    }
                }
                if started_ok {
                    this.clips_ensure_ticking(cx);
                    this.clips_sync_mic(cx);
                    this.update_power_mode(cx);
                }
                cx.notify();
            });
            #[cfg(target_os = "macos")]
            if let Some(Ok(capture)) = result {
                stop_game_capture(capture, cx.background_executor());
            }
        })
        .detach();
    }

    /// A stream of ours is about to start: the recorder learns what it shows (`sourceName`) and the settings are
    /// current.
    pub(in crate::ui) fn clips_stream_starting(
        &mut self,
        source_name: &str,
        source_id: Option<dc_media::screen::SourceId>,
    ) {
        self.clips_sync_engine();
        #[cfg(target_os = "macos")]
        {
            self.clips.engine.capture_request = None;
        }
        let application_id = match source_id {
            Some(dc_media::screen::SourceId::Window(hwnd)) => {
                #[cfg(any(windows, target_os = "macos"))]
                {
                    self.clips
                        .engine
                        .game
                        .as_ref()
                        .filter(|game| {
                            game.window == hwnd || game.name.eq_ignore_ascii_case(source_name)
                        })
                        .and_then(|game| game.application_id.clone())
                        .or_else(|| {
                            self.detect
                                .store
                                .visible_running_games()
                                .into_iter()
                                .find(|game| {
                                    game.pid.is_some_and(|pid| {
                                        dc_detect::main_window(pid) == Some(hwnd)
                                    }) || game
                                        .name
                                        .as_deref()
                                        .is_some_and(|name| name.eq_ignore_ascii_case(source_name))
                                })
                                .and_then(|game| game.id.clone())
                        })
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                {
                    let _ = hwnd;
                    self.detect
                        .store
                        .visible_running_games()
                        .into_iter()
                        .find(|game| {
                            game.name
                                .as_deref()
                                .is_some_and(|name| name.eq_ignore_ascii_case(source_name))
                        })
                        .and_then(|game| game.id.clone())
                }
            }
            Some(dc_media::screen::SourceId::Display(_)) | None => None,
        };
        dc_clips::recorder().announce_source(SourceInfo {
            name: source_name.to_owned(),
            application_id,
        });
    }

    /// The connection opened: the engine is configured, the keybind watched, and the clips in the storage folder
    /// loaded (`Fb` in module 489496 runs at `CONNECTION_OPEN`).
    pub(in crate::ui) fn clips_connection_open(&mut self, cx: &mut Context<Self>) {
        self.clips_sync_engine();
        self.sync_clips_hook();
        self.clips_reload_directory(cx);
        self.clips_tick_if_needed(cx);
    }

    /// Loads the clips of `dir` into the library as the folder scan does, without saving it as the location.
    #[cfg(feature = "capture")]
    pub(super) fn clips_load_library(&mut self, dir: &Path) -> usize {
        let clips = dc_clips::load_directory(dir);
        let count = clips.len();
        self.clips.engine.directory_loaded(clips);
        count
    }

    /// `loadClipsDirectory(storageLocation)` and `CLIPS_LOAD_DIRECTORY_SUCCESS`. Does nothing while the location is
    /// still the unresolved default.
    pub(super) fn clips_reload_directory(&mut self, cx: &mut Context<Self>) {
        let location = self.clips.store.settings.storage_location.clone();
        if location == DEFAULT_LOCATION || location.is_empty() {
            return;
        }
        let dir = PathBuf::from(location);
        cx.spawn(async move |this, cx| {
            let scan = dir.clone();
            let clips = cx
                .background_executor()
                .spawn(async move { dc_clips::load_directory(&scan) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // The folder may have changed while the scan ran.
                if Path::new(&this.clips.store.settings.storage_location) == dir.as_path() {
                    let count = clips.len();
                    this.clips.engine.directory_loaded(clips);
                    this.clips
                        .engine
                        .note(format!("CLIPS_LOAD_DIRECTORY_SUCCESS clips={count}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Only an installed save hook can claim a keypad press in the focused window.
    #[cfg(windows)]
    pub(in crate::ui) fn hooked_clip_shortcut(&self) -> Option<&[[u32; 3]]> {
        self.clips
            .engine
            .hook
            .as_ref()
            .map(|_| self.clips.keybind.as_slice())
    }

    /// The system-wide `SAVE_CLIP` keybind (module 596339): watched while Enable Clipping is on, never in a capture run,
    /// and not while the keybind is being recorded. It fires on key down only.
    pub(in crate::ui) fn sync_clips_hook(&mut self) {
        let wanted = !storage::is_capture_run()
            && !self.clips.recording
            && self.clips_enabled()
            && !self.clips.keybind.is_empty();
        #[cfg(any(windows, target_os = "macos"))]
        {
            #[cfg(target_os = "macos")]
            let wanted = wanted && dc_hotkey::supports_global_shortcut(&self.clips.keybind);
            if !wanted {
                if let Some(hook) = self.clips.engine.hook.take() {
                    hook.stop();
                }
                return;
            }
            let shortcut = self.clips.keybind.clone();
            match &self.clips.engine.hook {
                Some(hook) => hook.set_shortcut(shortcut),
                None => {
                    let save = save_signal(self.updates.clone());
                    match dc_hotkey::start(shortcut, move |down| {
                        if down {
                            save();
                        }
                    }) {
                        Ok(hook) => {
                            hook.set_trigger_on_main(true);
                            self.clips.engine.hook = Some(hook);
                        }
                        Err(error) => tracing::warn!("clip keybind hook not started: {error}"),
                    }
                }
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = wanted;
    }

    /// The keybind went down (`[H.hCu.SAVE_CLIP]`): ignored unless `T()` is true, then the manual signal and the save.
    pub(in crate::ui) fn clips_save_key(&mut self, cx: &mut Context<Self>) {
        if self.clips.recording
            || !self.clips_enabled()
            || crate::plugins::passcode_lock::locked()
        {
            return;
        }
        self.clips_save_or_say(cx);
    }

    /// A manual save that never ends in silence: when there is nothing to save it says why, and gets the recording
    /// going where it can, also of a program that is on no list.
    pub(in crate::ui) fn clips_save_or_say(&mut self, cx: &mut Context<Self>) {
        let SaveStart::NoOp(reason) = self.clips_save(cx) else {
            return;
        };
        let location = &self.clips.store.settings.storage_location;
        let location_set = !location.is_empty() && location != DEFAULT_LOCATION;
        let decoupled = self.clips_decoupled_enabled();
        let streaming = self.own_stream_active();
        #[cfg(windows)]
        let picked_now = location_set && decoupled && !streaming && self.clips_pick_front_program(cx);
        #[cfg(not(windows))]
        let picked_now = false;
        let engine = &self.clips.engine;
        #[cfg(any(windows, target_os = "macos"))]
        let (game, recording, sees_nothing) = (
            engine.game.as_ref().map(|game| game.name.as_str()),
            engine.capture.is_some(),
            engine
                .capture
                .as_ref()
                .map_or(engine.saw_nothing, |capture| capture.sees_nothing()),
        );
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(capture) = &engine.capture {
            let (captured, encoded) = capture.counts();
            tracing::info!("clip key: {captured} pictures captured, {encoded} encoded so far");
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let (game, recording, sees_nothing) = (None, false, false);
        let why = silence(&SilenceFacts {
            reason,
            location_set,
            streaming,
            decoupled,
            game,
            picked_now,
            recording,
            sees_nothing,
            last_error: engine.last_error.as_deref(),
        });
        #[cfg(any(windows, target_os = "macos"))]
        if matches!(
            why,
            Silence::NowRecording(_)
                | Silence::NowRecordingUnknown(_)
                | Silence::NoPicture(_)
                | Silence::Failed(_)
        ) {
            // A new game is left alone for its first seconds, and a failed start for ten; someone who wants a clip
            // of it does not wait.
            self.clips.engine.game_delay = Duration::ZERO;
            self.clips_sync_capture(cx);
        }
        self.clips_say(&why, cx);
    }

    /// No game is known and the save key was pressed: the program in front is the one meant.
    #[cfg(windows)]
    fn clips_pick_front_program(&mut self, cx: &mut Context<Self>) -> bool {
        if self.clips.engine.game.is_some() || self.clips.engine.test_game {
            return false;
        }
        let Some(program) = self.unknown_program_in_front() else {
            return false;
        };
        let Some((pid, window)) = program
            .pid
            .and_then(|pid| Some((pid, dc_detect::main_window(pid)?)))
        else {
            return false;
        };
        let game = crate::clips_capture::Game {
            pid,
            window,
            name: program.name.unwrap_or_default(),
            application_id: None,
        };
        self.clips.engine.last_error = None;
        self.clips.engine.picked = Some(game.clone());
        self.clips_game_changed(Some(game), cx);
        true
    }

    /// Says it where someone in a game notices: the error sound, then the overlay, or a card or desktop notification.
    fn clips_say(&mut self, why: &Silence, cx: &mut Context<Self>) {
        let (title, body) = why.text(&shortcut_text(&self.clips.keybind));
        tracing::info!("clip key: {title}: {body}");
        self.clips.engine.note(format!("notice \"{title}\" \"{body}\""));
        if crate::storage::is_capture_run() {
            return;
        }
        crate::sounds::play_with("clip_error", SAVE_SOUND_VOLUME, Output::Default);
        if self.overlay.shown.is_some() {
            self.overlay_clip_text(format!("{title}. {body}"), cx);
            return;
        }
        #[cfg(windows)]
        let action = match (why, &self.clips.engine.picked) {
            (Silence::NowRecordingUnknown(_), Some(game)) => Action::AddGame(game.pid),
            _ => Action::None,
        };
        #[cfg(not(windows))]
        let action = Action::None;
        let focused = self.notification_runtime.foreground(false);
        self.plugin_notify(
            Notification {
                title,
                body,
                icon: None,
                action,
            },
            focused,
            cx,
        );
    }

    /// `yd` for a manual clip on the Go Live path.
    pub(in crate::ui) fn clips_save(&mut self, cx: &mut Context<Self>) -> SaveStart {
        self.clips_sync_engine();
        let noop = |this: &mut Self, reason: NoOp| {
            this.clips
                .engine
                .note(format!("CLIPS_SAVE_CLIP_NO_OP reason={}", reason.code()));
            SaveStart::NoOp(reason)
        };
        if self.clips.engine.in_flight >= MAX_SAVES_IN_FLIGHT {
            return noop(self, NoOp::MaxConcurrentSaves);
        }
        // The native module is part of this client, so it is always loaded. A source: the account is clipping and
        // streaming (`F`), or clipping with no-stream game recording enabled and a visible game being captured (`B`).
        let streaming = self.own_stream_active();
        #[cfg(any(windows, target_os = "macos"))]
        let has_game_capture =
            self.clips.engine.game.is_some() && self.clips.engine.capture.is_some();
        #[cfg(not(any(windows, target_os = "macos")))]
        let has_game_capture = false;
        if !save_eligible(
            self.clips_enabled(),
            streaming,
            self.clips_decoupled_enabled(),
            has_game_capture,
        ) {
            return noop(self, NoOp::NoEligibleSource);
        }
        let recorder = dc_clips::recorder();
        if !recorder.has_source() || !recorder.is_ready() {
            return noop(self, NoOp::RecordingNotReady);
        }
        let location = self.clips.store.settings.storage_location.clone();
        if location == DEFAULT_LOCATION || location.is_empty() {
            self.clips.engine.last_error = Some("No storage location".to_owned());
            return noop(self, NoOp::NoEligibleSource);
        }
        // `CLIPS_SAVE_CLIP_START`, the `clip_save` sound for a manual clip, and the "Saving clip" notification.
        self.clips.engine.in_flight += 1;
        let sound = crate::sounds::play_with("clip_save", SAVE_SOUND_VOLUME, Output::Default);
        self.clips.engine.note(format!(
            "CLIPS_SAVE_CLIP_START clipType={} clipMethod=manual",
            if streaming { "streamer" } else { "decoupled" }
        ));
        self.clips.engine.note("sound clip_save volume=0.5");
        self.clips
            .engine
            .note("notification \"Saving clip\" (not drawn: no capture of it)");
        if !crate::storage::is_capture_run() {
            self.overlay_clip_notice("NBMK9m", cx);
        }
        let me = self
            .stores
            .current_user
            .as_ref()
            .map(|user| user.id.to_string())
            .into_iter()
            .collect::<Vec<_>>();
        let mut meta = ClipMetadata::new_manual(
            uuid::Uuid::new_v4().to_string(),
            epoch_ms(),
            String::new(),
            me,
        );
        let moment = dc_clips::now_ms();
        let signal = serde_json::json!({"type": "manual"});
        meta.timeline = vec![serde_json::json!({"signal": signal, "timestamp": moment})];
        meta.decision = Some(serde_json::json!({"signal": signal, "timestamp": moment}));
        if let Some(call) = &self.call {
            meta.channel_id = Some(call.channel.to_string());
            meta.guild_id = (call.guild != 0).then(|| call.guild.to_string());
        }
        let id = meta.id.clone();
        let dir = PathBuf::from(location);
        cx.spawn(async move |this, cx| {
            let watched = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { run_save(dir, meta, None) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.clips_save_finished(&watched, result, Some(sound), None, cx);
            });
        })
        .detach();
        // The 60 second watchdog: `CLIPS_SAVE_CLIP_TIMEOUT` changes nothing but the record of it.
        let pending = self.clips.engine.in_flight;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_TIMEOUT).await;
            let _ = this.update(cx, |this, _| {
                if this.clips.engine.in_flight >= pending && pending > 0 {
                    this.clips
                        .engine
                        .note("CLIPS_SAVE_CLIP_TIMEOUT elapsedMs=60000");
                }
            });
        })
        .detach();
        cx.notify();
        SaveStart::Started
    }

    /// Polls the real-time Nitro Auto Clipping detector on the 1-second tick and triggers a silent save when due.
    fn clips_poll_autoclip(&mut self, cx: &mut Context<Self>) {
        if !self.clips_autoclip_active() {
            return;
        }
        let recorder = dc_clips::recorder();
        if self.clips.engine.in_flight >= MAX_SAVES_IN_FLIGHT {
            if recorder.note_autoclip_deferred_in_flight() {
                tracing::debug!(
                    in_flight = self.clips.engine.in_flight,
                    "autoclip: detection waiting (save in flight)"
                );
            }
            return;
        }
        let Some(trigger) = recorder.take_due_autoclip() else {
            return;
        };
        self.clips_save_auto(trigger, cx);
    }

    /// Saves a Nitro Auto Clip silently (no shutter sound, smart-trimmed to the highlight moment) and
    /// enforces the configured `max_auto_clips` cap by pruning oldest unstarred auto clips.
    fn clips_save_auto(&mut self, trigger: dc_clips::AutoClipTrigger, cx: &mut Context<Self>) {
        let location = self.clips.store.settings.storage_location.clone();
        if location == DEFAULT_LOCATION || location.is_empty() {
            tracing::debug!("autoclip: detection skipped (no storage location)");
            tracing::warn!("autoclip: cannot save clip because no clips storage location is set");
            self.clips
                .engine
                .note("CLIPS_SAVE_CLIP_ERROR clipMethod=auto reason=no_storage_location");
            if self
                .clips
                .engine
                .report_auto_error("No clips storage location is configured".to_owned())
                && !crate::storage::is_capture_run()
            {
                self.show_app_toast("Auto Clip failed: choose a clips storage folder", cx);
            }
            cx.notify();
            return;
        }
        self.clips.engine.in_flight += 1;
        let toast_msg = auto_clip_toast(trigger.kind);
        self.clips.engine.note(format!(
            "CLIPS_SAVE_CLIP_START clipMethod=auto signal={}",
            trigger.kind.as_str()
        ));
        let me = self
            .stores
            .current_user
            .as_ref()
            .map(|user| user.id.to_string())
            .into_iter()
            .collect::<Vec<_>>();
        let mut meta = ClipMetadata::new_manual(
            uuid::Uuid::new_v4().to_string(),
            epoch_ms(),
            String::new(),
            me,
        );
        meta.clip_method = "auto".to_owned();
        if let Some(call) = &self.call {
            meta.channel_id = Some(call.channel.to_string());
            meta.guild_id = (call.guild != 0).then(|| call.guild.to_string());
        }
        let id = meta.id.clone();
        let dir = PathBuf::from(location);
        cx.spawn(async move |this, cx| {
            let watched = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { run_save(dir, meta, Some(trigger)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.clips_save_finished(&watched, result, None, Some(toast_msg), cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Removes the oldest unstarred auto clips when the total auto-clip count exceeds `max_auto_clips`.
    fn clips_prune_auto_clips(&mut self, cx: &mut Context<Self>) {
        let limit = self.clips.store.settings.max_auto_clips as usize;
        if limit == 0 {
            return;
        }
        let mut auto_clips: Vec<(u64, String, PathBuf, bool)> = self
            .clips
            .engine
            .clips
            .values()
            .filter(|clip| clip.meta.clip_method == "auto")
            .map(|clip| {
                (
                    clip.meta.created_at,
                    clip.meta.id.clone(),
                    clip.filepath.clone(),
                    clip.meta.is_favorite.unwrap_or(false),
                )
            })
            .collect();
        if auto_clips.len() <= limit {
            return;
        }
        auto_clips.sort_by_key(|(created, _, _, _)| *created);
        let mut excess = auto_clips.len() - limit;
        for (_, id, path, fav) in auto_clips {
            if excess == 0 {
                break;
            }
            if fav {
                continue;
            }
            self.clips.engine.clips.remove(&id);
            self.clips.engine.new_clip_ids.retain(|new| *new != id);
            if let Some(Some(old)) = self.clips.engine.ui.pictures.borrow_mut().remove(&id) {
                cx.drop_image(old, None);
            }
            self.clips.engine.ui.thumb_fallback.borrow_mut().forget(&id);
            let _ = std::fs::remove_file(&path);
            excess -= 1;
        }
    }

    fn clips_save_finished(
        &mut self,
        id: &str,
        result: Result<Saved, SaveFailure>,
        sound: Option<dc_voice::sound::Handle>,
        auto_toast: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let is_auto = auto_toast.is_some();
        match result {
            Ok(Saved { clip }) => {
                self.clips.engine.note(format!(
                    "CLIPS_SAVE_CLIP id={id} file={} bytes={} lengthMs={}",
                    clip.filepath.display(),
                    clip.size_bytes,
                    clip.meta.length
                ));
                self.clips.engine.clip_saved(clip);
                if let Some(toast_msg) = auto_toast {
                    self.clips.engine.clear_auto_error();
                    self.clips.engine.last_error = None;
                    self.clips_prune_auto_clips(cx);
                    self.clips_after_save(cx);
                    if !crate::storage::is_capture_run() {
                        self.show_app_toast(toast_msg, cx);
                    }
                } else {
                    self.clips_after_save(cx);
                    if !crate::storage::is_capture_run() {
                        self.show_success_toast("Clip saved".to_owned(), cx);
                    }
                }
            }
            Err(SaveFailure::WarmingUp) => {
                // A no-op that gives the counter back: the sound stops, nothing is shown.
                if let Some(sound) = sound {
                    sound.stop();
                }
                self.clips.engine.in_flight = self.clips.engine.in_flight.saturating_sub(1);
                self.clips.engine.note(format!(
                    "CLIPS_SAVE_CLIP_NO_OP reason={}",
                    NoOp::BufferWarmingUp.code()
                ));
                if is_auto {
                    tracing::debug!("autoclip: save skipped (buffer warming up)");
                } else if !crate::storage::is_capture_run() {
                    self.clips_say(&Silence::JustStarted, cx);
                }
            }
            Err(SaveFailure::Error(message)) => {
                // `CLIPS_SAVE_CLIP_ERROR`: the sound stops, `clip_error` plays for manual clips.
                if let Some(sound) = sound {
                    sound.stop();
                }
                self.clips.engine.in_flight = self.clips.engine.in_flight.saturating_sub(1);
                self.clips
                    .engine
                    .note(format!("CLIPS_SAVE_CLIP_ERROR {message}"));
                if is_auto {
                    tracing::warn!("autoclip: failed to save clip: {message}");
                    if self.clips.engine.report_auto_error(message)
                        && !crate::storage::is_capture_run()
                    {
                        self.show_app_toast("Unable to save auto clip", cx);
                    }
                } else {
                    crate::sounds::play_with("clip_error", SAVE_SOUND_VOLUME, Output::Default);
                    self.clips.engine.note("sound clip_error volume=0.5");
                    self.clips
                        .engine
                        .note("notification \"Unable to save clip\" (not drawn: no capture of it)");
                    if !crate::storage::is_capture_run() {
                        self.show_app_toast("Unable to save clip", cx);
                        self.overlay_clip_notice("1ZbZuh", cx);
                    }
                    self.clips.engine.last_error = Some(message);
                }
            }
        }
        cx.notify();
    }

    /// The harness's `clips status`.
    #[cfg(feature = "capture")]
    pub(super) fn clips_status_line(&self) -> String {
        let engine = &self.clips.engine;
        let recorder = dc_clips::recorder();
        let (video, application, voice) = recorder.held();
        format!(
            "enabled {} source {} ready {} held video {} B, audio packets {}/{} in_flight {} clips {} new {:?} has_clips {} last_error {:?}\n{}",
            recorder.is_enabled(),
            recorder.has_source(),
            recorder.is_ready(),
            video,
            application,
            voice,
            engine.in_flight,
            engine.clips.len(),
            engine.new_clip_ids,
            engine.has_clips,
            engine.last_error,
            engine.trace.join("\n")
        )
    }

    /// The harness's `clips list`: what the store knows of each clip.
    #[cfg(feature = "capture")]
    pub(super) fn clips_list_line(&self) -> String {
        let mut lines = Vec::new();
        for clip in self.clips.engine.clips.values() {
            lines.push(format!(
                "{} {} {} bytes length {} ms app {:?} method {} new {}",
                clip.meta.id,
                clip.filepath.display(),
                clip.size_bytes,
                clip.meta.length,
                clip.meta.application_name,
                clip.meta.clip_method,
                self.clips.engine.new_clip_ids.contains(&clip.meta.id)
            ));
        }
        if lines.is_empty() {
            "no clips".to_owned()
        } else {
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn the_pending_capture_must_match_the_current_window_and_quality() {
        let request = CaptureRequest {
            game: crate::clips_capture::Game {
                pid: 1,
                window: 2,
                name: "Game".into(),
                application_id: None,
            },
            quality: (720, 30, 75),
        };
        assert!(request.still_wanted(true, Some(&request.game), request.quality));
        assert!(!request.still_wanted(false, Some(&request.game), request.quality));
        assert!(!request.still_wanted(true, Some(&request.game), (480, 30, 75)));
        let other = crate::clips_capture::Game {
            window: 3,
            ..request.game.clone()
        };
        assert!(!request.still_wanted(true, Some(&other), request.quality));
    }

    fn clip(id: &str, candidate: bool) -> Clip {
        let mut meta = ClipMetadata::new_manual(id.into(), 1, "G".into(), vec![]);
        meta.is_candidate = Some(candidate);
        Clip {
            meta,
            filepath: PathBuf::from(format!("{id}.mp4")),
            size_bytes: 10,
        }
    }

    #[test]
    fn a_save_key_press_that_saves_nothing_says_the_one_thing_that_helps() {
        let facts = || SilenceFacts {
            reason: NoOp::NoEligibleSource,
            location_set: true,
            streaming: false,
            decoupled: true,
            game: Some("Outlast"),
            picked_now: false,
            recording: false,
            sees_nothing: false,
            last_error: None,
        };
        let name = || "Outlast".to_owned();
        assert_eq!(silence(&facts()), Silence::NowRecording(name()));
        for (facts, expected) in [
            (SilenceFacts { picked_now: true, ..facts() }, Silence::NowRecordingUnknown(name())),
            (SilenceFacts { game: None, ..facts() }, Silence::NoGame),
            (SilenceFacts { decoupled: false, game: None, ..facts() }, Silence::OnlyStreams),
            (SilenceFacts { location_set: false, game: None, ..facts() }, Silence::NoFolder),
            // Neither the running capture nor the pause before the next one is "just started".
            (
                SilenceFacts { reason: NoOp::RecordingNotReady, recording: true, sees_nothing: true, ..facts() },
                Silence::NoPicture(name()),
            ),
            (SilenceFacts { sees_nothing: true, ..facts() }, Silence::NoPicture(name())),
            (SilenceFacts { last_error: Some("x"), ..facts() }, Silence::Failed("x".into())),
            (
                SilenceFacts { reason: NoOp::RecordingNotReady, recording: true, ..facts() },
                Silence::JustStarted,
            ),
            (
                SilenceFacts { reason: NoOp::RecordingNotReady, streaming: true, decoupled: false, ..facts() },
                Silence::JustStarted,
            ),
            (SilenceFacts { reason: NoOp::MaxConcurrentSaves, ..facts() }, Silence::TooManySaves),
        ] {
            assert_eq!(silence(&facts), expected);
        }
        let (title, body) = Silence::NowRecordingUnknown(name()).text("ALT+F10");
        assert_eq!(title, "Recording Outlast from now on");
        assert!(body.contains("ALT+F10"));
        let (_, body) = Silence::NoGame.text("ALT+F10");
        assert_eq!(body.contains("Registered Games"), cfg!(target_os = "macos"));
        assert_eq!(body.contains("ALT+F10"), !cfg!(target_os = "macos"));
    }

    #[test]
    fn the_save_counter_and_the_new_clip_mark_follow_the_store() {
        let mut engine = Engine {
            in_flight: 2,
            ..Engine::default()
        };
        engine.clip_saved(clip("a", false));
        assert_eq!(engine.in_flight, 1);
        assert_eq!(engine.new_clip_ids, ["a"]);
        assert!(engine.has_clips);
        // A candidate frees a slot but is neither stored nor marked.
        engine.clip_saved(clip("b", true));
        assert_eq!(engine.in_flight, 0);
        assert_eq!(engine.clips.len(), 1);
        // The counter never goes below zero.
        engine.clip_saved(clip("c", false));
        assert_eq!(engine.in_flight, 0);
    }

    #[test]
    fn a_loaded_directory_replaces_the_clips_but_keeps_the_new_marks() {
        let mut engine = Engine::default();
        engine.clip_saved(clip("old", false));
        engine.directory_loaded(vec![clip("x", false), clip("y", true)]);
        assert_eq!(engine.clips.keys().collect::<Vec<_>>(), ["x"]);
        assert!(engine.has_clips);
        assert_eq!(engine.new_clip_ids, ["old"]);
        engine.directory_loaded(Vec::new());
        assert!(!engine.has_clips);
    }

    #[test]
    fn the_limits_are_the_official_ones() {
        assert_eq!(MAX_SAVES_IN_FLIGHT, 15);
        assert_eq!(SAVE_TIMEOUT, Duration::from_secs(60));
        assert_eq!(NoOp::MaxConcurrentSaves.code(), "max_concurrent_saves");
        assert_eq!(NoOp::NoEligibleSource.code(), "no_eligible_source");
        assert_eq!(NoOp::BufferWarmingUp.code(), "buffer_warming_up");
        assert_eq!(NoOp::RecordingNotReady.code(), "recording_not_ready");
    }

    #[test]
    fn the_trace_keeps_the_newest_lines() {
        let mut engine = Engine::default();
        for index in 0..(TRACE_LINES + 5) {
            engine.note(format!("line {index}"));
        }
        assert_eq!(engine.trace.len(), TRACE_LINES);
        assert_eq!(
            engine.trace.last().unwrap(),
            &format!("line {}", TRACE_LINES + 4)
        );
    }

    #[test]
    fn thumbnail_decodes_profile_main_keyframe_to_jpeg_data_url() {
        use base64::Engine as _;

        let mut generator = dc_media::synthetic::Generator::new(160, 96, 30, 800_000).unwrap();
        let keyframe = generator.next(true).unwrap().expect("encoded keyframe");
        assert!(keyframe.keyframe);
        let sps = dc_media::h264::nals(&keyframe.data)
            .find(|nal| nal[0] & 31 == dc_media::h264::NAL_SPS)
            .expect("SPS present in keyframe");
        // `profile_idc = 77` is H.264 Main profile.
        assert_eq!(sps[1], 77);

        let url = thumbnail(&keyframe.data);
        let payload = url
            .strip_prefix("data:image/jpeg;base64,")
            .expect("non-empty JPEG data URL");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("valid base64");
        let decoded = image::load_from_memory(&bytes).expect("valid JPEG");
        assert_eq!((decoded.width(), decoded.height()), (160, 96));

        // Invalid or non-keyframe input returns empty string cleanly.
        assert!(thumbnail(&[]).is_empty());
        assert!(thumbnail(&[0, 0, 0, 1, 0x41, 0x9a]).is_empty());
    }

    #[test]
    fn save_gate_requires_stream_or_enabled_decoupled_game_capture() {
        // Clipping off: never eligible.
        assert!(!save_eligible(false, true, true, true));
        assert!(!save_eligible(false, false, true, true));

        // Streaming: eligible regardless of the no-stream option or game capture state.
        assert!(save_eligible(true, true, false, false));
        assert!(save_eligible(true, true, true, false));

        // No stream with option off: never eligible, even if a capture handle were still present.
        assert!(!save_eligible(true, false, false, false));
        assert!(!save_eligible(true, false, false, true));

        // No stream with option on: eligible only when a game capture is actually running.
        assert!(!save_eligible(true, false, true, false));
        assert!(save_eligible(true, false, true, true));
    }

    #[test]
    fn auto_clip_errors_report_once_until_cleared() {
        let mut engine = Engine::default();
        assert!(engine.report_auto_error("no folder".into()));
        assert_eq!(engine.last_error.as_deref(), Some("no folder"));
        assert!(!engine.report_auto_error("still no folder".into()));
        assert_eq!(engine.last_error.as_deref(), Some("still no folder"));

        // Clearing (after picking a location or a successful save) allows reporting again if a new error happens.
        engine.clear_auto_error();
        assert!(engine.report_auto_error("disk full".into()));
        assert_eq!(engine.last_error.as_deref(), Some("disk full"));

        assert_eq!(
            auto_clip_toast(dc_clips::SignalKind::Shouting),
            "Auto Clip saved (Shouting)"
        );
        assert_eq!(
            auto_clip_toast(dc_clips::SignalKind::Laughter),
            "Auto Clip saved (LOL)"
        );
    }

    #[test]
    fn the_voice_command_needs_every_condition() {
        let all = VoiceCommandSituation {
            wanted: true,
            clips_enabled: true,
            buffer_running: true,
            microphone_open: true,
            session_active: true,
        };
        assert!(should_listen(&all));
        for missing in [
            VoiceCommandSituation { wanted: false, ..all },
            VoiceCommandSituation { clips_enabled: false, ..all },
            VoiceCommandSituation { buffer_running: false, ..all },
            VoiceCommandSituation { microphone_open: false, ..all },
            VoiceCommandSituation { session_active: false, ..all },
        ] {
            assert!(!should_listen(&missing));
        }
    }

    #[test]
    fn clip_mic_decision_requires_all_conditions() {
        let active = ClipMicSituation {
            clips_enabled: true,
            decoupled_enabled: true,
            mic_enabled: true,
            game_capture_running: true,
            in_voice_call: false,
            session_active: true,
        };
        assert!(should_open_clip_mic(&active));

        // Each condition individually gates opening the microphone.
        assert!(!should_open_clip_mic(&ClipMicSituation {
            clips_enabled: false,
            ..active
        }));
        assert!(!should_open_clip_mic(&ClipMicSituation {
            decoupled_enabled: false,
            ..active
        }));
        assert!(!should_open_clip_mic(&ClipMicSituation {
            mic_enabled: false,
            ..active
        }));
        // Turning the switch on without a running standalone game capture must never open the mic.
        assert!(!should_open_clip_mic(&ClipMicSituation {
            game_capture_running: false,
            ..active
        }));
        // Any connecting or connected voice call keeps the standalone clip mic closed.
        assert!(!should_open_clip_mic(&ClipMicSituation {
            in_voice_call: true,
            ..active
        }));
        // Logout, account switch, or quit closes the mic and prevents reopening.
        assert!(!should_open_clip_mic(&ClipMicSituation {
            session_active: false,
            ..active
        }));
    }

    fn test_voice_frame(phase: &mut f32, level: f32) -> [f32; 960] {
        std::array::from_fn(|_| {
            *phase += std::f32::consts::TAU * 180.0 / 48_000.0;
            let harmonic: f32 = (1..8).map(|h| (*phase * h as f32).sin() / h as f32).sum();
            (harmonic * level).clamp(-0.95, 0.95)
        })
    }

    fn push_synthetic_video(tap: &dc_clips::Tap, start_ms: u64, end_ms: u64) {
        let mut generator = dc_media::synthetic::Generator::new(160, 96, 30, 800_000).unwrap();
        let mut first = generator.next(true).unwrap().expect("start keyframe");
        first.timestamp = 0;
        tap.push_video_at(&first, start_ms);
        let mut last = generator.next(true).unwrap().expect("end keyframe");
        last.timestamp = ((end_ms - start_ms) * 90) as u32;
        tap.push_video_at(&last, end_ms);
    }

    fn write_and_parse_clip(
        snap: &dc_clips::Snapshot,
        label: &str,
        initial_users: Vec<String>,
    ) -> (dc_clips::mp4::ClipFile, dc_clips::ClipMetadata) {
        let mut meta = dc_clips::ClipMetadata::new_manual(
            label.into(),
            snap.end_ms,
            snap.source.name.clone(),
            initial_users,
        );
        for uid in &snap.speaking_users {
            let id_str = uid.to_string();
            if !meta.users.contains(&id_str) {
                meta.users.push(id_str);
            }
        }
        meta.timeline = snap.speaking_timeline.clone();
        let dir = std::env::temp_dir().join(format!(
            "gravecord-clip-mic-app-{}-{label}",
            std::process::id()
        ));
        let path = dir.join(format!("{label}.mp4"));
        snap.write(&path, &mut meta).expect("write clip mp4");
        let bytes = std::fs::read(&path).expect("read clip mp4");
        let _ = std::fs::remove_dir_all(&dir);
        (
            dc_clips::mp4::read_clip(&mut std::io::Cursor::new(&bytes)).expect("parse clip mp4"),
            meta,
        )
    }

    #[test]
    fn synthetic_solo_clip_records_own_voice_track_supports_editor_mute_and_honors_gates() {
        let user_id = 123_456u64;
        let user_str = user_id.to_string();
        let expected_track = format!("{user_id}:voice");
        let game_stereo = [0.2f32; 1920];

        let base_situation = ClipMicSituation {
            clips_enabled: true,
            decoupled_enabled: true,
            mic_enabled: true,
            game_capture_running: true,
            in_voice_call: false,
            session_active: true,
        };

        let make_prefs = || {
            let prefs = dc_voice::ProcessingPrefs::new();
            prefs.set_suppression(dc_voice::Suppression::None);
            prefs.set_echo_cancellation(false);
            prefs.set_automatic_gain_control(false);
            prefs.set_auto_threshold(false);
            prefs.set_threshold_db(-50.0);
            prefs
        };

        // 1. Switch on, unmuted, voice activity: saved clip has `{userId}:voice`, participant,
        //    speaking timeline, and editor per-user mute silences only the voice track.
        {
            let recorder = dc_clips::standalone();
            recorder.configure(true, 30_000);
            recorder.announce_source(SourceInfo {
                name: "Solo Game".into(),
                application_id: None,
            });
            let tap = recorder.attach();
            push_synthetic_video(&tap, 10_000, 11_000);
            let prefs = make_prefs();
            let mut pipeline = dc_voice::ClipMicPipeline::new(user_id, recorder);
            let mut phase = 0.0f32;
            for step in 0..25u64 {
                let t = 10_020 + step * 20;
                tap.push_audio_at(dc_clips::Track::Application, &game_stereo, t);
                if should_open_clip_mic(&base_situation) {
                    pipeline.push_raw_frame_at(test_voice_frame(&mut phase, 0.4), 1.0, false, &prefs, t);
                }
            }
            pipeline.finish_at(10_600);
            let snap = recorder.snapshot_at(11_100).expect("snapshot");
            let (parsed, meta) = write_and_parse_clip(&snap, "solo-on", vec![]);
            let names: Vec<&str> = parsed.audio.iter().map(|t| t.name.as_str()).collect();
            assert!(names.contains(&"application"));
            assert!(names.contains(&expected_track.as_str()));
            assert!(meta.users.contains(&user_str));
            assert!(!meta.timeline.is_empty());

            // Editor lists the user from `{userId}:voice`, and muting them silences only voice.
            let listed: Vec<&str> = parsed
                .audio
                .iter()
                .filter_map(|t| crate::ui::clips::model::voice_track_user_id(&t.name))
                .collect();
            assert_eq!(listed, vec![user_str.as_str()]);
            let (mut edit, _) = crate::ui::clips::model::Edit::of(&meta, 1.0);
            assert!(edit.keeps_track("application"));
            assert!(edit.keeps_track(&expected_track));
            edit.muted_users.insert(user_str.clone());
            assert!(edit.keeps_track("application"));
            assert!(!edit.keeps_track(&expected_track));
        }

        // 2. Switch off: no `{userId}:voice` track and no speaking participant.
        {
            let recorder = dc_clips::standalone();
            recorder.configure(true, 30_000);
            let tap = recorder.attach();
            push_synthetic_video(&tap, 20_000, 21_000);
            let prefs = make_prefs();
            let mut pipeline = dc_voice::ClipMicPipeline::new(user_id, recorder);
            let off = ClipMicSituation {
                mic_enabled: false,
                ..base_situation
            };
            let mut phase = 0.0f32;
            for step in 0..20u64 {
                let t = 20_020 + step * 20;
                tap.push_audio_at(dc_clips::Track::Application, &game_stereo, t);
                if should_open_clip_mic(&off) {
                    pipeline.push_raw_frame_at(test_voice_frame(&mut phase, 0.4), 1.0, false, &prefs, t);
                }
            }
            let snap = recorder.snapshot_at(21_100).expect("snapshot");
            let (parsed, meta) = write_and_parse_clip(&snap, "solo-off", vec![]);
            assert!(parsed.audio.iter().all(|t| t.name == "application"));
            assert!(!meta.users.contains(&user_str));
        }

        // 3. Muted / deafened, or Push-to-Talk not held: no `{userId}:voice` track.
        for (case, muted, ptt_mode) in [("muted", true, false), ("ptt-up", false, true)] {
            let recorder = dc_clips::standalone();
            recorder.configure(true, 30_000);
            let tap = recorder.attach();
            push_synthetic_video(&tap, 30_000, 31_000);
            let prefs = make_prefs();
            if ptt_mode {
                prefs.set_push_to_talk(true);
                prefs.set_push_to_talk_held(false);
            }
            let mut pipeline = dc_voice::ClipMicPipeline::new(user_id, recorder);
            let mut phase = 0.0f32;
            for step in 0..20u64 {
                let t = 30_020 + step * 20;
                tap.push_audio_at(dc_clips::Track::Application, &game_stereo, t);
                pipeline.push_raw_frame_at(test_voice_frame(&mut phase, 0.5), 1.0, muted, &prefs, t);
            }
            let snap = recorder.snapshot_at(31_100).expect("snapshot");
            let (parsed, meta) = write_and_parse_clip(&snap, case, vec![]);
            assert!(
                parsed.audio.iter().all(|t| t.name == "application"),
                "{case}: unexpected voice track"
            );
            assert!(!meta.users.contains(&user_str), "{case}: unexpected user");
        }

        // 4. Call takeover does not record voice twice; leaving the call hands it back cleanly.
        {
            let recorder = dc_clips::standalone();
            recorder.configure(true, 30_000);
            let tap = recorder.attach();
            push_synthetic_video(&tap, 40_000, 41_000);
            let prefs = make_prefs();
            prefs.set_push_to_talk(true);
            prefs.set_push_to_talk_held(true);
            prefs.set_push_to_talk_delay_ms(0);
            let mut pipeline = dc_voice::ClipMicPipeline::new(user_id, recorder);
            let mut phase = 0.0f32;
            for step in 0..50u64 {
                let t = 40_020 + step * 20;
                let in_call = (15..35).contains(&step);
                let situation = ClipMicSituation {
                    in_voice_call: in_call,
                    ..base_situation
                };
                let frame = test_voice_frame(&mut phase, 0.35);
                if should_open_clip_mic(&situation) {
                    pipeline.push_raw_frame_at(frame, 1.0, false, &prefs, t);
                } else {
                    // Voice call takes over: standalone pipeline stops, call path pushes own voice once.
                    pipeline.finish_at(t);
                    recorder.push_user_voice_at(user_id, &frame, t);
                }
            }
            pipeline.finish_at(41_020);
            let snap = recorder.snapshot_at(41_100).expect("snapshot");
            let voice_tracks: Vec<_> = snap
                .audio
                .iter()
                .filter(|t| t.name == expected_track)
                .collect();
            assert_eq!(voice_tracks.len(), 1, "exactly one per-user voice track");
            // 50 continuous 20 ms frames = 1000 ms; duplicate recording during the 20-frame call
            // window would inflate packet count to ~70.
            assert_eq!(
                voice_tracks[0].packets.len(),
                50,
                "call takeover must not double-record frames"
            );
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_clip_mic_tests {
    use super::*;
    use crate::net::request_channel;
    use gpui::AppContext;
    use serde_json::json;

    #[gpui::test]
    fn root_setting_toggles_preserve_mic_choice_and_never_open_without_game_capture(
        cx: &mut gpui::TestAppContext,
    ) {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update_in(cx, |root, _, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "42", "username": "solo", "premium_type": 2},
                }),
            );
            assert!(!root.clips_decoupled_mic_enabled());
            assert!(!root.clips_mic_active());

            // Enable Clips, parent, and child mic switch without any running game capture.
            root.clips.store.set_enabled(true);
            root.set_clips_decoupled_enabled(true, cx);
            root.set_clips_decoupled_mic_enabled(true, cx);
            assert!(root.clips_decoupled_mic_enabled());
            assert!(
                !root.clips_mic_active(),
                "turning the setting on without a running game capture must not open the mic"
            );

            // Toggling the parent off and on preserves the child choice.
            root.set_clips_decoupled_enabled(false, cx);
            assert!(root.clips_decoupled_mic_enabled());
            root.set_clips_decoupled_enabled(true, cx);
            assert!(root.clips_decoupled_mic_enabled());

            // Ending the account session marks the view ended so clip mic stays closed.
            root.end_account_session(cx);
            assert!(!root.clips_mic_active());
            assert!(!root.clips_mic_situation().session_active);
            assert!(!should_open_clip_mic(&root.clips_mic_situation()));
        });
    }

    #[gpui::test]
    fn the_voice_command_exists_only_while_it_listens_and_saves_like_the_keybind(
        cx: &mut gpui::TestAppContext,
    ) {
        let (requests, _queue) = request_channel();
        let (updates, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update_in(cx, |root, _, cx| {
            root.stores.dispatch(
                "READY",
                &json!({"user": {"id": "42", "username": "solo", "premium_type": 2}}),
            );
            root.clips.store.set_enabled(true);
            assert!(!root.clips_voice_command_situation().wanted);
            root.setting_choices
                .insert(VOICE_COMMAND, Choice::On(true));
            assert!(root.clips_setting_changed(VOICE_COMMAND));
            assert!(root.clips_voice_command_situation().wanted);
            // No microphone is open, so none is listened to.
            assert!(!root.clips_voice_command_situation().microphone_open);
            assert!(root.clips.engine.voice_command.is_none() && !root.clips_mic_active());

            for _ in 0..2 {
                root.clips_listen(true);
                assert!(root.clips.engine.voice_command.is_some());
                root.setting_choices
                    .insert(VOICE_COMMAND, Choice::On(false));
                assert!(root.clips_setting_changed(VOICE_COMMAND));
                assert!(root.clips.engine.voice_command.is_none());
            }
            root.clips_listen(true);
            root.end_account_session(cx);
            assert!(root.clips.engine.voice_command.is_none());

            while sent.try_recv().is_ok() {}
            save_signal(root.updates.clone())();
            assert!(matches!(sent.try_recv(), Ok(Update::ClipSaveKey)));
        });
    }
}
