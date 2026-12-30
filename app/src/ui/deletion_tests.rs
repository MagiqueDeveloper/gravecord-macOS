//! What the app does when the channel, thread, DM or server it shows is deleted, or when access to it is lost. Each
//! test names the official store it follows.

use crate::net::{Request, RequestQueue, Update, request_channel};
use crate::ui::Root;
use dc_state::Id;
use gpui::{AppContext, Entity, TestAppContext, VisualTestContext, point, px};
use serde_json::{Value, json};

const ME: Id = 1;
const OWNER: Id = 2;
const OTHER: Id = 3;
const GUILD: Id = 100;
/// The server's default channel: the first text channel in sidebar order.
const GENERAL: Id = 101;
const SECOND: Id = 102;
const THIRD: Id = 103;
const VOICE: Id = 104;
/// A public thread of `SECOND` the account joined.
const THREAD: Id = 105;
/// A private thread of `SECOND` the account joined; `@everyone` has no Manage Threads.
const PRIVATE: Id = 106;
const DM: Id = 200;

fn ready() -> Value {
    let channel = |id: Id, kind: u64, position: u64| {
        json!({"id": id.to_string(), "type": kind, "name": format!("c{id}"), "position": position})
    };
    let thread = |id: Id, kind: u64| {
        json!({"id": id.to_string(), "guild_id": GUILD.to_string(), "parent_id": SECOND.to_string(),
            "type": kind, "name": format!("t{id}"), "thread_metadata": {"archived": false},
            "member": {"id": id.to_string(), "user_id": ME.to_string(), "flags": 0,
                "join_timestamp": "2026-11-01T00:00:00+00:00"}})
    };
    json!({
        "user": {"id": ME.to_string(), "username": "me"},
        "guilds": [{
            "id": GUILD.to_string(),
            "properties": {"name": "server", "owner_id": OWNER.to_string()},
            // View Channel and Send Messages.
            "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
            "channels": [channel(GENERAL, 0, 0), channel(SECOND, 0, 1), channel(THIRD, 0, 2),
                channel(VOICE, 2, 3)],
            "threads": [thread(THREAD, 11), thread(PRIVATE, 12)],
            "members": [{"user": {"id": ME.to_string(), "username": "me"}, "roles": []}],
        }],
        "private_channels": [{"id": DM.to_string(), "type": 1, "recipients": [
            {"id": OTHER.to_string(), "username": "other"}]}],
        // An account with default settings: the favourites can be written.
        "user_settings_proto": "",
    })
}

/// The test body runs on a thread with room for the root view's depth in a debug build.
fn run(test: impl FnOnce(&mut TestAppContext) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            test(&mut app);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

fn root(app: &mut TestAppContext) -> (Entity<Root>, RequestQueue) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let root = app.new(|cx| Root::new(requests, updates, cx));
    root.update(app, |root, _| {
        root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
        root.stores.dispatch("READY", &ready());
    });
    (root, queue)
}

fn windowed(app: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
    root.update(cx, |root, _| {
        root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
        root.stores.dispatch("READY", &ready());
    });
    (root, queue, cx)
}

fn gw(root: &Entity<Root>, app: &mut impl AppContext, name: &str, data: Value) {
    root.update(app, |root, cx| {
        root.update(
            Update::Dispatch {
                name: name.to_owned(),
                data,
            },
            cx,
        )
    });
}

fn channel_delete(channel: Id) -> Value {
    json!({"id": channel.to_string(), "guild_id": GUILD.to_string(), "type": 0})
}

fn place(root: &Entity<Root>, app: &mut TestAppContext) -> (Option<Id>, Option<Id>) {
    root.read_with(app, |root, _| (root.guild, root.channel))
}

fn voice_states_sent(queue: &mut RequestQueue) -> usize {
    std::iter::from_fn(|| queue.try_recv())
        .filter(|request| matches!(request, Request::VoiceState { .. }))
        .count()
}

/// `@everyone` loses View Channel in `channel` (an overwrite of the `@everyone` role).
fn hide(channel: Id, kind: u64) -> Value {
    json!({"id": channel.to_string(), "guild_id": GUILD.to_string(), "type": kind,
        "name": format!("c{channel}"), "position": 2,
        "permission_overwrites": [{"id": GUILD.to_string(), "type": 0, "allow": "0", "deny": "1024"}]})
}

