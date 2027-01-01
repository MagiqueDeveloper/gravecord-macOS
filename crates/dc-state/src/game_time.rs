//! The session rules of `RunningGameHeartbeatManager` (module 398767): one session per running game that is not a
//! launcher, with an event when it starts, every five minutes, and when it ends. Times are passed in, so the rules
//! run on any clock; the app sends what they return.
//!
//! Stricter than the pinned client: a game the caller does not let through has no session and no event, and a session
//! whose game stops being let through goes without its last event.

use crate::running_games::Game;
use serde_json::{Map, Value, json};

/// `v` of module 398767: five minutes between two events of a running game.
pub const BEAT_MS: u64 = 5 * 60 * 1000;
/// `HAw.RUNNING_GAME_HEARTBEAT` (module 652215).
pub const EVENT: &str = "running_game_heartbeat";

struct Session {
    /// `n` of `processSessionChanges`: what makes two entries of the running list the same game.
    key: String,
    id: String,
    last_ms: u64,
    game: Game,
}

/// One event: which game, of which session, and the time since the session's last event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beat {
    pub game: Game,
    pub session: String,
    pub initial: bool,
    pub last: bool,
    pub duration_ms: u64,
}

impl Session {
    fn start(key: String, game: &Game, now_ms: u64, id: String) -> (Self, Beat) {
        let session = Self {
            key,
            id,
            last_ms: now_ms,
            game: game.clone(),
        };
        let beat = Beat {
            initial: true,
            ..session.beat(now_ms)
        };
        (session, beat)
    }

    /// The event of this moment (`logHeartbeat`).
    fn beat(&self, now_ms: u64) -> Beat {
        Beat {
            game: self.game.clone(),
            session: self.id.clone(),
            initial: false,
            last: false,
            duration_ms: now_ms.saturating_sub(self.last_ms),
        }
    }
}

/// `gameSessions` and `heartbeatInterval`.
#[derive(Default)]
pub struct GameTime {
    /// In the order the games started.
    sessions: Vec<Session>,
    /// When the interval fires next. One interval serves every session: it starts with the first one and stops with
    /// the last.
    next_beat: Option<u64>,
}

/// The key of a game's session: `<id, or the path without one>:<name>`.
fn key(game: &Game) -> String {
    format!(
        "{}:{}",
        game.id.as_deref().unwrap_or(&game.exe_path),
        game.name.as_deref().unwrap_or("")
    )
}

impl GameTime {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// When [`GameTime::beats`] has something to say.
    pub fn next_beat(&self) -> Option<u64> {
        self.next_beat
    }

    /// `handleLogout`: every session is forgotten and nothing is sent for them.
    pub fn stop(&mut self) {
        self.sessions.clear();
        self.next_beat = None;
    }

    /// `processSessionChanges` with the running games. `reported` says which games may be reported, `new_id` makes the
    /// id of a session.
    ///
    /// Two processes of one game share its key. The session stays with the process it began with while that one runs,
    /// so they do not take it from each other on every pass.
    pub fn games_changed(
        &mut self,
        running: &[Game],
        reported: impl Fn(&Game) -> bool,
        now_ms: u64,
        mut new_id: impl FnMut() -> String,
    ) -> Vec<Beat> {
        let mut beats = Vec::new();
        self.sessions.retain(|session| reported(&session.game));
        let games: Vec<(String, &Game)> = running
            .iter()
            .filter(|game| !game.is_launcher && reported(game))
            .map(|game| (key(game), game))
            .collect();
        for (name, game) in &games {
            let Some(at) = self.sessions.iter().position(|known| known.key == *name) else {
                let (session, beat) = Session::start(name.clone(), game, now_ms, new_id());
                self.sessions.push(session);
                beats.push(beat);
                continue;
            };
            let known = &mut self.sessions[at];
            if known.game.pid == game.pid {
                // The same id at another path: the per-game switch is stored by path.
                if known.game.exe_path != game.exe_path {
                    known.game = (*game).clone();
                }
                continue;
            }
            if games
                .iter()
                .any(|(other, game)| other == name && game.pid == known.game.pid)
            {
                continue;
            }
            beats.push(Beat {
                last: true,
                ..known.beat(now_ms)
            });
            let (session, beat) = Session::start(name.clone(), game, now_ms, new_id());
            *known = session;
            beats.push(beat);
        }
        self.sessions.retain(|session| {
            let runs = games.iter().any(|(name, _)| *name == session.key);
            if !runs {
                beats.push(Beat {
                    last: true,
                    ..session.beat(now_ms)
                });
            }
            runs
        });
        if self.sessions.is_empty() {
            self.next_beat = None;
        } else {
            self.next_beat.get_or_insert(now_ms + BEAT_MS);
        }
        beats
    }

