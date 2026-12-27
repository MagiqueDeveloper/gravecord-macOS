//! Capture only: a made-up server whose Server Hub is in one of its states. Everything the page would ask for is here
//! already, so nothing is requested.

use super::leaderboard::{FIRST_MEDAL, SECOND_MEDAL, THIRD_MEDAL, WINNER_MEDAL};
use super::music::Tab;
use super::page::{CONTENT_ASSETS, WHITEBOARD_PREVIEW};
use super::sharing::{PERSONALIZATION, Requirement};
use super::whiteboard::WHITEBOARD;
use super::{Modal, PREFIX, Root, View};
use crate::ui::live_activity::tokens_key;
use dc_state::Id;
use gpui::Context;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const GUILD: Id = 900_000_000_000_000_001;
pub(super) const GENERAL: Id = 900_000_000_000_000_002;
pub(super) const HUB: Id = 900_000_000_000_000_003;
const EVERYONE: &str = "549756863488";
const PEOPLE: [(&str, &str); 12] = [
    ("Mika", "101"),
    ("Juniper", "102"),
    ("Theo", "0"),
    ("a rather long display name that has to be cut", "101"),
    ("Sol", "0"),
    ("Ines", "102"),
    ("Wren", "0"),
    ("Bao", "101"),
    ("Kit", "0"),
    ("Odette", "0"),
    ("Rafi", "102"),
    ("Noor", "0"),
];
const GAMES: [&str; 6] = [
    "Lantern Vale",
    "Orbital Drift",
    "Paper Kingdoms and the Very Long Subtitle",
    "Tidebreaker",
    "Gravel Rally",
    "Moss & Magic",
];
const SONGS: [(&str, &str); 7] = [
    ("Night Ferry", "Halogen Coast"),
    ("Paper Moons", "Ada Reyes"),
    (
        "A Song With a Title That Goes On for a While",
        "The Long Names Orchestra",
    ),
    ("Static Bloom", "Halogen Coast"),
    ("Low Tide", "Marrow"),
    ("Kerosene", "Ivy Lane"),
    ("Second Sun", "Ada Reyes"),
];
const COLORS: [&str; 7] = [
    "#5865f2", "#eb459e", "#3ba55d", "#faa61a", "#ed4245", "#00a8fc", "#9b59b6",
];

const PICTURES: [&str; 9] = [
    FIRST_MEDAL,
    WINNER_MEDAL,
    SECOND_MEDAL,
    THIRD_MEDAL,
    WHITEBOARD_PREVIEW,
    super::page::EMPTY_TEXT,
    super::games::EMPTY_GAMES,
    super::leaderboard::EMPTY_LEADERBOARD,
    super::music::EMPTY_MUSIC,
];

fn person(index: usize) -> Id {
    900_000_000_000_000_100 + index as Id
}

fn game(index: usize) -> String {
    (900_000_000_000_000_200 + index as Id).to_string()
}

fn people(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|index| person(index).to_string()).collect()
}

/// The server, owned by `owner`.
pub(super) fn guild(owner: Id, me: Id, published: bool) -> Value {
    let mut members: Vec<Value> = PEOPLE
        .iter()
        .enumerate()
        .map(|(index, (name, role))| {
            let roles: Vec<&str> = [*role].into_iter().filter(|role| *role != "0").collect();
            json!({
                "user": {"id": person(index).to_string(), "username": format!("person{index}"), "global_name": name, "avatar": "fixture"},
                "roles": roles,
            })
        })
        .collect();
    members.push(json!({"user": {"id": me.to_string(), "username": "fixture", "global_name": "Fixture"}, "roles": []}));
    json!({
        "id": GUILD.to_string(),
        "name": "Lantern Society",
        "owner_id": owner.to_string(),
        "joined_at": "2026-01-01T00:00:00+00:00",
        "features": ["COMMUNITY"],
        "member_count": 1284,
        "premium_subscription_count": 14,
        "guild_space_settings": {"enabled": true, "publish_status": u8::from(published)},
        "roles": [
            {"id": GUILD.to_string(), "name": "@everyone", "position": 0, "permissions": EVERYONE},
            {"id": "101", "name": "Regulars", "position": 1, "permissions": "0", "color": 0x3b_a5_5d},
            {"id": "102", "name": "Hosts", "position": 2, "permissions": "0", "color": 0xeb_45_9e},
        ],
        "channels": [
            {"id": HUB.to_string(), "type": 20, "name": "server-hub", "position": 0},
            {"id": GENERAL.to_string(), "type": 0, "name": "general", "position": 1},
            {"id": "900000000000000004", "type": 0, "name": "screenshots", "position": 2},
            {"id": "900000000000000005", "type": 2, "name": "Lounge", "position": 3},
        ],
        "members": members,
    })
}

