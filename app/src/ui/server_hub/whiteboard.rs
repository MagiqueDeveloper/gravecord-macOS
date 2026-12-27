//! The whiteboard widget (`WHITEBOARD` of module 220744, stylesheet 953538): the Whiteboard activity of the hub's own
//! channel inside the card.

use super::super::live_activity::tokens_key;
use super::super::modal::{self, Tone};
use super::super::{Root, color, unread_dms};
use super::data::{Kind, Space};
use super::page::{Card, Place, WHITEBOARD_PREVIEW, loading_button, text};
use crate::net::Request;
use dc_state::{Id, permissions};
use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};
use serde_json::Value;

/// `NW` of module 487887.
pub(super) const WHITEBOARD: &str = "1070087967294631976";

/// Whether this opening of the page has started the whiteboard already.
#[derive(Default)]
pub(super) struct Launch {
    started: bool,
}

/// Whether the newest of the account's `tokens` for the whiteboard covers every scope its user install asks for.
/// `None` while the tokens are on their way.
fn authorized(tokens: &Value, application: Option<&Value>) -> Option<bool> {
    let newest = tokens
        .as_array()?
        .iter()
        .filter(|token| token["application"]["id"].as_str() == Some(WHITEBOARD))
        .max_by_key(|token| super::data::id(&token["id"]));
    let Some(token) = newest else {
        return Some(false);
    };
    let asked = application.and_then(|application| {
        application["integration_types_config"]["1"]["oauth2_install_params"]["scopes"].as_array()
    });
    let given = token["scopes"].as_array();
    Some(asked.is_none_or(|asked| {
        asked
            .iter()
            .all(|scope| given.is_some_and(|given| given.contains(scope)))
    }))
}

impl Root {
    #[cfg(target_os = "macos")]
    pub(in crate::ui) fn is_server_hub_channel(&self, guild: Id, channel: Id) -> bool {
        self.server_hub_activity_target(WHITEBOARD) == Some((guild, channel))
            || self
                .stores
                .guild(guild)
                .and_then(|guild| guild.guild_space_channel.as_deref())
                .is_some_and(|hub| hub.id == channel)
    }

    fn hub_whiteboard_authorized(&self) -> Option<bool> {
        authorized(
            self.fetched.get(&tokens_key(WHITEBOARD))?,
            self.hub_application(WHITEBOARD),
        )
    }

    fn hub_whiteboard_allowed(&self, guild: Id, channel: Id) -> bool {
        self.stores
            .guild(guild)
            .and_then(|guild| Some((guild, guild.guild_space_channel.as_deref()?)))
            .filter(|(_, hub)| hub.id == channel)
            .is_some_and(|(guild, channel)| {
                unread_dms::can_in_guild_channel(
                    &self.stores,
                    guild,
                    channel,
                    permissions::USE_EMBEDDED_ACTIVITIES,
                )
            })
    }

    fn hub_whiteboard_runs(&self, channel: Id) -> bool {
        self.activities.running.as_ref().is_some_and(|running| {
            running.channel == channel && running.application_id == WHITEBOARD
        })
    }

    /// Where the whiteboard starts while its hub is open.
    pub(in crate::ui) fn server_hub_activity_target(&self, app: &str) -> Option<(Id, Id)> {
        let view = self
            .server_hub
            .view
            .as_ref()
            .filter(|view| app == WHITEBOARD && self.guild_space_open && self.guild == Some(view.guild))?;
        Some((view.guild, view.channel?))
    }

    /// The part of the window the page scrolls in, which the whiteboard's own window must not leave.
    pub(in crate::ui) fn server_hub_clip(&self) -> Option<gpui::Bounds<gpui::Pixels>> {
        let view = self.server_hub.view.as_ref()?;
        self.hub_whiteboard_runs(view.channel?)
            .then(|| view.scroll.bounds())
    }

