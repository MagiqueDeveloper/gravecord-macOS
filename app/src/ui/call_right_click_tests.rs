//! What a right click on a button of the voice panel, the call bar and the account panel opens.

use super::Root;
use super::activity_host::call_tests::{VOICE, enter, root, with_stack};
use super::context_menu::{Act, Entry, Target};
use super::settings::voice_camera::list_cameras_as;
use super::voice_panel::Popout;
use super::voice_view::Menu;
use dc_state::Id;
use gpui::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point,
    px,
};
use serde_json::json;

const GUILD: Id = 500;
const STAGE: Id = 503;
const CAMERAS: [&str; 2] = ["Desk Camera", "Capture Card"];

/// This account in the server's voice channel, on a machine with these cameras.
fn in_call<'a>(
    app: &'a mut TestAppContext,
    cameras: &[&str],
) -> (Entity<Root>, &'a mut VisualTestContext) {
    super::motion::force_reduced(Some(true));
    list_cameras_as(cameras);
    let (root, cx) = root(app);
    root.update(cx, |root, cx| enter(root, GUILD, VOICE, cx));
    settle(&root, cx);
    (root, cx)
}

/// Forgets where everything was and draws three times: a menu hangs off the button the frame before it drew, and its
/// submenu off the menu's row.
fn settle(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, _| root.tip_anchors.borrow_mut().clear());
    for _ in 0..3 {
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
}

fn drawn(root: &Entity<Root>, cx: &VisualTestContext, key: &str) -> Option<Bounds<Pixels>> {
    root.read_with(cx, |root, _| root.tip_anchors.borrow().get(key).copied())
}

fn bounds(root: &Entity<Root>, cx: &VisualTestContext, key: &str) -> Bounds<Pixels> {
    drawn(root, cx, key).unwrap_or_else(|| panic!("{key} is not drawn"))
}

/// A menu's outer edge: what it records lies inside its 1px border.
fn menu_bounds(root: &Entity<Root>, cx: &VisualTestContext, key: &str) -> Bounds<Pixels> {
    bounds(root, cx, key).dilate(px(1.))
}

/// Equal within the rounding to a pixel.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.)
}

fn right_click_at(root: &Entity<Root>, cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    settle(root, cx);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    settle(root, cx);
}

fn right_click(root: &Entity<Root>, cx: &mut VisualTestContext, key: &str) {
    let at = bounds(root, cx, key).center();
    right_click_at(root, cx, at);
}

fn click(root: &Entity<Root>, cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    settle(root, cx);
}

/// The middle of a row of the camera menu: the Camera row is 52 high, and the 17px separator follows it.
fn camera_menu_row(root: &Entity<Root>, cx: &VisualTestContext, index: usize) -> Point<Pixels> {
    let panel = menu_bounds(root, cx, "voice-camera-menu");
    let y = [26., 87., 123.][index];
    point(panel.center().x, panel.top() + px(9. + y))
}

fn panel_popout(root: &Entity<Root>, cx: &VisualTestContext) -> Option<Popout> {
    root.read_with(cx, |root, _| root.panel.popout)
}

fn bar_menu(root: &Entity<Root>, cx: &VisualTestContext) -> Option<Menu> {
    root.read_with(cx, |root, _| root.vv.menu)
}

fn context_target(root: &Entity<Root>, cx: &VisualTestContext) -> Option<Target> {
    root.read_with(cx, |root, _| {
        root.context.open.as_ref().map(|open| open.target)
    })
}

#[test]
fn the_panels_camera_button_opens_its_menu_over_it() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        right_click(&root, cx, "voice-camera");
        assert_eq!(panel_popout(&root, cx), Some(Popout::Camera));
        let button = bounds(&root, cx, "voice-camera");
        let menu = menu_bounds(&root, cx, "voice-camera-menu");
        assert_eq!(menu.size.width, px(220.));
        assert!(near(menu.size.height, px(159.)), "{menu:?}");
        assert!(near(menu.bottom(), button.top() - px(8.)), "{menu:?}");
        assert!(menu.left() >= px(8.));

        // The Camera row's submenu holds the cameras; a choice is kept and leaves the menu open.
        let row = camera_menu_row(&root, cx, 0);
        cx.simulate_mouse_move(row, None, Modifiers::none());
        settle(&root, cx);
        let row = bounds(&root, cx, "vmenu-cameras");
        let cameras = menu_bounds(&root, cx, "voice-cameras-menu");
        assert!(near(cameras.left(), row.right() + px(4.)), "{cameras:?}");
        assert!(near(cameras.top(), row.top() - px(9.)), "{cameras:?}");
        assert!(near(cameras.size.height, px(18. + 2. * 36.)), "{cameras:?}");
        click(
            &root,
            cx,
            point(cameras.center().x, cameras.top() + px(9. + 54.)),
        );
        assert_eq!(
            crate::storage::get("audio.video_device"),
            Some(json!("fixture:1"))
        );
        assert_eq!(panel_popout(&root, cx), Some(Popout::Camera));

        // Another right click closes it.
        right_click(&root, cx, "voice-camera");
        assert_eq!(panel_popout(&root, cx), None);
        assert!(drawn(&root, cx, "voice-camera-menu").is_none());
    });
}

