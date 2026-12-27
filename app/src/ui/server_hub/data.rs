//! What a Server Hub holds: the space of `GET /guilds/{id}/space` (modules 473953 and 716357), the data of its
//! widgets (module 363957) and how both are asked for again after a failure (module 158390).

use dc_state::Id;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The least and most the space and the widgets wait before the next try (modules 716357 and 363957), in ms.
const SPACE_BACKOFF: (f64, f64) = (1_000., 60_000.);
const WIDGET_BACKOFF: (f64, f64) = (1_000., 10_000.);
/// How often a widget is asked for before its card shows the error (`attempts < 3` of module 363957).
const WIDGET_ATTEMPTS: u32 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Loading,
    Success,
    Error,
}

/// Module 158390 with jitter: each failure adds up to twice the current wait, at most `max`.
#[derive(Clone, Debug)]
pub(super) struct Backoff {
    min: f64,
    max: f64,
    current: f64,
    pub pending: bool,
    /// Tells a timer that ran out from one a success has cancelled.
    pub generation: u64,
}

impl Backoff {
    fn new((min, max): (f64, f64)) -> Self {
        Self {
            min,
            max,
            current: min,
            pending: false,
            generation: 0,
        }
    }

    fn succeed(&mut self) {
        self.current = self.min;
        self.pending = false;
        self.generation += 1;
    }

    /// `fail`: the milliseconds to wait, with `random` in 0..1.
    fn fail(&mut self, random: f64) -> Wait {
        self.current = (self.current + 2. * self.current * random).min(self.max);
        self.pending = true;
        self.generation += 1;
        Wait {
            millis: self.current as u64,
            generation: self.generation,
        }
    }

    fn expired(&mut self, generation: u64) -> bool {
        if !self.pending || self.generation != generation {
            return false;
        }
        self.pending = false;
        true
    }
}

/// A timer a failure asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Wait {
    pub millis: u64,
    pub generation: u64,
}

/// `isRetryable` of module 513446: no answer at all, a server error or a rate limit.
pub(super) fn retryable(status: u64) -> bool {
    !(400..500).contains(&status) || status == 429
}

