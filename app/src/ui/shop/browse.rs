//! The Browse page (module 821816, `pageWrapper_4Qm5zV`): the count line, the sort select and the filter toggle, below
//! them either a page of the catalog's collections (a banner and the cards of each) or a page of a search's answer, and
//! the pager. The filters stand at the right of the page, or over it in a small window. A collection page (a category's
//! own page) reuses the grid under that category's banner.

use super::data::{self, CARD, Category, Filters, Sort};
use super::{Root, State, color, icon, text};
use crate::parity::Parity;
use gpui::{
    AnyElement, Context, IntoElement, SharedString, Window, deferred, div, img, prelude::*, px,
};

/// How many collections one page of the catalog has (module 821816's page size).
const PAGE: u32 = 5;
/// `maxVisiblePages` of module 662203 when nothing else is asked for.
const VISIBLE_PAGES: u64 = 9;
const COLUMN_GAP: f32 = 24.;
/// From one row of cards to the next.
const ROW: f32 = CARD + COLUMN_GAP;
/// `controls_4Qm5zV`: its 40px row with 20px above and 24px below.
const CONTROLS: f32 = 84.;
/// `catalogBanner_cvJOaf`.
const BANNER: f32 = 180.;
/// `categories_Mqg79R`: `gap: 40px`; the results leave the same over their pager.
const CATEGORY_GAP: f32 = 40.;
/// `filterBar_4Qm5zV` and `filterOverlay_4Qm5zV`.
const PANEL: f32 = 260.;
/// What the panel leaves its sections beside its padding and scrollbar.
const FILTER_LIST: f32 = 236.;
/// Round theme tags in place of boxes (module 890283).
const THEME_TAGS: &str = "2026-08-web-filter-tag-group-migration";
/// `PRIMARY_530` (module 821816 compares a colour's contrast with it).
const PRIMARY_530: u32 = 0x41424a;
/// The pictures over "no results" (module 821816) and over a failed search.
const EMPTY_ART: &str = "https://cdn.discordapp.com/assets/content/a72233587aaf964fc327663677974641a235719ad6445da58f931094cb799f66.png";
const ERROR_ART: &str = "https://cdn.discordapp.com/assets/content/ca0857da281051f734229e1994112aaa95b21d6f7fce7a1e509357d94c58a949.png";

const ITEM_TYPES: [(&str, &str); 5] = [
    ("dRZYNE", "AVATAR_DECORATION"),
    ("V68Fqz", "NAMEPLATE"),
    ("1cNjtx", "PROFILE_EFFECT"),
    ("ecTJkR", "PROFILE_FRAME"),
    ("FYFpps", "BUNDLE"),
];
const COLORS: [(u32, &str, &str); 10] = [
    (0x9b59b6, "kqUD4P", "COLLECTIBLES_COLOR_PURPLE"),
    (0x3498db, "qQTRae", "COLLECTIBLES_COLOR_BLUE"),
    (0x2ecc71, "f/Ylk6", "COLLECTIBLES_COLOR_GREEN"),
    (0xa0522d, "Sd/BMa", "COLLECTIBLES_COLOR_BROWN"),
    (0xf1c40f, "0fevYz", "COLLECTIBLES_COLOR_YELLOW"),
    (0xe67e22, "ZE7weD", "COLLECTIBLES_COLOR_ORANGE"),
    (0xe74c3c, "hKJGOM", "COLLECTIBLES_COLOR_RED"),
    (0xec407a, "HvLEGM", "COLLECTIBLES_COLOR_PINK"),
    (0xffffff, "CB+lNO", "COLLECTIBLES_COLOR_WHITE"),
    (0x262626, "dMey+v", "COLLECTIBLES_COLOR_BLACK"),
];
const THEMES: [(&str, &str, &str); 10] = [
    ("aVBOKh", "COLLECTIBLES_THEME_ANIME", "shop_theme_anime"),
    ("3WoZBc", "COLLECTIBLES_THEME_GAMING", "shop_theme_gaming"),
    (
        "yuEmLj",
        "COLLECTIBLES_THEME_CUTE_COZY",
        "shop_theme_cute_cozy",
    ),
    ("mMvCHo", "COLLECTIBLES_THEME_SCI_FI", "shop_theme_sci_fi"),
    (
        "TlhOQC",
        "COLLECTIBLES_THEME_FOOD_DRINKS",
        "shop_theme_food_drinks",
    ),
    (
        "4IaUIM",
        "COLLECTIBLES_THEME_FANTASY",
        "shop_theme_fantasy",
    ),
    (
        "w0nSG/",
        "COLLECTIBLES_THEME_ANIMALS_PETS",
        "shop_theme_animals_pets",
    ),
    ("cJng7v", "COLLECTIBLES_THEME_NATURE", "shop_theme_nature"),
    (
        "5mUvyM",
        "COLLECTIBLES_THEME_MOVIES_TV_SHOWS",
        "shop_theme_movies_tv",
    ),
    (
        "MB9H5Z",
        "COLLECTIBLES_THEME_DARK_MOODY",
        "shop_theme_dark_moody",
    ),
];

/// Module 812760 (`LimitedTimeBadge`): formats remaining days badge when `unpublished_at` is
/// within `<= 60` days (`8gsP5M` `"{days} days left in Shop"` when `days > 1`, `Bc13HF` `"Last day to buy"` when `<= 1`).
pub(super) fn catalog_limited_time_badge_label(
    unpublished_at: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let raw = unpublished_at?;
    let end = chrono::DateTime::parse_from_rfc3339(raw)
        .ok()?
        .with_timezone(&chrono::Utc);
    let secs = (end - now).num_seconds();
    if secs <= 0 {
        return None;
    }
    let days = (secs + 86_399) / 86_400;
    if days > 60 {
        return None;
    }
    if days > 1 {
        Some(dc_intl::format(
            "8gsP5M",
            &[("days", dc_intl::Arg::Num(days as f64))],
        ))
    } else {
        Some(dc_intl::t("Bc13HF").to_owned())
    }
}

