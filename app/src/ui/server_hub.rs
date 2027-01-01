//! A server's Server Hub (modules 930417 and 596339): its row in the channel list, the page's data and the requests
//! that bring it. The page itself is in `page`, a widget's card in the file of its name.
//!
//! The page's editor (moving, adding and removing widgets, their settings, the banner) is not built, so its buttons
//! are not drawn.

mod data;
mod games;
mod leaderboard;
mod music;
mod page;
mod sharing;
mod whiteboard;

#[cfg(feature = "capture")]
mod fixture;
#[cfg(all(test, feature = "capture"))]
mod page_tests;

use super::chat_notices::{Alert, Then};
use super::settings::{CONSENT_KEY, CONSENT_ROUTE};
use super::tooltip::{Side, Tip};
use super::{Root, color, icon};
use crate::net::Request;
use crate::parity::Parity as _;
use data::{Hydrations, SpaceEntry, Status, Wait, WidgetData};
use dc_state::Id;
use gpui::{AnyElement, Context, FontWeight, IntoElement, Window, div, prelude::*, px};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const PREFIX: &str = "server-hub:";

/// The page as it is open: gone with the page.
struct View {
    guild: Id,
    /// The page has just opened, so every widget is asked for again, not only the ones without data.
    rehydrate: bool,
    /// The channel the hub's activity runs in, for leaving it with the page.
    channel: Option<Id>,
    scroll: gpui::ScrollHandle,
    lists: HashMap<String, gpui::ScrollHandle>,
    /// The open list of a game's players.
    players: Option<games::Players>,
    music: HashMap<String, music::MusicView>,
    /// Whether the current user could not be ranked when the page opened, for the text once they can.
    joined: leaderboard::Joined,
    whiteboard: whiteboard::Launch,
}

impl View {
    fn new(guild: Id) -> Self {
        Self {
            guild,
            rehydrate: true,
            channel: None,
            scroll: gpui::ScrollHandle::new(),
            lists: HashMap::new(),
            players: None,
            music: HashMap::new(),
            joined: leaderboard::Joined::default(),
            whiteboard: whiteboard::Launch::default(),
        }
    }
}

pub(crate) enum Modal {
    /// A leaderboard in full (`MaximizeIcon` of its card).
    Leaderboard { guild: Id, widget: String },
    /// "Share your activity" (module 499334).
    Sharing {
        guild: Id,
        requirement: sharing::Requirement,
        description: String,
    },
    /// "Share your music" (module 70111).
    Music { guild: Id, widget_name: String },
}

/// `GuildSpaceStore`, `GuildSpaceHydrationStore` and the page's own state.
#[derive(Default)]
pub(crate) struct ServerHubs {
    spaces: HashMap<Id, SpaceEntry>,
    hydrations: HashMap<Id, Hydrations>,
    /// What each widget's type costs in boosts; only locked cards show it.
    prices: HashMap<Id, HashMap<String, u64>>,
    /// `Publish` of the draft notice: on its way, or failed.
    publish: HashMap<Id, Status>,
    serial: u64,
    view: Option<View>,
    pub(super) modal: Option<Modal>,
}

impl ServerHubs {
    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    fn space(&self, guild: Id) -> Option<Rc<data::Space>> {
        self.spaces.get(&guild)?.space.clone()
    }

    fn hydration(&self, guild: Id, widget: &str) -> data::Hydration {
        self.hydrations
            .get(&guild)
            .and_then(|entry| entry.widgets.get(widget))
            .cloned()
            .unwrap_or_default()
    }
}

/// `widget_ids` as the official client writes a list into a query: the name once for each id.
fn hydrate_route(guild: Id, ids: &[String]) -> String {
    let query: Vec<String> = ids.iter().map(|id| format!("widget_ids={id}")).collect();
    format!("/guilds/{guild}/space/widgets/hydrate?{}", query.join("&"))
}

