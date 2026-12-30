//! The chat beside the main one, driven through a real [`Root`] and its window.
use crate::net::{Request, RequestQueue, request_channel};
use crate::ui::Root;
use crate::ui::thread_side::{SideKind, SideView};
use dc_state::{Id, permissions};
use gpui::{
    Entity, ExternalPaths, FileDropEvent, Focusable as _, Modifiers, TestAppContext,
    VisualTestContext, point, px,
};
use serde_json::{Value, json};

const ME: Id = 1;
const FRIEND: Id = 2;
const GUILD: Id = 100;
const CHAT: Id = 32;
const THREAD: Id = 33;
const SIDE: Option<SideKind> = Some(SideKind::Thread);

fn message(channel: Id, id: Id, author: Id, content: &str) -> Value {
    json!({
        "id": id.to_string(), "channel_id": channel.to_string(), "type": 0, "content": content,
        "timestamp": "2026-01-01T00:00:00Z",
        "author": {"id": author.to_string(), "username": if author == ME { "me" } else { "friend" }},
        "attachments": [], "embeds": [], "mentions": [], "mention_roles": [],
    })
}

/// A page of 50 messages as the server gives it, the newest first: the first ids are `from`, the last is the
/// account's own.
fn page(channel: Id, from: Id) -> Value {
    (from..from + 50)
        .rev()
        .map(|id| {
            let author = if id == from + 49 { ME } else { FRIEND };
            message(channel, id, author, &format!("message {id}"))
        })
        .collect()
}

/// Runs `test` on a window that shows a channel with a thread of it open beside it, both with a page of messages.
fn beside(test: impl FnOnce(Entity<Root>, RequestQueue, &mut VisualTestContext) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            let (requests, queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, cx| {
                let allowed = permissions::VIEW_CHANNEL
                    | permissions::READ_MESSAGE_HISTORY
                    | permissions::SEND_MESSAGES
                    | permissions::SEND_MESSAGES_IN_THREADS
                    | permissions::ADD_REACTIONS
                    | permissions::ATTACH_FILES;
                // The tests share one storage: none starts with the text another one saved.
                root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": ME.to_string(), "username": "me"},
                        "users": [{"id": FRIEND.to_string(), "username": "friend"}],
                        "guilds": [{
                            "id": GUILD.to_string(),
                            "properties": {"name": "fixture", "owner_id": "9"},
                            "roles": [{
                                "id": GUILD.to_string(), "name": "@everyone",
                                "permissions": allowed.to_string(),
                            }],
                            "members": [
                                {"user": {"id": ME.to_string(), "username": "me"}, "roles": []},
                                {"user": {"id": FRIEND.to_string(), "username": "friend"}, "roles": []},
                            ],
                            "channels": [
                                {"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0},
                            ],
                            "threads": [{
                                "id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                                "parent_id": CHAT.to_string(), "owner_id": FRIEND.to_string(),
                                "type": 11, "name": "plans", "rate_limit_per_user": 60,
                                "thread_metadata": {"archived": false, "locked": false},
                            }],
                        }],
                        "private_channels": [],
                    }),
                );
                root.stores.load_messages(CHAT, &page(CHAT, 1_000));
                root.stores.load_messages(THREAD, &page(THREAD, 2_000));
                root.select(GUILD, Some(CHAT));
                root.open_thread_side(THREAD, cx);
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

/// What `f` reads from the open thread view.
fn side<R>(
    root: &Entity<Root>,
    cx: &VisualTestContext,
    f: impl FnOnce(&SideView, &gpui::App) -> R,
) -> R {
    root.read_with(cx, |root, cx| {
        f(root.thread_side.as_ref().expect("the side view"), cx)
    })
}

fn focus(root: &Entity<Root>, cx: &mut VisualTestContext, view: Option<SideKind>) {
    let composer = root.update(cx, |root, _| {
        root.in_view(view, |root| root.composer.clone())
            .expect("an open view")
    });
    cx.update(|window, cx| window.focus(&composer.focus_handle(cx), cx));
    cx.run_until_parked();
}

fn side_text(root: &Entity<Root>, cx: &VisualTestContext) -> String {
    side(root, cx, |side, cx| {
        side.composer.read(cx).text().to_owned()
    })
}

fn main_text(root: &Entity<Root>, cx: &VisualTestContext) -> String {
    root.read_with(cx, |root, cx| root.composer.read(cx).text().to_owned())
}

fn sent(queue: &mut RequestQueue) -> Vec<Request> {
    std::iter::from_fn(|| queue.try_recv()).collect()
}

fn typing_channels(queue: &mut RequestQueue) -> Vec<Id> {
    sent(queue)
        .into_iter()
        .filter_map(|request| match request {
            Request::Typing { channel } => Some(channel),
            _ => None,
        })
        .collect()
}

/// Draws until the message a jump of the thread view landed on flashes there; false when none does.
fn flashes(root: &Entity<Root>, cx: &mut VisualTestContext, message: Id) -> bool {
    (0..12).any(|_| {
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        root.update(cx, |root, _| {
            root.in_view(SIDE, |root| !root.flash_layers(message).is_empty())
        }) == Some(true)
    })
}

#[test]
fn typing_in_the_view_tells_its_channel_and_shows_who_types_there() {
    beside(|root, mut queue, cx| {
        sent(&mut queue);
        focus(&root, cx, SIDE);
        cx.simulate_input("he");
        assert_eq!(typing_channels(&mut queue), [THREAD]);
        assert_eq!(main_text(&root, cx), "");
        // The chat counts its own time to the next notice.
        focus(&root, cx, None);
        cx.simulate_input("x");
        assert_eq!(typing_channels(&mut queue), [CHAT]);

        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "TYPING_START",
                &json!({"channel_id": THREAD.to_string(), "user_id": FRIEND.to_string()}),
            );
            let there = root.in_view(SIDE, |root| root.typing_bar(cx).is_some());
            assert_eq!(there, Some(true));
            assert!(root.typing_bar(cx).is_none(), "nobody types in the channel");
        });
    });
}

