//! Launching, joining and leaving an Embedded Activity, and what the gateway says about running ones
//! (`EMBEDDED_ACTIVITY_UPDATE_V2`). The official flow (modules 795816, 211449, 181855, 730602, 933958):
//!
//! 1. Confirmations: leave the activity we are in, the age gate, the "Heads Up!" notice of an app Discord has not
//!    released.
//! 2. Join when the channel already hosts an instance of the app (`POST /activities/{channel}/{app}`), else start:
//!    the app's `PRIMARY_ENTRY_POINT` command is run as an interaction (`POST /interactions`).
//! 3. The activity opens only when the gateway lists *this session* among the instance's participants. Then a proxy
//!    ticket is asked (`POST /applications/{app}/proxy-tickets`) and the page `https://{app}.discordsays.com/?...`
//!    is hosted.
//! 4. Leave: `POST /applications/{app}/activities/{location}/instances/{launch}/leave`.

use super::activity_shelf::{ShelfCard, parse_shelf, remember_activity, shelf_key};
use super::modal::{self, Tone};
use super::{Root, color};
use crate::net::Request;
use dc_state::Id;
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use serde_json::{Value, json};

pub(super) const ACTIVITY_PREFIX: &str = "activity:";
const EVER_LAUNCHED: &str = "activities.ever_launched";
/// `ACTIVITY_APPLICATION_HOST` in the page's `GLOBAL_ENV`.
const ACTIVITY_HOST: &str = "discordsays.com";
/// Application flag bit 1, `EMBEDDED_RELEASED`.
const EMBEDDED_RELEASED: u64 = 1 << 1;
/// `PRIMARY_ENTRY_POINT`.
const PRIMARY_ENTRY_POINT: u64 = 4;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Participant {
    pub user_id: String,
    pub session_id: String,
}

/// An instance the gateway reports (`EMBEDDED_ACTIVITY_UPDATE_V2`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Instance {
    pub application_id: String,
    pub launch_id: String,
    pub composite_instance_id: String,
    pub location_id: String,
    pub channel_id: Option<String>,
    pub guild_id: Option<String>,
    pub participants: Vec<Participant>,
}

impl Instance {
    /// Who is in it, each once (a person may have it open on several devices).
    pub(super) fn people(&self) -> Vec<Id> {
        let mut people = Vec::new();
        for participant in &self.participants {
            if let Ok(id) = participant.user_id.parse()
                && !people.contains(&id)
            {
                people.push(id);
            }
        }
        people
    }
}

/// The activity this session has open.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Running {
    pub application_id: String,
    pub name: String,
    pub launch_id: String,
    pub location_id: String,
    pub channel: Id,
    pub guild: Id,
    pub instance: Instance,
    /// `discord_proxy_ticket`, once answered.
    pub ticket: Option<String>,
    pub url: Option<String>,
    /// The `frame_id` the page is given and has to repeat in its handshake.
    pub frame_id: String,
    /// When this session joined: the panel's "elapsed" counts from here.
    pub started: std::time::Instant,
    /// The page wants the pointer in the floating window (`config.useInteractivePIP`, set by its `SET_CONFIG`).
    pub interactive_pip: bool,
    /// A new ticket is on its way, for a page that opens again in another window (`isProxyTicketRefreshing`).
    pub refreshing: bool,
}

impl Running {
    /// The address of the page, once it can open.
    pub(super) fn page(&self) -> Option<&str> {
        self.url.as_deref().filter(|_| !self.refreshing)
    }
}

#[derive(Clone)]
enum Dialog {
    /// 181855 (a): "You sure?" about leaving the activity we are in.
    Leave { current: String, next: String },
    /// `ActivityAgeGateModal`.
    AgeGate { app: String, name: String },
    /// Module 130574, the first-time notice.
    HeadsUp { app: String, name: String },
    /// "Failed to Launch Activity" (module 85982) with the reason as its subtitle.
    Failed { text: String },
}

/// The support article of module 872142's Brazil notice (`getArticleURL("42704051358359")`).
const BRAZIL_ARTICLE: &str = "https://support.discord.com/hc/en-us/articles/42704051358359";

/// `f` of module 872142 for a failed request, with the Brazil notice: error 20060 for an account located in BR
/// (`LocationMetadataStore`) reads "Some activities are currently unavailable in Brazil. Read more: {url}".
/// GAP: the url is plain text (an `Anchor` in the official dialog), and an unknown location is not fetched first.
pub(super) fn launch_error_text(code: Option<u64>, country: Option<&str>) -> String {
    if code == Some(20_060) && country == Some("BR") {
        return dc_intl::format("GJ27pD", &[("supportArticleUrl", BRAZIL_ARTICLE.into())]);
    }
    launch_error_message(code).to_owned()
}

/// `f` of module 872142 for a failed request (its `errorType` 2): the message the "Failed to Launch Activity" dialog
/// (module 85982) shows for the API error `code`, "Unable to launch activity" for any other.
pub(super) fn launch_error_message(code: Option<u64>) -> &'static str {
    dc_intl::t(match code {
        // `INVALID_ACTIVITY_LAUNCH_NO_ACCESS`
        Some(50106) => "GyzcrS",
        // `INVALID_ACTIVITY_LAUNCH_PREMIUM_TIER`
        Some(50107) => "zxv7EF",
        // `INVALID_PERMISSIONS`
        Some(50013) => "hHGrWz",
        // `INVALID_ACTIVITY_LAUNCH_AFK_CHANNEL`
        Some(50148) => "j29zCr",
        // `INVALID_ACTIVITY_LAUNCH_AGE_GATED`
        Some(50165) => "4WuFRE",
        // `INVALID_ACTIVITY_LAUNCH_DEV_PREVIEW_GUILD_SIZE`
        Some(50209) => "RvkXdb",
        // `ACTIVITY_CONFIGURATION_DOES_NOT_SUPPORT_PLATFORM`
        Some(50231) => "uGDCcw",
        _ => "IOy+I5",
    })
}

/// The message of module 872142 for a start the gateway refused with `reason` (its `errorType` 1).
pub(super) fn launch_reason_text(
    reason: Option<u64>,
    app_name: &str,
    country: Option<&str>,
) -> String {
    // `ACTIVITY_LAUNCH_INVALID_USER_REGION_FOR_APPLICATION`
    if reason == Some(20) && country == Some("BR") {
        return dc_intl::format("GJ27pD", &[("supportArticleUrl", BRAZIL_ARTICLE.into())]);
    }
    reason
        .and_then(|reason| super::command_feedback::failure_reason_text(reason, app_name))
        .unwrap_or_else(|| launch_error_message(None).to_owned())
}

/// What a launch is waiting on.
struct Launching {
    app: String,
    channel: Id,
    guild: Id,
}

/// A start the server took: the gateway tells with `INTERACTION_SUCCESS` or `INTERACTION_FAILURE` whether the
/// application launched (`onSuccess`/`onFailure` of module 795816).
struct Awaiting {
    nonce: String,
    app: String,
}

#[derive(Default)]
pub(crate) struct Activities {
    pub instances: Vec<Instance>,
    pub running: Option<Running>,
    launching: Option<Launching>,
    /// The server and channel the chosen activity goes to, while its questions are up.
    target: Option<(Id, Id)>,
    /// The start the gateway has not answered yet.
    awaiting: Option<Awaiting>,
    dialog: Option<Dialog>,
    pub(super) host: Option<super::activity_host::ActivityHost>,
    /// The consent flow an SDK `AUTHORIZE` started.
    pub(super) oauth: Option<super::oauth::Flow>,
    /// True while OS window title is set to `3S2494` ("Authorize access to your account", module 321987).
    pub(super) oauth_title_active: bool,
    /// Application names the shelf or the applications' own records have told (`name_activities`).
    pub(super) names: std::collections::HashMap<String, String>,
    /// Each application's bot user as the authorize GET named it (`bot.id`), `None` for an application without one.
    pub(super) bot_users: std::collections::HashMap<String, Option<Id>>,
    /// The call view painted the stage this frame.
    pub(super) stage_seen: bool,
    /// The whole seconds the panel last showed, so a tick repaints it.
    pub(super) shown_seconds: Option<u64>,
    /// A one-second repaint of the stage's quest progress is pending.
    pub(super) quest_refresh_armed: std::cell::Cell<bool>,
    /// The page is in the picture-in-picture window (the call view's stage is not on screen).
    pub(super) pip: bool,
    /// The window the page was last opened in: in any other one it opens anew.
    pub(super) page_window: Option<gpui::WindowId>,
    /// The activity's own window (`activity_popout.rs`).
    pub(super) window: Option<super::activity_popout::Handle>,
    /// That window stays above the others.
    pub(super) window_on_top: bool,
    /// The wait before that window closes, once its activity ended.
    pub(super) window_closes: Option<gpui::Task<()>>,
    /// The page's box in the popped-out window that shows it.
    pub(super) outside: super::web_frames::WebFrames,
    /// The floating window is expanded (`pipModeTall_t1zeBE`).
    pub(super) pip_tall: bool,
    /// User minimized an active inline text-channel Activity stage into PiP mode.
    pub(super) text_stage_minimized: bool,
    /// Capture helper: keeps the floating window's 40px header open.
    #[cfg(feature = "capture")]
    pub(super) pip_controls_pinned: bool,
}