/// `GET /guilds/{id}/space`: every widget type, one the client does not know, and a second text widget.
pub(super) fn space(locked: bool) -> Value {
    let widget = |id: &str, kind: &str, title: &str, column: u64, order: u64, hydrates: bool| {
        json!({
            "id": id, "type": kind, "default_title": title,
            "position": {"column": column, "order": order},
            "config": {"type": kind}, "requires_hydration": hydrates, "locked": false,
        })
    };
    let mut welcome = widget("11", "image_text", "Text & Image", 0, 0, false);
    welcome["config"] = json!({"type": "image_text", "title": "Welcome to the society",
        "text": "Drop in, say hi, and check the pinned posts for the rules and the event schedule.",
        "image_hash": "welcome"});
    let mut events = widget("12", "image_text", "Text & Image", 1, 1, false);
    events["config"] =
        json!({"type": "image_text", "title": "Events", "text": "Game night every Friday."});
    let mut board = widget("13", "whiteboard", "Whiteboard", 1, 2, false);
    let mut music = widget("16", "popular_music", "Popular Music", 0, 2, true);
    if locked {
        board["locked"] = json!(true);
        music["locked"] = json!(true);
    }
    json!({
        "channel_id": HUB.to_string(),
        "header": {"custom_banner_hash": null},
        "widgets": [
            events,
            widget("99", "crossword", "Crossword", 0, 1, true),
            widget("15", "popular_games", "Popular Games", 0, 1, true),
            welcome,
            music,
            board,
            widget("14", "leaderboard", "Gaming Leaderboard", 1, 0, true),
        ],
    })
}

/// The ranking of a week that began `days` before `now`: with six of them the first three stand on the podium.
fn leaderboard(me: Id, now: chrono::DateTime<chrono::Utc>, days: i64) -> Value {
    const HOURS: [(u64, u64, usize); 13] = [
        (7, 604_740, 5),
        (7, 117_600, 4),
        (5, 96_600, 6),
        (4, 75_600, 3),
        (3, 50_400, 2),
        (2, 35_280, 1),
        (2, 29_520, 4),
        (1, 27_480, 1),
        (1, 22_320, 2),
        (1, 19_140, 1),
        (1, 17_820, 3),
        (1, 17_160, 1),
        (1, 12_900, 2),
    ];
    let start = now.timestamp() - days * 86_400;
    let entries: Vec<Value> = HOURS
        .iter()
        .enumerate()
        .map(|(index, (days, seconds, count))| {
            let user = if index == 11 { me } else { person(index - usize::from(index > 11)) };
            let apps: Vec<String> = (0..*count).take(3).map(|step| game((index + step) % GAMES.len())).collect();
            json!({"user_id": user.to_string(), "value": days, "rank": index + 1, "application_ids": apps,
                "application_count": count, "time_played_seconds": seconds})
        })
        .collect();
    json!({
        "stat": 2, "next_stat": 1, "week_start_ts": start, "entries": entries,
        "computed_at": now.to_rfc3339(),
        "day_pt": now.format("%Y-%m-%d").to_string(),
    })
}

