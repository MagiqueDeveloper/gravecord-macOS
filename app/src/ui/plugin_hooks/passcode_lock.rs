//! PasscodeLock's screen, dialogs and button (the PIN itself is in `plugins/passcode_lock.rs`). Not part of the pinned
//! client.
//!
//! While the app is locked `Root` draws this screen alone: no part of the app is in the window's tree, so nothing of
//! it can be seen, clicked, dropped on or reached with a key. What reaches the app another way asks [`locked`] where
//! it acts: the global keybinds (`settings/keybinds.rs`), the tray (`tray.rs`), links and clicked notifications
//! ([`Root::passcode_hold`]), desktop notifications (`notifications.rs`), spoken messages, and every other window,
//! which draws [`cover`] instead of its own content. A call goes on, with mute, deafen and push to talk.

use super::super::Root;
use super::super::settings::client_theme::solid;
use super::super::tooltip::{Side, Tip};
use super::super::{bar_button, color, icon, top_bar_height, ui_font, window_controls};
use super::plugin_modal;
use crate::net::Update;
use crate::plugins::passcode_lock::{self as pin, DIGITS, ID, Record, TurnOff, has_pin, set_locked};
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, IntoElement, Keystroke, SharedString, Stateful,
    Window, WindowControlArea, div, prelude::*, px,
};
use serde_json::Value;
use std::time::Duration;
use zeroize::Zeroizing;

pub(in crate::ui) use crate::plugins::passcode_lock::locked;

/// How long a link or a clicked notification kept for the unlock waits for the main view to be ready.
const READY_TRIES: u32 = 300;
const READY_POLL: Duration = Duration::from_millis(200);

/// What the plugin does while it is on: whether a start locks, and after how many idle milliseconds the app locks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    lock_on_start: bool,
    idle_ms: Option<u64>,
}

pub(super) fn read_in(state: &crate::plugins::State) -> Option<Settings> {
    if !state.is_on(ID) {
        return None;
    }
    let minutes = state.value(ID, "idleMinutes").as_f64().unwrap_or(0.);
    Some(Settings {
        lock_on_start: state.value(ID, "lockOnStart") != Value::Bool(false),
        idle_ms: (minutes > 0.).then_some((minutes * 60_000.) as u64),
    })
}

/// Whether the title bar has the lock button.
pub(in crate::ui) fn enabled() -> bool {
    settings().is_some()
}

/// The settings while the plugin is on.
fn settings() -> Option<Settings> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read_in)
}

/// Before the main view of a start with a stored login is drawn. An app that was locked when it ended (the tray's
/// Restart, a crash) starts locked whatever the setting says.
pub(crate) fn lock_at_start() {
    let (Some(settings), Some(record)) = (settings(), pin::record()) else {
        return;
    };
    if settings.lock_on_start || record.locked {
        set_locked(true);
    }
}

/// What the six digits are for.
#[derive(Clone)]
enum Purpose {
    Unlock,
    /// The old PIN, before a new one.
    Old,
    New,
    /// The new PIN again.
    Repeat(Zeroizing<String>),
    TurnOff(TurnOff),
}

impl Purpose {
    /// The digits are checked against the kept PIN.
    fn asks_for_the_pin(&self) -> bool {
        matches!(self, Purpose::Unlock | Purpose::Old | Purpose::TurnOff(_))
    }
}

struct Entry {
    purpose: Purpose,
    digits: Zeroizing<String>,
    /// The digits are being hashed.
    busy: bool,
    error: Option<&'static str>,
    /// Tells an answer for these digits from one for an entry that was replaced meanwhile.
    serial: u64,
}

/// What asked for a place in the app while it was locked. Only the last one is kept.
enum Held {
    Link(String),
    Update(Box<Update>),
}

#[derive(Default)]
pub(in crate::ui) struct State {
    entry: Option<Entry>,
    focus: Option<FocusHandle>,
    /// The lock screen asks whether to sign out.
    sign_out: bool,
    held: Option<Held>,
    serial: u64,
    ticking: bool,
}

/// The dialog that sets, changes or asks for the PIN over the app; the lock screen is not one.
pub(super) fn is_open(root: &Root) -> bool {
    root.passcode
        .entry
        .as_ref()
        .is_some_and(|entry| !matches!(entry.purpose, Purpose::Unlock))
}

