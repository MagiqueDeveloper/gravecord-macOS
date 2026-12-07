//! The System page's keybinds: the custom list (module 158935 `l$` and its row `lH`, `Add a Keybind` from
//! `useHeaderDecoration` of `SYSTEM_CUSTOM_KEYBINDS_CATEGORY`) and the default list (`l4`, `l6`, with the groups
//! of `l5`), stored as `KeybindsStore` (module 532624, `persistKey` `keybinds`: a map of id to
//! `{id, enabled, action, shortcut, managed, params}`, a shortcut being `[type, code, platform]` parts).
//!
//! A keybind is acted on from two places: the system-wide hook (`dc_hotkey`, never started in a harness run) and
//! the keys of the window itself, so the same decision runs in both and a script can prove it.

use super::client_theme::solid;
use super::model::Choice;
use super::render::{plain_switch, select_field_open};
use super::voice::{
    KEYBOARD_KEY, MOUSE_BUTTON, RawModifierTrack, WINDOWS, push_recorded_part,
    release_recorded_part, resolved_modifier_codes, shortcut_down, shortcut_text, windows_code,
};
use super::{Page, Root, color, mask_icon};
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
use crate::net::Update;
use crate::storage;
use crate::ui::keyboard::help::{Section, combo, sections};
use crate::ui::plugin_hooks::instant_screenshare_keybind_on;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, SharedString, div, prelude::*, px,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub(in crate::ui) const CUSTOM: &str = "custom_keybinds_setting";
pub(in crate::ui) const DEFAULT: &str = "default_keybinds_setting";
pub(in crate::ui) const CATEGORY: &str = "system_custom_keybinds_category";
/// The open flag every settings select keeps (`is_select_key`): the layer closes it on an outside press or Escape.
const SELECT_OPEN: &str = "keybind_action/open";
const STORE: &str = "keybinds";

const OVERLAY_CHAT: &str = "OVERLAY_ACTIVATE_REGION_TEXT_WIDGET";
pub(in crate::ui) const OVERLAY_LOCK: &str = "TOGGLE_OVERLAY_INPUT_LOCK";
/// `O()` (module 532624): `shift+` and the layout's Backquote key, as Windows codes (shift 160, backquote 192).
pub(in crate::ui) const OVERLAY_LOCK_DEFAULT: [[u32; 3]; 2] =
    [[KEYBOARD_KEY, 160, WINDOWS], [KEYBOARD_KEY, 192, WINDOWS]];
/// Open Soundboard (Hold), the managed keybind of module 532624 (`z(SOUNDBOARD_HOLD, "ctrl+`", !1)`).
pub(in crate::ui) const SOUNDBOARD_HOLD: &str = "SOUNDBOARD_HOLD";
/// `ctrl+` and Backquote as Windows codes (ctrl 162, backquote 192).
pub(in crate::ui) const SOUNDBOARD_HOLD_DEFAULT: [[u32; 3]; 2] =
    [[KEYBOARD_KEY, 162, WINDOWS], [KEYBOARD_KEY, 192, WINDOWS]];
/// The toggle form (`SOUNDBOARD`).
const SOUNDBOARD_TOGGLE: &str = "SOUNDBOARD";
/// `q(SOUNDBOARD_HOLD)` then `z(...)` run once as the store starts (`J`): a managed one is made again at Ctrl+`.
static SOUNDBOARD_RESET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Module 158935 `l$` `keybindActionTypes` as the captured Windows build lists them (`system.json`), each with its
/// label (module 994778) and the line under the row (`keybindDescriptions`).
const ACTIONS: &[(&str, &str, &str)] = &[
    (
        "UNASSIGNED",
        "Unassigned",
        "This action doesn't do anything! Please choose one from the drop down.",
    ),
    (
        "PUSH_TO_TALK",
        "Push to Talk (Normal)",
        "Hold to temporarily enable your microphone while in Push to Talk mode.",
    ),
    (
        "PUSH_TO_TALK_PRIORITY",
        "Push to Talk (Priority)",
        "Hold to temporarily enable your microphone while in Push to Talk mode. Other speakers\nwho are not also transmitting with priority will temporarily have their volume lowered\nwhile you are speaking.",
    ),
    (
        "PUSH_TO_MUTE",
        "Push to Mute",
        "Hold to temporarily disable your microphone while in Voice Activity mode.",
    ),
    (
        "VAD_PRIORITY",
        "Voice Activity Priority",
        "Hold to transmit your voice with priority in Voice Activity mode.\nOther speakers who are not also transmitting with priority will temporarily have their volume lowered\nwhile you are speaking.",
    ),
    (
        "TOGGLE_MUTE",
        "Toggle Mute",
        "Toggle your microphone's transmission on and off.",
    ),
    (
        "TOGGLE_DEAFEN",
        "Toggle Deafen",
        "Toggle your speaker's playback on and off. Also disables your microphone while deafened.",
    ),
    (
        "TOGGLE_VOICE_MODE",
        "Toggle VAD",
        "Toggle to switch between Push To Talk and Voice Activity mode.",
    ),
    (
        "TOGGLE_STREAMER_MODE",
        "Toggle Streamer Mode",
        "Toggle to enable/disable Streamer Mode.",
    ),
    (
        "TOGGLE_VOICE_CHANNEL_CHAT",
        "Toggle Voice Channel Chat",
        "Toggle the text chat panel for the voice channel you are connected to.",
    ),
    (
        "TOGGLE_CAMERA",
        "Toggle Camera",
        "Toggle your camera's on while in a voice channel.",
    ),
    (
        "TOGGLE_OVERLAY_INPUT_LOCK",
        "Toggle Overlay Lock",
        "Toggle overlay interactivity lock.",
    ),
    (OVERLAY_CHAT, "Activate Overlay Chat", ""),
];

const INSTANT_SCREEN_SHARE: &str = "INSTANT_SCREEN_SHARE";

/// The label an action's row shows, `Keybind` for one this build does not list.
fn action_label(action: &str) -> &'static str {
    match action {
        SOUNDBOARD_HOLD => return dc_intl::tr("Open Soundboard (Hold)"),
        SOUNDBOARD_TOGGLE => return dc_intl::tr("Open Soundboard"),
        _ => {}
    }
    ACTIONS
        .iter()
        .copied()
        .chain(plugin_action())
        .find(|(id, ..)| *id == action)
        .map_or(dc_intl::tr("Keybind"), |(_, label, _)| dc_intl::tr(label))
}

/// Whether a keybind is bound system-wide here. Linux has no overlay, so its keybinds would only take keys from other
/// apps (the desktop's portal grabs what it binds).
fn bound_system_wide(keybind: &Keybind) -> bool {
    !(cfg!(target_os = "linux")
        && (keybind.action == OVERLAY_LOCK || keybind.action == OVERLAY_CHAT))
}

fn plugin_action() -> Option<(&'static str, &'static str, &'static str)> {
    instant_screenshare_keybind_on().then_some((
        INSTANT_SCREEN_SHARE,
        "Instant Screenshare",
        "Toggle Instant Screenshare stream in your voice channel.",
    ))
}

#[derive(Clone, PartialEq, Debug)]
pub(in crate::ui) struct Keybind {
    pub id: String,
    pub action: String,
    pub shortcut: Vec<[u32; 3]>,
    pub enabled: bool,
    pub managed: bool,
}

