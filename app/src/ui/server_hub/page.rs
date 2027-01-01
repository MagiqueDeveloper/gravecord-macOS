//! The Server Hub page (module 930417, stylesheets 312152 and 942857): the header, the draft notice, the banner with
//! the server's numbers and the grid of widgets, with the card every widget sits in (module 904109).

use super::super::modal::{self, Tone};
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color, icon, server_settings, settings};
use super::data::{Hydration, Kind, Space, Status, Widget};
use crate::parity::Parity as _;
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, Window, div, img,
    linear_color_stop, linear_gradient, prelude::*, px,
};
use std::sync::Arc;

/// `max-width` of the content and its padding.
const CONTENT_MAX: f32 = 1400.;
const PADDING: f32 = 16.;
const GAP: f32 = 16.;
/// `@container (min-width: 800px)`: from here on the page has a second column.
const TWO_COLUMNS: f32 = 800.;
const BANNER_HEIGHT: f32 = 240.;
const ILLUSTRATION: (f32, f32) = (160., 160. * 192. / 288.);
pub(super) const CONTENT_ASSETS: &str = "https://cdn.discordapp.com/assets/content/";
pub(super) const EMPTY_TEXT: &str =
    "1c5d5dd760fa15de3c2ad23c6b191aa9fd5eefde3c29367503b5d90af485a3e3.svg";
pub(super) const WHITEBOARD_PREVIEW: &str =
    "b501ac4c5a78c462100d3870ce7ab50a78ea7d9b2af6b8ee7a08b11bab82fb01.svg";

/// The design system's text sizes (`body-xs` to `heading-xl`) with their line heights.
pub(super) fn text(size: f32, weight: f32, tint: &str) -> gpui::Div {
    let line = match size as u32 {
        12 => 16.,
        14 => 18.,
        16 => 20.,
        20 => 24.,
        24 => 32.,
        other => other as f32 * 1.25,
    };
    div()
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(FontWeight(weight))
        .text_color(color(tint))
}

/// The same on one line, cut with an ellipsis.
pub(super) fn one_line(size: f32, weight: f32, tint: &str) -> gpui::Div {
    text(size, weight, tint)
        .min_w(px(0.))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// The message `key` with its marked parts (numbers, titles) raised.
pub(super) fn highlighted(key: &str, values: &dc_intl::Args<'_>) -> gpui::StyledText {
    let mut words = String::new();
    let mut marks = Vec::new();
    for (part, tag) in dc_intl::format_runs(key, values) {
        let start = words.len();
        words += &part;
        if tag.is_some() {
            marks.push((
                start..words.len(),
                gpui::HighlightStyle::color(color("--text-strong").into()),
            ));
        }
    }
    gpui::StyledText::new(words).with_highlights(marks)
}

/// The widths of the grid's columns in `width`: `2fr 1fr` with 16px between them, or one column.
pub(super) fn column_widths(width: f32) -> [f32; 2] {
    if width >= TWO_COLUMNS {
        let free = width - GAP;
        [free * 2. / 3., free / 3.]
    } else {
        [width, width]
    }
}

/// A widget's place on the page.
pub(super) struct Place<'a> {
    pub guild: Id,
    pub widget: &'a Widget,
    pub hydration: Hydration,
    /// Inside the card's border.
    pub width: f32,
}

impl Place<'_> {
    pub fn title(&self, fallback: &str) -> SharedString {
        match &self.widget.title {
            Some(title) => title.clone().into(),
            None => fallback.to_owned().into(),
        }
    }

    /// An element id of this widget.
    pub fn id(&self, part: &str) -> SharedString {
        format!("server-hub-{part}-{}", self.widget.id).into()
    }
}

/// What a widget puts into its card (module 904109 `G`).
#[derive(Default)]
pub(super) struct Card {
    pub title: SharedString,
    pub icon: Option<&'static str>,
    /// `--icon-subtle` unless told.
    pub icon_tint: Option<&'static str>,
    pub accessory: Option<AnyElement>,
    pub trailing: Option<AnyElement>,
    pub action: Option<AnyElement>,
    pub body: Option<AnyElement>,
}

