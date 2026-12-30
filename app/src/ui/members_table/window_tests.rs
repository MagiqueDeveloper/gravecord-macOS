//! The members table on a whole `Root`, with made-up members, at two window widths.
use crate::net::{Request, RequestQueue, Update};
use crate::ui::Root;
use crate::ui::jump::first_page_tests::{CHAT, GUILD, root, with_window};
use crate::ui::server_members::BULK_ACTIONS;
use dc_state::{Id, permissions};
use gpui::{Bounds, Entity, Modifiers, Pixels, VisualTestContext, px, size};
use serde_json::{Value, json};

const ME: Id = 1;
const OWNER: Id = 14;
/// Three roles, a server tag and a name of several words.
pub(in crate::ui) const LONG: Id = 900_000_000_000_000_001;
/// No role.
pub(in crate::ui) const PLAIN: Id = 900_000_000_000_000_002;
const LOW: Id = 201;
const HIGH: Id = 203;
const MINE: Id = 202;

fn entry(id: Id, name: &str, roles: &[Id]) -> Value {
    let roles: Vec<String> = roles.iter().map(Id::to_string).collect();
    json!({
        "member": {
            "user": {"id": id.to_string(), "username": format!("person{}", id % 10), "global_name": name},
            "roles": roles,
            "joined_at": "2026-11-02T10:00:00.000000+00:00",
        },
        "join_source_type": 5,
        "source_invite_code": "abCDef1",
    })
}

fn search(members: &[Value]) -> Update {
    Update::Fetched {
        key: format!("guild-members-search:{GUILD}"),
        body: json!({"ok": true, "status": 200, "body": {
            "members": members, "total_result_count": members.len()
        }}),
    }
}

/// The Members view with the two members and the server's roles.
pub(in crate::ui) fn open(root: &Entity<Root>, cx: &mut VisualTestContext, members: &[Value]) {
    root.update(cx, |root, cx| {
        for (role, position, color, permissions) in [
            (LOW, 1, 0x33_66_99, "0"),
            // Manage Server and Ban Members.
            (MINE, 2, 0, "36"),
            (HIGH, 3, 0x99_33_33, "0"),
        ] {
            root.stores.dispatch(
                "GUILD_ROLE_CREATE",
                &json!({"guild_id": GUILD.to_string(), "role": {
                    "id": role.to_string(), "name": format!("Role {position}"), "color": color,
                    "position": position, "permissions": permissions
                }}),
            );
        }
        root.select(GUILD, Some(CHAT));
        cx.notify();
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.open_member_view(GUILD, cx);
        root.update(search(members), cx);
        cx.notify();
    });
    cx.run_until_parked();
}

pub(in crate::ui) fn two() -> Vec<Value> {
    let mut long = entry(
        LONG,
        "A Name Of Rather Many Words That Goes On",
        &[LOW, MINE, HIGH],
    );
    long["member"]["user"]["primary_guild"] = json!({
        "identity_guild_id": "555", "identity_enabled": true, "tag": "TAGS", "badge": null
    });
    vec![long, entry(PLAIN, "Plain", &[])]
}

fn at(cx: &mut VisualTestContext, name: String) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(name.into_boxed_str()))
}

fn head(cx: &mut VisualTestContext, kind: &str) -> Bounds<Pixels> {
    at(cx, format!("members-head-{kind}")).unwrap_or_else(|| panic!("no {kind} header"))
}

/// Everything asked for so far, none of which may act on a member.
pub(in crate::ui) fn harmless(queue: &mut RequestQueue) {
    for request in std::iter::from_fn(|| queue.try_recv()) {
        if let Request::Rest { method, route, .. } = &request {
            assert!(
                *method == reqwest::Method::GET
                    || route.ends_with("/members-search")
                    || route.ends_with("/members/supplemental"),
                "{method} {route}"
            );
        }
    }
}

#[test]
fn the_columns_follow_the_window() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.simulate_resize(size(px(1280.), px(720.)));
        open(&root, cx, &two());
        let (mut names, mut tall) = (Vec::new(), Vec::new());
        for wide in [1280., 1900.] {
            cx.simulate_resize(size(px(wide), px(720.)));
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            let columns: Vec<Bounds<Pixels>> = [
                "Select",
                "Name",
                "MemberSince",
                "JoinedDiscord",
                "JoinMethod",
                "Roles",
                "Signals",
                "Actions",
                "Tail",
            ]
            .into_iter()
            .map(|kind| head(cx, kind))
            .collect();
            // The columns touch, and each row's cells are under their headers.
            for pair in columns.windows(2) {
                assert!((pair[0].right() - pair[1].left()).abs() < px(0.6));
            }
            let cell = at(cx, format!("members-cell-Roles-{PLAIN}")).unwrap();
            assert!((cell.left() - columns[5].left()).abs() < px(0.6));
            assert!((cell.size.width - columns[5].size.width).abs() < px(0.6));
            assert!(columns[8].right() <= px(wide));
            // A label that does not fit its column breaks, and the header is as tall as that takes.
            let label = |kind: &str| at(cx, format!("members-label-{kind}")).unwrap().size.height;
            let tallest = ["Select", "MemberSince", "JoinedDiscord", "JoinMethod"]
                .map(label)
                .into_iter()
                .fold(px(0.), Pixels::max);
            assert_eq!(columns[0].size.height, tallest + px(24.));
            tall.push(tallest);
            names.push(f32::from(columns[1].size.width));
        }
        assert_eq!(tall, [px(36.), px(20.)]);
        // The 620px more go to every column by its share: 22 percent of them to the name.
        let gain = names[1] - names[0];
        assert!((100. ..180.).contains(&gain), "{names:?}");
        harmless(&mut queue);
    });
}