    /// What the card needs to know, and the start of a whiteboard the account has authorized before.
    pub(super) fn prepare_server_hub_whiteboard(
        &mut self,
        guild: Id,
        space: &Space,
        cx: &mut Context<Self>,
    ) {
        let shown = space
            .widgets
            .iter()
            .any(|widget| widget.kind == Kind::Whiteboard && !widget.locked);
        let Some(channel) = space.channel.filter(|_| shown) else {
            return;
        };
        if self.hub_whiteboard_runs(channel) {
            self.activities.stage_seen = self.hub_whiteboard_allowed(guild, channel);
            return;
        }
        self.request_presence_apps_batch(&[WHITEBOARD.to_owned()]);
        let key = tokens_key(WHITEBOARD);
        if !self.fetched.contains_key(&key) {
            self.fetched.insert(key.clone(), Value::Null);
            let _ = self.requests.send(Request::Fetch {
                key,
                route: format!("/oauth2/tokens?application_ids={WHITEBOARD}"),
            });
        }
        let started = self
            .server_hub
            .view
            .as_ref()
            .is_none_or(|view| view.whiteboard.started);
        if !started
            && self.hub_whiteboard_allowed(guild, channel)
            && self.hub_whiteboard_authorized() == Some(true)
        {
            self.launch_hub_whiteboard(cx);
        }
    }

    fn launch_hub_whiteboard(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.server_hub.view.as_mut() {
            view.whiteboard.started = true;
        }
        let name = self
            .hub_application(WHITEBOARD)
            .and_then(|application| application["name"].as_str())
            .map(str::to_owned);
        if let Some(name) = name {
            self.activities.names.insert(WHITEBOARD.to_owned(), name);
        }
        self.launch_activity(WHITEBOARD, cx);
    }

    /// The page is left: so is its whiteboard (module 930417's unmount).
    pub(super) fn leave_server_hub_activity(
        &mut self,
        channel: Option<Id>,
        cx: &mut Context<Self>,
    ) {
        if channel.is_some_and(|channel| self.hub_whiteboard_runs(channel)) {
            self.leave_activity(cx);
        }
    }

    pub(super) fn whiteboard_card(&self, place: &Place, cx: &mut Context<Self>) -> Card {
        let channel = self.server_hub.view.as_ref().and_then(|view| view.channel);
        let stage = div()
            .w(px(place.width))
            .h(px(place.width * 2. / 3.))
            .flex()
            .items_center()
            .justify_center();
        let body = match channel {
            None => stage.child(self.hub_content(WHITEBOARD_PREVIEW, 200., 192.)),
            Some(channel) if !self.hub_whiteboard_allowed(place.guild, channel) => {
                stage.child(text(14., 400., "--text-muted").child(dc_intl::t("nXc/MQ")))
            }
            Some(channel) if self.hub_whiteboard_runs(channel) => {
                stage.bg(color("--black")).child(self.activity_stage_view())
            }
            Some(_) => stage.children(
                (self.hub_whiteboard_authorized() == Some(false))
                    .then(|| self.whiteboard_button(cx)),
            ),
        };
        Card {
            title: place.title(""),
            body: Some(body.into_any_element()),
            ..Card::default()
        }
    }

    fn whiteboard_button(&self, cx: &mut Context<Self>) -> AnyElement {
        const ID: &str = "server-hub-whiteboard";
        let label = dc_intl::t("PSuly6");
        if self.activities.is_launching() {
            return loading_button(ID, label, 40.);
        }
        modal::content_button(
            modal::button(ID, label, Tone::Secondary, |this, _, cx| {
                this.launch_hub_whiteboard(cx);
            }),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_whiteboard_starts_itself_only_with_every_scope() {
        let token = |id: &str, app: &str, scopes: &[&str]| json!({"id": id, "application": {"id": app}, "scopes": scopes});
        let application = json!({"integration_types_config": {"1": {
            "oauth2_install_params": {"scopes": ["identify", "guilds"]}
        }}});
        let known = |tokens: Value| authorized(&tokens, Some(&application));
        assert_eq!(known(Value::Null), None);
        assert_eq!(known(json!([])), Some(false));
        assert_eq!(
            known(json!([token("1", "7", &["identify", "guilds"])])),
            Some(false)
        );
        assert_eq!(
            known(json!([token("1", WHITEBOARD, &["identify"])])),
            Some(false)
        );
        let all = token("1", WHITEBOARD, &["guilds", "identify", "email"]);
        assert_eq!(known(json!([all])), Some(true));
        // The newest token counts.
        assert_eq!(
            known(json!([all, token("2", WHITEBOARD, &["identify"])])),
            Some(false)
        );
        // An application that names no scopes asks for none.
        assert_eq!(
            authorized(&json!([token("1", WHITEBOARD, &[])]), None),
            Some(true)
        );
    }
}
