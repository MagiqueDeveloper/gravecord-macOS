//! The Spotify card: a Spotify link in the chat, drawn by the app itself. The official client mounts Spotify's web
//! player here (module 628137); this card is the app's own design instead, so it differs from it on purpose.
//!
//! The message's own embed gives the first frame its title, artist and cover, at the card's final size. The rest
//! (lengths, the 30 second previews, the songs of a list) comes from Spotify's public embed page
//! (`net/spotify_embed.rs`), asked for once per link when its card is first drawn. The preview plays through the same
//! engine as voice messages and audio files, so one thing plays at a time, on the chosen output device, with their
//! volume and mute (`play.rs`). `view.rs` draws the card.

#[cfg(feature = "capture")]
mod demo;
mod links;
mod play;
#[cfg(all(test, feature = "capture"))]
mod root_tests;
mod view;

pub(super) use links::{Link, fallback_links};
pub(super) use view::{glyph, opaque, white};

use super::{Root, regions};
use crate::net::Request;
use crate::net::spotify_embed::{Answer, Page, Track};
use gpui::{Context, EntityId};
use links::Kind;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

const ROW: f32 = 40.;
/// The space over and under the songs of a list.
const LIST_PADDING: f32 = 6.;
/// The songs in view; the half one says that the list goes on.
const ROWS: f32 = 5.5;
/// A page that did not load is asked for again when its card is drawn this long after.
const RETRY: Duration = Duration::from_secs(30);
/// The links whose pages are kept.
const MAX_CARDS: usize = 128;
/// `Update::Fetched` key of a page, followed by `<kind>/<id>`.
const PAGE_KEY: &str = "spotify-embed:";
/// The card before its cover is in, and the card of a link without one: dark in both themes, as every card is.
pub(super) const NEUTRAL: [u8; 3] = [0x2c, 0x2c, 0x33];
/// The quieter text: white at this opacity.
const QUIET: f32 = 0.72;

enum Loaded {
    Loading,
    Ready(Rc<Page>),
    Gone,
    Failed(Instant),
}

/// How a card stands apart from its page's contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Usual,
    Gone,
    Failed,
}

/// What is kept of one link, shared by every card that shows it.
struct Card {
    page: Loaded,
    /// The card's colour, once the cover was read.
    tint: Option<[u8; 3]>,
    reading_cover: bool,
    /// When the cover was first drawn, for its fade.
    cover_at: Option<f64>,
    /// The height of the song list, decided by the first frame so that nothing moves when the page arrives.
    list: Option<f32>,
    chosen: usize,
    scroll: f32,
    seen: u64,
}

#[derive(Default)]
pub(super) struct Cards {
    cards: HashMap<Link, Card>,
    tick: u64,
    /// Play was pressed on a card whose page was still loading.
    waiting: Option<Link>,
    /// The song whose preview was started last.
    playing: Option<(Link, usize)>,
    /// The views that drew a card since the last wake; `None` is the main view.
    drawn: HashSet<Option<EntityId>>,
    watching: bool,
    /// The whole song asked of Spotify: the request and the device's name.
    whole: Option<(u64, String)>,
    whole_count: u64,
}

impl Cards {
    fn page(&self, link: &Link) -> Option<Rc<Page>> {
        match &self.cards.get(link)?.page {
            Loaded::Ready(page) => Some(page.clone()),
            _ => None,
        }
    }

    /// The song the card of `link` stands at.
    fn chosen(&self, link: &Link) -> usize {
        self.cards.get(link).map_or(0, |card| card.chosen)
    }

    /// The card of `link`, made when it is not known, and whether its page must be asked for.
    fn touch(&mut self, link: &Link, now: Instant) -> (&mut Card, bool) {
        self.tick += 1;
        if !self.cards.contains_key(link) && self.cards.len() >= MAX_CARDS {
            let busy = self.playing.as_ref().map(|(link, _)| link);
            let oldest = self
                .cards
                .iter()
                .filter(|(link, _)| Some(*link) != busy)
                .min_by_key(|(_, card)| card.seen)
                .map(|(link, _)| link.clone());
            if let Some(oldest) = oldest {
                self.cards.remove(&oldest);
            }
        }
        let mut ask = false;
        let card = self.cards.entry(link.clone()).or_insert_with(|| {
            ask = true;
            Card {
                page: Loaded::Loading,
                tint: None,
                reading_cover: false,
                cover_at: None,
                list: None,
                chosen: 0,
                scroll: 0.,
                seen: 0,
            }
        });
        if matches!(card.page, Loaded::Failed(at) if now.duration_since(at) >= RETRY) {
            card.page = Loaded::Loading;
            ask = true;
        }
        card.seen = self.tick;
        (card, ask)
    }

