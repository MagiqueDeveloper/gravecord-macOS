//! Slash commands and the app launcher. The `/` list is fed by the application command index
//! (`/guilds/{id}/application-command-index`, `/channels/{id}/application-command-index`) and the built-in commands of
//! modules 12115 and 743361; a chosen command becomes chips in the composer and its options are filled one after the
//! other. App commands are sent as `POST /interactions` (type 2); built-ins run their own effect, as the official
//! `execute` functions do. Strings are from `design/snapshot/dumps/STRINGS/en-US.json`; rows and sizes from
//! `design/dom/channel/autocomplete-slash-darker-cozy.json` and `apps-launcher-darker-cozy.json`.

use std::collections::HashMap;

use super::{Root, avatar_source, color, editor_style, icon, status_dot_sized};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::{Channel, ChannelKind, Id, permissions};
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, MouseButton, ScrollHandle,
    Window, div, img, prelude::*, px, relative,
};
use serde_json::{Value, json};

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
const BUILT_IN_APP: &str = "-1";
/// Rows the list shows before it scrolls (`MAX_LIST_HEIGHT` 420 in the capture).
const LIST_HEIGHT: f32 = 420.;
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
            options: Vec::new(),
        }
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
        app_name: "Built-In".to_owned(),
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
        "How much of their recent message history to delete",
        true,
    );
    ban_days.choices = vec![
        hours("Don't Delete Any", 0),
        hours("Previous Hour", 3600),
        hours("Previous 6 Hours", 6 * 3600),
        hours("Previous 12 Hours", 12 * 3600),
        hours("Previous 24 Hours", 86400),
        hours("Previous 3 Days", 3 * 86400),
        hours("Previous 7 Days", 7 * 86400),
    ];
    let mut duration = Opt::new(
        "duration",
        INTEGER,
        "How long they should be timed out for",
        true,
    );
    duration.choices = vec![
        hours("60 secs", 60),
        hours("5 mins", 300),
        hours("10 mins", 600),
        hours("1 hour", 3600),
        hours("1 day", 86400),
        hours("1 week", 604800),
    ];
    let mut out = Vec::new();
    let mut add = |command: Cmd| out.push(command);
    if ctx.in_guild && ctx.can_ban {
        add(built_in(
            -12,
            "ban",
            Builtin::Ban,
            "Ban user",
            vec![
                Opt::new("user", USER, "The user to ban", true),
                ban_days,
                Opt::new("reason", STRING, "The reason for banning, if any", false),
            ],
        ));
    }
    add(built_in(
        -16,
        "gif",
        Builtin::Gif,
        "Search Animated GIFs on the Web",
        vec![Opt::new("query", STRING, "Search for a GIF", true)],
    ));
    if ctx.in_guild && ctx.can_kick {
        add(built_in(
            -11,
            "kick",
            Builtin::Kick,
            "Kick user",
            vec![
                Opt::new("user", USER, "The user to kick", true),
                Opt::new("reason", STRING, "The reason for kicking, if any", false),
            ],
        ));
    }
    if ctx.group_dm {
        add(built_in(
            -15,
            "leave",
            Builtin::Leave,
            "Leave group",
            vec![Opt::new(
                "silent",
                BOOLEAN,
                "Leave without notifying other members",
                false,
            )],
        ));
    }
    add(built_in(
        -5,
        "me",
        Builtin::Me,
        "Displays text with emphasis.",
        vec![message_option("Your message", true)],
    ));
    add(built_in(
        -14,
        "msg",
        Builtin::Msg,
        "Message user",
        vec![
            Opt::new("user", USER, "The user to message", true),
            message_option("Message to send", true),
        ],
    ));
    if ctx.in_guild && ctx.can_nick {
        let mut nick = Opt::new("new_nick", STRING, "New nickname", false);
        nick.max_length = Some(32);
        add(built_in(
            -7,
            "nick",
            Builtin::Nick,
            "Change nickname on this server.",
            vec![nick],
        ));
    }
    add(built_in(
        -1,
        "shrug",
        Builtin::Shrug,
        "Appends ¯\\_(ツ)_/¯ to your message.",
        vec![message_option("Your message", false)],
    ));
    add(built_in(
        -6,
        "spoiler",
        Builtin::Spoiler,
        "Marks your message as a spoiler.",
        vec![message_option("Your message", true)],
    ));
    add(built_in(
        -2,
        "tableflip",
        Builtin::Tableflip,
        "Appends (╯°□°)╯︵ ┻━┻ to your message.",
        vec![message_option("Your message", false)],
    ));
    if ctx.in_guild && ctx.can_thread {
        let mut name = Opt::new("name", STRING, "Type a name for your thread", true);
        name.max_length = Some(100);
        add(built_in(
            -10,
            "thread",
            Builtin::Thread,
            "Start new thread",
            vec![
                name,
                message_option("Type the first message in your thread", true),
            ],
        ));
    }
    if ctx.in_guild && ctx.can_moderate {
        add(built_in(
            -13,
            "timeout",
            Builtin::Timeout,
            "Timeout user",
            vec![
                Opt::new("user", USER, "The user to timeout", true),
                duration,
                Opt::new(
                    "reason",
                    STRING,
                    "The reason for timing them out, if any",
                    false,
                ),
            ],
        ));
    }
    add(built_in(
        -3,
        "unflip",
        Builtin::Unflip,
        "Appends ┬─┬ ノ( ゜-゜ノ) to your message.",
        vec![message_option("Your message", false)],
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
pub(super) fn index_commands(index: &Value) -> Vec<Cmd> {
    index_commands_for(index, None)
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
            let normalized = normalize_index_command(command, current_user);
            let app_id = normalized["application_id"].as_str().unwrap_or_default();
            let application = applications
                .iter()
                .find(|application| application["id"].as_str() == Some(app_id));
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
                    .and_then(|application| application["name"].as_str())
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
        })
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
            self.filled.push(Filled { opt, value, shown });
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
        .find(|option| option.required && !filled.iter().any(|step| step.opt.name == option.name))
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
            if !step.value.is_null() && step.opt.name != focused.name {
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
        return Err("This option is required. Specify a value.");
    }
    match opt.kind {
        STRING => {
            if let Some(max) = opt.max_length
                && text.chars().count() > max
            {
                return Err("Too long");
            }
            Ok((json!(text), text.to_owned()))
        }
        INTEGER => text
            .parse::<i64>()
            .map(|n| (json!(n), n.to_string()))
            .map_err(|_| "Enter a whole number"),
        NUMBER => text
            .parse::<f64>()
            .map(|n| (json!(n), n.to_string()))
            .map_err(|_| "Enter a number"),
        ATTACHMENT => Err("Files cannot be given to a command here yet"),
        _ => Err("Choose one from the list"),
    }
}

