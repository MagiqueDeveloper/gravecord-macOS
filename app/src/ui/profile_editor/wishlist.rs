//! The editor's Wishlist tab: module 927071's wishlist section for the account's own profile. With no hearted items
//! the empty state ("No hearts yet" and the Shop button, `o6`), then the suggestions panel (`oY`): a 4 column grid of
//! 90px product tiles (the Nitro takeover first, then the recommended skus that are not hearted).
//! Measured in `design/dom/settings/profile-editor-wishlist-tab-darker-cozy.json`.

use super::{FETCH_PREFIX, text};
use crate::ui::tooltip::{Side, Tip};
use crate::ui::{Root, color, icon};
use gpui::{
    AnyElement, Context, Div, IntoElement, SharedString, Window, div, prelude::*, px, rgba,
};
use serde_json::Value;

pub(super) use crate::ui::shop::data::NITRO_TIER_2_SKU;

/// Whether the suggestions header shows a dismiss (`×`) button (module 957383 `us`: shown once >= 3 items are hearted).
pub(super) fn shows_suggestions_dismiss(hearted_count: usize, dismissed: bool) -> bool {
    hearted_count >= 3 && !dismissed
}

/// Whether the wishlist fetch failed without any loaded wishlist state (module 957383 `uv`: `null != h` returns null).
pub(super) fn wishlist_fetch_failed(
    wishlist_body: Option<&Value>,
    has_cached_wishlist: bool,
) -> bool {
    !has_cached_wishlist && wishlist_body.is_some_and(|body| body["fetch_failed"] == true)
}

/// Whether the suggestions panel can render (module 957383 `us` + `ua`, module 802494 `F`, module 634110 `m`):
/// both the wishlist fetch (or absence of a wishlist id on the profile) and `/wishlist/gift-recommendations` must have
/// succeeded (`"success" === o` gates both recommendations and the Nitro takeover tile).
pub(super) fn suggestions_ready(
    profile_body: Option<&Value>,
    wishlist_body: Option<&Value>,
    gifts_body: Option<&Value>,
    has_loaded_wishlist: bool,
) -> bool {
    let gifts_ok =
        gifts_body.is_some_and(|body| body["skus"].is_array() && body["fetch_failed"] != true);
    if !gifts_ok {
        return false;
    }
    has_loaded_wishlist
        || wishlist_body.is_some_and(|body| body["fetch_failed"] != true)
        || profile_body.is_some_and(|body| {
            body["fetch_failed"] != true && crate::ui::shop::data::wishlist_ids(body).is_empty()
        })
}

/// `USER_WISHLIST_RECOMMENDATIONS` with the application ids the tab passes: the collectibles shop's own application
/// (`FYj` of module 652215) and this user (module 808247 `fetchWishlistRecommendations`).
pub(super) fn gifts_route(user: u64) -> String {
    format!(
        "/wishlist/gift-recommendations?application_ids=1096190356233670716&user_ids={user}&max_recommendations=15&localize=true"
    )
}

/// The skus of a wishlist answer, in the order the server listed them.
pub(super) fn wishlist_skus(body: &Value) -> Vec<String> {
    if body["fetch_failed"] == true {
        return Vec::new();
    }
    body["wishlist_items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item["sku"]["id"]
                .as_str()
                .or_else(|| item["sku_id"].as_str())
                .map(str::to_owned)
        })
        .collect()
}

/// The renderable skus of the recommendations answer (module 957383 `d9`: Collectibles, Social Layer Game Item, or
/// Premium; unsupported product lines render null).
pub(super) fn gift_skus(body: &Value) -> Vec<String> {
    if body["fetch_failed"] == true {
        return Vec::new();
    }
    body["skus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|sku| {
            sku["product_line"]
                .as_i64()
                .is_none_or(|line| matches!(line, 1 | 7 | 14))
        })
        .filter_map(|sku| sku["id"].as_str().map(str::to_owned))
        .collect()
}

