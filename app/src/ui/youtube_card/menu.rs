//! The menu of a YouTube card: what the player offers for its video, in the app's own menu with its submenus.
//!
//! [`contents`] says what a page of it holds for what the player told last. A row the player offers nothing for is not
//! there: what YouTube's page does not have any more, or not for this video, leaves the menu and nothing else.

use super::session::{Clock, Session};
use super::view::menu_top;
use crate::ui::go_live::{menu_frame, separator};
use crate::ui::keyboard::Layer;
use crate::ui::motion::{PopKind, PopSide, Popout as _};
use crate::ui::plugin_hooks::media_playback_speed::format_rate;
use crate::ui::{Root, color, server_onboarding, settings};
use dc_webhost::youtube_player::Language;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, KeyDownEvent, MouseButton,
    MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, Window, deferred, div,
    prelude::*, px, svg,
};
use std::time::Instant;

pub(super) const ROW: f32 = 36.;
/// A separator with the room around it, and a panel's padding with its border.
const SEPARATOR: f32 = 17.;
const FRAME: f32 = 18.;
const WIDTH: f32 = 256.;
const SUBMENU_WIDTH: f32 = 224.;
/// Ten rows and a half: a longer list says that it goes on.
const SUBMENU_MOST: f32 = 10.5 * ROW + FRAME;
/// What a panel keeps from the window's edges, and a submenu from the row it hangs off.
const EDGE: f32 = 8.;
const AWAY: f32 = 4.;
/// The sizes of the captions' text, in the player's steps of a quarter.
const TEXT_SIZES: [i64; 5] = [-2, -1, 0, 2, 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Main,
    Quality,
    Speed,
    Subtitles,
    Translate,
    TextSize,
    Audio,
}

/// What a row does.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Act {
    /// A level of the player, or `auto`.
    Quality(String),
    Speed(f64),
    /// By its place among the tracks; `None` shows none.
    Captions(Option<usize>),
    Translate(Option<Language>),
    TextSize(i64),
    Audio(String),
    Stable(bool),
    Loop(bool),
    Stats(bool),
    /// With the second to start at.
    CopyLink(Option<u64>),
    Open(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    Separator,
    Opens(Page),
    /// One of several, and whether it is the one that counts.
    Picks(bool, Act),
    /// Turned on or off, and what a press does.
    Turns(bool, Act),
    Does(Act),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub label: String,
    /// What counts now, at the end of a row that opens a submenu.
    pub note: String,
    pub kind: Kind,
}

impl Entry {
    fn new(label: impl Into<String>, kind: Kind) -> Self {
        Self {
            label: label.into(),
            note: String::new(),
            kind,
        }
    }

    fn opens(label: &str, note: String, page: Page) -> Self {
        Self {
            note,
            ..Self::new(label, Kind::Opens(page))
        }
    }

    fn height(&self) -> f32 {
        match self.kind {
            Kind::Separator => SEPARATOR,
            _ => ROW,
        }
    }
}

/// "Auto", with what plays now in brackets while it counts.
fn auto(session: &Session) -> String {
    let auto = dc_intl::tr("Auto");
    match session.playing_quality() {
        Some(playing) if session.quality().is_none() => format!("{auto} ({playing})"),
        _ => auto.to_owned(),
    }
}

fn percent(size: i64) -> String {
    format!("{}%", 100 + 25 * size)
}

