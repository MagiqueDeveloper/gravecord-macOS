//! One playing of a video: what YouTube's player reported last and what it was asked to do. Nothing here draws or
//! sends; `play.rs` carries the reports in and the commands out.

use super::menu::Act;
use super::preview::{self, Board, Over};
use dc_webhost::youtube_player::{
    Command, Details, EVENTS, Info, Language, Quality, Report, Track,
};
use serde_json::Value;
use std::time::{Duration, Instant};

/// `listening` is posted this often until the player answers, as YouTube's own script does.
const ASK_EVERY: Duration = Duration::from_millis(250);
/// A player that has not said a word for this long is not going to.
const ANSWER: Duration = Duration::from_secs(30);
/// The place a jump goes to is shown until the player reports one this near to it, or for this long.
const ARRIVED: f64 = 1.5;
const JUMP_TIME: Duration = Duration::from_secs(3);
/// The end counts once nothing follows it for this long: a playlist goes on, an advertisement can follow.
const OVER_AFTER: Duration = Duration::from_millis(900);
/// The player reports its time about twice a second; between two reports it runs on for at most this long.
const RUNS_ON: f64 = 1.5;
/// The line moves in steps of this share of its length, so that a second of a long video does not redraw it.
const STEPS: f64 = 1024.;

/// The player's names of its qualities, the smallest first.
const LEVELS: [&str; 10] = [
    "tiny", "small", "medium", "large", "hd720", "hd1080", "hd1440", "hd2160", "hd2880", "highres",
];

const PLAYING: i64 = 1;
const PAUSED: i64 = 2;
const LOADING: i64 = 3;

/// An advertisement: the time the player reports is the advertisement's own, and it takes no jump.
#[derive(Clone, Copy, Debug, Default)]
struct Ad {
    state: i64,
    position: f64,
    duration: f64,
}

/// How a playing ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Over,
    /// YouTube's error number.
    Refused(i64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Clock {
    /// Whole seconds; the length is `None` until the player told it.
    Time { at: u64, of: Option<u64> },
    Ad { at: u64, of: u64 },
    Live,
}

/// The line under the video: the share played and the share loaded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Line {
    pub played: f64,
    pub loaded: f64,
}

/// What the control row shows. Two equal ones draw the same.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
    pub playing: bool,
    pub clock: Clock,
    /// Only where the player can jump: not while an advertisement plays, nor in a live stream.
    pub line: Option<Line>,
    /// The speed, when the player offers more than one.
    pub speed: Option<f64>,
    /// Whether captions show, when the video has any.
    pub captions: Option<bool>,
}

pub(super) struct Session {
    /// Never heard: the player is muted and is not told otherwise.
    silent: bool,
    /// The site the player answered from; messages go to it alone.
    site: Option<&'static str>,
    asked: Option<Instant>,
    /// Since when it is asked without an answer.
    waits: Option<Instant>,
    ready: bool,
    /// Commands not sent yet.
    out: Vec<Command>,
    state: i64,
    /// Play or Pause was pressed and the player has not said so yet.
    wish: Option<bool>,
    ad: Option<Ad>,
    position: f64,
    reported: Option<Instant>,
    duration: f64,
    loaded: f64,
    live: bool,
    jump: Option<(f64, Instant)>,
    drag: Option<f64>,
    rate: f64,
    rates: Vec<f64>,
    tracks: Vec<Track>,
    track: Option<Track>,
    /// The place of the track that showed last.
    last_track: usize,
    /// The language the captions are translated to.
    translation: Option<Language>,
    /// Something the menu shows is not as it was.
    offers: bool,
    /// What our script in the player's page said last, and the pictures of the video's moments it told of.
    details: Details,
    board: Option<Board>,
    /// The volume sent last, and whether the player is muted.
    volume: Option<u32>,
    muted: bool,
    /// The volume and mute the player reports.
    heard: (Option<f64>, Option<bool>),
    over: Option<Instant>,
    error: Option<i64>,
}

/// The place of the quality `wish` among those `offered`; the nearest smaller one where it is not offered, or the
/// smallest there is, which is what the player goes to by itself. `None` for one that is left to the player.
fn chosen(offered: &[Quality], wish: &str) -> Option<usize> {
    let rank = |level: &str| LEVELS.iter().position(|known| *known == level);
    let wished = rank(wish);
    if let Some(at) = offered.iter().position(|quality| quality.level == wish) {
        return (wish != "auto").then_some(at);
    }
    let wished = wished?;
    let known = || {
        let ranks = offered.iter().enumerate();
        ranks.filter_map(|(at, quality)| Some((rank(&quality.level)?, at)))
    };
    known()
        .filter(|(rank, _)| *rank < wished)
        .max()
        .or_else(|| known().min())
        .map(|(_, at)| at)
}

