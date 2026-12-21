//! The event card of a message, the Events list and the detail dialog drawn in a window: their covers, a click on a
//! description, the description's markup and clamp, and a short window.
use super::super::Root;
use super::{event_cover_key, event_cover_size, event_cover_url, events_modal_heights};
use crate::inline::Position;
use crate::net::{Request, RequestQueue, Update, request_channel};
use gpui::{
    AnyElement, Entity, IntoElement, Modifiers, Render, TestAppContext, VisualTestContext, Window,
    div, point, prelude::*, px, size,
};
use serde_json::json;

const GUILD: u64 = 100;
const CHANNEL: u64 = 500;
const EVENT: u64 = 777;
/// The selection key the card's description is drawn under.
const CARD_KEY: (u64, u32) = (9, 900_000);

#[derive(Clone, Copy)]
enum Show {
    Card,
    Layer,
}

struct Host {
    root: Entity<Root>,
    show: Show,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        crate::ui::motion::begin_frame(true);
        let show = self.show;
        let shown: Vec<AnyElement> = self.root.update(cx, |root, cx| match show {
            Show::Card => root
                .stores
                .scheduled_events
                .get_guild_scheduled_event(EVENT)
                .cloned()
                .map(|event| {
                    div()
                        .w(px(432.))
                        .child(root.scheduled_event_card(&event, None, None, CARD_KEY, cx))
                        .into_any_element()
                })
                .into_iter()
                .collect(),
            Show::Layer => root.guild_events_layer(window, cx),
        });
        div().size_full().relative().children(shown)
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

/// A server the account is in, with a text channel, and one event of it with `description` and `image`.
fn seeded(
    app: &mut TestAppContext,
    description: &str,
    image: &str,
) -> (Entity<Root>, RequestQueue) {
    crate::ui::motion::reset_for_tests();
    crate::ui::motion::freeze(Some(1000.));
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let root = app.new(|cx| Root::new(requests, updates, cx));
    root.update(app, |root, _| {
        root.stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "1", "username": "me"},
                "guilds": [{
                    "id": GUILD.to_string(),
                    "name": "Test Guild",
                    "owner_id": "1",
                    "channels": [{"id": CHANNEL.to_string(), "type": 0, "name": "general"}]
                }]
            }),
        );
        root.stores.dispatch(
            "FETCH_GUILD_EVENT",
            &json!({"guildScheduledEvent": {
                "id": EVENT.to_string(),
                "guild_id": GUILD.to_string(),
                "name": "Movie Night",
                "description": description,
                "scheduled_start_time": "2099-01-01T20:00:00Z",
                "status": 1,
                "entity_type": 3,
                "entity_metadata": {"location": "Online"},
                "image": image,
            }}),
        );
        root.guild = Some(GUILD);
    });
    (root, queue)
}

fn host<'a>(
    app: &'a mut TestAppContext,
    root: &Entity<Root>,
    show: Show,
    height: f32,
) -> (Entity<Host>, &'a mut VisualTestContext) {
    let shown = root.clone();
    let (host, cx) = app.add_window_view(|_, cx| {
        cx.observe(&shown, |_, _, cx| cx.notify()).detach();
        Host { root: shown, show }
    });
    root.update(cx, |root, _| root.viewport = (1280., height));
    cx.simulate_resize(size(px(1280.), px(height)));
    cx.run_until_parked();
    (host, cx)
}

fn show(host: &Entity<Host>, show: Show, cx: &mut VisualTestContext) {
    host.update(cx, |host, cx| {
        host.show = show;
        cx.notify();
    });
    cx.run_until_parked();
}

