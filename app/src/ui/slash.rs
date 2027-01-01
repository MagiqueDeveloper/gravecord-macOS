//! Slash commands and the app launcher. The `/` list is fed by the application command index
//! (`/guilds/{id}/application-command-index`, `/channels/{id}/application-command-index`) and the built-in commands of
//! modules 12115 and 743361; a chosen command becomes chips in the composer and its options are filled one after the
//! other. App commands are sent as `POST /interactions` (type 2); built-ins run their own effect, as the official
//! `execute` functions do. Strings are from `design/snapshot/dumps/STRINGS/en-US.json`; rows and sizes from
//! `design/dom/channel/autocomplete-slash-darker-cozy.json` and `apps-launcher-darker-cozy.json`.

use super::motion::Transitions as _;
use super::settings::ScrollSpring;
use super::slash_rank::{self, FREQUENT, FREQUENT_NAME};
use super::tooltip::{Body, Side, Tip};
use super::{Root, avatar_source, color, editor_style, icon, status_dot_sized};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::{Channel, ChannelKind, Id, permissions};
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, MouseButton, Pixels,
    ScrollHandle, SharedString, Window, div, img, prelude::*, px, relative,
};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

mod files;

/// `ApplicationCommandOptionType`.
pub(in crate::ui) const SUB_COMMAND: u64 = 1;
const SUB_COMMAND_GROUP: u64 = 2;
pub(in crate::ui) const STRING: u64 = 3;
pub(in crate::ui) const INTEGER: u64 = 4;
pub(in crate::ui) const BOOLEAN: u64 = 5;
pub(in crate::ui) const USER: u64 = 6;
const CHANNEL: u64 = 7;
pub(in crate::ui) const ROLE: u64 = 8;
const MENTIONABLE: u64 = 9;
pub(in crate::ui) const NUMBER: u64 = 10;
pub(in crate::ui) const ATTACHMENT: u64 = 11;

/// The id the official gives the built-in "application".
pub(super) const BUILT_IN_APP: &str = "-1";
/// The picture of an application without an icon (asset 532406, the last choice of module 486020's
/// `getApplicationIconURL`), under the web app's `/assets/`; also its key among the images.
const DEFAULT_APP_ICON: &str = "aa9bb230adf0286f.png";
/// Rows the list shows before it scrolls (`MAX_LIST_HEIGHT` 420 in the capture).
const LIST_HEIGHT: f32 = 420.;
/// The list's measures (module 962125 as module 255397 sets it up): `listPadding` top, `sectionHeaderHeight`,
/// `rowHeight`, and the `sectionMarginBottom` under every section but the last.
const LIST_TOP: f32 = 8.;
const HEADER_HEIGHT: f32 = 32.;
const ROW_HEIGHT: f32 = 56.;
const SECTION_GAP: f32 = 16.;
/// How far below the scroll position a section's top may be and still count as the one in view (`scrollOffset` of
/// module 255397's `Fk` call).
const IN_VIEW_SLACK: f32 = 20.;
/// The rail (module 255397's `ei` over the list of module 318845): `listPadding` top, and each icon's row
/// (`categoryHeight`), 32 px and the 8 under it, 8 more over the separator before the built-ins.
const RAIL_TOP: f32 = 16.;
const RAIL_ROW: f32 = 40.;
const RAIL_SEPARATOR: f32 = 8.;
/// The rail's squircle (`svg-mask-squircle` of module 573435) drawn as a rounded square: the official corner passes
/// 0.0849 of the size in from both sides at its middle, as a circle of 0.29 of the size does.
const SQUIRCLE_CORNER: f32 = 0.29;
/// The message length limit without Nitro, for options that carry a message (`getMaxMessageLength`).
const MESSAGE_LIMIT: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    Ban,
    Gif,
    Kick,
    Leave,
    Me,
    Msg,
    Nick,
    Shrug,
    Spoiler,
    Tableflip,
    Thread,
    Timeout,
    Unflip,
    /// Not in the pinned client: a plugin's command, by its place in the plugins' table
    /// (`plugin_hooks/plugin_commands.rs`).
    Plugin(u16),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Opt {
    pub name: String,
    pub description: String,
    pub kind: u64,
    pub required: bool,
    pub choices: Vec<(String, Value)>,
    pub channel_types: Vec<u64>,
    pub autocomplete: bool,
    pub max_length: Option<usize>,
    /// The kinds of file an `ATTACHMENT` option takes (`file_types` in module 168186): `image`, `video`, `audio` and
    /// extensions with their dot. Empty takes every file.
    pub file_types: Vec<String>,
    /// `name_localized`, when it differs from the name.
    pub localized_name: Option<String>,
    pub options: Vec<Opt>,
}

impl Opt {
    pub(in crate::ui) fn new(name: &str, kind: u64, description: &str, required: bool) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            kind,
            required,
            choices: Vec::new(),
            channel_types: Vec::new(),
            autocomplete: false,
            max_length: None,
            file_types: Vec::new(),
            localized_name: None,
            options: Vec::new(),
        }
    }

    /// `displayName` of module 168186.
    pub(super) fn display_name(&self) -> &str {
        self.localized_name.as_deref().unwrap_or(&self.name)
    }

    fn from_value(value: &Value) -> Self {
        Self {
            name: value["name_default"]
                .as_str()
                .or_else(|| value["name"].as_str())
                .unwrap_or_default()
                .to_owned(),
            description: value["description_localized"]
                .as_str()
                .or_else(|| value["description"].as_str())
                .unwrap_or_default()
                .to_owned(),
            kind: value["type"].as_u64().unwrap_or(STRING),
            required: value["required"].as_bool().unwrap_or(false),
            choices: value["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|choice| {
                    (
                        choice["name_localized"]
                            .as_str()
                            .or_else(|| choice["name"].as_str())
                            .unwrap_or_default()
                            .to_owned(),
                        choice["value"].clone(),
                    )
                })
                .collect(),
            channel_types: value["channel_types"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect(),
            autocomplete: value["autocomplete"].as_bool().unwrap_or(false),
            max_length: value["max_length"].as_u64().map(|n| n as usize),
            file_types: value["file_types"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|kind| kind.as_str().map(str::to_owned))
                .collect(),
            localized_name: value["name_localized"].as_str().map(str::to_owned),
            options: value["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(Self::from_value)
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cmd {
    pub id: String,
    pub name: String,
    pub description: String,
    pub app_id: String,
    pub app_name: String,
    /// The application's description, which a query also matches (module 264322's `ea`).
    pub app_description: String,
    pub icon: Option<String>,
    pub built_in: Option<Builtin>,
    pub options: Vec<Opt>,
    /// The index entry as it came, which an interaction repeats as `application_command`.
    pub raw: Value,
}

/// What the account may do where the list is shown (the `predicate`s of the built-ins).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CommandScope {
    pub in_guild: bool,
    pub group_dm: bool,
    pub can_kick: bool,
    pub can_ban: bool,
    pub can_moderate: bool,
    pub can_nick: bool,
    pub can_thread: bool,
}

pub(in crate::ui) fn built_in(
    id: i32,
    name: &str,
    which: Builtin,
    description: &str,
    options: Vec<Opt>,
) -> Cmd {
    Cmd {
        id: id.to_string(),
        name: name.to_owned(),
        description: description.to_owned(),
        app_id: BUILT_IN_APP.to_owned(),
        app_name: dc_intl::tr("Built-In").to_owned(),
        app_description: String::new(),
        icon: None,
        built_in: Some(which),
        options,
        raw: Value::Null,
    }
}

pub(in crate::ui) fn message_option(description: &str, required: bool) -> Opt {
    let mut option = Opt::new("message", STRING, description, required);
    option.max_length = Some(MESSAGE_LIMIT);
    option
}

/// Modules 12115 and 743361 (`getBuiltInCommands`), filtered by each command's predicate, in name order.
pub(super) fn built_in_commands(ctx: CommandScope) -> Vec<Cmd> {
    let hours = |label: &str, seconds: i64| (label.to_owned(), json!(seconds));
    let mut ban_days = Opt::new(
        "delete_messages",
        INTEGER,
        dc_intl::tr("How much of their recent message history to delete"),
        true,
    );
    ban_days.choices = vec![
        hours(dc_intl::tr("Don't Delete Any"), 0),
        hours(dc_intl::tr("Previous Hour"), 3600),
        hours(dc_intl::tr("Previous 6 Hours"), 6 * 3600),
        hours(dc_intl::tr("Previous 12 Hours"), 12 * 3600),
        hours(dc_intl::tr("Previous 24 Hours"), 86400),
        hours(dc_intl::tr("Previous 3 Days"), 3 * 86400),
        hours(dc_intl::tr("Previous 7 Days"), 7 * 86400),
    ];
    let mut duration = Opt::new(
        "duration",
        INTEGER,
        dc_intl::tr("How long they should be timed out for"),
        true,
    );
    duration.choices = vec![
        hours(&super::message_text::filled("60 secs"), 60),
        hours(&super::message_text::filled("5 mins"), 300),
        hours(&super::message_text::filled("10 mins"), 600),
        hours(dc_intl::tr("1 hour"), 3600),
        hours(&super::message_text::filled("1 day"), 86400),
        hours(dc_intl::tr("1 week"), 604800),
    ];
    let mut out = Vec::new();
    let mut add = |command: Cmd| out.push(command);
    if ctx.in_guild && ctx.can_ban {
        add(built_in(
            -12,
            "ban",
            Builtin::Ban,
            dc_intl::tr("Ban user"),
            vec![
                Opt::new("user", USER, dc_intl::tr("The user to ban"), true),
                ban_days,
                Opt::new("reason", STRING, dc_intl::tr("The reason for banning, if any"), false),
            ],
        ));
    }
    add(built_in(
        -16,
        "gif",
        Builtin::Gif,
        dc_intl::tr("Search Animated GIFs on the Web"),
        vec![Opt::new("query", STRING, dc_intl::tr("Search for a GIF"), true)],
    ));
    if ctx.in_guild && ctx.can_kick {
        add(built_in(
            -11,
            "kick",
            Builtin::Kick,
            dc_intl::tr("Kick user"),
            vec![
                Opt::new("user", USER, dc_intl::tr("The user to kick"), true),
                Opt::new("reason", STRING, dc_intl::tr("The reason for kicking, if any"), false),
            ],
        ));
    }
    if ctx.group_dm {
        add(built_in(
            -15,
            "leave",
            Builtin::Leave,
            dc_intl::tr("Leave group"),
            vec![Opt::new(
                "silent",
                BOOLEAN,
                dc_intl::tr("Leave without notifying other members"),
                false,
            )],
        ));
    }
    add(built_in(
        -5,
        "me",
        Builtin::Me,
        dc_intl::tr("Displays text with emphasis."),
        vec![message_option(dc_intl::tr("Your message"), true)],
    ));
    add(built_in(
        -14,
        "msg",
        Builtin::Msg,
        dc_intl::tr("Message user"),
        vec![
            Opt::new("user", USER, dc_intl::tr("The user to message"), true),
            message_option(dc_intl::tr("Message to send"), true),
        ],
    ));
    if ctx.in_guild && ctx.can_nick {
        let mut nick = Opt::new("new_nick", STRING, dc_intl::tr("New nickname"), false);
        nick.max_length = Some(32);
        add(built_in(
            -7,
            "nick",
            Builtin::Nick,
            dc_intl::tr("Change nickname on this server."),
            vec![nick],
        ));
    }
    add(built_in(
        -1,
        "shrug",
        Builtin::Shrug,
        dc_intl::tr("Appends ¯\\_(ツ)_/¯ to your message."),
        vec![message_option(dc_intl::tr("Your message"), false)],
    ));
    add(built_in(
        -6,
        "spoiler",
        Builtin::Spoiler,
        dc_intl::tr("Marks your message as a spoiler."),
        vec![message_option(dc_intl::tr("Your message"), true)],
    ));
    add(built_in(
        -2,
        "tableflip",
        Builtin::Tableflip,
        dc_intl::tr("Appends (╯°□°)╯︵ ┻━┻ to your message."),
        vec![message_option(dc_intl::tr("Your message"), false)],
    ));
    if ctx.in_guild && ctx.can_thread {
        let mut name = Opt::new("name", STRING, dc_intl::tr("Type a name for your thread"), true);
        name.max_length = Some(100);
        add(built_in(
            -10,
            "thread",
            Builtin::Thread,
            dc_intl::tr("Start new thread"),
            vec![
                name,
                message_option(dc_intl::tr("Type the first message in your thread"), true),
            ],
        ));
    }
    if ctx.in_guild && ctx.can_moderate {
        add(built_in(
            -13,
            "timeout",
            Builtin::Timeout,
            dc_intl::tr("Timeout user"),
            vec![
                Opt::new("user", USER, dc_intl::tr("The user to timeout"), true),
                duration,
                Opt::new(
                    "reason",
                    STRING,
                    dc_intl::tr("The reason for timing them out, if any"),
                    false,
                ),
            ],
        ));
    }
    add(built_in(
        -3,
        "unflip",
        Builtin::Unflip,
        dc_intl::tr("Appends ┬─┬ ノ( ゜-゜ノ) to your message."),
        vec![message_option(dc_intl::tr("Your message"), false)],
    ));
    out
}

impl Cmd {
    /// Localized name for display and search (`displayName` of module 168186), falling back to canonical `name`.
    pub(super) fn display_name(&self) -> &str {
        self.raw["name_localized"].as_str().unwrap_or(&self.name)
    }
}

/// `ed` of module 264322: restores canonical `name_default` and records `name_localized` when distinct.
fn normalize_choice(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = obj.clone();
    let orig_name = obj.get("name").and_then(Value::as_str);
    let default_name = obj.get("name_default").and_then(Value::as_str);
    if let Some(name) = default_name.or(orig_name) {
        out.insert("name".to_owned(), json!(name));
    }
    if orig_name != default_name
        && let Some(localized) = orig_name
        && (default_name.is_some() || !obj.contains_key("name_localized"))
    {
        out.insert("name_localized".to_owned(), json!(localized));
    }
    Value::Object(out)
}

/// `eo` of module 264322: recursively normalizes an index command option's localized names, descriptions, choices,
/// and nested options.
fn normalize_option(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = obj.clone();
    match obj.get("choices") {
        Some(Value::Array(list)) => {
            out.insert(
                "choices".to_owned(),
                Value::Array(list.iter().map(normalize_choice).collect()),
            );
        }
        Some(Value::Null) => {
            out.remove("choices");
        }
        _ => {}
    }
    match obj.get("options") {
        Some(Value::Array(list)) => {
            out.insert(
                "options".to_owned(),
                Value::Array(list.iter().map(normalize_option).collect()),
            );
        }
        Some(Value::Null) => {
            out.remove("options");
        }
        _ => {}
    }
    let orig_name = obj.get("name").and_then(Value::as_str);
    let default_name = obj.get("name_default").and_then(Value::as_str);
    if let Some(name) = default_name.or(orig_name) {
        out.insert("name".to_owned(), json!(name));
    }
    if orig_name != default_name
        && let Some(localized) = orig_name
        && (default_name.is_some() || !obj.contains_key("name_localized"))
    {
        out.insert("name_localized".to_owned(), json!(localized));
    }
    let orig_desc = obj.get("description").and_then(Value::as_str);
    let default_desc = obj.get("description_default").and_then(Value::as_str);
    if let Some(desc) = default_desc.or(orig_desc) {
        out.insert("description".to_owned(), json!(desc));
    }
    if orig_desc != default_desc
        && let Some(localized) = orig_desc
        && (default_desc.is_some() || !obj.contains_key("description_localized"))
    {
        out.insert("description_localized".to_owned(), json!(localized));
    }
    Value::Object(out)
}

/// `ec` of module 264322: turns an index command's `{user, channels, roles}` permission object into the
/// `[{type, id, permission}]` array `POST /interactions` expects (`ROLE=1, USER=2, CHANNEL=3` of module 392054).
fn normalize_permissions(value: &Value, current_user: Option<Id>) -> Option<Value> {
    match value {
        Value::Array(_) => Some(value.clone()),
        Value::Object(map) => {
            let mut out = Vec::new();
            if let Some(perm) = map.get("user").filter(|v| !v.is_null())
                && let Some(uid) = current_user
            {
                out.push(json!({"type": 2, "id": uid.to_string(), "permission": perm}));
            }
            if let Some(channels) = map.get("channels").and_then(Value::as_object) {
                for (id, perm) in channels {
                    out.push(json!({"type": 3, "id": id, "permission": perm}));
                }
            }
            if let Some(roles) = map.get("roles").and_then(Value::as_object) {
                for (id, perm) in roles {
                    out.push(json!({"type": 1, "id": id, "permission": perm}));
                }
            }
            Some(Value::Array(out))
        }
        _ => None,
    }
}

/// Normalizes a raw `application-command-index` entry to the `rootCommand` shape built by module 264322 (`q`/`eo`/
/// `ed`/`ec`) and sent as `data.application_command` in `POST /interactions`.
pub(super) fn normalize_index_command(value: &Value, current_user: Option<Id>) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = obj.clone();
    let orig_desc = obj.get("description").and_then(Value::as_str);
    let default_desc = obj.get("description_default").and_then(Value::as_str);
    out.insert(
        "description".to_owned(),
        json!(default_desc.or(orig_desc).unwrap_or("")),
    );
    if orig_desc != default_desc
        && let Some(localized) = orig_desc
        && (default_desc.is_some() || !obj.contains_key("description_localized"))
    {
        out.insert("description_localized".to_owned(), json!(localized));
    }
    let orig_name = obj.get("name").and_then(Value::as_str);
    let default_name = obj.get("name_default").and_then(Value::as_str);
    if let Some(name) = default_name.or(orig_name) {
        out.insert("name".to_owned(), json!(name));
    }
    if orig_name != default_name
        && let Some(localized) = orig_name
        && (default_name.is_some() || !obj.contains_key("name_localized"))
    {
        out.insert("name_localized".to_owned(), json!(localized));
    }
    let options = obj
        .get("options")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(normalize_option).collect())
        .unwrap_or_default();
    out.insert("options".to_owned(), Value::Array(options));
    match obj
        .get("permissions")
        .and_then(|perms| normalize_permissions(perms, current_user))
    {
        Some(perms) => {
            out.insert("permissions".to_owned(), perms);
        }
        None => {
            out.remove("permissions");
        }
    }
    Value::Object(out)
}

/// The chat-input commands of an index body, with their applications (`type: 1` or absent).
#[cfg(test)]
pub(super) fn index_commands(index: &Value) -> Vec<Cmd> {
    index_commands_for(index, None)
}

fn cmd_from_index_entry(
    command: &Value,
    application: Option<&Value>,
    current_user: Option<Id>,
) -> Cmd {
    let normalized = normalize_index_command(command, current_user);
    let app_id = normalized["application_id"].as_str().unwrap_or_default();
    Cmd {
        id: normalized["id"].as_str().unwrap_or_default().to_owned(),
        name: normalized["name"].as_str().unwrap_or_default().to_owned(),
        description: normalized["description_localized"]
            .as_str()
            .or_else(|| normalized["description"].as_str())
            .unwrap_or_default()
            .to_owned(),
        app_id: app_id.to_owned(),
        app_name: application
            .and_then(|application| {
                application["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| application["bot"]["username"].as_str())
            })
            .unwrap_or_default()
            .to_owned(),
        app_description: application
            .and_then(|application| application["description"].as_str())
            .unwrap_or_default()
            .to_owned(),
        icon: application
            .and_then(|application| application["icon"].as_str())
            .map(str::to_owned),
        built_in: None,
        options: normalized["options"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Opt::from_value)
            .collect(),
        raw: normalized,
    }
}

/// Like [`index_commands`], with `current_user` for normalizing `{user: bool}` command permissions (`264322` `ec`).
pub(super) fn index_commands_for(index: &Value, current_user: Option<Id>) -> Vec<Cmd> {
    let applications = index["applications"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    index["application_commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|command| command["type"].as_u64().unwrap_or(1) == 1)
        .map(|command| {
            let app_id = command["application_id"].as_str().unwrap_or_default();
            let application = applications
                .iter()
                .find(|application| application["id"].as_str() == Some(app_id));
            cmd_from_index_entry(command, application, current_user)
        })
        .collect()
}

/// Chat-input commands merged from the user-installed index and the guild/channel index,
/// deduplicated and filtered for `place` per modules 264322 and 46477.
pub(super) fn merged_chat_commands(
    user_index: Option<&Value>,
    context_index: Option<&Value>,
    place: &super::profile_commands::CommandPlace,
    current_user: Option<Id>,
) -> Vec<Cmd> {
    super::profile_commands::merged_index_commands(user_index, context_index, place, 1)
        .into_iter()
        .map(|(command, application)| cmd_from_index_entry(&command, Some(&application), current_user))
        .collect()
}

/// `USE_APPLICATION_COMMANDS` of module 652215.
pub(super) const USE_APPLICATION_COMMANDS: u64 = 1 << 31;

/// Does this index command answer the mention `</name:id>` (module 990474 `E`, `untranslatedName === commandName`)?
/// Its id and its name are the mention's, and the mention's further words name its sub-command group and sub-command.
pub(super) fn answers_mention(command: &Value, name: &str, id: u64) -> bool {
    let mut words = name.split(' ');
    let same_id = command["id"]
        .as_str()
        .and_then(|known| known.parse::<u64>().ok())
        == Some(id);
    let canonical_name = command["name_default"]
        .as_str()
        .or_else(|| command["name"].as_str());
    if !same_id || command["type"].as_u64().unwrap_or(1) != 1 || canonical_name != words.next() {
        return false;
    }
    let mut options = &command["options"];
    for word in words {
        let Some(found) = options.as_array().into_iter().flatten().find(|option| {
            option["name_default"]
                .as_str()
                .or_else(|| option["name"].as_str())
                == Some(word)
                && matches!(
                    option["type"].as_u64(),
                    Some(SUB_COMMAND | SUB_COMMAND_GROUP)
                )
        }) else {
            return false;
        };
        options = &found["options"];
    }
    true
}

/// The commands a query lists: names starting with it, then names containing it, then app names. Grouped by
/// application in the order they come (apps first, the built-ins last), each group sorted by name.
pub(super) fn matching(commands: &[Cmd], query: &str) -> Vec<Cmd> {
    let query = query.to_lowercase();
    let rank = |command: &Cmd| -> Option<u8> {
        let name = command.name.to_lowercase();
        let display = command.display_name().to_lowercase();
        if query.is_empty() || name.starts_with(&query) || display.starts_with(&query) {
            Some(0)
        } else if name.contains(&query) || display.contains(&query) {
            Some(1)
        } else if command.app_name.to_lowercase().contains(&query) {
            Some(2)
        } else {
            None
        }
    };
    let mut hits: Vec<(u8, Cmd)> = commands
        .iter()
        .filter_map(|command| rank(command).map(|rank| (rank, command.clone())))
        .collect();
    hits.sort_by(|(a_rank, a), (b_rank, b)| {
        let built_in = |command: &Cmd| command.app_id == BUILT_IN_APP;
        built_in(a)
            .cmp(&built_in(b))
            .then_with(|| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()))
            .then_with(|| a.app_id.cmp(&b.app_id))
            .then_with(|| a_rank.cmp(b_rank))
            .then_with(|| a.name.cmp(&b.name))
    });
    hits.into_iter().map(|(_, command)| command).collect()
}

/// A value the user filled in, with how it is shown in its chip.
#[derive(Clone, Debug)]
pub(super) struct Filled {
    pub opt: Opt,
    pub value: Value,
    pub shown: String,
}

/// A command whose options are being filled in the composer.
pub(super) struct Pending {
    pub cmd: Cmd,
    pub filled: Vec<Filled>,
    /// Ordered list of option names currently shown as pills in the composer.
    pub order: Vec<String>,
    /// Options left empty (when required) or invalid, mapped to their error message; rendered with a red outline.
    pub invalid: HashMap<String, String>,
    /// Uncommitted raw text kept for invalid options so newly typed text is preserved when navigating away.
    pub drafts: HashMap<String, String>,
    /// Filter/free text typed outside the option pills when `focused` is `None`.
    pub trailing_text: String,
    /// The option currently focused in the composer editor (`None` when choosing a subcommand or cursor is outside pills).
    pub focused: Option<String>,
    pub selected: usize,
    /// The arrows moved the highlight in the current option's list: Enter picks it rather than skipping the option.
    pub navigated: bool,
    /// The channel the command was opened in.
    pub channel: Option<Id>,
    /// Tells this command from one opened after it, for a file dialog that answers late.
    pub serial: u64,
    /// The files given to `ATTACHMENT` options, by option name. Kept apart from the message's own files, as the
    /// `SlashCommand` drafts of module 31717 are.
    pub files: Vec<(String, super::uploads::Pending)>,
    /// The file options that were given a file at some point: their card stays once the file is removed.
    pub opened_files: Vec<String>,
}

impl Pending {
    /// Whether the command is still waiting for a subcommand or subcommand-group choice.
    pub(super) fn choosing_subcommand(&self) -> bool {
        active_options(&self.cmd, &self.filled)
            .iter()
            .any(|option| matches!(option.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
    }

    /// The option currently focused in the composer, or the synthetic subcommand picker when choosing a subcommand.
    pub(super) fn active_option(&self) -> Option<Opt> {
        if self.choosing_subcommand() {
            return current_option(&self.cmd, &self.filled);
        }
        let name = self.focused.as_deref()?;
        active_options(&self.cmd, &self.filled)
            .iter()
            .find(|option| option.name == name)
            .cloned()
    }

    /// The ordered list of option pills currently materialized in the composer.
    pub(super) fn visible_options(&self) -> Vec<Opt> {
        if self.choosing_subcommand() {
            return Vec::new();
        }
        let options = active_options(&self.cmd, &self.filled);
        self.order
            .iter()
            .filter_map(|name| options.iter().find(|opt| &opt.name == name).cloned())
            .collect()
    }

    /// All required options not currently materialized in `self.order` (unfiltered, for `+N more` counts).
    pub(super) fn all_available_required(&self) -> Vec<Opt> {
        if self.choosing_subcommand() {
            return Vec::new();
        }
        active_options(&self.cmd, &self.filled)
            .iter()
            .filter(|opt| opt.required && !self.order.iter().any(|n| n == &opt.name))
            .cloned()
            .collect()
    }

    /// All optional options not currently materialized in `self.order` (unfiltered, for `+N option(s)` counts).
    pub(super) fn all_available_optionals(&self) -> Vec<Opt> {
        if self.choosing_subcommand() {
            return Vec::new();
        }
        active_options(&self.cmd, &self.filled)
            .iter()
            .filter(|opt| !opt.required && !self.order.iter().any(|n| n == &opt.name))
            .cloned()
            .collect()
    }

    fn matches_filter(&self, opt: &Opt) -> bool {
        let query = self.trailing_text.trim().to_lowercase();
        query.is_empty()
            || opt.name.to_lowercase().contains(&query)
            || opt.description.to_lowercase().contains(&query)
    }

    /// Required options not currently materialized in `self.order`, filtered by `trailing_text`.
    pub(super) fn available_required(&self) -> Vec<Opt> {
        self.all_available_required()
            .into_iter()
            .filter(|opt| self.matches_filter(opt))
            .collect()
    }

    /// Unmaterialized optional options, filtered by `trailing_text`.
    pub(super) fn available_optionals(&self) -> Vec<Opt> {
        self.all_available_optionals()
            .into_iter()
            .filter(|opt| self.matches_filter(opt))
            .collect()
    }

    /// All filtered unmaterialized options (required first, then optional) for popup keyboard navigation.
    pub(super) fn available_addable(&self) -> Vec<Opt> {
        let mut out = self.available_required();
        out.extend(self.available_optionals());
        out
    }

    /// Initial pill order for a command (or after choosing a subcommand): all required options.
    fn default_order(cmd: &Cmd, filled: &[Filled]) -> Vec<String> {
        let options = active_options(cmd, filled);
        if options
            .iter()
            .any(|option| matches!(option.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
        {
            return Vec::new();
        }
        options
            .iter()
            .filter(|option| option.required)
            .map(|option| option.name.clone())
            .collect()
    }

    fn ensure_in_order(&mut self, name: &str) {
        if !self.order.iter().any(|n| n == name) {
            self.order.push(name.to_owned());
        }
    }

    fn upsert_filled(&mut self, opt: Opt, value: Value, shown: String) {
        self.invalid.remove(&opt.name);
        self.drafts.remove(&opt.name);
        if let Some(existing) = self.filled.iter_mut().find(|step| {
            !matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP) && step.opt.name == opt.name
        }) {
            existing.opt = opt;
            existing.value = value;
            existing.shown = shown;
        } else {
            self.place(Filled { opt, value, shown });
        }
    }

    fn mark_invalid(&mut self, name: &str, reason: &str, draft: Option<String>) {
        self.clear_filled(name);
        self.invalid.insert(name.to_owned(), reason.to_owned());
        match draft {
            Some(text) if !text.is_empty() => {
                self.drafts.insert(name.to_owned(), text);
            }
            _ => {
                self.drafts.remove(name);
            }
        }
    }

    fn clear_filled(&mut self, name: &str) {
        self.filled.retain(|step| {
            matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP) || step.opt.name != name
        });
    }

    fn filled_for(&self, name: &str) -> Option<&Filled> {
        self.filled.iter().find(|step| {
            !matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP)
                && step.opt.name == name
                && !step.value.is_null()
        })
    }
}

/// The options now being asked: the command's, or those of the sub-command or group chosen so far.
pub(super) fn active_options<'a>(cmd: &'a Cmd, filled: &[Filled]) -> &'a [Opt] {
    let mut options: &[Opt] = &cmd.options;
    for step in filled {
        if matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP)
            && let Some(found) = options.iter().find(|option| option.name == step.opt.name)
        {
            options = &found.options;
        }
    }
    options
}