fn main_page(session: &Session, now: Instant) -> Vec<Entry> {
    let look = session.look(now);
    let details = session.details();
    let off = || dc_intl::tr("Off").to_owned();
    let mut rows = Vec::new();
    // An advertisement takes none of these, and they are the video's.
    if !matches!(look.clock, Clock::Ad { .. }) {
        if !details.qualities.is_empty() {
            let note = match session.quality() {
                Some(at) => details.qualities[at].label.clone(),
                None => auto(session),
            };
            rows.push(Entry::opens(dc_intl::tr("Quality"), note, Page::Quality));
        }
        if let Some(rate) = look.speed {
            let note = format_rate(rate as f32);
            rows.push(Entry::opens(dc_intl::tr("Playback speed"), note, Page::Speed));
        }
        if look.captions.is_some() {
            let track = session.track().map(|at| session.tracks()[at].name.clone());
            let note = match (track, session.translation()) {
                (Some(_), Some(language)) => language.name.clone(),
                (Some(track), None) => track,
                (None, _) => off(),
            };
            rows.push(Entry::opens(dc_intl::tr("Subtitles"), note, Page::Subtitles));
        }
        if details.audio.len() > 1 {
            let chosen = details.audio.iter().find(|track| track.chosen);
            let note = chosen.map(|track| track.name.clone()).unwrap_or_default();
            rows.push(Entry::opens(dc_intl::tr("Audio track"), note, Page::Audio));
        }
        // A live stream has no end to start again from.
        let looped = details.looped.filter(|_| !matches!(look.clock, Clock::Live));
        for (label, on, act) in [
            (dc_intl::tr("Stable volume"), details.stable, Act::Stable as fn(bool) -> Act),
            (dc_intl::tr("Loop"), looped, Act::Loop),
        ] {
            rows.extend(on.map(|on| Entry::new(label, Kind::Turns(on, act(!on)))));
        }
        if !rows.is_empty() {
            rows.push(Entry::new("", Kind::Separator));
        }
    }
    let at = match look.clock {
        Clock::Time { at, .. } => Some(at),
        Clock::Ad { .. } | Clock::Live => None,
    };
    rows.push(Entry::new(
        dc_intl::tr("Copy link"),
        Kind::Does(Act::CopyLink(None)),
    ));
    rows.extend(at.map(|at| {
        Entry::new(
            dc_intl::tr("Copy link at current time"),
            Kind::Does(Act::CopyLink(Some(at))),
        )
    }));
    rows.push(Entry::new(
        dc_intl::tr("Open on YouTube"),
        Kind::Does(Act::Open(at.unwrap_or(0))),
    ));
    rows.extend(details.stats.into_iter().flat_map(|on| {
        [
            Entry::new("", Kind::Separator),
            Entry::new(dc_intl::tr("Stats for nerds"), Kind::Turns(on, Act::Stats(!on))),
        ]
    }));
    rows
}

/// What applies to every language stands first: a video can have so many of them that nothing after them is seen.
fn subtitles(session: &Session) -> Vec<Entry> {
    let pick = |label: String, on: bool, track| {
        Entry::new(label, Kind::Picks(on, Act::Captions(track)))
    };
    let shown = session.track();
    let mut rows = Vec::new();
    if session.translates() {
        let note = session.translation().map(|language| language.name.clone());
        let note = note.unwrap_or_else(|| dc_intl::tr("Off").to_owned());
        rows.push(Entry::opens(dc_intl::tr("Auto-translate"), note, Page::Translate));
    }
    if let Some(size) = session.details().text {
        rows.push(Entry::opens(dc_intl::tr("Text size"), percent(size), Page::TextSize));
    }
    if !rows.is_empty() {
        rows.push(Entry::new("", Kind::Separator));
    }
    rows.push(pick(dc_intl::tr("Off").to_owned(), shown.is_none(), None));
    for (at, track) in session.tracks().iter().enumerate() {
        rows.push(pick(track.name.clone(), shown == Some(at), Some(at)));
    }
    rows
}

/// The rows of `page`. None when the player offers nothing there any more.
pub(super) fn contents(page: Page, session: &Session, now: Instant) -> Vec<Entry> {
    let look = session.look(now);
    let details = session.details();
    let ad = matches!(look.clock, Clock::Ad { .. });
    match page {
        Page::Main => main_page(session, now),
        _ if ad => Vec::new(),
        Page::Quality if details.qualities.is_empty() => Vec::new(),
        Page::Quality => {
            let chosen = session.quality();
            let automatic = Act::Quality("auto".to_owned());
            let first = Entry::new(auto(session), Kind::Picks(chosen.is_none(), automatic));
            let offered = details.qualities.iter().enumerate().map(|(at, quality)| {
                let act = Act::Quality(quality.level.clone());
                Entry::new(&quality.label, Kind::Picks(chosen == Some(at), act))
            });
            std::iter::once(first).chain(offered).collect()
        }
        Page::Speed => {
            let shown = look.speed;
            let rates = session.rates().iter().filter(|_| shown.is_some());
            rates
                .map(|rate| {
                    let on = shown == Some(*rate);
                    Entry::new(format_rate(*rate as f32), Kind::Picks(on, Act::Speed(*rate)))
                })
                .collect()
        }
        Page::Subtitles if look.captions.is_none() => Vec::new(),
        Page::Subtitles => subtitles(session),
        Page::Translate if !session.translates() => Vec::new(),
        Page::Translate => {
            let shown = session.translation();
            let off = Kind::Picks(shown.is_none(), Act::Translate(None));
            let languages = details.languages.iter().map(|language| {
                let act = Act::Translate(Some(language.clone()));
                Entry::new(&language.name, Kind::Picks(shown == Some(language), act))
            });
            std::iter::once(Entry::new(dc_intl::tr("Off"), off))
                .chain(languages)
                .collect()
        }
        Page::TextSize => match details.text {
            Some(now) => TEXT_SIZES
                .map(|size| {
                    Entry::new(percent(size), Kind::Picks(size == now, Act::TextSize(size)))
                })
                .into(),
            None => Vec::new(),
        },
        Page::Audio => {
            let tracks = details.audio.iter().filter(|_| details.audio.len() > 1);
            tracks
                .map(|track| {
                    let act = Act::Audio(track.id.clone());
                    Entry::new(&track.name, Kind::Picks(track.chosen, act))
                })
                .collect()
        }
    }
}