fn png() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(40, 16, image::Rgb([90, 120, 200]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// Draws a few frames, so a picture decoded while one is drawn is laid out by the next.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
}

/// The height of the cover box `selector` names, to the pixel; the picture in it, once there, fills it exactly.
fn cover_height(selector: &'static str, cx: &mut VisualTestContext) -> f32 {
    settle(cx);
    let cover = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no {selector}"));
    if let Some(picture) = cx.debug_bounds("event-cover-picture") {
        assert_eq!(picture, cover, "the picture of {selector} is not its box");
    }
    f32::from(cover.size.height).round()
}

/// The heights of the three covers: the card's, the list card's and the detail dialog's banner.
fn cover_heights(host: &Entity<Host>, root: &Entity<Root>, cx: &mut VisualTestContext) -> [f32; 3] {
    show(host, Show::Card, cx);
    let card = cover_height("coded-event-cover", cx);
    root.update(cx, |root, cx| root.open_guild_events(cx));
    show(host, Show::Layer, cx);
    let list = cover_height("events-card-cover", cx);
    root.update(cx, |root, cx| root.open_event_detail(EVENT, cx));
    let detail = cover_height("event-detail-cover", cx);
    root.update(cx, |root, cx| {
        root.guild_events = None;
        cx.notify();
    });
    [card, list, detail]
}

#[test]
fn a_click_on_a_description_link_stays_off_the_card_and_a_click_on_its_text_opens_the_event() {
    window_test(|app| {
        let (root, _queue) = seeded(
            app,
            "[site](https://example.com) and plain words after it",
            "",
        );
        let (_host, cx) = host(app, &root, Show::Card, 720.);
        let text = cx
            .debug_bounds("coded-event-description")
            .expect("no description on the card");

        // "site" is the first four characters of the line.
        cx.simulate_click(
            point(text.left() + px(10.), text.top() + px(9.)),
            Modifiers::none(),
        );
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(
                root.leaving.is_some(),
                "the link did not ask before leaving"
            );
            assert!(
                root.guild_events.is_none(),
                "the link click also opened the event"
            );
        });

        root.update(cx, |root, _| root.leaving = None);
        cx.simulate_click(
            point(text.left() + px(200.), text.top() + px(9.)),
            Modifiers::none(),
        );
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.leaving.is_none());
            let open = root
                .guild_events
                .as_ref()
                .expect("a click on the text did not open the event");
            assert_eq!(open.detail.as_ref().map(|detail| detail.event), Some(EVENT));
        });
    });
}

#[test]
fn covers_keep_their_box_before_the_picture_arrives_and_after_its_fetch_fails() {
    window_test(|app| {
        let (root, _queue) = seeded(app, "Bring snacks.", "coverhash");
        let (host, cx) = host(app, &root, Show::Card, 720.);
        // The banner is clamp(100px, 30vh, 240px): 216 in a 720px window.
        let expected = [164., 120., 216.];

        assert_eq!(
            cover_heights(&host, &root, cx),
            expected,
            "before the picture arrives"
        );

        let key = event_cover_key(EVENT, "coverhash", event_cover_size());
        root.update(cx, |root, cx| {
            root.apply_update(
                Update::ImageFailed {
                    key: key.clone(),
                    failure: crate::ui::image_retry::Failure::Permanent,
                    source: None,
                },
                cx,
            );
        });
        assert_eq!(
            cover_heights(&host, &root, cx),
            expected,
            "after the fetch failed"
        );

        root.update(cx, |root, cx| {
            root.apply_update(
                Update::Image {
                    key,
                    bytes: png(),
                    source: None,
                },
                cx,
            )
        });
        assert_eq!(
            cover_heights(&host, &root, cx),
            expected,
            "with the picture"
        );
    });
}

#[test]
fn every_surface_asks_for_one_cover_entry_at_one_size() {
    window_test(|app| {
        let (root, mut queue) = seeded(app, "Bring snacks.", "coverhash");
        let (host, cx) = host(app, &root, Show::Card, 720.);
        let mut wants = root.update(cx, |root, _| root.images.take_wants());
        root.update(cx, |root, cx| root.open_guild_events(cx));
        show(&host, Show::Layer, cx);
        wants.extend(root.update(cx, |root, _| root.images.take_wants()));
        root.update(cx, |root, cx| root.open_event_detail(EVENT, cx));
        cx.run_until_parked();
        wants.extend(root.update(cx, |root, _| root.images.take_wants()));

        let covers: std::collections::BTreeSet<(String, String)> = wants
            .into_iter()
            .filter(|(key, _)| key.starts_with("event-cover:"))
            .collect();
        assert_eq!(
            covers.into_iter().collect::<Vec<_>>(),
            vec![(
                event_cover_key(EVENT, "coverhash", 640),
                event_cover_url(EVENT, "coverhash", 640)
            )],
            "the card, the list and the detail asked for different covers"
        );
        // Opening the list and the detail sent no cover request of their own: the drawing asks.
        let sent: Vec<Request> = std::iter::from_fn(|| queue.try_recv()).collect();
        assert!(
            !sent
                .iter()
                .any(|request| matches!(request, Request::Image { key, .. } if key.starts_with("event-cover:"))),
            "a cover was asked for outside the drawing"
        );
    });
}

