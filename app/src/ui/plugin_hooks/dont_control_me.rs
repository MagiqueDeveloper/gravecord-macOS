//! DontControlMe, gravecord's own plugin of that name: a server mute or a server deafen that somebody else gives this
//! account in a call here is lifted again, with the request of the member menu, when the account has the permission for
//! it in that channel. A move or a disconnect stays. Not part of the pinned client.
//!
//! A voice state does not say who changed it. A mute asked for in this client is told apart by its request
//! ([`asked`]); one given from another device of the account looks like anybody's.

use super::super::{Root, member_actions};
use crate::plugins::State;
use dc_state::{Id, permissions};
use gpui::Context;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::time::{Duration, Instant};

const ID: &str = "DontControlMe";
/// The key of the requests, before the number of the call.
const KEY: &str = "dont-control-me:";
/// So many are taken back in [`WINDOW`] in one server when nothing else is set (`timesPerMinute`); the next one stays.
const LIMIT: f64 = 3.;
/// The highest number that can be set. Two clients that undo each other, or a moderator who goes on, stop after it, and
/// the requests of a minute stay few.
const MOST: f64 = 10.;
const WINDOW: Duration = Duration::from_secs(60);
/// How long the state of a mute asked for here may take: the longest a rate limit is waited out.
const ASKED_FOR: Duration = Duration::from_secs(60);

/// A mute this client asked for.
struct Asked {
    guild: Id,
    user: Id,
    field: &'static str,
    at: Instant,
}

thread_local! {
    static ASKED: RefCell<Vec<Asked>> = const { RefCell::new(Vec::new()) };
}

/// The two flags of a voice state, by their name in it and in the request.
fn known_field(field: &str) -> Option<&'static str> {
    ["mute", "deaf"].into_iter().find(|known| *known == field)
}

/// Notes what this client asks for `user`: a mute it gives is not taken back.
pub(in crate::ui) fn asked(guild: Id, user: Id, field: &str, value: &Value) {
    let Some(field) = known_field(field) else {
        return;
    };
    if crate::plugins::with(read_in).is_none() {
        return;
    }
    ASKED.with_borrow_mut(|asked| {
        asked.retain(|one| {
            one.at.elapsed() < ASKED_FOR
                && (one.guild, one.user, one.field) != (guild, user, field)
        });
        if *value == Value::Bool(true) {
            asked.push(Asked {
                guild,
                user,
                field,
                at: Instant::now(),
            });
        }
    });
}

/// Whether this client asked for the mute that just came.
fn take_asked(guild: Id, user: Id, field: &str) -> bool {
    ASKED.with_borrow_mut(|asked| {
        let before = asked.len();
        asked.retain(|one| {
            one.at.elapsed() < ASKED_FOR
                && (one.guild, one.user, one.field) != (guild, user, field)
        });
        asked.len() < before
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    mute: bool,
    deafen: bool,
    limit: usize,
}

fn read_in(state: &State) -> Option<Settings> {
    if crate::plugins::bypassed() || !state.is_on(ID) {
        return None;
    }
    let flag = |key| state.value(ID, key) == Value::Bool(true);
    Some(Settings {
        mute: flag("undoMute"),
        deafen: flag("undoDeafen"),
        limit: state
            .value(ID, "timesPerMinute")
            .as_f64()
            .unwrap_or(LIMIT)
            .round()
            .clamp(1., MOST) as usize,
    })
}

/// The account's server mute and server deafen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags {
    mute: bool,
    deaf: bool,
}

/// What was so before a voice state of this account: its flags in that server, none when it was in no call there.
pub(in crate::ui) struct Before(Option<Flags>);

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Nothing,
    TakeBack,
    /// Too many: this one and the rest of the call stay.
    GiveUp,
}

/// What was taken back lately, and whether the plugin still acts in the call.
#[derive(Default)]
pub(in crate::ui) struct Watch {
    /// The number of the call, so that an answer ends the plugin only in the call its request was sent in.
    call: u64,
    /// A request was refused: nothing more in this call.
    refused: bool,
    /// The limit that was reached: nothing more in this call, unless a higher one is set.
    reached: Option<usize>,
    /// The server and time of each.
    taken_back: Vec<(Id, Instant)>,
}