/// One line the option list offers while an option is being chosen.
#[derive(Clone, Debug)]
pub(super) struct Choice {
    pub label: String,
    pub value: Value,
}

pub(super) struct List {
    pub commands: Vec<Cmd>,
    pub selected: usize,
    pub scroll: ScrollHandle,
    pub query: String,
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
    /// A reason the last Enter did not run the command.
    pub notice: Option<String>,
    /// `/gif` ran: the key handler opens the picker on its GIF tab, which needs the window.
    pub open_gif: bool,
    pub autocomplete_nonce: Option<String>,
    pub autocomplete_key: Option<(String, String, String)>,
    pub autocomplete_choices: Vec<Choice>,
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

    /// Everything the `/` list can offer here: the index's app commands, then the built-ins.
    pub(super) fn all_commands(&self) -> Vec<Cmd> {
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let mut commands = self
            .command_index_body()
            .map(|index| index_commands_for(&index, me))
            .unwrap_or_default();
        commands.extend(built_in_commands(self.slash_context()));
        // Not in the pinned client: the plugins' commands (`plugin_hooks/plugin_commands.rs`).
        commands.extend(self.plugin_commands());
        commands
    }

    /// Rebuilds the `/` list for what is typed. Called by the autocomplete refresh with the text after the slash.
    pub(super) fn refresh_slash(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        let query = query.filter(|_| self.slash.pending.is_none());
        let Some(query) = query else {
            if self.slash.list.take().is_some() {
                self.redraw_composer(cx);
            }
            return;
        };
        self.request_command_index();
        let commands = matching(&self.all_commands(), query);
        for command in &commands {
            self.request_command_icon(command);
        }
        if commands.is_empty() {
            self.slash.list = None;
            self.redraw_composer(cx);
            return;
        }
        let (selected, scroll) = match self.slash.list.take() {
            Some(old) if old.query == query => (old.selected.min(commands.len() - 1), old.scroll),
            _ => (0, ScrollHandle::new()),
        };
        self.slash.list = Some(List {
            commands,
            selected,
            scroll,
            query: query.to_owned(),
        });
        self.redraw_composer(cx);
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
        let Some(found) = commands.into_iter().find(|command| {
            command.name.eq_ignore_ascii_case(name)
                || command.display_name().eq_ignore_ascii_case(name)
        }) else {
            return false;
        };
        self.begin_command(found, remainder, cx);
        true
    }

