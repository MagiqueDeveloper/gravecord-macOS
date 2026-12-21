//! Capture only: a crowded voice server for the perf harness, sent as gateway dispatches through the update channel the
//! gateway itself feeds, so every store and view takes the path a real server's traffic takes.
//!
//! `crowd load <big> <small>` puts `big` made-up people in the fixture server's General voice channel and `small` in a
//! made-up second voice channel (Lounge): their members and presences in one GUILD_MEMBERS_CHUNK, one
//! VOICE_STATE_UPDATE each, and a member list page (GUILD_MEMBER_LIST_UPDATE SYNC of `everyone`, 0 to 99). About one in
//! ten streams, one in twenty has a camera on, two in five are muted.
//!
//! `crowd pump <voice> <presence> <speaking>` starts a thread that sends, each second, `voice` VOICE_STATE_UPDATEs
//! (mute, deafen, camera, stream, leave and come back), `presence` PRESENCE_UPDATEs (with the member list UPDATE for a
//! person on its page) and `speaking` speaking changes of eight talkers in General, as the voice connection of the call
//! this client is in reports them (none when not in a call). `crowd stop` ends it.
//!
//! `crowd hide on|off` is Hide Names of General, `crowd members on|off` the member list, `crowd state` the counts.

use super::Root;
use crate::net::Update;
use dc_state::Id;
use gpui::Context;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// The fixture server, its General voice channel and General's category (`callsim start guild` and `voice join` use
/// the same channel).
const GUILD: Id = 1_568_692_564_637_524_109;
const GENERAL: Id = 1_568_692_565_136_375_901;
const CATEGORY: Id = 1_568_692_565_136_375_899;
/// The made-up second voice channel.
const LOUNGE: Id = 1_590_000_000_000_000_001;
const FIRST_USER: Id = 1_590_000_000_000_010_000;
/// The people on the member list page the load sends (`SYNC` of 0 to 99: the group row, then 99 people).
const PAGE: usize = 99;
const TALKERS: usize = 8;

const WORDS: [&str; 24] = [
    "amber", "basil", "cedar", "delta", "ember", "fable", "gamma", "harbor", "indigo", "juniper", "kestrel", "lumen",
    "marble", "nova", "onyx", "pixel", "quartz", "raven", "sable", "tundra", "umber", "velvet", "willow", "zephyr",
];
const GAMES: [(&str, &str); 6] = [
    ("Rocket League", "356877880938070016"),
    ("Valorant", "700136079562375258"),
    ("Minecraft", "356875570916753438"),
    ("Counter-Strike 2", "1158877933042143272"),
    ("Fortnite", "432980957394370572"),
    ("Apex Legends", "542075586886107149"),
];
const STATUSES: [&str; 3] = ["online", "idle", "dnd"];

/// The running pump's stop flag.
static PUMP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
/// The people of the last load, for the pump.
static PEOPLE: Mutex<Vec<Person>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct Person {
    id: Id,
    /// Where the person stays; `present` says whether they are in it right now.
    home: Id,
    present: bool,
    mute: bool,
    deaf: bool,
    video: bool,
    stream: bool,
    status: usize,
    /// 0: none, 1..=6: a game, 7: listening on Spotify, 8: a custom status.
    activity: usize,
}

/// xorshift64*: the same people and the same events every run.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn user(index: usize) -> Value {
    let id = FIRST_USER + index as Id;
    let word = WORDS[index % WORDS.len()];
    let other = WORDS[(index / WORDS.len() + 7) % WORDS.len()];
    json!({
        "id": id.to_string(),
        "username": format!("{word}{other}{index}"),
        "global_name": format!("{} {other} {index}", word[..1].to_uppercase() + &word[1..]),
        "discriminator": "0",
        // Every other person has a picture of their own; the rest take a default avatar.
        "avatar": index.is_multiple_of(2).then(|| format!("{:032x}", (id as u128).wrapping_mul(0x9E37_79B9_7F4A_7C15))),
        "public_flags": 0,
        "bot": false,
    })
}

fn activities(person: &Person) -> Value {
    match person.activity {
        1..=6 => {
            let (name, app) = GAMES[person.activity - 1];
            json!([{"type": 0, "name": name, "application_id": app, "id": format!("crowd-{}", person.id),
                "created_at": 1_796_900_000_000u64, "timestamps": {"start": 1_796_900_000_000u64}}])
        }
        7 => json!([{"type": 2, "name": "Spotify", "id": "spotify:1", "party": {"id": format!("spotify:{}", person.id)},
            "details": "a song", "state": "an artist", "assets": {"large_text": "an album"},
            "timestamps": {"start": 1_796_900_000_000u64, "end": 1_796_900_200_000u64}}]),
        8 => json!([{"type": 4, "name": "Custom Status", "id": "custom", "state": "in the big call"}]),
        _ => json!([]),
    }
}

fn presence(person: &Person) -> Value {
    let status = STATUSES[person.status];
    json!({
        "user": {"id": person.id.to_string()},
        "guild_id": GUILD.to_string(),
        "status": status,
        "activities": activities(person),
        "client_status": {"desktop": status},
    })
}