#[test]
fn the_suggestions_and_the_emoticons_work_in_the_view() {
    beside(|root, _queue, cx| {
        focus(&root, cx, SIDE);
        cx.simulate_input("@fri");
        cx.run_until_parked();
        assert!(side(&root, cx, |side, _| side
            .writing
            .autocomplete
            .open
            .is_some()));
        root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_none()));
        assert!(
            cx.debug_bounds("autocomplete-popup").is_some(),
            "the list is drawn"
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(side(&root, cx, |side, _| side
            .writing
            .autocomplete
            .open
            .is_none()));
        let text = side_text(&root, cx);
        assert!(
            text.contains(&format!("<@{FRIEND}>")) || text.contains("@friend"),
            "{text}"
        );
        assert_eq!(main_text(&root, cx), "");

        side(&root, cx, |side, _| side.composer.clone())
            .update(cx, |editor, _| editor.set_text(""));
        cx.simulate_input(":) ");
        cx.run_until_parked();
        assert!(
            !side_text(&root, cx).contains(":)"),
            "{}",
            side_text(&root, cx)
        );
    });
}

#[test]
fn a_text_that_is_too_long_or_too_early_stays_in_the_view() {
    beside(|root, _queue, cx| {
        let composer = side(&root, cx, |side, _| side.composer.clone());
        let count = |root: &Root| root.stores.messages[&THREAD].len();
        let before = root.read_with(cx, |root, _| count(root));
        let long = "a".repeat(2_001);
        composer.update(cx, |editor, cx| {
            editor.set_text(&long);
            editor.submit(cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.too_long.as_deref(), Some(long.as_str()));
            assert_eq!(root.layer_views.too_long, SIDE);
            assert_eq!(count(root), before);
        });
        assert_eq!(side_text(&root, cx), long);
        assert_eq!(main_text(&root, cx), "");

        root.update(cx, |root, cx| {
            root.too_long = None;
            root.set_slowmode(
                THREAD,
                dc_state::slowmode::Kind::SendMessage,
                Some(60_000),
                cx,
            );
        });
        composer.update(cx, |editor, cx| {
            editor.set_text("too early");
            editor.submit(cx);
        });
        cx.run_until_parked();
        assert_eq!(side_text(&root, cx), "too early");
        root.read_with(cx, |root, _| assert_eq!(count(root), before));
    });
}