/// Module 309010 `V`: the deleted channel in view is replaced (`bG`, history.replace) by the server's default channel,
/// not by the channel visited before it.
#[test]
fn a_deleted_channel_in_view_lands_on_the_default_channel_without_a_dead_back_step() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(GENERAL));
            root.select(GUILD, Some(SECOND));
            root.select(GUILD, Some(THIRD));
        });
        gw(&root, app, "CHANNEL_DELETE", channel_delete(THIRD));
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
        root.update(app, |root, cx| root.go_back(cx));
        assert_eq!(place(&root, app), (Some(GUILD), Some(SECOND)));
    });
}

/// Module 309010 `H` on `THREAD_DELETE`: a deleted thread in view goes to its parent.
#[test]
fn a_deleted_thread_in_view_goes_to_its_parent() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(GENERAL));
            root.select(GUILD, Some(THREAD));
        });
        gw(
            &root,
            app,
            "THREAD_DELETE",
            json!({"id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                "parent_id": SECOND.to_string(), "type": 11}),
        );
        assert_eq!(place(&root, app), (Some(GUILD), Some(SECOND)));
    });
}

/// Module 74362: `DELETED_ENTITY_IDS` turns a channel the server no longer lists into a `CHANNEL_DELETE`, which
/// moves the view as any other delete does.
#[test]
fn a_channel_missing_from_deleted_entity_ids_moves_the_view() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| root.select(GUILD, Some(THIRD)));
        gw(
            &root,
            app,
            "DELETED_ENTITY_IDS",
            json!({"guild_id": GUILD.to_string(), "channels": [
                GENERAL.to_string(), SECOND.to_string(), VOICE.to_string()]}),
        );
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
    });
}

/// Module 444261 `handleChannelDelete`: the threads of a deleted channel are deleted with it, and a thread in view
/// leaves for a channel that still exists.
#[test]
fn a_deleted_parent_takes_its_threads_and_the_thread_in_view() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| root.select(GUILD, Some(THREAD)));
        gw(&root, app, "CHANNEL_DELETE", channel_delete(SECOND));
        root.read_with(app, |root, _| {
            let guild = root.stores.guild(GUILD).unwrap();
            assert!(guild.threads.iter().all(|thread| thread.parent_id != SECOND));
        });
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
    });
}

/// Back onto a channel that was deleted since does not open it again.
#[test]
fn back_onto_a_deleted_channel_opens_the_default_channel() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(GENERAL));
            root.select(GUILD, Some(SECOND));
            root.select(GUILD, Some(THIRD));
        });
        gw(&root, app, "CHANNEL_DELETE", channel_delete(SECOND));
        assert_eq!(place(&root, app), (Some(GUILD), Some(THIRD)));
        root.update(app, |root, cx| root.go_back(cx));
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
    });
}

/// RTCConnectionStore (module 495867 `k`) destroys the connection of a deleted channel; GatewayConnectionStore
/// (225123) only resets its local state, so no voice state is sent.
#[test]
fn a_deleted_voice_channel_ends_the_call_here() {
    run(|app| {
        let (root, mut queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(GENERAL));
            root.fake_guild_call(GUILD, VOICE);
        });
        voice_states_sent(&mut queue);
        gw(&root, app, "CHANNEL_DELETE", json!({"id": VOICE.to_string(),
            "guild_id": GUILD.to_string(), "type": 2}));
        root.read_with(app, |root, _| assert!(root.call.is_none()));
        assert_eq!(voice_states_sent(&mut queue), 0);
    });
}

/// The same for the call of a DM whose channel is deleted.
#[test]
fn a_deleted_dm_ends_its_call_here() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, cx| {
            root.select_home(Some(DM));
            root.fake_dm_call(DM, cx);
        });
        gw(&root, app, "CHANNEL_DELETE", json!({"id": DM.to_string(), "type": 1}));
        root.read_with(app, |root, _| assert!(root.call.is_none()));
    });
}

/// RTCConnectionStore (module 495867) `GUILD_DELETE`: the call of a server that goes away ends, an outage included;
/// the outage keeps the server and the view (309010 returns early on `unavailable`).
#[test]
fn a_server_outage_ends_its_call_and_keeps_the_view() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(SECOND));
            root.fake_guild_call(GUILD, VOICE);
        });
        gw(
            &root,
            app,
            "GUILD_DELETE",
            json!({"id": GUILD.to_string(), "unavailable": true}),
        );
        root.read_with(app, |root, _| assert!(root.call.is_none()));
        assert_eq!(place(&root, app), (Some(GUILD), Some(SECOND)));
    });
}