#[test]
fn the_camera_menus_rows_open_the_preview_and_the_camera_settings() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        right_click(&root, cx, "voice-camera");
        let preview = camera_menu_row(&root, cx, 1);
        click(&root, cx, preview);
        assert_eq!(panel_popout(&root, cx), None);
        assert!(
            root.update(cx, |root, cx| root.voice_dialog_close(cx)),
            "Preview Camera opens the preview"
        );
        settle(&root, cx);

        // The guard against the press that closed the menu has run out.
        std::thread::sleep(std::time::Duration::from_millis(450));
        right_click(&root, cx, "voice-camera");
        let settings = camera_menu_row(&root, cx, 2);
        click(&root, cx, settings);
        assert_eq!(panel_popout(&root, cx), None);
        assert_eq!(
            root.read_with(cx, |root, _| root.settings_place()),
            Some(("Voice & Video", "Camera"))
        );
    });
}

#[test]
fn without_a_camera_neither_camera_button_has_a_menu() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &[]);
        right_click(&root, cx, "voice-camera");
        assert_eq!(panel_popout(&root, cx), None);
        right_click(&root, cx, "call-camera-tip");
        assert_eq!(bar_menu(&root, cx), None);
        assert!(drawn(&root, cx, "call-camera-chevron-tip").is_none());
    });
}

#[test]
fn a_right_click_on_a_call_bar_button_opens_and_closes_its_chevrons_menu() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        let microphone = bounds(&root, cx, "call-mic-tip").center();
        let audio = |cx: &VisualTestContext| {
            root.read_with(cx, |root, _| {
                root.audio_menu.as_ref().is_some_and(|menu| menu.call)
            })
        };
        right_click_at(&root, cx, microphone);
        assert!(audio(cx), "the microphone's menu");
        right_click_at(&root, cx, microphone);
        assert!(!audio(cx));

        let camera = bounds(&root, cx, "call-camera-tip").center();
        right_click_at(&root, cx, camera);
        assert_eq!(bar_menu(&root, cx), Some(Menu::Camera));
        let menu = menu_bounds(&root, cx, "voice-camera-menu");
        assert_eq!(menu.size.width, px(220.));
        let group = bounds(&root, cx, "call-camera-group");
        assert!(near(menu.bottom(), group.top() - px(8.)), "{menu:?}");
        right_click_at(&root, cx, camera);
        assert_eq!(bar_menu(&root, cx), None);

        // Disconnect has a chevron only while a running event of the channel can be ended.
        let disconnect = bounds(&root, cx, "call-disconnect-tip").center();
        right_click_at(&root, cx, disconnect);
        assert_eq!(bar_menu(&root, cx), None);
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "GUILD_SCHEDULED_EVENT_CREATE",
                &json!({
                    "id": "700", "guild_id": GUILD.to_string(), "channel_id": VOICE.to_string(),
                    "creator_id": "1", "name": "Meetup", "privacy_level": 2, "status": 2,
                    "entity_type": 2, "scheduled_start_time": "2026-01-01T00:00:00+00:00",
                }),
            );
        });
        settle(&root, cx);
        let disconnect = bounds(&root, cx, "call-disconnect-tip").center();
        right_click_at(&root, cx, disconnect);
        assert_eq!(bar_menu(&root, cx), Some(Menu::ExitOptions));
        assert!(root.read_with(cx, |root, _| root.call.is_some()));
    });
}

#[test]
fn both_soundboard_buttons_open_the_volume_and_the_servers_sounds() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        for button in ["voice-soundboard-tip", "call-soundboard-tip"] {
            right_click(&root, cx, button);
            assert_eq!(
                context_target(&root, cx),
                Some(Target::SoundboardButton(Some(GUILD))),
                "{button}"
            );
            root.read_with(cx, |root, _| {
                let open = root.context.open.as_ref().unwrap();
                let rows: Vec<_> = open
                    .items
                    .iter()
                    .map(|entry| match entry {
                        Entry::Row(row) => (row.act, row.label.as_str()),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                assert_eq!(
                    rows,
                    [
                        (Act::Volume, "Incoming Soundboard Volume"),
                        (Act::ServerSettings, "Server Settings"),
                    ]
                );
            });
            root.update(cx, |root, _| root.close_all_context_menus());
            settle(&root, cx);
        }
        right_click(&root, cx, "voice-soundboard-tip");
        let row = bounds(&root, cx, "context-row-1").center();
        click(&root, cx, row);
        root.read_with(cx, |root, _| {
            let open = root.server_settings.as_ref().expect("the server's settings");
            assert_eq!(open.page, super::server_settings::Page::Soundboard);
        });
    });
}

