//! Game-specific Go Live: module 483364's panel button and 742527's confirmation/channel selector.
use super::{Root, color, editor_style, go_live, icon};
use crate::editor::{Editor, EditorEvent};
use crate::parity::Parity;
use dc_media::screen::{Source, SourceId};
use dc_state::{ChannelKind, Id, permissions};
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, ObjectFit, RenderImage,
    Subscription, Window, div, img, prelude::*, px,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// The keybind can start a stream without a picker only for the same
/// foreground game window in the same voice session. Enumeration is async.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShareGame {
    guild: Id,
    channel: Id,
    session: String,
    application: Id,
    pid: u32,
    window: u64,
    started_at: Option<u64>,
}

fn detected_game(game: &dc_state::running_games::Game, foreground: u32) -> Option<Id> {
    if foreground == 0
        || game.pid != Some(foreground)
        || game.hidden
        || game.is_launcher
        || game.add
    {
        return None;
    }
    game.id.as_ref()?.parse().ok().filter(|id| *id != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GameShortcut {
    Cancel,
    Picker,
    Start,
}

/// Who asks for the share of the running game.
enum Asked {
    /// The panel's button: the dialog shows the game and waits for its Go Live button.
    Panel,
    /// The keybind: it starts at once, for this game only.
    Keybind(ShareGame),
    /// The overlay over the game: it starts at once in the call the click was made in.
    Overlay { guild: Id, channel: Id },
}

impl ShareGame {
    fn resolve(&self, current: Option<&Self>, source: Option<SourceId>) -> GameShortcut {
        if current != Some(self) {
            GameShortcut::Cancel
        } else if source == Some(SourceId::Window(self.window)) {
            GameShortcut::Start
        } else {
            GameShortcut::Picker
        }
    }
}

#[cfg(all(windows, not(feature = "capture")))]
fn foreground_game_window() -> Option<(u32, u64)> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: both functions query a borrowed window handle. The output pointer
    // is valid for the duration of GetWindowThreadProcessId.
    unsafe {
        let window = GetForegroundWindow();
        if window.0.is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (pid != 0).then_some((pid, window.0 as usize as u64))
    }
}

#[cfg(any(not(windows), feature = "capture"))]
fn foreground_game_window() -> Option<(u32, u64)> {
    None
}

pub(super) struct GameShare {
    pub name: String,
    pub application_id: Option<String>,
    pub choose_channel: bool,
    pub source: Option<Source>,
    pub director: Option<dc_state::running_games::StreamDirector>,
    pub preview: Option<Arc<RenderImage>>,
    pub pending_channel: Option<(Id, Id)>,
    join_attempt: u64,
    pub(super) search: Entity<Editor>,
    query: String,
    _events: Subscription,
}

/// Resolves which running game process and window handle a quick game share (`open_game_share` / keybind)
/// should target, preferring the real game over a launcher in the same process tree or application group
/// (`StreamDirector`, module 596339).
#[cfg(any(test, not(feature = "capture")))]
pub(super) fn resolve_game_share_target(
    running: &[dc_state::running_games::Game],
    requested_pid: u32,
    mut resolve_window: impl FnMut(u32) -> Option<u64>,
) -> Option<(u32, u64, String, Option<dc_state::running_games::StreamDirector>)> {
    use dc_state::running_games::{StreamApp, StreamDirector, should_follow_game};
    let apps: Vec<StreamApp> = running
        .iter()
        .filter_map(|game| {
            let pid = game.pid?;
            StreamApp::from_game(game, resolve_window(pid))
        })
        .collect();
    if let Some((director, target)) = StreamDirector::begin(&apps, requested_pid)
        && let Some(window) = target.window_handle
    {
        let follow = should_follow_game(target.application_id.as_deref()).then_some(director);
        return Some((target.pid, window, target.name, follow));
    }
    let fallback_window = apps
        .iter()
        .find(|app| app.pid == requested_pid)
        .and_then(|app| app.window_handle)
        .or_else(|| resolve_window(requested_pid))?;
    let fallback_name = running
        .iter()
        .find(|game| game.pid == Some(requested_pid))
        .and_then(|game| game.name.clone())
        .unwrap_or_default();
    Some((requested_pid, fallback_window, fallback_name, None))
}

#[cfg(not(feature = "capture"))]
fn game_source(
    running: &[dc_state::running_games::Game],
    pid: u32,
    name: String,
) -> Option<(
    Source,
    Option<dc_media::Picture>,
    Option<dc_state::running_games::StreamDirector>,
)> {
    let (_target_pid, window, target_name, director) =
        resolve_game_share_target(running, pid, dc_detect::main_window)?;
    let display_name = if target_name.is_empty() {
        name
    } else {
        target_name
    };
    let source = dc_media::screen::sources()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|source| source.id == SourceId::Window(window))
        })
        .or_else(|| dc_media::screen::window_source_fallback(window, &display_name))?;
    let preview = dc_media::screen::thumbnail(&source.id, 960, 540).ok();
    Some((
        Source {
            name: display_name,
            ..source
        },
        preview,
        director,
    ))
}