#[test]
fn the_cover_size_follows_the_widest_place_and_the_screen_up_to_2048() {
    let sized = |ratio: f32| {
        crate::ui::media_image::set_pixel_ratio(ratio);
        event_cover_size()
    };
    assert_eq!(sized(1.), 640);
    assert_eq!(sized(1.5), 1024);
    assert_eq!(sized(2.), 1280);
    assert_eq!(sized(3.), 2048);
    crate::ui::media_image::set_pixel_ratio(1.);
    assert_ne!(
        event_cover_key(1, "hash", 640),
        event_cover_key(1, "hash", 1280)
    );
    assert_ne!(
        event_cover_key(1, "old", 640),
        event_cover_key(1, "new", 640)
    );
}

/// A time in ms well past any test's clock.
const AHEAD: u64 = 1 << 40;

#[test]
fn a_chat_rebuild_neither_asks_for_nor_touches_covers() {
    window_test(|app| {
        let (root, mut queue) = seeded(app, "Bring snacks.", "keep");
        root.update(app, |root, _| {
            root.stores.dispatch(
                "FETCH_GUILD_EVENT",
                &json!({"guildScheduledEvent": {
                    "id": "778",
                    "guild_id": GUILD.to_string(),
                    "name": "Gone",
                    "scheduled_start_time": "2099-01-02T20:00:00Z",
                    "status": 1,
                    "entity_type": 3,
                    "image": "gone",
                }}),
            );
            root.channel = Some(CHANNEL);
            let message = |id: u64, event: u64| {
                dc_state::Message::from_value(&json!({
                    "id": id.to_string(),
                    "channel_id": CHANNEL.to_string(),
                    "type": 0,
                    "content": format!("https://discord.com/events/{GUILD}/{event}"),
                    "timestamp": "2026-12-18T00:00:00+00:00",
                    "author": {"id": "900", "username": "ada"},
                }))
                .unwrap()
            };
            root.stores
                .messages
                .entry(CHANNEL)
                .or_default()
                .extend([message(11, EVENT), message(12, 778)]);
            let size = event_cover_size();
            // Put in as last drawn far ahead: a draw now would move that time back.
            for (event, image) in [(EVENT, "keep"), (778, "gone")] {
                let key = event_cover_key(event, image, size);
                root.images
                    .remember_url(&key, &event_cover_url(event, image, size));
                root.images.insert_at(
                    key,
                    std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png())),
                    AHEAD,
                );
            }
            let gone = root.images.evict_matching_idle(
                AHEAD,
                0,
                &std::collections::HashSet::new(),
                |key, _| key.starts_with("event-cover:778:"),
            );
            assert_eq!(gone.len(), 1);
        });
        std::iter::from_fn(|| queue.try_recv()).for_each(drop);
        let misses = crate::ui::image_retry::draw_misses();

        root.update(app, |root, _| {
            root.rebuild_rows();
            root.request_coded_links();
        });

        let sent: Vec<Request> = std::iter::from_fn(|| queue.try_recv()).collect();
        assert!(
            !sent
                .iter()
                .any(|request| matches!(request, Request::Image { key, .. } if key.starts_with("event-cover:"))),
            "a rebuild asked for a cover"
        );
        assert_eq!(
            crate::ui::image_retry::draw_misses(),
            misses,
            "a rebuild drew an evicted cover"
        );
        root.update(app, |root, _| {
            assert!(
                root.images
                    .take_wants()
                    .iter()
                    .all(|(key, _)| !key.starts_with("event-cover:")),
                "a rebuild wanted a cover"
            );
            // Still last drawn far ahead, so not idle there: a draw now would have made it idle.
            let idle = root.images.evict_matching_idle(
                AHEAD,
                AHEAD / 2,
                &std::collections::HashSet::new(),
                |key, _| key.starts_with("event-cover:"),
            );
            assert!(idle.is_empty(), "a rebuild drew the cover: {idle:?}");
        });
    });
}