/// How the page is laid out at one window size.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    width: f32,
    columns: usize,
    column: f32,
}

impl Grid {
    fn new(width: f32) -> Self {
        let (columns, column) = data::feed_columns(width);
        Self {
            width,
            columns,
            column,
        }
    }

    /// `setQueryPageSize`: five rows of the grid.
    fn page_size(self) -> u32 {
        5 * self.columns as u32
    }

    fn rows(self, cards: usize) -> usize {
        cards.div_ceil(self.columns)
    }

    fn height(self, cards: usize) -> f32 {
        let rows = self.rows(cards) as f32;
        (rows * CARD + (rows - 1.) * COLUMN_GAP).max(0.)
    }
}

/// `inventory_4Qm5zV` inside a scroller `scroller` wide: a 16px scrollbar gutter on both edges, then at most 1092px with
/// 4px of its own padding at the sides.
fn browse_width(scroller: f32) -> f32 {
    (scroller - 40.).clamp(0., 1084.)
}

/// Whether the filters stand beside the page instead of over it (`@media (max-width: 1400px)` hides `filterBar_4Qm5zV`,
/// `isSmallScreen` puts them in `filterOverlay_4Qm5zV`).
fn filters_beside(window_width: f32) -> bool {
    window_width > 1400.
}

/// Whether a box `top` below the start of the page is in the scroller's view, or within a row of it.
fn in_view(top: f32, height: f32, scrolled: f32, view: f32) -> bool {
    top + height > scrolled - ROW && top < scrolled + view + ROW
}

/// How far down the page is for a scroller's `offset`: a wheel turn past the end leaves the offset beyond `max` until the
/// page is laid out again.
fn scrolled_to(offset: f32, max: f32) -> f32 {
    (-offset).clamp(0., max.max(0.))
}

/// The page buttons an answer of `total` things in pages of `size` needs.
fn page_count(total: u64, size: u32) -> u64 {
    total.div_ceil(u64::from(size.max(1)))
}

/// The count line over the results (`tE` of module 821816): the search text, a single item type, a single "Show Only"
/// choice, or just the count.
fn results_title(filters: &Filters, total: u64) -> String {
    let count = || dc_intl::Arg::Num(total as f64);
    let search = filters.search.trim();
    if !search.is_empty() {
        let mut shown: String = search.chars().take(40).collect();
        if search.chars().count() > 40 {
            shown.push_str("...");
        }
        return dc_intl::format("KJMJOz", &[("count", count()), ("search", shown.into())]);
    }
    let plain = filters.colors.is_empty() && filters.themes.is_empty() && !filters.orbs_eligible;
    let key = match (
        filters.item_types.as_slice(),
        filters.collabs,
        filters.offer_eligible,
    ) {
        ([kind], false, false) if plain => match kind.as_str() {
            "AVATAR_DECORATION" => "s1UzGQ",
            "NAMEPLATE" => "ZWGN9T",
            "PROFILE_EFFECT" => "v/7apu",
            "PROFILE_FRAME" => "eu4eRy",
            "BUNDLE" => "fZ1rdk",
            _ => "/rPvmQ",
        },
        ([], true, false) if plain => "TxoTTj",
        ([], false, true) if plain => "TLso50",
        _ => "/rPvmQ",
    };
    dc_intl::format(key, &[("count", count())])
}

/// The tint of a chosen colour's check: white or `PRIMARY_530`, whichever stands out more from the colour.
fn check_tint(rgb: u32) -> &'static str {
    let luminance = |rgb: u32| {
        let part = |shift: u32| {
            let value = ((rgb >> shift) & 0xff) as f32 / 255.;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    };
    let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    let under = luminance(rgb);
    if contrast(under, 1.) >= contrast(under, luminance(PRIMARY_530)) {
        "--white"
    } else {
        "--primary-530"
    }
}

/// The `secondary` button of the page: 40 tall, its picture after the words.
fn secondary_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(40.))
        .px(px(16.))
        .rounded(px(crate::ui::theme_radius(8.)))
        .border_1()
        .border_color(color("--control-secondary-border-default"))
        .bg(color("--control-secondary-background-default"))
        .hover(|button| button.bg(color("--control-secondary-background-hover")))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .cursor_pointer()
        .child(
            text(16., 20., 500., "--control-secondary-text-default")
                .min_w_0()
                .truncate()
                .child(dc_intl::t(label)),
        )
}

impl State {
    /// `hasDefaultFilters`: nothing chosen and the newest first, which shows the catalog's collections; anything else
    /// is a search.
    pub(super) fn shows_catalog(&self) -> bool {
        self.filters.is_empty() && self.sort == Sort::Recent
    }

    /// `resetFilters` of module 365491: every filter, the search text and the chosen sort go.
    fn reset_filters(&mut self) {
        self.filters = Filters::default();
        self.sort = Sort::Recent;
        self.sort_chosen = false;
        self.results_offset = 0;
    }

    /// What a changed filter does to the sort: the filters pick it until the shopper has, and Relevance goes with the
    /// last filter it can rank.
    pub(super) fn resort(&mut self) {
        if self.sort == Sort::Relevance && !self.filters.has_relevance() {
            self.sort_chosen = false;
        }
        if !self.sort_chosen {
            self.sort = self.filters.default_sort();
        }
        self.results_offset = 0;
    }
}

impl Root {
    /// The Browse page as it is when it is opened: the filters shown, the first page of everything
    /// (`showFilterInitially` and the page states of module 821816, none of them remembered).
    pub(super) fn shop_browse_mount(&mut self) {
        self.shop.filters_open = true;
        self.shop.sort_open = false;
        self.shop.catalog_page = 0;
        self.shop.results_offset = 0;
        self.shop.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.shop_browse_enter();
    }

    /// Starts the read the Browse page needs: a page of the catalog, or of the search for the chosen filters.
    pub(super) fn shop_browse_enter(&mut self) {
        if self.shop.shows_catalog() {
            self.shop_catalog_load();
        } else {
            self.shop_run_search();
        }
    }

