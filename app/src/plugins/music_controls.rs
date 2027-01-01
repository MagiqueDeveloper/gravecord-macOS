//! MusicControls (`Equicord/src/equicordplugins/musicControls`):
//! manages synced lyrics fetching/caching (`lyrica.thororen.com`), Tidal WebSocket state snapshots,
//! playback helpers (Spotify URI formatting, repeat cycle, previous-restarts-track, active lyric timing).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SyncedLyric {
    pub time_secs: f64,
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CachedLyrics {
    pub lines: Vec<SyncedLyric>,
    #[serde(default)]
    pub translated_lang: Option<String>,
    #[serde(default)]
    pub translated: Option<Vec<SyncedLyric>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TidalSnapshot {
    pub connected: bool,
    pub track_id: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub cover_url: Option<String>,
    pub track_url: Option<String>,
    pub duration_ms: i64,
    pub position_ms: i64,
    pub is_playing: bool,
    /// `0` = off, `1` = context, `2` = track
    pub repeat_mode: u8,
    pub shuffle: bool,
    pub volume: u8,
}

/// How many songs keep their lyrics: about 30 hours of music without a song twice, in a file of a few MB. Past it the
/// ones heard longest ago go; their lyrics are fetched again when they play.
const LYRICS_LIMIT: usize = 500;
/// How long a change of the lyrics waits for others before the file is written.
const GATHER: Duration = Duration::from_secs(1);
/// How long quitting waits for the last save.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// A song's lyrics as the file has them. The original keeps no time and lets none go.
#[derive(Serialize, Deserialize)]
struct SavedSong<L> {
    #[serde(flatten)]
    lyrics: L,
    /// When the song last played, in milliseconds.
    #[serde(default)]
    used_ms: i64,
}

/// A song's lyrics as they are held: a copy for the file or for a frame shares them.
#[derive(Clone)]
struct Song {
    lyrics: Arc<CachedLyrics>,
    used_ms: i64,
}

/// The file's text, song by song.
struct SavedSongs<'a>(&'a HashMap<String, Song>);

impl Serialize for SavedSongs<'_> {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(self.0.iter().map(|(key, song)| {
            let saved = SavedSong {
                lyrics: &*song.lyrics,
                used_ms: song.used_ms,
            };
            (key, saved)
        }))
    }
}

/// The lyrics, read and written by a thread of their own (`music-lyrics`), which ends when there is nothing to do.
#[derive(Default)]
struct Lyrics {
    songs: HashMap<String, Song>,
    /// The file's songs are in.
    read: bool,
    /// A thread reads or writes.
    working: bool,
    /// Counts the changes to write, and how many of them the file has.
    changes: u64,
    written: u64,
    hurry: bool,
}

/// The lyrics with the file they are kept in.
struct LyricsCache {
    path: Option<PathBuf>,
    state: Mutex<Lyrics>,
    changed: Condvar,
}