/// A link to the video `id`, starting at a second of it.
pub(super) fn link(id: &str, at: Option<u64>) -> String {
    match at {
        Some(at) => format!("https://youtu.be/{id}?t={at}"),
        None => format!("https://youtu.be/{id}"),
    }
}

/// An open panel. `row` is the row of the panel before it that it hangs off.
#[derive(Clone, Debug)]
pub(super) struct Panel {
    pub page: Page,
    row: usize,
    scroll: ScrollHandle,
}

/// The open menu: its panels from the first to the last submenu, and the button it hangs off.
#[derive(Clone, Debug)]
pub(super) struct Menu {
    button: &'static str,
    pub panels: Vec<Panel>,
}

/// Where a panel is in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

fn height(rows: &[Entry]) -> f32 {
    rows.iter().map(Entry::height).sum()
}

/// The height of a panel with `rows`, at most `most`: one that does not hold them all ends in the middle of a row, which
/// says that they go on.
fn panel_height(rows: &[Entry], most: f32) -> f32 {
    let all = height(rows) + FRAME;
    if all <= most {
        return all;
    }
    let mut end = FRAME;
    let mut cut = None;
    for row in rows {
        let half = end + row.height() / 2.;
        if half > most {
            break;
        }
        if row.kind != Kind::Separator {
            cut = Some(half);
        }
        end += row.height();
    }
    cut.unwrap_or(most)
}

/// Where the panels stand: the first under the button spanning `above..below` with its right edge at `right`, each of
/// the others level with the row it hangs off. A panel is its rows, the row of the panel before it that it hangs off
/// and how far it is scrolled.
fn places(
    panels: &[(&[Entry], usize, f32)],
    wide: f32,
    (above, below, right): (f32, f32, f32),
    window: (f32, f32),
) -> Vec<Place> {
    let (across, down) = window;
    let mut placed: Vec<Place> = Vec::new();
    for (depth, (rows, row, _)) in panels.iter().enumerate() {
        let most = down - 2. * EDGE;
        let most = if wide == WIDTH && depth == 0 { most } else { most.min(SUBMENU_MOST) };
        let height = panel_height(rows, most);
        let (width, left, top) = match (depth.checked_sub(1), placed.last()) {
            (Some(before), Some(beside)) => {
                let (rows, _, scrolled) = panels[before];
                let row = beside.top + self::height(&rows[..(*row).min(rows.len())]) - scrolled;
                let size = (SUBMENU_WIDTH, height);
                // One that hangs off a submenu goes on to the side that one went to, away from the menu.
                let leftwards = before > 0 && beside.left < placed[before - 1].left;
                let beside = (beside.left, beside.width);
                let (left, top) = submenu_place(beside, leftwards, row, size, window);
                (SUBMENU_WIDTH, left, top)
            }
            _ => {
                let left = (right.min(across - EDGE) - wide).max(EDGE);
                (wide, left, menu_top(above, below, height, down))
            }
        };
        placed.push(Place { left, top, width, height });
    }
    placed
}

/// The left and the top edge of a submenu of a panel from `left` on and `beside` wide: after it, or before it when
/// only there is room or it goes `leftwards`, its first row level with the row it hangs off, whose top is `row`, inside
/// the window.
fn submenu_place(
    (left, beside): (f32, f32),
    leftwards: bool,
    row: f32,
    (width, height): (f32, f32),
    (across, down): (f32, f32),
) -> (f32, f32) {
    let inset = FRAME / 2.;
    let after = left + beside - inset + AWAY;
    let before = left + inset - AWAY - width;
    let fits = after + width <= across - EDGE;
    let x = if before >= EDGE && (leftwards || !fits) {
        before
    } else {
        after
    };
    (
        x.min(across - EDGE - width).max(EDGE),
        row.min(down - EDGE - height).max(EDGE),
    )
}