#[cfg(feature = "capture")]
fn game_source(
    _running: &[dc_state::running_games::Game],
    _pid: u32,
    name: String,
) -> Option<(
    Source,
    Option<dc_media::Picture>,
    Option<dc_state::running_games::StreamDirector>,
)> {
    let (width, height) = (960, 540);
    let mut bytes = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..height {
        for x in 0..width {
            bytes.extend_from_slice(match x / 320 {
                0 => &[192, 64, 64, 255],
                1 => &[64, 192, 64, 255],
                _ => &[64, 64, 192, 255],
            });
        }
    }
    Some((
        Source {
            id: SourceId::Window(1),
            name,
            width: 1280,
            height: 720,
            refresh_hz: 60,
            icon: None,
        },
        dc_media::Picture::rgba(width, height, bytes),
        None,
    ))
}

impl Root {
    fn game_stream_destination(&self, guild: Id, channel: Id, require_connect: bool) -> bool {
        if guild == 0 {
            return self
                .stores
                .private_channels
                .iter()
                .any(|known| known.id == channel);
        }
        let Some(guild) = self.stores.guild(guild) else {
            return false;
        };
        let Some(channel) = guild.channels.iter().find(|known| known.id == channel) else {
            return false;
        };
        let Some(me) = self.stores.me() else {
            return false;
        };
        permissions::can_stream_in_channel(
            guild,
            channel,
            me,
            self.stores.afk_channels.get(&guild.id).copied(),
            require_connect,
        )
    }

    pub(super) fn game_stream_allowed(&self) -> bool {
        self.call
            .as_ref()
            .is_none_or(|call| self.game_stream_destination(call.guild, call.channel, false))
    }

    fn current_share_game(&self) -> Option<ShareGame> {
        let call = self.call.as_ref().filter(|call| call.connected)?;
        let game = self.panel_running_game()?;
        let (pid, window) = foreground_game_window()?;
        Some(ShareGame {
            guild: call.guild,
            channel: call.channel,
            session: self.stream_identity()?.1,
            application: detected_game(&game, pid)?,
            window,
            pid,
            started_at: game.start,
        })
    }

    /// Module 596339, TOGGLE_GO_LIVE_STREAMING. Source enumeration runs
    /// asynchronously. A new voice session or foreground game cancels it.
    pub(super) fn go_live_from_keybind(&mut self, cx: &mut Context<Self>) {
        if let Some(game) = self.current_share_game() {
            self.prepare_game_share(None, Asked::Keybind(game), cx);
        } else {
            self.open_go_live_from_keybind(cx);
        }
    }

    /// The overlay's Go Live (`tx.H`, module 46282): the running game starts to stream; without one that can be
    /// shared, the Go Live window opens over the game.
    pub(super) fn go_live_from_overlay(&mut self, cx: &mut Context<Self>) {
        let call = self
            .call
            .as_ref()
            .filter(|call| call.connected)
            .map(|call| (call.guild, call.channel));
        let game = self.panel_running_game().is_some_and(|game| game.pid.is_some());
        match call {
            Some((guild, channel)) if game && self.game_stream_allowed() => {
                self.overlay_show_modals(false);
                self.prepare_game_share(None, Asked::Overlay { guild, channel }, cx);
            }
            _ => self.open_go_live_in_overlay(cx),
        }
    }

