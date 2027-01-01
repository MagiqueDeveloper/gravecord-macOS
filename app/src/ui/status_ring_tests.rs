//! "Status ring around avatars" and Declutter's `usernameWithStatus` on a whole `Root`: off, every avatar has its dot and
//! the account panel its one line; on, each place that shows a status shows the ring, and never with more boxes.
use super::jump::first_page_tests::{CHAT, GUILD, root, with_window};
use super::settings::Choice;
use super::status_ring::{self, Ring};
use super::{Root, motion};
use dc_proto::settings::CustomStatus;
use dc_state::Id;
use gpui::{
    AnyElement, Context, Entity, IntoElement, Modifiers, ParentElement, Render, Rgba, Styled,
    VisualTestContext, Window, div, point, px, size,
};
use serde_json::json;
use std::rc::Rc;
use std::sync::Arc;

const ME: Id = 1;
const OTHER: Id = 14;
const DM: Id = 501;
const GROUP: Id = 502;
const SURFACE: &str = "--background-base-lower";

fn picture() -> Arc<gpui::Image> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(16, 16, image::Rgba([90, 90, 90, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        bytes.into_inner(),
    ))
}

/// Draws everything again, and once more when what moves has arrived.
fn redraw(root: &Entity<Root>, cx: &mut VisualTestContext) {
    for _ in 0..2 {
        motion::freeze(Some(motion::now() + 5000.));
        root.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

/// The other person of the DM is a friend with `status`, the pictures are in and the switch is `on`.
fn prepare(root: &Entity<Root>, cx: &mut VisualTestContext, on: bool, status: &str) {
    root.update(cx, |root, cx| {
        root.setting_choices
            .insert(status_ring::SETTING, Choice::On(on));
        root.stores.dispatch(
            "RELATIONSHIP_ADD",
            &json!({"id": OTHER.to_string(), "type": 1,
                    "user": {"id": OTHER.to_string(), "username": "other"}}),
        );
        presence(root, status, json!({"desktop": status}), json!([]));
        let me = root.stores.current_user.clone().unwrap();
        let other = root.stores.users.get(&OTHER).unwrap().clone();
        for user in [me, other] {
            root.images.insert(super::avatar_source(&user).0, picture());
        }
        root.select_home(Some(DM));
        cx.notify();
    });
    redraw(root, cx);
}

fn presence(
    root: &mut Root,
    status: &str,
    clients: serde_json::Value,
    activities: serde_json::Value,
) {
    root.stores.dispatch(
        "PRESENCE_UPDATE",
        &json!({"user": {"id": OTHER.to_string()}, "status": status, "activities": activities,
                "client_status": clients}),
    );
}

/// The mark at the corner and the ring of `user`'s avatar on the surface `scope`.
fn painted(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    user: Id,
    scope: &'static str,
) -> (&'static str, Option<Ring>) {
    redraw(root, cx);
    last_painted(root, cx, user, scope)
}

/// [`painted`] in the frame that is on screen.
fn last_painted(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    user: Id,
    scope: &'static str,
) -> (&'static str, Option<Ring>) {
    root.read_with(cx, |root, _| {
        root.member_avatars
            .borrow()
            .painted_ring_for_test(user, scope)
            .unwrap_or_else(|| panic!("{scope} has no avatar"))
    })
}

/// How many avatars have the ring laid over them as a box.
fn boxes(root: &Entity<Root>, cx: &mut VisualTestContext) -> usize {
    redraw(root, cx);
    // Exactly one frame: the probes of every frame drawn since `clear` are kept.
    cx.update(|window, cx| {
        window.refresh();
        crate::parity::clear();
        window.draw(cx).clear(cx);
        let rings = crate::parity::probes()
            .iter()
            .filter(|probe| probe.0 == "status-ring")
            .count();
        crate::parity::locate("status-ring");
        rings
    })
}

#[test]
fn every_avatar_with_a_status_has_the_dot_or_the_ring() {
    for on in [false, true] {
        with_place(on, move |root, cx| {
            let look = |gap: f32, width: f32| {
                if on {
                    ("hidden", Some(Ring { gap, width }))
                } else {
                    ("online", None)
                }
            };
            for (user, scope, expected) in [
                (OTHER, "dm-row", look(1., 2.)),
                (OTHER, "dm-header", look(-0.5, 2.)),
                (ME, "user-panel", look(1., 2.)),
            ] {
                assert_eq!(painted(root, cx, user, scope), expected, "{scope}");
            }
            root.update(cx, |root, _| root.friends_popout.open = true);
            assert_eq!(painted(root, cx, OTHER, "friends-popout"), look(1., 2.));
            root.update_in(cx, |root, window, cx| {
                root.friends_popout.open = false;
                root.open_quick_switcher(window, cx);
            });
            cx.run_until_parked();
            cx.simulate_input("other");
            assert_eq!(painted(root, cx, OTHER, "quickswitcher"), look(-0.5, 2.));
            root.update(cx, |root, cx| {
                root.quick_switcher = None;
                root.open_profile(OTHER, gpui::Bounds::default(), false, cx);
            });
            assert_eq!(painted(root, cx, OTHER, "profile"), look(2., 3.));
            root.update(cx, |root, cx| root.open_full_profile_modal(OTHER, cx));
            assert_eq!(painted(root, cx, OTHER, "modal"), look(3., 4.));
        });
    }
}

/// [`prepare`]d for someone online, on a thread of its own.
fn with_place(on: bool, test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut cx = gpui::TestAppContext::single();
            motion::force_reduced(Some(true));
            {
                let (root, _queue, cx) = root(&mut cx);
                cx.simulate_resize(size(px(1280.), px(720.)));
                prepare(&root, cx, on, "online");
                test(&root, cx);
            }
            cx.run_until_parked();
            cx.update(|cx| cx.quit());
            cx.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_ring_follows_the_status_and_the_corner_keeps_the_phone_and_the_dots() {
    with_place(true, |root, cx| {
        let whole = Some(Ring { gap: 1., width: 2. });
        let thin = Some(Ring { gap: 1., width: 1. });
        let live = json!([{"type": 1, "name": "Twitch", "url": "https://www.twitch.tv/river"}]);
        for (status, clients, activities, expected) in [
            (
                "idle",
                json!({"desktop": "idle"}),
                json!([]),
                ("hidden", whole),
            ),
            (
                "dnd",
                json!({"desktop": "dnd"}),
                json!([]),
                ("hidden", whole),
            ),
            (
                "online",
                json!({"mobile": "online"}),
                json!([]),
                ("mobile", whole),
            ),
            (
                "online",
                json!({"desktop": "online"}),
                live,
                ("hidden", whole),
            ),
            ("offline", json!({}), json!([]), ("hidden", thin)),
        ] {
            root.update(cx, |root, _| {
                presence(root, status, clients.clone(), activities)
            });
            assert_eq!(
                painted(root, cx, OTHER, "dm-row"),
                expected,
                "{status} {clients}"
            );
        }
        // The pill springs out of the dot, which takes a clock that runs.
        motion::freeze(None);
        root.update(cx, |root, cx| {
            presence(root, "online", json!({"desktop": "online"}), json!([]));
            root.stores.dispatch(
                "TYPING_START",
                &json!({"channel_id": DM.to_string(), "user_id": OTHER.to_string(),
                        "timestamp": chrono::Utc::now().timestamp()}),
            );
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(last_painted(root, cx, OTHER, "dm-row"), ("typing", whole));
        // The switch takes the ring away at once.
        root.update(cx, |root, cx| {
            root.setting_choices
                .insert(status_ring::SETTING, Choice::On(false));
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(last_painted(root, cx, OTHER, "dm-header"), ("online", None));
    });
}

#[test]
fn the_member_list_has_the_ring_but_for_who_is_offline() {
    with_place(true, |root, cx| {
        root.update(cx, |root, cx| {
            let member = |id: Id, status: &str| {
                json!({"member": {
                    "user": {"id": id.to_string(), "username": format!("u{id}"), "discriminator": "0"},
                    "nick": null, "roles": [], "presence": {"status": status, "activities": []},
                }})
            };
            root.stores.dispatch(
                "GUILD_MEMBER_LIST_UPDATE",
                &json!({
                    "guild_id": GUILD.to_string(), "id": "everyone",
                    "groups": [{"id": "online", "count": 1}, {"id": "offline", "count": 1}],
                    "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                        {"group": {"id": "online", "count": 1}}, member(50, "dnd"),
                        {"group": {"id": "offline", "count": 1}}, member(51, "offline"),
                    ]}],
                }),
            );
            for user in [50, 51] {
                let user = root.stores.users.get(&user).unwrap().clone();
                root.images.insert(super::avatar_source(&user).0, picture());
            }
            root.show_members = true;
            root.select(GUILD, Some(CHAT));
            cx.notify();
        });
        cx.run_until_parked();
        let ring = Some(Ring { gap: 1., width: 2. });
        assert_eq!(painted(root, cx, 50, "member"), ("hidden", ring));
        assert_eq!(painted(root, cx, 51, "member"), ("hidden", None));
    });
}

#[test]
fn a_group_and_the_status_dialog_have_one_ring_as_a_box() {
    for on in [false, true] {
        with_place(on, move |root, cx| {
            assert_eq!(
                boxes(root, cx),
                0,
                "every avatar here has it in its picture"
            );
            root.update(cx, |root, _| {
                root.stores.dispatch(
                    "CHANNEL_CREATE",
                    &json!({"id": GROUP.to_string(), "type": 3, "recipients": [
                        {"id": OTHER.to_string(), "username": "other"},
                        {"id": "15", "username": "third"},
                    ]}),
                );
            });
            assert_eq!(boxes(root, cx), usize::from(on), "the group");
            root.update_in(cx, |root, window, cx| root.open_custom_status(window, cx));
            assert_eq!(boxes(root, cx), 2 * usize::from(on), "and the dialog");
        });
    }
}

type Drawing = Rc<dyn Fn() -> AnyElement>;

/// One avatar of `side` px at (100, 100) with what `drawing` lays over it, and nothing else.
struct Board {
    side: f32,
    drawing: Drawing,
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            div()
                .absolute()
                .left(px(100.))
                .top(px(100.))
                .size(px(self.side))
                .child((self.drawing)()),
        )
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

#[test]
fn the_ring_of_a_plain_picture_is_one_box_where_the_dot_was_more() {
    with_window(|cx| {
        let (board, cx) = cx.add_window_view(|_, _| Board {
            side: 32.,
            drawing: Rc::new(|| div().into_any_element()),
        });
        type Dot = fn(&'static str) -> AnyElement;
        let places: [(&str, f32, f32, Dot); 6] = [
            ("list", 32., 10., |s| {
                super::status_dot(s, SURFACE).into_any_element()
            }),
            ("small", 24., 8., |s| {
                super::status_dot_sized(s, SURFACE, 8., 3.).into_any_element()
            }),
            ("friend", 40., 12., |s| {
                super::status_dot_40_mobile(s, false, SURFACE, 20.)
            }),
            ("square friend", 40., 12., |s| {
                super::status_dot_40_mobile(s, false, SURFACE, 0.)
            }),
            ("card", 48., 12., super::mod_view::card_status_dot),
            ("dialog", 80., 16., |s| super::status_dot_large(s, SURFACE)),
        ];
        for (name, side, dot, draw) in places {
            for status in ["online", "idle", "dnd", "offline"] {
                let quads = |on: bool, cx: &mut VisualTestContext| {
                    status_ring::begin_frame(on);
                    board.update(cx, |board, cx| {
                        board.side = side;
                        board.drawing = Rc::new(move || draw(status));
                        cx.notify();
                    });
                    cx.run_until_parked();
                    cx.update(|window, _| (window.painted_quads(), window.scale_factor()))
                };
                let (before, _) = quads(false, cx);
                let (ring, scale) = quads(true, cx);
                assert!(before.len() >= 2, "{name} {status}: {}", before.len());
                // An outline without round corners is painted as its four sides, all of the one box.
                let square = name == "square friend";
                assert_eq!(ring.len(), if square { 4 } else { 1 }, "{name} {status}");
                assert!(ring.iter().all(|side| side.bounds == ring[0].bounds));
                let (quad, place) = (&ring[0], status_ring::ring(status, dot).unwrap());
                let bounds = quad.bounds;
                let within = |value: gpui::ScaledPixels, wanted: f32| {
                    assert!(
                        (value.as_f32() / scale - wanted).abs() <= 0.51,
                        "{name} {status}"
                    );
                };
                within(bounds.origin.x, 100. - place.reach());
                within(bounds.size.width, side + 2. * place.reach());
                within(quad.border_widths.top, place.width);
                assert_eq!(quad.corner_radii.top_left.as_f32() == 0., square, "{name}");
                let (drawn, wanted): (Rgba, Rgba) =
                    (quad.border_color.into(), status_ring::tint(status));
                assert!(
                    near(drawn.r, wanted.r) && near(drawn.g, wanted.g) && near(drawn.b, wanted.b),
                    "{name} {status}: {drawn:?} {wanted:?}"
                );
            }
        }
        status_ring::begin_frame(false);
    });
}

/// Where `id` is drawn: left, top, width and height; `None` where it is not.
fn place(root: &Entity<Root>, cx: &mut VisualTestContext, id: &str) -> Option<[f32; 4]> {
    redraw(root, cx);
    crate::parity::clear();
    root.update(cx, |_, cx| cx.notify());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    crate::parity::locate(id)
}

/// The account is called `name` and has `status` as a custom one; Declutter is on with its new setting `on`.
fn panel(
    on: bool,
    [name, username, status]: [&'static str; 3],
    test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static,
) {
    with_place(false, move |root, cx| {
        crate::plugins::update_on_this_thread(|state| {
            state.master = true;
            state.set_enabled("Declutter", true);
            state.set_value("Declutter", "alwaysShowUsername", &json!(false));
            state.set_value("Declutter", "usernameWithStatus", &json!(on));
        });
        root.update(cx, |root, _| {
            let custom = CustomStatus {
                text: status.to_owned(),
                emoji_id: 0,
                emoji_name: String::new(),
                expires_at_ms: 0,
            };
            let custom = (!status.is_empty()).then_some(&custom);
            let (settings, _) = dc_proto::settings::set_custom_status(&[], custom, 0);
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": username, "global_name": name},
                    "user_settings_proto": settings,
                    "guilds": [],
                    "private_channels": [{"id": DM.to_string(), "type": 1,
                        "recipients": [{"id": OTHER.to_string(), "username": "other"}]}],
                }),
            );
        });
        test(root, cx);
    });
}

const LONG: &str =
    "Writing a very long line about nothing in particular until the panel has no room left for it";

#[test]
fn the_account_panel_has_the_username_and_the_status_on_one_line() {
    panel(true, ["River", "river.song", ""], |root, cx| {
        let username = place(root, cx, "panel-username").expect("the username");
        let status = place(root, cx, "panel-status").expect("the status");
        assert_eq!(username[1], status[1], "one line");
        assert_eq!((username[3], status[3]), (13., 13.));
        assert!(username[0] + username[2] < status[0]);
        // The pointer changes nothing.
        cx.simulate_mouse_move(
            point(px(username[0] + 4.), px(username[1] + 4.)),
            None,
            Modifiers::none(),
        );
        assert_eq!(place(root, cx, "panel-username"), Some(username));
        assert_eq!(place(root, cx, "panel-status"), Some(status));
    });
}

#[test]
fn a_long_status_or_username_is_cut_and_leaves_the_other_its_room() {
    panel(true, ["River", "river.song", LONG], |root, cx| {
        let username = place(root, cx, "panel-username").expect("the username");
        let status = place(root, cx, "panel-status").expect("the status");
        assert_eq!((username[3], status[3]), (13., 13.), "one line");
        assert!(
            status[2] > 20. && status[0] + status[2] < 375.,
            "{status:?}"
        );
        assert!(username[0] + username[2] < status[0]);
    });
    panel(
        true,
        ["River", "river_of_a_username_with_32_signs", LONG],
        |root, cx| {
            let username = place(root, cx, "panel-username").expect("the username");
            let status = place(root, cx, "panel-status").expect("the status");
            assert!(
                status[2] >= 15.,
                "a part of the status is always there: {status:?}"
            );
            assert!(
                username[0] + username[2] < status[0],
                "{username:?} {status:?}"
            );
        },
    );
}

#[test]
fn a_name_that_is_the_username_is_said_once_and_off_the_line_is_the_old_one() {
    panel(true, ["river", "river", ""], |root, cx| {
        assert_eq!(place(root, cx, "panel-username"), None);
        assert!(place(root, cx, "panel-status").is_some());
    });
    panel(false, ["River", "river.song", ""], |root, cx| {
        assert_eq!(place(root, cx, "panel-username"), None);
        assert_eq!(place(root, cx, "panel-status"), None);
    });
}
