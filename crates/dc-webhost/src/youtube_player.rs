//! The messages of YouTube's embedded player: what its own iframe API script (`www-widgetapi.js`) posts to the frame
//! and reads back, without that script. A message to the player is a JSON text; so is every answer.
//!
//! The player answers nothing until it heard `listening`, so that is posted until the first answer
//! ([`Command::Listen`]). From then on it reports by itself: `initialDelivery` once, `infoDelivery` for everything that
//! changes (the time about twice a second), `apiInfoDelivery` for the captions, and the events subscribed to
//! ([`EVENTS`]).
//!
//! What that API has no word for is said by our own script inside the player's page (`youtube_frame`), in messages
//! that carry `gravecord: 1`: [`Report::Details`] and the commands from [`Command::Tell`] on. They come from the same
//! page as the player's own, and are trusted as little: every length is bounded here, and what does not read is left
//! out.

use serde_json::{Value, json};

/// The sites a player can come from: the second is where a refused embed is taken to
/// ([`crate::YoutubeEmbedPolicy::fix_blocked_embeds`]). Messages from anywhere else are not read.
pub const ORIGINS: [&str; 2] = [
    "https://www.youtube.com",
    "https://www.youtube-nocookie.com",
];

/// The events to subscribe to once the player answered.
pub const EVENTS: [&str; 6] = [
    "onReady",
    "onStateChange",
    "onAdStateChange",
    "onError",
    "onApiChange",
    "onAutoplayBlocked",
];

/// The keys of the player's page that our script tells of.
pub const KEYS: [&str; 23] = [
    "space", "left", "right", "up", "down", "k", "j", "l", "m", "c", "f", "<", ">", "0", "1", "2", "3", "4", "5",
    "6", "7", "8", "9",
];

/// A caption track the player offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// Its name in the player's list ("English", "English (auto-generated)").
    pub name: String,
    /// The track as the player described it, which is also how it is chosen.
    pub track: Value,
}

/// What one `infoDelivery` or `initialDelivery` says; a field it leaves out has not changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// The state of the video, not of an advertisement before it.
    pub state: Option<i64>,
    /// The time of what plays: during an advertisement, the advertisement's.
    pub position: Option<f64>,
    /// The length of the video, also while an advertisement plays.
    pub duration: Option<f64>,
    /// The length of what plays.
    pub playing_duration: Option<f64>,
    /// The share of what plays that is loaded, 0 to 1.
    pub loaded: Option<f64>,
    pub rate: Option<f64>,
    pub rates: Option<Vec<f64>>,
    /// The volume the player stands at, 0 to 100, and whether it is muted.
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub live: Option<bool>,
}

/// A quality the player offers for its video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quality {
    /// The player's name of it (`hd1080`), which it is chosen by.
    pub level: String,
    /// What YouTube's menu calls it ("1080p60", "1440p60 HDR").
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioTrack {
    pub id: String,
    pub name: String,
    pub chosen: bool,
}

/// A language the captions can be translated to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub code: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    /// Where it starts, in milliseconds.
    pub at: u64,
    pub title: String,
}

/// What our script says of the player's video. A piece the page does not have is empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub video: Option<String>,
    pub qualities: Vec<Quality>,
    /// The quality chosen last, in this video or one before it: a level, or `auto`.
    pub wish: Option<String>,
    /// The level that plays now, and the size of its picture.
    pub quality: Option<String>,
    pub size: Option<(u64, u64)>,
    pub audio: Vec<AudioTrack>,
    pub languages: Vec<Language>,
    /// The size of the captions' text, in steps of a quarter from the usual one.
    pub text: Option<i64>,
    /// Whether the volume is kept even, when the video has such a sound.
    pub stable: Option<bool>,
    pub looped: Option<bool>,
    /// Whether "Stats for nerds" show.
    pub stats: Option<bool>,
    /// Where the pictures of the video's moments are, as the player describes it.
    pub board: Option<String>,
    pub chapters: Vec<Chapter>,
}

