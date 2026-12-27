//! What the Spotify card plays: the 30 second previews, through the engine of the voice messages and audio files, and
//! the whole song on the viewer's own Spotify device, through the account connected to Discord.
//!
//! A small watch runs while a preview loads or plays, so that it starts, ends and goes on to the next song of its list
//! also while its card is scrolled away. It redraws ten times a second, and only the views the card is drawn in.

use super::links::{Kind, Link};
use crate::net::Request;
use crate::net::spotify_embed::{Page, Track};
use crate::spotify::{Command, FailureReason, Operation, Reply};
use crate::ui::voice_message::{Load, SPOTIFY_KEY};
use crate::ui::{Root, motion};
use dc_state::spotify::{Play, Resource};
use gpui::Context;
use std::time::Duration;

/// The length of a song's preview, until the sound itself is there.
const PREVIEW_SECONDS: f64 = 30.;
const TICK: Duration = Duration::from_millis(100);
/// The engine answers a play a moment later: the watch ends after this many quiet ticks in a row.
const QUIET_TICKS: u32 = 5;
/// The next song of a list is loaded when the one that plays has this many seconds left.
const READ_AHEAD: f64 = 8.;
/// The requests of the card, apart from the numbers `spotify_activity.rs` counts.
const WHOLE_REQUESTS: u64 = 1 << 62;

/// The sound of a card's song as this frame shows it.
pub(super) struct Sound {
    /// Its key in the engine and among the loaded sounds.
    pub key: String,
    pub playing: bool,
    /// Play was pressed and the sound is not there yet.
    pub loading: bool,
    pub failed: bool,
    /// The output device refused it.
    pub silent: bool,
    pub position: f64,
    pub seconds: f64,
}

impl Sound {
    /// Whether the card's song plays, is about to, or stands in the middle.
    pub(super) fn started(&self) -> bool {
        self.playing || self.loading || self.position > 0.
    }
}

pub(super) fn sound_key(link: &Link, index: usize) -> String {
    format!("{SPOTIFY_KEY}{}:{index}", link.path())
}

/// The nearest song with a preview before (`by` -1) or after (`by` 1) the one at `index`.
pub(super) fn neighbour(tracks: &[Track], index: usize, by: isize) -> Option<usize> {
    let mut at = index;
    loop {
        at = at.checked_add_signed(by)?;
        if tracks.get(at)?.preview.is_some() {
            return Some(at);
        }
    }
}

/// What the whole-song button asks Spotify to play: the kind and id of the song, and the list it is played in.
pub(super) fn whole_song(
    link: &Link,
    page: &Page,
    chosen: usize,
) -> Option<(Resource, String, Option<String>)> {
    let track = page.tracks.get(chosen)?;
    let resource = if track.episode {
        Resource::Episode
    } else {
        Resource::Track
    };
    let list = matches!(link.kind, Kind::Album | Kind::Playlist)
        .then(|| format!("spotify:{}:{}", link.kind.word(), link.id));
    Some((resource, track.id.clone(), list))
}

/// What the viewer reads when the whole song did not start.
fn refusal(reply: &Reply) -> Option<String> {
    match reply {
        Reply::Played => None,
        Reply::PremiumRequired | Reply::Failed(FailureReason::PremiumRequired) => {
            Some("Spotify Premium is required to play full songs.".to_owned())
        }
        Reply::RateLimited(wait) => Some(format!(
            "Spotify is rate limiting requests. Try again in {}s.",
            wait.as_secs().max(1)
        )),
        Reply::Failed(reason) => Some(crate::ui::spotify_activity::failure_toast_message(*reason)),
        _ => Some("Spotify could not play this.".to_owned()),
    }
}

impl Root {
    pub(super) fn spotify_sound(&self, link: &Link, chosen: usize) -> Sound {
        let key = sound_key(link, chosen);
        let waiting = self.spotify_cards.borrow().waiting.as_ref() == Some(link);
        let mut hub = self.voice_hub.borrow_mut();
        let load = hub.load(&key);
        let seconds = hub.clip_seconds(&key);
        let status = crate::sounds::voice_player().status();
        let ours = status.key.as_deref() == Some(key.as_str());
        let pill = hub.pill(&key);
        if ours && !status.ended && pill.drag.is_none() {
            pill.cached = status.position.min(seconds.unwrap_or(PREVIEW_SECONDS));
        }
        Sound {
            playing: ours && status.playing,
            loading: waiting || pill.want_play,
            failed: matches!(load, Some(Load::Failed)),
            silent: ours && !status.playing && status.error.is_some(),
            position: pill.cached,
            seconds: seconds
                .filter(|seconds| *seconds > 0.)
                .unwrap_or(PREVIEW_SECONDS),
            key,
        }
    }

    /// The pointer is over a control that plays song `index` (or the one the card stands at): its sound is loaded, so
    /// that it is there when the button is pressed.
    pub(super) fn spotify_prepare(&mut self, link: &Link, index: Option<usize>) {
        let cards = self.spotify_cards.get_mut();
        let index = index.unwrap_or_else(|| cards.chosen(link));
        if let Some(url) = cards
            .page(link)
            .and_then(|page| page.tracks.get(index)?.preview.clone())
        {
            self.voice_hub
                .borrow_mut()
                .prepare(&sound_key(link, index), &url);
        }
    }

