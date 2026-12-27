//! Provider players in chat (module 265705 `ee` with `x7` of module 693942): a video embed whose provider has no
//! proxied file (YouTube, TikTok, Twitch) shows its poster with Play and Open in browser; Play puts the provider's own
//! player in the embed's box (`autoplay=1&auto_play=1&pageType=2` for YouTube, `utm_source=discord.gg` for TikTok,
//! Twitch's `parent` list and `autoplay=true`), framed in a `discord.com` page as the official list frames it so the
//! provider sees `https://discord.com/` as the referrer (`dc_webhost::player_page`). The player is a system web view
//! (`dc_webhost::WebHost::player_with_youtube`) laid
//! over the box as `web_frames.rs` lays its frames: it follows the box as the chat scrolls, cut to the chat's
//! visible part, hides while a layer of the app is drawn over it, and closes when the
//! box is no longer drawn (the message scrolled out of the list or the channel changed), as the official list unmounts
//! the frame. One player plays at a time; Play on another embed moves it there, and a Spotify card's preview closes it.
//!
//! A YouTube video has a card of the app's own (`youtube_card.rs`) whose player is opened here too: it takes the
//! card's commands, so a preview pauses it.
use super::Root;
use dc_webhost::{HostEvent, WebHost};
use gpui::{Context, Window};

/// The anchor the playing embed's box records its bounds under.
pub(super) const ANCHOR: &str = "provider-player";
/// Frames the box may go undrawn before the player closes (a frame or two can pass while a list re-lays out).
const GRACE_FRAMES: u32 = 6;

pub(super) struct ProviderPlayer {
    /// `embed:{message}:{index}` of the box that plays.
    pub key: String,
    url: String,
    web: Option<WebHost>,
    visible: bool,
    unseen: u32,
}

/// `x7`: the provider's player address with its parameters.
pub(super) fn player_url(url: &str, provider: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return String::new();
    };
    let set = |parsed: &mut reqwest::Url, key: &str, value: &str| {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| k != key)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let mut query = parsed.query_pairs_mut();
        query.clear();
        for (k, v) in kept {
            query.append_pair(&k, &v);
        }
        query.append_pair(key, value);
    };
    match provider {
        "YouTube" => {
            if let Some(embed) = dc_webhost::youtube::embed_url(url)
                && let Ok(mapped) = reqwest::Url::parse(&embed)
            {
                parsed = mapped;
            }
            for (key, value) in [("autoplay", "1"), ("auto_play", "1"), ("pageType", "2")] {
                set(&mut parsed, key, value);
            }
        }
        "TikTok" => set(&mut parsed, "utm_source", "discord.gg"),
        "Twitch" => {
            let kept: Vec<(String, String)> = parsed
                .query_pairs()
                .filter(|(k, _)| k != "parent")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            {
                let mut query = parsed.query_pairs_mut();
                query.clear();
                for (k, v) in kept {
                    query.append_pair(&k, &v);
                }
                for parent in [
                    "discord.co",
                    "discord.com",
                    "discordapp.com",
                    "ptb.discord.com",
                    "canary.discord.com",
                    "localhost",
                ] {
                    query.append_pair("parent", parent);
                }
            }
            set(&mut parsed, "autoplay", "true");
        }
        _ => {}
    }
    parsed.to_string()
}

impl Root {
    /// Play on a provider embed: the player opens on that box at the next frame.
    pub(super) fn provider_play(&mut self, key: String, url: String, cx: &mut Context<Self>) {
        if url.is_empty() {
            return;
        }
        self.provider_player_close();
        self.spotify_quiet();
        self.provider_player = Some(ProviderPlayer {
            key,
            url,
            web: None,
            visible: false,
            unseen: 0,
        });
        cx.notify();
    }

    /// The player closes: its view no longer follows the box, its picture goes.
    pub(super) fn provider_player_close(&mut self) {
        self.web_frames.painted.borrow_mut().unlink(ANCHOR);
        self.web_frames.stills.forget(ANCHOR);
        self.provider_player = None;
        self.youtube_cards.borrow_mut().close();
    }

    /// What the player's page said since the last call.
    pub(super) fn provider_player_events(&self) -> Vec<HostEvent> {
        self.provider_player
            .as_ref()
            .and_then(|player| player.web.as_ref())
            .map(WebHost::poll)
            .unwrap_or_default()
    }

    /// Hands the player's page `message`, for the frame of `origin` in it.
    pub(super) fn provider_player_post(&self, message: &serde_json::Value, origin: &str) {
        if let Some(web) = self.provider_player.as_ref().and_then(|player| player.web.as_ref()) {
            web.post(message, origin);
        }
    }

