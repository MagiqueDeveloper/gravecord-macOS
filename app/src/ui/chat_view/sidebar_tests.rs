//! SidebarChat's panel and windows, driven through a real [`Root`] and its window.
use crate::net::{Request, RequestQueue, request_channel};
use crate::plugins::sidebar_chat as saved;
use crate::ui::Root;
use crate::ui::plugin_hooks::sidebar_chat::{ID, has_popout_open};
use crate::ui::thread_side::SideKind;
use dc_state::{Id, permissions};
use gpui::{
    Bounds, Entity, Focusable as _, Modifiers, MouseButton, Pixels, TestAppContext,
    VisualTestContext, point, px,
};
use serde_json::{Value, json};
use std::sync::{Mutex, PoisonError};

const ME: Id = 1;
const FRIEND: Id = 2;
const GUILD: Id = 100;
const CHAT: Id = 32;
const THREAD: Id = 33;
const OTHER: Id = 34;
const FORUM: Id = 35;
const DM: Id = 40;
const PANEL: Option<SideKind> = Some(SideKind::Sidebar);
const WINDOW: Option<SideKind> = Some(SideKind::Window(0));

/// What the plugin saves is one for all tests.
static SAVED: Mutex<()> = Mutex::new(());

/// A page of 50 messages, the newest first; the last one is the account's own.
fn page(channel: Id, from: Id) -> Value {
    (from..from + 50)
        .rev()
        .map(|id| {
            let (author, name) = if id == from + 49 {
                (ME, "me")
            } else {
                (FRIEND, "friend")
            };
            json!({
                "id": id.to_string(), "channel_id": channel.to_string(), "type": 0,
                "content": format!("message {id}"), "timestamp": "2026-01-01T00:00:00Z",
                "author": {"id": author.to_string(), "username": name},
                "attachments": [], "embeds": [], "mentions": [], "mention_roles": [],
            })
        })
        .collect()
}

