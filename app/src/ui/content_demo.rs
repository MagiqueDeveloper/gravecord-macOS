//! Capture only: `content demo <set>` puts messages whose content opens popouts (a role mention, a code block, a server
//! tag, a bot tag, a role icon, attachments, embeds) into the open channel, in memory only. Nothing is sent anywhere.
//! Sets: `roles`, `code`, `code-colors`, `header`, `files`, `embeds`, `reply`, `links`, `reactions`, `events`,
//! `app-emoji`; `event-list`, `event-detail` and `event-detail-missing` open the Events modal, or the detail of the
//! demo event with a cover or of the one whose cover is missing.

use super::Root;
use dc_state::members::Member;
use dc_state::{Id, User};
use gpui::Context;
use serde_json::{Value, json};

const MODS: Id = 900_100;
const LEADS: Id = 900_101;
const ICON_ROLE: Id = 900_102;
const GRAD2: Id = 900_103;
const GRAD3: Id = 900_104;
const GRAD_PLAIN: Id = 900_105;
/// The demo events: the first with a cover made here, the second with a cover the CDN does not have.
const DEMO_EVENT: Id = 1_568_700_000_000_000_001;
const DEMO_EVENT_404: Id = 1_568_700_000_000_000_002;
/// An emoji of an application, which no server of the viewer has.
const APP_EMOJI: Id = 1_578_730_367_077_326_978;

