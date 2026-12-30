//! The popular music widget (`POPULAR_MUSIC` of module 220744, stylesheets 605810, 633099, 915734, 280911, 279543,
//! 242226 and 897130): the server's songs, artists and listeners of the week.
//!
//! The official client puts Spotify's web player beside a chosen song (module 628137); here it is the app's own
//! Spotify card, as under a Spotify link in the chat.

use super::super::carousel::Row;
use super::super::forward::ShareMusic;
use super::super::modal::{self, Tone};
use super::super::tooltip::{Side, Tip};
use super::super::{Root, color, icon, settings};
use super::data::{Artist, Listener, PopularMusic, Song, Status, WidgetData};
use super::leaderboard::{Away, away, centred, fade, inset_border, own_row};
use super::page::{Card, Empty, Place, failed, highlighted, loading, one_line, text};
use dc_state::Id;
use gpui::{
    AnyElement, Context, IntoElement, ScrollHandle, SharedString, deferred, div, img, prelude::*,
    px,
};
use std::borrow::Cow;

/// Below this the widget is compact, and from `PLAYER` on a chosen song has its player.
const COMPACT: f32 = 480.;
const PLAYER: f32 = 560.;
const GAP: f32 = 8.;
/// Fewer listeners than this and there is no ranking of them.
const LISTENERS: usize = 2;
const LIST_HEIGHT: f32 = 254.;
const LISTENER_ROW: f32 = 50.;
const LIST_PADDING: f32 = 4.;
/// `listHasUpsell`: room for the upsell over the list's end.
const UPSELL_ROOM: f32 = 64.;
pub(super) const EMPTY_MUSIC: &str =
    "e5cd35ca79f49d81161fc468618bf0291bd91c44fbb5190819cd6dffcf71fef0.svg";
const SPOTIFY_HOME: &str = "https://open.spotify.com/?utm_source=discord&utm_medium=desktop";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Songs,
    Artists,
    Listeners,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Songs, Self::Artists, Self::Listeners];

    fn label(self) -> &'static str {
        dc_intl::t(match self {
            Self::Songs => "KgeEtx",
            Self::Artists => "RYxWTS",
            Self::Listeners => "KO73KB",
        })
    }
}

/// `byWidgetId` of the widget's store.
#[derive(Clone, Default)]
pub(super) struct MusicView {
    pub tab: Tab,
    /// The chosen song's track.
    pub selected: Option<String>,
    /// The list of views is open (compact only).
    pub picking: bool,
    songs: ScrollHandle,
    artists: ScrollHandle,
    listeners: ScrollHandle,
}

impl MusicView {
    /// Another view: its song is let go.
    fn show(&mut self, tab: Tab) {
        self.picking = false;
        if self.tab != tab {
            self.tab = tab;
            self.selected = None;
        }
    }

    /// A song was pressed: it is chosen, or let go when it was.
    fn press(&mut self, track: &str) {
        self.selected = (self.selected.as_deref() != Some(track)).then(|| track.to_owned());
    }
}

fn is_empty(music: &PopularMusic) -> bool {
    music.songs.iter().map(|song| song.plays).sum::<u64>() < 1
}

/// `qL` of module 77915: someone who does not contribute, or is invisible, is not shown to themselves.
fn seen_by(music: &PopularMusic, hidden: Option<Id>) -> Cow<'_, PopularMusic> {
    let Some(me) = hidden else {
        return Cow::Borrowed(music);
    };
    let mut seen = music.clone();
    seen.listeners.retain(|listener| listener.user != me);
    for song in &mut seen.songs {
        song.facepile.retain(|user| *user != me);
    }
    Cow::Owned(seen)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Trend {
    up: bool,
    percent: u64,
}

/// `l8`: a change that rounds to nothing is none.
fn trend(percent: Option<f64>) -> Option<Trend> {
    let percent = percent?;
    let rounded = percent.abs().round() as u64;
    (rounded > 0).then_some(Trend {
        up: percent > 0.,
        percent: rounded,
    })
}

fn direction(trend: Option<Trend>) -> &'static str {
    match trend {
        Some(Trend { up: true, .. }) => "up",
        Some(_) => "down",
        None => "none",
    }
}

pub(super) fn picture_url(hash: &str) -> String {
    format!("https://i.scdn.co/image/{hash}")
}

fn open_url(kind: &str, id: &str) -> String {
    format!("https://open.spotify.com/{kind}/{id}?utm_source=discord&utm_medium=desktop")
}

/// A card's width, its cover and its least height.
fn card_size(compact: bool) -> (f32, f32, f32) {
    if compact {
        (112., 96., 154.)
    } else {
        (128., 112., 170.)
    }
}

/// One card of the carousel.
struct Tile {
    key: String,
    picture: Option<String>,
    round: bool,
    title: Option<String>,
    /// How many lines the title takes at most.
    lines: usize,
    subtitle: Option<String>,
    selected: bool,
    open: Open,
    share: Option<ShareMusic>,
}

/// What a press on a card does.
enum Open {
    Nothing,
    Link(String),
    Song(String),
}