fn read(key: String, route: String) -> Request {
    Request::Rest {
        key: Some(key),
        method: reqwest::Method::GET,
        route,
        body: None,
    }
}

/// `boost_price` by widget type of `GET /guilds/{id}/space/widgets/catalog`.
fn prices_of(body: &Value) -> HashMap<String, u64> {
    body["widgets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some((
                item["type"].as_str()?.to_owned(),
                item["boost_price"].as_u64()?,
            ))
        })
        .collect()
}

/// Module 317634's body: a hub that is turned off is a draft again.
fn switch_body(on: bool) -> Value {
    if on {
        json!({"enabled": true})
    } else {
        json!({"enabled": false, "publish_status": 0})
    }
}

impl Root {
    /// The Server Hub row of the channel list (`ek` of module 616740), above Events.
    pub(super) fn server_hub_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let guild = self
            .guild
            .filter(|guild| self.stores.has_guild_space(*guild))?;
        let selected = self.guild_space_open;
        let published = self.server_hub_published(guild);
        let density = self.ui_density();
        let row_h = density.channel_row_height();
        let space_xs = density.space_xs();
        let tint = if selected {
            "--text-strong"
        } else {
            "--channels-default"
        };
        // `iconItem_Wx6SnQ`: only while the row is hovered.
        let disable = (self.stores.can_manage_guild_space(guild) && !published).then(|| {
            self.with_tip(
                "server-hub-disable",
                Tip::text(dc_intl::t("R9GHya"), Side::Top),
                div()
                    .id("server-hub-disable")
                    .group("server-hub-disable")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask_disable_server_hub(guild, cx);
                    }))
                    .child(
                        gpui::svg()
                            .path("icons/x_small.svg")
                            .size(px(16.))
                            .text_color(color("--interactive-text-default"))
                            .group_hover("server-hub-disable", |style| {
                                style.text_color(color("--interactive-text-hover"))
                            }),
                    ),
                cx,
            )
            .flex_none()
            .invisible()
            .group_hover("server-hub-link", |style| style.visible())
        });
        Some(
            div()
                .flex_none()
                .h(px(row_h))
                .pt(px(1.))
                .px(px(space_xs))
                .child(
                    div()
                        .id("server-hub-link")
                        .group("server-hub-link")
                        .parity("server-hub-link")
                        .h(px(row_h - 2.))
                        .w(px(self.sidebar_row_width() + 8. - space_xs))
                        .px(px(space_xs))
                        .rounded(px(super::theme_radius(8.)))
                        .flex()
                        .items_center()
                        .gap(px(space_xs))
                        .cursor_pointer()
                        .when(selected, |row| row.bg(color("--background-mod-normal")))
                        .when(!selected, |row| {
                            row.hover(|style| style.bg(color("--interactive-background-hover")))
                        })
                        .active(|style| style.bg(color("--interactive-background-active")))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_server_hub(guild, cx)),
                        )
                        .child(icon("community_house", 20., tint))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(16.))
                                .line_height(px(24.))
                                .font_weight(FontWeight(500.))
                                .text_color(color(tint))
                                .when(!selected, |name| {
                                    name.group_hover("server-hub-link", |style| {
                                        style.text_color(color("--interactive-text-hover"))
                                    })
                                })
                                .child(dc_intl::t("04IVMq")),
                        )
                        .children(disable),
                )
                .into_any_element(),
        )
    }

    fn server_hub_published(&self, guild: Id) -> bool {
        self.stores
            .guild(guild)
            .and_then(|guild| guild.guild_space_settings)
            .is_some_and(|settings| settings.publish_status == dc_state::guild_space::PUBLISHED)
    }

    /// Whether the page has its header: not before the hub is there.
    pub(super) fn server_hub_loaded(&self) -> bool {
        self.guild
            .is_some_and(|guild| self.server_hub.space(guild).is_some())
    }

    /// `/channels/{guild}/guild-space`.
    pub(super) fn open_server_hub(&mut self, guild: Id, cx: &mut Context<Self>) {
        if !self.stores.has_guild_space(guild) {
            return;
        }
        if self.guild != Some(guild) {
            self.select(guild, None);
        }
        let from = self.route();
        let mut to = from;
        to.favorites = false;
        to.channel = None;
        to.guild_guide = false;
        to.channel_browser = false;
        to.guild_space = true;
        self.history.visit(from, to);
        self.favorites_view = false;
        self.note_reading_place();
        self.channel = None;
        self.member_view = None;
        self.guild_guide_open = false;
        self.channel_browser_open = false;
        self.guild_space_open = true;
        // Another route: the onboarding flow (`GUILD_ONBOARDING`) is left.
        self.onboarding_flow = None;
        cx.notify();
    }

    /// The disable question (module 643065).
    fn ask_disable_server_hub(&mut self, guild: Id, cx: &mut Context<Self>) {
        let mut alert = Alert::show(
            "server-hub-disable",
            dc_intl::t("uG3Bwy"),
            Some(dc_intl::t("HyZ4FE").to_owned()),
            Some(dc_intl::t("ETE/oC").to_owned()),
            Some(dc_intl::t("R9GHya").to_owned()),
            Then::DisableServerHub { guild },
        );
        if let Some(confirm) = alert.buttons.last_mut() {
            confirm.tone = super::modal::Tone::Critical;
        }
        self.chat_extra.alert = Some(alert);
        cx.notify();
    }

    fn send_server_hub_settings(&mut self, guild: Id, why: &str, body: Value) {
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("{PREFIX}settings:{guild}:{why}")),
            method: reqwest::Method::PATCH,
            route: format!("/guilds/{guild}/space/settings"),
            body: Some(body),
        });
    }

    pub(super) fn disable_server_hub(&mut self, guild: Id) {
        self.send_server_hub_settings(guild, "disable", switch_body(false));
    }

    /// The Engagement page's switch was saved.
    pub(super) fn send_server_hub_switch(&mut self, guild: Id, on: bool) {
        self.send_server_hub_settings(guild, "engagement", switch_body(on));
    }

    fn publish_server_hub(&mut self, guild: Id, cx: &mut Context<Self>) {
        if self.server_hub.publish.get(&guild) == Some(&Status::Loading) {
            return;
        }
        self.server_hub.publish.insert(guild, Status::Loading);
        self.send_server_hub_settings(guild, "publish", json!({"publish_status": 1}));
        cx.notify();
    }

    /// Before each frame: the open page asks for what it needs, a page that was left lets go of what it held.
    pub(super) fn prepare_server_hub(&mut self, cx: &mut Context<Self>) {
        let open = self.guild.filter(|_| self.guild_space_open);
        if let Some(view) = &self.server_hub.view
            && Some(view.guild) != open
        {
            let channel = view.channel;
            self.server_hub.view = None;
            self.server_hub.modal = None;
            self.leave_server_hub_activity(channel, cx);
        }
        let Some(guild) = open else {
            self.guild_space_open = false;
            return;
        };
        // The route's guard (`yh` of module 596339): a hub that is not there any more gives way to a channel.
        if !self.stores.has_guild_space(guild) {
            self.guild_space_open = false;
            let channel = self
                .stores
                .guild(guild)
                .and_then(|known| self.default_guild_channel(known));
            self.history.replaying = true;
            self.select(guild, channel);
            self.history.replaying = false;
            self.leave_server_hub_view(cx);
            return;
        }
        let opened = self.server_hub.view.is_none();
        if opened {
            self.server_hub.view = Some(View::new(guild));
            self.request_server_hub_consents();
            self.request_hub_colors(guild);
        }
        let random = self.server_hub.next();
        let entry = self.server_hub.spaces.entry(guild).or_default();
        if entry.wants(opened) {
            entry.start(random);
            let _ = self.requests.send(read(
                format!("{PREFIX}space:{guild}:{random}"),
                format!("/guilds/{guild}/space"),
            ));
        }
        let Some(space) = self.server_hub.space(guild) else {
            return;
        };
        let ids = space.hydrated_ids();
        let serial = self.server_hub.next();
        let hydrations = self.server_hub.hydrations.entry(guild).or_default();
        let Some(view) = self.server_hub.view.as_mut() else {
            return;
        };
        view.channel = space.channel;
        for widget in &space.widgets {
            if widget.kind == data::Kind::PopularMusic {
                view.music.entry(widget.id.clone()).or_default();
            }
        }
        if view.rehydrate {
            hydrations.reset_errors(&ids);
        }
        let wanted = hydrations.wanted(&ids, view.rehydrate);
        if !wanted.is_empty() {
            view.rehydrate = false;
            let route = hydrate_route(guild, &wanted);
            hydrations.start(serial, wanted);
            let _ = self
                .requests
                .send(read(format!("{PREFIX}widgets:{guild}:{serial}"), route));
        }
        if space.widgets.iter().any(|widget| widget.locked)
            && self.stores.can_manage_guild_space(guild)
            && self.requested.insert(format!("{PREFIX}catalog:{guild}"))
        {
            let _ = self.requests.send(read(
                format!("{PREFIX}catalog:{guild}"),
                format!("/guilds/{guild}/space/widgets/catalog"),
            ));
        }
        if opened {
            self.request_server_hub_people(guild);
        }
        self.request_server_hub_games(guild);
        self.prepare_server_hub_leaderboard(guild);
        self.prepare_server_hub_whiteboard(guild, &space, cx);
    }

    fn leave_server_hub_view(&mut self, cx: &mut Context<Self>) {
        self.server_hub.modal = None;
        if let Some(view) = self.server_hub.view.take() {
            self.leave_server_hub_activity(view.channel, cx);
        }
    }

    /// The colour under a server without a banner (`brandColorPrimary` of its profile).
    fn request_hub_colors(&mut self, guild: Id) {
        let key = super::message_header::profile_key(guild);
        if !self.fetched.contains_key(&key) && self.requested.insert(key.clone()) {
            let _ = self.requests.send(Request::Fetch {
                key,
                route: format!("/guilds/{guild}/profile"),
            });
        }
    }

    fn request_server_hub_consents(&mut self) {
        if !self.stores.consents.contains_key(sharing::PERSONALIZATION) {
            let _ = self.requests.send(Request::Fetch {
                key: CONSENT_KEY.to_owned(),
                route: CONSENT_ROUTE.to_owned(),
            });
        }
        self.settings_request_connections();
    }

    /// The members the widgets name.
    fn request_server_hub_people(&mut self, guild: Id) {
        let Some(entry) = self.server_hub.hydrations.get(&guild) else {
            return;
        };
        let mut users: Vec<Id> = Vec::new();
        for data in entry
            .widgets
            .values()
            .filter_map(|widget| widget.data.clone())
        {
            match &*data {
                WidgetData::Leaderboard(board) => {
                    users.extend(board.entries.iter().map(|entry| entry.user));
                }
                WidgetData::Games(popular) => {
                    users.extend(&popular.users);
                    for game in &popular.games {
                        users.extend(&game.users);
                    }
                }
                WidgetData::Music(music) => {
                    users.extend(music.listeners.iter().map(|listener| listener.user));
                    for song in &music.songs {
                        users.extend(&song.facepile);
                    }
                }
                WidgetData::Nothing => {}
            }
        }
        users.sort_unstable();
        users.dedup();
        self.request_display_members(guild, users);
    }

    /// An answer of one of the hub's routes.
    pub(super) fn server_hub_answered(
        &mut self,
        key: &str,
        answer: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = key.strip_prefix(PREFIX) else {
            return false;
        };
        let mut parts = rest.split(':');
        let (Some(what), Some(guild)) = (
            parts.next(),
            parts.next().and_then(|id| id.parse::<Id>().ok()),
        ) else {
            return true;
        };
        let tail = parts.next().unwrap_or_default();
        let serial = tail.parse::<u64>().unwrap_or(0);
        match what {
            "space" => {
                let wait = self
                    .server_hub
                    .spaces
                    .get_mut(&guild)
                    .and_then(|entry| entry.answered(serial, answer, rand::random()));
                if let Some(space) = self.server_hub.space(guild)
                    && let Some(hydrations) = self.server_hub.hydrations.get_mut(&guild)
                {
                    hydrations.keep(&space);
                }
                if let Some(Some(wait)) = wait {
                    self.server_hub_retry(guild, wait, true, cx);
                }
            }
            "widgets" => {
                let kinds = self
                    .server_hub
                    .space(guild)
                    .map(|space| {
                        space
                            .widgets
                            .iter()
                            .map(|widget| (widget.id.clone(), widget.kind))
                            .collect()
                    })
                    .unwrap_or_default();
                let wait = self
                    .server_hub
                    .hydrations
                    .get_mut(&guild)
                    .and_then(|entry| entry.answered(serial, answer, &kinds, rand::random()));
                self.request_server_hub_people(guild);
                if let Some(Some(wait)) = wait {
                    self.server_hub_retry(guild, wait, false, cx);
                }
            }
            "catalog" => {
                if answer["ok"] == true {
                    self.server_hub
                        .prices
                        .insert(guild, prices_of(&answer["body"]));
                }
            }
            "settings" => self.server_hub_settings_answered(guild, tail, answer),
            _ => {}
        }
        cx.notify();
        true
    }

    fn server_hub_settings_answered(&mut self, guild: Id, why: &str, answer: &Value) {
        let ok = answer["ok"] == true;
        if ok {
            self.stores.set_guild_space_settings(guild, &answer["body"]);
        }
        match why {
            "publish" => {
                let status = if ok { Status::Idle } else { Status::Error };
                self.server_hub.publish.insert(guild, status);
            }
            "engagement" => self.engagement_hub_answered(guild),
            _ => {}
        }
    }

    /// Asks again once the wait after a failure is over.
    fn server_hub_retry(&mut self, guild: Id, wait: Wait, space: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(wait.millis))
                .await;
            let _ = this.update(cx, |this, cx| {
                let hubs = &mut this.server_hub;
                let again = if space {
                    hubs.spaces
                        .get_mut(&guild)
                        .is_some_and(|entry| entry.expired(wait.generation))
                } else {
                    hubs.hydrations
                        .get_mut(&guild)
                        .is_some_and(|entry| entry.expired(wait.generation))
                };
                if again {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn close_server_hub_modal(&mut self) {
        self.server_hub.modal = None;
    }

    pub(super) fn server_hub_modal_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match self.server_hub.modal.as_ref()? {
            Modal::Leaderboard { guild, widget } => {
                self.server_hub_leaderboard_modal(*guild, widget, window, cx)
            }
            Modal::Sharing {
                guild,
                requirement,
                description,
            } => Some(self.activity_sharing_modal(*guild, *requirement, description, cx)),
            Modal::Music { guild, widget_name } => {
                Some(self.music_sharing_modal(*guild, widget_name, cx))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_have_the_official_shape() {
        // An array in a query is its name again for each value.
        assert_eq!(
            hydrate_route(7, &["1".to_owned(), "2".to_owned()]),
            "/guilds/7/space/widgets/hydrate?widget_ids=1&widget_ids=2"
        );
        assert_eq!(switch_body(true), json!({"enabled": true}));
        assert_eq!(
            switch_body(false),
            json!({"enabled": false, "publish_status": 0})
        );
        let prices = prices_of(&json!({"widgets": [
            {"type": "whiteboard", "name": "Whiteboard", "boost_price": 3},
            {"type": "leaderboard"},
        ]}));
        assert_eq!(prices, HashMap::from([("whiteboard".to_owned(), 3)]));
    }
}