fn panel_key(depth: usize) -> SharedString {
    format!("youtube-menu-{depth}").into()
}

pub(super) fn row_key(depth: usize, at: usize) -> String {
    format!("youtube-menu-{depth}-{at}")
}

impl Root {
    /// Opens the menu under `button` of the row with `page` as its first panel. The player says again what it offers.
    pub(super) fn youtube_open_menu(
        &mut self,
        button: &'static str,
        page: Page,
        cx: &mut Context<Self>,
    ) {
        self.tip = None;
        self.youtube_cards.borrow_mut().menu = Some(Menu {
            button,
            panels: Vec::new(),
        });
        self.youtube_open_page(0, page, 0, cx);
        self.youtube_do(|session, _| session.ask(), cx);
    }

    /// Opens `page` as panel `depth`, of row `row` of the panel before it. What was open there closes.
    fn youtube_open_page(&mut self, depth: usize, page: Page, row: usize, cx: &mut Context<Self>) {
        let mut cards = self.youtube_cards.borrow_mut();
        let picked = cards.session().and_then(|session| {
            let rows = contents(page, session, Instant::now());
            rows.iter().position(|row| matches!(row.kind, Kind::Picks(true, _)))
        });
        let Some(menu) = &mut cards.menu else {
            return;
        };
        if menu.panels.get(depth).is_some_and(|panel| panel.page == page) {
            menu.panels.truncate(depth + 1);
        } else {
            menu.panels.truncate(depth);
            let scroll = ScrollHandle::new();
            if let Some(picked) = picked {
                scroll.scroll_to_item(picked);
            }
            menu.panels.push(Panel { page, row, scroll });
        }
        drop(cards);
        cx.notify();
    }