fn song_tile(song: &Song, selected: bool) -> Tile {
    let url = open_url("track", &song.track);
    let picture = song.cover.as_deref().map(picture_url);
    let known = !song.title.is_empty();
    Tile {
        key: format!("song-{}", song.track),
        round: false,
        title: known.then(|| song.title.clone()),
        lines: 1,
        subtitle: (known && !song.artist.is_empty()).then(|| song.artist.clone()),
        selected,
        open: Open::Song(song.track.clone()),
        share: Some(ShareMusic {
            url,
            title: if known {
                song.title.clone()
            } else {
                song.track.clone()
            },
            subtitle: (!song.artist.is_empty()).then(|| song.artist.clone()),
            picture: picture.clone(),
            artist: false,
        }),
        picture,
    }
}

/// An artist without a name is only a picture.
fn artist_tile(artist: &Artist) -> Tile {
    let url = open_url("artist", &artist.id);
    let picture = artist.image.as_deref().map(picture_url);
    let share = artist.name.as_ref().map(|name| ShareMusic {
        url: url.clone(),
        title: name.clone(),
        subtitle: None,
        picture: picture.clone(),
        artist: true,
    });
    Tile {
        key: format!("artist-{}", artist.id),
        round: true,
        title: artist.name.clone(),
        lines: 2,
        subtitle: None,
        selected: false,
        open: if artist.name.is_some() {
            Open::Link(url)
        } else {
            Open::Nothing
        },
        share,
        picture,
    }
}

impl Root {
    fn hub_music_view(&self, widget: &str) -> MusicView {
        self.server_hub
            .view
            .as_ref()
            .and_then(|view| view.music.get(widget))
            .cloned()
            .unwrap_or_default()
    }

    fn change_hub_music(
        &mut self,
        widget: &str,
        change: impl FnOnce(&mut MusicView),
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.server_hub.view.as_mut() {
            change(view.music.entry(widget.to_owned()).or_default());
        }
        cx.notify();
    }

    /// The current user, when the widget does not show them (`shouldHideCurrentUser`).
    fn hub_music_hides(&self, guild: Id) -> bool {
        !self.hub_music_contributes(guild)
            || matches!(self.stores.status.as_str(), "offline" | "invisible")
    }

    pub(super) fn popular_music_card(&self, place: &Place, cx: &mut Context<Self>) -> Card {
        let title = place.title(dc_intl::t("5xxUI2"));
        let music = match place.hydration.data.as_deref() {
            Some(WidgetData::Music(music)) => Some(music),
            _ => None,
        };
        let empty = music.is_some_and(is_empty);
        let view = self.hub_music_view(&place.widget.id);
        let compact = place.width < COMPACT;
        let body = match (music, place.hydration.status) {
            (Some(music), _) => self.popular_music(place, music, &view, &title, cx),
            (None, Status::Error) => div()
                .child(failed())
                .child(self.music_footer(place, compact, cx))
                .into_any_element(),
            _ => div()
                .child(loading())
                .child(self.music_footer(place, compact, cx))
                .into_any_element(),
        };
        let trailing = (!empty).then(|| {
            if compact {
                self.music_select(place, &view, cx)
            } else {
                self.music_tabs(place, view.tab, cx)
            }
        });
        Card {
            title,
            icon: (!empty).then_some("activity_music"),
            icon_tint: Some("--icon-default"),
            trailing,
            body: Some(body),
            ..Card::default()
        }
    }