impl Activities {
    pub(super) fn expanded_in(&self, channel: Option<Id>) -> bool {
        !self.text_stage_minimized
            && self.running.as_ref().is_some_and(|running| channel == Some(running.channel))
    }

    pub(super) fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// `isLaunchingActivity`.
    pub(super) fn is_launching(&self) -> bool {
        self.launching.is_some()
    }

    /// Whether the launch that is not answered yet is of `app` in `channel` (`getLaunchState`).
    pub(super) fn is_launching_in(&self, channel: Id, app: &str) -> bool {
        self.launching
            .as_ref()
            .is_some_and(|launching| launching.app == app && launching.channel == channel)
    }

    /// The page could not be created: say so.
    pub(super) fn host_failed(&mut self, why: &str) {
        self.dialog = Some(Dialog::Failed {
            text: dc_intl::msg!("activity.failed", why = why),
        });
    }

    /// The instance of `app` in `channel`, if one runs there.
    pub fn instance_in(&self, channel: Id, app: &str) -> Option<&Instance> {
        let channel = channel.to_string();
        self.instances
            .iter()
            .find(|i| i.application_id == app && i.channel_id.as_deref() == Some(channel.as_str()))
    }

    /// Instances in a channel, for the sidebar row and the call view.
    pub fn in_channel(&self, channel: Id) -> Vec<&Instance> {
        let channel = channel.to_string();
        self.instances
            .iter()
            .filter(|i| i.channel_id.as_deref() == Some(channel.as_str()))
            .collect()
    }

    /// Whether an activity runs in `channel`, this session's or someone else's (`hasEmbeddedActivity` of module 628983).
    pub(super) fn any_in(&self, channel: Id) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.channel == channel)
            || !self.in_channel(channel).is_empty()
    }

    /// Whether `participant` is this account in this gateway session.
    fn is_me(participant: &Participant, me: Id, session: &str) -> bool {
        participant.user_id == me.to_string() && participant.session_id == session
    }
}

/// `EMBEDDED_ACTIVITY_UPDATE_V2`'s `instance`.
pub(crate) fn parse_instance(data: &Value) -> Option<Instance> {
    let instance = if data["instance"].is_object() {
        &data["instance"]
    } else {
        data
    };
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let location = &instance["location"];
    Some(Instance {
        application_id: text(&instance["application_id"])?,
        launch_id: text(&instance["launch_id"]).unwrap_or_default(),
        composite_instance_id: text(&instance["composite_instance_id"]).unwrap_or_default(),
        location_id: text(&location["id"]).unwrap_or_default(),
        channel_id: text(&location["channel_id"]),
        guild_id: text(&location["guild_id"]).or_else(|| text(&data["guild_id"])),
        participants: instance["participants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some(Participant {
                    user_id: text(&p["user_id"])?,
                    session_id: text(&p["session_id"]).unwrap_or_default(),
                })
            })
            .collect(),
    })
}

/// `https://{app}.discordsays.com` (956518 `Ay`).
pub(crate) fn activity_origin(app: &str) -> String {
    format!("https://{app}.{ACTIVITY_HOST}")
}

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The iframe's `src` (51250, 873727, 358415): the origin and the query the host gives every activity. Neither the
/// account token nor the session id is in it; the proxy ticket is the only credential.
pub(crate) fn activity_url(instance: &Instance, ticket: Option<&str>, frame_id: &str) -> String {
    let mut query: Vec<(&str, String)> = vec![
        (
            "instance_id",
            if instance.composite_instance_id.is_empty() {
                instance.launch_id.clone()
            } else {
                instance.composite_instance_id.clone()
            },
        ),
        ("location_id", instance.location_id.clone()),
        ("launch_id", instance.launch_id.clone()),
        ("theme", "darker".to_owned()),
        ("ui_density", "cozy".to_owned()),
        ("message_display_compact", "false".to_owned()),
        ("font_scale", "100".to_owned()),
        ("reduced_motion", "false".to_owned()),
        ("high_contrast", "false".to_owned()),
        ("forced_colors", "false".to_owned()),
        ("underline_links", "false".to_owned()),
    ];
    if let Some(ticket) = ticket {
        query.push(("discord_proxy_ticket", ticket.to_owned()));
    }
    if let Some(guild) = instance.guild_id.as_ref().filter(|g| !g.is_empty()) {
        query.push(("guild_id", guild.clone()));
    }
    if let Some(channel) = instance.channel_id.as_ref().filter(|c| !c.is_empty()) {
        query.push(("channel_id", channel.clone()));
    }
    query.push(("frame_id", frame_id.to_owned()));
    query.push(("platform", "desktop".to_owned()));
    query.push(("discord_shim", "1".to_owned()));
    let query: Vec<String> = query
        .into_iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(&value)))
        .collect();
    format!(
        "{}/?{}",
        activity_origin(&instance.application_id),
        query.join("&")
    )
}

/// The `src` of a contextless Main Frame (Quest activities): the query of module 921575 for a `MAIN` surface
/// (`surface` 0 of module 991690, `sd` of module 165610), then `frame_id`, `platform` and `discord_shim` added by the
/// frame's iframe (module 358415). A frame has no instance, location or launch of its own: module 921575 names the
/// instance `example-cl-instance` for every frame.
pub(crate) fn main_frame_url(app: &str, ticket: Option<&str>, frame_id: &str) -> String {
    let mut query: Vec<(&str, String)> = vec![
        ("instance_id", "example-cl-instance".to_owned()),
        ("platform", "desktop".to_owned()),
    ];
    if let Some(ticket) = ticket {
        query.push(("discord_proxy_ticket", ticket.to_owned()));
    }
    query.extend([
        ("theme", "darker".to_owned()),
        ("ui_density", "cozy".to_owned()),
        ("message_display_compact", "false".to_owned()),
        ("font_scale", "100".to_owned()),
        ("reduced_motion", "false".to_owned()),
        ("high_contrast", "false".to_owned()),
        ("forced_colors", "false".to_owned()),
        ("underline_links", "false".to_owned()),
        ("surface", "0".to_owned()),
        ("frame_id", frame_id.to_owned()),
        ("discord_shim", "1".to_owned()),
    ]);
    let query: Vec<String> = query
        .into_iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(&value)))
        .collect();
    format!("{}/?{}", activity_origin(app), query.join("&"))
}

