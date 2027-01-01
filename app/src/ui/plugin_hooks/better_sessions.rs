//! BetterSessions (`src/plugins/betterSessions/index.tsx`, GPL-3.0-or-later): the Logged-in Devices page names each
//! device by its own name or "<os> · <platform>", with a NEW badge until the settings close, a Rename button, a tile in
//! the system's colour with the app's badge, and the exact time in a tip. A session not seen before is told in a
//! notification that stays, looked for once at the start and every `checkInterval` minutes with `backgroundCheck`.

use dc_state::local_time::ToLocal as _;
use super::super::settings::client_theme;
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color, editor_style, icon, modal};
use super::plugin_notifications::{Action, Notification};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::plugins::State;
use crate::plugins::better_sessions::{
    SessionStoreData, default_session_name, display_session_name, note_new_sessions, os_accent_rgb,
    platform_icon, sessions_seen,
};
use dc_state::Id;
use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, div, prelude::*, px,
    rgba,
};
use serde_json::Value;
use std::cell::RefCell;
use std::time::{Duration, Instant};

type Known = std::collections::BTreeMap<String, crate::plugins::better_sessions::SavedSession>;

const ID: &str = "BetterSessions";
const STORAGE_KEY: &str = "plugin-better-sessions-data";
const POLL_KEY: &str = "plugin-better-sessions-poll";

struct RenameDialog {
    account: String,
    hash: String,
    editor: Entity<Editor>,
    _sub: Subscription,
}

#[derive(Default)]
struct HookState {
    loaded: bool,
    data: SessionStoreData,
    /// The account last asked about, and when.
    last_poll: Option<(Id, Instant)>,
    rename: Option<RenameDialog>,
}

thread_local! {
    static STATE: RefCell<HookState> = RefCell::new(HookState::default());
}

pub(super) fn is_open() -> bool {
    STATE.with_borrow(|state| state.rename.is_some())
}

fn read_in(state: &State) -> Option<(bool, u64)> {
    if !state.is_on(ID) {
        return None;
    }
    let bg = state
        .value(ID, "backgroundCheck")
        .as_bool()
        .unwrap_or(false);
    let interval = state
        .value(ID, "checkInterval")
        .as_f64()
        .unwrap_or(20.0)
        .clamp(1.0, 1440.0) as u64;
    Some((bg, interval))
}

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(read_in).is_some()
}

fn ensure_loaded(st: &mut HookState) {
    if st.loaded {
        return;
    }
    st.loaded = true;
    if let Some(saved) = crate::storage::get(STORAGE_KEY)
        .and_then(|v| serde_json::from_value::<SessionStoreData>(v).ok())
    {
        st.data = saved;
    }
}

fn persist(data: &SessionStoreData) {
    if let Ok(val) = serde_json::to_value(data) {
        crate::storage::set(STORAGE_KEY, val);
    }
}

pub(in crate::ui) fn close_rename() -> bool {
    STATE.with(|c| c.borrow_mut().rename.take().is_some())
}

/// The list is drawn often: only a change is written.
fn change(account: String, change: impl FnOnce(&mut Known)) {
    STATE.with_borrow_mut(|st| {
        ensure_loaded(st);
        let known = st.data.by_account.entry(account).or_default();
        let before = known.clone();
        change(known);
        if *known != before {
            persist(&st.data);
        }
    });
}

fn hashes_of(list: &[Value]) -> Vec<String> {
    list.iter()
        .filter_map(|session| session["id_hash"].as_str())
        .map(str::to_owned)
        .collect()
}

/// The notification's text of a new session.
fn new_session_text(session: &Value) -> String {
    let info = |key: &str| session["client_info"][key].as_str().unwrap_or_default();
    dc_intl::msg!(
        "plugin.better-sessions.new",
        os = info("os"),
        platform = info("platform"),
        location = info("location")
    )
}

/// `toLocaleString()` of an ISO time.
fn exact_time(raw: &str) -> Option<String> {
    let time = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    Some(
        time.to_local()
            .format("%-m/%-d/%Y, %-I:%M:%S %p")
            .to_string(),
    )
}

/// `renderIcon`: the device on a 48px tile in the system's colour, the app's 20px badge cut into its corner.
pub(in crate::ui) fn device_tile(os: &str, platform: &str, mobile: bool) -> Option<AnyElement> {
    if !on() {
        return None;
    }
    let glyph = if mobile {
        "safety_phone"
    } else {
        "golive_tab_screen"
    };
    let mut tile = div()
        .size(px(48.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .child(icon(glyph, 24., "--text-default"));
    if let Some(rgb) = os_accent_rgb(os) {
        tile = tile.bg(rgba((rgb << 8) | 0xff));
    }
    let badge = div()
        .absolute()
        .right(px(-4.))
        .bottom(px(-4.))
        .size(px(28.))
        .rounded_full()
        .bg(client_theme::solid("--background-base-low"))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(20.))
                .rounded_full()
                .bg(color("--interactive-icon-default"))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(platform_icon(platform), 14., "--background-base-lower")),
        );
    Some(
        div()
            .relative()
            .flex_none()
            .size(px(48.))
            .child(tile)
            .child(badge)
            .into_any_element(),
    )
}

