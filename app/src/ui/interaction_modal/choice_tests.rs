//! The radio groups and checkboxes of a form, clicked and typed in the drawn dialog.
use super::super::jump::first_page_tests::{root, with_window};
use super::*;
use crate::net::RequestQueue;
use gpui::{KeyUpEvent, Keystroke, Modifiers, VisualTestContext};

const CHANNEL: u64 = 3;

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

fn options(values: &[&str]) -> Value {
    values
        .iter()
        .map(|value| json!({"label": value.to_uppercase(), "value": value}))
        .collect()
}

fn radio(required: bool) -> Value {
    json!({"type": 18, "label": "Size", "component": {
        "type": 21, "custom_id": "size", "required": required, "options": options(&["s", "m", "l"])}})
}

fn days(required: bool, min: u64, max: u64) -> Value {
    json!({"type": 18, "label": "Days", "component": {
        "type": 22, "custom_id": "days", "required": required, "min_values": min, "max_values": max,
        "options": options(&["mon", "wed", "fri"])}})
}

fn agree() -> Value {
    json!({"type": 18, "label": "I agree", "component": {"type": 23, "custom_id": "agree"}})
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The forms posted so far.
fn posted(queue: &mut RequestQueue) -> Vec<Value> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::Rest {
                route,
                body: Some(body),
                ..
            } if route == "/interactions" && body["type"] == 5 => Some(body),
            _ => None,
        })
        .collect()
}

fn answers(body: &Value) -> Vec<Value> {
    body["data"]["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| {
            assert_eq!(label["type"], 18);
            label["component"].clone()
        })
        .collect()
}

fn error(root: &Entity<Root>, id: &str, cx: &mut VisualTestContext) -> Option<String> {
    root.read_with(cx, |root, _| {
        let form = root.interaction_ui.form.as_ref().expect("the form is open");
        form.errors.get(id).cloned()
    })
}

#[test]
fn clicked_choices_are_submitted() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(
            &root,
            json!([radio(true), days(true, 1, 3), agree()]),
            cx,
        );
        click("modal-choice-0,0-1", cx);
        click("modal-choice-1,0-2", cx);
        click("modal-choice-1,0-0", cx);
        click("modal-choice-2,0-0", cx);
        assert!(posted(&mut queue).is_empty());
        click("interaction-modal-submit", cx);
        let bodies = posted(&mut queue);
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["data"]["custom_id"], "form");
        assert_eq!(
            answers(&bodies[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": "m"}),
                // The order they were ticked in.
                json!({"type": 22, "custom_id": "days", "values": ["fri", "mon"]}),
                json!({"type": 23, "custom_id": "agree", "value": true}),
            ]
        );
    });
}

#[test]
fn untouched_choices_are_submitted_empty() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(
            &root,
            json!([radio(false), days(false, 1, 3), agree()]),
            cx,
        );
        click("interaction-modal-submit", cx);
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": null}),
                json!({"type": 22, "custom_id": "days", "values": null}),
                json!({"type": 23, "custom_id": "agree", "value": false}),
            ]
        );
    });
}

#[test]
fn a_box_ticked_and_unticked_answers_with_an_empty_list() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([days(false, 1, 3), agree()]), cx);
        for _ in 0..2 {
            click("modal-choice-0,0-1", cx);
            click("modal-choice-1,0-0", cx);
        }
        click("interaction-modal-submit", cx);
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 22, "custom_id": "days", "values": []}),
                json!({"type": 23, "custom_id": "agree", "value": false}),
            ]
        );
    });
}

#[test]
fn the_payloads_defaults_are_chosen_and_validated() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        let mut form = json!([radio(true), days(false, 2, 3), agree()]);
        form[0]["component"]["options"][2]["default"] = json!(true);
        form[1]["component"]["options"][0]["default"] = json!(true);
        form[2]["component"]["default"] = json!(true);
        open(&root, form, cx);
        // One of at least two is ticked: the error is there before anything is touched.
        assert_eq!(
            error(&root, "1,0", cx).as_deref(),
            Some("Select at least 2")
        );
        click("modal-choice-1,0-1", cx);
        assert_eq!(error(&root, "1,0", cx), None);
        click("interaction-modal-submit", cx);
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": "l"}),
                json!({"type": 22, "custom_id": "days", "values": ["mon", "wed"]}),
                json!({"type": 23, "custom_id": "agree", "value": true}),
            ]
        );
    });
}