impl Session {
    /// `muted` says how the player's address starts it.
    pub(super) fn new(silent: bool, muted: bool) -> Self {
        Self {
            silent,
            site: None,
            asked: None,
            waits: None,
            ready: false,
            out: Vec::new(),
            state: -1,
            wish: None,
            ad: None,
            position: 0.,
            reported: None,
            duration: 0.,
            loaded: 0.,
            live: false,
            jump: None,
            drag: None,
            rate: 1.,
            rates: Vec::new(),
            tracks: Vec::new(),
            track: None,
            last_track: 0,
            translation: None,
            offers: false,
            details: Details::default(),
            board: None,
            volume: None,
            muted: muted || silent,
            heard: (None, None),
            over: None,
            error: None,
        }
    }

    pub(super) fn hear(&mut self, site: &'static str, report: Report, now: Instant) {
        // Our script speaks before the player was heard, and says nothing of whether that listens.
        if let Report::Details(details) = report {
            if details.board != self.details.board {
                self.board = details.board.as_deref().and_then(Board::read);
            }
            self.details = *details;
            self.offers = true;
            return;
        }
        if report == Report::Asks {
            // Another page of the player is there: it knows nothing of what the last one was told.
            self.site = None;
            self.asked = None;
            self.waits = None;
            self.ready = false;
            self.volume = None;
            self.tracks.clear();
            self.details = Details::default();
            self.board = None;
            return;
        }
        if self.site != Some(site) {
            self.site = Some(site);
            self.waits = None;
            let events = EVENTS.into_iter().map(Command::Subscribe);
            self.out.splice(0..0, events);
        }
        match report {
            Report::Asks | Report::Details(_) | Report::Key(_) => {}
            Report::Ready => self.ready = true,
            Report::Info(info) => {
                self.ready = true;
                self.learn(*info, now);
            }
            Report::State(state) => self.enter(state, now),
            Report::AdState(state) => {
                self.wish = None;
                self.over = None;
                let ad = self.ad.get_or_insert_default();
                if state < 0 {
                    *ad = Ad::default();
                }
                ad.state = state;
            }
            Report::Captions(tracks) => {
                if tracks != self.tracks {
                    // The player may start with captions of its own choice, and forgets ours over an advertisement.
                    if !tracks.is_empty() {
                        self.out.push(Command::Captions(self.caption()));
                    }
                    self.tracks = tracks;
                    self.offers = true;
                }
            }
            Report::AutoplayBlocked => self.wish = Some(false),
            Report::Error(error) => self.error = Some(error),
        }
    }

    /// The video itself is in `state`, so no advertisement plays.
    fn enter(&mut self, state: i64, now: Instant) {
        if state != self.state {
            // The time runs on from here only while the video plays.
            self.position = self.reported_position(now);
            self.reported = Some(now);
            self.wish = None;
        }
        self.state = state;
        if state >= 0 {
            self.ad = None;
        }
        self.over = (state == 0).then(|| self.over.unwrap_or(now));
    }

    fn learn(&mut self, info: Info, now: Instant) {
        if let Some(state) = info.state {
            self.enter(state, now);
        }
        if let Some(live) = info.live {
            self.live = live;
        }
        if let Some(duration) = info.duration.filter(|duration| *duration > 0.) {
            self.duration = duration;
        }
        if let Some(rates) = info.rates {
            self.rates = rates;
        }
        if info.volume.is_some() || info.muted.is_some() {
            self.heard = (info.volume, info.muted);
        }
        if let Some(ad) = &mut self.ad {
            ad.position = info.position.unwrap_or(ad.position);
            ad.duration = info.playing_duration.unwrap_or(ad.duration);
            return;
        }
        // The first report before an advertisement carries its length already.
        let other = info
            .playing_duration
            .is_some_and(|playing| !self.live && (playing - self.duration).abs() > 2.);
        if other {
            return;
        }
        if let Some(rate) = info.rate {
            self.rate = rate;
        }
        if let Some(loaded) = info.loaded {
            self.loaded = loaded.clamp(0., 1.);
        }
        if let Some(position) = info.position {
            self.position = position;
            self.reported = Some(now);
            if self
                .jump
                .is_some_and(|(to, at)| (position - to).abs() < ARRIVED || now - at > JUMP_TIME)
            {
                self.jump = None;
            }
        }
    }

    fn reported_position(&self, now: Instant) -> f64 {
        let ran = self
            .reported
            .filter(|_| self.state == PLAYING)
            .map_or(0., |at| (now - at).as_secs_f64().min(RUNS_ON) * self.rate);
        let position = self.position + ran;
        if self.duration > 0. {
            position.min(self.duration)
        } else {
            position
        }
    }

