//! "Report game time to Discord" (Settings > Activity Privacy). Not in the pinned client, which always reports: it
//! sends `running_game_heartbeat` through its analytics (`RunningGameHeartbeatManager`, module 398767), and gravecord
//! sends no analytics. With this switch on, that one event goes out, with only what says which game was played and for
//! how long (`dc_state::game_time`) and what every event has to be told apart by (`mark`). Off, which it is until it is turned on, nothing is made or sent.
//!
//! Module 613412 sends nothing without the analytics token of READY. It keeps its events until it has one; here a
//! session starts once the token is there. The token stays in this struct: it is in no log, recording or file.

use super::Root;
use crate::net::Request;
use base64::Engine as _;
use dc_state::game_time::{self, Beat, GameTime};
use dc_state::running_games::Game;
use gpui::Context;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The switch, kept on this machine (`settings::prefs::LOCAL`).
pub(super) const SETTING: &str = "gravecord_report_game_time";
/// What the settings search finds the switch by, besides its title.
pub(super) const TERMS: &[&str] = &["Game Streaks", "Recent Activity"];

pub(super) struct Reporter {
    token: Option<String>,
    sessions: GameTime,
    /// The beat a timer is set for; a dropped timer does nothing.
    timer: Option<(u64, gpui::Task<()>)>,
    /// `performance.now()`.
    clock: Instant,
}

impl Default for Reporter {
    fn default() -> Self {
        Self {
            token: None,
            sessions: GameTime::default(),
            timer: None,
            clock: Instant::now(),
        }
    }
}

