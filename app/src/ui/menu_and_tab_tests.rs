//! What a click on a row does besides opening it: the mute row of a context menu mutes by itself, and the middle
//! button opens a channel, conversation or server in a tab behind the open one, and the links and pictures of a message.
//! The submenus of a folder's menu take their clicks, and so do the dialog of EditUsers and the videos of OpenInMpv.

use crate::net::{Request, RequestQueue, request_channel};
use crate::ui::Root;
use crate::ui::context_menu::Target;
use dc_state::Id;
use gpui::{
    Entity, Focusable, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
};
use serde_json::json;

const ME: Id = 1;
pub(super) const GUILD: Id = 100;
pub(super) const SERVER: Id = 300;
pub(super) const GENERAL: Id = 101;
const SECOND: Id = 102;
const DM: Id = 200;

fn run(test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
    run_with_requests(|root, cx, _| test(root, cx));
}

/// [`run`], with what the app asks its connection for.
fn run_with_requests(
    test: impl FnOnce(&Entity<Root>, &mut VisualTestContext, &mut RequestQueue) + Send + 'static,
) {
    run_with_plugins(&[], test);
}

/// [`run_with_requests`], with `plugins` on from before the app starts.
pub(super) fn run_with_plugins(
    plugins: &'static [&'static str],
    test: impl FnOnce(&Entity<Root>, &mut VisualTestContext, &mut RequestQueue) + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            if !plugins.is_empty() {
                crate::plugins::update_on_this_thread(|state| {
                    state.master = true;
                    for plugin in plugins {
                        state.set_enabled(plugin, true);
                    }
                });
            }
            let mut app = TestAppContext::single();
            crate::ui::motion::force_reduced(Some(true));
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            let guild = |id: Id| {
                json!({
                    "id": id.to_string(),
                    "properties": {"name": format!("s{id}"), "owner_id": "2"},
                    "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "68608"}],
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
            test(&root, cx, &mut queue);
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

/// Where the first `id` on screen is drawn: left, top, width and height.
fn drawn(root: &Entity<Root>, cx: &mut VisualTestContext, id: &str) -> [f32; 4] {
    crate::parity::clear();
    // Everything is drawn again: a part that has not changed is taken from the last frame and leaves no probe.
    root.update(cx, |_, cx| cx.notify());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let probes = crate::parity::probes();
    crate::parity::locate(id).unwrap_or_else(|| {
        let ids: Vec<_> = probes.iter().map(|probe| probe.0.as_str()).collect();
        let (rows, top) = root.read_with(cx, |root, _| {
            let top = root.list.logical_scroll_top();
            (root.rows.len(), (top.item_ix, top.offset_in_item))
        });
        panic!("{id} is not drawn, only {ids:?}; {rows} rows from {top:?}")
    })
}

/// A window whose chat holds one message with `content`, `embeds` and `attachments`. A middle click at `offset` from the
/// left middle of the part drawn as `id` opens `url`, unless MiddleClickTweaks stops it for `scope`.
fn opens_with_the_middle_button(
    [content, url, scope, id]: [&'static str; 4],
    [embeds, attachments]: [serde_json::Value; 2],
    offset: [f32; 2],
) {
    run(move |root, cx| {
        root.update(cx, |root, cx| {
            let message = json!([{
                "id": "1000", "channel_id": SECOND.to_string(), "type": 0, "content": content,
                "timestamp": "2026-01-01T00:00:00Z",
                "author": {"id": "3", "username": "other"},
                "attachments": attachments, "embeds": embeds, "mentions": [], "mention_roles": [],
            }]);
            // The page comes after the channel is open: opening one drops the messages whose links have run out.
            root.select(GUILD, Some(SECOND));
            root.stores.load_messages(SECOND, &message);
            root.rebuild_rows();
            cx.notify();
        });
        cx.run_until_parked();
        let [x, y, _, height] = drawn(root, cx, id);
        let at = point(px(x + offset[0]), px(y + height / 2. + offset[1]));
        for (stopped, opened) in [
            (scope, None),
            (if scope == "links" { "media" } else { "links" }, Some(url)),
        ] {
            crate::plugins::update_on_this_thread(|state| {
                state.master = true;
                state.set_enabled("LimitMiddleClickPaste", true);
                state.set_value("LimitMiddleClickPaste", "openScope", &json!(stopped));
            });
            middle_click(cx, at);
            assert_eq!(cx.opened_url().as_deref(), opened, "{url} with {stopped}");
        }
        root.read_with(cx, |root, _| assert!(root.leaving.is_none()));
    });
}

#[test]
fn a_middle_click_opens_a_link_in_a_message() {
    const LINK: &str = "https://example.org/page";
    opens_with_the_middle_button(
        [LINK, LINK, "links", "message-text"],
        [json!([]), json!([])],
        [20., 0.],
    );
}

#[test]
fn a_middle_click_opens_the_title_of_an_embed() {
    const TITLE: &str = "https://example.org/embed";
    let embed = json!([{"type": "rich", "title": "A long enough title", "url": TITLE}]);
    opens_with_the_middle_button(["", TITLE, "links", "embed"], [embed, json!([])], [40., 0.]);
}

#[test]
fn a_middle_click_opens_a_file_of_a_message() {
    const FILE: &str = "https://cdn.discordapp.com/attachments/102/2/notes.xyz";
    let file = json!([{"id": "2", "filename": "notes.xyz", "size": 10, "url": FILE,
        "proxy_url": FILE}]);
    opens_with_the_middle_button(
        ["", FILE, "links", "attachment-file-name"],
        [json!([]), file],
        [10., 0.],
    );
}

#[test]
fn a_middle_click_opens_a_picture_of_a_message() {
    const PICTURE: &str = "https://cdn.discordapp.com/attachments/102/1/picture.png";
    let picture = json!([{"id": "1", "filename": "picture.png", "size": 10, "url": PICTURE,
        "proxy_url": PICTURE, "content_type": "image/png", "width": 300, "height": 200}]);
    opens_with_the_middle_button(
        ["a picture", PICTURE, "media", "message-text"],
        [json!([]), picture],
        [60., 90.],
    );
}

fn middle_of([x, y, width, height]: [f32; 4]) -> gpui::Point<gpui::Pixels> {
    point(px(x + width / 2.), px(y + height / 2.))
}

/// Opens the menu of a new folder around `guilds`. Gives the folder's id.
fn folder_menu(root: &Entity<Root>, cx: &mut VisualTestContext, guilds: &[Id]) -> u64 {
    let folder = root.update(cx, |root, cx| {
        let folder = root
            .stores
            .folders
            .create_folder(guilds, Some("Work"))
            .expect("a folder");
        root.open_folder_menu(folder, point(px(100.), px(100.)), cx);
        folder
    });
    cx.run_until_parked();
    folder
}

#[test]
fn a_folder_moves_to_the_start_from_its_submenu() {
    run(|root, cx| {
        let place = |cx: &mut VisualTestContext, last: bool| {
            root.read_with(cx, |root, _| {
                let roots = root.stores.folders.roots();
                roots[if last { roots.len() - 1 } else { 0 }].id()
            })
        };
        let last = place(cx, true);
        let folder = folder_menu(root, cx, &[last]);
        assert_eq!(place(cx, true), folder);
        let row = middle_of(drawn(root, cx, "folder-menu-move"));
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.run_until_parked();
        let row = middle_of(drawn(root, cx, "folder-menu-first"));
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(place(cx, false), folder);
        root.read_with(cx, |root, _| assert!(root.rail_folders.menu.is_none()));
    });
}

#[test]
fn a_folder_menu_changes_the_notifications_of_its_servers() {
    run(|root, cx| {
        let folder = folder_menu(root, cx, &[GUILD, SERVER]);
        assert_eq!(crate::parity::locate("folder-menu-notifications"), None);
        crate::plugins::update_on_this_thread(|state| {
            state.master = true;
            state.set_enabled("FolderNotificationSettings", true);
        });
        let row = middle_of(drawn(root, cx, "folder-menu-notifications"));
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.run_until_parked();
        let row = middle_of(drawn(root, cx, "folder-notifications-nothing"));
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            for guild in [GUILD, SERVER] {
                let settings = &root.stores.guild_settings.guilds[&guild];
                assert_eq!(settings.message_notifications, 2);
            }
            let menu = root.rail_folders.menu.expect("the menu stays");
            assert_eq!(menu.folder, folder);
        });
    });
}

#[test]
fn edit_user_changes_how_a_person_is_shown() {
    // Someone no other test has, for the edits are the whole process's.
    const PERSON: Id = 910_077;
    const AVATAR: &str = "https://example.org/ann.png";
    run_with_requests(|root, cx, queue| {
        crate::plugins::update_on_this_thread(|state| {
            state.master = true;
            state.set_enabled("EditUsers", true);
        });
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "GUILD_MEMBER_ADD",
                &json!({"guild_id": GUILD.to_string(), "nick": "Annie", "roles": [],
                    "user": {"id": PERSON.to_string(), "username": "ann", "global_name": "Ann"}}),
            );
        });
        let person = |root: &Root| root.stores.users.get(&PERSON).expect("a person").clone();
        let shown = |cx: &mut VisualTestContext| {
            root.read_with(cx, |root, _| {
                let person = person(root);
                (
                    root.guild_display_name(&person),
                    root.guild_author_color_opt_in(Some(GUILD), PERSON, false),
                    super::avatar_source(&person).1,
                )
            })
        };
        let open = |cx: &mut VisualTestContext| {
            let target = Target::User {
                user: PERSON,
                guild: Some(GUILD),
            };
            mute(root, cx, target, "Edit User");
        };
        let click = |cx: &mut VisualTestContext, id: &str| {
            let at = middle_of(drawn(root, cx, id));
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        let before = shown(cx);
        assert_eq!((before.0.as_str(), before.1), ("Annie", None));
        root.update_in(cx, |root, window, cx| {
            root.focus_composer(window, cx);
            assert!(root.composer.read(cx).focus_handle(cx).is_focused(window));
        });
        cx.run_until_parked();

        open(cx);
        while queue.try_recv().is_some() {}
        cx.simulate_input("Boss");
        click(cx, "edit-user-tab-avatar");
        // The field that had the focus is gone; the message box behind the dialog takes nothing.
        cx.simulate_input("typed");
        cx.run_until_parked();
        let behind = root.read_with(cx, |root, cx| root.composer.read(cx).text().to_owned());
        assert_eq!(behind, "");
        click(cx, "edit-user-avatar-url");
        cx.simulate_input("example.org");
        cx.simulate_keystrokes("enter");
        drawn(root, cx, "edit-user-error");
        assert_eq!(shown(cx), before, "a wrong address is not kept");

        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(AVATAR);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let after = shown(cx);
        assert_eq!((after.0.as_str(), after.2.as_str()), ("Boss", AVATAR));
        while let Some(request) = queue.try_recv() {
            assert!(
                matches!(request, Request::Image { .. }),
                "only pictures are asked for"
            );
        }

        // What was chosen is in the fields again, and Reset All gives everything back once it is saved.
        open(cx);
        click(cx, "edit-user-tab-avatar");
        drawn(root, cx, "edit-user-avatar-url");
        root.update(cx, |root, cx| root.edit_user_reset(cx));
        assert_eq!(shown(cx), after);
        root.update(cx, |root, cx| root.edit_user_save(cx));
        assert_eq!(shown(cx), before);
    });
}

