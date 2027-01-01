//! The card of a launched activity under its message (`renderEmbeddedApplicationInstanceEmbed` and `a9` of module
//! 271923, `ACTIVITY_INSTANCE_EMBED`), on the overlay card of module 572211: who is in the activity and for how long,
//! and Join while it runs; "Game ended" and Play once it does not.
//!
//! The message names the application and says that it is of an activity (`activity_instance`). Whether that activity
//! still runs is what the gateway lists for the channel now (`Activities::instances`), so an old message shows the
//! instance that runs there today, as the official card does.
//!
//! GAP: the platforms an application supports (`joinability` 5 and 6 of module 550151) are not checked before the
//! press; the server's refusal names them. A card narrower than 300px keeps its picture and its layout.

use super::activity_invite_embed::{
    AgeRestrictedEmbedDecision, AgeRestrictedEmbedVariant, embed_actions, embed_art,
    embed_button, embed_card, embed_card_colors, embed_title, evaluate_age_restricted_embed_gate,
    info_column, render_age_restricted_embed_placeholder,
};
use super::birthday::Reported;
use super::{Root, color, icon};
use dc_state::permissions::{CONNECT, USE_EMBEDDED_ACTIVITIES};
use dc_state::{ChannelKind, Id, Message};
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};
use serde_json::Value;

const SECONDARY: &str = "--app-message-embed-secondary-text";
/// `ActivityTypes`.
const STREAMING: u64 = 1;
const LISTENING: u64 = 2;
/// The faces before "+n" (`max` of module 852575).
const FACES: usize = 6;

/// What the button of the card is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Purpose {
    /// Nothing runs: start the activity again.
    Play,
    Join,
    /// This session is in it.
    Joined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Button {
    purpose: Purpose,
    enabled: bool,
    /// The key of the text under a button that does nothing.
    reason: Option<&'static str>,
}

impl Button {
    /// The button of `a9`. `running`: an instance runs in the channel; `ours`: it is the one this session has open;
    /// `startable`: `pE` of module 811024; `refusal`: why this account cannot join.
    fn of(running: bool, ours: bool, startable: bool, refusal: Option<&'static str>) -> Self {
        let (purpose, enabled, reason) = match (running, ours) {
            (true, true) => (Purpose::Joined, false, None),
            (true, false) => (Purpose::Join, refusal.is_none(), refusal),
            (false, _) => (
                Purpose::Play,
                startable,
                (!startable).then_some("f41E1g"),
            ),
        };
        Self {
            purpose,
            enabled,
            reason,
        }
    }

    fn label(self) -> &'static str {
        dc_intl::t(match self.purpose {
            Purpose::Play => "RscU7I",
            Purpose::Join => "sqe0hj",
            Purpose::Joined => "DPfdsq",
        })
    }
}

/// The text beside the faces and its icon, by the type of the activity the first participants' presence tells of.
fn people_line(kind: Option<u64>, count: usize) -> (String, &'static str) {
    let (key, icon) = match kind {
        Some(STREAMING) => ("tyCw2q", "conn_screen_stream"),
        Some(LISTENING) => ("2l8yka", "activity_music"),
        _ => ("yJj035", "bot_game_controller"),
    };
    (
        dc_intl::format(key, &[("count", dc_intl::Arg::Num(count as f64))]),
        icon,
    )
}

/// `timestamps.start ?? created_at`, in unix milliseconds.
fn started_ms(presence: &Value) -> Option<u64> {
    super::live_activity::millis(&presence["timestamps"]["start"])
        .or_else(|| super::live_activity::millis(&presence["created_at"]))
        .and_then(|start| u64::try_from(start).ok())
}

impl Root {
    /// The server of `channel` and the channel activities of its messages run in: a thread's are its parent's (`h` of
    /// `a9`). No server for a direct message or a group.
    fn activity_channel(&self, channel: Id) -> (Option<Id>, Id) {
        if let Some((guild, _)) = self.stores.guild_channel(channel) {
            return (Some(guild.id), channel);
        }
        let thread = self.stores.guilds.iter().find_map(|guild| {
            let thread = guild.threads.iter().find(|thread| thread.id == channel)?;
            Some((Some(guild.id), thread.parent_id))
        });
        thread.unwrap_or((None, channel))
    }

