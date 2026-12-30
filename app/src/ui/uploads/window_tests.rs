//! Click the rendered upload card.
use super::{Pending, Root};
use crate::net::request_channel;
use gpui::{
    Entity, Image, ImageFormat, IntoElement, Render, TestAppContext, Window, div, point,
    prelude::*, px,
};
use std::sync::Arc;

struct Host(Entity<Root>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let card = self.0.update(cx, |root, cx| {
            let pending = root.pending_files.remove(0);
            let card = root.upload_card(0, &pending, None, cx);
            root.pending_files.insert(0, pending);
            card
        });
        div().size_full().flex().p(px(40.)).child(card)
    }
}

fn window_test(test: fn(&mut TestAppContext)) {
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

#[test]
fn the_action_bar_does_not_open_the_picture_under_it() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, _| {
            root.pending_files.push(Pending {
                path: "cat.png".into(),
                name: "cat.png".into(),
                kind: "image",
                preview: Some(Arc::new(Image::from_bytes(ImageFormat::Png, vec![]))),
                picture: Some((400, 400)),
                blurred: Default::default(),
                description: None,
                anonymise: None,
                thumbnail: false,
            });
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.run_until_parked();

        let spoiler = cx.debug_bounds("upload-spoiler-0").expect("no spoiler button");
        cx.simulate_click(spoiler.center(), Default::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.pending_files[0].name, "SPOILER_cat.png");
            assert!(root.lightbox.is_none(), "the picture opened as well");
        });

        // The picture itself still opens.
        cx.simulate_click(
            spoiler.center() + point(px(-60.), px(90.)),
            Default::default(),
        );
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert!(root.lightbox.is_some()));
    });
}

fn seed_upload_permission_stores(root: &mut Root) {
    use dc_state::permissions::{
        ATTACH_FILES, SEND_MESSAGES, SEND_MESSAGES_IN_THREADS, VIEW_CHANNEL,
    };
    let send_only = (VIEW_CHANNEL | SEND_MESSAGES).to_string();
    let send_and_attach = (VIEW_CHANNEL | SEND_MESSAGES | ATTACH_FILES).to_string();
    let attach_only = (VIEW_CHANNEL | ATTACH_FILES).to_string();
    let thread_attach_no_send = (VIEW_CHANNEL | SEND_MESSAGES_IN_THREADS | ATTACH_FILES).to_string();
    let thread_no_attach = (VIEW_CHANNEL | SEND_MESSAGES_IN_THREADS).to_string();
    root.stores.dispatch(
        "READY",
        &serde_json::json!({
            "user": {"id": "1", "username": "me"},
            "users": [
                {"id": "20", "username": "friend"},
                {"id": "21", "username": "blocked"},
                {"id": "22", "username": "discord", "system": true}
            ],
            "relationships": [
                {"id": "21", "type": 2, "user_id": "21"}
            ],
            "private_channels": [
                {"id": "500", "type": 1, "recipient_ids": ["20"]},
                {"id": "501", "type": 3, "name": "group", "recipient_ids": ["20"]},
                {"id": "502", "type": 1, "recipient_ids": ["21"]},
                {"id": "503", "type": 1, "recipient_ids": ["22"]}
            ],
            "guilds": [{
                "id": "100",
                "properties": {"name": "guild", "owner_id": "999"},
                "roles": [
                    {"id": "100", "name": "@everyone", "permissions": send_and_attach}
                ],
                "channels": [
                    {"id": "101", "type": 0, "name": "general", "permission_overwrites": []},
                    {"id": "102", "type": 0, "name": "no-attach", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": "0", "deny": ATTACH_FILES.to_string()}
                    ]},
                    {"id": "103", "type": 0, "name": "no-send", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": attach_only, "deny": SEND_MESSAGES.to_string()}
                    ]},
                    {"id": "104", "type": 0, "name": "thread-parent-ok", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": thread_attach_no_send, "deny": SEND_MESSAGES.to_string()}
                    ]},
                    {"id": "105", "type": 0, "name": "thread-parent-no-attach", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": thread_no_attach, "deny": (SEND_MESSAGES | ATTACH_FILES).to_string()}
                    ]},
                    {"id": "106", "type": 15, "name": "forum", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": thread_attach_no_send, "deny": "0"}
                    ]},
                    {"id": "107", "type": 2, "name": "voice", "permission_overwrites": [
                        {"id": "100", "type": 0, "allow": send_only, "deny": ATTACH_FILES.to_string()}
                    ]}
                ],
                "threads": [
                    {"id": "201", "type": 11, "parent_id": "104", "name": "open-thread", "thread_metadata": {"archived": false, "locked": false}},
                    {"id": "202", "type": 11, "parent_id": "105", "name": "no-attach-thread", "thread_metadata": {"archived": false, "locked": false}},
                    {"id": "203", "type": 11, "parent_id": "104", "name": "locked-thread", "thread_metadata": {"archived": false, "locked": true}},
                    {"id": "204", "type": 11, "parent_id": "106", "name": "forum-post", "thread_metadata": {"archived": false, "locked": false}}
                ],
                "members": [{"user": {"id": "1", "username": "me"}, "roles": []}]
            }]
        }),
    );
}