    /// Another channel opened: nothing waits to play any more, and a list takes the size of its page.
    fn left_channel(&mut self) {
        self.waiting = None;
        self.playing = None;
        for card in self.cards.values_mut() {
            card.list = None;
        }
    }
}

impl Root {
    fn ask_spotify_page(&self, link: &Link) {
        let _ = self.requests.send(Request::SpotifyEmbed {
            key: format!("{PAGE_KEY}{}", link.path()),
            page: link.path(),
        });
    }

    /// The answer of a page; false when `key` is not one of a Spotify page.
    pub(super) fn spotify_page_fetched(
        &mut self,
        key: &str,
        body: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = key.strip_prefix(PAGE_KEY) else {
            return false;
        };
        if let Some(link) = Link::from_url(&format!("https://open.spotify.com/{path}")) {
            let answer = serde_json::from_value(body.clone()).unwrap_or(Answer::Failed);
            self.spotify_page_arrived(&link, answer, cx);
        }
        true
    }

    fn spotify_page_arrived(&mut self, link: &Link, answer: Answer, cx: &mut Context<Self>) {
        let cards = self.spotify_cards.get_mut();
        let Some(card) = cards.cards.get_mut(link) else {
            return;
        };
        card.page = match answer {
            Answer::Page(page) => {
                // The first song that plays is the one the play button starts.
                card.chosen = page
                    .tracks
                    .iter()
                    .position(|track| track.preview.is_some())
                    .unwrap_or(0);
                Loaded::Ready(Rc::new(page))
            }
            Answer::Gone => Loaded::Gone,
            Answer::Failed => Loaded::Failed(Instant::now()),
        };
        let chosen = card.chosen;
        if cards.waiting.take_if(|waiting| *waiting == *link).is_some() {
            self.spotify_play(link, chosen, cx);
        }
        self.wake_spotify_cards(cx);
    }

    fn retry_spotify_page(&mut self, link: &Link, cx: &mut Context<Self>) {
        if let Some(card) = self.spotify_cards.get_mut().cards.get_mut(link) {
            card.page = Loaded::Loading;
            self.ask_spotify_page(link);
        }
        self.wake_spotify_cards(cx);
    }

    /// Redraws the views a card was drawn in since the last wake, and nothing else.
    fn wake_spotify_cards(&mut self, cx: &mut Context<Self>) {
        let drawn = std::mem::take(&mut self.spotify_cards.get_mut().drawn);
        if drawn.contains(&None) {
            cx.notify();
        } else {
            let views: Vec<EntityId> = drawn.into_iter().flatten().collect();
            regions::wake_views(cx, &views);
        }
    }
}

/// The embed's title without what Spotify puts round it for search engines
/// (`Listen to Alfredo 2 - Album by Freddie Gibbs | Spotify`).
fn clean_title(title: &str) -> String {
    let title = title.trim();
    let title = title.strip_suffix("| Spotify").unwrap_or(title).trim();
    let bare = title.strip_prefix("Listen to ").unwrap_or(title);
    for mark in [
        " - song and lyrics by ",
        " - Album by ",
        " - Single by ",
        " - EP by ",
        " - Compilation by ",
    ] {
        if let Some(at) = bare.rfind(mark) {
            return bare[..at].to_owned();
        }
    }
    title.to_owned()
}

/// The artist, show or publisher in the description of a Spotify embed (`Rick Astley · Whenever You Need Somebody ·
/// Song · 1987`, `Podcast · NPR · ...`).
fn second_line(kind: Kind, description: &str) -> Option<String> {
    let mut parts = description
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let first = parts.next()?;
    let named = match kind {
        Kind::Track | Kind::Album | Kind::Episode => first,
        Kind::Show | Kind::Playlist if first.eq_ignore_ascii_case(kind.label()) => parts.next()?,
        Kind::Show | Kind::Playlist | Kind::Artist => return None,
    };
    (!named.eq_ignore_ascii_case(kind.label())).then(|| named.to_owned())
}

