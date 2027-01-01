//! What a card plays: YouTube's player opened over its poster, its messages both ways, and what stops what.
//!
//! A small watch runs while a card plays. It reads the player's messages, sends it the row's commands and the app's
//! media volume, and redraws the card only when its row would look different.

use super::preview::Over;
use super::session::{End, Session};
use super::{Cards, Full, Playing, Video, card_key};
use crate::ui::plugin_hooks::youtube_embed_policy;
use crate::ui::{Root, provider_player, regions, theme_radii, voice_message};
use dc_state::Id;
use dc_webhost::HostEvent;
use dc_webhost::youtube_player::{self, ORIGINS};
use gpui::{Context, Window};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);
/// The picture under the pointer follows it this often.
const PEEK: Duration = Duration::from_millis(8);

/// Whether YouTube's player must never be heard: a test or a capture run makes no sound.
pub(in crate::ui) const SILENT: bool = cfg!(any(test, feature = "capture"));

/// The player's address: the parameters of the official client's player, and those that turn YouTube's own controls off
/// and the messages on. The keyboard stays off in it, as captions turned on by a key are reported by no message.
/// `framed_at` is the origin of the page around it: the player's messages go there.
pub(super) fn address(source: &str, framed_at: &str, muted: bool) -> String {
    let url = provider_player::player_url(source, "YouTube");
    let Ok(mut url) = reqwest::Url::parse(&url) else {
        return String::new();
    };
    let own = [
        ("controls", "0"),
        ("disablekb", "1"),
        ("enablejsapi", "1"),
        ("origin", framed_at),
        ("rel", "0"),
        ("fs", "0"),
        ("iv_load_policy", "3"),
        ("playsinline", "1"),
    ];
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "mute" && !own.iter().any(|(own, _)| own == key))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .extend_pairs(own)
        .extend_pairs((muted || SILENT).then_some(("mute", "1")));
    url.to_string()
}

impl Cards {
    pub(super) fn session(&mut self) -> Option<&mut Session> {
        self.playing.as_mut().map(|playing| &mut playing.session)
    }

    /// What started last is what plays. `others` says whether something of the app's own does: when that is new, the
    /// video pauses; true when the video is what is new, and the others are to pause.
    pub(super) fn turn(&mut self, others: bool) -> bool {
        let newly = others && !self.others;
        self.others = others;
        let sounded = self.sounded;
        let Some(session) = self.session() else {
            return false;
        };
        if newly && session.playing() {
            session.set_playing(false);
        }
        let sounds = session.sounds();
        self.sounded = sounds;
        sounds && !sounded && !newly
    }
}

impl Root {
    /// Play on a card. Where the system has no web view the video opens in the browser.
    pub(super) fn youtube_play(
        &mut self,
        (message, index): (Id, usize),
        video: Video,
        title: String,
        tint: [u8; 3],
        cx: &mut Context<Self>,
    ) {
        if !cfg!(any(windows, target_os = "macos")) {
            self.follow_link(&video.page, &video.page, cx);
            return;
        }
        let (volume, muted) = voice_message::stored_volume();
        let muted = muted || volume <= 0.;
        let key = card_key(message, index);
        let framed_at = dc_webhost::player_origin(youtube_embed_policy());
        let address = address(&video.source, framed_at, muted);
        if address.is_empty() {
            return;
        }
        self.provider_play(key.clone(), address, cx);
        self.cut_tips();
        self.youtube_quiet_others();
        let mut cards = self.youtube_cards.borrow_mut();
        cards.over.remove(&key);
        cards.refused.remove(&key);
        cards.playing = Some(Playing {
            key,
            video,
            title,
            tint,
            session: Session::new(SILENT, muted),
        });
        drop(cards);
        self.watch_youtube(cx);
        cx.notify();
    }

