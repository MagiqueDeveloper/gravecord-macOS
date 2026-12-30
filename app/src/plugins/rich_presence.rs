//! RichPresence unified multi-service activity builders & response parsers
//! (Equicord `src/equicordplugins/richPresence`, GPL-3.0-or-later).

use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::sync::{LazyLock, Mutex};

pub const ID: &str = "RichPresence";

const ABS_APP_ID: &str = "1465608700626669630";
const GR_APP_ID: &str = "1465608476839317558";
const JF_APP_ID: &str = "1386327439344926820";
const ND_APP_ID: &str = "1470554657506984069";
const PX_APP_ID: &str = "1465608892058632305";
const SFM_APP_ID: &str = "1053240423712698388";
const TOSU_APP_ID: &str = "1420739570549784627";

#[derive(Clone, Debug, Default)]
pub struct RuntimeStatus {
    pub active_service: Option<String>,
    pub summary: String,
    pub last_error: Option<String>,
}

static STATUS: LazyLock<Mutex<RuntimeStatus>> =
    LazyLock::new(|| Mutex::new(RuntimeStatus::default()));

pub fn status_snapshot() -> RuntimeStatus {
    STATUS.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn set_status(active_service: Option<&str>, summary: impl Into<String>, error: Option<String>) {
    if let Ok(mut s) = STATUS.lock() {
        s.active_service = active_service.map(str::to_owned);
        s.summary = summary.into();
        s.last_error = error;
    }
}

pub fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn normalized_base_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// The Jellyfin server's address; one typed without a scheme is taken as https, as in the original.
pub fn jellyfin_base_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains("://") {
        return normalized_base_url(raw);
    }
    normalized_base_url(&format!("https://{raw}"))
}

/// The header Jellyfin reads an API key from. `X-Emby-Token` works only with its legacy authorization, which is off
/// from Jellyfin 12.
pub fn jellyfin_auth_header(api_key: &str) -> (String, String) {
    ("Authorization".to_owned(), format!("MediaBrowser Token=\"{api_key}\""))
}

fn valid_imdb_id(id: &str) -> Option<&str> {
    let id = id.trim();
    (id.starts_with("tt")
        && id.len() > 2
        && id.as_bytes()[2..].iter().all(u8::is_ascii_digit))
    .then_some(id)
}

/// The IMDb ID in a Jellyfin `ProviderIds` object, when it has one.
pub fn imdb_id(provider_ids: &Value) -> Option<&str> {
    provider_ids
        .as_object()?
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("imdb"))
        .and_then(|(_, value)| value.as_str())
        .and_then(valid_imdb_id)
}

/// The Jellyfin session and item that the presence should show, after user and pause filtering.
fn jellyfin_playing<'a>(body: &'a Value, opts: &Value) -> Option<(&'a Value, &'a Value)> {
    let sessions = body.as_array()?;
    let want_user = opts["jf_userId"].as_str().map(str::trim).unwrap_or("");
    let session = sessions.iter().find(|s| {
        let has_item = s["NowPlayingItem"].is_object();
        let user_ok = want_user.is_empty()
            || s["UserId"].as_str() == Some(want_user)
            || s["UserName"]
                .as_str()
                .is_some_and(|u| u.eq_ignore_ascii_case(want_user));
        has_item && user_ok
    })?;
    let paused = session["PlayState"]["IsPaused"].as_bool().unwrap_or(false);
    if paused && !opts["jf_showPausedState"].as_bool().unwrap_or(true) {
        return None;
    }
    Some((session, &session["NowPlayingItem"]))
}

/// What the Jellyfin OMDb poster needs next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JellyfinOmdbLookup {
    /// An OMDb poster lookup that can be sent now.
    Request(String),
    /// The show's IMDb ID has to come from Jellyfin's series record first. `series_url` is that record, and
    /// `fallback` is the title lookup to use when the record has no IMDb ID.
    SeriesLookup {
        series_url: String,
        fallback: Option<String>,
    },
}