impl Watch {
    /// The account came into a call or left one.
    fn new_call(&mut self) {
        self.call += 1;
        self.refused = false;
        self.reached = None;
    }

    /// Somebody muted or deafened the account in `guild`, where `limit` are taken back in a [`WINDOW`].
    fn muted(&mut self, guild: Id, limit: usize, now: Instant) -> Next {
        if self.refused || self.reached.is_some_and(|reached| limit <= reached) {
            return Next::Nothing;
        }
        self.reached = None;
        self.taken_back
            .retain(|(_, at)| now.saturating_duration_since(*at) < WINDOW);
        if self.taken_back.iter().filter(|(at, _)| *at == guild).count() >= limit {
            self.reached = Some(limit);
            return Next::GiveUp;
        }
        self.taken_back.push((guild, now));
        Next::TakeBack
    }
}

fn id(value: &Value) -> Option<Id> {
    value.as_str()?.parse().ok()
}

impl Root {
    /// Read before the voice state `data` is stored. `None` when it is not about this account, or the plugin is off.
    pub(in crate::ui) fn dont_control_me_before(&self, data: &Value) -> Option<Before> {
        crate::plugins::with(read_in)?;
        let me = self.stores.current_user.as_ref()?.id;
        if id(&data["user_id"]) != Some(me) {
            return None;
        }
        let flags = id(&data["guild_id"])
            .and_then(|guild| self.stores.voice_states.get(&guild))
            .and_then(|states| states.iter().find(|state| state.user_id == me))
            .map(|state| Flags {
                mute: state.mute,
                deaf: state.deaf,
            });
        Some(Before(flags))
    }

    /// The voice state of this account that followed `before`.
    pub(in crate::ui) fn dont_control_me_observe(
        &mut self,
        Before(before): Before,
        data: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(settings) = crate::plugins::with(read_in) else {
            return;
        };
        let (Some(me), Some(guild), Some(channel), Some(before)) = (
            id(&data["user_id"]),
            id(&data["guild_id"]),
            id(&data["channel_id"]),
            before,
        ) else {
            // Joined, with whatever mute it had, or left.
            self.dont_control_me.new_call();
            return;
        };
        let came = |field: &str, was: bool| {
            !was && data[field] == Value::Bool(true) && !take_asked(guild, me, field)
        };
        let (mute, deaf) = (came("mute", before.mute), came("deaf", before.deaf));
        // The call is on this client, and in no Stage, where being muted is part of the event.
        if self.call.as_ref().is_none_or(|call| call.guild != guild)
            || self.is_stage_voice_channel(guild, channel)
        {
            return;
        }
        let Some(known) = self
            .stores
            .guild(guild)
            .and_then(|guild| guild.channels.iter().find(|known| known.id == channel))
        else {
            return;
        };
        let may = |bit| self.my_permission(guild, Some(known), bit);
        let fields: Vec<&str> = [
            ("mute", mute && settings.mute && may(permissions::MUTE_MEMBERS)),
            ("deaf", deaf && settings.deafen && may(permissions::DEAFEN_MEMBERS)),
        ]
        .into_iter()
        .filter_map(|(field, lift)| lift.then_some(field))
        .collect();
        if fields.is_empty() {
            return;
        }
        match self.dont_control_me.muted(guild, settings.limit, Instant::now()) {
            Next::Nothing => {}
            Next::GiveUp => {
                self.put_app_toast(
                    dc_intl::t("plugin.dont-control-me.stopped").to_owned(),
                    false,
                    cx,
                );
            }
            Next::TakeBack => {
                crate::plugins::note(ID);
                let key = format!("{KEY}{}", self.dont_control_me.call);
                for field in fields {
                    let _ = self.requests.send(member_actions::member_patch_once(
                        guild,
                        me,
                        field,
                        json!(false),
                        key.clone(),
                    ));
                }
            }
        }
    }