/// `m:ss`, rounded up, so the last second reads 0:01.
fn clock(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The digit a key types. The top row needs Shift on some layouts, so what the key types comes before its name.
fn digit(keystroke: &Keystroke) -> Option<char> {
    let modifiers = &keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.platform {
        return None;
    }
    let mut typed = keystroke
        .key_char
        .as_deref()
        .unwrap_or(&keystroke.key)
        .chars();
    match (typed.next(), typed.next()) {
        (Some(digit), None) if digit.is_ascii_digit() => Some(digit),
        _ => None,
    }
}

/// What another window of the app shows while it is locked.
pub(in crate::ui) fn cover() -> AnyElement {
    div()
        .size_full()
        .occlude()
        .bg(solid("--background-base-lowest"))
        .font_family(ui_font())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(icon("access_lock", 24., "--icon-muted"))
        .child(
            div()
                .text_size(px(14.))
                .text_color(color("--text-muted"))
                .child(dc_intl::tr("gravecord is locked")),
        )
        .into_any_element()
}

fn boxes(entry: &Entry, waiting: bool) -> impl IntoElement {
    let typed = entry.digits.len();
    let idle = !entry.busy && !waiting;
    div()
        .flex()
        .gap(px(8.))
        .when(!idle, |row| row.opacity(0.5))
        .children((0..DIGITS).map(move |index| {
            div()
                .w(px(44.))
                .h(px(52.))
                .rounded(px(8.))
                .bg(color("--input-background-default"))
                .border_1()
                .border_color(color(if index == typed && idle {
                    "--input-border-active"
                } else {
                    "--input-border-default"
                }))
                .flex()
                .items_center()
                .justify_center()
                .when(index < typed, |cell| {
                    cell.child(
                        div()
                            .size(px(10.))
                            .rounded_full()
                            .bg(color("--text-strong")),
                    )
                })
        }))
}

impl Root {
    fn passcode_open(&mut self, purpose: Purpose, cx: &mut Context<Self>) {
        self.passcode.serial += 1;
        self.passcode.entry = Some(Entry {
            purpose,
            digits: Zeroizing::new(String::with_capacity(DIGITS)),
            busy: false,
            error: None,
            serial: self.passcode.serial,
        });
        self.passcode_tick(cx);
        cx.notify();
    }

    /// Milliseconds the open entry has to wait after wrong tries.
    fn passcode_wait(&self) -> u64 {
        self.passcode
            .entry
            .as_ref()
            .filter(|entry| entry.purpose.asks_for_the_pin())
            .and_then(|_| pin::record())
            .map_or(0, |record| record.wait_ms(pin::now_ms()))
    }

    /// Redraws the countdown each second while there is one.
    fn passcode_tick(&mut self, cx: &mut Context<Self>) {
        if self.passcode.ticking || self.passcode_wait() == 0 {
            return;
        }
        self.passcode.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this.update(cx, |this, cx| {
                    this.passcode.ticking = this.passcode_wait() > 0;
                    cx.notify();
                    this.passcode.ticking
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Asks for a new PIN, after the old one when there is one.
    pub(in crate::ui) fn passcode_set_pin(&mut self, cx: &mut Context<Self>) {
        let purpose = if has_pin() {
            Purpose::Old
        } else {
            Purpose::New
        };
        self.passcode_open(purpose, cx);
    }

    /// Locks the app (the title bar's button, /lock, the idle limit). Without a PIN it asks for one first.
    pub(in crate::ui) fn passcode_lock_now(&mut self, cx: &mut Context<Self>) {
        if locked() || settings().is_none() {
            return;
        }
        if !has_pin() {
            self.passcode_set_pin(cx);
            return;
        }
        set_locked(true);
        self.passcode.sign_out = false;
        self.passcode_open(Purpose::Unlock, cx);
        // What is open would keep listening behind the lock: menus, the quick switcher, a sign-in form with a web
        // view of its own, a shortcut being recorded, keys held for push to talk.
        self.quick_switcher = None;
        self.close_add_account();
        self.kb_stop_recording();
        self.voice_stop_recording();
        self.clips_stop_recording();
        self.kb_window_blur(cx);
        self.release_push_to_talk_on_blur();
        self.dismiss_transient_on_blur(cx);
        self.video_hub.borrow_mut().pause_all();
        // The web views sit above everything the window draws.
        self.web_frames_activation(false, cx);
        self.provider_player_hide();
        self.activity_host_hide();
        self.rest_captcha_show(false);
        self.notification_runtime.clear_all();
        self.notification_focus_changed(false, cx);
        self.overlay_sync(cx);
        cx.refresh_windows();
    }

    /// Checked with every idle sample (`running_games.rs`, every ten seconds).
    pub(in crate::ui) fn passcode_idle_check(
        &mut self,
        system_idle_ms: u64,
        cx: &mut Context<Self>,
    ) {
        if settings()
            .and_then(|settings| settings.idle_ms)
            .is_some_and(|limit| system_idle_ms >= limit)
            && !locked()
            && has_pin()
        {
            self.passcode_lock_now(cx);
        }
    }

    fn passcode_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        set_locked(false);
        self.passcode.entry = None;
        self.passcode.sign_out = false;
        self.rest_captcha_show(true);
        self.passcode_return_focus(window, cx);
        self.notification_focus_changed(window.is_window_active(), cx);
        self.overlay_sync(cx);
        self.rpc_touch(cx);
        cx.refresh_windows();
        let Some(held) = self.passcode.held.take() else {
            return;
        };
        // A start that was locked may still be connecting.
        cx.spawn(async move |this, cx| {
            for _ in 0..READY_TRIES {
                match this.update(cx, |this, _| this.ready_for_capture()) {
                    Ok(true) => break,
                    Ok(false) => cx.background_executor().timer(READY_POLL).await,
                    Err(_) => return,
                }
            }
            let _ = this.update(cx, |this, cx| match held {
                Held::Link(url) => {
                    this.open_deep_link(&url, cx);
                }
                Held::Update(update) => this.update(*update, cx),
            });
        })
        .detach();
    }

    /// The lock's own focus handle is not drawn any more: the keys go back to the app.
    fn passcode_return_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_reachable() && !self.composer_disabled() {
            self.focus_composer(window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// An update that would open a place in the app waits for the unlock; everything else goes on.
    pub(in crate::ui) fn passcode_hold(&mut self, update: Update) -> Option<Update> {
        if locked()
            && matches!(
                &update,
                Update::NotificationClicked(_)
                    | Update::OtherAccountClicked { .. }
                    | Update::Rpc(dc_rpc::Event::InviteBrowser { .. })
            )
        {
            self.passcode.held = Some(Held::Update(Box::new(update)));
            return None;
        }
        Some(update)
    }

    /// Keeps a link opened while the app is locked for the unlock. False while it is not locked.
    pub(crate) fn passcode_hold_link(&mut self, url: &str) -> bool {
        if locked() {
            self.passcode.held = Some(Held::Link(url.to_owned()));
        }
        locked()
    }

    fn passcode_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.passcode.entry = None;
        self.passcode_return_focus(window, cx);
        cx.notify();
    }

    /// Escape on an open PIN dialog. True when it closed one.
    pub(in crate::ui) fn passcode_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let open = self.passcode.entry.is_some();
        if open {
            self.passcode_close(window, cx);
        }
        open
    }

    fn passcode_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.passcode.sign_out {
            if keystroke.key == "escape" {
                self.passcode.sign_out = false;
                cx.notify();
            }
            return;
        }
        let waiting = self.passcode_wait() > 0;
        let Some(entry) = self.passcode.entry.as_mut().filter(|entry| !entry.busy) else {
            return;
        };
        if keystroke.key == "backspace" {
            entry.digits.pop();
        } else if let Some(digit) = digit(keystroke).filter(|_| !waiting) {
            entry.error = None;
            entry.digits.push(digit);
            if entry.digits.len() == DIGITS {
                self.passcode_submit(window, cx);
            }
        }
        cx.notify();
    }

    fn passcode_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.passcode.entry.as_mut() else {
            return;
        };
        let typed = std::mem::replace(
            &mut entry.digits,
            Zeroizing::new(String::with_capacity(DIGITS)),
        );
        match entry.purpose.clone() {
            Purpose::New => entry.purpose = Purpose::Repeat(typed),
            Purpose::Repeat(first) if *first != *typed => {
                entry.purpose = Purpose::New;
                entry.error = Some(dc_intl::tr("The two PINs were not the same. Choose one again."));
            }
            Purpose::Repeat(_) => {
                entry.busy = true;
                let serial = entry.serial;
                let hash = cx
                    .background_executor()
                    .spawn(async move { Record::new(&typed) });
                cx.spawn_in(window, async move |this, cx| {
                    let record = hash.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.passcode_chosen(serial, record, window, cx);
                    });
                })
                .detach();
            }
            Purpose::Unlock | Purpose::Old | Purpose::TurnOff(_) => {
                entry.busy = true;
                let serial = entry.serial;
                let record = pin::record();
                let check = cx.background_executor().spawn(async move {
                    // Without a record there is nothing left that the PIN protects.
                    record.is_none_or(|record| record.matches(&typed))
                });
                cx.spawn_in(window, async move |this, cx| {
                    let right = check.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.passcode_checked(serial, right, window, cx);
                    });
                })
                .detach();
            }
        }
    }

    fn passcode_chosen(
        &mut self,
        serial: u64,
        record: Option<Record>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.passcode.entry.as_ref().map(|entry| entry.serial) != Some(serial) {
            return;
        }
        self.passcode_close(window, cx);
        match record {
            Some(record) => {
                pin::keep(&record);
                self.put_app_toast(dc_intl::tr("PIN set").to_owned(), true, cx);
            }
            None => self.put_app_toast(dc_intl::tr("The PIN could not be set").to_owned(), false, cx),
        }
    }

    fn passcode_checked(
        &mut self,
        serial: u64,
        right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        pin::tried(right, pin::now_ms());
        let Some(entry) = self
            .passcode
            .entry
            .as_mut()
            .filter(|entry| entry.serial == serial)
        else {
            return;
        };
        if !right {
            entry.busy = false;
            entry.error = Some(dc_intl::tr("Wrong PIN"));
            self.passcode_tick(cx);
            cx.notify();
            return;
        }
        match entry.purpose.clone() {
            Purpose::Old => self.passcode_open(Purpose::New, cx),
            Purpose::TurnOff(what) => {
                pin::turn_off(what);
                self.passcode_close(window, cx);
            }
            Purpose::Unlock => self.passcode_unlock(window, cx),
            // Never checked against the kept PIN (`asks_for_the_pin`).
            Purpose::New | Purpose::Repeat(_) => {}
        }
    }

    /// Signing out is the way past a forgotten PIN: the PIN goes, and with it the login of every account this device
    /// keeps, so none of them can be reached without its password.
    fn passcode_sign_out(&mut self, cx: &mut Context<Self>) {
        self.forget_accounts(cx);
        self.better_folders_logout(cx);
        self.soundboard_logout();
        self.leave_for_logout(cx);
        self.passcode = State::default();
        pin::forget_pin();
        set_locked(false);
        cx.emit(super::super::logout::RootEvent::LogOut);
    }

    /// Once a frame while the app is not locked: a switch that waits for the PIN opens its dialog, and an open dialog
    /// has the keys.
    pub(in crate::ui) fn passcode_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(what) = pin::take_asked() {
            self.passcode_open(Purpose::TurnOff(what), cx);
        }
        if self.passcode.entry.is_some() {
            self.passcode_focus(window, cx);
        }
    }

    fn passcode_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        let focus = self
            .passcode
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if !focus.is_focused(window) {
            window.focus(&focus, cx);
        }
        focus
    }

    /// The boxes and the line under them.
    fn passcode_field(&self, entry: &Entry) -> AnyElement {
        let wait = self.passcode_wait();
        let line: SharedString = if wait > 0 {
            dc_intl::msg!("plugin.passcode-lock.too-many-wrong-tries-try-again", clock = clock(wait)).into()
        } else {
            entry.error.unwrap_or_default().into()
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .child(boxes(entry, wait > 0))
            .child(
                div()
                    .h(px(20.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(color("--text-feedback-critical"))
                    .child(line),
            )
            .into_any_element()
    }

    /// The whole window while the app is locked.
    pub(in crate::ui) fn passcode_lock_screen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let asking = self
            .passcode
            .entry
            .as_ref()
            .is_some_and(|entry| matches!(entry.purpose, Purpose::Unlock));
        if !asking {
            self.passcode_open(Purpose::Unlock, cx);
        }
        window.set_ui_zoom(self.zoom_factor(), cx);
        self.themes_sync_runtime(window, cx);
        #[cfg(target_os = "windows")]
        self.sync_glass_caption(window, cx);
        self.sync_window_title(window);
        self.sync_client_theme();
        let focus = self.passcode_focus(window, cx);
        let body = if self.passcode.sign_out {
            self.passcode_sign_out_card(cx)
        } else {
            self.passcode_lock_card(cx)
        };
        div()
            .id("passcode-lock")
            .track_focus(&focus)
            .occlude()
            .size_full()
            .flex()
            .flex_col()
            .font_family(ui_font())
            .text_size(px(16.))
            .line_height(px(22.))
            .text_color(color("--text-default"))
            .bg(solid("--background-base-lowest"))
            // The window's own keys still mute, deafen and hold push to talk in a call.
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                this.voice_mouse(event.button, true, cx);
            }))
            .capture_any_mouse_up(cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                this.voice_mouse(event.button, false, cx);
            }))
            .capture_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, cx| {
                this.voice_key_up(&event.keystroke, cx);
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _, cx| {
                    this.voice_modifiers(event.modifiers, cx);
                },
            ))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if !event.is_held {
                    this.voice_key_down(&event.keystroke, cx);
                }
                this.passcode_key(&event.keystroke, window, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_none()
                    .h(px(top_bar_height()))
                    .w_full()
                    .flex()
                    .justify_end()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(window_controls()),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .pb(px(top_bar_height()))
                    .child(body),
            )
            // Ends the web views' record of the frame: none of their boxes was painted, so each is hidden.
            .child(self.web_frames.sweep(cx.entity_id()))
    }

    fn passcode_lock_card(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(64.))
                    .mb(px(8.))
                    .rounded_full()
                    .bg(solid("--background-surface-high"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("access_lock", 28., "--icon-default")),
            )
            .child(
                div()
                    .text_size(px(24.))
                    .line_height(px(30.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::tr("gravecord is locked")),
            )
            .child(
                div()
                    .mb(px(16.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("Type your 6 digit PIN")),
            )
            .children(
                self.passcode
                    .entry
                    .as_ref()
                    .map(|entry| self.passcode_field(entry)),
            )
            .child(
                div()
                    .id("passcode-forgot")
                    .mt(px(8.))
                    .text_size(px(14.))
                    .text_color(color("--text-link"))
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(dc_intl::tr("Forgot your PIN?"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.passcode.sign_out = true;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn passcode_sign_out_card(&self, cx: &mut Context<Self>) -> AnyElement {
        plugin_modal::shell("passcode-sign-out", 440.)
            .child(plugin_modal::header(
                dc_intl::tr("Sign out to remove the PIN?"),
                None,
                cx.listener(|this, _, _, cx| {
                    this.passcode.sign_out = false;
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .px(px(20.))
                    .pb(px(20.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(
                        dc_intl::tr("A forgotten PIN cannot be shown or reset. Signing out removes it, together with every account saved in gravecord on this PC. You then sign in again as usual. A running call ends."),
                    ),
            )
            .child(plugin_modal::footer(vec![
                plugin_modal::secondary_button(
                    "passcode-stay",
                    dc_intl::tr("Cancel"),
                    cx.listener(|this, _, _, cx| {
                        this.passcode.sign_out = false;
                        cx.notify();
                    }),
                ),
                div()
                    .id("passcode-leave")
                    .h(px(34.))
                    .px(px(16.))
                    .rounded(px(6.))
                    .bg(color("--control-critical-primary-background-default"))
                    .hover(|style| {
                        style.bg(color("--control-critical-primary-background-hover"))
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--white"))
                    .child(dc_intl::tr("Sign Out"))
                    .on_click(cx.listener(|this, _, _, cx| this.passcode_sign_out(cx)))
                    .into_any_element(),
            ]))
            .into_any_element()
    }

    /// The dialog that sets, changes or asks for the PIN over the app.
    pub(in crate::ui) fn passcode_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entry = self.passcode.entry.as_ref()?;
        let focus = self.passcode.focus.as_ref()?;
        let (title, line) = match &entry.purpose {
            Purpose::Unlock => return None,
            Purpose::Old => (dc_intl::tr("Change PIN"), dc_intl::tr("Type your current PIN.")),
            Purpose::New => (dc_intl::tr("Set PIN"), dc_intl::tr("Choose 6 digits.")),
            Purpose::Repeat(_) => (dc_intl::tr("Set PIN"), dc_intl::tr("Type the same 6 digits again.")),
            Purpose::TurnOff(TurnOff { plugin: true, .. }) => (
                dc_intl::tr("Turn off PasscodeLock"),
                dc_intl::tr("Type your PIN to turn the lock off. The PIN is removed."),
            ),
            Purpose::TurnOff(_) => (
                dc_intl::tr("Turn off all plugins"),
                dc_intl::tr("Type your PIN to turn the plugins off, the lock with them."),
            ),
        };
        let card = plugin_modal::shell("passcode-dialog", 400.)
            .track_focus(focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.passcode_key(&event.keystroke, window, cx);
                cx.stop_propagation();
            }))
            .child(plugin_modal::header(
                title,
                Some(line.to_owned()),
                cx.listener(|this, _, window, cx| this.passcode_close(window, cx)),
            ))
            .child(
                div()
                    .px(px(20.))
                    .pt(px(8.))
                    .pb(px(16.))
                    .child(self.passcode_field(entry)),
            );
        Some(plugin_modal::backdrop(
            "passcode-dialog-backdrop",
            card,
            cx.listener(|this, _, window, cx| this.passcode_close(window, cx)),
        ))
    }

    /// The lock button in the title bar, before the inbox.
    pub(in crate::ui) fn passcode_lock_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        settings()?;
        let button = self
            .title_stop(
                bar_button("passcode", "access_lock", false),
                "passcode",
                6.,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.passcode_lock_now(cx)));
        Some(
            self.with_tip(
                "title-passcode",
                Tip::text(dc_intl::tr("Lock gravecord"), Side::Bottom),
                button,
                cx,
            )
            .occlude()
            .mr(px(12.))
            .into_any_element(),
        )
    }

    /// The plugin's own section on its card: the PIN's buttons.
    pub(in crate::ui) fn passcode_lock_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let set = has_pin();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(color("--text-muted"))
                    .child(if set {
                        dc_intl::tr("A PIN is set. Turning the plugin off asks for it.")
                    } else {
                        dc_intl::tr("No PIN is set, so nothing locks yet.")
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(
                        super::action_chip(
                            "passcode-set",
                            if set { dc_intl::tr("Change PIN") } else { dc_intl::tr("Set PIN") },
                            !set,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.passcode_set_pin(cx))),
                    )
                    .when(set && settings().is_some(), |row| {
                        row.child(
                            super::action_chip("passcode-lock-now", dc_intl::tr("Lock Now"), true, false)
                                .on_click(cx.listener(|this, _, _, cx| this.passcode_lock_now(cx))),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Capture harness: `passcode set <pin>` keeps a PIN without the dialog, `passcode lock` locks, `passcode dialog`
    /// opens the dialog that sets one, `passcode sign-out` the question on the lock screen.
    #[cfg(feature = "capture")]
    pub(crate) fn script_passcode(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["set", digits] => match Record::new(digits) {
                Some(record) => pin::keep(&record),
                None => return "passcode: a PIN is 6 digits".to_owned(),
            },
            ["lock"] => self.passcode_lock_now(cx),
            ["dialog"] => self.passcode_set_pin(cx),
            ["sign-out"] => self.passcode.sign_out = true,
            _ => return "usage: passcode set <pin>|lock|dialog|sign-out".to_owned(),
        }
        cx.notify();
        format!("passcode: pin={} locked={}", has_pin(), locked())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_plugin_starts_off_and_its_idle_lock_too() {
        let mut state = crate::plugins::State::default();
        assert_eq!(read_in(&state), None);
        state.set_enabled(ID, true);
        assert_eq!(
            read_in(&state),
            Some(Settings {
                lock_on_start: true,
                idle_ms: None
            })
        );
        state.set_value(ID, "lockOnStart", &json!(false));
        state.set_value(ID, "idleMinutes", &json!(15));
        assert_eq!(
            read_in(&state),
            Some(Settings {
                lock_on_start: false,
                idle_ms: Some(900_000)
            })
        );
    }

    #[test]
    fn a_start_locks_only_with_the_plugin_on_and_a_pin_set() {
        let _held = pin::test_lock();
        pin::forget_pin();
        lock_at_start();
        assert!(!locked());
        pin::keep(&Record::new("482915").unwrap());
        lock_at_start();
        assert!(!locked(), "the plugin is off");
        crate::plugins::update(|state| state.set_enabled(ID, true));
        lock_at_start();
        assert!(locked());
        set_locked(false);
        // Without Lock on Start only an app that ended locked starts locked.
        crate::plugins::update(|state| {
            state.set_value(ID, "lockOnStart", &json!(false));
        });
        lock_at_start();
        assert!(!locked());
        let mut ended_locked = pin::record().unwrap();
        set_locked(true);
        assert_ne!(pin::record().unwrap(), ended_locked);
        ended_locked.locked = true;
        assert_eq!(pin::record().unwrap(), ended_locked);
        set_locked(false);
        pin::keep(&ended_locked);
        lock_at_start();
        assert!(locked());
        set_locked(false);
        crate::plugins::update(|state| {
            state.set_value(ID, "lockOnStart", &json!(true));
        });
        pin::turn_off(TurnOff {
            master: false,
            plugin: true,
        });
    }

    #[test]
    fn a_key_types_a_digit_or_nothing() {
        let key = |text: &'static str| digit(&Keystroke::parse(text).unwrap());
        assert_eq!(key("7"), Some('7'));
        assert_eq!(key("a"), None);
        assert_eq!(key("ctrl-1"), None);
        assert_eq!(key("enter"), None);
        // The top row of a French keyboard: the key is named by its letter, Shift types the digit.
        let shifted = Keystroke {
            key: "&".to_owned(),
            key_char: Some("1".to_owned()),
            ..Keystroke::default()
        };
        assert_eq!(digit(&shifted), Some('1'));
    }

    #[test]
    fn the_countdown_reads_as_minutes_and_seconds() {
        assert_eq!(clock(30_000), "0:30");
        assert_eq!(clock(1), "0:01");
        assert_eq!(clock(899_001), "15:00");
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;
    use gpui::{Entity, VisualTestContext};
    use serde_json::json;

    const PIN: &str = "482915";
    const OPEN: u64 = 41;
    const OTHER: u64 = 42;

    /// A signed-in main view on a DM. The plugins' state is shared by the test threads, so one test holds it at a time.
    fn with_root(test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let _held = pin::test_lock();
                // As installed, whatever a test before this one left.
                pin::turn_off(TurnOff {
                    master: false,
                    plugin: true,
                });
                crate::plugins::update(|state| {
                    state.set_value(ID, "idleMinutes", &json!(0));
                });
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, _| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "1", "username": "me"},
                            "users": [{"id": "4", "username": "a"}, {"id": "5", "username": "b"}],
                            "private_channels": [
                                {"id": "41", "type": 1, "recipients": [{"id": "4", "username": "a"}]},
                                {"id": "42", "type": 1, "recipients": [{"id": "5", "username": "b"}]}
                            ]
                        }),
                    );
                    root.ready = true;
                    root.select_home(Some(OPEN));
                });
                cx.run_until_parked();
                test(&root, cx);
                set_locked(false);
                pin::turn_off(TurnOff {
                    master: false,
                    plugin: true,
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn turn_on_with_a_pin() {
        crate::plugins::update(|state| state.set_enabled(ID, true));
        pin::keep(&Record::new(PIN).unwrap());
    }

    fn type_digits(digits: &str, cx: &mut VisualTestContext) {
        for digit in digits.chars() {
            cx.simulate_keystrokes(&digit.to_string());
        }
        cx.run_until_parked();
    }

    #[test]
    fn nothing_opens_while_locked_and_the_pin_opens_what_was_asked_for() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            root.update(cx, |root, cx| root.passcode_lock_now(cx));
            cx.run_until_parked();
            assert!(locked());

            let place = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    (
                        root.channel,
                        root.settings.is_some(),
                        root.quick_switcher.is_some(),
                    )
                })
            };
            let before = (Some(OPEN), false, false);
            assert_eq!(place(cx), before);
            root.update(cx, |root, cx| {
                root.update(Update::NotificationClicked(OTHER), cx);
                root.tray_action(crate::tray::Action::VoiceSettings, cx);
                root.open_deep_link("discord://-/channels/@me/42", cx);
            });
            for keys in ["ctrl-k", "ctrl-,", "ctrl-tab", "ctrl-2", "alt-down", "escape"] {
                cx.simulate_keystrokes(keys);
            }
            cx.simulate_input("hello");
            cx.run_until_parked();
            assert_eq!(place(cx), before);
            let typed = cx.update(|_, cx| root.read(cx).composer.read(cx).text().to_owned());
            assert_eq!(typed, "");

            type_digits("111111", cx);
            assert!(locked());
            type_digits(PIN, cx);
            assert!(!locked());
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            assert_eq!(root.read_with(cx, |root, _| root.channel), Some(OTHER));
        });
    }

    #[test]
    fn a_message_that_arrives_while_locked_is_not_read() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            root.update(cx, |root, cx| root.passcode_lock_now(cx));
            root.update(cx, |root, cx| {
                // The window has the focus: the lock alone keeps the open chat from being read.
                root.notification_focus_changed(true, cx);
                root.sample_message_focus(true, true);
                assert!(!root.notification_focused);
                root.update(
                    Update::Dispatch {
                        name: "MESSAGE_CREATE".into(),
                        data: json!({
                            "id": "1400000000000000000", "channel_id": "41",
                            "author": {"id": "4", "username": "a"}, "content": "hello",
                            "timestamp": "2026-11-01T12:00:00Z", "type": 0
                        }),
                    },
                    cx,
                );
                assert_eq!(root.stores.read_states.acked(OPEN, 0), 0);
            });
        });
    }

    /// The stores of the kept screen are filled before the window exists: a locked start still reads and opens
    /// nothing of it, and the PIN shows it, not yet live.
    #[test]
    fn a_locked_start_keeps_the_kept_screen_behind_the_lock() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            lock_at_start();
            assert!(locked());
            let ready = json!({
                "user": {"id": "1", "username": "me"},
                "users": [{"id": "4", "username": "a"}],
                "private_channels": [
                    {"id": "41", "type": 1, "last_message_id": "1400000000000000000",
                     "recipients": [{"id": "4", "username": "a"}]}
                ]
            });
            let page = json!([{
                "id": "1400000000000000000", "channel_id": "41",
                "author": {"id": "4", "username": "a"}, "content": "hello",
                "timestamp": "2026-11-01T12:00:00Z", "type": 0
            }]);
            root.update(cx, |root, cx| {
                root.stores = crate::ui::start_cache::new_stores();
                let kept = crate::ui::start_cache::kept_by(1, &ready, Some((OPEN, page)));
                root.apply_cache(kept, cx);
            });
            for keys in ["ctrl-k", "ctrl-,", "escape"] {
                cx.simulate_keystrokes(keys);
            }
            cx.simulate_input("hello");
            cx.run_until_parked();
            assert!(locked());
            root.read_with(cx, |root, _| {
                assert!(root.quick_switcher.is_none() && root.settings.is_none());
                assert_eq!(root.stores.read_states.acked(OPEN, 0), 0);
            });
            let typed = cx.update(|_, cx| root.read(cx).composer.read(cx).text().to_owned());
            assert_eq!(typed, "");

            type_digits(PIN, cx);
            assert!(!locked());
            root.read_with(cx, |root, _| {
                assert!(root.stores.private_channels.iter().any(|dm| dm.id == OPEN));
                assert!(!root.live_ready());
            });
        });
    }

    #[test]
    fn five_wrong_pins_make_even_the_right_one_wait() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            root.update(cx, |root, cx| root.passcode_lock_now(cx));
            cx.run_until_parked();
            for _ in 0..5 {
                type_digits("000000", cx);
            }
            assert!(root.read_with(cx, |root, _| root.passcode_wait()) > 0);
            type_digits(PIN, cx);
            assert!(locked());
        });
    }

    #[test]
    fn turning_the_plugin_off_and_changing_the_pin_ask_for_it() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            let is_on = || crate::plugins::with(|state| state.enabled(ID));
            crate::plugins::update(|state| state.set_enabled(ID, false));
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            type_digits("000000", cx);
            assert!(is_on());
            assert_eq!(
                root.read_with(cx, |root, _| root.passcode.entry.as_ref().unwrap().error),
                Some("Wrong PIN")
            );
            cx.simulate_keystrokes("escape");
            assert!(root.read_with(cx, |root, _| root.passcode.entry.is_none()));
            assert!(is_on());

            root.update(cx, |root, cx| root.passcode_set_pin(cx));
            cx.run_until_parked();
            type_digits(PIN, cx);
            type_digits("135790", cx);
            type_digits("135791", cx);
            assert!(pin::record().unwrap().matches(PIN), "the two did not match");
            type_digits("135790", cx);
            type_digits("135790", cx);
            assert!(pin::record().unwrap().matches("135790"));

            crate::plugins::update(|state| state.set_enabled(ID, false));
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            type_digits("135790", cx);
            assert!(!is_on());
            assert!(!has_pin());
        });
    }

    #[test]
    fn the_app_locks_after_the_idle_minutes_and_only_then() {
        with_root(|root, cx| {
            turn_on_with_a_pin();
            root.update(cx, |root, cx| root.passcode_idle_check(u64::MAX, cx));
            assert!(!locked(), "idle locking starts off");
            crate::plugins::update(|state| {
                state.set_value(ID, "idleMinutes", &json!(5));
            });
            root.update(cx, |root, cx| root.passcode_idle_check(299_000, cx));
            assert!(!locked());
            root.update(cx, |root, cx| root.passcode_idle_check(300_000, cx));
            assert!(locked());
        });
    }

    #[test]
    fn with_the_plugin_off_nothing_is_added_and_nothing_locks() {
        with_root(|root, cx| {
            pin::keep(&Record::new(PIN).unwrap());
            root.update(cx, |root, cx| {
                assert!(root.passcode_lock_button(cx).is_none());
                assert!(root.plugin_commands().iter().all(|cmd| cmd.name != "lock"));
                root.passcode_lock_now(cx);
                root.passcode_idle_check(u64::MAX, cx);
                assert!(root.passcode.entry.is_none());
                assert!(!root.passcode_hold_link("discord://-/channels/@me/42"));
                assert!(
                    root.passcode_hold(Update::NotificationClicked(OTHER))
                        .is_some()
                );
            });
            lock_at_start();
            assert!(!locked());
            crate::plugins::update(|state| state.set_enabled(ID, true));
            root.update(cx, |root, cx| {
                assert!(root.passcode_lock_button(cx).is_some());
                assert!(root.plugin_commands().iter().any(|cmd| cmd.name == "lock"));
            });
        });
    }
}