#[test]
fn up_edits_the_last_own_message_of_the_view_and_escape_ends_its_reply() {
    beside(|root, _queue, cx| {
        focus(&root, cx, SIDE);
        cx.simulate_keystrokes("up");
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let editing = root.editing.take().map(|(id, _)| id);
            assert_eq!(editing, Some(2_049), "the thread's, not the channel's");
            let reply = root.stores.messages[&THREAD][0].clone();
            root.in_view(SIDE, |root| root.replying = Some(reply));
            cx.notify();
        });
        focus(&root, cx, SIDE);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(side(&root, cx, |side, _| side.draft.replying.is_none()));
        root.read_with(cx, |root, _| {
            assert!(root.thread_side.is_some(), "the view stays")
        });
    });
}

#[test]
fn the_view_loads_older_messages_and_jumps_inside_itself() {
    beside(|root, mut queue, cx| {
        sent(&mut queue);
        side(&root, cx, |side, _| side.list.clone()).scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        for _ in 0..4 {
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let mut asked: Vec<_> = sent(&mut queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::FetchMessages { spec } => Some(spec),
                _ => None,
            })
            .collect();
        assert_eq!(asked.len(), 1);
        let spec = asked.remove(0);
        assert_eq!((spec.channel, spec.before), (THREAD, Some(2_000)));

        // The page goes above what is read, which stays where it is.
        side(&root, cx, |side, _| {
            let row = side
                .rows
                .iter()
                .position(|row| matches!(row, crate::ui::Row::Message { index: 5, .. }))
                .unwrap();
            side.list.scroll_to(gpui::ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        });
        root.update(cx, |root, cx| {
            root.window_loaded(spec, page(THREAD, 1_950), cx);
            assert_eq!(root.stores.messages[&THREAD][0].id, 1_950);
            let top = root.in_view(SIDE, |root| root.scroll_anchor());
            assert_eq!(top.flatten().map(|(id, _)| id), Some(2_005));
        });

        let before = root.update(cx, |root, _| {
            root.in_view(SIDE, |root| {
                root.jump_to_message_id(THREAD, 2_010, true, None)
            });
            root.list.logical_scroll_top()
        });
        assert!(flashes(&root, cx, 2_010));
        root.read_with(cx, |root, _| {
            assert_eq!(root.channel, Some(CHAT), "the chat does not follow");
            assert_eq!(root.list.logical_scroll_top(), before);
            assert!(root.flash_layers(2_010).is_empty());
        });
    });
}

#[test]
fn the_view_opens_the_picker_and_the_plus_menu_for_its_own_composer() {
    beside(|root, _queue, cx| {
        let emoji = cx
            .debug_bounds("thread-side-composer-emoji")
            .expect("the emoji button");
        cx.simulate_click(emoji.center(), Modifiers::default());
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert!(root.picker.is_some());
            assert_eq!(root.layer_views.picker, SIDE);
            root.picker = None;
        });
        root.update(cx, |root, cx| {
            root.in_view(SIDE, |root| root.toggle_plus_menu(cx));
            assert!(root.plus_menu);
            assert_eq!(root.layer_views.plus, SIDE);
        });
        cx.run_until_parked();
        // What the menu was opened from closes with its view.
        root.update(cx, |root, cx| root.close_thread_side(cx));
        root.read_with(cx, |root, _| assert!(!root.plus_menu));
    });
}