fn ready() -> Value {
    let allowed = permissions::VIEW_CHANNEL
        | permissions::READ_MESSAGE_HISTORY
        | permissions::SEND_MESSAGES
        | permissions::SEND_MESSAGES_IN_THREADS
        | permissions::ADD_REACTIONS;
    json!({
        "user": {"id": ME.to_string(), "username": "me"},
        "users": [{"id": FRIEND.to_string(), "username": "friend"}],
        "guilds": [{
            "id": GUILD.to_string(),
            "properties": {"name": "fixture", "owner_id": "9"},
            "roles": [{
                "id": GUILD.to_string(), "name": "@everyone", "permissions": allowed.to_string(),
            }],
            "members": [
                {"user": {"id": ME.to_string(), "username": "me"}, "roles": []},
                {"user": {"id": FRIEND.to_string(), "username": "friend"}, "roles": []},
            ],
            "channels": [
                {"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0},
                {"id": OTHER.to_string(), "type": 0, "name": "other", "position": 1},
                {"id": FORUM.to_string(), "type": 15, "name": "forum", "position": 2},
            ],
            "threads": [{
                "id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                "parent_id": CHAT.to_string(), "owner_id": FRIEND.to_string(),
                "type": 11, "name": "plans",
                "thread_metadata": {"archived": false, "locked": false},
            }],
        }],
        "private_channels": [
            {"id": DM.to_string(), "type": 1, "recipient_ids": [FRIEND.to_string()]},
        ],
    })
}

/// Runs `test` on a window that shows a channel, with the plugin on. `windows` were open when the app last ran.
fn with_plugin(
    windows: &'static [Id],
    test: impl FnOnce(Entity<Root>, RequestQueue, &mut VisualTestContext) + Send + 'static,
) {
    let _alone = SAVED.lock().unwrap_or_else(PoisonError::into_inner);
    saved::start_with(windows);
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            crate::plugins::update_on_this_thread(|plugins| {
                plugins.set_enabled(ID, true);
            });
            let mut app = TestAppContext::single();
            let (requests, queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, cx| {
                root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
                root.stores.dispatch("READY", &ready());
                root.stores.load_messages(CHAT, &page(CHAT, 1_000));
                root.stores.load_messages(THREAD, &page(THREAD, 2_000));
                root.stores.load_messages(DM, &page(DM, 4_000));
                root.select(GUILD, Some(CHAT));
                cx.notify();
            });
            cx.run_until_parked();
            test(root, queue, cx);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

fn draw(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// Opens `channel` in the panel, with a page of messages.
fn open(root: &Entity<Root>, cx: &mut VisualTestContext, channel: Id) {
    root.update(cx, |root, cx| {
        if channel == OTHER {
            root.stores.load_messages(OTHER, &page(OTHER, 3_000));
        }
        let guild = root.guild_of_channel(channel);
        root.sidebar_chat_open(guild, channel, cx);
    });
    cx.run_until_parked();
}

fn focus(root: &Entity<Root>, cx: &mut VisualTestContext, view: Option<SideKind>) {
    let composer = root.update(cx, |root, _| {
        root.in_view(view, |root| root.composer.clone())
            .expect("an open view")
    });
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.run_until_parked();
}

fn text(root: &Entity<Root>, cx: &mut VisualTestContext, view: Option<SideKind>) -> String {
    root.update(cx, |root, cx| {
        root.in_view(view, |root| root.composer.read(cx).text().to_owned())
            .expect("an open view")
    })
}

fn panel_channel(root: &Entity<Root>, cx: &VisualTestContext) -> Option<Id> {
    root.read_with(cx, |root, _| {
        root.sidebar_chat.as_ref().map(|view| view.channel)
    })
}

fn sent(queue: &mut RequestQueue) -> Vec<Request> {
    std::iter::from_fn(|| queue.try_recv()).collect()
}

/// The channels whose messages were asked for.
fn loads(queue: &mut RequestQueue) -> Vec<Id> {
    sent(queue)
        .into_iter()
        .filter_map(|request| match request {
            Request::LoadMessages { channel } => Some(channel),
            Request::FetchMessages { spec } => Some(spec.channel),
            _ => None,
        })
        .collect()
}

/// Where the button `name` was drawn.
fn button(root: &Entity<Root>, cx: &VisualTestContext, name: &str) -> Bounds<Pixels> {
    root.read_with(cx, |root, _| {
        *root
            .tip_anchors
            .borrow()
            .get(name)
            .unwrap_or_else(|| panic!("{name} is drawn"))
    })
}

fn click(root: &Entity<Root>, cx: &mut VisualTestContext, name: &str) {
    let at = button(root, cx, name).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

#[test]
fn the_panel_is_a_chat_that_writes_to_its_own_channel() {
    with_plugin(&[], |root, mut queue, cx| {
        for channel in [OTHER, DM, THREAD] {
            open(&root, cx, channel);
            assert_eq!(panel_channel(&root, cx), Some(channel));
            root.read_with(cx, |root, _| {
                assert!(root.sidebar_chat_shown());
                let view = root.sidebar_chat.as_ref().unwrap();
                assert!(view.rows.len() >= 50, "{} rows", view.rows.len());
                assert_eq!(root.channel, Some(CHAT), "the chat stays where it is");
            });
            assert!(
                cx.debug_bounds("sidebar-chat-composer-emoji").is_some(),
                "the message box has its buttons"
            );
            root.update(cx, |root, _| {
                let place = root.in_view(PANEL, |root| (root.guild, root.channel_title()));
                let expected = match channel {
                    OTHER => (Some(GUILD), "other"),
                    THREAD => (Some(GUILD), "plans"),
                    _ => (None, "friend"),
                };
                let place = place.as_ref().map(|(guild, name)| (*guild, name.as_str()));
                assert_eq!(place, Some(expected));
            });
            sent(&mut queue);
            focus(&root, cx, PANEL);
            cx.simulate_input("hello");
            assert_eq!(text(&root, cx, None), "");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(text(&root, cx, PANEL), "");
            let mut to: Vec<_> = sent(&mut queue)
                .into_iter()
                .filter_map(|request| match request {
                    Request::SendLocal { channel, nonce, .. } => Some((channel, nonce)),
                    _ => None,
                })
                .collect();
            assert_eq!(to.len(), 1);
            let (sent_to, nonce) = to.remove(0);
            assert_eq!(sent_to, channel);
            // One message is on its way at a time, whichever channel it is for.
            root.update(cx, |root, cx| {
                root.send_finished(channel, &nonce, crate::send_policy::Outcome::Dropped, cx);
            });
        }
    });
}

#[test]
fn nothing_is_loaded_or_kept_while_the_panel_is_closed_or_the_plugin_is_off() {
    with_plugin(&[], |root, mut queue, cx| {
        draw(&root, cx);
        assert!(!loads(&mut queue).contains(&OTHER));
        root.update(cx, |root, cx| {
            root.sidebar_chat_open(Some(GUILD), OTHER, cx);
        });
        cx.run_until_parked();
        assert_eq!(loads(&mut queue), [OTHER], "asked for once");
        root.update(cx, |root, cx| root.sidebar_chat_close(cx));
        draw(&root, cx);
        assert_eq!(panel_channel(&root, cx), None);

        open(&root, cx, OTHER);
        root.update(cx, |root, cx| root.sidebar_chat_toggle_popout(DM, cx));
        cx.run_until_parked();
        assert!(has_popout_open(DM));
        crate::plugins::update_on_this_thread(|plugins| plugins.set_enabled(ID, false));
        draw(&root, cx);
        assert_eq!(panel_channel(&root, cx), None);
        assert!(!has_popout_open(DM));
        root.update(cx, |root, cx| {
            assert!(root.chat_windows.is_empty());
            sent(&mut queue);
            root.sidebar_chat_open(None, DM, cx);
        });
        draw(&root, cx);
        assert_eq!(panel_channel(&root, cx), None);
        assert_eq!(loads(&mut queue), [0; 0]);
    });
}

#[test]
fn a_forum_and_an_unknown_channel_do_not_open_in_the_panel() {
    with_plugin(&[], |root, _queue, cx| {
        root.read_with(cx, |root, _| {
            assert!(root.sidebar_chat_takes(CHAT));
            assert!(root.sidebar_chat_takes(THREAD));
            assert!(root.sidebar_chat_takes(DM));
            assert!(!root.sidebar_chat_takes(FORUM));
            assert!(!root.sidebar_chat_takes(999));
        });
    });
}

#[test]
fn a_thread_beside_the_chat_has_the_place_of_the_panel_while_it_is_open() {
    with_plugin(&[], |root, _queue, cx| {
        open(&root, cx, OTHER);
        focus(&root, cx, PANEL);
        cx.simulate_input("half a thought");
        root.update(cx, |root, cx| root.open_thread_side(THREAD, cx));
        draw(&root, cx);
        root.read_with(cx, |root, _| {
            assert!(!root.sidebar_chat_shown());
            assert_eq!(root.sidebar_chat_room(), 0.);
        });
        root.update(cx, |root, cx| root.close_thread_side(cx));
        draw(&root, cx);
        root.read_with(cx, |root, _| assert!(root.sidebar_chat_shown()));
        assert_eq!(text(&root, cx, PANEL), "half a thought");
    });
}

#[test]
fn a_channel_open_in_both_chats_is_acted_on_in_the_one_that_was_used() {
    with_plugin(&[], |root, _queue, cx| {
        open(&root, cx, CHAT);
        let list = root.read_with(cx, |root, _| {
            root.sidebar_chat.as_ref().unwrap().list.clone()
        });
        list.scroll_to_end();
        draw(&root, cx);
        let last = root.read_with(cx, |root, _| {
            let rows = &root.sidebar_chat.as_ref().unwrap().rows;
            rows.iter()
                .rposition(|row| matches!(row, crate::ui::Row::Message { .. }))
                .unwrap()
        });
        let row = list
            .bounds_for_item(last)
            .expect("the newest message is drawn");
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert_eq!((root.hovered, root.hovered_in), (Some(1_049), PANEL));
            assert_eq!(root.hovered_here(), None, "not in the main chat");
            let there = root.in_view(PANEL, |root| root.hovered_here());
            assert_eq!(there, Some(Some(1_049)));
        });

        // The bar of the row in the panel edits there, and the edit is in that copy alone.
        let edit = button(&root, cx, "toolbar-msg_edit");
        assert!(
            edit.left() > row.left(),
            "the bar is on the panel's row: {edit:?}"
        );
        cx.simulate_click(edit.center(), Modifiers::default());
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert_eq!(root.editing.as_ref().map(|(id, _)| *id), Some(1_049));
            assert_eq!(root.editing_in, PANEL);
            assert!(!root.rows_are_of(root.editing_in));
            let there = root.in_view(PANEL, |root| root.rows_are_of(root.editing_in));
            assert_eq!(there, Some(true));
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        let message = root.read_with(cx, |root, _| root.stores.messages[&CHAT][3].clone());
        root.update_in(cx, |root, window, cx| {
            root.in_view(PANEL, |root| root.begin_reply(message, window, cx));
            assert!(root.replying.is_none());
            let reply = &root.sidebar_chat.as_ref().unwrap().draft.replying;
            assert_eq!(reply.as_ref().map(|reply| reply.id), Some(1_003));
        });
    });
}

#[test]
fn swap_puts_each_channel_and_its_draft_in_the_other_chat() {
    with_plugin(&[], |root, _queue, cx| {
        open(&root, cx, OTHER);
        focus(&root, cx, PANEL);
        cx.simulate_input("beside");
        focus(&root, cx, None);
        cx.simulate_input("main");
        click(&root, cx, "sidebar-chat-swap");
        root.read_with(cx, |root, _| assert_eq!(root.channel, Some(OTHER)));
        assert_eq!(panel_channel(&root, cx), Some(CHAT));
        assert_eq!(text(&root, cx, None), "beside");
        assert_eq!(text(&root, cx, PANEL), "main");
    });
}

#[test]
fn every_button_has_a_tooltip_and_the_header_button_opens_the_chat_again() {
    with_plugin(&[], |root, _queue, cx| {
        open(&root, cx, OTHER);
        for name in [
            "header-sidebar-chat",
            "sidebar-chat-swap",
            "sidebar-chat-popout",
            "sidebar-chat-close",
        ] {
            let at = button(&root, cx, name);
            cx.simulate_mouse_move(at.center(), None, Modifiers::default());
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.tip.as_ref().map(|tip| tip.anchor), Some(at), "{name}");
            });
        }
        click(&root, cx, "sidebar-chat-close");
        assert_eq!(panel_channel(&root, cx), None);
        click(&root, cx, "header-sidebar-chat");
        assert_eq!(panel_channel(&root, cx), Some(OTHER), "the previous chat");
        click(&root, cx, "header-sidebar-chat");
        assert_eq!(panel_channel(&root, cx), None);
    });
}