/// The body of `POST /interactions` that runs a `PRIMARY_ENTRY_POINT` command (545152 / 870801). `command` is the
/// normalized one (`rootCommand`), whose name is the untranslated one; a guild id that is not there is left out.
pub(crate) fn launch_interaction(
    command: &Value,
    guild: Option<Id>,
    channel: Id,
    session: &str,
    nonce: &str,
) -> Value {
    let mut data = json!({
        "version": command["version"],
        "id": command["id"],
        "name": command["name"],
        "type": PRIMARY_ENTRY_POINT,
        "options": [],
        "application_command": command,
    });
    if let Some(guild) = command["guild_id"].as_str() {
        data["guild_id"] = json!(guild);
    }
    let mut body = json!({
        "type": 2,
        "application_id": command["application_id"],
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

/// The body of `POST /activities/{channel}/{app}` (join).
pub(crate) fn join_body(session: &str, guild: Option<Id>) -> Value {
    match guild {
        Some(guild) => json!({"session_id": session, "guild_id": guild.to_string()}),
        None => json!({"session_id": session}),
    }
}

/// The body of `POST /applications/{app}/proxy-tickets` (module 730602 `D2`).
/// Channel-bound activities send `channel_id`; contextless main-frame activities
/// (`channel == 0`, e.g. Quest activities) omit `channel_id` and send `surface: 0` (`MAIN`).
pub(crate) fn ticket_body(channel: Id) -> Value {
    if channel == 0 {
        json!({"use_stateless_ticket": true, "surface": 0})
    } else {
        json!({"use_stateless_ticket": true, "channel_id": channel.to_string()})
    }
}

/// The route and body of the leave call.
pub(crate) fn leave_request(running: &Running, session: &str) -> (String, Value) {
    (
        format!(
            "/applications/{}/activities/{}/instances/{}/leave",
            running.application_id, running.location_id, running.launch_id
        ),
        json!({"session_id": session}),
    )
}

/// A `PRIMARY_ENTRY_POINT` command of `app` in a command index response.
pub(crate) fn primary_command(index: &Value, app: &str) -> Option<Value> {
    index["application_commands"]
        .as_array()?
        .iter()
        .find(|command| {
            command["type"].as_u64() == Some(PRIMARY_ENTRY_POINT)
                && command["application_id"].as_str() == Some(app)
        })
        .cloned()
}

fn ever_launched(app: &str) -> bool {
    crate::storage::get(EVER_LAUNCHED)
        .and_then(|value| value.as_array().cloned())
        .is_some_and(|list| list.iter().any(|id| id.as_str() == Some(app)))
}

fn mark_launched(app: &str) {
    let mut list: Vec<Value> = crate::storage::get(EVER_LAUNCHED)
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    if !list.iter().any(|id| id.as_str() == Some(app)) {
        list.push(json!(app));
        crate::storage::set(EVER_LAUNCHED, json!(list));
    }
}

fn collection_application(body: &Value, app: &str) -> Option<(ShelfCard, u64, bool)> {
    for collection in body.as_array().into_iter().flatten() {
        for item in collection["application_directory_collection_items"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let application = &item["application"];
            if application["id"].as_str() != Some(app) {
                continue;
            }
            let flags = match &application["flags"] {
                Value::Number(n) => n.as_u64().unwrap_or(0),
                Value::String(s) => s.parse().unwrap_or(0),
                _ => 0,
            };
            let card = ShelfCard {
                app_id: app.to_owned(),
                name: application["name"].as_str().unwrap_or_default().to_owned(),
                description: application["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                icon: application["icon"].as_str().map(str::to_owned),
                banner: None,
                promoted: false,
                label: 0,
                requires_age_gate: false,
            };
            return Some((
                card,
                flags,
                application["is_verified"].as_bool().unwrap_or(false),
            ));
        }
    }
    None
}

impl Root {
    /// The server and channel `app` starts in: an open Server Hub's own channel for its whiteboard.
    fn launch_target(&self, app: &str) -> Option<(Id, Id)> {
        self.server_hub_activity_target(app)
            .or_else(|| self.activity_target())
    }

    fn activity_target(&self) -> Option<(Id, Id)> {
        if let Some(call) = &self.call
            && (self.activity_shelf.is_some()
                || self.channel == Some(call.channel)
                || self.channel.is_none())
        {
            return Some((call.guild, call.channel));
        }
        self.channel.map(|ch| (self.guild.unwrap_or(0), ch))
    }

    /// The name of an activity's application, when the shelf or its own record told it.
    pub(super) fn activity_name(&self, app: &str) -> Option<String> {
        self.activities.names.get(app).cloned().or_else(|| {
            self.app_widget_record(app)?["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
    }

    /// Names the activities that run by what is known now, and asks for the applications nobody has told of: the shelf
    /// lists only what can be started from it.
    pub(super) fn name_activities(&mut self) {
        let running = self.activities.running.iter();
        let mut apps: Vec<String> = running
            .map(|running| &running.application_id)
            .chain(self.activities.instances.iter().map(|i| &i.application_id))
            .filter(|app| !self.activities.names.contains_key(*app))
            .cloned()
            .collect();
        apps.sort_unstable();
        apps.dedup();
        apps.retain(|app| {
            let Some(name) = self.activity_name(app) else {
                return true;
            };
            let icon = self
                .app_widget_record(app)
                .and_then(|record| record["icon"].as_str())
                .map(str::to_owned);
            if let Some(hash) = icon {
                self.request_image(
                    format!("shelf-icon:{app}"),
                    format!("https://cdn.discordapp.com/app-icons/{app}/{hash}.png?size=128"),
                );
            }
            self.activities.names.insert(app.clone(), name);
            false
        });
        self.request_presence_apps_batch(&apps);
        if let Some(running) = self.activities.running.as_mut()
            && running.name.is_empty()
            && let Some(name) = self.activities.names.get(&running.application_id)
        {
            running.name.clone_from(name);
        }
    }

    fn shelf_application(&self, app: &str) -> Option<(ShelfCard, u64, bool)> {
        let guild = self
            .activities
            .target
            .or_else(|| self.activity_target())
            .map(|(g, _)| g)
            .filter(|g| *g != 0);
        for key in [shelf_key(guild), shelf_key(None)] {
            if let Some(body) = self.fetched.get(&key)
                && let Some(card) = parse_shelf(body, chrono::Utc::now())
                    .into_iter()
                    .find(|card| card.app_id == app)
                && let Some(application) = body["applications"]
                    .as_array()
                    .and_then(|apps| apps.iter().find(|a| a["id"].as_str() == Some(app)))
            {
                let flags = match &application["flags"] {
                    Value::Number(n) => n.as_u64().unwrap_or(0),
                    Value::String(s) => s.parse().unwrap_or(0),
                    _ => 0,
                };
                return Some((
                    card,
                    flags,
                    application["is_verified"].as_bool().unwrap_or(false),
                ));
            }
        }
        for key in [
            super::launcher_home::COLLECTIONS_KEY,
            super::activity_shelf::MINI_SHELF_COLLECTIONS_KEY,
        ] {
            if let Some(body) = self.fetched.get(key)
                && let Some(found) = collection_application(body, app)
            {
                return Some(found);
            }
        }
        Some((
            ShelfCard {
                app_id: app.to_owned(),
                // Empty while it is not known: `name_activities` fills it in.
                name: self.activity_name(app).unwrap_or_default(),
                description: String::new(),
                icon: None,
                banner: None,
                promoted: false,
                label: 0,
                requires_age_gate: false,
            },
            0,
            true,
        ))
    }

    /// A card was chosen: the checks, then the join or the start.
    pub(super) fn launch_activity(&mut self, app: &str, cx: &mut Context<Self>) {
        self.launch_activity_in(self.launch_target(app), app, cx);
    }

    /// Join of an activity that runs in `channel` (`activityChannelId` of module 211449), whatever channel is open.
    pub(super) fn launch_activity_at(
        &mut self,
        guild: Id,
        channel: Id,
        app: &str,
        cx: &mut Context<Self>,
    ) {
        self.launch_activity_in(Some((guild, channel)), app, cx);
    }

    fn launch_activity_in(
        &mut self,
        target: Option<(Id, Id)>,
        app: &str,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(
            in_call = self.call.is_some(),
            has_channel = self.channel.is_some(),
            direct = target.is_some_and(|(guild, _)| guild == 0),
            launching = self.activities.launching.is_some(),
            "activity card chosen"
        );
        let Some((_, channel)) = target else {
            tracing::warn!("activity not launched: no channel to start it in");
            self.activities.dialog = Some(Dialog::Failed {
                text: dc_intl::tr("Select a channel or join a voice channel to start an Activity.").to_owned(),
            });
            cx.notify();
            return;
        };
        if self.activities.launching.is_some() {
            tracing::info!("activity not launched: another launch is not answered yet");
            return;
        }
        if let Some(running) = &self.activities.running {
            // A whiteboard in another location cannot replace the hub's own instance.
            let same_target = running.channel == channel
                || (running.channel == 0 && self.server_hub_activity_target(app).is_none());
            if running.application_id == app && same_target {
                tracing::info!("activity not launched: it is open already");
                self.close_activity_shelf(cx);
                self.show_running_activity(cx);
                return;
            }
            self.activities.target = target;
            self.activities.dialog = Some(Dialog::Leave {
                current: self.running_activity_name().unwrap_or_default(),
                next: app.to_owned(),
            });
            cx.notify();
            return;
        }
        self.activities.target = target;
        self.launch_after_leave(app, cx);
    }

    /// Launches a contextless Main Frame activity (modules 787389, 273626, 456006 `launchFrame`,
    /// 730602 `D2`), used by Quest activities (`PLAY_ACTIVITY` / `ACHIEVEMENT_IN_ACTIVITY`) where
    /// no voice or text channel is required.
    pub(super) fn launch_frame_activity(
        &mut self,
        app: &str,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(running) = &self.activities.running {
            if running.application_id == app {
                self.activities.text_stage_minimized = false;
                cx.notify();
                return;
            }
            self.leave_activity(cx);
        }
        let display_name = name
            .filter(|n| !n.is_empty())
            .or_else(|| {
                self.shelf_application(app)
                    .map(|(card, _, _)| card.name)
                    .filter(|n| !n.is_empty())
            })
            .unwrap_or_default();
        let launch_id = format!("main:{app}");
        let instance = Instance {
            application_id: app.to_owned(),
            launch_id: launch_id.clone(),
            composite_instance_id: launch_id.clone(),
            location_id: String::new(),
            channel_id: None,
            guild_id: None,
            participants: Vec::new(),
        };
        self.activities.text_stage_minimized = false;
        self.activities.running = Some(Running {
            application_id: app.to_owned(),
            name: display_name,
            launch_id,
            location_id: String::new(),
            channel: 0,
            guild: 0,
            instance,
            ticket: None,
            url: None,
            frame_id: frame_id(),
            started: std::time::Instant::now(),
            interactive_pip: false,
            refreshing: false,
        });
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("{ACTIVITY_PREFIX}ticket:{app}")),
            method: reqwest::Method::POST,
            route: format!("/applications/{app}/proxy-tickets"),
            body: Some(ticket_body(0)),
        });
        self.name_activities();
        self.sync_quest_heartbeats(cx);
        cx.notify();
    }

    /// The age gate, then the first-time notice, then the request.
    fn launch_after_leave(&mut self, app: &str, cx: &mut Context<Self>) {
        let Some((card, flags, verified)) = self.shelf_application(app) else {
            tracing::info!("activity not in the shelf");
            return;
        };
        // `nsfwAllowed == null` is what this client knows of every account.
        if card.requires_age_gate {
            self.activities.dialog = Some(Dialog::AgeGate {
                app: app.to_owned(),
                name: card.name,
            });
            cx.notify();
            return;
        }
        self.launch_after_age_gate(app, cx, flags, verified, &card.name);
    }

    fn launch_after_age_gate(
        &mut self,
        app: &str,
        cx: &mut Context<Self>,
        flags: u64,
        verified: bool,
        name: &str,
    ) {
        if flags & EMBEDDED_RELEASED == 0 && !verified && !ever_launched(app) {
            self.activities.dialog = Some(Dialog::HeadsUp {
                app: app.to_owned(),
                name: name.to_owned(),
            });
            cx.notify();
            return;
        }
        self.launch_go(app, cx);
    }

    /// Join the running instance, or start one.
    fn launch_go(&mut self, app: &str, cx: &mut Context<Self>) {
        let Some((guild, channel)) = self.activities.target else {
            tracing::warn!("activity not launched: its channel is gone");
            return;
        };
        let joins = self.activities.instance_in(channel, app).is_some();
        // Modules 211449, 108959 and 90804: a join in a server's voice channel connects to that channel first.
        if joins
            && self.is_guild_voice(guild, channel)
            && self.call.as_ref().is_none_or(|call| call.channel != channel)
        {
            self.join_voice(guild, channel, cx);
            if self.call.as_ref().is_none_or(|call| call.channel != channel) {
                tracing::info!("activity not launched: its voice channel was not joined");
                return;
            }
        }
        let session = self.launch_session();
        self.activities.awaiting = None;
        self.activities.text_stage_minimized = false;
        self.activities.launching = Some(Launching {
            app: app.to_owned(),
            channel,
            guild,
        });
        let guild_id = (guild != 0).then_some(guild);
        tracing::info!(joins, direct = guild == 0, "activity launch");
        if joins {
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("{ACTIVITY_PREFIX}join:{app}")),
                method: reqwest::Method::POST,
                route: format!("/activities/{channel}/{app}"),
                body: Some(join_body(&session, guild_id)),
            });
        } else {
            let _ = self.requests.send(Request::Fetch {
                key: format!("{ACTIVITY_PREFIX}index:{app}"),
                route: format!("/applications/{app}/application-command-index"),
            });
        }
        cx.notify();
    }

    /// READY's `session_id`, which every launch request names.
    fn launch_session(&self) -> String {
        let session = self.stores.session_id.clone().unwrap_or_default();
        if session.is_empty() {
            tracing::warn!("activity launch without a gateway session");
        }
        session
    }

    /// `INTERACTION_SUCCESS` and `INTERACTION_FAILURE` of the start this session waits for: a failure shows the
    /// "Failed to Launch Activity" dialog (modules 795816, 872142).
    pub(super) fn activity_interaction_event(
        &mut self,
        name: &str,
        data: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(waiting) = self
            .activities
            .awaiting
            .take_if(|waiting| data["nonce"].as_str() == Some(waiting.nonce.as_str()))
        else {
            return;
        };
        if name == "INTERACTION_SUCCESS" {
            tracing::info!("activity launch accepted by the application");
            return;
        }
        let reason = data["reason_code"].as_u64();
        tracing::warn!(reason, "activity launch failed: INTERACTION_FAILURE");
        self.activities.launching = None;
        let app_name = self
            .shelf_application(&waiting.app)
            .map(|(card, _, _)| card.name)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| dc_intl::t("IC5Ann").to_owned());
        self.activities.dialog = Some(Dialog::Failed {
            text: launch_reason_text(
                reason,
                &app_name,
                self.stores.location_metadata.get_country_code(),
            ),
        });
        cx.notify();
    }

    /// The answers of the launch's requests. True when `key` was one of them.
    pub(super) fn activity_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = key.strip_prefix(ACTIVITY_PREFIX) else {
            return false;
        };
        let (step, app) = rest.split_once(':').unwrap_or((rest, ""));
        tracing::info!(step, ok = ?body["ok"].as_bool(), status = ?body["status"].as_u64(), "activity request answered");
        let app = app.to_owned();
        // `launchFrame`'s catch (module 456006, `showErrorModal`): the message of module 872142 for the API error.
        let code = body["body"]["code"].as_u64();
        let failed = move |this: &mut Self, why: &str, cx: &mut Context<Self>| {
            tracing::warn!("activity launch failed: {why}");
            this.activities.launching = None;
            let country = this.stores.location_metadata.get_country_code();
            this.activities.dialog = Some(Dialog::Failed {
                text: launch_error_text(code, country),
            });
            cx.notify();
        };
        match step {
            "index" => {
                let Some(launching) = self.activities.launching.as_ref().filter(|l| l.app == app)
                else {
                    return true;
                };
                let (guild, channel) = (launching.guild, launching.channel);
                let Some(command) = primary_command(body, &app) else {
                    failed(self, "no primary app command for application", cx);
                    return true;
                };
                // GAP: an application that answers the launch itself (`APP_HANDLER`) and is not authorized yet is
                // asked for first (module 972995); here the server's refusal is shown.
                tracing::info!(handler = command["handler"].as_u64(), "activity command found");
                let me = self.stores.current_user.as_ref().map(|user| user.id);
                let command = super::slash::normalize_index_command(&command, me);
                let session = self.launch_session();
                let guild_id = (guild != 0).then_some(guild);
                let nonce = crate::net::nonce();
                self.activities.awaiting = Some(Awaiting {
                    nonce: nonce.clone(),
                    app: app.clone(),
                });
                let _ = self.requests.send(Request::Rest {
                    key: Some(format!("{ACTIVITY_PREFIX}interaction:{app}")),
                    method: reqwest::Method::POST,
                    route: "/interactions".to_owned(),
                    body: Some(launch_interaction(
                        &command, guild_id, channel, &session, &nonce,
                    )),
                });
            }
            "interaction" | "join" => {
                if body["ok"].as_bool() == Some(true) {
                    // `EMBEDDED_ACTIVITY_LAUNCH_SUCCESS`: the shelf closes and the gateway opens the activity.
                    let _launch = self.activities.launching.take();
                    mark_launched(&app);
                    remember_activity(&app);
                    self.close_activity_shelf(cx);
                    #[cfg(target_os = "macos")]
                    if let Some(launch) = _launch.filter(|launch| launch.app == app) {
                        self.open_activity_stage(launch.guild, launch.channel, cx);
                    }
                } else {
                    self.activities.awaiting = None;
                    let why = format!("{step}: status {}, code {code:?}", body["status"]);
                    failed(self, &why, cx);
                }
            }
            "ticket" | "reload" => {
                let ticket = body["body"]["ticket"].as_str().map(str::to_owned);
                if step == "reload" && (body["ok"].as_bool() != Some(true) || ticket.is_none()) {
                    // The activity stays open with the ticket it has, back in the main window (`onRefreshFailed` of
                    // module 735168, `EMBEDDED_ACTIVITY_POP_IN`).
                    if let Some(running) = self.activities.running.as_mut() {
                        running.refreshing = false;
                    }
                    self.activities.page_window = None;
                    if self.activities.window.is_some() {
                        self.pop_in_activity(cx);
                    }
                    let why = format!("new proxy ticket: status {}, code {code:?}", body["status"]);
                    failed(self, &why, cx);
                    return true;
                }
                if body["ok"].as_bool() != Some(true) || ticket.is_none() {
                    // Without a ticket there is no page: the activity is left (module 795816 asks for it first and
                    // does not go on).
                    if self
                        .activities
                        .running
                        .as_ref()
                        .is_some_and(|r| r.application_id == app)
                    {
                        self.leave_activity(cx);
                    }
                    let why = format!("proxy ticket: status {}, code {code:?}", body["status"]);
                    failed(self, &why, cx);
                    return true;
                }
                if let Some(running) = self
                    .activities
                    .running
                    .as_mut()
                    .filter(|running| running.application_id == app)
                {
                    running.url = Some(if running.channel == 0 && running.location_id.is_empty() {
                        main_frame_url(
                            &running.application_id,
                            ticket.as_deref(),
                            &running.frame_id,
                        )
                    } else {
                        activity_url(&running.instance, ticket.as_deref(), &running.frame_id)
                    });
                    running.ticket = ticket;
                    running.refreshing = false;
                }
                cx.notify();
            }
            "ask" => self.activity_ask_answered(&app, body, cx),
            "oauth-public" | "oauth-get" | "oauth-disc" | "oauth-post" | "oauth-ack" => {
                self.oauth_fetched(step, &app, body, cx)
            }
            "leave" => {}
            _ => {}
        }
        cx.notify();
        true
    }

    /// `EMBEDDED_ACTIVITY_UPDATE_V2` and the instances `READY_SUPPLEMENTAL` lists.
    pub(super) fn activity_instance_update(&mut self, data: &Value, cx: &mut Context<Self>) {
        let Some(instance) = parse_instance(data) else {
            return;
        };
        tracing::info!(
            participants = instance.participants.len(),
            "activity instance update"
        );
        if !self.activities.names.contains_key(&instance.application_id) {
            // The row needs the app's name: the shelf has it.
            let guild = instance.guild_id.as_deref().and_then(|id| id.parse().ok());
            let key = shelf_key(guild);
            if self.requested.insert(key.clone()) {
                let route = match guild {
                    Some(guild) => format!("/activities/shelf?guild_id={guild}"),
                    None => "/activities/shelf".to_owned(),
                };
                let _ = self.requests.send(Request::Fetch { key, route });
            }
        }
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let session = self.stores.session_id.clone().unwrap_or_default();
        // `upsert` of module 933958: one instance of an application at a location.
        self.activities.instances.retain(|i| {
            i.application_id != instance.application_id || i.location_id != instance.location_id
        });
        let mine = me.is_some_and(|me| {
            instance
                .participants
                .iter()
                .any(|p| Activities::is_me(p, me, &session))
        });
        if !instance.participants.is_empty() {
            self.activities.instances.push(instance.clone());
        }
        tracing::info!(
            mine,
            running = self.activities.running.is_some(),
            "activity instance is ours"
        );
        match (&self.activities.running, mine) {
            (None, true) => {
                let channel: Id = instance
                    .channel_id
                    .as_deref()
                    .and_then(|id| id.parse().ok())
                    .unwrap_or_default();
                let guild: Id = instance
                    .guild_id
                    .as_deref()
                    .and_then(|id| id.parse().ok())
                    .unwrap_or_default();
                let name = self
                    .shelf_application(&instance.application_id)
                    .map(|(card, _, _)| card.name)
                    .unwrap_or_default();
                let app = instance.application_id.clone();
                self.activities.text_stage_minimized = false;
                self.vv.focus.activity();
                self.activities.awaiting = None;
                self.activities.running = Some(Running {
                    application_id: app.clone(),
                    name,
                    launch_id: instance.launch_id.clone(),
                    location_id: instance.location_id.clone(),
                    channel,
                    guild,
                    instance,
                    ticket: None,
                    url: None,
                    frame_id: frame_id(),
                    started: std::time::Instant::now(),
                    interactive_pip: false,
                    refreshing: false,
                });
                // The gateway can confirm a join after the widget has already unmounted.
                #[cfg(target_os = "macos")]
                if self.is_server_hub_channel(guild, channel)
                    && self.server_hub_activity_target(&app) != Some((guild, channel))
                {
                    self.leave_activity(cx);
                    return;
                }
                let _ = self.requests.send(Request::Rest {
                    key: Some(format!("{ACTIVITY_PREFIX}ticket:{app}")),
                    method: reqwest::Method::POST,
                    route: format!("/applications/{app}/proxy-tickets"),
                    body: Some(ticket_body(channel)),
                });
                self.sync_quest_heartbeats(cx);
            }
            (Some(running), false)
                if running.application_id == instance.application_id
                    && running.location_id == instance.location_id =>
            {
                self.activity_closed(cx);
            }
            (Some(running), true)
                if running.application_id == instance.application_id
                    && running.location_id == instance.location_id =>
            {
                if let Some(running) = self.activities.running.as_mut() {
                    running.launch_id = instance.launch_id.clone();
                    running.instance = instance;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// The gateway events that carry instances (module 933958).
    pub(super) fn activity_dispatched(
        &mut self,
        name: &str,
        data: &Value,
        cx: &mut Context<Self>,
    ) {
        match name {
            "EMBEDDED_ACTIVITY_UPDATE_V2" => {
                self.activity_instance_update(data, cx);
                // Not in the pinned client: VoiceChannelLog (`plugin_hooks/voice_channel_log.rs`).
                if super::plugin_hooks::voice_channel_log::on()
                    && let Some(instance) = parse_instance(data)
                {
                    self.voice_channel_log_on_activity(&instance);
                }
                self.name_activities();
            }
            // `CONNECTION_OPEN_SUPPLEMENTAL`: what is listed now is all there is.
            "READY_SUPPLEMENTAL" => {
                self.activities.instances.clear();
                for guild in data["guilds"].as_array().into_iter().flatten() {
                    self.guild_activity_instances(guild, cx);
                }
                self.name_activities();
                let me = self.stores.current_user.as_ref().map(|user| user.id);
                let gone = self.activities.running.as_ref().is_some_and(|running| {
                    running.channel != 0
                        && !self.activities.instances.iter().any(|instance| {
                            instance.application_id == running.application_id
                                && instance.launch_id == running.launch_id
                                && instance
                                    .participants
                                    .iter()
                                    .any(|p| me.is_some_and(|me| p.user_id == me.to_string()))
                        })
                });
                if gone {
                    tracing::info!("the open activity is not listed after the reconnect");
                    self.activity_closed(cx);
                }
            }
            "GUILD_CREATE" => {
                self.guild_activity_instances(data, cx);
                self.name_activities();
            }
            "CHANNEL_DELETE" => {
                if let Some(channel) = data["id"].as_str() {
                    self.activities
                        .instances
                        .retain(|instance| instance.channel_id.as_deref() != Some(channel));
                }
            }
            _ => {}
        }
    }

    fn guild_activity_instances(&mut self, guild: &Value, cx: &mut Context<Self>) {
        for instance in guild["activity_instances"].as_array().into_iter().flatten() {
            let mut instance = instance.clone();
            instance["guild_id"] = guild["id"].clone();
            self.activity_instance_update(&instance, cx);
        }
    }

    /// The gateway no longer lists this session in the open activity: its page goes.
    fn activity_closed(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = self.activities.running.take() {
            self.terminate_activity_quest_heartbeats(&running.application_id);
            cx.notify();
        }
    }

    /// Asks for a new ticket for the open activity, whose page opens again with it (`od` of module 795816).
    pub(super) fn refresh_activity_ticket(&mut self) {
        let Some(running) = self
            .activities
            .running
            .as_mut()
            .filter(|running| running.url.is_some())
        else {
            return;
        };
        running.refreshing = true;
        let app = &running.application_id;
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("{ACTIVITY_PREFIX}reload:{app}")),
            method: reqwest::Method::POST,
            route: format!("/applications/{app}/proxy-tickets"),
            body: Some(ticket_body(running.channel)),
        });
    }

    /// Leave the running activity: the request, then the page goes, and the activity's own window with it.
    pub(super) fn leave_activity(&mut self, cx: &mut Context<Self>) {
        self.close_activity_window(cx);
        let Some(running) = self.activities.running.take() else {
            return;
        };
        self.activities.oauth = None;
        #[cfg(target_os = "macos")]
        {
            self.activities.host = None;
            self.activities.stage_seen = false;
        }
        self.terminate_activity_quest_heartbeats(&running.application_id);
        if !running.location_id.is_empty() {
            let session = self.stores.session_id.clone().unwrap_or_default();
            let (route, body) = leave_request(&running, &session);
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("{ACTIVITY_PREFIX}leave:{}", running.application_id)),
                method: reqwest::Method::POST,
                route,
                body: Some(body),
            });
        }
        cx.notify();
    }

    /// A Leave button: the activity is left with `showFeedback` (`EMBEDDED_ACTIVITY_CLOSE`), so the Activity survey
    /// may follow (module 220162 `handleActivityClose`), with "Activity included ads" when the application's activity
    /// config (the shelf's entry of it) says it `displays_advertisements`.
    pub(super) fn leave_activity_by_hand(&mut self, cx: &mut Context<Self>) {
        let left = self.activities.running.as_ref().map(|running| {
            let guild = Some(running.guild).filter(|guild| *guild != 0);
            let ads = self.fetched.get(&shelf_key(guild)).is_some_and(|body| {
                body["activities"].as_array().is_some_and(|configs| {
                    configs.iter().any(|config| {
                        config["application_id"].as_str() == Some(running.application_id.as_str())
                            && config["displays_advertisements"].as_bool() == Some(true)
                    })
                })
            });
            (self.running_activity_name().unwrap_or_default(), ads)
        });
        self.leave_activity(cx);
        if let Some((name, ads)) = left {
            self.activity_left(name, ads, cx);
        }
    }

    /// The call ended: an open voice-channel activity is left (`handleRTCConnectionState`), while text/DM activities stay open.
    pub(super) fn leave_activity_on_call_end(&mut self, cx: &mut Context<Self>) {
        if let (Some(call), Some(running)) = (self.call.as_ref(), self.activities.running.as_ref())
            && running.channel == call.channel
        {
            self.leave_activity(cx);
        }
    }

    /// The question or notice that is up, if any.
    pub(super) fn activity_dialog_layer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.activities.dialog.clone()?;
        let close = || -> modal::Handler { Box::new(|this, _, _| this.activities.dialog = None) };
        let cancel = || {
            modal::button(
                "activity-cancel",
                dc_intl::t("4gTnU0"),
                Tone::Secondary,
                |this, _, _| {
                    this.activities.dialog = None;
                },
            )
        };
        let text =
            |text: String| -> Option<AnyElement> { Some(div().child(text).into_any_element()) };
        let current_channel = self
            .activities
            .running
            .as_ref()
            .and_then(|running| {
                self.stores
                    .guild(running.guild)
                    .and_then(|guild| guild.channels.iter().find(|ch| ch.id == running.channel))
                    .map(|ch| ch.name.as_str())
            })
            .unwrap_or_else(|| dc_intl::t("EJRzg7"));
        Some(match dialog {
            Dialog::Leave { current, next } => modal::render(
                modal::Spec {
                    id: "activity-leave",
                    title: dc_intl::t("XkIWkk").into(),
                    subtitle: text(dc_intl::format(
                        "5/Xort",
                        &[
                            ("currentApplicationName", current.into()),
                            ("currentApplicationChannelName", current_channel.into()),
                        ],
                    )),
                    body: None,
                    buttons: vec![
                        cancel(),
                        modal::button("activity-leave-confirm", dc_intl::t("cY+Oob"), Tone::Primary, move |this, _, cx| {
                            this.activities.dialog = None;
                            this.leave_activity(cx);
                            this.launch_activity_in(this.activities.target, &next, cx);
                        }),
                    ],
                    close: close(),
                },
                cx,
            ),
            Dialog::AgeGate { app, name } => modal::render(
                modal::Spec {
                    id: "activity-age-gate",
                    title: dc_intl::t("SSDPOF").into(),
                    subtitle: text(dc_intl::format(
                        "OgmIqy",
                        &[("applicationName", name.into())],
                    )),
                    body: None,
                    buttons: vec![
                        modal::button("activity-age-nope", dc_intl::t("hieTsG"), Tone::Secondary, |this, _, _| {
                            this.activities.dialog = None;
                        }),
                        modal::button("activity-age-continue", dc_intl::t("gZhF+3"), Tone::Critical, move |this, _, cx| {
                            this.activities.dialog = None;
                            if let Some((card, flags, verified)) = this.shelf_application(&app) {
                                this.launch_after_age_gate(&app, cx, flags, verified, &card.name);
                            }
                        }),
                    ],
                    close: close(),
                },
                cx,
            ),
            Dialog::HeadsUp { app, name } => modal::render(
                modal::Spec {
                    id: "activity-heads-up",
                    title: dc_intl::t("06YebE").into(),
                    subtitle: text(dc_intl::format(
                        "s+WDGz",
                        &[("activityName", name.into())],
                    )),
                    body: Some(
                        div()
                            .id("activity-private-learn-more")
                            .cursor_pointer()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-link"))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://support-dev.discord.com/hc/en-us/articles/21692628851351-Private-Activity-Safety")
                            })
                            .child(dc_intl::t("E0gf5l"))
                            .into_any_element(),
                    ),
                    buttons: vec![
                        cancel(),
                        modal::button("activity-heads-continue", dc_intl::t("gZhF+3"), Tone::Primary, move |this, _, cx| {
                            this.activities.dialog = None;
                            this.launch_go(&app, cx);
                        }),
                    ],
                    close: close(),
                },
                cx,
            ),
            // Module 85982 on the dialog of module 189213: no children, so `sm`.
            Dialog::Failed { text: message } => modal::render_small(
                modal::Spec {
                    id: "activity-failed",
                    title: dc_intl::t("PtobXW").into(),
                    subtitle: text(message),
                    body: None,
                    buttons: vec![modal::button(
                        "activity-failed-okay",
                        dc_intl::t("BddRzS"),
                        Tone::Primary,
                        |this, _, _| this.activities.dialog = None,
                    )],
                    close: close(),
                },
                cx,
            ),
        })
    }

    /// Capture only: `activity failed <code>`, what a launch whose request failed with that API error shows.
    #[cfg(feature = "capture")]
    pub(crate) fn script_activity_failed(&mut self, code: Option<u64>) -> String {
        self.activities.launching = None;
        let text = launch_error_text(code, self.stores.location_metadata.get_country_code());
        self.activities.dialog = Some(Dialog::Failed { text: text.clone() });
        format!("failed: {text}")
    }

    /// A one-line state for the capture harness: what the shelf, the launch and the gateway say.
    #[cfg(feature = "capture")]
    pub(crate) fn activity_state_line(&self) -> String {
        let a = &self.activities;
        format!(
            "shelf={} launching={} instances={} running={} ticket={} url={} host=[{}] dialog={} oauth=[{}]",
            self.activity_shelf.is_some(),
            a.launching.is_some(),
            a.instances.len(),
            a.running.as_ref().map(|r| r.name.as_str()).unwrap_or("-"),
            a.running.as_ref().is_some_and(|r| r.ticket.is_some()),
            a.running.as_ref().is_some_and(|r| r.url.is_some()),
            a.host.as_ref().map(|h| h.state()).unwrap_or_default(),
            match &a.dialog {
                None => "-",
                Some(Dialog::Leave { .. }) => "leave",
                Some(Dialog::AgeGate { .. }) => "age-gate",
                Some(Dialog::HeadsUp { .. }) => "heads-up",
                Some(Dialog::Failed { .. }) => "failed",
            },
            a.oauth
                .as_ref()
                .map(|flow| flow.describe())
                .unwrap_or_default()
        )
    }

    /// The capture harness: launches the shelf activity called `name`. The answer names what happened.
    #[cfg(feature = "capture")]
    pub(crate) fn activity_launch_named(&mut self, name: &str, cx: &mut Context<Self>) -> String {
        let guild = self
            .call
            .as_ref()
            .map(|call| call.guild)
            .filter(|g| *g != 0);
        let Some(body) = self.fetched.get(&shelf_key(guild)) else {
            return "the shelf is not loaded".to_owned();
        };
        let Some(card) = parse_shelf(body, chrono::Utc::now())
            .into_iter()
            .find(|card| card.name == name)
        else {
            return "not in the shelf".to_owned();
        };
        self.launch_activity(&card.app_id, cx);
        "launching".to_owned()
    }

    /// Escape closes the notice. True when there was one.
    pub(super) fn activity_dialog_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.activities.dialog.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }
}

