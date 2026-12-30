//! The request that makes a server, for the three dialogs that do: the rail's Create Your Server (`POST /guilds`,
//! module 943457), a server template's (`POST /guilds/templates/{code}`, module 584265) and a Student Hub's (module
//! 668822).
//!
//! One is under way at a time and it belongs to the window, not to a dialog: closing the dialog, going back in it or
//! opening it again neither forgets the request nor lets a second one out. The official dialog has no such guard; it
//! sends one per press of Enter.

use super::super::accept_invite::unwrap_rest_envelope;
use super::super::rest_captcha::{self, CaptchaContext, PendingRestRequest};
use super::super::{Root, discover};
use crate::net::Request;
use dc_state::Id;
use gpui::Context;
use serde_json::Value;
use std::collections::HashSet;

/// The answers' keys start with this; the request's number follows.
pub(in crate::ui) const CREATE_GUILD_KEY: &str = "add-server:create-guild:";

/// What is wrong with a form, as `LG` of module 319400 reads an answer: the name's own error, shown under its field,
/// and what is said at the end of the form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FormError {
    pub name: Option<String>,
    pub message: Option<String>,
}

impl FormError {
    /// Reads the body of a refused request. Differs from `LG` in one point: an error of another field (the icon's)
    /// is said at the end, where the official form shows nothing at all.
    pub(crate) fn read(body: &Value) -> Self {
        let said = |message: Option<&str>| Self {
            name: None,
            message: Some(
                message
                    .filter(|message| !message.is_empty())
                    .map_or_else(unexpected, str::to_owned),
            ),
        };
        let Some(fields) = body.as_object() else {
            return said(None);
        };
        // The older form of a refusal: `{"name": ["Must be 2 or more in length."]}`.
        if body["message"].as_str().is_none() || body["code"].is_array() {
            if let Some(captcha) = fields.get("captcha_key") {
                return said(captcha[0].as_str());
            }
            if let Some(name) = first_line(&body["name"]) {
                return Self {
                    name: Some(name),
                    message: None,
                };
            }
            return said(fields.values().find_map(first_line).as_deref());
        }
        if let Some(name) = body["errors"]["name"]["_errors"][0]["message"].as_str() {
            return Self {
                name: Some(name.to_owned()),
                message: None,
            };
        }
        match rest_captcha::first_nested_error_message(&body["errors"]) {
            Some(message) => said(Some(&message)),
            None => said(body["message"].as_str()),
        }
    }
}

