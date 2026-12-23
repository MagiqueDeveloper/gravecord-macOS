//! The card in the app's own view: what its buttons do and what the page's arrival leaves in place.

use super::links::Link;
use super::{Answer, Page, Track};
use crate::net::{Request, RequestQueue, request_channel};
use crate::ui::Root;
use dc_state::Embed;
use dc_voice::voice_player::Clip;
use gpui::{
    AppContext, AvailableSpace, Context, Entity, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement, Pixels, PlatformInput, Render, Size, Styled,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use std::sync::Arc;

const SONG: &str = "https://open.spotify.com/track/abc";
const ALBUM: &str = "https://open.spotify.com/album/abc";

fn root(cx: &mut TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let cx = cx.add_empty_window();
    let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
    (root, queue, cx)
}

fn link(url: &str) -> Link {
    Link::from_url(url).unwrap()
}

/// A page of `songs` songs whose previews are files that do not exist, so that nothing is fetched.
fn page(songs: usize) -> Answer {
    Answer::Page(Page {
        title: "A title".into(),
        subtitle: "Someone".into(),
        tracks: (0..songs)
            .map(|song| Track {
                id: format!("s{song}"),
                title: format!("Song {song}"),
                duration_ms: 200_000,
                preview: Some(format!("file:no-such-preview-{song}")),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    })
}

/// Lays the card out as the chat does and says how large it is.
fn drawn(
    root: &Entity<Root>,
    link: &Link,
    embed: Option<&Embed>,
    cx: &mut VisualTestContext,
) -> Size<Pixels> {
    let mut measured = Size::default();
    cx.draw(
        point(px(0.), px(0.)),
        size(AvailableSpace::MinContent, AvailableSpace::MinContent),
        |window, cx| {
            let mut card = root.update(cx, |root, cx| {
                root.spotify_card(1, 0, link, embed, false, cx)
                    .into_any_element()
            });
            measured = card.layout_as_root(
                size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                window,
                cx,
            );
            div().size_full().child(div())
        },
    );
    measured
}

fn pages_asked(queue: &mut RequestQueue) -> Vec<String> {
    std::iter::from_fn(|| queue.try_recv())
        .filter_map(|request| match request {
            Request::SpotifyEmbed { page, .. } => Some(page),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn the_card_keeps_its_size_when_its_page_arrives(cx: &mut TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    let short = Embed {
        title: Some("A title".into()),
        description: Some("Someone · Album · 2025 · 3 songs".into()),
        ..Default::default()
    };
    for (url, embed, songs) in [
        (SONG, None, 1),
        (ALBUM, Some(&short), 3),
        ("https://open.spotify.com/album/long", None, 14),
        ("https://open.spotify.com/playlist/abc", None, 50),
    ] {
        let link = link(url);
        let before = drawn(&root, &link, embed, cx);
        assert!(before.height > px(100.), "{url}");
        root.update(cx, |root, cx| {
            root.spotify_page_arrived(&link, page(songs), cx)
        });
        assert_eq!(drawn(&root, &link, embed, cx), before, "{url}");
        for answer in [Answer::Gone, Answer::Failed] {
            root.update(cx, |root, cx| root.spotify_page_arrived(&link, answer, cx));
            assert_eq!(drawn(&root, &link, embed, cx), before, "{url}");
        }
        assert_eq!(pages_asked(&mut queue), [link.path()], "asked for once");
    }
}

#[gpui::test]
fn play_pressed_while_the_page_loads_plays_when_it_is_in(cx: &mut TestAppContext) {
    let (root, _queue, cx) = root(cx);
    let link = link(SONG);
    drawn(&root, &link, None, cx);
    root.update(cx, |root, cx| {
        root.spotify_toggle(&link, cx);
        assert!(root.spotify_sound(&link, 0).loading);
        root.spotify_page_arrived(&link, page(1), cx);
        let cards = root.spotify_cards.borrow();
        assert_eq!(cards.waiting, None);
        assert_eq!(cards.playing, Some((link.clone(), 0)));
    });
}

#[gpui::test]
fn a_second_press_takes_back_a_play_that_still_loads(cx: &mut TestAppContext) {
    let (root, _queue, cx) = root(cx);
    let link = link(SONG);
    drawn(&root, &link, None, cx);
    root.update(cx, |root, cx| {
        root.spotify_toggle(&link, cx);
        root.spotify_toggle(&link, cx);
        root.spotify_page_arrived(&link, page(1), cx);
        assert_eq!(root.spotify_cards.borrow().playing, None);
        assert!(!root.spotify_sound(&link, 0).loading);
    });
}

#[gpui::test]
fn another_channel_ends_the_preview_and_the_wait_for_one(cx: &mut TestAppContext) {
    let (root, _queue, cx) = root(cx);
    let (song, album) = (link(SONG), link(ALBUM));
    drawn(&root, &song, None, cx);
    drawn(&root, &album, None, cx);
    root.update(cx, |root, cx| {
        root.spotify_page_arrived(&song, page(1), cx);
        root.spotify_play(&song, 0, cx);
        root.media_left_channel();
        assert!(!root.spotify_sound(&song, 0).loading);
        assert_eq!(root.spotify_cards.borrow().playing, None);

        root.spotify_toggle(&album, cx);
        root.media_left_channel();
        root.spotify_page_arrived(&album, page(3), cx);
        assert_eq!(root.spotify_cards.borrow().playing, None);
    });
}

#[gpui::test]
fn a_preview_and_a_providers_player_end_each_other(cx: &mut TestAppContext) {
    let (root, _queue, cx) = root(cx);
    let link = link(SONG);
    drawn(&root, &link, None, cx);
    root.update(cx, |root, cx| {
        root.spotify_page_arrived(&link, page(1), cx);
        let video = || "https://www.youtube.com/embed/abc".to_owned();
        root.provider_play("embed:1:0".into(), video(), cx);
        root.spotify_play(&link, 0, cx);
        assert!(!root.provider_playing("embed:1:0"));
        assert!(root.spotify_sound(&link, 0).loading);
        root.provider_play("embed:1:0".into(), video(), cx);
        assert!(root.provider_playing("embed:1:0"));
        assert!(!root.spotify_sound(&link, 0).loading);
    });
}

/// A window with nothing but the card in it.
struct Alone {
    root: Entity<Root>,
    link: Link,
}

impl Render for Alone {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let link = self.link.clone();
        self.root.update(cx, |root, cx| {
            root.spotify_card(1, 0, &link, None, false, cx)
        })
    }
}

#[gpui::test]
fn a_click_on_the_bar_faster_than_a_frame_moves_the_preview_once(cx: &mut TestAppContext) {
    let (root, _queue, cx) = root(cx);
    let link = link(SONG);
    drawn(&root, &link, None, cx);
    let key = super::play::sound_key(&link, 0);
    root.update(cx, |root, cx| {
        root.spotify_page_arrived(&link, page(1), cx);
        let bytes = include_bytes!("../../../../tests/fixtures/voice_message.ogg");
        let clip = Arc::new(Clip::from_ogg(bytes).expect("decodes"));
        root.voice_hub.borrow_mut().preload(&key, clip);
    });
    let (_, cx) = cx.add_window_view(|_, _| Alone {
        root: root.clone(),
        link: link.clone(),
    });
    cx.run_until_parked();
    let bar = root.read_with(cx, |root, _| root.voice_hub.borrow_mut().pill(&key).bar);
    assert!(bar.size.width > px(50.), "{bar:?}");
    let position = bar.center();
    cx.update(|window, cx| {
        for event in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            window.dispatch_event(event, cx);
        }
    });
    root.read_with(cx, |root, _| {
        let mut hub = root.voice_hub.borrow_mut();
        let pill = hub.pill(&key);
        assert!(pill.drag.is_none(), "the bar follows the pointer no more");
        assert!((pill.cached - 3.).abs() < 0.1, "{}", pill.cached);
    });
}
