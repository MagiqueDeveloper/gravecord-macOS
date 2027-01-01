//! "Open in Mod View": the moderator sidebar beside the chat (module 956972, `guildSidebar_z_gUBg`, 480 wide).
//!
//! The official client opens `modViewPanel: INFO` in the guild sidebar (module 121127 `Open in Mod View`): the member
//! card (avatar, names, close, the Message / Kick / Ban / Timeout / Copy ID row, DOM `design/dom/menus2/
//! mod-view-self-darker-cozy.json`), then the "Mod View" card with its refresh button and Esc key and a scroller of
//! panel sections: Server Activity (`tp`), Mod Permissions (`tm`), Roles (`ta`) and Account (`te`).
//!
//! Server Activity counts come from the guild search with `author_id` (`/guilds/{id}/messages/search`, the
//! `tabs` request of module 956972 `eZ`, read here as the three GETs the search panel already uses) and the Audit
//! Log count from `/guilds/{id}/audit-logs?limit=50&target_id={user}` (`el`).

use super::{Root, avatar_source, color, editor_style, icon, permission_spec};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::{Id, permissions};
use gpui::{
    AnyElement, AppContext, Context, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Rgba, StatefulInteractiveElement, Styled, Window, div, img,
    linear_color_stop, linear_gradient, prelude::FluentBuilder, px,
};

/// The key prefix of the panel's fetches: `modview:{guild}:{user}:{what}`.
pub(super) const KEY_PREFIX: &str = "modview:";

/// The panel's state: the member it shows.
pub(super) struct ModView {
    pub guild: Id,
    pub user: Id,
    /// The section scroller (`innerContainer_4sPjw-`) and its thin scrollbar.
    pub scroll: gpui::ScrollHandle,
    /// Which view shows under the member card (`modViewPanel`).
    pub panel: Panel,
    /// The message history's page (`additionalSearchQuery.offset`): none until a page is turned.
    pub offset: Option<u64>,
    /// The message history's scroller (`innerContainer_Lcors1`).
    pub history_scroll: gpui::ScrollHandle,
    /// The results of blocked and ignored people show too (module 229374 `onBlockedResultsClick`).
    pub show_blocked: bool,
    /// The paginator's open page number field.
    pub jump: Option<super::search_pager::Jump>,
    /// Drawn on the last frame: the panel shows only beside its own server's chat, and only then takes Esc.
    pub drawn: std::cell::Cell<bool>,
    /// The Permissions view's search field: made when the view opens, dropped when it closes.
    pub permission_search: Option<PermissionSearch>,
    /// The audit log answer, read once when it comes; none while it loads.
    pub audit: Option<AuditLog>,
    /// The history search's answers that said the index is still being built (`query.attempts`).
    pub history_attempts: u8,
    /// The history search asked again after the wait.
    pub history_retry: Option<gpui::Task<()>>,
}

impl ModView {
    fn new(guild: Id, user: Id) -> Self {
        Self {
            guild,
            user,
            scroll: gpui::ScrollHandle::new(),
            panel: Panel::Info,
            offset: None,
            history_scroll: gpui::ScrollHandle::new(),
            show_blocked: false,
            jump: None,
            drawn: std::cell::Cell::new(false),
            permission_search: None,
            audit: None,
            history_attempts: 0,
            history_retry: None,
        }
    }
}

/// The audit log answer about the member (`el`'s `logs` and `hasError`), as the Audit Log row and view show it.
pub(super) struct AuditLog {
    pub failed: bool,
    /// The entries after the merge the audit log page does.
    pub entries: Vec<super::server_audit::Entry>,
    /// The people the answer names.
    pub users: Vec<dc_state::User>,
}

impl AuditLog {
    fn read(body: &serde_json::Value) -> Self {
        Self {
            failed: body["fetch_failed"] == true,
            entries: body["audit_log_entries"]
                .as_array()
                .map(|raw| super::server_audit::merged_entries(raw))
                .unwrap_or_default(),
            users: body["users"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(dc_state::User::from_value)
                .collect(),
        }
    }
}

/// `t3`'s search field (module 683438 at size `sm`) and the text it filters the cards by.
pub(super) struct PermissionSearch {
    pub editor: Entity<Editor>,
    /// `N`: the field's text 300 ms after the last edit (lodash `debounce`, trailing); empty at once on clear.
    pub query: String,
    debounce: Option<gpui::Task<()>>,
    _events: gpui::Subscription,
}

/// `el` of module 956972: the audit log entries about the member, 50 at most.
fn audit_request(guild: Id, user: Id) -> Request {
    Request::Fetch {
        key: format!("{KEY_PREFIX}{guild}:{user}:audit"),
        route: format!("/guilds/{guild}/audit-logs?limit=50&target_id={user}"),
    }
}

/// A search answer of 202, the index still being built: the body has the wait and no `total_results`. The answer's
/// status does not reach here, so its body tells it.
fn still_indexing(body: &serde_json::Value) -> bool {
    body.is_object() && body["fetch_failed"] != true && body.get("total_results").is_none()
}

/// `t6` of module 956972: whether `text` holds `query`, case aside.
fn holds(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(&query.to_lowercase())
}

/// The views of the panel (`F.g` of module 486974); `t5` of module 956972 switches between them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Panel {
    /// The member's sections (`tF`).
    Info,
    /// The member's messages of one Server Activity row (`MESSAGE_HISTORY`, `tK`).
    History(Activity),
    /// The audit log entries about the member (`AUDIT_LOG`, `eF`).
    AuditLog,
    /// Every permission the member holds and what grants it (`PERMISSIONS`, `t3`).
    Permissions,
}

/// `tG` of module 956972 over the guild spec (`t3`): each permission the member holds, in the spec's order, with
/// what grants it: their roles that have it or Administrator, `@everyone` when it does, and their own id when they
/// own the server.
fn granted_by(guild: &dc_state::Guild, user: Id, roles: &[Id]) -> Vec<(u64, Vec<Id>)> {
    let total = member_permissions(guild, user, roles);
    let grants = |role: Id, flag: u64| {
        guild
            .role_permissions
            .get(&role)
            .is_some_and(|bits| bits & permissions::ADMINISTRATOR != 0 || bits & flag == flag)
    };
    let mut out = Vec::new();
    for section in permission_spec::GUILD {
        for permission in section.permissions {
            let flag = permission.flag;
            if total & flag != flag {
                continue;
            }
            let mut ids: Vec<Id> = roles
                .iter()
                .copied()
                .filter(|role| guild.roles.contains_key(role) && grants(*role, flag))
                .collect();
            if grants(guild.id, flag) {
                ids.push(guild.id);
            }
            if guild.owner_id == Some(user) {
                ids.push(user);
            }
            out.push((flag, ids));
        }
    }
    out
}

/// `getSimpleAuditLogTitleFromChange` (`J` of module 898472): "Timed Out" for a timeout change, else the action's
/// name in the audit log's filter.
fn audit_title(entry: &super::server_audit::Entry) -> Option<String> {
    if entry
        .changes_of("communication_disabled_until")
        .next()
        .is_some()
    {
        return Some(dc_intl::t("z3wbj8").to_owned());
    }
    super::audit_spec::ACTION_FILTERS
        .iter()
        .find(|(action, _)| *action == entry.action())
        .map(|(_, key)| dc_intl::t(key).to_owned())
}

/// The milliseconds of a snowflake.
fn snowflake_ms(id: &str) -> i64 {
    id.parse::<u64>()
        .map_or(0, |id| (id >> 22) as i64 + 1_420_070_400_000)
}

/// `getSimpleAuditLogTitleContextFromChange` (`q`): a timeout's length in the largest unit that fits (`$l` of module
/// 499979 over days, hours, minutes and seconds), "Removed" when it was lifted, or which way roles changed.
fn audit_context(entry: &super::server_audit::Entry) -> Option<String> {
    if let Some((old, new)) = entry.changes_of("communication_disabled_until").next() {
        if let Some(until) = new.as_str() {
            let until = chrono::DateTime::parse_from_rfc3339(until)
                .ok()?
                .timestamp_millis();
            let length = until - snowflake_ms(entry.id());
            let minutes = (length as f64 / 60_000.).round() as i64;
            return Some(if minutes < 1 {
                dc_intl::t!("geSp4K", seconds = (length as f64 / 1_000.).round() as i64)
            } else if minutes < 60 {
                dc_intl::t!("iXLF9W", minutes = minutes)
            } else if minutes < 1_440 {
                dc_intl::t!("xCjYxK", hours = minutes / 60)
            } else {
                dc_intl::t!("k2UNz+", days = minutes / 1_440)
            });
        }
        return (!old.is_null()).then(|| dc_intl::t("MA1ltr").to_owned());
    }
    let added = entry.changes_of("$add").next().is_some();
    let removed = entry.changes_of("$remove").next().is_some();
    match (added, removed) {
        (true, true) => Some(dc_intl::t("RdMMew").to_owned()),
        (true, false) => Some(dc_intl::t("4GQqs8").to_owned()),
        (false, true) => Some(dc_intl::t("8mQ6x0").to_owned()),
        (false, false) => None,
    }
}