fn member(index: usize, person: &Person) -> Value {
    json!({
        "user": user(index),
        // One in six has a server nickname.
        "nick": index.is_multiple_of(6).then(|| format!("nick {index}")),
        "roles": [],
        "joined_at": "2026-11-20T12:00:00.000000+00:00",
        "deaf": false,
        "mute": false,
        "flags": 0,
        "pending": false,
        "avatar": null,
        "presence": presence(person),
    })
}

fn voice_state(index: usize, person: &Person) -> Value {
    json!({
        "guild_id": GUILD.to_string(),
        "channel_id": person.present.then(|| person.home.to_string()),
        "user_id": person.id.to_string(),
        "session_id": format!("crowd-session-{index}"),
        "deaf": false,
        "mute": false,
        "self_deaf": person.deaf,
        "self_mute": person.mute,
        "self_video": person.video,
        "self_stream": person.stream,
        "suppress": false,
        "request_to_speak_timestamp": null,
        "member": {"user": user(index), "nick": index.is_multiple_of(6).then(|| format!("nick {index}")), "roles": [],
            "joined_at": "2026-11-20T12:00:00.000000+00:00", "deaf": false, "mute": false, "flags": 0},
    })
}

fn people(big: usize, small: usize) -> Vec<Person> {
    let mut dice = Dice(0x5EED_0000_0000_0062);
    (0..big + small)
        .map(|index| {
            let roll = dice.below(100);
            Person {
                id: FIRST_USER + index as Id,
                home: if index < big { GENERAL } else { LOUNGE },
                present: true,
                mute: roll < 40,
                deaf: roll < 10,
                video: (40..45).contains(&roll),
                stream: (50..60).contains(&roll),
                status: dice.below(STATUSES.len()),
                activity: dice.below(9),
            }
        })
        .collect()
}

/// Members and online members of the page: everyone made up here, all online.
fn list_counts(people: &[Person]) -> (usize, usize) {
    (people.len(), people.len())
}

fn dispatch(updates: &UnboundedSender<Update>, name: &str, data: Value) -> bool {
    updates
        .send(Update::Dispatch {
            name: name.to_owned(),
            data,
        })
        .is_ok()
}

fn pump(
    updates: UnboundedSender<Update>,
    mut people: Vec<Person>,
    rates: [f64; 3],
    generation: Option<u64>,
    stop: Arc<AtomicBool>,
) {
    let mut dice = Dice(0x5EED_0000_0000_0063);
    let talkers: Vec<Id> = people
        .iter()
        .filter(|person| person.home == GENERAL)
        .take(TALKERS)
        .map(|person| person.id)
        .collect();
    let mut speaking = vec![false; talkers.len()];
    let periods = rates.map(|rate| (rate > 0.).then(|| Duration::from_secs_f64(1. / rate)));
    let started = Instant::now();
    let mut due = periods.map(|period| period.map(|period| started + period));
    let (members, online) = list_counts(&people);
    while !stop.load(Ordering::Relaxed) {
        let Some((kind, at)) = due
            .iter()
            .enumerate()
            .filter_map(|(kind, at)| Some((kind, (*at)?)))
            .min_by_key(|(_, at)| *at)
        else {
            return;
        };
        let now = Instant::now();
        if at > now {
            std::thread::sleep((at - now).min(Duration::from_millis(50)));
            continue;
        }
        due[kind] = periods[kind].map(|period| at + period);
        let sent = match kind {
            0 => {
                let index = dice.below(people.len());
                let person = &mut people[index];
                if person.present {
                    match dice.below(100) {
                        0..60 => person.mute = !person.mute,
                        60..75 => person.deaf = !person.deaf,
                        75..85 => person.video = !person.video,
                        85..92 => person.stream = !person.stream,
                        _ => person.present = false,
                    }
                } else {
                    person.present = true;
                }
                let data = voice_state(index, person);
                dispatch(&updates, "VOICE_STATE_UPDATE", data)
            }
            1 => {
                let index = dice.below(people.len());
                let person = &mut people[index];
                person.activity = dice.below(9);
                if dice.below(4) == 0 {
                    person.status = dice.below(STATUSES.len());
                }
                let mut sent = dispatch(&updates, "PRESENCE_UPDATE", presence(person));
                let person = person.clone();
                if index < PAGE {
                    sent &= dispatch(
                        &updates,
                        "GUILD_MEMBER_LIST_UPDATE",
                        json!({
                            "guild_id": GUILD.to_string(), "id": "everyone",
                            "member_count": members, "online_count": online,
                            "groups": [{"id": "online", "count": online}],
                            "ops": [{"op": "UPDATE", "index": index + 1, "item": {"member": member(index, &person)}}],
                        }),
                    );
                }
                sent
            }
            _ => {
                let Some(generation) = generation.filter(|_| !talkers.is_empty()) else {
                    due[kind] = None;
                    continue;
                };
                let which = dice.below(talkers.len());
                speaking[which] = !speaking[which];
                updates
                    .send(Update::Voice(
                        generation,
                        dc_voice::Event::SpeakingChanged {
                            user_id: talkers[which],
                            speaking: speaking[which],
                        },
                    ))
                    .is_ok()
            }
        };
        if !sent {
            return;
        }
    }
}

