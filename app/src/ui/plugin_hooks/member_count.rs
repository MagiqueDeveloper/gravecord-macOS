//! MemberCount (Vencord `src/plugins/memberCount`, GPL-3.0-or-later): the online, total and in-voice counts of a server
//! at the top of the member list, and the online and total counts in the server's tooltip. Not part of the pinned
//! client.
//!
//! The original has no more than that. Here `serverDetails` puts what the stores know about the server under the counts
//! of the tooltip: when it was made and joined, its channels (without categories) and roles (without @everyone), its
//! Boosts and its primary language. Nothing is asked for, and a line without its value is left out.
//!
//! The counts are the stores' own: the member list's groups (everyone not in "offline") for the open channel, else the
//! guild's online count (`GUILD_MEMBER_LIST_UPDATE`); the member count of the guild; the voice states in channels you
//! may see. A server not opened since the start has no online count yet: as the original does
//! (`OnlineMemberCountStore.ensureCount`, a `CHANNEL_PRELOAD`), its tooltip asks for the member list the server would
//! open with. The count reads "…" until it arrives, where the original has "?".

use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color};
use crate::plugins::State;
use dc_state::local_time::{ToLocal as _, local_ms};
use dc_state::{ChannelKind, Guild, Id};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    px, svg,
};
use serde_json::Value;

const ID: &str = "MemberCount";

/// An online count that has not arrived yet.
const WAITING: &str = "…";

/// How long the pointer rests on a server before its count is asked for: a sweep over the server list asks nothing.
const REST: std::time::Duration = std::time::Duration::from_millis(100);

/// The counts shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Counts {
    pub online: Option<u64>,
    pub total: u64,
    pub voice: u64,
}

/// `Intl.NumberFormat()` of a count.
pub(super) fn number(value: u64) -> String {
    dc_intl::count(value)
}

/// What is on: the counts in the member list (`memberList`) with the people in voice (`voiceActivity`), those in the
/// tooltip (`toolTip`) and the server's details there (`serverDetails`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Places {
    list: bool,
    voice: bool,
    tooltip: bool,
    details: bool,
}

fn places(state: &State) -> Option<Places> {
    state.is_on(ID).then(|| {
        let flag = |key| state.value(ID, key) == Value::Bool(true);
        Places {
            list: flag("memberList"),
            voice: flag("voiceActivity"),
            tooltip: flag("toolTip"),
            details: flag("serverDetails"),
        }
    })
}

fn current() -> Option<Places> {
    if crate::plugins::bypassed() {
        return None;
    }
    *crate::plugins::kept(places)
}

/// The details of a server, a line each.
fn details(guild: &Guild) -> Vec<String> {
    let day = |date| super::super::timestamps::date_words(date, "yMMMd");
    let mut lines = Vec::new();
    // The time in the server's snowflake.
    if let Some(made) = local_ms(((guild.id >> 22) + 1_420_070_400_000) as i64) {
        lines.push(dc_intl::t!("7mv59O", timestamp = day(made.date_naive())));
    }
    if let Ok(joined) = chrono::DateTime::parse_from_rfc3339(&guild.joined_at) {
        lines.push(dc_intl::t!(
            "plugin.server-joined",
            date = day(joined.to_local().date_naive())
        ));
    }
    // Every server has @everyone: without it the server's own data is not here yet.
    if !guild.roles.is_empty() {
        let channels = guild
            .channels
            .iter()
            .filter(|channel| channel.kind != ChannelKind::Category)
            .count();
        // The message with a capital, as the roles have it, is there in English alone.
        let channels = if dc_intl::locale().starts_with("en") {
            dc_intl::t!("w8F5sy", count = channels)
        } else {
            dc_intl::t!("JUNGIZ", count = channels)
        };
        lines.push(format!(
            "{channels} · {}",
            dc_intl::t!("KmJI4A", roleCount = guild.roles.len() - 1)
        ));
        let boosts = guild.premium_subscription_count;
        lines.push(match guild.premium_tier {
            0 => dc_intl::t!("pob/cL", subscriptions = boosts),
            tier => dc_intl::t!("3xgto7", count = boosts, tier = tier),
        });
    }
    if let Some(code) = guild.preferred_locale.as_deref() {
        let known = dc_intl::has_key(&dc_intl::message_key(code));
        let name = if known {
            dc_intl::localized_locale_name(code)
        } else {
            code
        };
        lines.push(format!("{}: {name}", dc_intl::t("VeC8vc")));
    }
    lines
}