    /// The answer of a request: a refused one or a rate limit ends the plugin for the call. Whether `key` was one.
    pub(in crate::ui) fn dont_control_me_answered(&mut self, key: &str, body: &Value) -> bool {
        let Some(call) = key.strip_prefix(KEY) else {
            return false;
        };
        let watch = &mut self.dont_control_me;
        if body["ok"] != Value::Bool(true) && call.parse::<u64>() == Ok(watch.call) {
            watch.refused = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_at_first_both_switches_on_and_three_a_minute() {
        assert_eq!(read_in(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert_eq!(
            read_in(&state),
            Some(Settings {
                mute: true,
                deafen: true,
                limit: 3,
            })
        );
        let mut limit = |value: Value| {
            state.set_value(ID, "timesPerMinute", &value);
            read_in(&state).map(|settings| settings.limit)
        };
        assert_eq!(limit(json!(1)), Some(1));
        assert_eq!(limit(json!(7)), Some(7));
        assert_eq!(limit(json!(0)), Some(1));
        assert_eq!(limit(json!(500)), Some(10));
    }

    #[test]
    fn a_changed_limit_counts_at_once() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = Watch::default();
        assert_eq!(watch.muted(1, 1, at(0)), Next::TakeBack);
        assert_eq!(watch.muted(1, 1, at(1)), Next::GiveUp);
        assert_eq!(watch.muted(1, 1, at(2)), Next::Nothing);
        // A higher one goes on in the same call, with what was taken back before it counted in.
        assert_eq!(watch.muted(1, 3, at(3)), Next::TakeBack);
        assert_eq!(watch.muted(1, 3, at(4)), Next::TakeBack);
        assert_eq!(watch.muted(1, 3, at(5)), Next::GiveUp);
        assert_eq!(watch.muted(1, 2, at(6)), Next::Nothing);
        // A lower one stops it earlier.
        watch.new_call();
        assert_eq!(watch.muted(1, 5, at(7)), Next::TakeBack);
        assert_eq!(watch.muted(1, 2, at(8)), Next::GiveUp);
        // After a refusal no limit starts it again.
        watch.new_call();
        watch.refused = true;
        assert_eq!(watch.muted(1, 10, at(300)), Next::Nothing);
    }

    #[test]
    fn the_fourth_within_a_minute_in_one_server_ends_it_for_the_call() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut watch = Watch::default();
        for seconds in [0, 10, 20] {
            assert_eq!(watch.muted(1, 3, at(seconds)), Next::TakeBack);
        }
        // Another server has its own count.
        assert_eq!(watch.muted(2, 3, at(21)), Next::TakeBack);
        assert_eq!(watch.muted(1, 3, at(30)), Next::GiveUp);
        assert_eq!(watch.muted(1, 3, at(31)), Next::Nothing, "said once");
        assert_eq!(watch.muted(1, 3, at(300)), Next::Nothing, "the call goes on");
        watch.new_call();
        assert_eq!(watch.muted(1, 3, at(301)), Next::TakeBack);

        // Spread out, it never ends.
        let mut slow = Watch::default();
        for turn in 0..8 {
            assert_eq!(slow.muted(1, 3, at(turn * 21)), Next::TakeBack, "{turn}");
        }
        // Leaving and coming back does not start the minute again.
        let mut back = Watch::default();
        for seconds in [0, 1, 2] {
            assert_eq!(back.muted(1, 3, at(seconds)), Next::TakeBack);
        }
        back.new_call();
        assert_eq!(back.muted(1, 3, at(3)), Next::GiveUp);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::super::test_root::{self, ME};
    use super::*;
    use crate::net::{Request, RequestQueue, Update, request_channel};

    /// The server of the account's calls, which somebody else owns, and its channels.
    const GUILD: Id = 50;
    const VOICE: Id = 51;
    const STAGE: Id = 52;
    /// Mute Members, Deafen Members, View Channel, Connect and Speak.
    const ALLOWED: u64 = permissions::MUTE_MEMBERS | permissions::DEAFEN_MEMBERS | 0x0030_0400;

    /// Runs `body` with the plugin on and a server whose members have `allowed`, and the requests sent in it.
    fn with(
        allowed: u64,
        body: impl FnOnce(&mut Root, &mut RequestQueue, &mut Context<Root>) + Send + 'static,
    ) {
        test_root::run(ID, move |root, cx| {
            let channel = |id: Id, kind: u64| {
                json!({"id": id.to_string(), "type": kind, "name": "room", "position": 0})
            };
            root.stores.dispatch(
                "GUILD_CREATE",
                &json!({
                    "id": GUILD.to_string(), "name": "Theirs", "owner_id": "20",
                    "channels": [channel(VOICE, 2), channel(STAGE, 13)],
                    "roles": [{
                        "id": GUILD.to_string(), "name": "@everyone", "position": 0,
                        "permissions": allowed.to_string()
                    }],
                    "members": [{"user": {"id": ME.to_string(), "username": "me"}, "roles": []}]
                }),
            );
            let (requests, mut queue) = request_channel();
            root.requests = requests;
            body(root, &mut queue, cx);
        });
    }

    /// A voice state of the account as the gateway sends it, with the server's `mute` and `deaf`.
    fn state(root: &mut Root, channel: Option<Id>, mute: bool, deaf: bool, cx: &mut Context<Root>) {
        let data = json!({
            "guild_id": GUILD.to_string(),
            "channel_id": channel.map(|id| id.to_string()),
            "user_id": ME.to_string(),
            "session_id": "s1",
            "self_mute": false, "self_deaf": false, "self_video": false, "suppress": false,
            "mute": mute, "deaf": deaf,
        });
        root.update(
            Update::Dispatch {
                name: "VOICE_STATE_UPDATE".to_owned(),
                data,
            },
            cx,
        );
    }

    /// The account comes into `channel` with the server's `mute`.
    fn join(root: &mut Root, channel: Id, mute: bool, cx: &mut Context<Root>) {
        root.fake_guild_call(GUILD, channel);
        state(root, Some(channel), mute, false, cx);
    }

    /// The writes to the account's member record that were sent, each with its key.
    fn lifted(queue: &mut RequestQueue) -> Vec<(Value, String)> {
        let mut found = Vec::new();
        while let Some(request) = queue.try_recv() {
            match request {
                Request::RestOnce { key, method, route, body } => {
                    assert_eq!(method, reqwest::Method::PATCH);
                    assert_eq!(route, format!("/guilds/{GUILD}/members/{ME}"));
                    found.push((body.expect("a body"), key));
                }
                Request::Rest { route, .. } => {
                    assert!(!route.contains("/members/"), "sent more than once: {route}");
                }
                _ => {}
            }
        }
        found
    }

    fn bodies(queue: &mut RequestQueue) -> Vec<Value> {
        lifted(queue).into_iter().map(|(body, _)| body).collect()
    }

    fn answer(root: &mut Root, key: String, body: Value, cx: &mut Context<Root>) {
        root.update(Update::Fetched { key, body }, cx);
    }

    #[test]
    fn a_server_mute_and_a_server_deafen_are_lifted_once_each() {
        with(ALLOWED, |root, queue, cx| {
            join(root, VOICE, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), [json!({"mute": false})]);
            // The same mute in a later state is no new one.
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            state(root, Some(VOICE), false, false, cx);
            state(root, Some(VOICE), true, true, cx);
            assert_eq!(bodies(queue), [json!({"mute": false}), json!({"deaf": false})]);
            assert!(root.app_toast.is_none());
        });
    }

    #[test]
    fn each_switch_is_for_its_own() {
        with(ALLOWED, |root, queue, cx| {
            crate::plugins::update_on_this_thread(|state| {
                state.set_value(ID, "undoMute", &json!(false));
            });
            join(root, VOICE, false, cx);
            state(root, Some(VOICE), true, true, cx);
            assert_eq!(bodies(queue), [json!({"deaf": false})]);
        });
    }

    #[test]
    fn without_the_permission_nothing_is_sent_or_said() {
        with(ALLOWED & !permissions::MUTE_MEMBERS, |root, queue, cx| {
            join(root, VOICE, false, cx);
            for _ in 0..5 {
                state(root, Some(VOICE), true, false, cx);
                state(root, Some(VOICE), false, false, cx);
            }
            assert_eq!(bodies(queue), Vec::<Value>::new());
            assert!(root.app_toast.is_none());
            // The other permission is still there.
            state(root, Some(VOICE), true, true, cx);
            assert_eq!(bodies(queue), [json!({"deaf": false})]);
        });
    }

    #[test]
    fn a_mute_asked_for_here_stays() {
        with(ALLOWED, |root, queue, cx| {
            join(root, VOICE, false, cx);
            let _ = member_actions::member_patch(GUILD, ME, "mute", json!(true));
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            // It counts for that one mute: the next is somebody else's.
            state(root, Some(VOICE), false, false, cx);
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), [json!({"mute": false})]);
        });
    }