#[test]
fn files_go_to_the_chat_they_are_dropped_on() {
    let dir = std::env::temp_dir().join(format!("side-view-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("note.txt");
    std::fs::write(&file, "text").unwrap();
    beside(move |root, _queue, cx| {
        let paths = || ExternalPaths([file.clone()].into_iter().collect());
        let position = root.read_with(cx, |root, _| {
            let area = root.tip_anchors.borrow()[crate::ui::upload_area::THREAD_SIDE];
            area.center()
        });
        for event in [
            FileDropEvent::Entered {
                position,
                paths: paths(),
            },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ] {
            cx.simulate_event(event);
            cx.run_until_parked();
        }
        let names = side(&root, cx, |side, _| {
            side.draft
                .pending_files
                .iter()
                .map(|file| file.name.clone())
                .collect::<Vec<_>>()
        });
        assert_eq!(names, ["note.txt"]);
        root.read_with(cx, |root, _| assert!(root.pending_files.is_empty()));

        let position = root.read_with(cx, |root, _| {
            root.tip_anchors.borrow()["composer-box"].center() + point(px(0.), px(-80.))
        });
        for event in [
            FileDropEvent::Entered {
                position,
                paths: paths(),
            },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ] {
            cx.simulate_event(event);
            cx.run_until_parked();
        }
        root.read_with(cx, |root, _| assert_eq!(root.pending_files.len(), 1));
        assert_eq!(side(&root, cx, |side, _| side.draft.pending_files.len()), 1);
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_view_keeps_its_draft_by_channel() {
    beside(|root, _queue, cx| {
        focus(&root, cx, SIDE);
        cx.simulate_input("half a thought");
        root.update(cx, |root, cx| root.close_thread_side(cx));
        cx.run_until_parked();
        assert_eq!(main_text(&root, cx), "");
        root.update(cx, |root, cx| root.open_thread_side(THREAD, cx));
        cx.run_until_parked();
        assert_eq!(side_text(&root, cx), "half a thought");
        // The same channel in the chat has it as well.
        root.update(cx, |root, cx| {
            root.close_thread_side(cx);
            root.select(GUILD, Some(THREAD));
        });
        cx.run_until_parked();
        assert_eq!(main_text(&root, cx), "half a thought");
    });
}

/// A thread somebody has just started: the gateway brought its first message, and no page of it was ever asked for.
#[test]
fn a_thread_known_from_the_gateway_only_loads_when_it_opens() {
    const FRESH: Id = 34;
    beside(|root, mut queue, cx| {
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "THREAD_CREATE",
                &json!({
                    "id": FRESH.to_string(), "guild_id": GUILD.to_string(),
                    "parent_id": CHAT.to_string(), "owner_id": FRIEND.to_string(),
                    "type": 11, "name": "fresh",
                    "thread_metadata": {"archived": false, "locked": false},
                }),
            );
            root.stores
                .dispatch("MESSAGE_CREATE", &message(FRESH, 3_000, FRIEND, "first"));
        });
        sent(&mut queue);
        root.update(cx, |root, cx| root.open_thread_side(FRESH, cx));
        cx.run_until_parked();
        let asked = sent(&mut queue)
            .into_iter()
            .filter(|request| matches!(request, Request::LoadMessages { channel: FRESH }))
            .count();
        assert_eq!(asked, 1, "its page is asked for once");
        root.update(cx, |root, cx| {
            root.stores
                .load_messages(FRESH, &json!([message(FRESH, 3_000, FRIEND, "first")]));
            cx.notify();
        });
        cx.run_until_parked();
        let drawn = side(&root, cx, |side, _| {
            side.rows
                .iter()
                .any(|row| matches!(row, crate::ui::Row::Message { .. }))
        });
        assert!(drawn, "and its message is there");
    });
}

/// Opens `channel` of the server, or the DM page.
fn go(root: &Entity<Root>, cx: &mut VisualTestContext, channel: Option<Id>) {
    root.update(cx, |root, cx| {
        match channel {
            Some(channel) => root.select(GUILD, Some(channel)),
            None => root.select_home(None),
        }
        cx.notify();
    });
    cx.run_until_parked();
}

#[test]
fn the_panel_stays_with_the_channel_it_was_opened_in() {
    beside(|root, _queue, cx| {
        let open = |root: &Entity<Root>, cx: &VisualTestContext| {
            root.read_with(cx, |root, _| {
                root.thread_side.as_ref().map(|side| side.channel)
            })
        };
        focus(&root, cx, SIDE);
        cx.simulate_input("half a thought");
        go(&root, cx, None);
        assert_eq!(open(&root, cx), None, "nothing of the server stands beside a DM");
        go(&root, cx, Some(CHAT));
        assert_eq!(open(&root, cx), Some(THREAD), "the channel has its thread again");
        assert_eq!(side_text(&root, cx), "half a thought");
        // Closed, it does not come back.
        root.update(cx, |root, cx| root.close_thread_side(cx));
        go(&root, cx, None);
        go(&root, cx, Some(CHAT));
        assert_eq!(open(&root, cx), None);
    });
}

#[test]
fn the_form_of_a_new_thread_waits_in_its_channel() {
    beside(|root, _queue, cx| {
        root.update_in(cx, |root, window, cx| root.open_new_thread(window, cx));
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.thread_side.is_none(), "the form takes the thread's place");
        });
        root.update(cx, |root, cx| {
            let name = root.new_thread.as_ref().unwrap().name.clone();
            name.update(cx, |name, _| name.set_text("plans for later"));
        });
        go(&root, cx, None);
        root.read_with(cx, |root, _| assert!(root.new_thread.is_none()));
        go(&root, cx, Some(CHAT));
        root.read_with(cx, |root, cx| {
            let form = root.new_thread.as_ref().expect("the form is back");
            assert_eq!(form.name.read(cx).text(), "plans for later");
        });
    });
}