    /// `ly`: the three views as tabs in the card's header.
    fn music_tabs(&self, place: &Place, chosen: Tab, cx: &mut Context<Self>) -> AnyElement {
        let tabs = Tab::ALL.into_iter().map(|tab| {
            let widget = place.widget.id.clone();
            let selected = tab == chosen;
            let tint = if selected {
                "--text-strong"
            } else {
                "--text-muted"
            };
            div()
                .id(place.id(&format!("music-tab-{tab:?}")))
                .relative()
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .cursor_pointer()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(gpui::FontWeight(500.))
                        .whitespace_nowrap()
                        .child(tab.label()),
                )
                .text_color(color(tint))
                .hover(|style| style.text_color(color("--text-default")))
                .when(selected, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(2.))
                            .rounded_full()
                            .bg(color("--tabs-indicator-default")),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_hub_music(&widget, |view| view.show(tab), cx);
                }))
        });
        let tabs: Vec<_> = tabs.collect();
        div()
            .h_full()
            .flex()
            .gap(px(16.))
            .children(tabs)
            .into_any_element()
    }

    /// `nQ`: the same in a list that opens, in a narrow card.
    fn music_select(&self, place: &Place, view: &MusicView, cx: &mut Context<Self>) -> AnyElement {
        let widget = place.widget.id.clone();
        let open = view.picking;
        let select = div()
            .id(place.id("music-select"))
            .h(px(32.))
            .pl(px(12.))
            .pr(px(8.))
            .rounded(px(super::super::theme_radius(8.)))
            .border_1()
            .border_color(color("--input-border-default"))
            .bg(color("--input-background-default"))
            .flex()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .aria_label(SharedString::from(dc_intl::t("hFYyGU")))
            .child(
                text(14., 400., "--text-default")
                    .whitespace_nowrap()
                    .child(view.tab.label()),
            )
            .child(icon("select_chevron", 16., "--icon-subtle"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change_hub_music(&widget, |view| view.picking = !open, cx);
            }));
        let list = open.then(|| {
            let options: Vec<_> = Tab::ALL
                .into_iter()
                .map(|tab| {
                    let widget = place.widget.id.clone();
                    div()
                        .id(place.id(&format!("music-option-{tab:?}")))
                        .h(px(36.))
                        .px(px(8.))
                        .rounded(px(super::super::theme_radius(4.)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .cursor_pointer()
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .child(
                            text(14., 500., "--text-default")
                                .whitespace_nowrap()
                                .child(tab.label()),
                        )
                        .when(tab == view.tab, |option| {
                            option.child(icon(
                                "select_check",
                                16.,
                                "--control-primary-background-default",
                            ))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_hub_music(&widget, |view| view.show(tab), cx);
                        }))
                })
                .collect();
            let widget = place.widget.id.clone();
            deferred(
                div()
                    .id(place.id("music-options"))
                    .occlude()
                    .absolute()
                    .top(px(36.))
                    .right_0()
                    .p(px(8.))
                    .rounded(px(super::super::theme_radius(8.)))
                    .bg(settings::client_theme::solid("--background-surface-high"))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .shadow(vec![super::super::shadow_high()])
                    .flex()
                    .flex_col()
                    .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                        this.change_hub_music(&widget, |view| view.picking = false, cx);
                    }))
                    .children(options),
            )
            .with_priority(2)
        });
        div()
            .h_full()
            .flex()
            .items_center()
            .child(div().relative().child(select).children(list))
            .into_any_element()
    }

    fn popular_music(
        &self,
        place: &Place,
        music: &PopularMusic,
        view: &MusicView,
        title: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = place.guild;
        let compact = place.width < COMPACT;
        let footer = self.music_footer(place, compact, cx);
        let known = self.server_hub_sharing(guild).personalization.is_some();
        let upsell = (known && !self.hub_music_contributes(guild))
            .then(|| self.music_upsell(place, title, compact, cx));
        if is_empty(music) {
            return div()
                .flex()
                .flex_col()
                .child(self.music_empty(cx))
                .children((view.tab != Tab::Listeners).then_some(upsell).flatten())
                .child(footer)
                .into_any_element();
        }
        if !known {
            return div().child(loading()).child(footer).into_any_element();
        }
        let me = self.stores.me().map(|me| me.id);
        let hidden = self.hub_music_hides(guild);
        let music = seen_by(music, me.filter(|_| hidden));
        let body = match view.tab {
            Tab::Songs => {
                let tiles = music
                    .songs
                    .iter()
                    .map(|song| song_tile(song, view.selected.as_deref() == Some(&song.track)))
                    .collect();
                let chosen = music
                    .songs
                    .iter()
                    .find(|song| view.selected.as_deref() == Some(&song.track));
                let band = match chosen {
                    Some(song) => Some(self.song_band(place, song, compact, cx)),
                    None => songs_band(&music, compact),
                };
                div()
                    .flex()
                    .flex_col()
                    .child(self.music_carousel(place, tiles, compact, view.songs.clone(), cx))
                    .children(band)
                    .into_any_element()
            }
            Tab::Artists => {
                let tiles = music.artists.iter().map(artist_tile).collect();
                div()
                    .flex()
                    .flex_col()
                    .child(self.music_carousel(place, tiles, compact, view.artists.clone(), cx))
                    .children(artists_band(&music, compact))
                    .into_any_element()
            }
            Tab::Listeners => {
                let own = me.filter(|_| !hidden);
                return div()
                    .flex()
                    .flex_col()
                    .child(self.music_listeners(
                        place,
                        &music.listeners,
                        own,
                        view.listeners.clone(),
                        upsell,
                        cx,
                    ))
                    .child(footer)
                    .into_any_element();
            }
        };
        div()
            .flex()
            .flex_col()
            .child(body)
            .children(upsell)
            .child(footer)
            .into_any_element()
    }

    /// `nI`: nobody has shared a song yet.
    fn music_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.hub_spotify().1;
        self.hub_empty(Empty {
            illustration: EMPTY_MUSIC,
            min_height: 136.,
            title: dc_intl::t("ULK65a"),
            body: dc_intl::format(
                if shown { "BLuvck" } else { "Ko3a0+" },
                &[("memberCount", (LISTENERS as u64).into())],
            ),
            action: (!shown).then(|| {
                modal::small_footer_button(
                    modal::button(
                        "server-hub-music-settings",
                        dc_intl::t("3D5yo/"),
                        Tone::Secondary,
                        |this, _, cx| this.open_settings_section("Connections", cx),
                    )
                    .with_icon(
                        "settings_small",
                        16.,
                        "--control-secondary-text-default",
                    ),
                    cx,
                )
            }),
        })
    }

    /// `np`: how to be counted.
    fn music_upsell(
        &self,
        place: &Place,
        title: &str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = place.guild;
        let connected = self.hub_spotify().0;
        let service = |mark: AnyElement| {
            div()
                .size(px(32.))
                .flex_none()
                .rounded(px(super::super::theme_radius(8.)))
                .bg(color("--background-mod-subtle"))
                .border_1()
                .border_color(color("--border-subtle"))
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
        };
        let me = self.stores.me().map(|me| me.id);
        let words = |name: gpui::Div, body: String| {
            div().min_w(px(0.)).flex().flex_col().child(name).child(
                text(12., 500., "--text-strong")
                    .line_clamp(if compact { 2 } else { 1 })
                    .text_ellipsis()
                    .child(body),
            )
        };
        let (mark, lines) = match me.filter(|_| !connected) {
            Some(me) => {
                let dot = || {
                    div()
                        .size(px(4.))
                        .rounded_full()
                        .bg(color("--background-mod-strong"))
                };
                let mark = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(!compact, |mark| {
                        mark.child(service(
                            gpui::svg()
                                .path("icons/spotify_neutral.svg")
                                .size(px(18.))
                                .text_color(gpui::rgb(0x1ed760))
                                .into_any_element(),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(dot())
                                .child(dot())
                                .child(dot()),
                        )
                    })
                    .child(self.hub_avatar(guild, me, 32.));
                let name = dc_intl::format("subXXA", &[("name", self.hub_name(guild, me).into())]);
                (
                    Some(mark),
                    words(
                        self.hub_colored_name(guild, me, name, 14.),
                        dc_intl::t("y1neEe").to_owned(),
                    ),
                )
            }
            None => (
                (!compact).then(|| {
                    service(
                        icon("settings_activity_privacy", 18., "--icon-default").into_any_element(),
                    )
                }),
                words(
                    one_line(14., 600., "--text-strong").child(dc_intl::t("WhdCGP")),
                    dc_intl::format("49Jv0I", &[("widgetName", title.to_owned().into())]),
                ),
            ),
        };
        let label = if connected { "KY0ilj" } else { "jB1fWC" };
        let widget_name = title.to_owned();
        let button = modal::button(
            "server-hub-music-contribute",
            dc_intl::t(label),
            Tone::Secondary,
            move |this, _, cx| this.open_music_sharing(guild, widget_name.clone(), cx),
        );
        let button = if connected {
            button
        } else {
            button.with_icon("link_plus", 16., "--control-secondary-text-default")
        };
        div()
            .mx(px(12.))
            .p(px(8.))
            .rounded(px(super::super::theme_radius(8.)))
            .bg(color("--background-mod-subtle"))
            .border_1()
            .border_color(color("--border-subtle"))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(mark)
                    .child(lines),
            )
            .child(
                div()
                    .flex_none()
                    .child(modal::small_footer_button(button, cx)),
            )
            .into_any_element()
    }

    /// `nS`: when the numbers change, and whose they are.
    fn music_footer(&self, place: &Place, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = place.id("music-spotify");
        div()
            .h(px(40.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon("mod_refresh", 12., "--icon-subtle").flex_none())
                    .child(one_line(12., 500., "--text-subtle").child(dc_intl::t("3/DOFo"))),
            )
            .child(
                div()
                    .id(id)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(gpui::FontWeight(500.))
                    .text_color(color("--text-subtle"))
                    .hover(|style| style.text_color(color("--text-default")))
                    .aria_label(SharedString::from(dc_intl::t("jUr+wF")))
                    .child(icon("spotify_neutral", 16., "--icon-strong"))
                    .when(!compact, |link| link.child(dc_intl::t("ZdPp2q")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow_untrusted_link(SPOTIFY_HOME, cx);
                    })),
            )
            .into_any_element()
    }

    /// `nr`: the cards in a row that scrolls sideways, with arrows over the covers.
    fn music_carousel(
        &self,
        place: &Place,
        tiles: Vec<Tile>,
        compact: bool,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const EDGE: f32 = 8.;
        let (width, cover, least) = card_size(compact);
        let row = Row {
            card: width,
            gap: GAP,
            client: place.width - 2. * EDGE,
            count: tiles.len(),
        };
        let at = -f32::from(scroll.offset().x);
        let group = place.id("music-row");
        let cards: Vec<AnyElement> = tiles
            .into_iter()
            .map(|tile| self.music_tile(place, tile, (width, cover, least), cx))
            .collect();
        let arrow = |left: bool, cx: &mut Context<Self>| {
            let enabled = if left {
                at > 0.
            } else {
                at < row.max_scroll() - 1.
            };
            let (part, name, label) = if left {
                ("music-left", "arrow_large_left", "FQx1Ru")
            } else {
                ("music-right", "arrow_large_right", "H4hwjn")
            };
            let scroll = scroll.clone();
            div()
                .id(place.id(part))
                .size(px(40.))
                .rounded(px(super::super::theme_radius(8.)))
                .border_1()
                .border_color(color("--control-overlay-secondary-border-default"))
                .bg(gpui::rgba(0x0000_008f))
                .flex()
                .items_center()
                .justify_center()
                .aria_label(SharedString::from(dc_intl::t(label)))
                .child(icon(name, 20., "--white"))
                .when(!enabled, |arrow| arrow.invisible())
                .when(enabled, |arrow| {
                    arrow
                        .cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let to = row.page_step(left, at);
                            scroll.set_offset(gpui::point(px(-to), px(0.)));
                            cx.notify();
                        }))
                })
        };
        let arrows = (row.max_scroll() > 0.5).then(|| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(EDGE))
                .h(px(cover + 2. * EDGE))
                .px(px(EDGE + 12.))
                .flex()
                .items_center()
                .justify_between()
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
                .child(arrow(true, cx))
                .child(arrow(false, cx))
        });
        div()
            .group(group)
            .relative()
            .p(px(EDGE))
            .child(
                div()
                    .id(place.id("music-cards"))
                    .w_full()
                    .overflow_x_scroll()
                    // An upright wheel scrolls the page, not the row.
                    .restrict_scroll_to_axis()
                    .track_scroll(&scroll)
                    .child(div().flex().gap(px(GAP)).children(cards)),
            )
            .children(arrows)
            .into_any_element()
    }

    fn music_tile(
        &self,
        place: &Place,
        tile: Tile,
        (width, cover, least): (f32, f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = place.id(&tile.key);
        let picture = tile
            .picture
            .as_deref()
            .and_then(|url| self.hub_picture(url));
        let radius = if tile.round {
            px(cover / 2.)
        } else {
            px(super::super::theme_radius(8.))
        };
        let fallback = if tile.round {
            "music_artist"
        } else {
            "music_album"
        };
        let art = div()
            .relative()
            .size(px(cover))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .map(|art| match picture {
                Some(picture) => art.child(
                    img(picture)
                        .size_full()
                        .rounded(radius)
                        .object_fit(gpui::ObjectFit::Cover),
                ),
                None => art
                    .bg(color("--background-mod-subtle"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(fallback, 24., "--icon-muted")),
            })
            .when(tile.selected, |art| {
                art.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(radius)
                        .bg(color("--background-scrim"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("record_player", 24., "--white")),
                )
            });
        let words = tile.title.map(|title| {
            div()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    text(14., 600., "--text-default")
                        .line_clamp(tile.lines)
                        .text_ellipsis()
                        .child(title),
                )
                .children(
                    tile.subtitle
                        .map(|artist| one_line(12., 400., "--text-muted").child(artist)),
                )
        });
        let surface = div()
            .id(place.id(&format!("{}-open", tile.key)))
            .w(px(width))
            .min_h(px(least))
            .p(px(8.))
            .rounded(px(super::super::theme_radius(12.)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(tile.selected, |card| {
                card.bg(color("--background-mod-normal"))
            })
            .when(!tile.selected, |card| {
                card.group_hover(group.clone(), |style| {
                    style.bg(color("--background-mod-subtle"))
                })
            })
            .child(art)
            .children(words);
        let surface = match tile.open {
            Open::Nothing => surface,
            Open::Link(url) => surface
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.follow_untrusted_link(&url, cx))),
            Open::Song(track) => {
                let widget = place.widget.id.clone();
                surface
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_hub_music(&widget, |view| view.press(&track), cx);
                    }))
            }
        };
        let share = tile.share.map(|share| {
            let button = div()
                .id(place.id(&format!("{}-share", tile.key)))
                .size(px(32.))
                .rounded(px(super::super::theme_radius(8.)))
                .border_1()
                .border_color(color("--control-overlay-secondary-border-default"))
                .bg(color("--control-overlay-secondary-background-default"))
                .hover(|style| style.bg(color("--control-overlay-secondary-background-hover")))
                .active(|style| style.bg(color("--control-overlay-secondary-background-active")))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .aria_label(SharedString::from(dc_intl::t("Ej3B3Y")))
                .child(icon(
                    "msg_forward",
                    16.,
                    "--control-overlay-secondary-icon-default",
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_share_music(share.clone(), window, cx);
                }));
            div()
                .absolute()
                .top(px(12.))
                .right(px(12.))
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
                .child(self.with_tip(
                    place.id(&format!("{}-share-tip", tile.key)),
                    Tip::text(dc_intl::t("RDE0Sc"), Side::Top),
                    button,
                    cx,
                ))
        });
        div()
            .group(group.clone())
            .relative()
            .flex_none()
            .child(surface)
            .children(share)
            .into_any_element()
    }

    /// `ni`: the chosen song, who listened to it and how often it was played.
    fn song_band(
        &self,
        place: &Place,
        song: &Song,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let change = trend(song.change);
        let player = (place.width >= PLAYER)
            .then(|| {
                let url = format!("https://open.spotify.com/track/{}", song.track);
                super::super::spotify_card::fallback_links(&url, &[]).pop()
            })
            .flatten()
            .map(|link| self.spotify_card(place.guild, 0, &link, None, false, cx));
        let faces: Vec<Id> = song
            .facepile
            .iter()
            .copied()
            .filter(|user| !self.hub_hides(*user))
            .take(3)
            .filter(|user| self.hub_knows(*user))
            .collect();
        let others = song.listeners.saturating_sub(faces.len() as u64);
        let pile = (!faces.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .child(self.hub_facepile(place, &faces, 24., cx))
                .when(others > 0, |pile| {
                    pile.child(
                        div()
                            .h(px(24.))
                            .min_w(px(24.))
                            .px(px(4.))
                            .rounded_full()
                            .bg(color("--background-mod-strong"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                text(14., 600., "--text-subtle")
                                    .child(dc_intl::format("bFIg0R", &[("count", others.into())])),
                            ),
                    )
                })
        });
        band(compact)
            .children(player.map(|player| div().flex_none().child(player)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(pile)
                    .child(detail(
                        Some((
                            "7hHUIS",
                            vec![
                                ("count", song.plays.into()),
                                ("trend", direction(change).into()),
                            ],
                        )),
                        change,
                    )),
            )
            .into_any_element()
    }

    fn music_listeners(
        &self,
        place: &Place,
        listeners: &[Listener],
        own: Option<Id>,
        scroll: ScrollHandle,
        upsell: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if listeners.len() < LISTENERS {
            let empty = self.hub_empty(Empty {
                illustration: EMPTY_MUSIC,
                min_height: 136.,
                title: dc_intl::t("ULK65a"),
                body: dc_intl::format("ZQxU8v", &[("memberCount", (LISTENERS as u64).into())]),
                action: None,
            });
            return div().child(empty).children(upsell).into_any_element();
        }
        // The current user's row comes after the ranking when they are not in it.
        let mut rows: Vec<(Id, Option<&Listener>, Option<usize>)> = listeners
            .iter()
            .enumerate()
            .map(|(index, listener)| (listener.user, Some(listener), Some(index + 1)))
            .collect();
        if let Some(me) = own.filter(|me| upsell.is_none() && rows.iter().all(|row| row.0 != *me)) {
            rows.push((me, None, None));
        }
        rows.retain(|row| self.hub_knows(row.0) || Some(row.0) == own);
        let foot = if upsell.is_some() {
            UPSELL_ROOM
        } else {
            LIST_PADDING
        };
        let content = LIST_PADDING + rows.len() as f32 * LISTENER_ROW + foot;
        let viewport = content.min(LIST_HEIGHT);
        let scrolled = -f32::from(scroll.offset().y);
        let gone = rows
            .iter()
            .position(|row| Some(row.0) == own)
            .filter(|_| upsell.is_none())
            .and_then(|index| {
                let top = LIST_PADDING + index as f32 * LISTENER_ROW;
                let side = away(top, LISTENER_ROW, scrolled, viewport)?;
                Some((
                    side,
                    rows[index],
                    centred(top, LISTENER_ROW, viewport, content),
                ))
            });
        let drawn: Vec<AnyElement> = rows
            .iter()
            .map(|row| {
                let mine = Some(row.0) == own;
                self.music_listener(place, *row, mine, mine && gone.is_some(), false, cx)
            })
            .collect();
        let floating = gone.map(|(side, row, _)| {
            let shade = fade(side == Away::Top);
            let row = div()
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .when(side == Away::Top, |row| row.top(px(8.)))
                .when(side == Away::Bottom, |row| row.bottom(px(8.)))
                .rounded(px(super::super::theme_radius(8.)))
                .shadow(vec![super::super::shadow_medium()])
                .child(self.music_listener(place, row, true, false, true, cx));
            div().absolute().inset_0().child(shade).child(row)
        });
        let covered = upsell.map(|upsell| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(4.))
                .occlude()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(12.))
                        .right(px(12.))
                        .rounded(px(super::super::theme_radius(8.)))
                        .bg(settings::client_theme::solid("--background-surface-high")),
                )
                .child(div().relative().child(upsell))
        });
        div()
            .relative()
            .child(
                div()
                    .id(place.id("music-listeners"))
                    .max_h(px(LIST_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .px(px(8.))
                    .pt(px(LIST_PADDING))
                    .pb(px(foot))
                    .children(drawn),
            )
            .children(covered.is_some().then(|| fade(false)))
            .children(covered)
            .children(floating)
            .child(settings::auto_scrollbar(scroll))
            .into_any_element()
    }

    fn music_listener(
        &self,
        place: &Place,
        (user, listener, rank): (Id, Option<&Listener>, Option<usize>),
        own: bool,
        dimmed: bool,
        floating: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let compact = place.width < COMPACT;
        let guild = place.guild;
        let hidden = self.hub_hides(user);
        let face = if hidden {
            self.hidden_face(user, 32., 16.)
        } else {
            self.hub_avatar(guild, user, 32.)
        };
        let crown = (rank == Some(1)).then(|| {
            div().absolute().left(px(-4.)).top(px(-6.)).child(
                gpui::svg()
                    .path("icons/owner_crown.svg")
                    .size(px(12.))
                    .text_color(color("--icon-feedback-warning"))
                    .with_transformation(gpui::Transformation::rotate(gpui::radians(
                        (-40_f32).to_radians(),
                    ))),
            )
        });
        let last = listener
            .filter(|_| !hidden)
            .and_then(|listener| Some((listener.track.clone()?, listener.artist.clone())))
            .map(|(track, artist)| {
                let words = match artist {
                    Some(artist) => highlighted(
                        "QqaqBg",
                        &[("trackTitle", track.into()), ("artistName", artist.into())],
                    ),
                    None => highlighted("ZMJ8Mt", &[("trackTitle", track.into())]),
                };
                one_line(12., 500., "--text-subtle").child(words)
            });
        let part = if floating { "floating-" } else { "" };
        let identity = div()
            .id(place.id(&format!("listener-{part}{user}")))
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().relative().flex_none().child(face).children(crown))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(self.ranked_name(guild, user, 14.).line_height(px(18.)))
                    .children(last),
            )
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_full_profile_modal(user, cx)));
        let plays =
            listener.map(|listener| {
                div()
                    .flex_none()
                    .when(!compact, |plays| plays.w(px(112.)))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(icon("boost_circle_play", 12., "--icon-muted"))
                    .child(text(14., 500., "--text-strong").whitespace_nowrap().child(
                        dc_intl::format("7X+3f8", &[("count", listener.plays.into())]),
                    ))
            });
        let under = settings::client_theme::solid(if own {
            "--background-surface-highest"
        } else {
            "--background-surface-high"
        });
        let artists = listener.filter(|_| !compact).map(|listener| {
            div()
                .w(px(96.))
                .flex_none()
                .flex()
                .justify_end()
                .child(self.music_artists(listener, under, cx))
        });
        let row = div()
            .h(px(LISTENER_ROW))
            .rounded(px(super::super::theme_radius(8.)));
        let row = if own {
            own_row(row).child(inset_border())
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
                .gap(px(8.))
                .child(identity)
                .children(plays)
                .children(artists),
        )
        .when(dimmed, |row| row.opacity(0.5))
        .into_any_element()
    }

    /// `nP`: a listener's artists as overlapping tiles.
    fn music_artists(
        &self,
        listener: &Listener,
        under: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let drawn = listener.artists.len().min(3);
        let more = listener.artist_count.saturating_sub(drawn);
        let last = drawn + usize::from(more > 0);
        let tile = || {
            div()
                .size(px(24.))
                .bg(color("--background-mod-normal"))
                .flex()
                .items_center()
                .justify_center()
        };
        let mut tiles: Vec<AnyElement> = Vec::new();
        for (index, artist) in listener.artists.iter().take(3).enumerate() {
            let picture = artist
                .image
                .as_deref()
                .and_then(|hash| self.hub_picture(&picture_url(hash)));
            let content = match picture {
                Some(picture) => img(picture)
                    .size(px(24.))
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
                None => tile()
                    .child(icon("music_artist", 12., "--icon-subtle"))
                    .into_any_element(),
            };
            let notched = index + 1 < last;
            tiles.push(
                self.guild_stack_tile(content, 24., notched, under, cx)
                    .when(notched, |tile| tile.mr(px(-5.)))
                    .into_any_element(),
            );
        }
        if drawn > 0 && more > 0 {
            let content = tile()
                .child(text(12., 600., "--text-subtle").child(dc_intl::format(
                    "bFIg0R",
                    &[("count", (more as u64).into())],
                )))
                .into_any_element();
            tiles.push(
                self.guild_stack_tile(content, 24., false, under, cx)
                    .into_any_element(),
            );
        }
        div().flex().items_center().children(tiles)
    }
}