    pub(super) fn shop_catalog_key(&self) -> String {
        format!("shop:collections:{}", self.shop.catalog_page)
    }

    /// Reads the catalog page in view. Only that page's answer is kept.
    fn shop_catalog_load(&mut self) {
        let key = self.shop_catalog_key();
        let left: Vec<String> = self
            .fetched
            .keys()
            .filter(|other| other.starts_with("shop:collections:") && **other != key)
            .cloned()
            .collect();
        for other in left {
            self.shop_forget(&other);
        }
        if self.shop.catalog_shown != Some(self.shop.catalog_page) {
            self.shop.collections = Default::default();
            self.shop.catalog_shown = None;
        }
        if self.fetch_failures.remove(&key).is_some() {
            self.shop_forget(&key);
        }
        let route = data::collections_route(self.shop.catalog_page * PAGE, PAGE);
        self.shop_storefront_request(&key, &route);
    }

    /// An answer of the catalog: kept when it is the page in view.
    pub(super) fn shop_catalog_answered(&mut self, key: &str, body: &serde_json::Value) {
        if key != self.shop_catalog_key() {
            self.shop_forget(key);
            return;
        }
        let (categories, total) = data::parse_collections(body);
        for product in categories.iter().flat_map(|category| &category.products) {
            self.shop
                .products
                .insert(product.sku_id.clone(), product.clone());
        }
        self.shop.collections = std::rc::Rc::new(categories);
        self.shop.collections_total = total;
        self.shop.catalog_shown = Some(self.shop.catalog_page);
    }

    fn shop_catalog_turn(&mut self, page: u64, cx: &mut Context<Self>) {
        self.shop.catalog_page = page.saturating_sub(1) as u32;
        self.shop.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.shop_browse_enter();
        cx.notify();
    }

    /// The search read for the current filters, sort and page; its key names them so a change asks again. Nothing is
    /// asked for before the grid was laid out once and the size of a page is known.
    fn shop_run_search(&mut self) {
        self.shop.results = None;
        if self.shop.page_size == 0 {
            return;
        }
        let route = data::search_route(
            &self.shop.filters,
            self.shop.sort,
            self.shop.results_offset,
            self.shop.page_size,
        );
        let key = format!("shop:search:{}", hash(&route));
        if self.fetch_failures.remove(&key).is_some() {
            self.shop_forget(&key);
        }
        self.shop.results_key = key.clone();
        if self.fetched.contains_key(&key) {
            self.shop_search_answered(&key);
        } else {
            self.shop_request(&key, route);
        }
    }

    /// An answer of the search: its products are asked for, and it is shown when it is the one in view.
    pub(super) fn shop_search_answered(&mut self, key: &str) {
        if key != self.shop.results_key {
            return;
        }
        let Some(body) = self.fetched.get(key) else {
            return;
        };
        let ((skus, _), total) = (data::parse_search(body), data::search_total(body));
        self.shop_need_products(&skus);
        self.shop.results = Some(skus);
        self.shop.results_total = total;
    }

    fn shop_results_turn(&mut self, page: u64, cx: &mut Context<Self>) {
        self.shop.results_offset = page.saturating_sub(1) as u32 * self.shop.page_size;
        self.shop.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.shop_browse_enter();
        cx.notify();
    }

