//! The card in the app's own view: what its controls ask of the player, and what it takes from the player's messages.

use super::menu::{Act, Page};
use super::{Cards, Dress, PLAYING_EXTRA, Video, card_key, estimate};
use crate::net::request_channel;
use crate::ui::Root;
use crate::ui::keyboard::Layer;
use dc_state::Embed;
use dc_webhost::HostEvent;
use dc_webhost::youtube_player::ORIGINS;
use gpui::{
    AppContext, AvailableSpace, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton,
    ParentElement, Pixels, Point, Render, SharedString, Size, Styled, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const AT: (u64, usize) = (1, 0);

fn root(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (requests, _) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let cx = cx.add_empty_window();
    let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
    (root, cx)
}

fn embed() -> Embed {
    Embed::list(
        &json!([{
            "type": "video", "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ", "title": "A video",
            "provider": {"name": "YouTube"},
            "thumbnail": {"url": "https://example.com/p.jpg", "width": 1280, "height": 720},
            "video": {"url": "https://www.youtube.com/embed/dQw4w9WgXcQ", "width": 1280, "height": 720}
        }]),
        Some(1),
    )
    .remove(0)
}

fn video() -> Video {
    Video::of_embed(&embed(), false).expect("a YouTube video")
}

fn card(root: &Root, covered: bool, cx: &mut Context<Root>) -> impl IntoElement + use<> {
    let dress = Dress {
        title: "A title that is far too long for the row under a video, and for a poster".into(),
        channel: Some("A channel".into()),
        poster: "poster".into(),
        chip: None,
        description: None,
        covered,
    };
    root.youtube_card(AT, &video(), dress, cx)
}

/// Lays the card out as the chat does and says how large it is.
fn drawn(root: &Entity<Root>, covered: bool, cx: &mut VisualTestContext) -> Size<Pixels> {
    let mut measured = Size::default();
    let space = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
    cx.draw(point(px(0.), px(0.)), space, |window, cx| {
        let mut card =
            root.update(cx, |root, cx| card(root, covered, cx).into_any_element());
        measured = card.layout_as_root(space, window, cx);
        div().size_full()
    });
    measured
}

fn play(root: &mut Root, cx: &mut Context<Root>) {
    root.youtube_play(AT, video(), "A title".into(), [40, 30, 20], cx);
}

/// `messages` arrive from the player, and the watch looks at them.
fn say(root: &mut Root, messages: &[Value], cx: &mut Context<Root>) {
    let events = messages.iter().map(|message| HostEvent::Message {
        origin: ORIGINS[0].to_owned(),
        data: Value::String(message.to_string()),
    });
    let now = Instant::now();
    root.youtube_heard(events.collect(), now);
    root.youtube_tick(now, cx);
}

fn state(state: i64) -> Value {
    json!({"event": "onStateChange", "info": state})
}

fn captions(languages: &[&str]) -> Value {
    let list: Vec<Value> = languages
        .iter()
        .map(|language| json!({"languageCode": language, "displayName": language}))
        .collect();
    json!({"event": "apiInfoDelivery", "info": {"captions": {"tracklist": list}}})
}

/// Plays a video of 200 seconds that has captions in two languages, and forgets what was sent for that.
fn playing(root: &mut Root, cx: &mut Context<Root>) {
    play(root, cx);
    let info = json!({"playerState": 1, "currentTime": 0, "duration": 200, "playbackRate": 1,
        "availablePlaybackRates": [0.5, 1, 2], "progressState": {"duration": 200},
        "videoData": {"isLive": false}});
    let first = json!({"event": "initialDelivery", "info": info});
    say(root, &[first, captions(&["en", "de"])], cx);
    sent(root);
}

/// What our script in the player's page says of a video with pictures and chapters.
fn details() -> Value {
    json!({"gravecord": 1, "details": {
        "video": "dQw4w9WgXcQ",
        "board": "https://i.ytimg.com/sb/x/storyboard3_L$L/$N.jpg?a=b|160#90#40#5#5#5000#M$M#s",
        "chapters": [[0, "First"], [100_000, "Second"]]
    }})
}

/// What the player's page was told to draw over the line since the last call.
fn peeked(root: &Root) -> Vec<String> {
    let log = std::mem::take(&mut root.youtube_cards.borrow_mut().log);
    log.iter()
        .filter_map(|line| line.split_once(" = peek ").map(|(_, drawn)| drawn.to_owned()))
        .collect()
}

/// What was asked of the player since the last call.
fn sent(root: &Root) -> Vec<String> {
    let log = std::mem::take(&mut root.youtube_cards.borrow_mut().log);
    log.iter()
        .filter_map(|line| line.split_once(" > ").map(|(_, asked)| asked.to_owned()))
        .collect()
}

/// A window with nothing but the card in it.
struct Alone(Entity<Root>);

impl Render for Alone {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.0.update(cx, |root, cx| card(root, false, cx)))
    }
}

