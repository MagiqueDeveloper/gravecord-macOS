//! Spotify's public embed page (`https://open.spotify.com/embed/<kind>/<id>`), read for the chat's Spotify card
//! (`ui/spotify_card.rs`). The page carries its data as JSON (`__NEXT_DATA__`): names, lengths, the 30 second previews
//! and the songs of a list. It is fetched as any file outside Discord is: no account, no cookies.

use crate::plugins::song_spotlight::parse_next_data_json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

/// The songs kept of one page: Spotify lists at most 100 of a playlist.
const MAX_TRACKS: usize = 100;

/// One song or episode with what plays of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Track {
    pub id: String,
    pub episode: bool,
    pub title: String,
    pub artists: String,
    pub duration_ms: u64,
    pub explicit: bool,
    /// The address of the preview; `None` for one Spotify gives no preview of.
    pub preview: Option<String>,
}

/// What a page says. A song, an episode and a show hold one track; an album, an artist and a playlist their list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Page {
    pub title: String,
    pub subtitle: String,
    /// `YYYY-MM-DD`, for an episode.
    pub date: Option<String>,
    pub cover: Option<String>,
    /// The page's own background, for a card without a cover.
    pub color: Option<[u8; 3]>,
    pub tracks: Vec<Track>,
}

/// The answer for one page, as it travels to the UI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Answer {
    Page(Page),
    /// Spotify knows no such song, album, ... (any more).
    Gone,
    /// No answer, or one that could not be read.
    Failed,
}

/// Spotify writes a no-break space after the commas between names.
fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .replace('\u{a0}', " ")
        .trim()
        .to_owned()
}

