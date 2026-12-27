//! Not in the pinned client: when someone was last seen online, for the app's LastOnline plugin. Kept in memory for
//! this session alone.

use crate::Id;
use std::collections::HashMap;

/// The most people kept.
const MOST: usize = 4096;
/// How many of the oldest go at once when it is full, so that the search for them is not made at every person.
const DROPPED: usize = MOST / 4;

/// When each person went offline while the client ran, in milliseconds since 1970.
#[derive(Debug, Default)]
pub struct LastOnline {
    /// Whether times are kept now. Asked only when someone goes offline.
    pub wanted: Option<fn() -> bool>,
    at: HashMap<Id, i64>,
}

impl LastOnline {
    /// Whether to keep the time of someone going offline now. While it is not wanted, what was kept is dropped.
    pub(crate) fn wanted(&mut self) -> bool {
        let wanted = self.wanted.is_some_and(|wanted| wanted());
        if !wanted {
            self.forget_all();
        }
        wanted
    }

    pub(crate) fn went_offline(&mut self, user: Id, at: i64) {
        if self.at.len() >= MOST && !self.at.contains_key(&user) {
            let mut oldest: Vec<(i64, Id)> =
                self.at.iter().map(|(user, at)| (*at, *user)).collect();
            oldest.select_nth_unstable(DROPPED);
            for (_, user) in &oldest[..DROPPED] {
                self.at.remove(user);
            }
        }
        self.at.insert(user, at);
    }

    pub(crate) fn forget(&mut self, user: Id) {
        self.at.remove(&user);
    }

    pub(crate) fn forget_all(&mut self) {
        if self.at.capacity() > 0 {
            self.at = HashMap::new();
        }
    }