/// Module 309010 `V` with no guild: the deleted DM in view goes to Friends (`/channels/@me`).
#[test]
fn a_deleted_dm_in_view_goes_to_friends() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| root.select_home(Some(DM)));
        gw(&root, app, "CHANNEL_DELETE", json!({"id": DM.to_string(), "type": 1}));
        assert_eq!(place(&root, app), (None, None));
    });
}

/// `closePrivateChannel` (module 308528) dispatches `CHANNEL_DELETE` before it asks the service, so every store
/// forgets the DM at once: here the call record of CallStore (470710).
#[test]
fn closing_a_dm_forgets_it_in_every_store_at_once() {
    run(|app| {
        let (root, _queue) = root(app);
        gw(
            &root,
            app,
            "CALL_CREATE",
            json!({"channel_id": DM.to_string(), "message_id": "9", "region": "x", "ringing": []}),
        );
        root.update(app, |root, cx| {
            assert!(root.stores.calls.get_call(DM).is_some());
            root.close_dm_with(DM, false, cx);
            assert!(root.stores.calls.get_call(DM).is_none());
        });
    });
}

/// Module 181254 (`onClick: isMultiUserDM ? tl : e6`): the cross on a group's row asks before it leaves the group.
#[test]
fn the_cross_on_a_group_row_asks_before_leaving() {
    const GROUP: Id = 210;
    run(|app| {
        let (root, mut queue, cx) = windowed(app);
        cx.simulate_resize(gpui::size(px(1280.), px(720.)));
        gw(
            &root,
            cx,
            "CHANNEL_CREATE",
            json!({"id": GROUP.to_string(), "type": 3, "name": "group", "last_message_id": "990",
                "owner_id": OTHER.to_string(),
                "recipients": [{"id": OTHER.to_string(), "username": "other"}]}),
        );
        root.update(cx, |root, cx| {
            root.hovered_dm = Some(GROUP);
            super::regions::wake(cx);
            cx.notify();
        });
        cx.run_until_parked();
        let cross = cx.debug_bounds("group-leave-cross").expect("the cross of the hovered row");
        cx.simulate_click(cross.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.group_leave.is_some(), "the Leave Group confirmation is open");
            assert!(root.stores.private_channels.iter().any(|known| known.id == GROUP));
        });
        let left = std::iter::from_fn(|| queue.try_recv()).any(|request| {
            matches!(request, Request::Rest { method, .. } if method == reqwest::Method::DELETE)
        });
        assert!(!left, "nothing was left or closed");
    });
}

/// The row that slides under a resting pointer when the one above it goes away is hovered at once, and so has its
/// cross; it is let go when the pointer leaves it.
#[test]
fn the_row_that_slides_under_a_resting_pointer_is_hovered() {
    const FIRST: Id = 210;
    const NEXT: Id = 211;
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        cx.simulate_resize(gpui::size(px(1280.), px(720.)));
        for (id, last) in [(FIRST, 9_u64 << 22), (NEXT, 8 << 22)] {
            gw(
                &root,
                cx,
                "CHANNEL_CREATE",
                json!({"id": id.to_string(), "type": 3, "name": "group", "last_message_id": last.to_string(),
                    "owner_id": OTHER.to_string(),
                    "recipients": [{"id": OTHER.to_string(), "username": "other"}]}),
            );
        }
        root.update(cx, |root, cx| {
            root.hovered_dm = Some(FIRST);
            super::regions::wake(cx);
            cx.notify();
        });
        cx.run_until_parked();
        let cross = cx.debug_bounds("group-leave-cross").expect("the cross of the hovered row");
        cx.simulate_mouse_move(cross.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.hovered_dm, Some(FIRST)));

        gw(&root, cx, "CHANNEL_DELETE", json!({"id": FIRST.to_string(), "type": 3}));
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.hovered_dm, Some(NEXT)));

        cx.simulate_mouse_move(point(px(1000.), px(400.)), None, gpui::Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.hovered_dm, None));
    });
}