    /// Runs `script` in the page around the player.
    pub(super) fn provider_player_run(&self, script: &str) {
        if let Some(web) = self.provider_player.as_ref().and_then(|player| player.web.as_ref()) {
            web.evaluate(script);
        }
    }

    /// Asks the player for a picture of its page.
    #[cfg(feature = "capture")]
    pub(super) fn provider_player_picture(&self) {
        if let Some(web) = self.provider_player.as_ref().and_then(|player| player.web.as_ref()) {
            web.capture();
        }
    }

    /// The player's view goes out of sight until the box is drawn again.
    pub(super) fn provider_player_hide(&mut self) {
        if let Some(player) = self.provider_player.as_mut()
            && let Some(web) = player.web.as_ref()
        {
            web.set_visible(false);
            player.visible = false;
        }
        self.youtube_pause();
    }

    pub(super) fn provider_playing(&self, key: &str) -> bool {
        self.provider_player
            .as_ref()
            .is_some_and(|player| player.key == key)
    }

    /// Called every frame: opens, hides or closes the player from where its box was drawn in the last frame. Where
    /// the view sits is sent by the box's paint (`web_frames::Painted::place`), cut to the chat's visible part.
    pub(super) fn provider_player_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.provider_player.is_none() {
            return;
        }
        let seen = self.web_frames.painted.borrow().last_place(ANCHOR);
        let shown = self.web_surface_shown(ANCHOR);
        let painted = self.web_frames.painted.clone();
        let Some(player) = self.provider_player.as_mut() else {
            return;
        };
        let Some(placement) = seen else {
            // The box's paint hid the view already; it closes once the box stays gone.
            player.unseen += 1;
            if player.unseen > GRACE_FRAMES {
                self.provider_player_close();
                cx.notify();
            }
            return;
        };
        player.unseen = 0;
        let visible = shown;
        if player.web.is_none() {
            let Some(dir) = crate::storage::data_dir().map(|dir| dir.join("webview")) else {
                return;
            };
            let policy = if player.url.contains("youtube.com")
                || player.url.contains("youtube-nocookie.com")
            {
                super::plugin_hooks::youtube_embed_policy()
            } else {
                dc_webhost::YoutubeEmbedPolicy::default()
            };
            let card = self.youtube_cards.borrow().corners();
            let opened = match card {
                Some(corners) => WebHost::youtube_player(
                    window,
                    dir,
                    placement,
                    &player.url,
                    policy,
                    corners,
                    super::youtube_card::SILENT,
                ),
                None => WebHost::player_with_youtube(window, dir, placement, &player.url, policy),
            };
            match opened {
                Ok(web) => {
                    web.set_visible(visible);
                    painted.borrow_mut().link(ANCHOR, web.placer(), placement);
                    player.web = Some(web);
                    player.visible = visible;
                    tracing::info!("provider player opened");
                }
                Err(error) => {
                    tracing::warn!("provider player could not open: {error}");
                    self.youtube_unopened();
                    self.provider_player_close();
                    cx.notify();
                }
            }
            return;
        }
        if let Some(web) = player.web.as_ref() {
            if visible != player.visible {
                web.set_visible(visible);
                player.visible = visible;
                #[cfg(feature = "capture")]
                self.youtube_cards.borrow_mut().note_view(visible);
            }
            // While a layer is over it the box draws the player as it last looked.
            if self.web_frames.stills.keep(ANCHOR, web, visible) {
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_get_the_official_parameters() {
        let youtube = player_url("https://www.youtube.com/embed/abc?start=5", "YouTube");
        assert!(youtube.contains("start=5") && youtube.contains("autoplay=1"));
        assert!(youtube.contains("auto_play=1") && youtube.contains("pageType=2"));
        let shorts = player_url("https://www.youtube.com/shorts/dQw4w9WgXcQ", "YouTube");
        assert!(shorts.starts_with("https://www.youtube.com/embed/dQw4w9WgXcQ?"));
        assert!(shorts.contains("autoplay=1") && shorts.contains("pageType=2"));
        let timed = player_url("https://youtu.be/dQw4w9WgXcQ?t=1m5s", "YouTube");
        assert!(timed.contains("start=65") && timed.contains("auto_play=1"));
        let tiktok = player_url("https://www.tiktok.com/embed/v2/1", "TikTok");
        assert!(tiktok.ends_with("utm_source=discord.gg"));
        let twitch = player_url(
            "https://player.twitch.tv/?channel=x&parent=meta.tag",
            "Twitch",
        );
        assert!(!twitch.contains("meta.tag") && twitch.contains("parent=discord.com"));
        assert!(twitch.contains("autoplay=true"));
    }
}
