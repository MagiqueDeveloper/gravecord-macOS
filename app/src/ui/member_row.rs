//! A person's row in a member list (modules 110574 and 193663): the server's list and a group DM's draw the same one.
//!
//! The avatar with its status and decoration, the name (role colour or display name style, cut with an ellipsis), the
//! server tag, the app tag, the owner's crown and the boost gem, then the activity line, over the nameplate.

use super::tooltip::{Body, Side, Tip};
use super::{
    Root, color, icon, member_avatars, message_header, name_styles, plugin_hooks, presence,
    role_gradient, theme_interactions, theme_radii,
};
use crate::parity::Parity;
use chrono::Datelike;
use dc_state::User;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px,
};
use std::rc::Rc;

/// The list a row is drawn in. Each has its own hover state and nameplate animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MemberList {
    Server,
    Group,
}

/// Which parts of the row the layout captures measure (the first of their kind in the list).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Probes {
    pub activity: bool,
    pub nameplate: bool,
    pub styled: bool,
    pub decoration: bool,
}

pub(super) struct MemberLine<'a> {
    pub user: &'a User,
    pub name: String,
    /// The status the row shows. Someone shown offline has no activity line and no status dot.
    pub status: &'a str,
    /// The crown's tooltip, on the owner's row.
    pub owner: Option<&'static str>,
    pub premium_since: Option<&'a str>,
    /// The typing dots take the status dot's place.
    pub typing: bool,
    pub probes: Probes,
    pub list: MemberList,
}

/// The colour of a name without a role colour (`.clickable_J1Adu_` of module 56606). Text takes its colour as it is
/// laid out, so the row's own hover state picks it, not a hover style.
fn name_color(selected: bool, hovered: bool) -> &'static str {
    match (selected, hovered) {
        (true, _) => "--interactive-text-active",
        (false, true) => "--interactive-text-hover",
        (false, false) => "--channels-default",
    }
}