fn part(root: &Root, name: &str) -> Bounds<Pixels> {
    let key = SharedString::from(format!("youtube-1-0-{name}"));
    let anchors = root.tip_anchors.borrow();
    *anchors.get(&key).unwrap_or_else(|| panic!("{key} is drawn"))
}

fn click(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
}

#[gpui::test]
fn the_card_is_its_poster_and_grows_by_the_line_and_the_row(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    for (width, height) in [(900., 243.), (320., 180.)] {
        root.update(cx, |root, _| root.media_width_override.set(Some(width)));
        let idle = drawn(&root, false, cx);
        assert_eq!(idle, size(px(width.min(432.)), px(height)));
        let guess = estimate(&embed(), width).expect("a card");
        assert_eq!(guess, height + 8.);
        root.update(cx, |root, cx| {
            assert!(!root.youtube_plays_in(AT.0));
            playing(root, cx);
            assert!(root.youtube_plays_in(AT.0) && !root.youtube_plays_in(2));
        });
        let grown = drawn(&root, false, cx);
        assert_eq!(grown, size(idle.width, idle.height + px(PLAYING_EXTRA)));
        // Under a spoiler cover there is no player.
        assert_eq!(drawn(&root, true, cx), idle);
        root.update(cx, |root, _| root.provider_player_close());
        assert_eq!(drawn(&root, false, cx), idle);
        // Refused, or over: the size of the poster, whatever stands on it.
        let key = card_key(AT.0, AT.1);
        root.update(cx, |root, _| {
            let mut cards = root.youtube_cards.borrow_mut();
            cards.lengths.insert(video().id, 200);
            cards.over.insert(key.clone());
        });
        assert_eq!(drawn(&root, false, cx), idle);
        root.update(cx, |root, _| {
            root.youtube_cards.borrow_mut().refused.insert(key);
        });
        assert_eq!(drawn(&root, false, cx), idle);
        root.update(cx, |root, _| root.youtube_left_channel());
    }
}

#[gpui::test]
fn the_rows_controls_stand_side_by_side_in_the_card(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, playing);
    let (_, cx) = cx.add_window_view(|_, _| Alone(root.clone()));
    for (width, names) in [
        (432., &["toggle", "volume", "captions", "settings", "full"][..]),
        (340., &["toggle", "volume", "captions", "settings", "full"]),
        (230., &["toggle", "volume", "settings", "full"]),
        (180., &["toggle", "volume", "settings", "full"]),
    ] {
        root.update(cx, |root, cx| {
            root.media_width_override.set(Some(width));
            root.tip_anchors.borrow_mut().clear();
            cx.notify();
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let bounds: Vec<_> = names.iter().map(|name| part(root, name)).collect();
            for pair in bounds.windows(2) {
                assert!(pair[0].right() + px(10.) <= pair[1].left(), "{width} {names:?}");
            }
            let last = bounds.last().expect("full screen");
            assert_eq!(bounds[0].left(), px(12.));
            assert!((last.right() - px(width - 12.)).abs() < px(0.6), "{width}");
            let count = root.tip_anchors.borrow().len();
            assert_eq!(count, names.len(), "nothing else is drawn at {width}");
        });
    }
}