/// `getSimpleAuditLogChangeDetails` (`Z`): the names of the roles added and removed.
fn audit_role_details(entry: &super::server_audit::Entry) -> Option<String> {
    let names = |key: &str| {
        entry
            .changes_of(key)
            .map(|(_, new)| {
                new.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|role| role["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect::<Vec<_>>()
    };
    let (added, removed) = (names("$add"), names("$remove"));
    match (added.is_empty(), removed.is_empty()) {
        (false, false) => Some(dc_intl::format(
            "tZw1EW",
            &[
                ("roleNamesAdded", added.join(", ").into()),
                ("roleNamesRemoved", removed.join(", ").into()),
            ],
        )),
        (false, true) => Some(dc_intl::format(
            "/mTqt5",
            &[("roleNames", added.join(", ").into())],
        )),
        (true, false) => Some(dc_intl::format(
            "Wk4pAJ",
            &[("roleNames", removed.join(", ").into())],
        )),
        (true, true) => None,
    }
}

/// The Server Activity rows that open the message history (`eW` of module 956972).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Activity {
    Messages,
    Links,
    Media,
}

/// The file types the Media count and history search for (`eq` of module 956972).
const MEDIA_EXTENSIONS: [&str; 12] = [
    "png", "jpg", "webp", "mov", "mp4", "qt", "gif", "mp3", "wav", "flac", "ogg", "opus",
];

impl Activity {
    fn name(self) -> &'static str {
        match self {
            Activity::Messages => "messages",
            Activity::Links => "links",
            Activity::Media => "media",
        }
    }

    /// `eq(user, type, {include_nsfw: true})` as the search's query string: `author_id`, the type's filter, then
    /// `include_nsfw`; a turned page adds `offset`.
    fn query(self, user: Id, offset: Option<u64>) -> String {
        let mut params = vec![format!("author_id={user}")];
        match self {
            Activity::Messages => {}
            Activity::Links => params.push("has=link".to_owned()),
            Activity::Media => params.extend(
                MEDIA_EXTENSIONS
                    .iter()
                    .map(|extension| format!("attachment_extension={extension}")),
            ),
        }
        params.push("include_nsfw=true".to_owned());
        if let Some(offset) = offset {
            params.push(format!("offset={offset}"));
        }
        params.join("&")
    }
}

/// The counts' request (`eZ` of module 956972): one tabs search with `limit: 1` per row and the exact totals.
fn counts_payload(user: Id) -> serde_json::Value {
    let author = serde_json::json!([user.to_string()]);
    serde_json::json!({
        "tabs": {
            "messages": {"author_id": author, "limit": 1, "cursor": null},
            "links": {"author_id": author, "has": ["link"], "limit": 1, "cursor": null},
            "media": {
                "author_id": author,
                "attachment_extension": MEDIA_EXTENSIONS,
                "limit": 1,
                "cursor": null
            }
        },
        "track_exact_total_hits": true,
        "include_nsfw": true
    })
}

/// The `ESC` key chip of the panel headers (`keyComboContainer`).
fn esc_chip(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .px(px(7.))
        .h(px(23.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(gpui::rgba(0x97979f33))
        .text_size(px(12.))
        .font_weight(FontWeight(600.))
        .text_color(color("--text-strong"))
        .cursor_pointer()
        .child("ESC")
}

/// Which moderation tabs of the member card take a click.
struct Gates {
    kick: bool,
    ban: bool,
    moderate: bool,
}

/// The permissions the panel lists (`tT`: `tg.dR`, `Q.nfo` and the rest the module adds). The module orders them by
/// the guild permission spec; the titles come from it.
const LISTED: [u64; 15] = [
    permissions::ADMINISTRATOR,
    permissions::KICK_MEMBERS,
    permissions::BAN_MEMBERS,
    permissions::MANAGE_GUILD,
    permissions::MANAGE_CHANNELS,
    permissions::MANAGE_ROLES,
    permissions::MANAGE_MESSAGES,
    permissions::MANAGE_THREADS,
    permissions::MANAGE_GUILD_EXPRESSIONS,
    permissions::CREATE_GUILD_EXPRESSIONS,
    1 << 33, // MANAGE_EVENTS
    1 << 44, // CREATE_EVENTS
    permissions::MODERATE_MEMBERS,
    1 << 17, // MENTION_EVERYONE
    permissions::MANAGE_WEBHOOKS,
];

/// The elevated ones (`tu.Eo(flag, Q.nfo)`): the chips with the shield. Read from the DOM's `elevatedPermission`
/// chips of the capture: Manage Channels, Manage Roles, Manage Server, Kick, Ban, Timeout, Manage Messages, Manage
/// Threads and Posts, Administrator.
const ELEVATED: [u64; 9] = [
    permissions::MANAGE_CHANNELS,
    permissions::MANAGE_ROLES,
    permissions::MANAGE_GUILD,
    permissions::KICK_MEMBERS,
    permissions::BAN_MEMBERS,
    permissions::MODERATE_MEMBERS,
    permissions::MANAGE_MESSAGES,
    permissions::MANAGE_THREADS,
    permissions::ADMINISTRATOR,
];

/// The count `All (n)` shows for an Administrator or the owner: every key of `Permissions` (53 in the capture).
const ALL_COUNT: usize = 53;

/// A member's guild permissions (`cc` over their roles): the owner and Administrators have everything.
fn member_permissions(guild: &dc_state::Guild, user: Id, roles: &[Id]) -> u64 {
    if guild.owner_id == Some(user) {
        return permissions::ALL;
    }
    let mut total = guild.role_permissions.get(&guild.id).copied().unwrap_or(0);
    for role in roles {
        total |= guild.role_permissions.get(role).copied().unwrap_or(0);
    }
    if total & permissions::ADMINISTRATOR != 0 {
        return permissions::ALL;
    }
    total
}

/// The titles of the listed permissions a member holds, in the order of the guild spec.
fn chip_titles(total: u64) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    for section in permission_spec::GUILD {
        for permission in section.permissions {
            if LISTED.contains(&permission.flag) && total & permission.flag != 0 {
                out.push((dc_intl::tr(permission.title), ELEVATED.contains(&permission.flag)));
            }
        }
    }
    out
}

/// `Intl.NumberFormat` for the counts.
fn count_text(value: i64) -> String {
    dc_intl::count(value.max(0))
}

/// The dates of the Account section (`toLocaleDateString` with `month: short, day: numeric, year: numeric`).
fn short_date(ms: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|date| super::timestamps::date_words(date.date_naive(), "yMMMd"))
        .unwrap_or_default()
}

/// `hL(t, JOINED_AT)` of module 157347 over module 469881: how long ago, "just now" under a minute (a moment still
/// ahead counts as under a minute too), then minutes, hours, days, months of 30 days and years of 360.
fn signal_age(seconds: i64) -> String {
    if seconds < 60 {
        dc_intl::t!("FsBhl/").to_owned()
    } else if seconds < 3_600 {
        dc_intl::t!("4d1mgT", count = seconds / 60)
    } else if seconds < 86_400 {
        dc_intl::t!("2wkczD", count = seconds / 3_600)
    } else if seconds < 2_592_000 {
        dc_intl::t!("ocdS+f", count = seconds / 86_400)
    } else if seconds < 31_104_000 {
        dc_intl::t!("az14+h", count = seconds / 2_592_000)
    } else {
        dc_intl::t!("5Gk1ns", count = seconds / 31_104_000)
    }
}

/// The countdown of module 576470 with `showUnits` and `stopAtOneSec` (`Tf` of module 5377): days (left out at none),
/// hours, minutes and seconds, two digits each with its unit; one second once less than 1.2 seconds are left.
pub(super) fn timeout_left(now_ms: i64, deadline_ms: i64) -> String {
    let mut parts = [0i64, 0, 0, 1];
    if now_ms + 1_200 <= deadline_ms {
        let mut left = deadline_ms - now_ms;
        for (part, unit) in parts.iter_mut().zip([86_400_000, 3_600_000, 60_000, 1_000]) {
            *part = left / unit;
            left -= *part * unit;
        }
    }
    let units = [
        dc_intl::t!("QJyuxY"),
        dc_intl::t!("1LyF1h"),
        dc_intl::t!("n7dksO"),
        dc_intl::t!("6m/6nM"),
    ];
    let skip = usize::from(parts[0] == 0);
    parts[skip..]
        .iter()
        .zip(&units[skip..])
        .map(|(value, unit)| format!("{value:02}{unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The panel's tones, sampled from the capture (the user's profile theme tints the official panel).
const FRAME_TOP: (u8, u8, u8) = (37, 40, 98);
const FRAME_BOTTOM: (u8, u8, u8) = (82, 84, 100);
const CARD: (u8, u8, u8) = (21, 25, 45);
const ACTIONS: (u8, u8, u8) = (30, 33, 52);
const HEADER: (u8, u8, u8) = (15, 20, 34);
const ITEM: (u8, u8, u8) = (13, 17, 30);
/// The scroller behind the section cards, and the 1px line between the rows of a card.
const SCROLLER: (u8, u8, u8) = (26, 31, 50);
const LINE: (u8, u8, u8) = (19, 21, 35);

fn tone((r, g, b): (u8, u8, u8)) -> Rgba {
    gpui::rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
}

/// The status of the member card's 48px avatar (`memberAvatar_ebzPvR`, the 57px mask): a 12px dot at its corner in a
/// 16px hole of the card's colour; the dnd bar, the offline hole and the idle bite are cut in the same colour.
pub(super) fn card_status_dot(status: &str) -> AnyElement {
    // Not in the pinned client: the status as a ring around the avatar.
    if let Some(around) = super::status_ring::around(status, 12.) {
        return around;
    }
    let tint = match status {
        "dnd" => "--red-new-46",
        "idle" => "--yellow-new-30",
        "invisible" | "offline" => "--neutral-34",
        _ => "--green-new-38",
    };
    let cut = tone(CARD);
    div()
        .absolute()
        .right(px(-2.))
        .bottom(px(-2.))
        .size(px(16.))
        .rounded_full()
        .bg(cut)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .relative()
                .size(px(12.))
                .rounded_full()
                .bg(color(tint))
                .flex()
                .items_center()
                .justify_center()
                .when(status == "dnd", |dot| {
                    dot.child(div().w(px(7.2)).h(px(2.4)).rounded(px(1.2)).bg(cut))
                })
                .when(matches!(status, "offline" | "invisible"), |dot| {
                    dot.child(div().size(px(6.)).rounded_full().bg(cut))
                })
                .when(status == "idle", |dot| {
                    dot.child(
                        div()
                            .absolute()
                            .left(px(-1.5))
                            .top(px(-1.5))
                            .size(px(9.))
                            .rounded_full()
                            .bg(cut),
                    )
                }),
        )
        .into_any_element()
}

/// The words and icon of a join source (`v` of module 589935 over `getEnhancedMember`, mapped by module 11541 `h`):
/// `None` when the source is unknown (no type, or type 0).
fn join_label(entry: &serde_json::Value) -> Option<(String, Option<&'static str>)> {
    join_source_label(entry["join_source_type"].as_u64()?, entry)
}

/// The same for a source whose type the caller has settled.
pub(super) fn join_source_label(
    kind: u64,
    entry: &serde_json::Value,
) -> Option<(String, Option<&'static str>)> {
    let code = entry["source_invite_code"].as_str();
    let label = match kind {
        1 => dc_intl::t("HumZAi").to_owned(),
        // An integration of a known type has its own label (`v8`); its icon is the platform's picture.
        2 => {
            return Some(match entry["integration_type"].as_str() {
                Some("twitch") => (dc_intl::t("AVGAkw").to_owned(), None),
                Some("youtube") => (dc_intl::t("PHSAsn").to_owned(), None),
                Some(_) => (dc_intl::t("gmCUFw").to_owned(), None),
                None => (
                    dc_intl::t("gmCUFw").to_owned(),
                    super::server_members::join_type_icon(kind),
                ),
            });
        }
        3 => dc_intl::t("Ql/e9Y").to_owned(),
        4 => dc_intl::t("Op8B3O").to_owned(),
        5 | 6 => code.unwrap_or_default().to_owned(),
        7 => match code {
            Some(code) => dc_intl::format("VHLp+u", &[("code", code.into())]),
            None => dc_intl::t("vdu7oS").to_owned(),
        },
        8 => dc_intl::t("9/ZreX").to_owned(),
        _ => return None,
    };
    Some((label, super::server_members::join_type_icon(kind)))
}

/// The permissions that give access to Mod View (module 402655 `M`): any one of them is enough.
pub(super) const ACCESS: u64 = permissions::ADMINISTRATOR
    | permissions::MANAGE_GUILD
    | permissions::BAN_MEMBERS
    | permissions::KICK_MEMBERS
    | permissions::MODERATE_MEMBERS
    | permissions::MANAGE_ROLES
    | permissions::MANAGE_NICKNAMES;

/// Module 985925 `q`: `hasAny(computePermissions(me, guild), M)`.
pub(super) fn has_access(guild_permissions: u64) -> bool {
    guild_permissions & ACCESS != 0
}

impl Root {
    /// Whether the account may open Mod View in the server: the gate of "Open in Mod View" (module 121127 `P`).
    pub(super) fn can_open_mod_view(&self, guild: Id) -> bool {
        let (Some(me), Some(guild)) = (self.stores.me(), self.stores.guild(guild)) else {
            return false;
        };
        // Not in the pinned client: ShowHiddenThings' showModView (`plugin_hooks/show_hidden_things.rs`).
        if super::plugin_hooks::show_hidden_mod_view() {
            return true;
        }
        has_access(permissions::guild_permissions(guild, me))
    }

    /// `Open in Mod View`: the panel replaces the member list and starts its fetches.
    pub(super) fn open_mod_view(&mut self, guild: Id, user: Id, cx: &mut Context<Self>) {
        self.forget_mod_view_answers();
        self.mod_view = Some(ModView::new(guild, user));
        self.request_mod_view(guild, user);
        cx.notify();
    }

    /// The panel's Esc key (module 956972 `t5`: a global keybind while it is open): a sub-view goes back to the
    /// member's info, the info closes Mod View.
    pub(super) fn mod_view_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(panel) = self
            .mod_view
            .as_ref()
            .filter(|open| open.drawn.get())
            .map(|open| open.panel)
        else {
            return false;
        };
        self.mod_view_release_focus(window, cx);
        match panel {
            Panel::Info => self.close_mod_view(),
            _ => self.mod_view_back(cx),
        }
        cx.notify();
        true
    }

    /// Whether Mod View is open on the server whose chat shows: only there is it drawn and laid out.
    pub(super) fn mod_view_here(&self) -> bool {
        self.mod_view
            .as_ref()
            .is_some_and(|open| self.guild == Some(open.guild))
    }

    /// Closes the panel and lets go of every answer it kept.
    fn close_mod_view(&mut self) {
        self.mod_view = None;
        self.forget_mod_view_answers();
    }

    fn forget_mod_view_answers(&mut self) {
        self.fetched.retain(|key, _| !key.starts_with(KEY_PREFIX));
    }

    /// Back (`v` of module 956972): the member's info again.
    fn mod_view_back(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.mod_view.as_mut() {
            open.panel = Panel::Info;
            open.jump = None;
            open.permission_search = None;
            open.history_retry = None;
            // The info view mounts its own `el` again, which asks again: a failed answer is not kept.
            if open.audit.as_ref().is_some_and(|audit| audit.failed) {
                open.audit = None;
                let (guild, user) = (open.guild, open.user);
                let _ = self.requests.send(audit_request(guild, user));
            }
        }
        cx.notify();
    }

    /// `All (n)` (`onNavigate(PERMISSIONS)`): the Permissions view, its search field empty.
    fn mod_view_open_permissions(&mut self, cx: &mut Context<Self>) {
        if self.mod_view.is_none() {
            return;
        }
        let editor = cx.new(|cx| {
            let mut style = editor_style();
            style.size = 14.;
            style.line_height = 18.;
            style.text = "--input-text-default".into();
            style.caret = "--input-text-default".into();
            style.placeholder = "--input-placeholder-text-default".into();
            let mut editor = Editor::new(style, cx);
            editor.set_scrolling_single_line();
            editor.set_placeholder_key("yD9+dN");
            editor
        });
        let events = cx.subscribe(&editor, Self::mod_view_permission_search_event);
        if let Some(open) = self.mod_view.as_mut() {
            open.panel = Panel::Permissions;
            open.permission_search = Some(PermissionSearch {
                editor,
                query: String::new(),
                debounce: None,
                _events: events,
            });
        }
        cx.notify();
    }

    /// `m`: the field shows the text at once, the cards follow 300 ms after the last edit. Esc is the panel's own
    /// global key (`comboKeysBindGlobal`): the root takes it before the field does.
    fn mod_view_permission_search_event(
        &mut self,
        editor: Entity<Editor>,
        event: &EditorEvent,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, EditorEvent::Edited) {
            return;
        }
        let text = editor.read(cx).text().to_owned();
        let debounce = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(search) = this.mod_view_permission_search() {
                    search.query = text;
                    search.debounce = None;
                }
                cx.notify();
            });
        });
        if let Some(search) = self.mod_view_permission_search() {
            search.debounce = Some(debounce);
        }
        cx.notify();
    }

    /// The root takes the focus the Permissions view's search field holds, before the field goes: a field dropped
    /// with the focus keeps it, and no key would reach the panel's Esc.
    fn mod_view_release_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self
            .mod_view
            .as_ref()
            .and_then(|open| open.permission_search.as_ref())
            .is_some_and(|search| search.editor.focus_handle(cx).is_focused(window));
        if focused {
            window.focus(&self.focus, cx);
        }
    }

    fn mod_view_permission_search(&mut self) -> Option<&mut PermissionSearch> {
        self.mod_view.as_mut()?.permission_search.as_mut()
    }

    /// `D`, the field's clear button: the field and the cards empty of the search at once, the field focused.
    fn mod_view_clear_permission_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.mod_view_permission_search() else {
            return;
        };
        search.debounce = None;
        search.query.clear();
        let editor = search.editor.clone();
        editor.update(cx, |editor, _| editor.set_text(""));
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// `MS.fetch` of module 177068 on a 202: the same search again after `retry-after` seconds (5 when there is no
    /// wait), five times at most, while the page still shows; the history shows nothing meanwhile (`isSearching`).
    /// The wait is read from the body's `retry_after`.
    fn mod_view_history_indexing(
        &mut self,
        key: &str,
        body: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.mod_view.as_mut() else {
            return;
        };
        let Panel::History(kind) = open.panel else {
            return;
        };
        let (guild, user, offset) = (open.guild, open.user, open.offset);
        if key != Self::history_key(guild, user, kind, offset) {
            return;
        }
        open.history_attempts += 1;
        if open.history_attempts > 5 {
            return;
        }
        // Held to a minute, as dc-http holds a rate limit's `retry_after`.
        let wait = body["retry_after"]
            .as_f64()
            .filter(|wait| wait.is_finite() && *wait > 0.)
            .map_or(5., |wait| wait.min(60.));
        open.history_retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs_f64(wait))
                .await;
            let _ = this.update(cx, |this, _| {
                let shown = this.mod_view.as_ref().is_some_and(|open| {
                    (open.guild, open.user, open.panel, open.offset)
                        == (guild, user, Panel::History(kind), offset)
                });
                if shown {
                    this.request_mod_view_history(guild, user, kind, offset);
                }
            });
        }));
    }

    /// The Audit Log row (`onNavigate(AUDIT_LOG)`): `eF` mounts its own `el`, which starts loading with no entries
    /// and asks for them again.
    fn mod_view_open_audit_log(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.mod_view.as_mut() else {
            return;
        };
        open.panel = Panel::AuditLog;
        open.audit = None;
        let (guild, user) = (open.guild, open.user);
        let _ = self.requests.send(audit_request(guild, user));
        cx.notify();
    }

    /// A Server Activity row (`G` of `tp`): its messages in the history view, from the first page.
    fn mod_view_open_history(&mut self, kind: Activity, cx: &mut Context<Self>) {
        let Some(open) = self.mod_view.as_mut() else {
            return;
        };
        open.panel = Panel::History(kind);
        open.offset = None;
        open.show_blocked = false;
        open.jump = None;
        open.history_attempts = 0;
        open.history_retry = None;
        open.history_scroll.set_offset(gpui::point(px(0.), px(0.)));
        let (guild, user) = (open.guild, open.user);
        self.request_mod_view_history(guild, user, kind, None);
        cx.notify();
    }

    /// `onPageChange` of the history's paginator: the same search at `25 * index`.
    pub(super) fn mod_view_page(&mut self, page: u64, cx: &mut Context<Self>) {
        let Some(open) = self.mod_view.as_mut() else {
            return;
        };
        let Panel::History(kind) = open.panel else {
            return;
        };
        let offset = Some((page.max(1) - 1) * super::search_pager::PAGE_SIZE);
        open.offset = offset;
        open.jump = None;
        open.history_attempts = 0;
        open.history_retry = None;
        let (guild, user) = (open.guild, open.user);
        self.request_mod_view_history(guild, user, kind, offset);
        cx.notify();
    }

    fn history_key(guild: Id, user: Id, kind: Activity, offset: Option<u64>) -> String {
        format!(
            "{KEY_PREFIX}{guild}:{user}:history:{}:{}",
            kind.name(),
            offset.unwrap_or(0)
        )
    }

    /// `tK`'s search (`MS` of module 177068): `GET /guilds/{id}/messages/search` with the row's query.
    fn request_mod_view_history(
        &mut self,
        guild: Id,
        user: Id,
        kind: Activity,
        offset: Option<u64>,
    ) {
        // Only the page that shows is kept: an earlier page is asked for again when turned back to.
        let key = Self::history_key(guild, user, kind, offset);
        let pages = format!("{KEY_PREFIX}{guild}:{user}:history:");
        self.fetched
            .retain(|known, _| !known.starts_with(&pages) || *known == key);
        let _ = self.requests.send(Request::Fetch {
            key,
            route: format!(
                "/guilds/{guild}/messages/search?{}",
                kind.query(user, offset)
            ),
        });
    }

    /// The answer of the history page that shows.
    fn mod_view_history_body(&self) -> Option<&serde_json::Value> {
        let open = self.mod_view.as_ref()?;
        let Panel::History(kind) = open.panel else {
            return None;
        };
        let body = self.fetched.get(&Self::history_key(
            open.guild,
            open.user,
            kind,
            open.offset,
        ))?;
        (body["fetch_failed"] != true).then(|| super::search::results_body(body))
    }

    /// `total_results` of the history page that shows.
    pub(super) fn mod_view_history_total(&self) -> u64 {
        self.mod_view_history_body()
            .and_then(|body| body["total_results"].as_u64())
            .unwrap_or(0)
    }

    /// What the action tabs may do to the person (`nO`): kick (module 351001 `L7`) and ban (`EZ`, never a bot) need
    /// the permission and roles above theirs (`canManageUser`, which also refuses the owner and ourselves); timeout
    /// (module 838111 `b`) needs Timeout Members over someone who is not an Administrator.
    fn mod_view_gates(&self, guild: Id, user: Id, bot: bool) -> Gates {
        let me = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|current| current.id == user);
        let manage = |bit: u64| {
            !me && self.my_permission(guild, None, bit) && self.outranks(guild, user)
        };
        Gates {
            kick: manage(permissions::KICK_MEMBERS),
            ban: !bot && manage(permissions::BAN_MEMBERS),
            moderate: manage(permissions::MODERATE_MEMBERS) && !self.member_is_admin(guild, user),
        }
    }

    /// Capture only: `modview open` opens the panel on the first other member of the open server (a member entry is
    /// made for the first other known person when the server has none); `modview seed` answers its fetches with demo
    /// bodies, after the real answers came.
    #[cfg(feature = "capture")]
    pub(crate) fn script_mod_view(
        &mut self,
        words: &[&str],
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> String {
        let Some(guild) = self.guild else {
            return "modview: open a server first".to_owned();
        };
        match words {
            ["open"] => {
                let me = self.stores.current_user.as_ref().map(|me| me.id);
                let member = self
                    .stores
                    .members
                    .of(guild)
                    .iter()
                    .map(|member| member.user.id)
                    .find(|id| Some(*id) != me);
                let user = match member {
                    Some(user) => user,
                    None => {
                        let Some(user) = self
                            .stores
                            .users
                            .keys()
                            .copied()
                            .filter(|id| Some(*id) != me)
                            .min()
                        else {
                            return "modview: no other person known".to_owned();
                        };
                        let name = self
                            .stores
                            .users
                            .get(&user)
                            .map(|known| known.username.clone())
                            .unwrap_or_default();
                        self.stores.dispatch(
                            "GUILD_MEMBERS_CHUNK",
                            &serde_json::json!({
                                "guild_id": guild.to_string(),
                                "members": [{
                                    "user": {"id": user.to_string(), "username": name},
                                    "roles": [],
                                    "joined_at": "2025-03-14T12:00:00+00:00"
                                }]
                            }),
                        );
                        user
                    }
                };
                self.open_mod_view(guild, user, cx);
                format!("modview: opened for {user} in {guild}")
            }
            ["seed"] => {
                let Some(open) = self.mod_view.as_ref() else {
                    return "modview: not open".to_owned();
                };
                let (guild, user) = (open.guild, open.user);
                let prefix = format!("{KEY_PREFIX}{guild}:{user}:");
                self.fetched.insert(
                    format!("{prefix}counts"),
                    serde_json::json!({"ok": true, "status": 200, "body": {"tabs": {
                        "messages": {"total_results": 1234, "messages": []},
                        "links": {"total_results": 56, "messages": []},
                        "media": {"total_results": 0, "messages": []}
                    }}}),
                );
                // Three results in the open channel for each history.
                let channel = self.channel.unwrap_or_default().to_string();
                let name = self
                    .stores
                    .users
                    .get(&user)
                    .map(|known| known.username.clone())
                    .unwrap_or_default();
                for (kind, total) in [(Activity::Messages, 1234), (Activity::Links, 56)] {
                    let messages: Vec<serde_json::Value> = (0..3u64)
                        .map(|index| {
                            serde_json::json!([{
                                "id": (1_400_000_000_000_000_000u64 + index).to_string(),
                                "channel_id": channel,
                                "type": 0,
                                "content": format!(
                                    "{} result {}: https://example.com/{index}",
                                    kind.name(),
                                    index + 1
                                ),
                                "timestamp": "2026-12-01T12:00:00+00:00",
                                "author": {"id": user.to_string(), "username": name},
                                "attachments": [],
                                "embeds": [],
                                "mentions": []
                            }])
                        })
                        .collect();
                    self.fetched.insert(
                        Self::history_key(guild, user, kind, None),
                        serde_json::json!({"total_results": total, "messages": messages}),
                    );
                }
                // A timeout the account gave, and the member joined through an invite of the account's.
                let me = self.stores.current_user.as_ref().map(|me| me.id.to_string());
                self.mod_view_fetched(
                    &format!("{prefix}audit"),
                    serde_json::json!({"audit_log_entries": [
                        {"id": "1300000000000000000", "action_type": 24, "target_id": user.to_string(),
                         "user_id": me, "changes": [{"key": "communication_disabled_until",
                         "new_value": "2030-01-01T00:00:00+00:00"}], "reason": "spam"}
                    ]}),
                    cx,
                );
                self.fetched.insert(
                    format!("{prefix}supplemental"),
                    serde_json::json!({"ok": true, "status": 200, "body": [{
                        "user_id": user.to_string(),
                        "source_invite_code": "gravecord",
                        "join_source_type": 5,
                        "inviter_id": me
                    }]}),
                );
                cx.notify();
                "modview: seeded".to_owned()
            }
            _ => "modview: usage `modview open|seed`".to_owned(),
        }
    }

    /// The refresh button's work (`m`): the member, the search counts and the audit log again.
    fn request_mod_view(&mut self, guild: Id, user: Id) {
        // `eZ`: the three counts in one tabs search (`DX` of module 177068).
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("{KEY_PREFIX}{guild}:{user}:counts")),
            method: reqwest::Method::POST,
            route: format!("/guilds/{guild}/messages/search/tabs"),
            body: Some(counts_payload(user)),
        });
        let _ = self.requests.send(audit_request(guild, user));
        // Module 11541 `vk`: the member's join source, inviter and integration.
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("{KEY_PREFIX}{guild}:{user}:supplemental")),
            method: reqwest::Method::POST,
            route: format!("/guilds/{guild}/members/supplemental"),
            body: Some(serde_json::json!({"user_ids": [user.to_string()]})),
        });
    }

    /// The member's entry of the supplemental answer (`getEnhancedMember`).
    fn mod_view_supplemental(&self, guild: Id, user: Id) -> Option<&serde_json::Value> {
        let user = user.to_string();
        self.fetched
            .get(&format!("{KEY_PREFIX}{guild}:{user}:supplemental"))?["body"]
            .as_array()?
            .iter()
            .find(|entry| entry["user_id"].as_str() == Some(user.as_str()))
    }

    /// The answer of one fetch: kept for the panel.
    pub(super) fn mod_view_fetched(
        &mut self,
        key: &str,
        body: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        // A history search answered while the index is being built: no results yet, the search goes again.
        if key.contains(":history:") && still_indexing(&body) {
            self.mod_view_history_indexing(key, &body, cx);
            return;
        }
        // The audit log is read here, once per answer, and kept with the panel it is about.
        if key.ends_with(":audit") {
            if let Some(open) = self.mod_view.as_mut()
                && key == format!("{KEY_PREFIX}{}:{}:audit", open.guild, open.user)
            {
                open.audit = Some(AuditLog::read(&body));
                cx.notify();
            }
            return;
        }
        self.fetched.insert(key.to_owned(), body);
        // `W` of module 589935: the inviter's member is asked for by id (`requestMembersById`).
        if let Some((guild, user)) = key
            .strip_prefix(KEY_PREFIX)
            .and_then(|rest| rest.strip_suffix(":supplemental"))
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(guild, user)| guild.parse::<Id>().ok().zip(user.parse::<Id>().ok()))
            && let Some(inviter) = self
                .mod_view_supplemental(guild, user)
                .and_then(|entry| entry["inviter_id"].as_str()?.parse::<Id>().ok())
            && self
                .requested
                .insert(format!("{KEY_PREFIX}inviter:{guild}:{inviter}"))
        {
            let _ = self.requests.send(Request::GuildMembers {
                guilds: vec![guild],
                query: String::new(),
                limit: 0,
                user_ids: vec![inviter],
            });
        }
        cx.notify();
    }

    /// The Join Method row's value (module 589935 `W` with `showJoinMethodContextAsFooter`): "Unknown" until the
    /// supplemental answer names a source, then the source's pill (`inviteContainer_wTuOih`: 12px icon and label)
    /// with who invited the member under it (`inviterFooter_wTuOih`: "Invited by", or "Added by Bot" for a bot
    /// invite, then their 16px avatar and name); the inviter opens Mod View on them. Streamer Mode's Hide Invite Links
    /// shows "Hidden" for an invite, a vanity URL and a code of manual verification.
    fn mod_view_join_method(&self, guild: Id, user: Id, cx: &mut Context<Self>) -> AnyElement {
        let muted = |key: &'static str| {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-muted"))
                .child(dc_intl::t(key).to_owned())
                .into_any_element()
        };
        let Some(entry) = self.mod_view_supplemental(guild, user) else {
            return muted("yobFdm");
        };
        let kind = entry["join_source_type"].as_u64();
        let coded = entry["source_invite_code"].is_string();
        if (matches!(kind, Some(5 | 6)) || kind == Some(7) && coded)
            && self.streamer_hides_invites()
        {
            return muted("4upToT");
        }
        let Some((label, glyph)) = join_label(entry) else {
            return muted("yobFdm");
        };
        let pill = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(4.))
            .rounded(px(4.))
            .bg(color("--background-mod-subtle"))
            .cursor_pointer()
            .children(glyph.map(|name| {
                // `robot_wTuOih`: the bot's icon is in the link colour.
                icon(
                    name,
                    12.,
                    if kind == Some(1) {
                        "--text-link"
                    } else {
                        "--text-default"
                    },
                )
            }))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-default"))
                    .child(label),
            );
        let inviter = entry["inviter_id"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
            .and_then(|id| self.stores.users.get(&id).cloned());
        let footer = inviter.map(|inviter| {
            let inviter_id = inviter.id;
            let name = self.guild_display_name_in(Some(guild), &inviter);
            let tint = self
                .stores
                .guild(guild)
                .zip(self.stores.members.get(guild, inviter_id))
                .and_then(|(known, member)| known.role_color(&member.roles))
                .map_or_else(|| color("--text-default"), gpui::rgb);
            let picture = self.images.get(&avatar_source(&inviter).0).cloned();
            let small = |text: String| {
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(500.))
                    .child(text)
            };
            div()
                .mt(px(4.))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(color("--text-default"))
                .child(small(
                    dc_intl::t(if kind == Some(1) { "2ByN2n" } else { "azhY2u" }).to_owned(),
                ))
                .child(
                    div()
                        .id("mod-view-inviter")
                        .debug_selector(|| "mod-view-inviter".into())
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(
                            div()
                                .size(px(16.))
                                .flex_none()
                                .rounded_full()
                                .children(picture.map(|image| img(image).size(px(16.)).rounded_full())),
                        )
                        .child(small(name).text_color(tint))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_mod_view(guild, inviter_id, cx);
                        })),
                )
        });
        // `footerAlignment_wTuOih`: the pill and the footer line up on the right.
        div()
            .flex()
            .flex_col()
            .items_end()
            .child(pill)
            .children(footer)
            .into_any_element()
    }

    /// The count of one activity row: `-1` while it loads, as the module keeps it. The search counts are the tabs
    /// answer's `total_results`, 0 when it failed.
    fn mod_view_count(&self, open: &ModView, what: &str) -> i64 {
        let prefix = format!("{KEY_PREFIX}{}:{}:", open.guild, open.user);
        if what == "audit" {
            // `el`: the entries after the merge the audit log page does.
            return open.audit.as_ref().map_or(-1, |audit| {
                if audit.failed {
                    0
                } else {
                    audit.entries.len() as i64
                }
            });
        }
        let Some(body) = self.fetched.get(&format!("{prefix}counts")) else {
            return -1;
        };
        if body["ok"] != true {
            return 0;
        }
        // `DX` keeps no counts from an answer without `tabs` (a 202 while the index is built): they stay loading.
        if !body["body"]["tabs"].is_object() {
            return -1;
        }
        body["body"]["tabs"][what]["total_results"]
            .as_i64()
            .unwrap_or(0)
    }

    /// One `modInfoItem` row: a 16px icon, the name and the value or a chevron.
    fn mod_view_item(
        &self,
        icon_view: AnyElement,
        name: &str,
        value: AnyElement,
        weight: f32,
        chevron: bool,
        edge: u8,
    ) -> AnyElement {
        // `edge` bit 1: first row of its group, bit 2: last. The group's 8px corners are drawn by its end rows, because
        // an overflow clip here is a plain rectangle.
        let (first, last) = (edge & 1 != 0, edge & 2 != 0);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(12.))
            .bg(tone(ITEM))
            // `modInfoAction`: a row that opens a view.
            .when(chevron, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(color("--interactive-background-active")))
            })
            .when(first, |row| row.rounded_t(px(8.)))
            .when(last, |row| row.rounded_b(px(8.)))
            .when(!last, |row| row.mb(px(1.)))
            .child(icon_view)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(weight))
                    .text_color(color("--text-default"))
                    .child(name.to_owned()),
            )
            .child(value)
            .when(chevron, |row| {
                row.child(icon("menu_caret_right", 16., "--interactive-icon-default"))
            })
            .into_any_element()
    }

    /// A section's 20px label above its rounded group (`panelSection`, 8px between).
    fn mod_view_section(label: &str, body: AnyElement) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.))
            .child(
                // `label_VhFsFg`, `body-md/medium`: 16px in a 20px line (117.75px for "Mod Permissions").
                div()
                    .h(px(20.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(label.to_owned()),
            )
            .child(
                // `modInfoItemContainer_M3Y1qv`: 8px radius, the rows 1px apart.
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(tone(LINE))
                    .child(body),
            )
            .into_any_element()
    }

    /// `v` of module 956972: a sub-view's header, "Back" with its 20px arrow and the Esc key, both back to the
    /// member's info.
    fn mod_view_back_header(cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.))
            .px(px(16.))
            .bg(tone(HEADER))
            .child(
                // `backButton_CXPwsk`: 4px between the arrow and `heading-sm/semibold`.
                div()
                    .id("mod-view-back")
                    .debug_selector(|| "mod-view-back".into())
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(icon("title_back", 20., "--text-strong"))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::t("13/7kX").to_owned()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.mod_view_release_focus(window, cx);
                        this.mod_view_back(cx);
                    })),
            )
            .child(
                esc_chip("mod-view-back-esc").on_click(cx.listener(|this, _, window, cx| {
                    this.mod_view_release_focus(window, cx);
                    this.mod_view_back(cx);
                })),
            )
            .into_any_element()
    }

    /// `tK` of module 956972: the member's messages of the row (module 229374 over the search's answer), grouped by
    /// channel on `--background-base-lower` cards, the line about blocked and ignored people's results, and the
    /// paginator under them; nothing while the search runs or when it found nothing.
    fn mod_view_history(&self, open: &ModView, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .id("mod-view-history")
            .track_scroll(&open.history_scroll)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            // `innerContainer_Lcors1`: 16px between, 1px under the header, 12px by 16px around.
            .gap(px(16.))
            .mt(px(1.))
            .px(px(16.))
            .py(px(12.))
            .bg(tone(SCROLLER));
        let total = self.mod_view_history_total();
        if let Some(body) = self.mod_view_history_body().filter(|_| total > 0) {
            let (results, threads) = super::search::result_messages(Some(body));
            let guild = self.stores.guild(open.guild);
            // Module 229374 skips a result whose channel is not known.
            let known = |channel: Id| {
                guild.is_some_and(|guild| {
                    guild.channels.iter().any(|known| known.id == channel)
                        || guild.threads.iter().any(|known| known.id == channel)
                }) || threads.iter().any(|(thread, _, _)| *thread == channel)
            };
            let (mut blocked, mut ignored) = (0u64, 0u64);
            let results: Vec<dc_state::Message> = results
                .into_iter()
                .filter(|message| known(message.channel_id))
                .filter(|message| {
                    let (is_blocked, is_ignored) = self.hidden_for_message(message);
                    if is_blocked {
                        blocked += 1;
                    } else if is_ignored {
                        ignored += 1;
                    }
                    open.show_blocked || !(is_blocked || is_ignored)
                })
                .collect();
            let groups = self.search_result_groups(
                &results,
                &threads,
                &[],
                Some(color("--background-base-lower")),
                cx,
            );
            list = list
                .child(div().flex().flex_col().children(groups))
                .when(blocked > 0 || ignored > 0, |list| {
                    list.child(self.blocked_results_line(
                        blocked,
                        ignored,
                        open.show_blocked,
                        |this| {
                            if let Some(open) = this.mod_view.as_mut() {
                                open.show_blocked = !open.show_blocked;
                            }
                        },
                        cx,
                    ))
                })
                .children(
                    self.pager_nav(
                        super::search_pager::Pages::ModView,
                        total,
                        open.offset.unwrap_or(0),
                        cx,
                    )
                    .map(|nav| div().w_full().text_color(color("--text-strong")).child(nav)),
                );
        }
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(list)
            .child(super::menu::menu_scrollbar(open.history_scroll.clone()))
            .into_any_element()
    }

    /// `eF`/`eP` of module 956972: "Moderator Action Log" over the entries about the member in one rounded group;
    /// each row (`ex`) has its title and context, its date, and under them the moderator with the reason, or the
    /// roles that changed. A failed request shows "This is Awkward".
    fn mod_view_audit_log(&self, open: &ModView, cx: &mut Context<Self>) -> AnyElement {
        let failed = open.audit.as_ref().is_some_and(|audit| audit.failed);
        let (entries, users) = open
            .audit
            .as_ref()
            .map_or((&[][..], &[][..]), |audit| {
                (audit.entries.as_slice(), audit.users.as_slice())
            });
        let line = |weight: f32, tint: &str, text: String| {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(weight))
                .text_color(color(tint))
                .child(text)
        };
        let mut rows = div().flex().flex_col().gap(px(1.));
        if open.audit.is_none() {
            // `ep` while `el` loads with no entries: the 32px `SPINNING_CIRCLE` in the middle of a `modInfoItem`
            // (`spinningCircle_3H5mjG` is the row's width), 12px around.
            rows = rows.child(
                div()
                    .id("mod-view-audit-loading")
                    .debug_selector(|| "mod-view-audit-loading".into())
                    .flex()
                    .p(px(12.))
                    .bg(tone(ITEM))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .child(super::command_popout::spinning_circle(32.)),
                    ),
            );
        }
        if failed {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(12.))
                    .bg(tone(ITEM))
                    .child(line(600., "--text-default", dc_intl::t("Ww5Tjy").to_owned()))
                    .child(line(400., "--text-muted", dc_intl::t("tzkaD7").to_owned())),
            );
        }
        for entry in entries {
            let date = {
                use chrono::TimeZone;
                chrono::Local
                    .timestamp_millis_opt(snowflake_ms(entry.id()))
                    .single()
                    .map(|date| date.format("%-m/%-d/%Y").to_string())
                    .unwrap_or_default()
            };
            let moderator = entry.user_id().and_then(|id| {
                let id = id.parse::<Id>().ok()?;
                users
                    .iter()
                    .find(|user| user.id == id)
                    .or_else(|| self.stores.users.get(&id))
                    .cloned()
            });
            let secondary = entry
                .changes_of("reason")
                .next()
                .and_then(|(_, reason)| reason.as_str().map(str::to_owned))
                .or_else(|| audit_role_details(entry));
            let row = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .bg(tone(ITEM))
                .child(
                    div()
                        .flex()
                        .w_full()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .gap(px(4.))
                                .children(audit_title(entry).map(|title| {
                                    line(600., "--text-strong", title)
                                }))
                                .children(audit_context(entry).map(|context| {
                                    line(400., "--text-default", format!("({context})"))
                                })),
                        )
                        .child(line(500., "--text-strong", date).self_end()),
                )
                .children(secondary.map(|text| {
                    // `G`: the moderator under "View Profile" (`mvsi9n`), `username_fMOQCt` with the pointer; a
                    // click opens the profile of a moderator who is a member (`eS.Ko`).
                    let name = moderator.as_ref().map(|user| {
                        let member = self.stores.members.get(open.guild, user.id);
                        let tint = self
                            .stores
                            .guild(open.guild)
                            .zip(member)
                            .and_then(|(known, member)| known.role_color(&member.roles))
                            .map_or_else(|| color("--text-default"), gpui::rgb);
                        let key = format!("mod-view-moderator-{}", entry.id());
                        let selector = key.clone();
                        let user_id = user.id;
                        let name = div()
                            .id(gpui::ElementId::Name(key.clone().into()))
                            .debug_selector(move || selector.clone())
                            .cursor_pointer()
                            .mr(px(4.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(tint)
                            .child(format!(
                                "@{}",
                                self.guild_display_name_in(Some(open.guild), user)
                            ))
                            .when(member.is_some(), |name| {
                                name.on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_full_profile_modal(user_id, cx);
                                }))
                            });
                        self.with_tip(
                            key,
                            super::tooltip::Tip::text(
                                dc_intl::t("mvsi9n"),
                                super::tooltip::Side::Top,
                            ),
                            name,
                            cx,
                        )
                    });
                    div()
                        .flex()
                        .gap(px(4.))
                        .children(name)
                        .child(line(400., "--text-muted", text).flex_1())
                }));
            rows = rows.child(row);
        }
        div()
            .id("mod-view-audit-log")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pl(px(16.))
            .pr(px(24.))
            .pt(px(12.))
            .pb(px(12.))
            .bg(tone(SCROLLER))
            .child(
                // `auditLogSectionLabel_fMOQCt`: `body-sm/medium`, 8px over the group.
                line(500., "--text-default", dc_intl::t("flCxLo").to_owned()).mb(px(8.)),
            )
            .child(
                div()
                    .flex_none()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(tone(LINE))
                    .child(rows),
            )
            .into_any_element()
    }

    /// `t3`/`t1` of module 956972: "All Granted Permissions", one card per permission the member holds with its
    /// title, its category and the Elevated mark, how many grant it, its description and the roles among them
    /// (`getManyRoles` drops the owner's own id, which only counts). With Manage Roles a role opens Server Settings
    /// on it.
    fn mod_view_permissions(
        &self,
        open: &ModView,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = |size: f32, line: f32, weight: f32, tint: &str, value: String| {
            div()
                .text_size(px(size))
                .line_height(px(line))
                .font_weight(FontWeight(weight))
                .text_color(color(tint))
                .child(value)
        };
        // `permissionsItemContainer_6JOTb4`: a column, 12px between.
        let mut list = div().flex().flex_col().gap(px(12.));
        let guild = self.stores.guild(open.guild);
        match (guild, self.stores.members.get(open.guild, open.user)) {
            (Some(guild), Some(member)) => {
                list = list.children(
                    open.permission_search
                        .as_ref()
                        .map(|search| Self::mod_view_permission_field(search, window, cx)),
                );
                let query = open
                    .permission_search
                    .as_ref()
                    .map_or("", |search| search.query.as_str());
                let granted = granted_by(guild, open.user, &member.roles);
                if granted.is_empty() {
                    list = list.child(text(
                        14.,
                        18.,
                        400.,
                        "--text-default",
                        dc_intl::t("DEBGqA").to_owned(),
                    ));
                }
                let manage = self.my_permission(open.guild, None, permissions::MANAGE_ROLES);
                for (flag, ids) in granted {
                    let Some((section, permission)) =
                        permission_spec::GUILD.iter().find_map(|section| {
                            let known = section.permissions.iter().find(|known| known.flag == flag)?;
                            Some((section, known))
                        })
                    else {
                        continue;
                    };
                    let elevated = ELEVATED.contains(&flag);
                    // `t1`'s mark after the category: "Elevated", else "Moderator" for the rest of `tT`.
                    let moderator = !elevated && LISTED.contains(&flag);
                    // A search keeps the cards whose title, description, category or mark holds it.
                    if !query.is_empty() {
                        let mark = if elevated {
                            Some(dc_intl::t("k7Kqj7"))
                        } else if moderator {
                            Some(dc_intl::t("IfqUEM"))
                        } else {
                            None
                        };
                        let found = holds(dc_intl::tr(permission.title), query)
                            || holds(&super::message_text::filled(permission.description), query)
                            || holds(dc_intl::tr(section.title), query)
                            || mark.is_some_and(|mark| holds(mark, query));
                        if !found {
                            continue;
                        }
                    }
                    // `permissionItemRoleContainer_6JOTb4`: wrapped, 8px apart.
                    let mut chips = div().flex().flex_wrap().items_center().gap(px(8.));
                    for &id in &ids {
                        let Some(name) = guild.roles.get(&id).cloned() else {
                            continue;
                        };
                        // `tn.A` over module 417454's role: the role's colour at 0x27 behind it (Primary 300 for a
                        // role without one), `roleChiplet_6JOTb4` 4px around with 4px corners.
                        let info = guild.role_info.get(&id).copied().unwrap_or_default();
                        let tint = if info.color == 0 {
                            color("--primary-300")
                        } else {
                            gpui::rgb(info.color)
                        };
                        let back = Rgba {
                            a: 0x27 as f32 / 255.,
                            ..tint
                        };
                        let guild_id = open.guild;
                        let key = format!("mod-view-role-{flag}-{id}");
                        chips = chips.child(
                            div()
                                .id(gpui::ElementId::Name(key.clone().into()))
                                .debug_selector(move || key.clone())
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .p(px(4.))
                                .rounded(px(4.))
                                .bg(back)
                                .child(div().size(px(12.)).rounded_full().bg(tint))
                                .child(text(12., 16., 500., "--text-default", name).mr(px(4.)))
                                // `editable_6JOTb4`: the pointer for every role but `@everyone`; the click opens
                                // the settings on any of them.
                                .when(manage && id != guild_id, |chip| chip.cursor_pointer())
                                .when(manage, |chip| {
                                    chip.on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_server_settings_at(
                                            guild_id,
                                            super::server_settings::Page::Roles,
                                            cx,
                                        );
                                        this.select_role(id, cx);
                                    }))
                                }),
                        );
                    }
                    // `permissionItemSubheader_6JOTb4`: the category, then a 4px dot and the shield with
                    // "Elevated" (`elevatedPermissionContainer_6JOTb4`, 2px apart) under its tooltip.
                    let subheader = div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(text(12., 16., 400., "--text-muted", dc_intl::tr(section.title).to_owned()))
                        .when(elevated, |line| {
                            let mark = div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(icon("mod_chip_shield", 12., "--text-brand"))
                                .child(text(
                                    12.,
                                    16.,
                                    400.,
                                    "--text-brand",
                                    dc_intl::t("k7Kqj7").to_owned(),
                                ));
                            line.child(
                                div()
                                    .flex_none()
                                    .size(px(4.))
                                    .rounded_full()
                                    .bg(color("--icon-muted")),
                            )
                                .child(self.with_tip(
                                    format!("mod-view-elevated-{flag}"),
                                    super::tooltip::Tip::text(
                                        dc_intl::t("GZvXuP"),
                                        super::tooltip::Side::Top,
                                    ),
                                    mark,
                                    cx,
                                ))
                        })
                        .when(moderator, |line| {
                            line.child(
                                div()
                                    .flex_none()
                                    .size(px(4.))
                                    .rounded_full()
                                    .bg(color("--icon-muted")),
                            )
                                .child(text(
                                    12.,
                                    16.,
                                    400.,
                                    "--text-muted",
                                    dc_intl::t("IfqUEM").to_owned(),
                                ).min_w_0())
                        });
                    let count = dc_intl::format("KmJI4A", &[("roleCount", ids.len().into())]);
                    list = list.child(
                        // `permissionItemContainer_6JOTb4`: `--background-base-lower`, 8px corners, 12px around
                        // and between; an elevated one adds `--elevation-stroke`.
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                            .when(elevated, |card| {
                                card.shadow(vec![super::timeout_banner::elevation_stroke()])
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .min_w(px(0.))
                                            .child(text(
                                                16.,
                                                20.,
                                                500.,
                                                "--text-strong",
                                                dc_intl::tr(permission.title).to_owned(),
                                            ))
                                            .child(subheader),
                                    )
                                    .child(text(14., 18., 500., "--text-default", count)),
                            )
                            .child(text(
                                14.,
                                18.,
                                400.,
                                "--text-subtle",
                                super::message_text::filled(permission.description).to_string(),
                            ))
                            .child(chips),
                    );
                }
            }
            (Some(_), None) => {
                list = list.child(text(
                    14.,
                    18.,
                    400.,
                    "--text-muted",
                    dc_intl::t("UsD2YP").to_owned(),
                ));
            }
            (None, _) => {}
        }
        div()
            .id("mod-view-permissions")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            // `permissionsGroupContainer_6JOTb4`: 16px around.
            .p(px(16.))
            .bg(tone(SCROLLER))
            .child(
                // The fieldset's legend (module 270003): `body-lg/medium`, 12px over the list.
                text(20., 24., 500., "--text-strong", dc_intl::t("BBWnpr").to_owned()).mb(px(12.)),
            )
            .child(list)
            .into_any_element()
    }

    /// `t3`'s search field, module 683438 at size `sm`: 32 tall with 8px corners and a 1px `--input-border-default`
    /// (`--input-border-hover` under the pointer, the 2px `--input-border-active` ring with focus), the 16px
    /// magnifying glass in a 22px box, the text at `body-sm/normal`, and while it holds text the clear button (16px
    /// `CircleXIcon`, `--icon-subtle`, `--icon-strong` under the pointer).
    fn mod_view_permission_field(
        search: &PermissionSearch,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor = search.editor.clone();
        let focused = editor.read(cx).focus_handle(cx).is_focused(window);
        let filled = !editor.read(cx).text().is_empty();
        let border = if focused { 2. } else { 1. };
        div()
            .id("mod-view-permission-search")
            .debug_selector(|| "mod-view-permission-search".into())
            .flex_none()
            .h(px(32.))
            .rounded(px(8.))
            .border(px(border))
            .border_color(color(if focused {
                "--input-border-active"
            } else {
                "--input-border-default"
            }))
            .when(!focused, |field| {
                field.hover(|style| style.border_color(color("--input-border-hover")))
            })
            .bg(color("--input-background-default"))
            // 4px inside the 1px border at the start; at the end 4px only before the clear button, else the
            // text's own 12px.
            .pl(px(5. - border))
            .pr(px(if filled { 5. - border } else { 0. }))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("search", 16., "--input-icon-default")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(18.))
                    .overflow_hidden()
                    .when(!filled, |input| input.pr(px(13. - border)))
                    .child(editor),
            )
            .when(filled, |field| {
                field.child(
                    div()
                        .id("mod-view-permission-search-clear")
                        .debug_selector(|| "mod-view-permission-search-clear".into())
                        .group("mod-view-permission-search-clear")
                        .size(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .child(icon("circle_x_small", 16., "--icon-subtle").group_hover(
                            "mod-view-permission-search-clear",
                            |style| style.text_color(color("--icon-strong")),
                        ))
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.mod_view_clear_permission_search(window, cx);
                        })),
                )
            })
            .into_any_element()
    }

    /// The panel as it slides in and out beside a page of its server.
    pub(super) fn mod_view_side(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use super::motion::side_panel::{Slot, snap, step, wrap};
        if !self.mod_view_here() {
            snap(Slot::ModView, false, 0.);
            return None;
        }
        let frame = step(Slot::ModView, true, 480.)?;
        Some(wrap(frame, self.mod_view_panel(window, cx)?))
    }

    /// The panel itself, beside the chat in place of the member list.
    pub(super) fn mod_view_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.mod_view.as_ref()?;
        let (guild_id, user_id) = (open.guild, open.user);
        // The panel belongs to its server (official keeps one per server): beside another server's chat it waits.
        if self.guild != Some(guild_id) {
            return None;
        }
        let guild = self.stores.guild(guild_id)?;
        open.drawn.set(true);
        let user = self
            .stores
            .users
            .get(&user_id)
            .cloned()
            .or_else(|| {
                self.stores
                    .current_user
                    .clone()
                    .filter(|current| current.id == user_id)
            })
            .unwrap_or_default();
        let member = self.stores.members.get(guild_id, user_id);
        let roles: Vec<Id> = member
            .map(|member| member.roles.clone())
            .unwrap_or_default();
        let total = member_permissions(guild, user_id, &roles);
        let chips = chip_titles(total);
        let all = if total == permissions::ALL {
            ALL_COUNT
        } else {
            total.count_ones() as usize
        };
        let avatar = self.images.get(&avatar_source(&user).0).cloned();
        let presence = if self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == user_id)
        {
            self.live_status().to_owned()
        } else {
            self.stores
                .known_status(user_id)
                .cloned()
                .unwrap_or_else(|| "offline".to_owned())
        };
        // `modInfoItemIcon_M3Y1qv`: 16px; the Server Join Date row shows the server's icon (`guildIcon_4sPjw-`,
        // `iconSizeSmol`: 16px, its acronym at 8px when it has no picture).
        let glyph =
            |name: &'static str| icon(name, 16., "--interactive-icon-default").into_any_element();
        let guild_glyph = match self.images.get(&format!("guild:{guild_id}")).cloned() {
            Some(picture) => img(picture).size(px(16.)).rounded_full().into_any_element(),
            None => div()
                .size(px(16.))
                .flex_none()
                .rounded_full()
                .bg(tone(ITEM))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(8.))
                .line_height(px(10.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .child(crate::emoji_font::name(guild.acronym()))
                .into_any_element(),
        };

        // The member card: names on the left, the close button on the right.
        let top = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(72.))
            .px(px(8.))
            .pt(px(12.))
            .pb(px(12.))
            .bg(tone(CARD))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        // `memberAvatar_ebzPvR`: 48px, the status in a 12px dot at its corner (the 57px mask).
                        div()
                            .relative()
                            .size(px(48.))
                            .flex_none()
                            .children(avatar.map(|image| img(image).size(px(48.)).rounded_full()))
                            .child(card_status_dot(&presence)),
                    )
                    .child(
                        // `memberNameAndTagContainer_ebzPvR`: its top is the avatar's (names at y 52 and 76).
                        div()
                            .min_w_0()
                            .self_start()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(24.))
                                    .text_size(px(20.))
                                    .line_height(px(24.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(crate::emoji_font::name(user.display_name().to_owned())),
                            )
                            .child(
                                div()
                                    .h(px(20.))
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(user.username.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .id("mod-view-close")
                    .debug_selector(|| "mod-view-close".into())
                    .p(px(4.))
                    .cursor_pointer()
                    .child(icon("mod_close", 24., "--text-strong"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.mod_view_release_focus(window, cx);
                        this.close_mod_view();
                        cx.notify();
                    })),
            );

        // Message, Kick, Ban, Timeout, Copy ID (`nO`): tabs with 1px between (`bottomRowAction`). Kick and Timeout
        // show only for a member of the server; a tab without its permission over the person is dimmed
        // (`bottomRowActionDisabled`) and takes no click. Kick, Ban and Timeout open the confirmations the member's
        // context menu opens.
        let me = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|current| current.id == user_id);
        let gates = self.mod_view_gates(guild_id, user_id, user.bot);
        let timed_out_now = self.is_in_timeout(guild_id, user_id);
        let tab = |id: &'static str, glyph: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_1()
                .h(px(48.))
                .flex()
                .items_center()
                .justify_center()
                // The disabled ones sit on the grey wash of `innerBottomRowAction` with a half-faded icon; Copy ID is
                // plain on the card's colour with the white icon (menus2/mod-view-self: 112/115/127 and 246).
                .bg(tone(if enabled { CARD } else { ACTIONS }))
                .when(enabled, |tab| {
                    tab.cursor_pointer()
                        .hover(|style| style.bg(color("--interactive-background-selected")))
                })
                .child(div().when(!enabled, |glyph| glyph.opacity(0.6)).child(icon(
                    glyph,
                    24.,
                    if enabled {
                        "--text-strong"
                    } else {
                        "--interactive-icon-default"
                    },
                )))
        };
        let actions = div()
            .flex()
            .gap(px(1.))
            .mt(px(1.))
            .child(
                tab("mod-view-message", "mod_tab_message", !me).when(!me, |tab| {
                    tab.on_click(cx.listener(move |this, _, _, cx| {
                        this.mod_view = None;
                        this.open_dm_with(user_id, cx);
                    }))
                }),
            )
            .when(member.is_some(), |row| {
                row.child(
                    tab("mod-view-kick", "mod_tab_kick", gates.kick).when(gates.kick, |tab| {
                        tab.on_click(cx.listener(move |this, _, window, cx| {
                            this.open_member_action(
                                super::member_actions::Kind::Kick,
                                guild_id,
                                user_id,
                                window,
                                cx,
                            );
                        }))
                    }),
                )
            })
            .child(
                tab("mod-view-ban", "mod_tab_ban", gates.ban).when(gates.ban, |tab| {
                    tab.on_click(cx.listener(move |this, _, window, cx| {
                        this.open_member_action(
                            super::member_actions::Kind::Ban,
                            guild_id,
                            user_id,
                            window,
                            cx,
                        );
                    }))
                }),
            )
            .when(member.is_some(), |row| {
                row.child(
                    tab("mod-view-timeout", "mod_tab_timeout", gates.moderate).when(
                        gates.moderate,
                        |tab| {
                            tab.on_click(cx.listener(move |this, _, window, cx| {
                                if timed_out_now {
                                    this.open_remove_timeout(guild_id, user_id, window, cx);
                                } else {
                                    this.open_member_action(
                                        super::member_actions::Kind::Timeout,
                                        guild_id,
                                        user_id,
                                        window,
                                        cx,
                                    );
                                }
                            }))
                        },
                    ),
                )
            })
            .child(
                tab("mod-view-copy-id", "mod_tab_copy_id", true).on_click(cx.listener(
                    move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(user_id.to_string()));
                    },
                )),
            );
        let card = div()
            .flex()
            .flex_col()
            .flex_none()
            .rounded(px(8.))
            .overflow_hidden()
            .child(top)
            .child(actions);

        // Server Activity.
        let number = |value: i64| {
            if value < 0 {
                div().into_any_element()
            } else {
                div()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--interactive-text-default"))
                    .child(count_text(value))
                    .into_any_element()
            }
        };
        let audit = self.mod_view_count(open, "audit");
        // A row with something to show opens the member's messages of its kind (`onNavigate` when the count is
        // above 0).
        let activity_row = |kind: Activity, glyph_name: &'static str, name: &str, edge: u8| {
            let count = self.mod_view_count(open, kind.name());
            let row = self.mod_view_item(
                glyph(glyph_name),
                name,
                number(count),
                600.,
                count > 0,
                edge,
            );
            let id = match kind {
                Activity::Messages => "mod-view-messages",
                Activity::Links => "mod-view-links",
                Activity::Media => "mod-view-media",
            };
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .child(row)
                .when(count > 0, |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.mod_view_open_history(kind, cx);
                    }))
                })
        };
        let activity = Self::mod_view_section(
            dc_intl::tr("Server Activity"),
            div()
                .flex()
                .flex_col()
                .child(activity_row(
                    Activity::Messages,
                    "mod_info_messages",
                    dc_intl::tr("Messages"),
                    1,
                ))
                .child(activity_row(Activity::Links, "mod_info_links", dc_intl::tr("Links"), 0))
                .child(activity_row(Activity::Media, "mod_info_media", dc_intl::tr("Media"), 0))
                .child({
                    // `tp`: the row opens the entries once they came and there are some; a failed request says so in
                    // the critical colour.
                    let failed = open.audit.as_ref().is_some_and(|audit| audit.failed);
                    let value = if failed {
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-feedback-critical"))
                            .child(dc_intl::t("Ww5Tjy").to_owned())
                            .into_any_element()
                    } else {
                        number(audit)
                    };
                    div()
                        .id("mod-view-audit")
                        .debug_selector(|| "mod-view-audit".into())
                        .child(self.mod_view_item(
                            glyph("role_shield"),
                            dc_intl::t("SPWLyT"),
                            value,
                            600.,
                            audit > 0,
                            2,
                        ))
                        .when(audit > 0, |row| {
                            row.on_click(cx.listener(|this, _, _, cx| {
                                this.mod_view_open_audit_log(cx);
                            }))
                        })
                })
                .into_any_element(),
        );

        // Mod Permissions: the title row with `All (n)`, then the chips in a group.
        let chip_list = if chips.is_empty() {
            div()
                .text_size(px(14.))
                .text_color(color("--text-feedback-positive"))
                .child(dc_intl::tr("No Mod Permissions"))
                .into_any_element()
        } else {
            let mut wrap = div().flex().flex_wrap().gap(px(8.)).w_full();
            for (title, elevated) in chips {
                wrap = wrap.child(
                    div()
                        .h(px(24.))
                        .px(px(4.))
                        .gap(px(4.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        // `elevatedPermission_whSvVg`: 0.2 of the grey with the shield, 0.12 without.
                        .bg(gpui::rgba(if elevated { 0x97979f33 } else { 0x97979f1f }))
                        .when(elevated, |chip| {
                            chip.child(icon("mod_chip_shield", 16., "--text-brand"))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--interactive-text-default"))
                                .child(title),
                        ),
                );
            }
            wrap.into_any_element()
        };
        let permissions_section = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(20.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr("Mod Permissions")),
                    )
                    .child(
                        div()
                            .id("mod-view-all-permissions")
                            .debug_selector(|| "mod-view-all-permissions".into())
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mod_view_open_permissions(cx);
                            }))
                            .flex()
                            .items_center()
                            // `viewAllPermissions_whSvVg`: `body-sm/medium`, 14px.
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--interactive-text-default"))
                            .child(dc_intl::msg!("0x6aTm", count = all))
                            .child(icon("menu_caret_right", 16., "--interactive-icon-default")),
                    ),
            )
            .child(
                div()
                    .rounded(px(8.))
                    .bg(tone(ITEM))
                    .p(px(12.))
                    .child(chip_list),
            );

        // Roles: the highest role's chip first, the rest after it (`ta`).
        // 26px tall: the golden card is 50px with 12px padding.
        let mut role_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .min_h(px(26.))
            .gap(px(4.));
        let mut held: Vec<Id> = roles
            .iter()
            .copied()
            .filter(|id| *id != guild_id && guild.roles.contains_key(id))
            .collect();
        held.sort_by_key(|id| {
            std::cmp::Reverse(guild.role_info.get(id).map_or(0, |info| info.position))
        });
        for (index, id) in held.iter().enumerate() {
            let info = guild.role_info.get(id).copied().unwrap_or_default();
            let tint = if info.color == 0 {
                color("--primary-300")
            } else {
                gpui::rgb(info.color)
            };
            role_row = role_row.child(
                div()
                    .h(px(22.))
                    .px(px(4.))
                    .gap(px(4.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(gpui::rgba(
                        (info.color << 8) | if index == 0 { 0x99 } else { 0x33 },
                    ))
                    .bg(gpui::rgba((info.color << 8) | 0x27))
                    .child(div().size(px(12.)).rounded_full().bg(tint))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-default"))
                            .child(guild.roles.get(id).cloned().unwrap_or_default()),
                    ),
            );
        }
        // With Manage Roles, the "+" (`addRoleContainer_4sPjw-`) under its "Add Role" tooltip: `Cy` of module 189552
        // opens `guild-moderation-roles` (module 414506) where it was clicked.
        if self.my_permission(guild_id, None, permissions::MANAGE_ROLES) {
            let add = div()
                .id("mod-view-add-role")
                .debug_selector(|| "mod-view-add-role".into())
                .cursor_pointer()
                .child(icon("mod_add_role", 20., "--interactive-text-default"))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_context_menu(
                        super::context_menu::Target::ModerationRoles {
                            guild: guild_id,
                            user: user_id,
                        },
                        event.position(),
                        cx,
                    );
                }));
            role_row = role_row.child(self.with_tip(
                "mod-view-add-role",
                super::tooltip::Tip::text(dc_intl::t("ljnBlo"), super::tooltip::Side::Top),
                add,
                cx,
            ));
        }
        let roles_section = Self::mod_view_section(
            dc_intl::tr("Roles"),
            div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(tone(ITEM))
                .child(role_row)
                .into_any_element(),
        );

        // Account (`te`): verification, Discord and server join dates, the join method.
        let mark = div()
            .child(icon("checkmark_large", 16., "--status-positive"))
            .into_any_element();
        let text = |value: String| {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-default"))
                .child(value)
                .into_any_element()
        };
        let created = (user_id >> 22) as i64 + 1_420_070_400_000;
        let joined = member
            .and_then(|member| member.joined_at.as_deref())
            .and_then(|joined| chrono::DateTime::parse_from_rfc3339(joined).ok())
            .map(|time| time.timestamp_millis())
            .map(short_date)
            .unwrap_or_default();
        let account = Self::mod_view_section(
            dc_intl::tr("Account"),
            div()
                .flex()
                .flex_col()
                .child(self.mod_view_item(
                    glyph("mod_info_verified"),
                    dc_intl::tr("Passed Verification Level"),
                    mark,
                    500.,
                    false,
                    1,
                ))
                .child(self.mod_view_item(
                    glyph("sb_discord"),
                    dc_intl::tr("Discord Join Date"),
                    text(short_date(created)),
                    500.,
                    false,
                    0,
                ))
                .child(self.mod_view_item(
                    guild_glyph,
                    dc_intl::tr("Server Join Date"),
                    text(joined),
                    500.,
                    false,
                    0,
                ))
                .child(self.mod_view_item(
                    glyph("mod_info_join_method"),
                    dc_intl::tr("Join Method"),
                    self.mod_view_join_method(guild_id, user_id, cx),
                    500.,
                    false,
                    2,
                ))
                .into_any_element(),
        );

        // Signals (`tM` of module 956972): Unusual DM Activity (`unusualDMActivityUntil`, how long ago) and Timed Out
        // (the timeout's countdown), shown when either applies.
        let now = chrono::Utc::now().timestamp_millis();
        let at = |value: Option<&str>| {
            value
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|time| time.timestamp_millis())
        };
        let unusual = at(member.and_then(|member| member.unusual_dm_activity_until.as_deref()));
        let timed_out = at(member.and_then(|member| member.timeout_until.as_deref()))
            .filter(|until| *until > now);
        let strong_text = |value: String| {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-default"))
                .child(value)
                .into_any_element()
        };
        let signals = (unusual.is_some() || timed_out.is_some()).then(|| {
            let mut rows = Vec::new();
            if let Some(since) = unusual {
                rows.push((
                    "mod_info_chat_warning",
                    dc_intl::t!("ZRnON3"),
                    signal_age((now - since).div_euclid(1_000)),
                ));
            }
            if let Some(until) = timed_out {
                rows.push((
                    "mod_info_clock_warning",
                    dc_intl::t!("TJ8/tE"),
                    timeout_left(now, until),
                ));
            }
            let count = rows.len();
            let list = rows.into_iter().enumerate().fold(
                div().flex().flex_col(),
                |list, (index, (glyph_name, name, value))| {
                    let edge = u8::from(index == 0) | (u8::from(index + 1 == count) << 1);
                    list.child(self.mod_view_item(
                        glyph(glyph_name),
                        name,
                        strong_text(value),
                        600.,
                        false,
                        edge,
                    ))
                },
            );
            Self::mod_view_section(dc_intl::t!("7V3759"), list.into_any_element())
        });

        // The "Mod View" card: its 48px header with the refresh button and the Esc key, then the scroller.
        let refresh = move |this: &mut Self, cx: &mut Context<Self>| {
            this.request_mod_view(guild_id, user_id);
            cx.notify();
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.))
            .px(px(16.))
            .bg(tone(HEADER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(
                        "mod_header_mod_view",
                        16.,
                        "--interactive-icon-default",
                    ))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr("Mod View")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("mod-view-refresh")
                            .debug_selector(|| "mod-view-refresh".into())
                            .cursor_pointer()
                            .child(icon("mod_refresh", 16., "--interactive-icon-default"))
                            .on_click(cx.listener(move |this, _, _, cx| refresh(this, cx))),
                    )
                    .child(esc_chip("mod-view-esc").on_click(cx.listener(|this, _, _, cx| {
                        this.mod_view = None;
                        cx.notify();
                    }))),
            );
        let scroll = open.scroll.clone();
        let body = div()
            .id("mod-view-scroll")
            .track_scroll(&scroll)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(20.))
            // `innerContainer_4sPjw-`: 16px left, 16px right plus the 8px scrollbar gutter, 12px above.
            .pl(px(16.))
            .pr(px(24.))
            .pt(px(12.))
            .pb(px(12.))
            .bg(tone(SCROLLER))
            .children(signals)
            .child(activity)
            .child(permissions_section)
            .child(roles_section)
            .child(account);
        let info = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(body)
            .child(super::menu::menu_scrollbar(scroll.clone()));
        let sections = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .rounded(px(8.))
            .overflow_hidden()
            .map(|sections| match open.panel {
                Panel::Info => sections.child(header).child(info),
                Panel::History(_) => sections
                    .child(Self::mod_view_back_header(cx))
                    .child(self.mod_view_history(open, cx)),
                Panel::AuditLog => sections
                    .child(Self::mod_view_back_header(cx))
                    .child(self.mod_view_audit_log(open, cx)),
                Panel::Permissions => sections
                    .child(Self::mod_view_back_header(cx))
                    .child(self.mod_view_permissions(open, window, cx)),
            });

        Some(
            div()
                .flex_none()
                .w(px(480.))
                .h_full()
                .pl(px(8.))
                .child(
                    div()
                        .size_full()
                        .rounded_tl(px(8.))
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(tone(FRAME_TOP), 0.),
                            linear_color_stop(tone(FRAME_BOTTOM), 1.),
                        ))
                        .child(card)
                        .child(sections),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_view_needs_one_moderation_permission() {
        assert!(!has_access(0));
        assert!(!has_access(
            permissions::SEND_MESSAGES | permissions::VIEW_CHANNEL | permissions::MANAGE_CHANNELS
        ));
        for bit in [
            permissions::ADMINISTRATOR,
            permissions::MANAGE_GUILD,
            permissions::BAN_MEMBERS,
            permissions::KICK_MEMBERS,
            permissions::MODERATE_MEMBERS,
            permissions::MANAGE_ROLES,
            permissions::MANAGE_NICKNAMES,
        ] {
            assert!(has_access(bit | permissions::SEND_MESSAGES));
        }
    }

    #[test]
    fn signals_read_as_the_official_relative_time_and_countdown() {
        assert_eq!(signal_age(-500), "just now");
        assert_eq!(signal_age(59), "just now");
        assert_eq!(signal_age(60), "1 min ago");
        assert_eq!(signal_age(7_300), "2 hrs ago");
        assert_eq!(signal_age(3 * 86_400), "3 days ago");
        assert_eq!(signal_age(2_592_000), "1 month ago");
        assert_eq!(signal_age(31_104_000 * 2), "2 years ago");
        let hour = 3_600_000;
        assert_eq!(
            timeout_left(0, 2 * hour + 3 * 60_000 + 4_000),
            "02h 03m 04s"
        );
        assert_eq!(timeout_left(0, 26 * hour), "01d 02h 00m 00s");
        assert_eq!(timeout_left(0, 1_000), "00h 00m 01s");
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(count_text(0), "0");
        assert_eq!(count_text(1234567), "1,234,567");
    }

    #[test]
    fn an_administrator_lists_all_fifteen_in_spec_order() {
        let titles = chip_titles(permissions::ALL);
        let names: Vec<&str> = titles.iter().map(|(title, _)| *title).collect();
        assert_eq!(names.first(), Some(&"Manage Channels"));
        assert_eq!(names.last(), Some(&"Administrator"));
        assert_eq!(titles.iter().filter(|(_, elevated)| *elevated).count(), 9);
    }

    #[test]
    fn nothing_granted_lists_nothing() {
        assert!(chip_titles(0).is_empty());
    }

    #[test]
    fn audit_rows_read_as_module_898472() {
        let entry = |raw: serde_json::Value| {
            super::super::server_audit::merged_entries(&[raw])
                .pop()
                .unwrap()
        };
        // Snowflake 1300000000000000000 is 2024-10-27T07:35:52.832Z; the timeout ends an hour later.
        let timeout = entry(serde_json::json!({
            "id": "1300000000000000000", "action_type": 24, "user_id": "1",
            "changes": [{"key": "communication_disabled_until", "new_value": "2024-10-27T08:35:52.832+00:00"}]
        }));
        assert_eq!(audit_title(&timeout).as_deref(), Some("Timed Out"));
        assert_eq!(audit_context(&timeout).as_deref(), Some("1 hour"));
        let lifted = entry(serde_json::json!({
            "id": "1300000000000000000", "action_type": 24,
            "changes": [{"key": "communication_disabled_until", "old_value": "2024-10-27T08:35:52.832+00:00"}]
        }));
        assert_eq!(audit_context(&lifted).as_deref(), Some("Removed"));
        let roles = entry(serde_json::json!({
            "id": "1300000000000000000", "action_type": 25,
            "changes": [
                {"key": "$add", "new_value": [{"id": "5", "name": "Mods"}, {"id": "6", "name": "Pals"}]},
                {"key": "$remove", "new_value": [{"id": "7", "name": "Old"}]}
            ]
        }));
        assert_eq!(audit_context(&roles).as_deref(), Some("Roles Modified"));
        assert_eq!(
            audit_role_details(&roles).as_deref(),
            Some("(Added) Mods, Pals\n(Removed) Old")
        );
        let kick = entry(serde_json::json!({"id": "1300000000000000000", "action_type": 20}));
        assert_eq!(audit_context(&kick), None);
        assert!(audit_title(&kick).is_some());
    }

    #[test]
    fn permissions_list_what_grants_them() {
        let mut guild = dc_state::Guild {
            id: 10,
            ..Default::default()
        };
        guild.roles.insert(10, "@everyone".to_owned());
        guild.roles.insert(20, "Mods".to_owned());
        guild.roles.insert(30, "Admins".to_owned());
        guild.role_permissions.insert(10, permissions::VIEW_CHANNEL);
        guild.role_permissions.insert(20, permissions::KICK_MEMBERS);
        guild.role_permissions.insert(30, permissions::ADMINISTRATOR);
        let granted = granted_by(&guild, 7, &[20]);
        assert!(granted.contains(&(permissions::KICK_MEMBERS, vec![20])));
        assert!(granted.contains(&(permissions::VIEW_CHANNEL, vec![10])));
        assert!(!granted.iter().any(|(flag, _)| *flag == permissions::BAN_MEMBERS));
        let admin = granted_by(&guild, 7, &[20, 30]);
        assert!(admin.contains(&(permissions::KICK_MEMBERS, vec![20, 30])));
        assert!(admin.contains(&(permissions::BAN_MEMBERS, vec![30])));
        guild.owner_id = Some(7);
        let owned = granted_by(&guild, 7, &[20]);
        assert!(owned.contains(&(permissions::BAN_MEMBERS, vec![7])));
        assert!(owned.contains(&(permissions::KICK_MEMBERS, vec![20, 7])));
    }

    #[test]
    fn join_sources_read_as_module_589935() {
        let label = |entry: serde_json::Value| join_label(&entry);
        assert_eq!(
            label(serde_json::json!({"join_source_type": 5, "source_invite_code": "abc123"})),
            Some(("abc123".to_owned(), Some("member_invite_link")))
        );
        assert_eq!(
            label(serde_json::json!({"join_source_type": 1})),
            Some(("Bot Invite".to_owned(), Some("oauth_entry_robot")))
        );
        assert_eq!(
            label(serde_json::json!({"join_source_type": 7, "source_invite_code": "ab"})).map(|(text, _)| text),
            Some("Manual Verification (ab)".to_owned())
        );
        assert_eq!(
            label(serde_json::json!({"join_source_type": 2, "integration_type": "twitch"})),
            Some(("Twitch (Integration)".to_owned(), None))
        );
        assert_eq!(label(serde_json::json!({"join_source_type": 0})), None);
        assert_eq!(label(serde_json::json!({"user_id": "7"})), None);
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::{RequestQueue, request_channel};
    use gpui::{
        Entity, KeyDownEvent, Keystroke, PlatformInput, TestAppContext, VisualTestContext,
    };
    use serde_json::json;

    const GUILD: Id = 1000;
    const CHANNEL: Id = 2000;
    const MEMBER: Id = 7;
    /// The member's role, below ours.
    const MEMBER_ROLE: Id = 3000;
    /// Our role.
    const MOD_ROLE: Id = 3001;

    fn run(test: fn(&mut TestAppContext)) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                test(&mut app);
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn drain(queue: &mut RequestQueue) -> Vec<Request> {
        std::iter::from_fn(|| queue.try_recv()).collect()
    }

    /// A 1280x720 window on a server where our role holds `granted`, Mod View open on member 7 and the requests of
    /// opening it drained.
    fn setup(
        app: &mut TestAppContext,
        granted: u64,
    ) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        crate::ui::motion::reset_for_tests();
        crate::ui::motion::set_window_active(true);
        crate::ui::motion::freeze(Some(1000.));
        crate::ui::motion::begin_frame(true);
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
        cx.simulate_resize(gpui::size(px(1280.), px(720.)));
        root.update(cx, |root, cx| {
            root.setting_choices
                .insert("sync_reduced_motion", crate::ui::settings::Choice::On(false));
            root.setting_choices
                .insert("reduced_motion", crate::ui::settings::Choice::On(true));
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "grace"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"id": GUILD.to_string(), "name": "Fixture", "owner_id": "99"},
                        "roles": [
                            {"id": GUILD.to_string(), "name": "@everyone", "permissions": "1024", "position": 0},
                            {"id": MEMBER_ROLE.to_string(), "name": "Members", "permissions": "0", "position": 1},
                            {"id": MOD_ROLE.to_string(), "name": "Mods", "permissions": granted.to_string(), "position": 2}
                        ],
                        "channels": [{"id": CHANNEL.to_string(), "type": 0, "name": "general", "position": 0}]
                    }],
                    "merged_members": [[{"user_id": "1", "roles": [MOD_ROLE.to_string()]}]],
                    "private_channels": []
                }),
            );
            root.stores.dispatch(
                "GUILD_MEMBERS_CHUNK",
                &json!({
                    "guild_id": GUILD.to_string(),
                    "members": [{
                        "user": {"id": MEMBER.to_string(), "username": "ada"},
                        "roles": [MEMBER_ROLE.to_string()],
                        "joined_at": "2025-03-14T12:00:00+00:00"
                    }]
                }),
            );
            root.guild = Some(GUILD);
            root.channel = Some(CHANNEL);
            root.open_mod_view(GUILD, MEMBER, cx);
        });
        cx.run_until_parked();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        drain(&mut queue);
        (root, queue, cx)
    }

    fn press(cx: &mut VisualTestContext, stroke: &'static str) {
        let keystroke = Keystroke::parse(stroke).unwrap();
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        });
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    #[test]
    fn a_click_on_the_close_button_reaches_it() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            click(cx, "mod-view-close");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
        });
    }

    #[test]
    fn the_esc_key_passes_a_mod_view_that_is_not_drawn() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            root.update(cx, |root, cx| {
                root.guild = None;
                root.channel = None;
                cx.notify();
            });
            cx.run_until_parked();
            press(cx, "escape");
            assert!(
                root.read_with(cx, |root, _| root.mod_view.is_some()),
                "Esc away from the panel's server leaves it alone"
            );
            root.update(cx, |root, cx| {
                root.guild = Some(GUILD);
                root.channel = Some(CHANNEL);
                cx.notify();
            });
            cx.run_until_parked();
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
        });
    }

    #[test]
    fn the_esc_key_closes_mod_view_from_the_message_box() {
        run(|app| {
            let (root, _queue, cx) =
                setup(app, permissions::KICK_MEMBERS | permissions::SEND_MESSAGES);
            let focused = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    let composer = root.read(cx).composer.clone();
                    composer.read(cx).focus_handle(cx).is_focused(window)
                })
            };
            root.update_in(cx, |root, window, cx| root.focus_composer(window, cx));
            cx.run_until_parked();
            assert!(focused(cx));
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
            assert!(focused(cx));
        });
    }

    #[test]
    fn closing_mod_view_and_turning_pages_let_go_of_the_answers() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            let kept = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    let mut keys: Vec<String> = root
                        .fetched
                        .keys()
                        .filter(|key| key.starts_with(KEY_PREFIX))
                        .cloned()
                        .collect();
                    keys.sort();
                    keys
                })
            };
            root.update(cx, |root, cx| {
                root.mod_view_open_history(Activity::Links, cx);
                for page in [0, 25] {
                    root.mod_view_fetched(
                        &Root::history_key(GUILD, MEMBER, Activity::Links, (page > 0).then_some(page)),
                        json!({"messages": [], "total_results": 60}),
                        cx,
                    );
                }
                root.mod_view_page(3, cx);
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:counts"),
                    json!({"total_results": 0}),
                    cx,
                );
            });
            let history: Vec<String> = kept(&root, cx)
                .into_iter()
                .filter(|key| key.contains(":history:"))
                .collect();
            assert!(history.is_empty(), "turning to page 3 keeps no other page: {history:?}");
            click(cx, "mod-view-close");
            assert_eq!(kept(&root, cx), Vec::<String>::new());
        });
    }

    /// A Rest request of the queue as (method, route).
    fn rests(queue: &mut RequestQueue) -> Vec<(String, String)> {
        drain(queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::Rest { method, route, .. } => Some((method.to_string(), route)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn kick_ban_and_timeout_open_the_confirmations_and_send_nothing_before_them() {
        run(|app| {
            let granted = permissions::KICK_MEMBERS
                | permissions::BAN_MEMBERS
                | permissions::MODERATE_MEMBERS;
            let (root, mut queue, cx) = setup(app, granted);
            for (selector, kind) in [
                ("mod-view-kick", super::super::member_actions::Kind::Kick),
                ("mod-view-ban", super::super::member_actions::Kind::Ban),
                ("mod-view-timeout", super::super::member_actions::Kind::Timeout),
            ] {
                click(cx, selector);
                let open = root.read_with(cx, |root, _| {
                    root.member_action.as_ref().map(|dialog| dialog.target())
                });
                assert_eq!(open, Some((kind, GUILD, MEMBER)), "{selector}");
                assert!(rests(&mut queue).is_empty(), "{selector} sent before confirming");
                root.update(cx, |root, cx| {
                    root.member_action = None;
                    cx.notify();
                });
                cx.run_until_parked();
            }
        });
    }

    #[test]
    fn a_tab_without_its_permission_takes_no_click() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            click(cx, "mod-view-ban");
            click(cx, "mod-view-timeout");
            assert!(root.read_with(cx, |root, _| root.member_action.is_none()));
            click(cx, "mod-view-kick");
            assert!(root.read_with(cx, |root, _| root.member_action.is_some()));
            assert!(rests(&mut queue).is_empty());
        });
    }

    #[test]
    fn message_closes_the_panel_and_opens_the_conversation() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            click(cx, "mod-view-message");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
            let opened = drain(&mut queue).into_iter().any(|request| {
                matches!(request, Request::Rest { route, body: Some(body), .. }
                    if route == "/users/@me/channels" && body["recipients"] == json!([MEMBER.to_string()]))
            });
            assert!(opened);
        });
    }

    #[test]
    fn join_method_asks_for_the_supplemental_member_and_the_inviter_opens_mod_view() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            click(cx, "mod-view-refresh");
            let asked = drain(&mut queue).into_iter().any(|request| {
                matches!(request, Request::Rest { method, route, body: Some(body), .. }
                    if method == reqwest::Method::POST
                        && route == format!("/guilds/{GUILD}/members/supplemental")
                        && body == json!({"user_ids": [MEMBER.to_string()]}))
            });
            assert!(asked);
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:supplemental"),
                    json!({"ok": true, "status": 200, "body": [{
                        "user_id": MEMBER.to_string(),
                        "source_invite_code": "abc123",
                        "join_source_type": 5,
                        "inviter_id": "8"
                    }]}),
                    cx,
                );
            });
            cx.run_until_parked();
            let inviter_asked = drain(&mut queue).into_iter().any(|request| {
                matches!(request, Request::GuildMembers { user_ids, .. } if user_ids == vec![8])
            });
            assert!(inviter_asked);
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_MEMBERS_CHUNK",
                    &json!({"guild_id": GUILD.to_string(), "members": [
                        {"user": {"id": "8", "username": "lin"}, "roles": []}
                    ]}),
                );
                cx.notify();
            });
            // The Account section is under the fold at 720px.
            root.update(cx, |root, cx| {
                if let Some(open) = root.mod_view.as_ref() {
                    open.scroll.scroll_to_bottom();
                }
                cx.notify();
            });
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            click(cx, "mod-view-inviter");
            assert_eq!(
                root.read_with(cx, |root, _| root.mod_view.as_ref().map(|open| open.user)),
                Some(8)
            );
        });
    }

    fn panel(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<Panel> {
        root.read_with(cx, |root, _| root.mod_view.as_ref().map(|open| open.panel))
    }

    fn searched(queue: &mut RequestQueue) -> Vec<String> {
        drain(queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::Fetch { route, .. } => Some(route),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_counts_come_from_one_tabs_search_and_a_row_opens_its_messages() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            click(cx, "mod-view-refresh");
            let counts = drain(&mut queue).into_iter().find_map(|request| match request {
                Request::Rest {
                    method,
                    route,
                    body: Some(body),
                    ..
                } if route == format!("/guilds/{GUILD}/messages/search/tabs") => {
                    Some((method, body))
                }
                _ => None,
            });
            assert_eq!(counts, Some((reqwest::Method::POST, counts_payload(MEMBER))));
            assert_eq!(
                counts_payload(MEMBER)["tabs"]["media"]["attachment_extension"][11],
                "opus"
            );
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:counts"),
                    json!({"ok": true, "status": 200, "body": {"tabs": {
                        "messages": {"total_results": 3},
                        "links": {"total_results": 2},
                        "media": {"total_results": 0}
                    }}}),
                    cx,
                );
            });
            cx.run_until_parked();
            // Media found nothing: its row opens nothing.
            click(cx, "mod-view-media");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
            click(cx, "mod-view-links");
            assert_eq!(panel(&root, cx), Some(Panel::History(Activity::Links)));
            assert_eq!(
                searched(&mut queue),
                [format!(
                    "/guilds/{GUILD}/messages/search?author_id={MEMBER}&has=link&include_nsfw=true"
                )]
            );
            assert!(cx.debug_bounds("mod-view-back").is_some());
            // Esc goes back to the info, then closes.
            press(cx, "escape");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
        });
    }

    #[test]
    fn the_history_pages_by_offset_and_back_returns_to_the_info() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            root.update(cx, |root, cx| root.mod_view_open_history(Activity::Media, cx));
            cx.run_until_parked();
            drain(&mut queue);
            root.update(cx, |root, cx| root.mod_view_page(3, cx));
            let extensions = MEDIA_EXTENSIONS
                .iter()
                .map(|extension| format!("attachment_extension={extension}"))
                .collect::<Vec<_>>()
                .join("&");
            assert_eq!(
                searched(&mut queue),
                [format!(
                    "/guilds/{GUILD}/messages/search?author_id={MEMBER}&{extensions}&include_nsfw=true&offset=50"
                )]
            );
            cx.run_until_parked();
            click(cx, "mod-view-back");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
        });
    }

    #[test]
    fn a_history_search_still_indexing_goes_again_after_the_wait_five_times_at_most() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            let wait = |cx: &mut VisualTestContext, ms: u64| {
                cx.executor().advance_clock(std::time::Duration::from_millis(ms));
                cx.run_until_parked();
            };
            // The answer of a search while the index is built (202).
            let indexing = json!({"message": "Index not yet available. Try again later",
                "code": 110000, "documents_indexed": 0, "retry_after": 2});
            let links = format!(
                "/guilds/{GUILD}/messages/search?author_id={MEMBER}&has=link&include_nsfw=true"
            );
            root.update(cx, |root, cx| root.mod_view_open_history(Activity::Links, cx));
            cx.run_until_parked();
            assert_eq!(searched(&mut queue), std::slice::from_ref(&links));
            let key = Root::history_key(GUILD, MEMBER, Activity::Links, None);
            for attempt in 1..=6 {
                root.update(cx, |root, cx| root.mod_view_fetched(&key, indexing.clone(), cx));
                cx.run_until_parked();
                wait(cx, 1999);
                assert!(searched(&mut queue).is_empty(), "attempt {attempt} waits 2 s");
                wait(cx, 1);
                let again = searched(&mut queue);
                if attempt <= 5 {
                    assert_eq!(again, std::slice::from_ref(&links), "attempt {attempt}");
                } else {
                    assert!(again.is_empty(), "no sixth time");
                }
            }
            assert!(
                root.read_with(cx, |root, _| root.mod_view_history_body().is_none()),
                "nothing shows while the index is built"
            );
            // Without a wait in the answer it is 5 s; a page turned meanwhile drops the old page's search.
            root.update(cx, |root, cx| root.mod_view_open_history(Activity::Links, cx));
            cx.run_until_parked();
            drain(&mut queue);
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &key,
                    json!({"code": 110000, "message": "Index not yet available"}),
                    cx,
                );
            });
            cx.run_until_parked();
            wait(cx, 4999);
            assert!(searched(&mut queue).is_empty());
            wait(cx, 1);
            assert_eq!(searched(&mut queue), std::slice::from_ref(&links));
            root.update(cx, |root, cx| {
                root.mod_view_fetched(&key, indexing.clone(), cx);
                root.mod_view_page(2, cx);
            });
            cx.run_until_parked();
            assert_eq!(searched(&mut queue), [format!("{links}&offset=25")]);
            wait(cx, 2000);
            assert!(searched(&mut queue).is_empty(), "page 1 is not asked for again");
            // The answer that comes with results shows them.
            let page = Root::history_key(GUILD, MEMBER, Activity::Links, Some(25));
            root.update(cx, |root, cx| {
                root.mod_view_fetched(&page, json!({"messages": [], "total_results": 30}), cx);
            });
            assert_eq!(root.read_with(cx, |root, _| root.mod_view_history_total()), 30);
            // The counts of an answer without `tabs` stay loading.
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:counts"),
                    json!({"ok": true, "status": 200, "body": indexing}),
                    cx,
                );
            });
            let count = root.read_with(cx, |root, _| {
                root.mod_view_count(root.mod_view.as_ref().unwrap(), "messages")
            });
            assert_eq!(count, -1);
        });
    }

    #[test]
    fn the_audit_log_row_counts_merged_entries_and_opens_them() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:audit"),
                    json!({"audit_log_entries": [
                        {"id": "1300000000000000002", "action_type": 20, "target_id": MEMBER.to_string(),
                         "user_id": "1", "reason": "spam"},
                        {"id": "1300000000000000001", "action_type": 24, "target_id": MEMBER.to_string(),
                         "user_id": "1", "changes": [{"key": "communication_disabled_until",
                         "new_value": "2030-01-01T00:00:00+00:00"}]}
                    ], "users": [{"id": "1", "username": "grace"}]}),
                    cx,
                );
            });
            cx.run_until_parked();
            let count = root.read_with(cx, |root, _| {
                root.mod_view_count(root.mod_view.as_ref().unwrap(), "audit")
            });
            assert_eq!(count, 2);
            click(cx, "mod-view-audit");
            assert_eq!(panel(&root, cx), Some(Panel::AuditLog));
            press(cx, "escape");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
        });
    }

    #[test]
    fn the_audit_view_asks_again_under_a_spinner_and_a_member_moderator_opens_their_profile() {
        run(|app| {
            let (root, mut queue, cx) = setup(app, permissions::KICK_MEMBERS);
            let key = format!("{KEY_PREFIX}{GUILD}:{MEMBER}:audit");
            // Moderator 8 is a member; moderator 9 is not.
            let answer = json!({"audit_log_entries": [
                {"id": "1300000000000000002", "action_type": 20, "target_id": MEMBER.to_string(),
                 "user_id": "8", "reason": "spam"},
                {"id": "1300000000000000001", "action_type": 20, "target_id": MEMBER.to_string(),
                 "user_id": "9", "reason": "spam again"}
            ], "users": [{"id": "8", "username": "lin"}, {"id": "9", "username": "kai"}]});
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_MEMBERS_CHUNK",
                    &json!({"guild_id": GUILD.to_string(), "members": [
                        {"user": {"id": "8", "username": "lin"}, "roles": []}
                    ]}),
                );
                root.mod_view_fetched(&key, answer.clone(), cx);
            });
            cx.run_until_parked();
            drain(&mut queue);
            click(cx, "mod-view-audit");
            assert_eq!(panel(&root, cx), Some(Panel::AuditLog));
            assert_eq!(
                searched(&mut queue),
                [format!("/guilds/{GUILD}/audit-logs?limit=50&target_id={MEMBER}")],
                "the view asks for the entries again"
            );
            assert!(cx.debug_bounds("mod-view-audit-loading").is_some());
            assert!(cx.debug_bounds("mod-view-moderator-1300000000000000002").is_none());
            root.update(cx, |root, cx| root.mod_view_fetched(&key, answer, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("mod-view-audit-loading").is_none());
            let profile = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.full_profile.as_ref().map(|open| open.user))
            };
            click(cx, "mod-view-moderator-1300000000000000001");
            assert_eq!(profile(&root, cx), None, "no profile for a moderator who left");
            click(cx, "mod-view-moderator-1300000000000000002");
            assert_eq!(profile(&root, cx), Some(8));
        });
    }

    #[test]
    fn the_audit_log_is_merged_once_per_answer_not_on_every_frame() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            let merges = || crate::ui::server_audit::MERGES.with(std::cell::Cell::get);
            let before = merges();
            root.update(cx, |root, cx| {
                root.mod_view_fetched(
                    &format!("{KEY_PREFIX}{GUILD}:{MEMBER}:audit"),
                    json!({"audit_log_entries": [
                        {"id": "1300000000000000002", "action_type": 20, "target_id": MEMBER.to_string(),
                         "user_id": "1", "reason": "spam"}
                    ], "users": [{"id": "1", "username": "grace"}]}),
                    cx,
                );
            });
            cx.run_until_parked();
            for _ in 0..3 {
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
            assert_eq!(merges() - before, 1, "the info view's frames merge nothing");
            root.update(cx, |root, cx| {
                if let Some(open) = root.mod_view.as_mut() {
                    open.panel = Panel::AuditLog;
                }
                cx.notify();
            });
            cx.run_until_parked();
            for _ in 0..3 {
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
            }
            assert_eq!(merges() - before, 1, "the audit view's frames merge nothing");
        });
    }

    #[test]
    fn all_permissions_opens_the_cards_and_a_role_opens_its_settings() {
        run(|app| {
            let granted = permissions::KICK_MEMBERS | permissions::MANAGE_ROLES;
            let (root, _queue, cx) = setup(app, granted);
            click(cx, "mod-view-all-permissions");
            assert_eq!(panel(&root, cx), Some(Panel::Permissions));
            press(cx, "escape");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
            click(cx, "mod-view-all-permissions");
            // Member 7 holds View Channels through `@everyone` only.
            click(cx, "mod-view-role-1024-1000");
            let settings = root.read_with(cx, |root, _| {
                root.server_settings.as_ref().map(|open| (open.guild, open.page, open.role))
            });
            assert_eq!(
                settings,
                Some((GUILD, crate::ui::server_settings::Page::Roles, Some(GUILD)))
            );
            // Server Settings over Mod View takes the Esc key; the panel keeps its view.
            press(cx, "escape");
            assert_eq!(panel(&root, cx), Some(Panel::Permissions));
        });
    }

    /// Which of the Permissions view's cards show, by a chip of each: View Channels (`@everyone`), Kick, Send
    /// Messages and Mention @everyone (the member's role).
    fn cards(cx: &mut VisualTestContext) -> [bool; 4] {
        [
            "mod-view-role-1024-1000",
            "mod-view-role-2-3000",
            "mod-view-role-2048-3000",
            "mod-view-role-131072-3000",
        ]
        .map(|selector| cx.debug_bounds(selector).is_some())
    }

    #[test]
    fn the_permission_search_filters_the_cards_300_ms_after_typing_and_clears_at_once() {
        run(|app| {
            let granted = permissions::KICK_MEMBERS | permissions::MANAGE_ROLES;
            let (root, _queue, cx) = setup(app, granted);
            let held = permissions::KICK_MEMBERS | 2048 | 131072;
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_ROLE_UPDATE",
                    &json!({"guild_id": GUILD.to_string(), "role": {
                        "id": MEMBER_ROLE.to_string(), "name": "Members",
                        "permissions": held.to_string(), "position": 1
                    }}),
                );
                cx.notify();
            });
            cx.run_until_parked();
            let before: Vec<gpui::EntityId> = root.read_with(cx, |root, _| {
                root.open_editors().iter().map(Entity::entity_id).collect()
            });
            click(cx, "mod-view-all-permissions");
            assert_eq!(cards(cx), [true; 4]);
            let field = root
                .read_with(cx, |root, _| {
                    root.open_editors()
                        .into_iter()
                        .find(|editor| !before.contains(&editor.entity_id()))
                })
                .expect("the Permissions view has a search field");
            assert!(cx.debug_bounds("mod-view-permission-search").is_some());
            cx.update(|window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
            cx.run_until_parked();
            cx.simulate_input("elevated");
            assert_eq!(cards(cx), [true; 4], "the cards wait for the 300 ms debounce");
            cx.executor().advance_clock(std::time::Duration::from_millis(299));
            cx.run_until_parked();
            assert_eq!(cards(cx), [true; 4]);
            cx.executor().advance_clock(std::time::Duration::from_millis(1));
            cx.run_until_parked();
            assert_eq!(cards(cx), [false, true, false, false], "\"Elevated\" marks Kick");
            click(cx, "mod-view-permission-search-clear");
            assert_eq!(cards(cx), [true; 4], "clearing shows every card at once");
            assert!(field.read_with(cx, |editor, _| editor.text().is_empty()));
            cx.simulate_input("moderator");
            cx.executor().advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            assert_eq!(cards(cx), [false, false, false, true], "\"Moderator\" marks Mention");
            // A category's title finds its cards; a search that finds none leaves only the field.
            field.update(cx, |editor, _| editor.set_text(""));
            cx.simulate_input("text channel");
            cx.executor().advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            assert_eq!(cards(cx), [false, false, true, true]);
            field.update(cx, |editor, _| editor.set_text(""));
            cx.simulate_input("nothing like it");
            cx.executor().advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            assert_eq!(cards(cx), [false; 4]);
            assert!(cx.debug_bounds("mod-view-permission-search").is_some());
            // Esc in the field goes back to the info, as it does anywhere in the panel; the field goes with the
            // view and the next Esc closes the panel.
            cx.simulate_keystrokes("escape");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
            // So does Esc after Back is clicked with the field focused.
            root.update(cx, |root, cx| root.open_mod_view(GUILD, MEMBER, cx));
            cx.run_until_parked();
            click(cx, "mod-view-all-permissions");
            let field = root
                .read_with(cx, |root, _| {
                    root.open_editors()
                        .into_iter()
                        .find(|editor| !before.contains(&editor.entity_id()))
                })
                .expect("the search field again");
            cx.update(|window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
            cx.run_until_parked();
            click(cx, "mod-view-back");
            assert_eq!(panel(&root, cx), Some(Panel::Info));
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
        });
    }

    /// The open context menu's rows as (label, checked, disabled).
    fn menu_rows(
        root: &Entity<Root>,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, Option<bool>, bool)> {
        root.read_with(cx, |root, _| {
            root.context
                .open
                .as_ref()
                .map(|open| {
                    open.items
                        .iter()
                        .filter_map(|entry| match entry {
                            crate::ui::context_menu::Entry::Row(row) => {
                                Some((row.label.clone(), row.check, row.disabled))
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    /// Clicks the open context menu's row `index`.
    fn click_menu_row(root: &Entity<Root>, cx: &mut VisualTestContext, index: usize) {
        let bounds = root
            .read_with(cx, |root, _| {
                root.tip_anchors
                    .borrow()
                    .get(format!("context-row-{index}").as_str())
                    .copied()
            })
            .unwrap_or_else(|| panic!("menu row {index} is not drawn"));
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// The roles of the PATCHes to member 7 in the queue.
    fn role_patches(queue: &mut RequestQueue) -> Vec<serde_json::Value> {
        drain(queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::Rest {
                    method,
                    route,
                    body: Some(body),
                    ..
                } if method == reqwest::Method::PATCH
                    && route == format!("/guilds/{GUILD}/members/{MEMBER}") =>
                {
                    Some(body["roles"].clone())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_add_role_button_lists_the_roles_as_check_boxes_that_give_and_take_them() {
        run(|app| {
            let granted = permissions::KICK_MEMBERS | permissions::MANAGE_ROLES;
            let (root, mut queue, cx) = setup(app, granted);
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_ROLE_CREATE",
                    &json!({"guild_id": GUILD.to_string(), "role": {
                        "id": "3002", "name": "Helpers", "permissions": "0", "position": 1
                    }}),
                );
                cx.notify();
            });
            cx.run_until_parked();
            click(cx, "mod-view-add-role");
            let target = root.read_with(cx, |root, _| {
                root.context.open.as_ref().map(|open| open.target)
            });
            assert!(
                matches!(
                    target,
                    Some(crate::ui::context_menu::Target::ModerationRoles {
                        guild: GUILD,
                        user: MEMBER
                    })
                ),
                "the + opens guild-moderation-roles: {target:?}"
            );
            // Mods is ours: not below our highest role and not held, so it is left out.
            assert_eq!(
                menu_rows(&root, cx),
                [
                    ("Members".to_owned(), Some(true), false),
                    ("Helpers".to_owned(), Some(false), false)
                ]
            );
            drain(&mut queue);
            click_menu_row(&root, cx, 1);
            assert_eq!(role_patches(&mut queue), [json!(["3000", "3002"])]);
            assert!(
                root.read_with(cx, |root, _| root.context.open.is_some()),
                "a check box keeps the menu open"
            );
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_MEMBER_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(),
                        "user": {"id": MEMBER.to_string(), "username": "ada"},
                        "roles": ["3000", "3002"]
                    }),
                );
                cx.notify();
            });
            cx.run_until_parked();
            click_menu_row(&root, cx, 0);
            assert_eq!(role_patches(&mut queue), [json!(["3002"])]);
        });
    }

    #[test]
    fn a_role_box_follows_the_member_store_and_a_failed_change_says_so() {
        run(|app| {
            let granted = permissions::KICK_MEMBERS | permissions::MANAGE_ROLES;
            let (root, mut queue, cx) = setup(app, granted);
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_ROLE_CREATE",
                    &json!({"guild_id": GUILD.to_string(), "role": {
                        "id": "3002", "name": "Helpers", "permissions": "0", "position": 1
                    }}),
                );
                cx.notify();
            });
            cx.run_until_parked();
            click(cx, "mod-view-add-role");
            drain(&mut queue);
            // No member update between the clicks: the box keeps what the store says, so the second click asks
            // for the same role list again instead of showing a role the member does not have.
            click_menu_row(&root, cx, 1);
            assert_eq!(
                menu_rows(&root, cx)[1],
                ("Helpers".to_owned(), Some(false), false)
            );
            click_menu_row(&root, cx, 1);
            assert_eq!(
                role_patches(&mut queue),
                [json!(["3000", "3002"]), json!(["3000", "3002"])]
            );
            // Someone else's change shows in the open menu at once.
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_MEMBER_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(),
                        "user": {"id": MEMBER.to_string(), "username": "ada"},
                        "roles": ["3002"]
                    }),
                );
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(
                menu_rows(&root, cx),
                [
                    ("Members".to_owned(), Some(false), false),
                    ("Helpers".to_owned(), Some(true), false)
                ]
            );
            // A change the server refuses says so.
            root.update(cx, |root, cx| {
                let key = crate::ui::member_actions::role_key(GUILD, MEMBER);
                assert!(root.member_action_fetched(&key, &json!({"ok": false, "status": 403}), cx));
            });
            let toast = root.read_with(cx, |root, _| {
                root.app_toast
                    .as_ref()
                    .map(|toast| (toast.message.clone(), toast.critical))
            });
            assert_eq!(
                toast,
                Some((dc_intl::t("fEptJP").to_owned(), true))
            );
        });
    }

    #[test]
    fn the_esc_key_closes_mod_view() {
        run(|app| {
            let (root, _queue, cx) = setup(app, permissions::KICK_MEMBERS);
            press(cx, "escape");
            assert!(root.read_with(cx, |root, _| root.mod_view.is_none()));
        });
    }
}