    /// The Browse page with what stands beside its scroller: a 1px divider and the filters, 260px wide, in a window
    /// that has room for them.
    pub(super) fn shop_browse_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let beside = filters_beside(f32::from(window.viewport_size().width));
        let panel = self.shop.filters_open && beside;
        let scroller = self.shop_content_width(window) + super::GUTTER
            - if panel { PANEL + 1. } else { 0. };
        let grid = Grid::new(browse_width(scroller));
        if self.shop.page_size != grid.page_size() {
            self.shop.page_size = grid.page_size();
            if !self.shop.shows_catalog() {
                self.shop_run_search();
            }
        }
        // `searchError`: a failed search takes the whole page.
        if !self.shop.shows_catalog()
            && self.shop.results.is_none()
            && self.fetch_failures.contains_key(&self.shop.results_key)
        {
            return self
                .shop_browse_note(ERROR_ART, (150., 150.), "p8+qtU", "UEiyvs")
                .size_full()
                .into_any_element();
        }
        let page = self.shop_browse(grid, !beside, window, cx);
        let scroll = self.shop.scroll.clone();
        // A page that became shorter is moved when it is laid out: the rows are picked again for where it is then.
        let (drawn_for, _) = self.shop_view(window);
        let moved = scroll.clone();
        let page_id = cx.entity_id();
        let follow = gpui::canvas(
            move |_, window, _| {
                if (-f32::from(moved.offset().y) - drawn_for).abs() > 1. {
                    window.on_next_frame(move |_, cx| cx.notify(page_id));
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_0();
        let filter_scroll = self.shop.filter_scroll.clone();
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .child(
                        div()
                            .id("shop-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(page),
                    )
                    .child(follow)
                    .child(crate::ui::settings::auto_scrollbar(scroll)),
            )
            .when(panel, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(1.))
                        .h_full()
                        .bg(color("--border-subtle")),
                )
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .w(px(PANEL))
                        .h_full()
                        .child(
                            div()
                                .id("shop-filter-panel")
                                .parity("shop-filters")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&filter_scroll)
                                .pl(px(12.))
                                .pt(px(15.))
                                .child(self.shop_filter_list(cx)),
                        )
                        .child(crate::ui::settings::auto_scrollbar(filter_scroll)),
                )
            })
            .into_any_element()
    }

    fn shop_browse(
        &mut self,
        grid: Grid,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let filters_open = self.shop.filters_open;
        let label = dc_intl::tr(match self.shop.sort {
            Sort::Recent => "Recently Added",
            Sort::PriceLow => "Price: Low to High",
            Sort::PriceHigh => "Price: High to Low",
            Sort::Popular | Sort::Recommended => "Popular",
            Sort::Relevance => "Relevance",
        });
        let mut options = Vec::with_capacity(5);
        if self.shop.filters.has_relevance() {
            options.push((dc_intl::tr("Relevance"), Sort::Relevance));
        }
        options.extend([
            (dc_intl::tr("Recently Added"), Sort::Recent),
            (dc_intl::tr("Price: Low to High"), Sort::PriceLow),
            (dc_intl::tr("Price: High to Low"), Sort::PriceHigh),
            (dc_intl::t("Y68e5p"), Sort::Popular),
        ]);
        let select = self.shop_select(
            "shop-browse-sort",
            label,
            200.,
            self.shop.sort_open,
            |this, open, cx| {
                this.shop.sort_open = open;
                cx.notify();
            },
            &options,
            |this, sort, cx| {
                this.shop.sort = sort;
                this.shop.sort_chosen = true;
                this.shop.sort_open = false;
                this.shop.results_offset = 0;
                this.shop_browse_enter();
                cx.notify();
            },
            cx,
        );
        let toggle = secondary_button(
            "shop-filters-toggle",
            if filters_open { "fYtm6f" } else { "TeTYE+" },
        )
        .parity("shop-filters-toggle")
        .relative()
        .child(self.anchor_probe("shop-filters-toggle"))
        .on_click(cx.listener(|this, _, _, cx| {
            this.shop.filters_open = !this.shop.filters_open;
            cx.notify();
        }))
        .child(icon(
            "shop_filters",
            20.,
            "--control-secondary-text-default",
        ));
        let panel = (filters_open && overlay).then(|| self.shop_filter_overlay(window, cx));
        let title = if self.shop.shows_catalog() {
            String::new()
        } else if self.shop.results.is_some() {
            results_title(&self.shop.filters, self.shop.results_total)
        } else {
            dc_intl::t("/FaMSE").to_owned()
        };
        // `controls_4Qm5zV`: 20px above, 24px below its 40px row.
        let controls = div()
            .parity("shop-controls")
            .relative()
            .flex_none()
            .w_full()
            .h(px(CONTROLS))
            .pt(px(20.))
            .pb(px(24.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                text(20., 24., 600., "--text-strong")
                    .min_w(px(0.))
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                text(16., 20., 600., "--text-default").child(dc_intl::t("uaX705")),
                            )
                            .child(select),
                    )
                    .child(toggle),
            )
            .children(panel);
        let content = if self.shop.shows_catalog() {
            self.shop_catalog(grid, window, cx)
        } else {
            self.shop_results(grid, window, cx)
        };
        div()
            .parity("shop-browse")
            .flex_none()
            .w(px(grid.width))
            .mb(px(60.))
            .flex()
            .flex_col()
            .child(controls)
            .child(content)
            .into_any_element()
    }

    /// How far the page is scrolled and how much of it shows.
    fn shop_view(&self, window: &Window) -> (f32, f32) {
        let scroll = &self.shop.scroll;
        let height = f32::from(scroll.bounds().size.height);
        let offset = f32::from(scroll.offset().y);
        if height > 0. {
            (
                scrolled_to(offset, f32::from(scroll.max_offset().y)),
                height,
            )
        } else {
            (-offset, f32::from(window.viewport_size().height))
        }
    }

    /// The cards of `skus` (`repeat(auto-fill, minmax(246px, 1fr))`, 24px apart), the first row `top` below the start of
    /// the page. A row out of view is an empty box of its height, so its pictures are neither asked for nor kept.
    fn shop_rows(
        &mut self,
        skus: &[String],
        grid: Grid,
        top: f32,
        hide_bundle_backgrounds: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (scrolled, view) = self.shop_view(window);
        let mut rows = div()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(COLUMN_GAP));
        for (index, cards) in skus.chunks(grid.columns).enumerate() {
            let mut row = div().flex_none().h(px(CARD)).flex().gap(px(COLUMN_GAP));
            if in_view(top + index as f32 * ROW, CARD, scrolled, view) {
                for sku in cards {
                    row = row.child(self.shop_card_with(
                        sku,
                        Some(grid.column),
                        hide_bundle_backgrounds,
                        window,
                        cx,
                    ));
                }
            }
            rows = rows.child(row);
        }
        rows
    }

    /// Skeleton cards in the grid's place while its cards are read.
    fn shop_skeletons(count: usize, grid: Grid, window: &mut Window) -> gpui::Div {
        crate::ui::tile_rows::tile_rows(
            grid.columns,
            COLUMN_GAP,
            (0..count).map(|index| super::featured::skeleton_card(index, Some(grid.column), window)),
        )
        .w_full()
    }

    /// `paginationContainer_Mqg79R`: a line, 20px, and the paginator 16px under it.
    fn shop_pager(nav: Option<gpui::Div>) -> gpui::Div {
        div()
            .flex_none()
            .w_full()
            .border_t_1()
            .border_color(color("--border-subtle"))
            .pt(px(20.))
            .child(
                div()
                    .mt(px(16.))
                    .w_full()
                    .flex()
                    .justify_center()
                    .children(nav),
            )
    }

    /// The catalog (`tw` of module 821816): the page's collections 40px apart, each a banner over its cards, and the
    /// pager. A collection without products is left out.
    fn shop_catalog(
        &mut self,
        grid: Grid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut list = div().w_full().flex().flex_col().gap(px(CATEGORY_GAP));
        if self.shop.catalog_shown.is_none() {
            for _ in 0..3 {
                list = list.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(COLUMN_GAP))
                        .child(super::featured::skeleton_banner(BANNER, window))
                        .child(Self::shop_skeletons(12, grid, window)),
                );
            }
            return list.into_any_element();
        }
        let nitro = self.shop_has_nitro();
        let mut top = CONTROLS;
        let categories = self.shop.collections.clone();
        for category in categories
            .iter()
            .filter(|category| !category.products.is_empty())
        {
            let skus = data::catalog_cards(&category.products, nitro, |sku| self.shop_owns_sku(sku));
            list = list.child(self.shop_category(category, &skus, grid, top, window, cx));
            top += BANNER + COLUMN_GAP + grid.height(skus.len()) + CATEGORY_GAP;
        }
        let nav = crate::ui::search_pager::plain_pager(
            page_count(self.shop.collections_total, PAGE),
            u64::from(self.shop.catalog_page) + 1,
            VISIBLE_PAGES,
            Self::shop_catalog_turn,
            cx,
        );
        list.child(Self::shop_pager(nav)).into_any_element()
    }

    /// One collection of the catalog: its banner (`catalogBanner_cvJOaf`, module 812760) over its cards.
    fn shop_category(
        &mut self,
        category: &Category,
        skus: &[String],
        grid: Grid,
        top: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (scrolled, view) = self.shop_view(window);
        let id = category.sku_id.clone();
        let hovered = self.shop.hover_banner.as_deref() == Some(id.as_str());
        // `transform: scale(1.02)` over .3s while the pointer is on the banner.
        let grown = 1.
            + 0.02
                * crate::ui::motion::value(
                    crate::ui::motion::key(&("shop-banner", &id)),
                    if hovered { 1. } else { 0. },
                    crate::ui::motion::Css::new(300., crate::ui::motion::Ease::Ease),
                )
                .clamp(0., 1.);
        let art = in_view(top, BANNER, scrolled, view)
            .then(|| {
                self.shop_cover_round(
                    category
                        .catalog_banner_url
                        .as_deref()
                        .or(category.hero_banner_url.as_deref()),
                    (grid.width, BANNER),
                    (0., 0.5),
                    crate::ui::theme_radius(32.),
                    grown,
                )
            })
            .flatten();
        let limited =
            catalog_limited_time_badge_label(category.unpublished_at.as_deref(), chrono::Utc::now());
        let arrow_id = id.clone();
        let arrow = self.with_tip(
            format!("shop-category-view-tip-{id}"),
            crate::ui::tooltip::Tip::text(dc_intl::t("o1ol+T"), crate::ui::tooltip::Side::Top),
            div()
                .id(SharedString::from(format!("shop-category-view-{id}")))
                .size(px(32.))
                .rounded_full()
                .bg(color("--control-overlay-secondary-background-default"))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.shop_open_collection(&arrow_id, cx);
                }))
                .child(icon(
                    "settings_chevron",
                    18.,
                    "--control-overlay-secondary-text-default",
                )),
            cx,
        );
        let cards = self.shop_rows(skus, grid, top + BANNER + COLUMN_GAP, false, window, cx);
        let hover_id = id.clone();
        div()
            .parity("shop-category")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(COLUMN_GAP))
            .child(
                div()
                    .id(SharedString::from(format!("shop-category-{id}")))
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(px(BANNER))
                    .rounded(px(crate::ui::theme_radius(32.)))
                    .overflow_hidden()
                    .bg(crate::ui::settings::client_theme::solid(
                        "--background-base-low",
                    ))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                        let mine = this.shop.hover_banner.as_deref() == Some(hover_id.as_str());
                        if *inside != mine {
                            this.shop.hover_banner = inside.then(|| hover_id.clone());
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.shop_open_collection(&id, cx)))
                    .children(art)
                    .children(limited.map(|label| {
                        div()
                            .absolute()
                            .top(px(16.))
                            .right(px(20.))
                            .child(super::cards::badge(&label, None))
                    }))
                    .child(
                        div()
                            .absolute()
                            .right(px(20.))
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .child(arrow),
                    ),
            )
            .child(cards)
            .into_any_element()
    }

    /// The answer of a search (`nA` of module 821816): five rows of cards, and the pager when there are more.
    fn shop_results(
        &mut self,
        grid: Grid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = self.shop.page_size;
        let Some(skus) = self.shop.results.clone() else {
            return Self::shop_skeletons(size as usize, grid, window)
                .mb(px(CATEGORY_GAP))
                .into_any_element();
        };
        let skus: Vec<String> = skus
            .into_iter()
            .filter(|sku| !self.shop.absent.contains(sku))
            .collect();
        if skus.is_empty() {
            return self
                .shop_browse_note(EMPTY_ART, (209., 101.), "oezC3x", "Tc/Ndl")
                .into_any_element();
        }
        let total = self.shop.results_total;
        let pager = (total > u64::from(size)).then(|| {
            Self::shop_pager(crate::ui::search_pager::plain_pager(
                page_count(total, size),
                u64::from(self.shop.results_offset / size.max(1)) + 1,
                VISIBLE_PAGES,
                Self::shop_results_turn,
                cx,
            ))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                self.shop_rows(&skus, grid, CONTROLS, true, window, cx)
                    .mb(px(CATEGORY_GAP)),
            )
            .children(pager)
            .into_any_element()
    }

    /// A picture over a title and a line, 25px apart: no results (`container_KMMKWC`) or a failed search
    /// (`error_b-mvah`).
    fn shop_browse_note(
        &mut self,
        art: &str,
        size: (f32, f32),
        title: &'static str,
        line: &'static str,
    ) -> gpui::Div {
        let art = self.shop_img_box(art, size.0, size.1);
        div()
            .w_full()
            .pt(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .text_center()
            .gap(px(25.))
            .child(
                div()
                    .flex_none()
                    .w(px(size.0))
                    .h(px(size.1))
                    .children(
                        art.map(|art| img(art).size_full().object_fit(gpui::ObjectFit::Contain)),
                    ),
            )
            .child(text(24., 30., 600., "--text-strong").child(dc_intl::t(title)))
            .child(text(16., 20., 500., "--text-default").child(dc_intl::t(line)))
    }

    /// Fallback wishlist view when opened without a current user session.
    pub(super) fn shop_wishlist_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let skus = self.shop.wishlist_order.clone();
        let body = if skus.is_empty() {
            div()
                .h(px(200.))
                .flex()
                .items_center()
                .child(text(16., 20., 400., "--text-muted").child(dc_intl::t!("/X1ny6")))
                .into_any_element()
        } else {
            self.shop_grid(&skus, 64., window, cx)
        };
        div()
            .parity("shop-wishlist-page")
            .flex()
            .flex_col()
            .gap(px(24.))
            .px(px(32.))
            .pt(px(32.))
            .pb(px(32.))
            .child(text(32., 40., 700., "--text-strong").child(dc_intl::t!("7lZ31J")))
            .child(body)
            .into_any_element()
    }

    /// Every card of `skus` together, in a page with `padding` at its sides.
    fn shop_grid(
        &mut self,
        skus: &[String],
        padding: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let grid = Grid::new((self.shop_content_width(window) - padding).max(0.));
        let mut cards = div()
            .w_full()
            .grid()
            .grid_cols(grid.columns as u16)
            .gap(px(COLUMN_GAP));
        for sku in skus {
            if !self.shop.absent.contains(sku) {
                cards = cards.child(self.shop_card(sku, Some(grid.column), window, cx));
            }
        }
        cards.into_any_element()
    }

    /// A category's own page: its banner and every product.
    pub(super) fn shop_collection_page(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let category = self
            .shop
            .home
            .categories
            .iter()
            .chain(self.shop.orbs.categories.iter())
            .chain(self.shop.collections.iter())
            .find(|category| category.sku_id == id)
            .cloned();
        let Some(category) = category else {
            return div().h(px(400.)).into_any_element();
        };
        let banner = self.shop_cover(
            category
                .catalog_banner_url
                .as_deref()
                .or(category.hero_banner_url.as_deref()),
        );
        let skus: Vec<String> = category.products.iter().map(|p| p.sku_id.clone()).collect();
        let grid = self.shop_grid(&skus, 40., window, cx);
        let breadcrumb = self.shop_collection_breadcrumb(&category.name, cx);
        let related = self.shop_vault_and_related_row(cx);
        let footer = self.shop_collection_footer(cx);
        div()
            .parity("shop-collection")
            .w_full()
            .px(px(20.))
            .pt(px(20.))
            .pb(px(40.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(180.))
                    .rounded(px(crate::ui::theme_radius(16.)))
                    .overflow_hidden()
                    .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
                    .children(banner)
                    .child(
                        div()
                            .absolute()
                            .top(px(10.))
                            .left(px(16.))
                            .child(breadcrumb),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(24.))
                            .bottom(px(16.))
                            .child(text(24., 32., 600., "--text-strong").child(category.name)),
                    ),
            )
            .child(grid)
            .child(related)
            .child(footer)
            .into_any_element()
    }

    /// `filterOverlay_4Qm5zV`: the filters over the page in a small window, under the controls at their right. A press
    /// anywhere else but on the button closes them.
    fn shop_filter_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scroll = self.shop.filter_scroll.clone();
        let height = (f32::from(window.viewport_size().height) - 160.).max(2.);
        let list = self.shop_filter_list(cx);
        deferred(
            div()
                .id("shop-filter-overlay")
                .parity("shop-filters")
                .occlude()
                .absolute()
                .top(px(CONTROLS))
                .right_0()
                .w(px(PANEL))
                .rounded(px(crate::ui::theme_radius(8.)))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(crate::ui::settings::client_theme::solid(
                    "--background-base-lower",
                ))
                .shadow(vec![crate::ui::shadow_border(), crate::ui::shadow_high()])
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    let on_toggle = this
                        .tip_anchors
                        .borrow()
                        .get("shop-filters-toggle")
                        .is_some_and(|bounds| bounds.contains(&event.position));
                    if !on_toggle {
                        this.shop.filters_open = false;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .id("shop-filter-overlay-scroll")
                        .max_h(px(height - 2.))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .py(px(16.))
                        .pl(px(16.))
                        .child(list),
                )
                .child(crate::ui::settings::auto_scrollbar(scroll)),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// `filterBar_sO1rm5`: Item Type, Show Only, Color, Theme and, with anything chosen, Reset; 24px apart.
    fn shop_filter_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let filters = self.shop.filters.clone();
        // `heading-sm/semibold` with 2px under it, 8px over what follows.
        let section = |label: &'static str| {
            div().flex().flex_col().gap(px(8.)).child(
                text(16., 20., 600., "--text-strong")
                    .mb(px(2.))
                    .child(dc_intl::t(label)),
            )
        };
        let list = || div().flex().flex_col().gap(px(16.));
        let checkbox = |id: String, label: &'static str, checked: bool| {
            div()
                .id(SharedString::from(id))
                .min_h(px(20.))
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .rounded(px(crate::ui::theme_radius(4.)))
                        .border(px(2.))
                        .border_color(color(if checked {
                            "--background-brand"
                        } else {
                            "--interactive-text-default"
                        }))
                        .when(checked, |box_| box_.bg(color("--background-brand")))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(checked, |box_| {
                            box_.child(icon("checkbox_check", 14., "--white"))
                        }),
                )
                .child(
                    text(16., 20., 500., "--text-default")
                        .min_w_0()
                        .child(dc_intl::t(label)),
                )
        };
        let mut types = list();
        for (label, kind) in ITEM_TYPES {
            let on = filters.item_types.iter().any(|entry| entry == kind);
            types = types.child(
                checkbox(format!("shop-filter-type-{kind}"), label, on).on_click(cx.listener(
                    move |this, _, _, cx| {
                        Filters::toggled(&mut this.shop.filters.item_types, kind);
                        this.shop_filters_changed(cx);
                    },
                )),
            );
        }
        let offer = super::deals::offer_eligible(&self.shop.promotions).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    checkbox("shop-filter-offer".into(), "hY8Ft1", filters.offer_eligible)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.shop.filters.offer_eligible = !this.shop.filters.offer_eligible;
                            this.shop_filters_changed(cx);
                        })),
                )
                .child(
                    div()
                        .flex_none()
                        .child(super::cards::badge(dc_intl::t("nb5PC/"), Some("shop_tag"))),
                )
        });
        let only = list()
            .child(
                checkbox("shop-filter-orbs".into(), "AHHHgG", filters.orbs_eligible).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.shop.filters.orbs_eligible = !this.shop.filters.orbs_eligible;
                        this.shop_filters_changed(cx);
                    }),
                ),
            )
            .child(
                checkbox("shop-filter-collabs".into(), "+W8gb+", filters.collabs).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.shop.filters.collabs = !this.shop.filters.collabs;
                        this.shop_filters_changed(cx);
                    }),
                ),
            )
            .children(offer);
        let mut colors = section("K1xGoG");
        for row in COLORS.chunks(5) {
            let mut swatches = div().flex().gap(px(8.));
            for &(rgb, label, name) in row {
                let on = filters.colors.iter().any(|entry| entry == name);
                swatches = swatches.child(self.with_tip(
                    format!("shop-filter-color-tip-{name}"),
                    crate::ui::tooltip::Tip::text(
                        dc_intl::t(label),
                        crate::ui::tooltip::Side::Top,
                    ),
                    color_swatch(rgb, name, on)
                        .aria_label(dc_intl::t(label))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            Filters::toggled(&mut this.shop.filters.colors, name);
                            this.shop_filters_changed(cx);
                        })),
                    cx,
                ));
            }
            colors = colors.child(swatches);
        }
        // `nm` of module 821816: round tags with this experiment on, boxes without it.
        let round = self.stores.experiments.variant(THEME_TAGS) == Some(1);
        let mut themes = div().flex().flex_wrap().gap(px(8.));
        for (label, name, art) in THEMES {
            let on = filters.themes.iter().any(|entry| entry == name);
            themes = themes.child(
                theme_tag(dc_intl::t(label), name, art, on, round).on_click(cx.listener(
                    move |this, _, _, cx| {
                        Filters::toggled(&mut this.shop.filters.themes, name);
                        this.shop_filters_changed(cx);
                    },
                )),
            );
        }
        let reset = (!filters.is_empty()).then(|| {
            secondary_button("shop-filters-reset", "jwH6KZ")
                .w_full()
                .on_click(cx.listener(|this, _, _, cx| this.shop_reset_filters(cx)))
        });
        div()
            .w(px(FILTER_LIST))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(section("aDZysP").child(types))
            .child(section("Vfebhe").child(only))
            .child(colors)
            .child(section("YieJl5").child(themes))
            .children(reset)
            .into_any_element()
    }

    pub(super) fn shop_filters_changed(&mut self, cx: &mut Context<Self>) {
        self.shop.collection = None;
        self.shop.resort();
        self.shop_browse_enter();
        cx.notify();
    }

    fn shop_reset_filters(&mut self, cx: &mut Context<Self>) {
        self.shop.reset_filters();
        if let Some(field) = self.shop.search.clone() {
            field.update(cx, |field, cx| {
                field.set_text("");
                cx.notify();
            });
        }
        self.shop_browse_enter();
        cx.notify();
    }
}