#[gpui::test]
fn a_press_on_a_control_reaches_the_player(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, playing);
    let (_, cx) = cx.add_window_view(|_, _| Alone(root.clone()));
    cx.run_until_parked();
    let middle = |name: &str, cx: &mut VisualTestContext| {
        root.read_with(cx, |root, _| part(root, name).center())
    };
    let toggle = middle("toggle", cx);
    click(toggle, cx);
    root.update(cx, |root, cx| {
        assert_eq!(sent(root), ["Pause"]);
        say(root, &[state(2)], cx);
    });
    cx.run_until_parked();
    click(toggle, cx);
    assert_eq!(root.read_with(cx, |root, _| sent(root)), ["Play"]);

    // The line: a click in its middle, faster than a frame, and one just under the video.
    let line = root.read_with(cx, |root, _| root.youtube_cards.borrow().line);
    assert_eq!(line.size.width, px(432.));
    assert_eq!(line.top(), px(243.), "nothing of it lies over the video");
    click(line.center(), cx);
    root.update(cx, |root, cx| {
        say(root, &[], cx);
        assert_eq!(sent(root), ["Seek(100.0)"]);
    });

    let settings = middle("settings", cx);
    click(settings, cx);
    root.update(cx, |root, cx| {
        assert_eq!(pages(root), [Page::Main]);
        assert_eq!(root.open_layers(), [Layer::YoutubeMenu]);
        assert_eq!(sent(root), ["Tell"], "the player says again what it offers");
        root.youtube_act(Act::Speed(2.), cx);
        assert_eq!(sent(root), ["Rate(2.0)"]);
        assert!(root.open_layers().is_empty());
    });
    let captions = middle("captions", cx);
    click(captions, cx);
    root.update(cx, |root, cx| {
        assert_eq!(pages(root), [Page::Subtitles]);
        root.youtube_act(Act::Captions(Some(1)), cx);
        assert!(sent(root)[1].contains("\"de\""));
        root.youtube_open_menu("captions", Page::Subtitles, cx);
        root.youtube_act(Act::Captions(None), cx);
        assert_eq!(sent(root), ["Tell", "Captions(None)"]);
        root.youtube_open_menu("captions", Page::Subtitles, cx);
        root.close_layer(Layer::YoutubeMenu, cx);
        assert!(!root.youtube_menu_open());
    });
}

#[gpui::test]
fn a_key_of_the_players_page_asks_for_a_frame_while_the_video_is_paused(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        say(root, &[state(2)], cx);
    });
    cx.run_until_parked();
    let frames = std::rc::Rc::new(std::cell::Cell::new(0));
    let asked = frames.clone();
    let _watch = cx.update(|_, cx| cx.observe(&root, move |_, _| asked.set(asked.get() + 1)));
    let mut after = |act: &dyn Fn(&mut Root, &mut Context<Root>)| {
        root.update(cx, |root, cx| act(root, cx));
        cx.run_until_parked();
        frames.replace(0)
    };
    assert_eq!(after(&|root, cx| say(root, &[], cx)), 0);
    let key = json!({"gravecord": 1, "key": "k"});
    assert!(after(&|root, cx| say(root, std::slice::from_ref(&key), cx)) > 0);
    let escape = |root: &mut Root, cx: &mut Context<Root>| {
        let mut cards = root.youtube_cards.borrow_mut();
        cards.keys.clear();
        cards.leave_full = true;
        drop(cards);
        root.youtube_tick(Instant::now(), cx);
    };
    assert!(after(&escape) > 0);
}

/// The pages of the open menu's panels.
fn pages(root: &Root) -> Vec<Page> {
    let cards = root.youtube_cards.borrow();
    let panels = cards.menu.iter().flat_map(|menu| &menu.panels);
    panels.map(|panel| panel.page).collect()
}

/// The card with its menu over it, in a window of 1280 by 720.
struct WithMenu(Entity<Root>);

impl Render for WithMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.update(cx, |root, cx| {
            let size = window.viewport_size();
            root.viewport = (size.width.into(), size.height.into());
            let card = card(root, false, cx).into_any_element();
            [Some(card), root.youtube_menu_layer(cx)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
        }))
    }
}