/// The five widgets module 220744 draws; a type it does not know is left out of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    ImageText,
    Leaderboard,
    PopularGames,
    PopularMusic,
    Whiteboard,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        Some(match name {
            "image_text" => Self::ImageText,
            "leaderboard" => Self::Leaderboard,
            "popular_games" => Self::PopularGames,
            "popular_music" => Self::PopularMusic,
            "whiteboard" => Self::Whiteboard,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ImageText => "image_text",
            Self::Leaderboard => "leaderboard",
            Self::PopularGames => "popular_games",
            Self::PopularMusic => "popular_music",
            Self::Whiteboard => "whiteboard",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Widget {
    pub id: String,
    pub kind: Kind,
    /// `default_title`, the name the server gives the widget.
    pub title: Option<String>,
    pub column: i64,
    pub order: i64,
    pub hydrates: bool,
    pub locked: bool,
    /// `config` of an image and text widget.
    pub config_title: Option<String>,
    pub text: Option<String>,
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Space {
    /// The `GUILD_SPACE` channel its activity runs in.
    pub channel: Option<Id>,
    pub banner: Option<String>,
    pub widgets: Vec<Widget>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn filled(value: &Value) -> Option<String> {
    text(value).filter(|text| !text.is_empty())
}

pub(super) fn id(value: &Value) -> Option<Id> {
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .or_else(|| value.as_u64())
}

fn ids(value: &Value) -> Vec<Id> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(id)
        .collect()
}

fn texts(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| text(item).or_else(|| item.as_u64().map(|id| id.to_string())))
        .collect()
}

impl Space {
    pub fn parse(body: &Value) -> Option<Self> {
        let widgets = body["widgets"].as_array()?;
        Some(Self {
            channel: id(&body["channel_id"]),
            banner: filled(&body["header"]["custom_banner_hash"]),
            widgets: widgets
                .iter()
                .filter_map(|widget| {
                    let config = &widget["config"];
                    Some(Widget {
                        id: text(&widget["id"])
                            .or_else(|| widget["id"].as_u64().map(|id| id.to_string()))?,
                        kind: Kind::of(widget["type"].as_str()?)?,
                        title: text(&widget["default_title"]),
                        column: widget["position"]["column"].as_i64().unwrap_or(0),
                        order: widget["position"]["order"].as_i64().unwrap_or(0),
                        hydrates: widget["requires_hydration"].as_bool().unwrap_or(false),
                        locked: widget["locked"].as_bool().unwrap_or(false),
                        config_title: text(&config["title"]),
                        text: filled(&config["text"]),
                        image: filled(&config["image_hash"]),
                    })
                })
                .collect(),
        })
    }

    /// The two columns (module 754674): the side one is column 1, everything else is in the main one, each by its
    /// order. Members do not see locked widgets (module 529609).
    pub fn columns(&self, can_manage: bool) -> [Vec<&Widget>; 2] {
        let mut columns: [Vec<&Widget>; 2] = Default::default();
        for widget in &self.widgets {
            if can_manage || !widget.locked {
                columns[usize::from(widget.column == 1)].push(widget);
            }
        }
        for column in &mut columns {
            column.sort_by_key(|widget| widget.order);
        }
        columns
    }

    pub fn hydrated_ids(&self) -> Vec<String> {
        self.widgets
            .iter()
            .filter(|widget| widget.hydrates)
            .map(|widget| widget.id.clone())
            .collect()
    }
}

/// `GuildSpaceStore` (module 716357) for one server.
#[derive(Clone, Debug)]
pub(super) struct SpaceEntry {
    pub status: Status,
    pub space: Option<Rc<Space>>,
    /// The server has none yet (404).
    pub missing: bool,
    request: Option<u64>,
    pub backoff: Backoff,
}

impl Default for SpaceEntry {
    fn default() -> Self {
        Self {
            status: Status::Idle,
            space: None,
            missing: false,
            request: None,
            backoff: Backoff::new(SPACE_BACKOFF),
        }
    }
}

impl SpaceEntry {
    /// `u` of module 473953: whether to ask now. Never while an answer is due or the wait after a failure runs.
    pub fn wants(&self, refetch: bool) -> bool {
        self.status != Status::Loading
            && !self.backoff.pending
            && (self.status == Status::Idle || refetch)
    }

    pub fn start(&mut self, request: u64) {
        self.status = Status::Loading;
        self.request = Some(request);
    }

    /// An answer of the route. `None` when it is not the one being waited for, else the wait a failure asks for.
    pub fn answered(&mut self, request: u64, answer: &Value, random: f64) -> Option<Option<Wait>> {
        if self.request != Some(request) {
            return None;
        }
        self.request = None;
        let status = answer["status"].as_u64().unwrap_or(0);
        let space = if answer["ok"] == true {
            Space::parse(&answer["body"])
        } else if status == 404 {
            Some(Space::default())
        } else {
            None
        };
        let Some(space) = space else {
            self.status = Status::Error;
            return Some(
                (retryable(status) && !self.backoff.pending).then(|| self.backoff.fail(random)),
            );
        };
        self.missing = answer["ok"] != true;
        self.space = Some(Rc::new(space));
        self.status = Status::Success;
        self.backoff.succeed();
        Some(None)
    }

    /// The wait is over: the space may be asked for again.
    pub fn expired(&mut self, generation: u64) -> bool {
        if !self.backoff.expired(generation) || self.status != Status::Error {
            return false;
        }
        self.status = Status::Idle;
        true
    }
}

/// What one widget's data is (`getHydration` of module 363957).
#[derive(Clone, Debug, Default)]
pub(super) struct Hydration {
    pub status: Status,
    pub data: Option<Rc<WidgetData>>,
    attempts: u32,
}

/// `GuildSpaceHydrationStore` (module 363957) for one server.
#[derive(Clone, Debug)]
pub(super) struct Hydrations {
    pub widgets: HashMap<String, Hydration>,
    active: Option<(u64, Vec<String>)>,
    backoff: Backoff,
}

impl Default for Hydrations {
    fn default() -> Self {
        Self {
            widgets: HashMap::new(),
            active: None,
            backoff: Backoff::new(WIDGET_BACKOFF),
        }
    }
}

impl Hydrations {
    /// `getWidgetIdsToHydrate`: nothing while a request is on its way, else `all` or the ones not asked for yet.
    pub fn wanted(&self, ids: &[String], all: bool) -> Vec<String> {
        if self.active.is_some() {
            return Vec::new();
        }
        ids.iter()
            .filter(|id| {
                all || self
                    .widgets
                    .get(*id)
                    .is_none_or(|widget| widget.status == Status::Idle)
            })
            .cloned()
            .collect()
    }

    /// `GUILD_SPACE_HYDRATE_RESET_ERRORS`: the page opened, so a widget that failed is tried again.
    pub fn reset_errors(&mut self, ids: &[String]) {
        for id in ids {
            if self
                .widgets
                .get(id)
                .is_some_and(|widget| widget.status == Status::Error)
            {
                self.widgets.remove(id);
            }
        }
    }

    /// The space changed: data of widgets it no longer has goes.
    pub fn keep(&mut self, space: &Space) {
        let ids: HashSet<&str> = space.widgets.iter().map(|w| w.id.as_str()).collect();
        self.widgets.retain(|id, _| ids.contains(id.as_str()));
    }

    pub fn start(&mut self, request: u64, ids: Vec<String>) {
        for id in &ids {
            let widget = self.widgets.entry(id.clone()).or_default();
            if widget.status != Status::Success {
                widget.status = Status::Loading;
                widget.attempts += 1;
            }
        }
        self.active = Some((request, ids));
    }

    /// An answer of the hydrate route. `None` when it is not the one being waited for.
    pub fn answered(
        &mut self,
        request: u64,
        answer: &Value,
        kinds: &HashMap<String, Kind>,
        random: f64,
    ) -> Option<Option<Wait>> {
        if self.active.as_ref().is_none_or(|(id, _)| *id != request) {
            return None;
        }
        let (_, ids) = self.active.take()?;
        if answer["ok"] != true {
            let again = retryable(answer["status"].as_u64().unwrap_or(0));
            return Some(self.failed(&ids, again, random));
        }
        let mut answers: HashMap<String, &Value> = HashMap::new();
        for widget in answer["body"]["widgets"].as_array().into_iter().flatten() {
            if let Some(id) = text(&widget["id"])
                && !widget["data"].is_null()
            {
                answers.insert(id, &widget["data"]);
            }
        }
        let mut missing = Vec::new();
        for id in ids {
            let data = answers
                .get(&id)
                .zip(kinds.get(&id))
                .and_then(|(data, kind)| WidgetData::parse(*kind, data));
            match data {
                Some(data) => {
                    let widget = self.widgets.entry(id).or_default();
                    widget.status = Status::Success;
                    widget.data = Some(Rc::new(data));
                    widget.attempts = 0;
                }
                None => missing.push(id),
            }
        }
        Some(self.failed(&missing, true, random))
    }

    /// `f`: the widgets without data wait for the next try, at most three of them, or show the error.
    fn failed(&mut self, ids: &[String], again: bool, random: f64) -> Option<Wait> {
        let mut open = 0;
        let mut waiting = 0;
        for id in ids {
            let widget = self.widgets.entry(id.clone()).or_default();
            if widget.status == Status::Success {
                continue;
            }
            open += 1;
            if again && widget.attempts < WIDGET_ATTEMPTS {
                waiting += 1;
            } else {
                widget.status = Status::Error;
            }
        }
        if open == 0 && !self.backoff.pending {
            self.backoff.succeed();
        }
        (waiting > 0 && !self.backoff.pending).then(|| self.backoff.fail(random))
    }

    /// The wait is over: what still loads and is not on its way is idle again.
    pub fn expired(&mut self, generation: u64) -> bool {
        if !self.backoff.expired(generation) {
            return false;
        }
        let active: HashSet<&String> = self.active.iter().flat_map(|(_, ids)| ids).collect();
        let mut any = false;
        for (id, widget) in &mut self.widgets {
            if widget.status == Status::Loading && !active.contains(id) {
                widget.status = Status::Idle;
                any = true;
            }
        }
        any
    }
}

/// `GamingLeaderboardStat` (module 518782).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stat {
    Hours,
    Days,
    Games,
    Unknown,
}

impl Stat {
    fn of(value: &Value) -> Self {
        match value.as_u64() {
            Some(1) => Self::Hours,
            Some(2) => Self::Days,
            Some(3) => Self::Games,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub user: Id,
    pub value: f64,
    pub rank: u64,
    pub apps: Vec<String>,
    pub app_count: usize,
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Leaderboard {
    pub stat: Stat,
    pub next_stat: Stat,
    /// Seconds since the epoch.
    pub week_start: i64,
    /// `computed_at` in epoch milliseconds.
    pub computed_at: Option<i64>,
    /// The day the ranking is of, in whole days since the epoch.
    pub day: Option<i64>,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Game {
    pub app: String,
    pub players: u64,
    pub users: Vec<Id>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PopularGames {
    pub games: Vec<Game>,
    pub users: Vec<Id>,
    pub total_users: u64,
    pub total_games: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Song {
    pub track: String,
    pub title: String,
    pub artist_id: String,
    pub artist: String,
    pub cover: Option<String>,
    pub listeners: u64,
    pub change: Option<f64>,
    pub facepile: Vec<Id>,
    pub plays: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Artist {
    pub id: String,
    pub name: Option<String>,
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listener {
    pub user: Id,
    pub plays: u64,
    pub track: Option<String>,
    pub artist: Option<String>,
    pub artists: Vec<Artist>,
    pub artist_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PopularMusic {
    pub songs: Vec<Song>,
    pub artists: Vec<Artist>,
    pub listeners: Vec<Listener>,
    pub plays: u64,
    pub distinct_listeners: u64,
    pub distinct_songs: u64,
    pub distinct_artists: u64,
    pub listening_ms: f64,
    /// `plays_trend_pct`, a share of one.
    pub trend: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum WidgetData {
    Leaderboard(Leaderboard),
    Games(PopularGames),
    Music(PopularMusic),
    /// Of a widget whose card needs nothing from the answer.
    Nothing,
}

fn millis(value: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|time| time.timestamp_millis())
}

/// `new Date(day_pt).getTime()` in whole days: a plain date is midnight UTC.
fn day_of(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    let millis = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|day| day.and_utc().timestamp_millis())
        .or_else(|| millis(value))?;
    Some(millis.div_euclid(86_400_000))
}

impl Artist {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: text(&value["artist_external_id"])?,
            name: filled(&value["artist_name"]),
            image: filled(&value["artist_image_hash"]),
        })
    }

    fn list(value: &Value) -> Vec<Self> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Self::parse)
            .collect()
    }
}

impl WidgetData {
    pub fn parse(kind: Kind, data: &Value) -> Option<Self> {
        let count = |key: &str| data[key].as_u64().unwrap_or(0);
        match kind {
            Kind::Leaderboard => Some(Self::Leaderboard(Leaderboard {
                stat: Stat::of(&data["stat"]),
                next_stat: Stat::of(&data["next_stat"]),
                week_start: data["week_start_ts"].as_i64().unwrap_or(0),
                computed_at: millis(&data["computed_at"]),
                day: day_of(&data["day_pt"]),
                entries: data["entries"]
                    .as_array()?
                    .iter()
                    .filter_map(|entry| {
                        let apps = texts(&entry["application_ids"]);
                        Some(Entry {
                            user: id(&entry["user_id"])?,
                            value: entry["value"].as_f64().unwrap_or(0.),
                            rank: entry["rank"].as_u64().unwrap_or(0),
                            app_count: entry["application_count"]
                                .as_u64()
                                .map_or(apps.len(), |count| count as usize),
                            apps,
                            seconds: entry["time_played_seconds"].as_f64().unwrap_or(0.),
                        })
                    })
                    .collect(),
            })),
            Kind::PopularGames => Some(Self::Games(PopularGames {
                games: data["games"]
                    .as_array()?
                    .iter()
                    .filter_map(|game| {
                        Some(Game {
                            app: text(&game["application_id"])?,
                            players: game["total_users"].as_u64().unwrap_or(0),
                            users: ids(&game["user_ids"]),
                        })
                    })
                    .collect(),
                users: ids(&data["user_ids"]),
                total_users: count("total_users"),
                total_games: count("total_games"),
            })),
            Kind::PopularMusic => Some(Self::Music(PopularMusic {
                songs: data["ranked_songs"]
                    .as_array()?
                    .iter()
                    .filter_map(|song| {
                        Some(Song {
                            track: text(&song["track_external_id"])?,
                            title: text(&song["track_title"]).unwrap_or_default(),
                            artist_id: text(&song["artist_external_id"]).unwrap_or_default(),
                            artist: text(&song["artist_name"]).unwrap_or_default(),
                            cover: filled(&song["cover_art_hash"]),
                            listeners: song["unique_listeners"].as_u64().unwrap_or(0),
                            change: song["plays_change_percent"].as_f64(),
                            facepile: ids(&song["facepile_user_ids"]),
                            plays: song["plays"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect(),
                artists: Artist::list(&data["ranked_artists"]),
                listeners: data["top_listeners"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|listener| {
                        let artists = Artist::list(&listener["artists"]);
                        Some(Listener {
                            user: id(&listener["user_id"])?,
                            plays: listener["plays"].as_u64().unwrap_or(0),
                            track: filled(&listener["latest_track_title"]),
                            artist: filled(&listener["latest_artist_name"]),
                            artist_count: listener["artist_count"]
                                .as_u64()
                                .map_or(artists.len(), |count| count as usize),
                            artists,
                        })
                    })
                    .collect(),
                plays: count("plays_total"),
                distinct_listeners: count("distinct_listeners"),
                distinct_songs: count("distinct_songs"),
                distinct_artists: count("distinct_artists"),
                listening_ms: data["listening_time_ms"].as_f64().unwrap_or(0.),
                trend: data["plays_trend_pct"].as_f64(),
            })),
            Kind::ImageText | Kind::Whiteboard => Some(Self::Nothing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(status: u64, body: Value) -> Value {
        json!({"ok": status == 200, "status": status, "body": body})
    }

    fn widget(id: &str, kind: &str, column: i64, order: i64, locked: bool) -> Value {
        json!({"id": id, "type": kind, "default_title": null, "config": {},
            "position": {"column": column, "order": order},
            "requires_hydration": kind != "image_text", "locked": locked})
    }

    #[test]
    fn a_failure_waits_longer_each_time_up_to_the_most() {
        let mut backoff = Backoff::new(SPACE_BACKOFF);
        assert_eq!(backoff.fail(0.5).millis, 2_000);
        assert_eq!(backoff.fail(1.).millis, 6_000);
        assert_eq!(backoff.fail(0.).millis, 6_000);
        for _ in 0..5 {
            backoff.fail(1.);
        }
        let last = backoff.fail(1.);
        assert_eq!(last.millis, 60_000);
        assert!(!backoff.expired(last.generation - 1), "an older timer");
        assert!(backoff.expired(last.generation));
        assert!(!backoff.expired(last.generation), "only once");
        backoff.succeed();
        assert_eq!(backoff.fail(0.).millis, 1_000);
    }

    #[test]
    fn a_space_keeps_the_widgets_the_client_can_draw() {
        let space = Space::parse(&json!({
            "channel_id": "5",
            "header": {"custom_banner_hash": "ab"},
            "widgets": [
                widget("1", "leaderboard", 1, 2, false),
                widget("2", "crossword", 0, 0, false),
                widget("3", "image_text", 0, 4, false),
                widget("4", "whiteboard", 0, 1, true),
                widget("5", "popular_games", 1, 0, false),
                widget("6", "popular_music", 7, 9, false),
            ],
        }))
        .unwrap();
        assert_eq!(
            (space.channel, space.banner.as_deref()),
            (Some(5), Some("ab"))
        );
        let ids = |manage: bool| {
            space
                .columns(manage)
                .map(|column| column.iter().map(|w| w.id.clone()).collect::<Vec<_>>())
        };
        assert_eq!(ids(true), [vec!["4", "3", "6"], vec!["5", "1"]]);
        assert_eq!(ids(false), [vec!["3", "6"], vec!["5", "1"]]);
        assert_eq!(space.hydrated_ids(), ["1", "4", "5", "6"]);
        assert_eq!(Space::parse(&json!({"message": "no"})), None);
    }

    #[test]
    fn a_space_is_loaded_missing_or_asked_for_again() {
        let mut entry = SpaceEntry::default();
        assert!(entry.wants(false));
        entry.start(1);
        assert!(!entry.wants(true));
        // An answer to another request changes nothing.
        assert_eq!(
            entry.answered(9, &answer(200, json!({"widgets": []})), 0.),
            None
        );
        let wait = entry
            .answered(1, &answer(503, Value::Null), 0.)
            .unwrap()
            .unwrap();
        assert_eq!((entry.status, wait.millis), (Status::Error, 1_000));
        assert!(!entry.wants(true), "not before the wait is over");
        assert!(entry.expired(wait.generation));
        assert!(entry.wants(false));
        entry.start(2);
        assert_eq!(entry.answered(2, &answer(403, Value::Null), 0.), Some(None));
        assert_eq!(entry.status, Status::Error);
        assert!(!entry.wants(false));
        assert!(entry.wants(true), "the page was opened again");
        entry.start(3);
        assert_eq!(entry.answered(3, &answer(404, Value::Null), 0.), Some(None));
        assert_eq!((entry.status, entry.missing), (Status::Success, true));
        assert!(entry.space.as_ref().unwrap().widgets.is_empty());
        entry.start(4);
        entry.answered(4, &answer(200, json!({"widgets": []})), 0.);
        assert!(!entry.missing);
    }

    #[test]
    fn a_widget_is_asked_for_three_times() {
        let kinds = HashMap::from([
            ("1".to_owned(), Kind::PopularGames),
            ("2".to_owned(), Kind::Leaderboard),
        ]);
        let ids = vec!["1".to_owned(), "2".to_owned()];
        let mut hydrations = Hydrations::default();
        assert_eq!(hydrations.wanted(&ids, false), ids);
        hydrations.start(1, ids.clone());
        assert!(
            hydrations.wanted(&ids, true).is_empty(),
            "one request at a time"
        );
        let games = json!({"games": [], "user_ids": [], "total_users": 0, "total_games": 0});
        let one = answer(
            200,
            json!({"widgets": [{"id": "1", "data": games}, {"id": "2", "data": null}]}),
        );
        let mut wait = hydrations.answered(1, &one, &kinds, 0.).unwrap().unwrap();
        assert_eq!(hydrations.widgets["1"].status, Status::Success);
        for request in 2..=3 {
            assert_eq!(hydrations.widgets["2"].status, Status::Loading);
            assert!(
                hydrations.wanted(&ids, false).is_empty(),
                "not before the wait is over"
            );
            assert!(hydrations.expired(wait.generation));
            assert_eq!(hydrations.wanted(&ids, false), ["2"]);
            hydrations.start(request, vec!["2".to_owned()]);
            let again = hydrations
                .answered(request, &answer(500, Value::Null), &kinds, 0.)
                .unwrap();
            assert_eq!(again.is_some(), request == 2);
            wait = again.unwrap_or(wait);
        }
        assert_eq!(hydrations.widgets["2"].status, Status::Error);
        assert!(hydrations.wanted(&ids, false).is_empty());
        // The page opened again.
        hydrations.reset_errors(&ids);
        assert_eq!(hydrations.wanted(&ids, false), ["2"]);
        // A refresh that fails leaves the data there is.
        hydrations.start(9, ids.clone());
        hydrations.answered(9, &answer(403, Value::Null), &kinds, 0.);
        assert_eq!(hydrations.widgets["1"].status, Status::Success);
        assert!(hydrations.widgets["1"].data.is_some());
        assert_eq!(
            hydrations.widgets["2"].status,
            Status::Error,
            "a refusal is final"
        );
        hydrations.keep(&Space::default());
        assert!(hydrations.widgets.is_empty());
    }

    #[test]
    fn widget_data_is_read() {
        let board = json!({"stat": 2, "next_stat": 3, "week_start_ts": 100, "computed_at": "1970-01-02T00:00:00Z",
        "day_pt": "1970-01-03", "entries": [
            {"user_id": "7", "value": 5, "rank": 1, "application_ids": ["1", "2"], "application_count": 4,
                "time_played_seconds": 60},
            {"value": 5, "rank": 2},
        ]});
        let Some(WidgetData::Leaderboard(board)) = WidgetData::parse(Kind::Leaderboard, &board)
        else {
            panic!("no leaderboard");
        };
        assert_eq!((board.stat, board.next_stat), (Stat::Days, Stat::Games));
        assert_eq!((board.computed_at, board.day), (Some(86_400_000), Some(2)));
        assert_eq!(board.entries.len(), 1);
        assert_eq!((board.entries[0].user, board.entries[0].app_count), (7, 4));

        let music = json!({"ranked_songs": [{"track_external_id": "t", "track_title": "T", "artist_name": "A",
                "plays_change_percent": 0.5, "facepile_user_ids": ["7"]}, {"track_title": "no id"}],
            "ranked_artists": [{"artist_external_id": "a", "artist_name": ""}],
            "top_listeners": [{"user_id": "7", "plays": 3}], "plays_total": 9});
        let Some(WidgetData::Music(music)) = WidgetData::parse(Kind::PopularMusic, &music) else {
            panic!("no music");
        };
        assert_eq!((music.songs.len(), music.plays), (1, 9));
        assert_eq!(
            (music.songs[0].change, music.songs[0].facepile.as_slice()),
            (Some(0.5), &[7][..])
        );
        assert_eq!(music.artists[0].name, None);
        assert_eq!(music.listeners[0].artist_count, 0);
        // Not the shape of the widget's data: as if there was none.
        assert_eq!(WidgetData::parse(Kind::PopularGames, &json!({})), None);
        assert_eq!(
            WidgetData::parse(Kind::Whiteboard, &json!({})),
            Some(WidgetData::Nothing)
        );
    }
}