fn band(compact: bool) -> gpui::Div {
    div()
        .min_h(px(if compact { 64. } else { 80. }))
        .flex_none()
        .px(px(16.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(16.))
}

/// A line of a band: the words with their numbers raised, then the trend.
fn detail(words: Option<(&str, Vec<(&str, dc_intl::Arg<'_>)>)>, trend: Option<Trend>) -> gpui::Div {
    div()
        .min_w(px(0.))
        .flex()
        .flex_wrap()
        .items_center()
        .children(
            words.map(|(key, values)| {
                text(12., 500., "--text-subtle").child(highlighted(key, &values))
            }),
        )
        .children(trend.map(|trend| {
            let (name, tint) = if trend.up {
                ("safety_back", "--text-feedback-positive")
            } else {
                ("automod_arrow", "--text-feedback-critical")
            };
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(icon(name, 12., tint))
                .child(text(12., 500., "--text-strong").child(dc_intl::format(
                    "h+LUpk",
                    &[("percent", trend.percent.into())],
                )))
        }))
}

/// `nn`: a headline over a detail; nothing without either.
fn summary_band(
    headline: Option<String>,
    line: Option<gpui::Div>,
    compact: bool,
) -> Option<AnyElement> {
    if headline.is_none() && line.is_none() {
        return None;
    }
    Some(
        band(compact)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(
                        headline.map(|headline| text(24., 600., "--text-default").child(headline)),
                    )
                    .children(line),
            )
            .into_any_element(),
    )
}

/// The minutes listened, rounded; none below one.
fn minutes(listening_ms: f64) -> Option<u64> {
    let minutes = (listening_ms / 60_000.).round() as u64;
    (minutes >= 1).then_some(minutes)
}

fn songs_band(music: &PopularMusic, compact: bool) -> Option<AnyElement> {
    let change = trend(music.trend.map(|share| share * 100.));
    let words = (music.distinct_listeners >= 1).then(|| {
        (
            "AzIhRB",
            vec![
                ("count", music.distinct_listeners.into()),
                ("trend", direction(change).into()),
            ],
        )
    });
    let line = (words.is_some() || change.is_some()).then(|| detail(words, change));
    let headline = minutes(music.listening_ms)
        .map(|minutes| dc_intl::format("+5b01q", &[("minutes", minutes.into())]));
    summary_band(headline, line, compact)
}

fn artists_band(music: &PopularMusic, compact: bool) -> Option<AnyElement> {
    let change = trend(music.trend.map(|share| share * 100.));
    let words = (music.distinct_listeners >= 1 && music.distinct_artists >= 1).then(|| {
        (
            "yGqf0D",
            vec![
                ("memberCount", music.distinct_listeners.into()),
                ("artistCount", music.distinct_artists.into()),
                ("trend", direction(change).into()),
            ],
        )
    });
    let line = (words.is_some() || change.is_some()).then(|| detail(words, change));
    let headline = (music.distinct_songs >= 1)
        .then(|| dc_intl::format("W8etVA", &[("count", music.distinct_songs.into())]));
    summary_band(headline, line, compact)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(track: &str, plays: u64, facepile: Vec<Id>) -> Song {
        Song {
            track: track.to_owned(),
            title: "Title".to_owned(),
            artist_id: "a".to_owned(),
            artist: "Artist".to_owned(),
            cover: None,
            listeners: 3,
            change: None,
            facepile,
            plays,
        }
    }

    fn music(songs: Vec<Song>, listeners: Vec<Listener>) -> PopularMusic {
        PopularMusic {
            songs,
            artists: Vec::new(),
            listeners,
            plays: 0,
            distinct_listeners: 0,
            distinct_songs: 0,
            distinct_artists: 0,
            listening_ms: 0.,
            trend: None,
        }
    }

    fn listener(user: Id) -> Listener {
        Listener {
            user,
            plays: 1,
            track: None,
            artist: None,
            artists: Vec::new(),
            artist_count: 0,
        }
    }

    #[test]
    fn another_view_lets_the_song_go() {
        let mut view = MusicView::default();
        view.press("one");
        assert_eq!(view.selected.as_deref(), Some("one"));
        view.press("two");
        assert_eq!(view.selected.as_deref(), Some("two"));
        view.press("two");
        assert_eq!(view.selected, None);
        view.press("one");
        view.show(Tab::Songs);
        assert_eq!(view.selected.as_deref(), Some("one"));
        view.show(Tab::Artists);
        assert_eq!((view.tab, view.selected), (Tab::Artists, None));
    }

    #[test]
    fn songs_nobody_played_are_no_ranking() {
        assert!(is_empty(&music(Vec::new(), Vec::new())));
        assert!(is_empty(&music(
            vec![song("one", 0, Vec::new())],
            Vec::new()
        )));
        assert!(!is_empty(&music(
            vec![song("one", 1, Vec::new())],
            Vec::new()
        )));
    }

    #[test]
    fn someone_who_does_not_contribute_is_not_shown() {
        let all = music(
            vec![song("one", 1, vec![7, 8])],
            vec![listener(8), listener(7)],
        );
        let seen = seen_by(&all, Some(7));
        assert_eq!(seen.songs[0].facepile, [8]);
        assert_eq!(seen.listeners.len(), 1);
        assert_eq!(*seen_by(&all, None), all);
    }

    #[test]
    fn a_change_that_rounds_to_nothing_is_no_trend() {
        assert_eq!(trend(None), None);
        assert_eq!(trend(Some(0.4)), None);
        let down = trend(Some(-12.6)).unwrap();
        assert_eq!((down.up, down.percent), (false, 13));
        assert_eq!(direction(Some(down)), "down");
        assert_eq!(minutes(20_000.), None);
        assert_eq!(minutes(90_000.), Some(2));
    }

    #[test]
    fn an_artist_without_a_name_opens_nothing() {
        let nameless = Artist {
            id: "a".to_owned(),
            name: None,
            image: Some("hash".to_owned()),
        };
        let tile = artist_tile(&nameless);
        assert!(matches!(tile.open, Open::Nothing));
        assert!(tile.share.is_none());
        let named = artist_tile(&Artist {
            name: Some("Name".to_owned()),
            ..nameless
        });
        assert!(matches!(named.open, Open::Link(url)
            if url == "https://open.spotify.com/artist/a?utm_source=discord&utm_medium=desktop"));
        assert_eq!(
            song_tile(&song("t", 1, Vec::new()), false)
                .share
                .unwrap()
                .url,
            "https://open.spotify.com/track/t?utm_source=discord&utm_medium=desktop"
        );
    }
}