impl Root {
    pub(crate) fn script_content(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        let [verb, set] = words else {
            return "content: usage `content demo <roles|code|header|threads|files|embeds|spotify|reply>`"
                .to_owned();
        };
        if *verb != "demo" {
            return "content: usage `content demo <set>`".to_owned();
        }
        let Some(channel) = self.channel else {
            return "content: no channel is open".to_owned();
        };
        let guild = self.guild;
        let now = chrono::Utc::now();
        let base = ((now.timestamp_millis() - 1_420_070_400_000) as u64) << 22;
        let mut made: Vec<Value> = Vec::new();
        let mut push = |author: Value, content: &str, extra: Value| {
            let n = made.len() as u64;
            let mut value = json!({
                "id": (base + n + 1).to_string(),
                "channel_id": channel.to_string(),
                "type": 0,
                "content": content,
                "timestamp": (now - chrono::Duration::seconds(300 - n as i64 * 20))
                    .to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
                "author": author,
            });
            for (key, field) in extra.as_object().into_iter().flatten() {
                value[key] = field.clone();
            }
            made.push(value);
        };
        let person = |id: u64, name: &str| json!({"id": id.to_string(), "username": name});
        match *set {
            "roles" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                self.demo_roles(guild);
                push(
                    person(900, "ada"),
                    &format!("hello <@&{MODS}> and <@&{LEADS}> and @everyone and @here"),
                    json!({}),
                );
            }
            "code" => {
                push(
                    person(900, "ada"),
                    "a line of `inline code` first\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\nand after it",
                    json!({}),
                );
            }
            // The languages with colours of their own, a block that starts inside a line, and the places that hold one.
            "code-colors" => {
                for content in [
                    "```ansi\n\u{1b}[1;31mred\u{1b}[0m \u{1b}[4;32mgreen\u{1b}[0m \u{1b}[30;47mblack on white\u{1b}[0m \u{1b}[1;30;4mgrey\n\u{1b}[0;38;5;208m256 colours \u{1b}[38;2;90;160;255m24 bits\u{1b}[0m plain\n```",
                    "```md\n# Heading\n> quote with `code`\n- item\n1. [text](https://example.com)\n\n[label]: https://example.com\n\n    indented\n```",
                    "```diff\ndiff --git a/x b/x\n@@ -1,2 +1,2 @@\n same\n- old line\n+ new line\n! other\n# note\n```",
                    "```lua\nlocal total = 1 -- one\nfunction add(a, b) return a + b end\nprint(\"sum\", add(total, 2))\n```",
                    "\u{2068}\u{2068}\u{2068}```ansi\n\u{1b}[1;30;4mafter invisible characters\n```",
                    "maybe something like ```lua\nprint(1)\n``` and on",
                    "> a quote with ```js\n> const x = 1;\n> ``` in it",
                    "hidden: ||```js\nconst x = 1;\n```||",
                    "never closed ```ansi",
                ] {
                    push(person(900, "ada"), content, json!({}));
                }
            }
            "reactions" => {
                push(
                    person(900, "ada"),
                    "a message with reactions",
                    json!({"reactions": [
                        {"emoji": {"id": null, "name": "\u{1f44d}"}, "count": 3, "me": false},
                        {"emoji": {"id": null, "name": "\u{2764}\u{fe0f}"}, "count": 1, "me": false}
                    ]}),
                );
            }
            // A join message (USER_JOIN), with its "Wave to say hi!" button.
            "join" => {
                push(person(900, "ada"), "", json!({"type": 7}));
            }
            // Unicode emoji, one with a skin tone, to right-press for the favourite row.
            "emoji" => {
                push(
                    person(900, "ada"),
                    "nice \u{1f44d} and \u{1f44d}\u{1f3fd} and \u{2764}\u{fe0f}",
                    json!({}),
                );
            }
            "links" => {
                push(
                    person(900, "ada"),
                    "trusted: [Discord docs](https://discord.com/developers/docs) and untrusted: [Example](https://example.com/page)",
                    json!({}),
                );
            }
            // Command mentions (module 990474): one the server's command index (stored as if fetched) knows, with a
            // sub-command, and one it does not.
            "commands" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                let key = format!("command-index:guild:{guild}");
                self.requested.insert(key.clone());
                self.fetched.insert(
                    key,
                    json!({
                        "applications": [{"id": "900300", "name": "Demo Bot", "icon": null}],
                        "application_commands": [
                            {"id": "900301", "name": "ping", "type": 1, "application_id": "900300",
                             "description": "Checks the bot"},
                            {"id": "900302", "name": "role", "type": 1, "application_id": "900300",
                             "description": "Roles", "options": [
                                {"name": "add", "type": 1, "description": "Adds a role", "options": [
                                    {"name": "who", "type": 6, "description": "The member", "required": true}
                                ]}
                            ]}
                        ]
                    }),
                );
                push(
                    person(900, "ada"),
                    "try </ping:900301> or </role add:900302>, not </gone:900399>",
                    json!({}),
                );
            }
            // An invite that grants roles (module 897288): the resolved invite is stored as if fetched.
            "invite-roles" => {
                let code = "demoroles";
                let roles = json!([
                    {"id": "900201", "name": "Helpers", "color": 3_447_003, "position": 2},
                    {"id": "900202", "name": "Event Squad", "color": 15_844_367, "position": 5},
                    {"id": "900203", "name": "Plain", "color": 0, "position": 1},
                    {"id": "900204", "name": "Gradient", "color": 10_181_046, "position": 3,
                     "colors": {"primary_color": 10_181_046, "secondary_color": 15_277_667, "tertiary_color": null}}
                ]);
                self.fetched.insert(
                    format!("invite:{code}"),
                    json!({
                        "code": code,
                        "guild": {"id": "1568692564637524109", "name": "Role Invite Demo", "icon": null},
                        "approximate_presence_count": 3,
                        "approximate_member_count": 12,
                        "roles": roles,
                    }),
                );
                self.requested_invites.insert(code.to_owned());
                push(
                    person(900, "ada"),
                    &format!("https://discord.gg/{code}"),
                    json!({}),
                );
            }
            // Links the app keeps: a thread of this server, a settings page, a profile, an invite (not built).
            "deeplinks" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                let thread = self.stores.guild(guild).and_then(|known| {
                    known
                        .threads
                        .first()
                        .map(|thread| (thread.parent_id, thread.id))
                });
                let Some((parent, thread)) = thread else {
                    return "content: this server has no thread".to_owned();
                };
                push(
                    person(900, "ada"),
                    &format!(
                        "thread: [open the thread](https://discord.com/channels/{guild}/{parent}/threads/{thread})"
                    ),
                    json!({}),
                );
                push(
                    person(900, "ada"),
                    "settings: [voice settings](discord://-/settings/voice) and https://discord.com/settings/appearance",
                    json!({}),
                );
                push(
                    person(900, "ada"),
                    "invite: https://discord.com/invite/fixture and a web page [docs](https://discord.com/developers/docs)",
                    json!({}),
                );
            }
            "reply" => {
                let target = base + 1;
                let original = json!({
                    "id": target.to_string(), "channel_id": channel.to_string(), "type": 0,
                    "content": "the message being answered",
                    "timestamp": (now - chrono::Duration::seconds(300))
                        .to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
                    "author": person(901, "grace"),
                });
                push(
                    person(901, "grace"),
                    "the message being answered",
                    json!({}),
                );
                push(
                    person(900, "ada"),
                    "an answer",
                    json!({"type": 19, "message_reference": {"message_id": target.to_string(), "channel_id": channel.to_string()},
                           "referenced_message": original}),
                );
                // The author's tags in the line, and small text in it.
                let tagged = json!({"id": "902", "username": "tagged", "primary_guild": {
                    "identity_enabled": true, "identity_guild_id": "1092820800203141130",
                    "badge": "cfae2f34c559dda6b48e57558217662b", "tag": "R6TB"}});
                let bot = json!({"id": "903", "username": "Helper", "bot": true, "public_flags": 65536});
                for (author, content) in [(tagged, "-# small text"), (bot, "a verified app speaking")] {
                    let answered = json!({
                        "id": "900001", "channel_id": channel.to_string(), "type": 0, "content": content,
                        "timestamp": now.to_rfc3339_opts(chrono::SecondsFormat::Micros, false), "author": author,
                    });
                    push(
                        person(900, "ada"),
                        "an answer",
                        json!({"type": 19, "message_reference": {"message_id": "900001", "channel_id": channel.to_string()},
                               "referenced_message": answered}),
                    );
                }
            }
            "header" => {
                let tagged = json!({"id": "902", "username": "tagged", "primary_guild": {
                    "identity_enabled": true, "identity_guild_id": "1092820800203141130",
                    "badge": "cfae2f34c559dda6b48e57558217662b", "tag": "R6TB"}});
                push(tagged, "a person with a server tag", json!({}));
                push(
                    json!({"id": "903", "username": "Helper", "bot": true, "public_flags": 65536}),
                    "a verified app speaking",
                    json!({}),
                );
                push(
                    json!({"id": "904", "username": "Plain Bot", "bot": true}),
                    "an app that is not verified",
                    json!({}),
                );
                if let Some(guild) = guild {
                    self.demo_role_icon(guild);
                    push(person(905, "Booster"), "a role with an icon", json!({}));
                }
            }
            // The three ways a thread shows under the message that started it, by someone who joined yesterday.
            "threads" => {
                if let Some(guild) = guild {
                    let joined = (now - chrono::Duration::days(1))
                        .to_rfc3339_opts(chrono::SecondsFormat::Micros, false);
                    self.stores.dispatch(
                        "GUILD_MEMBER_ADD",
                        &json!({"guild_id": guild.to_string(), "user": person(909, "newcomer"),
                            "roles": [], "joined_at": joined, "flags": 0}),
                    );
                }
                let thread = |id: u64, name: &str, count: u64, archived: bool| {
                    json!({"id": id.to_string(), "parent_id": channel.to_string(), "type": 11, "name": name,
                        "message_count": count, "last_message_id": id.to_string(),
                        "thread_metadata": {"archived": archived}})
                };
                push(
                    person(909, "newcomer"),
                    "a message with a thread of its own",
                    json!({"flags": 32, "thread": thread(base + 1, "its thread", 3, false)}),
                );
                push(
                    person(909, "newcomer"),
                    "an older topic",
                    json!({"type": 18, "flags": 32, "message_reference": {"channel_id": (base + 2).to_string()},
                        "thread": thread(base + 2, "an older topic", 5, true)}),
                );
                push(
                    person(909, "newcomer"),
                    "a new topic",
                    json!({"type": 18, "flags": 32, "message_reference": {"channel_id": (base + 3).to_string()},
                        "thread": thread(base + 3, "a new topic", 0, false)}),
                );
            }
            // The enhanced role styles: a two-colour role, a holographic one, and the signed-in account on the
            // first so the member list shows it too.
            "gradient" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                self.demo_gradient_roles(guild);
                push(person(906, "Fiery"), "two colours", json!({}));
                push(person(907, "Magical"), "three colours", json!({}));
                push(person(908, "Plain"), "no gradient role", json!({}));
                push(
                    person(908, "Plain"),
                    "role mentions <@&900103> <@&900104> <@&900105>",
                    json!({}),
                );
            }
            "files" => {
                push(
                    person(900, "ada"),
                    "attachments",
                    json!({"attachments": [
                        {"id": "9001", "filename": "notes.txt", "size": 2048, "url": "https://cdn.discordapp.com/attachments/1/2/notes.txt", "content_type": "text/plain"},
                        {"id": "9002", "filename": "song.mp3", "size": 4_000_000, "url": "https://cdn.discordapp.com/attachments/1/2/song.mp3", "content_type": "audio/mpeg"},
                        {"id": "9003", "filename": "clip.mp4", "size": 9_000_000, "url": "https://cdn.discordapp.com/attachments/1/2/clip.mp4", "content_type": "video/mp4", "width": 640, "height": 360},
                    ]}),
                );
            }
            "embeds" => {
                push(
                    person(900, "ada"),
                    "an embed with links",
                    json!({"embeds": [{
                        "type": "rich", "title": "A linked title", "url": "https://example.com/title",
                        "description": "Some [inline link](https://example.com/inline) text.",
                        "author": {"name": "Author Name", "url": "https://example.com/author"},
                        "color": 5793266,
                        "fields": [{"name": "Field one", "value": "[a field link](https://example.com/field)", "inline": true}],
                        "footer": {"text": "Footer"}
                    }]}),
                );
            }
            // A Spotify album link (`spotify_card.rs`).
            "spotify" => {
                push(
                    person(900, "ada"),
                    "https://open.spotify.com/album/5WrpCQmbTUZuzNxGCPUFSV",
                    json!({"embeds": [{
                        "type": "link", "url": "https://open.spotify.com/album/5WrpCQmbTUZuzNxGCPUFSV",
                        "title": "Alfredo 2", "provider": {"name": "Spotify", "url": "https://spotify.com/"}
                    }]}),
                );
            }
            "events" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                self.demo_events(guild, now);
                for event in [DEMO_EVENT, DEMO_EVENT_404] {
                    push(
                        person(900, "ada"),
                        &format!("https://discord.com/events/{guild}/{event}"),
                        json!({}),
                    );
                }
            }
            // An app's own emoji in a text display heading and an embed title, and a bot's standard shortcodes.
            "app-emoji" => {
                self.demo_app_emoji();
                let bot = json!({"id": "901", "username": "Lumii", "bot": true});
                push(
                    bot.clone(),
                    "",
                    json!({"flags": 32768, "components": [{
                        "type": 17, "accent_color": 16_766_464,
                        "components": [{
                            "type": 10,
                            "content": format!("## <:wale_question:{APP_EMOJI}> Tebak-Tebakan\nWhich one of the three is the oldest?\n\n**A.** The first\n**B.** The second")
                        }]
                    }]}),
                );
                push(
                    bot.clone(),
                    "",
                    json!({"embeds": [{
                        "type": "rich", "title": format!("<:wale_question:{APP_EMOJI}> Quiz time"),
                        "author": {"name": format!("<:wale_question:{APP_EMOJI}> Lumii")},
                        "color": 16_766_464,
                        "fields": [{"name": format!("<:wale_question:{APP_EMOJI}> Round"), "value": "one", "inline": true}]
                    }]}),
                );
                push(
                    json!({"id": "902", "username": "prab-OwO", "bot": true}),
                    &format!(
                        "<:owo_c:{APP_EMOJI}> |:bee:\u{2076}\u{2078}\u{2070} :beetle:\u{2077}\u{00b3}\u{2077} :snail:\u{2076}\u{2074}\u{2079}\n<:owo_u:{APP_EMOJI}> |:rabbit2:\u{00b3}\u{00b3}\u{2078} :tm: :not_an_emoji:"
                    ),
                    json!({}),
                );
            }
            "event-list" | "event-detail" | "event-detail-missing" => {
                let Some(guild) = guild else {
                    return "content: open a server first".to_owned();
                };
                self.open_guild_events(cx);
                self.demo_events(guild, now);
                match *set {
                    "event-detail" => self.open_event_detail(DEMO_EVENT, cx),
                    "event-detail-missing" => self.open_event_detail(DEMO_EVENT_404, cx),
                    _ => {}
                }
                cx.notify();
                return format!("content: opened {set}");
            }
            other => return format!("content: no demo set {other}"),
        }
        let list = self.stores.messages.entry(channel).or_default();
        list.extend(made.iter().filter_map(dc_state::Message::from_value));
        let added = made.len();
        self.request_images();
        self.rebuild_rows();
        cx.notify();
        format!("content: added {added} demo messages to {channel}")
    }

    /// The two demo events in `guild`, and the first one's cover: a 2.5:1 picture made here, put where the cover's
    /// download would put it.
    fn demo_events(&mut self, guild: Id, now: chrono::DateTime<chrono::Utc>) {
        let start = |days: i64| {
            (now + chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        };
        let events = [
            (
                DEMO_EVENT,
                "Movie Night",
                "**Every one** is welcome, see [the site](https://example.com) first.\n> note stays as typed\n\
                 ## Lineup\n- the first film\n- the second film\n-# snacks are on you",
                "democover",
                start(2),
            ),
            (
                DEMO_EVENT_404,
                "Board Game Evening",
                "Bring a game you like.",
                "demomissingcover",
                start(3),
            ),
        ];
        for (id, name, description, image, start) in events {
            self.stores.scheduled_events.dispatch(
                "FETCH_GUILD_EVENT",
                &json!({"guildScheduledEvent": {
                    "id": id.to_string(),
                    "guild_id": guild.to_string(),
                    "name": name,
                    "description": description,
                    "scheduled_start_time": start,
                    "status": 1,
                    "entity_type": 3,
                    "entity_metadata": {"location": "Online"},
                    "image": image,
                }}),
            );
        }
        let key = super::guild_events::event_cover_key(
            DEMO_EVENT,
            "democover",
            super::guild_events::event_cover_size(),
        );
        if self.images.contains_key(&key) {
            return;
        }
        let picture = image::RgbImage::from_fn(1280, 512, |x, y| {
            let band = (x + y) / 64 % 2 == 0;
            let r = (40 + x * 120 / 1280) as u8;
            let g = (60 + y * 100 / 512) as u8;
            let b = if band { 200 } else { 160 };
            image::Rgb([r, g, b])
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        if picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .is_ok()
        {
            self.images.insert(
                key,
                std::sync::Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    bytes.into_inner(),
                )),
            );
        }
    }

    /// The app emoji's picture, put where its CDN download would put it.
    fn demo_app_emoji(&mut self) {
        let key = format!("custom:{APP_EMOJI}");
        if self.images.contains_key(&key) {
            return;
        }
        let picture = image::RgbaImage::from_fn(96, 96, |x, y| {
            let (dx, dy) = (x as i32 - 48, y as i32 - 48);
            if dx * dx + dy * dy > 46 * 46 {
                image::Rgba([0, 0, 0, 0])
            } else if (30..66).contains(&x) && (20..76).contains(&y) {
                image::Rgba([60, 60, 70, 255])
            } else {
                image::Rgba([235, 235, 240, 255])
            }
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        if picture
            .write_to(&mut bytes, image::ImageFormat::Png)
            .is_ok()
        {
            self.images.insert(
                key,
                std::sync::Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    bytes.into_inner(),
                )),
            );
        }
    }

    /// A role with a unicode icon and a member of it, in a server that has role icons.
    fn demo_role_icon(&mut self, guild: Id) {
        if let Some(one) = self.stores.guilds.iter_mut().find(|one| one.id == guild) {
            if !one.features.iter().any(|feature| feature == "ROLE_ICONS") {
                one.features.push("ROLE_ICONS".to_owned());
            }
            one.roles.insert(ICON_ROLE, "Server Booster".to_owned());
            one.role_info.insert(
                ICON_ROLE,
                dc_state::RoleInfo {
                    position: 9,
                    ..dc_state::RoleInfo::default()
                },
            );
            one.role_icons.insert(
                ICON_ROLE,
                dc_state::RoleIcon {
                    icon: None,
                    unicode_emoji: char::from_u32(0x1f525).map(String::from),
                    subscription: false,
                },
            );
        }
        self.stores.members.upsert(
            guild,
            Member {
                user: User {
                    id: 905,
                    username: "Booster".to_owned(),
                    ..User::default()
                },
                nick: None,
                avatar: None,
                avatar_decoration: None,
                roles: vec![ICON_ROLE],
                joined_at: None,
                pending: false,
                display_name_styles: None,
                timeout_until: None,
                unusual_dm_activity_until: None,
                flags: 0,
                premium_since: None,
            },
        );
    }

    /// Module 178758's `fire` pair and module 989433's holographic triple (`a9c9ff`, `ffbbec`, `ffc3a0`) as roles of
    /// a server with `ENHANCED_ROLE_COLORS`.
    fn demo_gradient_roles(&mut self, guild: Id) {
        let me = self.stores.me().map(|me| me.id);
        if let Some(one) = self.stores.guilds.iter_mut().find(|one| one.id == guild) {
            for feature in ["ENHANCED_ROLE_COLORS", "ROLE_ICONS"] {
                if !one.features.iter().any(|f| f == feature) {
                    one.features.push(feature.to_owned());
                }
            }
            one.role_icons.insert(
                GRAD3,
                dc_state::RoleIcon {
                    icon: None,
                    unicode_emoji: char::from_u32(0x1f525).map(String::from),
                    subscription: false,
                },
            );
            for (role, name, color, second, third) in [
                (GRAD2, "Fiery", 0xaa3b3b, Some(0xff4848), None),
                (GRAD3, "Magical", 0xa9c9ff, Some(0xffbbec), Some(0xffc3a0)),
                (GRAD_PLAIN, "Plain", 0x1abc9c, None, None),
            ] {
                one.roles.insert(role, name.to_owned());
                one.role_info.insert(
                    role,
                    dc_state::RoleInfo {
                        position: 7,
                        color,
                        secondary_color: second,
                        tertiary_color: third,
                        ..dc_state::RoleInfo::default()
                    },
                );
            }
        }
        for (id, name, role) in [
            (906, "Fiery", GRAD2),
            (907, "Magical", GRAD3),
            (908, "Plain", GRAD_PLAIN),
        ] {
            self.stores.members.upsert(
                guild,
                Member {
                    user: User {
                        id,
                        username: name.to_owned(),
                        ..User::default()
                    },
                    nick: None,
                    avatar: None,
                    avatar_decoration: None,
                    roles: vec![role],
                    joined_at: None,
                    pending: false,
                    display_name_styles: None,
                    timeout_until: None,
                    unusual_dm_activity_until: None,
                    flags: 0,
                    premium_since: None,
                },
            );
        }
        if let Some(me) = me
            && let Some(mut member) = self.stores.members.get(guild, me).cloned()
        {
            member.roles.push(GRAD3);
            self.stores.members.upsert(guild, member);
        }
        // A hoisted role group named after the role with the icon, as the server lists it (the group header shows
        // the icon before the name), above the online members.
        if let Some(me) = self.stores.current_user.clone() {
            let listed = |id: Id, name: &str| {
                json!({"member": {"nick": null, "user": {"id": id.to_string(), "username": name, "discriminator": "0"},
                    "presence": {"status": "online"}, "roles": [GRAD3.to_string()]}})
            };
            self.stores.dispatch(
                "GUILD_MEMBER_LIST_UPDATE",
                &json!({"guild_id": guild.to_string(),
                    "groups": [{"id": GRAD3.to_string(), "count": 2}, {"id": "online", "count": 2}],
                    "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                        {"group": {"id": GRAD3.to_string()}},
                        listed(907, "Magical"),
                        listed(me.id, &me.username),
                        {"group": {"id": "online"}},
                        {"member": {"nick": null, "user": {"id": "906", "username": "Fiery", "discriminator": "0"}, "presence": {"status": "online"}, "roles": [GRAD2.to_string()]}},
                        {"member": {"nick": null, "user": {"id": "908", "username": "Plain", "discriminator": "0"}, "presence": {"status": "idle"}, "roles": [GRAD_PLAIN.to_string()]}},
                    ]}]}),
            );
        }
    }

    /// Two roles with a colour and a few members each, as the server would have answered the preloads.
    fn demo_roles(&mut self, guild: Id) {
        if let Some(one) = self.stores.guilds.iter_mut().find(|one| one.id == guild) {
            one.roles.insert(MODS, "Moderators".to_owned());
            one.roles.insert(LEADS, "Team Leads".to_owned());
            one.role_info.insert(
                MODS,
                dc_state::RoleInfo {
                    position: 5,
                    color: 0x1abc9c,
                    mentionable: true,
                    guild_connection: false,
                    managed: false,
                    ..dc_state::RoleInfo::default()
                },
            );
        }
        let names = [
            "Zoe", "ada", "grace", "linus", "mallory", "Ben", "carol", "dave", "erin", "frank",
            "gus", "hana",
        ];
        for (index, name) in names.iter().enumerate() {
            let id = 950 + index as Id;
            let roles = if index % 3 == 0 {
                vec![MODS, LEADS]
            } else {
                vec![MODS]
            };
            self.stores.members.upsert(
                guild,
                Member {
                    user: User {
                        id,
                        username: (*name).to_owned(),
                        ..User::default()
                    },
                    nick: None,
                    avatar: None,
                    avatar_decoration: None,
                    roles,
                    joined_at: None,
                    pending: false,
                    display_name_styles: None,
                    timeout_until: None,
                    unusual_dm_activity_until: None,
                    flags: 0,
                    premium_since: None,
                },
            );
        }
        // The lookups the popout would make are answered: 31 members have the role, 12 of them are known.
        self.requested.insert(format!("rolepop-ids:{guild}:{MODS}"));
        self.requested
            .insert(format!("rolepop-ids:{guild}:{LEADS}"));
        self.requested.insert(format!("rolepop-counts:{guild}"));
        self.fetched.insert(
            format!("rolepop-counts:{guild}"),
            json!({ MODS.to_string(): 31, LEADS.to_string(): 4 }),
        );
    }
}
