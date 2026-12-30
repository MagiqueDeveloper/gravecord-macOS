//! Create Your Server in a whole window: what each click and key sends, and what the answers do to the dialog.

use super::Step;
use super::create::{CREATE_GUILD_KEY, FormError};
use crate::net::{Request, RequestQueue, Update};
use crate::ui::discover::hub_add_server::{HUB_ADD_ENTRY_KEY, HubAddSlide};
use crate::ui::jump::first_page_tests::{CHAT, GUILD, root, with_window};
use crate::ui::rest_captcha::{CaptchaContext, PendingRestRequest, parse_captcha_response};
use crate::ui::{Root, motion};
use dc_state::Id;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

const MADE: Id = 4242;

/// A `POST` the window sent.
#[derive(Clone, Debug)]
struct Sent {
    key: String,
    route: String,
    body: Value,
}

fn posts(queue: &mut RequestQueue) -> Vec<Sent> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::Rest {
                key,
                method,
                route,
                body,
            } if method == reqwest::Method::POST && !route.ends_with("/ack") => Some(Sent {
                key: key.unwrap_or_default(),
                route,
                body: body.unwrap_or_default(),
            }),
            _ => None,
        })
        .collect()
}

fn settle(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// The dialog on Customize Your Server, as the clicks lead there.
fn customize(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    motion::force_reduced(Some(true));
    let (root, mut queue, cx) = root(cx);
    open(&root, cx);
    posts(&mut queue);
    (root, queue, cx)
}

fn open(root: &Entity<Root>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.open_add_server(window, cx);
            root.add_server_step(Step::Purpose, window, cx);
        });
    });
    forward(root, cx);
}

/// From the purpose to the last step.
fn forward(root: &Entity<Root>, cx: &mut VisualTestContext) {
    step(root, cx, Step::Customize);
}

fn step(root: &Entity<Root>, cx: &mut VisualTestContext, step: Step) {
    cx.update(|window, cx| {
        root.update(cx, |root, cx| root.add_server_step(step, window, cx));
    });
    settle(root, cx);
}

fn click(root: &Entity<Root>, cx: &mut VisualTestContext, id: &'static str) {
    let at = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is not drawn"))
        .center();
    cx.simulate_click(at, Modifiers::none());
    settle(root, cx);
}

fn name(root: &Entity<Root>, cx: &mut VisualTestContext, text: &str) {
    root.update(cx, |root, cx| {
        let name = root.add_server.as_ref().unwrap().form.name.clone();
        name.update(cx, |name, _| name.set_text(text));
    });
    settle(root, cx);
}

fn answer(root: &Entity<Root>, cx: &mut VisualTestContext, key: &str, body: Value) {
    let key = key.to_owned();
    root.update(cx, |root, cx| {
        root.update(Update::Fetched { key, body }, cx)
    });
    settle(root, cx);
}

fn made() -> Value {
    json!({"ok": true, "status": 200, "body": {"id": MADE.to_string(), "name": "one"}})
}

fn no_answer() -> Value {
    json!({"ok": false, "status": 0, "body": null})
}

/// The server reaches the list.
fn arrives(root: &Entity<Root>, cx: &mut VisualTestContext, id: Id, name: &str) {
    let data = json!({
        "id": id.to_string(),
        "properties": {"name": name, "owner_id": "1"},
        "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "3072"}],
        "channels": [{"id": (id + 1).to_string(), "type": 0, "name": "general", "position": 0}],
    });
    root.update(cx, |root, cx| {
        root.update(
            Update::Dispatch {
                name: "GUILD_CREATE".to_owned(),
                data,
            },
            cx,
        );
    });
    settle(root, cx);
}

fn error(root: &Entity<Root>, cx: &VisualTestContext) -> Option<FormError> {
    root.read_with(cx, |root, _| root.add_server.as_ref()?.form.error.clone())
}

fn is_open(root: &Entity<Root>, cx: &VisualTestContext) -> bool {
    root.read_with(cx, |root, _| root.add_server.is_some())
}