#[test]
fn the_name_stays_on_one_line_and_the_roles_are_drawn() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.simulate_resize(size(px(1280.), px(720.)));
        open(&root, cx, &two());
        let cell = at(cx, format!("members-cell-Name-{LONG}")).unwrap();
        let name = at(cx, format!("members-name-{LONG}")).unwrap();
        let tag = at(cx, format!("members-tag-{LONG}")).expect("the server tag");
        assert_eq!(name.size.height, px(18.));
        assert!(name.right() <= tag.left());
        assert!(tag.right() <= cell.right(), "{tag:?} in {cell:?}");
        assert_eq!(cell.size.height, px(51.));
        // The highest role with "+2" after it, in their column.
        let column = at(cx, format!("members-cell-Roles-{LONG}")).unwrap();
        let role = at(cx, format!("members-role-{LONG}")).expect("the role");
        let more = at(cx, format!("members-more-roles-{LONG}")).expect("the others");
        assert_eq!(role.size.height, px(24.));
        assert!(role.left() >= column.left() && more.right() <= column.right());
        assert!((more.left() - role.right() - px(4.)).abs() < px(0.6));
        assert!(at(cx, format!("members-role-{PLAIN}")).is_none());
        assert!(at(cx, format!("members-more-roles-{PLAIN}")).is_none());
        assert!(at(cx, format!("members-tag-{PLAIN}")).is_none());
        harmless(&mut queue);
    });
}

#[test]
fn only_members_the_account_may_ban_are_ticked() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.simulate_resize(size(px(1280.), px(720.)));
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "GUILD_MEMBERS_CHUNK",
                &json!({"guild_id": GUILD.to_string(), "members": [
                    {"user": {"id": ME.to_string(), "username": "me"}, "roles": [MINE.to_string()]}
                ]}),
            );
            let guild = root
                .stores
                .guilds
                .iter_mut()
                .find(|guild| guild.id == GUILD)
                .unwrap();
            guild.owner_id = Some(OWNER);
            guild.my_roles = vec![MINE];
        });
        let members = [
            entry(LONG, "Above", &[LOW, HIGH]),
            entry(PLAIN, "Below", &[LOW]),
            entry(ME, "Me", &[MINE]),
            entry(OWNER, "Owner", &[]),
        ];
        open(&root, cx, &members);
        for id in [LONG, ME, OWNER, PLAIN] {
            let mark = at(cx, format!("members-select-{id}")).expect("a box");
            cx.simulate_click(mark.center(), Modifiers::none());
            cx.run_until_parked();
        }
        let ticked = |root: &Entity<Root>, cx: &mut VisualTestContext| {
            root.update(cx, |root, _| {
                let state = root.members_state().unwrap();
                state.selected_user_ids.iter().copied().collect::<Vec<Id>>()
            })
        };
        assert_eq!(ticked(&root, cx), [PLAIN]);
        // The header's box holds the one that can be, so it lets go of it, then takes it again.
        for expected in [vec![], vec![PLAIN]] {
            let all = head(cx, "Select");
            cx.simulate_click(all.center(), Modifiers::none());
            cx.run_until_parked();
            assert_eq!(ticked(&root, cx), expected);
        }
        // With every bulk action a higher member can be ticked too, for the others: a ban leaves them out.
        root.update(cx, |root, cx| {
            root.stores.guild_experiments.force(BULK_ACTIONS, GUILD, 1);
            root.stores.dispatch(
                "GUILD_ROLE_UPDATE",
                &json!({"guild_id": GUILD.to_string(), "role": {
                    "id": MINE.to_string(), "name": "Role 2", "color": 0, "position": 2,
                    "permissions": (36 | permissions::MANAGE_ROLES).to_string()
                }}),
            );
            cx.notify();
        });
        cx.run_until_parked();
        let mark = at(cx, format!("members-select-{LONG}")).unwrap();
        cx.simulate_click(mark.center(), Modifiers::none());
        cx.run_until_parked();
        let mut both = ticked(&root, cx);
        both.sort_unstable();
        assert_eq!(both, [LONG, PLAIN]);
        let bannable = root.update(cx, |root, _| root.bannable_selection(GUILD));
        assert_eq!(bannable, [PLAIN]);
        harmless(&mut queue);
    });
}