/// The grid's skus: the Nitro takeover (an empty sku) first, then the recommendations that are not hearted, at most
/// eight in all (module 957383 `ua`: `maxWishlistItemsToShow: 8`).
pub(super) fn suggested(gifts: &[String], hearted: &[String], takeover: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if takeover {
        out.push(String::new());
    }
    out.extend(
        gifts
            .iter()
            .filter(|sku| !hearted.contains(sku) && (!takeover || sku.as_str() != NITRO_TIER_2_SKU))
            .cloned(),
    );
    out.truncate(8);
    out
}

impl Root {
    /// Hydrates embedded SKUs and profile effects from `/wishlist/gift-recommendations` (module 808247
    /// `fetchWishlistRecommendations`), then asks `/storefront/products/skus` only for any stubs still missing.
    fn hydrate_wishlist_gifts(&mut self, body: &Value) {
        if body["fetch_failed"] == true {
            return;
        }
        self.shop_seed_effects(body);
        for product in crate::ui::shop::data::parse_recommendation_products(body) {
            self.shop
                .products
                .entry(product.sku_id.clone())
                .or_insert(product);
        }
        let skus = gift_skus(body);
        self.editor_wishlist_need(&skus);
    }

    /// The answers of the wishlist reads: the products to load.
    pub(super) fn profile_editor_wishlist_fetched(&mut self, what: &str) {
        let key = format!("{FETCH_PREFIX}{what}");
        let Some(body) = self.fetched.get(&key).cloned() else {
            return;
        };
        if body["fetch_failed"] == true {
            return;
        }
        match what {
            "wishlistprofile" => {
                if let Some(id) = crate::ui::shop::data::wishlist_ids(&body)
                    .into_iter()
                    .next()
                {
                    let _ = self.requests.send(crate::net::Request::Fetch {
                        key: format!("{FETCH_PREFIX}wishlist"),
                        route: crate::ui::shop::data::wishlist_route(&id),
                    });
                }
            }
            "wishlist" => {
                self.shop_take_wishlist(&body);
                self.editor_wishlist_need(&wishlist_skus(&body));
            }
            "gifts" => self.hydrate_wishlist_gifts(&body),
            _ => {}
        }
    }

    fn editor_wishlist_hearted(&self) -> Vec<String> {
        if self.shop.wishlist_id.is_some()
            || !self.shop.wishlist_order.is_empty()
            || !self.shop.wishlist.is_empty()
        {
            let mut ordered: Vec<String> = self
                .shop
                .wishlist_order
                .iter()
                .filter(|sku| self.shop.wishlist.contains(*sku))
                .cloned()
                .collect();
            for sku in &self.shop.wishlist {
                if !ordered.contains(sku) {
                    ordered.push(sku.clone());
                }
            }
            ordered
        } else {
            self.fetched
                .get(&format!("{FETCH_PREFIX}wishlist"))
                .map(wishlist_skus)
                .unwrap_or_default()
        }
    }