    fn open_go_live_in_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay_show_modals(true);
        self.open_go_live(cx);
    }

    fn open_go_live_from_keybind(&mut self, cx: &mut Context<Self>) {
        self.open_go_live(cx);
        if self.go_live.is_some() && !crate::storage::is_capture_run() {
            let _ = self
                .updates
                .send(crate::net::Update::Tray(crate::tray::Action::Show));
        }
    }

    /// `TOGGLE_SCREENSHARE` of a companion program (module 596339): our stream ends; without one, the game in front
    /// starts to stream or the Go Live window asks what to share. A `pid` that is not that game's opens the window.
    pub(super) fn toggle_screen_share_of(&mut self, pid: Option<u64>, cx: &mut Context<Self>) {
        let another = pid.is_some_and(|pid| {
            self.current_share_game()
                .is_none_or(|game| u64::from(game.pid) != pid)
        });
        if another
            && self.go_live.is_none()
            && !self.own_stream_active()
            && self.call.as_ref().is_some_and(|call| call.connected)
            && self.game_stream_allowed()
        {
            self.open_go_live_from_keybind(cx);
        } else {
            self.toggle_screen_share_keybind(cx);
        }
    }

    pub(super) fn open_game_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_game_share(Some(window), Asked::Panel, cx);
    }

    fn prepare_game_share(
        &mut self,
        window: Option<&mut Window>,
        asked: Asked,
        cx: &mut Context<Self>,
    ) {
        let Some(game) = self.panel_running_game() else {
            return;
        };
        let Some(pid) = game.pid else {
            return;
        };
        if !self.game_stream_allowed() {
            return;
        }
        let choose_channel = self.call.is_none();
        let search = cx.new(|cx| {
            let mut editor = Editor::search(editor_style(), cx);
            editor.set_keeps_text(true);
            editor.set_placeholder_message(dc_intl::t!("3jvv+6"));
            editor
        });
        let events = cx.subscribe(&search, |root, editor, event: &EditorEvent, cx| {
            match event {
                EditorEvent::Edited => {
                    if let Some(game) = root.go_live.as_mut().and_then(|state| state.game.as_mut())
                    {
                        game.query = editor.read(cx).text().to_owned();
                    }
                }
                EditorEvent::Cancel => root.close_go_live(cx),
                EditorEvent::Submit(_) => {
                    if let Some((guild, channel)) = root.game_share_channels().first().copied() {
                        root.game_share_choose_channel(guild, channel, cx);
                    }
                }
            }
            cx.notify();
        });
        if choose_channel && let Some(window) = window {
            window.focus(&search.read(cx).focus_handle(cx), cx);
        }
        self.go_live_generation += 1;
        let generation = self.go_live_generation;
        let mut state = go_live::State::new(generation, self.stream_account());
        let name = game.name.unwrap_or_else(|| dc_intl::tr("Unknown").into());
        let running = self.detect.store.running_games().to_vec();
        state.game = Some(GameShare {
            name: name.clone(),
            application_id: game.id,
            choose_channel,
            source: None,
            director: None,
            preview: None,
            pending_channel: None,
            join_attempt: 0,
            search,
            query: String::new(),
            _events: events,
        });
        self.go_live = Some(state);
        cx.spawn(async move |root, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { game_source(&running, pid, name) })
                .await;
            let _ = root.update(cx, |root, cx| {
                if root
                    .go_live
                    .as_ref()
                    .is_none_or(|state| state.generation != generation)
                {
                    return;
                }
                if let Asked::Overlay { guild, channel } = asked
                    && (root.own_stream_active()
                        || !root.game_stream_allowed()
                        || root.call.as_ref().is_none_or(|call| {
                            !call.connected || (call.guild, call.channel) != (guild, channel)
                        }))
                {
                    root.close_go_live(cx);
                    return;
                }
                if let Asked::Keybind(expected) = &asked {
                    let current = root
                        .current_share_game()
                        .filter(|_| root.game_stream_allowed() && !root.own_stream_active());
                    match expected.resolve(current.as_ref(), result.as_ref().map(|(src, _, _)| src.id))
                    {
                        GameShortcut::Start => {}
                        GameShortcut::Cancel => {
                            root.close_go_live(cx);
                            return;
                        }
                        GameShortcut::Picker => {
                            root.close_go_live(cx);
                            root.open_go_live_from_keybind(cx);
                            return;
                        }
                    }
                }
                let Some(state) = root.go_live.as_mut() else {
                    return;
                };
                state.fetching = false;
                if let Some((source, preview, director)) = result {
                    let game = state.game.as_mut().unwrap();
                    game.source = Some(source);
                    game.director = director;
                    match &asked {
                        Asked::Keybind(expected) => {
                            game.pending_channel = Some((expected.guild, expected.channel));
                        }
                        Asked::Overlay { guild, channel } => {
                            game.pending_channel = Some((*guild, *channel));
                        }
                        Asked::Panel => {
                            game.preview =
                                preview.as_ref().and_then(super::video_tiles::render_image);
                        }
                    }
                }
                root.game_share_pending(cx);
                if !matches!(asked, Asked::Panel)
                    && root
                        .go_live
                        .as_ref()
                        .is_some_and(|state| state.generation == generation)
                {
                    // An unavailable source or preset must not arm a later auto-start.
                    root.close_go_live(cx);
                    if matches!(asked, Asked::Overlay { .. }) {
                        root.open_go_live_in_overlay(cx);
                    } else {
                        root.open_go_live_from_keybind(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn game_share_channels(&self) -> Vec<(Id, Id)> {
        let Some(game) = self.go_live.as_ref().and_then(|state| state.game.as_ref()) else {
            return Vec::new();
        };
        if !game.query.trim().is_empty() {
            return self
                .compute_switcher_rows(&format!("!{}", game.query))
                .into_iter()
                .filter_map(|row| {
                    if let super::quickswitcher::SwitcherRow::Result {
                        destination: super::quickswitcher::Destination::VoiceChannel { guild, id },
                        ..
                    } = row
                    {
                        self.game_stream_destination(guild, id, true)
                            .then_some((guild, id))
                    } else {
                        None
                    }
                })
                .collect();
        }
        let (_, frequent) = self.switcher_frecency();
        let recent: Vec<Id> = self
            .channel_history
            .iter()
            .chain(frequent.iter())
            .copied()
            .collect();
        let ranked: HashSet<Id> = recent.iter().copied().collect();
        let mut candidates = self
            .current_guild()
            .map(|guild| {
                let mut channels: Vec<_> = guild
                    .channels
                    .iter()
                    .filter(|channel| self.game_stream_destination(guild.id, channel.id, true))
                    .map(|channel| (guild.id, channel.id))
                    .collect();
                channels.sort_by_key(|(_, id)| !ranked.contains(id));
                channels
            })
            .unwrap_or_default();
        let mut seen: HashSet<Id> = candidates.iter().map(|(_, id)| *id).collect();
        for id in recent {
            if seen.contains(&id) {
                continue;
            }
            if let Some(guild) = self.stores.guilds.iter().find(|guild| {
                guild
                    .channels
                    .iter()
                    .any(|channel| channel.id == id && channel.kind == ChannelKind::Voice)
            }) && self.game_stream_destination(guild.id, id, true)
            {
                seen.insert(id);
                candidates.push((guild.id, id));
            }
        }
        candidates
    }

    fn game_share_choose_channel(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        if !self.game_stream_destination(guild, channel, true) {
            return;
        }
        self.game_share_wait(guild, channel, cx);
        self.request_join_voice(guild, channel, cx);
        self.game_share_pending(cx);
    }

    fn game_share_wait(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        let Some(state) = self.go_live.as_mut() else {
            return;
        };
        let Some(game) = state.game.as_mut() else {
            return;
        };
        game.pending_channel = Some((guild, channel));
        game.join_attempt += 1;
        let attempt = game.join_attempt;
        let generation = state.generation;
        // Module 90804 resolves a failed join after ten seconds, leaving the chooser open.
        cx.spawn(async move |root, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            let _ = root.update(cx, |root, cx| {
                if let Some(game) = root
                    .go_live
                    .as_mut()
                    .filter(|state| state.generation == generation)
                    .and_then(|state| state.game.as_mut())
                    && game.pending_channel == Some((guild, channel))
                    && game.join_attempt == attempt
                {
                    game.pending_channel = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn game_share_start(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = &self.call {
            self.game_share_wait(call.guild, call.channel, cx);
            self.game_share_pending(cx);
        }
    }

    pub(super) fn game_share_pending(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.go_live.as_ref() else {
            return;
        };
        let Some(game) = state.game.as_ref() else {
            return;
        };
        let Some((guild, channel)) = game.pending_channel else {
            return;
        };
        if !self
            .call
            .as_ref()
            .is_some_and(|call| call.connected && call.guild == guild && call.channel == channel)
            || self.stream_identity().is_none()
            || !self.game_stream_destination(guild, channel, false)
        {
            return;
        }
        let Some(source) = game.source.clone() else {
            return;
        };
        let prefs = state.prefs;
        let (preset, resolution, fps) = prefs.start_choice(self.stream_account());
        let Some((settings, resolution_used, fps_used)) =
            go_live::settings_for(&source, resolution, fps, prefs.sound)
        else {
            return;
        };
        go_live::Prefs {
            preset,
            resolution,
            fps,
            ..prefs
        }
        .save();
        let picture = source
            .icon
            .as_ref()
            .and_then(super::video_tiles::render_image);
        let started = super::voice_video::Started {
            #[cfg(target_os = "linux")]
            _pick: None,
            name: game.name.clone(),
            source: super::voice_video::StartedSource::from_screen(&source),
            quality: (resolution_used, fps_used),
            icon: picture,
        };
        let director = game.director.clone();
        self.close_go_live(cx);
        self.video.stream_director = director;
        self.stream_restart(
            dc_voice::StreamSource::Screen(settings),
            started,
            self.vv.focus.tile,
            cx,
        );
    }

    pub(super) fn game_share_body(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let game = self.go_live.as_ref()?.game.as_ref()?;
        if !game.choose_channel {
            return Some(
                div()
                    .parity("golive-game-preview")
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(game.preview.clone(), |element, preview| {
                        element.child(
                            img(preview)
                                .w_full()
                                .aspect_ratio(16. / 9.)
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .when(game.preview.is_none(), |element| {
                        element.child(super::login::wandering_cubes())
                    })
                    .into_any_element(),
            );
        }
        let focused = game.search.read(cx).focus_handle(cx).is_focused(window);
        let search = div()
            .id("golive-game-search")
            .parity_with_border("golive-game-search", if focused { 2. } else { 1. })
            .h(px(40.))
            .flex_none()
            .rounded(px(8.))
            .border(px(if focused { 2. } else { 1. }))
            .border_color(color(if focused {
                "--input-border-active"
            } else {
                "--input-border-default"
            }))
            .bg(color("--input-background-default"))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(icon("picker_search", 16., "--input-text-default"))
            .child(div().flex_1().min_w(px(0.)).child(game.search.clone()))
            .when(!game.query.is_empty(), |element| {
                element.child(
                    div()
                        .id("golive-game-search-clear")
                        .cursor_pointer()
                        .size(px(30.))
                        .mr(px(-7.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("discover_clear", 16., "--text-muted"))
                        .on_click(cx.listener(|root, _, window, cx| {
                            if let Some(game) =
                                root.go_live.as_mut().and_then(|state| state.game.as_mut())
                            {
                                game.query.clear();
                                game.search.update(cx, |editor, cx| {
                                    editor.set_text("");
                                    cx.notify();
                                });
                                window.focus(&game.search.read(cx).focus_handle(cx), cx);
                            }
                            cx.notify();
                        })),
                )
            });
        let channels = self.game_share_channels();
        let first_channel = channels.first().copied();
        let body = if channels.is_empty() {
            div().flex_1().flex().flex_col().items_center().justify_center()
                .child(div().mb(px(16.)).child(icon("picker_search", 24., "--text-muted")))
                .child(div().mb(px(8.)).text_size(px(20.)).line_height(px(24.)).font_weight(FontWeight(600.))
                    .text_color(color("--text-strong")).child(dc_intl::tr("There are no voice channels available")))
                .child(div().text_size(px(14.)).line_height(px(18.)).text_color(color("--text-muted"))
                    .child(dc_intl::tr("Try entering a different keyword to find a voice channel to stream in.")))
                .into_any_element()
        } else {
            div()
                .id("golive-game-channels")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .pr(px(8.))
                .child(
                    div()
                        .h(px(16.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::tr("Recent Channels")),
                )
                .children(channels.into_iter().filter_map(|(guild_id, channel_id)| {
                    let guild = self.stores.guild(guild_id)?;
                    let channel = guild
                        .channels
                        .iter()
                        .find(|channel| channel.id == channel_id)?;
                    let picture = self.images.get(&format!("guild:{guild_id}")).cloned();
                    let emblem = div()
                        .size(px(40.))
                        .rounded(px(12.))
                        .flex_none()
                        .overflow_hidden()
                        .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(picture.clone(), |element, picture| {
                            element.child(img(picture).size_full().rounded(px(12.)))
                        })
                        .when(picture.is_none(), |element| element.child(crate::emoji_font::name(guild.acronym())));
                    let row = div()
                        .id(gpui::SharedString::from(format!(
                            "golive-game-channel-{channel_id}"
                        )))
                        .when(first_channel == Some((guild_id, channel_id)), |row| {
                            row.parity("golive-game-first-channel")
                        })
                        .h(px(56.))
                        .px(px(8.))
                        .py(px(8.))
                        .rounded(px(12.))
                        .cursor_pointer()
                        .hover(|style| style.bg(color("--background-mod-strong")))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(emblem)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(16.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--interactive-text-default"))
                                        .child(icon(
                                            "voice_channel",
                                            16.,
                                            "--interactive-text-default",
                                        ))
                                        .child(div().min_w_0().child(crate::emoji_font::name(channel.name.clone()))),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(color("--text-muted"))
                                        .child(crate::emoji_font::name(guild.name.clone())),
                                ),
                        )
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.game_share_choose_channel(guild_id, channel_id, cx)
                        }));
                    let handle = self.stop(&format!("golive-game-channel-{channel_id}"), cx);
                    Some(
                        super::keyboard::focusable(row, &handle, true, self.keyboard_mode())
                            .into_any_element(),
                    )
                }))
                .into_any_element()
        };
        Some(
            div()
                .parity("golive-game-channel-selector")
                .size_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(search)
                .child(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{GameShortcut, ShareGame, SourceId, detected_game};
    use dc_state::running_games::Game;

    #[test]
    fn a_shortcut_may_only_start_a_recognized_foreground_game() {
        let game = Game {
            pid: Some(71),
            id: Some("105".to_owned()),
            ..Game::default()
        };
        assert_eq!(detected_game(&game, 71), Some(105));
        assert_eq!(detected_game(&game, 0), None);
        assert_eq!(detected_game(&game, 73), None);
        for other in [
            Game {
                is_launcher: true,
                ..game.clone()
            },
            Game {
                hidden: true,
                ..game.clone()
            },
            Game {
                add: true,
                ..game.clone()
            },
            Game {
                id: None,
                ..game.clone()
            },
            Game {
                id: Some("0".into()),
                ..game.clone()
            },
            Game { pid: None, ..game },
        ] {
            assert_eq!(detected_game(&other, 71), None);
        }
    }

    #[test]
    fn a_delayed_window_lookup_cannot_share_a_different_source_or_call() {
        let original = ShareGame {
            guild: 10,
            channel: 20,
            session: "call".into(),
            application: 30,
            pid: 40,
            window: 50,
            started_at: Some(60),
        };
        let window = Some(SourceId::Window(original.window));
        assert_eq!(
            original.resolve(Some(&original), window),
            GameShortcut::Start
        );
        for source in [
            None,
            Some(SourceId::Window(51)),
            Some(SourceId::Display(50)),
        ] {
            assert_eq!(
                original.resolve(Some(&original), source),
                GameShortcut::Picker
            );
        }
        assert_eq!(original.resolve(None, window), GameShortcut::Cancel);
        for changed in [
            ShareGame {
                guild: 11,
                ..original.clone()
            },
            ShareGame {
                channel: 21,
                ..original.clone()
            },
            ShareGame {
                session: "new".into(),
                ..original.clone()
            },
            ShareGame {
                application: 31,
                ..original.clone()
            },
            ShareGame {
                pid: 41,
                ..original.clone()
            },
            ShareGame {
                window: 51,
                ..original.clone()
            },
            ShareGame {
                started_at: Some(61),
                ..original.clone()
            },
        ] {
            assert_eq!(
                original.resolve(Some(&changed), window),
                GameShortcut::Cancel
            );
        }
    }

    #[test]
    fn quick_game_share_prefers_real_game_window_over_launcher() {
        let launcher = Game {
            id: Some(dc_state::running_games::LEAGUE_OF_LEGENDS_APP_ID.to_owned()),
            name: Some("League of Legends".to_owned()),
            exe_path: "c:/riot games/league of legends/leagueclientux.exe".to_owned(),
            pid: Some(7892),
            pid_path: vec![500, 7892],
            is_launcher: true,
            ..Game::default()
        };
        let match_game = Game {
            id: Some(dc_state::running_games::LEAGUE_OF_LEGENDS_APP_ID.to_owned()),
            name: Some("League of Legends".to_owned()),
            exe_path: "c:/riot games/league of legends/game/league of legends.exe".to_owned(),
            pid: Some(6328),
            pid_path: vec![500, 6328],
            is_launcher: false,
            ..Game::default()
        };
        let windows = |pid| match pid {
            7892 => Some(0x30392),
            6328 => Some(0x220578),
            _ => None,
        };
        // Even if requested with the launcher's PID, resolves to the running match window and arms following.
        let (pid, hwnd, name, director) =
            super::resolve_game_share_target(&[launcher, match_game], 7892, windows)
                .expect("should resolve match window");
        assert_eq!(pid, 6328);
        assert_eq!(hwnd, 0x220578);
        assert_eq!(name, "League of Legends");
        assert_eq!(director.expect("should arm director").current().pid, 6328);
    }
}
