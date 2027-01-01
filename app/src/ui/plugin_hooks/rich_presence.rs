//! RichPresence hub UI hooks: background service polling, response parsing, slot publishing,
//! and multi-service status card (Equicord `src/equicordplugins/richPresence`, GPL-3.0-or-later).

use super::super::{Root, color};
use super::action_chip;
use crate::net::Request;
use crate::plugins::State;
use crate::plugins::rich_presence::{
    ID, JellyfinOmdbLookup, JellyfinPoster, album_cover_link, imdb_id, jellyfin_auth_header,
    jellyfin_base_url, jellyfin_omdb_imdb_request, jellyfin_omdb_lookup, md5_hex,
    navidrome_cover_request, normalized_base_url, omdb_poster_link, parse_abs_activity,
    parse_gensokyo_activity, parse_jellyfin_activity, parse_navidrome_activity, parse_plex_activity,
    parse_statsfm_activity, parse_tosu_activity, percent_encode, set_status, status_snapshot,
    subsonic_now_playing_url,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const KEY_ABS: &str = "rp-hub:abs";
const KEY_TOSU: &str = "rp-hub:tosu";
const KEY_SFM: &str = "rp-hub:sfm";
const KEY_JF: &str = "rp-hub:jf";
const KEY_GR: &str = "rp-hub:gr";
const KEY_ND: &str = "rp-hub:nd";
const KEY_PX: &str = "rp-hub:px";
/// The answer to `external-assets`, with the service's key after it.
const ASSETS_KEY: &str = "rp-hub-assets:";
/// The answer to an album's cover lookup, with the lookup's id after it.
const COVER_KEY: &str = "rp-hub-cover:";
/// The answer to an OMDb poster lookup, with the lookup's id after it.
const OMDB_KEY: &str = "rp-hub-omdb:";
/// The answer to a Jellyfin series-record lookup for the show's IMDb ID, with the lookup's id after it.
const SERIES_KEY: &str = "rp-hub-jfseries:";
const ND_SALT: &str = "gvc7f2";
/// How long a picture without an answer is left alone.
const RETRY: Duration = Duration::from_secs(300);
/// OMDb's free key allows 1,000 requests a day, so a miss is not asked for again as soon as an album cover.
const OMDB_RETRY: Duration = Duration::from_secs(1800);
const MAX_PICTURES: usize = 256;

/// Every service with its switch. Each publishes its own activity, as in the original, so an idle one leaves the
/// others' alone.
const SERVICES: [(&str, &str); 7] = [
    (KEY_ABS, "abs_enabled"),
    (KEY_TOSU, "tosu_enabled"),
    (KEY_SFM, "sfm_enabled"),
    (KEY_JF, "jf_enabled"),
    (KEY_GR, "gr_enabled"),
    (KEY_ND, "nd_enabled"),
    (KEY_PX, "px_enabled"),
];

/// The local activity slot of a service.
fn slot(key: &str) -> u64 {
    let index = SERVICES.iter().position(|(known, _)| *known == key).unwrap_or(0);
    u64::MAX - 100 - index as u64
}

/// Links that were looked up, and what each became.
#[derive(Default)]
struct Pictures(HashMap<String, (Option<String>, Instant)>);

impl Pictures {
    fn get(&self, link: &str) -> Option<&str> {
        self.0.get(link)?.0.as_deref()
    }

    /// Whether `link` has to be asked for now. It counts as asked from here on.
    fn ask(&mut self, link: &str, now: Instant) -> bool {
        self.ask_for(link, now, RETRY)
    }

    /// Like [`Self::ask`], with the wait before a miss is asked for again.
    fn ask_for(&mut self, link: &str, now: Instant, retry: Duration) -> bool {
        if let Some((found, at)) = self.0.get(link)
            && (found.is_some() || now.duration_since(*at) < retry)
        {
            return false;
        }
        if self.0.len() >= MAX_PICTURES {
            self.0.clear();
        }
        self.0.insert(link.to_owned(), (None, now));
        true
    }

    fn answer(&mut self, link: &str, found: Option<String>, now: Instant) {
        self.0.insert(link.to_owned(), (found, now));
    }

    /// Puts Discord's own path in place of each picture link, and takes out a link that has none, since
    /// Discord shows no raw link. Returns the links to ask for.
    fn place(&mut self, activity: &mut Value, now: Instant) -> Vec<String> {
        let mut wanted = Vec::new();
        let Some(assets) = activity.get_mut("assets").and_then(Value::as_object_mut) else {
            return wanted;
        };
        for name in ["large_image", "small_image"] {
            let Some(link) = assets.get(name).and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if !link.starts_with("http://") && !link.starts_with("https://") {
                continue;
            }
            if let Some(path) = self.get(&link) {
                let path = Value::from(path);
                assets.insert(name.to_owned(), path);
                continue;
            }
            assets.remove(name);
            if self.ask(&link, now) {
                wanted.push(link);
            }
        }
        wanted
    }
}

/// What a poster or series lookup is doing. A miss waits its retry time and then is asked for again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    Ask,
    Pending,
    Found(String),
    Missing,
}