#[test]
fn the_detail_footer_stays_in_a_520px_window() {
    window_test(|app| {
        let long = (1..=40)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (root, _queue) = seeded(app, &long, "coverhash");
        let (_host, cx) = host(app, &root, Show::Layer, 520.);
        root.update(cx, |root, cx| {
            root.open_guild_events(cx);
            root.open_event_detail(EVENT, cx);
        });
        cx.run_until_parked();

        let modal = cx
            .debug_bounds("event-detail-modal")
            .expect("no detail dialog");
        let footer = cx
            .debug_bounds("event-detail-footer")
            .expect("no detail footer");
        // `.outerContainer_dvN-MP` keeps 56px above and below the dialog.
        assert!(f32::from(modal.top()) >= 55.5, "dialog {modal:?} too high");
        assert!(
            f32::from(modal.bottom()) <= 520. - 55.5,
            "dialog {modal:?} past the window"
        );
        assert!(
            footer.top() >= modal.top() && footer.bottom() <= modal.bottom(),
            "footer {footer:?} cut off by the dialog {modal:?}"
        );
        root.read_with(cx, |root, _| {
            let detail = root
                .guild_events
                .as_ref()
                .and_then(|open| open.detail.as_ref())
                .unwrap();
            assert!(
                detail.panel_scroll.max_offset().y > px(100.),
                "the panel does not scroll"
            );
        });
    });
}

#[test]
fn the_events_modal_fits_the_window_and_scrolls_its_cards() {
    window_test(|app| {
        let (root, _queue) = seeded(app, "Bring snacks.", "");
        root.update(app, |root, _| {
            for index in 1..=6_u64 {
                root.stores.dispatch(
                    "FETCH_GUILD_EVENT",
                    &json!({"guildScheduledEvent": {
                        "id": (EVENT + index).to_string(),
                        "guild_id": GUILD.to_string(),
                        "name": format!("Event {index}"),
                        "scheduled_start_time": format!("2099-02-0{index}T20:00:00Z"),
                        "status": 1,
                        "entity_type": 3,
                        "entity_metadata": {"location": "Online"},
                    }}),
                );
            }
        });
        let (_host, cx) = host(app, &root, Show::Layer, 700.);
        root.update(cx, |root, cx| root.open_guild_events(cx));
        cx.run_until_parked();

        let modal = cx.debug_bounds("events-modal").expect("no Events modal");
        let (max_h, _, _) = events_modal_heights(700.);
        assert!(
            f32::from(modal.size.height) <= max_h + 0.5,
            "modal {modal:?} over {max_h}"
        );
        assert!(
            f32::from(modal.top()) >= 23. && f32::from(modal.bottom()) <= 700. - 23.,
            "modal {modal:?} past the window"
        );
        root.read_with(cx, |root, _| {
            let scroll = &root.guild_events.as_ref().unwrap().scroll;
            assert!(
                scroll.max_offset().y > px(400.),
                "the list does not scroll: {:?}",
                scroll.max_offset()
            );
        });
    });
}

