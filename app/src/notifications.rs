//! Local notification preferences and desktop delivery. Eligibility lives in dc-state.
use crate::{net::Update, storage};
use dc_state::Id;
use serde_json::{Value, json};
#[cfg(not(target_os = "macos"))]
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
#[cfg(target_os = "macos")]
use tokio::sync::mpsc::{Sender as SyncSender, channel as sync_channel};

pub enum SoundAction {
    Play,
    Schedule(Duration),
    Pending,
}
#[derive(Default)]
pub struct SoundThrottle {
    last: Option<Instant>,
    pending: Option<&'static str>,
    scheduled: bool,
}
impl SoundThrottle {
    pub fn request(&mut self, sound: &'static str, now: Instant) -> SoundAction {
        if self.scheduled {
            self.pending = Some(sound);
            return SoundAction::Pending;
        }
        let interval = Duration::from_secs(1);
        let elapsed = self.last.map(|last| now.saturating_duration_since(last));
        if elapsed.is_none_or(|elapsed| elapsed >= interval) {
            self.last = Some(now);
            return SoundAction::Play;
        }
        self.pending = Some(sound);
        self.scheduled = true;
        SoundAction::Schedule(interval.saturating_sub(elapsed.unwrap_or_default()))
    }
    /// Leave any scheduled timer in charge of the throttle interval, but
    /// discard the sound queued before Focus Mode or a session change.
    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }
    pub fn finish(&mut self, now: Instant) -> Option<&'static str> {
        self.scheduled = false;
        let sound = self.pending.take();
        if sound.is_some() {
            self.last = Some(now);
        }
        sound
    }
}

/// The application identity, from the one file the installer's shortcut uses as well.
#[cfg(any(windows, test))]
#[path = "../../crates/dc-setup/src/app_id.rs"]
mod app_id;
#[cfg(windows)]
pub(crate) mod call_toolbar;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(windows)]
pub(crate) mod native_icon;
#[cfg(windows)]
pub(crate) mod taskbar;
#[cfg(windows)]
mod window_hook;
#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
pub use app_id::APP_ID;

// Elsewhere the capture check is all there is, and its `return` ends the body.
#[cfg_attr(not(windows), allow(clippy::needless_return))]
pub fn configure_process() {
    if storage::is_capture_run() {
        return;
    }
    #[cfg(windows)]
    if let Err(error) = unsafe {
        ::windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            &::windows::core::HSTRING::from(APP_ID),
        )
    } {
        tracing::warn!(code=?error.code(), "desktop application identity unavailable");
    }
}

pub fn observe_window(window: &gpui::Window) {
    if storage::is_capture_run() {
        return;
    }
    #[cfg(windows)]
    window_hook::install(window);
    refresh_window_icons(window);
    #[cfg(not(windows))]
    let _ = window;
}

pub fn refresh_window_icons(window: &gpui::Window) {
    if storage::is_capture_run() {
        return;
    }
    #[cfg(windows)]
    window_hook::refresh_icons(window);
    #[cfg(target_os = "macos")]
    macos::refresh_icon();
    #[cfg(not(windows))]
    let _ = window;
}

