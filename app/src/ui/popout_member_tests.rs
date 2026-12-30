//! The profile popout of a server member nothing has sent yet, on a whole `Root`: what its own profile read answers fills
//! the member, and the popout and everything else that shows them follow.
use super::Root;
use super::jump::first_page_tests::{CHAT, GUILD, passes, root, with_window};
use crate::net::Update;
use dc_state::Id;
use gpui::{Entity, VisualTestContext};
use serde_json::json;
use std::time::Duration;

const MEMBER: Id = 40;
const ROLE: Id = 90;
const COLOR: u32 = 0x33_66_99;

/// The popout of a member of the server on screen of whom only the account is known.
fn open_popout(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.stores.dispatch(
            "GUILD_ROLE_CREATE",
            &json!({"guild_id": GUILD.to_string(), "role": {
                "id": ROLE.to_string(), "name": "role", "color": COLOR, "position": 1, "permissions": "0"
            }}),
        );
        root.stores.merge_user(
            &json!({"id": MEMBER.to_string(), "username": "someone", "global_name": "Global"}),
        );
        root.select(GUILD, Some(CHAT));
        cx.notify();
    });
    // Opening a channel closes the popouts: it is drawn first.
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.open_profile(MEMBER, gpui::Bounds::default(), false, cx);
        assert!(root.stores.members.get(GUILD, MEMBER).is_none());
        assert_eq!(field_name(root), "Global");
    });
    cx.run_until_parked();
}

fn field_name(root: &Root) -> &str {
    &root.profile.as_ref().unwrap().message.as_ref().unwrap().name
}

#[test]
fn the_popouts_own_read_fills_the_member() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_popout(&root, cx);
        root.update(cx, |root, cx| {
            root.update(
                Update::Fetched {
                    key: format!("profile:{MEMBER}"),
                    body: json!({
                        "user": {"id": MEMBER.to_string(), "username": "someone", "global_name": "Global"},
                        "user_profile": {"bio": ""},
                        "guild_member": {
                            "user": {"id": MEMBER.to_string(), "username": "someone"},
                            "nick": "Nick", "roles": [ROLE.to_string()]
                        },
                        "guild_member_profile": null
                    }),
                },
                cx,
            );
            let member = root.stores.members.get(GUILD, MEMBER).expect("the member");
            assert_eq!(member.nick.as_deref(), Some("Nick"));
            assert_eq!(member.roles, [ROLE]);
            // The member row and the name in chat take the role's colour, the field the nickname.
            assert_eq!(
                root.guild_author_color_opt(MEMBER, true),
                Some(gpui::rgb(COLOR))
            );
            assert_eq!(field_name(root), "Nick");
            // A nickname that changes while the popout is open changes there too.
            root.update(
                Update::Dispatch {
                    name: "GUILD_MEMBER_UPDATE".to_owned(),
                    data: json!({"guild_id": GUILD.to_string(), "nick": "Other", "roles": [],
                                 "user": {"id": MEMBER.to_string(), "username": "someone"}}),
                },
                cx,
            );
            // The window has no focus here, so the event waits with the quiet ones.
            root.flush_held_updates(cx);
            assert_eq!(field_name(root), "Other");
        });
    });
}

/// Module 851767 leaves out a mutual server that is not in the server list, so the count is what the list shows.
#[test]
fn a_mutual_server_the_account_does_not_see_is_not_counted() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_popout(&root, cx);
        root.update(cx, |root, cx| {
            let key = format!("profile:{MEMBER}");
            let body = json!({
                "user": {"id": MEMBER.to_string(), "username": "someone"},
                "user_profile": {"bio": ""},
                "mutual_guilds": [{"id": "987654321"}, {"id": GUILD.to_string(), "nick": null}]
            });
            root.update(Update::Fetched { key: key.clone(), body }, cx);
            let servers = &root.fetched[&key]["mutual_guilds"];
            assert_eq!(servers, &json!([{"id": GUILD.to_string(), "nick": null}]));
        });
    });
}

