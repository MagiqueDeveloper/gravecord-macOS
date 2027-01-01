//! Clicks on Video PiP resize handle and nested header controls.
use super::Root;
use crate::net::request_channel;
use gpui::{
    Entity, IntoElement, Modifiers, MouseButton, Render, TestAppContext, Window, div, prelude::*,
    px,
};

struct Host {
    root: Entity<Root>,
    behind_left: usize,
    behind_right: usize,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let pip = self
            .root
            .update(cx, |root, cx| root.video_pip_layer(window, cx));
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("behind")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, _, _| this.behind_left += 1))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, _| this.behind_right += 1),
                    ),
            )
            .children(pip)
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
fn pip_resize_blocks_behind_and_title_press_does_not_start_drag() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let guild = 10;
        let voice_chan = 20;
        let text_chan = 30;
        root.update(app, |root, cx| {
            root.guild = Some(guild);
            root.channel = Some(text_chan);
            root.stores
                .voice_states
                .entry(guild)
                .or_default()
                .push(dc_state::VoiceState {
                    user_id: 99,
                    channel_id: voice_chan,
                    session_id: "s".to_owned(),
                    self_mute: false,
                    self_deaf: false,
                    mute: false,
                    deaf: false,
                    suppress: false,
                    request_to_speak_timestamp: None,
                    self_video: true,
                    self_stream: false,
                    discoverable: None,
                    connected_at: None,
                });
            root.fake_guild_call(guild, voice_chan);
            root.video_pip.moved = Some(std::time::Instant::now());
            cx.notify();
        });

        let shown = root.clone();
        let (host, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host {
                root: shown,
                behind_left: 0,
                behind_right: 0,
            }
        });
        cx.run_until_parked();

        // Left and right presses on the overhanging resize handle must not reach behind PiP.
        let handle = cx
            .debug_bounds("video-pip-resize")
            .expect("no video-pip-resize bounds");
        // The storage is the whole process's: a window docked elsewhere by another test must not move this one from
        // under the pointer.
        root.read_with(cx, |root, _| {
            assert!(root.video_pip.place.get().is_some(), "the place is read again in each frame");
        });
        let overhang = handle.origin + gpui::point(px(2.), px(2.));
        cx.simulate_mouse_down(overhang, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(overhang, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_right, 0, "right press on PiP resize handle leaked behind");
        });

        cx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(
                root.video_pip.resize.is_some(),
                "resize handle did not start resize (handle={handle:?})"
            );
            assert!(root.video_pip.drag.is_none(), "resize handle also armed drag");
        });
        cx.simulate_mouse_up(handle.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 0, "left click on PiP resize handle leaked behind");
        });

        // Pressing the nested title button must not arm PiP drag on the parent container.
        let title = cx
            .debug_bounds("video-pip-title")
            .expect("no video-pip-title bounds");
        cx.simulate_mouse_down(title.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(
                root.video_pip.drag.is_none(),
                "nested title press armed parent PiP drag"
            );
        });
        cx.simulate_mouse_up(title.center(), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    });
}

#[test]
fn pip_stream_icons_stay_light_under_dark_white_theme() {
    window_test(|app| {
        let dark_white_css = r#"
            :root { --colors: on; --bg-4: #16191d; --text-0: var(--bg-4); }
            @container root style(--colors: on) {
                body, .theme-dark:not(.custom-user-profile-theme) {
                    --white: var(--text-0);
                    --text-overlay-light: var(--text-0);
                }
            }
        "#;
        let _theme_guard = crate::themes::TestQuickCssGuard::install(dark_white_css);
        assert_eq!(crate::ui::color("--white"), gpui::rgba(0x1619_1dff));

        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let guild = 10;
        let voice_chan = 20;
        let text_chan = 30;
        let streamer = 99;
        root.update(app, |root, cx| {
            root.stores.current_user = Some(dc_state::User {
                id: 42,
                username: "viewer".to_owned(),
                global_name: Some("Viewer".to_owned()),
                ..Default::default()
            });
            root.stores.session_id = Some("sess-1".to_owned());
            root.stores.users.insert(
                streamer,
                dc_state::User {
                    id: streamer,
                    username: "streamer".to_owned(),
                    global_name: Some("Streamer".to_owned()),
                    ..Default::default()
                },
            );
            root.guild = Some(guild);
            root.channel = Some(text_chan);
            let states = root.stores.voice_states.entry(guild).or_default();
            states.push(dc_state::VoiceState {
                user_id: 42,
                channel_id: voice_chan,
                session_id: "sess-1".to_owned(),
                self_mute: false,
                self_deaf: false,
                mute: false,
                deaf: false,
                suppress: false,
                request_to_speak_timestamp: None,
                self_video: false,
                self_stream: false,
                discoverable: None,
                connected_at: None,
            });
            states.push(dc_state::VoiceState {
                user_id: streamer,
                channel_id: voice_chan,
                session_id: "s".to_owned(),
                self_mute: false,
                self_deaf: false,
                mute: false,
                deaf: false,
                suppress: false,
                request_to_speak_timestamp: None,
                self_video: false,
                self_stream: true,
                discoverable: None,
                connected_at: None,
            });
            root.fake_guild_call(guild, voice_chan);
            root.stream_watch(
                dc_voice::streams::StreamKey::Guild {
                    guild,
                    channel: voice_chan,
                    owner: streamer,
                },
                cx,
            );
            root.video_pip.moved = Some(std::time::Instant::now());
            cx.notify();
        });

        let shown = root.clone();
        let (_host, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host {
                root: shown,
                behind_left: 0,
                behind_right: 0,
            }
        });
        cx.run_until_parked();

        // Both stream PiP buttons must lay out in the bottom right.
        let popout_bounds = cx
            .debug_bounds("video-pip-popout")
            .expect("no video-pip-popout bounds");
        let stop_bounds = cx
            .debug_bounds("video-pip-stop")
            .expect("no video-pip-stop bounds");
        assert!(popout_bounds.size.width > px(0.));
        assert!(stop_bounds.size.width > px(0.));

        // Popout icon uses Theme::Dark `--interactive-text-default` (`#c5c6ca`), not the darkened `--white`.
        let want = gpui::rgba(dc_tokens::Theme::Dark.color("--interactive-text-default"));
        assert_eq!(super::popout_icon().style().text.color, Some(want.into()));

        // Stop-stream Lottie icon actually rasterized with the light `--interactive-text-default` tint,
        // not the dark `--white` (`#16191d`) tint.
        let tints = super::lottie_icon::cached_tints(super::Anim::ScreenShare);
        assert!(
            tints.contains(&[0xc5, 0xc6, 0xca, 0xff]),
            "expected light Theme::Dark --interactive-text-default tint, got {tints:x?}"
        );
        assert!(
            !tints.contains(&[0x16, 0x19, 0x1d, 0xff]),
            "stop-stream icon was painted with darkened --white: {tints:x?}"
        );
    });
}