pub fn restore_window(window: &gpui::Window) {
    if storage::is_capture_run() {
        return;
    }
    #[cfg(windows)]
    window_hook::restore(window);
    #[cfg(target_os = "macos")]
    if let Some(window) = macos::native_window(window) {
        macos::restore(&window);
    }
    // A clicked notification's activation token, when the server gave one, is what lets a Wayland compositor focus
    // the window: without it the window only asks for attention.
    #[cfg(target_os = "linux")]
    match linux::take_activation_token() {
        Some(token) => window.activate_window_with_token(token),
        None => window.activate_window(),
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    window.activate_window();
}

/// Restores the main window on a macOS Dock reopen click when it is hidden (close-to-tray) or
/// miniaturized, without stealing focus from a foreground secondary window when the main window is
/// already visible.
#[cfg(target_os = "macos")]
pub fn restore_window_if_hidden(window: &gpui::Window) {
    if storage::is_capture_run() {
        return;
    }
    if let Some(window) = macos::native_window(window) {
        macos::restore_if_hidden(&window);
    }
}

/// Where a notification leads: the account that heard it, when it is not the open one, and the channel.
pub type Place = (Option<Id>, Id);

pub struct Notice {
    /// The signed in account that heard the message, when it is not the open one (`other_accounts`).
    pub account: Option<Id>,
    /// The line that names that account.
    pub account_line: Option<String>,
    pub channel: Id,
    pub message: Id,
    pub title: String,
    pub body: String,
}
impl Notice {
    pub fn place(&self) -> Place {
        (self.account, self.channel)
    }
}
pub(super) enum Command {
    /// The notice, and the author's avatar cut to a circle (module 119622 `isUserAvatar`) as a PNG file the toast
    /// can read.
    Show(Notice, Option<std::path::PathBuf>),
    Clear(Place),
    ClearAll,
    Window(usize),
    Badge(i64, crate::branding::IconSet),
    Flash(bool),
    TaskbarReady,
    #[cfg(windows)]
    CallButtonsChanged,
}

pub struct Runtime {
    sender: Option<SyncSender<Command>>,
    capture: bool,
    badge: Option<(i64, crate::branding::IconSet)>,
    #[cfg(windows)]
    binding: Option<window_hook::Binding>,
    #[cfg(windows)]
    taskbar_generation: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(target_os = "macos")]
    pending: Option<(
        tokio::sync::mpsc::Receiver<Command>,
        UnboundedSender<Update>,
    )>,
    #[cfg(target_os = "macos")]
    _worker: Option<gpui::Task<()>>,
    #[cfg(windows)]
    call_buttons: std::sync::Arc<Mutex<call_toolbar::Buttons>>,
}
impl Runtime {
    pub fn new(updates: UnboundedSender<Update>) -> Self {
        // Tests make many roots: none may start the worker, which clears the user's own notifications.
        let capture = storage::is_capture_run() || cfg!(test);
        #[cfg(windows)]
        let taskbar_generation = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(windows)]
        let call_buttons = std::sync::Arc::new(Mutex::new(call_toolbar::Buttons::default()));
        if capture {
            return Self {
                sender: None,
                capture,
                badge: None,
                #[cfg(windows)]
                binding: None,
                #[cfg(windows)]
                taskbar_generation,
                #[cfg(target_os = "macos")]
                pending: None,
                #[cfg(target_os = "macos")]
                _worker: None,
                #[cfg(windows)]
                call_buttons,
            };
        }
        let (sender, receiver) = sync_channel(20);
        #[cfg(windows)]
        let worker_generation = taskbar_generation.clone();
        #[cfg(windows)]
        let worker_buttons = call_buttons.clone();
        #[cfg(windows)]
        if std::thread::Builder::new()
            .name("gravecord-notifications".to_owned())
            .spawn(move || windows::run(receiver, updates, worker_generation, worker_buttons))
            .is_err()
        {
            tracing::warn!("could not start the notification worker");
            return Self {
                sender: None,
                capture,
                badge: None,
                #[cfg(windows)]
                binding: None,
                #[cfg(windows)]
                taskbar_generation,
                #[cfg(windows)]
                call_buttons,
            };
        }
        #[cfg(target_os = "linux")]
        if std::thread::Builder::new()
            .name("gravecord-notifications".to_owned())
            .spawn(move || linux::run(receiver, updates))
            .is_err()
        {
            tracing::warn!("could not start the notification worker");
            return Self {
                sender: None,
                capture,
                badge: None,
            };
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        let _ = (receiver, updates);
        Self {
            sender: Some(sender),
            capture,
            badge: None,
            #[cfg(windows)]
            binding: None,
            #[cfg(windows)]
            taskbar_generation,
            #[cfg(target_os = "macos")]
            pending: Some((receiver, updates)),
            #[cfg(target_os = "macos")]
            _worker: None,
            #[cfg(windows)]
            call_buttons,
        }
    }
    pub fn foreground(&self, fallback: bool) -> bool {
        #[cfg(windows)]
        if let Some(binding) = &self.binding {
            return binding.foreground();
        }
        fallback
    }