fn stop_pump() -> bool {
    match PUMP.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some(stop) => {
            stop.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

impl Root {
    /// The `crowd` harness steps (see the module).
    pub(crate) fn script_crowd(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["load", big, small] => {
                let (Ok(big), Ok(small)) = (big.parse::<usize>(), small.parse::<usize>()) else {
                    return "usage: crowd load <big> <small>".to_owned();
                };
                self.crowd_load(big, small)
            }
            ["pump", voice, presence, speaking] => {
                let (Ok(voice), Ok(presence), Ok(speaking)) =
                    (voice.parse::<f64>(), presence.parse::<f64>(), speaking.parse::<f64>())
                else {
                    return "usage: crowd pump <voice/s> <presence/s> <speaking/s>".to_owned();
                };
                let people = PEOPLE.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if people.is_empty() {
                    return "crowd load first".to_owned();
                }
                stop_pump();
                let generation = self.call.as_ref().map(|call| call.generation);
                let stop = Arc::new(AtomicBool::new(false));
                *PUMP.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop.clone());
                let updates = self.updates.clone();
                let spawned = std::thread::Builder::new()
                    .name("crowd-pump".to_owned())
                    .spawn(move || pump(updates, people, [voice, presence, speaking], generation, stop));
                match spawned {
                    Ok(_) => format!(
                        "pumping {voice} voice states, {presence} presences, {} speaking changes a second",
                        if generation.is_some() { speaking } else { 0. }
                    ),
                    Err(error) => format!("no pump: {error}"),
                }
            }
            ["stop"] => {
                if stop_pump() {
                    "pump stopped".to_owned()
                } else {
                    "no pump".to_owned()
                }
            }
            ["hide", value @ ("on" | "off")] => {
                let mut stored = crate::storage::get(super::context_menu::HIDDEN_NAMES)
                    .unwrap_or_else(|| json!({}));
                if *value == "on" {
                    stored[GENERAL.to_string()] = json!(true);
                } else if let Some(map) = stored.as_object_mut() {
                    map.remove(&GENERAL.to_string());
                }
                crate::storage::set(super::context_menu::HIDDEN_NAMES, stored);
                cx.notify();
                format!("hide names {value}: {}", self.names_hidden(GENERAL))
            }
            ["members", value @ ("on" | "off")] => {
                self.show_members = *value == "on";
                cx.notify();
                format!("member list {value}")
            }
            ["state"] => format!(
                "general={} lounge={} speaking={} pump={}",
                self.stores.voice_members(GUILD, GENERAL).len(),
                self.stores.voice_members(GUILD, LOUNGE).len(),
                self.speaking.len(),
                PUMP.lock().unwrap_or_else(|e| e.into_inner()).is_some()
            ),
            _ => "usage: crowd load|pump|stop|hide|members|state".to_owned(),
        }
    }

    fn crowd_load(&mut self, big: usize, small: usize) -> String {
        let people = people(big, small);
        let updates = self.updates.clone();
        let mut sent = dispatch(
            &updates,
            "CHANNEL_CREATE",
            json!({
                "id": LOUNGE.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "Lounge",
                "position": 1, "parent_id": CATEGORY.to_string(), "permission_overwrites": [],
                "bitrate": 64000, "user_limit": 0, "rtc_region": null, "nsfw": false, "flags": 0,
            }),
        );
        let members: Vec<Value> = people
            .iter()
            .enumerate()
            .map(|(index, person)| {
                let mut member = member(index, person);
                if let Some(fields) = member.as_object_mut() {
                    fields.remove("presence");
                }
                member
            })
            .collect();
        let presences: Vec<Value> = people.iter().map(presence).collect();
        sent &= dispatch(
            &updates,
            "GUILD_MEMBERS_CHUNK",
            json!({"guild_id": GUILD.to_string(), "members": members, "presences": presences,
                "chunk_index": 0, "chunk_count": 1}),
        );
        for (index, person) in people.iter().enumerate() {
            sent &= dispatch(&updates, "VOICE_STATE_UPDATE", voice_state(index, person));
        }
        let (member_count, online) = list_counts(&people);
        let mut items = Vec::new();
        items.push(json!({"group": {"id": "online", "count": online}}));
        items.extend(
            people
                .iter()
                .enumerate()
                .take(PAGE)
                .map(|(index, person)| json!({"member": member(index, person)})),
        );
        sent &= dispatch(
            &updates,
            "GUILD_MEMBER_LIST_UPDATE",
            json!({
                "guild_id": GUILD.to_string(), "id": "everyone",
                "member_count": member_count, "online_count": online,
                "groups": [{"id": "online", "count": online}],
                "ops": [{"op": "SYNC", "range": [0, 99], "items": items}],
            }),
        );
        *PEOPLE.lock().unwrap_or_else(|e| e.into_inner()) = people;
        if sent {
            format!("loaded {big} people in General and {small} in Lounge")
        } else {
            "the update channel is closed".to_owned()
        }
    }
}