fn probe(kind: Kind) -> &'static str {
    match kind {
        Kind::ImageText => "server-hub-image-text",
        Kind::Leaderboard => "server-hub-leaderboard",
        Kind::PopularGames => "server-hub-popular-games",
        Kind::PopularMusic => "server-hub-popular-music",
        Kind::Whiteboard => "server-hub-whiteboard-card",
    }
}

fn draw_card(kind: Kind, card: Card) -> AnyElement {
    let ends = card.trailing.is_some() || card.action.is_some();
    let header = div()
        .h(px(50.))
        .flex_none()
        .border_b_1()
        .border_color(color("--border-subtle"))
        .px(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .min_w(px(0.))
                .p(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .children(card.icon.map(|name| {
                    icon(name, 16., card.icon_tint.unwrap_or("--icon-subtle")).flex_none()
                }))
                .child(one_line(14., 500., "--text-strong").child(card.title))
                .children(card.accessory),
        )
        .when(ends, |header| {
            header.child(
                div()
                    .h_full()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .children(
                        card.trailing
                            .map(|trailing| div().h_full().flex().pr(px(8.)).child(trailing)),
                    )
                    .children(card.action),
            )
        });
    div()
        .parity_with_border(probe(kind), 1.)
        .bg(color("--background-surface-high"))
        .border_1()
        .border_color(color("--border-subtle"))
        .rounded(px(super::super::theme_radius(12.)))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(div().min_h(px(32.)).flex().flex_col().children(card.body))
        .into_any_element()
}

/// A secondary button at work: its label keeps its width and gives way to three dots.
pub(super) fn loading_button(id: &'static str, label: &'static str, height: f32) -> AnyElement {
    let small = height < 40.;
    div()
        .relative()
        .h(px(height))
        .min_w(px(if small { 60. } else { 100. }))
        .px(px(if small { 11. } else { 15. }))
        .rounded(px(8.))
        .border_1()
        .border_color(color("--border-muted"))
        .bg(color("--control-secondary-background-default"))
        .flex()
        .items_center()
        .justify_center()
        .child(
            text(
                if small { 14. } else { 16. },
                500.,
                "--control-secondary-text-default",
            )
            .opacity(0.)
            .child(label),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(super::super::components::dots(
                    id,
                    "--control-secondary-text-default",
                )),
        )
        .into_any_element()
}

/// A widget whose data is on its way.
pub(super) fn loading() -> AnyElement {
    div()
        .p(px(16.))
        .flex()
        .justify_center()
        .child(super::super::login::wandering_cubes())
        .into_any_element()
}

/// A widget whose data did not come after three tries.
pub(super) fn failed() -> AnyElement {
    div()
        .p(px(16.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(icon("warning_triangle", 24., "--icon-muted"))
        .child(
            text(14., 400., "--text-muted")
                .text_center()
                .child(dc_intl::t("F8FvUy")),
        )
        .into_any_element()
}

/// The state of a widget that has nothing to show (`S` of module 220744).
pub(super) struct Empty {
    pub illustration: &'static str,
    pub min_height: f32,
    pub title: &'static str,
    pub body: String,
    pub action: Option<AnyElement>,
}

impl Root {
    /// A picture of the page: what is here, asking for it when it is not.
    pub(super) fn hub_picture(&self, url: &str) -> Option<Arc<gpui::Image>> {
        let found = self.images.get(url).cloned();
        if found.is_none() {
            self.images.want(url.to_owned(), url.to_owned());
        }
        found
    }

    /// One of the hub's pictures under `/assets/content/`.
    pub(super) fn hub_content(&self, file: &str, width: f32, height: f32) -> gpui::Div {
        div().flex_none().w(px(width)).h(px(height)).children(
            self.hub_picture(&format!("{CONTENT_ASSETS}{file}"))
                .map(|picture| img(picture).w(px(width)).h(px(height))),
        )
    }

    pub(super) fn hub_empty(&self, empty: Empty) -> AnyElement {
        let words = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .text_center()
            .child(text(16., 600., "--text-default").child(empty.title))
            .child(text(14., 500., "--text-subtle").child(empty.body));
        div()
            .min_h(px(empty.min_height))
            .px(px(16.))
            .py(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .child(self.hub_content(empty.illustration, ILLUSTRATION.0, ILLUSTRATION.1))
            .child(words)
            .children(empty.action)
            .into_any_element()
    }

    pub(super) fn hub_avatar(&self, guild: Id, user: Id, side: f32) -> AnyElement {
        let user = self.user_of(user);
        let (key, url) = self.guild_avatar_source_in(&user, Some(guild));
        let picture = self.images.get(&key).cloned();
        if picture.is_none() {
            self.images.want(key, url);
        }
        match picture {
            Some(picture) => img(picture)
                .size(px(side))
                .flex_none()
                .rounded_full()
                .into_any_element(),
            None => div()
                .size(px(side))
                .flex_none()
                .rounded_full()
                .bg(color("--background-mod-strong"))
                .into_any_element(),
        }
    }

    pub(super) fn hub_name(&self, guild: Id, user: Id) -> String {
        self.guild_display_name_in(Some(guild), &self.user_of(user))
    }

    /// A name in the member's role colour.
    pub(super) fn hub_colored_name(
        &self,
        guild: Id,
        user: Id,
        name: String,
        size: f32,
    ) -> gpui::Div {
        let tint = self
            .role_color_of(user)
            .filter(|_| self.role_names_colored());
        one_line(size, 600., "--text-default")
            .when_some(tint, |line, tint| line.text_color(gpui::rgb(tint)))
            .child(self.role_named_in(Some(guild), &self.user_of(user), name))
    }

    /// A row of avatars, each over the end of the one before it, named on hover.
    pub(super) fn hub_facepile(
        &self,
        place: &Place,
        users: &[Id],
        side: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut faces: Vec<AnyElement> = Vec::new();
        for (index, user) in users.iter().enumerate() {
            let face = div()
                .rounded_full()
                .border_2()
                .border_color(color("--background-surface-high"))
                .child(self.hub_avatar(place.guild, *user, side));
            faces.push(
                self.with_tip(
                    place.id(&format!("face-{user}")),
                    Tip::body(
                        Body::Text(self.hub_name(place.guild, *user).into()),
                        Side::Top,
                    ),
                    face,
                    cx,
                )
                .when(index > 0, |face| face.ml(px(-8.)))
                .into_any_element(),
            );
        }
        div().flex().flex_none().items_center().children(faces)
    }

    pub(in crate::ui) fn server_hub_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(guild) = self.guild else {
            return div().into_any_element();
        };
        let page = |children: Vec<AnyElement>| {
            div()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .flex()
                .flex_col()
                .bg(color("--background-base-lower"))
                .children(children)
                .into_any_element()
        };
        let Some(space) = self.server_hub.space(guild) else {
            // No header until there is a hub (`null == F`). The wait between two tries still turns.
            let failed = self
                .server_hub
                .spaces
                .get(&guild)
                .is_some_and(|entry| entry.status == Status::Error && !entry.backoff.pending);
            let state = div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(if failed {
                    text(16., 400., "--text-muted")
                        .child(dc_intl::t("F8FvUy"))
                        .into_any_element()
                } else {
                    super::super::command_popout::spinning_circle(32.).into_any_element()
                });
            return page(vec![state.into_any_element()]);
        };
        let manage = self.stores.can_manage_guild_space(guild);
        let header = self.server_hub_header(guild, manage, cx);
        let body = self.server_hub_body(guild, &space, window, cx);
        if let Some(layout) = super::super::theme_layout() {
            return self.theme_page_panels(layout, header, body, cx);
        }
        page(vec![header, body])
    }

    fn server_hub_header(&self, guild: Id, manage: bool, cx: &mut Context<Self>) -> AnyElement {
        let key = "server-hub-settings";
        let cog = manage.then(|| {
            let button = div()
                .id(key)
                .size(px(32.))
                .rounded(px(super::super::theme_radius(8.)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                .active(|style| style.bg(color("--control-icon-only-background-active")))
                .child(icon(
                    "settings_small",
                    20.,
                    "--control-icon-only-icon-default",
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_server_settings_at(guild, server_settings::Page::Engagement, cx);
                }));
            self.with_tip(
                key,
                Tip::text(dc_intl::t("OBskVU"), Side::Bottom),
                button,
                cx,
            )
            .flex_none()
        });
        div()
            .h(px(super::super::channel_header_height()))
            .flex_none()
            .relative()
            // The line over the page (`.page_QQ_HWZ`). A floating-panel theme draws a panel's border instead.
            .when(super::super::theme_layout().is_none(), |header| {
                header
                    .h(px(super::super::channel_header_height() + 1.))
                    .pt(px(1.))
                    .child(settings::client_theme::frame_border_overlay(
                        settings::client_theme::BorderOver::Painted,
                    ))
                    .border_b_1()
                    .border_color(color("--border-subtle"))
            })
            .pl(px(20.))
            .pr(px(16.))
            .flex()
            .items_center()
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("community_house", 20., "--icon-muted")),
            )
            .child(text(16., 500., "--text-strong").child(dc_intl::t("04IVMq")))
            .child(div().flex_1())
            .children(cog)
            .into_any_element()
    }

    fn server_hub_body(
        &self,
        guild: Id,
        space: &Space,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let manage = self.stores.can_manage_guild_space(guild);
        let outer = self.page_width_for(self.viewport.0).min(CONTENT_MAX);
        let width = (outer - 2. * PADDING).max(0.);
        let widths = column_widths(width);
        let two = width >= TWO_COLUMNS;
        let mut drawn: Vec<AnyElement> = Vec::new();
        for (index, column) in space.columns(manage).iter().enumerate() {
            if column.is_empty() && !two {
                continue;
            }
            let mut cards: Vec<AnyElement> = Vec::new();
            for widget in column {
                let place = Place {
                    guild,
                    widget,
                    hydration: self.server_hub.hydration(guild, &widget.id),
                    width: widths[index] - 2.,
                };
                cards.push(self.server_hub_widget(&place, window, cx));
            }
            drawn.push(
                div()
                    .w(px(widths[index]))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .children(cards)
                    .into_any_element(),
            );
        }
        let scroll = self
            .server_hub
            .view
            .as_ref()
            .map(|view| view.scroll.clone())
            .unwrap_or_default();
        let notice = (manage && !self.server_hub_published(guild))
            .then(|| self.server_hub_notice(guild, cx));
        let content = div()
            .w(px(outer))
            .mx_auto()
            .p(px(PADDING))
            .pb(px(96.))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .children(notice)
            .child(self.server_hub_banner(guild, space, width))
            .child(
                div()
                    .flex()
                    .when(!two, |grid| grid.flex_col())
                    .items_start()
                    .gap(px(GAP))
                    .children(drawn),
            );
        div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .id("server-hub-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(content),
            )
            .child(settings::auto_scrollbar(scroll))
            .into_any_element()
    }

    /// The notice over a hub that only the server's managers see, with Publish.
    fn server_hub_notice(&self, guild: Id, cx: &mut Context<Self>) -> AnyElement {
        let status = self.server_hub.publish.get(&guild).copied();
        let failed = status == Some(Status::Error);
        let publish = if status == Some(Status::Loading) {
            loading_button("server-hub-publish", dc_intl::t("yul+0g"), 32.)
        } else {
            modal::small_footer_button(
                modal::button(
                    "server-hub-publish",
                    dc_intl::t("yul+0g"),
                    Tone::Secondary,
                    move |this, _, cx| this.publish_server_hub(guild, cx),
                ),
                cx,
            )
        };
        let (tint, words) = if failed {
            ("--text-feedback-critical", "F8FvUy")
        } else {
            ("--text-muted", "Z2z85q")
        };
        div()
            .px(px(16.))
            .py(px(12.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .rounded(px(super::super::theme_radius(16.)))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(icon("circle_info", 18., "--icon-muted").flex_none())
            .child(
                text(14., 500., tint)
                    .flex_1()
                    .min_w(px(0.))
                    .child(dc_intl::t(words)),
            )
            .child(div().flex_none().child(publish))
            .into_any_element()
    }

    fn server_hub_banner(&self, guild: Id, space: &Space, width: f32) -> AnyElement {
        let Some(known) = self.stores.guild(guild) else {
            return div().into_any_element();
        };
        let ratio = super::super::media_image::pixel_ratio();
        let side = super::super::cdn::side_for(1200., ratio);
        let url = match (&space.banner, &known.banner) {
            (Some(hash), _) => Some(format!(
                "https://cdn.discordapp.com/guild-space/{guild}/banner/{hash}.webp?size={side}"
            )),
            (None, Some(hash)) => Some(format!(
                "https://cdn.discordapp.com/banners/{guild}/{hash}.webp?size={side}"
            )),
            (None, None) => None,
        };
        let radius = px(super::super::theme_radius(16.));
        let backdrop = match url {
            Some(url) => self.hub_picture(&url).map(|picture| {
                img(picture)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .rounded(radius)
                    .into_any_element()
            }),
            None => Some(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(radius)
                    .bg(self.server_hub_brand(guild))
                    .into_any_element(),
            ),
        };
        let scrim = |from: gpui::Rgba, end: f32| {
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .bg(linear_gradient(
                    0.,
                    linear_color_stop(from, 0.),
                    linear_color_stop(gpui::Rgba { a: 0., ..from }, end),
                ))
        };
        let names = div()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(one_line(20., 600., "--text-overlay-light").child(crate::emoji_font::name(known.name.clone())))
            .child(self.server_hub_numbers(known));
        div()
            .w(px(width))
            .h(px(BANNER_HEIGHT))
            .relative()
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .flex()
            .items_end()
            .p(px(16.))
            .children(backdrop)
            .child(scrim(color("--primary-830"), 0.5))
            .child(scrim(color("--opacity-black-40"), 0.865))
            .child(
                div()
                    .relative()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(self.server_hub_guild_icon(known))
                    .child(names),
            )
            .into_any_element()
    }

    /// The colour of a banner without a picture: `brand_color_primary` of the server's profile, else its icon's.
    fn server_hub_brand(&self, guild: Id) -> gpui::Rgba {
        self.fetched
            .get(&super::super::message_header::profile_key(guild))
            .and_then(|profile| profile["brand_color_primary"].as_str())
            .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
            .map_or_else(
                || {
                    let [r, g, b] = self.guild_banner_base(guild);
                    gpui::rgb(u32::from_be_bytes([0, r, g, b]))
                },
                gpui::rgb,
            )
    }

    /// Online, members and boosts. A number the client does not know is left out.
    fn server_hub_numbers(&self, guild: &dc_state::Guild) -> gpui::Div {
        let stat = |mark: AnyElement, words: String| {
            div().flex().items_center().gap(px(4.)).child(mark).child(
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(600.))
                    .child(words),
            )
        };
        let dot = |tint: &str| {
            div()
                .size(px(8.))
                .flex_none()
                .rounded_full()
                .bg(color(tint))
                .into_any_element()
        };
        let counts = &self.stores.member_counts;
        let count = |key: &str, count: u64| dc_intl::format(key, &[("count", count.into())]);
        div()
            .flex()
            .flex_wrap()
            .gap_x(px(12.))
            .gap_y(px(4.))
            .text_color(color("--opacity-white-72"))
            .children(
                counts
                    .get_online_count(guild.id)
                    .map(|online| stat(dot("--icon-status-online"), count("G08ClG", online))),
            )
            .children(
                counts
                    .get_member_count(guild.id)
                    .map(|members| stat(dot("--opacity-white-72"), count("rp7bx+", members))),
            )
            .child(stat(
                icon("system_boost_gem", 16., "--opacity-white-72").into_any_element(),
                count("DwFqrb", guild.premium_subscription_count),
            ))
    }

    /// `GuildIcon` at `LARGE` (50px): the picture, or the server's letters.
    fn server_hub_guild_icon(&self, guild: &dc_state::Guild) -> AnyElement {
        const LETTERS: [f32; 7] = [18., 18., 16., 16., 14., 12., 10.];
        let radius = px(super::super::theme_radius(8.));
        let content = match &guild.icon {
            Some(hash) => {
                let key = format!("guild:{}", guild.id);
                let picture = self.images.get(&key).cloned();
                if picture.is_none() {
                    self.images
                        .want(key, super::super::guild_icon_url(guild.id, hash));
                }
                picture.map(|picture| img(picture).size_full().rounded(radius).into_any_element())
            }
            None => {
                let letters = guild.acronym();
                let size = LETTERS[letters.chars().count().clamp(1, LETTERS.len()) - 1];
                Some(
                    div()
                        .text_size(px(size))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-default"))
                        .child(crate::emoji_font::name(letters))
                        .into_any_element(),
                )
            }
        };
        div()
            .size(px(50.))
            .flex_none()
            .rounded(radius)
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-base-low"))
            .shadow(vec![super::super::command_popout::shadow_high()])
            .flex()
            .items_center()
            .justify_center()
            .children(content)
            .into_any_element()
    }

    fn server_hub_widget(
        &self,
        place: &Place,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = place.widget.kind;
        if place.widget.locked {
            return draw_card(kind, self.locked_card(place));
        }
        let card = match kind {
            Kind::ImageText => self.image_text_card(place),
            Kind::Leaderboard => self.leaderboard_card(place, window, cx),
            Kind::PopularGames => self.popular_games_card(place, cx),
            Kind::PopularMusic => self.popular_music_card(place, cx),
            Kind::Whiteboard => self.whiteboard_card(place, cx),
        };
        draw_card(kind, card)
    }

    /// A widget the server has not unlocked (`P` of module 904109). Only its managers see it.
    fn locked_card(&self, place: &Place) -> Card {
        let kind = place.widget.kind;
        let title = place.title("");
        let price = self
            .server_hub
            .prices
            .get(&place.guild)
            .and_then(|prices| prices.get(kind.name()))
            .copied()
            .filter(|price| *price > 0);
        let preview = if kind == Kind::Whiteboard {
            self.hub_content(WHITEBOARD_PREVIEW, 150., 100.)
                .into_any_element()
        } else {
            ranked_preview()
        };
        let price = price.map(|price| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(icon("system_boost_gem", 18., "--guild-boosting-pink"))
                .child(
                    text(14., 400., "--text-muted")
                        .child(dc_intl::format("8wD0Un", &[("boostPrice", price.into())])),
                )
        });
        let name = dc_intl::format("G5zCGV", &[("widgetName", title.to_string().into())]);
        let body = div()
            .min_h(px(352.))
            .px(px(16.))
            .py(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .child(preview)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .child(text(16., 600., "--text-default").text_center().child(name))
                    .children(price),
            );
        Card {
            title,
            icon: match kind {
                Kind::Leaderboard => Some("inventory_trophy"),
                Kind::PopularGames => Some("bot_game_controller"),
                Kind::PopularMusic => Some("activity_music"),
                Kind::ImageText | Kind::Whiteboard => None,
            },
            body: Some(body.into_any_element()),
            ..Card::default()
        }
    }

    /// The text and image widget. Its picture is beside the text from 480px on.
    fn image_text_card(&self, place: &Place) -> Card {
        let widget = place.widget;
        let title = widget
            .config_title
            .clone()
            .or_else(|| widget.title.clone())
            .unwrap_or_default();
        let body = if widget.text.is_none() && widget.image.is_none() {
            self.hub_empty(Empty {
                illustration: EMPTY_TEXT,
                min_height: 0.,
                title: dc_intl::t("rl3fNQ"),
                body: dc_intl::t("a/oDbC").to_owned(),
                action: None,
            })
        } else {
            let row = place.width >= 480.;
            let inner = place.width - 16.;
            let picture = widget.image.as_ref().map(|hash| {
                let ratio = super::super::media_image::pixel_ratio();
                let side = super::super::cdn::side_for(500., ratio);
                let animated = if hash.starts_with("a_") {
                    "&animated=true"
                } else {
                    ""
                };
                let url = format!(
                    "https://cdn.discordapp.com/guild-space/{}/image-text-widget/{}/{hash}.webp?size={side}{animated}",
                    place.guild, widget.id
                );
                let beside = row && widget.text.is_some();
                self.image_text_picture(&url, if beside { inner * 0.4 } else { inner })
            });
            div()
                .p(px(8.))
                .flex()
                .when(!row, |body| body.flex_col())
                .gap(px(12.))
                .children(picture)
                .children(widget.text.clone().map(|words| {
                    text(16., 400., "--text-subtle")
                        .flex_1()
                        .min_w(px(0.))
                        .p(px(4.))
                        .child(words)
                }))
                .into_any_element()
        };
        Card {
            title: title.into(),
            body: Some(body),
            ..Card::default()
        }
    }

    /// The picture as wide as `max` allows and at most 380px tall, cropped to that.
    fn image_text_picture(&self, url: &str, max: f32) -> AnyElement {
        let picture = self.hub_picture(url);
        let natural = picture.as_ref().and_then(|picture| {
            image::ImageReader::new(std::io::Cursor::new(picture.bytes()))
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        });
        let (width, height) = natural.map_or((max, 0.), |(width, height)| {
            fitted((width as f32, height as f32), max)
        });
        let radius = px(super::super::theme_radius(8.));
        div()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .rounded(radius)
            .overflow_hidden()
            .bg(color("--background-base-low"))
            .children(picture.map(|picture| {
                img(picture)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .rounded(radius)
            }))
            .into_any_element()
    }
}

/// `max-width: max; max-height: 380px; object-fit: cover` for a picture of `natural` size.
fn fitted((width, height): (f32, f32), max: f32) -> (f32, f32) {
    const TALLEST: f32 = 380.;
    if width <= 0. || height <= 0. {
        return (max, 0.);
    }
    let drawn = width.min(max);
    (drawn, (drawn * height / width).min(TALLEST))
}

/// The three grey rows of a locked ranking (module 904109 `S`).
fn ranked_preview() -> AnyElement {
    let bar = |share: f32| {
        div()
            .h(px(5.))
            .w(px(53. * share))
            .rounded_full()
            .bg(color("--background-mod-subtle"))
    };
    let circle = |tint: &str| {
        div()
            .size(px(18.))
            .flex_none()
            .rounded_full()
            .bg(color(tint))
    };
    let rows = [(0.68, 0.26, 0.55), (0.48, 0.26, 0.69), (0.96, 0.26, 0.24)];
    div()
        .w(px(101.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(rows.into_iter().enumerate().map(|(index, row)| {
            let rank = circle("--background-base-lower")
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(7.7))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-muted"))
                .child((index + 1).to_string());
            let bars = div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(bar(row.0))
                .child(div().flex().gap(px(5.)).child(bar(row.1)).child(bar(row.2)));
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(rank)
                .child(circle("--background-mod-strong"))
                .child(bars)
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_second_column_starts_at_800_pixels() {
        assert_eq!(column_widths(799.), [799., 799.]);
        assert_eq!(column_widths(816.), [800. * 2. / 3., 800. / 3.]);
    }

    #[test]
    fn a_picture_keeps_its_shape_until_it_is_too_tall() {
        assert_eq!(fitted((1000., 500.), 400.), (400., 200.));
        assert_eq!(fitted((200., 100.), 400.), (200., 100.));
        assert_eq!(fitted((500., 2000.), 400.), (400., 380.));
    }
}