    pub fn attach(&mut self, window: &gpui::Window, _cx: &gpui::App) {
        if self.capture {
            return;
        }
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = HasWindowHandle::window_handle(window)
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
                && let Some(sender) = &self.sender
            {
                let _ = sender.try_send(Command::Window(handle.hwnd.get() as usize));
                self.binding = window_hook::bind(window, sender, &self.taskbar_generation);
            }
        }
        #[cfg(not(windows))]
        let _ = window;
        #[cfg(target_os = "macos")]
        if let Some((commands, updates)) = self.pending.take() {
            self._worker = Some(macos::start(_cx, commands, updates));
        }
    }
    #[cfg(windows)]
    pub fn call_buttons(&self, voice: crate::tray::Voice) {
        if let Some(sender) = &self.sender {
            let buttons = call_toolbar::Buttons::from_voice(voice);
            let mut desired = self.call_buttons.lock().unwrap();
            if *desired != buttons {
                *desired = buttons;
                // A full queue already guarantees the worker will check the latest state.
                let _ = sender.try_send(Command::CallButtonsChanged);
            }
        }
    }
    pub fn badge(&mut self, count: i64) {
        let set = crate::branding::selected();
        if self.badge == Some((count, set)) {
            #[cfg(target_os = "macos")]
            if !self.capture {
                macos::restore_missing_badge(count);
            }
            return;
        }
        if self.capture {
            record(if count < 0 {
                "badge-unread"
            } else if count == 0 {
                "badge-clear"
            } else {
                "badge-count"
            });
            self.badge = Some((count, set));
            return;
        }
        // Apply on the main thread. The worker is only the fallback when this is called from elsewhere.
        #[cfg(target_os = "macos")]
        if macos::set_badge(count) {
            self.badge = Some((count, set));
            return;
        }
        if let Some(sender) = &self.sender
            && sender.try_send(Command::Badge(count, set)).is_ok()
        {
            self.badge = Some((count, set));
        }
    }

    /// Clears the taskbar overlay badge only if a non-zero badge is currently applied.
    pub fn clear_badge_if_shown(&mut self) {
        #[cfg(target_os = "macos")]
        if !self.capture && macos::has_badge() {
            macos::clear_badge();
            self.badge = Some((0, crate::branding::selected()));
            return;
        }
        if self.badge.is_some_and(|(count, _)| count != 0) {
            self.badge(0);
        }
    }
    pub fn flash(&self, enabled: bool) {
        if self.capture {
            record(if enabled { "flash-start" } else { "flash-stop" });
            return;
        }
        // macOS shows the counted Dock badge instead of bouncing the icon; focusing clears unseen notices.
        #[cfg(not(target_os = "macos"))]
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(Command::Flash(enabled));
        }
        #[cfg(target_os = "macos")]
        if !enabled {
            macos::clear_unseen_notifications();
        }
    }
    pub fn show(&self, notice: Notice) {
        self.show_with_icon(notice, None);
    }
    pub fn show_with_icon(&self, notice: Notice, icon: Option<std::path::PathBuf>) {
        let (notice, icon) = if crate::plugins::passcode_lock::locked() {
            (without_content(notice), None)
        } else {
            (notice, icon)
        };
        if self.capture {
            record("toast");
            return;
        }
        if let Some(sender) = &self.sender
            && sender.try_send(Command::Show(notice, icon)).is_err()
        {
            tracing::debug!("notification worker queue unavailable");
        }
    }
    pub fn clear(&self, channel: Id) {
        self.clear_place((None, channel));
    }
    pub fn clear_place(&self, place: Place) {
        if self.capture {
            record("clear-channel");
            return;
        }
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(Command::Clear(place));
        }
    }
    /// Takes back every notification shown.
    pub fn clear_all(&self) {
        if self.capture {
            record("clear-all");
            return;
        }
        if let Some(sender) = &self.sender {
            let _ = sender.try_send(Command::ClearAll);
        }
    }
}

/// What a notification says while PasscodeLock covers the app: that there is one. A click still leads to its place,
/// once the PIN was typed.
fn without_content(notice: Notice) -> Notice {
    Notice {
        title: "gravecord".to_owned(),
        body: dc_intl::tr("New notification").to_owned(),
        account_line: None,
        ..notice
    }
}

#[cfg(target_os = "macos")]
impl Drop for Runtime {
    fn drop(&mut self) {
        if self._worker.take().is_some() {
            macos::clear_badge();
        }
    }
}