pub(in crate::ui) fn parse(value: &Value) -> Vec<Keybind> {
    let Some(map) = value.as_object() else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(id, entry)| {
            let shortcut = entry["shortcut"]
                .as_array()?
                .iter()
                .filter_map(|part| {
                    let part = part.as_array()?;
                    Some([
                        part.first()?.as_u64()? as u32,
                        part.get(1)?.as_u64()? as u32,
                        part.get(2).and_then(Value::as_u64).unwrap_or(1) as u32,
                    ])
                })
                .collect();
            Some(Keybind {
                id: id.clone(),
                action: entry["action"].as_str()?.to_owned(),
                shortcut,
                // The store's last migration: a missing flag means enabled.
                enabled: entry["enabled"].as_bool().unwrap_or(true),
                managed: entry["managed"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

pub(in crate::ui) fn to_json(list: &[Keybind]) -> Value {
    let mut map = serde_json::Map::new();
    for keybind in list {
        map.insert(
            keybind.id.clone(),
            json!({
                "id": keybind.id,
                "enabled": keybind.enabled,
                "action": keybind.action,
                "shortcut": keybind.shortcut,
                "managed": keybind.managed,
                "params": {},
            }),
        );
    }
    Value::Object(map)
}

/// `K` (module 532624): the counter after the highest id.
pub(in crate::ui) fn next_id(list: &[Keybind]) -> String {
    list.iter()
        .filter_map(|keybind| keybind.id.parse::<u64>().ok())
        .max()
        .map_or(0, |highest| highest + 1)
        .to_string()
}

/// The stored list; the managed overlay chat keybind (`z(OVERLAY_ACTIVATE_REGION_TEXT_WIDGET)`) is always part of it.
pub(in crate::ui) fn load() -> Vec<Keybind> {
    let mut list = storage::get(STORE)
        .map(|value| parse(&value))
        .unwrap_or_default();
    if !list
        .iter()
        .any(|keybind| keybind.managed && keybind.action == OVERLAY_CHAT)
    {
        let id = next_id(&list);
        list.push(Keybind {
            id,
            action: OVERLAY_CHAT.to_owned(),
            shortcut: Vec::new(),
            enabled: true,
            managed: true,
        });
    }
    // `z(TOGGLE_OVERLAY_INPUT_LOCK, O())`: the managed overlay lock keybind, Shift+` until the user changes it.
    if !list
        .iter()
        .any(|keybind| keybind.managed && keybind.action == OVERLAY_LOCK)
    {
        let id = next_id(&list);
        list.push(Keybind {
            id,
            action: OVERLAY_LOCK.to_owned(),
            shortcut: OVERLAY_LOCK_DEFAULT.to_vec(),
            enabled: true,
            managed: true,
        });
    }
    // `q(SOUNDBOARD_HOLD)`: the managed one goes once per start; `z(SOUNDBOARD_HOLD, "ctrl+`", !1)`: one is made,
    // managed, unless a keybind of that action (managed or not) is left.
    if !SOUNDBOARD_RESET.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let before = list.len();
        list.retain(|keybind| !(keybind.managed && keybind.action == SOUNDBOARD_HOLD));
        if before != list.len() && !cfg!(test) {
            save(&list);
        }
    }
    if !list.iter().any(|keybind| keybind.action == SOUNDBOARD_HOLD) {
        let id = next_id(&list);
        list.push(Keybind {
            id,
            action: SOUNDBOARD_HOLD.to_owned(),
            shortcut: SOUNDBOARD_HOLD_DEFAULT.to_vec(),
            enabled: true,
            managed: true,
        });
    }
    list
}

/// The Open Soundboard (Hold) keybind (managed, Ctrl+` unless edited in the Soundboard Keybind modal).
pub(in crate::ui) fn soundboard_hold() -> Option<Keybind> {
    load()
        .into_iter()
        .find(|keybind| keybind.action == SOUNDBOARD_HOLD)
}

/// The modal's Save (module 29681 `f`): an empty shortcut deletes the keybind, else it is set (or added).
pub(in crate::ui) fn save_soundboard_hold(shortcut: &[[u32; 3]]) -> Vec<Keybind> {
    let mut list = load();
    match list
        .iter()
        .position(|keybind| keybind.action == SOUNDBOARD_HOLD)
    {
        Some(at) if shortcut.is_empty() => {
            list.remove(at);
        }
        Some(at) => list[at].shortcut = shortcut.to_vec(),
        None if shortcut.is_empty() => {}
        None => {
            let id = next_id(&list);
            list.push(Keybind {
                id,
                action: SOUNDBOARD_HOLD.to_owned(),
                shortcut: shortcut.to_vec(),
                enabled: true,
                managed: false,
            });
        }
    }
    list
}

/// The managed overlay lock keybind.
pub(in crate::ui) fn overlay_lock() -> Option<Keybind> {
    load()
        .into_iter()
        .find(|keybind| keybind.managed && keybind.action == OVERLAY_LOCK)
}

/// `L` (module 532624): a keybind of only shift is refused (the page then says so and the keybind does nothing).
pub(in crate::ui) fn overlay_lock_valid(shortcut: &[[u32; 3]]) -> bool {
    !(shortcut.len() == 1 && shortcut[0][1] == 160)
}

fn save(list: &[Keybind]) {
    storage::set(STORE, to_json(list));
}

/// `customizableKeybinds` (`l$`): the managed ones other than the overlay chat are left out; managed first, the
/// rest by id (a string sort, as lodash's `sortBy` on the id).
pub(in crate::ui) fn visible(list: &[Keybind]) -> Vec<Keybind> {
    let mut shown: Vec<Keybind> = list
        .iter()
        .filter(|keybind| !keybind.managed || keybind.action == OVERLAY_CHAT)
        .cloned()
        .collect();
    shown.sort_by(|a, b| a.id.cmp(&b.id));
    shown.sort_by_key(|keybind| !keybind.managed);
    shown
}

fn label_of(action: &str) -> &'static str {
    ACTIONS
        .iter()
        .copied()
        .chain(plugin_action())
        .find(|(value, ..)| *value == action)
        .map_or("", |(_, label, _)| label)
}

/// What a keybind does in this client when it goes down or up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum Effect {
    ToggleMute,
    ToggleDeafen,
    ToggleVoiceMode,
    ToggleStreamerMode,
    ToggleVoiceChat,
    ToggleCamera,
    /// `PUSH_TO_TALK` and its priority form: the microphone is open while held.
    Talk(bool),
    /// `PUSH_TO_MUTE`: the microphone is closed while held.
    PushToMute(bool),
    /// `TOGGLE_OVERLAY_INPUT_LOCK`: on the key going up (`keyup` of module 596339).
    ToggleOverlayLock,
    /// `SOUNDBOARD_HOLD`: the soundboard wheel while held (both edges).
    SoundboardHold(bool),
    /// `SOUNDBOARD`: the wheel opens to stay or closes (on the key going up).
    SoundboardToggle,
    /// Not in the pinned client: InstantScreenshare (`INSTANT_SCREEN_SHARE`).
    InstantScreenshare,
}

/// The decision of `ACTIONS`' callbacks (`U[action]`, module 532624): toggles act on the key going down, holds on
/// both edges, and a hold only counts in the voice mode it is for. None: the keybind is stored and does nothing
/// here (the overlay and camera actions, which this client has no engine for).
pub(in crate::ui) fn effect(action: &str, down: bool, push_to_talk: bool) -> Option<Effect> {
    match action {
        "TOGGLE_MUTE" => down.then_some(Effect::ToggleMute),
        "TOGGLE_DEAFEN" => down.then_some(Effect::ToggleDeafen),
        "TOGGLE_VOICE_MODE" => down.then_some(Effect::ToggleVoiceMode),
        "TOGGLE_STREAMER_MODE" => down.then_some(Effect::ToggleStreamerMode),
        "TOGGLE_VOICE_CHANNEL_CHAT" => down.then_some(Effect::ToggleVoiceChat),
        "TOGGLE_CAMERA" => down.then_some(Effect::ToggleCamera),
        "PUSH_TO_TALK" | "PUSH_TO_TALK_PRIORITY" => push_to_talk.then_some(Effect::Talk(down)),
        "PUSH_TO_MUTE" => (!push_to_talk).then_some(Effect::PushToMute(down)),
        OVERLAY_LOCK => (!down).then_some(Effect::ToggleOverlayLock),
        SOUNDBOARD_HOLD => Some(Effect::SoundboardHold(down)),
        SOUNDBOARD_TOGGLE => (!down).then_some(Effect::SoundboardToggle),
        INSTANT_SCREEN_SHARE => {
            (down && instant_screenshare_keybind_on()).then_some(Effect::InstantScreenshare)
        }
        _ => None,
    }
}

/// `W` (module 532624): only a bound, enabled keybind with an action is registered; the overlay lock only with a
/// valid shortcut (`L`).
fn registered(keybind: &Keybind) -> bool {
    keybind.enabled
        && !keybind.shortcut.is_empty()
        && (keybind.action != OVERLAY_LOCK || overlay_lock_valid(&keybind.shortcut))
        && keybind.action != "UNASSIGNED"
        && effect_possible(&keybind.action)
}

/// Where a keybind's down or up was seen: the system-wide hook, or the keys of the focused window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum Source {
    Hook,
    Window,
}

/// How long after one source ended a press a down from the other source is taken for the same press. The hook's
/// reports reach the view through the update queue, the window's through its key messages; a busy frame can hand
/// over the hook's down and up before the window's down of the same press.
const HANDOFF: Duration = Duration::from_millis(250);

/// Who owns the keybind's press now, and which source ended the last one and when.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Press {
    owner: Option<Source>,
    released: Option<(Source, Instant)>,
}