fn guild(root: &Entity<Root>, cx: &VisualTestContext) -> Option<Id> {
    root.read_with(cx, |root, _| root.guild)
}

#[test]
fn two_clicks_and_enter_make_one_server() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, " one ");
        click(&root, cx, "add-server-create");
        click(&root, cx, "add-server-create");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].route, "/guilds");
        assert_eq!(
            sent[0].body,
            json!({
                "name": " one ",
                "icon": null,
                "channels": [],
                "system_channel_id": null,
                "guild_template_code": "2TffvPucqHkN",
            })
        );
        assert!(root.read_with(cx, |root, _| root.creating_guild()));
    });
}

/// Enter sends the name as it stands in the field and leaves it there, and an invite likewise.
#[test]
fn enter_sends_what_was_typed_and_keeps_it() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, "one");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].body["name"], "one");
        root.read_with(cx, |root, cx| {
            let form = &root.add_server.as_ref().unwrap().form;
            assert_eq!(form.name.read(cx).text(), "one");
        });

        step(&root, cx, Step::Join);
        cx.simulate_input("no code!");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        root.read_with(cx, |root, cx| {
            let add = root.add_server.as_ref().unwrap();
            assert!(add.error.is_some());
            assert_eq!(add.invite.read(cx).text(), "no code!");
        });
    });
}

#[test]
fn going_back_or_reopening_does_not_let_a_second_request_out() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        let first = posts(&mut queue);
        assert_eq!(first.len(), 1);
        // Back and forward: a new form, and the button still waits.
        step(&root, cx, Step::Purpose);
        forward(&root, cx);
        click(&root, cx, "add-server-create");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        assert!(posts(&mut queue).is_empty());
        // Closed and opened again.
        root.update(cx, |root, _| root.add_server = None);
        settle(&root, cx);
        open(&root, cx);
        click(&root, cx, "add-server-create");
        assert!(posts(&mut queue).is_empty());
        // The answer belongs to the dialog that was closed: this one stays, and can send now.
        answer(&root, cx, &first[0].key, made());
        assert!(is_open(&root, cx));
        assert_eq!(error(&root, cx), None);
        click(&root, cx, "add-server-create");
        let second = posts(&mut queue);
        assert_eq!(second.len(), 1);
        assert_ne!(second[0].key, first[0].key);
        // The first answer, come again, is nobody's.
        answer(&root, cx, &first[0].key, no_answer());
        assert!(root.read_with(cx, |root, _| root.creating_guild()));
        assert_eq!(error(&root, cx), None);
    });
}

#[test]
fn the_new_server_opens_whether_it_or_its_answer_comes_first() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, "one");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        // The answer first: the dialog closes, the server opens when it reaches the list.
        answer(&root, cx, &sent[0].key, made());
        assert!(!is_open(&root, cx));
        assert_ne!(guild(&root, cx), Some(MADE));
        arrives(&root, cx, MADE, "one");
        assert_eq!(guild(&root, cx), Some(MADE));

        // The server first, and the dialog closed before the answer: it opens all the same.
        open(&root, cx);
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        root.update(cx, |root, _| root.add_server = None);
        arrives(&root, cx, MADE + 10, "me's server");
        assert_eq!(guild(&root, cx), Some(MADE));
        let mut body = made();
        body["body"]["id"] = json!((MADE + 10).to_string());
        answer(&root, cx, &sent[0].key, body);
        assert_eq!(guild(&root, cx), Some(MADE + 10));
    });
}