    /// YouTube is about to be heard: everything of the app's own that plays pauses.
    fn youtube_quiet_others(&mut self) {
        self.spotify_quiet();
        self.video_hub.borrow_mut().pause_all();
        let engine = crate::sounds::voice_player();
        if engine.status().playing {
            engine.pause();
        }
        // The engine says so a moment later: until then it is not something new that plays.
        self.youtube_cards.borrow_mut().others = true;
    }

    /// Something of the app's own is about to play: the video pauses. A player that is not there yet closes, and so does
    /// any other provider's, which takes no commands.
    pub(in crate::ui) fn provider_player_quiet(&mut self) {
        // What plays next is known here already.
        self.youtube_cards.borrow_mut().others = true;
        if !self.youtube_pause() {
            self.provider_player_close();
        }
    }

    /// Pauses the video. False when there is no player to take the command.
    pub(in crate::ui) fn youtube_pause(&mut self) -> bool {
        let ready = {
            let mut cards = self.youtube_cards.borrow_mut();
            let Some(session) = cards.session().filter(|session| session.ready()) else {
                return false;
            };
            if session.playing() {
                session.set_playing(false);
            }
            true
        };
        self.youtube_send(Instant::now());
        ready
    }

    fn others_play(&self) -> bool {
        crate::sounds::voice_player().status().playing || self.video_hub.borrow().any_playing()
    }