    /// `pE` of module 811024: whether an activity can be started in `channel`: a direct message, a group, a text or a
    /// voice channel (no thread) where this account may use activities.
    pub(super) fn activity_startable(&self, channel: Id) -> bool {
        match self.stores.guild_channel(channel) {
            Some((_, known)) => {
                matches!(known.kind, ChannelKind::Text | ChannelKind::Voice)
                    && self.can_in_channel(known, USE_EMBEDDED_ACTIVITIES)
            }
            None => self
                .stores
                .private_channels
                .iter()
                .any(|known| known.id == channel),
        }
    }

    /// Module 550151 `h` with the texts of `a9`: why this account cannot join the activity of `app` in `channel`, or
    /// `None` when it can.
    fn activity_refusal(&self, guild: Option<Id>, channel: Id, app: &str) -> Option<&'static str> {
        let age_gated = || {
            self.fetched
                .get(&super::activity_shelf::shelf_key(guild))
                .and_then(|shelf| shelf["activities"].as_array())
                .is_some_and(|configs| {
                    configs.iter().any(|config| {
                        config["application_id"].as_str() == Some(app)
                            && config["requires_age_gate"].as_bool() == Some(true)
                    })
                })
        };
        if self.birthday.reported == Reported::Set(false) && age_gated() {
            return Some("4WuFRE");
        }
        let guild = guild?;
        let Some((_, known)) = self.stores.guild_channel(channel) else {
            return Some("Etp6uI");
        };
        if self.stores.afk_channels.get(&guild) == Some(&channel) {
            return Some("Etp6uI");
        }
        if !self.can_in_channel(known, USE_EMBEDDED_ACTIVITIES) {
            return Some("hHGrWz");
        }
        let connected = self
            .call
            .as_ref()
            .is_some_and(|call| call.channel == channel);
        if known.kind == ChannelKind::Voice && !connected {
            if self.voice_channel_is_full(guild, channel) {
                return Some("rZfiNq");
            }
            if !self.can_in_channel(known, CONNECT) {
                return Some("w5SAps");
            }
        }
        None
    }

    /// The button of the card of `app` under a message in `place`.
    fn activity_instance_button(&self, place: Id, app: &str) -> Button {
        let (guild, channel) = self.activity_channel(place);
        let instance = self.activities.instance_in(channel, app);
        let ours = instance.is_some_and(|instance| {
            self.activities.running.as_ref().is_some_and(|running| {
                running.application_id == app && running.launch_id == instance.launch_id
            })
        });
        Button::of(
            instance.is_some(),
            ours,
            self.activity_startable(place),
            instance.and_then(|_| self.activity_refusal(guild, channel, app)),
        )
    }

    /// `renderEmbeddedApplicationInstanceEmbed`. The official one draws nothing without the message's application; here
    /// the card then names the application that wrote the message, so the message is never empty.
    pub(super) fn activity_instance_embed(
        &self,
        message: &Message,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !message.extra.activity_instance {
            return None;
        }
        let (app, name) = match &message.extra.application {
            Some((id, name)) => (*id, name.clone()),
            None => (
                message.application_id?,
                message.author.display_name().to_owned(),
            ),
        };
        let app = app.to_string();
        let (guild, channel) = self.activity_channel(message.channel_id);
        let restricted = self
            .stores
            .guild_channel(channel)
            .is_some_and(|(_, known)| known.nsfw);
        let decision = evaluate_age_restricted_embed_gate(
            message.extra.application_classification,
            self.stores.account.nsfw_allowed,
            guild.is_none(),
            restricted,
        );
        if decision != AgeRestrictedEmbedDecision::Display {
            return render_age_restricted_embed_placeholder(
                AgeRestrictedEmbedVariant::AppEmbed,
                decision,
            );
        }

        let button = self.activity_instance_button(message.channel_id, &app);
        let info = match self.activities.instance_in(channel, &app) {
            Some(instance) => self.activity_instance_info(&instance.people(), guild, &app, cx),
            None => vec![
                div()
                    .child(dc_intl::t(if button.enabled { "cX9uLZ" } else { "JBnc7N" }))
                    .into_any_element(),
            ],
        };

        // `getApplicationIconURL`: the application's icon, else its bot's picture.
        let (key, url) = match &message.extra.application_icon {
            Some(hash) => {
                let url = super::cdn::app_icon(&app, hash, 128);
                (url.clone(), url)
            }
            None => super::avatar_source(&message.author),
        };
        let picture = self.images.get(&key).cloned();
        if picture.is_none() {
            self.want_image(key.clone(), url, cx);
        }
        let palette = picture
            .as_ref()
            .map(|picture| super::profile_theme::cached_palette(&key, picture));
        let colors = embed_card_colors(palette.as_deref().unwrap_or_default());

        let id = message.id;
        let group = format!("act-instance-{id}");
        let bot = message.author.id;
        let content = div()
            .id(format!("act-instance-content-{id}"))
            .group(group.clone())
            .flex()
            .items_center()
            .gap(px(12.))
            .cursor_pointer()
            .on_click(cx.listener({
                let app = app.clone();
                move |this, _, window, cx| this.open_activity_application(&app, bot, window, cx)
            }))
            .child(embed_art(match picture {
                Some(picture) => gpui::img(picture)
                    .size(px(64.))
                    .rounded(px(12.))
                    .into_any_element(),
                None => div().into_any_element(),
            }))
            .child(
                info_column()
                    .child(embed_title(name).group_hover(group, |style| style.underline()))
                    .child(
                        div()
                            .min_w_0()
                            .mt(px(2.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .font_weight(FontWeight(500.))
                            .children(info),
                    ),
            );

        let launching = button.enabled && self.activities.is_launching_in(channel, &app);
        let label = if launching {
            super::components::dots(
                &format!("act-instance-dots-{id}"),
                "--control-overlay-primary-text-default",
            )
        } else {
            button.label().into_any_element()
        };
        let press = embed_button(format!("act-instance-button-{id}"), label, button.enabled)
            .debug_selector(|| "act-instance-button".to_owned())
            .when(button.enabled && !launching, |press| {
                press.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.launch_activity_at(guild.unwrap_or(0), channel, &app, cx);
                }))
            });
        Some(
            embed_card(
                format!("act-instance-card-{id}"),
                colors,
                dc_intl::t("pkq6Vq").to_owned(),
            )
            .child(content)
            .child(embed_actions(
                press,
                button.reason.map(|key| dc_intl::t(key).to_owned()),
            ))
            .into_any_element(),
        )
    }

    /// The lines of a running activity: how long and what (`details` of the first presence that tells of it), then who.
    fn activity_instance_info(
        &self,
        people: &[Id],
        guild: Option<Id>,
        app: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let presence = people.iter().find_map(|person| {
            self.stores
                .presence
                .get(*person, guild)?
                .activities
                .iter()
                .find(|activity| activity["application_id"].as_str() == Some(app))
        });
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let people: Vec<Id> = people
            .iter()
            .copied()
            .filter(|person| Some(*person) == me || self.stores.users.get(person).is_some())
            .collect();
        let kind = presence.and_then(|presence| presence["type"].as_u64());
        let (text, glyph) = people_line(kind, people.len());
        let mut lines = Vec::new();
        if let Some(presence) = presence
            && let Some(details) = presence["details"].as_str()
        {
            let timer = started_ms(presence).map(|start| {
                let now = self.wake_with_timer(start, cx);
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon(glyph, 12., SECONDARY))
                    .child(super::elapsed::padded_text(start, now))
            });
            lines.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .children(timer)
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(icon("activity_paper", 12., SECONDARY))
                            .child(div().min_w_0().truncate().child(details.to_owned())),
                    )
                    .into_any_element(),
            );
        }
        if !people.is_empty() {
            lines.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(self.activity_instance_faces(&people, guild, cx))
                    .child(div().min_w_0().truncate().child(text))
                    .into_any_element(),
            );
        }
        lines
    }

    /// Module 104171 at 16px (`size16_m-EqeQ`): each face 3px over the one before it, then "+n".
    fn activity_instance_faces(
        &self,
        people: &[Id],
        guild: Option<Id>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (shown, more) = super::unread_dms::summary_layout(people.len(), FACES);
        let faces = people.iter().take(shown).enumerate().map(|(index, person)| {
            let (key, url) = self.voice_summary_avatar(guild, *person);
            let picture = self.images.get(&key).cloned();
            if picture.is_none() {
                self.want_image(key, url, cx);
            }
            div()
                .size(px(16.))
                .flex_none()
                .when(index > 0, |face| face.ml(px(-3.)))
                .children(picture.map(|picture| gpui::img(picture).size_full().rounded_full()))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .children(faces.collect::<Vec<_>>())
            .children(more.map(|more| {
                div()
                    .ml(px(-3.))
                    .h(px(16.))
                    .min_w(px(16.))
                    .px(px(4.))
                    .rounded(px(8.))
                    .bg(color("--background-base-lowest"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-default"))
                    .child(format!("+{more}"))
            }))
            .into_any_element()
    }

    /// `F` of module 574660: the application's page in the App Launcher; the profile of its bot for one the launcher
    /// does not know.
    fn open_activity_application(
        &mut self,
        app: &str,
        bot: Id,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.launcher_application(app).is_none() {
            self.open_full_profile(bot, window, cx);
            return;
        }
        if self.slash.launcher.is_none() {
            self.open_launcher(window, cx);
        }
        self.open_launcher_app(app.to_owned(), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_button_follows_the_activity() {
        let of = |running, ours, startable, refusal| {
            let button = Button::of(running, ours, startable, refusal);
            (button.purpose, button.enabled, button.reason)
        };
        assert_eq!(of(false, false, true, None), (Purpose::Play, true, None));
        assert_eq!(
            of(false, false, false, None),
            (Purpose::Play, false, Some("f41E1g"))
        );
        assert_eq!(of(true, false, false, None), (Purpose::Join, true, None));
        assert_eq!(
            of(true, false, true, Some("rZfiNq")),
            (Purpose::Join, false, Some("rZfiNq"))
        );
        // Being in it says enough: no reason under the button.
        assert_eq!(
            of(true, true, true, Some("rZfiNq")),
            (Purpose::Joined, false, None)
        );
    }

    #[test]
    fn every_text_of_the_card_is_there() {
        for key in [
            "RscU7I", "sqe0hj", "DPfdsq", "f41E1g", "4WuFRE", "Etp6uI", "hHGrWz", "rZfiNq",
            "w5SAps", "cX9uLZ", "JBnc7N", "pkq6Vq", "YTgRvn",
        ] {
            let text = dc_intl::t(key);
            assert!(!text.is_empty() && text != key, "{key}");
        }
        for (kind, icon) in [
            (None, "bot_game_controller"),
            (Some(STREAMING), "conn_screen_stream"),
            (Some(LISTENING), "activity_music"),
            (Some(5), "bot_game_controller"),
        ] {
            let (text, glyph) = people_line(kind, 3);
            assert!(text.contains('3'), "{text}");
            assert_eq!(glyph, icon);
        }
    }

    #[test]
    fn the_time_counts_from_the_start_or_from_when_it_was_set() {
        let start = 1_798_000_000_000_u64;
        assert_eq!(
            started_ms(&json!({"timestamps": {"start": start}, "created_at": 5})),
            Some(start)
        );
        assert_eq!(started_ms(&json!({"created_at": start})), Some(start));
        assert_eq!(started_ms(&json!({})), None);
    }
}

#[cfg(all(test, feature = "capture"))]
mod card_tests {
    use super::*;
    use crate::net::{Request, RequestQueue};
    use crate::ui::reply_content::{Placeholder, reply_line};
    use gpui::{Entity, Modifiers, Render, TestAppContext, VisualTestContext, Window};
    use serde_json::json;

    const APP: &str = "880";
    const ME: &str = "1";
    const DM: Id = 600;
    const TEXT: Id = 501;
    const VOICE: Id = 502;
    const NEWS: Id = 503;
    const THREAD: Id = 700;

    /// One message's card in a window of its own.
    struct Shown {
        root: Entity<Root>,
        message: Message,
    }

    impl Render for Shown {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let message = self.message.clone();
            let card = self.root.update(cx, |root, cx| {
                let card = root.activity_instance_embed(&message, cx);
                // As the main window does: a picture nobody asks for has the card drawn again without end.
                root.flush_image_demands(cx);
                card
            });
            div().size_full().children(card)
        }
    }

    /// A server whose members may do `permissions`, one of its own (this account, who does not own it), and a direct
    /// message.
    fn root(cx: &mut TestAppContext, permissions: u64) -> (Entity<Root>, RequestQueue) {
        let (requests, queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = cx.update(|cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "session_id": "s1",
                    "user": {"id": ME, "username": "me"},
                    "users": [{"id": "2", "username": "two"}, {"id": "3", "username": "three"}],
                    "private_channels": [{"id": "600", "type": 1, "recipient_ids": ["2"]}],
                    "guilds": [{
                        "id": "500", "name": "Guild", "owner_id": "9",
                        "channels": [
                            {"id": "501", "type": 0, "name": "general", "position": 0},
                            {"id": "502", "type": 2, "name": "voice", "position": 1, "user_limit": 1},
                            {"id": "503", "type": 5, "name": "news", "position": 2}
                        ],
                        "threads": [{
                            "id": "700", "parent_id": "501", "type": 11, "name": "side talk",
                            "thread_metadata": {"archived": false}
                        }],
                        "roles": [{
                            "id": "500", "name": "@everyone", "position": 0,
                            "permissions": permissions.to_string()
                        }],
                        "members": [{"user": {"id": ME, "username": "me"}, "roles": []}]
                    }]
                }),
            );
        });
        (root, queue)
    }

    fn message(channel: Id) -> Message {
        Message::from_value(&json!({
            "id": "4000", "channel_id": channel.to_string(), "type": 20, "content": "",
            "timestamp": "2026-11-07T18:58:00.000000+00:00", "application_id": APP,
            "author": {"id": "44", "username": "card-table", "bot": true},
            "application": {"id": APP, "name": "Card Table"},
            "activity_instance": {"id": "i-1"},
            "interaction": {
                "id": "8", "type": 2, "name": "launch", "user": {"id": "2", "username": "two"}
            },
            "interaction_metadata": {"id": "8", "type": 2, "command_type": 4}
        }))
        .expect("a message")
    }

    /// The gateway's word of who is in the activity in `channel` (user, session); nobody ends it.
    fn people(root: &mut Root, channel: Id, people: &[(&str, &str)], cx: &mut Context<Root>) {
        let guild = (channel != DM).then_some("500");
        let people: Vec<Value> = people
            .iter()
            .map(|(user, session)| json!({"user_id": user, "session_id": session}))
            .collect();
        let event = json!({
            "application_id": APP, "launch_id": "L1", "composite_instance_id": "i-1",
            "location": {
                "id": format!("loc-{channel}"), "channel_id": channel.to_string(), "guild_id": guild
            },
            "participants": people
        });
        root.activity_dispatched("EMBEDDED_ACTIVITY_UPDATE_V2", &event, cx);
    }

    fn state(root: &Root, place: Id) -> (Purpose, bool, Option<&'static str>) {
        let button = root.activity_instance_button(place, APP);
        (button.purpose, button.enabled, button.reason)
    }

    fn show(
        cx: &mut TestAppContext,
        root: &Entity<Root>,
        message: Message,
    ) -> &'static mut VisualTestContext {
        let shown = Shown {
            root: root.clone(),
            message,
        };
        let window = cx.add_window(|_, _| shown);
        let inside = VisualTestContext::from_window(window.into(), cx);
        inside.run_until_parked();
        Box::leak(Box::new(inside))
    }

    fn press(cx: &mut VisualTestContext) {
        let button = cx.debug_bounds("act-instance-button").expect("the button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn asked(queue: &mut RequestQueue) -> Vec<String> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::Rest { route, .. } | Request::Fetch { route, .. } => Some(route),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn the_card_follows_the_gateway(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES | CONNECT);
        root.update(cx, |root, cx| {
            for place in [TEXT, DM] {
                assert_eq!(state(root, place), (Purpose::Play, true, None), "ended");
                people(root, place, &[("2", "s2")], cx);
                assert_eq!(state(root, place), (Purpose::Join, true, None), "running");
                people(root, place, &[("2", "s2"), (ME, "another")], cx);
                assert_eq!(
                    state(root, place),
                    (Purpose::Join, true, None),
                    "open on another device"
                );
                people(root, place, &[("2", "s2"), (ME, "s1")], cx);
                assert_eq!(state(root, place), (Purpose::Joined, false, None), "in it");
                people(root, place, &[], cx);
                assert_eq!(state(root, place), (Purpose::Play, true, None), "over");
            }
        });
    }

    #[gpui::test]
    fn who_may_not_join_reads_why(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, CONNECT);
        root.update(cx, |root, cx| {
            assert_eq!(state(root, TEXT), (Purpose::Play, false, Some("f41E1g")));
            people(root, TEXT, &[("2", "s2")], cx);
            assert_eq!(state(root, TEXT), (Purpose::Join, false, Some("hHGrWz")));
        });
        let (root, _queue) = self::root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, cx| {
            people(root, VOICE, &[("2", "s2")], cx);
            assert_eq!(state(root, VOICE), (Purpose::Join, false, Some("w5SAps")));
            root.stores.dispatch(
                "VOICE_STATE_UPDATE",
                &json!({"guild_id": "500", "channel_id": "502", "user_id": "2", "session_id": "s2"}),
            );
            assert_eq!(state(root, VOICE), (Purpose::Join, false, Some("rZfiNq")));
            root.stores.afk_channels.insert(500, VOICE);
            assert_eq!(state(root, VOICE), (Purpose::Join, false, Some("Etp6uI")));
            // An announcement channel takes no activity.
            assert_eq!(state(root, NEWS), (Purpose::Play, false, Some("f41E1g")));
        });
    }

    #[gpui::test]
    fn a_thread_shows_the_activity_of_its_channel(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, cx| {
            assert_eq!(state(root, THREAD), (Purpose::Play, false, Some("f41E1g")));
            people(root, TEXT, &[("2", "s2")], cx);
            assert_eq!(state(root, THREAD), (Purpose::Join, true, None));
        });
    }

    #[gpui::test]
    fn a_press_joins_where_the_activity_runs_and_starts_it_where_it_ended(cx: &mut TestAppContext) {
        let (root, mut queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        // Another conversation is open, as for a message in the search results.
        root.update(cx, |root, cx| {
            root.channel = Some(DM);
            people(root, TEXT, &[("2", "s2")], cx);
        });
        let inside = show(cx, &root, message(TEXT));
        asked(&mut queue);
        press(inside);
        assert!(asked(&mut queue).contains(&"/activities/501/880".to_owned()));
        // The answer is not there yet: a second press asks for nothing.
        press(inside);
        assert!(asked(&mut queue).is_empty());
        root.update(inside, |root, cx| {
            let done = json!({"ok": true, "status": 200});
            root.activity_fetched("activity:join:880", &done, cx);
            people(root, TEXT, &[], cx);
        });
        let inside = show(cx, &root, message(TEXT));
        asked(&mut queue);
        press(inside);
        assert_eq!(
            asked(&mut queue),
            ["/applications/880/application-command-index"]
        );
    }

    #[gpui::test]
    fn no_message_of_an_activity_is_empty(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, cx| {
            let launched = message(TEXT);
            // Chat, search, pins and the inbox draw a message's accessories.
            assert!(root.accessories(&launched, cx).is_some());
            let mut plain = launched.clone();
            plain.extra.activity_instance = false;
            assert!(root.activity_instance_embed(&plain, cx).is_none());
            let mut unnamed = launched.clone();
            unnamed.extra.application = None;
            assert!(root.activity_instance_embed(&unnamed, cx).is_some());
            // A reply to it names the command in place of the text it has not.
            let line = reply_line(root.reply_facts(&launched));
            assert_eq!(line.placeholder, Some(Placeholder::Command));
        });
    }

    #[gpui::test]
    fn an_activitys_message_is_not_forwarded(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, _| {
            root.channel = Some(TEXT);
            for launched in [true, false] {
                let mut message = message(TEXT);
                message.extra.activity_instance = launched;
                assert_eq!(root.bar_caps(&message, false).can_forward, !launched);
                let id = message.id;
                root.stores.messages.insert(TEXT, vec![message]);
                assert_eq!(root.saved_flags(id).no_forward, launched);
            }
        });
    }

    #[gpui::test]
    fn the_line_of_an_activity_keeps_its_picture_in_the_compact_view(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, _| {
            let mut message = message(TEXT);
            assert!(!root.interaction_avatar_hidden(&message, 2, true));
            message.extra.activity_instance = false;
            assert!(root.interaction_avatar_hidden(&message, 2, true));
            assert!(!root.interaction_avatar_hidden(&message, 2, false));
        });
    }

    #[gpui::test]
    fn an_activity_a_command_started_reads_started(cx: &mut TestAppContext) {
        let (root, _queue) = root(cx, USE_EMBEDDED_ACTIVITIES);
        root.update(cx, |root, _| {
            let mut launched = message(TEXT);
            assert_eq!(root.interaction_message(&launched), "rg7U+C");
            launched.extra.interaction_command_type = Some(1);
            launched.kind = 23;
            assert_eq!(root.interaction_message(&launched), "kfV8WM");
            launched.channel_id = NEWS;
            assert_eq!(root.interaction_message(&launched), "6FeSyT");
            launched.extra.activity_instance = false;
            assert_eq!(root.interaction_message(&launched), "rg7U+C");
        });
        let runs = dc_intl::format_runs(
            "kfV8WM",
            &[
                ("userHook", "user".into()),
                ("activityHook", "activity".into()),
            ],
        );
        let tags: Vec<_> = runs.iter().map(|(_, tag)| tag.as_deref()).collect();
        assert_eq!(tags, [Some("userHook"), None, Some("activityHook")]);
    }
}