#[gpui::test]
fn the_menu_opens_its_submenus_and_does_what_its_rows_say(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    let offers = json!({"gravecord": 1, "details": {
        "qualities": [["hd1080", "1080p60"], ["hd720", "720p60"]], "wish": "auto", "quality": "hd720",
        "languages": [["tr", "Turkish"]], "text": 0, "stable": true, "loop": false, "stats": false
    }});
    root.update(cx, |root, cx| {
        playing(root, cx);
        say(root, &[offers], cx);
        root.youtube_open_menu("settings", Page::Main, cx);
        sent(root);
    });
    let (_, cx) = cx.add_window_view(|_, _| WithMenu(root.clone()));
    let drawn = |cx: &mut VisualTestContext| {
        for _ in 0..2 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
    };
    let spot = |words: &str, cx: &mut VisualTestContext| {
        let at = root.read_with(cx, |root, _| root.youtube_menu_spot(words));
        at.unwrap_or_else(|| panic!("{words} is drawn"))
    };
    drawn(cx);
    // The pointer on a row opens its submenu beside it, and another row closes it again.
    let quality = spot("Quality", cx);
    cx.simulate_mouse_move(quality, None, Modifiers::default());
    drawn(cx);
    assert_eq!(root.read_with(cx, |root, _| pages(root)), [Page::Main, Page::Quality]);
    let full = spot("1080p60", cx);
    assert!(full.x > quality.x + px(200.) && full.y > quality.y, "{full:?} {quality:?}");
    let looped = spot("Loop", cx);
    cx.simulate_mouse_move(looped, None, Modifiers::default());
    drawn(cx);
    assert_eq!(root.read_with(cx, |root, _| pages(root)), [Page::Main]);
    // What is turned on leaves the menu open.
    click(looped, cx);
    drawn(cx);
    root.read_with(cx, |root, _| {
        assert_eq!(sent(root), ["Loop(true)"]);
        assert_eq!(pages(root), [Page::Main]);
    });
    // What is chosen in a submenu closes all of it.
    let quality = spot("Quality", cx);
    cx.simulate_mouse_move(quality, None, Modifiers::default());
    drawn(cx);
    let full = spot("1080p60", cx);
    click(full, cx);
    root.read_with(cx, |root, _| {
        assert_eq!(sent(root), ["Quality(\"hd1080\")"]);
        assert!(!root.youtube_menu_open());
    });
    // A press beside every panel closes the menu and does nothing else.
    root.update(cx, |root, cx| root.youtube_open_menu("settings", Page::Main, cx));
    drawn(cx);
    cx.update(|_, cx| root.update(cx, |root, _| root.keys.outside_closed_this_press = false));
    click(point(px(20.), px(700.)), cx);
    root.read_with(cx, |root, _| {
        assert_eq!(sent(root), ["Tell"]);
        assert!(!root.youtube_menu_open());
    });
}

#[gpui::test]
fn a_link_to_the_video_is_copied(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        root.youtube_open_menu("settings", Page::Main, cx);
        root.youtube_act(Act::CopyLink(Some(52)), cx);
        assert!(!root.youtube_menu_open());
    });
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("https://youtu.be/dQw4w9WgXcQ?t=52"));
}

#[gpui::test]
fn the_picture_of_the_moment_follows_the_pointer_on_the_line(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        say(root, &[details()], cx);
    });
    let (_, cx) = cx.add_window_view(|_, _| Alone(root.clone()));
    cx.run_until_parked();
    let line = root.read_with(cx, |root, _| root.youtube_cards.borrow().line);
    let on = |share: f32| point(line.left() + line.size.width * share, line.center().y);
    let away = point(px(100.), px(20.));
    let rest = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(30));
        cx.run_until_parked();
    };
    let moved = |at: Point<Pixels>, pressed: Option<MouseButton>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(at, pressed, Modifiers::default());
        root.read_with(cx, |root, _| peeked(root))
    };
    assert_eq!(moved(on(0.25), None, cx), ["\"0:50\" \"First\" at 24.0 layers 1"]);
    rest(cx);
    assert_eq!(moved(on(0.75), None, cx), ["\"2:30\" \"Second\" at 240.0 layers 1"]);
    // Right after it was told, the page hears only of the place the pointer came to.
    assert_eq!(moved(on(0.3), None, cx), Vec::<String>::new());
    assert_eq!(moved(on(0.5), None, cx), Vec::<String>::new());
    rest(cx);
    let told = root.read_with(cx, |root, _| peeked(root));
    assert_eq!(told, ["\"1:40\" \"Second\" at 132.0 layers 1"]);
    let gone = ["null null at null layers 0"];
    assert_eq!(moved(away, None, cx), gone);
    rest(cx);

    // A drag keeps it, wherever the pointer goes, and it goes when the pointer let go of it elsewhere.
    moved(on(0.5), None, cx);
    cx.simulate_mouse_down(on(0.5), MouseButton::Left, Modifiers::default());
    rest(cx);
    let far = point(line.right() + px(50.), px(20.));
    assert_eq!(
        moved(far, Some(MouseButton::Left), cx),
        ["\"3:20\" \"Second\" at 256.0 layers 1"]
    );
    rest(cx);
    cx.simulate_mouse_up(far, MouseButton::Left, Modifiers::default());
    assert_eq!(root.read_with(cx, |root, _| peeked(root)), gone);
    rest(cx);

    // An advertisement has no line, and nothing over it.
    assert_eq!(moved(on(0.5), None, cx).len(), 1);
    root.update(cx, |root, cx| {
        say(root, &[json!({"event": "onAdStateChange", "info": 1})], cx);
        assert_eq!(peeked(root), gone);
    });
}

