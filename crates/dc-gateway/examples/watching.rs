//! What a gateway session costs beside the one on screen, against an invented gateway in a process of its own.
//!
//! `watching <small|large> <watching|full> <sessions>`: opens the sessions one after the other and prints the memory
//! of the process after each, then the processor time of a stream of events and of a quiet spell. `full` is a session
//! as the open account has it, with its stores. No account, no window, nothing beyond 127.0.0.1.

use anyhow::{Context, Result, bail};
use dc_gateway::{Command, Config, Event};
use dc_proto::etf;
use dc_proto::identity::{IdentifyState, Identity};
use dc_proto::secrets::Token;
use dc_state::{Stores, watch::Watch};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

#[global_allocator]
static ALLOC: dc_proto::scratch::Alloc = dc_proto::scratch::Alloc;

const EVENTS: u64 = 20_000;

struct Size {
    guilds: u64,
    channels: u64,
    roles: u64,
    emojis: u64,
    people: u64,
    read: u64,
}

fn size(name: &str) -> Result<Size> {
    Ok(match name {
        "small" => Size { guilds: 8, channels: 30, roles: 15, emojis: 20, people: 60, read: 300 },
        "large" => Size { guilds: 150, channels: 90, roles: 60, emojis: 80, people: 1500, read: 9000 },
        other => bail!("no account named {other}"),
    })
}

fn person(id: u64) -> Value {
    json!({"id": id.to_string(), "username": format!("person{id}"), "global_name": format!("Person {id}"),
        "avatar": format!("{:032x}", id * 7919), "discriminator": "0", "public_flags": 0, "bot": false,
        "avatar_decoration_data": null, "collectibles": null, "primary_guild": null, "display_name_styles": null})
}

fn snowflake(kind: u64, guild: u64, index: u64) -> String {
    (1_100_000_000_000_000_000 + kind * 10_000_000 + guild * 10_000 + index).to_string()
}

fn ready(size: &Size) -> Value {
    let guilds: Vec<Value> = (0..size.guilds)
        .map(|guild| {
            let id = snowflake(1, guild, 0);
            let channels: Vec<Value> = (0..size.channels)
                .map(|index| {
                    let overwrites: Vec<Value> = (0..4)
                        .map(|role| json!({"id": snowflake(3, guild, role), "type": 0, "allow": "1024", "deny": "2048"}))
                        .collect();
                    json!({"id": snowflake(2, guild, index), "type": if index % 10 == 0 { 4 } else if index % 5 == 0 { 2 } else { 0 },
                        "name": format!("channel-number-{index}"), "position": index, "flags": 0,
                        "parent_id": (index % 10 != 0).then(|| snowflake(2, guild, index / 10 * 10)),
                        "topic": (index % 3 == 0).then_some("What this channel is for, in a sentence or two of text"),
                        "last_message_id": snowflake(9, guild, index), "rate_limit_per_user": 0,
                        "permission_overwrites": overwrites})
                })
                .collect();
            let roles: Vec<Value> = (0..size.roles)
                .map(|index| {
                    json!({"id": snowflake(3, guild, index), "name": format!("role number {index}"), "permissions": "104324673",
                        "position": index, "color": 3447003, "colors": {"primary_color": 3447003, "secondary_color": null, "tertiary_color": null},
                        "hoist": false, "managed": false, "mentionable": true, "icon": null, "unicode_emoji": null, "flags": 0, "tags": {}})
                })
                .collect();
            let emojis: Vec<Value> = (0..size.emojis)
                .map(|index| json!({"id": snowflake(4, guild, index), "name": format!("emoji_{index}"), "roles": [], "require_colons": true, "managed": false, "animated": false, "available": true}))
                .collect();
            json!({"id": id, "joined_at": "2024-01-02T03:04:05.000000+00:00", "large": true, "member_count": 5000,
                "premium_subscription_count": 14, "data_mode": "full", "version": 1767000000000u64, "lazy": true,
                "properties": {"id": id, "name": format!("Server number {guild}"), "icon": format!("{:032x}", guild * 7919),
                    "owner_id": "1", "default_message_notifications": u64::from(guild % 4 != 0), "description": "A server",
                    "features": ["COMMUNITY", "NEWS", "INVITE_SPLASH", "ANIMATED_ICON"], "verification_level": 2, "nsfw_level": 0},
                "channels": channels, "roles": roles, "emojis": emojis, "stickers": [], "threads": [],
                "stage_instances": [], "guild_scheduled_events": []})
        })
        .collect();
    let members: Vec<Value> = (0..size.guilds)
        .map(|guild| json!([{"user_id": "1", "nick": null, "roles": [snowflake(3, guild, 1), snowflake(3, guild, 2)], "joined_at": "2024-01-02T03:04:05.000000+00:00", "flags": 0}]))
        .collect();
    let read: Vec<Value> = (0..size.read)
        .map(|index| json!({"id": snowflake(2, index % size.guilds, index / size.guilds), "last_message_id": snowflake(9, 0, 0),
            "mention_count": u64::from(index % 500 == 1), "last_viewed": 4000, "last_pin_timestamp": "2025-01-01T00:00:00+00:00", "flags": 0}))
        .collect();
    let settings: Vec<Value> = (0..size.guilds)
        .map(|guild| {
            let overrides: Vec<Value> = (0..5).map(|index| json!({"channel_id": snowflake(2, guild, index), "message_notifications": 3, "muted": index == 3, "mute_config": null, "collapsed": false, "flags": 0})).collect();
            json!({"guild_id": snowflake(1, guild, 0), "muted": guild % 3 == 0, "mute_config": null, "message_notifications": 3,
                "suppress_everyone": false, "suppress_roles": false, "mobile_push": true, "flags": 0, "version": 5, "channel_overrides": overrides})
        })
        .collect();
    json!({
        "v": 9, "session_id": "invented", "resume_gateway_url": "wss://gateway.discord.gg", "qos_token": null,
        "user": person(1), "user_settings_proto": "", "guilds": guilds, "merged_members": members,
        "users": (2..2 + size.people).map(person).collect::<Vec<_>>(),
        "relationships": (2..2 + size.people / 2).map(|id| json!({"id": id.to_string(), "type": 1, "nickname": null, "since": "2024-01-01T00:00:00+00:00", "user_ignored": false, "is_spam_request": false})).collect::<Vec<_>>(),
        "private_channels": [], "read_state": {"entries": read, "partial": false, "version": 9},
        "user_guild_settings": {"entries": settings, "partial": false, "version": 9},
        "apex_experiments": {"assignments": (0..1200).map(|index| json!([index * 7919, 0, 1, 0, 0])).collect::<Vec<_>>()},
        "sessions": [], "notification_settings": {"flags": 0},
    })
}