impl Root {
    pub(super) fn member_row(&self, line: MemberLine<'_>, cx: &mut Context<Self>) -> AnyElement {
        let MemberLine {
            user,
            name,
            status,
            owner,
            premium_since,
            typing,
            probes,
            list,
        } = line;
        let name = self
            .smyn_first_name(
                user,
                self.guild,
                plugin_hooks::show_me_your_name::Place::MemberList,
            )
            .unwrap_or(name);
        let hovered = match list {
            MemberList::Server => self.hovered_nameplate,
            MemberList::Group => self.hovered_group_member,
        } == Some(user.id);
        // Module 110574 draws module 342312's `ActivityStatus` here (BetterActivities patches it). A group shows none
        // for someone it draws offline (397244), whatever their presence says.
        let activity = (list == MemberList::Server || !matches!(status, "offline" | "invisible"))
            .then(|| {
                self.activity_status_line(user, self.guild, 16., "--channels-default", "member", cx)
            })
            .flatten();
        let density = self.ui_density();
        let height = density.member_row_height(activity.is_some()) - 2.;
        // Not in the pinned client: LastOnline (`plugin_hooks/last_online.rs`). Its line fits the plain row's height.
        let activity = self.or_last_online(
            activity,
            user,
            status,
            match list {
                MemberList::Server => plugin_hooks::last_online::List::Members,
                MemberList::Group => plugin_hooks::last_online::List::GroupMembers,
            },
            "--channels-default",
            cx,
        );
        let row_w = density.member_row_width();
        let has_nameplate = user.nameplate.is_some() && !plugin_hooks::declutter::hides_nameplate();
        let text_width = Rc::new(std::cell::Cell::new(0.));
        let measured_width = text_width.clone();
        let suppress_nameplate = self.banners_everywhere_suppresses_nameplate(user, self.guild);
        let nameplate = (!suppress_nameplate)
            .then(|| match list {
                MemberList::Server => self.member_nameplate(user, text_width, probes.nameplate),
                MemberList::Group => {
                    self.group_member_nameplate(user, text_width, probes.nameplate)
                }
            })
            .flatten();
        let member_selected = self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.user == user.id);
        let decoration_plays =
            member_avatars::member_row_decoration_hovered(hovered, member_selected);
        // Someone drawn offline has no status for the dots to grow out of (110574 `v`).
        let avatar = if typing && status != "offline" {
            self.typing_member_avatar(user, status, decoration_plays, cx)
        } else {
            self.member_avatar(
                user,
                member_avatars::member_row_avatar_status(status),
                probes.decoration,
                decoration_plays,
                cx,
            )
        };
        let member_banner =
            self.banners_everywhere_layer(user, self.guild, hovered, member_selected, cx);
        let member_user = user.id;
        let slide = theme_interactions::slide(theme_interactions::Row::Member, member_user);
        let custom_member_color = self.guild_author_color_opt(user.id, true);
        let dimmed = member_avatars::member_row_dimmed(status, member_selected);
        let allow_styles = !plugin_hooks::declutter::hides_display_name_styles();
        // Not in the pinned client: AlwaysAnimate.
        let animate_name = hovered
            || plugin_hooks::always_animate(plugin_hooks::AnimatePart::ChatAndMemberGradients);
        let styles = allow_styles
            .then(|| self.name_styles(user, self.guild))
            .flatten();
        let gradient = self.role_gradient_of(user).filter(|_| {
            allow_styles
                && styles.is_none()
                && self
                    .irc_color_for(user.id, self.role_color_of(user.id), true)
                    .is_none()
        });
        let label = name.clone();
        let styled = match gradient {
            // 463930: the gradient slides while the pointer is on the row.
            Some(colors) => role_gradient::name(name, colors)
                .animate(animate_name)
                .into_any_element(),
            None => name_styles::name(
                format!("member-{}", user.id),
                name,
                styles.as_ref(),
                // 110574: without a guild (a group DM's list) the full effect shows, animated under the row's pointer.
                if !allow_styles || self.guild.is_some() {
                    name_styles::Display::Font
                } else if animate_name {
                    name_styles::Display::Animated
                } else {
                    name_styles::Display::Static
                },
            )
            .into_any_element(),
        };
        let item = plugin_hooks::dragify::wrap_user_drag(
            div().id(SharedString::from(format!("member-item-{member_user}"))),
            member_user,
            label,
        )
        .on_hover(cx.listener(move |this, inside: &bool, _, cx| match list {
            MemberList::Server => this.nameplate_hover(member_user, *inside, cx),
            MemberList::Group => this.group_member_hover(member_user, *inside, cx),
        }))
        .relative()
        .h(px(height))
        .w(px(row_w))
        .pl(px(density.space_xs() + slide.offset))
        .pr(px(if has_nameplate { 32. } else { 8. }))
        .rounded(px(theme_radii().sm_or(8.)))
        .flex()
        .items_center()
        .when(dimmed, |this| {
            this.opacity(member_avatars::OFFLINE_MEMBER_OPACITY)
        })
        .hover(|style| {
            style
                .opacity(1.0)
                .bg(color("--interactive-background-hover"))
        })
        // `.clickable_J1Adu_:active .childContainer_J1Adu_` (56606): the pressed row.
        .active(|style| style.bg(color("--interactive-background-active")))
        .when(member_selected, |this| {
            this.bg(color("--interactive-background-selected"))
        })
        .children(member_banner)
        .children(nameplate)
        .child(avatar)
        .child(
            div()
                .relative()
                .ml(px(12.))
                .min_w(px(0.))
                .max_w(px(if has_nameplate {
                    row_w - 84.
                } else {
                    row_w - 60.
                }))
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_w(px(0.))
                        // `username_Iy0c7A`: `max-width: 100%`, so a long name is cut at the column.
                        .max_w_full()
                        .h(px(20.))
                        // "Next to names" (`roleStyle` "dot"): the role's dot before the name, 4px
                        // clear of it (`.roleDot` 790340).
                        .children(
                            self.role_dots_shown()
                                .then(|| self.role_color_of(user.id))
                                .flatten()
                                .map(|rgb| {
                                    div()
                                        .flex_none()
                                        .size(px(20.))
                                        .mr(px(4.))
                                        .rounded(px(4.))
                                        .bg(color("--background-mod-normal"))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        // Not in the pinned client: BetterRoleDot copies
                                        // the colour (`plugin_hooks/better_role_dot.rs`).
                                        .child(self.role_dot_copy(
                                            format!("member-{}", user.id),
                                            rgb,
                                            self.role_dot_of(user.id, rgb),
                                            cx,
                                        ))
                                }),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("member-name-{member_user}"))
                                .min_w(px(0.))
                                .when(probes.styled, |this| this.parity("member-name-styled"))
                                // `content_J1Adu_`: `white-space: nowrap; text-overflow: ellipsis`.
                                .truncate()
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(
                                    custom_member_color.unwrap_or_else(|| {
                                        color(name_color(member_selected, hovered))
                                    }),
                                )
                                .child(styled),
                        )
                        .children(user.tag.as_ref().map(|tag| {
                            self.server_tag_chip(tag)
                                .debug_selector(move || format!("member-tag-{member_user}"))
                                .ml(px(4.))
                                .flex_none()
                        }))
                        .children({
                            let kind = if user.system {
                                Some(message_header::AppTag::Official)
                            } else if user.bot && !plugin_hooks::more_user_tags_hides_bot_tag() {
                                Some(message_header::AppTag::App {
                                    verified: user.verified_bot(),
                                })
                            } else {
                                None
                            };
                            kind.map(|kind| {
                                self.app_tag_px(kind, format!("member-verified-{member_user}"), cx)
                                    .ml(px(4.))
                            })
                        })
                        .children(owner.map(|owner| {
                            self.with_tip(
                                format!("member-owner-{member_user}"),
                                Tip::text(owner, Side::Top),
                                div().ml(px(4.)).flex_none().child(icon(
                                    "owner_crown",
                                    14.,
                                    "--text-feedback-warning",
                                )),
                                cx,
                            )
                        }))
                        .children({
                            let boost_since = premium_since.or_else(|| {
                                self.guild
                                    .and_then(|g| self.stores.members.get(g, user.id))
                                    .and_then(|m| m.premium_since.as_deref())
                            });
                            boost_since.map(|since| {
                                let date_label = chrono::DateTime::parse_from_rfc3339(since)
                                    .map(|dt| {
                                        let local = dt.with_timezone(&chrono::Local);
                                        format!(
                                            "{} {}, {}",
                                            local.format("%b"),
                                            local.day(),
                                            local.year()
                                        )
                                    })
                                    .unwrap_or_else(|_| since.to_owned());
                                self.with_tip(
                                    format!("member-boost-{member_user}"),
                                    Tip::body(
                                        Body::Text(
                                            dc_intl::format(
                                                "IWkAq7",
                                                &[("date", date_label.into())],
                                            )
                                            .into(),
                                        ),
                                        Side::Top,
                                    ),
                                    div().ml(px(4.)).flex_none().child(icon(
                                        "boost_gem",
                                        14.,
                                        "--guild-boosting-pink",
                                    )),
                                    cx,
                                )
                            })
                        })
                        // Not in the pinned client: MoreUserTags
                        // (`plugin_hooks/more_user_tags.rs`).
                        .children(self.more_user_tags_member_tag(user))
                        // Not in the pinned client: PlatformIndicators
                        // (`plugin_hooks/platform_indicators.rs`).
                        .children(self.platform_icons(
                            user.id,
                            plugin_hooks::PlatformPlace::MemberList,
                            cx,
                        ))
                        // Not in the pinned client: UserVoiceShow
                        // (`plugin_hooks/user_voice_show.rs`).
                        .children(self.user_voice_indicator(
                            user.id,
                            plugin_hooks::VoicePlace::MemberList,
                            cx,
                        )),
                )
                .children(activity.map(|line| {
                    presence::sub_text()
                        .debug_selector(move || format!("member-line-{member_user}"))
                        .when(probes.activity, |this| this.parity("presence-line"))
                        .child(line)
                }))
                .child(
                    gpui::canvas(
                        move |bounds, _, _| measured_width.set(f32::from(bounds.size.width)),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
        );
        div()
            .debug_selector(move || format!("member-row-{member_user}"))
            .flex_none()
            .h(px(height + 2.))
            .relative()
            .children(slide.probe())
            .pt(px(1.))
            .pl(px(8.))
            .child(self.mention_trigger(
                format!("member-{}", user.id),
                user.id,
                item,
                true,
                self.channel,
                cx,
            ))
            .into_any_element()
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::Root;
    use crate::net::{RequestQueue, Update, request_channel};
    use gpui::{Bounds, Entity, Modifiers, Pixels, VisualTestContext, px};
    use serde_json::{Value, json};

    const ME: u64 = 1;
    /// A friend, "ann".
    const ANN: u64 = 11;
    /// A friend, "Bob", the group's owner.
    const BOB: u64 = 12;
    /// Not a friend, "zed".
    const ZED: u64 = 13;
    const GROUP: u64 = 600;
    const OTHER_GROUP: u64 = 601;

    fn run_on_big_stack(test: impl FnOnce(&mut gpui::TestAppContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || test(&mut gpui::TestAppContext::single()))
            .unwrap()
            .join()
            .unwrap();
    }

    fn person(id: u64, username: &str) -> Value {
        json!({"id": id.to_string(), "username": username, "discriminator": "0"})
    }

    fn with_nameplate(mut user: Value) -> Value {
        user["collectibles"] = json!({"nameplate": {
            "sku_id": "99", "asset": "nameplates/starlight/", "label": "Starlight", "palette": "cobalt",
        }});
        user
    }

    /// The window with a group DM of `people` open.
    fn open_group<'a>(
        cx: &'a mut gpui::TestAppContext,
        people: &[Value],
    ) -> (Entity<Root>, RequestQueue, &'a mut VisualTestContext) {
        super::super::motion::force_reduced(Some(true));
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": person(ME, "me"),
                    "guilds": [],
                    "relationships": [
                        {"id": ANN.to_string(), "type": 1, "user": person(ANN, "ann")},
                        {"id": BOB.to_string(), "type": 1, "user": person(BOB, "Bob")},
                    ],
                    "private_channels": [
                        {"id": GROUP.to_string(), "type": 3, "owner_id": BOB.to_string(), "recipients": people},
                        {"id": OTHER_GROUP.to_string(), "type": 3, "recipients": people},
                    ],
                }),
            );
            root.guild = None;
            root.channel = Some(GROUP);
            root.group_members = true;
            cx.notify();
        });
        cx.run_until_parked();
        (root, queue, cx)
    }

    fn everyone() -> Vec<Value> {
        vec![person(ZED, "zed"), person(BOB, "Bob"), person(ANN, "ann")]
    }

    fn found(part: &str, id: u64, cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        cx.debug_bounds(Box::leak(format!("member-{part}-{id}").into_boxed_str()))
    }

    fn row_height(id: u64, cx: &mut VisualTestContext) -> Pixels {
        found("row", id, cx).expect("the row is drawn").size.height
    }

    /// `user`'s presence arrives from the gateway, as it does while the list is on screen.
    fn presence(
        root: &Entity<Root>,
        user: u64,
        status: &str,
        activities: Value,
        cx: &mut VisualTestContext,
    ) {
        root.update(cx, |root, cx| {
            root.apply_update(
                Update::Dispatch {
                    name: "PRESENCE_UPDATE".into(),
                    data: json!({
                        "user": {"id": user.to_string()},
                        "status": status,
                        "client_status": {"desktop": status},
                        "activities": activities,
                    }),
                },
                cx,
            );
        });
        cx.run_until_parked();
    }

    fn game(name: &str, id: u64) -> Value {
        json!({"type": 0, "name": name, "id": id.to_string(), "application_id": id.to_string(), "created_at": id})
    }

    fn spotify() -> Value {
        json!({
            "type": 2, "name": "Spotify", "id": "spotify:1", "details": "A Song", "state": "An Artist",
            "sync_id": "abc", "party": {"id": "spotify:11"}, "created_at": 5,
        })
    }

    #[test]
    fn a_group_lists_its_people_by_username_with_the_account_among_them() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            let ids: Vec<u64> = root.read_with(cx, |root, _| {
                root.group_member_people()
                    .iter()
                    .map(|user| user.id)
                    .collect()
            });
            assert_eq!(ids, [ANN, BOB, ME, ZED]);
            let heading = cx.debug_bounds("group-members-heading").unwrap();
            let mut above = heading.bottom();
            for id in ids {
                let row = found("row", id, cx).unwrap();
                assert_eq!(row.top(), above);
                above = row.bottom();
            }
        });
    }

    /// Each kind of activity makes the row the server list's 44px with a line under the name; without one it is 42px.
    #[test]
    fn a_groups_rows_show_what_people_are_doing() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            presence(&root, ANN, "online", json!([]), cx);
            assert_eq!(row_height(ANN, cx), px(42.));
            assert!(found("line", ANN, cx).is_none());
            for activities in [
                json!([{
                    "type": 4, "name": "Custom Status", "id": "custom", "state": "Out fishing",
                    "emoji": {"name": "\u{1f41f}"},
                }]),
                json!([spotify()]),
                json!([game("Factorio", 3)]),
                json!([game("Factorio", 3), spotify()]),
            ] {
                presence(&root, ANN, "online", activities.clone(), cx);
                assert_eq!(row_height(ANN, cx), px(44.), "{activities}");
                let line =
                    found("line", ANN, cx).unwrap_or_else(|| panic!("a line for {activities}"));
                let name = found("name", ANN, cx).unwrap();
                let row = found("row", ANN, cx).unwrap();
                assert!(line.size.width > px(20.));
                assert_eq!(line.left(), name.left());
                assert!(line.top() >= name.bottom() - px(2.));
                assert!(line.bottom() <= row.bottom());
            }
            // Nobody else's row changed.
            assert_eq!(row_height(BOB, cx), px(42.));
        });
    }

    /// More than one activity puts the count of the others at the end of the line.
    #[test]
    fn several_activities_make_a_longer_line_than_one() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            presence(&root, ANN, "online", json!([game("Factorio", 3)]), cx);
            let one = found("line", ANN, cx).unwrap().size.width;
            let both = json!([game("Factorio", 3), spotify()]);
            presence(&root, ANN, "online", both, cx);
            assert!(found("line", ANN, cx).unwrap().size.width > one);
        });
    }

    #[test]
    fn a_presence_that_arrives_or_ends_while_the_list_is_open_redraws_the_row() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            assert_eq!(row_height(BOB, cx), px(42.));
            presence(&root, BOB, "idle", json!([game("Factorio", 3)]), cx);
            assert_eq!(row_height(BOB, cx), px(44.));
            assert!(found("line", BOB, cx).is_some());
            presence(&root, BOB, "offline", json!([]), cx);
            assert_eq!(row_height(BOB, cx), px(42.));
            assert!(found("line", BOB, cx).is_none());
        });
    }

    #[test]
    fn an_offline_friend_keeps_the_nameplate_and_has_no_line() {
        run_on_big_stack(|cx| {
            let mut people = everyone();
            people[2] = with_nameplate(person(ANN, "ann"));
            let (root, _queue, cx) = open_group(cx, &people);
            presence(&root, ANN, "offline", json!([game("Factorio", 3)]), cx);
            assert_eq!(row_height(ANN, cx), px(42.));
            assert!(found("line", ANN, cx).is_none());
            root.update(cx, |root, _| {
                let art = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0]);
                root.images
                    .insert("nameplate:99".to_owned(), std::sync::Arc::new(art));
            });
            root.read_with(cx, |root, _| {
                let ann = root.stores.users.get(&ANN).unwrap();
                assert!(
                    root.group_member_nameplate(ann, Default::default(), false)
                        .is_some()
                );
                let bob = root.stores.users.get(&BOB).unwrap();
                assert!(
                    root.group_member_nameplate(bob, Default::default(), false)
                        .is_none()
                );
            });
        });
    }

    /// Someone who is no friend is drawn offline, even when their presence is known.
    #[test]
    fn a_stranger_in_the_group_has_no_line() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            presence(&root, ZED, "online", json!([game("Factorio", 3)]), cx);
            assert_eq!(row_height(ZED, cx), px(42.));
            assert!(found("line", ZED, cx).is_none());
        });
    }

    #[test]
    fn the_accounts_own_row_shows_its_activity() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            assert_eq!(row_height(ME, cx), px(42.));
            root.update(cx, |root, cx| {
                root.stores
                    .presence
                    .set_own("online", vec![game("Factorio", 3)]);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(row_height(ME, cx), px(44.));
            assert!(found("line", ME, cx).is_some());
        });
    }

    /// The name gives way, so the tag stays whole and inside the row, with and without a nameplate.
    #[test]
    fn a_long_name_is_cut_before_the_server_tag() {
        run_on_big_stack(|cx| {
            let tagged = |id: u64, username: &str, name: &str| {
                let mut user = person(id, username);
                user["global_name"] = json!(name);
                user["primary_guild"] = json!({
                    "identity_enabled": true, "identity_guild_id": "77", "tag": "WUMP", "badge": "abc",
                });
                user
            };
            let long = "A name far too long for the member list of any group";
            let people = [
                tagged(ANN, "ann", "Ann"),
                tagged(BOB, "Bob", long),
                with_nameplate(tagged(ZED, "zed", long)),
            ];
            let (_root, _queue, cx) = open_group(cx, &people);
            let whole = found("tag", ANN, cx).expect("the tag is drawn").size.width;
            assert!(whole > px(20.));
            for (id, room) in [(BOB, 8.), (ZED, 32.)] {
                let row = found("row", id, cx).unwrap();
                let name = found("name", id, cx).unwrap();
                let tag = found("tag", id, cx).unwrap();
                assert_eq!(tag.size.width, whole);
                assert_eq!(tag.left(), name.right() + px(4.));
                assert!(tag.right() <= row.right() - px(room), "{tag:?} in {row:?}");
                assert_eq!(row.size.height, px(42.));
            }
        });
    }

    #[test]
    fn typing_dots_need_a_status_and_leave_the_row_as_it_is() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            presence(&root, ANN, "online", json!([]), cx);
            root.update(cx, |root, cx| {
                for user in [ANN, ZED] {
                    root.apply_update(
                        Update::Dispatch {
                            name: "TYPING_START".into(),
                            data: json!({
                                "channel_id": GROUP.to_string(), "user_id": user.to_string(), "timestamp": 1,
                            }),
                        },
                        cx,
                    );
                }
            });
            cx.run_until_parked();
            assert_eq!(row_height(ANN, cx), px(42.));
            assert_eq!(row_height(ZED, cx), px(42.));
        });
    }

    #[test]
    fn a_click_opens_the_profile_and_shift_click_mentions() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            let ann = found("row", ANN, cx).unwrap().center();
            cx.simulate_mouse_move(ann, None, Modifiers::none());
            cx.simulate_click(ann, Modifiers::shift());
            cx.run_until_parked();
            root.read_with(cx, |root, cx| {
                assert!(root.profile.is_none());
                assert_eq!(root.composer.read(cx).text(), format!("<@{ANN}> "));
            });
            cx.simulate_click(ann, Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.profile.as_ref().map(|open| open.user), Some(ANN));
            });
        });
    }

    /// The pointer on a group row lights that row, not the same person's row elsewhere.
    #[test]
    fn a_group_row_has_its_own_hover() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            let ann = found("row", ANN, cx).unwrap().center();
            cx.simulate_mouse_move(ann, None, Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.hovered_group_member, Some(ANN));
                assert_eq!(root.hovered_nameplate, None);
            });
        });
    }

    #[test]
    fn a_name_brightens_under_the_pointer_and_while_its_profile_is_open() {
        assert_eq!(super::name_color(false, false), "--channels-default");
        assert_eq!(super::name_color(false, true), "--interactive-text-hover");
        assert_eq!(super::name_color(true, false), "--interactive-text-active");
        assert_eq!(super::name_color(true, true), "--interactive-text-active");
    }

    #[test]
    fn another_groups_list_starts_at_its_top() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = open_group(cx, &everyone());
            root.read_with(cx, |root, _| {
                let scroll = root.group_members_scroll.of(GROUP);
                scroll.set_offset(gpui::point(px(0.), px(-30.)));
                assert_eq!(root.group_members_scroll.of(GROUP).offset().y, px(-30.));
                assert_eq!(root.group_members_scroll.of(OTHER_GROUP).offset().y, px(0.));
            });
        });
    }
}
