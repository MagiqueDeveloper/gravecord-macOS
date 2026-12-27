//! Files of a command's options, given to the composer as it is drawn.
use super::super::window_tests::{press_key, run_on_big_stack, setup};
use super::super::{Builtin, Cmd, built_in, cmd_from_index_entry};
use super::*;
use crate::net::{Request, RequestQueue};
use gpui::{Entity, FileDropEvent, Pixels, Point, VisualTestContext, point, px};

/// A file of this test process with `name`, `size` bytes long.
fn file(name: &str, size: u64) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gravecord-command-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let known = std::fs::metadata(&path).is_ok_and(|meta| meta.len() == size);
    if !known {
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    }
    path
}

fn command(options: Value) -> Cmd {
    cmd_from_index_entry(
        &json!({
            "id": "801", "application_id": "701", "version": "1", "type": 1, "name": "merge",
            "description": "Merges files", "options": options,
        }),
        None,
        None,
    )
}

fn file_option(name: &str, required: bool) -> Value {
    json!({"type": 11, "name": name, "description": "A file", "required": required})
}

fn text_option(name: &str) -> Value {
    json!({"type": 3, "name": name, "description": "Text", "required": true})
}

fn open(root: &Entity<Root>, command: Cmd, cx: &mut VisualTestContext) {
    root.update_in(cx, |root, window, cx| {
        window.focus(
            &gpui::Focusable::focus_handle(root.composer.read(cx), cx),
            cx,
        );
        root.begin_command(command, "", cx);
    });
    cx.run_until_parked();
}

fn drop_at(position: Point<Pixels>, files: &[PathBuf], cx: &mut VisualTestContext) {
    let paths = ExternalPaths(files.iter().cloned().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.run_until_parked();
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
}

fn drop_on_card(card: &'static str, files: &[PathBuf], cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(card).expect("the card is drawn");
    drop_at(bounds.center(), files, cx);
}

fn give(root: &Entity<Root>, files: &[PathBuf], cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| root.attach_files(files.to_vec(), cx));
    cx.run_until_parked();
}

/// The files of the open command, as `(option, file name)`.
fn bound(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    root.read_with(cx, |root, _| {
        let pending = root.slash.pending.as_ref().expect("the command is open");
        pending
            .files
            .iter()
            .map(|(option, file)| (option.clone(), file.name.clone()))
            .collect()
    })
}

fn pair(option: &str, name: &str) -> (String, String) {
    (option.to_owned(), name.to_owned())
}

fn asked(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    root.read_with(cx, |root, _| {
        let pending = root.slash.pending.as_ref()?;
        current_option(&pending.cmd, &pending.filled).map(|opt| opt.name)
    })
}

fn notice(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    root.read_with(cx, |root, _| root.slash.notice.clone())
}

fn type_text(root: &Entity<Root>, text: &str, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.composer
            .update(cx, |composer, _| composer.set_text(text));
    });
}

/// The interactions of commands sent so far: the body, and the names of the files that go up first.
fn sent(rx: &mut RequestQueue) -> Vec<(Value, Vec<String>)> {
    let mut out = Vec::new();
    while let Some(request) = rx.try_recv() {
        match request {
            Request::CommandWithFiles { body, files, .. } => {
                out.push((body, files.into_iter().map(|file| file.name).collect()));
            }
            Request::Rest {
                route,
                body: Some(body),
                ..
            } if route == "/interactions" && body["type"] == 2 => out.push((body, Vec::new())),
            _ => {}
        }
    }
    out
}

const REQUIRED_TEXT: &str = "This option is required. Specify a value.";