impl Root {
    fn member_counts(&self, guild: Id, tooltip: bool, voice: bool) -> Option<Counts> {
        let total = self.stores.member_counts.get_member_count(guild)?;
        // The member list of the open channel, when it is this server's (`ChannelMemberStore.getProps`).
        let listed = (!tooltip && self.guild == Some(guild))
            .then(|| self.stores.member_lists.get(&guild))
            .flatten()
            .filter(|list| !list.groups.is_empty())
            .map(|list| {
                list.groups
                    .iter()
                    .filter(|(id, _)| id != "offline")
                    .map(|(_, count)| count)
                    .sum()
            });
        let online = listed.or_else(|| self.stores.member_counts.get_online_count(guild));
        let voice = if voice && !tooltip {
            let channels: Vec<dc_state::Channel> = self
                .stores
                .guild(guild)
                .map(|known| known.channels.clone())
                .unwrap_or_default();
            self.stores
                .voice_states
                .get(&guild)
                .map(|states| {
                    states
                        .iter()
                        .filter(|state| state.channel_id != 0)
                        .filter(|state| {
                            channels.iter().any(|channel| {
                                channel.id == state.channel_id
                                    && self.can_in_channel(
                                        channel,
                                        dc_state::permissions::VIEW_CHANNEL,
                                    )
                            })
                        })
                        .count() as u64
                })
                .unwrap_or(0)
        } else {
            0
        };
        Some(Counts {
            online,
            total,
            voice,
        })
    }