fn popular_games() -> Value {
    let games: Vec<Value> = (0..GAMES.len())
        .map(|index| {
            json!({"application_id": game(index), "total_users": 48 - 7 * index, "user_ids": people(index..index + 5)})
        })
        .collect();
    json!({"games": games, "user_ids": people(0..6), "total_users": 126, "total_games": 31})
}

fn popular_music() -> Value {
    let artists: Vec<Value> = [
        "Halogen Coast",
        "Ada Reyes",
        "Marrow",
        "Ivy Lane",
        "The Long Names Orchestra",
    ]
    .iter()
    .enumerate()
    .map(|(index, name)| {
        json!({"artist_external_id": format!("artist{index}"), "artist_name": name,
                "artist_image_hash": format!("artist{index}")})
    })
    .collect();
    let songs: Vec<Value> = SONGS
        .iter()
        .enumerate()
        .map(|(index, (title, artist))| {
            json!({"track_external_id": format!("track{index}"), "track_title": title,
                "artist_external_id": "artist0", "artist_name": artist, "cover_art_hash": format!("cover{index}"),
                "unique_listeners": 21 - 2 * index, "plays": 96 - 11 * index,
                "plays_change_percent": if index == 0 { 0.12 } else { -0.05 },
                "facepile_user_ids": people(index..index + 3)})
        })
        .collect();
    let listeners: Vec<Value> = (0..6)
        .map(|index| {
            let (title, artist) = SONGS[index];
            json!({"user_id": person(index).to_string(), "plays": 80 - 9 * index, "latest_track_title": title,
                "latest_artist_name": artist, "artists": artists[index % 3..index % 3 + 3], "artist_count": 7})
        })
        .collect();
    json!({
        "ranked_songs": songs, "ranked_artists": artists, "top_listeners": listeners, "plays_total": 412,
        "distinct_listeners": 37, "distinct_songs": 158, "distinct_artists": 64, "listening_time_ms": 8_640_000,
        "plays_trend_pct": 0.18,
    })
}

/// `GET .../widgets/hydrate`.
pub(super) fn widgets(me: Id, now: chrono::DateTime<chrono::Utc>, days: i64) -> Value {
    json!({"widgets": [
        {"id": "14", "data": leaderboard(me, now, days)},
        {"id": "15", "data": popular_games()},
        {"id": "16", "data": popular_music()},
    ]})
}

fn no_widget_data() -> Value {
    json!({"widgets": [
        {"id": "14", "data": {"stat": 1, "next_stat": 2, "week_start_ts": 0, "entries": []}},
        {"id": "15", "data": {"games": [], "user_ids": [], "total_users": 0, "total_games": 0}},
        {"id": "16", "data": {"ranked_songs": [], "ranked_artists": [], "top_listeners": []}},
    ]})
}

fn done(body: Value) -> Value {
    json!({"ok": true, "status": 200, "body": body})
}

fn picture(color: &str, width: u32, height: u32) -> Option<Arc<gpui::Image>> {
    let shade = image::Rgb(
        u32::from_str_radix(color.trim_start_matches('#'), 16)
            .ok()?
            .to_be_bytes()[1..]
            .try_into()
            .ok()?,
    );
    let drawn = image::RgbImage::from_fn(width, height, |x, y| {
        let light = if (x + y) % 48 < 24 { 1. } else { 0.85 };
        shade_of(shade, light)
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    drawn.write_to(&mut bytes, image::ImageFormat::Png).ok()?;
    Some(Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        bytes.into_inner(),
    )))
}

fn shade_of(shade: image::Rgb<u8>, light: f32) -> image::Rgb<u8> {
    image::Rgb(shade.0.map(|part| (f32::from(part) * light) as u8))
}