    /// When `user` went offline, if that was seen and they were not seen online since.
    pub fn of(&self, user: Id) -> Option<i64> {
        self.at.get(&user).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presence::PresenceStore;
    use serde_json::{Value, json};

    fn store(wanted: fn() -> bool) -> PresenceStore {
        let mut store = PresenceStore::default();
        store.last_online.wanted = Some(wanted);
        store
    }

    fn presence(user: Id, status: &str) -> Value {
        json!({"user": {"id": user.to_string()}, "status": status, "activities": []})
    }

    /// `op` of server 7's member list with a row of `user`.
    fn row(op: &str, user: Id, status: &str) -> Value {
        let item = json!({"member": {
            "user": {"id": user.to_string()}, "presence": {"status": status, "activities": []}
        }});
        let op = if op == "SYNC" {
            json!({"op": op, "range": [0, 99], "items": [item]})
        } else {
            json!({"op": op, "index": 0, "item": item})
        };
        json!({"guild_id": "7", "ops": [op]})
    }

    #[test]
    fn going_offline_notes_the_time() {
        for status in ["online", "idle", "dnd"] {
            let mut store = store(|| true);
            store.dispatch("PRESENCE_UPDATE", &presence(1, status));
            assert_eq!(store.last_online.of(1), None, "{status}: still there");
            let before = chrono::Utc::now().timestamp_millis();
            store.dispatch("PRESENCE_UPDATE", &presence(1, "offline"));
            let at = store.last_online.of(1).expect("noted");
            assert!((before..=chrono::Utc::now().timestamp_millis()).contains(&at));
            // Back online there is nothing to say, and the next time counts.
            store.dispatch("PRESENCE_UPDATE", &presence(1, "idle"));
            assert_eq!(store.last_online.of(1), None);
        }
    }

    #[test]
    fn someone_already_offline_has_no_time() {
        let mut store = store(|| true);
        store.dispatch("PRESENCE_UPDATE", &presence(1, "offline"));
        store.dispatch("GUILD_MEMBER_LIST_UPDATE", &row("INSERT", 2, "offline"));
        assert_eq!(
            (store.last_online.of(1), store.last_online.of(2)),
            (None, None)
        );
    }

    #[test]
    fn nothing_is_noted_while_not_wanted() {
        for wanted in [None, Some((|| false) as fn() -> bool)] {
            let mut store = store(|| true);
            store.dispatch("PRESENCE_UPDATE", &presence(1, "online"));
            store.dispatch("PRESENCE_UPDATE", &presence(1, "offline"));
            store.dispatch("PRESENCE_UPDATE", &presence(2, "online"));
            assert!(store.last_online.of(1).is_some());
            store.last_online.wanted = wanted;
            store.dispatch("PRESENCE_UPDATE", &presence(2, "offline"));
            assert_eq!(store.last_online.of(2), None);
            assert_eq!(store.last_online.of(1), None, "what was kept is dropped");
            assert_eq!(store.last_online.at.capacity(), 0);
        }
    }

    /// A row that changes in a list tells of a change now; a list sent whole does not say since when it is so.
    #[test]
    fn a_member_list_counts_only_as_it_changes() {
        for (op, noted) in [("INSERT", true), ("UPDATE", true), ("SYNC", false)] {
            let mut store = store(|| true);
            store.dispatch("GUILD_MEMBER_LIST_UPDATE", &row("SYNC", 1, "dnd"));
            store.dispatch("GUILD_MEMBER_LIST_UPDATE", &row(op, 1, "offline"));
            assert_eq!(store.last_online.of(1).is_some(), noted, "{op}");
        }
    }

    /// The same change comes once for every shared server: the first copy counts, and one older than what is known
    /// does not.
    #[test]
    fn the_copies_of_one_change_note_it_once() {
        let copy = |guild: Option<&str>, status: &str, at: u64| {
            let mut data = presence(1, status);
            data["processed_at_timestamp"] = json!(at);
            if let Some(guild) = guild {
                data["guild_id"] = json!(guild);
            }
            data
        };
        let mut store = store(|| true);
        store.dispatch("PRESENCE_UPDATE", &copy(None, "online", 10));
        store.dispatch("PRESENCE_UPDATE", &copy(Some("7"), "online", 10));
        store.dispatch("PRESENCE_UPDATE", &copy(None, "online", 30));
        store.dispatch("PRESENCE_UPDATE", &copy(Some("7"), "offline", 20));
        assert_eq!(store.last_online.of(1), None, "online after that");
        store.dispatch("PRESENCE_UPDATE", &copy(Some("7"), "online", 30));
        store.dispatch("PRESENCE_UPDATE", &copy(None, "offline", 40));
        assert!(store.last_online.of(1).is_some());
        store.last_online.went_offline(1, 5);
        store.dispatch("PRESENCE_UPDATE", &copy(Some("7"), "offline", 40));
        assert_eq!(
            store.last_online.of(1),
            Some(5),
            "the second copy is no new time"
        );
    }

    #[test]
    fn a_late_copy_of_an_older_change_keeps_the_time() {
        let copy = |guild: &str, status: &str, at: u64| {
            let mut data = presence(1, status);
            data["guild_id"] = json!(guild);
            data["processed_at_timestamp"] = json!(at);
            data
        };
        let mut store = store(|| true);
        store.dispatch("PRESENCE_UPDATE", &copy("7", "online", 10));
        store.dispatch("PRESENCE_UPDATE", &copy("8", "online", 10));
        store.dispatch("PRESENCE_UPDATE", &copy("7", "offline", 30));
        let noted = store.last_online.of(1);
        assert!(noted.is_some());
        store.dispatch("PRESENCE_UPDATE", &copy("8", "idle", 20));
        assert_eq!(store.last_online.of(1), noted);
        store.dispatch("PRESENCE_UPDATE", &copy("8", "online", 40));
        assert_eq!(store.last_online.of(1), None);
    }

    /// The gap of a lost connection is not known: a time from before stays, nobody gets a new one.
    #[test]
    fn a_new_session_notes_nobody_and_another_account_starts_empty() {
        let mut store = store(|| true);
        store.set_current_user(Some(9));
        for user in [1, 2] {
            store.dispatch("PRESENCE_UPDATE", &presence(user, "online"));
        }
        store.dispatch("PRESENCE_UPDATE", &presence(1, "offline"));
        store.set_current_user(Some(9));
        store.dispatch("READY", &json!({"guilds": []}));
        store.dispatch(
            "READY_SUPPLEMENTAL",
            &json!({"merged_presences": {"friends": [presence(2, "offline")], "guilds": []}}),
        );
        assert!(store.last_online.of(1).is_some());
        assert_eq!(store.last_online.of(2), None);
        store.set_current_user(Some(10));
        assert_eq!(store.last_online.of(1), None);
    }

    #[test]
    fn the_oldest_go_when_it_is_full() {
        let mut kept = LastOnline::default();
        let people = 3 * MOST as Id;
        for user in 0..people {
            kept.went_offline(user, user as i64);
            assert!(kept.at.len() <= MOST);
        }
        assert!(kept.at.len() >= MOST - DROPPED);
        let oldest = people - kept.at.len() as Id;
        assert!((oldest..people).all(|user| kept.of(user) == Some(user as i64)));
    }
}