    /// The play button: pauses what plays, takes back a play that still loads, or plays the song the card stands at.
    pub(super) fn spotify_toggle(&mut self, link: &Link, cx: &mut Context<Self>) {
        let chosen = self.spotify_cards.get_mut().chosen(link);
        let sound = self.spotify_sound(link, chosen);
        if sound.loading {
            self.spotify_cards.get_mut().waiting = None;
            self.voice_hub.borrow_mut().pill(&sound.key).want_play = false;
        } else if sound.playing {
            crate::sounds::voice_player().pause();
        } else {
            self.spotify_play(link, chosen, cx);
            return;
        }
        // The engine reports the pause a moment later.
        self.watch_spotify_sound(cx);
        self.wake_spotify_cards(cx);
    }

    /// Plays the preview of song `index`; one whose page is still loading plays when that is in.
    pub(super) fn spotify_play(&mut self, link: &Link, index: usize, cx: &mut Context<Self>) {
        let cards = self.spotify_cards.get_mut();
        let Some(page) = cards.page(link) else {
            cards.waiting = Some(link.clone());
            self.voice_hub.borrow_mut().drop_play_intents();
            self.wake_spotify_cards(cx);
            return;
        };
        let Some(url) = page
            .tracks
            .get(index)
            .and_then(|track| track.preview.clone())
        else {
            return;
        };
        cards.waiting = None;
        let last = cards.playing.replace((link.clone(), index));
        if let Some(card) = cards.cards.get_mut(link) {
            card.chosen = index;
            if link.kind.is_list() {
                let height = card.list.unwrap_or_else(|| super::list_height(None));
                card.scroll = super::view::scroll_to(card.scroll, height, index);
            }
        }
        let key = sound_key(link, index);
        let mut hub = self.voice_hub.borrow_mut();
        // The last play that was pressed is the one that is heard.
        hub.drop_play_intents();
        if let Some((last, at)) = last
            && last == *link
            && at != index
        {
            // Another song of the same list starts from its beginning, and so does this one the next time.
            hub.pill(&sound_key(&last, at)).cached = 0.;
        }
        hub.drop_clips(SPOTIFY_KEY, &key);
        hub.request(&key, &url);
        hub.pill(&key).want_play = true;
        let seconds = hub.clip_seconds(&key).unwrap_or(PREVIEW_SECONDS);
        hub.start_if_ready(&key, seconds);
        drop(hub);
        // A YouTube, TikTok or Twitch player has a sound of its own.
        self.provider_player_quiet();
        self.watch_spotify_sound(cx);
        self.wake_spotify_cards(cx);
    }

    /// Something else is about to play: a preview pauses, and none starts later.
    pub(in crate::ui) fn spotify_quiet(&mut self) {
        self.spotify_cards.get_mut().waiting = None;
        self.voice_hub.borrow_mut().drop_play_intents();
        let engine = crate::sounds::voice_player();
        if engine
            .status()
            .key
            .is_some_and(|key| key.starts_with(SPOTIFY_KEY))
        {
            engine.pause();
        }
    }

    /// Another channel opened: the sounds of its cards go with it.
    pub(in crate::ui) fn spotify_left_channel(&mut self) {
        self.spotify_cards.get_mut().left_channel();
        self.voice_hub.borrow_mut().drop_clips(SPOTIFY_KEY, "");
    }

