//! The files of a form, picked and dropped in the drawn dialog.
use super::super::jump::first_page_tests::{root, with_window};
use super::super::upload_error::UploadError;
use super::*;
use crate::net::RequestQueue;
use gpui::{ExternalPaths, FileDropEvent, Modifiers, VisualTestContext};
use std::path::PathBuf;

const CHANNEL: u64 = 3;

/// A file of this test process with `name`, `size` bytes long.
fn file(name: &str, size: u64) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gravecord-form-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    if !std::fs::metadata(&path).is_ok_and(|meta| meta.len() == size) {
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    }
    path
}

fn field(name: &str, required: bool, min: u64, max: u64, types: &[&str]) -> Value {
    json!({"type": 18, "label": name, "component": {"type": 19, "custom_id": name,
        "required": required, "min_values": min, "max_values": max, "file_types": types}})
}

fn open(root: &Entity<Root>, components: Value, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        let data = json!({
            "id": "7", "nonce": "asked", "channel_id": CHANNEL.to_string(), "custom_id": "form",
            "title": "Form", "application": {"id": "9", "name": "Helper"}, "components": components,
        });
        root.stores.dispatch("INTERACTION_MODAL_CREATE", &data);
        root.interaction_dispatched("INTERACTION_MODAL_CREATE", &data, cx);
    });
    cx.run_until_parked();
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn drop_on(selector: &'static str, files: &[PathBuf], cx: &mut VisualTestContext) {
    let position = cx.debug_bounds(selector).expect(selector).center();
    let paths = ExternalPaths(files.iter().cloned().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.run_until_parked();
    cx.simulate_event(FileDropEvent::Submit { position });
    cx.run_until_parked();
}

/// What the form sent: the body, and the names of the files that go up before it.
fn sent(queue: &mut RequestQueue) -> Vec<(Value, Vec<String>)> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::CommandWithFiles {
                channel,
                body,
                files,
                ..
            } => {
                assert_eq!(channel, CHANNEL);
                Some((body, files.into_iter().map(|file| file.name).collect()))
            }
            Request::Rest {
                route,
                body: Some(body),
                ..
            } if route == "/interactions" => Some((body, Vec::new())),
            _ => None,
        })
        .collect()
}

fn answers(body: &Value) -> Vec<Value> {
    let labels = body["data"]["components"].as_array().unwrap();
    labels
        .iter()
        .map(|label| label["component"].clone())
        .collect()
}

fn error(root: &Entity<Root>, id: &str, cx: &mut VisualTestContext) -> Option<String> {
    root.read_with(cx, |root, _| {
        let form = root.interaction_ui.form.as_ref().expect("the form is open");
        form.errors.get(id).cloned()
    })
}

/// The dialog of a refused batch, which is closed again.
fn refusal(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    let refused = root.update(cx, |root, cx| {
        cx.notify();
        root.upload_error.take()
    });
    cx.run_until_parked();
    refused.map(|error| match error {
        UploadError::Plain { title, help } => format!("{title}: {help}"),
        UploadError::Upsell { max } => format!("over {max}"),
    })
}

fn count(root: &Entity<Root>, cx: &mut VisualTestContext) -> usize {
    root.update(cx, |root, _| root.form_files_mut().count())
}

fn state(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<ModalState> {
    root.read_with(cx, |root, _| root.submit_state())
}

#[test]
fn dropped_files_go_up_with_the_form_and_the_fields_name_their_places() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(
            &root,
            json!([
                field("first", true, 1, 3, &[]),
                field("second", false, 1, 3, &[]),
                field("third", false, 1, 1, &[])
            ]),
            cx,
        );
        drop_on("modal-files-0,0", &[file("a.txt", 3)], cx);
        drop_on("modal-files-1,0", &[file("b.txt", 3), file("c.txt", 3)], cx);
        drop_on("modal-files-0,0", &[file("d.txt", 3)], cx);
        click("interaction-modal-submit", cx);
        let sent = sent(&mut queue);
        assert_eq!(sent.len(), 1);
        let (body, files) = &sent[0];
        assert_eq!(files, &["a.txt", "b.txt", "c.txt", "d.txt"]);
        assert_eq!(
            answers(body),
            [
                json!({"type": 19, "custom_id": "first", "values": [0, 3]}),
                json!({"type": 19, "custom_id": "second", "values": [1, 2]}),
                json!({"type": 19, "custom_id": "third", "values": null}),
            ]
        );
    });
}

#[test]
fn a_form_whose_files_were_taken_back_posts_none() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([field("one", false, 1, 1, &[])]), cx);
        drop_on("modal-files-0,0", &[file("a.txt", 3)], cx);
        assert_eq!(count(&root, cx), 1);
        // The one file of a field that takes one stands in the place of the box.
        assert!(cx.debug_bounds("modal-files-0,0").is_none());
        click("modal-file-remove-0,0-0", cx);
        assert_eq!(count(&root, cx), 0);
        assert!(cx.debug_bounds("modal-files-0,0").is_some());
        click("interaction-modal-submit", cx);
        let (body, files) = sent(&mut queue).remove(0);
        assert!(files.is_empty());
        assert_eq!(
            answers(&body),
            [json!({"type": 19, "custom_id": "one", "values": []})]
        );
        assert!(body["data"].get("attachments").is_none());
    });
}