fn omdb_api_key(opts: &Value) -> Option<&str> {
    if opts["jf_privacyMode"].as_bool().unwrap_or(false) {
        return None;
    }
    opts["jf_omdbApiKey"]
        .as_str()
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

fn omdb_imdb_request(api_key: &str, imdb: &str) -> Option<String> {
    let imdb = valid_imdb_id(imdb)?;
    Some(format!(
        "https://www.omdbapi.com/?apikey={}&i={}",
        percent_encode(api_key),
        percent_encode(imdb)
    ))
}

fn omdb_series_title_request(api_key: &str, series: &str) -> Option<String> {
    let series = series.trim();
    (!series.is_empty()).then(|| {
        format!(
            "https://www.omdbapi.com/?apikey={}&t={}&type=series",
            percent_encode(api_key),
            percent_encode(series)
        )
    })
}

/// Where to ask OMDb for the poster of what is playing on Jellyfin. Audio, privacy mode, and an empty API key have
/// no OMDb lookup. For a show's poster, Jellyfin's `/Sessions` item may not carry the show's IMDb ID; in that case the
/// caller gets the series record to read first.
pub fn jellyfin_omdb_lookup(body: &Value, opts: &Value) -> Option<JellyfinOmdbLookup> {
    let api_key = omdb_api_key(opts)?;
    let (session, item) = jellyfin_playing(body, opts)?;
    let kind = item["Type"].as_str().unwrap_or("Movie");
    if kind == "Audio" {
        return None;
    }
    if kind == "Episode" {
        let series = item["SeriesName"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if opts["jf_coverType"].as_str() != Some("series") {
            if let Some(imdb) = imdb_id(&item["ProviderIds"]) {
                return omdb_imdb_request(api_key, imdb).map(JellyfinOmdbLookup::Request);
            }
            if let (Some(series), Some(season), Some(episode)) = (
                series,
                item["ParentIndexNumber"].as_u64(),
                item["IndexNumber"].as_u64(),
            ) {
                return Some(JellyfinOmdbLookup::Request(format!(
                    "https://www.omdbapi.com/?apikey={}&t={}&type=series&Season={season}&Episode={episode}",
                    percent_encode(api_key),
                    percent_encode(series)
                )));
            }
        }
        if let Some(imdb) = imdb_id(&item["SeriesProviderIds"]) {
            return omdb_imdb_request(api_key, imdb).map(JellyfinOmdbLookup::Request);
        }
        let series_id = item["SeriesId"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let user_id = session["UserId"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let (Some(series_id), Some(user_id), Some(base)) = (
            series_id,
            user_id,
            jellyfin_base_url(opts["jf_serverUrl"].as_str().unwrap_or("")),
        ) {
            return Some(JellyfinOmdbLookup::SeriesLookup {
                series_url: format!(
                    "{base}/Users/{}/Items/{}",
                    percent_encode(user_id),
                    percent_encode(series_id)
                ),
                fallback: series.and_then(|name| omdb_series_title_request(api_key, name)),
            });
        }
        return series
            .and_then(|name| omdb_series_title_request(api_key, name))
            .map(JellyfinOmdbLookup::Request);
    }
    if let Some(imdb) = imdb_id(&item["ProviderIds"]) {
        return omdb_imdb_request(api_key, imdb).map(JellyfinOmdbLookup::Request);
    }
    let title = item["Name"].as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let mut query = format!(
        "https://www.omdbapi.com/?apikey={}&t={}",
        percent_encode(api_key),
        percent_encode(title)
    );
    if kind == "Movie" {
        query.push_str("&type=movie");
    }
    if let Some(year) = item["ProductionYear"].as_u64().filter(|year| *year > 0) {
        query.push_str(&format!("&y={year}"));
    }
    Some(JellyfinOmdbLookup::Request(query))
}

/// An OMDb poster lookup using an IMDb ID already read from Jellyfin, such as an episode's series record.
pub fn jellyfin_omdb_imdb_request(body: &Value, opts: &Value, imdb: &str) -> Option<String> {
    let api_key = omdb_api_key(opts)?;
    let (_, item) = jellyfin_playing(body, opts)?;
    if item["Type"].as_str() == Some("Audio") {
        return None;
    }
    omdb_imdb_request(api_key, imdb)
}

/// The public poster link in an answer to [`jellyfin_omdb_lookup`]. OMDb reports a miss with `Response: "False"` and
/// uses `N/A` when it has no poster.
pub fn omdb_poster_link(body: &Value) -> Option<String> {
    if body["Response"].as_str() != Some("True") {
        return None;
    }
    let poster = body["Poster"].as_str()?.trim();
    (poster.starts_with("https://") || poster.starts_with("http://")).then(|| poster.to_owned())
}

pub fn subsonic_now_playing_url(
    server_url: &str,
    username: &str,
    password: &str,
    salt: &str,
) -> Option<String> {
    let base = normalized_base_url(server_url)?;
    let token = md5_hex(&format!("{password}{salt}"));
    Some(format!(
        "{base}/rest/getNowPlaying.view?u={}&t={token}&s={}&v=1.12.0&c=gravecord-rpc&f=json",
        percent_encode(username),
        percent_encode(salt)
    ))
}

/// Asks for the album's public picture links. `getCoverArt` needs the login in its address, and an address in a
/// presence is readable by everyone who sees the profile.
pub fn subsonic_album_info_url(
    server_url: &str,
    album_id: &str,
    username: &str,
    password: &str,
    salt: &str,
) -> Option<String> {
    let base = normalized_base_url(server_url)?;
    let token = md5_hex(&format!("{password}{salt}"));
    Some(format!(
        "{base}/rest/getAlbumInfo2.view?id={}&u={}&t={token}&s={}&v=1.14.0&c=gravecord-rpc&f=json",
        percent_encode(album_id),
        percent_encode(username),
        percent_encode(salt)
    ))
}

/// Last.fm's `album.getinfo`.
pub fn lastfm_album_url(api_key: &str, artist: &str, album: &str) -> Option<String> {
    let api_key = api_key.trim();
    if api_key.is_empty() || artist.is_empty() || album.is_empty() {
        return None;
    }
    Some(format!(
        "https://ws.audioscrobbler.com/2.0/?method=album.getinfo&api_key={}&artist={}&album={}&format=json",
        percent_encode(api_key),
        percent_encode(artist),
        percent_encode(album)
    ))
}

/// The picture in an answer to [`subsonic_album_info_url`] or [`lastfm_album_url`]. A link into the Subsonic API is
/// left out: it carries the login.
pub fn album_cover_link(body: &Value) -> Option<String> {
    let info = &body["subsonic-response"]["albumInfo"];
    ["largeImageUrl", "mediumImageUrl", "smallImageUrl"]
        .iter()
        .filter_map(|size| info[*size].as_str())
        .chain(
            body["album"]["image"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter_map(|image| image["#text"].as_str()),
        )
        .find(|link| {
            (link.starts_with("https://") || link.starts_with("http://"))
                && !link.contains("/rest/")
        })
        .map(str::to_owned)
}

/// The account's entry in `getNowPlaying`.
fn navidrome_entry<'a>(body: &'a Value, username: &str) -> Option<&'a Value> {
    let entries = body["subsonic-response"]["nowPlaying"]["entry"].as_array()?;
    let target_user = username.trim();
    entries
        .iter()
        .find(|e| {
            target_user.is_empty()
                || e["username"]
                    .as_str()
                    .is_some_and(|u| u.eq_ignore_ascii_case(target_user))
        })
        .or_else(|| entries.first())
}

/// Where the playing album's picture is asked for, by the Album Art Mode.
pub fn navidrome_cover_request(body: &Value, salt: &str, opts: &Value) -> Option<String> {
    let text = |key: &str| opts[key].as_str().unwrap_or("");
    let username = text("nd_username");
    let entry = navidrome_entry(body, username)?;
    match text("nd_albumArtMode") {
        "instance" => subsonic_album_info_url(
            text("nd_serverUrl"),
            entry["albumId"].as_str()?,
            username,
            text("nd_password"),
            salt,
        ),
        "lastfm" => lastfm_album_url(
            text("nd_lastfmApiKey"),
            entry["artist"].as_str()?,
            entry["album"].as_str()?,
        ),
        _ => None,
    }
}

pub fn navidrome_format_template(
    template: &str,
    song: &str,
    artist: &str,
    album: &str,
    year: Option<i64>,
    duration_secs: Option<i64>,
) -> String {
    let dur = duration_secs
        .filter(|&d| d > 0)
        .map(|d| format!("{}:{:02}", d / 60, d % 60))
        .unwrap_or_default();
    let yr = year
        .filter(|&y| y > 0)
        .map(|y| y.to_string())
        .unwrap_or_default();
    template
        .replace("{song}", song)
        .replace("{artist}", artist)
        .replace("{album}", album)
        .replace("{year}", &yr)
        .replace("{duration}", &dur)
        .trim()
        .to_owned()
}

pub fn parse_navidrome_activity(
    body: &Value,
    username: &str,
    cover: Option<&str>,
    opts: &Value,
    now_ms: i64,
) -> Option<Value> {
    let entry = navidrome_entry(body, username)?;
    let title = entry["title"].as_str().unwrap_or("Unknown Track");
    let artist = entry["artist"].as_str().unwrap_or("Unknown Artist");
    let album = entry["album"].as_str().unwrap_or("");
    let year = entry["year"].as_i64();
    let duration_secs = entry["duration"].as_i64().unwrap_or(0);
    let minutes_ago = entry["minutesAgo"].as_i64().unwrap_or(0);
    let state_str = entry["state"].as_str().unwrap_or("playing");
    let paused = state_str.eq_ignore_ascii_case("paused");
    if paused && opts["nd_hideOnPause"].as_bool().unwrap_or(true) {
        return None;
    }

    let act_type = opts["nd_activityType"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| opts["nd_activityType"].as_u64())
        .unwrap_or(2);
    let name_tpl = opts["nd_nameString"].as_str().unwrap_or("Navidrome");
    let name = if act_type == 0 {
        "Navidrome".to_owned()
    } else {
        let formatted =
            navidrome_format_template(name_tpl, title, artist, album, year, Some(duration_secs));
        if formatted.is_empty() {
            "Navidrome".to_owned()
        } else {
            formatted
        }
    };
    let details = navidrome_format_template(
        opts["nd_detailsString"].as_str().unwrap_or("{song}"),
        title,
        artist,
        album,
        year,
        Some(duration_secs),
    );
    let mut state_line = navidrome_format_template(
        opts["nd_stateString"].as_str().unwrap_or("{artist}"),
        title,
        artist,
        album,
        year,
        Some(duration_secs),
    );
    if paused {
        state_line = if state_line.is_empty() {
            "Paused".to_owned()
        } else {
            format!("{state_line} (Paused)")
        };
    }

    let client_id = opts["nd_clientId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ND_APP_ID);
    let elapsed_ms = minutes_ago.max(0) * 60_000;
    let start_ms = now_ms - elapsed_ms;
    let end_ms = (duration_secs > 0 && !paused).then_some(start_ms + duration_secs * 1000);

    let mut assets = serde_json::Map::new();
    if let Some(cover) = cover {
        assets.insert("large_image".to_owned(), json!(cover));
    }
    if opts["nd_showAlbum"].as_bool().unwrap_or(true) {
        let large_text = navidrome_format_template(
            opts["nd_largeTextString"].as_str().unwrap_or("{album}"),
            title,
            artist,
            album,
            year,
            Some(duration_secs),
        );
        if !large_text.is_empty() {
            assets.insert("large_text".to_owned(), json!(large_text));
        }
    }
    if opts["nd_showSmallImage"].as_bool().unwrap_or(false) {
        assets.insert("small_text".to_owned(), json!("Navidrome"));
    }

    let status_display_type = match opts["nd_statusDisplayType"].as_str().unwrap_or("artist") {
        "off" => Some(0),
        "track" => Some(2),
        _ => Some(1),
    };

    Some(build_activity(
        client_id,
        &name,
        if paused { 0 } else { act_type },
        non_empty(&details),
        non_empty(&state_line),
        status_display_type,
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        Vec::new(),
    ))
}

pub fn parse_abs_activity(body: &Value, server_url: &str, now_ms: i64) -> Option<Value> {
    let sessions = body["sessions"].as_array().or_else(|| body.as_array())?;
    let session = sessions.first()?;
    let meta = &session["mediaMetadata"];
    let title = session["displayTitle"]
        .as_str()
        .or_else(|| meta["title"].as_str())?;
    let author = session["displayAuthor"]
        .as_str()
        .or_else(|| meta["authorName"].as_str())
        .unwrap_or("Audiobookshelf");
    let duration_ms = session["duration"].as_f64().map(|d| (d * 1000.0) as i64);
    let current_ms = session["currentTime"]
        .as_f64()
        .map(|t| (t * 1000.0) as i64)
        .unwrap_or(0);
    let start_ms = now_ms - current_ms;
    let end_ms = duration_ms.filter(|&d| d > 0).map(|d| start_ms + d);
    let library_item_id = session["libraryItemId"].as_str().unwrap_or("");
    let mut assets = serde_json::Map::new();
    if !library_item_id.is_empty()
        && let Some(base) = normalized_base_url(server_url)
    {
        assets.insert(
            "large_image".to_owned(),
            json!(format!("{base}/api/items/{library_item_id}/cover")),
        );
    }
    assets.insert("large_text".to_owned(), json!(title));
    Some(build_activity(
        ABS_APP_ID,
        "Audiobookshelf",
        2,
        Some(title),
        Some(author),
        Some(2),
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        Vec::new(),
    ))
}

pub fn parse_gensokyo_activity(body: &Value, now_ms: i64) -> Option<Value> {
    let song = &body["SONGINFO"];
    let title = song["TITLE"].as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let artist = song["ARTIST"].as_str().unwrap_or("Gensokyo Radio").trim();
    let album = song["ALBUM"].as_str().unwrap_or("").trim();
    let played = body["TIMES"]["PLAYED"].as_i64().unwrap_or(0);
    let duration = body["TIMES"]["DURATION"].as_i64().unwrap_or(0);
    let start_ms = now_ms - played.max(0) * 1000;
    let end_ms = (duration > 0).then_some(start_ms + duration * 1000);
    let mut assets = serde_json::Map::new();
    if let Some(art) = body["MISC"]["ALBUMART"].as_str().filter(|s| !s.is_empty()) {
        let art_url = if art.starts_with("http") {
            art.to_owned()
        } else {
            format!("https://gensokyoradio.net/images/albums/200/{art}")
        };
        assets.insert("large_image".to_owned(), json!(art_url));
    }
    if !album.is_empty() {
        assets.insert("large_text".to_owned(), json!(album));
    }
    Some(build_activity(
        GR_APP_ID,
        "Gensokyo Radio",
        2,
        Some(title),
        non_empty(artist),
        Some(1),
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        Vec::new(),
    ))
}

pub fn parse_statsfm_activity(
    body: &Value,
    username: &str,
    opts: &Value,
    now_ms: i64,
) -> Option<Value> {
    if opts["sfm_shareSong"].as_bool() == Some(false) {
        return None;
    }
    let item = &body["item"];
    let track = &item["track"];
    let song = track["name"].as_str()?.trim();
    if song.is_empty() {
        return None;
    }
    let artists: Vec<&str> = track["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["name"].as_str())
        .collect();
    let artist = if artists.is_empty() {
        "Unknown Artist".to_owned()
    } else {
        artists.join(", ")
    };
    let album = track["albums"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|a| a["name"].as_str())
        .unwrap_or("");
    let album_art = track["albums"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|a| a["image"].as_str());
    let progress_ms = item["progressMs"].as_i64().unwrap_or(0);
    let duration_ms = track["durationMs"].as_i64().unwrap_or(0);
    let start_ms = now_ms - progress_ms.max(0);
    let end_ms = (duration_ms > 0).then_some(start_ms + duration_ms);

    let custom_status_name = opts["sfm_statusName"].as_str().unwrap_or("Stats.fm");
    let name = match opts["sfm_nameFormat"].as_str().unwrap_or("status-name") {
        "artist-first" => format!("{artist} - {song}"),
        "song-first" => format!("{song} - {artist}"),
        "artist" => artist.clone(),
        "song" => song.to_owned(),
        "album" if !album.is_empty() => album.to_owned(),
        "service-name" => "Stats.fm".to_owned(),
        _ => custom_status_name.to_owned(),
    };
    let mut assets = serde_json::Map::new();
    if opts["sfm_alwaysHideArt"].as_bool() != Some(true)
        && let Some(img) = album_art
    {
        assets.insert("large_image".to_owned(), json!(img));
    }
    if !album.is_empty() {
        assets.insert("large_text".to_owned(), json!(album));
    }
    let mut buttons = Vec::new();
    if opts["sfm_shareUsername"].as_bool().unwrap_or(false) && !username.trim().is_empty() {
        buttons.push((
            format!("Stats.fm (@{})", username.trim()),
            format!("https://stats.fm/user/{}", percent_encode(username.trim())),
        ));
    }
    let act_type = if opts["sfm_useListeningStatus"].as_bool().unwrap_or(true) {
        2
    } else {
        0
    };
    Some(build_activity(
        SFM_APP_ID,
        &name,
        act_type,
        Some(song),
        Some(&artist),
        Some(1),
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        buttons,
    ))
}

/// The artwork choice for a Jellyfin activity. `Pending` keeps the activity without artwork while the OMDb lookup
/// runs, so a configured OMDb key does not send a Jellyfin artwork request that will be replaced a moment later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JellyfinPoster {
    Poster(String),
    Pending,
    Fallback,
}

pub fn parse_jellyfin_activity(
    body: &Value,
    server_url: &str,
    opts: &Value,
    now_ms: i64,
    poster: JellyfinPoster,
) -> Option<Value> {
    let (session, item) = jellyfin_playing(body, opts)?;
    let title = item["Name"].as_str()?;
    let paused = session["PlayState"]["IsPaused"].as_bool().unwrap_or(false);
    let kind = item["Type"].as_str().unwrap_or("Movie");
    let series = item["SeriesName"].as_str();
    let season = item["ParentIndexNumber"].as_u64();
    let episode = item["IndexNumber"].as_u64();
    let details = if kind == "Episode"
        && let Some(series_name) = series
    {
        if opts["jf_showEpisodeName"].as_bool().unwrap_or(false) {
            format!("{series_name} - {title}")
        } else {
            series_name.to_owned()
        }
    } else {
        title.to_owned()
    };
    let ep_short = opts["jf_episodeFormat"].as_str() == Some("short");
    let mut state = match (kind, season, episode) {
        ("Episode", Some(s), Some(e)) => {
            if ep_short {
                format!("S{s:02}E{e:02}")
            } else {
                format!("Season {s}, Episode {e}")
            }
        }
        ("Audio", _, _) => item["Artists"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .unwrap_or("Jellyfin")
            .to_owned(),
        _ => item["ProductionYear"]
            .as_u64()
            .map(|y| y.to_string())
            .unwrap_or_default(),
    };
    if paused {
        state = if state.is_empty() {
            "Paused".to_owned()
        } else {
            format!("{state} (Paused)")
        };
    }

    let pos_ticks = session["PlayState"]["PositionTicks"].as_i64().unwrap_or(0);
    let len_ticks = item["RunTimeTicks"].as_i64().unwrap_or(0);
    let start_ms = now_ms - pos_ticks / 10_000;
    let end_ms = (!paused && len_ticks > 0).then_some(start_ms + len_ticks / 10_000);

    let act_type = match opts["jf_overrideType"].as_str().unwrap_or("off") {
        "listening" => 2,
        "watching" => 3,
        "playing" => 0,
        _ => {
            if kind == "Audio" {
                2
            } else {
                3
            }
        }
    };
    let name = match opts["jf_nameDisplay"].as_str().unwrap_or("default") {
        "custom" => opts["jf_customName"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Jellyfin")
            .to_owned(),
        "title" => title.to_owned(),
        _ => "Jellyfin".to_owned(),
    };

    let mut assets = serde_json::Map::new();
    if !opts["jf_privacyMode"].as_bool().unwrap_or(false) {
        let poster = if kind == "Audio" {
            JellyfinPoster::Fallback
        } else {
            poster
        };
        match poster {
            JellyfinPoster::Poster(poster)
                if poster.starts_with("https://") || poster.starts_with("http://") =>
            {
                assets.insert("large_image".to_owned(), json!(poster));
            }
            JellyfinPoster::Poster(_) | JellyfinPoster::Pending => {}
            JellyfinPoster::Fallback => {
                if let Some(base) = jellyfin_base_url(server_url) {
                    let cover_id = if opts["jf_coverType"].as_str() == Some("series") {
                        item["SeriesId"].as_str().or_else(|| item["Id"].as_str())
                    } else {
                        item["Id"].as_str()
                    };
                    if let Some(id) = cover_id {
                        assets.insert(
                            "large_image".to_owned(),
                            json!(format!("{base}/Items/{id}/Images/Primary")),
                        );
                    }
                }
            }
        }
    }

    Some(build_activity(
        JF_APP_ID,
        &name,
        act_type,
        non_empty(&details),
        non_empty(&state),
        Some(2),
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        Vec::new(),
    ))
}

pub fn parse_plex_activity(
    body: &Value,
    server_url: &str,
    opts: &Value,
    now_ms: i64,
) -> Option<Value> {
    let items = body["MediaContainer"]["Metadata"].as_array()?;
    let want_user = opts["px_username"].as_str().map(str::trim).unwrap_or("");
    let item = items.iter().find(|m| {
        want_user.is_empty()
            || m["User"]["title"]
                .as_str()
                .is_some_and(|u| u.eq_ignore_ascii_case(want_user))
    })?;
    let title = item["title"].as_str()?;
    let player_state = item["Player"]["state"].as_str().unwrap_or("playing");
    let paused = player_state.eq_ignore_ascii_case("paused");
    if paused && !opts["px_showPausedState"].as_bool().unwrap_or(true) {
        return None;
    }
    let kind = item["type"].as_str().unwrap_or("movie");
    let details = match kind {
        "episode" => {
            let show = item["grandparentTitle"].as_str().unwrap_or("Plex");
            if opts["px_showEpisodeName"].as_bool().unwrap_or(true) {
                format!("{show} - {title}")
            } else {
                show.to_owned()
            }
        }
        "track" => title.to_owned(),
        _ => title.to_owned(),
    };
    let mut state = match kind {
        "episode" => {
            let s = item["parentIndex"].as_u64().unwrap_or(1);
            let e = item["index"].as_u64().unwrap_or(1);
            format!("S{s:02}E{e:02}")
        }
        "track" => item["grandparentTitle"]
            .as_str()
            .unwrap_or("Unknown Artist")
            .to_owned(),
        _ => item["year"]
            .as_u64()
            .map(|y| y.to_string())
            .unwrap_or_default(),
    };
    if paused {
        state = if state.is_empty() {
            "Paused".to_owned()
        } else {
            format!("{state} (Paused)")
        };
    }

    let offset_ms = item["viewOffset"].as_i64().unwrap_or(0);
    let duration_ms = item["duration"].as_i64().unwrap_or(0);
    let start_ms = now_ms - offset_ms;
    let end_ms = (!paused && duration_ms > 0).then_some(start_ms + duration_ms);

    let mut assets = serde_json::Map::new();
    if opts["px_showCover"].as_bool().unwrap_or(false)
        && !opts["px_privacyMode"].as_bool().unwrap_or(false)
        && let Some(thumb) = item["thumb"].as_str()
        && let Some(base) = normalized_base_url(server_url)
    {
        assets.insert("large_image".to_owned(), json!(format!("{base}{thumb}")));
    }

    let act_type = if kind == "track" { 2 } else { 3 };
    Some(build_activity(
        PX_APP_ID,
        "Plex",
        act_type,
        non_empty(&details),
        non_empty(&state),
        Some(2),
        Some(start_ms),
        end_ms,
        Value::Object(assets),
        Vec::new(),
    ))
}

pub fn parse_tosu_activity(body: &Value, privacy: bool) -> Option<Value> {
    let state_num = body["state"]["number"].as_u64()?;
    let meta = &body["beatmap"];
    let title = meta["title"]
        .as_str()
        .or_else(|| body["menu"]["bm"]["metadata"]["title"].as_str())
        .unwrap_or("osu!");
    let artist = meta["artist"]
        .as_str()
        .or_else(|| body["menu"]["bm"]["metadata"]["artist"].as_str())
        .unwrap_or("");
    let diff = meta["version"]
        .as_str()
        .or_else(|| body["menu"]["bm"]["metadata"]["difficulty"].as_str())
        .unwrap_or("");
    let status_word = match state_num {
        2 => "Playing",
        1 => "Editing",
        7 => "Results",
        11 => "Multiplayer",
        _ => "Menu",
    };
    let details = if privacy {
        format!("{status_word} in osu!")
    } else if !artist.is_empty() {
        format!("{artist} - {title}")
    } else {
        title.to_owned()
    };
    let state = if privacy || diff.is_empty() {
        status_word.to_owned()
    } else {
        format!("[{diff}] ({status_word})")
    };
    Some(build_activity(
        TOSU_APP_ID,
        "osu!",
        0,
        non_empty(&details),
        non_empty(&state),
        None,
        None,
        None,
        json!({}),
        Vec::new(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_activity(
    application_id: &str,
    name: &str,
    activity_type: u64,
    details: Option<&str>,
    state: Option<&str>,
    status_display_type: Option<u64>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    assets: Value,
    buttons: Vec<(String, String)>,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("application_id".to_owned(), json!(application_id));
    obj.insert("name".to_owned(), json!(name));
    obj.insert("type".to_owned(), json!(activity_type));
    obj.insert("flags".to_owned(), json!(1));
    if let Some(d) = details {
        obj.insert("details".to_owned(), json!(d));
    }
    if let Some(s) = state {
        obj.insert("state".to_owned(), json!(s));
    }
    if let Some(dt) = status_display_type {
        obj.insert("status_display_type".to_owned(), json!(dt));
    }
    if start_ms.is_some() || end_ms.is_some() {
        let mut ts = serde_json::Map::new();
        if let Some(s) = start_ms {
            ts.insert("start".to_owned(), json!(s));
        }
        if let Some(e) = end_ms {
            ts.insert("end".to_owned(), json!(e));
        }
        obj.insert("timestamps".to_owned(), Value::Object(ts));
    }
    if let Some(map) = assets.as_object()
        && !map.is_empty()
    {
        obj.insert("assets".to_owned(), assets);
    }
    if !buttons.is_empty() {
        let labels: Vec<String> = buttons.iter().map(|(l, _)| l.clone()).collect();
        let urls: Vec<String> = buttons.iter().map(|(_, u)| u.clone()).collect();
        obj.insert("buttons".to_owned(), json!(labels));
        obj.insert("metadata".to_owned(), json!({ "button_urls": urls }));
    }
    Value::Object(obj)
}

fn non_empty(s: &str) -> Option<&str> {
    let t = s.trim();
    (!t.is_empty()).then_some(t)
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_subsonic_auth_token_using_md5() {
        assert_eq!(md5_hex("sesamec19b2d"), "26719a1196d2a940705a59634eb18eab");
        let url =
            subsonic_now_playing_url("https://music.example.com/", "alice", "sesame", "c19b2d")
                .unwrap();
        assert!(url.contains("t=26719a1196d2a940705a59634eb18eab&s=c19b2d"));
    }

    #[test]
    fn jellyfin_takes_a_bare_address_and_the_current_auth_header() {
        for (typed, want) in [
            ("https://media.example.com/jellyfin/", Some("https://media.example.com/jellyfin")),
            ("http://192.168.1.5:8096", Some("http://192.168.1.5:8096")),
            (" media.example.com ", Some("https://media.example.com")),
            ("ftp://media.example.com", None),
            ("", None),
        ] {
            assert_eq!(jellyfin_base_url(typed).as_deref(), want, "{typed:?}");
        }
        assert_eq!(
            jellyfin_auth_header("abc"),
            ("Authorization".to_owned(), "MediaBrowser Token=\"abc\"".to_owned())
        );
    }

    fn omdb_url(lookup: Option<JellyfinOmdbLookup>) -> Option<String> {
        match lookup? {
            JellyfinOmdbLookup::Request(url) => Some(url),
            JellyfinOmdbLookup::SeriesLookup { fallback, .. } => fallback,
        }
    }

    #[test]
    fn jellyfin_omdb_looks_up_video_posters_without_leaking_the_key() {
        let movie = json!([{
            "UserId": "alice",
            "NowPlayingItem": {
                "Type": "Movie", "Name": "The Matrix", "ProductionYear": 1999, "Id": "m1"
            }
        }]);
        let mut opts = json!({
            "jf_userId": "alice",
            "jf_showPausedState": true,
            "jf_privacyMode": false,
            "jf_coverType": "series",
            "jf_omdbApiKey": " key with space "
        });
        assert_eq!(
            omdb_url(jellyfin_omdb_lookup(&movie, &opts)).as_deref(),
            Some("https://www.omdbapi.com/?apikey=key%20with%20space&t=The%20Matrix&type=movie&y=1999")
        );
        opts["jf_privacyMode"] = json!(true);
        assert_eq!(jellyfin_omdb_lookup(&movie, &opts), None);
        opts["jf_privacyMode"] = json!(false);
        opts["jf_omdbApiKey"] = json!("");
        assert_eq!(jellyfin_omdb_lookup(&movie, &opts), None);

        let mut identified = movie.clone();
        identified[0]["NowPlayingItem"]["ProviderIds"] = json!({"Imdb": "tt0133093"});
        opts["jf_omdbApiKey"] = json!("key");
        assert_eq!(
            omdb_url(jellyfin_omdb_lookup(&identified, &opts)).as_deref(),
            Some("https://www.omdbapi.com/?apikey=key&i=tt0133093")
        );

        let episode = json!([{
            "UserId": "alice",
            "NowPlayingItem": {
                "Type": "Episode", "Name": "Pilot", "SeriesName": "Severance",
                "ParentIndexNumber": 1, "IndexNumber": 2,
                "ProviderIds": {"Imdb": "tt9000001"}
            }
        }]);
        assert!(
            omdb_url(jellyfin_omdb_lookup(&episode, &opts))
                .unwrap()
                .ends_with("&t=Severance&type=series")
        );
        opts["jf_coverType"] = json!("item");
        assert!(
            omdb_url(jellyfin_omdb_lookup(&episode, &opts))
                .unwrap()
                .ends_with("&i=tt9000001")
        );
        let mut unnamed_episode = episode.clone();
        unnamed_episode[0]["NowPlayingItem"]
            .as_object_mut()
            .unwrap()
            .remove("ProviderIds");
        assert!(
            omdb_url(jellyfin_omdb_lookup(&unnamed_episode, &opts))
                .unwrap()
                .ends_with("&t=Severance&type=series&Season=1&Episode=2")
        );

        let audio = json!([{"UserId": "alice", "NowPlayingItem": {"Type": "Audio", "Name": "Song"}}]);
        assert_eq!(jellyfin_omdb_lookup(&audio, &opts), None);
    }

    #[test]
    fn jellyfin_omdb_reads_the_series_imdb_id_instead_of_guessing_the_title() {
        let mut body = json!([{
            "UserId": "f02e1ea5f24c4e5990bd73cc6ef3b60a",
            "NowPlayingItem": {
                "Type": "Episode", "Name": "Episode 1", "Id": "episode-1",
                "SeriesName": "Umamusume: Cinderella Gray", "SeriesId": "0201c7db887fa4d36028b5606a8e8b9d",
                "ParentIndexNumber": 1, "IndexNumber": 1
            }
        }]);
        let mut opts = json!({
            "jf_userId": "f02e1ea5f24c4e5990bd73cc6ef3b60a",
            "jf_serverUrl": "https://jellyfin.example",
            "jf_privacyMode": false,
            "jf_coverType": "series",
            "jf_omdbApiKey": "omdb-secret"
        });
        let series_url = "https://jellyfin.example/Users/f02e1ea5f24c4e5990bd73cc6ef3b60a/Items/0201c7db887fa4d36028b5606a8e8b9d";
        let fallback = "https://www.omdbapi.com/?apikey=omdb-secret&t=Umamusume%3A%20Cinderella%20Gray&type=series";
        assert_eq!(
            jellyfin_omdb_lookup(&body, &opts),
            Some(JellyfinOmdbLookup::SeriesLookup {
                series_url: series_url.to_owned(),
                fallback: Some(fallback.to_owned())
            })
        );

        let series = json!({
            "Type": "Series", "Name": "Umamusume: Cinderella Gray",
            "ProviderIds": {"Tmdb": "262700", "Imdb": "tt35437675", "Tvdb": "453673"}
        });
        let imdb = imdb_id(&series["ProviderIds"]).unwrap();
        assert_eq!(imdb, "tt35437675");
        let omdb = jellyfin_omdb_imdb_request(&body, &opts, imdb).unwrap();
        assert_eq!(
            omdb,
            "https://www.omdbapi.com/?apikey=omdb-secret&i=tt35437675"
        );
        assert!(!omdb.contains("Umamusume"));

        // The show's ID is settled from Jellyfin, so the OMDb title spelling no longer matters.
        assert_eq!(imdb_id(&json!({"Tmdb": "262700"})), None);
        assert_eq!(imdb_id(&json!({"Imdb": "not-an-id"})), None);
        assert_eq!(jellyfin_omdb_imdb_request(&body, &opts, "tt35437675").as_deref(), Some(omdb.as_str()));
        opts["jf_privacyMode"] = json!(true);
        assert_eq!(jellyfin_omdb_imdb_request(&body, &opts, imdb), None);
        opts["jf_privacyMode"] = json!(false);
        opts["jf_omdbApiKey"] = json!("");
        assert_eq!(jellyfin_omdb_imdb_request(&body, &opts, imdb), None);
        opts["jf_omdbApiKey"] = json!("omdb-secret");

        // A session item that already carries the show's ID needs no series-record request.
        body[0]["NowPlayingItem"]["SeriesProviderIds"] = json!({"Imdb": "tt35437675"});
        assert_eq!(
            jellyfin_omdb_lookup(&body, &opts),
            Some(JellyfinOmdbLookup::Request(
                "https://www.omdbapi.com/?apikey=omdb-secret&i=tt35437675".to_owned()
            ))
        );
        body[0]["NowPlayingItem"]["Type"] = json!("Audio");
        assert_eq!(jellyfin_omdb_lookup(&body, &opts), None);
    }

    #[test]
    fn omdb_poster_is_public_and_follows_the_response_flag() {
        let poster = "https://m.media-amazon.com/images/M/poster.jpg";
        assert_eq!(
            omdb_poster_link(&json!({"Response": "True", "Poster": poster})).as_deref(),
            Some(poster)
        );
        assert_eq!(omdb_poster_link(&json!({"Response": "True", "Poster": "N/A"})), None);
        assert_eq!(
            omdb_poster_link(&json!({"Response": "False", "Error": "Movie not found!", "Poster": poster})),
            None
        );
        assert_eq!(omdb_poster_link(&json!({"Response": "True"})), None);
    }

    #[test]
    fn jellyfin_uses_omdb_art_only_for_video_while_it_is_allowed() {
        let body = json!([{
            "UserId": "alice",
            "PlayState": {"IsPaused": false, "PositionTicks": 0},
            "NowPlayingItem": {
                "Type": "Movie", "Name": "The Matrix", "Id": "movie-1", "SeriesId": "series-1",
                "RunTimeTicks": 0
            }
        }]);
        let opts = json!({
            "jf_userId": "alice",
            "jf_coverType": "series",
            "jf_showPausedState": true,
            "jf_privacyMode": false
        });
        let poster = "https://m.media-amazon.com/images/M/poster.jpg";
        let act = parse_jellyfin_activity(
            &body,
            "https://jf.local",
            &opts,
            0,
            JellyfinPoster::Poster(poster.to_owned()),
        )
        .unwrap();
        assert_eq!(act["assets"]["large_image"], json!(poster));
        let fallback =
            parse_jellyfin_activity(&body, "https://jf.local", &opts, 0, JellyfinPoster::Fallback)
                .unwrap();
        assert_eq!(
            fallback["assets"]["large_image"],
            json!("https://jf.local/Items/series-1/Images/Primary")
        );
        let pending =
            parse_jellyfin_activity(&body, "https://jf.local", &opts, 0, JellyfinPoster::Pending)
                .unwrap();
        assert!(pending["assets"]["large_image"].is_null(), "no Jellyfin art while OMDb is pending");
        let mut private = opts.clone();
        private["jf_privacyMode"] = json!(true);
        let hidden = parse_jellyfin_activity(
            &body,
            "https://jf.local",
            &private,
            0,
            JellyfinPoster::Poster(poster.to_owned()),
        )
        .unwrap();
        assert!(hidden["assets"]["large_image"].is_null());
        let mut audio = body.clone();
        audio[0]["NowPlayingItem"]["Type"] = json!("Audio");
        let listening = parse_jellyfin_activity(
            &audio,
            "https://jf.local",
            &opts,
            0,
            JellyfinPoster::Poster(poster.to_owned()),
        )
        .unwrap();
        assert_eq!(
            listening["assets"]["large_image"],
            json!("https://jf.local/Items/series-1/Images/Primary")
        );
    }

    #[test]
    fn an_album_cover_never_carries_the_login() {
        let body = json!({"subsonic-response": {"nowPlaying": {"entry": [
            {"username": "alice", "albumId": "al-1", "artist": "ZUN", "album": "A & B"}
        ]}}});
        let mut opts = json!({
            "nd_serverUrl": "https://nd.local",
            "nd_username": "alice",
            "nd_password": "pw",
            "nd_lastfmApiKey": "key",
            "nd_albumArtMode": "none"
        });
        assert_eq!(navidrome_cover_request(&body, "salt", &opts), None);
        opts["nd_albumArtMode"] = json!("instance");
        assert!(
            navidrome_cover_request(&body, "salt", &opts)
                .unwrap()
                .starts_with("https://nd.local/rest/getAlbumInfo2.view?id=al-1&u=alice&")
        );
        opts["nd_albumArtMode"] = json!("lastfm");
        assert!(
            navidrome_cover_request(&body, "salt", &opts)
                .unwrap()
                .contains("&artist=ZUN&album=A%20%26%20B&")
        );

        let private = "https://nd.local/rest/getCoverArt?id=al-1&u=alice&t=token&s=salt";
        let info = |large: &str, small: &str| {
            json!({"subsonic-response": {"albumInfo": {"largeImageUrl": large, "smallImageUrl": small}}})
        };
        assert_eq!(album_cover_link(&info(private, "")), None);
        assert_eq!(
            album_cover_link(&info(private, "https://nd.local/share/img/x?size=300")).as_deref(),
            Some("https://nd.local/share/img/x?size=300")
        );
        let lastfm = json!({"album": {"image": [
            {"#text": "https://lastfm.freetls.fastly.net/s.png", "size": "small"},
            {"#text": "https://lastfm.freetls.fastly.net/l.png", "size": "large"},
            {"#text": "", "size": "mega"}
        ]}});
        assert_eq!(
            album_cover_link(&lastfm).as_deref(),
            Some("https://lastfm.freetls.fastly.net/l.png")
        );
    }

    #[test]
    fn parses_navidrome_statsfm_and_gensokyo_payloads() {
        let nd = json!({
            "subsonic-response": {
                "nowPlaying": {
                    "entry": [{
                        "username": "alice",
                        "title": "Bad Apple!!",
                        "artist": "Alstroemeria Records",
                        "album": "Lovelight",
                        "duration": 318,
                        "minutesAgo": 1
                    }]
                }
            }
        });
        let opts = json!({
            "nd_activityType": "2",
            "nd_detailsString": "{song}",
            "nd_stateString": "{artist}",
            "nd_largeTextString": "{album}",
            "nd_showAlbum": true,
            "nd_hideOnPause": true
        });
        let act = parse_navidrome_activity(
            &nd,
            "alice",
            Some("https://nd.local/share/img/abc"),
            &opts,
            1_000_000,
        )
        .unwrap();
        assert_eq!(act["assets"]["large_image"], json!("https://nd.local/share/img/abc"));
        assert_eq!(act["details"], json!("Bad Apple!!"));
        assert_eq!(act["state"], json!("Alstroemeria Records"));
        assert_eq!(act["assets"]["large_text"], json!("Lovelight"));

        let sfm = json!({
            "item": {
                "progressMs": 12_000,
                "track": {
                    "name": "Night of Nights",
                    "durationMs": 180_000,
                    "artists": [{"name": "COOL&CREATE"}],
                    "albums": [{"name": "Flowering ERIN", "image": "https://i.scdn.co/abc"}]
                }
            }
        });
        let sfm_act =
            parse_statsfm_activity(&sfm, "alice", &json!({"sfm_shareSong": true}), 500_000)
                .unwrap();
        assert_eq!(sfm_act["details"], json!("Night of Nights"));

        let gr = json!({
            "SONGINFO": {"TITLE": "U.N. Owen Was Her?", "ARTIST": "ZUN", "ALBUM": "EoSD"},
            "TIMES": {"PLAYED": 10, "DURATION": 200},
            "MISC": {"ALBUMART": "eosd.jpg"}
        });
        let gr_act = parse_gensokyo_activity(&gr, 200_000).unwrap();
        assert_eq!(gr_act["name"], json!("Gensokyo Radio"));
        assert_eq!(gr_act["details"], json!("U.N. Owen Was Her?"));
    }
}