/// `circle_sO1rm5`: a 36px disc of the colour, darker to its foot, ringed when it is chosen.
fn color_swatch(rgb: u32, name: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("shop-filter-color-{name}")))
        .relative()
        .size(px(36.))
        .flex_none()
        .rounded_full()
        .bg(gpui::rgb(rgb))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_full()
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(gpui::rgba(0x00000000), 0.),
                    gpui::linear_color_stop(gpui::rgba(0x0000004d), 1.),
                ))
                .border_1()
                .border_color(color("--border-normal"))
                .flex()
                .items_center()
                .justify_center()
                .when(on, |disc| {
                    disc.child(icon("checkmark_large", 16., check_tint(rgb)))
                }),
        )
        // `circleToggled_sO1rm5`: a 2px outline a pixel off the disc.
        .when(on, |disc| {
            disc.child(
                div()
                    .absolute()
                    .top(px(-3.))
                    .left(px(-3.))
                    .size(px(42.))
                    .rounded_full()
                    .border_2()
                    .border_color(color("--brand-500")),
            )
        })
}

/// A theme's toggle: `theme_sO1rm5`, or the `filter` tag of module 431527 when `round`.
fn theme_tag(
    label: &str,
    name: &str,
    art: &'static str,
    on: bool,
    round: bool,
) -> gpui::Stateful<gpui::Div> {
    let tint = match (on, round) {
        (true, _) => "--white",
        (false, true) => "--control-secondary-text-default",
        (false, false) => "--text-default",
    };
    let tag = div()
        .id(SharedString::from(format!("shop-filter-theme-{name}")))
        .flex_none()
        .max_w_full()
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer();
    let tag = if round {
        tag.min_h(px(40.))
            .px(px(12.))
            .py(px(4.))
            .gap(px(8.))
            .rounded_full()
            .border_color(color("--control-secondary-border-default"))
            .bg(color("--control-secondary-background-default"))
    } else {
        tag.p(px(8.))
            .gap(px(6.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_color(color("--border-normal"))
    };
    tag.when(on, |tag| tag.bg(color("--brand-500")))
        .child(icon(art, if round { 20. } else { 16. }, tint))
        .child(
            text(16., 20., if round { 400. } else { 500. }, tint)
                .min_w_0()
                .truncate()
                .child(label.to_owned()),
        )
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(1469598103934665603u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(1099511628211)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_as_wide_as_the_scroller_leaves_and_no_wider_than_its_inventory() {
        // A 1510px window: 1298px of scroller hold 1084px, 107px from each side.
        assert_eq!(browse_width(1298.), 1084.);
        let wide = Grid::new(browse_width(1298.));
        assert_eq!((wide.columns, wide.column), (4, 253.));
        assert_eq!(wide.page_size(), 20);
        // Three columns, 15 cards a page.
        let narrow = Grid::new(browse_width(905.));
        assert_eq!((narrow.width, narrow.columns), (865., 3));
        assert_eq!(narrow.page_size(), 15);
        assert_eq!(browse_width(20.), 0.);
    }

    #[test]
    fn the_filters_stand_beside_the_page_only_in_a_wide_window() {
        assert!(filters_beside(1510.));
        assert!(!filters_beside(1400.));
        assert!(!filters_beside(1280.));
    }

    #[test]
    fn a_page_of_results_ends_where_the_answer_does() {
        assert_eq!(page_count(1326, 20), 67);
        assert_eq!(page_count(20, 20), 1);
        assert_eq!(page_count(21, 20), 2);
        assert_eq!(page_count(0, 20), 0);
        assert_eq!(page_count(5, 0), 5);
    }

    #[test]
    fn rows_out_of_view_hold_no_cards() {
        // A row is held while it is less than a row away from the view.
        let held = |scrolled: f32| {
            (0..9)
                .filter(|row| in_view(*row as f32 * ROW, CARD, scrolled, 2. * ROW))
                .collect::<Vec<_>>()
        };
        assert_eq!(held(0.), [0, 1, 2]);
        assert_eq!(held(4. * ROW), [3, 4, 5, 6]);
        let grid = Grid::new(1084.);
        assert_eq!(grid.height(9), 3. * CARD + 2. * COLUMN_GAP);
        assert_eq!(grid.height(0), 0.);
    }

    #[test]
    fn a_wheel_turn_past_the_end_keeps_the_last_rows() {
        let max = 9. * ROW;
        assert_eq!(scrolled_to(-19000., max), max);
        assert_eq!(scrolled_to(-300., max), 300.);
        assert_eq!(scrolled_to(40., max), 0.);
        assert_eq!(scrolled_to(-40., -1.), 0.);
    }

    #[test]
    fn the_catalog_shows_only_without_filters_and_with_the_newest_first() {
        let mut state = State {
            sort: Sort::Recent,
            ..State::default()
        };
        assert!(state.shows_catalog());
        state.sort = Sort::PriceLow;
        assert!(!state.shows_catalog());
        state.sort = Sort::Recent;
        state.filters.orbs_eligible = true;
        assert!(!state.shows_catalog());
    }

    #[test]
    fn a_changed_filter_starts_at_the_first_page_and_sorts_until_the_shopper_does() {
        let mut state = State {
            results_offset: 40,
            ..State::default()
        };
        state.filters.item_types.push("BUNDLE".to_owned());
        state.resort();
        assert_eq!((state.sort, state.results_offset), (Sort::Popular, 0));
        state
            .filters
            .colors
            .push("COLLECTIBLES_COLOR_RED".to_owned());
        state.resort();
        assert_eq!(state.sort, Sort::Relevance);
        // Relevance goes with the last color, even when it was picked.
        state.sort_chosen = true;
        state.filters.colors.clear();
        state.resort();
        assert_eq!((state.sort, state.sort_chosen), (Sort::Popular, false));
        // A picked price sort stays.
        state.sort = Sort::PriceHigh;
        state.sort_chosen = true;
        state.filters.item_types.clear();
        state.resort();
        assert_eq!(state.sort, Sort::PriceHigh);
        state.results_offset = 20;
        state.reset_filters();
        assert!(state.shows_catalog());
        assert_eq!((state.sort_chosen, state.results_offset), (false, 0));
    }

    #[test]
    fn the_count_line_names_what_was_asked_for() {
        let mut filters = Filters {
            item_types: vec!["PROFILE_FRAME".to_owned()],
            ..Filters::default()
        };
        assert_eq!(
            results_title(&filters, 12),
            dc_intl::format("eu4eRy", &[("count", dc_intl::Arg::Num(12.))])
        );
        // A second choice leaves only the count.
        filters.item_types.push("BUNDLE".to_owned());
        assert_eq!(
            results_title(&filters, 12),
            dc_intl::format("/rPvmQ", &[("count", dc_intl::Arg::Num(12.))])
        );
        filters.search = "z".repeat(45);
        let title = results_title(&filters, 12);
        assert!(title.contains(&format!("{}...", "z".repeat(40))), "{title}");
        assert!(!title.contains(&"z".repeat(41)));
    }

    #[test]
    fn a_colors_check_stands_out_from_it() {
        assert_eq!(check_tint(0xffffff), "--primary-530");
        assert_eq!(check_tint(0xf1c40f), "--primary-530");
        assert_eq!(check_tint(0x262626), "--white");
        assert_eq!(check_tint(0xa0522d), "--white");
    }

    #[test]
    fn the_filter_words_are_in_the_catalog() {
        for key in ["aDZysP", "Vfebhe", "K1xGoG", "YieJl5", "jwH6KZ", "nb5PC/"]
            .into_iter()
            .chain(ITEM_TYPES.map(|(label, _)| label))
            .chain(COLORS.map(|(_, label, _)| label))
            .chain(THEMES.map(|(label, _, _)| label))
        {
            assert!(dc_intl::has_key(key), "{key}");
        }
    }

    #[test]
    fn catalog_banner_812760_limited_time_badge_and_keys() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-22T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let in_10_days = (now + chrono::Duration::days(10)).to_rfc3339();
        let lbl = catalog_limited_time_badge_label(Some(&in_10_days), now).unwrap();
        assert!(lbl.contains("10"), "got {lbl}");
        let in_6_hours = (now + chrono::Duration::hours(6)).to_rfc3339();
        assert_eq!(
            catalog_limited_time_badge_label(Some(&in_6_hours), now).as_deref(),
            Some(dc_intl::t("Bc13HF"))
        );
        let in_70_days = (now + chrono::Duration::days(70)).to_rfc3339();
        assert_eq!(
            catalog_limited_time_badge_label(Some(&in_70_days), now),
            None
        );
        assert_eq!(dc_intl::t("o1ol+T"), "View Collection");
    }
}