#[test]
fn a_required_file_blocks_sending_and_the_keyboard_gets_past_it() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        let options = json!([
            file_option("first", true),
            text_option("note"),
            file_option("second", false),
        ]);
        open(&root, command(options), cx);
        assert!(cx.debug_bounds("slash-file-0").is_some());
        assert!(
            cx.debug_bounds("slash-file-1").is_none(),
            "an optional file has no card before it is asked for"
        );

        press_key(&root, "enter", cx);
        assert_eq!(notice(&root, cx).as_deref(), Some(REQUIRED_TEXT));
        assert_eq!(asked(&root, cx).as_deref(), Some("first"));

        press_key(&root, "tab", cx);
        assert_eq!(asked(&root, cx).as_deref(), Some("note"));
        assert_eq!(notice(&root, cx), None);
        type_text(&root, "hi", cx);
        press_key(&root, "enter", cx);
        assert_eq!(notice(&root, cx).as_deref(), Some(REQUIRED_TEXT));
        assert_eq!(asked(&root, cx).as_deref(), Some("first"));
        assert!(sent(&mut rx).is_empty());

        // The file may also come after the option was passed.
        press_key(&root, "tab", cx);
        assert_eq!(asked(&root, cx).as_deref(), Some("second"));
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        assert_eq!(bound(&root, cx), [pair("first", "a.txt")]);
        press_key(&root, "enter", cx);
        let sent = sent(&mut rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, ["a.txt"]);
        assert_eq!(
            sent[0].0["data"]["options"],
            json!([
                {"type": 11, "name": "first", "value": 0},
                {"type": 3, "name": "note", "value": "hi"},
            ])
        );
        root.read_with(cx, |root, _| {
            assert!(root.slash.pending.is_none());
            assert!(root.pending_files.is_empty());
        });
    });
}

#[test]
fn tab_after_the_last_option_comes_back_to_a_passed_file() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        press_key(&root, "tab", cx);
        assert_eq!(asked(&root, cx), None);
        press_key(&root, "tab", cx);
        assert_eq!(asked(&root, cx).as_deref(), Some("only"));
        press_key(&root, "tab", cx);
        press_key(&root, "enter", cx);
        assert_eq!(asked(&root, cx).as_deref(), Some("only"));
        assert_eq!(notice(&root, cx).as_deref(), Some(REQUIRED_TEXT));
        assert!(sent(&mut rx).is_empty());
    });
}

#[test]
fn an_optional_file_can_be_left_out() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("extra", false)])), cx);
        assert!(cx.debug_bounds("slash-file-0").is_some());
        press_key(&root, "enter", cx);
        let sent = sent(&mut rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0["data"]["options"], json!([]));
        assert_eq!(sent[0].0["data"]["attachments"], json!([]));
    });
}

#[test]
fn values_follow_the_order_of_the_options_not_of_the_drops() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        let options = json!([file_option("first", true), file_option("second", true)]);
        open(&root, command(options), cx);
        // One card takes one file of a drop.
        drop_on_card("slash-file-1", &[file("b.txt", 3), file("c.txt", 3)], cx);
        assert_eq!(bound(&root, cx), [pair("second", "b.txt")]);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        press_key(&root, "enter", cx);
        let sent = sent(&mut rx);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, ["a.txt", "b.txt"]);
        assert_eq!(
            sent[0].0["data"]["options"],
            json!([
                {"type": 11, "name": "first", "value": 0},
                {"type": 11, "name": "second", "value": 1},
            ])
        );
    });
}

#[test]
fn given_files_fill_the_free_options_one_at_a_time() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        let options = json!([file_option("first", true), file_option("second", false)]);
        open(&root, command(options), cx);
        give(&root, &[file("a.txt", 3), file("b.txt", 3)], cx);
        assert_eq!(bound(&root, cx), [pair("first", "a.txt")]);
        give(&root, &[file("b.txt", 3)], cx);
        let both = [pair("first", "a.txt"), pair("second", "b.txt")];
        assert_eq!(bound(&root, cx), both);
        // No option is free: the file goes nowhere, not to a message either.
        give(&root, &[file("c.txt", 3)], cx);
        assert_eq!(bound(&root, cx), both);
        root.read_with(cx, |root, _| assert!(root.pending_files.is_empty()));
    });
}

