//! LastOnline (the user plugin LastOnlineTracker by k1ng0p, `https://github.com/k1ng0p/LastOnlineTracker`, GPL-3.0):
//! under the name of someone offline, in the member list and the DM list, when they were last seen online ("Active
//! 39m ago"), with the full date and time in a tooltip. Not part of the pinned client.
//!
//! The times are those of `dc_state::last_online`: people seen going offline while the app runs, in memory only. The
//! original's option to keep them on disk is not here.

use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color, presence, regions, settings::prefs, timestamps};
use crate::plugins::State;
use chrono::{DateTime, Local};
use dc_state::{Id, User};
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled};
use std::time::Duration;

const ID: &str = "LastOnline";
/// How often the minutes of the lines on screen are drawn again.
const TICK: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    label: &'static str,
    exact: bool,
}

impl Settings {
    fn read(state: &State) -> Option<Self> {
        if !state.is_on(ID) {
            return None;
        }
        Some(Self {
            label: match state.value(ID, "label").as_str() {
                Some("Last seen") => dc_intl::tr("Last seen"),
                Some("Online") => dc_intl::tr("Online"),
                _ => dc_intl::t("word.active"),
            },
            exact: state.value(ID, "timeFormat").as_str() == Some("exact"),
        })
    }

    /// The line for someone last seen online at `at`.
    fn text(self, at: DateTime<Local>, now: DateTime<Local>) -> String {
        let label = self.label;
        if self.exact {
            let time = prefs::clock(&at);
            return if at.date_naive() == now.date_naive() {
                dc_intl::msg!("plugin.last-online.at", label = label, time = time)
            } else {
                dc_intl::msg!(
                    "plugin.last-online.day-at",
                    label = label,
                    day = super::super::timestamps::date_words(at.date_naive(), "MMMd"),
                    time = time
                )
            };
        }
        match (now - at).num_minutes() {
            ..1 => dc_intl::msg!("plugin.last-online.just-now", label = label),
            minutes @ 1..60 => {
                dc_intl::msg!("plugin.last-online.minutes", label = label, count = minutes)
            }
            minutes @ 60..1440 => {
                dc_intl::msg!("plugin.last-online.hours", label = label, count = minutes / 60)
            }
            minutes => {
                dc_intl::msg!("plugin.last-online.days", label = label, count = minutes / 1440)
            }
        }
    }
}

/// Callback of `dc_state::last_online::LastOnline::wanted`.
pub(in crate::ui) fn wanted() -> bool {
    crate::plugins::on(ID)
}

/// The lists that show the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum List {
    Members,
    /// A group DM's member list, which the main view draws itself.
    GroupMembers,
    DirectMessages,
}

impl List {
    fn region(self) -> Option<regions::Kind> {
        match self {
            Self::Members => Some(regions::Kind::Members),
            Self::GroupMembers => None,
            Self::DirectMessages => Some(regions::Kind::Sidebar),
        }
    }
}