fn supplement(size: &Size) -> Value {
    let channels: Vec<Value> = (2..2 + size.people)
        .map(|id| json!({"id": snowflake(6, 0, id), "type": if id % 12 == 0 { 3 } else { 1 }, "recipient_ids": [id.to_string(), (id + 1).to_string()],
            "last_message_id": snowflake(9, 1, id), "flags": 0, "is_spam": false}))
        .collect();
    let members: Vec<Value> = (0..size.guilds).map(|_| json!([])).collect();
    let presences: Vec<Value> = (2..2 + size.people / 4)
        .map(|id| json!({"user_id": id.to_string(), "status": "online", "client_status": {"desktop": "online"}, "activities": []}))
        .collect();
    json!({"lazy_private_channels": channels, "merged_members": members, "merged_presences": {"friends": presences, "guilds": []}, "guilds": []})
}

/// The events of a busy account: mostly presences and typing, some messages, few of which notify.
fn event(index: u64, size: &Size) -> (&'static str, Value) {
    let guild = index % size.guilds;
    let channel = snowflake(2, guild, 1 + index % 3);
    let author = person(2 + index % size.people);
    match index % 10 {
        0..=5 => ("PRESENCE_UPDATE", json!({"user": {"id": author["id"]}, "guild_id": snowflake(1, guild, 0), "status": "online", "client_status": {"desktop": "online"},
            "activities": [{"type": 0, "id": "a", "name": "A game", "created_at": 1767000000000u64, "details": "In a match", "state": "Round 3", "timestamps": {"start": 1767000000000u64}}]})),
        6 => ("TYPING_START", json!({"channel_id": channel, "guild_id": snowflake(1, guild, 0), "user_id": author["id"], "timestamp": 1767000000})),
        7 => ("PASSIVE_UPDATE_V2", json!({"guild_id": snowflake(1, guild, 0), "updated_channels": [{"id": channel, "last_message_id": snowflake(9, 2, index)}], "updated_voice_states": [], "removed_voice_states": [], "updated_members": []})),
        _ => ("MESSAGE_CREATE", json!({"id": snowflake(9, 3, index), "channel_id": channel, "guild_id": snowflake(1, guild, 0), "type": 0, "flags": 0, "tts": false,
            "author": author, "member": {"roles": [], "nick": null, "joined_at": "2024-01-02T03:04:05.000000+00:00"}, "content": "A message of about the usual length, with nothing special in it",
            "mentions": [], "mention_roles": [], "mention_everyone": false, "attachments": [], "embeds": [], "pinned": false, "timestamp": "2026-12-30T12:00:00.000000+00:00", "nonce": "1"})),
    }
}