    pub(super) fn watch_spotify_sound(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.spotify_cards.get_mut().watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut quiet = 0;
            loop {
                cx.background_executor().timer(TICK).await;
                let Ok(goes_on) = this.update(cx, |this, cx| {
                    quiet = if this.spotify_tick(cx) { 0 } else { quiet + 1 };
                    let goes_on = quiet < QUIET_TICKS;
                    this.spotify_cards.get_mut().watching = goes_on;
                    goes_on
                }) else {
                    return;
                };
                if !goes_on {
                    return;
                }
            }
        })
        .detach();
    }

    /// One step of the watch; false when nothing loads or plays.
    fn spotify_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let cards = self.spotify_cards.get_mut();
        let Some((link, index)) = cards.playing.clone() else {
            return false;
        };
        let key = sound_key(&link, index);
        let next = cards
            .page(&link)
            .and_then(|page| {
                let at = neighbour(&page.tracks, index, 1)?;
                Some((at, page.tracks[at].preview.clone()?))
            })
            .filter(|_| link.kind.is_list());
        let status = crate::sounds::voice_player().status();
        let ours = status.key.as_deref() == Some(key.as_str());
        let mut hub = self.voice_hub.borrow_mut();
        let seconds = hub.clip_seconds(&key).unwrap_or(PREVIEW_SECONDS);
        hub.start_if_ready(&key, seconds);
        hub.sync_level(&key);
        let pill = hub.pill(&key);
        let busy = pill.want_play || pill.drag.is_some() || ours && status.playing;
        let ended = ours && status.ended && !busy;
        if ended {
            pill.cached = 0.;
            pill.played = false;
        } else if let Some((at, url)) = &next
            && ours
            && status.playing
            && seconds - status.position < READ_AHEAD
        {
            hub.prepare(&sound_key(&link, *at), url);
        }
        drop(hub);
        if ended {
            match next {
                Some((at, _)) => {
                    self.spotify_play(&link, at, cx);
                    return true;
                }
                None => self.spotify_cards.get_mut().playing = None,
            }
        }
        if motion::window_visible() {
            self.wake_spotify_cards(cx);
        }
        busy
    }

    /// The name of the device a whole song would play on: that of a connected account, active and open to control.
    pub(super) fn spotify_whole_device(&self) -> Option<String> {
        let spotify = &self.stores.spotify;
        let (_, device) = spotify.active_device()?;
        (!device.restricted && spotify.active_premium() != Some(false)).then(|| device.name.clone())
    }

    /// Plays the whole song on the active Spotify device. A preview that plays stops for it.
    pub(super) fn spotify_play_whole(&mut self, link: &Link, cx: &mut Context<Self>) {
        let Some((account_id, device)) = self
            .stores
            .spotify
            .active_device()
            .map(|(account, device)| (account.to_owned(), device.clone()))
        else {
            return;
        };
        let cards = self.spotify_cards.get_mut();
        let chosen = cards.chosen(link);
        let Some((resource, track_id, context_uri)) = cards
            .page(link)
            .and_then(|page| whole_song(link, &page, chosen))
        else {
            return;
        };
        cards.whole_count += 1;
        let request = WHOLE_REQUESTS + cards.whole_count;
        cards.whole = Some((request, device.name.clone()));
        self.spotify_quiet();
        let _ = self.requests.send(Request::Spotify(Command::Perform {
            request,
            operation: Operation::Play(Play {
                account_id,
                device_id: device.id,
                track_id,
                resource,
                position_ms: 0,
                context_uri,
                repeat: None,
                host_start_ms: None,
                host_end_ms: None,
                host_ahead_bias_ms: 0,
                generation: 0,
                allow_episode_fallback: false,
                device_needs_activate: !device.server_active,
                expect_advance: false,
            }),
        }));
        self.wake_spotify_cards(cx);
    }

    /// Spotify's answer to a whole song; false when `request` is not one of the card's.
    pub(in crate::ui) fn spotify_whole_answered(
        &mut self,
        request: u64,
        reply: &Reply,
        cx: &mut Context<Self>,
    ) -> bool {
        if request <= WHOLE_REQUESTS {
            return false;
        }
        // Only the last one pressed is told of.
        if let Some((_, device)) = self
            .spotify_cards
            .get_mut()
            .whole
            .take_if(|(asked, _)| *asked == request)
        {
            match refusal(reply) {
                None => self.show_success_toast(format!("Playing on {device}"), cx),
                Some(why) => self.put_app_toast(why, false, cx),
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, preview: bool) -> Track {
        Track {
            id: id.to_owned(),
            preview: preview.then(|| format!("https://p.scdn.co/{id}")),
            ..Default::default()
        }
    }

    #[test]
    fn previous_and_next_pass_over_songs_without_a_preview() {
        let tracks = [
            track("a", true),
            track("b", false),
            track("c", true),
            track("d", false),
        ];
        assert_eq!(neighbour(&tracks, 0, 1), Some(2));
        assert_eq!(neighbour(&tracks, 2, -1), Some(0));
        assert_eq!(neighbour(&tracks, 2, 1), None);
        assert_eq!(neighbour(&tracks, 0, -1), None);
        assert_eq!(neighbour(&[], 0, 1), None);
    }

    #[test]
    fn the_whole_song_plays_in_its_album_or_playlist() {
        let link = |url: &str| Link::from_url(url).unwrap();
        let page = Page {
            tracks: vec![track("one", true), track("two", false)],
            ..Default::default()
        };
        assert_eq!(
            whole_song(&link("https://open.spotify.com/album/alb"), &page, 1),
            Some((
                Resource::Track,
                "two".to_owned(),
                Some("spotify:album:alb".to_owned())
            ))
        );
        for url in [
            "https://open.spotify.com/track/one",
            "https://open.spotify.com/artist/art",
        ] {
            assert_eq!(
                whole_song(&link(url), &page, 0),
                Some((Resource::Track, "one".to_owned(), None))
            );
        }
        assert_eq!(
            whole_song(
                &link("https://open.spotify.com/track/one"),
                &Page::default(),
                0
            ),
            None
        );
    }

    #[test]
    fn a_refused_whole_song_says_why() {
        assert_eq!(refusal(&Reply::Played), None);
        assert!(
            refusal(&Reply::PremiumRequired)
                .unwrap()
                .contains("Premium")
        );
        assert!(
            refusal(&Reply::RateLimited(Duration::from_secs(12)))
                .unwrap()
                .contains("12s")
        );
        assert!(refusal(&Reply::Refused).is_some());
    }
}