#[test]
fn a_refused_name_is_under_the_field_and_the_rest_at_the_end() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, "x");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        answer(
            &root,
            cx,
            &sent[0].key,
            json!({"ok": false, "status": 400, "body": {
                "message": "Invalid Form Body",
                "code": 50035,
                "errors": {"name": {"_errors": [
                    {"code": "BASE_TYPE_BAD_LENGTH", "message": "Must be between 2 and 100 in length."}
                ]}},
            }}),
        );
        assert_eq!(
            error(&root, cx).unwrap().name.as_deref(),
            Some("Must be between 2 and 100 in length.")
        );
        assert!(cx.debug_bounds("add-server-name-error").is_some());
        assert!(cx.debug_bounds("add-server-error").is_none());

        // The next try takes the error away; another refusal is at the end of the form.
        name(&root, cx, "xy");
        click(&root, cx, "add-server-create");
        assert_eq!(error(&root, cx), None);
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1);
        answer(
            &root,
            cx,
            &sent[0].key,
            json!({"ok": false, "status": 400, "body": {
                "message": "Maximum number of guilds reached (100)", "code": 30001,
            }}),
        );
        assert!(cx.debug_bounds("add-server-name-error").is_none());
        assert!(cx.debug_bounds("add-server-error").is_some());
        // The name typed stays.
        let kept = root.read_with(cx, |root, cx| {
            let form = &root.add_server.as_ref().unwrap().form;
            form.name.read(cx).text().to_owned()
        });
        assert_eq!(kept, "xy");
    });
}

/// The request got no answer although the server was made: the dialog says so by opening it, not by asking again.
#[test]
fn a_server_made_without_an_answer_is_found() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        // It is in the list before the request gives up.
        name(&root, cx, "one");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        arrives(&root, cx, MADE, "one");
        assert!(is_open(&root, cx));
        answer(&root, cx, &sent[0].key, no_answer());
        assert!(!is_open(&root, cx));
        assert_eq!(guild(&root, cx), Some(MADE));

        // It comes after the request gave up. One of another name is not it.
        open(&root, cx);
        name(&root, cx, "two");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        answer(&root, cx, &sent[0].key, no_answer());
        assert!(is_open(&root, cx));
        assert!(error(&root, cx).unwrap().message.is_some());
        arrives(&root, cx, MADE + 20, "other");
        assert!(is_open(&root, cx));
        arrives(&root, cx, MADE + 10, "two");
        assert!(!is_open(&root, cx));
        assert_eq!(guild(&root, cx), Some(MADE + 10));
        assert!(posts(&mut queue).is_empty());

        // A gateway's error is no answer of the service either, and the dialog may be on another step by then.
        open(&root, cx);
        name(&root, cx, "three");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        answer(
            &root,
            cx,
            &sent[0].key,
            json!({"ok": false, "status": 502, "body": null}),
        );
        assert!(error(&root, cx).unwrap().message.is_some());
        step(&root, cx, Step::Purpose);
        arrives(&root, cx, MADE + 30, "three");
        assert!(!is_open(&root, cx));
        assert_eq!(guild(&root, cx), Some(MADE + 30));
    });
}

/// The connection was down while the server was made: it comes with the next `READY`.
#[test]
fn a_server_that_comes_with_ready_is_found() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, "one");
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        answer(&root, cx, &sent[0].key, no_answer());
        let server = |id: Id, name: &str| {
            json!({
                "id": id.to_string(),
                "properties": {"name": name, "owner_id": "1"},
                "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "3072"}],
                "channels": [{"id": (id + 1).to_string(), "type": 0, "name": "general", "position": 0}],
            })
        };
        let data = json!({
            "user": {"id": "1", "username": "me"},
            "guilds": [server(GUILD, "fixture"), server(MADE, "one")],
            "private_channels": [],
        });
        root.update(cx, |root, cx| {
            root.update(
                Update::Dispatch {
                    name: "READY".to_owned(),
                    data,
                },
                cx,
            );
        });
        settle(&root, cx);
        assert!(!is_open(&root, cx));
        assert_eq!(guild(&root, cx), Some(MADE));
    });
}

#[test]
fn an_empty_name_sends_nothing_and_a_new_form_suggests_one() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        name(&root, cx, "");
        click(&root, cx, "add-server-create");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        assert!(posts(&mut queue).is_empty());
        assert_eq!(error(&root, cx), None);
        step(&root, cx, Step::Purpose);
        forward(&root, cx);
        root.read_with(cx, |root, cx| {
            let form = &root.add_server.as_ref().unwrap().form;
            assert_eq!(form.name.read(cx).text(), "me's server");
        });
        name(&root, cx, "");
        cx.simulate_input(&"a".repeat(130));
        root.read_with(cx, |root, cx| {
            let form = &root.add_server.as_ref().unwrap().form;
            assert_eq!(form.name.read(cx).text().len(), 100);
        });
    });
}

