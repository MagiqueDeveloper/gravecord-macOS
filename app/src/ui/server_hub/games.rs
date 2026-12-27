//! The popular games widget (`POPULAR_GAMES` of module 220744, stylesheets 948852, 365611 and 560328), and the games
//! both rankings name (`em` of the same module).

use super::super::modal::{self, Tone};
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, cdn, color, game_profile, icon, inventory_popout};
use super::data::{Game, PopularGames, Status, WidgetData};
use super::page::{Card, Empty, Place, failed, loading, one_line, text};
use super::sharing::Requirement;
use crate::parity::Parity as _;
use dc_state::Id;
use gpui::{
    AnyElement, Bounds, Context, IntoElement, Pixels, Point, SharedString, div, img, prelude::*, px,
};
use serde_json::Value;

pub(super) const EMPTY_GAMES: &str =
    "d561fd91d87017743133e6f7c82388345a8938aa2434a28cc42077d126076514.svg";
/// Fewer people than this and nothing is ranked.
pub(super) const PEOPLE: u64 = 3;
const COLUMNS: (f32, f32) = (1., 5.);
/// `(width - 32 + 12) / 108`: the cards are at least 96px wide with 12px between them, inside 16px.
const PADDING: f32 = 16.;
const GAP: f32 = 12.;
/// From here on the footer shows four faces, not two.
const WIDE: f32 = 480.;
/// How many members the list of a game's players names.
const NAMED_PLAYERS: usize = 5;
const PLAYER_ROW: f32 = 36.;

/// One game of a ranking, from its application's public record and its `/games` record.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct HubGame {
    /// The `/games` record, for its profile.
    pub game: Option<String>,
    pub name: String,
    pub icon: Option<String>,
    pub cover: Option<String>,
    /// What stands in for a missing cover.
    pub cover_icon: Option<String>,
    pub loading: bool,
}

/// `application`: its record, `None` before the answer and (`answered`) when there is none. `game`: the canonical
/// game's record, `None` while it is on its way.
fn resolve(application: Option<&Value>, game: Option<Option<&Value>>, answered: bool) -> HubGame {
    let unknown = |loading: bool| HubGame {
        name: dc_intl::t("GIWFlF").to_owned(),
        loading,
        ..HubGame::default()
    };
    let Some(application) = application else {
        return unknown(!answered);
    };
    let (Some(id), Some(name)) = (application["id"].as_str(), application["name"].as_str()) else {
        return unknown(false);
    };
    let canonical = inventory_popout::canonical_game_id(application);
    if canonical.is_some() && game.is_none() {
        return unknown(true);
    }
    let game = game.flatten();
    let art = |what: &str, side: u32| {
        let game = game?;
        game_profile::asset(game["id"].as_str()?, &game["media"][what], side)
    };
    let icon = |side: u32| {
        application["icon"]
            .as_str()
            .map(|hash| cdn::app_icon(id, hash, side))
    };
    HubGame {
        game: canonical.map(str::to_owned),
        name: game
            .and_then(|game| game["name"].as_str())
            .unwrap_or(name)
            .to_owned(),
        icon: icon(64),
        cover: art("cover", 512),
        cover_icon: art("icon", 256).or_else(|| icon(256)),
        loading: false,
    }
}

pub(super) fn columns(width: f32) -> usize {
    ((width - 2. * PADDING + GAP) / (96. + GAP))
        .floor()
        .clamp(COLUMNS.0, COLUMNS.1) as usize
}

fn is_empty(popular: &PopularGames) -> bool {
    popular.games.is_empty() || popular.total_users < PEOPLE
}

/// The ranking without `user` in its lists of people. Its numbers stay.
fn without(popular: &PopularGames, user: Id) -> PopularGames {
    let mut popular = popular.clone();
    popular.users.retain(|id| *id != user);
    for game in &mut popular.games {
        game.users.retain(|id| *id != user);
    }
    popular
}

/// What a ranking says to someone who is not in it, and its button (`X` of module 220744).
pub(super) fn requirement_words(
    requirement: Requirement,
    games: bool,
) -> (&'static str, &'static str) {
    match requirement {
        Requirement::ActivitySharing => (
            dc_intl::t(if games { "wyK5KO" } else { "8y885d" }),
            dc_intl::t("fMbgeZ"),
        ),
        Requirement::Personalization => (
            dc_intl::t(if games { "uQOR1j" } else { "mTARYx" }),
            dc_intl::t("3/IlR0"),
        ),
        Requirement::All => (dc_intl::t("hYjG3N"), dc_intl::t("3/IlR0")),
    }
}