#[test]
fn a_removed_file_frees_its_card_and_a_late_pick_replaces_the_file() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        assert!(cx.debug_bounds("slash-file-0").is_none());
        assert!(
            cx.debug_bounds("upload-modify-0").is_none(),
            "an option's file only offers its removal"
        );
        let remove = cx
            .debug_bounds("upload-remove-0")
            .expect("the file has a card");
        cx.simulate_click(remove.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(bound(&root, cx).is_empty());
        assert!(cx.debug_bounds("slash-file-0").is_some());
        press_key(&root, "enter", cx);
        assert_eq!(notice(&root, cx).as_deref(), Some(REQUIRED_TEXT));
        assert!(sent(&mut rx).is_empty());

        let answer = pick(&root, "only", cx);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        answer.send(Ok(Some(vec![file("b.txt", 3)]))).unwrap();
        cx.run_until_parked();
        assert_eq!(bound(&root, cx), [pair("only", "b.txt")]);
    });
}

type Answer = tokio::sync::oneshot::Sender<anyhow::Result<Option<Vec<PathBuf>>>>;

/// Opens the dialog of `option`'s card; the test answers it.
fn pick(root: &Entity<Root>, option: &str, cx: &mut VisualTestContext) -> Answer {
    let mut answer = None;
    root.update(cx, |root, cx| {
        root.pick_command_file_with(
            option,
            |options, _, _| {
                assert!(options.files && !options.multiple);
                let (tx, rx) = tokio::sync::oneshot::channel();
                answer = Some(tx);
                rx
            },
            cx,
        );
    });
    answer.expect("the dialog opened")
}

#[test]
fn a_picked_file_is_for_the_command_the_dialog_was_opened_from() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        let one = || command(json!([file_option("only", true)]));
        open(&root, one(), cx);
        let answer = pick(&root, "only", cx);
        answer.send(Ok(Some(vec![file("a.txt", 3)]))).unwrap();
        cx.run_until_parked();
        assert_eq!(bound(&root, cx), [pair("only", "a.txt")]);

        // The same command, opened again while the dialog of the first one is on screen.
        open(&root, one(), cx);
        assert!(bound(&root, cx).is_empty());
        let answer = pick(&root, "only", cx);
        press_key(&root, "escape", cx);
        open(&root, one(), cx);
        answer.send(Ok(Some(vec![file("a.txt", 3)]))).unwrap();
        cx.run_until_parked();
        assert!(bound(&root, cx).is_empty());
        root.read_with(cx, |root, _| assert!(root.pending_files.is_empty()));
    });
}

#[test]
fn a_dropped_file_of_another_type_is_refused() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        let mut option = file_option("picture", true);
        option["file_types"] = json!(["video", ".pdf"]);
        open(&root, command(json!([option])), cx);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        assert!(bound(&root, cx).is_empty());
        root.update(cx, |root, _| {
            let Some(UploadError::Plain { title, help }) = root.upload_error.take() else {
                panic!("no dialog");
            };
            assert_eq!(title, "Invalid file type");
            assert_eq!(help, "File must be video or .pdf.");
        });
        cx.run_until_parked();
        drop_on_card("slash-file-0", &[file("a.PDF", 3)], cx);
        assert_eq!(bound(&root, cx), [pair("picture", "a.PDF")]);
    });
}

#[test]
fn a_drop_beside_the_cards_does_nothing() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        let card = cx.debug_bounds("slash-file-0").unwrap();
        drop_at(
            point(card.center().x, card.top() - px(250.)),
            &[file("a.txt", 3)],
            cx,
        );
        assert!(bound(&root, cx).is_empty());
        root.read_with(cx, |root, _| assert!(root.pending_files.is_empty()));
    });
}