#[gpui::test]
fn captions_in_one_language_need_no_menu(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        say(root, &[captions(&["en"])], cx);
        sent(root);
        root.youtube_press_captions(cx);
        assert!(!root.youtube_menu_open());
        assert!(sent(root)[0].contains("\"en\""));
        root.youtube_press_captions(cx);
        assert_eq!(sent(root), ["Captions(None)"]);
    });
}

#[gpui::test]
fn the_end_brings_the_poster_back_with_its_length(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        let now = Instant::now();
        say(root, &[state(0)], cx);
        assert!(root.provider_playing("embed:1:0"));
        assert!(!root.youtube_tick(now + Duration::from_secs(2), cx));
        assert!(!root.provider_playing("embed:1:0"));
        let cards = root.youtube_cards.borrow();
        assert!(cards.playing.is_none() && cards.over.contains("embed:1:0"));
        assert_eq!(cards.lengths.get("dQw4w9WgXcQ"), Some(&200));
    });
}

#[gpui::test]
fn a_video_youtube_refuses_and_one_that_never_answers_say_so(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        play(root, cx);
        say(root, &[json!({"event": "onError", "info": 150})], cx);
        assert!(!root.provider_playing("embed:1:0"));
        assert!(root.youtube_cards.borrow().refused.contains("embed:1:0"));

        play(root, cx);
        assert!(root.youtube_cards.borrow().refused.is_empty());
        let now = Instant::now();
        assert!(root.youtube_tick(now, cx));
        assert!(root.youtube_tick(now + Duration::from_secs(20), cx));
        assert!(!root.youtube_tick(now + Duration::from_secs(40), cx));
        assert!(root.youtube_cards.borrow().refused.contains("embed:1:0"));

        // The next one has as long, however long the watch goes on.
        play(root, cx);
        assert!(root.youtube_tick(now + Duration::from_secs(60), cx));
        assert!(root.youtube_tick(now + Duration::from_secs(80), cx));
        assert!(!root.youtube_tick(now + Duration::from_secs(95), cx));
    });
}

#[gpui::test]
fn a_preview_pauses_the_video_and_closes_one_that_is_not_there_yet(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        root.provider_player_quiet();
        assert_eq!(sent(root), ["Pause"]);
        assert!(root.provider_playing("embed:1:0"), "it can go on later");

        play(root, cx);
        root.provider_player_quiet();
        assert!(!root.provider_playing("embed:1:0"));
        assert!(root.youtube_cards.borrow().playing.is_none());
        // Another provider's player takes no commands, and ends the card's.
        playing(root, cx);
        let twitch = "https://player.twitch.tv/?channel=x".to_owned();
        root.provider_play("embed:2:0".into(), twitch, cx);
        assert!(root.youtube_cards.borrow().playing.is_none());
        root.provider_player_quiet();
        assert!(!root.provider_playing("embed:2:0"));
    });
}

#[gpui::test]
fn what_started_last_is_what_plays(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    root.update(cx, |root, cx| {
        playing(root, cx);
        let turn = |root: &Root, others: bool| Cards::turn(&mut root.youtube_cards.borrow_mut(), others);
        assert!(!turn(root, false), "it has the floor already");
        // A voice message starts.
        assert!(!turn(root, true));
        root.youtube_send(Instant::now());
        assert_eq!(sent(root), ["Pause"]);
        root.youtube_heard(
            vec![HostEvent::Message {
                origin: ORIGINS[0].to_owned(),
                data: state(2),
            }],
            Instant::now(),
        );
        assert!(!turn(root, true));
        // A click on the video itself starts it again.
        root.youtube_heard(
            vec![HostEvent::Message {
                origin: ORIGINS[0].to_owned(),
                data: state(1),
            }],
            Instant::now(),
        );
        assert!(turn(root, true), "the voice message is to pause");
        assert!(!turn(root, true), "once");
        assert_eq!(sent(root), Vec::<String>::new());
    });
}