#[test]
fn the_picture_is_picked_once_at_a_time_and_goes_with_the_request() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        let form = root.read_with(cx, |root, _| root.add_server.as_ref().unwrap().form.id);
        root.update(cx, |root, _| {
            assert!(root.guild_icon_pick_starts(form));
            assert!(!root.guild_icon_pick_starts(form), "a second dialog");
        });
        let folder = std::env::temp_dir().join(format!("gravecord-icon-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (good, bad) = (folder.join("a.png"), folder.join("b.png"));
        image::DynamicImage::new_rgb8(4, 4).save(&good).unwrap();
        std::fs::write(&bad, b"not a picture").unwrap();
        let pick =
            |root: &Entity<Root>, cx: &mut VisualTestContext, form, path: &std::path::Path| {
                let path = path.to_owned();
                root.update(cx, |root, cx| root.guild_icon_file(form, path, cx));
                settle(root, cx);
            };
        pick(&root, cx, form, &good);
        root.update(cx, |root, _| {
            assert!(root.add_server.as_ref().unwrap().form.icon.is_some());
            assert!(
                root.guild_icon_pick_starts(form),
                "the picture can be replaced"
            );
        });
        // A file that is no picture keeps the one there was and says so.
        pick(&root, cx, form, &bad);
        root.update(cx, |root, _| {
            assert!(root.add_server.as_ref().unwrap().form.icon.is_some());
            assert!(root.upload_error.take().is_some());
        });
        // Its dialog lay over the button.
        settle(&root, cx);
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        let icon = sent[0].body["icon"].as_str().unwrap();
        assert!(icon.starts_with("data:image/png;base64,iVBOR"), "{icon}");
        // A file read for a form that was left meanwhile goes nowhere.
        step(&root, cx, Step::Purpose);
        forward(&root, cx);
        pick(&root, cx, form, &good);
        root.read_with(cx, |root, _| {
            assert!(root.add_server.as_ref().unwrap().form.icon.is_none());
        });
        std::fs::remove_dir_all(&folder).unwrap();
    });
}

#[test]
fn a_captcha_keeps_the_request_and_closing_it_frees_the_form() {
    with_window(|cx| {
        let (root, mut queue, cx) = customize(cx);
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        answer(
            &root,
            cx,
            &sent[0].key,
            json!({"ok": false, "status": 400, "body": {
                "captcha_key": ["captcha-required"],
                "captcha_sitekey": "00000000-0000-0000-0000-000000000000",
                "captcha_service": "hcaptcha",
            }}),
        );
        root.read_with(cx, |root, _| {
            assert!(root.rest_captcha.is_some());
            assert!(root.creating_guild());
        });
        root.update(cx, |root, cx| root.cancel_rest_captcha(cx));
        settle(&root, cx);
        assert!(!root.read_with(cx, |root, _| root.creating_guild()));
        assert!(is_open(&root, cx));
        click(&root, cx, "add-server-create");
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1);
        // The captcha of another request takes the place of this one's: the form is free again as well.
        let captcha = || {
            json!({"ok": false, "status": 400, "body": {
                "captcha_key": ["captcha-required"],
                "captcha_sitekey": "00000000-0000-0000-0000-000000000000",
                "captcha_service": "hcaptcha",
            }})
        };
        answer(&root, cx, &sent[0].key, captcha());
        assert!(root.read_with(cx, |root, _| root.creating_guild()));
        root.update(cx, |root, cx| {
            let (challenge, _) = parse_captcha_response(&captcha()).unwrap();
            let request = PendingRestRequest {
                key: "other".to_owned(),
                method: reqwest::Method::POST,
                route: "/other".to_owned(),
                body: None,
                rest_context: None,
                context: CaptchaContext::GuildJoin {
                    key: "other".to_owned(),
                },
            };
            root.open_rest_captcha(challenge, request, None, cx);
            assert!(!root.creating_guild());
            assert!(root.rest_captcha.is_some());
        });
    });
}