enum Packer {
    Zstd(zstd::stream::raw::Encoder<'static>),
    Zlib(flate2::Compress),
}

impl Packer {
    fn pack(&mut self, value: &Value) -> Vec<u8> {
        use zstd::stream::raw::{InBuffer, Operation, OutBuffer};
        let data = etf::pack(value);
        let mut out = vec![0; data.len() + (1 << 17)];
        match self {
            Self::Zstd(encoder) => {
                let mut input = InBuffer::around(&data);
                let mut output = OutBuffer::around(out.as_mut_slice());
                while input.pos() < data.len() {
                    encoder.run(&mut input, &mut output).expect("zstd");
                }
                while encoder.flush(&mut output).expect("zstd") != 0 {}
                let written = output.pos();
                out.truncate(written);
            }
            Self::Zlib(encoder) => {
                let before = encoder.total_out();
                encoder.compress(&data, &mut out, flate2::FlushCompress::Sync).expect("zlib");
                out.truncate((encoder.total_out() - before) as usize);
            }
        }
        out
    }
}

/// The gateway: READY on IDENTIFY, `EVENTS` events when the client sends op 41, and an ACK for every heartbeat.
async fn serve(size: Size) -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    println!("{}", listener.local_addr()?.port());
    let size = Arc::new(size);
    loop {
        let (stream, _) = listener.accept().await?;
        let size = size.clone();
        tokio::spawn(async move {
            let mut request = [0; 512];
            let read = stream.peek(&mut request).await.unwrap_or(0);
            let zlib = request[..read].windows(4).any(|part| part == b"zlib");
            let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let mut packer = if zlib {
                Packer::Zlib(flate2::Compress::new(flate2::Compression::default(), true))
            } else {
                Packer::Zstd(zstd::stream::raw::Encoder::new(3).expect("zstd"))
            };
            let hello = packer.pack(&json!({"op": 10, "s": null, "t": null, "d": {"heartbeat_interval": 41250}}));
            let _ = socket.send(Message::binary(hello)).await;
            while let Some(Ok(frame)) = socket.next().await {
                let Message::Binary(bytes) = frame else { continue };
                let payload = etf::unpack(&bytes).expect("the client's frame");
                match payload["op"].as_u64() {
                    Some(2) => {
                        for (name, data) in [("READY", ready(&size)), ("READY_SUPPLEMENTAL", supplement(&size))] {
                            let plain = json!({"op": 0, "s": 1, "t": name, "d": data});
                            let packed = packer.pack(&plain);
                            eprintln!("  {name}: {} KB, {} KB packed", etf::pack(&plain).len() / 1024, packed.len() / 1024);
                            let _ = socket.send(Message::binary(packed)).await;
                        }
                    }
                    Some(40) => {
                        let ack = packer.pack(&json!({"op": 11, "s": null, "t": null, "d": null}));
                        let _ = socket.send(Message::binary(ack)).await;
                    }
                    // `CALL_CONNECT` stands in for "start the events" here.
                    Some(13) => {
                        for index in 0..EVENTS {
                            let (name, data) = event(index, &size);
                            let packed = packer.pack(&json!({"op": 0, "s": 2 + index, "t": name, "d": data}));
                            let _ = socket.send(Message::binary(packed)).await;
                        }
                        let last = packer.pack(&json!({"op": 0, "s": 2 + EVENTS, "t": "MESSAGE_ACK", "d": {"channel_id": "1", "message_id": "1"}}));
                        let _ = socket.send(Message::binary(last)).await;
                    }
                    _ => {}
                }
            }
        });
    }
}

#[cfg(windows)]
mod system {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        sizes: [usize; 8],
        private: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, size: u32) -> i32;
        fn GetProcessTimes(process: isize, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }

    /// Private bytes now and at their highest.
    pub fn memory() -> (usize, usize) {
        let mut counters = Counters::default();
        let size = size_of::<Counters>() as u32;
        // SAFETY: the counters are as large as the size says.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        (counters.private, counters.sizes[7])
    }

    pub fn processor() -> std::time::Duration {
        let (mut created, mut exited, mut kernel, mut user) = (0, 0, 0, 0);
        // SAFETY: four places for the four times.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
        std::time::Duration::from_nanos((kernel + user) * 100)
    }
}