impl Root {
    fn better_sessions_account(&self) -> Option<Id> {
        self.stores.current_user.as_ref().map(|user| user.id)
    }

    /// The settings closed: the sessions listed there have been seen.
    pub(in crate::ui) fn better_sessions_settings_closed(&self) {
        if !on() {
            return;
        }
        let (Some(account), Some(list)) = (
            self.better_sessions_account(),
            self.fetched
                .get("sessions")
                .and_then(|body| body["user_sessions"].as_array()),
        ) else {
            return;
        };
        let hashes = hashes_of(list);
        change(account.to_string(), |known| sessions_seen(known, &hashes));
    }

    /// `start`: one check for the account, then one every `checkInterval` minutes with `backgroundCheck`.
    pub(in crate::ui) fn better_sessions_poll_tick(&mut self) {
        let settings = if crate::plugins::bypassed() {
            None
        } else {
            crate::plugins::with(read_in)
        };
        let Some((background, minutes)) = settings else {
            STATE.with_borrow_mut(|st| st.last_poll = None);
            return;
        };
        let Some(account) = self.better_sessions_account() else {
            return;
        };
        let interval = Duration::from_secs(minutes * 60);
        let due = STATE.with_borrow_mut(|st| {
            let due = match st.last_poll {
                Some((polled, at)) if polled == account => background && at.elapsed() >= interval,
                _ => true,
            };
            if due {
                st.last_poll = Some((account, Instant::now()));
            }
            due
        });
        if due {
            let _ = self.requests.send(Request::Fetch {
                key: POLL_KEY.to_owned(),
                route: "/auth/sessions".to_owned(),
            });
        }
    }

    /// `checkNewSessions`' answer: a notification for each session not known yet.
    pub(in crate::ui) fn better_sessions_answered(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if key != POLL_KEY {
            return false;
        }
        let (true, Some(account), Some(list)) = (
            on(),
            self.better_sessions_account(),
            body["user_sessions"].as_array(),
        ) else {
            return true;
        };
        let mut found = Vec::new();
        change(account.to_string(), |known| {
            found = note_new_sessions(known, &hashes_of(list));
        });
        let focused = self.notification_focused;
        for session in list {
            if !session["id_hash"]
                .as_str()
                .is_some_and(|hash| found.iter().any(|new| new == hash))
            {
                continue;
            }
            self.plugin_notify(
                Notification {
                    title: ID.to_owned(),
                    body: new_session_text(session),
                    icon: None,
                    action: Action::OpenDevices,
                },
                focused,
                cx,
            );
        }
        true
    }