#[test]
fn a_template_makes_one_server_with_the_older_error_form() {
    with_window(|cx| {
        motion::force_reduced(Some(true));
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_template_accept_modal("hgM48av5Q69A", window, cx)
            });
        });
        settle(&root, cx);
        posts(&mut queue);
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        click(&root, cx, "template-accept-create");
        click(&root, cx, "template-accept-create");
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].route, "/guilds/templates/hgM48av5Q69A");
        assert_eq!(sent[0].body, json!({"name": "me's Group", "icon": null}));
        answer(
            &root,
            cx,
            &sent[0].key,
            json!({"ok": false, "status": 400, "body": {"name": ["Must be 2 or more."]}}),
        );
        assert!(cx.debug_bounds("add-server-name-error").is_some());
        click(&root, cx, "template-accept-create");
        let sent = posts(&mut queue);
        arrives(&root, cx, MADE, "me's Group");
        answer(&root, cx, &sent[0].key, made());
        assert!(root.read_with(cx, |root, _| root.template_accept.is_none()));
        assert_eq!(guild(&root, cx), Some(MADE));
    });
}

/// Tell Us More About Your Server: 24px under the skip line, then a 70px row with Back in its middle (the measured
/// dialog). The template dialog's preview is as high as its form.
#[test]
fn the_purpose_step_and_the_template_preview_are_whole() {
    with_window(|cx| {
        let (root, _queue, cx) = customize(cx);
        step(&root, cx, Step::Purpose);
        let skip = cx.debug_bounds("add-server-skip").unwrap();
        let back = cx.debug_bounds("add-server-back").unwrap();
        assert_eq!(back.top() - skip.bottom(), gpui::px(50.));
        root.update(cx, |root, _| root.add_server = None);
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_template_accept_modal("hgM48av5Q69A", window, cx)
            });
        });
        settle(&root, cx);
        let form = cx.debug_bounds("template-accept-form").unwrap();
        let preview = cx.debug_bounds("template-accept-preview").unwrap();
        assert_eq!(form.size.height, preview.size.height);
        assert!(form.size.height > gpui::px(200.));
    });
}

#[test]
fn a_hub_makes_the_server_then_adds_it() {
    with_window(|cx| {
        motion::force_reduced(Some(true));
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_hub_add_server_modal(77, 88, "Hub".to_owned(), window, cx);
                root.hub_new_guild_slide(window, cx);
                let modal = root.hub_add_server_modal.as_mut().unwrap();
                modal.is_existing_guild_flow = false;
                modal.selected_template = 6;
                modal.category_id = Some(5);
                modal
                    .description
                    .clone()
                    .update(cx, |text, _| text.set_text("ours"));
            });
        });
        settle(&root, cx);
        posts(&mut queue);
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        assert!(posts(&mut queue).is_empty(), "Next makes nothing yet");
        click(&root, cx, "hub-last-submit");
        click(&root, cx, "hub-last-submit");
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].key.starts_with(CREATE_GUILD_KEY));
        assert_eq!(sent[0].body["guild_template_code"], "fkq8xHfrGE58");
        assert_eq!(sent[0].body["name"], "me's server");
        answer(&root, cx, &sent[0].key, made());
        let entry = posts(&mut queue);
        assert_eq!(entry.len(), 1);
        assert!(entry[0].key.starts_with(HUB_ADD_ENTRY_KEY));
        assert_eq!(
            entry[0].route,
            format!("/channels/77/directory-entries/{MADE}")
        );
        assert_eq!(
            entry[0].body,
            json!({"description": "ours", "primary_category_id": 5})
        );
        // The entry is refused: the next try sends the entry, not a second server.
        answer(
            &root,
            cx,
            &entry[0].key,
            json!({"ok": false, "status": 400, "body": {"message": "No", "code": 1}}),
        );
        click(&root, cx, "hub-last-submit");
        let again = posts(&mut queue);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].route, entry[0].route);
        answer(
            &root,
            cx,
            &again[0].key,
            json!({"ok": true, "status": 200, "body": {}}),
        );
        root.read_with(cx, |root, _| {
            let modal = root.hub_add_server_modal.as_ref().unwrap();
            assert_eq!(modal.slide, HubAddSlide::Confirmation);
        });
    });
}