#[test]
fn required_choices_hold_the_form_back_until_they_are_made() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([radio(true), days(true, 2, 2)]), cx);
        click("interaction-modal-submit", cx);
        assert!(posted(&mut queue).is_empty());
        assert_eq!(error(&root, "0,0", cx).as_deref(), Some(REQUIRED));
        assert_eq!(error(&root, "1,0", cx).as_deref(), Some(REQUIRED));

        click("modal-choice-0,0-0", cx);
        assert_eq!(error(&root, "0,0", cx), None);
        click("modal-choice-1,0-0", cx);
        assert_eq!(
            error(&root, "1,0", cx).as_deref(),
            Some("Select at least 2")
        );
        click("modal-choice-1,0-1", cx);
        assert_eq!(error(&root, "1,0", cx), None);
        // Two of two are ticked: the third box is disabled.
        click("modal-choice-1,0-2", cx);
        click("interaction-modal-submit", cx);
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": "s"}),
                json!({"type": 22, "custom_id": "days", "values": ["mon", "wed"]}),
            ]
        );
    });
}

#[test]
fn only_an_optional_choice_can_be_cleared() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([radio(false), radio(true)]), cx);
        let shown = |cx: &mut VisualTestContext| {
            let bounds = cx.debug_bounds("modal-radio-clear-0,0").unwrap();
            f32::from(bounds.size.height)
        };
        assert_eq!(shown(cx), 0.);
        click("modal-choice-0,0-1", cx);
        click("modal-choice-1,0-1", cx);
        cx.executor().advance_clock(Duration::from_millis(300));
        // The row opens and shuts by the real clock.
        std::thread::sleep(Duration::from_millis(250));
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(shown(cx), 32.);
        assert!(cx.debug_bounds("modal-radio-clear-1,0").is_none());
        click("modal-radio-clear", cx);
        cx.executor().advance_clock(Duration::from_millis(300));
        // The row opens and shuts by the real clock.
        std::thread::sleep(Duration::from_millis(250));
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(shown(cx), 0.);
        assert!(root.update_in(cx, |root, window, cx| {
            root.stop("modal-radio-clear-0,0", cx).is_focused(window)
        }));
        click("interaction-modal-submit", cx);
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": null}),
                json!({"type": 21, "custom_id": "size", "value": "m"}),
            ]
        );
    });
}

/// A key pressed and let go: Space and Enter click when they are let go.
fn press(key: &'static str, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_keystrokes(key);
    cx.simulate_event(KeyUpEvent { keystroke });
}

/// Which row of the form has the focus.
fn focused(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
    root.update_in(cx, |root, window, cx| {
        ["0,0-0", "0,0-1", "0,0-2", "1,0-0", "1,0-1", "2,0-0"]
            .into_iter()
            .find(|row| {
                root.stop(&format!("modal-choice-{row}"), cx)
                    .is_focused(window)
            })
            .map(str::to_owned)
    })
}

#[test]
fn the_keyboard_chooses_and_submits() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open(&root, json!([radio(true), days(false, 1, 3), agree()]), cx);
        // The form takes the keyboard from the message box, for its close button. Tab goes to the first field.
        assert!(root.update_in(cx, |root, window, cx| {
            root.stop(FORM_FOCUS, cx).contains_focused(window, cx)
        }));
        cx.simulate_keystrokes("x");
        assert!(root.read_with(cx, |root, cx| root.composer.read(cx).text().is_empty()));
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-0"));
        // Enter leaves a radio button alone, Space takes it.
        press("enter", cx);
        assert_eq!(
            root.read_with(cx, |root, cx| {
                form_values(&root.interaction_ui.form.as_ref().unwrap().fields, cx).0["0,0"].clone()
            }),
            Value::Null
        );
        press("space", cx);
        assert_eq!(
            root.read_with(cx, |root, cx| {
                form_values(&root.interaction_ui.form.as_ref().unwrap().fields, cx).0["0,0"].clone()
            }),
            json!("s")
        );
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-0"));
        // An arrow moves the choice, around both ends.
        cx.simulate_keystrokes("up");
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-2"));
        cx.simulate_keystrokes("right");
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-0"));
        cx.simulate_keystrokes("down");
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-1"));
        // The group is one Tab stop, each checkbox its own.
        cx.simulate_keystrokes("tab");
        assert_eq!(focused(&root, cx).as_deref(), Some("1,0-0"));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(focused(&root, cx).as_deref(), Some("0,0-1"));
        cx.simulate_keystrokes("tab tab");
        assert_eq!(focused(&root, cx).as_deref(), Some("1,0-1"));
        press("space", cx);
        press("enter", cx);
        assert!(posted(&mut queue).is_empty());
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        });
        assert_eq!(
            answers(&posted(&mut queue)[0]),
            [
                json!({"type": 21, "custom_id": "size", "value": "m"}),
                json!({"type": 22, "custom_id": "days", "values": ["wed"]}),
                json!({"type": 23, "custom_id": "agree", "value": false}),
            ]
        );
    });
}