    /// `logRunningGameHeartbeats`: one event per session once the interval has passed, nothing before.
    pub fn beats(&mut self, now_ms: u64) -> Vec<Beat> {
        if self.next_beat.is_none_or(|at| now_ms < at) {
            return Vec::new();
        }
        self.next_beat = Some(now_ms + BEAT_MS);
        self.sessions
            .iter_mut()
            .map(|session| {
                let beat = session.beat(now_ms);
                session.last_ms = now_ms;
                beat
            })
            .collect()
    }
}

/// The body of `POST /science` (module 613412) for `beats`: the analytics token of READY, and each event with only
/// what says which game was played and for how long. `game_id` finds the id of a game that was matched by none (`wH`
/// of module 973522); without one the field is left out, as an undefined one is. `at_ms` is the wall clock and `mark`
/// makes the `client_uuid` and the `event_sequence_number` every event has.
pub fn science_body(
    token: &str,
    beats: &[Beat],
    game_id: impl Fn(&Game) -> Option<String>,
    at_ms: u64,
    mut mark: impl FnMut() -> (Option<String>, u32),
) -> Value {
    let events: Vec<Value> = beats
        .iter()
        .map(|beat| {
            let mut properties = Map::new();
            properties.insert("client_track_timestamp".into(), json!(at_ms));
            let (uuid, number) = mark();
            properties.insert("event_sequence_number".into(), json!(number));
            if let Some(uuid) = uuid {
                properties.insert("client_uuid".into(), json!(uuid));
            }
            if let Some(id) = game_id(&beat.game) {
                properties.insert("game_id".into(), json!(id));
            }
            if let Some(name) = &beat.game.name {
                properties.insert("game_name".into(), json!(name));
            }
            // The scan does not learn which store a game came from.
            properties.insert("game_distributor".into(), Value::Null);
            properties.insert("game_distributor_game_id".into(), Value::Null);
            // A game whose detection is off is never reported.
            properties.insert("game_detection_enabled".into(), json!(true));
            properties.insert("initial_heartbeat".into(), json!(beat.initial));
            properties.insert("final_heartbeat".into(), json!(beat.last));
            properties.insert("game_session_id".into(), json!(beat.session));
            properties.insert("duration_tracked_ms".into(), json!(beat.duration_ms));
            properties.insert("client_send_timestamp".into(), json!(at_ms));
            json!({"type": EVENT, "properties": properties})
        })
        .collect();
    json!({"token": token, "events": events})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::running_games::RunningGames;

    const MINUTE: u64 = 60 * 1000;

    fn game(id: &str, name: &str, pid: u32) -> Game {
        Game {
            id: Some(id.into()),
            name: Some(name.into()),
            exe_path: format!("c:/games/{id}.exe"),
            pid: Some(pid),
            ..Game::default()
        }
    }

    /// The rules with a clock that is set by hand and sessions named `s1`, `s2`, ...
    #[derive(Default)]
    struct Run {
        time: GameTime,
        made: u32,
    }

    /// `name session kind duration` of an event.
    fn line(beat: &Beat) -> String {
        let kind = match (beat.initial, beat.last) {
            (true, false) => "start",
            (false, false) => "beat",
            (false, true) => "end",
            (true, true) => "both",
        };
        format!(
            "{} {} {kind} {}",
            beat.game.name.as_deref().unwrap_or("-"),
            beat.session,
            beat.duration_ms
        )
    }

    impl Run {
        fn games_if(
            &mut self,
            now: u64,
            games: &[Game],
            reported: impl Fn(&Game) -> bool,
        ) -> Vec<String> {
            let made = &mut self.made;
            self.time
                .games_changed(games, reported, now, || {
                    *made += 1;
                    format!("s{made}")
                })
                .iter()
                .map(line)
                .collect()
        }

        fn games(&mut self, now: u64, games: &[Game]) -> Vec<String> {
            self.games_if(now, games, |_| true)
        }

        fn beats(&mut self, now: u64) -> Vec<String> {
            self.time.beats(now).iter().map(line).collect()
        }
    }

    #[test]
    fn a_game_is_reported_at_its_start_every_five_minutes_and_at_its_end() {
        let mut run = Run::default();
        let hades = [game("1", "Hades", 10)];
        assert_eq!(run.time.next_beat(), None);
        assert_eq!(run.games(1000, &hades), ["Hades s1 start 0"]);
        assert_eq!(run.time.next_beat(), Some(1000 + BEAT_MS));
        // The scans in between say nothing.
        assert!(run.games(6000, &hades).is_empty());
        assert!(run.beats(BEAT_MS + 999).is_empty());
        assert_eq!(run.beats(BEAT_MS + 1000), ["Hades s1 beat 300000"]);
        assert!(run.beats(BEAT_MS + 1001).is_empty());
        assert_eq!(run.beats(2 * BEAT_MS + 1000), ["Hades s1 beat 300000"]);
        // The end carries the time since the last event, not since the start.
        assert_eq!(run.games(12 * MINUTE + 1000, &[]), ["Hades s1 end 120000"]);
        assert!(run.time.is_empty());
        assert_eq!(run.time.next_beat(), None);
        assert!(run.beats(60 * MINUTE).is_empty());
        // Started again: another session.
        assert_eq!(run.games(61 * MINUTE, &hades), ["Hades s2 start 0"]);
    }

    #[test]
    fn a_new_process_of_the_same_game_ends_one_session_and_starts_another() {
        let mut run = Run::default();
        run.games(0, &[game("1", "Hades", 10)]);
        assert_eq!(
            run.games(MINUTE, &[game("1", "Hades", 11)]),
            ["Hades s1 end 60000", "Hades s2 start 0"]
        );
        // The interval keeps its beat: it was started by the first session and never stopped.
        assert_eq!(run.beats(BEAT_MS), ["Hades s2 beat 240000"]);
    }

    #[test]
    fn two_games_have_a_session_each_and_share_the_interval() {
        let mut run = Run::default();
        let (hades, celeste) = (game("1", "Hades", 10), game("2", "Celeste", 20));
        run.games(0, std::slice::from_ref(&hades));
        assert_eq!(
            run.games(2 * MINUTE, &[hades.clone(), celeste.clone()]),
            ["Celeste s2 start 0"]
        );
        assert_eq!(
            run.beats(BEAT_MS),
            ["Hades s1 beat 300000", "Celeste s2 beat 180000"]
        );
        assert_eq!(run.games(6 * MINUTE, &[celeste]), ["Hades s1 end 60000"]);
        assert_eq!(run.beats(2 * BEAT_MS), ["Celeste s2 beat 300000"]);
    }

    #[test]
    fn two_processes_of_one_game_share_a_session() {
        let mut run = Run::default();
        let both = [game("1", "Hades", 10), game("1", "Hades", 11)];
        assert_eq!(run.games(0, &both), ["Hades s1 start 0"]);
        assert!(run.games(5000, &both).is_empty());
        assert_eq!(
            run.games(MINUTE, &both[1..]),
            ["Hades s1 end 60000", "Hades s2 start 0"]
        );
    }

    #[test]
    fn a_launcher_has_no_session() {
        let mut run = Run::default();
        let launcher = Game {
            is_launcher: true,
            ..game("1", "Hades", 9)
        };
        assert!(run.games(0, std::slice::from_ref(&launcher)).is_empty());
        assert_eq!(run.time.next_beat(), None);
        assert_eq!(
            run.games(1, &[launcher, game("1", "Hades", 10)]),
            ["Hades s1 start 0"]
        );
    }

    #[test]
    fn a_hidden_game_is_never_reported() {
        let hades = game("1", "Hades", 10);
        let mut store = RunningGames::default();
        store.set_running(vec![hades.clone()], 0);
        store.toggle_detection(&hades, 0);
        let mut run = Run::default();
        assert!(
            run.games_if(0, store.running_games(), |game| store.shows(game))
                .is_empty()
        );
        // Shown again it starts now, and hidden in the middle it goes without a last event, also when it has ended
        // by then.
        store.toggle_detection(&hades, 0);
        assert_eq!(
            run.games_if(MINUTE, store.running_games(), |game| store.shows(game)),
            ["Hades s1 start 0"]
        );
        store.toggle_detection(&hades, 0);
        assert!(
            run.games_if(2 * MINUTE, &[], |game| store.shows(game))
                .is_empty()
        );
        assert!(run.time.is_empty());
        assert!(run.beats(BEAT_MS * 2).is_empty());
    }

    #[test]
    fn a_stop_says_nothing_and_a_running_game_starts_anew_after_it() {
        let mut run = Run::default();
        let hades = [game("1", "Hades", 10)];
        run.games(0, &hades);
        run.time.stop();
        assert_eq!(run.time.next_beat(), None);
        assert!(run.beats(BEAT_MS).is_empty());
        assert_eq!(run.games(7 * MINUTE, &hades), ["Hades s2 start 0"]);
        assert_eq!(run.time.next_beat(), Some(7 * MINUTE + BEAT_MS));
    }

    #[test]
    fn a_game_without_an_id_is_told_by_its_path_and_name() {
        let mut run = Run::default();
        let added = Game {
            id: None,
            ..game("mine", "My Game", 10)
        };
        assert_eq!(
            run.games(0, std::slice::from_ref(&added)),
            ["My Game s1 start 0"]
        );
        let renamed = Game {
            name: Some("Other".into()),
            ..added
        };
        assert_eq!(
            run.games(MINUTE, &[renamed]),
            ["Other s2 start 0", "My Game s1 end 60000"]
        );
    }

    #[test]
    fn the_body_holds_these_fields_and_no_other() {
        let mut time = GameTime::default();
        let mut hades = game("1", "Hades", 10);
        hades.cmd_line = "secret".into();
        let mut beats =
            time.games_changed(std::slice::from_ref(&hades), |_| true, 0, || "s-1".into());
        beats.extend(time.beats(BEAT_MS));
        beats.extend(time.games_changed(&[], |_| true, BEAT_MS + 5, String::new));
        let event = |initial: bool, last: bool, duration: u64| {
            json!({
                "type": "running_game_heartbeat",
                "properties": {
                    "client_track_timestamp": 1_700_000_000_000_u64,
                    "client_send_timestamp": 1_700_000_000_000_u64,
                    "client_uuid": "id",
                    "event_sequence_number": 1,
                    "game_id": "1",
                    "game_name": "Hades",
                    "game_distributor": null,
                    "game_distributor_game_id": null,
                    "game_detection_enabled": true,
                    "initial_heartbeat": initial,
                    "final_heartbeat": last,
                    "game_session_id": "s-1",
                    "duration_tracked_ms": duration,
                },
            })
        };
        let id = |game: &Game| game.id.clone();
        let mark = || (Some("id".to_owned()), 1);
        // Equal as a whole: no other key at any level.
        assert_eq!(
            science_body("token", &beats, id, 1_700_000_000_000, mark),
            json!({
                "token": "token",
                "events": [event(true, false, 0), event(false, false, 300_000), event(false, true, 5)],
            })
        );
        // Without an id the field is left out.
        let body = science_body("token", &beats[..1], |_| None, 1_700_000_000_000, mark);
        let mut without = event(true, false, 0);
        without["properties"]
            .as_object_mut()
            .unwrap()
            .remove("game_id");
        assert_eq!(body, json!({"token": "token", "events": [without]}));
    }
}