#[test]
fn somebody_who_left_is_not_a_member_again_in_their_profile() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_popout(&root, cx);
        let profile = |mutual: serde_json::Value| Update::Fetched {
            key: format!("profile:{MEMBER}"),
            body: json!({
                "user": {"id": MEMBER.to_string(), "username": "someone"},
                "user_profile": {"bio": ""},
                "guild_member": {
                    "user": {"id": MEMBER.to_string(), "username": "someone"},
                    "nick": "Nick", "roles": [ROLE.to_string()]
                },
                "guild_member_profile": null,
                "mutual_guilds": mutual
            }),
        };
        let mut reads = || {
            std::iter::from_fn(|| queue.try_recv())
                .filter(|request| {
                    matches!(request, crate::net::Request::Fetch { key, .. }
                        if *key == format!("profile:{MEMBER}"))
                })
                .count()
        };
        root.update(cx, |root, cx| {
            root.update(profile(json!([{"id": GUILD.to_string()}])), cx);
            assert!(root.stores.members.get(GUILD, MEMBER).is_some());
            reads();
            root.update(
                Update::Dispatch {
                    name: "GUILD_MEMBER_REMOVE".to_owned(),
                    data: json!({"guild_id": GUILD.to_string(),
                                 "user": {"id": MEMBER.to_string(), "username": "someone"}}),
                },
                cx,
            );
            root.flush_held_updates(cx);
            assert!(root.stores.members.get(GUILD, MEMBER).is_none());
            // The popout opened again within the minute of the last read reads the mutual servers again.
            root.open_profile(MEMBER, gpui::Bounds::default(), false, cx);
            assert_eq!(reads(), 1);
            // The full profile's own read fills the member, as the popout's does.
            root.open_full_profile_modal(MEMBER, cx);
            assert_eq!(reads(), 1);
            root.update(profile(json!([])), cx);
            assert!(root.stores.members.get(GUILD, MEMBER).is_some());
            // They leave while it is read: the answer on its way does not make them a member again.
            root.open_full_profile_modal(MEMBER, cx);
            let left = json!({"guild_id": GUILD.to_string(),
                              "user": {"id": MEMBER.to_string(), "username": "someone"}});
            root.stores.dispatch("GUILD_MEMBER_REMOVE", &left);
            root.profile_reads_event("GUILD_MEMBER_REMOVE", &left);
            root.update(profile(json!([])), cx);
            assert!(root.stores.members.get(GUILD, MEMBER).is_none());
        });
    });
}

/// The own popout lists the roles as everybody's does, in the colours of the profile.
#[test]
fn the_own_popout_draws_the_same_role_chips() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_popout(&root, cx);
        root.update(cx, |root, cx| {
            let me = root.stores.current_user.as_ref().unwrap().id;
            root.stores.dispatch(
                "GUILD_MEMBER_ADD",
                &json!({"guild_id": GUILD.to_string(), "roles": [ROLE.to_string()],
                        "user": {"id": me.to_string(), "username": "me"}}),
            );
            root.open_profile(me, gpui::Bounds::default(), false, cx);
        });
        passes(cx, Duration::from_secs(1));
        root.update(cx, |root, _| {
            assert!(root.tip_anchors.borrow().contains_key(format!("profile-role-{ROLE}").as_str()));
        });
    });
}

fn mod_view_button(root: &Root) -> Option<gpui::Point<gpui::Pixels>> {
    root.tip_anchors
        .borrow()
        .get("popout-mod-view")
        .map(gpui::Bounds::center)
}

#[test]
fn a_moderator_opens_mod_view_from_the_popout() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_popout(&root, cx);
        passes(cx, Duration::from_secs(1));
        let at = root
            .update(cx, |root, _| mod_view_button(root))
            .expect("the button");
        cx.simulate_click(at, gpui::Modifiers::none());
        root.update(cx, |root, _| {
            assert!(root.profile.is_none());
            let open = root.mod_view.as_ref().expect("Mod View");
            assert_eq!((open.guild, open.user), (GUILD, MEMBER));
        });
    });
    // Without a moderating permission there is no button.
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, _| {
            for guild in &mut root.stores.guilds {
                guild.owner_id = Some(MEMBER);
            }
        });
        open_popout(&root, cx);
        passes(cx, Duration::from_secs(1));
        root.update(cx, |root, _| {
            assert!(root.tip_anchors.borrow().contains_key("popout-avatar-tip"));
            assert!(mod_view_button(root).is_none());
        });
    });
}