    #[test]
    fn a_mute_from_before_joining_or_of_a_stage_stays() {
        with(ALLOWED, |root, queue, cx| {
            join(root, VOICE, true, cx);
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            state(root, None, true, false, cx);

            join(root, STAGE, false, cx);
            state(root, Some(STAGE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
        });
    }

    #[test]
    fn a_call_on_another_device_is_left_alone() {
        with(ALLOWED, |root, queue, cx| {
            state(root, Some(VOICE), false, false, cx);
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
        });
    }

    #[test]
    fn the_fourth_mute_in_a_minute_stays_and_is_said_once() {
        with(ALLOWED, |root, queue, cx| {
            join(root, VOICE, false, cx);
            for _ in 0..3 {
                state(root, Some(VOICE), true, false, cx);
                assert_eq!(bodies(queue), [json!({"mute": false})]);
                state(root, Some(VOICE), false, false, cx);
            }
            assert!(root.app_toast.is_none());
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            let said = root.app_toast.take().expect("it says that it stopped");
            assert_eq!(said.message, dc_intl::t("plugin.dont-control-me.stopped"));
            state(root, Some(VOICE), false, false, cx);
            state(root, Some(VOICE), true, false, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            assert!(root.app_toast.is_none());
        });
    }

    #[test]
    fn the_number_of_the_settings_is_used_from_the_next_mute_on() {
        with(ALLOWED, |root, queue, cx| {
            let limit = |times: u32| {
                crate::plugins::update_on_this_thread(|state| {
                    state.set_value(ID, "timesPerMinute", &json!(times));
                });
            };
            let mute = |root: &mut Root, queue: &mut RequestQueue, cx: &mut Context<Root>| {
                state(root, Some(VOICE), false, false, cx);
                state(root, Some(VOICE), true, false, cx);
                bodies(queue).len()
            };
            limit(1);
            join(root, VOICE, false, cx);
            assert_eq!(mute(root, queue, cx), 1);
            assert_eq!(mute(root, queue, cx), 0);
            assert!(root.app_toast.take().is_some());
            limit(4);
            for _ in 0..3 {
                assert_eq!(mute(root, queue, cx), 1);
            }
            assert_eq!(mute(root, queue, cx), 0);
            assert!(root.app_toast.is_some());
        });
    }

    #[test]
    fn a_refusal_or_a_rate_limit_ends_it_for_the_call() {
        for failure in [
            json!({"ok": false, "status": 0, "body": null}),
            json!({"ok": false, "status": 0, "body": null, "rate_limited": true}),
        ] {
            with(ALLOWED, move |root, queue, cx| {
                join(root, VOICE, false, cx);
                state(root, Some(VOICE), true, false, cx);
                let (_, key) = lifted(queue).pop().expect("a request");
                answer(root, key.clone(), failure.clone(), cx);
                assert_eq!(bodies(queue), Vec::<Value>::new(), "not tried again");
                state(root, Some(VOICE), false, false, cx);
                state(root, Some(VOICE), true, false, cx);
                assert_eq!(bodies(queue), Vec::<Value>::new());
                assert!(root.app_toast.is_none());

                // The next call starts anew, and a late answer of the one before does not end it.
                state(root, None, false, false, cx);
                join(root, VOICE, false, cx);
                answer(root, key, failure, cx);
                state(root, Some(VOICE), true, false, cx);
                assert_eq!(bodies(queue), [json!({"mute": false})]);
            });
        }
    }

    #[test]
    fn off_it_does_nothing() {
        with(ALLOWED, |root, queue, cx| {
            crate::plugins::update_on_this_thread(|state| state.set_enabled(ID, false));
            join(root, VOICE, false, cx);
            state(root, Some(VOICE), true, true, cx);
            assert_eq!(bodies(queue), Vec::<Value>::new());
            assert!(root.app_toast.is_none());
        });
    }
}
