//! The leaderboard widget (`LEADERBOARD` of module 220744, stylesheets 219047, 870087, 189043, 515746, 848966 and
//! 460614): the podium, the ranking, the current user's own row and the widget in full.

use dc_state::local_time::ToLocal as _;
use super::super::modal::{self, Tone};
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color, full_profile, icon, motion, settings, threads, timestamps};
use super::Modal;
use super::data::{Entry, Leaderboard, Stat, Status, WidgetData};
use super::games::{HubGame, PEOPLE, requirement_words};
use super::page::{Card, Empty, Place, failed, loading, one_line, text};
use chrono::{DateTime, Local, Utc};
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ScrollHandle, SharedString, Window, deferred,
    div, img, linear_color_stop, linear_gradient, prelude::*, px,
};
use std::borrow::Cow;
use std::sync::Arc;

const DAY_MS: i64 = 86_400_000;
const WEEK_MS: i64 = 7 * DAY_MS;
/// The ranking shows this many, and the current user's row after them.
const SHOWN: usize = 20;
const LIST_HEIGHT: f32 = 320.;
const MODAL_LIST_HEIGHT: f32 = 560.;
const LIST_PADDING: f32 = 8.;
/// `hasBottomBar`: room under the ranking for the bar over its end.
const BAR_ROOM: f32 = 64.;
const PODIUM_HEIGHT: f32 = 230.;
const PODIUM_BACKGROUND: &str = "https://discord.com/assets/df4c2af7174fe116.png";
const ROW_GAP: f32 = 8.;
/// `@container (max-width: 450px)`: no games beside the metric.
const GAMES_FROM: f32 = 450.;
const GAMES_WIDTH: f32 = 80.;
/// `--space-64` and `--space-24`: the fade under a floating row.
const FADE: f32 = 88.;
pub(super) const EMPTY_LEADERBOARD: &str =
    "58e54efe82f33e76cc9388d9907b1684625b43f15aa5bc7f85752f0f3d4e9be7.svg";
/// The medals of modules 83827 and 125858 and of `ek` and `eR`, at twice their size.
pub(super) const FIRST_MEDAL: &str =
    "40875baf2ee95e3a3565c352102de84f40e14d109c20f9624b5121b8bd26cf71.png";
pub(super) const WINNER_MEDAL: &str =
    "8f5f221111fa3615d69d879043b508468a28555a8f79f1d8c2c72c02d341f6cd.png";
pub(super) const SECOND_MEDAL: &str =
    "61de4c8a747fbce4c3772d27eeffbea00e3f3fbefd2a972d9d25b96d7116f042.png";
pub(super) const THIRD_MEDAL: &str =
    "4b18fe6b4c48532112a9ea66da62f20f7690a0de57378da9d92f091eba06f2f5.png";

/// What kept the current user out of the ranking when the bar under it appeared (`tN`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Joined {
    seen: bool,
    requirement: bool,
    invisible: bool,
}

fn stat_copy(stat: Stat) -> (&'static str, &'static str) {
    let (name, question) = match stat {
        Stat::Hours => ("8aHNu0", "A+HRrQ"),
        Stat::Days => ("ZwDYuP", "9FItmd"),
        Stat::Games => ("JeFo7p", "GXDPol"),
        Stat::Unknown => ("btBTIw", "H8RhX0"),
    };
    (dc_intl::t(name), dc_intl::t(question))
}

fn is_empty(board: &Leaderboard) -> bool {
    (board.entries.len() as u64) < PEOPLE
}

fn name_of(board: &Leaderboard) -> &'static str {
    stat_copy(if is_empty(board) {
        Stat::Unknown
    } else {
        board.stat
    })
    .0
}

/// `e_`: the last day of the week has been counted, so the first three stand on the podium.
fn has_podium(board: &Leaderboard) -> bool {
    !is_empty(board) && board.day == Some((board.week_start * 1000).div_euclid(DAY_MS) + 6)
}

/// `e5`: someone who does not share is not ranked for themselves; the ones after them move up.
fn seen_by(board: &Leaderboard, me: Option<Id>, shares: bool) -> Cow<'_, Leaderboard> {
    let Some(me) = me.filter(|me| !shares && board.entries.iter().any(|entry| entry.user == *me))
    else {
        return Cow::Borrowed(board);
    };
    let mut seen = board.clone();
    seen.entries.retain(|entry| entry.user != me);
    for (index, entry) in seen.entries.iter_mut().enumerate() {
        entry.rank = index as u64 + 1;
    }
    Cow::Owned(seen)
}

/// The entries drawn: the first twenty, and the current user's own.
fn shown(entries: &[Entry], me: Option<Id>) -> Vec<&Entry> {
    let mut shown: Vec<&Entry> = entries.iter().take(SHOWN).collect();
    shown.extend(
        entries
            .iter()
            .skip(SHOWN)
            .find(|entry| Some(entry.user) == me),
    );
    shown
}

/// `eO` and `eB`: a time played, in words or short.
fn played(seconds: f64, short: bool) -> String {
    let minutes = (seconds.max(0.) / 60.).floor() as u64;
    let (hours, minutes) = (minutes / 60, minutes % 60);
    let keys = if short {
        ["bgQf2H", "D/HToK", "fvtrHn"]
    } else {
        ["DdzvGL", "+QfOQs", "6Y8H0A"]
    };
    match (hours, minutes) {
        (0, minutes) => dc_intl::format(keys[0], &[("minutes", minutes.into())]),
        (hours, 0) => dc_intl::format(keys[1], &[("hours", hours.into())]),
        (hours, minutes) => dc_intl::format(
            keys[2],
            &[("hours", hours.into()), ("minutes", minutes.into())],
        ),
    }
}

#[derive(Debug, PartialEq)]
struct Metric {
    primary: String,
    secondary: Option<String>,
    short: Option<String>,
}

fn metric(entry: &Entry, stat: Stat) -> Metric {
    let with_time = |primary: String| Metric {
        primary,
        secondary: Some(played(entry.seconds, false)),
        short: Some(played(entry.seconds, true)),
    };
    let value = entry.value.max(0.) as u64;
    match stat {
        Stat::Days => with_time(dc_intl::format("k2UNz+", &[("days", value.into())])),
        Stat::Games => with_time(dc_intl::format("rgpc8E", &[("count", value.into())])),
        Stat::Hours => Metric {
            primary: played(entry.value / 1000., true),
            secondary: None,
            short: None,
        },
        Stat::Unknown => Metric {
            primary: "\u{2014}".to_owned(),
            secondary: None,
            short: None,
        },
    }
}