/// The first line of an older refusal's field: a list of texts, or one text.
fn first_line(value: &Value) -> Option<String> {
    value
        .as_str()
        .or_else(|| value[0].as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// What an error without a text of its own says.
fn unexpected() -> String {
    dc_intl::format(
        "aTVNes",
        &[("statusPageURL", "https://discordstatus.com".into())],
    )
}

/// Which dialog asks, and what it does with the new server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Origin {
    /// The rail's dialog by its number: it closes and the server opens.
    Rail { dialog: u64 },
    /// A server template's dialog: likewise.
    Template,
    /// A Student Hub's dialog: the server goes into the hub's directory.
    Hub {
        dialog: u64,
        entry: discover::hub_add_server::Entry,
    },
}

#[derive(Clone, Debug)]
struct Pending {
    key: String,
    /// The form that shows what went wrong.
    form: u64,
    origin: Origin,
    name: String,
    route: String,
    body: Value,
    /// The servers there were when it was sent.
    known: Vec<Id>,
}

/// The request under way, and the numbers of the forms, dialogs and requests.
#[derive(Default)]
pub(in crate::ui) struct GuildCreation {
    serial: u64,
    pending: Option<Pending>,
    /// The last request that ended without an answer while its dialog is open: the server may still turn up.
    lost: Option<Pending>,
    /// The keys of [`Root::create_once`] without an answer.
    once: HashSet<String>,
}

impl Root {
    /// Sends a `POST` that makes something new each time (a role, a webhook, a template), unless the one before it with
    /// this key has no answer yet: a second click is not a second role. False when nothing was sent.
    pub(in crate::ui) fn create_once(&mut self, key: String, route: String, body: Value) -> bool {
        if !self.guild_creation.once.insert(key.clone()) {
            return false;
        }
        let _ = self.requests.send(Request::Rest {
            key: Some(key),
            method: reqwest::Method::POST,
            route,
            body: Some(body),
        });
        true
    }

    pub(in crate::ui) fn create_once_answered(&mut self, key: &str) {
        self.guild_creation.once.remove(key);
    }

    /// A number no other form, dialog or request of this window has.
    pub(in crate::ui) fn next_guild_form(&mut self) -> u64 {
        self.guild_creation.serial += 1;
        self.guild_creation.serial
    }

    /// Whether a new server is on its way: every Create button waits for it.
    pub(in crate::ui) fn creating_guild(&self) -> bool {
        self.guild_creation.pending.is_some()
    }

    /// Asks for a server, unless one is already on its way.
    pub(in crate::ui) fn create_guild(
        &mut self,
        form: u64,
        origin: Origin,
        route: String,
        body: Value,
        cx: &mut Context<Self>,
    ) {
        if self.creating_guild() {
            return;
        }
        let pending = Pending {
            key: format!("{CREATE_GUILD_KEY}{}", self.next_guild_form()),
            form,
            origin,
            name: body["name"].as_str().unwrap_or_default().to_owned(),
            route,
            body,
            known: self.stores.guilds.iter().map(|guild| guild.id).collect(),
        };
        if let Some(form) = self.guild_form_mut(form) {
            form.error = None;
        }
        let _ = self.requests.send(Request::Rest {
            key: Some(pending.key.clone()),
            method: reqwest::Method::POST,
            route: pending.route.clone(),
            body: Some(pending.body.clone()),
        });
        self.guild_creation.lost = None;
        self.guild_creation.pending = Some(pending);
        cx.notify();
    }

    /// The answer to [`Self::create_guild`]. A captcha keeps the request waiting for its retry.
    pub(in crate::ui) fn guild_create_answered(
        &mut self,
        key: &str,
        report: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self
            .guild_creation
            .pending
            .take_if(|pending| pending.key == key)
        else {
            return;
        };
        cx.notify();
        if let Some((challenge, invalid)) = rest_captcha::parse_captcha_response(report) {
            let request = PendingRestRequest {
                key: pending.key.clone(),
                method: reqwest::Method::POST,
                route: pending.route.clone(),
                body: Some(pending.body.clone()),
                rest_context: None,
                context: CaptchaContext::GuildCreate {
                    key: pending.key.clone(),
                },
            };
            self.guild_creation.pending = Some(pending);
            self.open_rest_captcha(
                challenge,
                request,
                rest_captcha::invalid_retry_note(invalid),
                cx,
            );
            return;
        }
        let (ok, payload) = unwrap_rest_envelope(report);
        let made = payload["id"].as_str().and_then(|id| id.parse::<Id>().ok());
        if ok && let Some(guild) = made {
            self.guild_created(guild, pending);
            return;
        }
        // No answer at all, or a gateway's instead of the service's: the server may have been made all the same, and
        // then it is in the list.
        let lost = !ok
            && report["rate_limited"] != true
            && report["refused"] != true
            && report["status"]
                .as_u64()
                .is_some_and(|status| status == 0 || status >= 500);
        if lost && let Some(guild) = self.guild_made_by(&pending) {
            self.guild_created(guild, pending);
            return;
        }
        let error = FormError::read(if ok { &Value::Null } else { payload });
        if let Origin::Hub { dialog, .. } = pending.origin {
            // The hub's last step shows it, a step after the form.
            self.hub_guild_refused(dialog, error);
        } else if let Some(form) = self.guild_form_mut(pending.form) {
            form.error = Some(error);
        }
        if lost && self.guild_dialog_open(&pending) {
            self.guild_creation.lost = Some(pending);
        }
    }

    /// Whether the dialog that asked is still open, on whichever of its steps.
    fn guild_dialog_open(&self, pending: &Pending) -> bool {
        match pending.origin {
            Origin::Rail { dialog } => self
                .add_server
                .as_ref()
                .is_some_and(|add| add.dialog == dialog),
            Origin::Template => self
                .template_accept
                .as_ref()
                .is_some_and(|modal| modal.form.id == pending.form),
            Origin::Hub { dialog, .. } => self
                .hub_add_server_modal
                .as_ref()
                .is_some_and(|modal| modal.dialog == dialog),
        }
    }

    /// The captcha of a new server was closed unsolved: the form can be sent again.
    pub(in crate::ui) fn guild_create_cancelled(&mut self, key: &str) {
        self.guild_creation
            .pending
            .take_if(|pending| pending.key == key);
    }

    /// A server joined the list: the one of a request that never got its answer ends that request well, if its dialog
    /// is still open.
    pub(in crate::ui) fn guild_create_arrived(&mut self) {
        let Some(lost) = self.guild_creation.lost.take() else {
            return;
        };
        if !self.guild_dialog_open(&lost) {
            return;
        }
        match self.guild_made_by(&lost) {
            Some(guild) => self.guild_created(guild, lost),
            None => self.guild_creation.lost = Some(lost),
        }
    }

    /// This account's server that was not there when `pending` was sent and has the name it asked for.
    fn guild_made_by(&self, pending: &Pending) -> Option<Id> {
        let me = self.stores.current_user.as_ref()?.id;
        self.stores
            .guilds
            .iter()
            .find(|guild| {
                guild.owner_id == Some(me)
                    && guild.name.trim() == pending.name.trim()
                    && !pending.known.contains(&guild.id)
            })
            .map(|guild| guild.id)
    }

    /// Capture harness: the rail's form while its server is on its way (nothing is sent), or with a refused answer.
    #[cfg(feature = "capture")]
    pub(in crate::ui) fn script_guild_create(&mut self, state: &str) {
        self.guild_creation.pending = None;
        let Some(add) = self.add_server.as_mut() else {
            return;
        };
        let refused = |body: Value| Some(FormError::read(&body));
        match state {
            "name-error" => {
                add.form.error = refused(serde_json::json!({
                    "message": "Invalid Form Body",
                    "code": 50035,
                    "errors": {"name": {"_errors": [
                        {"message": "Must be between 2 and 100 in length."}
                    ]}},
                }));
            }
            "error" => add.form.error = refused(Value::Null),
            _ => {
                self.guild_creation.pending = Some(Pending {
                    key: format!("{CREATE_GUILD_KEY}script"),
                    form: add.form.id,
                    origin: Origin::Rail { dialog: add.dialog },
                    name: String::new(),
                    route: String::new(),
                    body: Value::Null,
                    known: Vec::new(),
                });
            }
        }
    }

    fn guild_created(&mut self, guild: Id, pending: Pending) {
        match pending.origin {
            Origin::Rail { dialog } => {
                self.add_server.take_if(|add| add.dialog == dialog);
            }
            Origin::Template => {
                self.template_accept
                    .take_if(|modal| modal.form.id == pending.form);
            }
            Origin::Hub { dialog, entry } => {
                self.hub_guild_created(dialog, guild, pending.name, &entry);
                return;
            }
        }
        // `transitionToGuildSync` (module 778858): at once, or when the server reaches the list.
        if self.stores.guilds.iter().any(|known| known.id == guild) {
            self.select(guild, None);
        } else {
            self.pending_join = Some(guild);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at_name(text: &str) -> FormError {
        FormError {
            name: Some(text.to_owned()),
            message: None,
        }
    }

    fn at_end(text: &str) -> FormError {
        FormError {
            name: None,
            message: Some(text.to_owned()),
        }
    }

    #[test]
    fn a_refused_name_is_said_under_its_field() {
        let refused = json!({
            "message": "Invalid Form Body",
            "code": 50035,
            "errors": {"name": {"_errors": [
                {"code": "BASE_TYPE_BAD_LENGTH", "message": "Must be between 2 and 100 in length."}
            ]}},
        });
        assert_eq!(
            FormError::read(&refused),
            at_name("Must be between 2 and 100 in length.")
        );
        // The older form, which `POST /guilds/templates/{code}` answers with.
        assert_eq!(
            FormError::read(&json!({"name": ["This field is required"]})),
            at_name("This field is required")
        );
    }

    #[test]
    fn any_other_refusal_is_said_at_the_end() {
        assert_eq!(
            FormError::read(&json!({
                "message": "Maximum number of guilds reached (100)",
                "code": 30001,
            })),
            at_end("Maximum number of guilds reached (100)")
        );
        assert_eq!(
            FormError::read(&json!({
                "message": "Invalid Form Body",
                "code": 50035,
                "errors": {"icon": {"_errors": [
                    {"code": "BINARY_TYPE_MAX_SIZE", "message": "File cannot be larger than 10240.0 kb."}
                ]}},
            })),
            at_end("File cannot be larger than 10240.0 kb.")
        );
        assert_eq!(
            FormError::read(&json!({"captcha_key": ["captcha-required"]})),
            at_end("captcha-required")
        );
        assert_eq!(
            FormError::read(&json!({"message": "You are being rate limited.", "retry_after": 3.5})),
            at_end("You are being rate limited.")
        );
    }

    #[test]
    fn an_answer_without_a_text_says_the_default() {
        for body in [
            Value::Null,
            json!({}),
            json!({"message": "", "code": 0}),
            json!("bad gateway"),
        ] {
            let error = FormError::read(&body);
            assert_eq!(error.name, None);
            assert!(
                error.message.is_some_and(|text| text.starts_with("Oops!")),
                "{body}"
            );
        }
    }
}
