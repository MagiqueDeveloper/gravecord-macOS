//! The YouTube card: a YouTube video in the chat, drawn by the app itself. The official client mounts YouTube's own
//! player here with its own controls (module 265705); this card is the app's own design instead, so it differs from it
//! on purpose.
//!
//! Before Play the card is the poster of the message's own embed, with the title and the channel over it: YouTube is
//! not contacted. Play opens YouTube's player over the poster (`provider_player.rs`) with its controls off, and the
//! row under it is the app's: it speaks to the player by the messages of its iframe API
//! (`dc_webhost::youtube_player`) and shows what the player answers (`session.rs`). `play.rs` carries the messages,
//! keeps one thing playing at a time and holds the volume the app's media share; `view.rs` draws the card and its full
//! screen, `menu.rs` what the player can be set to.
//!
//! The player is a window of its own above everything the app draws, so nothing here lies over the video: the row, its
//! line and the menus are under it. The one thing over it, the picture of the moment under the pointer, is drawn by the
//! player's page (`preview.rs`).

#[cfg(feature = "capture")]
mod demo;
mod menu;
mod play;
mod preview;
#[cfg(all(test, any(windows, target_os = "macos"), feature = "capture"))]
mod root_tests;
mod session;
mod view;

#[cfg(feature = "capture")]
pub(crate) use demo::spot;
pub(super) use play::SILENT;
pub(super) use view::Dress;

use super::embed_layout::{self, Media};
use super::regions;
use super::Root;
use dc_state::{Embed, Id};
use gpui::{Bounds, Context, EntityId, Pixels};
use session::Session;
use std::collections::{HashMap, HashSet};

/// The widest card: that of the audio file card.
const WIDTH: f32 = 432.;
/// The line under the video, and the control row under the line.
const LINE: f32 = 4.;
const ROW: f32 = 40.;
/// Posters whose colour is kept.
const MAX_TINTS: usize = 256;

/// The video of an embed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Video {
    id: String,
    /// The page a title opens.
    page: String,
    /// The address the player is made from: a video, with its start and its playlist.
    source: String,
}

impl Video {
    /// The YouTube video of `embed`, when it is drawn as a card. `None` leaves the embed as it is drawn without one.
    pub(super) fn of_embed(embed: &Embed, hide_media: bool) -> Option<Self> {
        if embed.provider.as_deref() != Some("YouTube")
            || embed_layout::media(embed, hide_media) != Media::Video
        {
            return None;
        }
        let video = embed.video.as_ref()?;
        if video.proxy_url.is_some() {
            return None;
        }
        let page = embed.url.as_deref().filter(|page| !page.is_empty());
        let source = [Some(video.url.as_str()), page]
            .into_iter()
            .flatten()
            .find(|url| dc_webhost::youtube::embed_url(url).is_some())?;
        let player = reqwest::Url::parse(&dc_webhost::youtube::embed_url(source)?).ok()?;
        Some(Self {
            id: player.path_segments()?.next_back()?.to_owned(),
            page: page.unwrap_or(source).to_owned(),
            source: source.to_owned(),
        })
    }

    /// Whether the player goes on to other videos, so that a length it tells may be another's.
    fn playlist(&self) -> bool {
        self.source.contains("list=")
    }
}

/// The name a card's player goes by (`ProviderPlayer::key`).
fn card_key(message: Id, index: usize) -> String {
    format!("embed:{message}:{index}")
}

fn poster_height(width: f32) -> f32 {
    (width * 9. / 16.).round()
}

/// The card that plays, with all its row needs once the message is out of sight.
struct Playing {
    key: String,
    video: Video,
    title: String,
    tint: [u8; 3],
    session: Session,
}

/// The full screen of the card that plays.
#[derive(Clone, Copy, Debug)]
struct Full {
    /// The window was made full screen for it, and goes back with it.
    window: bool,
}

/// The picture of the moment under the pointer.
#[derive(Default)]
struct Peek {
    /// The share of the line the pointer is at, while it is on it.
    share: Option<f64>,
    /// What the player's page was told last; empty while it shows nothing.
    told: String,
    /// The page was told a moment ago and is told again a moment later, not for every move of the pointer.
    rests: bool,
    /// The page has the app's font.
    font: bool,
}

#[derive(Default)]
pub(super) struct Cards {
    playing: Option<Playing>,
    /// The colour of each poster; `None` while it is read.
    tints: HashMap<String, Option<[u8; 3]>>,
    /// The lengths of the videos that played, by their id.
    lengths: HashMap<String, u64>,
    /// The cards whose video played to its end, and those YouTube did not let play here.
    over: HashSet<String>,
    refused: HashSet<String>,
    menu: Option<menu::Menu>,
    full: Option<Full>,
    /// Escape was pressed in the player's page.
    leave_full: bool,
    /// The card's keys pressed there, which wait for the window.
    keys: Vec<&'static str>,
    /// Where the line was drawn last, and whether the pointer is over it.
    line: Bounds<Pixels>,
    line_over: bool,
    /// Whether the pointer was in the window when the line was drawn last, and the window's scale.
    inside: bool,
    scale: f32,
    peek: Peek,
    /// The views that drew the card that plays since the last wake; `None` is the main view.
    drawn: HashSet<Option<EntityId>>,
    /// What the views show of it.
    shown: Option<session::Look>,
    watching: bool,
    /// Something of the app's own played at the last look, and the video did.
    others: bool,
    sounded: bool,
    #[cfg(feature = "capture")]
    log: Vec<String>,
}

impl Cards {
    fn is_playing(&self, key: &str) -> bool {
        self.playing
            .as_ref()
            .is_some_and(|playing| playing.key == key)
    }