#[gpui::test]
fn the_full_screen_keeps_the_player_and_ends_with_it(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.youtube_full_toggle(window, cx);
            assert!(!root.youtube_full_open(), "nothing plays");
            playing(root, cx);
            root.youtube_full_toggle(window, cx);
            assert!(root.youtube_full_open() && root.youtube_full_layer(cx).is_some());
            assert!(root.provider_playing("embed:1:0"));
            let key = |key: &'static str| gpui::Keystroke::parse(key).expect("a key");
            assert!(root.youtube_key(&key("space"), window, cx));
            assert!(root.youtube_key(&key("right"), window, cx));
            let asked = sent(root);
            assert_eq!(asked[0], "Pause");
            assert!(asked[1].starts_with("Seek(5"), "{asked:?}");
            for (name, asks) in [
                ("l", "Seek("),
                ("j", "Seek("),
                ("5", "Seek(100.0)"),
                ("0", "Seek(0.0)"),
                ("c", "Captions(Some("),
            ] {
                assert!(root.youtube_key(&key(name), window, cx), "{name}");
                let asked = sent(root);
                assert!(asked.len() == 1 && asked[0].starts_with(asks), "{name} {asked:?}");
            }
            let faster = gpui::Keystroke {
                key_char: Some(">".to_owned()),
                ..key("shift-.")
            };
            assert!(root.youtube_key(&faster, window, cx));
            assert_eq!(sent(root), ["Rate(2.0)"]);
            assert!(!root.youtube_key(&key("x"), window, cx));
            assert!(!root.youtube_key(&key("ctrl-k"), window, cx));
            // Escape closes an open menu first.
            root.youtube_open_menu("settings", Page::Main, cx);
            sent(root);
            assert!(root.youtube_key(&key("escape"), window, cx));
            assert!(root.youtube_full_open() && !root.youtube_menu_open());
            assert!(root.youtube_key(&key("escape"), window, cx));
            assert!(!root.youtube_full_open() && root.provider_playing("embed:1:0"));
            assert!(!root.youtube_key(&key("escape"), window, cx));
            assert_eq!(sent(root), Vec::<String>::new(), "the video is not touched");

            // Escape in the player's page, and a video that ends, leave it too.
            root.youtube_full_toggle(window, cx);
            root.youtube_heard(vec![HostEvent::Escape], Instant::now());
            assert!(root.youtube_cards.borrow().leave_full);
            root.youtube_full_leave(window, cx);
            root.youtube_full_toggle(window, cx);
            root.provider_player_close();
            assert!(root.youtube_full_layer(cx).is_none());
            assert!(root.youtube_cards.borrow().leave_full);
        })
    });
}

#[gpui::test]
fn the_menu_keeps_the_focus_while_it_is_open_and_gives_it_back_to_its_button(cx: &mut TestAppContext) {
    let (root, cx) = root(cx);
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            playing(root, cx);
            let frame = |root: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
                let focused = window.focused(cx);
                root.keys.stops.begin_frame(focused.as_ref(), 0);
                root.sync_focus(window, cx);
                if root.youtube_menu_open() {
                    let _ = root.menu_stop(div(), "youtube-menu-0-0", gpui::rgb(0), cx);
                }
            };
            let button = root.stop("youtube-1-0-settings", cx);
            window.focus(&button, cx);
            frame(root, window, cx);
            root.youtube_open_menu("settings", Page::Main, cx);
            frame(root, window, cx);
            let row = root.stop("youtube-menu-0-0", cx);
            window.focus(&row, cx);
            for _ in 0..2 {
                frame(root, window, cx);
                assert_eq!(window.focused(cx).as_ref(), Some(&row));
            }
            root.youtube_menu_close();
            frame(root, window, cx);
            assert_eq!(window.focused(cx).as_ref(), Some(&button));
        })
    });
}
