//! When a user's profile is read again. Port of module 917445 `E` (`fetchProfile`): not while a read of it is under
//! way; not when the profile is in, with what the request asks for, and was read less than a minute ago; and a 404
//! or 429 answer is not asked again within that minute. A route stands for what a request asks for (its type, mutual
//! servers and friends, server).

use super::Root;
use crate::net::Request;
use dc_state::Id;
use std::collections::HashMap;

/// 917445: a profile read is stale a minute after it ended (`6e4`).
const STALE_MS: u64 = 60_000;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Read {
    user: Id,
    in_flight: bool,
    /// `fetchEndedAt`; 0 before the first answer.
    ended_ms: u64,
    /// The failed answer's status (`fetchError.status`), 0 when it succeeded.
    status: u16,
}

/// The profile reads by route.
#[derive(Debug, Default)]
pub(super) struct ProfileFetches {
    reads: HashMap<String, Read>,
}

impl ProfileFetches {
    /// Whether `route` (a read of `user`) goes out now, `have` saying the profile is already in. Marks it started.
    fn start(&mut self, user: Id, route: &str, have: bool, now_ms: u64) -> bool {
        let read = self.reads.get(route).copied();
        if read.is_some_and(|read| read.in_flight) {
            return false;
        }
        let ended = read.map_or(0, |read| read.ended_ms);
        let stale = now_ms.saturating_sub(ended) >= STALE_MS;
        if read.is_some_and(|read| matches!(read.status, 404 | 429)) && !stale {
            return false;
        }
        // In with what this route asks for (it was answered) and fresh: nothing to read.
        if have && read.is_some_and(|read| read.ended_ms > 0) && !stale {
            return false;
        }
        self.started(user, route);
        true
    }

    /// `USER_PROFILE_FETCH_START`: `route` (a read of `user`) is under way.
    fn started(&mut self, user: Id, route: &str) {
        let read = self.reads.entry(route.to_owned()).or_default();
        read.user = user;
        read.in_flight = true;
    }

    /// The servers the reads of `user` under way ask about (`guild_id`), each once.
    fn guilds_asked(&self, user: Id) -> Vec<Id> {
        let mut guilds: Vec<Id> = self
            .reads
            .iter()
            .filter(|(_, read)| read.user == user && read.in_flight)
            .filter_map(|(route, _)| {
                route
                    .split(['?', '&'])
                    .find_map(|part| part.strip_prefix("guild_id=")?.parse().ok())
            })
            .collect();
        guilds.sort_unstable();
        guilds.dedup();
        guilds
    }

    /// The profile of `user`, or of everybody, is read again the next time it is asked for, and an answer still under
    /// way no longer fills a server member (`ed` and `ea` of module 851767: `fetchStartedAt` and `fetchEndedAt` are 0).
    fn forget(&mut self, user: Option<Id>) {
        self.reads
            .retain(|_, read| user.is_some_and(|user| user != read.user));
    }

    /// `USER_PROFILE_FETCH_SUCCESS` / `_FAILURE`: the reads of `user` under way have ended, with `status` (0 for a
    /// success).
    fn ended(&mut self, user: Id, status: u16, now_ms: u64) {
        for read in self.reads.values_mut() {
            if read.user == user && read.in_flight {
                read.in_flight = false;
                read.ended_ms = now_ms;
                read.status = status;
            }
        }
    }
}

/// The server `body["guild_member"]` is a member of. Only a member with a profile of their own there names it
/// (`guild_member_profile.guild_id`); else it is the server the read under way asks about, unless reads of two are.
fn member_guild(asked: &[Id], body: &serde_json::Value) -> Option<Id> {
    if !body["guild_member"].is_object() {
        return None;
    }
    match body["guild_member_profile"]["guild_id"].as_str() {
        Some(named) => named.parse().ok().filter(|named| asked.contains(named)),
        None => match asked {
            [guild] => Some(*guild),
            _ => None,
        },
    }
}

impl Root {
    /// Reads `user`'s profile with `route` into `profile:<user>`, as `fetchProfile` decides.
    pub(super) fn fetch_user_profile(&mut self, user: Id, route: String) {
        let key = format!("profile:{user}");
        let have = self
            .fetched
            .get(&key)
            .is_some_and(|body| body["fetch_failed"] != true);
        if self.profile_fetches.start(user, &route, have, now_ms()) {
            let _ = self.requests.send(Request::Fetch { key, route });
        }
    }

    /// Reads `user`'s profile with `route` however fresh the one known is.
    pub(super) fn read_user_profile(&mut self, user: Id, route: String) {
        self.profile_fetches.started(user, &route);
        let _ = self.requests.send(Request::Fetch {
            key: format!("profile:{user}"),
            route,
        });
    }