/// What a message of the player says.
#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    /// The player's page asks to be listened to again.
    Asks,
    Ready,
    Info(Box<Info>),
    /// -1 unstarted, 0 over, 1 playing, 2 paused, 3 loading, 5 cued.
    State(i64),
    /// The same for an advertisement.
    AdState(i64),
    /// The caption tracks of what plays: none while an advertisement does.
    Captions(Vec<Track>),
    Details(Box<Details>),
    /// A key was pressed in the player's page: one of [`KEYS`].
    Key(&'static str),
    /// The browser did not let the video start by itself.
    AutoplayBlocked,
    /// 2, 5, 100, 101, 150 or 153: it cannot play here.
    Error(i64),
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn info(info: &Value) -> Info {
    let progress = &info["progressState"];
    Info {
        state: info["playerState"].as_i64(),
        position: number(&info["currentTime"]),
        duration: number(&info["duration"]),
        playing_duration: number(&progress["duration"]),
        loaded: number(&info["videoLoadedFraction"]),
        rate: number(&info["playbackRate"]),
        rates: info["availablePlaybackRates"]
            .as_array()
            .map(|rates| rates.iter().filter_map(number).collect()),
        volume: number(&info["volume"]),
        muted: info["muted"].as_bool(),
        live: info["videoData"]["isLive"].as_bool(),
    }
}

fn tracks(list: &Value) -> Vec<Track> {
    let Some(list) = list.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|track| {
            let name = track["displayName"]
                .as_str()
                .or_else(|| track["languageName"].as_str())
                .or_else(|| track["languageCode"].as_str())?;
            track["languageCode"].as_str()?;
            Some(Track {
                name: name.to_owned(),
                track: track.clone(),
            })
        })
        .collect()
}

/// `value` when it is a text that has something in it and is at most `most` characters long.
fn text(value: &Value, most: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.len() <= most * 4 && text.chars().count() <= most)
        .then(|| text.to_owned())
}

/// `value` when it is made of letters, digits and `extra` alone.
fn word(value: &Value, most: usize, extra: &str) -> Option<String> {
    let known = |c: char| c.is_ascii_alphanumeric() || extra.contains(c);
    text(value, most).filter(|word| word.chars().all(known))
}

/// The first `most` entries of a list that `read` can read.
fn list<T>(value: &Value, most: usize, read: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    let entries = value.as_array().into_iter().flatten();
    entries.take(most).filter_map(read).collect()
}

fn details(said: &Value) -> Details {
    const NAME: usize = 200;
    let mut qualities: Vec<Quality> = Vec::new();
    for quality in list(&said["qualities"], 32, |quality| {
        Some(Quality {
            level: word(&quality[0], 16, "")?,
            label: text(&quality[1], 32)?,
        })
    }) {
        // One level can come in two forms, the better one for members only.
        if !qualities.iter().any(|known| known.level == quality.level) {
            qualities.push(quality);
        }
    }
    let mut chapters = list(&said["chapters"], 500, |chapter| {
        Some(Chapter {
            at: chapter[0].as_u64()?,
            title: text(&chapter[1], NAME)?,
        })
    });
    chapters.sort_by_key(|chapter| chapter.at);
    Details {
        video: word(&said["video"], 16, "-_"),
        qualities,
        wish: word(&said["wish"], 16, ""),
        quality: word(&said["quality"], 16, ""),
        size: said["size"][0].as_u64().zip(said["size"][1].as_u64()),
        audio: list(&said["audio"], 100, |track| {
            Some(AudioTrack {
                id: text(&track[0], NAME)?,
                name: text(&track[1], NAME)?,
                chosen: track[2].as_bool()?,
            })
        }),
        languages: list(&said["languages"], 400, |language| {
            Some(Language {
                code: word(&language[0], 32, "-_")?,
                name: text(&language[1], NAME)?,
            })
        }),
        text: said["text"].as_i64().filter(|text| (-3..=12).contains(text)),
        stable: said["stable"].as_bool(),
        looped: said["loop"].as_bool(),
        stats: said["stats"].as_bool(),
        board: text(&said["board"], 4096),
        chapters,
    }
}

/// The site `origin` is, when it is one of the player's.
pub fn site(origin: &str) -> Option<&'static str> {
    ORIGINS.into_iter().find(|known| *known == origin)
}