/// `to`: the games drawn of `count`, and how many the last tile stands for.
fn stacked(games: &[HubGame], count: usize) -> (Vec<&HubGame>, usize) {
    let most = if count > 3 { 2 } else { 3 };
    let drawn: Vec<&HubGame> = games
        .iter()
        .filter(|game| game.icon.is_some() || game.loading)
        .take(most)
        .collect();
    let more = count.saturating_sub(drawn.len());
    (drawn, more)
}

/// `th`: which games were played.
fn games_words(games: &[HubGame], count: usize) -> String {
    let name = |index: usize| games[index].name.as_str().into();
    match (games.len(), count) {
        (0, _) => dc_intl::t("7CrlYb").to_owned(),
        (1, _) => dc_intl::format("dbNpK0", &[("firstGame", name(0))]),
        (2, 2) => dc_intl::format("tqVg4M", &[("firstGame", name(0)), ("secondGame", name(1))]),
        (3, 3) => dc_intl::format(
            "7h8GUv",
            &[
                ("firstGame", name(0)),
                ("secondGame", name(1)),
                ("thirdGame", name(2)),
            ],
        ),
        _ => dc_intl::format(
            "bxcrSz",
            &[
                ("firstGame", name(0)),
                ("secondGame", name(1)),
                ("otherCount", (count.saturating_sub(2) as u64).into()),
            ],
        ),
    }
}

/// Where the current user's row has gone when the list has scrolled past it (`ee`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Away {
    Top,
    Bottom,
}

/// `top` and `height` of the row in the content, of which `viewport` pixels show from `scrolled` on.
pub(super) fn away(top: f32, height: f32, scrolled: f32, viewport: f32) -> Option<Away> {
    let above = (scrolled - top).max(0.);
    let below = (top + height - scrolled - viewport).max(0.);
    if above + below <= 1. {
        None
    } else if above > below {
        Some(Away::Top)
    } else {
        Some(Away::Bottom)
    }
}

/// The scroll offset that puts the row in the middle (`scrollToUserRow`).
pub(super) fn centred(top: f32, height: f32, viewport: f32, content: f32) -> f32 {
    (top - (viewport - height) / 2.).clamp(0., (content - viewport).max(0.))
}

/// The week's end and what the badge beside the title says of it at `now` (`tB`).
fn badge(week_start: i64, now: i64) -> (i64, bool, String) {
    let end = week_start * 1000 + WEEK_MS;
    let left = end - now;
    if left <= 0 {
        return (end, true, dc_intl::t("J8r/7L").to_owned());
    }
    let days = (left + DAY_MS - 1).div_euclid(DAY_MS) as u64;
    (
        end,
        false,
        dc_intl::format("PuaR+2", &[("days", days.into())]),
    )
}

fn local(millis: i64) -> Option<DateTime<Local>> {
    DateTime::<Utc>::from_timestamp_millis(millis).map(|time| time.to_local())
}

/// `endDate`: in the calendar's words while it is less than two days away.
fn end_words(end: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = (end.date_naive() - now.date_naive()).num_days();
    if days < 2 {
        timestamps::calendar_time(end, now, false).to_lowercase()
    } else {
        timestamps::long("L LT", &end).to_lowercase()
    }
}

/// `ez`, `e$` and `eq`: a podium card's outline, tint and border.
struct CardArt {
    size: (f32, f32),
    path: &'static str,
    tint: (&'static str, &'static str),
    border: [f32; 4],
    colors: [&'static str; 3],
    end: f32,
    glow: bool,
}

const SIDE_PATH: &str = "M0 4C0 1.79086 1.79086 0 4 0H92C94.2091 0 96 1.79086 96 4V126.289C96 127.726 95.2299 129.052 93.9823 129.764L49.9823 154.869C48.7537 155.57 47.2463 155.57 46.0177 154.869L2.01767 129.764C0.770119 129.052 0 127.726 0 126.289V4Z";

const CARDS: [CardArt; 3] = [
    CardArt {
        size: (156., 223.524),
        path: "M18 22C18 19.7909 19.7909 18 22 18H134C136.209 18 138 19.7909 138 22V173.402C138 174.915 137.147 176.298 135.795 176.977L79.7951 205.099C78.6656 205.666 77.3344 205.666 76.2049 205.099L20.2049 176.977C18.8532 176.298 18 174.915 18 173.402V22Z",
        tint: ("translate(78 18) rotate(90) scale(188 120)", "#FFB06F"),
        border: [25.435, 18., 64.37, 211.909],
        colors: ["#E3C784", "#846416", "#D0B679"],
        end: 0.916,
        glow: true,
    },
    CardArt {
        size: (96., 155.395),
        path: SIDE_PATH,
        tint: ("matrix(-2.656 156 -130.577 -2.879 48 0)", "#8993FA"),
        border: [5.948, 0., 38.463, 160.535],
        colors: ["#D7E7F1", "#5884A0", "#D7E7F1"],
        end: 1.,
        glow: false,
    },
    CardArt {
        size: (96., 155.395),
        path: SIDE_PATH,
        tint: ("matrix(0 156 -85.016 -17.4 48 0)", "#FF6831"),
        border: [6.204, -9.81, 32.417, 135.978],
        colors: ["#FFB97B", "#A96830", "#FFB97B"],
        end: 0.916,
        glow: false,
    },
];

const GLOW: &str = concat!(
    r#"<filter id="glow" x="0" y="0" width="156" height="223.524" filterUnits="userSpaceOnUse" color-interpolation-filters="sRGB">"#,
    r#"<feColorMatrix in="SourceAlpha" type="matrix" values="0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 127 0" result="hard"/>"#,
    r#"<feGaussianBlur in="hard" stdDeviation="9"/><feComposite in2="hard" operator="out"/>"#,
    r#"<feColorMatrix type="matrix" values="0 0 0 0 0.961 0 0 0 0 0.601 0 0 0 0 0.098 0 0 0 0.41 0" result="outer"/>"#,
    r#"<feGaussianBlur in="hard" stdDeviation="2.5"/><feComposite in2="hard" operator="out"/>"#,
    r#"<feColorMatrix type="matrix" values="0 0 0 0 1 0 0 0 0 0.881 0 0 0 0 0.713 0 0 0 0.35 0" result="highlight"/>"#,
    r#"<feGaussianBlur in="hard" stdDeviation="7.5"/><feComposite in2="hard" operator="arithmetic" k2="-1" k3="1"/>"#,
    r#"<feColorMatrix type="matrix" values="0 0 0 0 0.961 0 0 0 0 0.299 0 0 0 0 0.098 0 0 0 0.21 0" result="inner"/>"#,
    r#"<feMerge><feMergeNode in="outer"/><feMergeNode in="highlight"/><feMergeNode in="SourceGraphic"/><feMergeNode in="inner"/></feMerge>"#,
    "</filter>",
);

/// `eY`: the card on a surface of `surface` (`#rrggbb`).
fn card_svg(art: &CardArt, surface: &str) -> String {
    let (width, height) = art.size;
    let [x1, y1, x2, y2] = art.border;
    let [from, middle, to] = art.colors;
    let (transform, tint) = art.tint;
    let (path, end) = (art.path, art.end);
    let (glow, filter) = if art.glow {
        (GLOW, r#" filter="url(#glow)""#)
    } else {
        ("", "")
    };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" fill="none"><defs>{glow}<radialGradient id="tint" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="{transform}"><stop stop-color="{tint}"/><stop offset="1" stop-color="{tint}" stop-opacity="0"/></radialGradient><linearGradient id="border" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" gradientUnits="userSpaceOnUse"><stop stop-color="{from}"/><stop offset="0.514" stop-color="{middle}"/><stop offset="1" stop-color="{to}" stop-opacity="{end}"/></linearGradient><clipPath id="inside"><path d="{path}"/></clipPath></defs><g{filter}><path d="{path}" fill="{surface}"/><path d="{path}" fill="url(#tint)" fill-opacity="0.25"/><path d="{path}" stroke="url(#border)" stroke-width="2" clip-path="url(#inside)"/></g></svg>"##
    )
}

/// The card at twice its size.
fn card_png(svg: &str) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    const SCALE: f32 = 2.;
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let side = |length: f32| (length * SCALE).ceil() as u32;
    let mut pixmap = tiny_skia::Pixmap::new(side(tree.size().width()), side(tree.size().height()))?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(SCALE, SCALE),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().ok()
}