    /// `renderName`: the name, NEW for a session not seen before, and Rename.
    pub(in crate::ui) fn better_sessions_name(
        &self,
        hash: &str,
        os: &str,
        platform: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() {
            return None;
        }
        let account = self.better_sessions_account()?.to_string();
        let saved = STATE.with_borrow_mut(|st| {
            ensure_loaded(st);
            st.data.by_account.get(&account)?.get(hash).cloned()
        });
        let new = saved.as_ref().is_none_or(|saved| saved.is_new);
        let name = display_session_name(saved.as_ref().map(|saved| saved.name.as_str()), os, platform);
        // `size="min"` and `size="xs"` of the mod's `Button`.
        let button = |kind: &str| {
            div()
                .flex_none()
                .rounded(px(8.))
                .border_1()
                .border_color(color(&format!("--control-{kind}-border-default")))
                .bg(color(&format!("--control-{kind}-background-default")))
                .text_color(color(&format!("--control-{kind}-text-default")))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight(400.))
        };
        let (hash, os, platform) = (hash.to_owned(), os.to_owned(), platform.to_owned());
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(name),
                )
                .children(new.then(|| button("critical-primary").px(px(4.)).py(px(1.)).child(dc_intl::tr("NEW"))))
                .child(
                    button("secondary")
                        .id(SharedString::from(format!("better-session-rename-{hash}")))
                        .min_w(px(60.))
                        .px(px(7.))
                        .py(px(2.))
                        .flex()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(color("--control-secondary-background-hover"))
                                .border_color(color("--control-secondary-border-hover"))
                                .text_color(color("--control-secondary-text-hover"))
                        })
                        .child(dc_intl::tr("Rename"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_better_session_rename(hash.clone(), &os, &platform, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// `renderDescription`: the place, and how long ago with the exact time in a tip.
    pub(in crate::ui) fn better_sessions_description(
        &self,
        hash: &str,
        place: &str,
        used: &str,
        raw_time: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() || used.is_empty() {
            return None;
        }
        let exact = exact_time(raw_time)?;
        let time = self.with_tip(
            format!("session-time-{hash}"),
            Tip::body(Body::Text(exact.into()), Side::Top),
            div().child(used.to_owned()),
            cx,
        );
        Some(
            div()
                .flex()
                .gap(px(4.))
                .child(place.to_owned())
                .child("\u{b7}")
                .child(time)
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn open_better_session_rename(
        &mut self,
        hash: String,
        os: &str,
        platform: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.stores.current_user.as_ref().map(|u| u.id.to_string()) else {
            return;
        };
        let default_name = default_session_name(os, platform);
        let current = STATE.with(|c| {
            let mut st = c.borrow_mut();
            ensure_loaded(&mut st);
            st.data
                .by_account
                .get(&account)
                .and_then(|m| m.get(&hash))
                .map(|s| s.name.clone())
                .unwrap_or_default()
        });
        let editor = cx.new(|cx| {
            let mut ed = Editor::new(editor_style(), cx);
            ed.set_keeps_text(true);
            ed.set_single_line(true);
            ed.set_text(&current);
            ed.set_placeholder(default_name);
            ed
        });
        let sub = cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Submit(_)) {
                this.save_better_session_rename(cx);
            } else if matches!(event, EditorEvent::Cancel) {
                close_rename();
                cx.notify();
            }
        });
        STATE.with(|c| {
            c.borrow_mut().rename = Some(RenameDialog {
                account,
                hash,
                editor,
                _sub: sub,
            });
        });
        cx.notify();
    }

    fn save_better_session_rename(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = STATE.with_borrow_mut(|st| st.rename.take()) else {
            return;
        };
        let name = dialog.editor.read(cx).text().trim().to_owned();
        change(dialog.account, |known| {
            let session = known.entry(dialog.hash).or_default();
            session.name = name;
            session.is_new = false;
        });
        cx.notify();
    }

    /// `RenameModal`.
    pub(in crate::ui) fn better_sessions_modal(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor =
            STATE.with_borrow(|st| st.rename.as_ref().map(|dialog| dialog.editor.clone()))?;
        let reset = editor.clone();
        let body = div()
            .flex()
            .flex_col()
            .items_start()
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::tr("New device name")),
            )
            .child(
                div()
                    .w_full()
                    .mb(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(color("--input-background-default"))
                    .border_1()
                    .border_color(color("--input-border-default"))
                    .child(editor),
            )
            .child(
                div()
                    .id("better-sessions-reset")
                    .pl(px(1.))
                    .opacity(0.6)
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-brand"))
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        reset.update(cx, |editor, cx| {
                            editor.set_text("");
                            cx.notify();
                        });
                    }))
                    .child(dc_intl::tr("Reset Name")),
            )
            .into_any_element();
        let close = |_: &mut Root, _: &mut gpui::Window, cx: &mut Context<Root>| {
            close_rename();
            cx.notify();
        };
        Some(modal::render_over_layers(
            modal::Spec {
                id: "better-sessions-rename",
                title: dc_intl::tr("Rename").into(),
                subtitle: None,
                body: Some(body),
                buttons: vec![
                    modal::button(
                        "better-sessions-cancel",
                        dc_intl::tr("Cancel"),
                        modal::Tone::Secondary,
                        close,
                    ),
                    modal::button(
                        "better-sessions-save",
                        dc_intl::tr("Save"),
                        modal::Tone::Primary,
                        |this, _, cx| this.save_better_session_rename(cx),
                    ),
                ],
                close: Box::new(close),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_all_settings() {
        let mut state = State::default();
        assert!(read_in(&state).is_none());
        state.set_enabled(ID, true);
        assert_eq!(read_in(&state), Some((false, 20)));
    }

    #[test]
    fn a_new_session_reads_as_the_original_writes_it() {
        let session = serde_json::json!({"id_hash": "h", "client_info": {
            "os": "Linux", "platform": "Firefox", "location": "Rome, Italy"
        }});
        assert_eq!(
            new_session_text(&session),
            "New session:\nLinux \u{b7} Firefox \u{b7} Rome, Italy"
        );
        assert_eq!(exact_time(""), None);
    }

    #[cfg(feature = "capture")]
    #[test]
    fn a_session_is_new_until_the_settings_close() {
        super::super::test_root::run(ID, |root, cx| {
            let list = |hashes: &[&str]| {
                serde_json::json!({"user_sessions": hashes.iter().map(|hash| serde_json::json!({
                    "id_hash": hash, "client_info": {"os": "Linux", "platform": "Firefox"}
                })).collect::<Vec<_>>()})
            };
            let me = super::super::test_root::ME.to_string();
            root.notification_focused = true;
            let new = |hash: &str| {
                STATE.with_borrow(|st| st.data.by_account[&me].get(hash).map(|saved| saved.is_new))
            };
            assert!(root.better_sessions_answered(POLL_KEY, &list(&["a"]), cx));
            assert!(root.better_sessions_answered(POLL_KEY, &list(&["a", "b"]), cx));
            assert_eq!((new("a"), new("b")), (Some(false), Some(true)));
            // Drawing the list changes nothing; closing the settings does.
            assert!(root.better_sessions_name("b", "Linux", "Firefox", cx).is_some());
            assert_eq!(new("b"), Some(true));
            root.fetched.insert("sessions".to_owned(), list(&["b", "c"]));
            root.better_sessions_settings_closed();
            assert_eq!(
                (new("a"), new("b"), new("c")),
                (None, Some(false), Some(false))
            );
        });
    }
}