#[test]
fn the_search_box_keeps_its_width_beside_a_thread_when_there_is_room() {
    beside(|root, _queue, cx| {
        let width = |root: &Entity<Root>, cx: &mut VisualTestContext, window: f32| {
            cx.simulate_resize(gpui::size(px(window), px(900.)));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                let bounds = root.tip_anchors.borrow().get("header-search").copied();
                f32::from(bounds.expect("the search box is drawn").size.width)
            })
        };
        // The anchor lies inside the 1px borders.
        assert!((width(&root, cx, 1_900.) - 242.).abs() < 1.5);
        assert!(width(&root, cx, 1_280.) < 100.);
    });
}

/// The chat ends in a round corner beside a panel, and its header leaves that corner free.
#[test]
fn the_header_beside_a_thread_follows_the_corner_of_the_chat() {
    beside(|root, _queue, cx| {
        let corners = |root: &Entity<Root>, cx: &mut VisualTestContext| -> Vec<f32> {
            cx.simulate_resize(gpui::size(px(1_900.), px(900.)));
            cx.run_until_parked();
            let search = root.read_with(cx, |root, _| {
                let at = root.tip_anchors.borrow().get("header-search").copied();
                at.expect("the search box is drawn").center()
            });
            let (quads, scale) =
                cx.update(|window, _| (window.painted_quads(), window.scale_factor()));
            quads
                .into_iter()
                .filter(|quad| {
                    let left = quad.bounds.origin.x.as_f32() / scale;
                    let top = quad.bounds.origin.y.as_f32() / scale;
                    let right = left + quad.bounds.size.width.as_f32() / scale;
                    let height = quad.bounds.size.height.as_f32() / scale;
                    let over = (left..right).contains(&f32::from(search.x))
                        && (top..top + height).contains(&f32::from(search.y));
                    let filled = quad.background.as_solid().is_some_and(|fill| fill.a > 0.);
                    over && filled && (height - crate::ui::channel_header_height()).abs() < 1.5
                })
                .map(|quad| quad.corner_radii.top_right.as_f32() / scale)
                .collect()
        };
        let beside = corners(&root, cx);
        assert!(!beside.is_empty(), "the header has a fill");
        assert!(beside.iter().all(|radius| (radius - 11.).abs() < 0.5), "{beside:?}");
        root.update(cx, |root, cx| root.close_thread_side(cx));
        cx.run_until_parked();
        let alone = corners(&root, cx);
        assert!(!alone.is_empty() && alone.iter().all(|radius| *radius == 0.), "{alone:?}");
    });
}

#[test]
fn what_a_message_of_the_view_opens_is_about_its_channel() {
    beside(|root, _queue, cx| {
        let list = side(&root, cx, |side, _| side.list.clone());
        // An unread thread opens at its first unread message.
        list.scroll_to_end();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let last = side(&root, cx, |side, _| {
            side.rows
                .iter()
                .rposition(|row| matches!(row, crate::ui::Row::Message { .. }))
                .unwrap()
        });
        let row = list
            .bounds_for_item(last)
            .expect("the newest message is drawn");
        assert!(
            list.viewport_bounds().contains(&row.center()),
            "the newest message is in view: {row:?}"
        );
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.hovered, Some(2_049)));
        let react = root.read_with(cx, |root, _| {
            root.tip_anchors.borrow().get("toolbar-msg_react").copied()
        });
        cx.simulate_click(
            react.expect("the button of the hover bar").center(),
            Modifiers::default(),
        );
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let target = root.picker.as_ref().map(|picker| picker.target);
            assert!(
                matches!(
                    target,
                    Some(crate::ui::picker::Target::Reaction {
                        channel: THREAD,
                        message: 2_049
                    })
                ),
                "the reaction goes to the thread's message"
            );
        });

        // A link to a place of the app is a route: it takes the place of the chat, also from the view.
        root.update(cx, |root, cx| {
            root.picker = None;
            let link = format!("https://discord.com/channels/{GUILD}/{THREAD}/2010");
            root.in_view(SIDE, |root| root.follow_link(&link, &link, cx));
            assert_eq!(root.channel, Some(THREAD));
        });
        cx.run_until_parked();
    });
}