/// ChannelSectionStore (module 799704) `THREAD_DELETE`: the sidebar showing the deleted thread closes.
#[test]
fn the_thread_beside_closes_when_its_thread_is_deleted() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_thread_side(THREAD, cx);
            assert!(root.thread_side.is_some());
        });
        gw(
            &root,
            app,
            "THREAD_DELETE",
            json!({"id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                "parent_id": SECOND.to_string(), "type": 11}),
        );
        root.read_with(app, |root, _| assert!(root.thread_side.is_none()));
        assert_eq!(place(&root, app), (Some(GUILD), Some(SECOND)));
    });
}

/// ChannelSectionStore (module 799704 `W`, synced with PermissionStore): the sidebar closes once its thread is no
/// longer viewable, as a private thread is after the account is removed from it (488926 `x`).
#[test]
fn the_thread_beside_closes_when_the_private_thread_is_lost() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_thread_side(PRIVATE, cx);
            assert!(root.thread_side.is_some());
        });
        gw(
            &root,
            app,
            "THREAD_MEMBERS_UPDATE",
            json!({"id": PRIVATE.to_string(), "guild_id": GUILD.to_string(), "member_count": 0,
                "removed_member_ids": [ME.to_string()]}),
        );
        root.read_with(app, |root, _| assert!(root.thread_side.is_none()));
    });
}

/// SelectedChannelStore (module 309010) has no `THREAD_MEMBERS_UPDATE` handler: the private thread in view stays
/// until the next permission event (`K` on `GUILD_ROLE_UPDATE`), which takes it to its parent (`W`).
#[test]
fn a_lost_private_thread_in_view_goes_to_its_parent_on_the_next_permission_event() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| root.select(GUILD, Some(PRIVATE)));
        gw(
            &root,
            app,
            "THREAD_MEMBERS_UPDATE",
            json!({"id": PRIVATE.to_string(), "guild_id": GUILD.to_string(), "member_count": 0,
                "removed_member_ids": [ME.to_string()]}),
        );
        assert_eq!(place(&root, app), (Some(GUILD), Some(PRIVATE)));
        gw(
            &root,
            app,
            "GUILD_ROLE_UPDATE",
            json!({"guild_id": GUILD.to_string(), "role": {"id": GUILD.to_string(),
                "name": "@everyone", "permissions": "3072"}}),
        );
        assert_eq!(place(&root, app), (Some(GUILD), Some(SECOND)));
    });
}

/// Module 309010 `W`: losing View Channel in the open channel goes to the default channel, not the one visited before.
#[test]
fn losing_view_of_the_open_channel_goes_to_the_default_channel() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(GENERAL));
            root.select(GUILD, Some(SECOND));
            root.select(GUILD, Some(THIRD));
        });
        gw(&root, app, "CHANNEL_UPDATE", hide(THIRD, 0));
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
    });
}

/// Module 309010 `W` calls `V(..., !1)`: the view leaves a channel it can no longer see even while connected to it,
/// and the call is not touched.
#[test]
fn losing_view_of_the_call_channel_leaves_the_view_and_keeps_the_call() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select(GUILD, Some(VOICE));
            root.fake_guild_call(GUILD, VOICE);
        });
        gw(&root, app, "CHANNEL_UPDATE", hide(VOICE, 2));
        assert_eq!(place(&root, app), (Some(GUILD), Some(GENERAL)));
        root.read_with(app, |root, _| {
            assert!(root.call.as_ref().is_some_and(|call| call.channel == VOICE));
        });
    });
}

/// GuildSettingsStore (module 555337) `GUILD_DELETE`, outage included: the settings of the server close.
#[test]
fn server_settings_close_when_their_server_goes() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, cx| {
            root.select(GUILD, Some(GENERAL));
            root.open_server_settings(GUILD, cx);
            assert!(root.server_settings.is_some());
        });
        gw(
            &root,
            app,
            "GUILD_DELETE",
            json!({"id": GUILD.to_string(), "unavailable": true}),
        );
        root.read_with(app, |root, _| assert!(root.server_settings.is_none()));
    });
}