/// The number of songs in the description of a list (`Freddie Gibbs · Album · 2025 · 14 songs`).
fn listed_songs(description: &str) -> Option<usize> {
    description.split('·').find_map(|part| {
        let (count, word) = part.trim().split_once(' ')?;
        matches!(
            word,
            "song" | "songs" | "item" | "items" | "track" | "tracks"
        )
        .then(|| count.replace(',', "").parse().ok())
        .flatten()
    })
}

/// The height of the song list for `songs` songs; for an unknown number, that of a long list.
fn list_height(songs: Option<usize>) -> f32 {
    let most = LIST_PADDING + ROWS * ROW;
    songs.map_or(most, |songs| {
        (songs.max(1) as f32 * ROW + 2. * LIST_PADDING).min(most)
    })
}

/// `3:33` for a song, `42 min` or `1 hr 12 min` for an episode.
fn length(track: &Track) -> String {
    let seconds = track.duration_ms / 1000;
    if !track.episode {
        return super::audio_attachment::clock(seconds as f64);
    }
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => dc_intl::msg!("spotify.minutes", minutes = minutes),
        (hours, 0) => dc_intl::msg!("spotify.hours", hours = hours),
        (hours, minutes) => dc_intl::msg!("spotify.hours-minutes", hours = hours, minutes = minutes),
    }
}

/// The third line: what the link is, and how long or how many.
fn facts(kind: Kind, page: Option<&Page>, songs: Option<usize>) -> String {
    let mut parts = vec![dc_intl::tr(kind.label()).to_owned()];
    if kind.is_list() {
        // Spotify's page stops at 50 or 100 songs of a playlist, so only the embed knows how many it has.
        let on_page = page.map(|page| page.tracks.len());
        if let Some(songs) = songs.or(on_page.filter(|_| kind == Kind::Album)) {
            parts.push(dc_intl::msg!("spotify.songs", songs = songs));
        }
    } else if let Some(page) = page {
        let date = page
            .date
            .as_deref()
            .and_then(|date| chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok());
        if let Some(date) = date.filter(|_| kind != Kind::Track) {
            parts.push(super::timestamps::date_words(date, "yMMMd"));
        }
        if let Some(track) = page.tracks.first().filter(|track| track.duration_ms > 0) {
            parts.push(length(track));
        }
    }
    parts.join(" · ")
}

fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let luminance = |rgb: [f32; 3]| {
        crate::plugins::client_theme::relative_luminance(rgb.map(|v| v.round() as u8))
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `rgb`, darkened until the quieter text reads on it (4.5 to 1), also on the row under the pointer.
fn readable(rgb: [u8; 3]) -> [u8; 3] {
    let mut card = rgb.map(f32::from);
    for _ in 0..40 {
        let text = card.map(|v| v + (255. - v) * QUIET);
        if contrast(text, card) >= 4.8 {
            break;
        }
        card = card.map(|v| v * 0.94);
    }
    card.map(|v| v as u8)
}

/// The colour a cover gives its card: its leading colour that is not a grey, else its leading one.
pub(super) fn cover_tint(bytes: &[u8]) -> Option<[u8; 3]> {
    let picture = image::load_from_memory(bytes).ok()?;
    let palette = crate::palette::avatar_palette(picture.to_rgba8().as_raw());
    palette
        .iter()
        .find(|[r, g, b]| r.max(g).max(b) - r.min(g).min(b) >= 40)
        .or(palette.first())
        .copied()
        .map(readable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_names_the_song_from_discords_embed() {
        for (written, shown) in [
            ("Never Gonna Give You Up", "Never Gonna Give You Up"),
            (
                "Listen to Alfredo 2 - Album by Freddie Gibbs | Spotify",
                "Alfredo 2",
            ),
            (
                "Never Gonna Give You Up - song and lyrics by Rick Astley | Spotify",
                "Never Gonna Give You Up",
            ),
            ("Listen to Your Heart", "Listen to Your Heart"),
        ] {
            assert_eq!(clean_title(written), shown);
        }
        let song = "Rick Astley · Whenever You Need Somebody · Song · 1987";
        assert_eq!(
            second_line(Kind::Track, song).as_deref(),
            Some("Rick Astley")
        );
        assert_eq!(
            second_line(Kind::Show, "Podcast · NPR · The news").as_deref(),
            Some("NPR")
        );
        assert_eq!(second_line(Kind::Playlist, "Songs for a long drive"), None);
        assert_eq!(second_line(Kind::Artist, "Artist · 89.3M listeners"), None);
    }

    #[test]
    fn a_list_has_its_final_height_before_its_songs_are_known() {
        let songs = listed_songs("Freddie Gibbs · Album · 2025 · 14 songs");
        assert_eq!(songs, Some(14));
        assert_eq!(listed_songs("Someone · Single · 2025 · 1 song"), Some(1));
        assert_eq!(listed_songs("Playlist · Someone · 1,204 items"), Some(1204));
        assert_eq!(listed_songs("99 songs about things"), None);
        assert_eq!(list_height(None), list_height(Some(14)));
        assert_eq!(list_height(Some(1)), ROW + 2. * LIST_PADDING);

        let link = Link::from_url("https://open.spotify.com/album/abc").unwrap();
        let mut cards = Cards::default();
        let (card, ask) = cards.touch(&link, Instant::now());
        assert!(ask);
        card.list = Some(list_height(None));
        card.page = Loaded::Ready(Rc::new(Page::default()));
        let (card, ask) = cards.touch(&link, Instant::now());
        assert!(!ask, "a page is asked for once");
        assert_eq!(card.list, Some(list_height(None)));
        cards.left_channel();
        assert_eq!(cards.cards[&link].list, None);
    }

    #[test]
    fn a_page_that_failed_is_asked_for_again_after_a_while() {
        let link = Link::from_url("https://open.spotify.com/track/abc").unwrap();
        let mut cards = Cards::default();
        let now = Instant::now();
        cards.touch(&link, now).0.page = Loaded::Failed(now);
        assert!(!cards.touch(&link, now + Duration::from_secs(5)).1);
        assert!(cards.touch(&link, now + RETRY).1);
        cards.cards.get_mut(&link).unwrap().page = Loaded::Gone;
        assert!(!cards.touch(&link, now + RETRY * 9).1);
    }

    #[test]
    fn the_pages_kept_are_the_ones_seen_last_and_the_one_that_plays() {
        let link =
            |i: usize| Link::from_url(&format!("https://open.spotify.com/track/a{i}")).unwrap();
        let mut cards = Cards::default();
        for i in 0..MAX_CARDS {
            cards.touch(&link(i), Instant::now());
        }
        cards.playing = Some((link(0), 0));
        cards.touch(&link(MAX_CARDS), Instant::now());
        assert_eq!(cards.cards.len(), MAX_CARDS);
        assert!(cards.cards.contains_key(&link(0)));
        assert!(!cards.cards.contains_key(&link(1)));
    }

    #[test]
    fn the_third_line_says_what_the_link_is() {
        let mut page = Page {
            tracks: vec![Track {
                duration_ms: 213_573,
                ..Default::default()
            }],
            date: Some("2026-12-18".to_owned()),
            ..Default::default()
        };
        assert_eq!(facts(Kind::Track, None, None), "Song");
        assert_eq!(facts(Kind::Track, Some(&page), None), "Song · 3:33");
        assert_eq!(facts(Kind::Album, Some(&page), None), "Album · 1 song");
        assert_eq!(facts(Kind::Playlist, Some(&page), None), "Playlist");
        assert_eq!(facts(Kind::Playlist, None, Some(80)), "Playlist · 80 songs");
        assert_eq!(facts(Kind::Artist, None, None), "Artist");
        page.tracks[0].episode = true;
        page.tracks[0].duration_ms = 72 * 60_000;
        assert_eq!(
            facts(Kind::Episode, Some(&page), None),
            "Episode · Dec 18, 2026 · 1 hr 12 min"
        );
    }

    #[test]
    fn the_text_reads_on_a_card_of_any_colour() {
        for r in (0..=255).step_by(51) {
            for g in (0..=255).step_by(51) {
                for b in (0..=255).step_by(51) {
                    let card = readable([r as u8, g as u8, b as u8]).map(f32::from);
                    // The lightest place quiet text stands on: the row under the pointer, on the list's shade.
                    let row = card.map(|v| v * (1. - 0.18));
                    let hovered = row.map(|v| v + 0.1 * (255. - v));
                    let quiet = |on: [f32; 3]| on.map(|v| v + (255. - v) * QUIET);
                    assert!(contrast(quiet(card), card) >= 4.5, "{r} {g} {b}");
                    assert!(contrast(quiet(hovered), hovered) >= 4.5, "row {r} {g} {b}");
                }
            }
        }
        assert_eq!(readable([20, 20, 60]), [20, 20, 60], "a dark one is kept");
    }
}