#[test]
fn a_batch_that_does_not_fit_is_refused_whole() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open(&root, json!([field("two", true, 1, 2, &["image", ".pdf"])]), cx);
        let (one, two) = (file("one.pdf", 3), file("two.pdf", 3));
        // Too many comes first, then the size, then the type.
        let huge = file("huge.txt", 21 * 1024 * 1024);
        drop_on("modal-files-0,0", &[one.clone(), two.clone(), huge.clone()], cx);
        assert_eq!(
            refusal(&root, cx).as_deref(),
            Some("Too many uploads!: You can upload up to 2 files.")
        );
        drop_on("modal-files-0,0", &[one.clone(), huge], cx);
        assert_eq!(refusal(&root, cx), Some(format!("over {}", 20 * 1024 * 1024)));
        drop_on("modal-files-0,0", &[one.clone(), file("note.txt", 3)], cx);
        assert_eq!(
            refusal(&root, cx).as_deref(),
            Some("Invalid file type: File must be image or .pdf.")
        );
        assert_eq!(count(&root, cx), 0);
        drop_on("modal-files-0,0", &[one.clone(), two], cx);
        assert_eq!(refusal(&root, cx), None);
        assert_eq!(count(&root, cx), 2);
        drop_on("modal-files-0,0", &[one], cx);
        assert!(refusal(&root, cx).is_some_and(|text| text.starts_with("Too many uploads!")));
        assert_eq!(count(&root, cx), 2);
    });
}

#[test]
fn a_field_says_how_many_files_it_needs() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(
            &root,
            json!([field("some", true, 2, 3, &[]), field("more", false, 2, 3, &[])]),
            cx,
        );
        click("interaction-modal-submit", cx);
        assert!(sent(&mut queue).is_empty());
        assert_eq!(error(&root, "0,0", cx).as_deref(), Some(REQUIRED));
        // Not required: no file at all is fine.
        assert_eq!(error(&root, "1,0", cx), None);
        for id in ["modal-files-0,0", "modal-files-1,0"] {
            drop_on(id, &[file("a.txt", 3)], cx);
        }
        for id in ["0,0", "1,0"] {
            assert_eq!(
                error(&root, id, cx).as_deref(),
                Some("You need to upload at least 2 files.")
            );
        }
        for id in ["modal-files-0,0", "modal-files-1,0"] {
            drop_on(id, &[file("b.txt", 3)], cx);
        }
        assert_eq!(error(&root, "0,0", cx), None);
        click("interaction-modal-submit", cx);
        assert_eq!(sent(&mut queue).len(), 1);
    });
}

#[test]
fn browse_asks_for_the_files_the_field_takes() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open(
            &root,
            json!([
                field("one", true, 1, 1, &[".pdf"]),
                field("many", true, 1, 3, &[])
            ]),
            cx,
        );
        assert!(cx.debug_bounds("modal-browse-0,0").is_some());
        let mut answer = None;
        for (id, multiple) in [("0,0", false), ("1,0", true)] {
            root.update(cx, |root, cx| {
                root.pick_form_files_with(
                    id,
                    |options, filters, _| {
                        assert_eq!(options.multiple, multiple);
                        assert!(options.files && !options.directories);
                        assert_eq!(filters.iter().any(|(_, spec)| spec == "*.pdf"), !multiple);
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        answer = Some(tx);
                        rx
                    },
                    cx,
                );
            });
        }
        let picked = vec![file("a.txt", 3), file("b.txt", 3)];
        let _ = answer.take().unwrap().send(Ok(Some(picked.clone())));
        cx.run_until_parked();
        assert_eq!(count(&root, cx), 2);

        // The answer of a dialog that outlived its form goes nowhere.
        root.update(cx, |root, cx| {
            root.pick_form_files_with(
                "1,0",
                |_, _, _| {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    answer = Some(tx);
                    rx
                },
                cx,
            );
            root.close_interaction_modal();
        });
        let _ = answer.take().unwrap().send(Ok(Some(picked)));
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert!(root.interaction_ui.form.is_none()));
    });
}

/// The answer of the net side to the submit in flight.
fn answer(root: &Entity<Root>, body: Value, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        let nonce = root.interaction_ui.form.as_ref().unwrap().nonce.clone();
        root.interaction_answered(&nonce.unwrap(), &body, cx);
    });
    cx.run_until_parked();
}

fn wait(seconds: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    cx.run_until_parked();
}

#[test]
fn the_form_waits_for_its_files_and_a_failed_upload_ends_it() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([field("one", true, 1, 1, &[])]), cx);
        drop_on("modal-files-0,0", &[file("a.txt", 3)], cx);
        click("interaction-modal-submit", cx);
        assert_eq!(sent(&mut queue).len(), 1);
        wait(60, cx);
        assert_eq!(state(&root, cx), Some(ModalState::InFlight));
        answer(&root, json!({"ok": false, "status": 0, "upload": 1}), cx);
        assert_eq!(state(&root, cx), Some(ModalState::Errored));

        // The file is still there for another try, which has ten seconds once the form is posted.
        click("interaction-modal-submit", cx);
        assert_eq!(sent(&mut queue)[0].1, ["a.txt"]);
        wait(30, cx);
        answer(&root, json!({"ok": true, "status": 204}), cx);
        wait(9, cx);
        assert_eq!(state(&root, cx), Some(ModalState::InFlight));
        wait(2, cx);
        assert_eq!(state(&root, cx), Some(ModalState::Errored));

        // Two minutes is the most the files get.
        click("interaction-modal-submit", cx);
        wait(119, cx);
        assert_eq!(state(&root, cx), Some(ModalState::InFlight));
        wait(2, cx);
        assert_eq!(state(&root, cx), Some(ModalState::Errored));
    });
}