/// One press of a keybind can be reported by both the hook and, while the window is focused, the window's own keys.
/// Whichever reports the down first owns the press: only its down and its up act, so the press acts once even when
/// one of the two never reports it. A down from one source shortly after the other ended a press ([`HANDOFF`]) is that
/// same press arriving late, and does nothing. Returns whether the event acts and the keybind's state afterwards.
fn claim(press: Press, source: Source, down: bool, now: Instant) -> (bool, Press) {
    if down {
        let late = press
            .released
            .is_some_and(|(by, at)| by != source && now.saturating_duration_since(at) < HANDOFF);
        if press.owner.is_some() || late {
            return (false, press);
        }
        return (
            true,
            Press {
                owner: Some(source),
                ..press
            },
        );
    }
    if press.owner == Some(source) {
        return (
            true,
            Press {
                owner: None,
                released: Some((source, now)),
            },
        );
    }
    (false, press)
}

/// The shortcut has Alt in it (either side, or the generic code).
fn has_alt(shortcut: &[[u32; 3]]) -> bool {
    shortcut
        .iter()
        .any(|&[_, part, _]| matches!(part, 18 | 164 | 165))
}

/// Whether the focused window keeps a key down from the rest of the window and from Windows. A bound combo with Alt
/// would otherwise go on as `WM_SYSCHAR`, which `DefWindowProc` turns into a menu mnemonic search (`SC_KEYMENU`) that
/// beeps when the window has no menu. Only keystrokes that complete a registered keybind with Alt in it are kept;
/// characters typed with AltGr (which Windows reports as Ctrl+Alt) are text and pass, as do Alt+F4 and Alt+Space,
/// which stay the system's.
fn window_keeps_key(
    key: &str,
    alt: bool,
    altgr_text: bool,
    held: &[u32],
    shortcuts: &[Vec<[u32; 3]>],
) -> bool {
    if !alt || altgr_text || matches!(key, "f4" | "space") {
        return false;
    }
    let Some(code) = windows_code(key) else {
        return false;
    };
    shortcuts.iter().any(|shortcut| {
        shortcut
            .iter()
            .any(|&[kind, part, _]| kind == KEYBOARD_KEY && part == code)
            && has_alt(shortcut)
            && shortcut_down(shortcut, held)
    })
}

fn effect_possible(action: &str) -> bool {
    [true, false]
        .into_iter()
        .any(|mode| effect(action, true, mode).is_some() || effect(action, false, mode).is_some())
}

#[derive(Default)]
pub(in crate::ui) struct State {
    /// The keybind whose shortcut is being recorded.
    recording: Option<String>,
    /// `[type, code]` of what is down while recording.
    held: Vec<[u32; 2]>,
    /// The row whose action list is open.
    select_for: String,
    select_scroll: gpui::ScrollHandle,
    /// The keybinds whose keys are down in the window right now.
    active: HashSet<String>,
    hooks: Vec<(String, dc_hotkey::Hook)>,
    /// Who reported the press of each keybind, and who ended the last one ([`claim`]).
    presses: HashMap<String, Press>,
    /// `PUSH_TO_MUTE` is held.
    pub temp_mute: bool,
}

impl State {
    fn record_part(&mut self, kind: u32, code: u32) -> Option<(String, Vec<[u32; 3]>)> {
        let id = self.recording.clone()?;
        let combo = push_recorded_part(&mut self.held, kind, code)?;
        Some((id, combo))
    }

    fn release_part(&mut self, kind: u32, code: u32) -> bool {
        release_recorded_part(&mut self.held, kind, code) && self.recording.is_some()
    }
}

// ----- the actions -----