#[test]
fn pick_files_guards_attach_files_and_preserves_valid_contexts() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            seed_upload_permission_stores(root);
            let open_calls = std::cell::Cell::new(0usize);
            let try_pick = |root: &mut Root, cx: &mut gpui::Context<Root>| -> bool {
                root.pick_files_with(
                    |_, _, _| {
                        open_calls.set(open_calls.get() + 1);
                        let (_tx, rx) = tokio::sync::oneshot::channel();
                        rx
                    },
                    cx,
                )
            };

            // No channel selected: blocked.
            root.guild = None;
            root.channel = None;
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Channel without ATTACH_FILES: blocked before native dialog.
            root.select(100, Some(102));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Channel with ATTACH_FILES but without SEND_MESSAGES: blocked.
            root.select(100, Some(103));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Voice channel without ATTACH_FILES: blocked.
            root.select(100, Some(107));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Thread whose parent denies ATTACH_FILES: blocked.
            root.select(100, Some(202));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Locked thread without MANAGE_THREADS: blocked.
            root.select(100, Some(203));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Forum channel index itself has no chat composer: blocked.
            root.select(100, Some(106));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));

            // Blocked DM and system DM: blocked.
            root.select_home(Some(502));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));
            root.select_home(Some(503));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));
            assert_eq!(open_calls.get(), 0, "native dialog opened on disallowed context");

            // Valid guild text channel with SEND_MESSAGES | ATTACH_FILES: allowed.
            root.select(100, Some(101));
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 1);

            // Settings layer open: blocked even in an allowed channel.
            root.open_settings(cx);
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));
            assert_eq!(open_calls.get(), 1);
            root.settings = None;

            // Active slash command with ATTACHMENT option: upload_area_allowed is false,
            // but pick_files still works when the channel allows ATTACH_FILES.
            root.slash.pending = Some(crate::ui::slash::Pending {
                cmd: crate::ui::slash::Cmd {
                    id: "1".into(),
                    name: "upload".into(),
                    description: String::new(),
                    app_id: "9".into(),
                    app_name: "Bot".into(),
                    app_description: String::new(),
                    icon: None,
                    built_in: None,
                    options: vec![crate::ui::slash::Opt::new(
                        "file",
                        crate::ui::slash::ATTACHMENT,
                        "file",
                        true,
                    )],
                    raw: serde_json::Value::Null,
                },
                filled: Vec::new(),
                order: vec!["file".into()],
                invalid: std::collections::HashMap::new(),
                drafts: std::collections::HashMap::new(),
                trailing_text: String::new(),
                focused: Some("file".into()),
                selected: 0,
                navigated: false,
                channel: root.channel,
                serial: 0,
                files: Vec::new(),
                opened_files: Vec::new(),
            });
            assert!(!root.upload_area_allowed());
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 2);
            // Without ATTACH_FILES the menu's upload stays blocked with a command open.
            root.select(100, Some(102));
            assert!(!root.can_pick_files());
            assert!(!try_pick(root, cx));
            assert_eq!(open_calls.get(), 2);
            root.slash.pending = None;

            // Thread with SEND_MESSAGES_IN_THREADS | ATTACH_FILES (even without parent SEND_MESSAGES): allowed.
            root.select(100, Some(201));
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 3);

            // Forum post thread under a forum with SEND_MESSAGES_IN_THREADS | ATTACH_FILES: allowed.
            root.select(100, Some(204));
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 4);

            // Regular 1:1 DM and group DM: allowed.
            root.select_home(Some(500));
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 5);
            root.select_home(Some(501));
            assert!(root.can_pick_files());
            assert!(try_pick(root, cx));
            assert_eq!(open_calls.get(), 6);
        });
    });
}