    /// Puts the command's chip in the composer; `text` is what already stands for its first option.
    pub(super) fn begin_command(&mut self, cmd: Cmd, text: &str, cx: &mut Context<Self>) {
        self.slash.list = None;
        self.slash.notice = None;
        self.clear_slash_autocomplete();
        let order = Pending::default_order(&cmd, &[]);
        let focused = order.first().cloned();
        self.slash.pending = Some(Pending {
            cmd,
            filled: Vec::new(),
            order,
            invalid: HashMap::new(),
            drafts: HashMap::new(),
            trailing_text: String::new(),
            focused,
            selected: 0,
            navigated: false,
        });
        self.autocomplete.open = None;
        let text = text.to_owned();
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
        if matches!(opt.kind, SUB_COMMAND) && opt.name == "subcommand" {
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
        if run
            && !is_sub
            && let Some(pending) = &self.slash.pending
            && missing_required(&pending.cmd, &pending.filled).is_none()
        {
            self.run_pending(cx);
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
            }
            return;
        };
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
                self.slash.notice = Some("No match".to_owned());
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
        if let Some(cur_name) = pending.focused.take() {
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
        let Some(pending) = self.slash.pending.take() else {
            return;
        };
        self.clear_slash_autocomplete();
        let filled: Vec<Filled> = pending
            .filled
            .iter()
            .filter(|step| !step.value.is_null())
            .cloned()
            .collect();
        let cmd = pending.cmd;
        self.composer
            .update(cx, |composer, _| composer.set_text(""));
        self.slash.notice = None;
        let Some(channel) = self.channel else {
            return;
        };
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
                self.start_command_interaction(&cmd.name, &cmd.app_id, &cmd.app_name, body, cx);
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
                self.show_success_toast("User was kicked from the server.".to_owned(), cx)
            }
            ("kick", false) => self.show_app_toast(
                "Oops! We encountered an error when trying to kick that user.",
                cx,
            ),
            ("ban", true) => {
                self.show_success_toast("User was banned from the server.".to_owned(), cx)
            }
            ("ban", false) => self.show_app_toast(
                "Oops! We encountered an error when trying to ban that user.",
                cx,
            ),
            ("timeout", true) => self.show_success_toast("User timed out.".to_owned(), cx),
            ("timeout", false) => self.show_app_toast(
                "Oops! We encountered an error when trying to timeout that user.",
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
                "Oops! We encountered an error when trying to start that thread.",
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
                "Oops! We encountered an error when trying to message that user.",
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
            let count = list.commands.len();
            match keys.key.as_str() {
                "up" if !keys.modifiers.shift => {
                    list.selected = (list.selected + count - 1) % count;
                    list.scroll.scroll_to_item(list.selected);
                }
                "down" if !keys.modifiers.shift => {
                    list.selected = (list.selected + 1) % count;
                    list.scroll.scroll_to_item(list.selected);
                }
                "tab" | "enter" if !keys.modifiers.shift => {
                    let at = list.selected;
                    self.accept_command(at, window, cx);
                    return true;
                }
                "escape" => {
                    self.slash.list = None;
                    self.autocomplete.hidden = Some(self.composer.read(cx).text().to_owned());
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
                    let anchor = self.tip_anchors.borrow().get("composer-box").copied();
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
        let Some(list) = self.slash.list.take() else {
            return;
        };
        let Some(command) = list.commands.get(index).cloned() else {
            return;
        };
        self.begin_command(command, "", cx);
        window.focus(&self.composer.read(cx).focus_handle(cx), cx);
    }

    pub(super) fn command_index_body(&self) -> Option<Value> {
        self.command_index_value().cloned()
    }

    /// Whether a painted command mention is a link: read from [`Self::refresh_command_mentions`]'s list.
    pub(super) fn command_mention_usable(&self, name: &str, id: u64) -> bool {
        self.command_mentions
            .iter()
            .any(|(known, known_name)| *known == id && known_name == name)
    }

    /// The command mentions of the open channel's loaded messages that are links, worked out again when the messages
    /// or the command index change.
    pub(super) fn refresh_command_mentions(&mut self) {
        let mentions: Vec<(u64, String)> = self
            .channel
            .and_then(|channel| self.stores.messages.get(&channel))
            .into_iter()
            .flatten()
            .filter(|message| message.content.contains("</"))
            .flat_map(|message| dc_markdown::parse(&message.content))
            .flat_map(|block| super::block_spans(&block).to_vec())
            .filter_map(|span| match span.kind {
                dc_markdown::Kind::Command { name, id } => Some((id, name)),
                _ => None,
            })
            .collect();
        self.command_mentions = mentions
            .into_iter()
            .filter(|(id, name)| self.mention_usable_now(name, *id))
            .collect();
    }

    /// Module 990474 `E`: a command mention is a link when the loaded index has its command and the command may be
    /// used here: always in a DM, else with Send Messages and Use Application Commands, never in an archived and
    /// locked thread without Manage Threads. Otherwise it is plain "/name". GAP: the legacy chat input setting, which
    /// also turns it plain, is not kept, and media threads are not told apart; mentions outside the open channel's
    /// messages (search results, pins) stay plain.
    fn mention_usable_now(&self, name: &str, id: u64) -> bool {
        let known = self
            .command_index_value()
            .and_then(|index| index["application_commands"].as_array())
            .is_some_and(|commands| {
                commands
                    .iter()
                    .any(|command| answers_mention(command, name, id))
            });
        if !known {
            return false;
        }
        let Some(guild) = self.current_guild() else {
            return self.channel.is_some();
        };
        let (Some(me), Some(channel)) = (self.stores.me(), self.channel) else {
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
        !(locked && !can(permissions::MANAGE_THREADS))
            && can(permissions::SEND_MESSAGES)
            && can(USE_APPLICATION_COMMANDS)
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
        let id_text = id.to_string();
        let Some(command) = self
            .all_commands()
            .into_iter()
            .find(|command| command.id == id_text && answers_mention(&command.raw, name, id))
        else {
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
        let search = cx.new(|cx| {
            let mut editor = Editor::new(editor_style(), cx);
            editor.set_scrolling_single_line();
            editor.set_placeholder("Search Apps & Commands".to_owned());
            editor
        });
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&search, |this, _, event, cx| match event {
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
        })
        .detach();
        window.focus(&search.read(cx).focus_handle(cx), cx);
        self.slash.launcher = Some(Launcher {
            search,
            pages: Vec::new(),
        });
        cx.notify();
    }
}

const ANSWER: &str = "slash-answer:";

fn group_key(command: &Cmd) -> &str {
    &command.app_id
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

    /// The `/` list: the rail of applications on the left, the commands by application on the right.
    pub(super) fn slash_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.slash.list.as_ref()?;
        let active_group = list.commands.get(list.selected).map(group_key);
        let mut rail: Vec<AnyElement> = Vec::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last: Option<&str> = None;
        for (index, command) in list.commands.iter().enumerate() {
            if last != Some(group_key(command)) {
                let first_group = last.is_none();
                last = Some(group_key(command));
                let group_start = index;
                let header_row_index = rows.len();
                let group_active = active_group == Some(group_key(command));
                let rail_group = gpui::SharedString::from(format!("slash-rail-item-{index}"));
                rail.push(
                    div()
                        .id(("slash-rail", index))
                        .group(rail_group.clone())
                        .relative()
                        .w_full()
                        .h(px(36.))
                        .mb(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .w(px(4.))
                                .rounded_r(px(4.))
                                .bg(color("--text-strong"))
                                .when(group_active, |pill| pill.h(px(24.)))
                                .when(!group_active, |pill| {
                                    pill.h(px(0.)).group_hover(rail_group, |style| style.h(px(14.)))
                                }),
                        )
                        .child(
                            div()
                                .size(px(32.))
                                .rounded(px(8.))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(!group_active, |icon_box| icon_box.opacity(0.75))
                                .hover(|style| style.opacity(1.0))
                                .child(self.command_icon(command, 32.)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(list) = this.slash.list.as_mut()
                                    && !list.commands.is_empty()
                                {
                                    list.selected =
                                        group_start.min(list.commands.len().saturating_sub(1));
                                    list.scroll.scroll_to_item(header_row_index);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                );
                rows.push(
                    div()
                        .h(px(32.))
                        .when(!first_group, |header| header.mt(px(8.)))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(self.command_icon(command, 16.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-strong"))
                                .child(command.app_name.clone()),
                        )
                        .into_any_element(),
                );
            }
            let selected = index == list.selected;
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
                    .h(px(52.))
                    .px(px(10.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(color("--background-mod-subtle")))
                    .hover(|row| row.bg(color("--background-mod-subtle")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(15.))
                                            .line_height(px(20.))
                                            .font_weight(FontWeight(600.))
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
                                    .mt(px(2.))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-muted"))
                                    .truncate()
                                    .child(command.description.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .ml(px(16.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-muted"))
                            .child(command.app_name.clone()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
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
                .border_1()
                .border_color(color("--border-subtle"))
                .overflow_hidden()
                .bg(color("--background-surface-high"))
                .shadow(vec![gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.28),
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(16.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .flex()
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .bg(color("--background-base-lower"))
                        .border_r_1()
                        .border_color(color("--border-subtle"))
                        .py(px(10.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .children(rail),
                )
                .child(
                    div()
                        .id("slash-scroll")
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_y_scroll()
                        .track_scroll(&list.scroll)
                        .py(px(8.))
                        .px(px(8.))
                        .children(rows),
                )
                .into_any_element(),
        )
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
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(color("--mention-background"))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--mention-foreground"))
                            .child(label),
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
                .child(val)
                .into_any_element(),
            (None, Some(raw)) => div()
                .h_full()
                .px(px(6.))
                .bg(color("--background-mod-subtle"))
                .flex()
                .items_center()
                .text_size(px(14.))
                .text_color(color("--text-feedback-critical"))
                .child(raw)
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
                            cx.listener(|this, _, _, cx| {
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
                        cx.listener(move |this, _, window, cx| {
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
                                cx.listener(move |this, _, window, cx| {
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
                            cx.listener(|this, _, window, cx| {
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
                        cx.listener(move |this, _, window, cx| {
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
                                cx.listener(move |this, _, window, cx| {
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
                        cx.listener(move |this, _, _, cx| {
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
                        .child(choice.label)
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
                body.push(self.launcher_header("Recents".to_owned(), None, cx));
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
                                        .child(format!(
                                            "{count} command{}",
                                            if count == 1 { "" } else { "s" }
                                        )),
                                ),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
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
                body.push(heading("Apps").into_any_element());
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
                        .on_click(cx.listener(move |this, _, window, cx| {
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
                        .child("No results")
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
                .bg(color("--background-base-lower"))
                // `contentWrapper_Z0Mo0M`: a 1px ring outside the box (a shadow, no border), over `--shadow-high`.
                .shadow(vec![super::shadow_border(), super::shadow_high()])
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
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
}