/// Finished and in-flight lookups, by the hash of the request URL. Unlike [`Pictures`], it tells an unanswered
/// request from a miss, so artwork is held back while the answer is on its way.
#[derive(Default)]
struct Answers(HashMap<String, (Lookup, Instant)>);

impl Answers {
    fn check(&mut self, id: &str, now: Instant, retry: Duration) -> Lookup {
        if let Some((state, at)) = self.0.get(id) {
            match state {
                Lookup::Pending => return Lookup::Pending,
                Lookup::Found(answer) => return Lookup::Found(answer.clone()),
                Lookup::Missing if now.duration_since(*at) < retry => return Lookup::Missing,
                _ => {}
            }
        }
        if self.0.len() >= MAX_PICTURES {
            self.0.clear();
        }
        self.0.insert(id.to_owned(), (Lookup::Pending, now));
        Lookup::Ask
    }

    fn answer(&mut self, id: &str, answer: Option<String>, now: Instant) {
        let state = answer.map(Lookup::Found).unwrap_or(Lookup::Missing);
        self.0.insert(id.to_owned(), (state, now));
    }
}

thread_local! {
    static PICTURES: RefCell<Pictures> = RefCell::default();
    static COVERS: RefCell<Pictures> = RefCell::default();
    static OMDB_POSTERS: RefCell<Answers> = RefCell::default();
    static SERIES_IMDB: RefCell<Answers> = RefCell::default();
    /// Each service's activity with its picture links as the server gave them.
    static SHOWN: RefCell<HashMap<String, Value>> = RefCell::default();
    static POLL_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static TAB_IDX: Cell<usize> = const { Cell::new(0) };
}

fn on() -> bool {
    !crate::plugins::bypassed()
        && crate::plugins::with(|state| state.is_on(ID) && bool_of(state, "enabled"))
}

fn bool_of(state: &State, key: &str) -> bool {
    state.value(ID, key) == Value::Bool(true)
}

fn text_of(state: &State, key: &str) -> String {
    state.value(ID, key).as_str().unwrap_or("").to_owned()
}

fn num_of(state: &State, key: &str) -> f64 {
    state.value(ID, key).as_f64().unwrap_or(10.0)
}