/// A removed server takes its channels, and the settings of one of them close: their layer has nothing left to show.
/// An outage keeps the channels and the settings.
#[test]
fn channel_settings_close_when_their_server_goes() {
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        root.update_in(cx, |root, window, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_channel_settings(THIRD, window, cx);
        });
        gw(
            &root,
            cx,
            "GUILD_DELETE",
            json!({"id": GUILD.to_string(), "unavailable": true}),
        );
        root.read_with(cx, |root, _| assert!(root.channel_settings.is_some()));
        gw(&root, cx, "GUILD_DELETE", json!({"id": GUILD.to_string()}));
        root.read_with(cx, |root, _| assert!(root.channel_settings.is_none()));
    });
}

/// "Edit Thread" (module 200273) opens the same settings for a thread, which close with it.
#[test]
fn a_thread_has_settings_which_close_when_it_is_deleted() {
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        root.update_in(cx, |root, window, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_channel_settings(THREAD, window, cx);
            assert!(root.channel_settings.as_ref().is_some_and(|open| open.channel == THREAD));
            assert!(root.channel_settings_layer(cx).is_some());
        });
        gw(
            &root,
            cx,
            "THREAD_DELETE",
            json!({"id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                "parent_id": SECOND.to_string(), "type": 11}),
        );
        root.read_with(cx, |root, _| assert!(root.channel_settings.is_none()));
    });
}

/// ChannelSettingsStore (module 863036) `CHANNEL_DELETE`: the settings of the deleted channel close.
#[test]
fn channel_settings_close_when_their_channel_is_deleted() {
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        root.update_in(cx, |root, window, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_channel_settings(THIRD, window, cx);
            assert!(root.channel_settings.is_some());
        });
        gw(&root, cx, "CHANNEL_DELETE", channel_delete(THIRD));
        root.read_with(cx, |root, _| assert!(root.channel_settings.is_none()));
    });
}

/// The reaction picker of a message lives in that message's row (module 891522): a deleted message takes it along.
#[test]
fn a_deleted_message_closes_its_reaction_picker() {
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        root.update_in(cx, |root, window, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_picker(
                super::picker::Target::Reaction {
                    channel: SECOND,
                    message: 900,
                },
                point(px(400.), px(300.)),
                window,
                cx,
            );
            assert!(root.picker.is_some());
        });
        gw(
            &root,
            cx,
            "MESSAGE_DELETE",
            json!({"id": "900", "channel_id": SECOND.to_string(), "guild_id": GUILD.to_string()}),
        );
        root.read_with(cx, |root, _| assert!(root.picker.is_none()));
    });
}

/// PendingReplyStore (module 853145) is keyed by channel: the reply of the thread beside goes with its message.
#[test]
fn a_deleted_message_drops_the_reply_of_the_thread_beside() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, cx| {
            root.select(GUILD, Some(SECOND));
            root.open_thread_side(THREAD, cx);
            let message = dc_state::Message::from_value(&json!({"id": "901",
                "channel_id": THREAD.to_string(), "type": 0, "content": "hi", "flags": 0,
                "timestamp": "2026-11-07T18:58:00.000000+00:00",
                "author": {"id": OTHER.to_string(), "username": "other"}}))
            .unwrap();
            root.thread_side.as_mut().unwrap().draft.replying = Some(message);
        });
        gw(
            &root,
            app,
            "MESSAGE_DELETE",
            json!({"id": "901", "channel_id": THREAD.to_string(), "guild_id": GUILD.to_string()}),
        );
        root.read_with(app, |root, _| {
            assert!(root.thread_side.as_ref().unwrap().draft.replying.is_none());
        });
    });
}

/// MessageStore (module 596344) `MESSAGE_DELETE_BULK` removes the messages and the list draws without them at once.
#[test]
fn a_bulk_delete_rebuilds_the_rows_of_the_open_channel() {
    run(|app| {
        let (root, _queue) = root(app);
        let message_rows = |root: &Root| {
            root.rows
                .iter()
                .filter(|row| matches!(row, super::Row::Message { .. }))
                .count()
        };
        root.update(app, |root, _| {
            root.select(GUILD, Some(SECOND));
            let messages = (0..3)
                .map(|n| {
                    dc_state::Message::from_value(&json!({"id": (910 + n).to_string(),
                        "channel_id": SECOND.to_string(), "type": 0, "content": "hi", "flags": 0,
                        "timestamp": "2026-11-07T18:58:00.000000+00:00",
                        "author": {"id": OTHER.to_string(), "username": "other"}}))
                    .unwrap()
                })
                .collect();
            root.stores.messages.insert(SECOND, messages);
            let window = root.stores.windows.entry(SECOND).or_default();
            window.ready = true;
            window.has_fetched = true;
            window.has_more_before = false;
            window.has_more_after = false;
            root.rebuild_rows();
            assert_eq!(message_rows(root), 3);
        });
        gw(
            &root,
            app,
            "MESSAGE_DELETE_BULK",
            json!({"ids": ["910", "911"], "channel_id": SECOND.to_string(), "guild_id": GUILD.to_string()}),
        );
        root.read_with(app, |root, _| assert_eq!(message_rows(root), 1));
    });
}