    /// The radius of the player's upper corners, when a card plays.
    pub(super) fn corners(&self) -> Option<f32> {
        self.playing
            .as_ref()
            .map(|_| super::theme_radii().sm_or(8.))
    }

    /// The colour of the card with the poster `key`; its poster is to be read when nothing is known of it.
    fn tint(&mut self, key: &str) -> (Option<[u8; 3]>, bool) {
        if let Some(tint) = self.tints.get(key) {
            return (*tint, false);
        }
        if self.tints.len() >= MAX_TINTS {
            self.tints.clear();
        }
        self.tints.insert(key.to_owned(), None);
        (None, true)
    }

    /// The card that plays closed: its menu and its full screen go with it.
    pub(super) fn close(&mut self) {
        self.playing = None;
        self.menu = None;
        self.shown = None;
        self.line_over = false;
        self.peek = Peek::default();
        self.sounded = false;
        self.keys.clear();
        self.leave_full = self.full.is_some();
    }
}

/// The height of the embed's card in a chat `width` wide, for a message that was not drawn yet; `None` when the embed is
/// not drawn as one.
pub(super) fn estimate(embed: &Embed, width: f32) -> Option<f32> {
    Video::of_embed(embed, false)?;
    // `my` between two embeds, as `embeds()` lays them.
    Some(poster_height(WIDTH.min(width)) + 8.)
}

/// What the card that plays is taller by.
pub(super) const PLAYING_EXTRA: f32 = LINE + ROW;

impl Root {
    /// Whether a card of `message` plays.
    pub(super) fn youtube_plays_in(&self, message: Id) -> bool {
        self.youtube_cards.borrow().playing.as_ref().is_some_and(|playing| {
            playing
                .key
                .strip_prefix("embed:")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(id, _)| id == message.to_string())
        })
    }

    pub(super) fn youtube_menu_open(&self) -> bool {
        self.youtube_cards.borrow().menu.is_some()
    }

    pub(super) fn youtube_full_open(&self) -> bool {
        self.youtube_cards.borrow().full.is_some()
    }

    pub(super) fn youtube_menu_close(&mut self) {
        self.youtube_cards.borrow_mut().menu = None;
    }

    /// Another channel opened: its cards are as they were before Play again.
    pub(super) fn youtube_left_channel(&mut self) {
        let mut cards = self.youtube_cards.borrow_mut();
        cards.over.clear();
        cards.refused.clear();
    }

    /// Redraws the views the card that plays was drawn in since the last wake, and nothing else.
    fn wake_youtube(&self, cx: &mut Context<Self>) {
        let drawn = std::mem::take(&mut self.youtube_cards.borrow_mut().drawn);
        if drawn.contains(&None) {
            regions::wake_main(cx);
        }
        let views: Vec<EntityId> = drawn.into_iter().flatten().collect();
        regions::wake_views(cx, &views);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn embed(value: serde_json::Value) -> Embed {
        Embed::list(&json!([value]), Some(1)).remove(0)
    }

    fn youtube(page: &str, video: &str) -> Embed {
        embed(json!({
            "type": "video", "url": page, "title": "A video",
            "provider": {"name": "YouTube", "url": "https://www.youtube.com"},
            "thumbnail": {"url": "https://i.ytimg.com/vi/a/maxresdefault.jpg", "width": 1280, "height": 720},
            "video": {"url": video, "width": 1280, "height": 720}
        }))
    }

    #[test]
    fn a_youtube_video_is_a_card_and_other_embeds_are_not() {
        let page = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let player = "https://www.youtube.com/embed/dQw4w9WgXcQ";
        let video = Video::of_embed(&youtube(page, player), false).expect("a card");
        assert_eq!(video.id, "dQw4w9WgXcQ");
        assert_eq!((video.page.as_str(), video.source.as_str()), (page, player));
        assert!(!video.playlist());
        // The start of a link is in the player's address already, a Short's page only names the video.
        let short = "https://www.youtube.com/shorts/dQw4w9WgXcQ";
        let video = Video::of_embed(&youtube(short, short), false).expect("a card");
        assert_eq!(video.id, "dQw4w9WgXcQ");
        let list = format!("{player}?list=PLabc");
        assert!(
            Video::of_embed(&youtube(page, &list), false)
                .expect("a card")
                .playlist()
        );

        assert_eq!(Video::of_embed(&youtube(page, player), true), None);
        let channel = youtube("https://www.youtube.com/@channel", "https://example.com/v");
        assert_eq!(Video::of_embed(&channel, false), None);
        for provider in ["TikTok", "Twitch"] {
            let mut other = youtube(page, player);
            other.provider = Some(provider.into());
            assert_eq!(Video::of_embed(&other, false), None, "{provider}");
        }
    }

    #[test]
    fn the_estimate_is_the_poster_as_wide_as_the_chat_lets_it() {
        let video = youtube(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
        );
        assert_eq!(estimate(&video, 900.), Some(243. + 8.));
        assert_eq!(estimate(&video, 320.), Some(180. + 8.));
        assert_eq!(estimate(&embed(json!({"type": "rich", "title": "t"})), 900.), None);
    }

    #[test]
    fn a_poster_is_read_once() {
        let mut cards = Cards::default();
        assert_eq!(cards.tint("a"), (None, true));
        assert_eq!(cards.tint("a"), (None, false));
        cards.tints.insert("a".into(), Some([1, 2, 3]));
        assert_eq!(cards.tint("a"), (Some([1, 2, 3]), false));
        for poster in 0..MAX_TINTS {
            cards.tint(&poster.to_string());
        }
        assert!(cards.tints.len() <= MAX_TINTS);
    }
}