impl Reporter {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// What every event of module 613412 has besides its properties: `client_uuid` (module 187207: the account, a random
/// number and the time of the launch, and the number of the event from 0, as little-endian bytes in base64) and
/// `event_sequence_number`, which counts from 1. Both go on over a change of the account.
fn mark(account: Option<dc_state::Id>) -> (Option<String>, u32) {
    static LAUNCH: OnceLock<(u32, u64)> = OnceLock::new();
    static SENT: AtomicU32 = AtomicU32::new(0);
    let (random, at_ms) = *LAUNCH.get_or_init(|| {
        let now = chrono::Utc::now().timestamp_millis();
        (rand::random(), u64::try_from(now).unwrap_or(0))
    });
    let number = SENT.fetch_add(1, Ordering::Relaxed);
    let uuid = account.map(|account| event_uuid(account, random, at_ms, number));
    (uuid, number.wrapping_add(1))
}

fn event_uuid(account: dc_state::Id, random: u32, launched_ms: u64, number: u32) -> String {
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&account.to_le_bytes());
    bytes[8..12].copy_from_slice(&random.to_le_bytes());
    bytes[12..20].copy_from_slice(&launched_ms.to_le_bytes());
    bytes[20..].copy_from_slice(&number.to_le_bytes());
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl Root {
    /// `handleConnectionOpen` (module 613412): READY's token takes the place of the last one.
    pub(super) fn game_time_token(&mut self, ready: &serde_json::Value) {
        if let Some(token) = ready["analytics_token"].as_str() {
            self.game_time.token = Some(token.to_owned());
        }
    }

    /// The account's session ends, or the app quits: `handleLogout` forgets the games and sends nothing for them.
    pub(super) fn end_game_time(&mut self) {
        self.game_time = Reporter::default();
    }

    /// Whether anything may be reported: the switch, and the account's own "Share my activity" once it is known.
    fn game_time_on(&self) -> bool {
        self.pref_on(SETTING, false)
            && self.game_time.token.is_some()
            && self.stores.settings_loaded()
            && self.pref_on("activity_privacy_setting", true)
    }

    /// The games of the status: detection is on for them and no plugin keeps them off it.
    fn game_time_reports(&self, game: &Game) -> bool {
        self.detect.store.shows(game)
            && super::plugin_hooks::ignore_activities::shows_game(game)
            && super::plugin_hooks::rpc_editor::keeps_game(game)
    }

    /// The running games, or what may be reported of them, changed.
    pub(super) fn sync_game_time(&mut self) {
        if !self.game_time_on() {
            self.game_time.sessions.stop();
            return;
        }
        let now = self.game_time.now_ms();
        let mut sessions = std::mem::take(&mut self.game_time.sessions);
        let beats = sessions.games_changed(
            self.detect.store.running_games(),
            |game| self.game_time_reports(game),
            now,
            || uuid::Uuid::new_v4().to_string(),
        );
        self.game_time.sessions = sessions;
        self.send_game_time(&beats);
    }

    /// Sets the timer of the next beat when it is not set for it.
    pub(super) fn schedule_game_time(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.game_time.sessions.next_beat() else {
            self.game_time.timer = None;
            return;
        };
        if self
            .game_time
            .timer
            .as_ref()
            .is_some_and(|(set, _)| *set == at)
        {
            return;
        }
        let wait = Duration::from_millis(at.saturating_sub(self.game_time.now_ms()));
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                // What may be reported is asked again at the moment it is sent.
                this.sync_game_time();
                let now = this.game_time.now_ms();
                let beats = this.game_time.sessions.beats(now);
                this.send_game_time(&beats);
                // This task is the one that is let go: the next beat's timer is set by a task of its own.
                if let Some((_, done)) = this.game_time.timer.take() {
                    done.detach();
                }
                this.schedule_game_time(cx);
            });
        });
        self.game_time.timer = Some((at, timer));
    }

    /// One request for the events of one moment. It has no key, so a refused one is only noted in the log, and the
    /// client sends it once.
    fn send_game_time(&self, beats: &[Beat]) {
        let Some(token) = self
            .game_time
            .token
            .as_deref()
            .filter(|_| !beats.is_empty())
        else {
            return;
        };
        let now = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
        let account = self.stores.me().map(|me| me.id);
        let body = game_time::science_body(
            token,
            beats,
            |game| {
                game.id
                    .clone()
                    .or_else(|| self.detect.runtime.find_game_id(game))
            },
            now,
            || mark(account),
        );
        tracing::debug!("game time: {} reported", beats.len());
        let _ = self.requests.send(Request::Rest {
            key: None,
            method: reqwest::Method::POST,
            route: "/science".to_owned(),
            body: Some(body),
        });
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use crate::net::{RequestQueue, request_channel};
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    fn game(id: Option<&str>, name: &str, pid: u32) -> Game {
        Game {
            id: id.map(str::to_owned),
            name: Some(name.to_owned()),
            exe_path: format!("d:/{}.exe", name.to_lowercase()),
            pid: Some(pid),
            ..Game::default()
        }
    }

    /// A signed-in window whose READY carried a token. The switch is as it is on a new install.
    fn root(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update_in(cx, |root, _, _| {
            // The stored games are shared by every test of the process, and one of these tests turns a game off.
            root.detect.store = dc_state::running_games::RunningGames::from_json(&Value::Null);
            let ready = json!({
                "user": {"id": "1", "username": "me"},
                "user_settings_proto": "",
                "analytics_token": "tok",
            });
            root.stores.dispatch("READY", &ready);
            root.game_time_token(&ready);
        });
        (root, queue, cx)
    }

    fn run(root: &Entity<Root>, cx: &mut VisualTestContext, games: Vec<Game>) {
        root.update_in(cx, |root, _, cx| {
            root.detect.store.set_running(games, 0);
            root.detect_changed(cx);
        });
    }

    fn switch(root: &Entity<Root>, cx: &mut VisualTestContext, key: &'static str, on: bool) {
        root.update_in(cx, |root, _, _| {
            if root.pref_on(key, true) != on || root.pref_on(key, false) != on {
                root.toggle_pref(key, !on);
            }
            assert_eq!(root.pref_on(key, !on), on);
        });
    }

    /// The bodies sent to `/science` since the last call.
    fn bodies(queue: &mut RequestQueue) -> Vec<Value> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::Rest {
                    key, route, body, ..
                } if route == "/science" => {
                    assert_eq!(key, None, "no answer comes back to the window");
                    body
                }
                _ => None,
            })
            .collect()
    }

    /// `name kind` of every event sent since the last call.
    fn events(queue: &mut RequestQueue) -> Vec<String> {
        bodies(queue)
            .iter()
            .flat_map(|body| body["events"].as_array().cloned().unwrap_or_default())
            .map(|event| {
                let of = &event["properties"];
                let kind = match (
                    of["initial_heartbeat"].as_bool(),
                    of["final_heartbeat"].as_bool(),
                ) {
                    (Some(true), Some(false)) => "start",
                    (Some(false), Some(false)) => "beat",
                    (Some(false), Some(true)) => "end",
                    _ => "?",
                };
                format!("{} {kind}", of["game_name"].as_str().unwrap_or("-"))
            })
            .collect()
    }

    /// Moves the reports' own clock and the timers' clock on.
    fn pass(root: &Entity<Root>, cx: &mut VisualTestContext, time: Duration) {
        root.update_in(cx, |root, _, _| {
            root.game_time.clock = root.game_time.clock.checked_sub(time).expect("uptime");
        });
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    /// The bytes are what module 187207 gives in Node for the same numbers.
    #[test]
    fn an_events_uuid_has_the_account_the_launch_and_the_number() {
        assert_eq!(
            event_uuid(1_234_567_890_123_456_789, 0x89ab_cdef, 1_798_700_000_000, 7),
            "FYHpffQQIhHvzauJAOPfyqIBAAAHAAAA"
        );
    }

    #[gpui::test]
    fn every_event_has_a_uuid_and_the_next_number(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        switch(&root, cx, SETTING, true);
        run(&root, cx, vec![game(Some("1"), "Hades", 10), game(Some("2"), "Celeste", 20)]);
        let sent = bodies(&mut queue);
        let of = |at: usize| &sent[0]["events"][at]["properties"];
        let number = |at: usize| of(at)["event_sequence_number"].as_u64().unwrap_or(0);
        // Another test of the process may send one in between.
        assert!(number(0) > 0 && number(1) > number(0));
        let uuid = |at: usize| {
            let text = of(at)["client_uuid"].as_str().unwrap_or("");
            base64::engine::general_purpose::STANDARD.decode(text).unwrap()
        };
        assert_eq!(uuid(0).len(), 24);
        assert_eq!(uuid(0)[..8], 1_u64.to_le_bytes());
        assert_eq!(uuid(0)[..20], uuid(1)[..20]);
        assert_ne!(uuid(0), uuid(1));
    }

    #[gpui::test]
    fn nothing_is_sent_while_the_switch_is_off(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update_in(cx, |root, _, _| assert!(!root.pref_on(SETTING, false)));
        run(&root, cx, vec![game(Some("1"), "Hades", 10)]);
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        run(&root, cx, vec![game(Some("1"), "Hades", 11)]);
        run(&root, cx, Vec::new());
        root.update_in(cx, |root, _, cx| root.end_account_session(cx));
        assert_eq!(bodies(&mut queue), Vec::<Value>::new());
    }

    #[gpui::test]
    fn a_running_game_is_reported_from_the_switch_on(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        run(&root, cx, vec![game(Some("1"), "Hades", 10)]);
        switch(&root, cx, SETTING, true);
        let sent = bodies(&mut queue);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["token"], "tok");
        assert_eq!(sent[0]["events"][0]["properties"]["game_id"], "1");
        assert_eq!(sent[0]["events"][0]["properties"]["duration_tracked_ms"], 0);
        let session = sent[0]["events"][0]["properties"]["game_session_id"].clone();
        assert!(uuid::Uuid::parse_str(session.as_str().unwrap_or("")).is_ok());

        run(&root, cx, vec![game(Some("1"), "Hades", 10)]);
        assert!(events(&mut queue).is_empty());
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        let sent = bodies(&mut queue);
        assert_eq!(sent.len(), 1, "one beat");
        let of = &sent[0]["events"][0]["properties"];
        assert_eq!(of["game_session_id"], session);
        assert!(of["duration_tracked_ms"].as_u64().unwrap_or(0) >= game_time::BEAT_MS);
        // The timer goes on by itself.
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        assert_eq!(events(&mut queue), ["Hades beat"]);

        // Off in the middle: nothing more, not even an end. On again: a new session.
        switch(&root, cx, SETTING, false);
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        assert!(events(&mut queue).is_empty());
        switch(&root, cx, SETTING, true);
        let sent = bodies(&mut queue);
        assert_eq!(sent.len(), 1);
        assert_ne!(
            sent[0]["events"][0]["properties"]["game_session_id"],
            session
        );
        run(&root, cx, Vec::new());
        assert_eq!(events(&mut queue), ["Hades end"]);
    }

    #[gpui::test]
    fn what_is_kept_off_the_status_is_not_reported(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        switch(&root, cx, SETTING, true);
        let (hades, celeste) = (game(Some("1"), "Hades", 10), game(Some("2"), "Celeste", 20));
        run(&root, cx, vec![hades.clone(), celeste.clone()]);
        assert_eq!(events(&mut queue), ["Hades start", "Celeste start"]);
        // Its own detection switch: gone at once, without an end.
        root.update_in(cx, |root, _, cx| {
            root.detect.store.toggle_detection(&hades, 0);
            root.detect_changed(cx);
        });
        run(&root, cx, vec![celeste.clone()]);
        assert!(events(&mut queue).is_empty());
        // "Share my activity" off: nothing of any game.
        switch(&root, cx, "activity_privacy_setting", false);
        run(
            &root,
            cx,
            vec![celeste.clone(), game(Some("3"), "Tunic", 30)],
        );
        run(&root, cx, Vec::new());
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        assert!(events(&mut queue).is_empty());
    }

    #[gpui::test]
    fn the_end_of_the_session_sends_nothing(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        switch(&root, cx, SETTING, true);
        let hades = vec![game(Some("1"), "Hades", 10)];
        run(&root, cx, hades.clone());
        assert_eq!(events(&mut queue), ["Hades start"]);
        root.update_in(cx, |root, _, cx| root.end_account_session(cx));
        // The old view still hears of games.
        run(&root, cx, hades);
        run(&root, cx, Vec::new());
        pass(&root, cx, Duration::from_millis(game_time::BEAT_MS + 1));
        assert!(events(&mut queue).is_empty());
    }

    #[gpui::test]
    fn without_a_token_nothing_starts(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update_in(cx, |root, _, _| root.game_time.token = None);
        switch(&root, cx, SETTING, true);
        run(&root, cx, vec![game(Some("1"), "Hades", 10)]);
        assert!(events(&mut queue).is_empty());
        root.update_in(cx, |root, _, cx| {
            root.game_time_token(&json!({"analytics_token": "tok"}));
            root.detect_changed(cx);
        });
        assert_eq!(events(&mut queue), ["Hades start"]);
    }

    /// A game added by hand is reported by the name it was given, as the pinned client does.
    #[gpui::test]
    fn a_game_added_by_hand_goes_without_an_id(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        switch(&root, cx, SETTING, true);
        run(&root, cx, vec![game(None, "Mine", 10)]);
        let sent = bodies(&mut queue);
        let of = &sent[0]["events"][0]["properties"];
        assert_eq!(of["game_name"], "Mine");
        assert_eq!(of.get("game_id"), None);
    }

    #[test]
    fn a_harness_run_refuses_the_report() {
        let request = Request::Rest {
            key: None,
            method: reqwest::Method::POST,
            route: "/science".to_owned(),
            body: None,
        };
        assert_eq!(request.inert(), crate::net::Inert::Deny);
        assert!(crate::net::refuses_in_capture(
            &reqwest::Method::POST,
            "/science"
        ));
    }
}