#[test]
fn pick_files_rechecks_permissions_on_completion_for_active_and_inactive_channels() {
    window_test(|app| {
        let temp = std::env::temp_dir().join(format!(
            "gravecord-w73-recheck-{}.txt",
            std::process::id()
        ));
        std::fs::write(&temp, b"hello").unwrap();

        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));

        // 1. Active channel loses ATTACH_FILES before the native dialog returns.
        let tx = root.update(app, |root, cx| {
            seed_upload_permission_stores(root);
            root.select(100, Some(101));
            let mut slot = None;
            let opened = root.pick_files_with(
                |_, _, _| {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    slot = Some(tx);
                    rx
                },
                cx,
            );
            assert!(opened);
            root.stores.dispatch(
                "CHANNEL_UPDATE",
                &serde_json::json!({
                    "id": "101",
                    "guild_id": "100",
                    "type": 0,
                    "name": "general",
                    "permission_overwrites": [{
                        "id": "100",
                        "type": 0,
                        "allow": "0",
                        "deny": dc_state::permissions::ATTACH_FILES.to_string()
                    }]
                }),
            );
            slot.unwrap()
        });
        let _ = tx.send(Ok(Some(vec![temp.clone()])));
        app.run_until_parked();
        root.read_with(app, |root, _| {
            assert!(
                root.pending_files.is_empty(),
                "revoked active channel must not attach files"
            );
        });

        // 2. User switches away while dialog is open, and original channel loses ATTACH_FILES.
        let tx = root.update(app, |root, cx| {
            root.stores.dispatch(
                "CHANNEL_UPDATE",
                &serde_json::json!({
                    "id": "101",
                    "guild_id": "100",
                    "type": 0,
                    "name": "general",
                    "permission_overwrites": []
                }),
            );
            root.select(100, Some(101));
            let mut slot = None;
            assert!(root.pick_files_with(
                |_, _, _| {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    slot = Some(tx);
                    rx
                },
                cx,
            ));
            root.select_home(Some(500));
            root.stores.dispatch(
                "GUILD_ROLE_UPDATE",
                &serde_json::json!({
                    "guild_id": "100",
                    "role": {
                        "id": "100",
                        "name": "@everyone",
                        "permissions": (dc_state::permissions::VIEW_CHANNEL | dc_state::permissions::SEND_MESSAGES).to_string()
                    }
                }),
            );
            slot.unwrap()
        });
        let _ = tx.send(Ok(Some(vec![temp.clone()])));
        app.run_until_parked();
        root.read_with(app, |root, _| {
            assert!(root.pending_files.is_empty());
            assert!(
                root.composer_draft.pending_files_for(101).is_empty(),
                "revoked inactive channel must not attach files"
            );
        });

        // 3. Control: when ATTACH_FILES remains granted, both active and inactive completions attach.
        let tx = root.update(app, |root, cx| {
            root.stores.dispatch(
                "GUILD_ROLE_UPDATE",
                &serde_json::json!({
                    "guild_id": "100",
                    "role": {
                        "id": "100",
                        "name": "@everyone",
                        "permissions": (dc_state::permissions::VIEW_CHANNEL | dc_state::permissions::SEND_MESSAGES | dc_state::permissions::ATTACH_FILES).to_string()
                    }
                }),
            );
            root.select(100, Some(101));
            let mut slot = None;
            assert!(root.pick_files_with(
                |_, _, _| {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    slot = Some(tx);
                    rx
                },
                cx,
            ));
            slot.unwrap()
        });
        let _ = tx.send(Ok(Some(vec![temp.clone()])));
        app.run_until_parked();
        root.read_with(app, |root, _| {
            assert_eq!(root.pending_files.len(), 1);
        });

        const SIDE: Option<crate::ui::thread_side::SideKind> =
            Some(crate::ui::thread_side::SideKind::Thread);
        // 4. Side thread panel: guarded before dialog and rechecked when locked before completion.
        let tx = root.update(app, |root, cx| {
            root.pending_files.clear();
            root.select(100, Some(105));
            root.open_thread_side(202, cx);
            let mut open_calls = 0usize;
            let picked = root.in_view(SIDE, |root| {
                root.pick_files_with(
                    |_, _, _| {
                        open_calls += 1;
                        let (_tx, rx) = tokio::sync::oneshot::channel();
                        rx
                    },
                    cx,
                )
            });
            assert_eq!(picked, Some(false));
            assert_eq!(open_calls, 0);

            root.select(100, Some(104));
            root.open_thread_side(201, cx);
            let mut slot = None;
            let picked = root.in_view(SIDE, |root| {
                root.pick_files_with(
                    |_, _, _| {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        slot = Some(tx);
                        rx
                    },
                    cx,
                )
            });
            assert_eq!(picked, Some(true));
            root.stores.dispatch(
                "THREAD_UPDATE",
                &serde_json::json!({
                    "id": "201",
                    "guild_id": "100",
                    "parent_id": "104",
                    "type": 11,
                    "name": "open-thread",
                    "thread_metadata": {"archived": false, "locked": true}
                }),
            );
            slot.unwrap()
        });
        let _ = tx.send(Ok(Some(vec![temp.clone()])));
        app.run_until_parked();
        root.read_with(app, |root, _| {
            assert!(
                root.thread_side
                    .as_ref()
                    .unwrap()
                    .draft
                    .pending_files
                    .is_empty(),
                "locked side thread must not attach files on completion"
            );
        });

        let _ = std::fs::remove_file(&temp);
    });
}
