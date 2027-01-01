//! How the Spotify card looks: a cover, the names and the player on a surface in the cover's colour, and under them the
//! songs of an album, an artist or a playlist. The surface is dark enough for white text in both themes.

use super::links::{Kind, Link};
use super::play::{self, Sound};
use super::{
    LIST_PADDING, Loaded, NEUTRAL, QUIET, ROW, State, clean_title, cover_tint, facts, length,
    list_height, listed_songs, readable, second_line,
};
use crate::net::spotify_embed::{Page, Track};
use crate::parity::Parity;
use crate::ui::audio_attachment::clock;
use crate::ui::keyboard::{hollow_ring, tab_stop};
use crate::ui::motion::{self, Css, Ease};
use crate::ui::tooltip::{Body, Side, Tip};
use crate::ui::voice_message::{fraction_of, tnum};
use crate::ui::{Root, color, theme_radii};
use dc_state::{Embed, EmbedMedia, Id};
use gpui::{
    AnyElement, Bounds, Context, DispatchPhase, Div, FontWeight, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Rgba,
    ScrollEvent, SharedString, Stateful, canvas, div, img, prelude::*, px, relative, rgba, svg,
};
use std::rc::Rc;
use std::time::Instant;

/// The widest card: that of the audio file card.
const WIDTH: f32 = 432.;
const PADDING: f32 = 12.;
const COVER: f32 = 96.;
/// The cover of a card too narrow for the large one beside its controls.
const COVER_NARROW: f32 = 56.;
const NARROW: f32 = 380.;
const HEADER: f32 = COVER + 2. * PADDING;
const FADE_MS: f64 = 200.;
const FADE: Css = motion::css(FADE_MS, Ease::EaseOut);
/// The seconds Left and Right move the preview.
const KEY_SEEK: f64 = 5.;

pub(in crate::ui) fn opaque([r, g, b]: [u8; 3]) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
}

pub(in crate::ui) fn white(alpha: f32) -> Rgba {
    Rgba {
        r: 1.,
        g: 1.,
        b: 1.,
        a: alpha,
    }
}

pub(in crate::ui) fn glyph(name: &str, size: f32, tint: Rgba) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(tint)
}

/// The "E" of a song with explicit words.
fn explicit_mark() -> Div {
    div()
        .flex_none()
        .size(px(14.))
        .rounded(px(3.))
        .bg(white(0.24))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.))
        .line_height(px(14.))
        .font_weight(FontWeight::BOLD)
        .text_color(white(1.))
        .child("E")
}

/// The furthest a list of `songs` songs scrolls in `height`.
fn furthest(songs: usize, height: f32) -> f32 {
    (songs as f32 * ROW + 2. * LIST_PADDING - height).max(0.)
}

/// Where a list stands after the row of song `index` was brought into view, moving as little as possible.
pub(super) fn scroll_to(scroll: f32, height: f32, index: usize) -> f32 {
    let top = index as f32 * ROW;
    let bottom = top + ROW + 2. * LIST_PADDING - height;
    scroll.min(top).max(bottom).max(0.)
}

/// One card as this frame draws it.
struct Face<'a> {
    /// Names the card's elements: the message and the place in it.
    id: &'a str,
    link: &'a Link,
    page: Option<Rc<Page>>,
    state: State,
    /// Nothing of the card can be pressed (it is under a spoiler cover).
    covered: bool,
    narrow: bool,
    tint: [u8; 3],
    chosen: usize,
    sound: Sound,
}

impl Face<'_> {
    fn track(&self) -> Option<&Track> {
        self.page.as_ref()?.tracks.get(self.chosen)
    }

    fn part(&self, name: &str) -> SharedString {
        format!("spotify-{}-{name}", self.id).into()
    }

    /// Whether any song of the page has a preview; a page still loading may have one.
    fn playable(&self) -> bool {
        self.page
            .as_ref()
            .is_none_or(|page| page.tracks.iter().any(|track| track.preview.is_some()))
    }
}

/// A round button with only a glyph on it.
struct GlyphButton {
    name: &'static str,
    icon: &'static str,
    tip: &'static str,
    enabled: bool,
}

