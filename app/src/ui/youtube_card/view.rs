//! How the YouTube card looks: the poster with the title over it, or the player with its line along the video's lower
//! edge and one row of controls under that. The full screen is the same row under a larger player.

use super::session::{Clock, Line, Look};
use super::menu::Page;
use super::{LINE, ROW, Video, WIDTH, card_key, poster_height};
use crate::parity::Parity;
use crate::ui::audio_menu::{slider_to_volume, volume_to_slider};
use crate::ui::keyboard::{hollow_ring, tab_stop};
use crate::ui::motion::{self, Css, Ease};
use crate::ui::provider_player::ANCHOR;
use crate::ui::spotify_card::{NEUTRAL, cover_tint, glyph, opaque, white};
use crate::ui::tooltip::{Side, Tip};
use crate::ui::voice_message::{fraction_of, stored_volume, tnum};
use crate::ui::{Root, color, theme_radii};
use dc_state::Id;
use gpui::{
    AnyElement, Context, DispatchPhase, Div, FontWeight, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Rgba, SharedString, Stateful, Window,
    canvas, div, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgba,
};
use std::time::Instant;

const FADE: Css = motion::css(200., Ease::EaseOut);
/// The quieter text: white at this opacity.
const QUIET: f32 = 0.72;
/// The seconds Left and Right move the video, and the share Up and Down move the volume slider.
const KEY_SEEK: f64 = 5.;
const KEY_VOLUME: f32 = 0.05;
/// How far under the video the line can be pressed.
const REACH: f32 = 10.;
const KNOB: f32 = 12.;
const BUTTON: f32 = 28.;
const GAP: f32 = 10.;
const PADDING: f32 = 12.;
const SLIDER: f32 = 64.;
/// The room the title and the channel take at the poster's foot, and the poster height under which what is in the
/// middle moves up to leave it free.
const NAMES: f32 = 50.;
const LOW: f32 = 180.;
/// A title narrower than this says nothing.
const SHORTEST_TITLE: f32 = 60.;
/// The width of a character of the row's 12px text, rounded up.
const CHARACTER: f32 = 7.;
/// The key the volume slider's hover is kept under among the voice messages' (`voice_message::Pill`).
const VOLUME: &str = "youtube-volume";

/// What the message's embed gives the card.
pub(in crate::ui) struct Dress {
    pub title: String,
    pub channel: Option<String>,
    /// The poster, by its key among the loaded pictures.
    pub poster: String,
    /// DeArrow's button beside the title.
    pub chip: Option<AnyElement>,
    /// FixYoutubeEmbeds' description, under the video.
    pub description: Option<AnyElement>,
    /// Nothing of the card can be pressed (it is under a spoiler or sensitive content cover).
    pub covered: bool,
}

/// `0:06`, `12:34` or `1:02:03`.
pub(super) fn time(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn clock_text(clock: Clock) -> String {
    match clock {
        Clock::Time { at, of: Some(of) } => format!("{} / {}", time(at), time(of)),
        Clock::Time { at, of: None } => time(at),
        Clock::Ad { of: 0, .. } => dc_intl::tr("Ad").to_owned(),
        Clock::Ad { at, of } => dc_intl::msg!("youtube.ad-of", n = time(at), total = time(of)),
        Clock::Live => dc_intl::tr("Live").to_owned(),
    }
}

/// Which of the row's parts have room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fit {
    captions: bool,
    title: bool,
    clock: bool,
}

/// What a row `width` wide shows of its parts, `clock` being the width of the time. The title gives way first, then the
/// captions, which the menu has as well, then the time. An open volume slider takes its room from the title and the
/// time, so that no button moves.
fn fit(width: f32, clock: f32, captions: bool, slider: bool) -> Fit {
    let needed = |fit: Fit, slider: bool| {
        // Play, volume, the settings and full screen are always there.
        let mut parts = vec![BUTTON; 4];
        parts.extend(fit.clock.then_some(clock));
        parts.extend(fit.captions.then_some(BUTTON));
        parts.extend(slider.then_some(SLIDER));
        // The title's place keeps its gap when it is empty.
        let title = if fit.title { SHORTEST_TITLE } else { 0. };
        parts.iter().sum::<f32>() + title + parts.len() as f32 * GAP + 2. * PADDING
    };
    let mut shown = Fit {
        captions,
        title: true,
        clock: true,
    };
    let give_up: [fn(&mut Fit); 3] = [
        |fit| fit.title = false,
        |fit| fit.captions = false,
        |fit| fit.clock = false,
    ];
    for part in give_up {
        if needed(shown, false) <= width {
            break;
        }
        part(&mut shown);
    }
    if slider && needed(shown, true) > width {
        shown.title = false;
        shown.clock &= needed(shown, true) <= width;
    }
    shown
}