impl Root {
    /// `server-hub <case>`: `all`, `admin`, `locked`, `empty`, `no-data`, `loading`, `widgets-loading`, `failed`,
    /// `widgets-failed`, `missing`, `unpublished-member`, `unpublished-admin`, `artists`, `listeners`, `upsell`,
    /// `leaderboard`, `podium`, `podium-leaderboard`, `sharing`, `music-sharing`, and on the
    /// open page `players` and `bottom`.
    pub(crate) fn script_server_hub(&mut self, case: &str, cx: &mut Context<Self>) -> String {
        if case == "bottom" {
            if let Some(view) = &self.server_hub.view {
                view.scroll.scroll_to_bottom();
            }
            cx.notify();
            return "server-hub: bottom".to_owned();
        }
        if case == "players" {
            if let Some(view) = self.server_hub.view.as_mut() {
                view.players = Some(super::games::Players {
                    anchor: format!("server-hub-players-{}-15", game(0)).into(),
                    users: (0..5).map(person).collect(),
                    total: 48,
                });
            }
            cx.notify();
            return "server-hub: players".to_owned();
        }
        let Some(me) = self.stores.current_user.as_ref().map(|user| user.id) else {
            return "server-hub: no account".to_owned();
        };
        let admin = matches!(case, "admin" | "locked" | "unpublished-admin");
        let published = !case.starts_with("unpublished");
        self.server_hub = Default::default();
        self.guild_space_open = false;
        self.stores
            .experiments
            .set_override(dc_state::guild_space::GUILD_SPACE_EXPERIMENT, Some(1));
        let owner = if admin { me } else { person(0) };
        let server = guild(owner, me, published);
        self.stores.dispatch("GUILD_CREATE", &server);
        self.stores.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({"guild_id": GUILD.to_string(), "members": server["members"]}),
        );
        self.stores.dispatch(
            "ONLINE_GUILD_MEMBER_COUNT_UPDATE",
            &json!({"guild_id": GUILD.to_string(), "count": 217}),
        );
        self.seed_server_hub(case != "upsell");
        self.select(GUILD, Some(GENERAL));
        if case == "unpublished-member" {
            self.open_server_hub(GUILD, cx);
            return format!("server-hub: {case} opened={}", self.guild_space_open);
        }
        self.fill_server_hub(case, me);
        self.open_server_hub(GUILD, cx);
        let modal = match case {
            "leaderboard" | "podium-leaderboard" => Some(Modal::Leaderboard {
                guild: GUILD,
                widget: "14".to_owned(),
            }),
            "sharing" => Some(Modal::Sharing {
                guild: GUILD,
                requirement: Requirement::All,
                description: dc_intl::t("e7pD5m").to_owned(),
            }),
            "music-sharing" => Some(Modal::Music {
                guild: GUILD,
                widget_name: "Popular Music".to_owned(),
            }),
            _ => None,
        };
        self.server_hub.modal = modal;
        cx.notify();
        format!("server-hub: {case} opened={}", self.guild_space_open)
    }

    /// The open page and the answers of its requests, as they would have come.
    fn fill_server_hub(&mut self, case: &str, me: Id) {
        let mut view = View::new(GUILD);
        view.rehydrate = false;
        let tab = match case {
            "artists" => Tab::Artists,
            "listeners" => Tab::Listeners,
            _ => Tab::Songs,
        };
        view.music.entry("16".to_owned()).or_default().tab = tab;
        self.server_hub.view = Some(view);
        let entry = self.server_hub.spaces.entry(GUILD).or_default();
        entry.start(1);
        let answer = match case {
            "loading" => return,
            // An error that is not asked for again.
            "failed" => json!({"ok": false, "status": 403, "body": null}),
            "missing" => json!({"ok": false, "status": 404, "body": null}),
            "empty" => done(json!({"channel_id": HUB.to_string(), "header": null, "widgets": []})),
            _ => done(space(case == "locked")),
        };
        entry.answered(1, &answer, 0.);
        let space = entry.space.clone().unwrap_or_default();
        let ids = space.hydrated_ids();
        if ids.is_empty() {
            return;
        }
        let kinds = space
            .widgets
            .iter()
            .map(|widget| (widget.id.clone(), widget.kind))
            .collect();
        let hydrations = self.server_hub.hydrations.entry(GUILD).or_default();
        hydrations.start(2, ids);
        let answer = match case {
            "widgets-loading" => return,
            "widgets-failed" => json!({"ok": false, "status": 403, "body": null}),
            "no-data" => done(no_widget_data()),
            _ => {
                let podium = case.starts_with("podium");
                done(widgets(me, chrono::Utc::now(), if podium { 6 } else { 3 }))
            }
        };
        hydrations.answered(2, &answer, &kinds, 0.);
        if case == "locked" {
            self.requested.insert(format!("{PREFIX}catalog:{GUILD}"));
            self.server_hub.prices.insert(
                GUILD,
                [
                    ("whiteboard".to_owned(), 3),
                    ("popular_music".to_owned(), 5),
                ]
                .into(),
            );
        }
    }

    /// The records and pictures the widgets name.
    fn seed_server_hub(&mut self, shares: bool) {
        self.stores
            .consents
            .insert(PERSONALIZATION.to_owned(), shares);
        self.settings_extra.connections = Some(if shares {
            vec![
                json!({"type": "spotify", "id": "fixture", "name": "fixture", "show_activity": true, "revoked": false}),
            ]
        } else {
            Vec::new()
        });
        self.fetched.insert(
            crate::ui::message_header::profile_key(GUILD),
            json!({"brand_color_primary": "#5865f2"}),
        );
        self.fetched.insert(tokens_key(WHITEBOARD), json!([]));
        self.fetched.insert(
            format!("presence-app:{WHITEBOARD}"),
            json!([{"id": WHITEBOARD, "name": "Whiteboard", "type": 1}]),
        );
        for (index, name) in GAMES.iter().enumerate() {
            let id = game(index);
            self.fetched.insert(
                format!("presence-app:{id}"),
                json!([{"id": id, "name": name, "type": 5, "icon": "icon"}]),
            );
            // The last one has no cover.
            let cover = if index + 1 == GAMES.len() {
                json!(null)
            } else {
                json!({"type": "hash", "value": "cover"})
            };
            self.fetched.insert(
                format!("game-profile:{id}"),
                json!([{"id": id, "name": name, "media": {"cover": cover}}]),
            );
            let known = self.hub_game(&id);
            let color = COLORS[index % COLORS.len()];
            self.seed_hub_picture(known.cover, color, 192, 256);
            self.seed_hub_picture(known.cover_icon, color, 128, 128);
            self.seed_hub_picture(known.icon, color, 64, 64);
        }
        for index in 0..SONGS.len() {
            let color = COLORS[(index + 2) % COLORS.len()];
            for what in ["cover", "artist"] {
                let url = super::music::picture_url(&format!("{what}{index}"));
                self.seed_hub_picture(Some(url), color, 160, 160);
            }
        }
        for index in 0..PEOPLE.len() {
            let user = self.user_of(person(index));
            let (key, _) = self.guild_avatar_source_in(&user, Some(GUILD));
            self.seed_hub_picture(Some(key), COLORS[index % COLORS.len()], 64, 64);
        }
        if let Some(me) = self.stores.current_user.clone() {
            let (key, _) = self.guild_avatar_source_in(&me, Some(GUILD));
            self.seed_hub_picture(Some(key), COLORS[5], 64, 64);
        }
        // Grey boxes where the client's own pictures go.
        for file in PICTURES {
            let url = format!("{CONTENT_ASSETS}{file}");
            self.seed_hub_picture(Some(url), "#80848e", 48, 48);
        }
        let ratio = crate::ui::media_image::pixel_ratio();
        let side = crate::ui::cdn::side_for(500., ratio);
        let url = format!(
            "https://cdn.discordapp.com/guild-space/{GUILD}/image-text-widget/11/welcome.webp?size={side}"
        );
        self.seed_hub_picture(Some(url), "#faa61a", 640, 360);
    }

    fn seed_hub_picture(&mut self, key: Option<String>, color: &str, width: u32, height: u32) {
        if let Some(key) = key
            && let Some(picture) = picture(color, width, height)
        {
            self.images.insert(key.clone(), picture);
            self.requested.insert(key);
        }
    }
}