    /// The heart of a card (module 301198): `md` on the 133px cards of the wished items, `xs` on the 90px suggestions.
    fn wishlist_heart_overlay(
        &self,
        id_prefix: &str,
        group_name: SharedString,
        sku: String,
        wished: bool,
        tip_key: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tip = if tip_key == "1YLUuN" {
            Tip::text(dc_intl::t!("1YLUuN"), Side::Top)
        } else if tip_key == "Hcgz2S" {
            Tip::text(dc_intl::t!("Hcgz2S"), Side::Top)
        } else {
            Tip::text(dc_intl::t!("19b82d"), Side::Top)
        };
        let large = wished;
        let target_sku = sku.clone();
        let button = div()
            .id(SharedString::from(format!("{id_prefix}-heart-{sku}")))
            .size(px(if large { 32. } else { 26. }))
            .rounded(px(crate::ui::theme_radius(if large { 8. } else { 9999. })))
            .bg(color("--background-surface-highest"))
            .border_1()
            .border_color(color("--border-subtle"))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .invisible()
            .group_hover(group_name, |s| s.visible())
            .child(icon(
                if wished {
                    "shop_heart_card"
                } else {
                    "shop_heart_16"
                },
                16.,
                if wished {
                    "--status-danger"
                } else {
                    "--text-strong"
                },
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.shop_toggle_wishlist(&target_sku, cx);
            }));
        let inset = px(if large { 8. } else { 6. });
        div()
            .absolute()
            .top(inset)
            .right(inset)
            .child(self.with_tip(format!("{id_prefix}-heart-tip-{sku}"), tip, button, cx))
            .into_any_element()
    }

    /// "View Details" over the bottom of a hovered card (module 662349, `fullWidth`).
    fn wishlist_details_button(
        &self,
        group_name: SharedString,
        sku: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sku = sku.to_owned();
        div()
            .id(SharedString::from(format!("pe-wl-details-{sku}")))
            .absolute()
            .left(px(8.))
            .right(px(8.))
            .bottom(px(8.))
            .h(px(32.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .bg(color("--control-primary-background-default"))
            .hover(|s| s.bg(color("--control-primary-background-hover")))
            .active(|s| s.bg(color("--control-primary-background-active")))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .invisible()
            .group_hover(group_name, |s| s.visible())
            .child(div().min_w(px(0.)).truncate().child(text(
                dc_intl::t!("FdGl5A"),
                12.,
                16.,
                500.,
                "--control-primary-text-default",
            )))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.shop_open_product(&sku, cx);
            }))
            .into_any_element()
    }

    fn profile_editor_hearted_tile(
        &mut self,
        sku: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let art = if sku == NITRO_TIER_2_SKU {
            Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("settings_nitro", 48., "--text-strong"))
                    .into_any_element(),
            )
        } else {
            self.editor_wishlist_preview(sku, 133., window, cx)
        };
        let group_name = SharedString::from(format!("profile-editor-wishlist-hearted-{sku}"));
        let heart = self.wishlist_heart_overlay(
            "pe-wl-h",
            group_name.clone(),
            sku.to_owned(),
            true,
            "19b82d",
            cx,
        );
        let details = self.wishlist_details_button(group_name.clone(), sku, cx);
        let target_sku = sku.to_owned();
        div()
            .id(group_name.clone())
            .group(group_name)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.shop_open_product(&target_sku, cx);
            }))
            .relative()
            .size(px(133.))
            .flex_none()
            .rounded(px(crate::ui::theme_radius(8.)))
            .overflow_hidden()
            .bg(color("--user-profile-overlay-background"))
            .children(art)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_color(rgba(0x97979f1f)),
            )
            .child(heart)
            .child(details)
    }

    fn profile_editor_tile(
        &mut self,
        sku: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let is_nitro = sku.is_empty();
        let target_sku = if is_nitro { NITRO_TIER_2_SKU } else { sku };
        let tip_key = if is_nitro { "1YLUuN" } else { "Hcgz2S" };
        let art = if is_nitro {
            Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("settings_nitro", 40., "--text-strong"))
                    .into_any_element(),
            )
        } else {
            self.editor_wishlist_preview(sku, 90., window, cx)
        };
        let group_name =
            SharedString::from(format!("profile-editor-wishlist-suggest-{target_sku}"));
        let heart = self.wishlist_heart_overlay(
            "pe-wl-s",
            group_name.clone(),
            target_sku.to_owned(),
            false,
            tip_key,
            cx,
        );
        let target_sku = target_sku.to_owned();
        div()
            .id(group_name.clone())
            .group(group_name)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.shop_open_product(&target_sku, cx);
            }))
            .relative()
            .size(px(90.))
            .flex_none()
            .rounded(px(crate::ui::theme_radius(8.)))
            .overflow_hidden()
            .bg(color("--user-profile-overlay-background"))
            .children(art)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_color(rgba(0x97979f1f)),
            )
            .child(heart)
    }

    /// The tab's content.
    pub(super) fn profile_editor_wishlist_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_loaded_wishlist = self.shop.wishlist_id.is_some()
            || !self.shop.wishlist_order.is_empty()
            || !self.shop.wishlist.is_empty();
        let profile_body = self.fetched.get(&format!("{FETCH_PREFIX}wishlistprofile"));
        let wishlist_body = self.fetched.get(&format!("{FETCH_PREFIX}wishlist"));
        if wishlist_fetch_failed(wishlist_body, has_loaded_wishlist) {
            return div();
        }
        let gifts_body = self.fetched.get(&format!("{FETCH_PREFIX}gifts"));
        let ready = suggestions_ready(profile_body, wishlist_body, gifts_body, has_loaded_wishlist);
        let hearted = self.editor_wishlist_hearted();
        let gifts: Vec<_> = gifts_body
            .map(gift_skus)
            .unwrap_or_default()
            .into_iter()
            .filter(|sku| self.shop.products.contains_key(sku) || self.shop_product(sku).is_some())
            .collect();
        let dismissed = self
            .profile_editor
            .as_ref()
            .is_some_and(|open| open.wishlist_suggestions_dismissed);
        // Module 957383 `ua`: `u = "success" === o && !d.has(lf.pe.TIER_2)` (no Nitro subscription check).
        let takeover = ready && !hearted.iter().any(|sku| sku == NITRO_TIER_2_SKU);
        let items = if ready {
            suggested(&gifts, &hearted, takeover)
        } else {
            Vec::new()
        };

        let mut hearted_rows: Vec<Vec<gpui::Stateful<Div>>> = Vec::new();
        for sku in &hearted {
            let tile = self.profile_editor_hearted_tile(sku, window, cx);
            match hearted_rows.last_mut() {
                Some(row) if row.len() < 3 => row.push(tile),
                _ => hearted_rows.push(vec![tile]),
            }
        }
        let hearted_grid = (!hearted_rows.is_empty()).then(|| {
            div().w(px(413.)).flex().flex_col().gap(px(7.)).children(
                hearted_rows
                    .into_iter()
                    .map(|row| div().flex().gap(px(7.)).children(row)),
            )
        });

        let mut rows: Vec<Vec<gpui::Stateful<Div>>> = Vec::new();
        for sku in &items {
            let tile = self.profile_editor_tile(sku, window, cx);
            match rows.last_mut() {
                Some(row) if row.len() < 4 => row.push(tile),
                _ => rows.push(vec![tile]),
            }
        }
        let empty = hearted.is_empty().then(|| {
            div()
                .w(px(413.))
                .h(px(268.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(24.))
                .child(
                    div()
                        .w(px(328.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(8.))
                        .child(text(
                            dc_intl::tr("No hearts yet \u{1F494}"),
                            16.,
                            20.,
                            500.,
                            "--text-strong",
                        ))
                        .child(
                            div()
                                .text_center()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-default"))
                                .child(dc_intl::tr(
                                    "Browse the Shop and heart the items you love to add them here.",
                                )),
                        ),
                )
                .child(
                    div()
                        .id("profile-editor-wishlist-shop")
                        .h(px(32.))
                        .px(px(12.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .border_1()
                        .border_color(rgba(0xffffff14))
                        .bg(color("--control-primary-background-default"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(icon("shop", 16., "--control-primary-text-default"))
                        .child(text(
                            dc_intl::tr("Explore the Shop"),
                            14.,
                            18.,
                            500.,
                            "--control-primary-text-default",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.profile_editor = None;
                            this.close_settings(cx);
                            this.open_shop(cx);
                        })),
                )
        });
        let show_dismiss = shows_suggestions_dismiss(hearted.len(), dismissed);
        let suggestions = (!dismissed && !rows.is_empty()).then(|| {
            div()
                .mt(px(32.))
                .w(px(413.))
                .p(px(16.))
                .rounded(px(crate::ui::theme_radius(16.)))
                .border_1()
                .border_color(rgba(0x97979f0a))
                .bg(color("--user-profile-overlay-background"))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            text(
                                dc_intl::tr("Suggested items for you"),
                                12.,
                                16.,
                                400.,
                                "--text-subtle",
                            )
                            .min_w_0(),
                        )
                        .when(show_dismiss, |header| {
                            header.child(
                                div()
                                    .flex_none()
                                    .id("profile-editor-wishlist-dismiss")
                                    .size(px(20.))
                                    .rounded(px(crate::ui::theme_radius(4.)))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(color("--interactive-background-hover")))
                                    .child(icon("modal_close", 14., "--interactive-icon-default"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(open) = this.profile_editor.as_mut() {
                                            open.wishlist_suggestions_dismissed = true;
                                        }
                                        cx.notify();
                                    })),
                            )
                        }),
                )
                .child(
                    div().flex().flex_col().gap(px(10.)).children(
                        rows.into_iter()
                            .map(|row| div().flex().gap(px(10.)).children(row)),
                    ),
                )
        });
        div()
            .flex()
            .flex_col()
            .children(empty)
            .children(hearted_grid)
            .children(suggestions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishlist_suggestions_and_dismiss_threshold() {
        assert_eq!(NITRO_TIER_2_SKU, "521847234246082599");

        let gifts = vec![
            "sku1".to_owned(),
            "sku2".to_owned(),
            "sku3".to_owned(),
            "sku4".to_owned(),
        ];
        let hearted = vec!["sku2".to_owned(), NITRO_TIER_2_SKU.to_owned()];
        // Already hearted Nitro SKU disables the empty-SKU takeover tile; hearted gifts are omitted.
        assert_eq!(
            suggested(&gifts, &hearted, false),
            vec!["sku1", "sku3", "sku4"]
        );
        assert_eq!(
            suggested(&gifts, &["sku2".to_owned()], true),
            vec!["", "sku1", "sku3", "sku4"]
        );

        assert!(!shows_suggestions_dismiss(0, false));
        assert!(!shows_suggestions_dismiss(2, false));
        assert!(shows_suggestions_dismiss(3, false));
        assert!(!shows_suggestions_dismiss(3, true));
        assert_eq!(dc_intl::t!("1YLUuN"), "Add Nitro to your Wishlist");
        assert_eq!(dc_intl::t!("Hcgz2S"), "Add to your Wishlist");
        assert_eq!(dc_intl::t!("19b82d"), "Remove from your Wishlist");
    }

    #[test]
    fn wishlist_uses_embedded_products_and_waits_for_recommendations() {
        let profile = serde_json::json!({});
        let failed = serde_json::json!({"fetch_failed":true});
        let gifts = serde_json::json!({"skus":[
            {"id":"50","product_line":7,"tenant_metadata":{"collectibles":{
                "type":0,"item":{"type":0,"asset":"a_test"}
            }}},
            {"id":"51"},
            {"id":"52","product_line":14,"application_id":"111",
                "tenant_metadata":{"social_layer":{"card_image_asset_id":"123"}}}
        ]});
        assert!(!suggestions_ready(Some(&profile), None, None, false));
        assert!(!suggestions_ready(
            Some(&profile),
            None,
            Some(&failed),
            false
        ));
        assert!(suggestions_ready(Some(&profile), None, Some(&gifts), false));
        assert_eq!(gift_skus(&gifts), ["50", "51", "52"]);
        let products = crate::ui::shop::data::parse_recommendation_products(&gifts);
        assert_eq!(products.len(), 2);
        assert_eq!(products[0].items[0].sku_id, "50");
        assert_eq!(products[1].sku_id, "52");
        assert!(
            products[1]
                .fg_static
                .as_deref()
                .unwrap()
                .contains("/111/store/123.")
        );
        let nitro = NITRO_TIER_2_SKU.to_owned();
        assert_eq!(suggested(&[nitro, "50".to_owned()], &[], true), ["", "50"]);
    }
}