#[test]
fn a_tag_of_ones_own_is_typed_and_shown_in_the_box_of_the_app_tag() {
    // Someone no other test has, for the edits are the whole process's.
    const PERSON: Id = 910_082;
    run(|root, cx| {
        crate::plugins::update_on_this_thread(|state| {
            state.master = true;
            state.set_enabled("EditUsers", true);
        });
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "GUILD_MEMBER_ADD",
                &json!({"guild_id": GUILD.to_string(), "roles": [],
                    "user": {"id": PERSON.to_string(), "username": "ann"}}),
            );
            let message = |id: &str, author: serde_json::Value| {
                json!({
                    "id": id, "channel_id": SECOND.to_string(), "type": 0, "content": "hello",
                    "timestamp": "2026-01-01T00:00:00Z", "author": author,
                    "attachments": [], "embeds": [], "mentions": [], "mention_roles": [],
                })
            };
            let page = json!([
                message("1021", json!({"id": PERSON.to_string(), "username": "ann"})),
                message("1020", json!({"id": "4", "username": "robot", "bot": true})),
            ]);
            root.select(GUILD, Some(SECOND));
            root.stores.load_messages(SECOND, &page);
            root.rebuild_rows();
            cx.notify();
        });
        cx.run_until_parked();
        let tag = |cx: &mut VisualTestContext, message: &'static str| {
            root.update(cx, |root, cx| {
                root.rebuild_rows();
                cx.notify();
            });
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            cx.debug_bounds(message)
        };
        let click = |cx: &mut VisualTestContext, id: &str| {
            let at = middle_of(drawn(root, cx, id));
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        let open = |cx: &mut VisualTestContext| {
            let target = Target::User {
                user: PERSON,
                guild: Some(GUILD),
            };
            mute(root, cx, target, "Edit User");
            click(cx, "edit-user-tab-profile");
        };
        let app = tag(cx, "message-app-tag-1020").expect("the app's tag");
        assert!(tag(cx, "message-app-tag-1021").is_none());

        // The chip opens the field and gives it the focus; the field takes no more than a tag has.
        open(cx);
        click(cx, "edit-user-tag-custom");
        cx.simulate_input("Cat person with a very long tag");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let kept = crate::plugins::edit_users::edit_of(PERSON);
        assert_eq!(kept.custom_tag, "Cat person with a ve");
        let own = tag(cx, "message-app-tag-1021").expect("the tag");
        assert_eq!(own.size.height, app.size.height);
        assert!(own.size.width > app.size.width);

        // An empty text is no tag, and another choice forgets the text.
        open(cx);
        drawn(root, cx, "edit-user-tag-text");
        click(cx, "edit-user-tag-text");
        cx.simulate_keystrokes("ctrl-a backspace enter");
        cx.run_until_parked();
        assert!(tag(cx, "message-app-tag-1021").is_none());
        open(cx);
        click(cx, "edit-user-tag-custom");
        cx.simulate_input("Boss");
        click(cx, "edit-user-tag-bot");
        root.update(cx, |root, cx| root.edit_user_save(cx));
        let kept = crate::plugins::edit_users::edit_of(PERSON);
        assert_eq!((kept.tag.as_str(), kept.custom_tag.as_str()), ("BOT", ""));
        let own = tag(cx, "message-app-tag-1021").expect("the app's tag");
        assert_eq!(own.size, app.size);
        crate::plugins::edit_users::save(PERSON, Default::default());
    });
}