    /// Somebody joined or left a server, or a server went: their mutual servers are not what was read
    /// (`GUILD_MEMBER_ADD`, `GUILD_MEMBER_REMOVE` and `GUILD_DELETE` of module 851767).
    pub(super) fn profile_reads_event(&mut self, name: &str, data: &serde_json::Value) {
        match name {
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_REMOVE" => {
                if let Some(user) = data["user"]["id"].as_str().and_then(|id| id.parse().ok()) {
                    self.profile_fetches.forget(Some(user));
                }
            }
            "GUILD_DELETE" => self.profile_fetches.forget(None),
            _ => {}
        }
    }

    /// A `profile:<user>` answer came in. Module 803306 `eO` stores its `guild_member` for every read that names a
    /// server (`GUILD_MEMBER_PROFILE_UPDATE`, 696451): the popout of a member nothing else has sent gets their
    /// nickname, roles and colour from it, and so does every other place that shows them.
    pub(super) fn profile_answered(&mut self, key: &str, body: &serde_json::Value) {
        let Some(user) = key
            .strip_prefix("profile:")
            .and_then(|user| user.parse::<Id>().ok())
        else {
            return;
        };
        let status = if body["fetch_failed"] == true {
            body["status"].as_u64().unwrap_or(0) as u16
        } else {
            0
        };
        let asked = self.profile_fetches.guilds_asked(user);
        self.profile_fetches.ended(user, status, now_ms());
        if let Some(guild) = member_guild(&asked, body)
            && self.stores.guild(guild).is_some()
        {
            self.stores
                .members
                .apply_member(guild, &body["guild_member"], Some(&body["user"]));
        }
        super::memory_trim::touch_profile_key(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTE: &str = "/users/7/profile?type=sidebar";

    #[test]
    fn a_profile_is_read_once_a_minute_and_never_twice_at_once() {
        let mut reads = ProfileFetches::default();
        assert!(reads.start(7, ROUTE, false, 1_000));
        // Opening the DM again before the answer: no second read.
        assert!(!reads.start(7, ROUTE, false, 1_500));
        reads.ended(7, 0, 2_000);
        // Back and forth between channels within the minute: the profile is in.
        assert!(!reads.start(7, ROUTE, true, 5_000));
        assert!(!reads.start(7, ROUTE, true, 61_999));
        assert!(reads.start(7, ROUTE, true, 62_000));
    }

    #[test]
    fn a_member_belongs_to_the_server_the_read_asked_about() {
        let mut reads = ProfileFetches::default();
        let route = |guild: Id| format!("/users/7/profile?type=popout&guild_id={guild}");
        let plain = serde_json::json!({"guild_member": {"roles": []}, "guild_member_profile": null});
        let named = serde_json::json!({
            "guild_member": {"roles": []}, "guild_member_profile": {"guild_id": "9"}
        });
        assert!(reads.start(7, ROUTE, false, 1_000));
        assert_eq!(member_guild(&reads.guilds_asked(7), &plain), None);
        assert!(reads.start(7, &route(8), false, 1_000));
        assert!(reads.start(3, &route(4), false, 1_000));
        assert_eq!(member_guild(&reads.guilds_asked(7), &plain), Some(8));
        // Two servers asked about at once: only an answer that names its server is taken.
        assert!(reads.start(7, &route(9), false, 1_000));
        assert_eq!(member_guild(&reads.guilds_asked(7), &plain), None);
        assert_eq!(member_guild(&reads.guilds_asked(7), &named), Some(9));
        reads.ended(7, 0, 2_000);
        assert!(reads.guilds_asked(7).is_empty());
    }

    #[test]
    fn a_member_who_joined_or_left_is_read_again_within_the_minute() {
        let mut reads = ProfileFetches::default();
        for user in [7, 8] {
            assert!(reads.start(user, &format!("/users/{user}/profile"), false, 1_000));
            reads.ended(user, 0, 2_000);
        }
        reads.forget(Some(7));
        assert!(reads.start(7, "/users/7/profile", true, 3_000));
        assert!(!reads.start(8, "/users/8/profile", true, 3_000));
        reads.forget(None);
        assert!(reads.guilds_asked(7).is_empty());
        assert!(reads.start(8, "/users/8/profile", true, 3_000));
    }

    #[test]
    fn another_route_asks_for_other_parts() {
        let mut reads = ProfileFetches::default();
        assert!(reads.start(7, ROUTE, false, 1_000));
        reads.ended(7, 0, 2_000);
        assert!(reads.start(7, "/users/7/profile?type=popout", true, 3_000));
    }

    #[test]
    fn a_missing_or_limited_profile_waits_a_minute_and_other_failures_retry() {
        let mut reads = ProfileFetches::default();
        assert!(reads.start(7, ROUTE, false, 1_000));
        reads.ended(7, 429, 2_000);
        assert!(!reads.start(7, ROUTE, false, 30_000));
        assert!(reads.start(7, ROUTE, false, 62_000));
        reads.ended(7, 500, 63_000);
        assert!(reads.start(7, ROUTE, false, 64_000));
    }
}