fn leaf_filled(filled: &[Filled]) -> &[Filled] {
    filled
        .iter()
        .rposition(|step| matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
        .map_or(filled, |index| &filled[index + 1..])
}

/// The option to ask next: a sub-command to choose, or the first option not filled yet.
pub(super) fn current_option(cmd: &Cmd, filled: &[Filled]) -> Option<Opt> {
    let options = active_options(cmd, filled);
    if options
        .iter()
        .any(|option| matches!(option.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
    {
        return Some(Opt {
            name: "subcommand".to_owned(),
            description: String::new(),
            kind: SUB_COMMAND,
            required: true,
            choices: options
                .iter()
                .map(|option| (option.name.clone(), json!(option.name)))
                .collect(),
            channel_types: Vec::new(),
            autocomplete: false,
            max_length: None,
            file_types: Vec::new(),
            localized_name: None,
            options: Vec::new(),
        });
    }
    let filled = leaf_filled(filled);
    options
        .iter()
        .find(|option| !filled.iter().any(|step| step.opt.name == option.name))
        .cloned()
}

fn missing_required(cmd: &Cmd, filled: &[Filled]) -> Option<Opt> {
    let options = active_options(cmd, filled);
    if options
        .iter()
        .any(|option| matches!(option.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
    {
        return current_option(cmd, filled);
    }
    let filled = leaf_filled(filled);
    options
        .iter()
        .find(|option| {
            // A file option passed with Tab is there without a value.
            option.required
                && !filled
                    .iter()
                    .any(|step| step.opt.name == option.name && !step.value.is_null())
        })
        .cloned()
}

/// `options` of an interaction: a chosen sub-command (and group) nests the options filled after it.
pub(super) fn nested_options(filled: &[Filled]) -> Vec<Value> {
    fn build(filled: &[Filled]) -> Vec<Value> {
        let mut out = Vec::new();
        let mut index = 0;
        while index < filled.len() {
            let step = &filled[index];
            if matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP) {
                out.push(json!({
                    "type": step.opt.kind,
                    "name": step.opt.name,
                    "options": build(&filled[index + 1..]),
                }));
                break;
            }
            out.push(json!({"type": step.opt.kind, "name": step.opt.name, "value": step.value}));
            index += 1;
        }
        out
    }
    build(filled)
}

/// `options` of an autocomplete request (type 4): nests the focused option inside any chosen sub-command.
pub(super) fn autocomplete_options(filled: &[Filled], focused: &Opt, query: &str) -> Vec<Value> {
    fn build(filled: &[Filled], focused: &Opt, query: &str) -> Vec<Value> {
        let mut out = Vec::new();
        for (index, step) in filled.iter().enumerate() {
            if matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP) {
                out.push(json!({
                    "type": step.opt.kind,
                    "name": step.opt.name,
                    "options": build(&filled[index + 1..], focused, query),
                }));
                return out;
            }
            // A file is not uploaded before the command runs, so it is left out here (module 545152).
            if !step.value.is_null() && step.opt.kind != ATTACHMENT && step.opt.name != focused.name {
                out.push(json!({"type": step.opt.kind, "name": step.opt.name, "value": step.value}));
            }
        }
        out.push(json!({
            "type": focused.kind,
            "name": focused.name,
            "value": query,
            "focused": true,
        }));
        out
    }
    build(filled, focused, query)
}

/// Converts raw `APPLICATION_COMMAND_AUTOCOMPLETE_RESPONSE` `choices` array into [`Choice`] entries.
pub(super) fn parse_autocomplete_choices(choices: &[Value], option_kind: u64) -> Vec<Choice> {
    choices
        .iter()
        .filter_map(|choice| {
            let label = choice["name_localized"]
                .as_str()
                .or_else(|| choice["name"].as_str())?
                .to_owned();
            let raw_val = &choice["value"];
            let value = if option_kind == INTEGER
                && let Some(n) = raw_val.as_str().and_then(|s| s.parse::<i64>().ok())
            {
                json!(n)
            } else {
                raw_val.clone()
            };
            Some(Choice { label, value })
        })
        .take(25)
        .collect()
}

/// Filters a guild's channels for an application command `CHANNEL` option by `channel_types`, `VIEW_CHANNEL`,
/// and query substring, ordered by channel position.
pub(super) fn filter_channel_choices(
    guild: &dc_state::Guild,
    me: Option<permissions::Me>,
    opt: &Opt,
    query: &str,
) -> Vec<Choice> {
    let query = query.trim().to_lowercase();
    let keep = |label: &str| query.is_empty() || label.to_lowercase().contains(&query);
    let mut channels: Vec<&Channel> = guild
        .channels
        .iter()
        .filter(|channel| {
            if opt.channel_types.is_empty() {
                channel.kind != ChannelKind::Category
            } else {
                opt.channel_types.contains(&channel.kind.as_u64())
            }
        })
        .filter(|channel| {
            me.is_none_or(|me| permissions::can_in_channel(guild, channel, me, permissions::VIEW_CHANNEL))
        })
        .filter(|channel| keep(&channel.name))
        .collect();
    channels.sort_by_key(|channel| channel.position);
    channels
        .into_iter()
        .take(25)
        .map(|channel| Choice {
            label: channel.name.clone(),
            value: json!(channel.id.to_string()),
        })
        .collect()
}

/// The body of `POST /interactions` for a chat-input command (modules 545152 and 870801).
pub(super) fn interaction_body(
    cmd: &Cmd,
    filled: &[Filled],
    guild: Option<Id>,
    channel: Id,
    session: &str,
    nonce: &str,
) -> Value {
    let mut data = json!({
        "version": cmd.raw["version"],
        "id": cmd.id,
        "name": cmd.name,
        "type": cmd.raw["type"].as_u64().unwrap_or(1),
        "options": nested_options(filled),
        "application_command": cmd.raw,
        "attachments": [],
    });
    if let Some(cmd_guild) = cmd.raw["guild_id"].as_str() {
        data["guild_id"] = json!(cmd_guild);
    }
    let mut body = json!({
        "type": 2,
        "application_id": cmd.app_id,
        "channel_id": channel.to_string(),
        "session_id": session,
        "data": data,
        "nonce": nonce,
        "analytics_location": "slash_ui",
    });
    if let Some(guild) = guild {
        body["guild_id"] = json!(guild.to_string());
    }
    body
}

/// The body of `POST /interactions` for dynamic option autocomplete (type 4, modules 545152 and 721768 `WL`).
pub(super) fn autocomplete_body(
    cmd: &Cmd,
    options: Vec<Value>,
    guild: Option<Id>,
    channel: Id,
    session: &str,
    nonce: &str,
) -> Value {
    let mut data = json!({
        "version": cmd.raw["version"],
        "id": cmd.id,
        "name": cmd.name,
        "type": cmd.raw["type"].as_u64().unwrap_or(1),
        "options": options,
        "application_command": cmd.raw,
    });
    if let Some(cmd_guild) = cmd.raw["guild_id"].as_str() {
        data["guild_id"] = json!(cmd_guild);
    }
    let mut body = json!({
        "type": 4,
        "application_id": cmd.app_id,
        "channel_id": channel.to_string(),
        "session_id": session,
        "data": data,
        "nonce": nonce,
    });
    if let Some(guild) = guild {
        body["guild_id"] = json!(guild.to_string());
    }
    body
}

pub(in crate::ui) fn string_value(filled: &[Filled], name: &str) -> String {
    filled
        .iter()
        .find(|step| step.opt.name == name)
        .and_then(|step| step.value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The message a text built-in sends (`execute` of shrug, tableflip, unflip, me and spoiler).
pub(super) fn text_content(which: Builtin, message: &str) -> Option<String> {
    let text = match which {
        Builtin::Shrug => format!("{message} ¯\\_(ツ)_/¯"),
        Builtin::Tableflip => format!("{message} (╯°□°)╯︵ ┻━┻"),
        Builtin::Unflip => format!("{message} ┬─┬ノ( º _ ºノ)"),
        Builtin::Me => format!("_{message}_"),
        Builtin::Spoiler => format!("||{message}||"),
        _ => return None,
    };
    Some(text.trim().to_owned())
}

/// What is typed into an option, as the value it stands for; `Err` is a reason shown to the person.
pub(super) fn parse_value(opt: &Opt, text: &str) -> Result<(Value, String), &'static str> {
    let text = text.trim();
    if text.is_empty() && opt.required {
        return Err(dc_intl::tr("This field is required"));
    }
    match opt.kind {
        STRING => {
            if let Some(max) = opt.max_length
                && text.chars().count() > max
            {
                return Err(dc_intl::tr("Too long"));
            }
            Ok((json!(text), text.to_owned()))
        }
        INTEGER => text
            .parse::<i64>()
            .map(|n| (json!(n), n.to_string()))
            .map_err(|_| dc_intl::tr("Enter a whole number")),
        NUMBER => text
            .parse::<f64>()
            .map(|n| (json!(n), n.to_string()))
            .map_err(|_| dc_intl::tr("Enter a number")),
        ATTACHMENT => Err(dc_intl::t("GRdFni")),
        _ => Err(dc_intl::tr("Choose one from the list")),
    }
}

/// One line the option list offers while an option is being chosen.
#[derive(Clone, Debug)]
pub(super) struct Choice {
    pub label: String,
    pub value: Value,
}

pub(super) struct List {
    /// The rows: with a query, module 131057's list; without one, the Frequently Used rows, then every section.
    pub commands: Vec<Cmd>,
    /// How many of the first rows are the Frequently Used section (`XC` of module 264322).
    pub frequent: usize,
    /// The highlighted row, counted in the rows shown.
    pub selected: usize,
    pub scroll: ScrollHandle,
    pub query: String,
    /// The application whose rail icon was pressed (`filteredSectionId` of module 842209 `cu`): only its commands are
    /// listed until that icon is pressed again.
    pub filter: Option<String>,
    /// See [`List::active_section`].
    active: Cell<usize>,
    /// Where the list was when `active` was worked out; none before that, or since the commands changed.
    active_at: Cell<Option<Pixels>>,
    /// The rail's scroller.
    pub rail: ScrollHandle,
    /// The rail's animated scroll (module 354730's spring) to the section in view.
    rail_spring: Rc<RefCell<ScrollSpring>>,
}

impl List {
    /// Module 131057's list for the text after the slash: one title over every row, no sections and no rail.
    pub(super) fn flat(&self) -> bool {
        !self.query.is_empty()
    }

    /// The section row `at` is in: the Frequently Used section, else its application's.
    fn section(&self, at: usize) -> &str {
        if at < self.frequent {
            FREQUENT
        } else {
            group_key(&self.commands[at])
        }
    }

    /// The rows listed, each with its section: every row, or only the filtered application's section.
    pub(super) fn shown(&self) -> impl Iterator<Item = (&str, &Cmd)> {
        self.commands
            .iter()
            .enumerate()
            .map(|(at, command)| (self.section(at), command))
            .filter(|(section, _)| self.filter.as_deref().is_none_or(|app| *section == app))
    }

    /// The child of the list's scroller that draws shown row `row`: each section's header comes before its rows, the
    /// one title before every row of a query's list.
    fn child_of(&self, row: usize) -> usize {
        // Bring the title back when the selection wraps.
        if row == 0 {
            return 0;
        }
        if self.flat() {
            return row + 1;
        }
        let mut last = None;
        let headers = self
            .shown()
            .take(row + 1)
            .filter(|(section, _)| last.replace(*section) != Some(*section))
            .count();
        row + headers
    }

    /// The application whose section is at the top of the list (`Fk` of module 887695): the last section shown whose
    /// top is at most [`IN_VIEW_SLACK`] below the scroll position, else the first.
    fn section_in_view(&self) -> Option<&str> {
        let at = IN_VIEW_SLACK - f32::from(self.scroll.offset().y);
        let mut top = LIST_TOP;
        let mut in_view = None;
        let mut last = None;
        for (app, _) in self.shown() {
            if last != Some(app) {
                if last.is_some() {
                    top += SECTION_GAP;
                }
                if in_view.is_some() && at < top {
                    break;
                }
                in_view = Some(app);
                last = Some(app);
                top += HEADER_HEIGHT;
            }
            top += ROW_HEIGHT;
        }
        in_view
    }

    /// The application of each section of the rail (`sectionDescriptors`): every section, filtered or not.
    fn sections(&self) -> Vec<&str> {
        let mut sections: Vec<&str> = (0..self.commands.len())
            .map(|at| self.section(at))
            .collect();
        sections.dedup();
        sections
    }

    /// The section in view as a place in the rail (`activeCategoryIndex` of module 850992's store), which the rail
    /// follows. Worked out again only once the list moved or got other commands, as the official does on its scroll
    /// event and on new commands: a filter set or cleared where the list already is leaves it. As in `Fk`, the place
    /// of the section in view among the sections shown is checked against the stored place, which counts every
    /// section: a filtered list shows its one section at 0, so a stored 0 stays.
    fn active_section(&self) -> usize {
        let at = self.scroll.offset().y;
        if self.active_at.replace(Some(at)) != Some(at) {
            let mut shown: Vec<&str> = self.shown().map(|(section, _)| section).collect();
            shown.dedup();
            let in_view = self.section_in_view();
            let local = shown.iter().position(|&app| Some(app) == in_view).unwrap_or(0);
            if local != self.active.get() {
                let app = shown.get(local);
                let index = app.and_then(|app| self.sections().iter().position(|each| each == app));
                if let Some(index) = index {
                    let before = self.active.replace(index);
                    if index != before {
                        self.follow_rail(index, index > before);
                    }
                }
            }
        }
        self.active.get()
    }

    /// Brings rail icon `index` into view as module 318845 does for a new `activeCategoryIndex`: module 962125's
    /// `scrollRowIntoView`, animated, with module 255397's `getScrollOffsetForIndex` as the offset (`down` when the
    /// index grew).
    fn follow_rail(&self, index: usize, down: bool) {
        let sections = self.sections();
        let separated = |at: usize| sections.get(at + 1) == Some(&BUILT_IN_APP);
        let height = |at: usize| RAIL_ROW + if separated(at) { RAIL_SEPARATOR } else { 0. };
        let top = RAIL_TOP + (0..index).map(height).sum::<f32>();
        let bottom = top + height(index);
        let offset = match down {
            true if separated(index) => 0.,
            false if index == 0 => 0.,
            _ => 8.,
        };
        let scroll = -f32::from(self.rail.offset().y);
        let view = f32::from(self.rail.bounds().size.height);
        let to = if top - offset <= scroll {
            if index == 0 { 0. } else { top - offset }
        } else if bottom + offset >= scroll + view {
            bottom + offset - view
        } else {
            return;
        };
        let to = to.clamp(0., f32::from(self.rail.max_offset().y).max(0.));
        if (to - scroll).abs() > 0.5 {
            self.rail_spring
                .borrow_mut()
                .aim(f64::from(scroll), f64::from(to));
        }
    }
}

pub(super) struct Launcher {
    pub search: Entity<Editor>,
    /// The pages opened over the home (`pushHistory` of module 621377): the back button pops one.
    pub pages: Vec<super::launcher_home::LauncherPage>,
}

#[derive(Default)]
pub(super) struct State {
    pub list: Option<List>,
    pub pending: Option<Pending>,
    pub launcher: Option<Launcher>,
    /// Applications whose commands were used, newest first (the launcher's Recents).
    pub recents: Vec<(String, Option<String>, String)>,
    /// This client's command uses by key (module 26909's `pendingUsages`, added up), for the account in `uses_for`.
    pub uses: Vec<(String, dc_state::frecency::Usage)>,
    pub uses_for: Option<Id>,
    /// The uses the open launcher's app page orders its Recents by ([`Root::count_launcher_uses`]).
    pub launcher_uses: Option<slash_rank::Frecency>,
    /// A reason the last Enter did not run the command.
    pub notice: Option<String>,
    /// `/gif` ran: the key handler opens the picker on its GIF tab, which needs the window.
    pub open_gif: bool,
    pub autocomplete_nonce: Option<String>,
    pub autocomplete_key: Option<(String, String, String)>,
    pub autocomplete_choices: Vec<Choice>,
    /// How many commands were opened, for [`Pending::serial`].
    opened: u64,
}

impl State {
    /// Exchanges what belongs to one composer (`Root::in_view`). The commands used, their counts and the numbering of
    /// the opened ones are the client's.
    pub(super) fn swap_view(&mut self, other: &mut Self) {
        std::mem::swap(self, other);
        std::mem::swap(&mut self.recents, &mut other.recents);
        std::mem::swap(&mut self.uses, &mut other.uses);
        std::mem::swap(&mut self.uses_for, &mut other.uses_for);
        std::mem::swap(&mut self.opened, &mut other.opened);
    }
}

/// Whether leaving an empty composer should skip `opt` (true only for non-required options).
pub(super) fn should_skip_optional(opt: &Opt, text: &str) -> bool {
    text.trim().is_empty() && !opt.required
}

/// Whether Tab or Enter leaves an optional option empty (skips it) instead of taking the highlighted choice of its
/// list. With a list on screen, Tab takes the highlighted choice, as the official autocomplete does, and so does Enter
/// once the arrows moved the highlight; Enter alone still skips the empty option so the command can be sent.
pub(super) fn skips_option(
    opt: &Opt,
    text: &str,
    has_choices: bool,
    tab: bool,
    navigated: bool,
) -> bool {
    should_skip_optional(opt, text) && !(has_choices && (tab || navigated))
}

/// The texts of a message that may hold a command mention: its own, and those of its embeds, its components and the
/// message it forwards.
pub(super) fn mention_texts(message: &dc_state::Message) -> Vec<&str> {
    let mut texts = vec![message.content.as_str()];
    embed_texts(&message.embeds, &mut texts);
    component_texts(&message.extra.components, &mut texts);
    if let Some(forwarded) = &message.forwarded {
        texts.push(&forwarded.content);
        embed_texts(&forwarded.embeds, &mut texts);
        component_texts(&forwarded.components, &mut texts);
    }
    texts
}

fn embed_texts<'a>(embeds: &'a [dc_state::Embed], texts: &mut Vec<&'a str>) {
    for embed in embeds {
        texts.extend(embed.title.as_deref());
        texts.extend(embed.description.as_deref());
        for field in &embed.fields {
            texts.push(&field.name);
            texts.push(&field.value);
        }
        component_texts(&embed.components, texts);
    }
}

fn component_texts<'a>(
    components: &'a [dc_state::components::Component],
    texts: &mut Vec<&'a str>,
) {
    use dc_state::components::Component;
    for component in components {
        match component {
            Component::TextDisplay { content, .. } => texts.push(content),
            Component::Container { components, .. } | Component::Section { components, .. } => {
                component_texts(components, texts);
            }
            _ => {}
        }
    }
}

/// A command mention that was drawn, and whether it is a link in its channel.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct KnownMention {
    channel: Id,
    id: u64,
    name: String,
    link: bool,
}

/// The command with the id and name of a mention, and its application, as module 842209 `D3` and `EW` look it up: in
/// the user-installed index first, then in the server's or the bot DM's, whatever its own permissions say.
fn mentioned_command<'a>(
    user_index: Option<&'a Value>,
    context_index: Option<&'a Value>,
    name: &str,
    id: u64,
) -> Option<(&'a Value, Option<&'a Value>)> {
    [user_index, context_index].into_iter().flatten().find_map(|index| {
        let command = index["application_commands"]
            .as_array()?
            .iter()
            .find(|command| answers_mention(command, name, id))?;
        let application = index["applications"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|application| application["id"] == command["application_id"]);
        Some((command, application))
    })
}

impl Root {
    fn slash_context(&self) -> CommandScope {
        let guild = self.current_guild();
        let channel = self.current_channel().cloned();
        let me = self.stores.me();
        let can = |permission: u64| match (guild, &channel, me) {
            (Some(guild), Some(channel), Some(me)) => {
                permissions::can_in_channel(guild, channel, me, permission)
            }
            _ => false,
        };
        CommandScope {
            in_guild: guild.is_some(),
            group_dm: self.current_dm().is_some_and(|dm| dm.kind == 3),
            can_kick: can(permissions::KICK_MEMBERS),
            can_ban: can(permissions::BAN_MEMBERS),
            can_moderate: can(permissions::MODERATE_MEMBERS),
            can_nick: can(permissions::CHANGE_NICKNAME) || can(permissions::MANAGE_NICKNAMES),
            can_thread: channel.as_ref().is_some_and(|channel| {
                matches!(channel.kind, ChannelKind::Text | ChannelKind::Other(5))
            }),
        }
    }

    /// Everything the `/` list can offer here: the merged user & context index commands, then the built-ins.
    pub(super) fn all_commands(&self) -> Vec<Cmd> {
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let place = self.command_place();
        let mut commands = merged_chat_commands(
            self.user_command_index_value(),
            self.command_index_value(),
            &place,
            me,
        );
        commands.extend(built_in_commands(self.slash_context()));
        // Not in the pinned client: the plugins' commands (`plugin_hooks/plugin_commands.rs`).
        commands.extend(self.plugin_commands());
        commands
    }

    /// This account's own command uses, read from local storage once per account (module 26909 keeps its
    /// `pendingUsages` in a persisted store).
    fn load_command_uses(&mut self) {
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        if self.slash.uses_for == me {
            return;
        }
        self.slash.uses_for = me;
        self.slash.uses = match me {
            // Tests share one storage map: a use recorded by one would reach the lists of the others.
            Some(me) if !cfg!(test) => crate::storage::read(slash_rank::USES_KEY, |stored| {
                slash_rank::uses_from_json(&stored[me.to_string()])
            }),
            _ => Vec::new(),
        };
    }

    /// `APPLICATION_COMMAND_USED` (module 545152, for every command run): one more use under module 26909's key, kept
    /// in local storage. It is not written to the account's settings, as this client writes none of its frecency maps.
    fn record_command_use(&mut self, command: &Cmd, path: &[&str]) {
        self.load_command_uses();
        let Some(me) = self.slash.uses_for else {
            return;
        };
        let key = slash_rank::usage_key(command, path, self.guild);
        slash_rank::track(&mut self.slash.uses, key, super::elapsed::now_ms());
        if !cfg!(test) {
            let mut stored = crate::storage::get(slash_rank::USES_KEY)
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            stored[me.to_string()] = slash_rank::uses_to_json(&self.slash.uses);
            crate::storage::set(slash_rank::USES_KEY, stored);
        }
    }

    /// Module 26909's history here: the synced `applicationCommandFrecency` with this account's own uses on top.
    fn command_frecency(&self) -> slash_rank::Frecency {
        let synced = self
            .fetched
            .get(super::actions::FRECENCY_KEY)
            .and_then(|body| body["settings"].as_str())
            .map(|settings| {
                dc_proto::frecency::emoji_map(settings, slash_rank::APPLICATION_COMMAND_FRECENCY)
            })
            .unwrap_or_default()
            .into_iter()
            .map(|(key, item)| {
                let usage = dc_state::frecency::Usage {
                    total_uses: item.total_uses,
                    recent_uses: item.recent_uses,
                };
                (key, usage)
            })
            .collect();
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let own: &[_] = if self.slash.uses_for == me {
            &self.slash.uses
        } else {
            &[]
        };
        slash_rank::Frecency::new(synced, own, super::elapsed::now_ms())
    }

    /// Counts the command uses for the launcher's app page: as it opens, and when the synced ones arrive.
    pub(super) fn count_launcher_uses(&mut self) {
        self.load_command_uses();
        self.slash.launcher_uses = Some(self.command_frecency());
    }