#[cfg(not(windows))]
mod system {
    fn field(path: &str, name: &str) -> usize {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let line = text.lines().find(|line| line.starts_with(name));
        line.and_then(|line| line.split_whitespace().nth(1)?.parse::<usize>().ok()).unwrap_or(0) * 1024
    }

    pub fn memory() -> (usize, usize) {
        (field("/proc/self/status", "RssAnon:"), field("/proc/self/status", "VmHWM:"))
    }

    pub fn processor() -> std::time::Duration {
        let text = std::fs::read_to_string("/proc/self/schedstat").unwrap_or_default();
        let run = text.split_whitespace().next().and_then(|text| text.parse().ok());
        std::time::Duration::from_nanos(run.unwrap_or(0))
    }
}

fn mb(bytes: usize) -> f64 {
    bytes as f64 / 1_048_576.
}

/// One session with what listens to it; counts what it heard and tells when the events are over.
fn open(watching: bool, heard: Arc<AtomicU64>, stages: tokio::sync::mpsc::UnboundedSender<&'static str>) -> tokio::sync::mpsc::UnboundedSender<Command> {
    let config = Config {
        token: Token::new("invented"),
        identity: Identity::new(),
        state: IdentifyState::default(),
    };
    let (commands, mut events) = if watching {
        dc_gateway::spawn_watching(config, dc_state::watch::reads)
    } else {
        dc_gateway::spawn(config)
    };
    tokio::spawn(async move {
        let mut watch = Watch::default();
        let mut stores = Stores::default();
        while let Some(event) = events.recv().await {
            if let Event::Dispatch { name, mut data } = event {
                let stage = match name.as_str() {
                    "READY_SUPPLEMENTAL" => Some("ready"),
                    "MESSAGE_ACK" => Some("events"),
                    _ => None,
                };
                if watching {
                    if watch.dispatch(&name, &mut data, chrono::Utc::now()).notify {
                        heard.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    stores.dispatch(&name, &data);
                    drop(stores.take_spent());
                }
                if let Some(stage) = stage {
                    let _ = stages.send(stage);
                }
            }
        }
    });
    commands
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    dc_proto::scratch::release_empty();
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (account, watching, sessions) = match words[..] {
        ["serve", account] => return serve(size(account)?).await,
        [account, mode, sessions] => (account, mode == "watching", sessions.parse::<usize>()?),
        _ => bail!("usage: watching <small|large> <watching|full> <sessions>"),
    };
    size(account)?;
    let mut server = std::process::Command::new(std::env::current_exe()?)
        .args(["serve", account])
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut port = String::new();
    BufReader::new(server.stdout.take().context("the server's output")?).read_line(&mut port)?;
    dc_proto::replay::set_endpoint(&format!("http://127.0.0.1:{}", port.trim()));

    let heard = Arc::new(AtomicU64::new(0));
    let (stages, mut stage) = tokio::sync::mpsc::unbounded_channel();
    settle().await;
    let mut before = system::memory().0;
    println!("no session: {:.2} MB", mb(before));
    let mut open_sessions = Vec::new();
    for session in 1..=sessions {
        let busy = system::processor();
        open_sessions.push(open(watching, heard.clone(), stages.clone()));
        stage.recv().await.context("the session ended")?;
        settle().await;
        let (now, peak) = system::memory();
        println!(
            "session {session}: {:+.2} MB at rest, {:.2} MB at the highest so far, {:.0} ms of processor time",
            mb(now) - mb(before),
            mb(peak),
            (system::processor() - busy).as_secs_f64() * 1000.
        );
        before = now;
    }
    let busy = system::processor();
    let began = Instant::now();
    for session in &open_sessions {
        let _ = session.send(Command::Send { op: dc_proto::op::Op::CallConnect, data: Value::Null });
        stage.recv().await.context("the session ended")?;
    }
    let spent = system::processor() - busy;
    println!(
        "{EVENTS} events: {:.1} us each, {:.2} s in all, {} notify",
        spent.as_secs_f64() * 1e6 / (EVENTS as f64 * sessions as f64),
        began.elapsed().as_secs_f64(),
        heard.load(Ordering::Relaxed)
    );
    settle().await;
    println!("after them: {:+.2} MB", mb(system::memory().0) - mb(before));
    let busy = system::processor();
    tokio::time::sleep(Duration::from_secs(20)).await;
    println!("20 quiet seconds: {:.1} ms of processor time", (system::processor() - busy).as_secs_f64() * 1000.);
    server.kill()?;
    Ok(())
}