#[test]
fn the_account_panels_chevrons_answer_a_right_click_like_a_click() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        let side = |cx: &VisualTestContext| {
            root.read_with(cx, |root, _| root.audio_menu.as_ref().map(|menu| menu.side))
        };
        for (key, open) in [
            ("mic-chevron", super::audio_menu::Side::Input),
            ("headphones-chevron", super::audio_menu::Side::Output),
        ] {
            right_click(&root, cx, key);
            assert_eq!(side(cx), Some(open), "{key}");
            right_click(&root, cx, key);
            assert_eq!(side(cx), None, "{key}");
        }
    });
}

/// This account speaking on a running Stage it moderates, with the pointer over it: only then are its controls drawn.
fn on_stage(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    super::motion::force_reduced(Some(true));
    list_cameras_as(&CAMERAS);
    let (root, cx) = root(app);
    root.update(cx, |root, cx| {
        root.stores.dispatch(
            "CHANNEL_CREATE",
            &json!({
                "id": STAGE.to_string(), "guild_id": GUILD.to_string(), "type": 13,
                "name": "stage", "position": 2,
            }),
        );
        root.stores.stage_instances.dispatch(
            "STAGE_INSTANCE_CREATE",
            &json!({
                "id": "504", "guild_id": GUILD.to_string(), "channel_id": STAGE.to_string(),
                "topic": "Meetup", "privacy_level": 2,
            }),
        );
        enter(root, GUILD, STAGE, cx);
    });
    settle(&root, cx);
    // The controls show while the pointer is over the stage.
    cx.simulate_mouse_move(point(px(800.), px(500.)), None, Modifiers::none());
    settle(&root, cx);
    (root, cx)
}

#[test]
fn a_right_click_on_a_moderators_leave_button_offers_to_end_the_stage() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = on_stage(&mut app);
        let menu = |cx: &VisualTestContext| root.read_with(cx, |root, _| root.stage_leave_menu);
        let leave = cx
            .debug_bounds("stage-leave")
            .expect("the leave button")
            .center();
        right_click_at(&root, cx, leave);
        assert!(menu(cx));
        right_click_at(&root, cx, leave);
        assert!(!menu(cx));
    });
}

#[test]
fn a_right_click_on_a_speakers_microphone_opens_the_stages_audio_menu() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = on_stage(&mut app);
        let microphone = bounds(&root, cx, "stage-mic");
        right_click_at(&root, cx, microphone.center());
        let menu = cx.debug_bounds("audio-menu").expect("the audio menu");
        assert!(near(menu.size.height, px(380.)), "{menu:?}");
        assert!(near(menu.right(), microphone.right()), "{menu:?}");
        assert!(near(menu.bottom(), microphone.top() - px(16.)), "{menu:?}");

        // Push to Talk switches the input mode and leaves the menu open.
        let push_to_talk = cx
            .debug_bounds("audio-push-to-talk")
            .expect("the Push to Talk row")
            .center();
        let before = root.read_with(cx, |root, _| root.kb_push_to_talk());
        cx.simulate_mouse_move(push_to_talk, None, Modifiers::none());
        cx.simulate_click(push_to_talk, Modifiers::none());
        let after = root.update(cx, |root, _| {
            let after = root.kb_push_to_talk();
            root.set_push_to_talk(before);
            after
        });
        assert_eq!(after, !before);
        let open = |cx: &VisualTestContext| root.read_with(cx, |root, _| root.audio_menu.is_some());
        assert!(open(cx));

        right_click_at(&root, cx, microphone.center());
        assert!(!open(cx));
    });
}

#[test]
fn the_share_button_has_its_chevrons_menu_only_while_streaming() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = in_call(&mut app, &CAMERAS);
        right_click(&root, cx, "call-screen-tip");
        assert_eq!(bar_menu(&root, cx), None);

        // Our stream as state only: nothing is captured or sent.
        root.update(cx, |root, cx| {
            root.fake_stream(1, false, (640, 360), cx);
            assert!(root.own_stream_active());
        });
        settle(&root, cx);
        let share = bounds(&root, cx, "call-screen-tip").center();
        right_click_at(&root, cx, share);
        assert_eq!(bar_menu(&root, cx), Some(Menu::Share));
        right_click_at(&root, cx, share);
        assert_eq!(bar_menu(&root, cx), None);
        assert!(root.read_with(cx, |root, _| root.own_stream_active()));
    });
}