    /// Rebuilds the `/` list for what is typed. Called by the autocomplete refresh with the text after the slash.
    pub(super) fn refresh_slash(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        let query = query.filter(|_| self.slash.pending.is_none());
        let Some(query) = query else {
            if self.slash.list.is_some() {
                self.drop_slash_list();
                self.redraw_composer(cx);
            }
            return;
        };
        self.request_command_index();
        if !query.is_empty() {
            self.clear_rail_tip();
        }
        self.load_command_uses();
        let frecency = self.command_frecency();
        let all = self.all_commands();
        let (commands, frequent) = if query.is_empty() {
            slash_rank::discovery(&all, &frecency, self.guild)
        } else {
            (slash_rank::ranked(&all, query, &frecency, self.guild), 0)
        };
        for command in &commands {
            self.request_command_icon(command);
        }
        let iconless = commands
            .iter()
            .any(|command| command.icon.is_none() && command.app_id != BUILT_IN_APP);
        if iconless {
            self.request_image(
                DEFAULT_APP_ICON.to_owned(),
                format!("{}/assets/{DEFAULT_APP_ICON}", dc_proto::pin::WEBAPP_ORIGIN),
            );
        }
        if commands.is_empty() {
            self.drop_slash_list();
            self.redraw_composer(cx);
            return;
        }
        let list = match self.slash.list.take() {
            Some(old) if old.query == query => {
                // A filter stays while the commands load; an application gone from them takes it along. The filtered
                // list goes back to its top when its commands change (the layout effect on `[E, y]` in module 255397).
                let changed = old.commands != commands || old.frequent != frequent;
                let filter = old.filter.filter(|app| {
                    commands[frequent..]
                        .iter()
                        .any(|command| group_key(command) == app)
                });
                if filter.is_some() && changed {
                    old.scroll.set_offset(gpui::Point::default());
                }
                if changed {
                    old.active_at.set(None);
                }
                List {
                    selected: old.selected.min(commands.len() - 1),
                    commands,
                    frequent,
                    filter,
                    ..old
                }
            }
            _ => List {
                commands,
                frequent,
                selected: 0,
                scroll: ScrollHandle::new(),
                query: query.to_owned(),
                filter: None,
                active: Cell::new(0),
                active_at: Cell::new(None),
                rail: ScrollHandle::new(),
                rail_spring: Rc::default(),
            },
        };
        self.slash.list = Some(list);
        self.redraw_composer(cx);
    }

    /// A press on an application's icon in the rail (`onSectionClick` of module 255397): the list shows only that
    /// application's commands, or every command again when its icon was the one filtering or is the Frequently Used
    /// one, from its top. The highlighted row keeps its number.
    pub(super) fn press_rail_section(&mut self, app: &str, cx: &mut Context<Self>) {
        let Some(list) = self.slash.list.as_mut() else {
            return;
        };
        // The icon was drawn for the list before this one, which may no longer have the section.
        if list.flat() || !list.sections().contains(&app) {
            return;
        }
        if app == FREQUENT {
            list.active.set(0);
            list.active_at.set(None);
            list.follow_rail(0, false);
        }
        // The Frequently Used icon never filters: it clears the filter and goes to the top.
        list.filter = if list.filter.as_deref() == Some(app) || app == FREQUENT {
            None
        } else {
            Some(app.to_owned())
        };
        list.scroll.set_offset(gpui::Point::default());
        self.redraw_composer(cx);
    }

    /// Closes the `/` list and the rail's tooltip with it: once its icon is no longer drawn, nothing else would.
    pub(super) fn drop_slash_list(&mut self) {
        self.slash.list = None;
        self.clear_rail_tip();
    }

    fn clear_rail_tip(&mut self) {
        if self
            .tip
            .as_ref()
            .is_some_and(|tip| tip.key().starts_with(RAIL_TIP))
        {
            self.tip = None;
        }
        if self
            .tip_pending
            .as_ref()
            .is_some_and(|tip| tip.key.starts_with(RAIL_TIP))
        {
            self.tip_pending = None;
        }
    }

    fn request_command_icon(&mut self, command: &Cmd) {
        if let Some(hash) = &command.icon {
            let key = format!("app-icon:{}:{hash}", command.app_id);
            self.request_image(
                key,
                format!(
                    "https://cdn.discordapp.com/app-icons/{}/{hash}.png?size=64",
                    command.app_id
                ),
            );
        }
    }

    /// `/name ` typed out in full becomes the command's chip, as in the official editor.
    pub(super) fn slash_convert(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.slash.pending.is_some() {
            return false;
        }
        let Some(rest) = text.strip_prefix('/') else {
            return false;
        };
        let Some((name, remainder)) = rest.split_once(' ') else {
            return false;
        };
        let commands = self.all_commands();
        // Module 870748 leaves ambiguous names in the picker.
        let mut matches = commands.into_iter().filter(|command| {
            command.name.eq_ignore_ascii_case(name)
                || command.display_name().eq_ignore_ascii_case(name)
                || command.display_name().split_once(' ').is_some_and(|(first, _)| first.eq_ignore_ascii_case(name))
        });
        let Some(found) = matches.next() else {
            return false;
        };
        if matches.next().is_some() || found.display_name().contains(' ') {
            return false;
        }
        self.begin_command(found, remainder, cx);
        true
    }

    /// Puts the command's chip in the composer; `text` is what already stands for its first option.
    pub(super) fn begin_command(&mut self, cmd: Cmd, text: &str, cx: &mut Context<Self>) {
        self.drop_slash_list();
        self.slash.notice = None;
        self.clear_slash_autocomplete();
        let order = Pending::default_order(&cmd, &[]);
        let focused = order.first().cloned();
        self.slash.opened += 1;
        let mut pending = Pending {
            cmd,
            filled: Vec::new(),
            order,
            invalid: HashMap::new(),
            drafts: HashMap::new(),
            trailing_text: String::new(),
            focused,
            selected: 0,
            navigated: false,
            channel: self.channel,
            serial: self.slash.opened,
            files: Vec::new(),
            opened_files: Vec::new(),
        };
        let text = if text.trim().is_empty() || pending.pass_to_text_option() {
            text.to_owned()
        } else {
            String::new()
        };
        if !text.trim().is_empty() {
            pending.focus_next_option();
        }
        self.slash.pending = Some(pending);
        self.command_files_opened();
        self.autocomplete.open = None;
        self.composer
            .update(cx, |composer, _| composer.set_text(&text));
        self.request_slash_member_avatars();
        self.request_slash_autocomplete(cx);
        cx.notify();
    }

    /// Requests uncached avatars for member choices when a `USER` / `MENTIONABLE` slash option is active.
    fn request_slash_member_avatars(&mut self) {
        let is_members = self
            .slash
            .pending
            .as_ref()
            .and_then(Pending::active_option)
            .is_some_and(|opt| matches!(opt.kind, USER | MENTIONABLE));
        if !is_members {
            return;
        }
        let sources: Vec<(String, String)> = self
            .mention_candidates()
            .iter()
            .take(25)
            .map(|(user, _)| avatar_source(user))
            .collect();
        for (key, url) in sources {
            self.request_image(key, url);
        }
    }

    /// Called when the composer editor text is edited while a slash command is active.
    pub(super) fn slash_composer_edited(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().to_owned();
        let Some(pending) = self.slash.pending.as_mut() else {
            return;
        };
        if let Some(focused) = pending.focused.as_deref() {
            if !text.trim().is_empty() {
                pending.invalid.remove(focused);
                pending.drafts.remove(focused);
                self.slash.notice = None;
            }
        } else {
            pending.trailing_text = text;
            pending.selected = 0;
            self.slash.notice = None;
        }
        self.request_slash_member_avatars();
    }

    fn clear_slash_autocomplete(&mut self) {
        self.slash.autocomplete_nonce = None;
        self.slash.autocomplete_key = None;
        self.slash.autocomplete_choices.clear();
    }

    /// Queries Discord (`POST /interactions` type 4, modules 721768 & 166862) when the active command option
    /// supports dynamic autocomplete.
    pub(super) fn request_slash_autocomplete(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.slash.pending else {
            self.clear_slash_autocomplete();
            return;
        };
        if pending.cmd.built_in.is_some() {
            self.clear_slash_autocomplete();
            return;
        }
        let Some(opt) = pending.active_option() else {
            self.clear_slash_autocomplete();
            return;
        };
        if !opt.autocomplete {
            self.clear_slash_autocomplete();
            return;
        }
        let query = self.composer.read(cx).text().to_owned();
        let key = (pending.cmd.id.clone(), opt.name.clone(), query.clone());
        if self.slash.autocomplete_key.as_ref() == Some(&key) {
            return;
        }
        if self
            .slash
            .autocomplete_key
            .as_ref()
            .is_some_and(|(cid, oname, _)| cid != &pending.cmd.id || oname != &opt.name)
        {
            self.slash.autocomplete_choices.clear();
        }
        self.slash.autocomplete_key = Some(key);
        let Some(channel) = self.channel else {
            return;
        };
        let session = self.stores.session_id.clone().unwrap_or_default();
        let options = autocomplete_options(&pending.filled, &opt, &query);
        let nonce = crate::net::nonce();
        self.slash.autocomplete_nonce = Some(nonce.clone());
        let body = autocomplete_body(&pending.cmd, options, self.guild, channel, &session, &nonce);
        let _ = self.requests.send(Request::Rest {
            key: None,
            method: reqwest::Method::POST,
            route: "/interactions".to_owned(),
            body: Some(body),
        });
    }

    pub(super) fn slash_autocomplete_response(&mut self, data: &Value, cx: &mut Context<Self>) {
        let Some(nonce) = data["nonce"].as_str() else {
            return;
        };
        if self.slash.autocomplete_nonce.as_deref() != Some(nonce) {
            return;
        }
        let option_kind = self
            .slash
            .pending
            .as_ref()
            .and_then(Pending::active_option)
            .map_or(STRING, |opt| opt.kind);
        let choices = data["choices"]
            .as_array()
            .map(|list| parse_autocomplete_choices(list, option_kind))
            .unwrap_or_default();
        self.slash.autocomplete_choices = choices;
        if let Some(pending) = self.slash.pending.as_mut() {
            pending.selected = 0;
            pending.navigated = false;
        }
        cx.notify();
    }

    /// The people, channels, roles and fixed answers the current option can take, filtered by what is typed.
    pub(super) fn option_choices(&self, opt: &Opt, query: &str) -> Vec<Choice> {
        if opt.autocomplete {
            return self
                .slash
                .autocomplete_choices
                .iter()
                .take(25)
                .cloned()
                .collect();
        }
        let query = query.trim().to_lowercase();
        let keep = |label: &str| query.is_empty() || label.to_lowercase().contains(&query);
        let mut out: Vec<Choice> = Vec::new();
        if !opt.choices.is_empty() {
            out.extend(opt.choices.iter().filter(|(label, _)| keep(label)).map(
                |(label, value)| Choice {
                    label: label.clone(),
                    value: value.clone(),
                },
            ));
            return out;
        }
        match opt.kind {
            BOOLEAN => {
                for (label, value) in [("true", true), ("false", false)] {
                    if keep(label) {
                        out.push(Choice {
                            label: label.to_owned(),
                            value: json!(value),
                        });
                    }
                }
            }
            USER | MENTIONABLE => {
                for (user, nick) in self.mention_candidates().iter() {
                    let label = nick
                        .clone()
                        .unwrap_or_else(|| user.display_name().to_owned());
                    if keep(&label) || keep(&user.username) {
                        out.push(Choice {
                            label,
                            value: json!(user.id.to_string()),
                        });
                    }
                }
                if opt.kind == MENTIONABLE {
                    out.extend(self.role_choices(&query));
                }
            }
            ROLE => out.extend(self.role_choices(&query)),
            CHANNEL => {
                if let Some(guild) = self.current_guild() {
                    out.extend(filter_channel_choices(
                        guild,
                        self.stores.me(),
                        opt,
                        &query,
                    ));
                }
            }
            _ => {}
        }
        out.truncate(25);
        out
    }

    fn role_choices(&self, query: &str) -> Vec<Choice> {
        let Some(guild) = self.current_guild() else {
            return Vec::new();
        };
        let mut roles: Vec<(&Id, &String)> = guild
            .roles
            .iter()
            .filter(|(id, name)| **id != guild.id && name.to_lowercase().contains(query))
            .collect();
        roles.sort_by(|a, b| a.1.cmp(b.1));
        roles
            .into_iter()
            .map(|(id, name)| Choice {
                label: name.clone(),
                value: json!(id.to_string()),
            })
            .collect()
    }

    /// The choices of the option being asked now, for the popup and the keys.
    pub(super) fn pending_choices(&self, cx: &Context<Self>) -> Vec<Choice> {
        let Some(pending) = &self.slash.pending else {
            return Vec::new();
        };
        let Some(opt) = pending.active_option() else {
            return Vec::new();
        };
        self.option_choices(&opt, self.composer.read(cx).text())
    }