    /// The keyboard goes to a row of the open menu.
    fn youtube_focus_row(&self, depth: usize, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.stop(&row_key(depth, at), cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Whether `at` is on one of the panels.
    fn youtube_in_menu(&self, at: Point<Pixels>) -> bool {
        let open = self.youtube_cards.borrow();
        let open = open.menu.as_ref().map_or(0, |menu| menu.panels.len());
        let anchors = self.tip_anchors.borrow();
        (0..open).any(|depth| {
            anchors
                .get(&panel_key(depth))
                .is_some_and(|bounds| bounds.contains(&at))
        })
    }

    pub(in crate::ui) fn youtube_menu_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (button, panels) = {
            let cards = self.youtube_cards.borrow();
            let menu = cards.menu.as_ref()?;
            let playing = cards.playing.as_ref()?;
            let id = if cards.full.is_some() {
                "full".to_owned()
            } else {
                playing.key.strip_prefix("embed:")?.replace(':', "-")
            };
            let now = Instant::now();
            // A panel the player has nothing for any more is not drawn, nor those after it.
            let panels: Vec<_> = menu
                .panels
                .iter()
                .map(|panel| (panel.clone(), contents(panel.page, &playing.session, now)))
                .take_while(|(_, rows)| !rows.is_empty())
                .collect();
            (format!("youtube-{id}-{}", menu.button), panels)
        };
        let button = self
            .tip_anchors
            .borrow()
            .get(&SharedString::from(button))
            .copied()?;
        let last = panels.len().checked_sub(1)?;
        let above = f32::from(button.top());
        let wide = match panels[0].0.page {
            Page::Main => WIDTH,
            _ => SUBMENU_WIDTH,
        };
        let sizes: Vec<_> = panels
            .iter()
            .map(|(panel, rows)| (&rows[..], panel.row, -f32::from(panel.scroll.offset().y)))
            .collect();
        let button = (above, f32::from(button.bottom()), f32::from(button.right()));
        let places = places(&sizes, wide, button, self.viewport);
        let opened: Vec<Option<usize>> = (1..=panels.len())
            .map(|next| panels.get(next).map(|(panel, _)| panel.row))
            .collect();
        let mut drawn = Vec::new();
        for (depth, (panel, rows)) in panels.into_iter().enumerate() {
            let place = places[depth];
            let children: Vec<_> = rows
                .into_iter()
                .enumerate()
                .map(|(at, row)| {
                    self.youtube_menu_row((depth, at), row, opened[depth] == Some(at), depth == last, cx)
                })
                .collect();
            let frame = menu_frame(panel_key(depth), color)
                .relative()
                .absolute()
                .left(px(place.left))
                .top(px(place.top))
                .w(px(place.width))
                .h(px(place.height))
                .child(self.anchor_probe(panel_key(depth)))
                .child(
                    div()
                        .id(SharedString::from(format!("youtube-menu-{depth}-rows")))
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&panel.scroll)
                        .flex()
                        .flex_col()
                        .children(children),
                );
            let frame = if depth == 0 {
                let from = if place.top > above {
                    PopSide::Top
                } else {
                    PopSide::Bottom
                };
                frame
                    .popout("youtube-menu", PopKind::Translate, from)
                    .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        // A press in a submenu is not outside of the menu.
                        if !this.youtube_in_menu(event.position)
                            && this.press_outside(Layer::YoutubeMenu, cx)
                            && event.button != MouseButton::Right
                        {
                            cx.stop_propagation();
                        }
                    }))
                    .into_any_element()
            } else {
                frame.into_any_element()
            };
            drawn.push(frame);
        }
        Some(
            deferred(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .children(drawn),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    /// `opened`: the submenu that shows hangs off this row. The arrow keys move among the rows of the `last` panel.
    fn youtube_menu_row(
        &self,
        (depth, at): (usize, usize),
        entry: Entry,
        opened: bool,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if entry.kind == Kind::Separator {
            return separator(color);
        }
        let key = row_key(depth, at);
        let focused = color("--interactive-background-hover");
        let text = |text: String| {
            div()
                .truncate()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .child(text)
        };
        let opens = match &entry.kind {
            Kind::Opens(page) => Some(*page),
            _ => None,
        };
        let row: Stateful<Div> = div()
            .id(SharedString::from(key.clone()))
            .relative()
            .h(px(ROW))
            .flex_none()
            .p(px(8.))
            .rounded(px(2.))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(opened, |row| row.bg(focused).rounded(px(4.)))
            .hover(move |style| style.bg(focused).rounded(px(4.)))
            .when(cfg!(feature = "capture"), |row| {
                row.child(self.anchor_probe(key.clone()))
            })
            // The label has its whole width as long as the note leaves it, and the note is cut first.
            .child(
                text(entry.label)
                    .flex_grow(1.)
                    .flex_shrink(if entry.note.is_empty() { 1. } else { 0. })
                    .min_w(px(0.))
                    .text_color(color("--text-strong")),
            )
            .when(!entry.note.is_empty(), |row| {
                row.child(
                    text(entry.note)
                        .flex_shrink(1.)
                        .min_w(px(0.))
                        .text_color(color("--text-muted")),
                )
            })
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if !*inside {
                    return;
                }
                match opens {
                    Some(page) => this.youtube_open_page(depth + 1, page, at, cx),
                    None => {
                        if let Some(menu) = &mut this.youtube_cards.borrow_mut().menu {
                            menu.panels.truncate(depth + 1);
                        }
                        cx.notify();
                    }
                }
            }));
        let row = match entry.kind {
            Kind::Separator => row,
            Kind::Opens(page) => row
                .child(
                    svg()
                        .path("icons/menu_caret.svg")
                        .size(px(20.))
                        .flex_none()
                        .text_color(color("--text-muted")),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.youtube_open_page(depth + 1, page, at, cx);
                    if this.keyboard_mode() {
                        this.youtube_focus_row(depth + 1, 0, window, cx);
                    }
                })),
            Kind::Picks(on, act) => row
                .child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .child(settings::radio_dot(on)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.youtube_act(act.clone(), cx);
                })),
            Kind::Turns(on, act) => row
                .child(
                    div()
                        .flex_none()
                        .child(server_onboarding::checkbox(on, false)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.youtube_act(act.clone(), cx);
                })),
            Kind::Does(act) => row.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.youtube_act(act.clone(), cx);
            })),
        };
        let row = row.on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            match (event.keystroke.key.as_str(), opens) {
                ("right", Some(page)) => {
                    this.youtube_open_page(depth + 1, page, at, cx);
                    this.youtube_focus_row(depth + 1, 0, window, cx);
                }
                ("left", _) if depth > 0 => {
                    let parent = {
                        let mut cards = this.youtube_cards.borrow_mut();
                        let Some(menu) = &mut cards.menu else {
                            return;
                        };
                        let parent = menu.panels.get(depth).map_or(0, |panel| panel.row);
                        menu.panels.truncate(depth);
                        parent
                    };
                    this.youtube_focus_row(depth - 1, parent, window, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
        }));
        if last {
            self.menu_stop(row, &key, focused, cx).into_any_element()
        } else {
            row.into_any_element()
        }
    }

    /// A row of the menu was pressed. What is turned on or off leaves the menu open, everything else closes it.
    pub(super) fn youtube_act(&mut self, act: Act, cx: &mut Context<Self>) {
        if !matches!(act, Act::Stable(_) | Act::Loop(_) | Act::Stats(_)) {
            self.youtube_menu_close();
        }
        cx.notify();
        let at = match act {
            Act::CopyLink(at) => at,
            Act::Open(at) => Some(at),
            act => return self.youtube_do(|session, _| session.act(act), cx),
        };
        let id = {
            let cards = self.youtube_cards.borrow();
            let Some(playing) = &cards.playing else {
                return;
            };
            // A playlist goes on to videos the message does not name.
            let now = playing.session.details().video.clone();
            now.filter(|_| playing.video.playlist())
                .unwrap_or_else(|| playing.video.id.clone())
        };
        if let Act::CopyLink(_) = act {
            self.youtube_copy(link(&id, at), cx);
            return;
        }
        if at.is_some() {
            self.youtube_pause();
        }
        let page = match at {
            Some(at @ 1..) => format!("https://www.youtube.com/watch?v={id}&t={at}s"),
            _ => format!("https://www.youtube.com/watch?v={id}"),
        };
        self.youtube_leave_for(&page, cx);
    }

    /// A capture run shares its clipboard and its browser with the visible desktop, so it only says what it would do.
    #[cfg(all(feature = "capture", not(test)))]
    fn youtube_copy(&mut self, link: String, cx: &mut Context<Self>) {
        self.youtube_cards.borrow_mut().write(format!("= copies {link}"));
        self.show_success_toast(dc_intl::tr("Link Copied!").into(), cx);
    }

    #[cfg(not(all(feature = "capture", not(test))))]
    fn youtube_copy(&mut self, link: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
        self.show_success_toast(dc_intl::tr("Link Copied!").into(), cx);
    }

    #[cfg(all(feature = "capture", not(test)))]
    fn youtube_leave_for(&mut self, page: &str, _: &mut Context<Self>) {
        self.youtube_cards.borrow_mut().write(format!("= opens {page}"));
    }

    #[cfg(not(all(feature = "capture", not(test))))]
    fn youtube_leave_for(&mut self, page: &str, cx: &mut Context<Self>) {
        self.follow_link(page, page, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_webhost::youtube_player::{AudioTrack, Details, Info, ORIGINS, Quality, Report, Track};
    use serde_json::json;

    fn quality(level: &str, label: &str) -> Quality {
        Quality {
            level: level.to_owned(),
            label: label.to_owned(),
        }
    }

    fn language(code: &str, name: &str) -> Language {
        Language {
            code: code.to_owned(),
            name: name.to_owned(),
        }
    }

    fn all() -> Details {
        let audio = |id: &str, name: &str, chosen| AudioTrack {
            id: id.to_owned(),
            name: name.to_owned(),
            chosen,
        };
        Details {
            qualities: vec![
                quality("hd1080", "1080p60"),
                quality("hd720", "720p60"),
                quality("large", "480p"),
            ],
            wish: Some("auto".to_owned()),
            quality: Some("hd720".to_owned()),
            audio: vec![audio("en.4", "English original", true), audio("fr.3", "French", false)],
            languages: vec![language("tr", "Turkish")],
            text: Some(0),
            stable: Some(true),
            looped: Some(false),
            stats: Some(false),
            ..Details::default()
        }
    }

    /// A session of a video of 200 seconds at its 52nd that offers `details`, with captions in two languages.
    fn session(details: Details) -> (Session, Instant) {
        let now = Instant::now();
        let mut session = Session::new(true, true);
        let info = Info {
            state: Some(2),
            position: Some(52.4),
            duration: Some(200.),
            playing_duration: Some(200.),
            rate: Some(1.),
            rates: Some(vec![0.5, 1., 2.]),
            live: Some(false),
            ..Info::default()
        };
        let track = |code: &str, name: &str| Track {
            name: name.to_owned(),
            track: json!({"languageCode": code, "is_translateable": true}),
        };
        let tracks = vec![track("en", "English"), track("de", "German (auto-generated)")];
        for report in [
            Report::Info(Box::new(info)),
            Report::Captions(tracks),
            Report::Details(Box::new(details)),
        ] {
            session.hear(ORIGINS[0], report, now);
        }
        (session, now)
    }

    fn told(rows: &[Entry]) -> Vec<String> {
        rows.iter()
            .map(|row| match &row.kind {
                Kind::Separator => "-".to_owned(),
                Kind::Opens(_) => format!("{} > {}", row.label, row.note),
                Kind::Picks(on, _) | Kind::Turns(on, _) => {
                    format!("{} {}", if *on { "[x]" } else { "[ ]" }, row.label)
                }
                Kind::Does(_) => row.label.clone(),
            })
            .collect()
    }

    #[test]
    fn the_menu_has_everything_the_player_offers() {
        let (session, now) = session(all());
        assert_eq!(
            told(&contents(Page::Main, &session, now)),
            [
                "Quality > Auto (720p60)",
                "Playback speed > 1x",
                "Subtitles > Off",
                "Audio track > English original",
                "[x] Stable volume",
                "[ ] Loop",
                "-",
                "Copy link",
                "Copy link at current time",
                "Open on YouTube",
                "-",
                "[ ] Stats for nerds",
            ]
        );
        let pages = [
            (Page::Quality, vec!["[x] Auto (720p60)", "[ ] 1080p60", "[ ] 720p60", "[ ] 480p"]),
            (Page::Speed, vec!["[ ] 0.5x", "[x] 1x", "[ ] 2x"]),
            (
                Page::Subtitles,
                vec![
                    "Auto-translate > Off",
                    "Text size > 100%",
                    "-",
                    "[x] Off",
                    "[ ] English",
                    "[ ] German (auto-generated)",
                ],
            ),
            (Page::Translate, vec!["[x] Off", "[ ] Turkish"]),
            (Page::TextSize, vec!["[ ] 50%", "[ ] 75%", "[x] 100%", "[ ] 150%", "[ ] 200%"]),
            (Page::Audio, vec!["[x] English original", "[ ] French"]),
        ];
        for (page, rows) in pages {
            assert_eq!(told(&contents(page, &session, now)), rows, "{page:?}");
        }
    }

    #[test]
    fn what_was_chosen_is_marked_at_once() {
        let (mut session, now) = session(all());
        for act in [
            Act::Quality("hd1080".to_owned()),
            Act::Captions(Some(1)),
            Act::Translate(Some(language("tr", "Turkish"))),
            Act::TextSize(2),
            Act::Audio("fr.3".to_owned()),
            Act::Stable(false),
            Act::Loop(true),
        ] {
            session.act(act);
        }
        let main = told(&contents(Page::Main, &session, now));
        for row in [
            "Quality > 1080p60",
            "Subtitles > Turkish",
            "Audio track > French",
            "[ ] Stable volume",
            "[x] Loop",
        ] {
            assert!(main.contains(&row.to_owned()), "{row} in {main:?}");
        }
        let rows = |page| told(&contents(page, &session, now));
        // Without Auto nothing stands behind its name.
        assert_eq!(rows(Page::Quality)[..2], ["[ ] Auto", "[x] 1080p60"]);
        assert_eq!(rows(Page::Subtitles)[5], "[x] German (auto-generated)");
        assert_eq!(rows(Page::Translate), ["[ ] Off", "[x] Turkish"]);
        assert_eq!(rows(Page::TextSize)[3], "[x] 150%");
    }

    #[test]
    fn what_the_player_does_not_offer_is_not_there() {
        // YouTube's page without any of the functions our script asks: the card is as it is without the script.
        let (session, now) = session(Details::default());
        assert_eq!(
            told(&contents(Page::Main, &session, now)),
            [
                "Playback speed > 1x",
                "Subtitles > Off",
                "-",
                "Copy link",
                "Copy link at current time",
                "Open on YouTube",
            ]
        );
        for page in [Page::Quality, Page::Audio, Page::Translate, Page::TextSize] {
            assert_eq!(contents(page, &session, now), [], "{page:?}");
        }
        assert_eq!(contents(Page::Subtitles, &session, now).len(), 3);
        // One audio track is nothing to choose from.
        let mut one = all();
        one.audio.truncate(1);
        let (session, now) = self::session(one);
        let main = told(&contents(Page::Main, &session, now));
        assert!(!main.iter().any(|row| row.starts_with("Audio")));
        assert_eq!(contents(Page::Audio, &session, now), []);
    }

    #[test]
    fn an_advertisement_and_a_live_stream_leave_what_works_there() {
        let (mut session, now) = session(all());
        session.hear(ORIGINS[0], Report::AdState(1), now);
        let rows = ["Copy link", "Open on YouTube", "-", "[ ] Stats for nerds"];
        assert_eq!(told(&contents(Page::Main, &session, now)), rows);
        for page in [Page::Quality, Page::Speed, Page::Subtitles, Page::Audio, Page::TextSize] {
            assert_eq!(contents(page, &session, now), [], "{page:?}");
        }
        let (mut session, now) = self::session(all());
        let live = Info {
            live: Some(true),
            ..Info::default()
        };
        session.hear(ORIGINS[0], Report::Info(Box::new(live)), now);
        let main = told(&contents(Page::Main, &session, now));
        assert!(main[0].starts_with("Quality") && main[1].starts_with("Subtitles"));
        for row in ["Copy link at current time", "[ ] Loop"] {
            assert!(!main.contains(&row.to_owned()), "{row}");
        }
    }

    #[test]
    fn links_name_the_video_and_the_second() {
        assert_eq!(link("dQw4w9WgXcQ", None), "https://youtu.be/dQw4w9WgXcQ");
        assert_eq!(link("dQw4w9WgXcQ", Some(52)), "https://youtu.be/dQw4w9WgXcQ?t=52");
        let (session, now) = session(all());
        let rows = contents(Page::Main, &session, now);
        let acts: Vec<_> = rows
            .iter()
            .filter_map(|row| match &row.kind {
                Kind::Does(act) => Some(act),
                _ => None,
            })
            .collect();
        assert_eq!(acts, [&Act::CopyLink(None), &Act::CopyLink(Some(52)), &Act::Open(52)]);
    }

    #[test]
    fn a_panel_too_long_for_its_rows_ends_in_the_middle_of_one() {
        let row = || Entry::new("row", Kind::Opens(Page::Quality));
        let mut rows = vec![row(); 40];
        assert_eq!(panel_height(&rows, SUBMENU_MOST), FRAME + 10.5 * ROW);
        rows[2] = Entry::new("", Kind::Separator);
        let cut = FRAME + 2. * ROW + SEPARATOR + 7.5 * ROW;
        assert_eq!(panel_height(&rows, SUBMENU_MOST), cut);
        assert_eq!(panel_height(&rows[..4], SUBMENU_MOST), FRAME + 3. * ROW + SEPARATOR);
        assert_eq!(panel_height(&rows, 20.), 20.);
    }

    #[test]
    fn the_panels_stand_side_by_side_inside_the_window() {
        let rows = vec![Entry::new("row", Kind::Opens(Page::Quality)); 10];
        let long = vec![Entry::new("row", Kind::Opens(Page::Quality)); 60];
        let panels = [(&rows[..], 0, 0.), (&rows[..3], 2, 0.), (&long[..], 1, 0.)];
        let placed = places(&panels, WIDTH, (200., 228., 700.), (1280., 720.));
        assert_eq!((placed[0].left, placed[0].top), (444., 236.));
        assert_eq!(placed[0].height, 378.);
        // Level with the third row, a little over the edge of the menu as the app's other submenus are.
        assert_eq!((placed[1].left, placed[1].top), (695., 236. + 72.));
        assert_eq!(placed[2].left, 695. + SUBMENU_WIDTH - 5.);
        assert_eq!(placed[2].height, SUBMENU_MOST);
        // The row moves with its panel's list.
        let scrolled = [(&rows[..], 0, 36.), (&rows[..3], 2, 0.)];
        assert_eq!(places(&scrolled, WIDTH, (200., 228., 700.), (1280., 720.))[1].top, 236. + 36.);
        // At the right edge they open to the left, and in a window with room for neither they stay inside.
        let placed = places(&panels, WIDTH, (200., 228., 1270.), (1280., 720.));
        assert!(placed[1].left < placed[0].left && placed[2].left < placed[1].left);
        for window in [(1280., 720.), (420., 300.), (300., 200.)] {
            for place in places(&panels, WIDTH, (100., 128., 290.), window) {
                assert!(place.left >= EDGE && place.top >= EDGE, "{place:?} in {window:?}");
                assert!(place.left + place.width <= window.0 - EDGE + 0.1, "{place:?}");
                assert!(place.top + place.height <= window.1 - EDGE + 0.1, "{place:?}");
            }
        }
    }
}