    /// The second the video stands at, or is about to.
    pub(super) fn position(&self, now: Instant) -> f64 {
        self.drag
            .or_else(|| self.jump.map(|(to, _)| to))
            .unwrap_or_else(|| self.reported_position(now))
    }

    /// The length of the video, once the player told it.
    pub(super) fn length(&self) -> Option<f64> {
        (self.duration > 0. && !self.live).then_some(self.duration)
    }

    /// Whether something plays or is about to: what the button shows and turns round.
    pub(super) fn playing(&self) -> bool {
        self.wish.unwrap_or(match &self.ad {
            Some(ad) => ad.state != PAUSED,
            // Unstarted is the moment before it plays.
            None => matches!(self.state, -1 | PLAYING | LOADING),
        })
    }

    /// Whether the player said that something plays (and is heard).
    pub(super) fn sounds(&self) -> bool {
        match &self.ad {
            Some(ad) => ad.state == PLAYING,
            None => self.state == PLAYING,
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.ready
    }

    pub(super) fn site(&self) -> Option<&'static str> {
        self.site
    }

    pub(super) fn look(&self, now: Instant) -> Look {
        let whole = |seconds: f64| seconds.max(0.) as u64;
        let clock = match &self.ad {
            Some(ad) => Clock::Ad {
                at: whole(ad.position),
                of: whole(ad.duration),
            },
            None if self.live => Clock::Live,
            None => Clock::Time {
                at: whole(self.position(now)),
                of: self.length().map(whole),
            },
        };
        let step = |share: f64| (share.clamp(0., 1.) * STEPS).round() / STEPS;
        let line = self
            .length()
            .filter(|_| self.ad.is_none())
            .map(|length| Line {
                played: step(self.position(now) / length),
                loaded: step(self.loaded),
            });
        let own = self.ad.is_none() && self.ready;
        Look {
            playing: self.playing(),
            clock,
            line,
            speed: (own && !self.live && self.rates.len() > 1).then_some(self.rate),
            captions: (own && !self.tracks.is_empty()).then_some(self.track.is_some()),
        }
    }

    pub(super) fn set_playing(&mut self, playing: bool) {
        self.wish = Some(playing);
        self.out.push(if playing {
            Command::Play
        } else {
            Command::Pause
        });
    }

    /// What shows over the line for the pointer at `share` of it; `None` where there is no line.
    pub(super) fn peek(&self, share: f64, over: Over) -> Option<serde_json::Value> {
        let length = self.length().filter(|_| self.look_line())?;
        let at = share.clamp(0., 1.) * length;
        let board = self.board.as_ref();
        Some(preview::bubble(at, length, board, &self.details.chapters, over))
    }