impl Root {
    /// The System page is on screen: every keybind is off then (`enableAll(false)` in `initialize`).
    fn keybinds_page_visible(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|open| open.page == Page::System)
    }

    fn kb_change(&mut self, list: &[Keybind]) {
        save(list);
        self.kb_sync_hooks();
    }

    fn kb_add(&mut self, cx: &mut Context<Self>) {
        let mut list = load();
        let id = next_id(&list);
        list.push(Keybind {
            id,
            action: "UNASSIGNED".to_owned(),
            shortcut: Vec::new(),
            enabled: true,
            managed: false,
        });
        self.kb_change(&list);
        cx.notify();
    }

    fn kb_update(&mut self, id: &str, change: impl FnOnce(&mut Keybind), cx: &mut Context<Self>) {
        let mut list = load();
        if let Some(keybind) = list.iter_mut().find(|keybind| keybind.id == id) {
            change(keybind);
            self.kb_change(&list);
        }
        cx.notify();
    }

    fn kb_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut list = load();
        list.retain(|keybind| keybind.id != id || keybind.managed);
        if self.settings_extra.kb.recording.as_deref() == Some(id) {
            self.settings_extra.kb.recording = None;
        }
        self.kb_change(&list);
        cx.notify();
    }

    /// The hooks follow the list: one per registered keybind, none in a harness run (nothing there may read the
    /// real keyboard) and none while a shortcut is being recorded.
    pub(in crate::ui) fn kb_sync_hooks(&mut self) {
        let wanted: Vec<(String, String, Vec<[u32; 3]>)> = if storage::is_capture_run()
            || self.settings_extra.kb.recording.is_some()
            || self.voice_is_recording()
        {
            Vec::new()
        } else {
            load()
                .into_iter()
                .filter(|keybind| registered(keybind) && bound_system_wide(keybind))
                .map(|keybind| (keybind.id, keybind.action, keybind.shortcut))
                .collect()
        };
        #[cfg(target_os = "macos")]
        let wanted: Vec<_> = wanted
            .into_iter()
            .filter(|(_, _, shortcut)| dc_hotkey::supports_global_shortcut(shortcut))
            .collect();
        let old = std::mem::take(&mut self.settings_extra.kb.hooks);
        let mut kept: Vec<(String, dc_hotkey::Hook)> = Vec::new();
        for (id, hook) in old {
            match wanted.iter().find(|(wanted_id, ..)| *wanted_id == id) {
                Some((_, _, shortcut)) => {
                    hook.set_shortcut(shortcut.clone());
                    kept.push((id, hook));
                }
                // Stopping lets go of a held keybind (`on_change(false)`).
                None => hook.stop(),
            }
        }
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        for (id, action, shortcut) in &wanted {
            if kept.iter().any(|(kept_id, _)| kept_id == id) {
                continue;
            }
            let updates = self.updates.clone();
            let keybind = id.clone();
            // The Linux portal lists the keybind under its action's label and remembers its trigger by name.
            let label = action_label(action);
            match dc_hotkey::start_named(
                &format!("keybind-{id}"),
                label,
                shortcut.clone(),
                move |down| {
                    let _ = updates.send(Update::Keybind {
                        id: keybind.clone(),
                        down,
                    });
                },
            ) {
                Ok(hook) => kept.push((id.clone(), hook)),
                Err(error) => tracing::warn!("keybind hook not started: {error}"),
            }
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let _ = &wanted;
        self.settings_extra.kb.hooks = kept;
    }

    /// The Soundboard Keybind modal (module 29681), from the soundboard's TIP line: the keybinds are off while it is
    /// open (`m.A.disable()`).
    pub(in crate::ui) fn open_soundboard_keybind(&mut self) {
        let original = soundboard_hold().map(|keybind| keybind.shortcut);
        self.chat_extra.alert = Some(crate::ui::chat_notices::soundboard_keybind_alert(original));
        self.kb_sync_hooks();
    }

    /// The Open Soundboard (Hold) keybind as the TIP line writes it (`dI(shortcut, true)`), none without one.
    pub(in crate::ui) fn soundboard_hold_text(&self) -> Option<String> {
        soundboard_hold()
            .filter(|keybind| !keybind.shortcut.is_empty())
            .map(|keybind| shortcut_text(&keybind.shortcut))
    }

    fn soundboard_keybind_open(&self) -> bool {
        self.chat_extra
            .alert
            .as_ref()
            .is_some_and(|alert| alert.id == "soundboard-keybind")
    }

    /// Save (`f`): an empty shortcut deletes the keybind; otherwise it stays as recorded.
    pub(in crate::ui) fn soundboard_keybind_save(&mut self) {
        self.kb_stop_recording();
        let shortcut = soundboard_hold()
            .map(|keybind| keybind.shortcut)
            .unwrap_or_default();
        let list = save_soundboard_hold(&shortcut);
        self.kb_change(&list);
    }

    /// Cancel, Escape or the close button: the shortcut the modal opened with comes back.
    pub(in crate::ui) fn soundboard_keybind_revert(&mut self, original: Option<Vec<[u32; 3]>>) {
        self.kb_stop_recording();
        let mut list = load();
        match original {
            Some(shortcut) => {
                if let Some(keybind) = list
                    .iter_mut()
                    .find(|keybind| keybind.action == SOUNDBOARD_HOLD)
                {
                    keybind.shortcut = shortcut;
                }
            }
            None => list.retain(|keybind| keybind.action != SOUNDBOARD_HOLD),
        }
        self.kb_change(&list);
    }

    /// The modal's body: the warning, Action with "Open Soundboard (Hold)" and its line, Keybind with the recorder,
    /// and Reset Keybind (stylesheet 767251).
    pub(in crate::ui) fn soundboard_keybind_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = |key: &'static str| {
            div()
                .mb(px(8.))
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-default"))
                .child(dc_intl::t(key))
        };
        let keybind = soundboard_hold().unwrap_or(Keybind {
            id: String::new(),
            action: SOUNDBOARD_HOLD.to_owned(),
            shortcut: Vec::new(),
            enabled: true,
            managed: true,
        });
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(16.))
                    .child(self.warning_notice(dc_intl::t("O2v/eP"))),
            )
            .child(header("UUpAD6"))
            .child(
                div()
                    .mb(px(8.))
                    .p(px(8.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(solid("--background-base-lowest"))
                    .bg(solid("--background-base-lower"))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(dc_intl::t("1xFbP/")),
            )
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-default"))
                    .child(dc_intl::t("laNlTl")),
            )
            .child(header("1La4tC"))
            .child(self.kb_recorder(&keybind, cx))
            .child(
                div()
                    .id("soundboard-keybind-reset")
                    .mt(px(8.))
                    .cursor_pointer()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-link"))
                    .hover(|style| style.underline())
                    .on_click(cx.listener(|_, _, _, cx| {
                        // `v(OH("ctrl+`"))`.
                        let mut list = load();
                        if let Some(keybind) = list
                            .iter_mut()
                            .find(|keybind| keybind.action == SOUNDBOARD_HOLD)
                        {
                            keybind.shortcut = SOUNDBOARD_HOLD_DEFAULT.to_vec();
                        }
                        save(&list);
                        cx.notify();
                    }))
                    .child(dc_intl::t("s7+2rQ")),
            )
            .into_any_element()
    }

    /// A keybind went down or up, from its hook or from the window's keys.
    pub(in crate::ui) fn kb_fire(
        &mut self,
        id: &str,
        down: bool,
        source: Source,
        cx: &mut Context<Self>,
    ) {
        let presses = &mut self.settings_extra.kb.presses;
        let press = presses.get(id).copied().unwrap_or_default();
        let (acts, press) = claim(press, source, down, Instant::now());
        presses.insert(id.to_owned(), press);
        if !acts {
            return;
        }
        let Some(keybind) = load().into_iter().find(|keybind| keybind.id == id) else {
            return;
        };
        if !keybind.enabled
            || self.keybinds_page_visible()
            || self.voice_is_recording()
            || self.soundboard_keybind_open()
        {
            return;
        }
        let push_to_talk = self.kb_push_to_talk();
        let Some(effect) = effect(&keybind.action, down, push_to_talk) else {
            return;
        };
        tracing::info!("keybind {} down={down} -> {effect:?}", keybind.action);
        match effect {
            Effect::ToggleMute => self.toggle_self_mute(cx),
            Effect::ToggleDeafen => self.toggle_self_deaf(cx),
            Effect::ToggleVoiceMode => self.kb_toggle_voice_mode(),
            Effect::ToggleStreamerMode => {
                let user = self.stores.current_user.as_ref().map(|user| user.id);
                let key = "streaming_enable_streamer_mode";
                let on = crate::notifications::switch_value(key, user).unwrap_or(false);
                crate::notifications::set_switch(key, !on, user);
                self.vv.notices.streamer_dismissed = false;
            }
            Effect::ToggleVoiceChat => {
                if let Some(channel) = self.call.as_ref().map(|call| call.channel)
                    && !self.vv.chat_open.remove(&channel)
                {
                    self.vv.chat_open.insert(channel);
                }
            }
            Effect::ToggleCamera => {
                if self.call.is_some() {
                    self.voice_camera_clicked(cx);
                }
            }
            Effect::Talk(held) => {
                super::voice::set_push_to_talk_held(held);
                self.ptt_held_changed(held);
            }
            Effect::PushToMute(held) => {
                self.settings_extra.kb.temp_mute = held;
                if let Some(call) = &self.call {
                    call.controls
                        .set_self_mute(held || self.self_mute || self.self_deaf);
                }
            }
            Effect::ToggleOverlayLock => self.overlay_toggle_lock(cx),
            Effect::SoundboardHold(down) => self.soundboard_hold_keybind(down, cx),
            Effect::SoundboardToggle => self.soundboard_toggle_keybind(cx),
            Effect::InstantScreenshare => self.instant_screenshare_keybind_trigger(cx),
        }
        cx.notify();
    }

    /// The window's own keys against the registered keybinds, after `voice.held` changed.
    pub(in crate::ui) fn kb_window_keys(&mut self, cx: &mut Context<Self>) {
        let held = self.kb_held();
        let page = self.keybinds_page_visible();
        let mut edges: Vec<(String, bool)> = Vec::new();
        for keybind in load().iter().filter(|keybind| registered(keybind)) {
            let down = !page && shortcut_down(&keybind.shortcut, &held);
            let was = self.settings_extra.kb.active.contains(&keybind.id);
            if down == was {
                continue;
            }
            if down {
                self.settings_extra.kb.active.insert(keybind.id.clone());
            } else {
                self.settings_extra.kb.active.remove(&keybind.id);
            }
            // With a hook running the hook reports it, with the window's keys included. An Alt combo is reported by
            // the window too, as a fallback for the focused window (issue #66); `kb_fire` lets the press act once.
            let hooked = self
                .settings_extra
                .kb
                .hooks
                .iter()
                .any(|(hooked, _)| *hooked == keybind.id);
            if !hooked || has_alt(&keybind.shortcut) {
                edges.push((keybind.id.clone(), down));
            }
        }
        for (id, down) in edges {
            self.kb_fire(&id, down, Source::Window, cx);
        }
    }

    /// Whether a key down in the focused window completes a registered keybind with Alt in it, and so is kept from
    /// the rest of the window and from Windows ([`window_keeps_key`]). `altgr_text` is gpui's
    /// `prefer_character_input`: the modifiers held change the character the key types.
    pub(in crate::ui) fn kb_window_keeps(
        &self,
        keystroke: &gpui::Keystroke,
        altgr_text: bool,
    ) -> bool {
        // While a shortcut is recorded the recorder takes every key itself.
        if self.settings_extra.kb.recording.is_some() || self.voice_is_recording() {
            return false;
        }
        let shortcuts: Vec<Vec<[u32; 3]>> = load()
            .into_iter()
            .filter(registered)
            .map(|keybind| keybind.shortcut)
            .collect();
        window_keeps_key(
            &keystroke.key,
            keystroke.modifiers.alt,
            altgr_text,
            &self.kb_held(),
            &shortcuts,
        )
    }

    /// The window lost the focus: the keys it saw go no further, so a press only it reported ends now; the hook's own
    /// presses go on until the hook sees their release.
    pub(in crate::ui) fn kb_window_blur(&mut self, cx: &mut Context<Self>) {
        let owned: Vec<String> = self
            .settings_extra
            .kb
            .presses
            .iter()
            .filter(|(_, press)| press.owner == Some(Source::Window))
            .map(|(id, _)| id.clone())
            .collect();
        for id in owned {
            self.kb_fire(&id, false, Source::Window, cx);
        }
    }

    // ----- recording -----

    /// A key went down while a shortcut is being recorded (true: nobody else takes it).
    pub(in crate::ui) fn kb_key_down(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings_extra.kb.recording.is_none() {
            return false;
        }
        // The modifiers held with the key count as pressed before it.
        let current_mods = resolved_modifier_codes(&keystroke.modifiers);
        if keystroke.modifiers != self.voice_modifiers_now()
            || current_mods != self.voice_held_modifiers()
        {
            self.voice_modifiers(keystroke.modifiers, cx);
        }
        if keystroke.key == "escape" {
            self.kb_stop_recording();
        } else if let Some(code) = windows_code(&keystroke.key) {
            if self.has_modifier_record_tap() {
                for modifier in current_mods {
                    self.kb_record_part(KEYBOARD_KEY, modifier, cx);
                }
            }
            self.kb_record_part(KEYBOARD_KEY, code, cx);
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn kb_key_up(&mut self, keystroke: &gpui::Keystroke) {
        if let Some(code) = windows_code(&keystroke.key) {
            self.kb_release(KEYBOARD_KEY, code);
        }
    }

    /// Modifier-diff recorder active until the native side-specific modifier tap delivers a press,
    /// while still releasing any window-recorded modifier the tap does not own.
    pub(in crate::ui) fn kb_modifiers_codes(
        &mut self,
        was: &[u32],
        now: &[u32],
        raw: RawModifierTrack,
        cx: &mut Context<Self>,
    ) {
        if self.settings_extra.kb.recording.is_none() {
            return;
        }
        let mut changed = false;
        for code in was {
            if !now.contains(code) && !raw.owns(*code) {
                self.kb_release(KEYBOARD_KEY, *code);
                changed = true;
            }
        }
        if !raw.is_active() {
            for &code in now {
                if !was.contains(&code) {
                    self.kb_record_part(KEYBOARD_KEY, code, cx);
                    changed = true;
                }
            }
        }
        if changed || !raw.is_active() {
            cx.notify();
        }
    }

    /// Global side-specific modifier transition while recording a custom or overlay keybind.
    pub(in crate::ui) fn kb_raw_modifier(
        &mut self,
        code: u32,
        down: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.settings_extra.kb.recording.is_none() {
            return false;
        }
        if down {
            self.kb_record_part(KEYBOARD_KEY, code, cx);
        } else {
            self.kb_release(KEYBOARD_KEY, code);
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn kb_mouse(
        &mut self,
        button: MouseButton,
        down: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(code) = Self::mouse_code(button) else {
            return false;
        };
        if self.settings_extra.kb.recording.is_none() {
            return false;
        }
        if down {
            self.kb_record_part(MOUSE_BUTTON, code, cx);
            cx.notify();
            return true;
        }
        self.kb_release(MOUSE_BUTTON, code);
        false
    }

    /// Whether a keybind's shortcut is being recorded.
    pub(in crate::ui) fn kb_is_recording(&self, id: &str) -> bool {
        self.settings_extra.kb.recording.as_deref() == Some(id)
    }

    pub(in crate::ui) fn kb_recording_any(&self) -> bool {
        self.settings_extra.kb.recording.is_some()
    }

    /// The recorder's button: starts recording a keybind's shortcut, or stops it.
    pub(in crate::ui) fn kb_toggle_recording(&mut self, id: &str, cx: &mut Context<Self>) {
        self.voice_stop_recording();
        self.clips_stop_recording();
        self.raw_modifiers.reset();
        let state = &mut self.settings_extra.kb;
        state.held.clear();
        state.recording = if state.recording.as_deref() == Some(id) {
            None
        } else {
            Some(id.to_owned())
        };
        self.kb_sync_hooks();
        self.sync_mouse_record_tap();
        cx.notify();
    }

    pub(in crate::ui) fn kb_stop_recording(&mut self) {
        if self.settings_extra.kb.recording.is_none() && self.settings_extra.kb.held.is_empty() {
            return;
        }
        self.settings_extra.kb.recording = None;
        self.settings_extra.kb.held.clear();
        self.kb_sync_hooks();
        self.sync_mouse_record_tap();
    }

    /// The desktop recorder takes one combo: it ends when the last of its keys is let go.
    fn kb_release(&mut self, kind: u32, code: u32) {
        if self.settings_extra.kb.release_part(kind, code) {
            self.kb_stop_recording();
        }
    }

    /// Each part that goes down grows the combo, saved at once as each `onChange` calls `setKeybind`.
    fn kb_record_part(&mut self, kind: u32, code: u32, cx: &mut Context<Self>) {
        if let Some((id, combo)) = self.settings_extra.kb.record_part(kind, code) {
            self.kb_update(&id, |keybind| keybind.shortcut = combo, cx);
        }
    }

    // ----- drawing -----

    /// The Add a Keybind button of the category header (`variant: secondary`, a 20px plus).
    pub(in crate::ui) fn kb_add_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("add-keybind")
            .h(px(40.))
            .px(px(16.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .border_1()
            .border_color(color("--control-secondary-border-default"))
            .bg(color("--control-secondary-background-default"))
            .hover(|style| style.bg(color("--control-secondary-background-hover")))
            .on_click(cx.listener(|this, _, _, cx| this.kb_add(cx)))
            .child(mask_icon(
                "plus_small",
                20.,
                "--control-secondary-text-default",
            ))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--control-secondary-text-default"))
                    .child(dc_intl::tr("Add a Keybind")),
            )
            .into_any_element()
    }

    /// `l0` / `l$`: the notice, then the rows (or "You haven't added any custom keybinds yet.").
    pub(in crate::ui) fn kb_custom(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let shown = visible(&load());
        let body = if shown.is_empty() {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-subtle"))
                .child(dc_intl::tr("You haven't added any custom keybinds yet."))
                .into_any_element()
        } else {
            let last = shown.len() - 1;
            div()
                .flex()
                .flex_col()
                .children(shown.into_iter().enumerate().flat_map(|(at, keybind)| {
                    let row = self.kb_row(&keybind, width, cx);
                    let divider = (at < last).then(|| {
                        div()
                            .my(px(24.))
                            .h(px(1.))
                            .bg(color("--border-subtle"))
                            .into_any_element()
                    });
                    std::iter::once(row).chain(divider)
                }))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            // `iK.w` with `type: "info"` and no close button.
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--inlinenotice-border-info"))
                    .bg(color("--background-feedback-mod-info"))
                    .child(div().h(px(18.)).flex().items_center().child(mask_icon(
                        "settings_notice_info",
                        16.,
                        "--icon-feedback-info",
                    )))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr(
                                "Keybinds are disabled while this page is visible.",
                            )),
                    ),
            )
            // `baseSettingWrapper_4Z2WJy`: 8px above and below the rows.
            .child(div().py(px(8.)).child(body))
            .into_any_element()
    }

    fn kb_row(&self, keybind: &Keybind, width: f32, cx: &mut Context<Self>) -> AnyElement {
        // Columns `1fr 1fr auto` with a 16px gap; the last holds the delete button and the switch.
        let last = if keybind.managed { 74. } else { 74. + 8. + 32. };
        let column = (width - 32. - last) / 2.;
        let id = keybind.id.clone();
        let label = |text: &'static str, dim: bool| {
            div()
                .pb(px(8.))
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .when(dim, |this| this.opacity(0.5))
                .child(text)
        };
        let description = ACTIONS
            .iter()
            .copied()
            .chain(plugin_action())
            .find(|(value, ..)| *value == keybind.action)
            .map_or("", |(_, _, description)| dc_intl::tr(description));
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .items_end()
                    .child(
                        div()
                            .w(px(column))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(label(dc_intl::tr("Keybind Action"), keybind.managed))
                            // `action_pFuVlX` is 72 tall like its neighbour: 4px under the 40px select.
                            .child(div().pb(px(4.)).child(self.kb_select(keybind, column, cx))),
                    )
                    .child(
                        div()
                            .w(px(column))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .child(label(dc_intl::tr("Keybind"), false))
                            // `control_VhFsFg` is 44 tall around the 42px recorder (`system-darker-cozy`: 741..785).
                            .child(div().pb(px(2.)).child(self.kb_recorder(keybind, cx))),
                    )
                    .child(
                        // `controls_pFuVlX`: 24px down, the 24px switch centred in the 48px left below that.
                        div()
                            .w(px(last))
                            .h(px(48.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.))
                            .when(!keybind.managed, |this| {
                                let id = id.clone();
                                this.child(
                                    div()
                                        .id(SharedString::from(format!("keybind-delete-{id}")))
                                        .size(px(32.))
                                        .rounded(px(8.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.bg(color("--control-icon-only-background-hover"))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.kb_delete(&id, cx);
                                        }))
                                        .child(mask_icon(
                                            "ob_trash",
                                            20.,
                                            "--control-icon-only-icon-default",
                                        )),
                                )
                            })
                            .child({
                                let id = id.clone();
                                plain_switch(
                                    SharedString::from(format!("keybind-enabled-{id}")),
                                    keybind.enabled,
                                    move |this, on| {
                                        let id = id.clone();
                                        let mut list = load();
                                        if let Some(keybind) =
                                            list.iter_mut().find(|keybind| keybind.id == id)
                                        {
                                            keybind.enabled = on;
                                        }
                                        this.kb_change(&list);
                                    },
                                    cx,
                                )
                            }),
                    ),
            )
            // `description_pFuVlX` is there even when empty: 2px above it.
            .when(description.is_empty(), |this| this.child(div().h(px(2.))))
            .when(!description.is_empty(), |this| {
                this.child(
                    div()
                        .pt(px(8.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-subtle"))
                        .child(description),
                )
            })
            .into_any_element()
    }

    /// The action list of one row: the field and, open, the 13 options of `ACTIONS`.
    fn kb_select(&self, keybind: &Keybind, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let open = self.setting_choices.get(SELECT_OPEN) == Some(&Choice::On(true))
            && self.settings_extra.kb.select_for == keybind.id;
        let id = keybind.id.clone();
        let rows: Vec<AnyElement> = ACTIONS
            .iter()
            .copied()
            .chain(plugin_action())
            .enumerate()
            .map(|(index, (value, text, _))| {
                let id = id.clone();
                let chosen = *value == keybind.action;
                div()
                    .id(SharedString::from(format!("keybind-option-{index}")))
                    .flex_none()
                    .h(px(40.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--background-mod-normal")))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr(text)),
                    )
                    .when(chosen, |this| {
                        this.child(div().p(px(4.)).child(crate::ui::icon(
                            "select_check",
                            20.,
                            "--text-strong",
                        )))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.setting_choices.insert(SELECT_OPEN, Choice::On(false));
                        this.kb_update(&id, |keybind| keybind.action = (*value).to_owned(), cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let field = select_field_open(label_of(&keybind.action), Some(width), open)
            .id(SharedString::from(format!("keybind-action-{id}")))
            .when(keybind.managed, |this| this.opacity(0.5))
            .when(!keybind.managed, |this| {
                let id = id.clone();
                this.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings_extra.kb.select_for = id.clone();
                        if !open {
                            this.settings_extra
                                .kb
                                .select_scroll
                                .set_offset(gpui::point(px(0.), px(0.)));
                        }
                        this.setting_choices.insert(SELECT_OPEN, Choice::On(!open));
                        cx.notify();
                    }))
            });
        let anchor_key = format!("keybind-action-field-{id}");
        let flip_up = self
            .tip_anchors
            .borrow()
            .get(anchor_key.as_str())
            .copied()
            .is_some_and(|b| {
                let below = self.viewport.1 - f32::from(b.bottom()) - 12.;
                below < 218. && f32::from(b.top()) - 12. > below
            });
        div()
            .relative()
            .flex_none()
            .child(self.anchor_probe(&anchor_key))
            .child(field)
            .when(open, |this| {
                this.child(
                    gpui::deferred(
                        crate::ui::keyboard::outside(
                            div().id("keybind-action-list"),
                            crate::ui::keyboard::Layer::SettingsSelect,
                            cx,
                        )
                        .occlude()
                        .absolute()
                        .when(!flip_up, |d| d.top(px(44.)))
                        .when(flip_up, |d| d.bottom(px(44.)))
                        .left_0()
                        .right_0()
                        .p(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-higher"))
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.16),
                            offset: gpui::point(px(0.), px(2.)),
                            blur_radius: px(8.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        // `listBox_b5PEJH` (`475825.Ei`, `auto_tqapBM`): 208 tall, then it scrolls.
                        .child({
                            let scrollable = (rows.len() as f32) * 40. > 208.;
                            let scroll = self.settings_extra.kb.select_scroll.clone();
                            div()
                                .relative()
                                .w_full()
                                .child(
                                    div()
                                        .id("keybind-action-rows")
                                        .w_full()
                                        .when(scrollable, |list| {
                                            list.pr(px(crate::ui::scrollbar::AUTO.gutter))
                                        })
                                        .flex()
                                        .flex_col()
                                        .max_h(px(208.))
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .children(rows),
                                )
                                .when(scrollable, |box_| {
                                    box_.child(super::auto_scrollbar(scroll))
                                })
                        }),
                    )
                    .with_priority(2),
                )
            })
            .into_any_element()
    }

    /// `keybindInput_0PgvPQ`: the combo (or "No Keybind Set") with the record button inside the field.
    fn kb_recorder(&self, keybind: &Keybind, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.settings_extra.kb.recording.as_deref() == Some(keybind.id.as_str());
        let red = color("--red-400");
        let critical = color("--text-feedback-critical");
        let (text, text_color, weight) = if recording {
            (String::new(), critical, 600.)
        } else if keybind.shortcut.is_empty() {
            (
                dc_intl::tr("No Keybind Set").to_owned(),
                color("--input-placeholder-text-default"),
                400.,
            )
        } else {
            (
                shortcut_text(&keybind.shortcut),
                color("--text-strong"),
                600.,
            )
        };
        let button = div()
            .flex_none()
            .h(px(32.))
            .px(px(11.))
            .rounded(px(8.))
            .border_1()
            .flex()
            .items_center()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(500.))
            .whitespace_nowrap()
            .when(recording, |this| {
                this.border_color(color("--control-critical-secondary-border-default"))
                    .bg(with_alpha(red, 0.1))
                    .text_color(critical)
            })
            .when(!recording, |this| {
                this.border_color(color("--control-secondary-border-default"))
                    .bg(color("--control-secondary-background-default"))
                    .text_color(color("--control-secondary-text-default"))
            })
            .child(if recording {
                dc_intl::tr("Stop Recording")
            } else {
                dc_intl::tr("Record Keybind")
            });
        let id = keybind.id.clone();
        div()
            .id(SharedString::from(format!("keybind-recorder-{id}")))
            .h(px(42.))
            .rounded(px(8.))
            .border_1()
            .bg(color("--input-background-default"))
            .cursor_pointer()
            .flex()
            .items_center()
            .when(recording, |this| this.border_color(with_alpha(red, 0.6)))
            .when(!recording, |this| {
                this.border_color(color("--input-border-default"))
                    .hover(|style| style.border_color(color("--border-strong")))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.kb_toggle_recording(&id, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .pl(px(10.))
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .font_weight(FontWeight(weight))
                    .text_color(text_color)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text),
            )
            .child(div().flex_none().p(px(4.)).child(button))
            .into_any_element()
    }

    /// `l4`: the shortcut lists the client dispatches, as the key caps of `475358`, in the order of `l5`.
    pub(in crate::ui) fn kb_defaults(&self) -> AnyElement {
        fn dnd() -> Section {
            use crate::ui::keyboard::help::Item;
            Section {
                title: dc_intl::tr("Drag and Drop"),
                note: Some(dc_intl::tr(
                    "These shortcuts work when focused on a draggable item",
                )),
                items: vec![
                    Item {
                        description: dc_intl::tr("Start Drag and Drop"),
                        binds: vec!["mod+d"],
                    },
                    Item {
                        description: dc_intl::tr("Move"),
                        binds: vec!["up", "down"],
                    },
                    Item {
                        description: dc_intl::tr("Drop item"),
                        binds: vec!["spacebar", "enter"],
                    },
                    Item {
                        description: dc_intl::tr("Cancel"),
                        binds: vec!["esc"],
                    },
                ],
            }
        }
        fn card(items: Vec<(&'static str, Vec<&'static str>)>) -> AnyElement {
            let last = items.len().saturating_sub(1);
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .py(px(16.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-muted"))
                .bg(color("--background-surface-higher"))
                .children(
                    items
                        .into_iter()
                        .enumerate()
                        .flat_map(|(at, (text, binds))| {
                            let row = div()
                                .px(px(16.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(16.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-default"))
                                        .child(text),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_end()
                                        .gap(px(4.))
                                        .children(binds.into_iter().map(combo)),
                                )
                                .into_any_element();
                            let divider = (at < last).then(|| {
                                div()
                                    .h(px(1.))
                                    .bg(color("--border-subtle"))
                                    .into_any_element()
                            });
                            std::iter::once(row).chain(divider)
                        }),
                )
                .into_any_element()
        }
        let mut all = sections();
        let mut order: Vec<Section> = Vec::new();
        order.extend(pick_remove(&mut all, dc_intl::tr("Messages")));
        order.extend(pick_remove(&mut all, dc_intl::tr("Navigation")));
        order.push(dnd());
        order.extend(pick_remove(&mut all, dc_intl::tr("Chat")));
        order.extend(pick_remove(&mut all, dc_intl::tr("Voice and Video")));
        order.extend(pick_remove(&mut all, dc_intl::tr("Miscellaneous")));
        // `baseSettingWrapper_4Z2WJy`: 8px above and below the groups (`system-darker-cozy`: 929..4580 around
        // 937..4572).
        let mut page = div()
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(48.))
            .child(card(vec![(
                dc_intl::tr("Show Keyboard Shortcuts List"),
                vec!["mod+/"],
            )]));
        for section in order {
            let items = section
                .items
                .into_iter()
                // `.filter(e => e.description !== HnNtEI)`: the easter egg is not listed.
                .filter(|item| item.description != "Raging Demon")
                .map(|item| (item.description, item.binds))
                .collect();
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(section.title),
                    )
                    .children(section.note.map(|note| {
                        div()
                            .pt(px(4.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .child(note)
                    }))
                    // `fieldset_UGw2wN`: the legend's 12px margin, less the description's -8px, then 16px to the card
                    // (`system-darker-cozy`: Navigation's legend at 1713, its card at 1749; Messages' at 1042, 1104).
                    .child(
                        div()
                            .pt(px(if section.note.is_some() { 16. } else { 12. }))
                            .child(card(items)),
                    ),
            );
        }
        page.into_any_element()
    }
}

fn with_alpha(mut value: gpui::Rgba, alpha: f32) -> gpui::Rgba {
    value.a = alpha;
    value
}

fn pick_remove(all: &mut Vec<Section>, title: &str) -> Option<Section> {
    let at = all.iter().position(|section| section.title == title)?;
    Some(all.remove(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALT: u32 = 164;
    const CTRL: u32 = 162;
    const M: u32 = 77;

    #[test]
    fn a_press_reported_by_the_hook_and_the_window_acts_once() {
        let t = Instant::now();
        // The hook usually reports first (it runs before the key reaches the window's queue).
        let (acts, press) = claim(Press::default(), Source::Hook, true, t);
        assert!(acts);
        let (acts, press) = claim(press, Source::Window, true, t);
        assert!(!acts, "the window's down of the same press does nothing");
        let (acts, press) = claim(press, Source::Window, false, t);
        assert!(!acts, "nor its up");
        assert_eq!(press.owner, Some(Source::Hook));
        let (acts, press) = claim(press, Source::Hook, false, t);
        assert!(acts);
        assert_eq!(press.owner, None);
    }

    #[test]
    fn the_hooks_whole_press_before_the_windows_down_acts_once() {
        // A busy frame drains the hook's down and up before the window's key message of the same press.
        let t = Instant::now();
        let (acts, press) = claim(Press::default(), Source::Hook, true, t);
        assert!(acts);
        let (acts, press) = claim(press, Source::Hook, false, t);
        assert!(acts);
        let soon = t + Duration::from_millis(40);
        let (acts, press) = claim(press, Source::Window, true, soon);
        assert!(!acts, "the late window down is the same press");
        let (acts, press) = claim(press, Source::Window, false, soon);
        assert!(!acts);
        // The window's next press, well after, acts.
        let later = t + Duration::from_secs(1);
        let (acts, _) = claim(press, Source::Window, true, later);
        assert!(acts);
    }

    #[test]
    fn the_window_acts_alone_when_the_hook_reports_nothing() {
        let t = Instant::now();
        let (acts, press) = claim(Press::default(), Source::Window, true, t);
        assert!(acts);
        let (acts, press) = claim(press, Source::Window, false, t);
        assert!(acts);
        assert_eq!(press.owner, None);
        // A quick second press by the same source is a new press.
        let (acts, _) = claim(press, Source::Window, true, t + Duration::from_millis(30));
        assert!(acts);
        // An up nobody owns does nothing.
        let (acts, _) = claim(Press::default(), Source::Hook, false, t);
        assert!(!acts);
    }

    #[test]
    fn a_bound_alt_combo_is_kept_from_windows() {
        let bound = vec![vec![[0, ALT, 1], [0, M, 1]]];
        assert!(window_keeps_key("m", true, false, &[ALT, M], &bound));
        // Auto-repeat: the same keys are still down.
        assert!(window_keeps_key("m", true, false, &[M, ALT], &bound));
        // Recorded as a modifier part, it counts the same.
        let as_modifier = vec![vec![[2, ALT, 1], [0, M, 1]]];
        assert!(window_keeps_key("m", true, false, &[ALT, M], &as_modifier));
        // Alt+Shift and Ctrl+Alt combos too.
        let ctrl_alt = vec![vec![[0, CTRL, 1], [0, ALT, 1], [0, M, 1]]];
        assert!(window_keeps_key(
            "m",
            true,
            false,
            &[CTRL, ALT, M],
            &ctrl_alt
        ));
    }

    #[test]
    fn unbound_alt_keys_altgr_text_and_system_keys_go_on() {
        let bound = vec![vec![[0, ALT, 1], [0, M, 1]]];
        // Another Alt combo, and Alt+Arrow navigation, stay the window's.
        assert!(!window_keeps_key("n", true, false, &[ALT, 78], &bound));
        assert!(!window_keeps_key("left", true, false, &[ALT, 37], &bound));
        // M without Alt is typing.
        assert!(!window_keeps_key("m", false, false, &[M], &bound));
        // AltGr+Q types `@` on a Turkish layout: Windows reports Ctrl+Alt, and it is text.
        let ctrl_alt_q = vec![vec![[0, CTRL, 1], [0, ALT, 1], [0, 81, 1]]];
        assert!(!window_keeps_key(
            "q",
            true,
            true,
            &[CTRL, ALT, 81],
            &ctrl_alt_q
        ));
        // Alt+F4 and Alt+Space are the system's even when bound.
        let f4 = vec![vec![[0, ALT, 1], [0, 115, 1]]];
        assert!(!window_keeps_key("f4", true, false, &[ALT, 115], &f4));
        let space = vec![vec![[0, ALT, 1], [0, 32, 1]]];
        assert!(!window_keeps_key("space", true, false, &[ALT, 32], &space));
        // A combo without Alt is never kept here.
        let ctrl_m = vec![vec![[0, CTRL, 1], [0, M, 1]]];
        assert!(!window_keeps_key("m", false, false, &[CTRL, M], &ctrl_m));
    }

    fn keybind(id: &str, action: &str, managed: bool) -> Keybind {
        Keybind {
            id: id.to_owned(),
            action: action.to_owned(),
            shortcut: vec![[0, 162, 1], [0, 77, 1]],
            enabled: true,
            managed,
        }
    }

    #[test]
    fn the_store_round_trips_in_the_official_shape() {
        let list = vec![keybind("0", "TOGGLE_MUTE", false)];
        let json = to_json(&list);
        assert_eq!(json["0"]["shortcut"], json!([[0, 162, 1], [0, 77, 1]]));
        assert_eq!(json["0"]["managed"], json!(false));
        assert_eq!(parse(&json), list);
    }

    #[test]
    fn a_missing_enabled_flag_means_enabled() {
        let parsed = parse(&json!({"3": {"id": "3", "action": "TOGGLE_MUTE", "shortcut": []}}));
        assert!(parsed[0].enabled);
    }

    #[test]
    fn ids_count_up_and_managed_come_first() {
        let list = vec![
            keybind("10", "TOGGLE_MUTE", false),
            keybind("2", "TOGGLE_DEAFEN", false),
            keybind("5", OVERLAY_CHAT, true),
            keybind("6", "SAVE_CLIP", true),
        ];
        assert_eq!(next_id(&list), "11");
        let order: Vec<String> = visible(&list).into_iter().map(|k| k.id).collect();
        // The managed save clip is not customizable here; ids sort as strings ("10" before "2").
        assert_eq!(order, ["5", "10", "2"]);
    }

    #[test]
    fn toggles_act_on_the_press_and_holds_on_both_edges() {
        assert_eq!(effect("TOGGLE_MUTE", true, false), Some(Effect::ToggleMute));
        assert_eq!(effect("TOGGLE_MUTE", false, false), None);
        assert_eq!(effect("PUSH_TO_TALK", true, true), Some(Effect::Talk(true)));
        assert_eq!(
            effect("PUSH_TO_TALK", false, true),
            Some(Effect::Talk(false))
        );
        // Hold actions only count in their own voice mode.
        assert_eq!(effect("PUSH_TO_TALK", true, false), None);
        assert_eq!(
            effect("PUSH_TO_MUTE", true, false),
            Some(Effect::PushToMute(true))
        );
        assert_eq!(effect("PUSH_TO_MUTE", true, true), None);
        assert_eq!(effect("TOGGLE_CAMERA", true, false), Some(Effect::ToggleCamera));
        assert_eq!(effect("TOGGLE_CAMERA", false, false), None);
        assert_eq!(effect("UNASSIGNED", true, false), None);
    }

    #[test]
    fn only_bound_enabled_actionable_keybinds_are_registered() {
        let mut bound = keybind("1", "TOGGLE_MUTE", false);
        assert!(registered(&bound));
        bound.enabled = false;
        assert!(!registered(&bound));
        let mut unbound = keybind("2", "TOGGLE_MUTE", false);
        unbound.shortcut.clear();
        assert!(!registered(&unbound));
        assert!(!registered(&keybind("3", "UNASSIGNED", false)));
        assert!(!registered(&keybind("4", OVERLAY_CHAT, true)));
    }

    #[test]
    fn the_action_list_is_the_captured_one() {
        let labels: Vec<&str> = ACTIONS.iter().map(|(_, label, _)| *label).collect();
        assert_eq!(labels.len(), 13);
        assert_eq!(labels[0], "Unassigned");
        assert_eq!(labels[7], "Toggle VAD");
        assert_eq!(labels[12], "Activate Overlay Chat");
    }

    #[test]
    fn the_overlay_lock_defaults_to_shift_backquote_and_toggles_on_release() {
        // `O()`: shift and the Backquote key, Windows codes 160 and 192.
        assert_eq!(shortcut_text(&OVERLAY_LOCK_DEFAULT), "SHIFT + `");
        assert_eq!(effect(OVERLAY_LOCK, true, false), None);
        assert_eq!(
            effect(OVERLAY_LOCK, false, false),
            Some(Effect::ToggleOverlayLock)
        );
        assert_eq!(
            effect(OVERLAY_LOCK, false, true),
            Some(Effect::ToggleOverlayLock)
        );
        // Open Soundboard (Hold) acts on both edges; the Soundboard toggle on the key going up.
        assert_eq!(
            effect(SOUNDBOARD_HOLD, true, false),
            Some(Effect::SoundboardHold(true))
        );
        assert_eq!(
            effect(SOUNDBOARD_HOLD, false, true),
            Some(Effect::SoundboardHold(false))
        );
        assert_eq!(effect("SOUNDBOARD", true, false), None);
        assert_eq!(
            effect("SOUNDBOARD", false, false),
            Some(Effect::SoundboardToggle)
        );
        // The managed Ctrl+` keybind is always in the list, hidden from the custom keybinds.
        let list = load();
        let hold = list
            .iter()
            .find(|keybind| keybind.action == SOUNDBOARD_HOLD)
            .expect("made at start");
        assert!(hold.managed);
        assert_eq!(hold.shortcut, SOUNDBOARD_HOLD_DEFAULT.to_vec());
        assert!(visible(&list).iter().all(|k| k.action != SOUNDBOARD_HOLD));
        let lock = |shortcut: Vec<[u32; 3]>| Keybind {
            id: "9".into(),
            action: OVERLAY_LOCK.into(),
            shortcut,
            enabled: true,
            managed: true,
        };
        assert!(registered(&lock(OVERLAY_LOCK_DEFAULT.to_vec())));
        // `L`: shift alone is refused and never registered.
        assert!(!overlay_lock_valid(&[[KEYBOARD_KEY, 160, WINDOWS]]));
        assert!(!registered(&lock(vec![[KEYBOARD_KEY, 160, WINDOWS]])));
        assert!(overlay_lock_valid(&[[KEYBOARD_KEY, 192, WINDOWS]]));
        // Managed: kept out of the System page's list.
        assert!(visible(&[lock(OVERLAY_LOCK_DEFAULT.to_vec())]).is_empty());
    }

    #[test]
    fn window_keeps_key_matches_right_alt_distinct_from_left_alt() {
        const RALT: u32 = 165;
        let right_bound = vec![vec![[0, RALT, 1], [0, M, 1]]];
        assert!(window_keeps_key("m", true, false, &[RALT, M], &right_bound));
        assert!(!window_keeps_key("m", true, false, &[ALT, M], &right_bound));

        let left_bound = vec![vec![[0, ALT, 1], [0, M, 1]]];
        assert!(!window_keeps_key("m", true, false, &[RALT, M], &left_bound));
        assert!(window_keeps_key("m", true, false, &[ALT, M], &left_bound));

        // AltGr text characters still pass through even for a Right Alt binding.
        let right_q = vec![vec![[0, RALT, 1], [0, 81, 1]]];
        assert!(!window_keeps_key("q", true, true, &[RALT, 81], &right_q));

        // Legacy generic Alt (`18`) matches either side.
        let legacy = vec![vec![[0, 18, 1], [0, M, 1]]];
        assert!(window_keeps_key("m", true, false, &[ALT, M], &legacy));
        assert!(window_keeps_key("m", true, false, &[RALT, M], &legacy));
    }

    #[test]
    fn keybind_recorder_and_store_preserve_right_modifiers_and_both_sides() {
        let mut state = State {
            recording: Some("7".into()),
            ..State::default()
        };
        assert_eq!(
            state.record_part(KEYBOARD_KEY, 163),
            Some(("7".into(), vec![[KEYBOARD_KEY, 163, WINDOWS]]))
        );
        assert_eq!(state.record_part(KEYBOARD_KEY, 163), None);
        let (_, combo) = state
            .record_part(KEYBOARD_KEY, 161)
            .expect("right shift added while right ctrl held");
        assert_eq!(
            combo,
            vec![[KEYBOARD_KEY, 163, WINDOWS], [KEYBOARD_KEY, 161, WINDOWS]]
        );
        assert!(!state.release_part(KEYBOARD_KEY, 163));
        assert!(state.release_part(KEYBOARD_KEY, 161));

        // Pressing Right Shift while Left Shift is already held records both sides.
        state.held.clear();
        state.recording = Some("8".into());
        assert!(state.record_part(KEYBOARD_KEY, 160).is_some());
        let (_, both_shifts) = state
            .record_part(KEYBOARD_KEY, 161)
            .expect("right shift captured while left shift held");
        assert_eq!(
            both_shifts,
            vec![[KEYBOARD_KEY, 160, WINDOWS], [KEYBOARD_KEY, 161, WINDOWS]]
        );
        assert!(!state.release_part(KEYBOARD_KEY, 160));
        assert!(state.release_part(KEYBOARD_KEY, 161));

        // Overlay lock & custom keybind JSON persistence keeps exact side-specific codes.
        let list = vec![
            Keybind {
                id: "1".into(),
                action: OVERLAY_LOCK.into(),
                shortcut: vec![[KEYBOARD_KEY, 165, WINDOWS], [KEYBOARD_KEY, 192, WINDOWS]],
                enabled: true,
                managed: true,
            },
            Keybind {
                id: "2".into(),
                action: OVERLAY_CHAT.into(),
                shortcut: vec![[KEYBOARD_KEY, 92, WINDOWS], [KEYBOARD_KEY, 163, WINDOWS]],
                enabled: true,
                managed: true,
            },
            Keybind {
                id: "3".into(),
                action: "TOGGLE_MUTE".into(),
                shortcut: combo,
                enabled: true,
                managed: false,
            },
        ];
        let encoded = to_json(&list);
        let mut decoded = parse(&encoded);
        decoded.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(decoded, list);
        assert_eq!(shortcut_text(&decoded[0].shortcut), "RIGHT ALT + `");
        assert_eq!(
            shortcut_text(&decoded[1].shortcut),
            "RIGHT META + RIGHT CTRL"
        );
        assert_eq!(
            shortcut_text(&decoded[2].shortcut),
            "RIGHT CTRL + RIGHT SHIFT"
        );
    }
}