    /// The widget at the top of the member list (`vc-membercount-member-list`).
    pub(in crate::ui) fn member_count_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Places { list, voice, .. } = current()?;
        let guild = self.guild?;
        if !list {
            return None;
        }
        let counts = self.member_counts(guild, false, voice)?;
        let online = counts.online.map_or_else(|| WAITING.to_owned(), number);
        let mut row = count_row();
        row = row.child(self.with_tip(
            "membercount-online",
            Tip::body(
                Body::Text(dc_intl::msg!("plugin.member-count.online-in-this-channel", online = online).into()),
                Side::Bottom,
            ),
            part(dot(18., true), online, "--green-360"),
            cx,
        ));
        row = row.child(self.with_tip(
            "membercount-total",
            Tip::body(
                Body::Text(dc_intl::msg!("plugin.member-count.total-server-members", number = number(counts.total)).into()),
                Side::Bottom,
            ),
            part(dot(15., false), number(counts.total), "--primary-400"),
            cx,
        ));
        if voice && counts.voice > 0 {
            row = row.child(
                self.with_tip(
                    "membercount-voice",
                    Tip::body(
                        Body::Text(dc_intl::msg!("plugin.member-count.members-in-voice", number = number(counts.voice)).into()),
                        Side::Bottom,
                    ),
                    part(
                        svg()
                            .path("icons/plugin_voice.svg")
                            .size(px(15.))
                            .text_color(color("--primary-400"))
                            .into_any_element(),
                        number(counts.voice),
                        "--primary-400",
                    ),
                    cx,
                ),
            );
        }
        Some(row.into_any_element())
    }

    /// The tooltip of `guild` opened: its online count is asked for when it is not known (`ensureCount`), with the
    /// subscription the server's own opening would send.
    pub(in crate::ui) fn member_count_hovered(&mut self, guild: Id, cx: &mut Context<Self>) {
        let unknown = move |this: &Self| this.stores.member_counts.get_online_count(guild).is_none();
        if !unknown(self) || !current().is_some_and(|places| places.tooltip) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |this, _| {
                if this.hovered_rail_guild() == Some(guild)
                    && unknown(this)
                    && let Some(channel) = this.last_channel_of(guild)
                {
                    this.subscribe_selected_channel(guild, channel);
                }
            });
        })
        .detach();
    }

    /// The counts under a server's name in its tooltip (`vc-membercount-tooltip`), online and total, and its details.
    pub(in crate::ui) fn member_count_tooltip(&self, guild: Id) -> Option<AnyElement> {
        let Places {
            tooltip, details, ..
        } = current()?;
        let counts = tooltip
            .then(|| self.member_counts(guild, true, false))
            .flatten()
            .map(|counts| {
                // A server without a channel to open has no member list to ask for, and so no count.
                let online = counts.online.map(number).or_else(|| {
                    self.last_channel_of(guild)
                        .is_some()
                        .then(|| WAITING.to_owned())
                });
                div()
                    .mt(px(4.))
                    .ml(px(2.))
                    .flex()
                    .gap(px(13.6))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .children(online.map(|online| part(dot(18., true), online, "--green-360")))
                    .child(part(dot(15., false), number(counts.total), "--primary-400"))
            });
        let lines = details
            .then(|| self.stores.guild(guild).map(self::details))
            .flatten()
            .unwrap_or_default();
        if counts.is_none() && lines.is_empty() {
            return None;
        }
        Some(
            div()
                .children(counts)
                .children((!lines.is_empty()).then(|| {
                    div()
                        .mt(px(6.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-default"))
                        .children(lines)
                }))
                .into_any_element(),
        )
    }
}

// The scroll extent runs from the first child's top to the last child's
// bottom. A leading margin puts the final 16px outside that extent.
fn count_row() -> gpui::Div {
    div()
        .flex_none()
        .pt(px(16.))
        .px(px(16.))
        .flex()
        .flex_wrap()
        .justify_center()
        .gap(px(13.6))
        .text_size(px(16.))
        .line_height(px(19.2))
}

/// `CircleIcon`: a dot of radius 8 in 24 (online: filled with `--status-online`; total: a ring 4 wide of
/// `--icon-status-offline`, in 24 too). The ring is a picture, as a border is drawn in whole pixels: its 2.5 went to and
/// fro between 2 and 3 while the tooltip springs open.
fn dot(size: f32, filled: bool) -> AnyElement {
    if !filled {
        return svg()
            .path("icons/plugin_member_total.svg")
            .size(px(size))
            .text_color(color("--icon-status-offline"))
            .into_any_element();
    }
    let diameter = size * 16. / 24.;
    div()
        .size(px(size))
        .p(px((size - diameter) / 2.))
        .child(
            div()
                .size(px(diameter))
                .rounded_full()
                .bg(color("--status-online")),
        )
        .into_any_element()
}

/// One count: its icon and number, 8px apart (`vc-membercount-container`).
fn part(icon: AnyElement, text: String, tint: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("membercount-{tint}-{text}")))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon)
        .child(div().min_w_0().text_color(color(tint)).child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(feature = "capture")]
    #[gpui::test]
    fn the_last_member_can_scroll_fully_into_view(cx: &mut gpui::TestAppContext) {
        use gpui::{Render, ScrollHandle, StatefulInteractiveElement, Window, size};

        struct Members(ScrollHandle);
        impl Render for Members {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .id("member-rows")
                    .track_scroll(&self.0)
                    .overflow_y_scroll()
                    .child(count_row().child(div().size(px(20.))))
                    .children((0..31).map(|_| div().flex_none().h(px(42.))))
            }
        }
        let scroll = ScrollHandle::new();
        let _window = cx.open_window(size(px(264.), px(720.)), |_, _| Members(scroll.clone()));
        cx.run_until_parked();
        assert_eq!(
            scroll.max_offset().y + scroll.bounds().size.height,
            px(16. + 20. + 31. * 42.)
        );
    }

    #[test]
    fn numbers_read_as_intl_does() {
        assert_eq!(number(0), "0");
        assert_eq!(number(999), "999");
        assert_eq!(number(1000), "1,000");
        assert_eq!(number(1234567), "1,234,567");
    }

    #[test]
    fn each_place_has_its_switch() {
        assert_eq!(places(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        let all = Places {
            list: true,
            voice: true,
            tooltip: true,
            details: true,
        };
        assert_eq!(places(&state), Some(all));
        for key in ["toolTip", "voiceActivity", "serverDetails"] {
            state.set_value(ID, key, &json!(false));
        }
        assert_eq!(
            places(&state),
            Some(Places {
                list: true,
                voice: false,
                tooltip: false,
                details: false,
            })
        );
    }

    fn server(more: Value) -> Guild {
        let mut guild = json!({
            // Made on 2016-06-19 at 14:48 UTC.
            "id": "194101200000000000",
            "name": "Server",
            "joined_at": "2024-05-31T12:00:00+00:00",
            "channels": [
                {"id": "1", "type": 4, "name": "Text"},
                {"id": "2", "type": 0, "name": "general", "parent_id": "1"},
                {"id": "3", "type": 2, "name": "voice", "parent_id": "1"}
            ],
            "roles": [
                {"id": "194101200000000000", "name": "@everyone"},
                {"id": "5", "name": "mods"}
            ],
            "premium_tier": 2,
            "premium_subscription_count": 11,
            "preferred_locale": "en-US"
        });
        let fields = guild.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({"user": {"id": "9", "username": "me"}, "guilds": [guild]}),
        );
        stores.guilds[0].clone()
    }

    #[test]
    fn the_details_are_what_the_stores_know() {
        assert_eq!(
            details(&server(json!({}))),
            [
                "Created on Jun 19, 2016",
                "Joined on May 31, 2024",
                "2 Channels · 1 Role",
                "11 Boosts · Level 2",
                "Primary Language: English, US",
            ]
        );
    }

    #[test]
    fn a_detail_without_its_value_has_no_line() {
        let bare = server(json!({
            "joined_at": "",
            "premium_tier": 0,
            "premium_subscription_count": 0,
            "preferred_locale": null
        }));
        assert_eq!(
            details(&bare),
            [
                "Created on Jun 19, 2016",
                "2 Channels · 1 Role",
                "No Boosts"
            ]
        );
        let away = Guild {
            id: bare.id,
            ..Guild::default()
        };
        assert_eq!(details(&away), ["Created on Jun 19, 2016"]);
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::super::watched::{frame, in_a_guild, one_channel, settle};
    use super::ID;
    use dc_state::guild_subscriptions::DEFAULT_RANGES;
    use gpui::{Modifiers, MouseButton, point, px};
    use serde_json::json;

    /// A server that was not opened.
    const OTHER: u64 = 11;
    const CHANNEL: u64 = 30;

    #[test]
    fn a_rest_on_a_server_asks_for_its_online_count_and_a_sweep_does_not() {
        in_a_guild(one_channel(), |root, cx, _| {
            crate::plugins::update_on_this_thread(|state| {
                state.master = true;
                state.set_enabled(ID, true);
            });
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "GUILD_CREATE",
                    &json!({
                        "id": OTHER.to_string(), "member_count": 3,
                        "properties": {"name": "other", "owner_id": "2"},
                        "roles": [{
                            "id": OTHER.to_string(), "name": "@everyone",
                            "permissions": dc_state::permissions::VIEW_CHANNEL.to_string(),
                        }],
                        "channels": [{"id": CHANNEL.to_string(), "type": 0, "name": "general", "position": 0}],
                    }),
                );
                cx.notify();
            });
            settle(cx);
            let tile = root.update(cx, |root, _| {
                root.tip_anchors
                    .borrow()
                    .get(&gpui::SharedString::from(format!("guild-{OTHER}")))
                    .copied()
                    .expect("the server's tile")
            });
            let online = |cx: &mut gpui::VisualTestContext| {
                root.update(cx, |root, _| {
                    let counts = root.member_counts(OTHER, true, false).expect("the counts");
                    assert_eq!(counts.total, 3);
                    counts.online
                })
            };
            let asked = |cx: &mut gpui::VisualTestContext| {
                root.update(cx, |root, _| {
                    root.guild_subscriptions
                        .ranges(OTHER, CHANNEL)
                        .map(<[_]>::to_vec)
                })
            };
            let away = point(px(700.), px(400.));

            cx.simulate_mouse_move(tile.center(), None::<MouseButton>, Modifiers::none());
            root.update(cx, |root, _| {
                assert_eq!(root.hovered_rail_guild(), Some(OTHER));
            });
            cx.simulate_mouse_move(away, None::<MouseButton>, Modifiers::none());
            frame(cx, 150);
            assert_eq!(asked(cx), None);

            cx.simulate_mouse_move(tile.center(), None::<MouseButton>, Modifiers::none());
            frame(cx, 150);
            assert_eq!(asked(cx), Some(DEFAULT_RANGES.to_vec()));
            assert_eq!(online(cx), None);

            root.update(cx, |root, cx| {
                root.update_now(
                    crate::net::Update::Dispatch {
                        name: "GUILD_MEMBER_LIST_UPDATE".to_owned(),
                        data: json!({
                            "guild_id": OTHER.to_string(), "id": "everyone",
                            "member_count": 3, "online_count": 2,
                            "groups": [{"id": "online", "count": 2}, {"id": "offline", "count": 1}],
                            "ops": [],
                        }),
                    },
                    cx,
                );
            });
            assert_eq!(online(cx), Some(2));
        });
    }
}