/// Where the list of a game's players goes: 8px under the number, or over it when the window ends before the list
/// and there is more room above (`autoInvert` of module 265872).
fn players_place(
    number: Bounds<Pixels>,
    height: f32,
    window: f32,
) -> (Point<Pixels>, gpui::Anchor) {
    let below = window - f32::from(number.bottom()) - 8. - height;
    let above = f32::from(number.top()) - 8. - height;
    if below < 0. && above > below {
        let position = gpui::point(number.left(), number.top() - px(8.));
        (position, gpui::Anchor::BottomLeft)
    } else {
        let position = gpui::point(number.left(), number.bottom() + px(8.));
        (position, gpui::Anchor::TopLeft)
    }
}

/// The list of who plays a game, open under its number.
pub(super) struct Players {
    pub anchor: SharedString,
    pub users: Vec<Id>,
    pub total: u64,
}

impl Root {
    /// A game a ranking names.
    pub(super) fn hub_game(&self, app: &str) -> HubGame {
        let key = format!("presence-app:{app}");
        let application = self.hub_application(app);
        let answered = self.fetched.get(&key).is_some_and(Value::is_array)
            || self.fetch_failures.contains_key(&key);
        let canonical = application.and_then(inventory_popout::canonical_game_id);
        let record = canonical.and_then(|id| {
            let key = format!("game-profile:{id}");
            match self.fetched.get(&key) {
                Some(body) => Some(body.as_array().and_then(|games| games.first())),
                None => self.fetch_failures.contains_key(&key).then_some(None),
            }
        });
        resolve(application, record, answered)
    }

    /// The public record of an application, once it is here.
    pub(super) fn hub_application(&self, app: &str) -> Option<&Value> {
        self.fetched
            .get(&format!("presence-app:{app}"))?
            .as_array()?
            .first()
    }

    /// Asks for the records of the games the open hub names, first the applications, then their games.
    pub(super) fn request_server_hub_games(&mut self, guild: Id) {
        let mut apps: Vec<String> = Vec::new();
        let Some(entry) = self.server_hub.hydrations.get(&guild) else {
            return;
        };
        for data in entry
            .widgets
            .values()
            .filter_map(|widget| widget.data.as_ref())
        {
            match &**data {
                WidgetData::Leaderboard(board) => {
                    apps.extend(board.entries.iter().flat_map(|entry| entry.apps.clone()));
                }
                WidgetData::Games(popular) => {
                    apps.extend(popular.games.iter().map(|game| game.app.clone()));
                }
                WidgetData::Music(_) | WidgetData::Nothing => {}
            }
        }
        if apps.is_empty() {
            return;
        }
        self.request_presence_apps_batch(&apps);
        let games: Vec<String> = apps
            .iter()
            .filter_map(|app| {
                inventory_popout::canonical_game_id(self.hub_application(app)?).map(str::to_owned)
            })
            .collect();
        self.request_game_records_batch(&games);
    }

    /// The game's profile, when it has one to open.
    pub(super) fn hub_game_opens(&self, game: &HubGame) -> Option<String> {
        game.game
            .clone()
            .filter(|id| self.game_profile_available(id))
    }

    pub(super) fn popular_games_card(&self, place: &Place, cx: &mut Context<Self>) -> Card {
        let body = match (place.hydration.status, place.hydration.data.as_deref()) {
            (_, Some(WidgetData::Games(popular))) => {
                // Someone who is not ranked does not see themselves among the others.
                let own = self
                    .server_hub_sharing(place.guild)
                    .requirement()
                    .and(self.stores.current_user.as_ref())
                    .map(|me| me.id);
                match own {
                    Some(own) => self.popular_games(place, &without(popular, own), cx),
                    None => self.popular_games(place, popular, cx),
                }
            }
            (Status::Error, _) => failed(),
            _ => loading(),
        };
        Card {
            title: place.title(dc_intl::t("GZsvDx")),
            icon: Some("bot_game_controller"),
            body: Some(body),
            ..Card::default()
        }
    }