/// The left edge of the knob on a line `width` wide: all of it stays on the line.
fn knob_left(played: f64, width: f32) -> f32 {
    (played as f32 * width - KNOB / 2.).clamp(0., (width - KNOB).max(0.))
}

/// The top of a menu `height` tall of a button spanning `above..below`: under it, where no video is, else over it.
pub(super) fn menu_top(above: f32, below: f32, height: f32, window: f32) -> f32 {
    const AWAY: f32 = 8.;
    if below + AWAY + height + AWAY <= window {
        below + AWAY
    } else {
        (above - AWAY - height).max(AWAY)
    }
}

/// The card that plays, as its row draws it.
struct Row<'a> {
    /// Names the row's elements: the card's, or `full`.
    id: &'a str,
    width: f32,
    full: bool,
    look: Look,
    title: String,
    page: String,
}

impl Row<'_> {
    fn part(&self, name: &str) -> SharedString {
        format!("youtube-{}-{name}", self.id).into()
    }
}

/// A round button of the row with only a glyph on it.
struct IconButton {
    name: &'static str,
    parity: &'static str,
    icon: &'static str,
    tip: &'static str,
}

impl Root {
    /// The card of `video`, embed `index` of `message`.
    pub(in crate::ui) fn youtube_card(
        &self,
        (message, index): (Id, usize),
        video: &Video,
        dress: Dress,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = card_key(message, index);
        let id = format!("{message}-{index}");
        let width = WIDTH.min(self.effective_content_width());
        let radius = theme_radii().sm_or(8.);
        // Under a cover the player is not drawn, and so closes.
        let plays = !dress.covered
            && self.provider_playing(&key)
            && self.youtube_cards.borrow().is_playing(&key);
        let poster = self.images.get(&dress.poster).cloned();
        let (tint, read) = {
            let mut cards = self.youtube_cards.borrow_mut();
            let (tint, read) = match &poster {
                Some(_) => cards.tint(&dress.poster),
                None => (None, false),
            };
            if plays {
                cards.drawn.insert(motion::current_view());
                if let (Some(playing), Some(tint)) = (&mut cards.playing, tint) {
                    playing.tint = tint;
                }
            }
            (tint.unwrap_or(NEUTRAL), read)
        };
        if let Some(poster) = poster.clone().filter(|_| read) {
            self.read_youtube_poster(dress.poster.clone(), poster, cx);
        }
        let surface = motion::color(
            motion::key(&("youtube-card", message, index)),
            opaque(tint),
            FADE,
        );
        let foot = if plays || dress.description.is_some() {
            0.
        } else {
            radius
        };
        let height = poster_height(width);
        let top = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .rounded_t(px(radius))
            .rounded_b(px(foot));
        let card = div()
            .id(SharedString::from(format!("youtube-{id}-card")))
            .parity("youtube-card")
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .w(px(width))
            .rounded(px(radius))
            .bg(surface)
            .text_color(white(1.));
        if plays {
            let full = self.youtube_cards.borrow().full.is_some();
            return card
                .child(
                    top.parity("youtube-player")
                        .overflow_hidden()
                        .bg(color("--black"))
                        // The full screen has the player while it is open.
                        .when(!full, |top| top.children(self.youtube_player_box())),
                )
                .children(self.youtube_under(&id, width, false, cx))
                .children(dress.description);
        }
        let (over, refused, length) = {
            let cards = self.youtube_cards.borrow();
            let length = cards.lengths.get(&video.id).copied();
            (
                cards.over.contains(&key),
                cards.refused.contains(&key),
                length.filter(|_| !video.playlist()),
            )
        };
        let menu_page = video.page.clone();
        let (pressed, title) = (video.clone(), dress.title.clone());
        let picture = top
            .id(SharedString::from(format!("youtube-{id}-poster")))
            .parity("youtube-poster")
            .bg(white(0.08))
            // Heard on the way down, so that the title over the poster can say that it is a link.
            .when(!dress.covered, |top| {
                top.capture_any_mouse_up(cx.listener(move |this, event: &MouseUpEvent, _, _| {
                    if event.button == MouseButton::Right {
                        this.menu_hit = Some((
                            event.position,
                            crate::ui::menu::Hit::Video {
                                url: menu_page.clone(),
                                src: menu_page.clone(),
                            },
                        ));
                    }
                }))
            })
            // All of the poster plays the video, not only the button on it.
            .when(!dress.covered && !refused, |top| {
                top.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    this.youtube_play(
                        (message, index),
                        pressed.clone(),
                        title.clone(),
                        tint,
                        cx,
                    );
                    cx.stop_propagation();
                }))
            })
            .children(poster.map(|poster| {
                img(poster)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(width))
                    .h(px(height))
                    .rounded_t(px(radius))
                    .rounded_b(px(foot))
                    .object_fit(ObjectFit::Cover)
            }));
        // On a poster too low for both, the notice says what the card is for.
        let names = !refused || height >= 128.;
        let free = if names && (refused || height < LOW) {
            NAMES
        } else {
            0.
        };
        let middle = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom(px(free))
            .flex()
            .items_center()
            .justify_center()
            .map(|middle| {
                if refused {
                    middle.child(self.youtube_refusal(&id, &video.page, dress.covered, cx))
                } else {
                    middle.child(self.youtube_big_button(
                        (message, index),
                        video,
                        &dress,
                        (tint, over),
                        cx,
                    ))
                }
            });
        let badge = length.filter(|_| !refused).map(|length| {
            div()
                .parity("youtube-length")
                .flex_none()
                // 8px from the poster's foot, as from its side.
                .mb(px(-4.))
                .px(px(6.))
                .rounded(px(4.))
                .bg(rgba(0x0000_00b8))
                .text_size(px(12.))
                .line_height(px(18.))
                .font_features(tnum())
                .child(time(length))
        });
        let veil = names.then(|| {
            div()
                .parity("youtube-veil")
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded_b(px(foot))
                .pt(px(56.))
                .pl(px(PADDING))
                .pr(px(if badge.is_some() { 8. } else { PADDING }))
                .pb(px(PADDING))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(rgba(0x140c_0800), 0.),
                    linear_color_stop(rgba(0x140c_08e0), 1.),
                ))
                .flex()
                .items_end()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.youtube_title(
                                    format!("youtube-{id}-title").into(),
                                    dress.title,
                                    (!dress.covered).then(|| video.page.clone()),
                                    cx,
                                ))
                                .children(dress.chip),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(white(QUIET))
                                .child(match dress.channel {
                                    Some(channel) => format!("{channel} · YouTube"),
                                    None => "YouTube".to_owned(),
                                }),
                        ),
                )
                .children(badge)
        });
        card.child(picture.children(veil).child(middle))
            .children(dress.description)
    }

    /// The player's box: its web view follows it, and while that is away the box shows how it last looked.
    fn youtube_player_box(&self) -> Vec<AnyElement> {
        let probe = self.web_frames.probe(ANCHOR.to_owned(), None);
        self.web_frame_still(ANCHOR)
            .into_iter()
            .chain([probe.into_any_element()])
            .collect()
    }

    /// Reads a card's colour from its poster, off the UI thread.
    fn read_youtube_poster(
        &self,
        key: String,
        poster: std::sync::Arc<gpui::Image>,
        cx: &mut Context<Self>,
    ) {
        let read = cx
            .background_executor()
            .spawn(async move { cover_tint(poster.bytes()) });
        cx.spawn(async move |this, cx| {
            let tint = read.await.unwrap_or(NEUTRAL);
            let _ = this.update(cx, |this, cx| {
                let mut cards = this.youtube_cards.borrow_mut();
                cards.tints.insert(key, Some(tint));
                cx.notify();
            });
        })
        .detach();
    }

    /// The title, which opens the video's page.
    fn youtube_title(
        &self,
        id: SharedString,
        title: String,
        page: Option<String>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = title.clone();
        let text = div()
            .id(id)
            .parity("youtube-title")
            .min_w(px(0.))
            .truncate()
            .child(title);
        let Some(page) = page else {
            return text;
        };
        let menu_page = page.clone();
        text.cursor_pointer()
            .hover(|style| style.underline())
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseUpEvent, _, _| {
                    this.menu_hit = Some((
                        event.position,
                        crate::ui::menu::Hit::Link {
                            url: menu_page.clone(),
                            label: label.clone(),
                        },
                    ));
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.follow_link(&page, &page, cx);
                cx.stop_propagation();
            }))
    }

    /// The round button in the middle of the poster.
    fn youtube_big_button(
        &self,
        at: (Id, usize),
        video: &Video,
        dress: &Dress,
        (tint, over): ([u8; 3], bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = SharedString::from(format!("youtube-{}-{}-play", at.0, at.1));
        let icon = if over { "media_replay" } else { "clips_play" };
        let button = div()
            .id(part.clone())
            .parity("youtube-play")
            .flex_none()
            .size(px(56.))
            .rounded(px(28.))
            .bg(rgba(0x0000_009e))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph(icon, 26., white(1.)));
        if dress.covered {
            return button.into_any_element();
        }
        let (video, title) = (video.clone(), dress.title.clone());
        let button = self
            .card_stop(button, &part, 28., cx)
            .cursor_pointer()
            .hover(|style| style.bg(rgba(0x0000_00cc)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.youtube_play(at, video.clone(), title.clone(), tint, cx);
                cx.stop_propagation();
            }));
        let tip = dc_intl::tr(if over { "Play again" } else { "Play" });
        self.with_tip(part, Tip::text(tip, Side::Top), button, cx)
            .into_any_element()
    }

    /// What a card says when YouTube does not let its video play here, with the way to where it does.
    fn youtube_refusal(
        &self,
        id: &str,
        page: &str,
        covered: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let part = SharedString::from(format!("youtube-{id}-open"));
        let page = page.to_owned();
        let button = div()
            .id(part.clone())
            .parity("youtube-open")
            .flex_none()
            .h(px(BUTTON))
            .px(px(14.))
            .rounded(px(BUTTON / 2.))
            .flex()
            .items_center()
            .bg(white(1.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgba(0x0000_00ff))
            .child(dc_intl::tr("Play on YouTube"));
        let button = if covered {
            button
        } else {
            self.card_stop(button, &part, BUTTON / 2., cx)
                .cursor_pointer()
                .hover(|style| style.bg(white(0.88)))
                .active(|style| style.bg(white(0.76)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.follow_link(&page, &page, cx);
                    cx.stop_propagation();
                }))
        };
        div()
            .parity("youtube-refusal")
            .p(px(PADDING))
            .rounded(px(8.))
            .bg(rgba(0x0000_00b8))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .text_size(px(14.))
            .line_height(px(18.))
            .child(dc_intl::tr("Unable to play embedded video."))
            .child(button)
    }

    /// The line and the row of the card that plays, `width` wide. `None` when none does.
    fn youtube_under(
        &self,
        id: &str,
        width: f32,
        full: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let row = {
            let cards = self.youtube_cards.borrow();
            let playing = cards.playing.as_ref()?;
            Row {
                id,
                width,
                full,
                look: playing.session.look(Instant::now()),
                title: playing.title.clone(),
                page: playing.video.page.clone(),
            }
        };
        Some(
            div()
                .relative()
                .flex_none()
                .w(px(width))
                .h(px(LINE + ROW))
                // First, as it is over the row: the Tab key goes from it to the row's controls.
                .children(row.look.line.map(|line| self.youtube_line(&row, line, cx)))
                .child(self.youtube_bar(&row, cx)),
        )
    }

    /// The line along the video's lower edge: a click or a drag moves the video, Left and Right move it five seconds.
    fn youtube_line(&self, row: &Row<'_>, line: Line, cx: &mut Context<Self>) -> Stateful<Div> {
        let part = row.part("line");
        let handle = self.stop(&part, cx);
        let held = self.keyboard_mode() && self.keys.stops.has_focus(&handle);
        let (over, dragging) = {
            let cards = self.youtube_cards.borrow();
            let dragging = cards
                .playing
                .as_ref()
                .is_some_and(|playing| playing.session.dragging());
            (cards.line_over, dragging)
        };
        let share = |share: f64| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .h(px(LINE))
                .w(relative(share as f32))
        };
        let knob = div()
            .absolute()
            .top_0()
            .left(px(knob_left(line.played, row.width)))
            .size(px(KNOB))
            .rounded(px(KNOB / 2.))
            .bg(white(1.))
            .when(held, |knob| knob.child(hollow_ring(KNOB / 2.)));
        let cards = self.youtube_cards.clone();
        let entity = cx.entity().downgrade();
        let place = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let left = {
                    let mut cards = cards.borrow_mut();
                    cards.line = bounds;
                    cards.scale = window.scale_factor();
                    let was = std::mem::replace(&mut cards.inside, window.is_window_hovered());
                    was && !cards.inside && cards.line_over
                };
                // From the line onto the video the pointer leaves the window, and no move says so.
                if left {
                    let entity = entity.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = entity.update(cx, |this, cx| this.youtube_line_hover(false, cx));
                    });
                }
                // Heard whether or not a drag goes on: a quick click is over before the frame after its press.
                let (moved, dropped) = (cards.clone(), cards.clone());
                let (moving, dropping) = (entity.clone(), entity.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    let mut cards = moved.borrow_mut();
                    let to = fraction_of(event.position.x, cards.line);
                    if phase == DispatchPhase::Capture
                        && let Some(playing) = &mut cards.playing
                        && playing.session.dragging()
                    {
                        playing.session.drag(to);
                        drop(cards);
                        let _ = moving.update(cx, |this, cx| this.youtube_peek(Some(to), cx));
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    let mut cards = dropped.borrow_mut();
                    let over = cards.line_over;
                    // The watch sends the jump.
                    if phase == DispatchPhase::Capture
                        && let Some(playing) = &mut cards.playing
                        && playing.session.dragging()
                    {
                        playing.session.drop_drag(Instant::now());
                        drop(cards);
                        if !over {
                            let _ = dropping.update(cx, |this, cx| this.youtube_peek(None, cx));
                        }
                        window.refresh();
                    }
                });
            },
        );
        let strip = div()
            .id(part)
            .parity("youtube-line")
            .absolute()
            .top_0()
            .left_0()
            .w(px(row.width))
            .h(px(REACH))
            .cursor_pointer()
            .child(place.absolute().top_0().left_0().size_full())
            .child(share(1.).bg(white(0.24)))
            .child(share(line.loaded.max(line.played)).bg(white(0.24)))
            .child(share(line.played).bg(white(1.)))
            .when(over || dragging || held, |strip| strip.child(knob));
        tab_stop(strip, &handle, self.modal_open() == 0)
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                this.youtube_line_hover(*inside, cx);
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let bounds = this.youtube_cards.borrow().line;
                this.youtube_peek(Some(fraction_of(event.position.x, bounds)), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let bounds = this.youtube_cards.borrow().line;
                    let to = fraction_of(event.position.x, bounds);
                    this.youtube_do(|session, _| session.drag(to), cx);
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" => -KEY_SEEK,
                    "right" => KEY_SEEK,
                    _ => return,
                };
                this.youtube_step(by, cx);
                cx.stop_propagation();
            }))
    }

    fn youtube_line_hover(&mut self, inside: bool, cx: &mut Context<Self>) {
        let dragging = {
            let mut cards = self.youtube_cards.borrow_mut();
            cards.line_over = inside;
            cards.session().is_some_and(|session| session.dragging())
        };
        if !inside && !dragging {
            self.youtube_peek(None, cx);
        }
        self.wake_youtube(cx);
    }

    fn youtube_bar(&self, row: &Row<'_>, cx: &mut Context<Self>) -> Div {
        let look = &row.look;
        let clock = clock_text(look.clock);
        let wide = clock.chars().count() as f32 * CHARACTER;
        let slider = self.youtube_slider_open(row, cx);
        let fit = fit(row.width, wide, look.captions.is_some(), slider);
        let toggle = IconButton {
            name: "toggle",
            parity: "youtube-toggle",
            icon: if look.playing {
                "clips_pause"
            } else {
                "clips_play"
            },
            tip: dc_intl::tr(if look.playing { "Pause" } else { "Play" }),
        };
        let toggle = self.youtube_icon(row, toggle, |this, _, cx| this.youtube_toggle(cx), cx);
        let title = fit.title.then(|| {
            div()
                .flex()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.youtube_title(
                    row.part("name"),
                    row.title.clone(),
                    Some(row.page.clone()),
                    cx,
                ))
        });
        let captions = look.captions.filter(|_| fit.captions).map(|on| {
            let button = IconButton {
                name: "captions",
                parity: "youtube-captions",
                icon: if on { "captions_on" } else { "captions_off" },
                tip: dc_intl::tr("Toggle captions"),
            };
            self.youtube_icon(row, button, |this, _, cx| this.youtube_press_captions(cx), cx)
        });
        let settings = IconButton {
            name: "settings",
            parity: "youtube-settings",
            icon: "voice_view_gear",
            tip: dc_intl::tr("Settings"),
        };
        let settings = self.youtube_icon(
            row,
            settings,
            |this, _, cx| this.youtube_open_menu("settings", Page::Main, cx),
            cx,
        );
        let screen = IconButton {
            name: "full",
            parity: "youtube-full",
            icon: if row.full {
                "fullscreen_exit"
            } else {
                "voice_view_fullscreen"
            },
            tip: dc_intl::tr("Full Screen"),
        };
        let screen = self.youtube_icon(
            row,
            screen,
            |this, window, cx| this.youtube_full_toggle(window, cx),
            cx,
        );
        div()
            .parity("youtube-bar")
            .absolute()
            .top(px(LINE))
            .left_0()
            .w_full()
            .h(px(ROW))
            .px(px(PADDING))
            .flex()
            .items_center()
            .gap(px(GAP))
            .text_size(px(12.))
            .line_height(px(16.))
            .font_features(tnum())
            .child(toggle)
            .child(div().flex_1().min_w(px(0.)).children(title))
            .when(fit.clock, |bar| {
                bar.child(div().parity("youtube-time").flex_none().child(clock))
            })
            .child(self.youtube_volume(row, slider, cx))
            .children(captions)
            .child(settings)
            .child(screen)
    }

    /// A control with its tooltip: under it, as the video is over it. Nothing is under the row in full screen, so
    /// there it has none.
    fn youtube_tipped(
        &self,
        row: &Row<'_>,
        part: SharedString,
        tip: &'static str,
        control: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if row.full {
            return control.child(self.anchor_probe(part)).into_any_element();
        }
        self.with_tip(part, Tip::text(tip, Side::Bottom), control, cx)
            .into_any_element()
    }

    fn youtube_icon(
        &self,
        row: &Row<'_>,
        look: IconButton,
        press: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = row.part(look.name);
        let button = div()
            .id(part.clone())
            .parity(look.parity)
            .flex_none()
            .size(px(BUTTON))
            .rounded(px(BUTTON / 2.))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph(look.icon, 18., white(1.)));
        let button = self
            .card_stop(button, &part, BUTTON / 2., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.14)))
            .active(|style| style.bg(white(0.24)))
            .on_click(cx.listener(move |this, _, window, cx| {
                press(this, window, cx);
                cx.stop_propagation();
            }));
        self.youtube_tipped(row, part, look.tip, button, cx)
    }

    /// Whether the volume slider shows: under the pointer, held by it, or with the keyboard on its button.
    fn youtube_slider_open(&self, row: &Row<'_>, cx: &mut Context<Self>) -> bool {
        let handle = self.stop(&row.part("volume"), cx);
        let mut hub = self.voice_hub.borrow_mut();
        hub.volume_drag.as_deref() == Some(VOLUME)
            || hub.pill(VOLUME).volume_open
            || self.keyboard_mode() && self.keys.stops.has_focus(&handle)
    }

    /// Mute, with a slider beside it: the volume the app's videos and audio files share.
    fn youtube_volume(&self, row: &Row<'_>, open: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (volume, muted) = stored_volume();
        let muted = muted || volume <= 0.;
        let position = if muted {
            0.
        } else {
            volume_to_slider(volume * 100.) / 100.
        };
        let button = IconButton {
            name: "volume",
            parity: "youtube-volume",
            icon: if muted {
                "clips_voice_off"
            } else if volume < 0.5 {
                "vm_voice_low"
            } else {
                "clips_voice_on"
            },
            // The sound of a video, not a microphone.
            tip: if muted { dc_intl::t("NHJxcg") } else { dc_intl::tr("Mute") },
        };
        let button = self.youtube_icon(row, button, |this, _, cx| this.youtube_mute(cx), cx);
        div()
            .id(row.part("volume-area"))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(GAP))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                let hide = this
                    .voice_hub
                    .borrow_mut()
                    .pill(VOLUME)
                    .set_btn_hover(*inside);
                if let Some(epoch) = hide {
                    this.schedule_voice_volume_hide(VOLUME.to_owned(), epoch, cx);
                }
                this.wake_youtube(cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "up" => KEY_VOLUME,
                    "down" => -KEY_VOLUME,
                    _ => return,
                };
                this.youtube_set_volume(position + by, cx);
                cx.stop_propagation();
            }))
            .when(open, |area| {
                area.child(self.youtube_slider(row, position, cx))
            })
            .child(button)
    }

    fn youtube_slider(
        &self,
        row: &Row<'_>,
        position: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hub = self.voice_hub.clone();
        let entity = cx.entity().downgrade();
        let place = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                hub.borrow_mut().pill(VOLUME).track = bounds;
                let (moved, dropped, card) = (hub.clone(), hub.clone(), entity.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    let mut hub = moved.borrow_mut();
                    if phase == DispatchPhase::Capture
                        && hub.volume_drag.as_deref() == Some(VOLUME)
                    {
                        let bounds = hub.pill(VOLUME).track;
                        let to = fraction_of(event.position.x, bounds) as f32;
                        hub.set_volume(slider_to_volume(to * 100.) / 100.);
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    let mut hub = dropped.borrow_mut();
                    if phase != DispatchPhase::Capture
                        || hub.volume_drag.as_deref() != Some(VOLUME)
                    {
                        return;
                    }
                    hub.volume_drag = None;
                    let hide = hub.pill(VOLUME).request_hide_after_drag();
                    drop(hub);
                    if let Some(epoch) = hide {
                        let _ = card.update(cx, |this, cx| {
                            this.schedule_voice_volume_hide(VOLUME.to_owned(), epoch, cx);
                        });
                    }
                    window.refresh();
                });
            },
        );
        let rail = |share: f32, tint: Rgba| {
            div()
                .absolute()
                .left_0()
                .top(px(8.))
                .h(px(4.))
                .w(relative(share))
                .rounded(px(2.))
                .bg(tint)
        };
        div()
            .id(row.part("slider"))
            .parity("youtube-slider")
            .relative()
            .flex_none()
            .w(px(SLIDER))
            .h(px(20.))
            .cursor_pointer()
            .child(place.absolute().top_0().left_0().size_full())
            .child(rail(1., white(0.24)))
            .child(rail(position, white(1.)))
            .child(
                div()
                    .absolute()
                    .top(px(5.))
                    .left(px((position * SLIDER - 5.).clamp(0., SLIDER - 10.)))
                    .size(px(10.))
                    .rounded(px(5.))
                    .bg(white(1.)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let to = {
                        let mut hub = this.voice_hub.borrow_mut();
                        hub.volume_drag = Some(VOLUME.to_owned());
                        fraction_of(event.position.x, hub.pill(VOLUME).track)
                    };
                    this.youtube_set_volume(to as f32, cx);
                    cx.stop_propagation();
                }),
            )
    }

    fn youtube_mute(&mut self, cx: &mut Context<Self>) {
        self.voice_hub.borrow_mut().toggle_mute();
        self.youtube_do(|_, _| {}, cx);
    }

    /// Moves the volume by one step of the slider, up or down.
    pub(super) fn youtube_step_volume(&mut self, by: f32, cx: &mut Context<Self>) {
        let (volume, muted) = stored_volume();
        let from = if muted { 0. } else { volume_to_slider(volume * 100.) / 100. };
        self.youtube_set_volume(from + by * KEY_VOLUME, cx);
    }

    /// Puts the volume slider at `position`, 0 to 1.
    fn youtube_set_volume(&mut self, position: f32, cx: &mut Context<Self>) {
        let volume = slider_to_volume(position.clamp(0., 1.) * 100.) / 100.;
        self.voice_hub.borrow_mut().set_volume(volume);
        self.youtube_do(|_, _| {}, cx);
    }

    /// One language is only on or off; more of them open a menu.
    pub(super) fn youtube_press_captions(&mut self, cx: &mut Context<Self>) {
        let several = self
            .youtube_cards
            .borrow()
            .playing
            .as_ref()
            .is_some_and(|playing| playing.session.tracks().len() > 1);
        if several {
            self.youtube_open_menu("captions", Page::Subtitles, cx);
            return;
        }
        self.youtube_do(
            |session, _| {
                let next = session.track().is_none().then_some(0);
                session.set_track(next);
            },
            cx,
        );
    }

    /// The video over the whole window with its row under it. Not deferred: the frame's record of the web views' boxes
    /// (`WebFrames::sweep`) is closed before the deferred layers are painted.
    pub(in crate::ui) fn youtube_full_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tint = {
            let mut cards = self.youtube_cards.borrow_mut();
            cards.full?;
            let tint = cards.playing.as_ref()?.tint;
            cards.drawn.insert(None);
            tint
        };
        let under = self.youtube_under("full", self.viewport.0, true, cx)?;
        Some(
            div()
                .id("youtube-full-layer")
                .parity("youtube-full-layer")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .bg(opaque(tint))
                .text_color(white(1.))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_hidden()
                        .bg(color("--black"))
                        .children(self.youtube_player_box()),
                )
                .child(under)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_has_hours_when_it_needs_them() {
        let time = |at, of| Clock::Time { at, of };
        for (clock, text) in [
            (time(6, Some(17)), "0:06 / 0:17"),
            (time(65, Some(3725)), "1:05 / 1:02:05"),
            (time(0, None), "0:00"),
            (Clock::Ad { at: 5, of: 15 }, "Ad 0:05 / 0:15"),
            (Clock::Ad { at: 0, of: 0 }, "Ad"),
            (Clock::Live, "Live"),
        ] {
            assert_eq!(clock_text(clock), text);
        }
    }

    #[test]
    fn a_narrow_row_drops_the_title_then_the_captions_then_the_time() {
        let mut expected = Fit {
            captions: true,
            title: true,
            clock: true,
        };
        let mut order = vec![expected];
        let parts: [fn(&mut Fit); 3] = [
            |fit| fit.title = false,
            |fit| fit.captions = false,
            |fit| fit.clock = false,
        ];
        for part in parts {
            part(&mut expected);
            order.push(expected);
        }
        let mut seen: Vec<Fit> = (100..=WIDTH as u32)
            .rev()
            .map(|width| fit(width as f32, 77., true, false))
            .collect();
        seen.dedup();
        assert_eq!(seen, order);
    }

    #[test]
    fn the_slider_takes_its_room_from_the_title_and_the_time_and_moves_no_button() {
        for width in [432., 360., 300., 260., 220.] {
            let closed = fit(width, 77., true, false);
            let open = fit(width, 77., true, true);
            assert_eq!(closed.captions, open.captions, "{width}");
        }
        assert!(fit(WIDTH, 77., true, true).clock);
        assert!(!fit(260., 77., true, true).clock);
    }

    #[test]
    fn the_knob_stays_on_the_line() {
        assert_eq!(knob_left(0., 400.), 0.);
        assert_eq!(knob_left(0.5, 400.), 194.);
        assert_eq!(knob_left(1., 400.), 388.);
    }

    #[test]
    fn a_menu_opens_under_its_button_and_over_it_at_the_windows_foot() {
        assert_eq!(menu_top(300., 322., 200., 720.), 330.);
        assert_eq!(menu_top(680., 702., 200., 720.), 472.);
        assert_eq!(menu_top(100., 122., 272., 300.), 8.);
    }
}