    fn watch_youtube(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.youtube_cards.borrow_mut().watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let Ok(goes_on) = this.update(cx, |this, cx| {
                    let goes_on = this.youtube_tick(Instant::now(), cx);
                    this.youtube_cards.borrow_mut().watching = goes_on;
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

    /// One step of the watch; false when no card plays any more.
    pub(super) fn youtube_tick(&mut self, now: Instant, cx: &mut Context<Self>) -> bool {
        if self.youtube_cards.borrow().playing.is_none() {
            return false;
        }
        let events = self.provider_player_events();
        self.youtube_heard(events, now);
        let pressed = {
            let cards = self.youtube_cards.borrow();
            cards.leave_full || !cards.keys.is_empty()
        };
        if pressed {
            // A key waits for a frame (`Root::youtube_frame`), and nothing else asks for one while the video is paused.
            cx.notify();
        }
        let others = self.others_play();
        if self.youtube_cards.borrow_mut().turn(others) {
            self.youtube_quiet_others();
        }
        self.youtube_send(now);
        // The pictures of the video came while the pointer is on the line, or an advertisement did.
        let peeks = self.youtube_cards.borrow().peek.share.is_some();
        if peeks {
            self.youtube_show_peek(cx);
        }
        let mut cards = self.youtube_cards.borrow_mut();
        let Some(playing) = &cards.playing else {
            return false;
        };
        let end = playing.session.end(now);
        let look = playing.session.look(now);
        if let Some(length) = playing.session.length()
            && !playing.video.playlist()
        {
            let id = playing.video.id.clone();
            cards.lengths.insert(id, length as u64);
        }
        let changed = cards.shown.as_ref() != Some(&look);
        cards.shown = Some(look);
        let offers = cards.session().is_some_and(Session::take_offers);
        // The menu shows what the player offers now.
        if (changed || offers) && cards.menu.is_some() {
            cx.notify();
        }
        drop(cards);
        match end {
            Some(end) => {
                self.youtube_ended(end, cx);
                false
            }
            None => {
                if changed {
                    self.wake_youtube(cx);
                }
                true
            }
        }
    }

    /// The messages of the player reach the session of the card.
    pub(super) fn youtube_heard(&mut self, events: Vec<HostEvent>, now: Instant) {
        let mut cards = self.youtube_cards.borrow_mut();
        for event in events {
            match event {
                HostEvent::Message { origin, data } => {
                    let Some((site, report)) = youtube_player::site(&origin)
                        .and_then(|site| Some((site, youtube_player::report(site, &data)?)))
                    else {
                        continue;
                    };
                    #[cfg(feature = "capture")]
                    cards.note(&report);
                    match report {
                        youtube_player::Report::Key(key) => cards.keys.push(key),
                        report => {
                            if let Some(session) = cards.session() {
                                session.hear(site, report, now);
                            }
                        }
                    }
                }
                HostEvent::Escape => cards.leave_full = cards.full.is_some(),
                HostEvent::Failed(error) => {
                    tracing::warn!("youtube card: the player could not open: {error}");
                    if let Some(session) = cards.session() {
                        session.hear(ORIGINS[0], youtube_player::Report::Error(0), now);
                    }
                }
                HostEvent::Ready
                | HostEvent::Loaded
                | HostEvent::Shortcut(_)
                | HostEvent::History { .. } => {}
            }
        }
    }

    /// Sends what the row asked of the player, and the app's volume when it changed.
    pub(super) fn youtube_send(&mut self, now: Instant) {
        let (commands, site) = {
            let mut cards = self.youtube_cards.borrow_mut();
            let Some(session) = cards.session() else {
                return;
            };
            let commands = session.commands(voice_message::stored_volume(), now);
            let site = session.site();
            #[cfg(feature = "capture")]
            for command in &commands {
                cards.sent(command);
            }
            (commands, site)
        };
        for command in commands {
            let message = command.message();
            for origin in ORIGINS {
                // Until the player answered, it can be on either of its sites.
                if site.is_none_or(|site| site == origin) {
                    self.provider_player_post(&message, origin);
                }
            }
        }
    }

    /// The player's web view did not open: the card offers the way to YouTube instead.
    pub(in crate::ui) fn youtube_unopened(&mut self) {
        let mut cards = self.youtube_cards.borrow_mut();
        if let Some(playing) = &cards.playing {
            let key = playing.key.clone();
            cards.refused.insert(key);
        }
    }

    /// The video is over, or cannot play here: the player closes and the poster comes back.
    fn youtube_ended(&mut self, end: End, cx: &mut Context<Self>) {
        let Some(key) = self
            .youtube_cards
            .borrow()
            .playing
            .as_ref()
            .map(|playing| playing.key.clone())
        else {
            return;
        };
        self.wake_youtube(cx);
        self.provider_player_close();
        let mut cards = self.youtube_cards.borrow_mut();
        match end {
            End::Over => {
                cards.over.insert(key);
            }
            End::Refused(error) => {
                tracing::info!("youtube card: refused with {error}");
                cards.refused.insert(key);
            }
        }
        drop(cards);
        cx.notify();
    }

    /// The pointer is at `share` of the line, or left it. The page is told at once, and while the pointer goes on moving
    /// it is told where it is now and not every place on the way.
    pub(super) fn youtube_peek(&mut self, share: Option<f64>, cx: &mut Context<Self>) {
        {
            let mut cards = self.youtube_cards.borrow_mut();
            if cards.peek.share == share {
                return;
            }
            cards.peek.share = share;
            if std::mem::replace(&mut cards.peek.rests, true) {
                return;
            }
        }
        self.youtube_show_peek(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PEEK).await;
                let Ok(told) = this.update(cx, |this, cx| {
                    let told = this.youtube_show_peek(cx);
                    this.youtube_cards.borrow_mut().peek.rests = told;
                    told
                }) else {
                    return;
                };
                if !told {
                    return;
                }
            }
        })
        .detach();
    }

    /// Tells the player's page what to draw for the place of the pointer; false when it was told that already. Nothing
    /// shows where the line is not: over an advertisement, or in a live stream.
    pub(super) fn youtube_show_peek(&mut self, cx: &mut Context<Self>) -> bool {
        let (script, font) = {
            let mut cards = self.youtube_cards.borrow_mut();
            let over = Over {
                width: f32::from(cards.line.size.width),
                full: cards.full.is_some(),
                scale: cards.scale.max(1.),
                radius: theme_radii().sm_or(8.),
                tint: cards.playing.as_ref().map_or([0; 3], |playing| playing.tint),
            };
            let share = cards.peek.share;
            let bubble = share.and_then(|share| cards.session()?.peek(share, over));
            let told = bubble.map(|bubble| bubble.to_string()).unwrap_or_default();
            if told == cards.peek.told {
                return false;
            }
            #[cfg(feature = "capture")]
            cards.peeked(&told);
            let shown = if told.is_empty() { "null" } else { &told };
            let script = format!("window.peek&&peek({shown})");
            cards.peek.told = told;
            (script, !std::mem::replace(&mut cards.peek.font, true))
        };
        self.provider_player_run(&script);
        if font {
            self.youtube_send_font(cx);
        }
        true
    }