/// The own row's background: a breath of blurple from the left over the raised surface.
pub(super) fn own_row(element: gpui::Div) -> gpui::Div {
    let blurple = gpui::rgba(0x5865_f21a);
    element
        .relative()
        .rounded(px(super::super::theme_radius(8.)))
        .bg(settings::client_theme::solid(
            "--background-surface-highest",
        ))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(super::super::theme_radius(8.)))
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(blurple, 0.),
                    linear_color_stop(gpui::Rgba { a: 0., ..blurple }, 1.),
                )),
        )
}

/// `Y`: the end of a list fades into the card under what lies over it.
pub(super) fn fade(top: bool) -> gpui::Div {
    let surface = settings::client_theme::solid("--background-surface-high");
    let middle = gpui::Rgba { a: 0.6, ..surface };
    let from = |a, b| {
        linear_gradient(
            if top { 180. } else { 0. },
            linear_color_stop(a, 0.),
            linear_color_stop(b, 1.),
        )
    };
    // Three stops: 60% of the surface at 68% of the way.
    let near = div().h(px(FADE * 0.68)).bg(from(surface, middle));
    let far = div()
        .h(px(FADE * 0.32))
        .bg(from(middle, gpui::Rgba { a: 0., ..surface }));
    let parts = if top { [near, far] } else { [far, near] };
    div()
        .absolute()
        .left_0()
        .right_0()
        .when(top, |fade| fade.top_0())
        .when(!top, |fade| fade.bottom_0())
        .flex()
        .flex_col()
        .children(parts)
}

/// What one ranking is drawn with.
struct Table<'a> {
    place: &'a Place<'a>,
    board: &'a Leaderboard,
    me: Option<Id>,
    /// The card's or the dialog's inner width.
    width: f32,
    /// Of the widest metric, so the columns line up.
    metric: f32,
    in_modal: bool,
}

impl Table<'_> {
    /// The key of the ranking's scroll handle.
    fn list_key(&self) -> String {
        list_key(&self.place.widget.id, self.in_modal)
    }
}

fn list_key(widget: &str, in_modal: bool) -> String {
    if in_modal {
        format!("{widget}:modal")
    } else {
        widget.to_owned()
    }
}

fn row_height(two_lines: bool) -> f32 {
    2. * LIST_PADDING + if two_lines { 34. } else { 32. }
}

impl Root {
    fn hub_me(&self) -> Option<Id> {
        self.stores.me().map(|me| me.id)
    }