#[test]
fn a_command_takes_the_place_of_the_messages_files_and_leaves_none_behind() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        give(&root, &[file("message.txt", 3)], cx);
        root.read_with(cx, |root, _| assert_eq!(root.pending_files.len(), 1));
        let one = || command(json!([file_option("only", true)]));
        open(&root, one(), cx);
        assert!(bound(&root, cx).is_empty());
        root.read_with(cx, |root, _| assert!(root.pending_files.is_empty()));

        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        press_key(&root, "escape", cx);
        root.read_with(cx, |root, _| {
            assert!(root.slash.pending.is_none());
            assert!(root.pending_files.is_empty());
        });
        open(&root, one(), cx);
        assert!(bound(&root, cx).is_empty());

        // Backspace takes the file back first, then the command.
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        press_key(&root, "backspace", cx);
        assert!(bound(&root, cx).is_empty());
        root.read_with(cx, |root, cx| assert_eq!(root.composer.read(cx).text(), ""));
        press_key(&root, "backspace", cx);
        root.read_with(cx, |root, _| assert!(root.slash.pending.is_none()));
        assert!(sent(&mut rx).is_empty());
    });
}

#[test]
fn a_plugins_command_keeps_the_messages_files() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        give(&root, &[file("message.txt", 3)], cx);
        let image = Opt::new("image", ATTACHMENT, "Image", false);
        open(
            &root,
            built_in(-900, "petpet", Builtin::Plugin(0), "Pets", vec![image]),
            cx,
        );
        give(&root, &[file("a.txt", 3)], cx);
        assert!(bound(&root, cx).is_empty());
        root.read_with(cx, |root, _| assert_eq!(root.pending_files.len(), 2));
    });
}

#[test]
fn another_channel_ends_the_command_and_its_files() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        root.update(cx, |root, cx| {
            root.channel = Some(201);
            cx.notify();
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.slash.pending.is_none());
            assert!(root.pending_files.is_empty());
        });
        assert!(sent(&mut rx).is_empty());
    });
}

/// The error on the waiting message of the one command sent.
fn failure(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    root.read_with(cx, |root, _| {
        assert_eq!(root.interaction_ui.locals.len(), 1);
        let local = root.interaction_ui.locals.values().next().unwrap();
        local.failed.clone().flatten()
    })
}

#[test]
fn a_file_over_the_limit_fails_the_command_without_an_upload() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        drop_on_card("slash-file-0", &[file("big.txt", (20 << 20) + 1)], cx);
        press_key(&root, "enter", cx);
        assert!(sent(&mut rx).is_empty());
        assert_eq!(
            failure(&root, cx).as_deref(),
            Some("Max file size is 20 MB please.")
        );
    });
}

#[test]
fn a_failed_upload_fails_the_waiting_command() {
    run_on_big_stack(|cx| {
        let (root, mut rx, cx) = setup(cx);
        open(&root, command(json!([file_option("only", true)])), cx);
        drop_on_card("slash-file-0", &[file("a.txt", 3)], cx);
        press_key(&root, "enter", cx);
        assert_eq!(failure(&root, cx), None);
        let sent = sent(&mut rx);
        let nonce = sent[0].0["nonce"].as_str().unwrap().to_owned();
        root.update(cx, |root, cx| {
            let body = json!({"ok": false, "status": 0, "upload": 1, "body": null});
            root.interaction_answered(&nonce, &body, cx);
        });
        assert_eq!(
            failure(&root, cx).as_deref(),
            Some("1 File Uploading Failed")
        );
    });
}

#[test]
fn an_option_goes_by_its_localized_name_on_its_card() {
    let mut option = file_option("file", true);
    option["name_localized"] = json!("dosya");
    let options = command(json!([option, file_option("other", true)])).options;
    assert_eq!(options[0].name, "file");
    assert_eq!(options[0].display_name(), "dosya");
    assert_eq!(options[1].display_name(), "other");
}

#[test]
fn text_after_the_name_goes_past_the_file_options() {
    run_on_big_stack(|cx| {
        let (root, _rx, cx) = setup(cx);
        let options = json!([file_option("first", true), text_option("note")]);
        root.update(cx, |root, cx| {
            root.begin_command(command(options), "hi", cx)
        });
        cx.run_until_parked();
        assert_eq!(asked(&root, cx).as_deref(), Some("note"));
        root.read_with(cx, |root, cx| {
            assert_eq!(root.composer.read(cx).text(), "hi")
        });
    });
}