fn frame_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_launch_names_the_api_error_like_module_872142() {
        assert_eq!(
            launch_error_message(Some(50107)),
            "This server doesn't have a high enough boosting level for the requested activity"
        );
        assert_eq!(
            launch_error_message(Some(50148)),
            "You cannot launch Activities in this channel."
        );
        assert_eq!(
            launch_error_message(Some(50165)),
            "This Activity is age-restricted"
        );
        assert_eq!(launch_error_message(None), "Unable to launch activity");
        assert_eq!(
            launch_error_text(Some(20_060), Some("BR")),
            "Some activities are currently unavailable in Brazil. Read more: https://support.discord.com/hc/en-us/articles/42704051358359"
        );
        assert_eq!(
            launch_error_text(Some(20_060), Some("US")),
            "Unable to launch activity"
        );
        assert_eq!(
            launch_error_message(Some(10003)),
            "Unable to launch activity"
        );
        assert_eq!(dc_intl::t("PtobXW"), "Failed to Launch Activity");
    }

    #[test]
    fn a_start_the_gateway_refuses_names_its_reason() {
        assert_eq!(
            launch_reason_text(Some(9), "x", None),
            "You cannot launch Activities in this channel."
        );
        assert_eq!(
            launch_reason_text(None, "x", None),
            "Unable to launch activity"
        );
        assert!(launch_reason_text(Some(20), "x", Some("BR")).contains(BRAZIL_ARTICLE));
    }

    fn instance() -> Instance {
        Instance {
            application_id: "880".into(),
            launch_id: "L1".into(),
            composite_instance_id: "C1".into(),
            location_id: "LOC".into(),
            channel_id: Some("55".into()),
            guild_id: Some("44".into()),
            participants: vec![Participant {
                user_id: "9".into(),
                session_id: "sess".into(),
            }],
        }
    }

    #[test]
    fn the_gateway_instance_is_read_with_its_participants() {
        let data = json!({
            "guild_id": "44",
            "instance": {
                "application_id": "880", "launch_id": "L1", "composite_instance_id": "C1",
                "location": {"id": "LOC", "kind": "gc", "channel_id": "55", "guild_id": "44"},
                "participants": [{"user_id": "9", "session_id": "sess", "nonce": "n"}],
                "content_classification": 0
            }
        });
        assert_eq!(parse_instance(&data), Some(instance()));
        assert!(parse_instance(&json!({"instance": {}})).is_none());
    }

    #[test]
    fn only_our_own_session_opens_the_activity() {
        let me = Participant {
            user_id: "9".into(),
            session_id: "sess".into(),
        };
        assert!(Activities::is_me(&me, 9, "sess"));
        assert!(!Activities::is_me(&me, 9, "other"));
        assert!(!Activities::is_me(&me, 8, "sess"));
    }

    fn running_activity() -> Running {
        Running {
            application_id: "880".into(),
            name: "Fixture".into(),
            launch_id: "L1".into(),
            location_id: "LOC".into(),
            channel: 55,
            guild: 44,
            instance: instance(),
            ticket: None,
            url: None,
            frame_id: "f".into(),
            started: std::time::Instant::now(),
            interactive_pip: false,
            refreshing: false,
        }
    }

    #[test]
    fn the_expanded_activity_belongs_to_its_channel_until_minimized() {
        let mut activities = Activities {
            running: Some(running_activity()),
            ..Activities::default()
        };
        assert!(!activities.expanded_in(None));
        assert!(!activities.expanded_in(Some(9)));
        assert!(activities.expanded_in(Some(55)));

        activities.text_stage_minimized = true;
        assert!(!activities.expanded_in(Some(55)));
        assert!(activities.running.is_some());
        activities.text_stage_minimized = false;
        assert!(activities.expanded_in(Some(55)));

        activities.running = None;
        assert!(!activities.expanded_in(Some(55)));
    }

    #[test]
    fn the_page_url_carries_the_ticket_and_no_account_credential() {
        let url = activity_url(&instance(), Some("tk en"), "frame");
        assert!(url.starts_with(
            "https://880.discordsays.com/?instance_id=C1&location_id=LOC&launch_id=L1&"
        ));
        assert!(url.contains("&discord_proxy_ticket=tk%20en&guild_id=44&channel_id=55&frame_id=frame&platform=desktop&discord_shim=1"));
        assert!(!url.contains("session_id") && !url.contains("token="));
        let bare = activity_url(&instance(), None, "f");
        assert!(!bare.contains("discord_proxy_ticket"));
    }

    #[test]
    fn the_request_bodies_match_the_bundle() {
        let command = json!({"id": "c", "application_id": "880", "version": "v", "name": "ba\u{15f}lat", "name_default": "launch", "type": 4, "guild_id": null});
        let command = super::super::slash::normalize_index_command(&command, None);
        let body = launch_interaction(&command, Some(44), 55, "sess", "n1");
        // The server knows the command by its untranslated name, and an absent guild id is no key at all.
        assert_eq!(body["data"]["name"], "launch");
        assert!(body["data"].get("guild_id").is_none());
        let direct = launch_interaction(&command, None, 55, "sess", "n1");
        assert!(direct.get("guild_id").is_none());
        assert_eq!(body["type"], 2);
        assert_eq!(body["application_id"], "880");
        assert_eq!(body["guild_id"], "44");
        assert_eq!(body["channel_id"], "55");
        assert_eq!(body["session_id"], "sess");
        assert_eq!(body["data"]["type"], 4);
        assert_eq!(body["data"]["options"], json!([]));
        assert_eq!(body["data"]["application_command"]["id"], "c");
        assert_eq!(body["nonce"], "n1");
        assert_eq!(
            join_body("s", Some(44)),
            json!({"session_id": "s", "guild_id": "44"})
        );
        assert_eq!(join_body("s", None), json!({"session_id": "s"}));
        assert_eq!(
            ticket_body(55),
            json!({"use_stateless_ticket": true, "channel_id": "55"})
        );
        assert_eq!(
            ticket_body(0),
            json!({"use_stateless_ticket": true, "surface": 0})
        );
        let running = running_activity();
        assert_eq!(
            leave_request(&running, "sess"),
            (
                "/applications/880/activities/LOC/instances/L1/leave".to_owned(),
                json!({"session_id": "sess"})
            )
        );
    }

    #[test]
    fn the_primary_entry_point_is_picked_out_of_the_index() {
        let index = json!({"application_commands": [
            {"id": "1", "type": 1, "application_id": "880"},
            {"id": "2", "type": 4, "application_id": "999"},
            {"id": "3", "type": 4, "application_id": "880"},
        ]});
        assert_eq!(primary_command(&index, "880").unwrap()["id"], "3");
        assert!(primary_command(&index, "1").is_none());
    }

    #[test]
    fn instances_are_found_by_channel() {
        let mut activities = Activities::default();
        activities.instances.push(instance());
        assert!(activities.instance_in(55, "880").is_some());
        assert!(activities.instance_in(56, "880").is_none());
        assert_eq!(activities.in_channel(55).len(), 1);
    }
}