impl Root {
    /// The card of `link` in message `message_id`, at place `index` among its cards. `embed` is Discord's embed of
    /// it, when there is one; `covered` when it lies under a spoiler or sensitive content cover.
    pub(in crate::ui) fn spotify_card(
        &self,
        message_id: Id,
        index: usize,
        link: &Link,
        embed: Option<&Embed>,
        covered: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = format!("{message_id}-{index}");
        let width = WIDTH.min(self.effective_content_width());
        let songs = embed
            .and_then(|embed| embed.description.as_deref())
            .and_then(listed_songs);
        let thumbnail = embed.and_then(|embed| embed.thumbnail.as_ref());
        let (ask, page, state, tint, chosen, list) = {
            let mut cards = self.spotify_cards.borrow_mut();
            cards.drawn.insert(motion::current_view());
            let (card, ask) = cards.touch(link, Instant::now());
            let (page, state) = match &card.page {
                Loaded::Ready(page) => (Some(page.clone()), State::Usual),
                Loaded::Loading => (None, State::Usual),
                Loaded::Gone => (None, State::Gone),
                Loaded::Failed(_) => (None, State::Failed),
            };
            let list = link.kind.is_list().then(|| {
                *card.list.get_or_insert_with(|| {
                    list_height(songs.or(page.as_ref().map(|page| page.tracks.len())))
                })
            });
            // The page's own colour is for a card without a cover: with one, the colour comes with it.
            let of_page = page
                .as_ref()
                .filter(|page| page.cover.is_none() && thumbnail.is_none())
                .and_then(|page| page.color)
                .map(readable);
            let tint = card.tint.or(of_page).unwrap_or(NEUTRAL);
            (ask, page, state, tint, card.chosen, list)
        };
        if ask {
            self.ask_spotify_page(link);
        }
        let face = Face {
            id: &id,
            link,
            page,
            state,
            covered,
            narrow: width < NARROW,
            tint,
            chosen,
            sound: self.spotify_sound(link, chosen),
        };
        let surface = motion::color(
            motion::key(&("spotify-card", message_id, index)),
            opaque(tint),
            FADE,
        );
        let header = div()
            .flex()
            .gap(px(PADDING))
            .p(px(PADDING))
            .h(px(HEADER))
            .child(self.spotify_cover(&face, thumbnail, cx))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(self.spotify_names(&face, embed, songs, cx))
                    .child(div().flex_1())
                    .child(self.spotify_controls(&face, cx)),
            );
        div()
            .id(face.part("card"))
            .parity("spotify-card")
            .relative()
            .flex()
            .flex_col()
            .w(px(width))
            .rounded(px(theme_radii().sm_or(8.)))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(surface)
            .text_color(white(1.))
            .child(header)
            .when_some(list, |card, height| {
                card.child(self.spotify_list(&face, height, cx))
            })
    }

    /// The cover, faded in over a plain square of its size.
    fn spotify_cover(
        &self,
        face: &Face<'_>,
        thumbnail: Option<&EmbedMedia>,
        cx: &mut Context<Self>,
    ) -> Div {
        let side = if face.narrow { COVER_NARROW } else { COVER };
        let key = format!("spotify-cover:{}", face.link.path());
        let picture = self.images.get(&key).cloned();
        if picture.is_none() {
            let side = f64::from(COVER);
            let url = thumbnail
                .map(|media| crate::ui::embed::media_url(media, side, side))
                .or_else(|| face.page.as_ref()?.cover.clone());
            if let Some(url) = url {
                self.images.want(key, url);
            }
        }
        let mut opacity = 1.;
        if let Some(picture) = &picture
            && let Some(card) = self.spotify_cards.borrow_mut().cards.get_mut(face.link)
        {
            let now = motion::now();
            let since = now - *card.cover_at.get_or_insert(now);
            if since < FADE_MS && !motion::reduced() {
                opacity = (since / FADE_MS) as f32;
                motion::keep_animating();
            }
            if card.tint.is_none() && !card.reading_cover {
                card.reading_cover = true;
                self.read_spotify_cover(face.link.clone(), picture.clone(), cx);
            }
        }
        // An artist's picture is round, as Spotify shows it.
        let radius = if face.link.kind == Kind::Artist {
            side / 2.
        } else {
            4.
        };
        div()
            .flex_none()
            .size(px(side))
            .rounded(px(radius))
            .bg(white(0.08))
            .flex()
            .items_center()
            .justify_center()
            .map(|cover| match picture {
                Some(picture) => cover.child(
                    img(picture)
                        .size(px(side))
                        .rounded(px(radius))
                        .object_fit(ObjectFit::Cover)
                        .opacity(opacity),
                ),
                None => cover.child(glyph("inventory_spotify", side * 0.36, white(0.3))),
            })
    }

    /// Reads the card's colour from its cover, off the UI thread.
    fn read_spotify_cover(
        &self,
        link: Link,
        picture: std::sync::Arc<gpui::Image>,
        cx: &mut Context<Self>,
    ) {
        let read = cx
            .background_executor()
            .spawn(async move { cover_tint(picture.bytes()) });
        cx.spawn(async move |this, cx| {
            let tint = read.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(card) = this.spotify_cards.get_mut().cards.get_mut(&link) {
                    card.tint = Some(tint.unwrap_or(NEUTRAL));
                }
                this.wake_spotify_cards(cx);
            });
        })
        .detach();
    }

    /// The title, the artist and the facts, with the card's two link buttons at their right.
    fn spotify_names(
        &self,
        face: &Face<'_>,
        embed: Option<&Embed>,
        songs: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let kind = face.link.kind;
        let page = face.page.as_deref();
        let on_its_way = page.is_none() && face.state == State::Usual;
        let title = page
            .map(|page| page.title.clone())
            .or_else(|| embed?.title.as_deref().map(clean_title))
            .filter(|title| !title.is_empty())
            .or_else(|| (!on_its_way).then(|| dc_intl::msg!("spotify.some", kind = kind.label().to_lowercase())));
        let artist = if kind == Kind::Artist {
            Some(dc_intl::tr("Popular songs").to_owned())
        } else {
            page.map(|page| page.subtitle.clone())
                .or_else(|| second_line(kind, embed?.description.as_deref()?))
                .filter(|artist| !artist.is_empty())
        };
        // A list names the song that plays: its row may be scrolled away.
        let second = face
            .track()
            .filter(|_| kind.is_list() && face.sound.started())
            .map(|track| track.title.clone())
            .or(artist);
        let sound = &face.sound;
        let note = match face.state {
            State::Gone => Some(dc_intl::tr("This link no longer works")),
            State::Failed => Some(dc_intl::tr("Could not reach Spotify")),
            State::Usual if sound.loading => Some(dc_intl::tr("Loading the preview")),
            State::Usual if sound.failed => Some(dc_intl::tr("The preview did not load")),
            State::Usual if sound.silent => Some(dc_intl::tr("The output device could not play it")),
            State::Usual => None,
        };
        // Without an artist the note of a card that cannot play stands right under the title.
        let (second, facts) = match (second, note) {
            (None, Some(note)) if face.state != State::Usual => {
                (Some(note.to_owned()), String::new())
            }
            (second, Some(note)) => (second, note.to_owned()),
            (second, None) => (second, facts(kind, page, songs)),
        };
        let explicit = !kind.is_list() && face.track().is_some_and(|track| track.explicit);
        let blank = |width: f32, height: f32| {
            div()
                .w(px(width))
                .max_w_full()
                .h(px(height))
                .rounded(px(height / 2.))
                .bg(white(0.12))
        };
        let names = div()
            .flex_1()
            .min_w(px(0.))
            .child(
                div()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .map(|line| match title {
                        Some(title) => line.child(div().min_w(px(0.)).truncate().child(title)),
                        None => line.child(blank(140., 12.)),
                    }),
            )
            .child(
                div()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(white(QUIET))
                    .when(explicit, |line| line.child(explicit_mark()))
                    .map(|line| match second {
                        Some(second) => line.child(div().min_w(px(0.)).truncate().child(second)),
                        None if on_its_way && embed.is_none() => line.child(blank(90., 10.)),
                        None => line,
                    }),
            );
        div()
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(names)
                    .when(face.state != State::Gone, |line| {
                        line.child(self.spotify_links(face, cx))
                    }),
            )
            .child(
                div()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(white(QUIET))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(facts))
                    .children(self.spotify_whole_button(face, cx)),
            )
    }

    fn spotify_glyph_button(
        &self,
        face: &Face<'_>,
        look: GlyphButton,
        press: impl Fn(&mut Root, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = face.part(look.name);
        let tint = white(if look.enabled { 0.85 } else { 0.3 });
        let button = div()
            .id(part.clone())
            .flex_none()
            .size(px(28.))
            .rounded(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph(look.icon, 18., tint));
        if !look.enabled || face.covered {
            return button.into_any_element();
        }
        let button = self
            .card_stop(button, &part, 14., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.14)))
            .active(|style| style.bg(white(0.24)))
            .on_click(cx.listener(move |this, _, _, cx| {
                press(this, cx);
                cx.stop_propagation();
            }));
        self.with_tip(part, Tip::text(look.tip, Side::Top), button, cx)
            .into_any_element()
    }

    /// Makes `element` a tab stop, with a frame around its corners while the keyboard is on it: most of the card's
    /// controls have nothing behind them that a shadow would show around.
    pub(in crate::ui) fn card_stop(
        &self,
        element: Stateful<Div>,
        part: &str,
        radius: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let handle = self.stop(part, cx);
        let ringed = self.keyboard_mode() && self.keys.stops.has_focus(&handle);
        tab_stop(element.relative(), &handle, self.modal_open() == 0)
            .when(ringed, |element| element.child(hollow_ring(radius)))
    }

    /// Copy the link, and open it in Spotify (or the browser).
    fn spotify_links(&self, face: &Face<'_>, cx: &mut Context<Self>) -> Div {
        let (copied, opened) = (face.link.url(), face.link.url());
        let copy = GlyphButton {
            name: "copy",
            icon: "clips_link",
            tip: dc_intl::tr("Copy Link"),
            enabled: true,
        };
        let open = GlyphButton {
            name: "open",
            icon: "inventory_spotify",
            tip: dc_intl::tr("Open in Spotify"),
            enabled: true,
        };
        div()
            .flex()
            .flex_none()
            .mt(px(-3.))
            .mr(px(-4.))
            .child(self.spotify_glyph_button(
                face,
                copy,
                move |this, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                    this.show_success_toast(dc_intl::tr("Link Copied!").into(), cx);
                },
                cx,
            ))
            .child(self.spotify_glyph_button(
                face,
                open,
                move |this, cx| this.follow_link(&opened, &opened, cx),
                cx,
            ))
    }

    /// A white button with a word on it, in the place of the player when nothing can be played.
    fn spotify_word_button(
        &self,
        face: &Face<'_>,
        word: &'static str,
        press: impl Fn(&mut Root, &mut Context<Root>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let part = face.part("word");
        let button = div()
            .id(part.clone())
            .flex_none()
            .h(px(28.))
            .px(px(14.))
            .rounded(px(14.))
            .flex()
            .items_center()
            .bg(white(1.))
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgba(0x0000_00ff))
            .child(word);
        if face.covered {
            return button;
        }
        self.card_stop(button, &part, 14., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.88)))
            .active(|style| style.bg(white(0.76)))
            .on_click(cx.listener(move |this, _, _, cx| {
                press(this, cx);
                cx.stop_propagation();
            }))
    }

    /// The bottom row of the header: the player, or what there is instead of it.
    fn spotify_controls(&self, face: &Face<'_>, cx: &mut Context<Self>) -> Div {
        let row = div()
            .parity("spotify-controls")
            .flex()
            .items_center()
            .h(px(32.));
        match face.state {
            State::Gone => return row,
            State::Failed => {
                let link = face.link.clone();
                return row.child(self.spotify_word_button(
                    face,
                    dc_intl::tr("Try Again"),
                    move |this, cx| this.retry_spotify_page(&link, cx),
                    cx,
                ));
            }
            State::Usual => {}
        }
        if !face.playable() {
            let url = face.link.url();
            return row
                .gap(px(10.))
                .child(self.spotify_word_button(
                    face,
                    dc_intl::tr("Open in Spotify"),
                    move |this, cx| this.follow_link(&url, &url, cx),
                    cx,
                ))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(white(QUIET))
                        .child(dc_intl::tr("No preview")),
                );
        }
        let time = |seconds: f64| {
            div()
                .flex_none()
                .w(px(28.))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_features(tnum())
                .text_color(white(QUIET))
                .child(clock(seconds))
        };
        let list = face.link.kind.is_list();
        // Both times beside the bar of a list need the width of the large card.
        let times = !(list && face.narrow);
        let sound = &face.sound;
        let play = self.spotify_play_button(face, cx);
        let row = if list {
            row.gap(px(2.))
                .child(self.spotify_step_button(face, -1, cx))
                .child(play)
                .child(self.spotify_step_button(face, 1, cx))
        } else {
            row.child(play)
        };
        row.when(times, |row| {
            row.child(time(sound.position).ml(px(6.)).text_right())
        })
        .child(self.spotify_bar(face, cx))
        .when(times, |row| row.child(time(sound.seconds.round())))
        .child(self.spotify_volume(face, cx))
    }

    /// The button of the song before (-1) or after (1) the one the list stands at.
    fn spotify_step_button(
        &self,
        face: &Face<'_>,
        by: isize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let to = face
            .page
            .as_ref()
            .and_then(|page| play::neighbour(&page.tracks, face.chosen, by));
        let (name, icon, tip) = if by < 0 {
            ("previous", "player_previous", dc_intl::tr("Previous"))
        } else {
            ("next", "player_next", dc_intl::t("PDTjLN"))
        };
        let look = GlyphButton {
            name,
            icon,
            tip,
            enabled: to.is_some(),
        };
        let link = face.link.clone();
        self.spotify_glyph_button(
            face,
            look,
            move |this, cx| {
                if let Some(index) = to {
                    this.spotify_play(&link, index, cx);
                }
            },
            cx,
        )
    }

    fn spotify_play_button(&self, face: &Face<'_>, cx: &mut Context<Self>) -> AnyElement {
        let active = face.sound.playing || face.sound.loading;
        let part = face.part("play");
        let icon = glyph(
            if active { "clips_pause" } else { "clips_play" },
            18.,
            opaque(face.tint),
        );
        let button = div()
            .id(part.clone())
            .parity("spotify-play")
            .flex_none()
            .size(px(32.))
            .rounded(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .bg(white(1.))
            // Dimmed while the sound is on its way: pressed, and not heard yet.
            .child(icon.when(face.sound.loading, |icon| icon.opacity(0.5)));
        if face.covered {
            return button.into_any_element();
        }
        let (link, near) = (face.link.clone(), face.link.clone());
        let button = self
            .card_stop(button, &part, 16., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.9)))
            .active(|style| style.bg(white(0.78)))
            .on_hover(cx.listener(move |this, inside: &bool, _, _| {
                if *inside {
                    this.spotify_prepare(&near, None);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.spotify_toggle(&link, cx);
                cx.stop_propagation();
            }));
        let tip = if active { dc_intl::tr("Pause") } else { dc_intl::tr("Play Preview") };
        self.with_tip(part, Tip::text(tip, Side::Top), button, cx)
            .into_any_element()
    }

    /// The seek bar: a click or a drag moves the preview, Left and Right move it five seconds.
    fn spotify_bar(&self, face: &Face<'_>, cx: &mut Context<Self>) -> Stateful<Div> {
        let sound = &face.sound;
        let span = sound.seconds;
        let fraction = (sound.position / span).clamp(0., 1.) as f32;
        let (over, dragging) = {
            let mut hub = self.voice_hub.borrow_mut();
            let pill = hub.pill(&sound.key);
            (pill.bar_over, pill.drag.is_some())
        };
        let part = face.part("bar");
        let handle = self.stop(&part, cx);
        let held = self.keyboard_mode() && self.keys.stops.has_focus(&handle);
        let live = !face.covered && face.page.is_some();
        let grabber = div()
            .absolute()
            .top(px(-4.))
            .left(relative(fraction))
            .ml(px(-6.))
            .size(px(12.))
            .rounded(px(6.))
            .bg(white(1.));
        let rail = div()
            .relative()
            .w_full()
            .h(px(4.))
            .rounded(px(2.))
            .bg(white(0.26))
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .rounded(px(2.))
                    .bg(white(1.)),
            )
            .when(live && (over || dragging || held), |rail| {
                rail.child(grabber)
            });
        let (paint_hub, paint_key) = (self.voice_hub.clone(), sound.key.clone());
        let place = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                paint_hub.borrow_mut().pill(&paint_key).bar = bounds;
                if !live {
                    return;
                }
                // Heard whether or not a drag goes on: a quick click is over before the frame after its press.
                let (move_hub, move_key) = (paint_hub.clone(), paint_key.clone());
                let (up_hub, up_key) = (paint_hub.clone(), paint_key.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    let mut hub = move_hub.borrow_mut();
                    if phase == DispatchPhase::Capture && hub.pill(&move_key).drag.is_some() {
                        let bounds = hub.pill(&move_key).bar;
                        hub.seek(&move_key, fraction_of(event.position.x, bounds), span);
                        window.refresh();
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                    let mut hub = up_hub.borrow_mut();
                    if phase == DispatchPhase::Capture && hub.pill(&up_key).drag.is_some() {
                        hub.drag_end(&up_key, span);
                        window.refresh();
                    }
                });
            },
        );
        let bar = div()
            .id(part.clone())
            .parity("spotify-bar")
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h(px(20.))
            .mx(px(8.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .child(place.absolute().top_0().left_0().size_full())
            .child(rail);
        if !live {
            return bar;
        }
        let over_key = sound.key.clone();
        let (link, down_key) = (face.link.clone(), sound.key.clone());
        let (seek_key, position) = (sound.key.clone(), sound.position);
        let (near, chosen) = (face.link.clone(), face.chosen);
        self.card_stop(bar, &part, 4., cx)
            .cursor_pointer()
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.voice_hub.borrow_mut().pill(&over_key).bar_over = *inside;
                if *inside {
                    this.spotify_prepare(&near, None);
                }
                this.wake_spotify_cards(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let loaded = {
                        let mut hub = this.voice_hub.borrow_mut();
                        let bounds = hub.pill(&down_key).bar;
                        let loaded = hub.clip_seconds(&down_key).is_some();
                        if loaded {
                            hub.drag_start(&down_key);
                        }
                        hub.seek(&down_key, fraction_of(event.position.x, bounds), span);
                        loaded
                    };
                    // A sound that is not loaded yet starts from the place that was pressed.
                    if !loaded {
                        this.spotify_play(&link, chosen, cx);
                    }
                    this.wake_spotify_cards(cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let by = match event.keystroke.key.as_str() {
                    "left" => -KEY_SEEK,
                    "right" => KEY_SEEK,
                    _ => return,
                };
                this.voice_hub
                    .borrow_mut()
                    .seek(&seek_key, (position + by) / span, span);
                this.wake_spotify_cards(cx);
                cx.stop_propagation();
            }))
    }

    /// Mute, with the volume slider of the audio files over it.
    fn spotify_volume(&self, face: &Face<'_>, cx: &mut Context<Self>) -> Div {
        // The slider belongs to this card, not to the sound: the same song in two cards opens one slider.
        let key = format!("spotify-volume:{}", face.id);
        let (volume, muted, open) = {
            let mut hub = self.voice_hub.borrow_mut();
            hub.sync_stored_volume();
            let dragging = hub.volume_drag.as_deref() == Some(key.as_str());
            let (volume, muted) = (hub.volume, hub.muted);
            let pill = hub.pill(&key);
            (volume, muted, dragging || pill.volume_open || pill.over())
        };
        let icon = if muted || volume <= 0. {
            "clips_voice_off"
        } else if volume < 0.5 {
            "vm_voice_low"
        } else {
            "clips_voice_on"
        };
        let part = face.part("volume");
        let button = div()
            .id(part.clone())
            .size(px(28.))
            .rounded(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph(icon, 18., white(0.85)));
        let place = div().relative().flex_none().size(px(28.));
        if face.covered {
            return place.child(button);
        }
        let hover_key = key.clone();
        let button = self
            .card_stop(button, &part, 14., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.14)))
            .active(|style| style.bg(white(0.24)))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                let hide = this
                    .voice_hub
                    .borrow_mut()
                    .pill(&hover_key)
                    .set_btn_hover(*inside);
                if let Some(epoch) = hide {
                    this.schedule_voice_volume_hide(hover_key.clone(), epoch, cx);
                }
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.voice_hub.borrow_mut().toggle_mute();
                cx.notify();
                cx.stop_propagation();
            }));
        let position = if muted {
            0.
        } else {
            crate::ui::audio_menu::volume_to_slider(volume * 100.) / 100.
        };
        let salt = motion::key(&key) as usize;
        place.child(button).when(open, |place| {
            place.child(self.voice_slider(&key, salt, position, 30., 28., cx))
        })
    }

    /// The whole song on the Spotify device in use. Only there while Spotify is connected and a device is active.
    fn spotify_whole_button(&self, face: &Face<'_>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let device = self.spotify_whole_device()?;
        play::whole_song(face.link, face.page.as_deref()?, face.chosen)?;
        let word = match face.link.kind {
            Kind::Track | Kind::Artist => dc_intl::tr("Play full song"),
            Kind::Episode | Kind::Show => dc_intl::tr("Play full episode"),
            Kind::Album => dc_intl::tr("Play full album"),
            Kind::Playlist => dc_intl::tr("Play full playlist"),
        };
        let part = face.part("whole");
        let button = div()
            .id(part.clone())
            .flex_none()
            .h(px(18.))
            .px(px(8.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .bg(white(0.16))
            .text_color(white(1.))
            .font_weight(FontWeight::MEDIUM)
            .child(word);
        if face.covered {
            return Some(button.into_any_element());
        }
        let link = face.link.clone();
        let button = self
            .card_stop(button, &part, 9., cx)
            .cursor_pointer()
            .hover(|style| style.bg(white(0.26)))
            .active(|style| style.bg(white(0.36)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.spotify_play_whole(&link, cx);
                cx.stop_propagation();
            }));
        let tip = Tip::body(Body::Text(dc_intl::msg!("spotify.plays-on", device = device).into()), Side::Top);
        Some(self.with_tip(part, tip, button, cx).into_any_element())
    }

    /// The songs of an album, an artist or a playlist. Only the rows in view are built.
    fn spotify_list(&self, face: &Face<'_>, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let radius = px((theme_radii().sm_or(8.) - 1.).max(0.));
        let frame = div()
            .id(face.part("list"))
            .parity("spotify-list")
            .relative()
            .h(px(height))
            .overflow_hidden()
            .rounded_b(radius)
            .bg(rgba(0x0000_002e));
        let Some(page) = &face.page else {
            if face.state != State::Usual {
                return frame;
            }
            // The rows that are on their way, quieter towards the end.
            let rows = (height / ROW).ceil() as usize;
            return frame.children((0..rows).map(|row| {
                let fade = 1. - row as f32 / rows as f32;
                div()
                    .absolute()
                    .top(px(LIST_PADDING + row as f32 * ROW))
                    .left(px(PADDING + 28.))
                    .h(px(ROW))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .w(px([150., 110., 180., 130.][row % 4]))
                            .h(px(10.))
                            .rounded(px(5.))
                            .bg(white(0.12 * fade)),
                    )
            }));
        };
        let furthest = furthest(page.tracks.len(), height);
        let scroll = self
            .spotify_cards
            .borrow()
            .cards
            .get(face.link)
            .map_or(0., |card| card.scroll.clamp(0., furthest));
        let first = ((scroll - LIST_PADDING) / ROW).floor().max(0.) as usize;
        let last = (((scroll + height) / ROW).ceil() as usize).min(page.tracks.len());
        let rows: Vec<_> = (first..last)
            .map(|index| {
                self.spotify_row(face, index, &page.tracks[index], cx)
                    .absolute()
                    .top(px(LIST_PADDING + index as f32 * ROW - scroll))
                    .left(px(LIST_PADDING))
                    .right(px(LIST_PADDING))
            })
            .collect();
        let thumb = (furthest > 0.).then(|| {
            let track = height - 8.;
            let size = (track * height / (height + furthest)).max(24.);
            div()
                .absolute()
                .right(px(2.))
                .top(px(4. + (track - size) * scroll / furthest))
                .w(px(3.))
                .h(px(size))
                .rounded(px(1.5))
                .bg(white(0.3))
        });
        let link = face.link.clone();
        frame
            .children(rows)
            .children(thumb)
            .when(furthest > 0. && !face.covered, |frame| {
                frame.on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                    let by = f32::from(event.delta.pixel_delta(window.line_height()).y);
                    let cards = this.spotify_cards.get_mut();
                    let Some(card) = cards.cards.get_mut(&link) else {
                        return;
                    };
                    let from = card.scroll.clamp(0., furthest);
                    card.scroll = (from - by).clamp(0., furthest);
                    // At either end the wheel moves the chat again.
                    if card.scroll != from {
                        this.wake_spotify_cards(cx);
                        cx.stop_propagation();
                    }
                }))
            })
    }

    fn spotify_row(
        &self,
        face: &Face<'_>,
        index: usize,
        track: &Track,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let chosen = index == face.chosen && face.sound.started();
        let active = chosen && (face.sound.playing || face.sound.loading);
        let playable = track.preview.is_some();
        let pressable = playable && !face.covered;
        let strength = if playable { 1. } else { 0.5 };
        let group = face.part(&format!("row-{index}"));
        let number = div()
            .text_size(px(12.))
            .line_height(px(16.))
            .font_features(tnum())
            .text_color(white(QUIET * strength))
            .map(|number| {
                if chosen {
                    number.child(glyph("clips_voice_on", 14., white(1.)))
                } else {
                    number.child((index + 1).to_string())
                }
            });
        // The number gives way to the play or pause glyph under the pointer.
        let lead = div()
            .relative()
            .flex_none()
            .w(px(28.))
            .h(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .map(|lead| {
                if !pressable {
                    return lead.child(number);
                }
                lead.child(number.group_hover(group.clone(), |style| style.opacity(0.)))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.)
                            .group_hover(group.clone(), |style| style.opacity(1.))
                            .child(glyph(
                                if active { "clips_pause" } else { "clips_play" },
                                14.,
                                white(1.),
                            )),
                    )
            });
        let names = div()
            .flex_1()
            .min_w(px(0.))
            .child(
                div()
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(if chosen {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(white(strength))
                    .child(track.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .line_height(px(14.))
                    .text_color(white(QUIET * strength))
                    .when(track.explicit, |line| line.child(explicit_mark()))
                    .child(div().min_w(px(0.)).truncate().child(track.artists.clone())),
            );
        let end = if playable {
            length(track)
        } else {
            dc_intl::tr("No preview").to_owned()
        };
        let row = div()
            .id(group.clone())
            .group(group)
            .h(px(ROW))
            .pr(px(8.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .gap(px(6.))
            .when(chosen, |row| row.bg(white(0.12)))
            .child(lead)
            .child(names)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_features(tnum())
                    .text_color(white(QUIET * strength))
                    .child(end),
            );
        if !pressable {
            return row;
        }
        let (link, near) = (face.link.clone(), face.link.clone());
        row.cursor_pointer()
            .hover(|style| style.bg(white(0.1)))
            .active(|style| style.bg(white(0.18)))
            .on_hover(cx.listener(move |this, inside: &bool, _, _| {
                if *inside {
                    this.spotify_prepare(&near, Some(index));
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if chosen {
                    this.spotify_toggle(&link, cx);
                } else {
                    this.spotify_play(&link, index, cx);
                }
                cx.stop_propagation();
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_scrolls_just_far_enough_to_show_the_song_that_plays() {
        let height = list_height(None);
        // In view already: the list stays.
        assert_eq!(scroll_to(0., height, 0), 0.);
        assert_eq!(scroll_to(30., height, 3), 30.);
        // Under the end, and over the start.
        let down = scroll_to(0., height, 8);
        assert_eq!(down, 9. * ROW + 2. * LIST_PADDING - height);
        assert_eq!(scroll_to(down, height, 1), ROW);
        assert!(down <= furthest(9, height));
    }
}