/// FavoriteManager (module 789105) on `CHANNEL_DELETE`: the channel leaves the favourites (794412 `z`).
#[test]
fn a_deleted_channel_leaves_the_favorites() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            assert!(root.stores.settings_loaded());
            let mut favorites = root.stores.favorites();
            favorites.add_channel(THIRD, Some(0));
            root.stores.write_favorites(&favorites);
            assert!(root.stores.favorites().is_favorite(THIRD));
        });
        gw(&root, app, "CHANNEL_DELETE", channel_delete(THIRD));
        root.read_with(app, |root, _| {
            assert!(!root.stores.favorites().is_favorite(THIRD));
        });
    });
}

/// RecentMentionsStore (module 849171 `H`): the mentions of a deleted channel leave the Mentions list.
#[test]
fn a_deleted_channel_leaves_the_mentions_list() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.fetched.insert(
                super::inbox::MENTIONS_KEY.to_owned(),
                json!([{"id": "920", "channel_id": THIRD.to_string()},
                    {"id": "921", "channel_id": SECOND.to_string()}]),
            );
        });
        gw(&root, app, "CHANNEL_DELETE", channel_delete(THIRD));
        root.read_with(app, |root, _| {
            let left = &root.fetched[super::inbox::MENTIONS_KEY];
            assert_eq!(left, &json!([{"id": "921", "channel_id": SECOND.to_string()}]));
        });
    });
}

/// SelectedGuildStore (module 967198 `m`) replaces the removed server's route with `/channels/@me` (976860 `bG`):
/// Back goes to where the account was before the server.
#[test]
fn a_removed_server_leaves_no_back_step_onto_it() {
    run(|app| {
        let (root, _queue) = root(app);
        root.update(app, |root, _| {
            root.select_home(Some(DM));
            root.select(GUILD, Some(GENERAL));
        });
        gw(&root, app, "GUILD_DELETE", json!({"id": GUILD.to_string()}));
        assert_eq!(place(&root, app), (None, None));
        root.update(app, |root, cx| root.go_back(cx));
        assert_eq!(place(&root, app), (None, Some(DM)));
    });
}

/// An outage (`GUILD_UNAVAILABLE`, module 919638) puts module 408593's "Unavailable" screen in place of the chat,
/// module 846930's placeholder in place of the channel list, and the unavailable badge on the server's icon
/// (771640 `hP`).
#[test]
fn an_outage_shows_the_unavailable_server() {
    run(|app| {
        let (root, _queue, cx) = windowed(app);
        root.update(cx, |root, cx| {
            root.ready = true;
            root.select(GUILD, Some(GENERAL));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("guild-unavailable").is_none());
        gw(
            &root,
            cx,
            "GUILD_DELETE",
            json!({"id": GUILD.to_string(), "unavailable": true}),
        );
        cx.run_until_parked();
        assert_eq!(
            root.read_with(cx, |root, _| (root.guild, root.channel)),
            (Some(GUILD), Some(GENERAL))
        );
        assert!(cx.debug_bounds("guild-unavailable").is_some());
        assert!(cx.debug_bounds("guild-unavailable-channels").is_some());
        assert!(cx.debug_bounds("guild-unavailable-badge").is_some());
        gw(
            &root,
            cx,
            "GUILD_CREATE",
            json!({"id": GUILD.to_string(), "properties": {"name": "server", "owner_id": OWNER.to_string()},
                "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
                "channels": [{"id": GENERAL.to_string(), "type": 0, "name": "c101", "position": 0}]}),
        );
        cx.run_until_parked();
        assert!(cx.debug_bounds("guild-unavailable").is_none());
    });
}