#[cfg(all(test, feature = "capture"))]
mod launch_tests {
    use super::*;
    use crate::net::RequestQueue;
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};

    const APP: &str = "880";
    const DM: Id = 600;
    const TEXT: Id = 501;
    const VOICE: Id = 502;

    fn root(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "session_id": "s1",
                    "user": {"id": "1", "username": "me"},
                    "users": [{"id": "2", "username": "two"}],
                    "private_channels": [{"id": "600", "type": 1, "recipient_ids": ["2"]}],
                    "guilds": [{
                        "id": "500", "name": "Guild", "owner_id": "1",
                        "channels": [
                            {"id": "501", "type": 0, "name": "general", "position": 0},
                            {"id": "502", "type": 2, "name": "voice", "position": 1}
                        ],
                        "roles": [
                            {"id": "500", "name": "@everyone", "position": 0, "permissions": "0"}
                        ],
                        "members": [{"user": {"id": "1", "username": "me"}, "roles": []}]
                    }]
                }),
            );
            root.guild = Some(500);
            root.channel = Some(TEXT);
        });
        (root, queue, cx)
    }

    /// The gateway's instance of `APP` in `channel` with these participants (user, session).
    fn event(guild: Option<Id>, channel: Id, launch: &str, people: &[(&str, &str)]) -> Value {
        let people: Vec<Value> = people
            .iter()
            .map(|(user, session)| json!({"user_id": user, "session_id": session}))
            .collect();
        json!({
            "application_id": APP, "launch_id": launch, "composite_instance_id": launch,
            "location": {
                "id": format!("loc-{channel}"), "channel_id": channel.to_string(),
                "guild_id": guild.map(|id| id.to_string())
            },
            "participants": people
        })
    }

    fn rest(queue: &mut RequestQueue, wanted: &str) -> Option<Value> {
        std::iter::from_fn(|| queue.try_recv()).find_map(|request| match request {
            Request::Rest { route, body, .. } if route == wanted => body,
            _ => None,
        })
    }

    #[gpui::test]
    fn a_join_goes_to_the_channel_the_activity_runs_in(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            let running = event(Some(500), VOICE, "L1", &[("2", "s2")]);
            root.activity_instance_update(&running, cx);
            // In the call, with a text channel open.
            root.fake_guild_call(500, VOICE);
            root.launch_activity_at(500, VOICE, APP, cx);
        });
        assert_eq!(
            rest(&mut queue, "/activities/502/880"),
            Some(json!({"session_id": "s1", "guild_id": "500"}))
        );
    }

    #[gpui::test]
    fn a_join_in_a_voice_channel_connects_to_it_first(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            let running = event(Some(500), VOICE, "L1", &[("2", "s2")]);
            root.activity_instance_update(&running, cx);
            assert!(root.call.is_none());
            root.launch_activity_at(500, VOICE, APP, cx);
            assert_eq!(root.call.as_ref().map(|call| call.channel), Some(VOICE));
        });
        assert!(rest(&mut queue, "/activities/502/880").is_some());
    }

    #[gpui::test]
    fn a_start_the_gateway_refuses_shows_the_failure(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.guild = None;
            root.channel = Some(DM);
            root.launch_activity(APP, cx);
            let index = json!({"application_commands": [
                {"id": "3", "type": 4, "application_id": APP, "version": "1", "name": "launch"}
            ]});
            root.activity_fetched("activity:index:880", &index, cx);
        });
        let body = rest(&mut queue, "/interactions").expect("the start is asked");
        assert_eq!(body["channel_id"], "600");
        assert!(body.get("guild_id").is_none());
        root.update(cx, |root, cx| {
            root.activity_fetched(
                "activity:interaction:880",
                &json!({"ok": true, "status": 204}),
                cx,
            );
            let other = json!({"nonce": "1", "reason_code": 9});
            root.interaction_dispatched("INTERACTION_FAILURE", &other, cx);
            assert!(!root.activities.dialog_open(), "another interaction's answer");
            let ours = json!({"nonce": body["nonce"], "reason_code": 9});
            root.interaction_dispatched("INTERACTION_FAILURE", &ours, cx);
            assert!(root.activities.dialog_open());
            assert!(!root.activities.is_launching());
        });
    }

    /// The shelf does not list every activity. One it does not is asked for, and no window shows its number.
    #[gpui::test]
    fn an_activity_the_shelf_does_not_know_is_asked_for(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            let ours = event(None, DM, "L1", &[("1", "s1")]);
            root.activity_dispatched("EMBEDDED_ACTIVITY_UPDATE_V2", &ours, cx);
            assert_eq!(root.running_activity_name().as_deref(), Some("Activity"));
        });
        let asked = std::iter::from_fn(|| queue.try_recv()).find_map(|request| match request {
            Request::Fetch { key, route } if route.starts_with("/applications/public") => {
                Some((key, route))
            }
            _ => None,
        });
        let (key, route) = asked.expect("the application is asked for");
        assert!(route.contains("application_ids=880"), "{route}");
        // The next word of it, before the answer, does not ask again.
        root.update(cx, |root, cx| {
            let ours = event(None, DM, "L1", &[("1", "s1"), ("2", "s2")]);
            root.activity_dispatched("EMBEDDED_ACTIVITY_UPDATE_V2", &ours, cx);
        });
        let again = std::iter::from_fn(|| queue.try_recv()).any(|request| {
            matches!(request, Request::Fetch { route, .. } if route.starts_with("/applications/public"))
        });
        assert!(!again, "it was asked for twice");
        root.update(cx, |root, cx| {
            let answer = json!([{"id": APP, "name": "Card Table", "icon": null}]);
            root.live_application_batch_fetched(&key, &answer, cx);
            assert_eq!(root.running_activity_name().as_deref(), Some("Card Table"));
            let running = root.activities.running.as_ref().expect("it runs");
            assert_eq!(running.name, "Card Table");
            // It keeps its name when the records are let go of.
            root.fetched.clear();
            assert_eq!(root.activity_name(APP).as_deref(), Some("Card Table"));
        });
    }

    /// An application the answer leaves out is not asked for with every further word of its activity.
    #[gpui::test]
    fn an_application_nobody_knows_is_asked_for_once(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        let mut asked = Vec::new();
        for _ in 0..3 {
            root.update(cx, |root, cx| {
                let theirs = event(None, DM, "L1", &[("2", "s2")]);
                root.activity_dispatched("EMBEDDED_ACTIVITY_UPDATE_V2", &theirs, cx);
            });
            let keys = std::iter::from_fn(|| queue.try_recv()).filter_map(|request| match request {
                Request::Fetch { key, route } if route.starts_with("/applications/public") => {
                    Some(key)
                }
                _ => None,
            });
            asked.extend(keys);
            root.update(cx, |root, cx| {
                root.live_application_batch_fetched(&asked[0], &json!([]), cx);
            });
        }
        assert_eq!(asked.len(), 1);
    }

    #[gpui::test]
    fn a_frame_without_a_name_shows_no_number(cx: &mut TestAppContext) {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.launch_frame_activity(APP, None, cx);
            assert_eq!(root.running_activity_name().as_deref(), Some("Activity"));
            let collection = json!([{"application_directory_collection_items": [
                {"application": {"id": APP}}
            ]}]);
            let (card, ..) = collection_application(&collection, APP).expect("it is listed");
            assert_eq!(card.name, "");
        });
    }

    #[gpui::test]
    fn a_reconnect_replaces_the_known_instances(cx: &mut TestAppContext) {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            let ours = [("1", "s1"), ("2", "s2")];
            root.activity_instance_update(&event(Some(500), VOICE, "L1", &ours), cx);
            assert!(root.activities.running.is_some());
            // A new launch at the same place takes the old one's.
            root.activity_instance_update(&event(Some(500), VOICE, "L2", &ours), cx);
            assert_eq!(root.activities.in_channel(VOICE).len(), 1);
            let listed = event(None, VOICE, "L2", &ours);
            let ready = json!({"guilds": [{"id": "500", "activity_instances": [listed]}]});
            root.activity_dispatched("READY_SUPPLEMENTAL", &ready, cx);
            assert!(root.activities.running.is_some(), "still listed");
            root.activity_dispatched("READY_SUPPLEMENTAL", &json!({"guilds": [{"id": "500"}]}), cx);
            assert!(root.activities.in_channel(VOICE).is_empty());
            assert!(root.activities.running.is_none(), "no longer listed");
        });
    }

    #[gpui::test]
    fn an_activity_without_a_ticket_is_left(cx: &mut TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.activity_instance_update(&event(None, DM, "L1", &[("1", "s1")]), cx);
            assert!(root.activities.running.is_some());
            let refused = json!({"ok": false, "status": 403, "body": {"code": 50013}});
            root.activity_fetched("activity:ticket:880", &refused, cx);
            assert!(root.activities.running.is_none() && root.activities.dialog_open());
        });
        let route = "/applications/880/activities/loc-600/instances/L1/leave";
        assert!(rest(&mut queue, route).is_some());
    }
}