fn snapshot_options(state: &State) -> Value {
    let pairs: [(&str, Value); 60] = [
        ("enabled", Value::from(bool_of(state, "enabled"))),
        ("abs_enabled", Value::from(bool_of(state, "abs_enabled"))),
        ("tosu_enabled", Value::from(bool_of(state, "tosu_enabled"))),
        ("sfm_enabled", Value::from(bool_of(state, "sfm_enabled"))),
        ("jf_enabled", Value::from(bool_of(state, "jf_enabled"))),
        ("gr_enabled", Value::from(bool_of(state, "gr_enabled"))),
        ("nd_enabled", Value::from(bool_of(state, "nd_enabled"))),
        ("px_enabled", Value::from(bool_of(state, "px_enabled"))),
        (
            "abs_serverUrl",
            Value::from(text_of(state, "abs_serverUrl")),
        ),
        ("abs_username", Value::from(text_of(state, "abs_username"))),
        ("abs_password", Value::from(text_of(state, "abs_password"))),
        ("sfm_username", Value::from(text_of(state, "sfm_username"))),
        (
            "sfm_shareUsername",
            Value::from(bool_of(state, "sfm_shareUsername")),
        ),
        (
            "sfm_shareSong",
            Value::from(bool_of(state, "sfm_shareSong")),
        ),
        (
            "sfm_hideWithSpotify",
            Value::from(bool_of(state, "sfm_hideWithSpotify")),
        ),
        (
            "sfm_hideWithExternalRPC",
            Value::from(bool_of(state, "sfm_hideWithExternalRPC")),
        ),
        (
            "sfm_statusName",
            Value::from(text_of(state, "sfm_statusName")),
        ),
        (
            "sfm_nameFormat",
            Value::from(text_of(state, "sfm_nameFormat")),
        ),
        (
            "sfm_useListeningStatus",
            Value::from(bool_of(state, "sfm_useListeningStatus")),
        ),
        (
            "sfm_missingArt",
            Value::from(text_of(state, "sfm_missingArt")),
        ),
        ("sfm_showLogo", Value::from(bool_of(state, "sfm_showLogo"))),
        (
            "sfm_alwaysHideArt",
            Value::from(bool_of(state, "sfm_alwaysHideArt")),
        ),
        (
            "tosu_serverUrl",
            Value::from(text_of(state, "tosu_serverUrl")),
        ),
        (
            "tosu_privacyMode",
            Value::from(bool_of(state, "tosu_privacyMode")),
        ),
        ("jf_serverUrl", Value::from(text_of(state, "jf_serverUrl"))),
        ("jf_apiKey", Value::from(text_of(state, "jf_apiKey"))),
        (
            "jf_omdbApiKey",
            Value::from(text_of(state, "jf_omdbApiKey")),
        ),
        ("jf_userId", Value::from(text_of(state, "jf_userId"))),
        (
            "jf_nameDisplay",
            Value::from(text_of(state, "jf_nameDisplay")),
        ),
        (
            "jf_customName",
            Value::from(text_of(state, "jf_customName")),
        ),
        ("jf_coverType", Value::from(text_of(state, "jf_coverType"))),
        (
            "jf_episodeFormat",
            Value::from(text_of(state, "jf_episodeFormat")),
        ),
        (
            "jf_showEpisodeName",
            Value::from(bool_of(state, "jf_showEpisodeName")),
        ),
        (
            "jf_overrideType",
            Value::from(text_of(state, "jf_overrideType")),
        ),
        (
            "jf_showPausedState",
            Value::from(bool_of(state, "jf_showPausedState")),
        ),
        (
            "jf_privacyMode",
            Value::from(bool_of(state, "jf_privacyMode")),
        ),
        ("px_serverUrl", Value::from(text_of(state, "px_serverUrl"))),
        ("px_token", Value::from(text_of(state, "px_token"))),
        ("px_username", Value::from(text_of(state, "px_username"))),
        (
            "px_showEpisodeName",
            Value::from(bool_of(state, "px_showEpisodeName")),
        ),
        ("px_showCover", Value::from(bool_of(state, "px_showCover"))),
        (
            "px_showPausedState",
            Value::from(bool_of(state, "px_showPausedState")),
        ),
        (
            "px_privacyMode",
            Value::from(bool_of(state, "px_privacyMode")),
        ),
        (
            "gr_refreshInterval",
            Value::from(num_of(state, "gr_refreshInterval")),
        ),
        ("nd_serverUrl", Value::from(text_of(state, "nd_serverUrl"))),
        ("nd_username", Value::from(text_of(state, "nd_username"))),
        ("nd_password", Value::from(text_of(state, "nd_password"))),
        ("nd_clientId", Value::from(text_of(state, "nd_clientId"))),
        (
            "nd_showSmallImage",
            Value::from(bool_of(state, "nd_showSmallImage")),
        ),
        ("nd_showAlbum", Value::from(bool_of(state, "nd_showAlbum"))),
        (
            "nd_albumArtMode",
            Value::from(text_of(state, "nd_albumArtMode")),
        ),
        (
            "nd_lastfmApiKey",
            Value::from(text_of(state, "nd_lastfmApiKey")),
        ),
        (
            "nd_refreshInterval",
            Value::from(num_of(state, "nd_refreshInterval")),
        ),
        ("nd_activityType", state.value(ID, "nd_activityType")),
        (
            "nd_nameString",
            Value::from(text_of(state, "nd_nameString")),
        ),
        (
            "nd_detailsString",
            Value::from(text_of(state, "nd_detailsString")),
        ),
        (
            "nd_stateString",
            Value::from(text_of(state, "nd_stateString")),
        ),
        (
            "nd_largeTextString",
            Value::from(text_of(state, "nd_largeTextString")),
        ),
        (
            "nd_statusDisplayType",
            Value::from(text_of(state, "nd_statusDisplayType")),
        ),
        (
            "nd_hideOnPause",
            Value::from(bool_of(state, "nd_hideOnPause")),
        ),
    ];
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl Root {
    pub(in crate::ui) fn rich_presence_ensure_poller(&mut self, cx: &mut Context<Self>) {
        if !on() {
            if POLL_ACTIVE.with(|c| c.get()) {
                POLL_ACTIVE.with(|c| c.set(false));
                self.clear_rich_presence_activities();
                set_status(None, dc_intl::t("yJyctb"), None);
            }
            return;
        }
        if POLL_ACTIVE.with(|c| c.get()) {
            return;
        }
        POLL_ACTIVE.with(|c| c.set(true));
        self.rich_presence_poll_now(cx);
        cx.spawn(async move |this, cx| {
            loop {
                let secs = crate::plugins::with(|state| {
                    let g = num_of(state, "gr_refreshInterval");
                    let n = num_of(state, "nd_refreshInterval");
                    g.min(n).clamp(5.0, 60.0) as u64
                });
                cx.background_executor()
                    .timer(Duration::from_secs(secs))
                    .await;
                let keep_going = this.update(cx, |root, cx| {
                    if !on() {
                        POLL_ACTIVE.with(|c| c.set(false));
                        root.clear_rich_presence_activities();
                        return false;
                    }
                    root.rich_presence_poll_now(cx);
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    POLL_ACTIVE.with(|c| c.set(false));
                    break;
                }
            }
        })
        .detach();
    }

    fn clear_rich_presence_activities(&mut self) {
        for (key, _) in SERVICES {
            self.show_rich_presence(key, None);
        }
    }

    fn show_rich_presence(&mut self, key: &str, activity: Option<Value>) {
        let Some(mut activity) = activity else {
            SHOWN.with_borrow_mut(|shown| shown.remove(key));
            self.set_rich_presence_activity(slot(key), None);
            return;
        };
        SHOWN.with_borrow_mut(|shown| shown.insert(key.to_owned(), activity.clone()));
        let wanted =
            PICTURES.with_borrow_mut(|pictures| pictures.place(&mut activity, Instant::now()));
        if !wanted.is_empty() {
            let _ = self.requests.send(Request::PluginRpcAssets {
                key: format!("{ASSETS_KEY}{key}"),
                app_id: activity["application_id"].as_str().unwrap_or("0").to_owned(),
                keys: wanted,
            });
        }
        self.set_rich_presence_activity(slot(key), Some(activity));
    }

    /// The playing album's cover, asked for once. The next poll shows it.
    fn navidrome_cover(&mut self, data: &Value, opts: &Value) -> Option<String> {
        let url = navidrome_cover_request(data, ND_SALT, opts)?;
        // The address holds the login, so the answer is matched by its hash.
        let id = md5_hex(&url);
        let (found, ask) = COVERS.with_borrow_mut(|covers| {
            let found = covers.get(&id).map(str::to_owned);
            let ask = found.is_none() && covers.ask(&id, Instant::now());
            (found, ask)
        });
        if ask {
            let _ = self.requests.send(Request::PluginRichPresenceHttp {
                key: format!("{COVER_KEY}{id}"),
                url,
                headers: Vec::new(),
            });
        }
        found
    }

    /// Checks OMDb's poster cache and asks for `url` when it has no answer yet. The address holds the API key, so
    /// the answer is matched by its hash and the next Jellyfin poll shows the poster.
    fn omdb_poster(&mut self, url: &str) -> JellyfinPoster {
        let id = md5_hex(url);
        match OMDB_POSTERS.with_borrow_mut(|posters| posters.check(&id, Instant::now(), OMDB_RETRY)) {
            Lookup::Found(poster) => JellyfinPoster::Poster(poster),
            Lookup::Missing => JellyfinPoster::Fallback,
            Lookup::Pending => JellyfinPoster::Pending,
            Lookup::Ask => {
                let _ = self.requests.send(Request::PluginRichPresenceHttp {
                    key: format!("{OMDB_KEY}{id}"),
                    url: url.to_owned(),
                    headers: Vec::new(),
                });
                JellyfinPoster::Pending
            }
        }
    }

    /// The playing video's OMDb poster, asked for once. For a series poster the show's IMDb ID is first read from
    /// Jellyfin's series record when the session item does not carry it.
    fn jf_omdb_poster(&mut self, data: &Value, opts: &Value) -> JellyfinPoster {
        let Some(lookup) = jellyfin_omdb_lookup(data, opts) else {
            return JellyfinPoster::Fallback;
        };
        match lookup {
            JellyfinOmdbLookup::Request(url) => self.omdb_poster(&url),
            JellyfinOmdbLookup::SeriesLookup {
                series_url,
                fallback,
            } => {
                let id = md5_hex(&series_url);
                match SERIES_IMDB
                    .with_borrow_mut(|series| series.check(&id, Instant::now(), RETRY))
                {
                    Lookup::Found(imdb) => jellyfin_omdb_imdb_request(data, opts, &imdb)
                        .map_or(JellyfinPoster::Fallback, |url| self.omdb_poster(&url)),
                    Lookup::Missing => fallback
                        .as_deref()
                        .map_or(JellyfinPoster::Fallback, |url| self.omdb_poster(url)),
                    Lookup::Pending => JellyfinPoster::Pending,
                    Lookup::Ask => {
                        let api_key = opts["jf_apiKey"].as_str().unwrap_or("").trim();
                        let headers = if api_key.is_empty() {
                            Vec::new()
                        } else {
                            vec![jellyfin_auth_header(api_key)]
                        };
                        let _ = self.requests.send(Request::PluginRichPresenceHttp {
                            key: format!("{SERIES_KEY}{id}"),
                            url: series_url,
                            headers,
                        });
                        JellyfinPoster::Pending
                    }
                }
            }
        }
    }

    pub(in crate::ui) fn rich_presence_poll_now(&mut self, cx: &mut Context<Self>) {
        if !on() {
            self.clear_rich_presence_activities();
            return;
        }
        let opts = crate::plugins::with(snapshot_options);
        for (key, switch) in SERVICES {
            if opts[switch].as_bool() != Some(true) {
                self.show_rich_presence(key, None);
            }
        }
        let mut dispatched = false;

        if opts["abs_enabled"].as_bool() == Some(true)
            && let Some(base) = normalized_base_url(opts["abs_serverUrl"].as_str().unwrap_or(""))
        {
            let token = opts["abs_password"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_owned();
            let headers = if token.is_empty() {
                Vec::new()
            } else {
                vec![("Authorization".to_owned(), format!("Bearer {token}"))]
            };
            let _ = self.requests.send(Request::PluginRichPresenceHttp {
                key: KEY_ABS.to_owned(),
                url: format!("{base}/api/me/listening-sessions?itemsPerPage=1"),
                headers,
            });
            dispatched = true;
        }

        if opts["tosu_enabled"].as_bool() == Some(true) {
            let url = opts["tosu_serverUrl"].as_str().unwrap_or("").to_owned();
            let _ = self.requests.send(Request::PluginTosuOnce {
                key: KEY_TOSU.to_owned(),
                url,
            });
            dispatched = true;
        }

        if opts["sfm_enabled"].as_bool() == Some(true) {
            let user = opts["sfm_username"].as_str().unwrap_or("").trim();
            if !user.is_empty() {
                let _ = self.requests.send(Request::PluginRichPresenceHttp {
                    key: KEY_SFM.to_owned(),
                    url: format!(
                        "https://api.stats.fm/api/v1/users/{}/streams/current",
                        percent_encode(user)
                    ),
                    headers: Vec::new(),
                });
                dispatched = true;
            }
        }

        if opts["jf_enabled"].as_bool() == Some(true)
            && let Some(base) = jellyfin_base_url(opts["jf_serverUrl"].as_str().unwrap_or(""))
        {
            let api_key = opts["jf_apiKey"].as_str().unwrap_or("").trim().to_owned();
            let headers = if api_key.is_empty() {
                Vec::new()
            } else {
                vec![jellyfin_auth_header(&api_key)]
            };
            let _ = self.requests.send(Request::PluginRichPresenceHttp {
                key: KEY_JF.to_owned(),
                url: format!("{base}/Sessions"),
                headers,
            });
            dispatched = true;
        }

        if opts["px_enabled"].as_bool() == Some(true)
            && let Some(base) = normalized_base_url(opts["px_serverUrl"].as_str().unwrap_or(""))
        {
            let token = opts["px_token"].as_str().unwrap_or("").trim().to_owned();
            let headers = if token.is_empty() {
                Vec::new()
            } else {
                vec![("X-Plex-Token".to_owned(), token)]
            };
            let _ = self.requests.send(Request::PluginRichPresenceHttp {
                key: KEY_PX.to_owned(),
                url: format!("{base}/status/sessions"),
                headers,
            });
            dispatched = true;
        }

        if opts["gr_enabled"].as_bool() == Some(true) {
            let _ = self.requests.send(Request::PluginRichPresenceHttp {
                key: KEY_GR.to_owned(),
                url: "https://gensokyoradio.net/api/station/playing/".to_owned(),
                headers: Vec::new(),
            });
            dispatched = true;
        }

        if opts["nd_enabled"].as_bool() == Some(true) {
            let url = opts["nd_serverUrl"].as_str().unwrap_or("");
            let user = opts["nd_username"].as_str().unwrap_or("");
            let pass = opts["nd_password"].as_str().unwrap_or("");
            if let Some(full) = subsonic_now_playing_url(url, user, pass, ND_SALT) {
                let _ = self.requests.send(Request::PluginRichPresenceHttp {
                    key: KEY_ND.to_owned(),
                    url: full,
                    headers: Vec::new(),
                });
                dispatched = true;
            }
        }

        if !dispatched {
            set_status(None, dc_intl::tr("No RichPresence service enabled"), None);
            self.clear_rich_presence_activities();
        }
        cx.notify();
    }

    pub(in crate::ui) fn rich_presence_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(service) = key.strip_prefix(ASSETS_KEY) {
            let now = Instant::now();
            PICTURES.with_borrow_mut(|pictures| {
                for (link, path) in body.as_object().into_iter().flatten() {
                    pictures.answer(link, path.as_str().map(str::to_owned), now);
                }
            });
            let shown = SHOWN.with_borrow(|shown| shown.get(service).cloned());
            if on() && shown.is_some() {
                self.show_rich_presence(service, shown);
            }
            return true;
        }
        if let Some(id) = key.strip_prefix(COVER_KEY) {
            let found = album_cover_link(&body["data"]);
            COVERS.with_borrow_mut(|covers| covers.answer(id, found, Instant::now()));
            return true;
        }
        if let Some(id) = key.strip_prefix(SERIES_KEY) {
            let found = if body["ok"].as_bool() == Some(true) {
                imdb_id(&body["data"]["ProviderIds"]).map(str::to_owned)
            } else {
                None
            };
            SERIES_IMDB.with_borrow_mut(|series| series.answer(id, found, Instant::now()));
            if on() {
                // The next Jellyfin poll can now use the show's IMDb ID for the OMDb lookup.
                self.rich_presence_poll_now(cx);
            }
            return true;
        }
        if let Some(id) = key.strip_prefix(OMDB_KEY) {
            let found = if body["ok"].as_bool() == Some(true) {
                omdb_poster_link(&body["data"])
            } else {
                None
            };
            OMDB_POSTERS.with_borrow_mut(|posters| posters.answer(id, found, Instant::now()));
            if on() {
                // Jellyfin's next answer uses the poster now in the cache, so the art changes without waiting a
                // whole poll interval.
                self.rich_presence_poll_now(cx);
            }
            return true;
        }
        if !matches!(
            key,
            KEY_ABS | KEY_TOSU | KEY_SFM | KEY_JF | KEY_GR | KEY_ND | KEY_PX
        ) {
            return false;
        }
        if !on() {
            return true;
        }
        if body["ok"].as_bool() != Some(true) {
            let err = body["error"]
                .as_str()
                .unwrap_or(dc_intl::tr("RichPresence endpoint error"))
                .to_owned();
            tracing::warn!(
                "RichPresence request failed: service={key} status={}",
                body["status"].as_u64().unwrap_or(0)
            );
            set_status(Some(key), dc_intl::tr("Idle"), Some(err));
            self.show_rich_presence(key, None);
            cx.notify();
            return true;
        }

        let opts = crate::plugins::with(snapshot_options);
        let data = &body["data"];
        let now = now_ms();
        let activity = match key {
            KEY_ABS => parse_abs_activity(data, opts["abs_serverUrl"].as_str().unwrap_or(""), now),
            KEY_TOSU => {
                parse_tosu_activity(data, opts["tosu_privacyMode"].as_bool().unwrap_or(false))
            }
            KEY_SFM => {
                let hide_ext = opts["sfm_hideWithExternalRPC"].as_bool().unwrap_or(false)
                    && self
                        .detect
                        .local
                        .rpc_activities()
                        .into_iter()
                        .any(|a| a["application_id"].as_str() != Some("1053240423712698388"));
                let hide_spotify = opts["sfm_hideWithSpotify"].as_bool().unwrap_or(false)
                    && self
                        .stores
                        .current_user
                        .as_ref()
                        .and_then(|u| self.stores.presence.get(u.id, None))
                        .is_some_and(|p| {
                            p.activities.iter().any(|a| {
                                a["name"]
                                    .as_str()
                                    .is_some_and(|n| n.eq_ignore_ascii_case("Spotify"))
                            })
                        });
                if hide_ext || hide_spotify {
                    None
                } else {
                    parse_statsfm_activity(
                        data,
                        opts["sfm_username"].as_str().unwrap_or(""),
                        &opts,
                        now,
                    )
                }
            }
            KEY_JF => {
                let poster = self.jf_omdb_poster(data, &opts);
                parse_jellyfin_activity(
                    data,
                    opts["jf_serverUrl"].as_str().unwrap_or(""),
                    &opts,
                    now,
                    poster,
                )
            }
            KEY_PX => parse_plex_activity(
                data,
                opts["px_serverUrl"].as_str().unwrap_or(""),
                &opts,
                now,
            ),
            KEY_GR => parse_gensokyo_activity(data, now),
            KEY_ND => {
                let cover = self.navidrome_cover(data, &opts);
                parse_navidrome_activity(
                    data,
                    opts["nd_username"].as_str().unwrap_or(""),
                    cover.as_deref(),
                    &opts,
                    now,
                )
            }
            _ => None,
        };

        if let Some(act) = activity {
            let summary = format!(
                "{} — {}",
                act["name"].as_str().unwrap_or(dc_intl::tr("Activity")),
                act["details"].as_str().unwrap_or("")
            );
            set_status(Some(key), summary, None);
            self.show_rich_presence(key, Some(act));
        } else {
            self.show_rich_presence(key, None);
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn rich_presence_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let status = status_snapshot();
        let tab = TAB_IDX.with(|c| c.get());
        let services = [
            ("AudioBookShelf", "abs_enabled"),
            ("tosu", "tosu_enabled"),
            ("Stats.fm", "sfm_enabled"),
            ("Jellyfin", "jf_enabled"),
            ("Plex", "px_enabled"),
            ("Navidrome", "nd_enabled"),
            ("Gensokyo", "gr_enabled"),
        ];

        let mut tabs = div().flex().flex_wrap().gap(px(6.));
        for (idx, (label, key)) in services.iter().enumerate() {
            let active = crate::plugins::with(|s| s.value(ID, key) == Value::Bool(true));
            let text = if active {
                format!("{label} *")
            } else {
                (*label).to_owned()
            };
            tabs = tabs.child(
                action_chip(format!("rp-tab-{idx}"), text, tab == idx, false).on_click(
                    cx.listener(move |_, _, _, cx| {
                        TAB_IDX.with(|c| c.set(idx));
                        cx.notify();
                    }),
                ),
            );
        }

        let hint = match tab {
            0 => dc_intl::tr("Configure abs_enabled, abs_serverUrl, abs_username, and abs_password below."),
            1 => {
                "Enable tosu_enabled while osu! + tosu runs locally (default ws://127.0.0.1:24050/ws)."
            }
            2 => dc_intl::tr("Configure sfm_enabled and sfm_username (Stats.fm profile username) below."),
            3 => {
                dc_intl::tr("Configure jf_enabled, jf_serverUrl, jf_apiKey, and jf_userId below; add jf_omdbApiKey for OMDb poster art.")
            }
            4 => dc_intl::tr("Configure px_enabled, px_serverUrl, px_token, and px_username below."),
            5 => dc_intl::tr("Configure nd_enabled, nd_serverUrl, nd_username, and nd_password below."),
            _ => dc_intl::tr("Enable gr_enabled to display the live Gensokyo Radio Touhou broadcast."),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
            .border_1()
            .border_color(color("--border-subtle"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(if status.summary.is_empty() {
                                        dc_intl::tr("RichPresence Hub Ready").to_owned()
                                    } else {
                                        dc_intl::msg!("plugin.rich-presence.status", summary = status.summary)
                                    }),
                            )
                            .when_some(status.last_error, |col, err| {
                                col.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(color("--status-danger"))
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        action_chip("rp-refresh-now", dc_intl::tr("Poll Now"), false, false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.rich_presence_poll_now(cx);
                            }),
                        ),
                    ),
            )
            .child(tabs)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(color("--text-muted"))
                    .child(hint),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_disables_rich_presence_hub() {
        assert!(!on());
    }

    #[test]
    fn a_picture_link_never_goes_out_as_it_is() {
        let link = "https://jf.local/Items/1/Images/Primary";
        let activity =
            || serde_json::json!({"assets": {"large_image": link, "large_text": "Episode 1"}});
        let mut pictures = Pictures::default();
        let now = Instant::now();

        let mut first = activity();
        assert_eq!(pictures.place(&mut first, now), [link]);
        assert_eq!(first["assets"], serde_json::json!({"large_text": "Episode 1"}));
        assert!(pictures.place(&mut activity(), now).is_empty(), "asked for once");

        pictures.answer(link, None, now);
        assert!(pictures.place(&mut activity(), now).is_empty());
        assert_eq!(pictures.place(&mut activity(), now + RETRY), [link]);

        pictures.answer(link, Some("mp:external/abc".to_owned()), now);
        let mut second = activity();
        assert!(pictures.place(&mut second, now + RETRY * 2).is_empty());
        assert_eq!(second["assets"]["large_image"], "mp:external/abc");
    }

    #[test]
    fn an_omdb_lookup_holds_art_while_pending_and_waits_for_the_omdb_retry_after_a_miss() {
        let mut posters = Answers::default();
        let now = Instant::now();
        let id = "lookup";
        assert_eq!(posters.check(id, now, OMDB_RETRY), Lookup::Ask);
        assert_eq!(posters.check(id, now + RETRY, OMDB_RETRY), Lookup::Pending);
        let missed_at = now + RETRY;
        posters.answer(id, None, missed_at);
        let almost_due = missed_at + OMDB_RETRY - Duration::from_secs(1);
        assert_eq!(posters.check(id, almost_due, OMDB_RETRY), Lookup::Missing);
        assert_eq!(
            posters.check(id, missed_at + OMDB_RETRY, OMDB_RETRY),
            Lookup::Ask
        );
        posters.answer(
            id,
            Some("https://img.example/poster.jpg".to_owned()),
            missed_at + OMDB_RETRY,
        );
        assert_eq!(
            posters.check(id, now + OMDB_RETRY * 100, OMDB_RETRY),
            Lookup::Found("https://img.example/poster.jpg".to_owned())
        );
    }

    #[test]
    fn a_series_imdb_lookup_is_cached_and_retried_after_a_miss() {
        let mut series = Answers::default();
        let now = Instant::now();
        let id = "series";
        assert_eq!(series.check(id, now, RETRY), Lookup::Ask);
        assert_eq!(series.check(id, now + RETRY, RETRY), Lookup::Pending);
        let missed_at = now + RETRY;
        series.answer(id, None, missed_at);
        let almost_due = missed_at + RETRY - Duration::from_secs(1);
        assert_eq!(series.check(id, almost_due, RETRY), Lookup::Missing);
        assert_eq!(series.check(id, missed_at + RETRY, RETRY), Lookup::Ask);
        series.answer(id, Some("tt35437675".to_owned()), missed_at + RETRY);
        assert_eq!(
            series.check(id, now + RETRY * 100, RETRY),
            Lookup::Found("tt35437675".to_owned())
        );
    }

    #[test]
    fn every_service_has_a_slot_of_its_own() {
        let slots: std::collections::HashSet<u64> = SERVICES.iter().map(|(key, _)| slot(key)).collect();
        assert_eq!(slots.len(), SERVICES.len());
    }
}