/// Back and forward in the hub's dialog while its server is on its way, and after its entry was refused: still one
/// server.
#[test]
fn going_back_in_the_hub_makes_no_second_server() {
    with_window(|cx| {
        motion::force_reduced(Some(true));
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.open_hub_add_server_modal(77, 88, "Hub".to_owned(), window, cx);
                root.hub_template_chosen(6, window, cx);
                let modal = root.hub_add_server_modal.as_mut().unwrap();
                modal.category_id = Some(5);
                let (name, text) = (modal.form.name.clone(), modal.description.clone());
                name.update(cx, |name, _| name.set_text("typed"));
                text.update(cx, |text, _| text.set_text("ours"));
                root.hub_new_guild_next(cx);
            });
        });
        settle(&root, cx);
        posts(&mut queue);
        let forward = |root: &Entity<Root>, cx: &mut VisualTestContext| {
            root.update(cx, |root, cx| root.hub_new_guild_next(cx));
            settle(root, cx);
        };
        click(&root, cx, "hub-last-submit");
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        click(&root, cx, "hub-last-back");
        forward(&root, cx);
        click(&root, cx, "hub-last-submit");
        assert!(posts(&mut queue).is_empty());
        answer(&root, cx, &sent[0].key, made());
        let entry = posts(&mut queue);
        assert_eq!(entry.len(), 1, "{entry:?}");
        answer(
            &root,
            cx,
            &entry[0].key,
            json!({"ok": false, "status": 400, "body": {"message": "No", "code": 1}}),
        );
        click(&root, cx, "hub-last-back");
        forward(&root, cx);
        click(&root, cx, "hub-last-submit");
        let again = posts(&mut queue);
        assert_eq!(again.len(), 1, "{again:?}");
        assert_eq!(again[0].route, entry[0].route);
    });
}

#[test]
fn a_second_click_is_not_a_second_role_webhook_or_template() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        posts(&mut queue);
        root.update(cx, |root, _| {
            root.create_role(GUILD);
            root.create_role(GUILD);
            root.create_server_webhook(GUILD);
            root.create_server_webhook(GUILD);
        });
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 2, "{sent:?}");
        answer(&root, cx, &sent[0].key, no_answer());
        posts(&mut queue);
        root.update(cx, |root, _| root.create_role(GUILD));
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1);
        answer(&root, cx, &sent[0].key, no_answer());
        posts(&mut queue);
        root.update(cx, |root, cx| {
            root.duplicate_role(GUILD, GUILD);
            root.duplicate_role(GUILD, GUILD);
            root.create_channel_webhook(CHAT);
            root.create_channel_webhook(CHAT);
            root.open_server_settings(GUILD, cx);
            root.request_template_page(GUILD, cx);
            let open = root.server_settings.as_ref().unwrap();
            let title = open.template.as_ref().unwrap().title.clone();
            title.update(cx, |title, _| title.set_text("club"));
            root.generate_template(GUILD, cx);
            root.generate_template(GUILD, cx);
        });
        let routes: Vec<String> = posts(&mut queue)
            .into_iter()
            .map(|sent| sent.route)
            .collect();
        assert_eq!(
            routes,
            [
                format!("/guilds/{GUILD}/roles"),
                format!("/channels/{CHAT}/webhooks"),
                format!("/guilds/{GUILD}/templates"),
            ]
        );
    });
}

#[test]
fn enter_starts_one_stage_with_the_typed_topic() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| root.open_start_stage(CHAT, cx));
        settle(&root, cx);
        posts(&mut queue);
        cx.simulate_input("tea");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes("enter");
        settle(&root, cx);
        let sent = posts(&mut queue);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].route, "/stage-instances");
        assert_eq!(sent[0].body["topic"], "tea");
    });
}