#[test]
fn a_first_click_on_a_video_opens_it_in_mpv() {
    const VIDEO: &str = "https://cdn.discordapp.com/attachments/102/9/first-click.mp4";
    run(|root, cx| {
        let click_opens = |cx: &mut VisualTestContext, on: bool| {
            crate::plugins::update_on_this_thread(|state| {
                state.master = true;
                state.set_enabled("OpenInMpv", true);
                state.set_value("OpenInMpv", "openOnClick", &json!(on));
            });
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        };
        // A test starts no program: what would have been started is noted.
        let started = || {
            let lines = crate::inert::lines_since(0);
            lines.iter().filter(|line| line.contains(VIDEO)).count()
        };
        click_opens(cx, true);
        root.update(cx, |root, cx| {
            let message = json!([{
                "id": "1010", "channel_id": SECOND.to_string(), "type": 0, "content": "a video",
                "timestamp": "2026-01-01T00:00:00Z", "author": {"id": "3", "username": "other"},
                "attachments": [{"id": "9", "filename": "first-click.mp4", "size": 10, "url": VIDEO,
                    "proxy_url": VIDEO, "content_type": "video/mp4", "width": 400, "height": 300}],
                "embeds": [], "mentions": [], "mention_roles": [],
            }]);
            root.select(GUILD, Some(SECOND));
            root.stores.load_messages(SECOND, &message);
            root.rebuild_rows();
            cx.notify();
        });
        cx.run_until_parked();
        let video = drawn(root, cx, "media-player");
        cx.simulate_click(middle_of(video), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(started(), 1);
        root.read_with(cx, |root, _| {
            let (_, _, playing, ..) = root.video_entry_snapshot("attachment:9").expect("a player");
            assert!(!playing, "it does not play here as well");
        });

        click_opens(cx, false);
        cx.simulate_mouse_move(middle_of(video), None, Modifiers::none());
        cx.run_until_parked();
        let button = middle_of(drawn(root, cx, "open-in-mpv"));
        cx.simulate_click(button, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(started(), 2);
    });
}
