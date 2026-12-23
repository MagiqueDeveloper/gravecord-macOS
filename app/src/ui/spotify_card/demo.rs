//! Capture only: `spotify-card <verb> <kind>/<id>` puts the card of a link into a state that is hard to reach on
//! purpose, or presses one of its controls. `loading`, `failed`, `gone` and `no-preview` set the page; `play` is the
//! play button, `row <n>` song n of the list and `seek <0 to 1>` a place in the preview; `device` pretends that a
//! connected Spotify account plays on a phone; `width <px>` gives the chat's cards that much room; `info` prints what every card holds. Nothing is sent anywhere.

use super::links::Link;
use super::{Loaded, play};
use crate::net::spotify_embed::Page;
use crate::ui::Root;
use gpui::Context;
use serde_json::json;
use std::rc::Rc;
use std::time::Instant;

impl Root {
    pub(crate) fn script_spotify_card(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        if let ["info"] = words {
            return self.spotify_cards_info();
        }
        if let ["width", width] = words {
            self.media_width_override.set(width.parse().ok());
            cx.notify();
            return format!("spotify-card: width {width}");
        }
        if let ["device"] = words {
            let spotify = &mut self.stores.spotify;
            for (name, data) in [
                (
                    "READY",
                    json!({"connected_accounts": [
                        {"id": "demo", "type": "spotify", "show_activity": true}]}),
                ),
                ("SPOTIFY_ACCOUNT_ACCESS_TOKEN", json!({"accountId": "demo"})),
                (
                    "SPOTIFY_PROFILE_UPDATE",
                    json!({"accountId": "demo", "isPremium": true}),
                ),
                (
                    "SPOTIFY_SET_DEVICES",
                    json!({"accountId": "demo", "devices": [
                        {"id": "phone", "name": "Pixel", "type": "Smartphone", "is_active": true}]}),
                ),
            ] {
                spotify.dispatch(name, &data, 0);
            }
            spotify.set_socket_connected("demo", true);
            cx.notify();
            return format!("spotify-card: device {:?}", self.spotify_whole_device());
        }
        let Some(link) = words
            .last()
            .and_then(|path| Link::from_url(&format!("https://open.spotify.com/{path}")))
        else {
            return "spotify-card: wants a verb and <kind>/<id>".to_owned();
        };
        let chosen = self.spotify_cards.get_mut().chosen(&link);
        match words {
            ["play", _] => self.spotify_toggle(&link, cx),
            ["row", index, _] => {
                self.spotify_play(&link, index.parse().unwrap_or(0), cx);
            }
            ["seek", to, _] => {
                let key = play::sound_key(&link, chosen);
                let mut hub = self.voice_hub.borrow_mut();
                let seconds = hub.clip_seconds(&key).unwrap_or(30.);
                hub.seek(&key, to.parse().unwrap_or(0.), seconds);
            }
            [state, _] => {
                let Some(card) = self.spotify_cards.get_mut().cards.get_mut(&link) else {
                    return "spotify-card: no such card is drawn".to_owned();
                };
                card.page = match (*state, &card.page) {
                    ("loading", _) => Loaded::Loading,
                    ("failed", _) => Loaded::Failed(Instant::now()),
                    ("gone", _) => Loaded::Gone,
                    ("no-preview", Loaded::Ready(page)) => {
                        let mut page = Page::clone(page);
                        for track in &mut page.tracks {
                            track.preview = None;
                        }
                        Loaded::Ready(Rc::new(page))
                    }
                    _ => return format!("spotify-card: cannot do {state}"),
                };
            }
            _ => return "spotify-card: unknown verb".to_owned(),
        }
        cx.notify();
        format!("spotify-card: {}", words.join(" "))
    }

    fn spotify_cards_info(&self) -> String {
        let status = crate::sounds::voice_player().status();
        let cards = self.spotify_cards.borrow();
        let mut lines: Vec<String> = cards
            .cards
            .iter()
            .map(|(link, card)| {
                let page = match &card.page {
                    Loaded::Loading => "loading".to_owned(),
                    Loaded::Ready(page) => format!("ready {} songs", page.tracks.len()),
                    Loaded::Gone => "gone".to_owned(),
                    Loaded::Failed(_) => "failed".to_owned(),
                };
                format!(
                    "{} {page} chosen {} tint {:?} cover {}",
                    link.path(),
                    card.chosen,
                    card.tint,
                    card.cover_at.is_some()
                )
            })
            .collect();
        lines.sort();
        format!(
            "spotify-card: at {:.0} ms; {}; engine {} playing {} at {:.2}",
            crate::ui::motion::now(),
            lines.join("; "),
            status.key.as_deref().unwrap_or("none"),
            status.playing,
            status.position
        )
    }
}