    /// Gives the player's page the app's font, for the words of the bubble.
    fn youtube_send_font(&self, cx: &mut Context<Self>) {
        let read = cx.background_executor().spawn(async {
            use base64::Engine as _;
            let face = crate::fonts::cached_medium()?;
            Some(base64::engine::general_purpose::STANDARD.encode(face))
        });
        cx.spawn(async move |this, cx| {
            if let Some(face) = read.await {
                let _ = this.update(cx, |this, _| {
                    this.provider_player_run(&format!("window.peekFont&&peekFont(\"{face}\")"));
                });
            }
        })
        .detach();
    }

    /// One of the row's controls was used: `act` tells the player, now, and the row shows it.
    pub(super) fn youtube_do(&mut self, act: impl FnOnce(&mut Session, Instant), cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some(session) = self.youtube_cards.borrow_mut().session() {
            act(session, now);
        }
        self.youtube_send(now);
        self.wake_youtube(cx);
    }

    pub(super) fn youtube_toggle(&mut self, cx: &mut Context<Self>) {
        self.youtube_do(|session, _| session.set_playing(!session.playing()), cx);
    }

    /// Puts the video over the whole window, and the window over the whole monitor, or back into its card. The player
    /// stays the one it is: its window only moves to the other box.
    pub(super) fn youtube_full_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.youtube_full_leave(window, cx) {
            return;
        }
        let takes_window = !crate::storage::is_capture_run() && !window.is_fullscreen();
        {
            let mut cards = self.youtube_cards.borrow_mut();
            if cards.playing.is_none() {
                return;
            }
            cards.menu = None;
            cards.full = Some(Full {
                window: takes_window,
            });
        }
        // The tooltip of the button in the chat lies where the video is now.
        self.cut_tips();
        self.youtube_peek(None, cx);
        if takes_window {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    /// Back into the card. False when no video is full screen.
    pub(in crate::ui) fn youtube_full_leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let full = {
            let mut cards = self.youtube_cards.borrow_mut();
            cards.leave_full = false;
            if cards.full.is_some() {
                cards.menu = None;
            }
            cards.full.take()
        };
        let Some(full) = full else {
            return false;
        };
        self.youtube_peek(None, cx);
        if full.window && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
        true
    }