fn cache() -> &'static Arc<LyricsCache> {
    static CACHE: OnceLock<Arc<LyricsCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        LyricsCache::of(crate::storage::data_dir().map(|dir| dir.join("music_controls_lyrics.json")))
    })
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl LyricsCache {
    fn of(path: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            path,
            state: Mutex::default(),
            changed: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Lyrics> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state, once the file was read; until then its thread is started and there is none.
    fn read(self: &Arc<Self>) -> Option<MutexGuard<'_, Lyrics>> {
        let mut state = self.lock();
        if state.read {
            return Some(state);
        }
        self.work(&mut state);
        None
    }

    /// Changes the songs and has them written, together with what else changes within a second.
    fn change(self: &Arc<Self>, change: impl FnOnce(&mut HashMap<String, Song>)) {
        let mut state = self.lock();
        change(&mut state.songs);
        trim(&mut state.songs, LYRICS_LIMIT);
        state.changes += 1;
        self.work(&mut state);
    }

    fn work(self: &Arc<Self>, state: &mut Lyrics) {
        if state.working {
            return;
        }
        let own = self.clone();
        let spawned = std::thread::Builder::new()
            .name("music-lyrics".to_owned())
            .spawn(move || own.run());
        state.working = spawned.is_ok();
    }

    fn run(&self) {
        if !self.lock().read {
            let songs = self.load();
            let mut state = self.lock();
            // Lyrics that came before the file was read are newer than what it has.
            let newer = std::mem::replace(&mut state.songs, songs);
            state.songs.extend(newer);
            trim(&mut state.songs, LYRICS_LIMIT);
            state.read = true;
        }
        let mut state = self.lock();
        while state.changes != state.written {
            let due = Instant::now() + GATHER;
            while !state.hurry {
                let left = due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let waited = self.changed.wait_timeout(state, left);
                state = waited.unwrap_or_else(PoisonError::into_inner).0;
            }
            state.hurry = false;
            let (changes, songs) = (state.changes, state.songs.clone());
            drop(state);
            let saved = SavedSongs(&songs);
            if let Some(path) = &self.path
                && let Err(error) =
                    crate::storage::replace_file(path, |out| Ok(serde_json::to_writer(out, &saved)?))
            {
                // They can be fetched again: the next change tries once more.
                tracing::warn!(%error, "the lyrics could not be written");
            }
            state = self.lock();
            state.written = changes;
            self.changed.notify_all();
        }
        state.working = false;
    }

    /// The songs of the file; none when it is missing or damaged, as they can be fetched again.
    fn load(&self) -> HashMap<String, Song> {
        let saved: Option<HashMap<String, SavedSong<CachedLyrics>>> = self
            .path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let song = |saved: SavedSong<CachedLyrics>| Song {
            lyrics: Arc::new(saved.lyrics),
            used_ms: saved.used_ms,
        };
        let saved = saved.unwrap_or_default().into_iter();
        saved.map(|(key, saved)| (key, song(saved))).collect()
    }

    fn flush(&self) {
        let mut state = self.lock();
        let target = state.changes;
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        while state.written < target && state.working {
            state.hurry = true;
            self.changed.notify_all();
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let waited = self.changed.wait_timeout(state, left);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// The songs past `limit` go, those heard longest ago first.
fn trim(songs: &mut HashMap<String, Song>, limit: usize) {
    let over = songs.len().saturating_sub(limit);
    if over == 0 {
        return;
    }
    let mut by_time: Vec<(i64, String)> = songs.iter().map(|(key, song)| (song.used_ms, key.clone())).collect();
    by_time.sort_unstable();
    for (_, key) in by_time.into_iter().take(over) {
        songs.remove(&key);
    }
}

/// Writes lyrics that are still to be written, before the program ends.
pub(crate) fn flush_lyrics() {
    cache().flush();
}

/// The file was read, so a song without lyrics here has none kept. Starts reading it.
pub(crate) fn lyrics_are_read() -> bool {
    cache().read().is_some()
}

pub(crate) fn get_cached_lyrics(track_key: &str) -> Option<Arc<CachedLyrics>> {
    let mut state = cache().read()?;
    let song = state.songs.get_mut(track_key)?;
    // Goes to the file with the next song that is new.
    song.used_ms = now_ms();
    Some(song.lyrics.clone())
}

pub(crate) fn store_cached_lyrics(track_key: &str, lines: Vec<SyncedLyric>) {
    let song = Song {
        lyrics: Arc::new(CachedLyrics {
            lines,
            translated_lang: None,
            translated: None,
        }),
        used_ms: now_ms(),
    };
    cache().change(|songs| {
        songs.insert(track_key.to_owned(), song);
    });
}

pub(crate) fn store_translated_lyrics(track_key: &str, lang: &str, translated: Vec<SyncedLyric>) {
    cache().change(|songs| {
        if let Some(song) = songs.get_mut(track_key) {
            song.lyrics = Arc::new(CachedLyrics {
                lines: song.lyrics.lines.clone(),
                translated_lang: Some(lang.to_owned()),
                translated: Some(translated),
            });
        }
    });
}

pub(crate) fn clear_lyrics_cache() {
    // Before the file was read there is nothing to show a button for.
    if lyrics_are_read() {
        cache().change(HashMap::clear);
    }
}

pub(crate) fn lyrics_cache_count() -> usize {
    cache().read().map_or(0, |state| state.songs.len())
}

/// The songs held and about how many bytes their lyrics take, for the memory report; does not start reading them.
pub(crate) fn lyrics_size() -> (usize, usize) {
    let state = cache().lock();
    let lines = |lines: &[SyncedLyric]| -> usize {
        let text = |line: &SyncedLyric| line.text.as_ref().map_or(0, String::len) + size_of::<SyncedLyric>();
        lines.iter().map(text).sum()
    };
    let bytes = state
        .songs
        .values()
        .map(|song| lines(&song.lyrics.lines) + song.lyrics.translated.as_deref().map_or(0, lines))
        .sum();
    (state.songs.len(), bytes)
}

/// Parses JSON returned by `https://lyrica.thororen.com/lyrics/?artist=...&song=...&timestamps=true`.
pub(crate) fn parse_lyrica_response(body: &Value) -> Option<Vec<SyncedLyric>> {
    if body["status"].as_str() != Some("success") {
        return None;
    }
    let items = body["data"]["timed_lyrics"].as_array()?;
    if items.is_empty() {
        return None;
    }
    let lines = items
        .iter()
        .filter_map(|line| {
            let start_ms = line["start_time"].as_f64()?;
            let trimmed = line["text"].as_str().unwrap_or_default().trim();
            let text = if trimmed.is_empty() || trimmed == "\u{266A}" {
                None
            } else {
                Some(trimmed.to_owned())
            };
            Some(SyncedLyric {
                time_secs: start_ms / 1000.0,
                text,
            })
        })
        .collect::<Vec<_>>();
    (!lines.is_empty()).then_some(lines)
}

/// Returns the active lyric index given current track position and configured delay in ms.
pub(crate) fn active_lyric_index(
    lines: &[SyncedLyric],
    position_ms: i64,
    delay_ms: f64,
) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let sec = (position_ms as f64 - delay_ms) / 1000.0;
    let mut active = None;
    for (idx, line) in lines.iter().enumerate() {
        if line.time_secs <= sec {
            active = Some(idx);
        } else {
            break;
        }
    }
    active
}

/// Parses a Tidal WebSocket `"update"` message into [`TidalSnapshot`].
pub(crate) fn parse_tidal_update(msg: &Value, prev: &TidalSnapshot) -> Option<TidalSnapshot> {
    if msg["type"].as_str() != Some("update") {
        return None;
    }
    let fields = msg.get("fields").filter(|v| v.is_object())?;
    let mut next = prev.clone();
    next.connected = true;
    if let Some(playing) = fields["playing"].as_bool() {
        next.is_playing = playing;
    }
    if let Some(repeat) = fields["repeatMode"].as_u64() {
        next.repeat_mode = (repeat as u8).min(2);
    }
    if let Some(shuffle) = fields["shuffle"].as_bool() {
        next.shuffle = shuffle;
    }
    if let Some(volume) = fields["volume"].as_u64() {
        next.volume = (volume as u8).min(100);
    }
    if let Some(secs) = fields["currentTime"].as_f64() {
        next.position_ms = (secs * 1000.0).max(0.0) as i64;
    }
    if let Some(track) = fields.get("track") {
        if track.is_null() {
            next.track_id.clear();
            next.name.clear();
            next.artist.clear();
            next.album.clear();
            next.cover_url = None;
            next.track_url = None;
            next.duration_ms = 0;
        } else if track.is_object() {
            next.track_id = track["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| track["id"].as_u64().map(|n| n.to_string()))
                .unwrap_or_else(|| "0".to_owned());
            next.name = track["title"]
                .as_str()
                .unwrap_or(dc_intl::tr("Unknown Title"))
                .to_owned();
            next.artist = track["artist"]["name"]
                .as_str()
                .or_else(|| track["artists"][0]["name"].as_str())
                .unwrap_or(dc_intl::tr("Unknown Artist"))
                .to_owned();
            next.album = track["album"]["title"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            next.cover_url = fields["coverUrl"].as_str().map(str::to_owned);
            next.track_url = track["url"].as_str().map(str::to_owned);
            let dur_secs = fields["duration"]
                .as_f64()
                .or_else(|| track["duration"].as_f64())
                .unwrap_or(0.0);
            next.duration_ms = (dur_secs * 1000.0).max(0.0) as i64;
        }
    }
    Some(next)
}

pub(crate) fn next_spotify_repeat(current: &str) -> &'static str {
    match current {
        "off" => "context",
        "context" => "track",
        _ => "off",
    }
}

pub(crate) fn spotify_open_url(kind: &str, id: &str, use_uri: bool) -> String {
    if use_uri {
        format!("spotify:{kind}:{id}")
    } else {
        format!("https://open.spotify.com/{kind}/{id}")
    }
}

pub(crate) fn format_duration_ms(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

pub(crate) fn should_restart_on_previous(position_ms: i64, previous_restarts: bool) -> bool {
    previous_restarts && position_ms > 3000
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_lyrica_response_and_tracks_active_line_with_delay() {
        let body = json!({
            "status": "success",
            "data": {
                "timed_lyrics": [
                    {"text": "First line", "start_time": 1000, "end_time": 4000},
                    {"text": "\u{266A}", "start_time": 5000, "end_time": 8000},
                    {"text": "Third line", "start_time": 10000, "end_time": 13000}
                ]
            }
        });
        let lines = parse_lyrica_response(&body).expect("lyrica parse should succeed");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text.as_deref(), Some("First line"));
        assert_eq!(lines[1].text, None);
        assert_eq!(active_lyric_index(&lines, 500, 0.0), None);
        assert_eq!(active_lyric_index(&lines, 1500, 0.0), Some(0));
        assert_eq!(active_lyric_index(&lines, 10500, 0.0), Some(2));
        // 1000ms positive delay pushes effective playback back 1s -> still at index 1
        assert_eq!(active_lyric_index(&lines, 10500, 1000.0), Some(1));
    }

    #[test]
    fn parses_tidal_websocket_update_and_cycles_spotify_repeat() {
        let msg = json!({
            "type": "update",
            "all": true,
            "fields": {
                "playing": true,
                "currentTime": 12.5,
                "duration": 180.0,
                "repeatMode": 1,
                "shuffle": true,
                "volume": 85,
                "coverUrl": "https://resources.tidal.com/images/cover.jpg",
                "track": {
                    "id": 9988,
                    "title": "Test Song",
                    "url": "http://www.tidal.com/track/9988",
                    "artist": {"name": "Test Artist"},
                    "album": {"title": "Test Album"}
                }
            }
        });
        let snap = parse_tidal_update(&msg, &TidalSnapshot::default()).expect("update parses");
        assert!(snap.connected);
        assert!(snap.is_playing);
        assert_eq!(snap.name, "Test Song");
        assert_eq!(snap.artist, "Test Artist");
        assert_eq!(snap.duration_ms, 180_000);
        assert_eq!(snap.position_ms, 12_500);
        assert_eq!(snap.volume, 85);

        assert_eq!(next_spotify_repeat("off"), "context");
        assert_eq!(next_spotify_repeat("context"), "track");
        assert_eq!(next_spotify_repeat("track"), "off");
        assert_eq!(format_duration_ms(125_000), "2:05");
        assert!(should_restart_on_previous(3500, true));
        assert!(!should_restart_on_previous(2500, true));
        assert_eq!(spotify_open_url("track", "abc", true), "spotify:track:abc");
        assert_eq!(
            spotify_open_url("track", "abc", false),
            "https://open.spotify.com/track/abc"
        );
    }
    fn song(text: &str, used_ms: i64) -> Song {
        Song {
            lyrics: Arc::new(CachedLyrics {
                lines: vec![SyncedLyric {
                    time_secs: 1.5,
                    text: Some(text.to_owned()),
                }],
                translated_lang: None,
                translated: None,
            }),
            used_ms,
        }
    }

    /// A lyrics file of its own, with the songs once its thread has read them.
    fn opened(path: &std::path::Path) -> Arc<LyricsCache> {
        let cache = LyricsCache::of(Some(path.to_owned()));
        let until = Instant::now() + Duration::from_secs(10);
        while cache.read().is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        cache
    }

    #[test]
    fn the_songs_heard_longest_ago_go_past_the_limit() {
        let mut songs: HashMap<String, Song> =
            (0..8).map(|at| (format!("sp:{at}"), song("la", 100 - at))).collect();
        trim(&mut songs, 8);
        assert_eq!(songs.len(), 8);
        trim(&mut songs, 3);
        let mut left: Vec<&String> = songs.keys().collect();
        left.sort();
        assert_eq!(left, ["sp:0", "sp:1", "sp:2"]);
    }

    /// The file of an earlier version is read (it has no times) and written again by the thread; a caller never does.
    #[test]
    fn lyrics_come_back_from_the_file_of_an_earlier_version() {
        let dir = std::env::temp_dir().join(format!("gravecord-lyrics-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("music_controls_lyrics.json");
        let old = r#"{"sp:1": {"lines": [{"time_secs": 2.0, "text": "one"}], "translated_lang": null, "translated": null}}"#;
        std::fs::write(&path, old).unwrap();
        // The first look only starts the reading.
        let cache = LyricsCache::of(Some(path.clone()));
        assert!(cache.read().is_none());
        drop(cache);
        let cache = opened(&path);
        cache.change(|songs| {
            songs.insert("sp:2".to_owned(), song("two", 7));
        });
        cache.flush();
        let again = opened(&path);
        let state = again.read().unwrap();
        assert_eq!(state.songs.len(), 2);
        assert_eq!(state.songs["sp:1"].lyrics.lines[0].text.as_deref(), Some("one"));
        assert_eq!((state.songs["sp:1"].used_ms, state.songs["sp:2"].used_ms), (0, 7));
        assert_eq!(state.songs["sp:2"].lyrics, song("two", 7).lyrics);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