fn trace() -> &'static Mutex<Vec<&'static str>> {
    static TRACE: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();
    TRACE.get_or_init(Mutex::default)
}
fn record(event: &'static str) {
    tracing::debug!(event, "capture desktop notification no-op");
    if let Ok(mut events) = trace().lock() {
        events.push(event);
    }
}
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub fn events() -> Vec<&'static str> {
    trace()
        .lock()
        .map(|events| events.clone())
        .unwrap_or_default()
}

#[cfg(all(windows, feature = "capture"))]
pub fn capture_badge_art() {
    let path = std::path::Path::new("design/notification-icons");
    if std::fs::create_dir_all(path).is_err() {
        return;
    }
    for index in [0, 9, 10] {
        if let Some(mut pixels) = crate::branding::badge_pixels(crate::branding::selected(), index)
        {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let alpha = u16::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = (u16::from(*channel) * 255)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255) as u8;
                }
            }
            if let Some(image) = image::RgbaImage::from_raw(16, 16, pixels) {
                let _ = image.save(path.join(format!("rendered-badge-{}.png", index + 1)));
            }
        }
    }
}

fn setting(key: &str) -> Option<(&'static str, &'static str, bool, bool)> {
    Some(match key {
        "desktop_notifications" => ("notifications", "desktopType", true, false),
        "task_bar_flashing" => ("notifications", "taskbarFlash", true, false),
        "enable_unread_message_badge" => ("notifications", "disableUnreadBadge", true, true),
        "streaming_enable_streamer_mode" => ("StreamerModeStore", "enabled", false, false),
        "streaming_auto_streamer_mode" => ("StreamerModeStore", "autoToggle", true, false),
        "streamer_mode_hide_personal_information" => {
            ("StreamerModeStore", "hidePersonalInformation", true, false)
        }
        "streamer_mode_hide_invite_links" => {
            ("StreamerModeStore", "hideInstantInvites", true, false)
        }
        "streamer_mode_hide_discord_window_from_screen_capture" => {
            ("StreamerModeStore", "enableContentProtection", false, false)
        }
        "streamer_mode_disable_sounds" => ("StreamerModeStore", "disableSounds", true, false),
        "streamer_mode_disable_notifications" => {
            ("StreamerModeStore", "disableNotifications", true, false)
        }
        _ => return None,
    })
}
fn read_switch(value: &Value, field: &str, default: bool, invert: bool) -> bool {
    if field == "desktopType" {
        return value[field]
            .as_str()
            .map_or(default, |value| value != "NEVER");
    }
    value[field].as_bool().map_or(default, |on| on != invert)
}
pub fn switch_value(key: &str, user: Option<Id>) -> Option<bool> {
    let (store, field, default, invert) = setting(key)?;
    let value = storage::get(store).unwrap_or(Value::Null);
    let value = if store == "StreamerModeStore" {
        &value[user?.to_string()]
    } else {
        &value
    };
    Some(read_switch(value, field, default, invert))
}
pub fn set_switch(key: &str, on: bool, user: Option<Id>) -> bool {
    let Some((store, field, _, invert)) = setting(key) else {
        return false;
    };
    let mut value = storage::get(store)
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let target = if store == "StreamerModeStore" {
        let Some(user) = user else {
            return true;
        };
        let target = &mut value[user.to_string()];
        if !target.is_object() {
            *target = json!({});
        }
        target
    } else {
        &mut value
    };
    target[field] = if field == "desktopType" {
        json!(if on { "ALL" } else { "NEVER" })
    } else {
        json!(on != invert)
    };
    storage::set(store, value);
    true
}