    /// Called every frame: a full screen whose video ended, or that Escape was pressed in, ends outside the frame, and
    /// the keys pressed in the player's page do what they do there.
    pub(in crate::ui) fn youtube_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (leaves, keys) = {
            let mut cards = self.youtube_cards.borrow_mut();
            (
                std::mem::take(&mut cards.leave_full),
                std::mem::take(&mut cards.keys),
            )
        };
        if !leaves && keys.is_empty() {
            return;
        }
        cx.on_next_frame(window, move |this, window, cx| {
            if leaves {
                this.youtube_full_leave(window, cx);
            }
            for key in keys {
                this.youtube_press(key, window, cx);
            }
        });
        regions::wake_main(cx);
    }

    /// The keys of a video that is full screen, those of the app's own videos and YouTube's. A card in the chat has them
    /// only while the keyboard is in the player's page ([`Root::youtube_frame`]): everywhere else in the app a letter
    /// goes to the message box.
    pub(in crate::ui) fn youtube_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = keystroke.modifiers;
        if self.youtube_cards.borrow().full.is_none()
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
        {
            return false;
        }
        match keystroke.key.as_str() {
            // An open menu closes before the full screen does.
            "escape" if self.youtube_menu_open() => {
                self.youtube_menu_close();
                cx.notify();
            }
            "escape" | "f" => {
                self.youtube_full_leave(window, cx);
            }
            // Enter and Space press the control the keyboard is on, the arrows move in an open menu.
            _ if self.youtube_menu_open() => return false,
            "space" if self.keyboard_mode() => return false,
            key => {
                // Which key makes these two depends on the keyboard's layout.
                let typed = keystroke.key_char.as_deref();
                let key = typed.filter(|typed| matches!(*typed, "<" | ">")).unwrap_or(key);
                return self.youtube_press(key, window, cx);
            }
        }
        true
    }

    /// Does what `key` does to the video. False when it does nothing.
    pub(super) fn youtube_press(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "space" | "k" => self.youtube_toggle(cx),
            "f" => self.youtube_full_toggle(window, cx),
            "m" => {
                self.voice_hub.borrow_mut().toggle_mute();
                self.youtube_do(|_, _| {}, cx);
            }
            "left" => self.youtube_step(-5., cx),
            "right" => self.youtube_step(5., cx),
            "j" => self.youtube_step(-10., cx),
            "l" => self.youtube_step(10., cx),
            "up" => self.youtube_step_volume(1., cx),
            "down" => self.youtube_step_volume(-1., cx),
            "c" => self.youtube_do(|session, _| session.toggle_captions(), cx),
            "<" => self.youtube_do(|session, _| session.step_rate(false), cx),
            ">" => self.youtube_do(|session, _| session.step_rate(true), cx),
            digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                let share = f64::from(digit.as_bytes()[0] - b'0') / 10.;
                self.youtube_do(
                    |session, now| {
                        if let Some(length) = session.length() {
                            session.seek(share * length, now);
                        }
                    },
                    cx,
                );
            }
            _ => return false,
        }
        true
    }

    /// Moves the video by `by` seconds.
    pub(super) fn youtube_step(&mut self, by: f64, cx: &mut Context<Self>) {
        self.youtube_do(
            |session, now| session.seek(session.position(now) + by, now),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(address: &str) -> Vec<(String, String)> {
        reqwest::Url::parse(address)
            .expect("an address")
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    const FRAMED_AT: &str = "https://media.discordapp.com";

    #[test]
    fn the_players_address_turns_its_controls_off_and_its_messages_on() {
        let address = address("https://youtu.be/dQw4w9WgXcQ?t=1m5s", FRAMED_AT, false);
        assert!(address.starts_with("https://www.youtube.com/embed/dQw4w9WgXcQ?"));
        let pairs = pairs(&address);
        for (key, value) in [
            ("start", "65"),
            ("autoplay", "1"),
            ("auto_play", "1"),
            ("pageType", "2"),
            ("controls", "0"),
            ("enablejsapi", "1"),
            ("origin", FRAMED_AT),
            ("rel", "0"),
            ("fs", "0"),
            ("iv_load_policy", "3"),
            ("playsinline", "1"),
        ] {
            let found: Vec<_> = pairs.iter().filter(|(k, _)| k == key).collect();
            assert_eq!(found, [&(key.to_owned(), value.to_owned())], "{key}");
        }
        // Nothing the link says turns them back.
        let address = super::address(
            "https://www.youtube.com/embed/dQw4w9WgXcQ?controls=1&mute=0&enablejsapi=0",
            FRAMED_AT,
            false,
        );
        assert!(address.contains("controls=0") && !address.contains("controls=1"));
        assert!(address.contains("enablejsapi=1") && !address.contains("mute=0"));
    }

    #[test]
    fn a_player_of_a_test_or_capture_run_starts_muted() {
        const { assert!(SILENT) };
        assert!(address("https://youtu.be/dQw4w9WgXcQ", FRAMED_AT, false).contains("mute=1"));
        assert!(address("https://example.com/video", FRAMED_AT, true).contains("mute=1"));
    }
}