thread_local! {
    /// The regions (`regions::reader_bit`) that are drawn again at the end of the running minute.
    static TICKING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl Root {
    /// The line's settings and time, for someone shown as `status` whose row has no line of its own.
    fn last_online_of(
        &self,
        user: Id,
        status: &str,
        has_line: bool,
    ) -> Option<(Settings, DateTime<Local>)> {
        if !self.shows_presence(user) {
            return None;
        }
        if has_line || !matches!(status, "offline" | "invisible") {
            return None;
        }
        let at = self.stores.presence.last_online.of(user)?;
        if self.is_blocked(user) || self.stores.is_ignored(user) || crate::plugins::bypassed() {
            return None;
        }
        let settings = crate::plugins::with(Settings::read)?;
        Some((settings, dc_state::local_time::local_ms(at)?))
    }

    /// `line`, the row's own activity line, or without one when the person was last seen online.
    pub(in crate::ui) fn or_last_online(
        &self,
        line: Option<AnyElement>,
        user: &User,
        status: &str,
        list: List,
        tint: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some((settings, at)) = self.last_online_of(user.id, status, line.is_some()) else {
            return line;
        };
        if !settings.exact {
            self.last_online_tick(list, cx);
        }
        let row = presence::activity_row(true, 16.)
            .text_color(color(tint))
            .child(presence::truncated(settings.text(at, dc_state::local_time::local_now())));
        let tip = Tip::body(Body::Text(timestamps::full_time(at).into()), Side::Top)
            .after(timestamps::DELAY_MS);
        Some(
            self.with_tip(format!("last-online-{list:?}-{}", user.id), tip, row, cx)
                .max_w_full()
                .into_any_element(),
        )
    }

    /// Draws the list once more in a minute. Each drawing that still shows such a line asks again, so nothing runs
    /// while none is on screen.
    fn last_online_tick(&self, list: List, cx: &mut Context<Self>) {
        let bit = list.region().map_or(1 << 31, regions::reader_bit);
        if TICKING.get() & bit != 0 {
            return;
        }
        TICKING.set(TICKING.get() | bit);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK).await;
            TICKING.set(TICKING.get() & !bit);
            let _ = this.update(cx, |_, cx| {
                if !list
                    .region()
                    .is_some_and(|region| regions::wake_kinds(cx, &[region]))
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use serde_json::json;

    #[test]
    fn the_settings_are_read_only_while_on() {
        let mut state = State::default();
        assert_eq!(Settings::read(&state), None, "off by default");
        state.set_enabled(ID, true);
        let read = |state: &State| Settings::read(state).map(|read| (read.label, read.exact));
        assert_eq!(read(&state), Some(("Active", false)));
        for label in ["Last seen", "Online", "Active"] {
            state.set_value(ID, "label", &json!(label));
            assert_eq!(read(&state), Some((label, false)));
        }
        state.set_value(ID, "timeFormat", &json!("exact"));
        assert_eq!(read(&state), Some(("Active", true)));
        state.master = false;
        assert_eq!(read(&state), None);
    }

    #[test]
    fn the_time_reads_as_minutes_hours_and_days() {
        let settings = Settings {
            label: "Active",
            exact: false,
        };
        let now = Local.with_ymd_and_hms(2026, 7, 15, 12, 0, 0).unwrap();
        for (seconds, text) in [
            (-30, "Active just now"),
            (0, "Active just now"),
            (59, "Active just now"),
            (60, "Active 1m ago"),
            (39 * 60 + 59, "Active 39m ago"),
            (3600 - 1, "Active 59m ago"),
            (3 * 3600, "Active 3h ago"),
            (86_400 - 1, "Active 23h ago"),
            (2 * 86_400, "Active 2d ago"),
        ] {
            let at = now - chrono::Duration::seconds(seconds);
            assert_eq!(settings.text(at, now), text, "{seconds} s");
        }
    }

    #[test]
    fn the_exact_time_names_the_day_when_it_is_another() {
        let settings = Settings {
            label: "Last seen",
            exact: true,
        };
        let now = Local.with_ymd_and_hms(2026, 7, 15, 15, 0, 0).unwrap();
        let today = Local.with_ymd_and_hms(2026, 7, 15, 14, 34, 0).unwrap();
        let clock = prefs::clock(&today);
        assert!(["2:34 PM", "14:34"].contains(&clock.as_str()), "{clock}");
        assert_eq!(settings.text(today, now), format!("Last seen at {clock}"));
        let before = today - chrono::Duration::days(1);
        assert_eq!(
            settings.text(before, now),
            format!("Last seen Jul 14 at {clock}")
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;
    use crate::net::Update;
    use gpui::{AppContext as _, TestAppContext};
    use serde_json::{Value, json};

    const FRIEND: Id = 2;
    const GUILD: Id = 7;

    fn copy(guild: Option<Id>, status: &str, at: u64) -> Value {
        let mut data = json!({"user": {"id": FRIEND.to_string()}, "status": status,
            "activities": [], "processed_at_timestamp": at});
        if let Some(guild) = guild {
            data["guild_id"] = json!(guild.to_string());
        }
        data
    }

    fn told(root: &mut Root, data: Value, cx: &mut Context<Root>) {
        let name = "PRESENCE_UPDATE".to_owned();
        root.update(Update::Dispatch { name, data }, cx);
        root.flush_held_updates(cx);
    }

    /// The whole way: the plugin's switch, the gateway event, the stores, and the rule for the row.
    #[test]
    fn a_row_shows_when_its_person_went_offline_and_keeps_its_own_line() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(&mut app, |root, cx| {
                    let user = User {
                        id: FRIEND,
                        ..User::default()
                    };
                    let shown = |root: &Root, guild: Option<Id>, status: &str| {
                        let has_line = root.has_presence_line(&user, guild);
                        root.last_online_of(FRIEND, status, has_line).is_some()
                    };
                    // Off: nothing is noted, and turning it on later finds nothing.
                    told(root, copy(None, "online", 10), cx);
                    told(root, copy(None, "offline", 20), cx);
                    assert_eq!(root.stores.presence.last_online.of(FRIEND), None);
                    crate::plugins::update(|state| state.set_enabled(ID, true));
                    assert!(!shown(root, None, "offline"));

                    told(root, copy(None, "dnd", 30), cx);
                    told(root, copy(Some(GUILD), "dnd", 30), cx);
                    assert!(!shown(root, None, "dnd"));
                    told(root, copy(None, "offline", 50), cx);
                    assert!(shown(root, None, "offline"));

                    // One server still tells of a custom status: its row keeps that line.
                    let mut custom = copy(Some(GUILD), "online", 40);
                    custom["activities"] = json!([{"type": 4, "state": "away for lunch"}]);
                    told(root, custom, cx);
                    assert!(!shown(root, Some(GUILD), "offline"));
                    assert!(shown(root, None, "offline"));

                    root.stores.ignored.insert(FRIEND);
                    assert!(!shown(root, None, "offline"));
                    root.stores.ignored.remove(&FRIEND);
                    crate::plugins::update(|state| state.set_enabled(ID, false));
                    assert!(!shown(root, None, "offline"), "off again");
                });
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// One minute after a line was drawn its list is drawn again, once, unless a line asks anew.
    #[test]
    fn the_minutes_run_only_while_a_line_is_drawn() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                app.run_until_parked();
                let bit = regions::reader_bit(regions::Kind::Members);
                assert_eq!(TICKING.get(), 0);
                root.update(&mut app, |root, cx| {
                    root.last_online_tick(List::Members, cx);
                    root.last_online_tick(List::Members, cx);
                });
                assert_eq!(TICKING.get(), bit);
                app.executor().advance_clock(TICK / 2);
                app.run_until_parked();
                assert_eq!(TICKING.get(), bit);
                app.executor().advance_clock(TICK);
                app.run_until_parked();
                assert_eq!(TICKING.get(), 0, "nobody asked again");
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