/// What `data`, posted from `origin`, says. `None` for anything that is not the player's.
pub fn report(origin: &str, data: &Value) -> Option<Report> {
    site(origin)?;
    let parsed;
    let message = match data {
        Value::String(text) => {
            parsed = serde_json::from_str::<Value>(text).ok()?;
            &parsed
        }
        other => other,
    };
    if message["gravecord"] == 1 {
        if let Some(key) = message["key"].as_str() {
            return KEYS.into_iter().find(|known| *known == key).map(Report::Key);
        }
        let said = &message["details"];
        return said
            .is_object()
            .then(|| Report::Details(Box::new(details(said))));
    }
    let said = &message["info"];
    Some(match message["event"].as_str()? {
        "readyToListen" => Report::Asks,
        "onReady" => Report::Ready,
        "initialDelivery" | "infoDelivery" => Report::Info(Box::new(info(said))),
        "apiInfoDelivery" => Report::Captions(tracks(&said["captions"]["tracklist"])),
        "onStateChange" => Report::State(said.as_i64()?),
        "onAdStateChange" => Report::AdState(said.as_i64()?),
        "onAutoplayBlocked" => Report::AutoplayBlocked,
        "onError" => Report::Error(
            said.as_i64()
                .or_else(|| said.as_str()?.parse().ok())
                .or_else(|| said["errorCode"].as_i64())?,
        ),
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Listen,
    Subscribe(&'static str),
    Play,
    Pause,
    /// To a second of the video, loading from there when it has to.
    Seek(f64),
    /// 0 to 100.
    Volume(u32),
    Mute,
    Unmute,
    Rate(f64),
    /// Shows a track, or none.
    Captions(Option<Value>),
    /// Asks our script for [`Report::Details`], which every command after this one is answered with as well.
    Tell,
    /// A level the player offers, or `auto`.
    Quality(String),
    /// An audio track, by its id.
    Audio(String),
    /// The size of the captions' text ([`Details::text`]).
    Text(i64),
    Stable(bool),
    Loop(bool),
    Stats(bool),
}

impl Command {
    /// The message, as [`crate::WebHost::post`] takes it.
    pub fn message(&self) -> Value {
        let call = |func: &str, args: Value| json!({"event": "command", "func": func, "args": args});
        let own = |act: &str, value: Value| json!({"gravecord": 1, "do": act, "value": value});
        let mut message = match self {
            Command::Tell => return own("tell", Value::Null),
            Command::Quality(level) => return own("quality", json!(level)),
            Command::Audio(id) => return own("audio", json!(id)),
            Command::Text(size) => return own("text", json!(size)),
            Command::Stable(on) => return own("stable", json!(on)),
            Command::Loop(on) => return own("loop", json!(on)),
            Command::Stats(on) => return own("stats", json!(on)),
            Command::Listen => json!({"event": "listening"}),
            Command::Subscribe(event) => call("addEventListener", json!([event])),
            Command::Play => call("playVideo", json!([])),
            Command::Pause => call("pauseVideo", json!([])),
            Command::Seek(to) => call("seekTo", json!([to, true])),
            Command::Volume(volume) => call("setVolume", json!([volume])),
            Command::Mute => call("mute", json!([])),
            Command::Unmute => call("unMute", json!([])),
            Command::Rate(rate) => call("setPlaybackRate", json!([rate])),
            Command::Captions(track) => call(
                "setOption",
                json!(["captions", "track", track.clone().unwrap_or(json!({}))]),
            ),
        };
        message["id"] = json!(1);
        message["channel"] = json!("widget");
        Value::String(message.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITE: &str = ORIGINS[0];

    fn said(message: Value) -> Option<Report> {
        report(SITE, &Value::String(message.to_string()))
    }

    #[test]
    fn only_the_players_sites_are_heard() {
        let state = json!({"event": "onStateChange", "info": 1});
        let text = Value::String(state.to_string());
        for origin in ORIGINS {
            assert_eq!(report(origin, &text), Some(Report::State(1)));
            // A message that is not packed into a text reads the same.
            assert_eq!(report(origin, &state), Some(Report::State(1)));
        }
        for origin in [
            "",
            "null",
            "https://youtube.com",
            "http://www.youtube.com",
            "https://www.youtube.com.example.com",
            "https://discord.com",
        ] {
            assert_eq!(report(origin, &text), None, "{origin}");
        }
    }

    #[test]
    fn a_delivery_carries_only_what_changed() {
        // Recorded from a player in the middle of a video.
        let Some(Report::Info(info)) = said(json!({"event": "infoDelivery", "info": {
            "currentTime": 60.25, "videoLoadedFraction": 0.375, "playbackRate": 1.5,
            "progressState": {"allowSeeking": true, "current": 60.25, "duration": 213.061, "loaded": 80.0}
        }, "channel": "widget", "id": 1})) else {
            panic!("not read");
        };
        assert_eq!(
            *info,
            Info {
                position: Some(60.25),
                playing_duration: Some(213.061),
                loaded: Some(0.375),
                rate: Some(1.5),
                ..Info::default()
            }
        );
        // The share loaded is `null` right after a jump.
        let Some(Report::Info(info)) = said(json!({"event": "infoDelivery", "info": {
            "playerState": 3, "duration": 213.061, "videoLoadedFraction": null,
            "videoData": {"isLive": false}
        }})) else {
            panic!("not read");
        };
        assert_eq!(info.loaded, None);
        assert_eq!((info.state, info.live), (Some(3), Some(false)));
    }

    #[test]
    fn the_first_delivery_tells_the_speeds_and_the_volume() {
        let Some(Report::Info(info)) = said(json!({"event": "initialDelivery", "info": {
            "apiInterface": ["playVideo"], "muted": true, "volume": 100, "playerState": -1,
            "availablePlaybackRates": [0.25, 0.5, 1, 1.5, 2], "currentTime": 0, "duration": 0
        }})) else {
            panic!("not read");
        };
        assert_eq!(info.rates, Some(vec![0.25, 0.5, 1., 1.5, 2.]));
        assert_eq!((info.muted, info.volume), (Some(true), Some(100.)));
    }

    #[test]
    fn captions_keep_the_track_they_are_chosen_by() {
        let german = json!({"languageCode": "de-DE", "displayName": "German (Germany)", "kind": "", "vss_id": ".de-DE"});
        let Some(Report::Captions(tracks)) = said(json!({"event": "apiInfoDelivery", "info": {
            "namespaces": ["captions"],
            "captions": {"tracklist": [german, {"displayName": "no language"}]}
        }})) else {
            panic!("not read");
        };
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].name, "German (Germany)");
        assert_eq!(tracks[0].track, german);
        let none = json!({"event": "apiInfoDelivery", "info": {"namespaces": ["ad"]}});
        assert_eq!(said(none), Some(Report::Captions(Vec::new())));
    }

    #[test]
    fn our_scripts_details_are_read_from_the_players_sites_alone() {
        // Recorded from a player, shortened.
        let message = json!({"gravecord": 1, "details": {
            "video": "aircAruvnKk",
            "qualities": [["hd1080", "1080p60"], ["hd1080", "1080p60 Premium"], ["large", "480p"]],
            "wish": "auto", "quality": "large", "size": [854, 480],
            "audio": [["fr.3", "French", false], ["en-US.4", "English (US) original", true]],
            "languages": [["zh-Hans", "Chinese (Simplified)"]],
            "text": -2, "stable": false, "loop": true, "stats": false,
            "board": "https://i.ytimg.com/sb/x/storyboard3_L$L/$N.jpg|48#27#100#10#10#0#default#rs",
            "chapters": [[67000, "Series preview"], [0, "Introduction"]]
        }});
        for origin in ["https://discord.com", "https://www.youtube.com.example.com", "null"] {
            assert_eq!(report(origin, &message), None, "{origin}");
        }
        for origin in ORIGINS {
            let Some(Report::Details(said)) = report(origin, &message) else {
                panic!("not read");
            };
            assert_eq!(said.video.as_deref(), Some("aircAruvnKk"));
            let labels: Vec<_> = said.qualities.iter().map(|quality| &quality.label).collect();
            assert_eq!(labels, ["1080p60", "480p"], "each level once");
            assert_eq!(said.wish.as_deref(), Some("auto"));
            assert_eq!((said.quality.as_deref(), said.size), (Some("large"), Some((854, 480))));
            assert_eq!((said.audio.len(), said.audio[1].chosen), (2, true));
            assert_eq!(said.languages[0].code, "zh-Hans");
            assert_eq!(said.text, Some(-2));
            assert_eq!((said.stable, said.looped, said.stats), (Some(false), Some(true), Some(false)));
            assert!(said.board.is_some());
            let starts: Vec<_> = said.chapters.iter().map(|chapter| chapter.at).collect();
            assert_eq!(starts, [0, 67000]);
        }
    }

    #[test]
    fn only_the_cards_own_keys_are_heard() {
        let key = |key: &str| said(json!({"gravecord": 1, "key": key}));
        assert_eq!(key("k"), Some(Report::Key("k")));
        assert_eq!(key("<"), Some(Report::Key("<")));
        for other in ["", "a", "K", "escape", "ctrl-k", "spacebar"] {
            assert_eq!(key(other), None, "{other}");
        }
        let elsewhere = json!({"gravecord": 1, "key": "k"});
        assert_eq!(report("https://discord.com", &elsewhere), None);
    }

    #[test]
    fn details_that_do_not_read_are_left_out() {
        let read = |details: Value| match said(json!({"gravecord": 1, "details": details})) {
            Some(Report::Details(details)) => *details,
            other => panic!("{other:?}"),
        };
        for broken in [json!({}), json!({"video": 7, "qualities": {"a": 1}, "size": [1],
            "audio": [[1, 2, 3], ["id"], null, "x"], "languages": [["e n", "English"], [[], []]],
            "text": 4000, "stable": "yes", "loop": 1, "board": ["https://i.ytimg.com/"],
            "chapters": [[-5, "before"], ["1", "text"], [3]], "wish": "hd 1080", "quality": "<b>"})] {
            assert_eq!(read(broken), Details::default());
        }
        for message in [json!({"gravecord": 1}), json!({"gravecord": 1, "details": [1]}),
            json!({"gravecord": 2, "details": {}})] {
            assert_eq!(said(message), None);
        }
        // However much a page says, only so much is kept.
        let long = "x".repeat(5000);
        let many: Vec<Value> = (0..5000).map(|at| json!([at, "A chapter"])).collect();
        let details = read(json!({"chapters": many, "board": long, "audio": [["1", long, true]]}));
        assert_eq!(details.chapters.len(), 500);
        assert_eq!((details.board, details.audio), (None, Vec::new()));
    }

    #[test]
    fn a_command_to_our_script_is_marked_as_ours() {
        for (command, act, value) in [
            (Command::Tell, "tell", Value::Null),
            (Command::Quality("hd720".into()), "quality", json!("hd720")),
            (Command::Audio("fr.3".into()), "audio", json!("fr.3")),
            (Command::Text(2), "text", json!(2)),
            (Command::Stable(true), "stable", json!(true)),
            (Command::Loop(false), "loop", json!(false)),
            (Command::Stats(true), "stats", json!(true)),
        ] {
            assert_eq!(command.message(), json!({"gravecord": 1, "do": act, "value": value}));
        }
    }

    #[test]
    fn the_events_are_told_apart() {
        for (event, info, report) in [
            ("onReady", Value::Null, Some(Report::Ready)),
            ("readyToListen", Value::Null, Some(Report::Asks)),
            ("onStateChange", json!(0), Some(Report::State(0))),
            ("onAdStateChange", json!(-1), Some(Report::AdState(-1))),
            ("onError", json!(150), Some(Report::Error(150))),
            ("onError", json!("153"), Some(Report::Error(153))),
            (
                "onAutoplayBlocked",
                Value::Null,
                Some(Report::AutoplayBlocked),
            ),
            ("onApiChange", Value::Null, None),
            ("alreadyInitialized", Value::Null, None),
            ("onStateChange", Value::Null, None),
        ] {
            assert_eq!(said(json!({"event": event, "info": info})), report, "{event}");
        }
        assert_eq!(report(SITE, &json!("not JSON")), None);
        assert_eq!(report(SITE, &json!(7)), None);
    }

    #[test]
    fn a_command_is_a_text_with_the_function_and_its_arguments() {
        let sent = |command: Command| -> Value {
            serde_json::from_str(command.message().as_str().expect("a text")).expect("JSON")
        };
        let call = |func: &str, args: Value| json!({"event": "command", "func": func, "args": args, "id": 1, "channel": "widget"});
        assert_eq!(
            sent(Command::Listen),
            json!({"event": "listening", "id": 1, "channel": "widget"})
        );
        let track = json!({"languageCode": "en"});
        for (command, message) in [
            (
                Command::Subscribe("onError"),
                call("addEventListener", json!(["onError"])),
            ),
            (Command::Play, call("playVideo", json!([]))),
            (Command::Pause, call("pauseVideo", json!([]))),
            (Command::Seek(12.5), call("seekTo", json!([12.5, true]))),
            (Command::Volume(40), call("setVolume", json!([40]))),
            (Command::Mute, call("mute", json!([]))),
            (Command::Unmute, call("unMute", json!([]))),
            (Command::Rate(1.5), call("setPlaybackRate", json!([1.5]))),
            (
                Command::Captions(Some(track.clone())),
                call("setOption", json!(["captions", "track", track])),
            ),
            (
                Command::Captions(None),
                call("setOption", json!(["captions", "track", {}])),
            ),
        ] {
            assert_eq!(sent(command), message);
        }
    }
}