    /// The button that opens "Share your activity".
    pub(super) fn hub_sharing_button(
        &self,
        id: &'static str,
        label: &'static str,
        guild: Id,
        requirement: Requirement,
        description: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        modal::small_footer_button(
            modal::button(id, label, Tone::Secondary, move |this, _, cx| {
                this.open_activity_sharing(guild, requirement, description, cx);
            }),
            cx,
        )
    }

    fn popular_games(
        &self,
        place: &Place,
        popular: &PopularGames,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let requirement = self.server_hub_sharing(place.guild).requirement();
        if is_empty(popular) {
            let words = if requirement.is_some() {
                "JDAHQV"
            } else {
                "LeSGal"
            };
            return self.hub_empty(Empty {
                illustration: EMPTY_GAMES,
                min_height: 273.,
                title: dc_intl::t("ULK65a"),
                body: dc_intl::format(words, &[("memberCount", PEOPLE.into())]),
                action: requirement.map(|requirement| {
                    self.hub_sharing_button(
                        "server-hub-games-share",
                        dc_intl::t("A4ZMJL"),
                        place.guild,
                        requirement,
                        dc_intl::t("e7pD5m"),
                        cx,
                    )
                }),
            });
        }
        let count = columns(place.width);
        let card = (place.width - 2. * PADDING - GAP * (count - 1) as f32) / count as f32;
        let cards: Vec<AnyElement> = popular
            .games
            .iter()
            .take(count)
            .map(|game| self.popular_game(place, game, card, cx))
            .collect();
        let upsell = requirement.map(|requirement| {
            let (words, cta) = requirement_words(requirement, true);
            div()
                .mx(px(16.))
                .mb(px(16.))
                .px(px(12.))
                .py(px(8.))
                .bg(color("--background-mod-subtle"))
                .border_1()
                .border_color(color("--border-subtle"))
                .rounded(px(super::super::theme_radius(8.)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .min_w(px(0.))
                        .child(one_line(14., 600., "--text-default").child(dc_intl::t("WhdCGP")))
                        .child(
                            text(12., 500., "--text-subtle")
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(words),
                        ),
                )
                .child(div().flex_none().child(self.hub_sharing_button(
                    "server-hub-games-join",
                    cta,
                    place.guild,
                    requirement,
                    dc_intl::t("e7pD5m"),
                    cx,
                )))
        });
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(PADDING))
                    .flex()
                    .items_start()
                    .gap(px(GAP))
                    .children(cards),
            )
            .children(upsell)
            .child(self.popular_games_footer(place, popular, cx))
            .into_any_element()
    }

    fn popular_game(
        &self,
        place: &Place,
        game: &Game,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let known = self.hub_game(&game.app);
        let height = width * 4. / 3.;
        let radius = px(super::super::theme_radius(8.));
        let cover = div()
            .w(px(width))
            .h(px(height))
            .rounded(radius)
            .overflow_hidden()
            .bg(color("--background-mod-muted"))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.16),
                offset: gpui::point(px(0.), px(3.)),
                blur_radius: px(12.),
                spread_radius: px(0.),
                inset: false,
            }]);
        let card = div().w(px(width)).flex_none().flex().flex_col().gap(px(4.));
        if known.loading {
            return card.child(cover).into_any_element();
        }
        let art = match (&known.cover, &known.cover_icon) {
            (Some(url), _) => self.hub_picture(url).map(|picture| {
                img(picture)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .rounded(radius)
            }),
            // A game without a cover: its icon in the middle.
            (None, Some(url)) => self.hub_picture(url).map(|picture| {
                img(picture)
                    .size(px(width / 2.))
                    .rounded(px(super::super::theme_radius(8.)))
            }),
            (None, None) => None,
        };
        let opens = self.hub_game_opens(&known);
        let cover = cover
            .flex()
            .items_center()
            .justify_center()
            .children(art)
            .when(
                known.cover.is_none() && known.cover_icon.is_none(),
                |cover| cover.child(icon("bot_game_controller", 24., "--icon-muted")),
            );
        let cover = self.with_tip(
            place.id(&format!("game-cover-{}", game.app)),
            Tip::body(Body::Text(known.name.clone().into()), Side::Top),
            cover,
            cx,
        );
        let label = known.name.clone();
        let picture = div()
            .id(place.id(&format!("game-{}", game.app)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(cover)
            .child(one_line(14., 600., "--text-default").child(known.name))
            .when_some(opens, |picture, id| {
                picture
                    .cursor_pointer()
                    .aria_label(SharedString::from(dc_intl::format(
                        "8QLQB+",
                        &[("gameName", label.into())],
                    )))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_game_profile(id.clone(), cx);
                    }))
            });
        card.child(picture)
            .child(self.popular_game_players(place, game, cx))
            .into_any_element()
    }

    /// `isBlockedOrIgnored`: people the page does not name.
    pub(super) fn hub_hides(&self, user: Id) -> bool {
        self.is_blocked(user) || self.stores.is_ignored(user)
    }

    /// Whether the client knows who `user` is.
    pub(super) fn hub_knows(&self, user: Id) -> bool {
        self.stores.users.contains_key(&user)
    }

    /// How many play the game; it opens the list of the ones the client can name.
    fn popular_game_players(
        &self,
        place: &Place,
        game: &Game,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let users: Vec<Id> = game
            .users
            .iter()
            .copied()
            .filter(|user| !self.hub_hides(*user))
            .take(NAMED_PLAYERS)
            .filter(|user| self.hub_knows(*user))
            .collect();
        let key = place.id(&format!("players-{}", game.app));
        let opens = !users.is_empty();
        let total = game.players;
        let anchor = key.clone();
        let row = div()
            .id(key.clone())
            .group(key.clone())
            .relative()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon("role_person", 14., "--icon-subtle"))
            .child(
                text(14., 500., "--text-subtle")
                    .when(opens, |number| {
                        number.group_hover(key.clone(), |style| style.underline())
                    })
                    .child(total.to_string()),
            )
            .when(opens, |row| {
                row.cursor_pointer()
                    .child(self.anchor_probe(key.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(view) = this.server_hub.view.as_mut() {
                            view.players = Some(Players {
                                anchor: anchor.clone(),
                                users: users.clone(),
                                total,
                            });
                        }
                        cx.notify();
                    }))
            });
        div().flex().child(row).into_any_element()
    }

    /// The open list of a game's players, under its number.
    pub(in crate::ui) fn server_hub_players_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.server_hub.view.as_ref()?;
        let guild = view.guild;
        let players = view.players.as_ref()?;
        let anchor = self
            .tip_anchors
            .borrow()
            .get(players.anchor.as_ref())
            .copied()?;
        let row = |id: SharedString| {
            div()
                .id(id)
                .min_h(px(PLAYER_ROW))
                .p(px(8.))
                .rounded(px(super::super::theme_radius(4.)))
                .flex()
                .items_center()
                .gap(px(8.))
        };
        let named = players.users.iter().map(|user| {
            let user = *user;
            row(format!("server-hub-player-{user}").into())
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(self.hub_avatar(guild, user, 20.))
                .child(
                    one_line(14., 500., "--interactive-text-default")
                        .flex_1()
                        .child(self.hub_name(guild, user)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_server_hub_players();
                    this.open_full_profile_modal(user, cx);
                }))
                .into_any_element()
        });
        let rows: Vec<AnyElement> = named.collect();
        let others = players.total.saturating_sub(players.users.len() as u64);
        let others = (others > 0).then(|| {
            row("server-hub-players-others".into()).child(
                text(14., 500., "--interactive-text-default")
                    .opacity(0.5)
                    .child(dc_intl::format("F6iMs4", &[("count", others.into())])),
            )
        });
        // The rows, the padding and the border.
        let height = (rows.len() + usize::from(others.is_some())) as f32 * PLAYER_ROW + 18.;
        let (position, corner) = players_place(anchor, height, self.viewport.1);
        let menu = div()
            .id("server-hub-players")
            .parity_with_border("server-hub-players", 1.)
            .occlude()
            .min_w(px(188.))
            .max_w(px(320.))
            .p(px(8.))
            .rounded(px(super::super::theme_radius(8.)))
            .bg(super::super::settings::client_theme::solid(
                "--background-surface-high",
            ))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![super::super::shadow_high()])
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.close_server_hub_players();
                cx.notify();
            }))
            .children(rows)
            .children(others);
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(corner)
                    .position(position)
                    .snap_to_window_with_margin(px(12.))
                    .child(menu),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    pub(in crate::ui) fn close_server_hub_players(&mut self) -> bool {
        self.server_hub
            .view
            .as_mut()
            .is_some_and(|view| view.players.take().is_some())
    }

    fn popular_games_footer(
        &self,
        place: &Place,
        popular: &PopularGames,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let most = if place.width < WIDE { 2 } else { 4 };
        let faces: Vec<Id> = popular
            .users
            .iter()
            .copied()
            .filter(|user| !self.hub_hides(*user) && self.hub_knows(*user))
            .take(most)
            .collect();
        let others = popular.total_users.saturating_sub(faces.len() as u64);
        let words = dc_intl::format(
            "ED2GDQ",
            &[
                ("memberCount", popular.total_users.into()),
                ("gameCount", popular.total_games.into()),
            ],
        );
        let pile = (!faces.is_empty()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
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
                                text(12., 600., "--text-subtle")
                                    .child(dc_intl::format("G5PLYW", &[("count", others.into())])),
                            ),
                    )
                })
        });
        div()
            .border_t_1()
            .border_color(color("--border-subtle"))
            .px(px(12.))
            .py(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(one_line(12., 400., "--text-muted").child(words))
            .children(pile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_list_of_players_goes_over_its_number_at_the_windows_end() {
        let number =
            |top: f32| gpui::bounds(gpui::point(px(408.), px(top)), gpui::size(px(34.), px(18.)));
        let (position, corner) = players_place(number(300.), 234., 1000.);
        assert_eq!(position, gpui::point(px(408.), px(326.)));
        assert_eq!(corner, gpui::Anchor::TopLeft);
        let (position, corner) = players_place(number(895.), 234., 1000.);
        assert_eq!(position, gpui::point(px(408.), px(887.)));
        assert_eq!(corner, gpui::Anchor::BottomLeft);
        // Neither side has the room: the roomier one.
        assert_eq!(
            players_place(number(100.), 234., 300.).1,
            gpui::Anchor::TopLeft
        );
    }

    #[test]
    fn as_many_games_as_fit_are_shown() {
        assert_eq!(columns(100.), 1);
        assert_eq!(columns(343.), 2);
        assert_eq!(columns(344.), 3);
        assert_eq!(columns(560.), 5);
        assert_eq!(columns(2_000.), 5);
    }

    #[test]
    fn a_game_takes_its_record_over_the_application() {
        let application = json!({"id": "7", "type": 5, "name": "App", "icon": "ab"});
        assert!(resolve(None, None, false).loading);
        assert!(!resolve(None, None, true).loading);
        // The application is here, its game is not.
        assert!(resolve(Some(&application), None, false).loading);
        let bare = resolve(Some(&application), Some(None), false);
        assert_eq!((bare.name.as_str(), bare.loading), ("App", false));
        assert_eq!(bare.cover, None);
        let record =
            json!({"id": "7", "name": "Game", "media": {"cover": {"type": "hash", "value": "cd"}}});
        let full = resolve(Some(&application), Some(Some(&record)), false);
        assert_eq!(full.name, "Game");
        assert_eq!(full.game.as_deref(), Some("7"));
        assert!(full.cover.unwrap().contains("/app-icons/7/cd.png?size=512"));
        assert!(
            full.cover_icon
                .unwrap()
                .contains("/app-icons/7/ab.png?size=256")
        );
        // An application that is no game has nothing more to wait for.
        let tool = json!({"id": "8", "type": 1, "name": "Tool"});
        assert_eq!(resolve(Some(&tool), None, false).name, "Tool");
    }

    #[test]
    fn a_ranking_of_two_people_is_empty() {
        let popular = |total_users: u64, games: usize| PopularGames {
            games: vec![
                Game {
                    app: "1".to_owned(),
                    players: 1,
                    users: Vec::new(),
                };
                games
            ],
            users: Vec::new(),
            total_users,
            total_games: games as u64,
        };
        assert!(is_empty(&popular(2, 1)));
        assert!(is_empty(&popular(9, 0)));
        assert!(!is_empty(&popular(3, 1)));
    }

    #[test]
    fn a_person_is_left_out_of_the_lists_but_not_of_the_numbers() {
        let popular = PopularGames {
            games: vec![Game {
                app: "1".to_owned(),
                players: 3,
                users: vec![5, 6],
            }],
            users: vec![6, 5, 7],
            total_users: 3,
            total_games: 1,
        };
        let left = without(&popular, 5);
        assert_eq!((left.users, left.total_users), (vec![6, 7], 3));
        assert_eq!(
            (left.games[0].users.clone(), left.games[0].players),
            (vec![6], 3)
        );
    }
}