    /// Moves the line without moving the video, as long as the pointer holds it.
    pub(super) fn drag(&mut self, share: f64) {
        if self.look_line() {
            self.drag = Some(share.clamp(0., 1.) * self.duration);
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn drop_drag(&mut self, now: Instant) {
        if let Some(to) = self.drag.take() {
            self.seek(to, now);
        }
    }

    fn look_line(&self) -> bool {
        self.ad.is_none() && self.length().is_some()
    }

    /// Jumps to a second of the video; nothing happens where the player cannot.
    pub(super) fn seek(&mut self, to: f64, now: Instant) {
        if !self.look_line() {
            return;
        }
        let to = to.clamp(0., self.duration);
        self.jump = Some((to, now));
        self.over = None;
        self.out.push(Command::Seek(to));
    }

    pub(super) fn rates(&self) -> &[f64] {
        &self.rates
    }

    /// The next speed the player offers, or the one before.
    pub(super) fn step_rate(&mut self, faster: bool) {
        let now = self.rate;
        let rates = self.rates.iter().copied();
        let next = if faster {
            rates.filter(|rate| *rate > now).reduce(f64::min)
        } else {
            rates.filter(|rate| *rate < now).reduce(f64::max)
        };
        // The player says its own speed a moment later: two presses go two steps.
        if let Some(rate) = next.filter(|_| self.ad.is_none() && !self.live) {
            self.set_rate(rate);
            self.rate = rate;
        }
    }

    pub(super) fn set_rate(&mut self, rate: f64) {
        if self.rates.contains(&rate) {
            self.out.push(Command::Rate(rate));
        }
    }

    pub(super) fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The caption track that shows, by its place among [`Session::tracks`].
    pub(super) fn track(&self) -> Option<usize> {
        let track = self.track.as_ref()?;
        self.tracks.iter().position(|known| known == track)
    }

    pub(super) fn set_track(&mut self, index: Option<usize>) {
        self.track = index.and_then(|index| self.tracks.get(index).cloned());
        self.last_track = index.unwrap_or(self.last_track);
        self.translation = None;
        self.out.push(Command::Captions(self.caption()));
    }

    /// Shows the captions that showed last, or the first there are, or none again.
    pub(super) fn toggle_captions(&mut self) {
        if self.tracks.is_empty() {
            return;
        }
        let next = match self.track {
            Some(_) => None,
            None => Some(self.last_track.min(self.tracks.len() - 1)),
        };
        self.set_track(next);
    }

    /// The captions as the player takes them: the track with the language it is translated to, or none.
    fn caption(&self) -> Option<Value> {
        let mut track = self.track.as_ref()?.track.clone();
        if let (Some(language), Value::Object(track)) = (&self.translation, &mut track) {
            let to = serde_json::json!({"languageCode": language.code, "languageName": language.name});
            track.insert("translationLanguage".to_owned(), to);
        }
        Some(track)
    }

    /// The track a translation is made from: the one that shows, else the one in the language that is heard, else the
    /// first that a person wrote.
    fn translated_track(&self) -> Option<&Track> {
        let able = |track: &&Track| track.track["is_translateable"] == true;
        if let Some(track) = &self.track {
            return Some(track).filter(able);
        }
        // An audio track is named like `en-US.4`.
        let language = |code: &str| code.split(['-', '.']).next().map(str::to_owned);
        let audio = self.details.audio.iter().find(|track| track.chosen);
        let heard = audio.and_then(|track| language(&track.id));
        let mut tracks = self.tracks.iter().filter(able);
        let mut spoken = tracks.clone().filter(|track| {
            let code = track.track["languageCode"].as_str().and_then(language);
            code.is_some() && code == heard
        });
        spoken
            .next()
            .or_else(|| tracks.clone().find(|track| track.track["kind"] != "asr"))
            .or_else(|| tracks.next())
    }

    /// Whether the player can translate the captions.
    pub(super) fn translates(&self) -> bool {
        !self.details.languages.is_empty() && self.translated_track().is_some()
    }

    pub(super) fn translation(&self) -> Option<&Language> {
        self.translation.as_ref()
    }

    fn translate(&mut self, to: Option<Language>) {
        if to.is_some() {
            let Some(track) = self.translated_track().cloned() else {
                return;
            };
            self.track = Some(track);
        }
        self.translation = to;
        self.out.push(Command::Captions(self.caption()));
    }

    /// What our script said last.
    pub(super) fn details(&self) -> &Details {
        &self.details
    }

    /// Asks our script what the player offers.
    pub(super) fn ask(&mut self) {
        self.out.push(Command::Tell);
    }

    /// Whether the player offers something else than at the last call.
    pub(super) fn take_offers(&mut self) -> bool {
        std::mem::take(&mut self.offers)
    }

    /// The quality that was chosen, by its place among those offered; `None` when it is left to the player.
    pub(super) fn quality(&self) -> Option<usize> {
        chosen(&self.details.qualities, self.details.wish.as_deref()?)
    }

    /// What the quality that plays now is called.
    pub(super) fn playing_quality(&self) -> Option<&str> {
        let level = self.details.quality.as_deref()?;
        let mut offered = self.details.qualities.iter();
        offered
            .find(|quality| quality.level == level)
            .map(|quality| quality.label.as_str())
    }

    /// Asks the player for what a row of the menu says. The menu shows it at once; what the player makes of it comes
    /// with its next report.
    pub(super) fn act(&mut self, act: Act) {
        let details = &mut self.details;
        self.out.push(match act {
            Act::Speed(rate) => return self.set_rate(rate),
            Act::Captions(track) => return self.set_track(track),
            Act::Translate(to) => return self.translate(to),
            // Neither is for the player.
            Act::CopyLink(_) | Act::Open(_) => return,
            Act::Quality(level) => {
                details.wish = Some(level.clone());
                Command::Quality(level)
            }
            Act::TextSize(size) => {
                details.text = Some(size);
                Command::Text(size)
            }
            Act::Audio(id) => {
                // The player loads the video again for the track it plays already.
                if details.audio.iter().any(|track| track.chosen && track.id == id) {
                    return;
                }
                for track in &mut details.audio {
                    track.chosen = track.id == id;
                }
                Command::Audio(id)
            }
            Act::Stable(on) => {
                details.stable = Some(on);
                Command::Stable(on)
            }
            Act::Loop(on) => {
                details.looped = Some(on);
                Command::Loop(on)
            }
            Act::Stats(on) => {
                details.stats = Some(on);
                Command::Stats(on)
            }
        });
    }

    /// The volume and mute the player reported last.
    #[cfg(feature = "capture")]
    pub(super) fn heard(&self) -> (Option<f64>, Option<bool>) {
        self.heard
    }

    /// The commands to send now, with the app's media volume (0 to 1) and mute among them when they changed.
    pub(super) fn commands(&mut self, (volume, muted): (f32, bool), now: Instant) -> Vec<Command> {
        if self.site.is_none() {
            if self.asked.is_some_and(|at| now - at < ASK_EVERY) {
                return Vec::new();
            }
            self.asked = Some(now);
            self.waits.get_or_insert(now);
            return vec![Command::Listen];
        }
        if !self.ready {
            // The subscriptions go first; everything else waits for the player.
            let (first, rest) = std::mem::take(&mut self.out)
                .into_iter()
                .partition(|command| matches!(command, Command::Subscribe(_)));
            self.out = rest;
            return first;
        }
        let mut commands = std::mem::take(&mut self.out);
        // A volume that is not zero stays heard.
        let level = ((volume * 100.).round() as u32)
            .max(u32::from(volume > 0.))
            .min(100);
        if self.volume != Some(level) {
            self.volume = Some(level);
            commands.push(Command::Volume(level));
        }
        let muted = muted || level == 0 || self.silent;
        if muted != self.muted {
            self.muted = muted;
            commands.push(if muted { Command::Mute } else { Command::Unmute });
        }
        commands
    }

    pub(super) fn end(&self, now: Instant) -> Option<End> {
        if let Some(error) = self.error {
            return Some(End::Refused(error));
        }
        if self.waits.is_some_and(|since| now - since > ANSWER) {
            return Some(End::Refused(0));
        }
        self.over
            .is_some_and(|at| self.drag.is_none() && now - at >= OVER_AFTER)
            .then_some(End::Over)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_webhost::youtube_player::{AudioTrack, ORIGINS};
    use serde_json::json;

    const SITE: &str = ORIGINS[0];
    const LOUD: (f32, bool) = (1., false);

    struct Player {
        session: Session,
        now: Instant,
    }

    impl Player {
        fn new() -> Self {
            Self {
                session: Session::new(false, false),
                now: Instant::now(),
            }
        }

        /// A player that is ready, with a video of 213 seconds and three speeds.
        fn ready() -> Self {
            let mut player = Self::new();
            player.hear(Report::Info(Box::new(Info {
                state: Some(-1),
                position: Some(0.),
                duration: Some(213.),
                playing_duration: Some(213.),
                rates: Some(vec![0.5, 1., 2.]),
                rate: Some(1.),
                live: Some(false),
                ..Info::default()
            })));
            player.commands();
            player
        }

        fn playing() -> Self {
            let mut player = Self::ready();
            player.hear(Report::State(PLAYING));
            player.at(0., 213.);
            player
        }

        fn hear(&mut self, report: Report) {
            self.session.hear(SITE, report, self.now);
        }

        /// A report of the time, as `infoDelivery` brings one.
        fn at(&mut self, position: f64, of: f64) {
            self.hear(Report::Info(Box::new(Info {
                position: Some(position),
                playing_duration: Some(of),
                loaded: Some(0.5),
                rate: Some(1.),
                ..Info::default()
            })));
        }

        fn wait(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
        }

        fn commands(&mut self) -> Vec<Command> {
            self.session.commands(LOUD, self.now)
        }

        fn look(&self) -> Look {
            self.session.look(self.now)
        }

        fn end(&self) -> Option<End> {
            self.session.end(self.now)
        }
    }

    fn track(language: &str) -> Track {
        Track {
            name: language.to_owned(),
            track: json!({"languageCode": language}),
        }
    }

    #[test]
    fn it_asks_until_the_player_answers_and_then_subscribes() {
        let mut player = Player::new();
        assert_eq!(player.commands(), [Command::Listen]);
        assert_eq!(player.commands(), []);
        player.session.set_playing(false);
        player.wait(300);
        assert_eq!(player.commands(), [Command::Listen]);
        player.hear(Report::State(-1));
        assert_eq!(player.commands(), EVENTS.map(Command::Subscribe));
        // What was pressed before waits for the player, and is not lost.
        assert_eq!(player.commands(), []);
        player.hear(Report::Ready);
        assert_eq!(player.commands(), [Command::Pause, Command::Volume(100)]);
        assert_eq!(player.commands(), []);
        // The refused embed was taken to the other site: that page is asked and told anew.
        player.hear(Report::Asks);
        assert_eq!(player.commands(), [Command::Listen]);
        player.session.hear(ORIGINS[1], Report::Ready, player.now);
        assert_eq!(player.session.site(), Some(ORIGINS[1]));
        assert!(player.commands().ends_with(&[Command::Volume(100)]));
    }

    #[test]
    fn the_button_follows_the_player() {
        let mut player = Player::playing();
        assert!(player.look().playing);
        player.session.set_playing(false);
        assert_eq!(player.commands(), [Command::Pause]);
        assert!(!player.look().playing, "the press shows at once");
        assert!(player.session.sounds(), "until the player says so");
        player.hear(Report::State(PAUSED));
        assert!(!player.look().playing && !player.session.sounds());
        // A click on the video itself.
        player.hear(Report::State(PLAYING));
        assert!(player.look().playing);
        assert_eq!(player.commands(), []);
        player.hear(Report::State(LOADING));
        assert!(player.look().playing, "it goes on by itself");
        player.hear(Report::AutoplayBlocked);
        assert!(!player.look().playing);
    }

    #[test]
    fn the_time_runs_on_between_two_reports_and_stands_while_paused() {
        let mut player = Player::playing();
        player.at(10., 213.);
        player.wait(600);
        assert!((player.session.position(player.now) - 10.6).abs() < 0.001);
        player.wait(10_000);
        assert!(player.session.position(player.now) <= 10. + RUNS_ON);
        player.at(20., 213.);
        player.wait(400);
        player.hear(Report::State(PAUSED));
        player.wait(5000);
        assert!((player.session.position(player.now) - 20.4).abs() < 0.001);
        assert_eq!(
            player.look().clock,
            Clock::Time {
                at: 20,
                of: Some(213)
            }
        );
    }

    #[test]
    fn a_jump_shows_its_place_until_the_player_is_there() {
        let mut player = Player::playing();
        player.at(10., 213.);
        player.session.drag(0.5);
        assert!(player.session.dragging());
        assert!((player.session.position(player.now) - 106.5).abs() < 0.01);
        assert_eq!(player.commands(), [], "the video waits for the pointer");
        player.at(11., 213.);
        assert!((player.session.position(player.now) - 106.5).abs() < 0.01);
        player.session.drop_drag(player.now);
        assert_eq!(player.commands(), [Command::Seek(106.5)]);
        // A report from before the jump does not throw the knob back.
        player.at(11.2, 213.);
        assert!((player.session.position(player.now) - 106.5).abs() < 0.01);
        player.at(106.7, 213.);
        assert!((player.session.position(player.now) - 106.7).abs() < 0.01);
        // Past either end.
        player.session.seek(-5., player.now);
        player.session.seek(999., player.now);
        assert_eq!(player.commands(), [Command::Seek(0.), Command::Seek(213.)]);
        // One the player never made is given up.
        player.wait(4000);
        player.at(30., 213.);
        assert!((player.session.position(player.now) - 30.).abs() < 0.01);
    }

    #[test]
    fn an_advertisement_shows_its_own_time_and_no_line() {
        let mut player = Player::ready();
        player.hear(Report::Captions(vec![track("en")]));
        // The order recorded from a player with two advertisements before the video.
        player.at(0., 6.4);
        assert_eq!(player.session.position(player.now), 0.);
        for state in [LOADING, PLAYING] {
            player.hear(Report::AdState(state));
        }
        player.at(4., 6.4);
        let look = player.look();
        assert_eq!(look.clock, Clock::Ad { at: 4, of: 6 });
        assert_eq!((look.line, look.speed, look.captions), (None, None, None));
        assert!(look.playing && player.session.sounds());
        player.commands();
        player.session.seek(50., player.now);
        player.session.drag(0.5);
        assert!(!player.session.dragging());
        assert_eq!(player.commands(), []);
        player.hear(Report::AdState(PAUSED));
        assert!(!player.look().playing);
        for state in [0, -1, LOADING, PLAYING] {
            player.hear(Report::AdState(state));
        }
        assert_eq!(player.look().clock, Clock::Ad { at: 0, of: 0 });
        player.hear(Report::AdState(0));
        assert_eq!(player.end(), None);
        player.hear(Report::State(PLAYING));
        player.at(0.4, 213.);
        let look = player.look();
        assert_eq!(
            look.clock,
            Clock::Time {
                at: 0,
                of: Some(213)
            }
        );
        assert!(look.line.is_some() && look.speed == Some(1.));
        // One in the middle leaves the video's place alone.
        player.at(100., 213.);
        player.hear(Report::AdState(LOADING));
        player.at(3., 15.);
        player.wait(20_000);
        player.hear(Report::State(PLAYING));
        assert!((player.session.position(player.now) - 100.).abs() < 2.);
    }

    #[test]
    fn the_end_counts_when_nothing_follows_it() {
        let mut player = Player::playing();
        player.hear(Report::State(0));
        assert_eq!(player.end(), None);
        player.wait(500);
        // The next video of a playlist.
        player.hear(Report::State(-1));
        player.wait(2000);
        assert_eq!(player.end(), None);
        player.hear(Report::State(PLAYING));
        player.hear(Report::State(0));
        player.wait(500);
        // Reported twice, by `infoDelivery` and by `onStateChange`.
        player.hear(Report::State(0));
        player.wait(500);
        assert_eq!(player.end(), Some(End::Over));
    }

    #[test]
    fn a_refusal_ends_it_at_once() {
        for error in [2, 5, 100, 101, 150, 153] {
            let mut player = Player::new();
            player.hear(Report::Error(error));
            assert_eq!(player.end(), Some(End::Refused(error)));
        }
    }

    #[test]
    fn a_live_stream_has_no_length_no_line_and_no_speed() {
        let mut player = Player::ready();
        player.hear(Report::Info(Box::new(Info {
            state: Some(PLAYING),
            position: Some(43_000.),
            duration: Some(43_010.),
            playing_duration: Some(43_020.),
            live: Some(true),
            ..Info::default()
        })));
        let look = player.look();
        assert_eq!(look.clock, Clock::Live);
        assert_eq!((look.line, look.speed), (None, None));
        assert_eq!(player.session.length(), None);
        player.commands();
        player.session.seek(1., player.now);
        assert_eq!(player.commands(), []);
    }

    #[test]
    fn captions_are_off_until_chosen_and_come_back_after_an_advertisement() {
        let mut player = Player::playing();
        assert_eq!(player.look().captions, None, "no captions, no button");
        player.hear(Report::Captions(vec![track("en"), track("de")]));
        assert_eq!(player.commands(), [Command::Captions(None)]);
        assert_eq!(player.look().captions, Some(false));
        player.session.set_track(Some(1));
        let german = Command::Captions(Some(json!({"languageCode": "de"})));
        assert_eq!(player.commands(), std::slice::from_ref(&german));
        assert_eq!(player.session.track(), Some(1));
        assert_eq!(player.look().captions, Some(true));
        player.hear(Report::Captions(vec![track("en"), track("de")]));
        assert_eq!(player.commands(), [], "told twice");
        player.hear(Report::Captions(Vec::new()));
        player.hear(Report::Captions(vec![track("en"), track("de")]));
        assert_eq!(player.commands(), [german]);
        player.session.set_track(None);
        assert_eq!(player.commands(), [Command::Captions(None)]);
        assert_eq!(player.look().captions, Some(false));
    }

    #[test]
    fn the_quality_chosen_before_falls_to_the_nearest_offered() {
        let offered: Vec<Quality> = ["hd1080", "hd720", "large", "tiny"]
            .map(|level| Quality {
                level: level.to_owned(),
                label: level.to_owned(),
            })
            .into();
        for (wish, at) in [
            ("hd1080", Some(0)),
            ("large", Some(2)),
            ("highres", Some(0)),
            ("hd1440", Some(0)),
            ("medium", Some(3)),
            ("tiny", Some(3)),
            ("auto", None),
            ("something", None),
        ] {
            assert_eq!(chosen(&offered, wish), at, "{wish}");
        }
        // Smaller than everything there is: the smallest.
        assert_eq!(chosen(&offered[..2], "tiny"), Some(1));
        assert_eq!(chosen(&[], "hd720"), None);
    }

    #[test]
    fn a_translation_goes_with_its_track_and_comes_back_after_an_advertisement() {
        let mut player = Player::playing();
        let track = |language: &str, kind: &str| Track {
            name: language.to_owned(),
            track: json!({"languageCode": language, "kind": kind, "is_translateable": true}),
        };
        let tracks = vec![track("en", "asr"), track("de", "")];
        let turkish = Language {
            code: "tr".to_owned(),
            name: "Turkish".to_owned(),
        };
        player.hear(Report::Captions(tracks.clone()));
        assert!(!player.session.translates(), "no languages were told");
        player.hear(Report::Details(Box::new(Details {
            languages: vec![turkish.clone()],
            ..Details::default()
        })));
        assert!(player.session.translates());
        player.commands();
        player.session.act(Act::Translate(Some(turkish.clone())));
        let sent = player.commands();
        let mut asked = tracks[1].track.clone();
        asked["translationLanguage"] = json!({"languageCode": "tr", "languageName": "Turkish"});
        let translated = Command::Captions(Some(asked));
        assert_eq!(sent, std::slice::from_ref(&translated), "from what a person wrote");
        assert_eq!(player.session.track(), Some(1));
        player.hear(Report::Captions(Vec::new()));
        player.hear(Report::Captions(tracks.clone()));
        assert_eq!(player.commands(), [translated]);
        player.session.act(Act::Translate(None));
        let plain = |at: usize| Command::Captions(Some(tracks[at].track.clone()));
        assert_eq!(player.commands(), [plain(1)]);
        // Another track starts without one.
        player.session.act(Act::Translate(Some(turkish.clone())));
        player.session.act(Act::Captions(Some(0)));
        assert_eq!(player.commands()[1..], [plain(0)]);
        assert_eq!(player.session.translation(), None);
        // With none shown, from the language that is heard.
        let audio = |id: &str, chosen| AudioTrack {
            id: id.to_owned(),
            name: id.to_owned(),
            chosen,
        };
        for (heard, at) in [("en-US.4", 0), ("de.3", 1), ("fr.3", 1)] {
            player.hear(Report::Details(Box::new(Details {
                languages: vec![turkish.clone()],
                audio: vec![audio("en-GB.4", false), audio(heard, true)],
                ..Details::default()
            })));
            player.session.act(Act::Captions(None));
            player.session.act(Act::Translate(Some(turkish.clone())));
            assert_eq!(player.session.track(), Some(at), "{heard}");
        }
        player.commands();
        player.session.act(Act::Audio("fr.3".to_owned()));
        assert_eq!(player.commands(), [], "it plays already");
        player.session.act(Act::Audio("en-GB.4".to_owned()));
        assert_eq!(player.commands(), [Command::Audio("en-GB.4".to_owned())]);
    }

    #[test]
    fn the_keys_step_the_speed_and_turn_the_captions() {
        let mut player = Player::playing();
        for (faster, sent) in [(true, 2.), (false, 1.), (false, 0.5)] {
            player.session.step_rate(faster);
            assert_eq!(player.commands(), [Command::Rate(sent)]);
        }
        player.session.step_rate(false);
        assert_eq!(player.commands(), [], "there is none slower");
        player.session.toggle_captions();
        assert_eq!(player.commands(), [], "there are no captions");
        player.hear(Report::Captions(vec![track("en"), track("de")]));
        player.session.set_track(Some(1));
        player.session.toggle_captions();
        assert_eq!(player.session.track(), None);
        player.session.toggle_captions();
        assert_eq!(player.session.track(), Some(1), "the one that showed last");
    }

    #[test]
    fn a_page_that_is_new_forgets_what_the_last_one_offered() {
        let mut player = Player::playing();
        player.hear(Report::Details(Box::new(Details {
            looped: Some(true),
            ..Details::default()
        })));
        assert!(player.session.take_offers() && !player.session.take_offers());
        player.hear(Report::Asks);
        assert_eq!(player.session.details(), &Details::default());
        // Our script's word is not the player's: that is still asked to listen.
        let mut new = Player::new();
        new.hear(Report::Details(Box::default()));
        assert_eq!(new.commands(), [Command::Listen]);
    }

    #[test]
    fn only_offered_speeds_are_asked_for_and_the_reported_one_shows() {
        let mut player = Player::playing();
        player.session.set_rate(3.);
        assert_eq!(player.commands(), []);
        player.session.set_rate(2.);
        assert_eq!(player.commands(), [Command::Rate(2.)]);
        assert_eq!(player.look().speed, Some(1.));
        player.hear(Report::Info(Box::new(Info {
            rate: Some(2.),
            ..Info::default()
        })));
        assert_eq!(player.look().speed, Some(2.));
    }

    #[test]
    fn the_apps_volume_reaches_the_player_when_it_changes() {
        let mut player = Player::ready();
        let mut sent = |volume, muted| player.session.commands((volume, muted), player.now);
        assert_eq!(sent(1., false), []);
        assert_eq!(sent(0.4, false), [Command::Volume(40)]);
        assert_eq!(sent(0.001, false), [Command::Volume(1)]);
        assert_eq!(sent(0.001, true), [Command::Mute]);
        assert_eq!(sent(0.5, false), [Command::Volume(50), Command::Unmute]);
        assert_eq!(sent(0., false), [Command::Volume(0), Command::Mute]);
    }

    #[test]
    fn a_silent_player_is_never_told_to_unmute() {
        let mut session = Session::new(true, false);
        let now = Instant::now();
        session.hear(SITE, Report::Ready, now);
        let mut all = Vec::new();
        for (volume, muted) in [(1., false), (0.3, true), (0.3, false), (0., false), LOUD] {
            all.extend(session.commands((volume, muted), now));
        }
        assert!(all.contains(&Command::Volume(30)));
        assert!(!all.contains(&Command::Unmute));
    }
}
