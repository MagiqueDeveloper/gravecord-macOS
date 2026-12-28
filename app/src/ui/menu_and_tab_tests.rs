//! What a click on a row does besides opening it: the mute row of a context menu mutes by itself, and the middle
//! button opens a channel, conversation or server in a tab behind the open one.

use crate::net::request_channel;
use crate::ui::Root;
use crate::ui::context_menu::Target;
use dc_state::Id;
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

const ME: Id = 1;
const GUILD: Id = 100;
const SERVER: Id = 300;
const GENERAL: Id = 101;
const SECOND: Id = 102;
const DM: Id = 200;

fn run(test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            crate::ui::motion::force_reduced(Some(true));
            let (requests, _queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            let guild = |id: Id| {
                json!({
                    "id": id.to_string(),
                    "properties": {"name": format!("s{id}"), "owner_id": "2"},
                    "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "3072"}],
                    "channels": [
                        {"id": (id + 1).to_string(), "type": 0, "name": "general", "position": 0},
                        {"id": (id + 2).to_string(), "type": 0, "name": "second", "position": 1},
                    ],
                    "members": [{"user": {"id": ME.to_string(), "username": "me"}, "roles": []}],
                })
            };
            root.update(cx, |root, cx| {
                root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": ME.to_string(), "username": "me"},
                        "guilds": [guild(GUILD), guild(SERVER)],
                        "private_channels": [{"id": DM.to_string(), "type": 1,
                            "recipients": [{"id": "3", "username": "other"}]}],
                        "user_settings_proto": "",
                    }),
                );
                root.ready = true;
                root.set_desktop_tabs_enabled(true, cx);
                root.select(GUILD, Some(GENERAL));
                cx.notify();
            });
            cx.run_until_parked();
            test(&root, cx);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The centre of the box drawn for `key`.
fn centre(root: &Entity<Root>, cx: &mut VisualTestContext, key: &str) -> gpui::Point<gpui::Pixels> {
    root.read_with(cx, |root, _| {
        root.tip_anchors
            .borrow()
            .get(key)
            .unwrap_or_else(|| panic!("{key} is not drawn"))
            .center()
    })
}

fn middle_click(cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
}

fn mute(root: &Entity<Root>, cx: &mut VisualTestContext, target: Target, label: &str) {
    let label = label.to_owned();
    root.update(cx, |root, cx| {
        root.open_context_menu(target, point(px(300.), px(100.)), cx);
        cx.notify();
    });
    cx.run_until_parked();
    let index = root.read_with(cx, |root, _| root.context_row_index(&label).expect("a mute row"));
    let at = centre(root, cx, &format!("context-row-{index}"));
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[test]
fn the_mute_row_itself_mutes_until_turned_back_on() {
    run(|root, cx| {
        mute(root, cx, Target::Guild(SERVER), "Mute Server");
        mute(root, cx, Target::Channel(SECOND), "Mute Channel");
        root.read_with(cx, |root, _| {
            let settings = &root.stores.guild_settings;
            let far = chrono::Utc::now() + chrono::Duration::days(3650);
            assert!(settings.is_guild_muted(SERVER, far));
            assert!(settings.channel_muted(GUILD, SECOND, far));
            assert!(!settings.is_guild_muted(GUILD, far));
            assert!(root.context.open.is_none(), "the menu closes");
        });
    });
}

#[test]
fn a_middle_click_opens_a_tab_behind_the_open_one() {
    run(|root, cx| {
        let tabs = |cx: &mut VisualTestContext| {
            root.read_with(cx, |root, _| {
                let routes: Vec<_> = root
                    .channel_tabs
                    .tabs
                    .iter()
                    .map(|tab| (tab.route.guild, tab.route.channel))
                    .collect();
                (routes, root.guild, root.channel)
            })
        };
        let server = centre(root, cx, &format!("stop-guild-{SERVER}"));
        middle_click(cx, server);
        let (routes, guild, channel) = tabs(cx);
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[1].0, Some(SERVER));
        assert_eq!((guild, channel), (Some(GUILD), Some(GENERAL)), "the open tab stays");

        // With tabs off the button does nothing on the row.
        root.update(cx, |root, cx| root.set_desktop_tabs_enabled(false, cx));
        cx.run_until_parked();
        middle_click(cx, server);
        let (_, guild, channel) = tabs(cx);
        assert_eq!((guild, channel), (Some(GUILD), Some(GENERAL)));
    });
}