#[test]
fn the_card_description_draws_markup_keeps_quotes_as_typed_and_clamps_with_an_ellipsis() {
    window_test(|app| {
        let (root, _queue) = seeded(
            app,
            "**Every one** is welcome\n> note stays\n## Lineup\n- first\n- second\n- third",
            "",
        );
        let (host, cx) = host(app, &root, Show::Card, 720.);
        let block = |index: u32| (CARD_KEY.0, CARD_KEY.1 + index);
        root.read_with(cx, |root, _| {
            let selection = root.selection.borrow();
            // The paragraph's two lines, the heading, then the first item: four lines, the last ending in an
            // ellipsis since more follows.
            assert_eq!(
                selection.drawn_lines(block(0)).unwrap(),
                vec!["Every one is welcome".to_owned(), "> note stays".to_owned()]
            );
            assert_eq!(
                selection.drawn_lines(block(1)).unwrap(),
                vec!["Lineup".to_owned()]
            );
            assert_eq!(
                selection.drawn_lines(block(2)).unwrap(),
                vec!["first\u{2026}".to_owned()]
            );
            assert_eq!(
                selection.drawn_lines(block(3)).unwrap(),
                Vec::<String>::new()
            );
        });
        root.update(cx, |root, _| {
            root.selection.borrow_mut().select_range(
                Position {
                    key: block(0),
                    offset: 0,
                },
                Position {
                    key: block(0),
                    offset: 100,
                },
            );
            assert_eq!(
                root.selection.borrow().selected_blocks_text(),
                "Every one is welcome\n> note stays"
            );
            // The bold run is drawn bold: the same piece the card's description is made of.
            let blocks = dc_markdown::parse_guild_event("**Every one** is welcome");
            let dc_markdown::Block::Paragraph(spans) = &blocks[0] else {
                panic!("not a paragraph: {blocks:?}");
            };
            let piece = root.piece_with_spoiler(
                &spans[0],
                None,
                block(0),
                gpui::Hsla::white(),
                (14., 400., 18.),
            );
            assert_eq!(piece.text, "Every one");
            assert_eq!(piece.font.weight, gpui::FontWeight::BOLD);
        });

        // A blank line kept last shows the ellipsis on its own.
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "FETCH_GUILD_EVENT",
                &json!({"guildScheduledEvent": {
                    "id": EVENT.to_string(),
                    "guild_id": GUILD.to_string(),
                    "name": "Movie Night",
                    "description": "one\ntwo\nthree\n\nfive",
                    "scheduled_start_time": "2099-01-01T20:00:00Z",
                    "status": 1,
                    "entity_type": 3,
                }}),
            );
        });
        show(&host, Show::Card, cx);
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.selection.borrow().drawn_lines(block(0)).unwrap(),
                vec!["one", "two", "three", "\u{2026}"]
            );
        });
    });
}

#[test]
fn an_invite_or_the_events_list_asks_for_no_cover_until_one_is_drawn() {
    window_test(|app| {
        let (root, mut queue) = seeded(app, "Bring snacks.", "");
        let event = json!({
            "id": "778",
            "guild_id": GUILD.to_string(),
            "name": "Launch Party",
            "description": "## Lineup\n**Starts** at 8pm",
            "scheduled_start_time": "2099-01-01T20:00:00Z",
            "status": 1,
            "entity_type": 3,
            "image": "coverhash1"
        });
        root.update(app, |root, cx| {
            root.fetched.insert(
                "invite:evcode".to_owned(),
                json!({
                    "code": "evcode",
                    "guild": {"id": GUILD.to_string(), "name": "Test Guild"},
                    "guild_scheduled_event": event,
                }),
            );
            root.invite_fetched("invite:evcode");
            root.open_guild_events(cx);
            root.guild_events_fetched(&format!("{}{GUILD}", super::LIST_KEY), &json!([event]), cx);
        });
        let sent: Vec<Request> = std::iter::from_fn(|| queue.try_recv()).collect();
        assert!(
            !sent
                .iter()
                .any(|request| matches!(request, Request::Image { key, .. } if key.starts_with("event-cover:"))),
            "a cover was asked for before a card drew it"
        );
        root.update(app, |root, _| {
            let event = root
                .stores
                .scheduled_events
                .get_guild_scheduled_event(778)
                .unwrap()
                .clone();
            assert!(root.event_cover(&event, 120., 8., false).is_some());
            let size = event_cover_size();
            assert_eq!(
                root.images.take_wants(),
                vec![(
                    event_cover_key(778, "coverhash1", size),
                    event_cover_url(778, "coverhash1", size)
                )]
            );
        });
    });
}