pub(super) fn toast_xml(
    title: &str,
    body: &str,
    account_line: Option<&str>,
    icon: Option<&std::path::Path>,
) -> String {
    fn escape(value: &str) -> String {
        if value.contains('\0') {
            return String::new();
        }
        value
            .chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
            .collect::<String>()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }
    // The notification's `icon` becomes the toast's app logo, as the desktop shell shows a web notification's icon.
    let image = icon
        .map(|path| {
            format!(
                "<image placement=\"appLogoOverride\" src=\"{}\"/>",
                escape(&format!("file:///{}", path.display()).replace('\\', "/"))
            )
        })
        .unwrap_or_default();
    let account = account_line
        .map(|line| format!("<text placement=\"attribution\">{}</text>", escape(line)))
        .unwrap_or_default();
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>{account}{image}</binding></visual><audio silent=\"true\"/></toast>",
        escape(title),
        escape(body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_behind_the_lock_says_only_that_there_is_one() {
        let shown = without_content(Notice {
            account: Some(3),
            account_line: Some("For ada".to_owned()),
            channel: 7,
            message: 9,
            title: "Ada (#plans)".to_owned(),
            body: "see you at eight".to_owned(),
        });
        assert_eq!((shown.place(), shown.message), ((Some(3), 7), 9), "a click finds it");
        assert_eq!(shown.account_line, None);
        assert_eq!(shown.title, "gravecord");
        assert_eq!(shown.body, "New notification");
    }
    #[test]
    fn the_notifier_and_the_shortcut_use_the_same_pinned_identity() {
        assert_eq!(APP_ID, "gravecord.desktop");
    }
    #[test]
    fn sound_bursts_keep_one_leading_and_one_latest_trailing_sound() {
        let now = Instant::now();
        let mut throttle = SoundThrottle::default();
        assert!(matches!(
            throttle.request("message1", now),
            SoundAction::Play
        ));
        assert!(
            matches!(throttle.request("message1", now + Duration::from_millis(300)), SoundAction::Schedule(delay) if delay == Duration::from_millis(700))
        );
        assert!(matches!(
            throttle.request("message3", now + Duration::from_millis(900)),
            SoundAction::Pending
        ));
        assert!(matches!(
            throttle.request("message1", now + Duration::from_millis(1100)),
            SoundAction::Pending
        ));
        assert_eq!(
            throttle.finish(now + Duration::from_millis(1100)),
            Some("message1")
        );
        assert_eq!(throttle.finish(now + Duration::from_millis(1100)), None);
    }
    #[test]
    fn a_pending_sound_silenced_by_focus_mode_does_not_play_or_block_the_next_one() {
        let mut throttle = SoundThrottle::default();
        let now = Instant::now();
        assert!(matches!(throttle.request("first", now), SoundAction::Play));
        assert!(matches!(
            throttle.request("second", now),
            SoundAction::Schedule(_)
        ));
        throttle.cancel_pending();
        let next = now + Duration::from_secs(1);
        assert_eq!(throttle.finish(next), None);
        assert!(matches!(throttle.request("third", next), SoundAction::Play));
    }

    #[test]
    fn toast_text_cannot_insert_xml_or_enable_system_audio() {
        let xml = toast_xml("A & B", "</text><audio silent=\"false\"/>", None, None);
        assert!(xml.contains("A &amp; B"));
        assert!(xml.contains("&lt;/text&gt;"));
        assert_eq!(xml.matches("<audio").count(), 1);
        assert!(xml.contains("<audio silent=\"true\"/>"));
        assert!(!toast_xml("private\0title", "body", None, None).contains("private"));
    }
    #[test]
    fn an_icon_becomes_the_app_logo_with_its_path_escaped() {
        let path = std::path::Path::new("C:/Temp/a&b/1.png");
        let xml = toast_xml("t", "b", None, Some(path));
        assert!(xml.contains(
            "<image placement=\"appLogoOverride\" src=\"file:///C:/Temp/a&amp;b/1.png\"/>"
        ));
        assert!(!toast_xml("t", "b", None, None).contains("<image"));
    }
    #[test]
    fn a_toast_of_another_account_names_it() {
        let xml = toast_xml("t", "b", Some("For a<b"), None);
        assert!(xml.contains("<text placement=\"attribution\">For a&lt;b</text>"));
        assert!(!toast_xml("t", "b", None, None).contains("attribution"));
    }
    #[test]
    fn local_switches_preserve_official_defaults_and_inversions() {
        assert!(read_switch(&Value::Null, "desktopType", true, false));
        assert!(!read_switch(
            &json!({"desktopType":"NEVER"}),
            "desktopType",
            true,
            false
        ));
        assert!(!read_switch(
            &json!({"disableUnreadBadge":true}),
            "disableUnreadBadge",
            true,
            true
        ));
        assert!(read_switch(
            &json!({"disableUnreadBadge":false}),
            "disableUnreadBadge",
            true,
            true
        ));
    }
}