/// An address of Spotify's own file hosts, the only ones a sound or a cover is loaded from.
fn media_address(value: &Value) -> Option<String> {
    let url = reqwest::Url::parse(value.as_str()?).ok()?;
    let host = url.host_str()?;
    let known = ["scdn.co", "spotifycdn.com"].iter().any(|domain| {
        host.strip_suffix(domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    });
    (url.scheme() == "https" && known).then(|| url.to_string())
}

fn track(value: &Value, artists: String) -> Option<Track> {
    let mut parts = value["uri"].as_str()?.split(':');
    let (Some("spotify"), Some(kind @ ("track" | "episode")), Some(id)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    Some(Track {
        id: id.to_owned(),
        episode: kind == "episode",
        title: text(&value["title"]),
        artists,
        duration_ms: value["duration"].as_u64().unwrap_or(0),
        explicit: value["isExplicit"].as_bool().unwrap_or(false),
        preview: media_address(&value["audioPreview"]["url"]),
    })
}

/// The cover nearest above 300 pixels, else the largest.
fn cover(images: &Value) -> Option<String> {
    let mut sizes: Vec<(u64, String)> = images
        .as_array()?
        .iter()
        .filter_map(|image| {
            Some((
                image["maxWidth"].as_u64().unwrap_or(0),
                media_address(&image["url"])?,
            ))
        })
        .collect();
    sizes.sort_by_key(|(width, _)| *width);
    let at = sizes
        .iter()
        .position(|(width, _)| *width >= 300)
        .unwrap_or(sizes.len().checked_sub(1)?);
    Some(sizes.swap_remove(at).1)
}

/// Reads the page of `kind` (`track`, `episode`, `show`, `album`, `artist` or `playlist`).
pub(crate) fn parse(kind: &str, html: &str) -> Answer {
    let Some(data) = parse_next_data_json(html) else {
        return Answer::Failed;
    };
    let props = &data["props"]["pageProps"];
    let entity = &props["state"]["data"]["entity"];
    if !entity.is_object() {
        return if props["status"].as_u64() == Some(404) {
            Answer::Gone
        } else {
            Answer::Failed
        };
    }
    let artists = entity["artists"]
        .as_array()
        .map(|artists| {
            artists
                .iter()
                .map(|artist| text(&artist["name"]))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|names| !names.is_empty());
    let subtitle = artists.unwrap_or_else(|| text(&entity["subtitle"]));
    let title = text(&entity["title"]);
    let tracks = match entity["trackList"].as_array() {
        Some(list) => list
            .iter()
            .filter_map(|value| track(value, text(&value["subtitle"])))
            .take(MAX_TRACKS)
            .collect(),
        None => track(entity, subtitle.clone()).into_iter().collect(),
    };
    // The page of a show is the page of its latest episode, with the show's name under it.
    let (title, subtitle) = if kind == "show" && !subtitle.is_empty() {
        (subtitle, title)
    } else {
        (title, subtitle)
    };
    let background = &entity["visualIdentity"]["backgroundBase"];
    let channel = |name: &str| background[name].as_u64().and_then(|v| u8::try_from(v).ok());
    Answer::Page(Page {
        title,
        subtitle,
        date: entity["releaseDate"]["isoString"]
            .as_str()
            .and_then(|date| date.get(..10))
            .map(str::to_owned),
        cover: cover(&entity["visualIdentity"]["image"]),
        color: match (channel("red"), channel("green"), channel("blue")) {
            (Some(red), Some(green), Some(blue)) => Some([red, green, blue]),
            _ => None,
        },
        tracks,
    })
}

/// Fetches and reads the page of `<kind>/<id>`.
pub(super) async fn fetch(page: &str) -> Answer {
    use dc_http::download::{Failure, Fetch, get};
    let url = format!("https://open.spotify.com/embed/{page}");
    let fetch = Fetch {
        max_bytes: 4 * 1024 * 1024,
        timeout: Some(Duration::from_secs(15)),
        redirects: 3,
        https_redirects: true,
    };
    match get(&url, fetch).await {
        Ok(file) => {
            let kind = page.split('/').next().unwrap_or_default();
            parse(kind, &String::from_utf8_lossy(&file.bytes))
        }
        Err(Failure::Status(404 | 410)) => Answer::Gone,
        Err(error) => {
            tracing::warn!("spotify page not loaded: {error}");
            Answer::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn html(props: Value) -> String {
        format!(
            "<html><script id=\"__NEXT_DATA__\" type=\"application/json\">{}</script></html>",
            json!({"props": {"pageProps": props}})
        )
    }

    fn page(kind: &str, entity: Value) -> Page {
        match parse(kind, &html(json!({"state": {"data": {"entity": entity}}}))) {
            Answer::Page(page) => page,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_song_has_its_artists_length_preview_and_cover() {
        let song = page(
            "track",
            json!({
                "type": "track", "uri": "spotify:track:4PTG3Z6ehGkBFwjybzWkR8", "title": "Never Gonna Give You Up",
                "artists": [{"name": "Rick Astley"}, {"name": "Someone"}], "duration": 213_573,
                "isExplicit": false, "audioPreview": {"url": "https://p.scdn.co/mp3-preview/b4c6"},
                "visualIdentity": {
                    "backgroundBase": {"alpha": 255, "red": 16, "green": 56, "blue": 88},
                    "image": [
                        {"url": "https://image-cdn-ak.spotifycdn.com/image/640", "maxWidth": 640},
                        {"url": "https://image-cdn-ak.spotifycdn.com/image/64", "maxWidth": 64},
                        {"url": "https://image-cdn-ak.spotifycdn.com/image/300", "maxWidth": 300}
                    ]
                }
            }),
        );
        assert_eq!(song.title, "Never Gonna Give You Up");
        assert_eq!(song.subtitle, "Rick Astley, Someone");
        assert_eq!(song.color, Some([16, 56, 88]));
        assert!(song.cover.unwrap().ends_with("/300"));
        assert_eq!(song.tracks.len(), 1);
        assert_eq!(song.tracks[0].id, "4PTG3Z6ehGkBFwjybzWkR8");
        assert_eq!(song.tracks[0].duration_ms, 213_573);
        assert!(song.tracks[0].preview.is_some());
    }

    #[test]
    fn a_list_keeps_its_songs_and_one_without_a_preview() {
        let album = page(
            "album",
            json!({
                "uri": "spotify:album:5WrpCQmbTUZuzNxGCPUFSV", "title": "Alfredo 2",
                "subtitle": "Freddie Gibbs,\u{a0}The Alchemist",
                "trackList": [
                    {"uri": "spotify:track:one", "title": "1995", "subtitle": "Freddie Gibbs,\u{a0}The Alchemist",
                     "isExplicit": true, "duration": 180_000, "audioPreview": {"url": "https://p.scdn.co/a"}},
                    {"uri": "spotify:track:two", "title": "Mar-a-Lago", "subtitle": "", "duration": 90_000,
                     "audioPreview": null},
                    {"uri": "spotify:local:x", "title": "A local file", "duration": 1}
                ]
            }),
        );
        assert_eq!(album.subtitle, "Freddie Gibbs, The Alchemist");
        assert_eq!(album.tracks.len(), 2);
        assert!(album.tracks[0].explicit && album.tracks[0].preview.is_some());
        assert_eq!(album.tracks[1].preview, None);
    }

    #[test]
    fn a_show_is_named_after_the_show_and_plays_its_latest_episode() {
        let entity = json!({
            "uri": "spotify:episode:abc", "title": "The latest one", "subtitle": "Up First",
            "releaseDate": {"isoString": "2026-12-18T10:00:00Z"}, "duration": 900_000,
            "audioPreview": {"url": "https://podz-content.spotifycdn.com/audio/clips/x.mp3"}
        });
        let show = page("show", entity.clone());
        assert_eq!(
            (show.title.as_str(), show.subtitle.as_str()),
            ("Up First", "The latest one")
        );
        assert!(show.tracks[0].episode);
        assert_eq!(show.date.as_deref(), Some("2026-12-18"));
        assert_eq!(page("episode", entity).title, "The latest one");
    }

    #[test]
    fn a_gone_link_is_told_from_a_page_that_could_not_be_read() {
        // Spotify answers 200 for a page it does not have; the status is in the page's data.
        let gone = html(json!({"status": 404, "title": "Page not found"}));
        assert_eq!(parse("track", &gone), Answer::Gone);
        assert_eq!(parse("track", &html(json!({}))), Answer::Failed);
        assert_eq!(parse("track", "<html>busy</html>"), Answer::Failed);
    }

    #[test]
    fn a_sound_or_cover_from_another_host_is_left_out() {
        for url in [
            "http://p.scdn.co/a",
            "https://evilscdn.co/a",
            "https://scdn.co.example.com/a",
            "file:///c:/a",
        ] {
            assert_eq!(media_address(&json!(url)), None, "{url}");
        }
        assert!(media_address(&json!("https://p.scdn.co/a")).is_some());
    }
}