#[test]
fn the_handle_drags_the_width_which_is_saved() {
    with_plugin(&[], |root, _queue, cx| {
        open(&root, cx, OTHER);
        let panel = button(&root, cx, crate::ui::upload_area::SIDEBAR_SIDE);
        let (width, window) = root.read_with(cx, |root, _| {
            (root.sidebar_chat.as_ref().unwrap().width, root.viewport.0)
        });
        assert_eq!(width, saved::shown_width(saved::DEFAULT_WIDTH, window));
        let from = point(panel.left() - px(4.), panel.center().y);
        let to = from + point(px(40.), px(0.));
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.sidebar_chat.as_ref().unwrap().width, width - 40.);
        });
        assert_eq!(saved::current_width(), width - 40.);
    });
}

#[test]
fn a_popped_out_chat_is_a_chat_in_a_window_of_its_own() {
    with_plugin(&[], |root, mut queue, cx| {
        open(&root, cx, OTHER);
        let before = cx.windows();
        click(&root, cx, "sidebar-chat-popout");
        assert!(has_popout_open(OTHER));
        assert_eq!(saved::persisted_popouts(), [OTHER]);
        let window = cx
            .windows()
            .into_iter()
            .find(|window| !before.contains(window))
            .expect("the window");
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(root.input_window(cx), WINDOW);
            assert_eq!(root.chat_windows[0].channel, OTHER);
            assert!(root.chat_windows[0].rows.len() >= 50);
        });
        sent(&mut queue);
        let mut inside = VisualTestContext::from_window(window, cx);
        focus(&root, &mut inside, WINDOW);
        inside.simulate_input("from the window");
        inside.simulate_keystrokes("enter");
        inside.run_until_parked();
        let to: Vec<_> = sent(&mut queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::SendLocal {
                    channel, content, ..
                } => Some((channel, content)),
                _ => None,
            })
            .collect();
        assert_eq!(to, [(OTHER, "from the window".to_owned())]);

        // Its message box has the gift button the panel's has not, with a menu of its own.
        root.read_with(cx, |root, _| {
            let drawn = root.tip_anchors.borrow();
            assert!(!drawn.contains_key("sidebar-chat-composer-gift"));
        });
        click(&root, &mut inside, "chat-window-0-composer-gift");
        root.read_with(cx, |root, _| {
            assert!(root.gift_menu_open);
            assert_eq!(root.layer_views.gift, WINDOW);
        });
        inside.simulate_keystrokes("escape");
        inside.run_until_parked();
        root.read_with(cx, |root, _| assert!(!root.gift_menu_open));

        root.update(cx, |root, cx| root.sidebar_chat_toggle_popout(OTHER, cx));
        cx.run_until_parked();
        assert!(!has_popout_open(OTHER));
        assert_eq!(saved::persisted_popouts(), [0; 0]);
        root.read_with(cx, |root, _| assert!(root.chat_windows.is_empty()));
        assert_eq!(cx.windows().len(), before.len());
        assert_eq!(panel_channel(&root, cx), Some(OTHER), "the panel stays");
    });
}

#[test]
fn the_windows_of_the_last_run_open_once_their_channels_are_known() {
    with_plugin(&[DM, 999], |root, _queue, cx| {
        assert!(has_popout_open(DM));
        assert!(!has_popout_open(999));
        root.read_with(cx, |root, _| assert_eq!(root.chat_windows.len(), 1));
        assert_eq!(saved::persisted_popouts(), [DM, 999]);

        root.update(cx, |root, cx| root.end_account_session(cx));
        draw(&root, cx);
        assert!(!has_popout_open(DM), "they close with the session");
        assert_eq!(saved::persisted_popouts(), [DM, 999], "and stay saved");
    });
}