    /// The board as the current user sees it; `None` until their consents are known.
    fn hub_board<'a>(&self, guild: Id, board: &'a Leaderboard) -> Option<Cow<'a, Leaderboard>> {
        let sharing = self.server_hub_sharing(guild);
        sharing.personalization?;
        Some(seen_by(
            board,
            self.hub_me(),
            sharing.requirement().is_none(),
        ))
    }

    /// Before each frame: what the bar under a ranking said when it appeared, and the lists' scroll handles.
    pub(super) fn prepare_server_hub_leaderboard(&mut self, guild: Id) {
        let Some(space) = self.server_hub.space(guild) else {
            return;
        };
        let me = self.hub_me();
        let mut unranked = false;
        let mut keys = Vec::new();
        for widget in &space.widgets {
            let hydration = self.server_hub.hydration(guild, &widget.id);
            if let Some(WidgetData::Leaderboard(board)) = hydration.data.as_deref()
                && let Some(board) = self.hub_board(guild, board)
            {
                unranked |= !is_empty(&board) && !board.entries.iter().any(|e| Some(e.user) == me);
                keys.push(list_key(&widget.id, false));
                keys.push(list_key(&widget.id, true));
            }
        }
        let requirement = self.server_hub_sharing(guild).requirement().is_some();
        let invisible = self.stores.status == "invisible";
        let Some(view) = self.server_hub.view.as_mut() else {
            return;
        };
        for key in keys {
            view.lists.entry(key).or_default();
        }
        if !unranked {
            view.joined = Joined::default();
        } else if !view.joined.seen {
            view.joined = Joined {
                seen: true,
                requirement,
                invisible: !requirement && invisible,
            };
        }
    }

    pub(super) fn leaderboard_card(
        &self,
        place: &Place,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Card {
        let data = place.hydration.data.as_deref();
        let board = match data {
            Some(WidgetData::Leaderboard(board)) => self.hub_board(place.guild, board),
            _ => None,
        };
        let title = match &board {
            Some(board) => name_of(board).into(),
            None => place.title(""),
        };
        let ranked = board.as_ref().filter(|board| !is_empty(board));
        let accessory = ranked.map(|board| self.leaderboard_badge(place, board, false, cx));
        // `mini`: only the narrow column's card opens in full.
        let action = (place.widget.column == 1
            && board.as_ref().is_none_or(|board| !is_empty(board)))
        .then(|| self.leaderboard_expand(place, ranked.is_some(), cx));
        let body = match (&board, place.hydration.status) {
            (Some(board), _) => self.leaderboard_body(place, board, place.width, false, window, cx),
            (None, Status::Error) => failed(),
            _ => loading(),
        };
        Card {
            title,
            icon: Some("inventory_trophy"),
            accessory,
            action,
            body: Some(body),
            ..Card::default()
        }
    }

    fn leaderboard_badge(
        &self,
        place: &Place,
        board: &Leaderboard,
        in_modal: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = dc_state::local_time::local_now();
        let (end, ended, label) = badge(board.week_start, now.timestamp_millis());
        let when = local(end).map_or_else(String::new, |end| end_words(end, now));
        let (name, question) = stat_copy(board.stat);
        let body = if ended {
            dc_intl::format(
                "kG9XmM",
                &[
                    ("endedAt", when.into()),
                    ("nextStatName", stat_copy(board.next_stat).0.into()),
                ],
            )
        } else {
            dc_intl::format(
                "X+VLqi",
                &[("statQuestion", question.into()), ("endsAt", when.into())],
            )
        };
        let (fill, tint) = if ended {
            ("--background-mod-subtle", "--text-muted")
        } else {
            ("--background-code", "--text-brand")
        };
        self.with_tip(
            place.id(if in_modal { "badge-modal" } else { "badge" }),
            Tip::body(Body::Rich(name.into(), body.into()), Side::Top),
            div()
                .px(px(4.))
                .rounded(px(super::super::theme_radius(4.)))
                .bg(color(fill))
                .whitespace_nowrap()
                .child(text(12., 600., tint).child(label)),
            cx,
        )
        .cursor_pointer()
        .into_any_element()
    }

    /// `MaximizeIcon` of the card's header.
    fn leaderboard_expand(&self, place: &Place, ready: bool, cx: &mut Context<Self>) -> AnyElement {
        let (guild, widget) = (place.guild, place.widget.id.clone());
        let key = place.id("expand");
        let button = div()
            .id(key.clone())
            .size(px(32.))
            .rounded(px(super::super::theme_radius(8.)))
            .flex()
            .items_center()
            .justify_center()
            .aria_label(SharedString::from(dc_intl::t("dcl9MQ")))
            .child(icon(
                "discover_maximize",
                16.,
                "--control-icon-only-icon-default",
            ))
            .when(!ready, |button| button.opacity(0.5))
            .when(ready, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                    .active(|style| style.bg(color("--control-icon-only-background-active")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.server_hub.modal = Some(Modal::Leaderboard {
                            guild,
                            widget: widget.clone(),
                        });
                        cx.notify();
                    }))
            });
        self.with_tip(
            place.id("expand-tip"),
            Tip::text(dc_intl::t("dcl9MQ"), Side::Top),
            button,
            cx,
        )
        .into_any_element()
    }

    fn leaderboard_body(
        &self,
        place: &Place,
        board: &Leaderboard,
        width: f32,
        in_modal: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if is_empty(board) {
            return self.leaderboard_empty(place, cx);
        }
        let me = self.hub_me();
        let entries = shown(&board.entries, me);
        let podium = has_podium(board);
        let own = entries.iter().position(|entry| Some(entry.user) == me);
        let listed: Vec<&Entry> = entries
            .iter()
            .skip(if podium { 3 } else { 0 })
            .copied()
            .collect();
        let measured = if listed.is_empty() { &entries } else { &listed };
        let icon_width = if board.stat == Stat::Unknown { 0. } else { 16. };
        let metric_width = measured
            .iter()
            .map(|entry| {
                let metric = metric(entry, board.stat);
                let primary =
                    icon_width + threads::measure_text(window, &metric.primary, 14., 500.);
                let secondary = metric
                    .secondary
                    .map_or(0., |words| threads::measure_text(window, &words, 12., 500.));
                primary.max(secondary)
            })
            .fold(0., f32::max)
            .ceil();
        let table = Table {
            place,
            board,
            me,
            width,
            metric: metric_width,
            in_modal,
        };
        let scroll = self
            .server_hub
            .view
            .as_ref()
            .and_then(|view| view.lists.get(&table.list_key()))
            .cloned()
            .unwrap_or_default();
        let bar = own.is_none() && me.is_some();
        let most = if in_modal {
            MODAL_LIST_HEIGHT
        } else {
            LIST_HEIGHT
        };
        let heights: Vec<f32> = listed
            .iter()
            .map(|entry| self.leaderboard_row_height(&table, entry))
            .collect();
        let head = LIST_PADDING + if podium { PODIUM_HEIGHT } else { 0. };
        let foot = if bar { BAR_ROOM } else { LIST_PADDING };
        let content = head + heights.iter().sum::<f32>() + foot;
        let viewport = content.min(most);
        let scrolled = -f32::from(scroll.offset().y);
        // Where the own row is; on the podium it has no copy to float.
        let own_listed = own.and_then(|own| own.checked_sub(entries.len() - listed.len()));
        let gone = own_listed.and_then(|index| {
            let top = head + heights[..index].iter().sum::<f32>();
            let place = away(top, heights[index], scrolled, viewport)?;
            Some((
                place,
                listed[index],
                centred(top, heights[index], viewport, content),
            ))
        });
        let at_end = content - scrolled - viewport <= 1.;
        let mut rows: Vec<AnyElement> = Vec::new();
        if podium {
            rows.push(self.leaderboard_podium(&table, &entries[..3], cx));
        }
        for entry in &listed {
            let own = Some(entry.user) == me;
            rows.push(self.leaderboard_row(&table, entry, own && gone.is_some(), false, cx));
        }
        let list = div()
            .id(SharedString::from(format!(
                "server-hub-list-{}",
                table.list_key()
            )))
            .max_h(px(most))
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(LIST_PADDING))
            .pt(px(LIST_PADDING))
            .pb(px(foot))
            .children(rows);
        let shade = match &gone {
            Some((place, ..)) => Some(fade(*place == Away::Top && !bar)),
            None => (bar && !at_end).then(|| fade(false)),
        };
        let floating = gone.map(|(place, entry, target)| {
            self.leaderboard_floating_row(&table, place, entry, target, scroll.clone(), cx)
        });
        let area = div()
            .relative()
            .when(in_modal, |area| area.min_h_0().flex().flex_col())
            .child(list)
            .children(shade)
            .children(floating)
            .children(bar.then(|| self.leaderboard_own_bar(place, in_modal, cx)))
            .child(settings::auto_scrollbar(scroll));
        div()
            .flex()
            .flex_col()
            .when(in_modal, |body| body.min_h_0())
            .child(area)
            .child(self.leaderboard_footer(place, board, in_modal, cx))
            .into_any_element()
    }

    fn leaderboard_empty(&self, place: &Place, cx: &mut Context<Self>) -> AnyElement {
        let requirement = self.server_hub_sharing(place.guild).requirement();
        let words = if requirement.is_some() {
            "wyIs4o"
        } else {
            "81PK67"
        };
        self.hub_empty(Empty {
            illustration: EMPTY_LEADERBOARD,
            min_height: 380.,
            title: dc_intl::t("ULK65a"),
            body: dc_intl::format(words, &[("memberCount", PEOPLE.into())]),
            action: requirement.map(|requirement| {
                self.hub_sharing_button(
                    "server-hub-leaderboard-share",
                    dc_intl::t("A4ZMJL"),
                    place.guild,
                    requirement,
                    dc_intl::t("PJn0ih"),
                    cx,
                )
            }),
        })
    }

    /// The profile on its Activity tab, as a click on a ranked member opens it.
    pub(super) fn open_hub_activity(&mut self, user: Id, cx: &mut Context<Self>) {
        self.open_full_profile_modal(user, cx);
        if let Some(open) = self.full_profile.as_mut() {
            open.tab = full_profile::Tab::Activity;
        }
        cx.notify();
    }

    /// The name of the game of the second line, unless the member is hidden.
    fn last_played(&self, entry: &Entry) -> Option<String> {
        if self.hub_hides(entry.user) {
            return None;
        }
        entry.apps.first().map(|app| self.hub_game(app).name)
    }

    fn leaderboard_row_height(&self, table: &Table, entry: &Entry) -> f32 {
        row_height(
            matches!(table.board.stat, Stat::Days | Stat::Games)
                || self.last_played(entry).is_some(),
        )
    }

    /// A ranked member's name: their role's colour, or that they are blocked or ignored.
    pub(super) fn ranked_name(&self, guild: Id, user: Id, size: f32) -> gpui::Div {
        if self.is_blocked(user) {
            return one_line(size, 600., "--text-subtle").child(dc_intl::t("I3YOjC"));
        }
        if self.stores.is_ignored(user) {
            return one_line(size, 600., "--text-subtle").child(dc_intl::t("CfMzwe"));
        }
        let name = self.hub_name(guild, user);
        let name = if self.hub_me() == Some(user) {
            dc_intl::format("subXXA", &[("name", name.into())])
        } else {
            name
        };
        self.hub_colored_name(guild, user, name, size)
    }

    /// The avatar's place of a member who is blocked or ignored.
    pub(super) fn hidden_face(&self, user: Id, side: f32, mark: f32) -> AnyElement {
        let name = if self.is_blocked(user) {
            "deny_circle"
        } else {
            "eye_slash"
        };
        div()
            .size(px(side))
            .flex_none()
            .rounded_full()
            .bg(color("--border-subtle"))
            .flex()
            .items_center()
            .justify_center()
            .child(icon(name, mark, "--icon-subtle"))
            .into_any_element()
    }

    fn leaderboard_row(
        &self,
        table: &Table,
        entry: &Entry,
        dimmed: bool,
        floating: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = table.place.guild;
        let user = entry.user;
        let own = Some(user) == table.me;
        let id = |part: &str| {
            table.place.id(&format!(
                "{part}-{}{}{user}",
                if table.in_modal { "modal-" } else { "" },
                if floating { "floating-" } else { "" },
            ))
        };
        let games: Vec<HubGame> = entry.apps.iter().map(|app| self.hub_game(app)).collect();
        let hidden = self.hub_hides(user);
        let face = if hidden {
            self.hidden_face(user, 32., 16.)
        } else {
            self.hub_avatar(guild, user, 32.)
        };
        let last = self.last_played(entry).map(|game| {
            one_line(12., 500., "--text-subtle")
                .child(dc_intl::format("YuNVPY", &[("gameName", game.into())]))
        });
        let open = move |this: &mut Self, cx: &mut Context<Self>| this.open_hub_activity(user, cx);
        let identity = div()
            .id(id("identity"))
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .child(self.leaderboard_rank(entry.rank))
            .child(face)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(self.ranked_name(guild, user, 14.).line_height(px(18.)))
                    .children(last),
            )
            .when(!floating && self.hub_knows(user), |identity| {
                identity
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| open(this, cx)))
            });
        let words = metric(entry, table.board.stat);
        let mark = match table.board.stat {
            Stat::Days => Some("field_calendar"),
            Stat::Hours => Some("oauth_entry_clock"),
            Stat::Games => Some("bot_game_controller"),
            Stat::Unknown => None,
        };
        let metric = div()
            .id(id("metric"))
            .w(px(table.metric))
            .flex_none()
            .flex()
            .flex_col()
            .items_start()
            .whitespace_nowrap()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(mark.map(|name| icon(name, 12., "--icon-subtle")))
                    .child(text(14., 500., "--text-subtle").child(words.primary)),
            )
            .children(
                words
                    .secondary
                    .map(|words| text(12., 500., "--text-muted").child(words)),
            )
            .when(!floating, |metric| {
                metric
                    .cursor_pointer()
                    .aria_label(SharedString::from(dc_intl::t("o6mBdl")))
                    .on_click(cx.listener(move |this, _, _, cx| open(this, cx)))
            });
        let under = if own {
            settings::client_theme::solid("--background-surface-highest")
        } else {
            settings::client_theme::solid("--background-surface-high")
        };
        let played = (table.width > GAMES_FROM).then(|| {
            let stack = self.leaderboard_games(
                &id("game"),
                &games,
                entry.app_count,
                under,
                (!floating).then_some(user),
                cx,
            );
            let stack = if floating {
                stack.into_any_element()
            } else {
                self.with_tip(
                    id("games"),
                    Tip::body(
                        Body::Text(games_words(&games, entry.app_count).into()),
                        Side::Top,
                    ),
                    stack,
                    cx,
                )
                .into_any_element()
            };
            div()
                .w(px(GAMES_WIDTH))
                .flex_none()
                .flex()
                .justify_end()
                .child(stack)
        });
        let row = div()
            .h(px(self.leaderboard_row_height(table, entry)))
            .rounded(px(super::super::theme_radius(8.)));
        let row = if own {
            own_row(row)
        } else {
            row.hover(|style| style.bg(color("--background-mod-subtle")))
        };
        row.child(
            div()
                .relative()
                .size_full()
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(ROW_GAP))
                .child(identity)
                .child(metric)
                .children(played),
        )
        .when(dimmed, |row| row.opacity(0.5))
        .into_any_element()
    }

    fn leaderboard_rank(&self, rank: u64) -> AnyElement {
        let cell = div()
            .w(px(24.))
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .id("rank")
            .aria_label(SharedString::from(dc_intl::format(
                "I4JiAQ",
                &[("rank", rank.into())],
            )));
        let medal = match rank {
            1 => FIRST_MEDAL,
            2 => SECOND_MEDAL,
            3 => THIRD_MEDAL,
            _ => {
                return cell
                    .child(text(14., 600., "--text-muted").child(rank.to_string()))
                    .into_any_element();
            }
        };
        cell.child(self.hub_content(medal, 24., 24.))
            .into_any_element()
    }

    /// `tu`: the games as overlapping tiles, each opening its own profile, or the member's activity.
    fn leaderboard_games(
        &self,
        id: &str,
        games: &[HubGame],
        count: usize,
        under: gpui::Rgba,
        user: Option<Id>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (drawn, more) = stacked(games, count);
        let last = drawn.len() + usize::from(more > 0);
        let mut tiles: Vec<AnyElement> = Vec::new();
        for (index, game) in drawn.iter().enumerate() {
            let picture = game.icon.as_ref().and_then(|url| self.hub_picture(url));
            let content = match picture {
                Some(picture) => img(picture)
                    .size(px(24.))
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
                None => div().size(px(24.)).into_any_element(),
            };
            let profile = self.hub_game_opens(game);
            tiles.push(
                self.guild_stack_tile(content, 24., index + 1 < last, under, cx)
                    .id(SharedString::from(format!("{id}-{index}")))
                    .when(index + 1 < last, |tile| tile.mr(px(-5.)))
                    .when_some(user, |tile, user| {
                        tile.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| match &profile {
                                Some(game) => this.open_game_profile(game.clone(), cx),
                                None => this.open_hub_activity(user, cx),
                            }))
                    })
                    .into_any_element(),
            );
        }
        if more > 0 {
            let content = div()
                .size(px(24.))
                .bg(color("--background-mod-normal"))
                .flex()
                .items_center()
                .justify_center()
                .child(text(12., 600., "--text-subtle").child(dc_intl::format(
                    "JiMMEd",
                    &[("count", (more as u64).into())],
                )))
                .into_any_element();
            tiles.push(
                self.guild_stack_tile(content, 24., false, under, cx)
                    .id(SharedString::from(format!("{id}-more")))
                    .when_some(user, |tile, user| {
                        tile.cursor_pointer().on_click(
                            cx.listener(move |this, _, _, cx| this.open_hub_activity(user, cx)),
                        )
                    })
                    .into_any_element(),
            );
        }
        div().flex().items_center().children(tiles)
    }

    fn leaderboard_floating_row(
        &self,
        table: &Table,
        place: Away,
        entry: &Entry,
        target: f32,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(table.place.id("jump-to-you"))
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .when(place == Away::Top, |row| row.top(px(8.)))
            .when(place == Away::Bottom, |row| row.bottom(px(8.)))
            .occlude()
            .cursor_pointer()
            .rounded(px(super::super::theme_radius(8.)))
            .shadow(vec![super::super::shadow_medium()])
            .aria_label(SharedString::from(dc_intl::t("d0Z8kd")))
            .child(self.leaderboard_row(table, entry, false, true, cx))
            .child(inset_border())
            .on_click(cx.listener(move |_, _, _, cx| {
                scroll.set_offset(gpui::point(px(0.), px(-target)));
                cx.notify();
            }))
            .into_any_element()
    }

    /// `tN`: the bar over the ranking's end for a current user who is not in it.
    fn leaderboard_own_bar(
        &self,
        place: &Place,
        in_modal: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = place.guild;
        let Some(me) = self.hub_me() else {
            return div().into_any_element();
        };
        let requirement = self.server_hub_sharing(guild).requirement();
        let invisible = requirement.is_none() && self.stores.status == "invisible";
        let before = self
            .server_hub
            .view
            .as_ref()
            .map(|view| view.joined)
            .unwrap_or_default();
        let (words, done) = match requirement {
            Some(requirement) => (requirement_words(requirement, false).0, false),
            None if invisible => (dc_intl::t("PTDDhW"), false),
            None if before.invisible => (dc_intl::t("cgRADC"), true),
            None if before.requirement => (dc_intl::t("dqYuni"), true),
            None => (dc_intl::t("toxuHd"), false),
        };
        let (join, online) = if in_modal {
            ("server-hub-modal-join", "server-hub-modal-online")
        } else {
            ("server-hub-join", "server-hub-online")
        };
        let button = match requirement {
            Some(requirement) => Some(self.hub_sharing_button(
                join,
                requirement_words(requirement, false).1,
                guild,
                requirement,
                dc_intl::t("PJn0ih"),
                cx,
            )),
            None => invisible.then(|| {
                modal::small_footer_button(
                    modal::button(
                        online,
                        dc_intl::t("fwPurU"),
                        Tone::Secondary,
                        |this, _, cx| this.choose_status("online", None, cx),
                    ),
                    cx,
                )
            }),
        };
        let name = self.hub_name(guild, me);
        let bar = div()
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .bottom(px(8.))
            .occlude();
        own_row(bar)
            // `relative` of the own row's gradient does not apply to a bar that is laid over the list.
            .absolute()
            .child(inset_border())
            .child(
                div()
                    .relative()
                    .p(px(8.))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(text(14., 600., "--text-muted").child("?")),
                    )
                    .child(self.hub_avatar(guild, me, 32.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(80.))
                            .flex()
                            .flex_col()
                            .child(self.hub_colored_name(guild, me, name, 14.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .when(done, |line| {
                                        line.child(icon(
                                            "clips_check",
                                            16.,
                                            "--icon-feedback-positive",
                                        ))
                                    })
                                    .child(
                                        text(12., 500., "--text-subtle").min_w(px(0.)).child(words),
                                    ),
                            ),
                    )
                    .children(button.map(|button| div().flex_none().child(button))),
            )
            .into_any_element()
    }

    fn leaderboard_footer(
        &self,
        place: &Place,
        board: &Leaderboard,
        in_modal: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = div()
            .p(px(12.))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon("mod_refresh", 12., "--icon-subtle"))
            .child(
                text(12., 500., "--text-subtle")
                    .min_w_0()
                    .child(dc_intl::t("/nma+a")),
            );
        let content = match board.computed_at.and_then(local) {
            Some(computed) => {
                let when = timestamps::calendar_time(computed, dc_state::local_time::local_now(), false).to_lowercase();
                self.with_tip(
                    place.id(if in_modal { "updated-modal" } else { "updated" }),
                    Tip::body(
                        Body::Text(dc_intl::format("1bt50t", &[("timestamp", when.into())]).into()),
                        Side::Bottom,
                    ),
                    content,
                    cx,
                )
                .cursor_pointer()
                .into_any_element()
            }
            None => content.into_any_element(),
        };
        div()
            .flex_none()
            .border_t_1()
            .border_color(color("--border-subtle"))
            .when(in_modal, |footer| footer.pt(px(4.)))
            .flex()
            .child(content)
            .into_any_element()
    }

    /// `tj`: the first three on their cards, the winner in the middle.
    fn leaderboard_podium(
        &self,
        table: &Table,
        entries: &[&Entry],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const WIDTHS: [f32; 3] = [120., 96., 96.];
        let room = table.width - 2. * LIST_PADDING - 2. * 8.;
        let scale = (room / WIDTHS.iter().sum::<f32>()).clamp(0., 1.);
        let pillars: Vec<AnyElement> = [1, 0, 2]
            .into_iter()
            .filter_map(|place| {
                let entry = entries.get(place)?;
                Some(self.leaderboard_pillar(table, entry, place, WIDTHS[place] * scale, cx))
            })
            .collect();
        let background = self.hub_picture(PODIUM_BACKGROUND).map(|picture| {
            let left = (table.width - 2. * LIST_PADDING) / 2. - 342.5;
            img(picture)
                .absolute()
                .top_0()
                .left(px(left))
                .w(px(685.))
                .h(px(PODIUM_HEIGHT))
                .object_fit(gpui::ObjectFit::Cover)
        });
        div()
            .relative()
            .h(px(PODIUM_HEIGHT))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .id("podium")
            .aria_label(SharedString::from(dc_intl::t("wKXLfQ")))
            .children(background)
            .children(pillars)
            .into_any_element()
    }

    /// The picture of the card of `place`, drawn off the UI thread the first time.
    fn podium_card(&self, place: usize, cx: &mut Context<Self>) -> Option<Arc<gpui::Image>> {
        let surface = settings::client_theme::solid("--background-surface-high");
        let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        let surface = format!(
            "#{:02x}{:02x}{:02x}",
            byte(surface.r),
            byte(surface.g),
            byte(surface.b)
        );
        let key = format!("server-hub-podium:{place}:{surface}");
        if let Some(found) = self.generated_images.borrow().get(&key) {
            return Some(found.clone());
        }
        if !self.guild_stack_pending.borrow_mut().insert(key.clone()) {
            return None;
        }
        let svg = card_svg(&CARDS[place], &surface);
        cx.spawn(async move |this, cx| {
            let png = cx
                .background_executor()
                .spawn(async move { card_png(&svg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(png) = png {
                    this.generated_images.borrow_mut().insert(
                        key,
                        Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
        None
    }

    fn leaderboard_pillar(
        &self,
        table: &Table,
        entry: &Entry,
        place: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = table.place.guild;
        let user = entry.user;
        let first = place == 0;
        let height = if first { 188. } else { 156. };
        let card = self.podium_card(place, cx).map(|picture| {
            let picture = img(picture).absolute().object_fit(gpui::ObjectFit::Fill);
            if first {
                picture
                    .left(px(-18.))
                    .top(px(-18.))
                    .w(px(width + 36.))
                    .h(px(CARDS[0].size.1))
            } else {
                picture
                    .left_0()
                    .top_0()
                    .w(px(width))
                    .h(px(CARDS[place].size.1))
            }
        });
        let side = if first { 64. } else { 40. };
        // The ring's place around the avatar and its size (`rankRing`).
        let (ring, left, top, ring_width, ring_height) = match place {
            0 => ("607118ac1eb0343b", -2., -3., 68., 68.),
            1 => ("cec3154aa136b491", -3., -4., 46., 46.),
            _ => ("2e0f6ee6b4671439", -2., -3., 44., 45.),
        };
        let ring = self
            .hub_picture(&format!("https://discord.com/assets/{ring}.svg"))
            .map(|picture| {
                img(picture)
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(ring_width))
                    .h(px(ring_height))
            });
        let face = if self.hub_hides(user) {
            self.hidden_face(user, side, if first { 24. } else { 18. })
        } else {
            self.hub_avatar(guild, user, side)
        };
        let words = metric(entry, table.board.stat);
        let games: Vec<HubGame> = entry.apps.iter().map(|app| self.hub_game(app)).collect();
        let inner = (width - 16.).max(0.);
        let line = |tint: &str, words: String| {
            one_line(12., 500., tint)
                .w(px(inner))
                .text_center()
                .child(words)
        };
        let part = |part: &str| {
            table.place.id(&format!(
                "{part}{}-{user}",
                if table.in_modal { "-modal" } else { "" }
            ))
        };
        let alone = words.short.is_none();
        let metrics = self.with_tip(
            part("podium-games"),
            Tip::body(
                Body::Text(games_words(&games, entry.app_count).into()),
                Side::Top,
            ),
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(line("--text-default", words.primary))
                .children(words.short.map(|words| line("--text-muted", words))),
            cx,
        );
        let content = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .when(alone, |content| content.mt(px(8.)))
            .child(
                div()
                    .relative()
                    .size(px(side))
                    .flex_none()
                    .child(face)
                    .children(ring),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        self.ranked_name(guild, user, 14.)
                            .w(px(inner))
                            .text_center(),
                    )
                    .child(metrics),
            );
        let medal = [WINNER_MEDAL, SECOND_MEDAL, THIRD_MEDAL][place];
        let medal = div()
            .absolute()
            .left(px(width / 2. - 12.))
            .when(first, |medal| medal.bottom(px(20.)))
            .when(!first, |medal| medal.top(px(112.)))
            .child(self.hub_content(medal, 24., 24.));
        div()
            .id(part("podium"))
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .children(card)
            .child(div().size_full().p(px(8.)).child(content))
            .child(medal)
            .when(self.hub_knows(user), |pillar| {
                pillar
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_hub_activity(user, cx)))
            })
            .into_any_element()
    }

    /// `tz`: the widget in full, 680px wide.
    pub(super) fn server_hub_leaderboard_modal(
        &self,
        guild: Id,
        widget: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const WIDTH: f32 = 680.;
        let space = self.server_hub.space(guild)?;
        let hydration = self.server_hub.hydration(guild, widget);
        let WidgetData::Leaderboard(data) = hydration.data.as_deref()? else {
            return None;
        };
        let board = self.hub_board(guild, data)?;
        let widget = space.widgets.iter().find(|item| item.id == widget)?;
        let width = WIDTH.min(self.viewport.0 - 48.) - 2.;
        let place = Place {
            guild,
            widget,
            hydration: hydration.clone(),
            width,
        };
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.close_server_hub_modal();
            cx.notify();
        };
        let header = div()
            .flex_none()
            .border_b_1()
            .border_color(color("--border-subtle"))
            .pt(px(8.))
            .pb(px(4.))
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("inventory_trophy", 16., "--icon-subtle"))
                    .child(one_line(14., 500., "--text-strong").child(name_of(&board)))
                    .children(
                        (!is_empty(&board))
                            .then(|| self.leaderboard_badge(&place, &board, true, cx)),
                    ),
            )
            .child(
                div()
                    .id("server-hub-leaderboard-close")
                    .size(px(40.))
                    .flex_none()
                    .rounded(px(super::super::theme_radius(8.)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                    .child(icon("modal_close", 20., "--control-icon-only-icon-default"))
                    .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
            );
        let pose = motion::modal_pose("server-hub-leaderboard");
        let dialog = div()
            .id("server-hub-leaderboard")
            .occlude()
            .opacity(pose.opacity)
            .paint_scale(pose.scale, gpui::point(0.5, 0.5))
            .w(px(width + 2.))
            .max_h_full()
            .rounded(px(12.))
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(settings::client_theme::solid("--background-surface-high"))
            .shadow(vec![super::super::shadow_high()])
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(self.leaderboard_body(&place, &board, width, true, window, cx));
        Some(
            deferred(
                div()
                    .id("server-hub-leaderboard-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(pose.dim(color("--background-scrim")))
                    .px(px(24.))
                    .py(px(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                    .child(dialog),
            )
            .with_priority(1)
            .stacked()
            .into_any_element(),
        )
    }
}

/// `inset 0 0 0 1px var(--border-subtle)`.
pub(super) fn inset_border() -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(super::super::theme_radius(8.)))
        .border_1()
        .border_color(color("--border-subtle"))
        .font_weight(FontWeight(400.))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user: Id, rank: u64) -> Entry {
        Entry {
            user,
            value: 5_400_000.,
            rank,
            apps: Vec::new(),
            app_count: 0,
            seconds: 7_200.,
        }
    }

    fn board(users: u64) -> Leaderboard {
        Leaderboard {
            stat: Stat::Hours,
            next_stat: Stat::Days,
            week_start: 1_766_361_600,
            computed_at: None,
            day: None,
            entries: (1..=users).map(|user| entry(user, user)).collect(),
        }
    }

    #[test]
    fn someone_who_does_not_share_is_not_ranked() {
        let board = board(4);
        let seen = seen_by(&board, Some(2), false);
        let ranks: Vec<(Id, u64)> = seen.entries.iter().map(|e| (e.user, e.rank)).collect();
        assert_eq!(ranks, [(1, 1), (3, 2), (4, 3)]);
        assert_eq!(*seen_by(&board, Some(2), true), board);
        assert_eq!(*seen_by(&board, Some(9), false), board);
    }

    #[test]
    fn the_own_row_follows_the_first_twenty() {
        let board = board(30);
        let users = |me: Id| -> Vec<Id> {
            shown(&board.entries, Some(me))
                .iter()
                .map(|entry| entry.user)
                .collect()
        };
        assert_eq!(users(3).len(), 20);
        assert_eq!(users(27).len(), 21);
        assert_eq!(users(27).last(), Some(&27));
    }

    #[test]
    fn the_podium_stands_on_the_last_day() {
        let mut board = board(3);
        let start = board.week_start / 86_400;
        assert!(!has_podium(&board));
        board.day = Some(start + 5);
        assert!(!has_podium(&board));
        board.day = Some(start + 6);
        assert!(has_podium(&board));
        board.entries.pop();
        assert!(!has_podium(&board));
        assert_eq!(name_of(&board), "Gaming Leaderboard");
    }

    #[test]
    fn metrics_read_like_the_official_ones() {
        let hours = metric(&entry(1, 1), Stat::Hours);
        assert_eq!(hours.primary, played(5_400., true));
        assert_eq!(hours.secondary, None);
        let days = metric(&entry(1, 1), Stat::Days);
        assert_eq!(days.secondary, Some(played(7_200., false)));
        assert_ne!(played(3_600., true), played(3_660., true));
        assert_eq!(metric(&entry(1, 1), Stat::Unknown).primary, "\u{2014}");
    }

    #[test]
    fn the_badge_counts_started_days() {
        let start = 1_766_361_600;
        let end = start * 1000 + WEEK_MS;
        assert_eq!(badge(start, end - 1).2, badge(start, end - DAY_MS).2);
        assert_ne!(
            badge(start, end - DAY_MS).2,
            badge(start, end - DAY_MS - 1).2
        );
        assert!(!badge(start, end - 1).1);
        assert!(badge(start, end).1);
    }

    #[test]
    fn the_own_row_floats_once_it_is_clipped() {
        // A 48px row 100px down a list of which 200px show.
        assert_eq!(away(100., 48., 0., 200.), None);
        assert_eq!(away(100., 48., 101., 200.), None);
        assert_eq!(away(100., 48., 110., 200.), Some(Away::Top));
        assert_eq!(away(300., 48., 0., 200.), Some(Away::Bottom));
        assert_eq!(centred(300., 48., 200., 1_000.), 224.);
        assert_eq!(centred(0., 48., 200., 1_000.), 0.);
        assert_eq!(centred(960., 48., 200., 1_000.), 800.);
    }

    #[test]
    fn more_than_three_games_end_in_a_count() {
        let game = |name: &str| HubGame {
            name: name.to_owned(),
            icon: Some(String::new()),
            ..HubGame::default()
        };
        let games = [game("A"), game("B"), game("C")];
        assert_eq!(stacked(&games, 3).1, 0);
        let (drawn, more) = stacked(&games, 5);
        assert_eq!((drawn.len(), more), (2, 3));
        // A game without a picture has no tile, but counts.
        let bare = [HubGame::default(), game("B")];
        assert_eq!(stacked(&bare, 2).1, 1);
        assert_eq!(games_words(&games, 5), "Played A, B and 3 other games");
    }

    #[test]
    fn a_podium_card_is_drawn() {
        for art in &CARDS {
            let png = card_png(&card_svg(art, "#242429")).unwrap();
            let picture = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!(picture.width(), art.size.0 as u32 * 2);
            let middle = picture.get_pixel(picture.width() / 2, picture.height() / 2);
            assert_eq!(middle.0[3], 255);
        }
    }
}