    /// Saves the currently focused option's composer text into `pending.filled` (or `trailing_text` when outside pills).
    /// When `strict` is true (Enter/Tab), returns `Err(message)` on missing required or invalid values.
    /// When `strict` is false (clicking another option or arrowing away), silently keeps/clears without blocking navigation.
    fn commit_focused(&mut self, strict: bool, cx: &mut Context<Self>) -> Result<(), &'static str> {
        let text = self.composer.read(cx).text().to_owned();
        let opt = {
            let Some(pending) = self.slash.pending.as_mut() else {
                return Ok(());
            };
            if pending.focused.is_none() && !pending.choosing_subcommand() {
                pending.trailing_text = text;
                return Ok(());
            }
            let Some(opt) = pending.active_option() else {
                return Ok(());
            };
            opt
        };
        if opt.kind == ATTACHMENT || (opt.kind == SUB_COMMAND && opt.name == "subcommand") {
            return Ok(());
        }
        if text.trim().is_empty() {
            if let Some(pending) = self.slash.pending.as_mut() {
                if opt.required {
                    pending.mark_invalid(
                        &opt.name,
                        "This option is required. Specify a value.",
                        None,
                    );
                } else {
                    pending.clear_filled(&opt.name);
                    pending.invalid.remove(&opt.name);
                    pending.drafts.remove(&opt.name);
                }
            }
            if strict && opt.required {
                return Err("This option is required. Specify a value.");
            }
            return Ok(());
        }
        let Some(pending) = self.slash.pending.as_ref() else {
            return Ok(());
        };
        // Preserve an already-resolved value (e.g. a user/channel/role ID) if the user didn't change the displayed text.
        if pending
            .filled_for(&opt.name)
            .is_some_and(|step| step.shown == text)
        {
            if let Some(pending) = self.slash.pending.as_mut() {
                pending.invalid.remove(&opt.name);
                pending.drafts.remove(&opt.name);
            }
            return Ok(());
        }
        let needs_pick = matches!(
            opt.kind,
            SUB_COMMAND | USER | CHANNEL | ROLE | MENTIONABLE | BOOLEAN
        ) || !opt.choices.is_empty();
        if needs_pick {
            let choices = self.option_choices(&opt, &text);
            let at = pending.selected.min(choices.len().saturating_sub(1));
            if let Some(choice) = choices.get(at) {
                let (value, shown) = (choice.value.clone(), choice.label.clone());
                if let Some(pending) = self.slash.pending.as_mut() {
                    pending.upsert_filled(opt, value, shown);
                }
                return Ok(());
            }
            if let Some(pending) = self.slash.pending.as_mut() {
                pending.mark_invalid(&opt.name, "No match", Some(text));
            }
            if strict {
                return Err("No match");
            }
            return Ok(());
        }
        if opt.autocomplete && strict {
            let choices = self.option_choices(&opt, &text);
            if !choices.is_empty() {
                let at = pending.selected.min(choices.len() - 1);
                if let Some(choice) = choices.get(at) {
                    let (value, shown) = (choice.value.clone(), choice.label.clone());
                    if let Some(pending) = self.slash.pending.as_mut() {
                        pending.upsert_filled(opt, value, shown);
                    }
                    return Ok(());
                }
            }
        }
        match parse_value(&opt, &text) {
            Ok((value, shown)) => {
                if let Some(pending) = self.slash.pending.as_mut() {
                    pending.upsert_filled(opt, value, shown);
                }
                Ok(())
            }
            Err(reason) => {
                if let Some(pending) = self.slash.pending.as_mut() {
                    pending.mark_invalid(&opt.name, reason, Some(text));
                }
                if strict {
                    Err(reason)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Moves composer focus to `target` option (or `None` to exit the pill onto the command bar).
    /// When `caret_start` is true (e.g. pressing Right into the next pill), places the caret at offset 0.
    pub(super) fn focus_option(
        &mut self,
        target: Option<String>,
        caret_start: bool,
        cx: &mut Context<Self>,
    ) {
        if self.slash.pending.is_none() {
            return;
        }
        let _ = self.commit_focused(false, cx);
        let (next_text, notice) = {
            let Some(pending) = self.slash.pending.as_mut() else {
                return;
            };
            let was_outside = pending.focused.is_none();
            if let Some(name) = target.as_deref() {
                let added = !pending.order.iter().any(|n| n == name);
                pending.ensure_in_order(name);
                if was_outside && added {
                    pending.trailing_text.clear();
                }
            }
            pending.focused = target.clone();
            pending.selected = 0;
            let text = match target.as_deref() {
                Some(name) => pending
                    .drafts
                    .get(name)
                    .cloned()
                    .or_else(|| pending.filled_for(name).map(|step| step.shown.clone()))
                    .unwrap_or_default(),
                None => pending.trailing_text.clone(),
            };
            let notice = target
                .as_deref()
                .and_then(|name| pending.invalid.get(name).cloned());
            (text, notice)
        };
        self.slash.notice = notice;
        self.composer.update(cx, |composer, _| {
            composer.set_text(&next_text);
            if caret_start {
                composer.set_caret_start();
            }
        });
        self.request_slash_member_avatars();
        self.request_slash_autocomplete(cx);
        cx.notify();
    }

    /// Steps left (`delta < 0`) or right (`delta > 0`) between visible option pills and the outside-pill command bar.
    /// Returns `true` if focus moved.
    fn step_option(&mut self, delta: isize, caret_start: bool, cx: &mut Context<Self>) -> bool {
        let Some(pending) = self.slash.pending.as_ref() else {
            return false;
        };
        if pending.choosing_subcommand() {
            return false;
        }
        let visible = pending.visible_options();
        let current_idx = pending
            .focused
            .as_deref()
            .and_then(|name| visible.iter().position(|opt| opt.name == name));
        let next_target: Option<Option<String>> = if delta < 0 {
            match current_idx {
                Some(idx) if idx > 0 => Some(Some(visible[idx - 1].name.clone())),
                None if !visible.is_empty() => {
                    Some(Some(visible[visible.len() - 1].name.clone()))
                }
                _ => None,
            }
        } else {
            match current_idx {
                Some(idx) if idx + 1 < visible.len() => {
                    Some(Some(visible[idx + 1].name.clone()))
                }
                Some(_) => Some(None),
                None => None,
            }
        };
        if let Some(target) = next_target {
            self.focus_option(target, caret_start, cx);
            true
        } else {
            false
        }
    }

    /// `Tab` / `Shift+Tab` navigation between options (accepting the highlighted pick on forward Tab).
    fn tab_option(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.slash.pending.as_ref() else {
            return;
        };
        if pending.choosing_subcommand() {
            if !backwards {
                self.advance_pending(false, cx);
            }
            return;
        }
        if backwards {
            let visible = pending.visible_options();
            if visible.is_empty() {
                return;
            }
            let target = match pending
                .focused
                .as_deref()
                .and_then(|name| visible.iter().position(|opt| opt.name == name))
            {
                Some(idx) if idx > 0 => visible[idx - 1].name.clone(),
                Some(_) => visible[visible.len() - 1].name.clone(),
                None => visible[visible.len() - 1].name.clone(),
            };
            self.focus_option(Some(target), false, cx);
            return;
        }
        // A file is supplied by its card, never by committing the editor's text.
        if pending.active_option().is_some_and(|opt| opt.kind == ATTACHMENT) {
            self.advance_pending(false, cx);
            return;
        }
        if pending.focused.is_none()
            && missing_required(&pending.cmd, &pending.filled)
                .is_some_and(|opt| opt.kind == ATTACHMENT)
        {
            self.ask_passed_file(false, cx);
            return;
        }
        // Forward Tab
        if pending.focused.is_none() {
            let addable = pending.available_addable();
            if !addable.is_empty() {
                let at = pending.selected.min(addable.len() - 1);
                let name = addable[at].name.clone();
                self.focus_option(Some(name), false, cx);
                return;
            }
            let visible = pending.visible_options();
            if let Some(first) = visible.first() {
                self.focus_option(Some(first.name.clone()), false, cx);
            }
            return;
        }
        // Forward Tab: `focus_option` commits the current option once before moving.
        let visible = pending.visible_options();
        let current_idx = pending
            .focused
            .as_deref()
            .and_then(|name| visible.iter().position(|opt| opt.name == name));
        let next = match current_idx {
            Some(idx) if idx + 1 < visible.len() => Some(visible[idx + 1].name.clone()),
            _ => None,
        };
        self.focus_option(next, false, cx);
    }

    /// Fills the current option with `value` and moves focus to the next unfilled/subsequent option,
    /// or runs the command when nothing required is left and `run` is set.
    fn fill_option(&mut self, value: Value, shown: String, run: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.slash.pending.as_mut() else {
            return;
        };
        let Some(opt) = pending.active_option() else {
            return;
        };
        // A chosen sub-command (or group) is recorded as the option it names.
        let is_sub = opt.kind == SUB_COMMAND && opt.name == "subcommand";
        if is_sub {
            let chosen = value.as_str().unwrap_or_default();
            let sub_opt = active_options(&pending.cmd, &pending.filled)
                .iter()
                .find(|option| option.name == chosen)
                .cloned()
                .unwrap_or(opt);
            pending.filled.push(Filled {
                opt: sub_opt,
                value,
                shown,
            });
            pending.order = Pending::default_order(&pending.cmd, &pending.filled);
            pending.focused = pending.order.first().cloned();
        } else {
            let cur_name = opt.name.clone();
            pending.ensure_in_order(&cur_name);
            pending.upsert_filled(opt, value, shown);
            // Advance focus to the next unfilled visible option, or leave outside pills (`None`).
            let visible = pending.visible_options();
            let idx = visible.iter().position(|o| o.name == cur_name);
            let next_after = idx.and_then(|i| {
                visible[i + 1..]
                    .iter()
                    .find(|o| pending.filled_for(&o.name).is_none())
                    .map(|o| o.name.clone())
            });
            pending.focused = next_after.or_else(|| {
                visible
                    .iter()
                    .find(|o| pending.filled_for(&o.name).is_none())
                    .map(|o| o.name.clone())
            });
        }
        pending.selected = 0;
        pending.navigated = false;
        let next_text = match pending.focused.as_deref() {
            Some(name) => pending
                .filled_for(name)
                .map(|step| step.shown.clone())
                .unwrap_or_default(),
            None => pending.trailing_text.clone(),
        };
        self.slash.notice = None;
        self.composer
            .update(cx, |composer, _| composer.set_text(&next_text));
        if run && !is_sub {
            self.finish_if_ready(cx);
        } else {
            self.request_slash_member_avatars();
            self.request_slash_autocomplete(cx);
        }
        cx.notify();
    }

    /// Enter and Tab: accept the highlighted choice, or the text typed for a free option. `run` is Enter.
    pub(super) fn advance_pending(&mut self, run: bool, cx: &mut Context<Self>) {
        let Some(pending) = self.slash.pending.as_ref() else {
            return;
        };
        let text = self.composer.read(cx).text().to_owned();
        let current = pending.active_option();
        let Some(opt) = current else {
            if run {
                let addable = pending.available_addable();
                let req_count = pending.available_required().len();
                let should_pick_addable = !addable.is_empty()
                    && (!text.trim().is_empty() || pending.selected < req_count);
                if should_pick_addable {
                    let at = pending.selected.min(addable.len() - 1);
                    let name = addable[at].name.clone();
                    self.focus_option(Some(name), false, cx);
                    return;
                }
                if let Some(missing) = missing_required(&pending.cmd, &pending.filled) {
                    if missing.kind == ATTACHMENT {
                        self.ask_passed_file(true, cx);
                        return;
                    }
                    if let Some(pending) = self.slash.pending.as_mut() {
                        pending.mark_invalid(
                            &missing.name,
                            "This option is required. Specify a value.",
                            None,
                        );
                    }
                    self.focus_option(Some(missing.name), false, cx);
                } else if let Some(first_invalid) = pending
                    .order
                    .iter()
                    .find(|name| pending.invalid.contains_key(*name))
                    .cloned()
                {
                    self.focus_option(Some(first_invalid), false, cx);
                } else {
                    self.run_pending(cx);
                }
            } else {
                self.ask_passed_file(false, cx);
            }
            return;
        };
        if opt.kind == ATTACHMENT {
            if pending.file(&opt.name).is_some() {
                if run {
                    self.finish_if_ready(cx);
                } else {
                    self.step_option(1, false, cx);
                }
                return;
            }
            self.leave_file_option(opt, run, cx);
            return;
        }
        let needs_pick = matches!(
            opt.kind,
            SUB_COMMAND | USER | CHANNEL | ROLE | MENTIONABLE | BOOLEAN
        ) || !opt.choices.is_empty();
        let has_choices =
            (needs_pick || opt.autocomplete) && !self.option_choices(&opt, &text).is_empty();
        if skips_option(&opt, &text, has_choices, !run, pending.navigated) {
            // An optional option left empty is skipped before auto-selecting fixed/entity choices.
            if let Some(pending) = self.slash.pending.as_mut() {
                pending.clear_filled(&opt.name);
                pending.focused = None;
                pending.selected = 0;
                pending.navigated = false;
            }
            if run {
                self.finish_if_ready(cx);
            } else {
                self.request_slash_autocomplete(cx);
            }
            cx.notify();
            return;
        }
        // If this option is already filled with the exact displayed text, keep its resolved value on Enter.
        if pending
            .filled_for(&opt.name)
            .is_some_and(|step| step.shown == text)
        {
            if run {
                if let Some(missing) = missing_required(&pending.cmd, &pending.filled) {
                    self.focus_option(Some(missing.name), false, cx);
                } else {
                    self.run_pending(cx);
                }
            } else {
                self.tab_option(false, cx);
            }
            return;
        }
        if needs_pick {
            let choices = self.option_choices(&opt, &text);
            let at = pending.selected.min(choices.len().saturating_sub(1));
            if let Some(choice) = choices.get(at) {
                let (value, shown) = (choice.value.clone(), choice.label.clone());
                self.fill_option(value, shown, run, cx);
            } else {
                self.slash.notice = Some(dc_intl::tr("No match").to_owned());
                cx.notify();
            }
            return;
        }
        if opt.autocomplete {
            let choices = self.option_choices(&opt, &text);
            if !choices.is_empty() {
                let at = pending.selected.min(choices.len() - 1);
                if let Some(choice) = choices.get(at) {
                    let (value, shown) = (choice.value.clone(), choice.label.clone());
                    self.fill_option(value, shown, run, cx);
                    return;
                }
            }
        }
        match parse_value(&opt, &text) {
            Ok((value, shown)) => self.fill_option(value, shown, run, cx),
            Err(reason) => {
                self.slash.notice = Some(reason.to_owned());
                cx.notify();
            }
        }
    }

    fn finish_if_ready(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = &self.slash.pending
            && missing_required(&pending.cmd, &pending.filled).is_none()
        {
            self.run_pending(cx);
        } else {
            self.ask_passed_file(true, cx);
        }
    }

    /// Enter with the command complete (the composer is empty or holds the last option's text).
    pub(super) fn submit_pending(&mut self, cx: &mut Context<Self>) {
        if self.screening_pending() || !self.can_send_here() {
            return;
        }
        self.advance_pending(true, cx);
    }

    /// Backspace on an empty composer removes the current option pill (moving cursor outside pills),
    /// or steps back into the previous pill / pops a subcommand / cancels the command.
    pub(super) fn back_pending(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.slash.pending.as_mut() else {
            return;
        };
        // A trailing attachment is a card, not editable text. Backspace removes
        // it directly instead of copying its filename into the composer.
        let remove = pending.focused.take().or_else(|| {
            pending.order.last().filter(|name| pending.file(name).is_some()).cloned()
        });
        if let Some(cur_name) = remove {
            pending.files.retain(|(name, _)| name != &cur_name);
            pending.opened_files.retain(|name| name != &cur_name);
            pending.clear_filled(&cur_name);
            pending.invalid.remove(&cur_name);
            pending.drafts.remove(&cur_name);
            pending.order.retain(|name| name != &cur_name);
            pending.selected = 0;
            let trailing = pending.trailing_text.clone();
            self.composer.update(cx, |composer, _| {
                composer.set_text(&trailing);
                composer.set_caret_start();
            });
        } else {
            let visible = pending.visible_options();
            if let Some(last) = visible.last() {
                let last_name = last.name.clone();
                let last_text = pending
                    .drafts
                    .get(&last_name)
                    .cloned()
                    .or_else(|| pending.filled_for(&last_name).map(|step| step.shown.clone()))
                    .unwrap_or_default();
                pending.focused = Some(last_name);
                pending.selected = 0;
                self.composer
                    .update(cx, |composer, _| composer.set_text(&last_text));
            } else if let Some(sub_pos) = pending
                .filled
                .iter()
                .rposition(|step| matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
            {
                let sub = pending.filled.remove(sub_pos);
                pending.filled.truncate(sub_pos);
                pending.files.clear();
                pending.opened_files.clear();
                pending.order.clear();
                pending.invalid.clear();
                pending.drafts.clear();
                pending.focused = None;
                pending.selected = 0;
                self.composer
                    .update(cx, |composer, _| composer.set_text(&sub.shown));
            } else {
                self.slash.pending = None;
            }
        }
        self.slash.notice = self
            .slash
            .pending
            .as_ref()
            .and_then(|p| p.focused.as_deref().and_then(|n| p.invalid.get(n).cloned()));
        self.request_slash_member_avatars();
        self.request_slash_autocomplete(cx);
        cx.notify();
    }

    pub(super) fn cancel_pending(&mut self, cx: &mut Context<Self>) {
        self.slash.pending = None;
        self.slash.notice = None;
        self.clear_slash_autocomplete();
        self.composer
            .update(cx, |composer, _| composer.set_text(""));
        cx.notify();
    }

    /// Sends the command: an interaction for an app's, the built-in's own effect otherwise.
    fn run_pending(&mut self, cx: &mut Context<Self>) {
        self.end_command_of_other_channel();
        let Some(pending) = self.slash.pending.take() else {
            return;
        };
        self.clear_slash_autocomplete();
        let (filled, files) = pending.values_and_files();
        let cmd = pending.cmd;
        self.composer
            .update(cx, |composer, _| composer.set_text(""));
        self.slash.notice = None;
        let Some(channel) = self.channel else {
            return;
        };
        let path: Vec<&str> = filled
            .iter()
            .filter(|step| matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP))
            .map(|step| step.opt.name.as_str())
            .collect();
        self.record_command_use(&cmd, &path);
        let entry = (cmd.app_id.clone(), cmd.icon.clone(), cmd.app_name.clone());
        self.slash.recents.retain(|known| known.0 != entry.0);
        self.slash.recents.insert(0, entry);
        self.slash.recents.truncate(8);
        match cmd.built_in {
            Some(which) => self.run_builtin(which, &filled, channel, cx),
            None => {
                let session = self.stores.session_id.clone().unwrap_or_default();
                let body = interaction_body(
                    &cmd,
                    &filled,
                    self.guild,
                    channel,
                    &session,
                    &crate::net::nonce(),
                );
                self.start_command_interaction(
                    &cmd.name,
                    &cmd.app_id,
                    &cmd.app_name,
                    body,
                    files,
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn run_builtin(
        &mut self,
        which: Builtin,
        filled: &[Filled],
        channel: Id,
        cx: &mut Context<Self>,
    ) {
        // Not in the pinned client: a plugin's command (`plugin_hooks/plugin_commands.rs`).
        if let Builtin::Plugin(index) = which {
            self.run_plugin_command(index, filled, channel, cx);
            return;
        }
        let message = string_value(filled, "message");
        if let Some(content) = text_content(which, &message) {
            self.last_typing_sent = None;
            self.send(content);
            return;
        }
        let guild = self.guild;
        let user = string_value(filled, "user");
        let reason = string_value(filled, "reason");
        let rest =
            |this: &mut Self, method, route: String, body: Option<Value>, key: Option<String>| {
                let _ = this.requests.send(Request::Rest {
                    key,
                    method,
                    route,
                    body,
                });
            };
        match (which, guild) {
            (Builtin::Nick, Some(guild)) => {
                let nick = string_value(filled, "new_nick");
                rest(
                    self,
                    reqwest::Method::PATCH,
                    format!("/guilds/{guild}/members/@me"),
                    Some(json!({"nick": if nick.is_empty() { Value::Null } else { json!(nick) }})),
                    None,
                );
            }
            (Builtin::Kick, Some(guild)) => {
                rest(
                    self,
                    reqwest::Method::DELETE,
                    format!("/guilds/{guild}/members/{user}"),
                    None,
                    Some(format!("{ANSWER}kick:{channel}")),
                );
                let _ = reason;
            }
            (Builtin::Ban, Some(guild)) => {
                let seconds = filled
                    .iter()
                    .find(|step| step.opt.name == "delete_messages")
                    .and_then(|step| step.value.as_i64())
                    .unwrap_or(0);
                rest(
                    self,
                    reqwest::Method::PUT,
                    format!("/guilds/{guild}/bans/{user}"),
                    Some(json!({"delete_message_seconds": seconds})),
                    Some(format!("{ANSWER}ban:{channel}")),
                );
            }
            (Builtin::Timeout, Some(guild)) => {
                let seconds = filled
                    .iter()
                    .find(|step| step.opt.name == "duration")
                    .and_then(|step| step.value.as_i64())
                    .unwrap_or(60);
                let until = chrono::Utc::now() + chrono::Duration::seconds(seconds);
                rest(
                    self,
                    reqwest::Method::PATCH,
                    format!("/guilds/{guild}/members/{user}"),
                    Some(json!({
                        "communication_disabled_until":
                            until.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    })),
                    Some(format!("{ANSWER}timeout:{channel}")),
                );
            }
            (Builtin::Thread, Some(_)) => {
                let name = string_value(filled, "name");
                rest(
                    self,
                    reqwest::Method::POST,
                    format!("/channels/{channel}/threads"),
                    Some(json!({
                        "name": name,
                        "type": 11,
                        "auto_archive_duration": 1440,
                        "location": "Slash Command",
                    })),
                    Some(format!("{ANSWER}thread:{message}")),
                );
            }
            (Builtin::Msg, _) => {
                rest(
                    self,
                    reqwest::Method::POST,
                    "/users/@me/channels".to_owned(),
                    Some(json!({"recipients": [user]})),
                    Some(format!("{ANSWER}msg:{message}")),
                );
            }
            (Builtin::Leave, _) => {
                if self
                    .stores
                    .private_channels
                    .iter()
                    .any(|known| known.id == channel && known.kind == 3)
                {
                    self.open_group_leave(channel, false, cx);
                } else {
                    self.close_dm(channel, cx);
                }
            }
            (Builtin::Gif, _) => self.slash.open_gif = true,
            _ => {}
        }
    }

    /// Answers to the REST calls of the built-ins: a toast where the official posts a local bot message.
    pub(super) fn slash_fetched(
        &mut self,
        key: &str,
        report: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = key.strip_prefix(ANSWER) else {
            return false;
        };
        let ok = report["ok"].as_bool().unwrap_or(false);
        let (what, extra) = rest.split_once(':').unwrap_or((rest, ""));
        match (what, ok) {
            ("kick", true) => {
                self.show_success_toast(dc_intl::msg!("9wzHDV", user = dc_intl::t("KD6OJJ")), cx)
            }
            ("kick", false) => self.show_app_toast(
                dc_intl::tr("Oops! We encountered an error when trying to kick that user."),
                cx,
            ),
            ("ban", true) => {
                self.show_success_toast(dc_intl::msg!("YflWdM", user = dc_intl::t("KD6OJJ")), cx)
            }
            ("ban", false) => self.show_app_toast(
                dc_intl::tr("Oops! We encountered an error when trying to ban that user."),
                cx,
            ),
            ("timeout", true) => self.show_success_toast(dc_intl::tr("User timed out.").to_owned(), cx),
            ("timeout", false) => self.show_app_toast(
                dc_intl::tr("Oops! We encountered an error when trying to timeout that user."),
                cx,
            ),
            ("thread", true) => {
                let thread = report["body"]["id"]
                    .as_str()
                    .and_then(|id| id.parse::<u64>().ok());
                if let Some(thread) = thread {
                    let _ = self.requests.send(Request::Send {
                        channel: thread,
                        content: extra.to_owned(),
                        files: Vec::new(),
                        reply: None,
                        context: None,
                    });
                }
            }
            ("thread", false) => self.show_app_toast(
                dc_intl::tr("Oops! We encountered an error when trying to start that thread."),
                cx,
            ),
            ("msg", true) => {
                let dm = report["body"]["id"]
                    .as_str()
                    .and_then(|id| id.parse::<u64>().ok());
                if let Some(dm) = dm {
                    self.stores.add_private_channel(&report["body"]);
                    let _ = self.requests.send(Request::Send {
                        channel: dm,
                        content: extra.to_owned(),
                        files: Vec::new(),
                        reply: None,
                        context: None,
                    });
                }
            }
            ("msg", false) => self.show_app_toast(
                dc_intl::tr("Oops! We encountered an error when trying to message that user."),
                cx,
            ),
            _ => {}
        }
        true
    }

    /// Keys while a `/` list, an option list or a command's chips are on: the arrows move, Tab and Enter accept,
    /// Escape closes, Backspace on nothing takes a chip back.
    pub(super) fn slash_key(
        &mut self,
        keys: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !(keys.modifiers.control || keys.modifiers.alt || keys.modifiers.platform);
        if !plain {
            return false;
        }
        if let Some(list) = self.slash.list.as_mut() {
            // A filter can leave the highlighted number past the rows shown: the arrows start from the last one.
            if list.shown().next().is_none() {
                list.filter = None;
            }
            let count = list.shown().count().max(1);
            let at = list.selected.min(count - 1);
            match keys.key.as_str() {
                "up" if !keys.modifiers.shift => {
                    list.selected = (at + count - 1) % count;
                    list.scroll.scroll_to_item(list.child_of(list.selected));
                }
                "down" if !keys.modifiers.shift => {
                    list.selected = (at + 1) % count;
                    list.scroll.scroll_to_item(list.child_of(list.selected));
                }
                "tab" | "enter" if !keys.modifiers.shift => {
                    let at = list.selected;
                    self.accept_command(at, window, cx);
                    return true;
                }
                "escape" => {
                    self.drop_slash_list();
                    self.autocomplete.hidden = Some((
                        self.composer.entity_id(),
                        self.composer.read(cx).text().to_owned(),
                    ));
                }
                _ => return false,
            }
            cx.notify();
            return true;
        }
        if self.slash.pending.is_none() {
            return false;
        }
        match keys.key.as_str() {
            "up" | "down" if !keys.modifiers.shift => {
                let choice_count = self.pending_choices(cx).len();
                let count = if choice_count > 0 {
                    choice_count
                } else {
                    self.slash
                        .pending
                        .as_ref()
                        .filter(|p| p.focused.is_none())
                        .map_or(0, |p| p.available_addable().len())
                };
                if count == 0 {
                    return false;
                }
                if let Some(pending) = self.slash.pending.as_mut() {
                    pending.selected = if keys.key == "up" {
                        (pending.selected + count - 1) % count
                    } else {
                        (pending.selected + 1) % count
                    };
                    pending.navigated = true;
                }
            }
            "left" if !keys.modifiers.shift => {
                if self.composer.read(cx).collapsed_caret() == Some(0)
                    && self.step_option(-1, false, cx)
                {
                    return true;
                }
                return false;
            }
            "right" if !keys.modifiers.shift => {
                let (caret, len, empty) = {
                    let editor = self.composer.read(cx);
                    (
                        editor.collapsed_caret(),
                        editor.text().len(),
                        editor.text().trim().is_empty(),
                    )
                };
                if caret == Some(len) {
                    // On first Right from an empty required option, flag it invalid with the red outline & notice
                    // (matching official Discord); a second Right steps to the next pill.
                    let flag_first = self.slash.pending.as_ref().and_then(|p| {
                        let opt = p.active_option()?;
                        (opt.required
                            && !matches!(opt.kind, SUB_COMMAND)
                            && empty
                            && !p.invalid.contains_key(&opt.name))
                        .then_some(opt.name)
                    });
                    if let Some(name) = flag_first {
                        if let Some(pending) = self.slash.pending.as_mut() {
                            pending.mark_invalid(
                                &name,
                                "This option is required. Specify a value.",
                                None,
                            );
                        }
                        self.slash.notice =
                            Some("This option is required. Specify a value.".to_owned());
                        cx.notify();
                        return true;
                    }
                    if self.step_option(1, true, cx) {
                        return true;
                    }
                }
                return false;
            }
            "tab" if !keys.modifiers.shift => self.tab_option(false, cx),
            "tab" | "backtab" => self.tab_option(true, cx),
            "enter" if !keys.modifiers.shift => {
                self.submit_pending(cx);
                if std::mem::take(&mut self.slash.open_gif) {
                    let anchor = self
                        .tip_anchors
                        .borrow()
                        .get(self.view_key("composer-box"))
                        .copied();
                    if let Some(bounds) = anchor {
                        self.open_picker_tab(
                            super::picker::Tab::Gifs,
                            gpui::point(bounds.left(), bounds.top() - px(9.)),
                            window,
                            cx,
                        );
                    }
                }
            }
            "escape" => self.cancel_pending(cx),
            "backspace" if self.composer.read(cx).text().is_empty() => self.back_pending(cx),
            _ => {
                if let Some(pending) = self.slash.pending.as_mut() {
                    pending.selected = 0;
                    pending.navigated = false;
                }
                return false;
            }
        }
        cx.notify();
        true
    }

    /// Picks a command from the list: the command's chip goes into the composer.
    pub(super) fn accept_command(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A highlighted number past the filtered rows takes nothing and leaves the list open (`onTabOrEnter`).
        let Some(command) = self
            .slash
            .list
            .as_ref()
            .and_then(|list| list.shown().nth(index).map(|(_, command)| command.clone()))
        else {
            return;
        };
        self.begin_command(command, "", cx);
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    /// Whether a painted command mention is a link. Each is worked out once, until [`Self::load_command_mentions`] or
    /// a new command index forgets them.
    pub(super) fn command_mention_usable(&self, name: &str, id: u64) -> bool {
        let Some(channel) = self.channel else {
            return false;
        };
        // The inbox shows messages of other channels, whose commands do not go into this one's text area.
        if self.inbox_message_channel.get().is_some_and(|shown| shown != channel) {
            return false;
        }
        let known = self
            .command_mentions
            .borrow()
            .iter()
            .find(|known| known.id == id && known.channel == channel && known.name == name)
            .map(|known| known.link);
        known.unwrap_or_else(|| {
            let link = self.mention_usable_now(channel, name, id);
            self.command_mentions.borrow_mut().push(KnownMention {
                channel,
                id,
                name: name.to_owned(),
                link,
            });
            link
        })
    }

    /// Asks for the channel's commands when a loaded message mentions one (module 990474 needs them to know whether it
    /// is a link), and forgets what was worked out before.
    pub(super) fn load_command_mentions(&mut self) {
        self.command_mentions.get_mut().clear();
        if self
            .channel
            .and_then(|channel| self.stores.messages.get(&channel))
            .is_some_and(|messages| {
                messages
                    .iter()
                    .flat_map(mention_texts)
                    .any(|text| text.contains("</"))
            })
        {
            self.request_command_index();
        }
    }

    /// Module 990474 `E`: a command mention is a link when the loaded user or context index has its command and, in a
    /// server, the account may send messages and use application commands here; never in an archived and locked thread
    /// without Manage Threads. Otherwise it is plain "/name".
    fn mention_usable_now(&self, channel: Id, name: &str, id: u64) -> bool {
        if let Some(guild) = self.current_guild() {
            let Some(me) = self.stores.me() else {
                return false;
            };
            let can = |permission: u64| match self.current_channel() {
                Some(known) => permissions::can_in_channel(guild, known, me, permission),
                None => permissions::can_in_guild(guild, me, permission),
            };
            let locked = guild
                .threads
                .iter()
                .any(|thread| thread.id == channel && thread.archived && thread.locked);
            if locked && !can(permissions::MANAGE_THREADS) {
                return false;
            }
        }
        let place = self.command_place();
        place.base_access
            && place.send_messages
            && mentioned_command(
                self.user_command_index_value(),
                self.command_index_value(),
                name,
                id,
            )
            .is_some()
    }

    /// A press on a command mention (`C` of module 990474): with a draft in the composer, "Clear message?" first;
    /// then the command's chip, with the mention's sub-command chosen.
    pub(super) fn press_command_mention(
        &mut self,
        name: String,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.read(cx).text().is_empty() {
            self.use_command_mention(&name, id, window, cx);
        } else {
            self.chat_extra.alert = Some(super::chat_notices::clear_for_command_alert(name, id));
            cx.notify();
        }
    }

    /// The mention's command takes the composer (`Gf` of module 721768 with the command and its section).
    pub(super) fn use_command_mention(
        &mut self,
        name: &str,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let Some(command) = mentioned_command(
            self.user_command_index_value(),
            self.command_index_value(),
            name,
            id,
        )
        .map(|(command, application)| cmd_from_index_entry(command, application, me)) else {
            return;
        };
        self.begin_command(command, "", cx);
        for word in name.split(' ').skip(1) {
            self.fill_option(json!(word), word.to_owned(), false, cx);
        }
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    /// The launcher the composer's Apps button opens.
    pub(super) fn open_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.slash.launcher.take().is_some() {
            cx.notify();
            return;
        }
        self.request_command_index();
        self.request_launcher_home();
        for command in &self.all_commands() {
            self.request_command_icon(command);
        }
        let search = cx.new(|cx| {
            let mut editor = Editor::new(editor_style(), cx);
            editor.set_keeps_text(true);
            editor.set_scrolling_single_line();
            editor.set_placeholder_message("Search Apps & Commands");
            editor
        });
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let view = self.view();
        cx.subscribe(&search, move |this, _, event, cx| {
            this.in_view(view, |this| match event {
                EditorEvent::Submit(_) => {
                    let query = this
                        .slash
                        .launcher
                        .as_ref()
                        .map(|launcher| launcher.search.read(cx).text().to_owned())
                        .unwrap_or_default();
                    if let Some(first) = matching(&this.all_commands(), &query).into_iter().next() {
                        this.slash.launcher = None;
                        this.begin_command(first, "", cx);
                    }
                }
                EditorEvent::Cancel => {
                    this.slash.launcher = None;
                    cx.notify();
                }
                EditorEvent::Edited => {}
            });
        })
        .detach();
        window.focus(&search.read(cx).focus_handle(cx), cx);
        self.slash.launcher = Some(Launcher {
            search,
            pages: Vec::new(),
        });
        cx.notify();
    }

    /// Called when any `command-index:*` fetch finishes: refreshes command mentions, updates the `/`
    /// popup from the composer's current text (including when a typed `/query` had zero matches before
    /// the index arrived), and requests app icons for an open launcher.
    pub(super) fn command_index_fetched(&mut self, cx: &mut Context<Self>) {
        self.command_mentions.get_mut().clear();
        cx.notify();
        self.each_chat(|this| {
            this.refresh_autocomplete(true, cx);
            if this.slash.launcher.is_some() {
                for command in &this.all_commands() {
                    this.request_command_icon(command);
                }
                cx.notify();
            }
        });
    }
}

const ANSWER: &str = "slash-answer:";

/// The rail tooltips' key, followed by the application's id.
const RAIL_TIP: &str = "slash-rail-tip-";

fn group_key(command: &Cmd) -> &str {
    &command.app_id
}

/// Paints nothing: moves the rail along its animated scroll each frame, before the rail is drawn. A wheel over the
/// rail lets the spring go.
fn rail_driver(rail: ScrollHandle, spring: Rc<RefCell<ScrollSpring>>) -> impl IntoElement {
    gpui::canvas(
        move |_, window, _| {
            let mut spring = spring.borrow_mut();
            if !spring.is_animating() {
                return;
            }
            if let Some(position) = spring.frame(super::motion::now()) {
                let max = f32::from(rail.max_offset().y).max(0.);
                let position = (position as f32).clamp(0., max);
                rail.set_offset(gpui::point(px(0.), px(-position)));
            }
            if spring.is_animating() {
                window.request_animation_frame();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
}

impl Root {
    fn command_icon(&self, command: &Cmd, size: f32) -> AnyElement {
        let picture = command.icon.as_ref().and_then(|hash| {
            self.images
                .get(&format!("app-icon:{}:{hash}", command.app_id))
                .cloned()
        });
        match picture {
            Some(picture) => img(picture)
                .size(px(size))
                .rounded(px(size / 4.))
                .flex_none()
                .into_any_element(),
            None => div()
                .size(px(size))
                .flex_none()
                .rounded(px(size / 4.))
                .bg(color("--white"))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size * 0.6))
                .font_weight(FontWeight(700.))
                .text_color(color("--black"))
                .child("/")
                .into_any_element(),
        }
    }

    /// The picture of an application (module 486020's `getApplicationIconURL`): its icon, else the default one; none
    /// while it loads.
    fn app_picture(&self, command: &Cmd) -> Option<Arc<gpui::Image>> {
        let key = match &command.icon {
            Some(hash) => format!("app-icon:{}:{hash}", command.app_id),
            None => DEFAULT_APP_ICON.to_owned(),
        };
        self.images.get(&key).cloned()
    }

    /// The icon of the built-ins' or the Frequently Used section (module 834968: the slash box or the clock) in
    /// `--interactive-text-default`, `--interactive-text-hover` under the pointer (the `group` of its rail item) and
    /// `--interactive-text-active` when marked (`--primary-500` in the light theme).
    fn section_glyph(
        glyph: &'static str,
        size: f32,
        marked: bool,
        group: Option<SharedString>,
    ) -> gpui::Svg {
        let tint = match (marked, super::theme() == dc_tokens::Theme::Light) {
            (true, true) => "--primary-500",
            (true, false) => "--interactive-text-active",
            (false, _) => "--interactive-text-default",
        };
        let glyph = icon(glyph, size, tint);
        match group.filter(|_| !marked) {
            Some(group) => glyph.group_hover(group, |style| {
                style.text_color(color("--interactive-text-hover"))
            }),
            None => glyph,
        }
    }

    /// The glyph of a section that is not an application's, with the rail's selector for it.
    fn glyph_of(section: &str) -> Option<(&'static str, &'static str)> {
        match section {
            BUILT_IN_APP => Some(("slash_box", "slash-rail-built-in")),
            FREQUENT => Some(("picker_cat_recent", "slash-rail-frequent")),
            _ => None,
        }
    }

    /// A section's name: the Frequently Used section's (`+cGVV6`), else its application's.
    fn section_name(section: &str, command: &Cmd) -> String {
        if section == FREQUENT {
            dc_intl::tr(FREQUENT_NAME).to_owned()
        } else {
            command.app_name.clone()
        }
    }

    /// A section's icon in the list's header, 16 px: the built-ins' box or the clock, else the application's picture,
    /// a circle.
    fn header_icon(&self, section: &str, command: &Cmd) -> AnyElement {
        if let Some((glyph, _)) = Self::glyph_of(section) {
            return Self::section_glyph(glyph, 16., false, None).into_any_element();
        }
        match self.app_picture(command) {
            Some(picture) => img(picture)
                .size(px(16.))
                .rounded(px(8.))
                .flex_none()
                .into_any_element(),
            None => self.command_icon(command, 16.),
        }
    }

    /// A section's icon in the rail (module 255397's `et.Rg`): the built-ins' box or the clock, 24 px in 4 px of
    /// padding; else the application's picture (module 213404), a circle (`AVATAR_DEFAULT`), the squircle while marked
    /// or under the pointer (the `group` of its rail item).
    fn rail_icon(
        &self,
        section: &str,
        command: &Cmd,
        marked: bool,
        group: SharedString,
    ) -> AnyElement {
        if let Some((glyph, selector)) = Self::glyph_of(section) {
            return div()
                .size(px(32.))
                .p(px(4.))
                .child(
                    Self::section_glyph(glyph, 24., marked, Some(group))
                        .debug_selector(move || selector.to_owned()),
                )
                .into_any_element();
        }
        let Some(picture) = self.app_picture(command) else {
            return self.command_icon(command, 32.);
        };
        let squircle = px(32. * SQUIRCLE_CORNER);
        img(picture)
            .size(px(32.))
            .rounded(if marked { squircle } else { px(16.) })
            .group_hover(group, |style| style.rounded(squircle))
            .flex_none()
            .into_any_element()
    }

    /// A row's picture (`showImage` of module 927659's command row), 32 px, `align-self: flex-start`, 4 px down and
    /// 16 px before the name: its application's icon (`et.Rg` of its section), the built-ins' box or the application's
    /// picture, a circle.
    fn row_picture(&self, index: usize, command: &Cmd) -> AnyElement {
        let picture = if command.app_id == BUILT_IN_APP {
            Self::section_glyph("slash_box", 32., false, None).into_any_element()
        } else {
            match self.app_picture(command) {
                Some(picture) => img(picture)
                    .size(px(32.))
                    .rounded(px(16.))
                    .into_any_element(),
                None => self.command_icon(command, 32.),
            }
        };
        div()
            .debug_selector(move || format!("slash-row-picture-{index}"))
            .flex_none()
            .self_start()
            .mt(px(4.))
            .mr(px(16.))
            .child(picture)
            .into_any_element()
    }

    /// The `/` list: module 131057's list for the text after the slash, else module 255397's, with the rail of
    /// sections on the left and the commands by section on the right.
    pub(super) fn slash_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.slash.list.as_ref()?;
        if list.flat() {
            return Some(self.query_popup(list, cx));
        }
        let active = list.active_section();
        let mut firsts: Vec<(&str, &Cmd)> = list
            .commands
            .iter()
            .enumerate()
            .map(|(at, command)| (list.section(at), command))
            .collect();
        firsts.dedup_by(|(section, _), (last, _)| section == last);
        let mut rail: Vec<AnyElement> = Vec::new();
        for (index, &(section, command)) in firsts.iter().enumerate() {
            let app = section.to_owned();
            let app_key = app.clone();
            // A line between the last application and the built-ins (`builtInSeparator`). The Frequently Used
            // section, a built-in one, is as tall before them (`categoryHeight`) but has no line.
            let before_built_ins = firsts
                .get(index + 1)
                .is_some_and(|(next, _)| *next == BUILT_IN_APP);
            let separated = before_built_ins && Self::glyph_of(section).is_none();
            // `isSelected` of module 255397's rail: the filtering application, else the section in view.
            let marked = match &list.filter {
                Some(filter) => *filter == app,
                None => index == active,
            };
            let group = SharedString::from(format!("slash-rail-{index}"));
            let item = div()
                .id(("slash-rail", index))
                .debug_selector(move || format!("slash-rail-{index}"))
                .group(group.clone())
                .size(px(32.))
                .rounded(px(8.))
                .cursor_pointer()
                .rule(super::motion::Rule::SlashRail)
                .when(marked, |item| item.bg(crate::ui::settings::client_theme::solid("--background-base-low")))
                .when(!marked, |item| {
                    item.hover(|style| style.bg(color("--interactive-background-hover")))
                })
                .child(
                    div()
                        .size_full()
                        .when(marked, |icon| {
                            icon.debug_selector(|| "slash-rail-marked".to_owned())
                        })
                        .child(self.rail_icon(section, command, marked, group)),
                )
                .on_click(self.on_view(cx, move |this, _, _, cx| {
                    this.press_rail_section(&app, cx);
                }));
            // The section's name, to the right (`X.m` with `text: i.name, position: "right"`).
            let tip = Tip::body(
                Body::Text(Self::section_name(section, command).into()),
                Side::Right,
            );
            let gap = if before_built_ins { 16. } else { 8. };
            rail.push(
                self.with_tip(format!("{RAIL_TIP}{app_key}"), tip, item, cx)
                    .when(!separated, |item| item.mb(px(gap)))
                    .into_any_element(),
            );
            if separated {
                rail.push(
                    div()
                        .h(px(1.))
                        .my(px(8.))
                        .bg(color("--border-subtle"))
                        .into_any_element(),
                );
            }
        }
        let shown: Vec<(&str, &Cmd)> = list.shown().collect();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last: Option<&str> = None;
        for (index, &(section, command)) in shown.iter().enumerate() {
            let ends_section = shown
                .get(index + 1)
                .is_some_and(|(next, _)| *next != section);
            if last != Some(section) {
                last = Some(section);
                rows.push(
                    div()
                        .h(px(HEADER_HEIGHT))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(self.header_icon(section, command))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-default"))
                                .child(Self::section_name(section, command)),
                        )
                        .into_any_element(),
                );
            }
            let selected = index == list.selected;
            // `showImage`: a row under another section than its application's (the Frequently Used one).
            let picture = (section != group_key(command)).then(|| self.row_picture(index, command));
            let required_pills: Vec<AnyElement> = command
                .options
                .iter()
                .filter(|opt| {
                    opt.required && !matches!(opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP)
                })
                .map(|opt| {
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(color("--background-base-lower"))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-default"))
                        .child(opt.name.clone())
                        .into_any_element()
                })
                .collect();
            let optional_count = command
                .options
                .iter()
                .filter(|opt| {
                    !opt.required && !matches!(opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP)
                })
                .count();
            rows.push(
                div()
                    .id(("slash-row", index))
                    .debug_selector(move || format!("slash-row-{index}"))
                    .h(px(ROW_HEIGHT))
                    .when(ends_section, |row| row.mb(px(SECTION_GAP)))
                    .px(px(8.))
                    .pt(px(8.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(color("--background-mod-subtle")))
                    .hover(|row| row.bg(color("--background-mod-subtle")))
                    .flex()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .children(picture)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(16.))
                                                    .line_height(px(20.))
                                                    .font_weight(FontWeight(500.))
                                                    .text_color(color("--text-strong"))
                                                    .child(format!("/{}", command.display_name())),
                                            )
                                            .children(required_pills)
                                            .when(optional_count > 0, |row| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .text_size(px(12.))
                                                        .line_height(px(16.))
                                                        .text_color(color("--text-muted"))
                                                        .child(format!("+{optional_count} optional")),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .mt(px(4.))
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .text_color(color("--text-muted"))
                                            .truncate()
                                            .child(command.description.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ml(px(16.))
                            .mt(px(12.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-muted"))
                            .child(command.app_name.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        self.on_view(cx, move |this, _, window, cx| {
                            this.accept_command(index, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element(),
            );
        }
        Some(
            div()
                .id("slash-popup")
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(relative(1.))
                .mb(px(8.))
                .max_h(px(LIST_HEIGHT))
                .occlude()
                .rounded(px(8.))
                .overflow_hidden()
                .bg(color("--background-surface-high"))
                .shadow(vec![
                    super::shadow_border(),
                    gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.28),
                        offset: gpui::point(px(0.), px(8.)),
                        blur_radius: px(16.),
                        spread_radius: px(0.),
                        inset: false,
                    },
                ])
                .flex()
                .child(rail_driver(list.rail.clone(), list.rail_spring.clone()))
                .child({
                    let spring = list.rail_spring.clone();
                    // `hideScrollbar`: the rail scrolls without a bar. Under the last icon are its row's 8 px and the
                    // `listPadding` bottom 8.
                    div()
                        .id("slash-rail-scroll")
                        .debug_selector(|| "slash-rail-scroll".to_owned())
                        .w(px(48.))
                        .flex_none()
                        .bg(color("--background-base-lowest"))
                        .overflow_y_scroll()
                        .track_scroll(&list.rail)
                        .on_scroll(move |_, _, _| spring.borrow_mut().abort())
                        .pt(px(RAIL_TOP))
                        .px(px(8.))
                        .pb(px(16.))
                        .children(rail)
                })
                .child(
                    div()
                        .id("slash-scroll")
                        .debug_selector(|| "slash-scroll".to_owned())
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_y_scroll()
                        .track_scroll(&list.scroll)
                        .py(px(8.))
                        .px(px(8.))
                        .children(rows),
                )
                .child({
                    // The arrows move the list while it is laid out (`scroll_to_item`), after the rail was built for
                    // where it was: then the rail is built again.
                    let scroll = list.scroll.clone();
                    let built_at = scroll.offset().y;
                    gpui::canvas(
                        move |_, window, _| {
                            if scroll.offset().y != built_at {
                                window.request_animation_frame();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                })
                .into_any_element(),
        )
    }

    /// Module 131057's list for the text after the slash, in the composer's autocomplete card (`.autocomplete_CAMiwx`,
    /// as its other lists): the title "Commands matching /text" (`HFRoZR`, as plain text), then each command's row
    /// (module 927659's `NewCommand` with `showImage`): its application's picture, its name and description, its
    /// application to the right. The pointer moves the highlight, as in the other lists.
    fn query_popup(&self, list: &List, cx: &mut Context<Self>) -> AnyElement {
        let title = dc_intl::msg!("HFRoZR", prefix = format!("/{}", slash_rank::query(&list.query).text));
        let mut children: Vec<AnyElement> = vec![
            div()
                .debug_selector(|| "slash-title".to_owned())
                .px(px(8.))
                .pt(px(8.))
                .pb(px(8.))
                .child(
                    div()
                        .py(px(4.))
                        .text_size(px(14.))
                        .line_height(px(18.6667))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--interactive-text-default"))
                        .child(title),
                )
                .into_any_element(),
        ];
        for (index, (_, command)) in list.shown().enumerate() {
            let selected = index == list.selected;
            let content = div()
                .h(px(40.))
                .flex()
                .items_center()
                .child(self.row_picture(index, command))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--interactive-text-active"))
                                .child(format!("/{}", command.display_name())),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color("--interactive-text-default"))
                                .child(command.description.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .ml(px(16.))
                        .max_w(relative(0.4))
                        .truncate()
                        .text_right()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--interactive-text-default"))
                        .child(command.app_name.clone()),
                );
            children.push(
                div()
                    .id(("slash-row", index))
                    .debug_selector(move || format!("slash-row-{index}"))
                    .px(px(8.))
                    .cursor_pointer()
                    .child(
                        div()
                            .p(px(8.))
                            .rounded(px(3.))
                            .when(selected, |row| {
                                row.bg(color("--interactive-background-hover"))
                            })
                            .child(content),
                    )
                    .on_mouse_move(self.on_view(cx, move |this, _, _, cx| {
                        if let Some(list) = this.slash.list.as_mut()
                            && list.selected != index
                        {
                            list.selected = index;
                            this.redraw_composer(cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        self.on_view(cx, move |this, _, window, cx| {
                            this.accept_command(index, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element(),
            );
        }
        // `.autocomplete_rg6La1`: `border-radius: 5px; overflow: hidden;` with `--shadow-border` and `--shadow-high`,
        // placed and measured as `autocomplete_popup` places the composer's other lists.
        div()
            .id("slash-popup")
            .debug_selector(|| "slash-query".to_owned())
            .absolute()
            .left(px(8.))
            .right(px(16.))
            .bottom(relative(1.))
            .mb(px(8.))
            .occlude()
            .overflow_hidden()
            .rounded(px(5.))
            .bg(super::settings::client_theme::solid(
                "--background-surface-high",
            ))
            .when_some(
                super::theme_interactions::Popup::Autocomplete.surface(),
                |panel, surface| surface.paint(panel),
            )
            .shadow(vec![
                super::shadow_border(),
                gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.24),
                    offset: gpui::point(px(0.), px(12.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ])
            .pb(px(8.))
            .pr(px(8.))
            .child(
                div()
                    .id("slash-scroll")
                    .debug_selector(|| "slash-scroll".to_owned())
                    .max_h(px(self.composer_list_height()))
                    .overflow_y_scroll()
                    .track_scroll(&list.scroll)
                    .children(children),
            )
            .into_any_element()
    }

    /// The command's app icon (or Built-In `/` badge) shown on the left of the composer while a slash command is active.
    pub(super) fn slash_composer_icon(&self) -> Option<AnyElement> {
        let pending = self.slash.pending.as_ref()?;
        Some(
            div()
                .mt(px(17.))
                .pl(px(5.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(self.command_icon(&pending.cmd, 22.))
                .into_any_element(),
        )
    }

    /// The active option name when the composer editor is currently filling a non-subcommand option.
    pub(super) fn slash_active_option_name(&self) -> Option<String> {
        let pending = self.slash.pending.as_ref()?;
        let opt = pending.active_option()?;
        (!matches!(opt.kind, SUB_COMMAND)).then_some(opt.name)
    }

    /// Whether the currently focused option pill should render with a red error border.
    pub(super) fn slash_active_is_invalid(&self) -> bool {
        if self.slash.notice.is_some() {
            return true;
        }
        self.slash
            .pending
            .as_ref()
            .and_then(|p| p.focused.as_deref().map(|n| p.invalid.contains_key(n)))
            .unwrap_or(false)
    }

    fn pill_value_el(opt: &Opt, shown: Option<String>, draft: Option<String>) -> AnyElement {
        let shown = shown.filter(|value| !value.is_empty()).or_else(|| {
            (opt.kind == ATTACHMENT).then(|| dc_intl::t("GRdFni").to_owned())
        });
        match (shown, draft) {
            (Some(val), _) if matches!(opt.kind, USER | ROLE | MENTIONABLE | CHANNEL) => {
                let prefix = if opt.kind == CHANNEL { "#" } else { "@" };
                let label = if val.starts_with(prefix) {
                    val
                } else {
                    format!("{prefix}{val}")
                };
                div()
                    .h_full()
                    .px(px(4.))
                    .bg(color("--background-mod-subtle"))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(color("--mention-background"))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--mention-foreground"))
                            .child(div().min_w_0().truncate().child(label)),
                    )
                    .into_any_element()
            }
            (Some(val), _) => div()
                .h_full()
                .px(px(6.))
                .bg(color("--background-mod-subtle"))
                .flex()
                .items_center()
                .text_size(px(14.))
                .text_color(color("--text-strong"))
                .child(div().min_w_0().truncate().child(val))
                .into_any_element(),
            (None, Some(raw)) => div()
                .h_full()
                .px(px(6.))
                .bg(color("--background-mod-subtle"))
                .flex()
                .items_center()
                .text_size(px(14.))
                .text_color(color("--text-feedback-critical"))
                .child(div().min_w_0().truncate().child(raw))
                .into_any_element(),
            (None, None) => div()
                .h_full()
                .w(px(14.))
                .bg(color("--background-mod-subtle"))
                .into_any_element(),
        }
    }

    /// The attached top header bar inside the composer card while a slash command is active:
    /// bold option name + inline description (or red validation error) on the left, circular close button on the right.
    pub(super) fn slash_info_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.slash.pending.as_ref()?;
        let opt = pending.active_option();
        let label = opt
            .as_ref()
            .map(|o| o.name.clone())
            .unwrap_or_else(|| format!("/{}", pending.cmd.name));
        let (detail, is_error) = if let Some(notice) = &self.slash.notice {
            (notice.clone(), true)
        } else if let Some(desc) = opt
            .as_ref()
            .map(|o| o.description.as_str())
            .filter(|d| !d.is_empty())
        {
            (desc.to_owned(), false)
        } else {
            (pending.cmd.description.clone(), false)
        };
        Some(
            div()
                .id("slash-info-bar")
                .h(px(38.))
                .px(px(16.))
                .border_b_1()
                .border_color(color("--border-subtle"))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-strong"))
                                .child(label),
                        )
                        .when(!detail.is_empty(), |row| {
                            row.child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .text_color(color(if is_error {
                                        "--text-feedback-critical"
                                    } else {
                                        "--text-muted"
                                    }))
                                    .child(detail),
                            )
                        }),
                )
                .child(
                    div()
                        .id("slash-cancel")
                        .size(px(18.))
                        .flex_none()
                        .rounded_full()
                        .bg(color("--interactive-icon-default"))
                        .hover(|style| style.bg(color("--interactive-icon-hover")))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("close", 12., "--background-base-lower"))
                        .on_mouse_down(
                            MouseButton::Left,
                            self.on_view(cx, |this, _, _, cx| {
                                this.slash.pending = None;
                                this.slash.notice = None;
                                this.clear_slash_autocomplete();
                                this.composer
                                    .update(cx, |composer, _| composer.set_text(""));
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The command name, chosen subcommands, and clickable option pills before the active option pill.
    pub(super) fn pending_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.slash.pending.as_ref()?;
        let mut chips: Vec<AnyElement> = vec![
            div()
                .mr(px(6.))
                .text_size(px(15.))
                .line_height(px(22.))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-strong"))
                .child(format!("/{}", pending.cmd.name))
                .into_any_element(),
        ];
        for step in &pending.filled {
            if matches!(step.opt.kind, SUB_COMMAND | SUB_COMMAND_GROUP) {
                chips.push(
                    div()
                        .mr(px(6.))
                        .text_size(px(15.))
                        .line_height(px(22.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(step.opt.name.clone())
                        .into_any_element(),
                );
            }
        }
        let focused = pending.focused.as_deref();
        for (index, opt) in pending.visible_options().into_iter().enumerate() {
            if Some(opt.name.as_str()) == focused {
                break;
            }
            let shown = pending
                .filled_for(&opt.name)
                .map(|step| step.shown.clone());
            let draft = pending.drafts.get(&opt.name).cloned();
            let is_invalid = pending.invalid.contains_key(&opt.name);
            let target_name = opt.name.clone();
            let value_el = Self::pill_value_el(&opt, shown, draft);
            chips.push(
                div()
                    .id(("slash-leading-pill", index))
                    .mr(px(6.))
                    .h(px(26.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(color(if is_invalid {
                        "--text-feedback-critical"
                    } else {
                        "--border-subtle"
                    }))
                    .hover(|pill| {
                        pill.border_color(color(if is_invalid {
                            "--text-feedback-critical"
                        } else {
                            "--interactive-icon-default"
                        }))
                    })
                    .overflow_hidden()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        self.on_view(cx, move |this, _, window, cx| {
                            window.prevent_default();
                            this.focus_option(Some(target_name.clone()), false, cx);
                            let focus = this.composer.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .h_full()
                            .px(px(8.))
                            .bg(color("--background-base-lower"))
                            .flex()
                            .items_center()
                            .text_size(px(14.))
                            .text_color(color("--text-default"))
                            .child(opt.name),
                    )
                    .child(value_el)
                    .into_any_element(),
            );
        }
        Some(
            div()
                .flex()
                .items_center()
                .children(chips)
                .into_any_element(),
        )
    }

    /// Clickable option pills after the active option pill, plus the optional argument count (`+1 option`).
    pub(super) fn slash_trailing_chips(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.slash.pending.as_ref()?;
        if pending.choosing_subcommand() {
            return None;
        }
        let mut trailing: Vec<AnyElement> = Vec::new();
        if let Some(focused) = pending.focused.as_deref() {
            let visible = pending.visible_options();
            if let Some(pos) = visible.iter().position(|opt| opt.name == focused) {
                for (index, opt) in visible.into_iter().skip(pos + 1).enumerate() {
                    let shown = pending
                        .filled_for(&opt.name)
                        .map(|step| step.shown.clone());
                    let draft = pending.drafts.get(&opt.name).cloned();
                    let is_invalid = pending.invalid.contains_key(&opt.name);
                    let target_name = opt.name.clone();
                    let value_el = Self::pill_value_el(&opt, shown, draft);
                    trailing.push(
                        div()
                            .id(("slash-trailing-pill", index))
                            .ml(px(6.))
                            .h(px(26.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(color(if is_invalid {
                                "--text-feedback-critical"
                            } else {
                                "--border-subtle"
                            }))
                            .hover(|pill| {
                                pill.border_color(color(if is_invalid {
                                    "--text-feedback-critical"
                                } else {
                                    "--interactive-icon-default"
                                }))
                            })
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                self.on_view(cx, move |this, _, window, cx| {
                                    window.prevent_default();
                                    this.focus_option(Some(target_name.clone()), false, cx);
                                    let focus = this.composer.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .h_full()
                                    .px(px(8.))
                                    .bg(color("--background-base-lower"))
                                    .flex()
                                    .items_center()
                                    .text_size(px(14.))
                                    .text_color(color("--text-default"))
                                    .child(opt.name),
                            )
                            .child(value_el)
                            .into_any_element(),
                    );
                }
            }
            if !pending.trailing_text.is_empty() {
                trailing.push(
                    div()
                        .id("slash-trailing-text")
                        .ml(px(6.))
                        .text_size(px(15.))
                        .line_height(px(22.))
                        .text_color(color("--text-default"))
                        .cursor_text()
                        .on_mouse_down(
                            MouseButton::Left,
                            self.on_view(cx, |this, _, window, cx| {
                                window.prevent_default();
                                this.focus_option(None, false, cx);
                                let focus = this.composer.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(pending.trailing_text.clone())
                        .into_any_element(),
                );
            }
        }
        let missing_req = pending.all_available_required();
        let optionals = pending.all_available_optionals();
        if let Some(first) = missing_req.first().or_else(|| optionals.first()) {
            let total = missing_req.len() + optionals.len();
            let label = if !missing_req.is_empty() {
                format!("+{total} more")
            } else if total == 1 {
                "+1 option".to_owned()
            } else {
                format!("+{total} options")
            };
            let first_name = first.name.clone();
            trailing.push(
                div()
                    .id("slash-more-options")
                    .ml(px(8.))
                    .flex_none()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(color("--text-muted"))
                    .hover(|el| el.text_color(color("--text-default")))
                    .on_mouse_down(
                        MouseButton::Left,
                        self.on_view(cx, move |this, _, window, cx| {
                            window.prevent_default();
                            this.focus_option(Some(first_name.clone()), false, cx);
                            let focus = this.composer.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(label)
                    .into_any_element(),
            );
        }
        if trailing.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .children(trailing)
                .into_any_element(),
        )
    }

    /// The choices dropdown above the composer while an option offers selectable picks,
    /// or the `Options` list when optional arguments can be added.
    pub(super) fn option_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.slash.pending.as_ref()?;
        let opt = pending.active_option();
        let choices = opt
            .as_ref()
            .map(|o| self.option_choices(o, self.composer.read(cx).text()))
            .unwrap_or_default();
        if choices.is_empty() {
            if pending.focused.is_some() {
                return None;
            }
            let required = pending.available_required();
            let optionals = pending.available_optionals();
            if required.is_empty() && optionals.is_empty() {
                return None;
            }
            let mut body: Vec<AnyElement> = Vec::new();
            let mut row_idx = 0usize;
            let mut push_section = |title: &'static str, items: Vec<Opt>, is_second: bool| {
                if items.is_empty() {
                    return;
                }
                body.push(
                    div()
                        .px(px(10.))
                        .pt(px(if is_second { 8. } else { 2. }))
                        .pb(px(6.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-muted"))
                        .child(title)
                        .into_any_element(),
                );
                for candidate in items {
                    let index = row_idx;
                    row_idx += 1;
                    let selected = index == pending.selected;
                    let opt_name = candidate.name.clone();
                    body.push(
                        div()
                            .id(("slash-addable", index))
                            .h(px(36.))
                            .px(px(10.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .when(selected, |row| row.bg(color("--background-mod-subtle")))
                            .hover(|row| row.bg(color("--background-mod-subtle")))
                            .on_mouse_down(
                                MouseButton::Left,
                                self.on_view(cx, move |this, _, window, cx| {
                                    window.prevent_default();
                                    this.focus_option(Some(opt_name.clone()), false, cx);
                                    let focus = this.composer.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(candidate.name),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(color("--text-muted"))
                                    .child(candidate.description),
                            )
                            .into_any_element(),
                    );
                }
            };
            let had_req = !required.is_empty();
            push_section("Required options", required, false);
            push_section("Options", optionals, had_req);
            return Some(
                div()
                    .id("slash-options")
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(relative(1.))
                    .mb(px(8.))
                    .max_h(px(LIST_HEIGHT))
                    .occlude()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-high"))
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.28),
                        offset: gpui::point(px(0.), px(8.)),
                        blur_radius: px(16.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .p(px(8.))
                    .child(
                        div()
                            .id("slash-options-scroll")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .children(body),
                    )
                    .into_any_element(),
            );
        }
        let opt = opt?;
        let is_members = matches!(opt.kind, USER | MENTIONABLE);
        let rows: Vec<AnyElement> = choices
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let selected = index == pending.selected;
                let value = choice.value.clone();
                let shown = choice.label.clone();
                let user = is_members
                    .then(|| choice.value.as_str().and_then(|id| id.parse::<Id>().ok()))
                    .flatten()
                    .and_then(|uid| self.stores.users.get(&uid));
                let row = div()
                    .id(("slash-choice", index))
                    .h(px(if user.is_some() { 40. } else { 34. }))
                    .px(px(10.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(color("--background-mod-subtle")))
                    .hover(|row| row.bg(color("--background-mod-subtle")))
                    .on_mouse_down(
                        MouseButton::Left,
                        self.on_view(cx, move |this, _, _, cx| {
                            this.fill_option(value.clone(), shown.clone(), false, cx);
                            cx.stop_propagation();
                        }),
                    );
                if let Some(user) = user {
                    let (key, _) = avatar_source(user);
                    let status = self
                        .stores
                        .known_status(user.id)
                        .cloned()
                        .unwrap_or_else(|| "offline".to_owned());
                    let avatar = div()
                        .relative()
                        .size(px(24.))
                        .flex_none()
                        .child(
                            div()
                                .size(px(24.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(color("--background-mod-strong"))
                                .children(self.images.get(&key).map(|image| {
                                    img(image.clone()).size(px(24.)).rounded_full()
                                })),
                        )
                        .child(status_dot_sized(
                            &status,
                            "--background-surface-high",
                            8.,
                            3.,
                        ));
                    row.child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(avatar)
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(choice.label),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ml(px(12.))
                            .text_size(px(12.))
                            .text_color(color("--text-muted"))
                            .child(user.username.clone()),
                    )
                    .into_any_element()
                } else {
                    row.text_size(px(14.))
                        .text_color(color("--text-default"))
                        .child(div().min_w_0().truncate().child(choice.label))
                        .into_any_element()
                }
            })
            .collect();
        Some(
            div()
                .id("slash-options")
                .absolute()
                .left(px(0.))
                .right(px(0.))
                .bottom(relative(1.))
                .mb(px(8.))
                .max_h(px(LIST_HEIGHT))
                .occlude()
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-surface-high"))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.28),
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(16.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .p(px(8.))
                .when(is_members, |popup| {
                    popup.child(
                        div()
                            .px(px(10.))
                            .pt(px(2.))
                            .pb(px(6.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-muted"))
                            .child("Members"),
                    )
                })
                .child(
                    div()
                        .id("slash-options-scroll")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    /// The Apps button's launcher: a search field, the apps used lately, and the apps with commands here.
    pub(super) fn launcher_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let launcher = self.slash.launcher.as_ref()?;
        if let Some(page) = launcher.pages.last() {
            return Some(self.launcher_layer(self.launcher_page(page, cx), cx));
        }
        let query = launcher.search.read(cx).text().to_owned();
        let commands = matching(&self.all_commands(), &query);
        let mut body: Vec<AnyElement> = Vec::new();
        let heading = |text: &str| {
            div()
                .pt(px(16.))
                .pb(px(8.))
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .child(text.to_owned())
        };
        if query.is_empty() {
            let recent_activities = self
                .launcher_recent_activities(8usize.saturating_sub(self.slash.recents.len()), cx);
            if !self.slash.recents.is_empty() || !recent_activities.is_empty() {
                // `frecentList_OfZRPz`: 48px icons 12px apart, under the section header like every collection.
                body.push(self.launcher_header(dc_intl::tr("Recents").to_owned(), None, cx));
                body.push(
                    div()
                        .mt(px(8.))
                        .mb(px(32.))
                        .flex()
                        .gap(px(12.))
                        .children(self.slash.recents.iter().map(|(app, icon, name)| {
                            let command = Cmd {
                                id: String::new(),
                                name: String::new(),
                                description: String::new(),
                                app_id: app.clone(),
                                app_name: name.clone(),
                                app_description: String::new(),
                                icon: icon.clone(),
                                built_in: None,
                                options: Vec::new(),
                                raw: Value::Null,
                            };
                            self.command_icon(&command, 48.)
                        }))
                        .children(recent_activities)
                        .into_any_element(),
                );
            }
            body.extend(self.launcher_collections(cx));
            let mut seen: Vec<&str> = Vec::new();
            let mut apps: Vec<AnyElement> = Vec::new();
            for command in commands.iter().filter(|command| command.built_in.is_none()) {
                if seen.contains(&command.app_id.as_str()) {
                    continue;
                }
                seen.push(&command.app_id);
                let count = commands
                    .iter()
                    .filter(|other| other.app_id == command.app_id)
                    .count();
                let name = command.app_name.clone();
                let first = commands
                    .iter()
                    .position(|other| other.app_id == command.app_id)
                    .unwrap_or(0);
                let target = commands[first].clone();
                apps.push(
                    div()
                        .id(("launcher-app", apps.len()))
                        .w(px(224.))
                        .h(px(56.))
                        .rounded(px(8.))
                        .bg(color("--background-surface-high"))
                        .p(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .child(self.command_icon(command, 40.))
                        .child(
                            div()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .text_size(px(16.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--text-strong"))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .text_color(color("--text-muted"))
                                        .child(dc_intl::msg!("slash.commands", count = count)),
                                ),
                        )
                        .on_click(self.on_view(cx, move |this, _, window, cx| {
                            this.slash.launcher = None;
                            this.composer
                                .update(cx, |composer, _| composer.set_text("/"));
                            window.focus(&this.composer.read(cx).focus_handle(cx), cx);
                            let _ = &target;
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            if !apps.is_empty() {
                body.push(heading(dc_intl::t("PHjkRE")).into_any_element());
                body.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .children(apps)
                        .into_any_element(),
                );
            }
        } else {
            for (index, command) in commands.iter().enumerate().take(60) {
                let target = command.clone();
                body.push(
                    div()
                        .id(("launcher-command", index))
                        .h(px(56.))
                        .px(px(8.))
                        .pt(px(8.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .hover(|row| row.bg(color("--background-mod-subtle")))
                        .child(
                            div()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .child(format!("/{}", command.display_name())),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color("--text-muted"))
                                .child(format!("{} - {}", command.app_name, command.description)),
                        )
                        .on_click(self.on_view(cx, move |this, _, window, cx| {
                            this.slash.launcher = None;
                            this.begin_command(target.clone(), "", cx);
                            window.focus(&this.composer.read(cx).focus_handle(cx), cx);
                        }))
                        .into_any_element(),
                );
            }
            if commands.is_empty() {
                body.push(
                    div()
                        .pt(px(24.))
                        .text_size(px(14.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::tr("No results"))
                        .into_any_element(),
                );
            }
        }
        let home = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().p(px(16.)).child(
                    div()
                        .h(px(40.))
                        .px(px(12.))
                        .rounded(px(8.))
                        .bg(gpui::hsla(0., 0., 0., 0.12))
                        .border_1()
                        .border_color(color("--border-focus"))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("search", 16., "--interactive-text-default"))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .child(launcher.search.clone()),
                        ),
                ),
            )
            .child(
                div()
                    .id("launcher-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    // `scrollbarGutterStable`: the 460px content keeps 8px for the scrollbar beside the 16px pad.
                    .pl(px(16.))
                    .pr(px(24.))
                    .pb(px(16.))
                    .children(body),
            )
            .into_any_element();
        Some(self.launcher_layer(home, cx))
    }

    /// `layer_VVADeK`: the launcher is a layer above the app, the title bar included, that a press outside closes.
    fn launcher_layer(&self, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        gpui::deferred(
            div()
                .id("launcher")
                .absolute()
                // The 1px ring is drawn outside the box: the box itself starts one pixel further in.
                .right(px(12.))
                .bottom(px(31.))
                .w(px(500_f32.min((self.viewport.0 - 24.).max(320.))))
                .h(px(680_f32.min((self.viewport.1 - 48.).max(260.))))
                .occlude()
                .rounded(px(8.))
                .overflow_hidden()
                .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                // `contentWrapper_Z0Mo0M`: a 1px ring outside the box (a shadow, no border), over `--shadow-high`.
                .shadow(vec![super::shadow_border(), super::shadow_high()])
                .on_mouse_down_out(self.on_view(cx, |this, _, _, cx| {
                    this.slash.launcher = None;
                    cx.notify();
                }))
                .child(content),
        )
        .with_priority(1)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn everything() -> CommandScope {
        CommandScope {
            in_guild: true,
            group_dm: false,
            can_kick: true,
            can_ban: true,
            can_moderate: true,
            can_nick: true,
            can_thread: true,
        }
    }

    fn names(commands: &[Cmd]) -> Vec<&str> {
        commands
            .iter()
            .map(|command| command.name.as_str())
            .collect()
    }

    fn index() -> Value {
        json!({
            "applications": [{"id": "5", "name": "Wordle", "icon": "abc"}],
            "application_commands": [
                {"id": "10", "application_id": "5", "name": "wordle", "type": 1, "version": "99",
                 "description": "Play the official Wordle from New York Times Games", "options": []},
                {"id": "11", "application_id": "5", "name": "poke", "type": 3, "description": "message command"},
                {"id": "12", "application_id": "5", "name": "stats", "type": 1, "description": "x", "options": [
                    {"type": 1, "name": "show", "description": "s", "options": [
                        {"type": 3, "name": "who", "description": "w", "required": true}]},
                    {"type": 1, "name": "reset", "description": "r"}]}
            ]
        })
    }

    #[test]
    fn the_built_ins_follow_the_account_permissions() {
        let all = built_in_commands(everything());
        assert_eq!(
            names(&all),
            [
                "ban",
                "gif",
                "kick",
                "me",
                "msg",
                "nick",
                "shrug",
                "spoiler",
                "tableflip",
                "thread",
                "timeout",
                "unflip"
            ]
        );
        let plain = built_in_commands(CommandScope {
            in_guild: true,
            ..CommandScope::default()
        });
        assert_eq!(
            names(&plain),
            [
                "gif",
                "me",
                "msg",
                "shrug",
                "spoiler",
                "tableflip",
                "unflip"
            ]
        );
        let group = built_in_commands(CommandScope {
            group_dm: true,
            ..CommandScope::default()
        });
        assert!(names(&group).contains(&"leave"));
    }

    #[test]
    fn only_chat_input_commands_of_the_index_are_listed_with_their_app() {
        let commands = index_commands(&index());
        assert_eq!(names(&commands), ["wordle", "stats"]);
        assert_eq!(commands[0].app_name, "Wordle");
        assert_eq!(commands[0].icon.as_deref(), Some("abc"));
    }

    #[test]
    fn apps_come_first_the_built_ins_last_and_prefixes_beat_substrings() {
        let mut commands = index_commands(&index());
        commands.extend(built_in_commands(everything()));
        let all = matching(&commands, "");
        assert_eq!(all.first().unwrap().name, "stats");
        assert_eq!(all.last().unwrap().name, "unflip");
        let found = matching(&commands, "me");
        assert_eq!(names(&found)[0], "me");
        assert!(names(&found).iter().position(|n| *n == "timeout") > Some(0));
        let by_app = matching(&commands, "wordl");
        assert_eq!(names(&by_app), ["wordle", "stats"]);
    }

    #[test]
    fn text_built_ins_compose_the_official_message() {
        assert_eq!(
            text_content(Builtin::Shrug, "hi").unwrap(),
            "hi ¯\\_(ツ)_/¯"
        );
        assert_eq!(text_content(Builtin::Shrug, "").unwrap(), "¯\\_(ツ)_/¯");
        assert_eq!(text_content(Builtin::Me, "waves").unwrap(), "_waves_");
        assert_eq!(text_content(Builtin::Spoiler, "x").unwrap(), "||x||");
        assert_eq!(
            text_content(Builtin::Tableflip, "").unwrap(),
            "(╯°□°)╯︵ ┻━┻"
        );
        assert!(text_content(Builtin::Kick, "x").is_none());
    }

    #[test]
    fn typed_values_become_the_option_types() {
        let integer = Opt::new("n", INTEGER, "", true);
        assert_eq!(parse_value(&integer, " 7 ").unwrap().0, json!(7));
        assert!(parse_value(&integer, "x").is_err());
        let mut text = Opt::new("s", STRING, "", true);
        text.max_length = Some(3);
        assert!(parse_value(&text, "abcd").is_err());
        assert_eq!(parse_value(&text, "abc").unwrap().0, json!("abc"));
    }

    #[test]
    fn sub_commands_are_chosen_first_and_nest_their_options() {
        let commands = index_commands(&index());
        let stats = commands[1].clone();
        let first = current_option(&stats, &[]).unwrap();
        assert_eq!(first.choices.len(), 2);
        let show = stats.options[0].clone();
        let mut filled = vec![Filled {
            opt: show,
            value: json!("show"),
            shown: "show".to_owned(),
        }];
        assert_eq!(current_option(&stats, &filled).unwrap().name, "who");
        assert!(missing_required(&stats, &filled).is_some());
        filled.push(Filled {
            opt: Opt::new("who", STRING, "", true),
            value: json!("me"),
            shown: "me".to_owned(),
        });
        assert!(missing_required(&stats, &filled).is_none());
        assert_eq!(
            nested_options(&filled),
            vec![
                json!({"type": 1, "name": "show", "options": [{"type": 3, "name": "who", "value": "me"}]})
            ]
        );
    }

    #[test]
    fn a_mention_in_an_embed_counts_as_one_of_its_message() {
        let message = dc_state::Message::from_value(&json!({
            "id": "5", "channel_id": "10", "content": "<@&7>",
            "timestamp": "2026-12-24T00:00:00Z", "author": {"id": "2", "username": "bot"},
            "embeds": [{"title": "Time to </bump:3>!", "description": "Write </bump:3>.",
                "fields": [{"name": "a", "value": "b"}]}]
        }))
        .unwrap();
        assert_eq!(
            mention_texts(&message),
            ["<@&7>", "Time to </bump:3>!", "Write </bump:3>.", "a", "b"]
        );
    }

    #[test]
    fn a_mention_in_a_component_or_a_forward_counts_as_one_of_its_message() {
        let container = json!([{"type": 17, "id": 1, "components": [
            {"type": 9, "id": 2, "components": [{"type": 10, "id": 3, "content": "Use </bump:3>"}],
                "accessory": {"type": 2, "id": 4, "style": 2, "custom_id": "x", "label": "Go"}},
            {"type": 10, "id": 5, "content": "or </vote:4>"}
        ]}]);
        let message = dc_state::Message::from_value(&json!({
            "id": "5", "channel_id": "10", "content": "", "flags": 32768,
            "timestamp": "2026-12-24T00:00:00Z", "author": {"id": "2", "username": "bot"},
            "components": container
        }))
        .unwrap();
        assert_eq!(mention_texts(&message), ["", "Use </bump:3>", "or </vote:4>"]);
        let message = dc_state::Message::from_value(&json!({
            "id": "5", "channel_id": "10", "content": "",
            "timestamp": "2026-12-24T00:00:00Z", "author": {"id": "2", "username": "someone"},
            "message_reference": {"type": 1, "channel_id": "10", "message_id": "4"},
            "message_snapshots": [{"message": {"content": "see </bump:3>",
                "timestamp": "2026-12-24T00:00:00Z", "embeds": [{"title": "</vote:4>"}]}}]
        }))
        .unwrap();
        assert_eq!(mention_texts(&message), ["", "see </bump:3>", "</vote:4>"]);
    }

    /// Module 990474: a mention answers to the command with its id and name, and to its sub-command path.
    #[test]
    fn a_command_mention_names_the_command_and_its_sub_commands() {
        let command = json!({"id": "7", "name": "role", "type": 1, "options": [
            {"name": "add", "type": 1, "options": [{"name": "who", "type": 6}]},
            {"name": "admin", "type": 2, "options": [{"name": "grant", "type": 1}]}
        ]});
        assert!(answers_mention(&command, "role", 7));
        assert!(answers_mention(&command, "role add", 7));
        assert!(answers_mention(&command, "role admin grant", 7));
        assert!(!answers_mention(&command, "role add who", 7));
        assert!(!answers_mention(&command, "role remove", 7));
        assert!(!answers_mention(&command, "role", 8));
        assert!(!answers_mention(&command, "rolex", 7));
        let user_command = json!({"id": "7", "name": "role", "type": 2});
        assert!(!answers_mention(&user_command, "role", 7));
    }

    #[test]
    fn the_interaction_has_the_official_body() {
        let commands = index_commands(&index());
        let body = interaction_body(&commands[0], &[], Some(1), 2, "sess", "nonce");
        assert_eq!(body["type"], 2);
        assert_eq!(body["application_id"], "5");
        assert_eq!(body["guild_id"], "1");
        assert_eq!(body["channel_id"], "2");
        assert_eq!(body["session_id"], "sess");
        assert_eq!(body["data"]["id"], "10");
        assert_eq!(body["data"]["version"], "99");
        assert_eq!(body["data"]["type"], 1);
        assert_eq!(body["data"]["options"], json!([]));
        assert_eq!(body["data"]["application_command"]["name"], "wordle");
        assert_eq!(body["analytics_location"], "slash_ui");
    }

    #[test]
    fn tab_or_arrows_take_the_highlighted_choice_of_an_empty_optional_option() {
        let cleanup = Opt::from_value(&json!({
            "name": "cleanup",
            "description": "Also delete roles",
            "type": BOOLEAN,
            "required": false
        }));
        // Its true / false list is on screen: Tab takes the highlighted choice.
        assert!(!skips_option(&cleanup, "", true, true, false));
        // Enter alone leaves the empty option out, so the command can be sent; after the arrows it takes the choice.
        assert!(skips_option(&cleanup, "", true, false, false));
        assert!(!skips_option(&cleanup, "", true, false, true));
        // No list: an empty optional option is skipped by either key.
        assert!(skips_option(&cleanup, "", false, true, true));
        // A required option is never skipped; typed text is taken as before.
        let required = Opt::from_value(&json!({
            "name": "name", "description": "d", "type": BOOLEAN, "required": true
        }));
        assert!(!skips_option(&required, "", true, false, false));
        assert!(!skips_option(&cleanup, "tr", true, false, false));
    }

    #[test]
    fn optional_choice_or_entity_option_skips_when_empty_and_from_value_reads_extras() {
        let opt = Opt::from_value(&json!({
            "name": "target",
            "description": "pick",
            "type": CHANNEL,
            "required": false,
            "channel_types": [0, 5],
            "autocomplete": true,
            "choices": [{"name": "First", "value": "1"}]
        }));
        assert_eq!(opt.channel_types, vec![0, 5]);
        assert!(opt.autocomplete);
        assert!(should_skip_optional(&opt, ""));
        assert!(should_skip_optional(&opt, "   "));
        assert!(!should_skip_optional(&opt, "general"));
        let required = Opt::new("req", BOOLEAN, "", true);
        assert!(!should_skip_optional(&required, ""));
    }

    #[test]
    fn channel_choices_respect_channel_types_and_view_permission() {
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "10", "username": "me"},
                "guilds": [{
                    "id": "1",
                    "name": "g",
                    "owner_id": "99",
                    "roles": [{"id": "1", "name": "@everyone", "permissions": (permissions::VIEW_CHANNEL).to_string()}],
                    "members": [{"user": {"id": "10", "username": "me"}, "roles": []}],
                    "channels": [
                        {"id": "100", "name": "general", "type": 0, "position": 1},
                        {"id": "101", "name": "voice-chat", "type": 2, "position": 2},
                        {"id": "102", "name": "hidden", "type": 0, "position": 3, "permission_overwrites": [
                            {"id": "1", "type": 0, "allow": "0", "deny": (permissions::VIEW_CHANNEL).to_string()}
                        ]},
                        {"id": "103", "name": "group-cat", "type": 4, "position": 0}
                    ]
                }]
            }),
        );
        let guild = stores.guild(1).unwrap();
        let mut opt_any = Opt::new("ch", CHANNEL, "", false);
        let list_any = filter_channel_choices(guild, stores.me(), &opt_any, "");
        assert_eq!(
            list_any.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            vec!["general", "voice-chat"]
        );
        opt_any.channel_types = vec![2];
        let list_voice = filter_channel_choices(guild, stores.me(), &opt_any, "");
        assert_eq!(
            list_voice.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            vec!["voice-chat"]
        );
    }

    #[test]
    fn autocomplete_payload_and_response_parse_correctly() {
        let sub = Opt::new("sub", SUB_COMMAND, "", true);
        let filled = vec![
            Filled {
                opt: sub,
                value: json!("sub"),
                shown: "sub".to_owned(),
            },
            Filled {
                opt: Opt::new("mode", STRING, "", false),
                value: Value::Null,
                shown: String::new(),
            },
        ];
        let focused = Opt::new("query", STRING, "", true);
        assert_eq!(
            autocomplete_options(&filled, &focused, "hel"),
            vec![json!({
                "type": SUB_COMMAND,
                "name": "sub",
                "options": [{"type": STRING, "name": "query", "value": "hel", "focused": true}]
            })]
        );
        let parsed = parse_autocomplete_choices(
            &[
                json!({"name": "raw", "name_localized": "Localized", "value": "42"}),
                json!({"name": "two", "value": "7"}),
            ],
            INTEGER,
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].label, "Localized");
        assert_eq!(parsed[0].value, json!(42));
        assert_eq!(parsed[1].label, "two");
        assert_eq!(parsed[1].value, json!(7));
    }

    #[test]
    fn pending_order_removal_and_readdition_preserves_materialized_order() {
        let cmd = built_in(
            -14,
            "msg",
            Builtin::Msg,
            "Message user",
            vec![
                Opt::new("user", USER, "The user to message", true),
                Opt::new("message", STRING, "Message to send", true),
                Opt::new("silent", BOOLEAN, "Send silently", false),
            ],
        );
        let order = Pending::default_order(&cmd, &[]);
        assert_eq!(order, vec!["user", "message"]);
        let mut pending = Pending {
            cmd,
            filled: Vec::new(),
            order,
            invalid: HashMap::new(),
            drafts: HashMap::new(),
            trailing_text: String::new(),
            focused: Some("user".to_owned()),
            selected: 0,
            navigated: false,
            channel: None,
            serial: 0,
            files: Vec::new(),
            opened_files: Vec::new(),
        };
        assert_eq!(pending.all_available_required().len(), 0);
        assert_eq!(
            pending
                .all_available_optionals()
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            vec!["silent"]
        );
        // Removing `user` surfaces it under `available_required`; re-adding appends it after `message`.
        pending.order.retain(|name| name != "user");
        assert_eq!(
            pending
                .available_required()
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            vec!["user"]
        );
        pending.ensure_in_order("user");
        assert_eq!(
            pending
                .visible_options()
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            vec!["message", "user"]
        );
    }

    #[test]
    fn pending_mark_invalid_clears_stale_value_and_keeps_draft_and_reason() {
        let count_opt = Opt::new("count", INTEGER, "How many", true);
        let cmd = built_in(-99, "roll", Builtin::Me, "Roll", vec![count_opt.clone()]);
        let mut pending = Pending {
            order: Pending::default_order(&cmd, &[]),
            cmd,
            filled: Vec::new(),
            invalid: HashMap::new(),
            drafts: HashMap::new(),
            trailing_text: String::new(),
            focused: Some("count".to_owned()),
            selected: 0,
            navigated: false,
            channel: None,
            serial: 0,
            files: Vec::new(),
            opened_files: Vec::new(),
        };
        pending.upsert_filled(count_opt.clone(), json!(5), "5".to_owned());
        assert_eq!(pending.filled_for("count").unwrap().value, json!(5));
        // Editing to invalid text clears the stale valid entry and preserves the draft & exact reason.
        pending.mark_invalid("count", "Enter a whole number", Some("abc".to_owned()));
        assert!(pending.filled_for("count").is_none());
        assert_eq!(pending.drafts.get("count").map(String::as_str), Some("abc"));
        assert_eq!(
            pending.invalid.get("count").map(String::as_str),
            Some("Enter a whole number")
        );
        // Filling a valid value clears both invalid reason and draft.
        pending.upsert_filled(count_opt, json!(12), "12".to_owned());
        assert!(pending.invalid.is_empty());
        assert!(pending.drafts.is_empty());
        assert_eq!(pending.filled_for("count").unwrap().value, json!(12));
    }

    #[test]
    fn pending_trailing_text_filters_required_and_optional_addables() {
        let cmd = built_in(
            -12,
            "ban",
            Builtin::Ban,
            "Ban user",
            vec![
                Opt::new("user", USER, "The user to ban", true),
                Opt::new("reason", STRING, "The reason for banning", false),
                Opt::new("silent", BOOLEAN, "Hide announcement", false),
            ],
        );
        let pending = Pending {
            cmd,
            filled: Vec::new(),
            order: Vec::new(),
            invalid: HashMap::new(),
            drafts: HashMap::new(),
            trailing_text: "sil".to_owned(),
            focused: None,
            selected: 0,
            navigated: false,
            channel: None,
            serial: 0,
            files: Vec::new(),
            opened_files: Vec::new(),
        };
        assert_eq!(pending.all_available_required().len(), 1);
        assert_eq!(pending.all_available_optionals().len(), 2);
        assert!(pending.available_required().is_empty());
        assert_eq!(
            pending
                .available_addable()
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            vec!["silent"]
        );
    }

    #[test]
    fn index_commands_normalize_permissions_localizations_and_defaults_per_module_264322() {
        let index = json!({
            "applications": [{"id": "55", "name": "Bot"}],
            "application_commands": [{
                "id": "100",
                "application_id": "55",
                "guild_id": "777",
                "version": "200",
                "type": 1,
                "name": "hj\u{00e6}lp",
                "name_default": "help",
                "description": "Vis hj\u{00e6}lp",
                "description_default": "Show help",
                "permissions": {
                    "user": true,
                    "channels": {"300": false},
                    "roles": {"400": true}
                },
                "options": [{
                    "type": 3,
                    "name": "emne",
                    "name_default": "topic",
                    "description": "V\u{00e6}lg emne",
                    "description_default": "Pick topic",
                    "required": true,
                    "choices": [{
                        "name": "Generel",
                        "name_default": "General",
                        "value": "general"
                    }]
                }]
            }, {
                "id": "101",
                "application_id": "55",
                "version": "201",
                "type": 1,
                "name": "ping",
                "description": "Pong!",
                "permissions": null
            }]
        });
        let commands = index_commands_for(&index, Some(999));
        let help = &commands[0];
        assert_eq!(help.name, "help");
        assert_eq!(help.display_name(), "hj\u{00e6}lp");
        assert_eq!(help.description, "Vis hj\u{00e6}lp");
        assert_eq!(help.options[0].name, "topic");
        assert_eq!(help.options[0].choices[0].0, "Generel");
        assert_eq!(help.raw["name"], "help");
        assert_eq!(help.raw["name_localized"], "hj\u{00e6}lp");
        assert_eq!(help.raw["description"], "Show help");
        assert_eq!(help.raw["description_localized"], "Vis hj\u{00e6}lp");
        assert_eq!(help.raw["options"][0]["name"], "topic");
        assert_eq!(help.raw["options"][0]["name_localized"], "emne");
        assert_eq!(help.raw["options"][0]["choices"][0]["name"], "General");
        assert_eq!(
            help.raw["options"][0]["choices"][0]["name_localized"],
            "Generel"
        );
        assert_eq!(
            help.raw["permissions"],
            json!([
                {"type": 2, "id": "999", "permission": true},
                {"type": 3, "id": "300", "permission": false},
                {"type": 1, "id": "400", "permission": true},
            ])
        );
        // Searching matches both localized and canonical names.
        assert_eq!(matching(&commands, "hj\u{00e6}").len(), 1);
        assert_eq!(matching(&commands, "help").len(), 1);
        // Guild-scoped command includes data.guild_id and canonical option names.
        let filled = vec![Filled {
            opt: help.options[0].clone(),
            value: json!("general"),
            shown: "Generel".to_owned(),
        }];
        let body = interaction_body(help, &filled, Some(777), 888, "sess", "nonce");
        assert_eq!(body["guild_id"], "777");
        assert_eq!(body["data"]["guild_id"], "777");
        assert_eq!(body["data"]["name"], "help");
        assert_eq!(body["data"]["options"][0]["name"], "topic");
        assert!(body["data"]["application_command"]["permissions"].is_array());
        // DM command omits top-level guild_id (never null), omits data.guild_id for global commands,
        // removes null permissions, and defaults options to [].
        let ping = &commands[1];
        assert_eq!(ping.raw["options"], json!([]));
        assert!(ping.raw.get("permissions").is_none());
        let dm_body = interaction_body(ping, &[], None, 888, "sess", "nonce");
        assert!(dm_body.get("guild_id").is_none());
        assert!(dm_body["data"].get("guild_id").is_none());
        // Autocomplete includes application_command, guild_id on guild commands, and omits top-level guild_id in DMs.
        let ac_dm = autocomplete_body(ping, vec![], None, 888, "sess", "n2");
        assert!(ac_dm.get("guild_id").is_none());
        assert_eq!(ac_dm["data"]["application_command"]["name"], "ping");
        let ac_guild = autocomplete_body(help, vec![], Some(777), 888, "sess", "n3");
        assert_eq!(ac_guild["guild_id"], "777");
        assert_eq!(ac_guild["data"]["guild_id"], "777");
        assert_eq!(ac_guild["data"]["application_command"]["name"], "help");
        // Re-normalizing an already-normalized command is idempotent.
        assert_eq!(normalize_index_command(&help.raw, Some(999)), help.raw);
    }

    #[test]
    fn subcommand_option_sharing_parent_subcommand_name_is_not_skipped() {
        let index = json!({
            "applications": [{"id": "5", "name": "Tags"}],
            "application_commands": [{
                "id": "10",
                "application_id": "5",
                "version": "1",
                "type": 1,
                "name": "tag",
                "description": "Manage tags",
                "options": [{
                    "type": 1,
                    "name": "tag",
                    "description": "Show a tag",
                    "options": [{
                        "type": 3,
                        "name": "tag",
                        "description": "Tag name",
                        "required": true
                    }]
                }]
            }]
        });
        let cmd = &index_commands(&index)[0];
        let filled = vec![Filled {
            opt: cmd.options[0].clone(),
            value: json!("tag"),
            shown: "tag".to_owned(),
        }];
        assert_eq!(current_option(cmd, &filled).unwrap().name, "tag");
        assert!(missing_required(cmd, &filled).is_some());
    }

    fn guild_place(base_access: bool, send_messages: bool, perms: u64) -> super::super::profile_commands::CommandPlace {
        super::super::profile_commands::CommandPlace {
            guild: Some(100),
            channel: Some(200),
            dm_recipient: None,
            private: false,
            permissions: perms,
            base_access,
            send_messages,
            me: 1,
            roles: Vec::new(),
            nsfw_allowed: false,
        }
    }

    fn private_place(dm_recipient: Option<Id>) -> super::super::profile_commands::CommandPlace {
        super::super::profile_commands::CommandPlace {
            private: true,
            dm_recipient,
            base_access: true,
            send_messages: true,
            me: 1,
            ..super::super::profile_commands::CommandPlace::default()
        }
    }

    #[test]
    fn user_and_guild_indexes_merge_dedupe_and_order_sections_per_264322() {
        let guild_idx = json!({
            "applications": [
                {"id": "20", "name": "Zebra Guild", "bot_id": "200"},
                {"id": "10", "name": "Shared App (Guild)", "bot_id": "100"}
            ],
            "application_commands": [
                {"id": "201", "application_id": "20", "type": 1, "name": "bark", "description": "guild only", "contexts": [0]},
                {"id": "101", "application_id": "10", "type": 1, "name": "shared", "description": "from guild", "contexts": [0, 1, 2], "integration_types": [0, 1]},
                {"id": "102", "application_id": "10", "type": 1, "name": "guild-extra", "description": "only in guild index", "contexts": [0], "integration_types": [0]}
            ]
        });
        let user_idx = json!({
            "applications": [
                {"id": "30", "name": "Alpha User", "bot_id": "300"},
                {"id": "10", "name": "Shared App (User)", "bot_id": "100"}
            ],
            "application_commands": [
                {"id": "301", "application_id": "30", "type": 1, "name": "translate", "description": "user app", "contexts": [0, 1, 2], "integration_types": [1]},
                {"id": "101", "application_id": "10", "type": 1, "name": "shared", "description": "from user", "contexts": [0, 1, 2], "integration_types": [0, 1]}
            ]
        });
        let place = guild_place(true, true, 0);

        // Guild only
        let guild_only = merged_chat_commands(None, Some(&guild_idx), &place, Some(1));
        assert_eq!(names(&guild_only), ["guild-extra", "shared", "bark"]);

        // User only
        let user_only = merged_chat_commands(Some(&user_idx), None, &place, Some(1));
        assert_eq!(names(&user_only), ["translate", "shared"]);

        // Both: user descriptor and user command win on duplicate id "101", guild-only "102" is kept,
        // sections are ordered alphabetically by app name (Alpha User, Shared App (User), Zebra Guild).
        let both = merged_chat_commands(Some(&user_idx), Some(&guild_idx), &place, Some(1));
        assert_eq!(
            names(&both),
            ["translate", "guild-extra", "shared", "bark"]
        );
        let shared = both.iter().find(|c| c.id == "101").unwrap();
        assert_eq!(shared.description, "from user");
        assert_eq!(shared.app_name, "Shared App (User)");
        let extra = both.iter().find(|c| c.id == "102").unwrap();
        assert_eq!(extra.app_name, "Shared App (User)");
        assert_eq!(both.iter().filter(|c| c.id == "101").count(), 1);

        // `matching` keeps app sections alphabetical with Built-In last.
        let mut with_builtins = both;
        with_builtins.extend(built_in_commands(CommandScope {
            in_guild: true,
            ..CommandScope::default()
        }));
        let sorted = matching(&with_builtins, "");
        assert_eq!(sorted[0].app_name, "Alpha User");
        assert_eq!(sorted[1].app_name, "Shared App (User)");
        assert_eq!(sorted[3].app_name, "Zebra Guild");
        assert_eq!(sorted.last().unwrap().app_id, BUILT_IN_APP);
    }

    #[test]
    fn context_and_permission_filtering_handle_dm_group_dm_and_missing_guild_perms() {
        let user_idx = json!({
            "applications": [
                {"id": "10", "name": "Everywhere", "bot_id": "100"},
                {"id": "11", "name": "OtherBot", "bot_id": "110"}
            ],
            "application_commands": [
                {"id": "1", "application_id": "10", "type": 1, "name": "all", "contexts": [0, 1, 2], "integration_types": [1]},
                {"id": "2", "application_id": "10", "type": 1, "name": "guild-only", "contexts": [0], "integration_types": [1]},
                {"id": "3", "application_id": "10", "type": 1, "name": "bot-dm-only", "contexts": [1], "integration_types": [1]},
                {"id": "4", "application_id": "10", "type": 1, "name": "private-only", "contexts": [2], "integration_types": [1]},
                {"id": "5", "application_id": "10", "type": 1, "name": "legacy-dm"},
                {"id": "6", "application_id": "10", "type": 1, "name": "legacy-no-dm", "dm_permission": false},
                {"id": "7", "application_id": "11", "type": 1, "name": "other-bot-dm", "contexts": [1], "integration_types": [1]},
                {"id": "8", "application_id": "10", "type": 3, "name": "Save Msg", "contexts": [0, 2], "integration_types": [1]}
            ]
        });
        let guild_idx = json!({
            "applications": [
                {"id": "20", "name": "ServerBot", "bot_id": "200"},
                {"id": "10", "name": "Everywhere", "bot_id": "100"}
            ],
            "application_commands": [
                {"id": "201", "application_id": "20", "type": 1, "name": "mod", "contexts": [0], "integration_types": [0]},
                {"id": "102", "application_id": "10", "type": 1, "name": "server-sub", "contexts": [0], "integration_types": [0]}
            ]
        });

        // Guild WITHOUT USE_APPLICATION_COMMANDS (base_access = false) and WITHOUT USE_EXTERNAL_APPS:
        // guild-installed commands (and legacy commands without `integration_types` on a guild-installed app)
        // are excluded, while user-installed commands (`integration_types` containing 1) with context 0 still show.
        let no_perm_guild = guild_place(false, false, 0);
        let cmds = merged_chat_commands(Some(&user_idx), Some(&guild_idx), &no_perm_guild, Some(1));
        assert_eq!(names(&cmds), ["all", "guild-only"]);

        // Guild WITH base_access + send_messages, still WITHOUT USE_EXTERNAL_APPS (bit 50 clear):
        // both user-installed and guild-installed commands with context 0 show.
        let normal_guild = guild_place(true, true, USE_APPLICATION_COMMANDS);
        let cmds = merged_chat_commands(Some(&user_idx), Some(&guild_idx), &normal_guild, Some(1));
        assert_eq!(
            names(&cmds),
            ["all", "guild-only", "legacy-dm", "legacy-no-dm", "server-sub", "mod"]
        );

        // 1-on-1 DM with bot 100 (BOT_DM for app 10, PRIVATE_CHANNEL for app 11):
        let bot_dm = private_place(Some(100));
        let cmds = merged_chat_commands(Some(&user_idx), None, &bot_dm, Some(1));
        assert_eq!(names(&cmds), ["all", "bot-dm-only", "legacy-dm"]);

        // 1-on-1 DM with a human (recipient 999 -> PRIVATE_CHANNEL for every app):
        let human_dm = private_place(Some(999));
        let cmds = merged_chat_commands(Some(&user_idx), None, &human_dm, Some(1));
        assert_eq!(names(&cmds), ["all", "private-only"]);

        // Group DM (dm_recipient = None -> PRIVATE_CHANNEL for every app):
        let group_dm = private_place(None);
        let cmds = merged_chat_commands(Some(&user_idx), None, &group_dm, Some(1));
        assert_eq!(names(&cmds), ["all", "private-only"]);

        // Message context command (type 3) from user index shows in guild & group DM, not bot DM (contexts [0, 2]).
        let msg_in_group = super::super::profile_commands::merged_index_commands(
            Some(&user_idx),
            None,
            &group_dm,
            3,
        );
        assert_eq!(msg_in_group.len(), 1);
        assert_eq!(msg_in_group[0].0["name"], "Save Msg");
        let msg_in_bot_dm = super::super::profile_commands::merged_index_commands(
            Some(&user_idx),
            None,
            &bot_dm,
            3,
        );
        assert!(msg_in_bot_dm.is_empty());
    }

    #[test]
    fn user_installed_command_interaction_payload_matches_545152_and_870801() {
        let user_idx = json!({
            "applications": [{"id": "77", "name": "UserTool", "icon": "ic"}],
            "application_commands": [{
                "id": "88",
                "application_id": "77",
                "version": "999",
                "type": 1,
                "name": "quote",
                "description": "Quote text",
                "contexts": [0, 1, 2],
                "integration_types": [1],
                "options": [{"type": 3, "name": "text", "description": "t", "required": true}]
            }]
        });
        let cmds = merged_chat_commands(Some(&user_idx), None, &guild_place(false, false, 0), Some(1));
        assert_eq!(cmds.len(), 1);
        let cmd = &cmds[0];
        let filled = vec![Filled {
            opt: cmd.options[0].clone(),
            value: json!("hello"),
            shown: "hello".to_owned(),
        }];

        // Invoked in a guild: top-level guild_id is the current guild, data.guild_id is omitted
        // (global user-installed command), application_command keeps integration_types & contexts,
        // and no authorizing_integration_owners is sent by the client.
        let in_guild = interaction_body(cmd, &filled, Some(100), 200, "sess", "n1");
        assert_eq!(in_guild["type"], 2);
        assert_eq!(in_guild["application_id"], "77");
        assert_eq!(in_guild["guild_id"], "100");
        assert_eq!(in_guild["channel_id"], "200");
        assert!(in_guild.get("authorizing_integration_owners").is_none());
        assert!(in_guild["data"].get("guild_id").is_none());
        assert_eq!(in_guild["data"]["id"], "88");
        assert_eq!(in_guild["data"]["version"], "999");
        assert_eq!(in_guild["data"]["application_command"]["integration_types"], json!([1]));
        assert_eq!(in_guild["data"]["application_command"]["contexts"], json!([0, 1, 2]));

        // Invoked in a DM or group DM: both top-level guild_id and data.guild_id are omitted.
        let in_dm = interaction_body(cmd, &filled, None, 300, "sess", "n2");
        assert!(in_dm.get("guild_id").is_none());
        assert!(in_dm["data"].get("guild_id").is_none());
        assert_eq!(in_dm["channel_id"], "300");

        let ac_dm = autocomplete_body(cmd, vec![], None, 300, "sess", "n3");
        assert!(ac_dm.get("guild_id").is_none());
        assert!(ac_dm["data"].get("guild_id").is_none());
        assert_eq!(ac_dm["data"]["application_command"]["integration_types"], json!([1]));
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::{RequestQueue, Update, request_channel};
    use gpui::VisualTestContext;

    const ME: u64 = 1;
    const GUILD: u64 = 100;
    const GUILD_CH: u64 = 200;
    const NO_PERM_CH: u64 = 201;
    const HUMAN: u64 = 300;
    const HUMAN_DM: u64 = 400;
    const GROUP_DM: u64 = 401;
    const BOT: u64 = 500;
    const BOT_DM: u64 = 402;

    pub(super) fn run_on_big_stack(f: impl FnOnce(&mut gpui::TestAppContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || f(&mut gpui::TestAppContext::single()))
            .unwrap()
            .join()
            .unwrap();
    }

    pub(super) fn setup(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, rx) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        let normal_perms = permissions::VIEW_CHANNEL
            | permissions::SEND_MESSAGES
            | USE_APPLICATION_COMMANDS;
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "grace"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"id": GUILD.to_string(), "name": "Test"},
                        "roles": [{
                            "id": GUILD.to_string(),
                            "name": "@everyone",
                            "permissions": normal_perms.to_string(),
                            "position": 0
                        }],
                        "members": [{"user": {"id": ME.to_string(), "username": "grace"}, "roles": []}],
                        "channels": [
                            {"id": GUILD_CH.to_string(), "type": 0, "name": "general", "position": 0},
                            {
                                "id": NO_PERM_CH.to_string(),
                                "type": 0,
                                "name": "readonly",
                                "position": 1,
                                "permission_overwrites": [{
                                    "id": GUILD.to_string(),
                                    "type": 0,
                                    "allow": "0",
                                    "deny": (permissions::SEND_MESSAGES | USE_APPLICATION_COMMANDS).to_string()
                                }]
                            }
                        ]
                    }],
                    "users": [
                        {"id": HUMAN.to_string(), "username": "alice", "bot": false},
                        {"id": "301", "username": "bob", "bot": false},
                        {"id": BOT.to_string(), "username": "HelperBot", "bot": true}
                    ],
                    "private_channels": [
                        {
                            "id": HUMAN_DM.to_string(),
                            "type": 1,
                            "recipient_ids": [HUMAN.to_string()]
                        },
                        {
                            "id": GROUP_DM.to_string(),
                            "type": 3,
                            "recipient_ids": [HUMAN.to_string(), "301"]
                        },
                        {
                            "id": BOT_DM.to_string(),
                            "type": 1,
                            "recipient_ids": [BOT.to_string()]
                        }
                    ]
                }),
            );
            root.guild = Some(GUILD);
            root.channel = Some(GUILD_CH);
            cx.notify();
        });
        cx.run_until_parked();
        (root, rx, cx)
    }

    /// Three applications with three commands each, named `alpha-0` to `gamma-2`.
    fn rail_index() -> Value {
        let apps = ["Alpha", "Beta", "Gamma"];
        let applications: Vec<Value> = apps
            .iter()
            .enumerate()
            .map(|(at, name)| json!({"id": (700 + at).to_string(), "name": name}))
            .collect();
        let commands: Vec<Value> = (0..9)
            .map(|n| {
                json!({
                    "id": (800 + n).to_string(),
                    "application_id": (700 + n / 3).to_string(),
                    "version": "1",
                    "type": 1,
                    "name": format!("{}-{}", apps[n / 3].to_lowercase(), n % 3),
                    "description": "Does a thing",
                    "contexts": [0],
                    "integration_types": [0]
                })
            })
            .collect();
        json!({"applications": applications, "application_commands": commands})
    }

    /// Types `/` in #general, delivers `index` as the server's command index and draws the list.
    fn open_slash(root: &Entity<Root>, index: Value, cx: &mut VisualTestContext) {
        root.update_in(cx, |root, window, cx| {
            window.focus(&root.composer.read(cx).focus_handle(cx), cx);
            root.composer.update(cx, |ed, cx| {
                ed.set_text("/");
                cx.notify();
            });
            root.refresh_autocomplete(true, cx);
            root.update(
                Update::Fetched {
                    key: format!("command-index:guild:{GUILD}"),
                    body: index,
                },
                cx,
            );
        });
        cx.run_until_parked();
    }

    pub(super) fn press_key(
        root: &Entity<Root>,
        key: &'static str,
        cx: &mut VisualTestContext,
    ) {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        root.update_in(cx, |root, window, cx| {
            root.slash_key(&keystroke, window, cx);
        });
        cx.run_until_parked();
    }

    fn shown_names(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<String> {
        root.read_with(cx, |root, _| {
            let list = root.slash.list.as_ref().expect("the list is open");
            list.shown()
                .map(|(_, command)| command.name.clone())
                .collect()
        })
    }

    /// Module 255397 `j`: an icon filters the list to its application and goes to the top, the highlighted number
    /// stays, the editor keeps the focus; the same icon again lists everything.
    #[test]
    fn a_rail_icon_filters_the_list_to_its_application_and_pressed_again_lists_all() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            let all = shown_names(&root, cx);
            assert_eq!(all[..9], ["alpha-0", "alpha-1", "alpha-2", "beta-0", "beta-1", "beta-2", "gamma-0", "gamma-1", "gamma-2"]);
            root.update(cx, |root, cx| {
                let list = root.slash.list.as_mut().unwrap();
                list.selected = 2;
                list.scroll.set_offset(gpui::point(px(0.), px(-100.)));
                root.redraw_composer(cx);
            });
            cx.run_until_parked();

            let beta = cx.debug_bounds("slash-rail-1").expect("the rail draws Beta's icon");
            cx.simulate_click(beta.center(), gpui::Modifiers::none());
            assert_eq!(shown_names(&root, cx), ["beta-0", "beta-1", "beta-2"]);
            root.update_in(cx, |root, window, cx| {
                let list = root.slash.list.as_ref().unwrap();
                assert_eq!(list.filter.as_deref(), Some("701"));
                assert_eq!(list.scroll.offset().y, px(0.));
                assert_eq!(list.selected, 2);
                assert!(root.composer.read(cx).focus_handle(cx).is_focused(window));
            });

            let beta = cx.debug_bounds("slash-rail-1").unwrap();
            cx.simulate_click(beta.center(), gpui::Modifiers::none());
            assert_eq!(shown_names(&root, cx), all);
            root.read_with(cx, |root, _| {
                assert_eq!(root.slash.list.as_ref().unwrap().filter, None);
            });

            // Enter takes the highlighted row among the shown ones.
            let beta = cx.debug_bounds("slash-rail-1").unwrap();
            cx.simulate_click(beta.center(), gpui::Modifiers::none());
            press_key(&root, "enter", cx);
            root.read_with(cx, |root, _| {
                let pending = root.slash.pending.as_ref().map(|p| p.cmd.name.as_str());
                assert_eq!(pending, Some("beta-2"));
            });
        });
    }

    /// `onTabOrEnter` and `onMoveSelection` with a highlighted number past the filtered rows: Enter takes nothing and
    /// the list stays; the arrows move from the last row shown.
    #[test]
    fn a_highlight_past_the_filtered_rows_takes_nothing_and_the_arrows_come_back() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            root.update(cx, |root, cx| {
                root.slash.list.as_mut().unwrap().selected = 7;
                root.press_rail_section("700", cx);
            });
            press_key(&root, "enter", cx);
            root.read_with(cx, |root, _| {
                assert!(root.slash.pending.is_none());
                assert!(root.slash.list.is_some(), "the list stays open");
            });
            press_key(&root, "down", cx);
            root.read_with(cx, |root, _| assert_eq!(root.slash.list.as_ref().unwrap().selected, 0));
        });
    }

    /// The arrows bring the highlighted row into view: the scroller's children are the headers and the rows, so the
    /// row's child comes after one header per application before it.
    #[test]
    fn the_arrows_scroll_the_highlighted_row_into_view() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            // Up from the first row wraps to the last one, the end of the Built-In section.
            press_key(&root, "up", cx);
            let last = root.read_with(cx, |root, _| root.slash.list.as_ref().unwrap().selected);
            assert!(last >= 9);
            let selector: &'static str = Box::leak(format!("slash-row-{last}").into_boxed_str());
            let row = cx.debug_bounds(selector).expect("the last row is drawn");
            let scroller = cx.debug_bounds("slash-scroll").unwrap();
            assert!(
                row.top() >= scroller.top() && row.bottom() <= scroller.bottom(),
                "row {row:?} outside {scroller:?}"
            );
        });
    }

    /// Wheels the scroller drawn with `selector` `dy` pixels down.
    fn wheel(selector: &'static str, dy: f32, cx: &mut VisualTestContext) {
        let scroller = cx.debug_bounds(selector).expect("the scroller is drawn");
        cx.simulate_event(gpui::ScrollEvent {
            position: scroller.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-dy))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.run_until_parked();
    }

    /// The place in the rail of the icon drawn marked.
    fn marked_icon(cx: &mut VisualTestContext) -> Option<usize> {
        let marked = cx.debug_bounds("slash-rail-marked")?;
        (0..)
            .map_while(|section| {
                let selector: &'static str =
                    Box::leak(format!("slash-rail-{section}").into_boxed_str());
                cx.debug_bounds(selector)
            })
            .position(|icon| icon.contains(&marked.center()))
    }

    /// `Fk` of module 887695 with `scrollOffset: 20` over the measures of module 962125: Beta's section starts at
    /// 8 + 32 + 3 * 56 + 16 = 224, so it is the one in view from 204 px down. A filter marks its application.
    #[test]
    fn the_rail_marks_the_section_at_the_top_of_the_list_as_it_scrolls() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            // The list is laid out as the measures say: Beta's first row is under Alpha's section, its gap and
            // Beta's header.
            let scroller = cx.debug_bounds("slash-scroll").unwrap();
            let beta = cx.debug_bounds("slash-row-3").unwrap();
            let expected = LIST_TOP + 2. * HEADER_HEIGHT + 3. * ROW_HEIGHT + SECTION_GAP;
            assert_eq!(beta.top() - scroller.top(), px(expected));
            assert_eq!(marked_icon(cx), Some(0));
            wheel("slash-scroll", 203., cx);
            assert_eq!(marked_icon(cx), Some(0));
            wheel("slash-scroll", 1., cx);
            assert_eq!(marked_icon(cx), Some(1));

            // Gamma's filter takes the list back to its top: the section in view is worked out again, on the filtered
            // list. Cleared where the list already is, the list does not move and the index stays.
            root.update(cx, |root, cx| root.press_rail_section("702", cx));
            cx.run_until_parked();
            assert_eq!(marked_icon(cx), Some(2));
            root.update(cx, |root, cx| root.press_rail_section("702", cx));
            cx.run_until_parked();
            assert_eq!(marked_icon(cx), Some(2));
            wheel("slash-scroll", 1., cx);
            assert_eq!(marked_icon(cx), Some(0));
        });
    }

    /// `Fk` checks the section's place among the sections shown against the stored place among all of them: with the
    /// first section in view the stored place is 0, and a filter's one section is also at 0, so Gamma's filter leaves
    /// it. Cleared where the list already is, the rail marks the first section again.
    #[test]
    fn a_filter_pressed_from_the_first_section_leaves_the_first_section_marked_once_cleared() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            wheel("slash-scroll", 10., cx);
            assert_eq!(marked_icon(cx), Some(0));
            root.update(cx, |root, cx| root.press_rail_section("702", cx));
            cx.run_until_parked();
            assert_eq!(marked_icon(cx), Some(2));
            root.update(cx, |root, cx| root.press_rail_section("702", cx));
            cx.run_until_parked();
            assert_eq!(marked_icon(cx), Some(0));
        });
    }

    /// The arrows move the list while it is laid out; the rail marks the section then in view on the next frame.
    #[test]
    fn the_rail_marks_where_the_arrows_moved_the_list() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            // The frames the opening asked for run first, so the one after the press is the frame it asked for. Its
            // entrance takes every frame of the display for as long as it lasts.
            let settled = (0..200).any(|_| {
                let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
                cx.run_until_parked();
                if ran > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                ran == 0
            });
            assert!(settled, "the opening's frames come to an end");
            press_key(&root, "up", cx);
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            let in_view = root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().unwrap();
                assert!(list.scroll.offset().y < px(0.), "the list moved to its last row");
                let in_view = list.section_in_view().unwrap().to_owned();
                let mut sections: Vec<&str> = list.commands.iter().map(group_key).collect();
                sections.dedup();
                sections.iter().position(|app| *app == in_view)
            });
            assert_ne!(in_view, Some(0));
            assert_eq!(marked_icon(cx), in_view);
        });
    }

    /// Module 255397's rail puts each icon in a tooltip with its application's name, to the right, opened as the
    /// pointer comes onto it.
    #[test]
    fn a_rail_icon_under_the_pointer_shows_its_application_name() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            let beta = cx.debug_bounds("slash-rail-1").unwrap();
            cx.simulate_mouse_move(beta.center(), None, gpui::Modifiers::default());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                let tip = root.tip.as_ref().expect("a tooltip is open");
                assert_eq!(tip.key(), "slash-rail-tip-701");
                assert_eq!(tip.text(), Some("Beta"));
            });
        });
    }

    #[test]
    fn closing_the_list_closes_the_rail_tooltip() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            let beta = cx.debug_bounds("slash-rail-1").unwrap();
            cx.simulate_mouse_move(beta.center(), None, gpui::Modifiers::default());
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| root.tip.is_some()));
            press_key(&root, "escape", cx);
            assert!(
                root.read_with(cx, |root, _| root.tip.is_none()),
                "the tooltip of an icon no longer drawn stays"
            );
        });
    }

    #[test]
    fn a_press_for_an_application_gone_from_the_list_sets_no_filter_and_the_arrows_still_move() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            root.update(cx, |root, cx| root.press_rail_section("999", cx));
            assert!(root.read_with(cx, |root, _| root.slash.list.as_ref().unwrap().filter.is_none()));
            root.update(cx, |root, _| {
                root.slash.list.as_mut().unwrap().filter = Some("999".to_owned());
            });
            press_key(&root, "down", cx);
            assert!(root.read_with(cx, |root, _| root.slash.list.as_ref().unwrap().filter.is_none()));
        });
    }

    /// `count` applications with one command each, named `app-00` and on.
    fn many_apps_index(count: usize) -> Value {
        let applications: Vec<Value> = (0..count)
            .map(|n| json!({"id": (700 + n).to_string(), "name": format!("App {n:02}")}))
            .collect();
        let commands: Vec<Value> = (0..count)
            .map(|n| {
                json!({
                    "id": (800 + n).to_string(),
                    "application_id": (700 + n).to_string(),
                    "version": "1",
                    "type": 1,
                    "name": format!("app-{n:02}"),
                    "description": "Does a thing",
                    "contexts": [0],
                    "integration_types": [0]
                })
            })
            .collect();
        json!({"applications": applications, "application_commands": commands})
    }

    /// A mouse wheel glides the list (the smooth wheel layer). The rail glides after the sections that come into
    /// view, 9 onwards here, and leaves the list's glide going: the list ends where the wheel sent it, 800 px and
    /// then 9 lines of 100 / 3 px.
    #[test]
    fn the_rail_following_a_wheeled_list_leaves_its_glide_going() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            crate::ui::motion::force_reduced(Some(false));
            open_slash(&root, many_apps_index(16), cx);
            wheel("slash-scroll", 800., cx);
            let list = cx.debug_bounds("slash-scroll").unwrap();
            cx.simulate_mouse_move(list.center(), None, gpui::Modifiers::default());
            cx.simulate_event(gpui::ScrollEvent {
                position: list.center(),
                delta: gpui::ScrollDelta::Lines(gpui::point(0., -9.)),
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
            let offsets = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    let list = root.slash.list.as_ref().unwrap();
                    (list.scroll.offset().y, list.rail.offset().y)
                })
            };
            for _ in 0..2000 {
                if offsets(cx).0 <= px(-1099.5) {
                    break;
                }
                cx.update(|window, cx| window.simulate_next_frame(cx));
                cx.run_until_parked();
            }
            let (list, rail) = offsets(cx);
            assert!(rail < px(0.), "the rail follows the list");
            assert!((list + px(1100.)).abs() < px(0.5), "the list stopped at {list:?}");
        });
    }

    /// Module 318845's list scrolls the rail when its icons do not fit.
    #[test]
    fn a_rail_with_more_applications_than_fit_scrolls() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, many_apps_index(12), cx);
            wheel("slash-rail-scroll", 100., cx);
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().unwrap();
                assert_eq!(list.rail.offset().y, px(-100.));
            });
        });
    }

    /// Module 318845 follows a new section in view: wheeled to its end, the list shows the built-ins, the 13th
    /// section, and the rail glides (module 354730's spring) to their row, 16 + 11 * 40 + 48 = 504 to 544 px, with
    /// `getScrollOffsetForIndex` 8 px under it: 544 + 8 - 420 = 132 px down.
    #[test]
    fn the_rail_follows_the_section_in_view() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            crate::ui::motion::freeze(Some(1000.));
            open_slash(&root, many_apps_index(12), cx);
            wheel("slash-scroll", 5000., cx);
            let rail = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.slash.list.as_ref().unwrap().rail.offset().y)
            };
            assert_eq!(rail(cx), px(0.), "the glide starts on the next frame");
            crate::ui::motion::freeze(Some(1100.));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            let gliding = rail(cx);
            assert!(gliding < px(0.) && gliding > px(-132.), "{gliding:?} is on the way");
            crate::ui::motion::freeze(Some(3000.));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            assert_eq!(rail(cx), px(-132.));
            let built_ins = cx.debug_bounds("slash-rail-12").expect("the built-ins' icon");
            let view = cx.debug_bounds("slash-rail-scroll").unwrap();
            assert!(built_ins.top() >= view.top() && built_ins.bottom() <= view.bottom());
        });
    }

    /// Each section's icon is there from the start: the built-ins' slash box (module 834968), 24 px in 4 px of the
    /// rail's 32 px item, and for an application without an icon the default picture (asset 532406 of module
    /// 486020), asked for as the list opens.
    #[test]
    fn the_built_ins_show_their_box_and_applications_without_an_icon_the_default_one() {
        run_on_big_stack(|cx| {
            let (root, mut rx, cx) = setup(cx);
            open_slash(&root, rail_index(), cx);
            let item = cx.debug_bounds("slash-rail-3").expect("the built-ins' item");
            let slash_box = cx.debug_bounds("slash-rail-built-in").expect("their box");
            assert_eq!(slash_box.size, gpui::size(px(24.), px(24.)));
            assert_eq!(slash_box.origin, item.origin + gpui::point(px(4.), px(4.)));
            let mut asked = Vec::new();
            while let Some(request) = rx.try_recv() {
                if let Request::Image { url, .. } = request {
                    asked.push(url);
                }
            }
            let default = format!("{}/assets/{DEFAULT_APP_ICON}", dc_proto::pin::WEBAPP_ORIGIN);
            assert!(asked.contains(&default), "{asked:?}");
        });
    }

    fn drain_command_index_fetches(rx: &mut RequestQueue) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Some(req) = rx.try_recv() {
            if let Request::Fetch { key, route } = req
                && key.starts_with("command-index:")
            {
                out.push((key, route));
            }
        }
        out
    }

    #[test]
    fn user_installed_index_fetches_once_refreshes_open_slash_and_invalidates_on_events() {
        run_on_big_stack(|cx| {
            let (root, mut rx, cx) = setup(cx);
            let _ = drain_command_index_fetches(&mut rx);

            // 1) Typing `/`, `/t`, `/` in a guild fetches both guild index and `/users/@me/application-command-index` once.
            root.update(cx, |root, cx| {
                root.composer.update(cx, |ed, cx| {
                    ed.set_text("/");
                    cx.notify();
                });
                root.refresh_autocomplete(true, cx);
                root.composer.update(cx, |ed, cx| {
                    ed.set_text("/t");
                    cx.notify();
                });
                root.refresh_autocomplete(true, cx);
                root.composer.update(cx, |ed, cx| {
                    ed.set_text("/");
                    cx.notify();
                });
                root.refresh_autocomplete(true, cx);
            });
            cx.run_until_parked();
            let fetches = drain_command_index_fetches(&mut rx);
            assert_eq!(
                fetches,
                vec![
                    (
                        super::super::profile_commands::USER_INDEX_KEY.to_owned(),
                        "/users/@me/application-command-index".to_owned(),
                    ),
                    (
                        format!("command-index:guild:{GUILD}"),
                        format!("/guilds/{GUILD}/application-command-index"),
                    ),
                ]
            );

            // 2) Delivering the user index while `/` is open immediately updates `slash.list` and Apps submenu.
            let user_index = json!({
                "applications": [{"id": "77", "name": "MyUserApp", "bot_id": "770"}],
                "application_commands": [
                    {"id": "88", "application_id": "77", "version": "1", "type": 1, "name": "translate", "description": "Translate text", "contexts": [0, 1, 2], "integration_types": [1]},
                    {"id": "89", "application_id": "77", "version": "1", "type": 2, "name": "Inspect User", "contexts": [0, 2], "integration_types": [1]},
                    {"id": "90", "application_id": "77", "version": "1", "type": 3, "name": "Bookmark Msg", "contexts": [0, 2], "integration_types": [1]}
                ]
            });
            let guild_index = json!({
                "applications": [{"id": "55", "name": "ServerApp", "bot_id": "550"}],
                "application_commands": [
                    {"id": "66", "application_id": "55", "version": "1", "type": 1, "name": "servercmd", "description": "Guild cmd", "contexts": [0], "integration_types": [0]}
                ]
            });
            root.update(cx, |root, cx| {
                root.update(
                    Update::Fetched {
                        key: super::super::profile_commands::USER_INDEX_KEY.to_owned(),
                        body: user_index.clone(),
                    },
                    cx,
                );
                root.update(
                    Update::Fetched {
                        key: format!("command-index:guild:{GUILD}"),
                        body: guild_index,
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().expect("slash list stays open");
                let app_names: Vec<&str> = list
                    .commands
                    .iter()
                    .filter(|c| c.built_in.is_none())
                    .map(|c| c.name.as_str())
                    .collect();
                assert_eq!(app_names, vec!["translate", "servercmd"]);
                assert_eq!(root.user_commands().len(), 1);
                assert_eq!(root.user_commands()[0].0["name"], "Inspect User");
            });

            // 3) Switching to a guild channel without USE_APPLICATION_COMMANDS keeps user app, hides guild app.
            root.update(cx, |root, cx| {
                root.channel = Some(NO_PERM_CH);
                root.drafts_frame(cx);
                root.composer.update(cx, |ed, cx| {
                    ed.set_text("/");
                    cx.notify();
                });
                root.refresh_autocomplete(true, cx);
            });
            cx.run_until_parked();
            assert!(drain_command_index_fetches(&mut rx).is_empty());
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().expect("slash list opens in readonly channel");
                let app_names: Vec<&str> = list
                    .commands
                    .iter()
                    .filter(|c| c.built_in.is_none())
                    .map(|c| c.name.as_str())
                    .collect();
                assert_eq!(app_names, vec!["translate"]);
            });

            // 4) Switching to a human DM or group DM does NOT fetch `/channels/{id}/application-command-index`,
            //    does NOT re-fetch user index, and shows the user-installed app in `/`.
            for ch in [HUMAN_DM, GROUP_DM] {
                root.update(cx, |root, cx| {
                    root.guild = None;
                    root.channel = Some(ch);
                    root.drafts_frame(cx);
                    root.composer.update(cx, |ed, cx| {
                        ed.set_text("/");
                        cx.notify();
                    });
                    root.refresh_autocomplete(true, cx);
                });
                cx.run_until_parked();
                assert!(drain_command_index_fetches(&mut rx).is_empty());
                root.read_with(cx, |root, _| {
                    let list = root.slash.list.as_ref().expect("slash list opens in DM/group DM");
                    let app_names: Vec<&str> = list
                        .commands
                        .iter()
                        .filter(|c| c.built_in.is_none())
                        .map(|c| c.name.as_str())
                        .collect();
                    assert_eq!(app_names, vec!["translate"]);
                });
            }

            // 5) Switching to a 1-on-1 bot DM fetches `/channels/{BOT_DM}/application-command-index` (not user index again).
            root.update(cx, |root, cx| {
                root.guild = None;
                root.channel = Some(BOT_DM);
                root.drafts_frame(cx);
                root.composer.update(cx, |ed, cx| {
                    ed.set_text("/");
                    cx.notify();
                });
                root.refresh_autocomplete(true, cx);
            });
            cx.run_until_parked();
            assert_eq!(
                drain_command_index_fetches(&mut rx),
                vec![(
                    format!("command-index:channel:{BOT_DM}"),
                    format!("/channels/{BOT_DM}/application-command-index"),
                )]
            );

            // 6) `USER_APPLICATION_UPDATE` and `USER_APPLICATION_REMOVE` invalidate and refetch when `/` is open.
            for event in ["USER_APPLICATION_UPDATE", "USER_APPLICATION_REMOVE"] {
                root.update(cx, |root, cx| {
                    root.update(
                        Update::Dispatch {
                            name: event.to_owned(),
                            data: json!({"application_id": "77"}),
                        },
                        cx,
                    );
                });
                cx.run_until_parked();
                assert_eq!(
                    drain_command_index_fetches(&mut rx),
                    vec![(
                        super::super::profile_commands::USER_INDEX_KEY.to_owned(),
                        "/users/@me/application-command-index".to_owned(),
                    )]
                );
                root.update(cx, |root, cx| {
                    root.update(
                        Update::Fetched {
                            key: super::super::profile_commands::USER_INDEX_KEY.to_owned(),
                            body: user_index.clone(),
                        },
                        cx,
                    );
                });
                cx.run_until_parked();
            }

            // 7) Bad-version interaction failure invalidates the user index (`964363` `wy` + `264322`).
            root.update(cx, |root, cx| {
                root.invalidate_command_index(Some(GUILD), Some(GUILD_CH), Some("77"));
                assert!(root.user_command_index_value().is_none());
                root.request_user_command_index();
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(
                drain_command_index_fetches(&mut rx),
                vec![(
                    super::super::profile_commands::USER_INDEX_KEY.to_owned(),
                    "/users/@me/application-command-index".to_owned(),
                )]
            );
        });
    }

    /// Four applications whose command names hold "down" in different ways (#302).
    fn down_index() -> Value {
        let apps = [
            ("701", "Saver"),
            ("702", "Sentinel"),
            ("703", "Arcade"),
            ("704", "Notes"),
        ];
        let commands = [
            ("801", "701", "download"),
            ("802", "701", "upload"),
            ("803", "702", "lockdown"),
            ("804", "702", "unlockdown"),
            ("805", "702", "slowmode"),
            ("806", "703", "cooldowns"),
            ("807", "703", "daily"),
            ("808", "704", "countdown"),
        ];
        json!({
            "applications": apps.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            "application_commands": commands.iter().map(|(id, app, name)| json!({
                "id": id, "application_id": app, "version": "1", "type": 1, "name": name,
                "description": "Does a thing", "contexts": [0], "integration_types": [0],
            })).collect::<Vec<_>>(),
        })
    }

    /// Settings-proto 2 holding `applicationCommandFrecency` (field 7, module 803805): each key with as many uses as
    /// given, an hour apart, the newest now.
    fn frecency_settings(entries: &[(&str, u64)]) -> Value {
        use base64::Engine as _;
        fn varint(mut value: u64, out: &mut Vec<u8>) {
            while value >= 0x80 {
                out.push(value as u8 | 0x80);
                value >>= 7;
            }
            out.push(value as u8);
        }
        fn field(number: u64, payload: &[u8], out: &mut Vec<u8>) {
            varint(number << 3 | 2, out);
            varint(payload.len() as u64, out);
            out.extend_from_slice(payload);
        }
        let now = super::super::elapsed::now_ms();
        let mut map = Vec::new();
        for (key, uses) in entries {
            let mut times = Vec::new();
            for n in 0..*uses {
                varint(now - n * 3_600_000, &mut times);
            }
            let mut item = Vec::new();
            varint(1 << 3, &mut item);
            varint(*uses, &mut item);
            field(2, &times, &mut item);
            let mut entry = Vec::new();
            field(1, key.as_bytes(), &mut entry);
            field(2, &item, &mut entry);
            field(1, &entry, &mut map);
        }
        let mut settings = Vec::new();
        field(7, &map, &mut settings);
        json!({"settings": base64::engine::general_purpose::STANDARD.encode(settings)})
    }

    fn deliver_frecency(root: &Entity<Root>, entries: &[(&str, u64)], cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            root.update(
                Update::Fetched {
                    key: super::super::actions::FRECENCY_KEY.to_owned(),
                    body: frecency_settings(entries),
                },
                cx,
            );
        });
        cx.run_until_parked();
    }

    fn type_text(root: &Entity<Root>, text: &'static str, cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            root.composer.update(cx, |ed, cx| {
                ed.set_text(text);
                cx.notify();
            });
            root.refresh_autocomplete(true, cx);
        });
        cx.run_until_parked();
    }

    /// Module 621377 `eA`: an app's page lists its commands used last, then all of them, by popularity while any has a
    /// rank and by name when asked to.
    #[test]
    fn an_apps_page_has_its_recents_and_an_order_to_choose() {
        fn order(cx: &mut VisualTestContext, names: [&'static str; 3]) -> Vec<&'static str> {
            let mut at: Vec<(f32, &str)> = names
                .into_iter()
                .filter_map(|name| {
                    let id: &'static str =
                        Box::leak(format!("launcher-app-commands-{name}").into_boxed_str());
                    Some((f32::from(cx.debug_bounds(id)?.top()), name))
                })
                .collect();
            at.sort_by(|a, b| a.0.total_cmp(&b.0));
            at.into_iter().map(|(_, name)| name).collect()
        }
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            let names = ["lockdown", "slowmode", "unlockdown"];
            let mut index = down_index();
            for (command, rank) in [(3, 2), (4, 1)] {
                index["application_commands"][command]["global_popularity_rank"] = json!(rank);
            }
            root.update_in(cx, |root, window, cx| {
                root.fetched
                    .insert(format!("command-index:guild:{GUILD}"), index);
                root.fetched.insert(
                    super::super::launcher_home::COLLECTIONS_KEY.to_owned(),
                    json!([{"application_directory_collection_items": [
                        {"application": {"id": "702", "name": "Sentinel"}},
                    ]}]),
                );
                root.open_launcher(window, cx);
                root.open_launcher_app("702".to_owned(), cx);
            });
            cx.run_until_parked();
            assert_eq!(order(cx, names), ["slowmode", "unlockdown", "lockdown"]);
            assert!(cx.debug_bounds("launcher-app-recents-lockdown").is_none());

            // The other app's command is not this page's.
            deliver_frecency(&root, &[("803", 5), ("805", 2), ("801", 9)], cx);
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            let top = |cx: &mut VisualTestContext, id: &'static str| {
                f32::from(cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).top())
            };
            let recent = top(cx, "launcher-app-recents-lockdown");
            assert!(recent < top(cx, "launcher-app-recents-slowmode"));
            assert!(top(cx, "launcher-app-recents-slowmode") < top(cx, "launcher-app-sort"));
            assert!(cx.debug_bounds("launcher-app-recents-unlockdown").is_none());

            let sort = cx.debug_bounds("launcher-app-sort").unwrap().center();
            cx.simulate_click(sort, gpui::Modifiers::none());
            cx.run_until_parked();
            root.update_in(cx, |root, window, cx| {
                use super::super::context_menu::{Act, Target};
                assert_eq!(
                    root.context.open.as_ref().map(|menu| menu.target),
                    Some(Target::LauncherSort(None))
                );
                assert!(root.slash.launcher.is_some());
                root.close_context_menu(cx);
                root.run_context(
                    Act::SortLauncher { alphabetical: true },
                    Target::LauncherSort(None),
                    window,
                    cx,
                );
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(order(cx, names), names);
        });
    }

    /// #302 and module 131057: `/down` lists the command named by the prefix first, then the names that hold it, as one
    /// list under its title, without the rail.
    #[test]
    fn a_shared_name_keeps_the_picker_and_late_usage_ranks_both_apps() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            let mut index = down_index();
            index["application_commands"][2]["name"] = json!("download");
            open_slash(&root, index, cx);
            type_text(&root, "/download ", cx);
            assert_eq!(shown_names(&root, cx), ["download", "download"]);
            deliver_frecency(&root, &[("803", 5)], cx);
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().unwrap();
                assert_eq!(list.commands[0].app_id, "702");
                assert!(root.slash.pending.is_none());
            });
        });
    }

    #[test]
    fn down_lists_download_before_the_commands_that_hold_it() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, down_index(), cx);
            type_text(&root, "/down", cx);
            let shown = shown_names(&root, cx);
            assert_eq!(
                shown[..5],
                [
                    "download",
                    "cooldowns",
                    "countdown",
                    "lockdown",
                    "unlockdown"
                ]
            );
            assert!(
                cx.debug_bounds("slash-title").is_some(),
                "the list has its title"
            );
            assert!(
                cx.debug_bounds("slash-rail-0").is_none(),
                "a query's list has no rail"
            );
            assert!(
                cx.debug_bounds("slash-row-picture-0").is_some(),
                "each row shows its application's picture"
            );
            // Enter takes the first row.
            press_key(&root, "enter", cx);
            root.read_with(cx, |root, _| {
                let pending = root.slash.pending.as_ref().map(|p| p.cmd.name.as_str());
                assert_eq!(pending, Some("download"));
            });
        });
    }

    /// `P.sort` of module 264322: with the same score, the command with more recent uses comes first.
    #[test]
    fn with_the_same_score_the_more_used_command_comes_first() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            deliver_frecency(&root, &[("804", 3), ("803", 1)], cx);
            open_slash(&root, down_index(), cx);
            type_text(&root, "/down", cx);
            let shown = shown_names(&root, cx);
            assert_eq!(
                shown[..5],
                [
                    "download",
                    "unlockdown",
                    "lockdown",
                    "cooldowns",
                    "countdown"
                ]
            );
        });
    }

    /// `XC`: without a query, the five most used listed commands come first, each with its application's picture, and
    /// the rail starts with the clock.
    #[test]
    fn the_frequently_used_section_lists_the_five_most_used() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            deliver_frecency(
                &root,
                &[
                    ("801", 1),
                    ("802", 2),
                    ("803", 3),
                    ("804", 4),
                    ("806", 5),
                    ("807", 6),
                    ("999", 9),
                ],
                cx,
            );
            open_slash(&root, down_index(), cx);
            let shown = shown_names(&root, cx);
            assert_eq!(
                shown[..5],
                ["daily", "cooldowns", "unlockdown", "lockdown", "upload"]
            );
            assert_eq!(shown[5..8], ["cooldowns", "daily", "countdown"]);
            root.read_with(cx, |root, _| {
                assert_eq!(root.slash.list.as_ref().unwrap().frequent, 5);
            });
            assert!(
                cx.debug_bounds("slash-rail-frequent").is_some(),
                "the rail starts with the clock"
            );
            assert!(cx.debug_bounds("slash-row-picture-4").is_some());
            assert!(
                cx.debug_bounds("slash-row-picture-5").is_none(),
                "a row under its own application shows no picture"
            );
        });
    }

    /// Without any use there is no Frequently Used section.
    #[test]
    fn without_uses_there_is_no_frequently_used_section() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, down_index(), cx);
            root.read_with(cx, |root, _| {
                assert_eq!(root.slash.list.as_ref().unwrap().frequent, 0);
            });
            assert!(cx.debug_bounds("slash-rail-frequent").is_none());
            assert_eq!(shown_names(&root, cx)[0], "cooldowns");
        });
    }

    /// Module 255397's `j`: an application's icon filters to its own section, without the Frequently Used copies; the
    /// clock clears the filter.
    #[test]
    fn a_filter_leaves_out_the_frequently_used_rows_and_the_clock_clears_it() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            deliver_frecency(&root, &[("801", 2)], cx);
            open_slash(&root, down_index(), cx);
            assert_eq!(shown_names(&root, cx)[..2], ["download", "cooldowns"]);
            // The rail: the clock, Arcade, Notes, Saver, Sentinel, Built-In.
            let saver = cx
                .debug_bounds("slash-rail-3")
                .expect("the rail draws Saver's icon");
            cx.simulate_click(saver.center(), gpui::Modifiers::none());
            assert_eq!(shown_names(&root, cx), ["download", "upload"]);
            let clock = cx.debug_bounds("slash-rail-0").unwrap();
            cx.simulate_click(clock.center(), gpui::Modifiers::none());
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().unwrap();
                assert_eq!(list.filter, None);
                assert_eq!(list.scroll.offset().y, px(0.));
            });
            assert_eq!(shown_names(&root, cx)[..2], ["download", "cooldowns"]);
        });
    }

    /// Puts messages in #general, with their rows.
    fn show_messages(root: &Entity<Root>, messages: &[Value], cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            let messages = messages
                .iter()
                .map(|message| dc_state::Message::from_value(message).unwrap())
                .collect();
            root.stores.messages.insert(GUILD_CH, messages);
            root.rebuild_rows();
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn bump_index() -> Value {
        // Only members who manage the server may run it: `D3` of module 842209 does not look at that.
        json!({"applications": [{"id": "77", "name": "Bumper"}], "application_commands": [
            {"id": "3", "application_id": "77", "version": "1", "type": 1, "name": "bump", "description": "Bumps",
                "contexts": [0], "integration_types": [0], "default_member_permissions": "32"}
        ]})
    }

    /// Module 990474 `E` over a bot's message: its embed's mention is a link once the commands came, also after the
    /// server's commands changed, and only where the account may write and use commands.
    #[test]
    fn a_command_mention_in_an_embed_becomes_a_link_and_stays_one() {
        run_on_big_stack(|cx| {
            let (root, mut rx, cx) = setup(cx);
            let _ = drain_command_index_fetches(&mut rx);
            let usable = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.command_mention_usable("bump", 3))
            };
            let deliver = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.update(cx, |root, cx| {
                    let key = format!("command-index:guild:{GUILD}");
                    root.update(Update::Fetched { key, body: bump_index() }, cx);
                });
                cx.run_until_parked();
            };
            let asked = |rx: &mut RequestQueue| {
                drain_command_index_fetches(rx)
                    .iter()
                    .any(|(key, _)| *key == format!("command-index:guild:{GUILD}"))
            };
            show_messages(
                &root,
                &[json!({"id": "9", "channel_id": GUILD_CH.to_string(), "content": "",
                    "timestamp": "2026-12-24T00:00:00Z",
                    "author": {"id": BOT.to_string(), "username": "HelperBot", "bot": true},
                    "embeds": [{"type": "rich", "description": "Write </bump:3>"}]})],
                cx,
            );
            assert!(asked(&mut rx));
            assert!(!usable(&root, cx));
            deliver(&root, cx);
            assert!(usable(&root, cx));
            assert!(!root.read_with(cx, |root, _| root.command_mention_usable("bumper", 3)));

            root.update(cx, |root, cx| {
                root.update(
                    Update::Dispatch {
                        name: "GUILD_APPLICATION_COMMAND_INDEX_UPDATE".to_owned(),
                        data: json!({"guild_id": GUILD.to_string(), "version": "2"}),
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            assert!(asked(&mut rx), "the changed commands are asked for again");
            deliver(&root, cx);
            assert!(usable(&root, cx));

            root.update_in(cx, |root, window, cx| root.use_command_mention("bump", 3, window, cx));
            root.read_with(cx, |root, _| {
                let pending = root.slash.pending.as_ref().map(|pending| pending.cmd.name.as_str());
                assert_eq!(pending, Some("bump"));
            });
            root.update(cx, |root, _| root.channel = Some(NO_PERM_CH));
            assert!(!usable(&root, cx));
        });
    }

    /// Module 448368: the replied author's avatar and name open their menu on a right click and their profile on a
    /// click, and neither jumps to the message replied to (#320).
    #[test]
    fn the_author_in_a_reply_has_the_menu_and_the_profile_of_a_message_author() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            let said = json!({"id": "8", "channel_id": GUILD_CH.to_string(), "content": "original",
                "timestamp": "2026-12-24T00:00:00Z",
                "author": {"id": HUMAN.to_string(), "username": "alice"}});
            let reply = json!({"id": "9", "channel_id": GUILD_CH.to_string(), "type": 19, "content": "thanks",
                "timestamp": "2026-12-24T00:01:00Z", "author": {"id": "301", "username": "bob"},
                "message_reference": {"message_id": "8", "channel_id": GUILD_CH.to_string()},
                "referenced_message": said.clone()});
            show_messages(&root, &[said, reply], cx);
            for part in ["reply-avatar-9", "reply-name-9"] {
                let at = root.read_with(cx, |root, _| {
                    let anchors = root.tip_anchors.borrow();
                    anchors.get(part).expect("the reply is laid out").center()
                });
                cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
                cx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    let open = root.context.open.take().expect("a menu is open");
                    let user = super::super::context_menu::Target::User {
                        user: HUMAN,
                        guild: Some(GUILD),
                    };
                    assert_eq!(open.target, user, "{part}");
                    cx.notify();
                });
                cx.run_until_parked();
                cx.simulate_click(at, gpui::Modifiers::none());
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    let profile = root.profile.take().expect("a profile is open");
                    assert_eq!(profile.user, HUMAN, "{part}");
                    cx.notify();
                });
                cx.run_until_parked();
            }
        });
    }

    /// `APPLICATION_COMMAND_USED`: a command run is counted under module 26909's key and comes first in the list.
    #[test]
    fn a_command_run_is_counted_and_comes_first() {
        run_on_big_stack(|cx| {
            let (root, _rx, cx) = setup(cx);
            open_slash(&root, down_index(), cx);
            type_text(&root, "/shrug ", cx);
            press_key(&root, "enter", cx);
            root.read_with(cx, |root, _| {
                assert!(root.slash.pending.is_none(), "the command ran");
                let uses: Vec<(&str, u32)> = root
                    .slash
                    .uses
                    .iter()
                    .map(|(key, usage)| (key.as_str(), usage.total_uses))
                    .collect();
                assert_eq!(uses, [("-1", 1)]);
            });
            type_text(&root, "/", cx);
            root.read_with(cx, |root, _| {
                let list = root.slash.list.as_ref().unwrap();
                assert_eq!(list.frequent, 1);
                assert_eq!(list.commands[0].name, "shrug");
            });
        });
    }
}
