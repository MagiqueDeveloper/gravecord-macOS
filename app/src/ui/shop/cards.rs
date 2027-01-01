//! The product card (`productCardContainer_UGbKo5`, module 987421): a 246px square with the preview, a footer gradient
//! and, on hover, the Buy and gift buttons in place of the price line.

use super::data::{self, Product, item_animated};
use super::{Root, color, icon, text};
use crate::parity::Parity;
use crate::ui::plugin_hooks::{AnimatePart, always_animate};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ObjectFit, SharedString, Window, div, img,
    linear_color_stop, linear_gradient, prelude::*, px,
};

/// The profile mock the effect cards sit on (`preview_lG0NAh` in the capture).
pub(super) const PROFILE_MOCK: &str = "https://cdn.discordapp.com/assets/content/3e995a411944311d4d318143819ce2d6623bb74c0fc162d6726e0377c3c31a4f.png";

/// `https://cdn.discordapp.com/media/v1/collectibles-shop/<id>/static`: the still art of an item or a product.
pub(super) fn item_static(id: &str) -> String {
    format!("https://cdn.discordapp.com/media/v1/collectibles-shop/{id}/static")
}

/// A card's height inside its 2px borders.
const CARD_INNER: f32 = data::CARD - 4.;
/// The corners inside a card's borders: 8px less their 2px.
const CARD_CORNER: f32 = 6.;

/// Strikethrough original price element (module 506742 `A`): `"Originally {price}"` (`2CEGln`)
/// with `.opacity(0.7)` and `.line_through()`.
pub(super) fn strikethrough_price(
    id: impl Into<SharedString>,
    price_text: &str,
    font_size: f32,
    line_height: f32,
    weight: f32,
) -> gpui::Stateful<gpui::Div> {
    let aria = dc_intl::format(
        "2CEGln",
        &[(
            "price",
            dc_intl::Arg::Str(std::borrow::Cow::Borrowed(price_text)),
        )],
    );
    div()
        .id(id.into())
        .aria_label(aria)
        .text_size(px(font_size))
        .line_height(px(line_height))
        .font_weight(FontWeight(weight))
        .text_color(color("--text-muted"))
        .opacity(0.7)
        .line_through()
        .child(price_text.to_owned())
}

/// Maximum number of overlapping avatars in the Wishlisted Avatar Pile badge (module 532423).
pub(super) const MAX_WISHLIST_AVATARS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OrbsRedeemRun {
    Text(String),
    Icon,
}

/// Splits an Orbs redeem template (`JC15qj`) into text runs and the inline `orbIconHook` slot.
pub(super) fn orbs_redeem_runs(key: &str, amount: i64) -> Vec<OrbsRedeemRun> {
    let amount_str = amount.to_string();
    dc_intl::format_runs(
        key,
        &[(
            "orbPrice",
            dc_intl::Arg::Str(std::borrow::Cow::Borrowed(&amount_str)),
        )],
    )
    .into_iter()
    .filter_map(|(part, tag)| {
        if tag.as_deref() == Some("orbIconHook") {
            Some(OrbsRedeemRun::Icon)
        } else {
            let trimmed = part.trim();
            (!trimmed.is_empty()).then(|| OrbsRedeemRun::Text(trimmed.to_owned()))
        }
    })
    .collect()
}

/// Renders `"Redeem [orb] {amount}"` (`JC15qj`) with the Orbs icon placed at `orbIconHook`.
pub(super) fn orbs_redeem_row(
    amount: i64,
    text_size: f32,
    line_height: f32,
    weight: f32,
    icon_size: f32,
    tint: &'static str,
) -> gpui::Div {
    let mut row = div().flex().items_center().justify_center().gap(px(4.));
    for run in orbs_redeem_runs("JC15qj", amount) {
        match run {
            OrbsRedeemRun::Icon => {
                row = row.child(icon("shop_orb_18", icon_size, tint));
            }
            OrbsRedeemRun::Text(s) => {
                row = row.child(text(text_size, line_height, weight, tint).child(s));
            }
        }
    }
    row
}

/// Draws an avatar disc behind a decoration and fades the user's real circular avatar in on hover (`929283` `1.5s`).
fn shop_deco_avatar_circle(
    surface: &str,
    id: &str,
    avatar_px: f32,
    brand: bool,
    hovering: bool,
    bundle_dark: bool,
    user_avatar: Option<AnyElement>,
) -> gpui::Div {
    let avatar_t = if brand {
        1.
    } else {
        crate::ui::motion::value(
            crate::ui::motion::key(&("shop-deco-avatar", surface, bundle_dark, id)),
            if hovering { 1. } else { 0. },
            if hovering {
                crate::ui::motion::Css::new(1500., crate::ui::motion::Ease::Ease)
            } else {
                crate::ui::motion::Css::new(250., crate::ui::motion::Ease::EaseOut)
            },
        )
        .clamp(0., 1.)
    };
    let base = div()
        .relative()
        .size(px(avatar_px))
        .rounded_full()
        .overflow_hidden()
        .bg(if bundle_dark && !brand {
            gpui::rgb(0x0c0e0e)
        } else if brand {
            color("--background-brand")
        } else {
            color("--background-mod-strong")
        })
        .flex()
        .items_center()
        .justify_center()
        .child(icon(
            "sb_discord",
            avatar_px * 0.55,
            if brand { "--white" } else { "--text-muted" },
        ));
    match user_avatar {
        Some(picture) if avatar_t > 0.005 => base.child(
            div()
                .absolute()
                .inset_0()
                .rounded_full()
                .overflow_hidden()
                .opacity(avatar_t)
                .child(picture),
        ),
        _ => base,
    }
}

/// Screen-reader price label for a Shop price line (module 219103: `niC6DK`, `6C36MF`, `ckguyq`, `a/Y8PK`).
pub(super) fn shop_price_aria_label(
    price_text: &str,
    is_orb: bool,
    discount_pct: Option<i64>,
) -> String {
    match (
        is_orb,
        discount_pct.filter(|&p| p >= data::Product::MIN_DISCOUNT_PERCENT),
    ) {
        (true, Some(pct)) => dc_intl::format(
            "ckguyq",
            &[
                ("orbAmount", price_text.into()),
                ("discountPercentage", pct.into()),
            ],
        ),
        (true, None) => dc_intl::format("a/Y8PK", &[("orbAmount", price_text.into())]),
        (false, Some(pct)) => dc_intl::format(
            "niC6DK",
            &[
                ("price", price_text.into()),
                ("discountPercentage", pct.into()),
            ],
        ),
        (false, None) => dc_intl::format("6C36MF", &[("price", price_text.into())]),
    }
}

/// Whether a preview plays its item: a `highlighted` one, and with AlwaysAnimate every decoration (`canAnimate`, module
/// 215689) and every nameplate (`animate`, module 214881).
fn item_plays(highlighted: bool, part: AnimatePart) -> bool {
    highlighted || always_animate(part)
}

/// Whether a Shop preview element's laid-out `bounds` intersect the active scroll/clip `mask`.
pub(super) fn shop_bounds_visible(
    bounds: gpui::Bounds<gpui::Pixels>,
    mask: gpui::Bounds<gpui::Pixels>,
) -> bool {
    let area = f32::from(bounds.size.width) * f32::from(bounds.size.height);
    if area <= 0. {
        return false;
    }
    let shown = bounds.intersect(&mask);
    f32::from(shown.size.width) > 0. && f32::from(shown.size.height) > 0.
}

impl Root {
    pub(in crate::ui) fn shop_product(&self, sku: &str) -> Option<Product> {
        self.shop.products.get(sku).cloned().or_else(|| {
            self.shop.products.values().find_map(|parent| {
                let idx = parent.variants.iter().position(|v| v.sku_id == sku)?;
                Some(parent.resolved_variant(idx))
            })
        })
    }

    /// Active variant index for `product`, preferring swatch hover over persisted selection.
    pub(super) fn shop_active_variant_index(&self, product: &Product) -> usize {
        self.shop
            .variant_hover
            .as_ref()
            .and_then(|(sku, idx)| (sku == &product.sku_id).then_some(*idx))
            .or_else(|| self.shop.variant_selections.get(&product.sku_id).copied())
            .unwrap_or(0)
            .min(product.variants.len().saturating_sub(1))
    }

    /// Draws an animated Shop asset via `media_tile` when active, smoothly crossfading over its `/static` image.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn shop_animated_media(
        &mut self,
        tile_key: &str,
        animated_url: &str,
        static_url: &str,
        animate: bool,
        size: (f32, f32),
        radius: f32,
        cover: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let focused = crate::ui::motion::effective_focus(
            window.is_window_active(),
            crate::ui::memory_release::window_effectively_visible(window),
            crate::ui::plugin_hooks::always_animate_enabled()
                && !crate::ui::voice_video::is_fake_unfocused(),
        );
        let wants_live = animate && focused && !crate::ui::motion::reduced();
        let in_viewport = wants_live && self.shop.anim_visible.borrow().contains(tile_key);
        let live = wants_live && in_viewport;
        let probe_layer = wants_live.then(|| {
            let visible_set = self.shop.anim_visible.clone();
            let key = tile_key.to_owned();
            gpui::canvas(
                |bounds, _, _| bounds,
                move |bounds, _, window, _| {
                    let shown = shop_bounds_visible(bounds, window.content_mask().bounds);
                    let mut set = visible_set.borrow_mut();
                    if shown {
                        if set.insert(key) {
                            crate::ui::regions::notify_root_next_frame(window);
                        }
                    } else {
                        set.remove(&key);
                    }
                },
            )
            .absolute()
            .inset_0()
            .size_full()
        });
        let anim_art = if live {
            self.shop_img(animated_url)
        } else {
            self.shop_img_ready(animated_url)
        }
        .filter(|art| crate::ui::gif_tiles::animated(art.bytes()));
        let ready = live && anim_art.is_some() && self.gif_tiles.borrow().has_frame(tile_key);
        let anim_t = crate::ui::motion::value(
            crate::ui::motion::key(&("shop-anim", tile_key)),
            if ready { 1. } else { 0. },
            if ready {
                crate::ui::motion::Css::new(220., crate::ui::motion::Ease::EaseOut)
            } else {
                crate::ui::motion::Css::new(180., crate::ui::motion::Ease::EaseOut)
            },
        )
        .clamp(0., 1.);
        let tile_layer = if (live || anim_t > 0.01)
            && let Some(art) = anim_art
        {
            let scale = window.scale_factor().max(1.);
            let pixels = (
                (size.0 * scale).round().max(1.) as u32,
                (size.1 * scale).round().max(1.) as u32,
            );
            Some(
                div()
                    .absolute()
                    .inset_0()
                    // Keep alpha > 0 while waiting on frame 1 so canvas visibility probing runs immediately.
                    .opacity(if ready || !live {
                        anim_t
                    } else {
                        anim_t.max(0.004)
                    })
                    .child(self.media_tile(
                        tile_key,
                        art,
                        crate::ui::gif_tiles::TileLook {
                            pixels,
                            radius,
                            cover,
                            post: None,
                            wanted: live,
                        },
                        cx,
                    )),
            )
        } else {
            None
        };
        let static_layer = if tile_layer.is_none() || anim_t < 0.99 {
            self.shop_img_box(static_url, size.0, size.1).map(|art| {
                div()
                    .absolute()
                    .inset_0()
                    .when(tile_layer.is_some(), |el| el.opacity(1. - anim_t))
                    .child(
                        img(art)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .when(radius > 0., |el| el.rounded(px(radius)))
                            .object_fit(if cover {
                                ObjectFit::Cover
                            } else {
                                ObjectFit::Contain
                            }),
                    )
            })
        } else {
            None
        };
        if static_layer.is_none() && tile_layer.is_none() && probe_layer.is_none() {
            return None;
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .children(probe_layer)
                .children(static_layer)
                .children(tile_layer)
                .into_any_element(),
        )
    }

    /// Whether the account has Nitro (the Nitro price list applies).
    pub(in crate::ui) fn shop_has_nitro(&self) -> bool {
        self.account_premium_wire() == Some(2)
    }

    /// The card's art by product kind: bundle backdrop and cut-out, avatar with its decoration, the nameplate strip on a
    /// mock member row, or the profile mock for an effect.
    ///
    /// `surface` separates card, modal, wishlist, and checkout animation instances; `brand` paints the avatar
    /// behind a decoration in the brand color (the modal) instead of the card's gray.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn shop_preview(
        &mut self,
        product: &Product,
        surface: &str,
        size: f32,
        brand: bool,
        hovering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let resolved = product.resolved_variant(self.shop_active_variant_index(product));
        let product = &resolved;
        let item = product.items.first();
        let shopper = self.stores.current_user.clone();
        // Module 929283: the avatar with its decoration, "Avatar Decoration Preview: {label}".
        let deco = |this: &mut Root,
                    window: &mut Window,
                    cx: &mut Context<Root>,
                    id: &str,
                    label: &str,
                    avatar: f32,
                    ring: f32|
         -> AnyElement {
            let user_avatar = shopper
                .as_ref()
                .and_then(|u| this.shop_avatar_art(u, avatar, 160, hovering || brand, cx));
            let art = this.shop_animated_media(
                &format!("shop-deco-{surface}-{id}"),
                &item_animated(id),
                &item_static(id),
                item_plays(hovering || brand, AnimatePart::Icons),
                (ring, ring),
                0.,
                false,
                window,
                cx,
            );
            div()
                .id(gpui::SharedString::from(format!(
                    "shop-card-decoration-{id}"
                )))
                .aria_label(decoration_preview_label(label))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .size(px(ring))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(shop_deco_avatar_circle(
                            surface,
                            id,
                            avatar,
                            brand,
                            hovering,
                            false,
                            user_avatar,
                        ))
                        .children(art),
                )
                .into_any_element()
        };
        let no_footer_pad = brand
            || matches!(
                surface,
                "checkout-gift" | "collected" | "orb-checkout" | "wishlist"
            );
        match product.kind {
            data::KIND_BUNDLE => {
                self.shop_bundle_preview(product, surface, (size, size), hovering, brand, window, cx)
            }
            data::KIND_EXTERNAL => {
                let url = data::external_art_url(&product.sku_id);
                let badge = product.sku_id == data::ORB_BADGE;
                let art = url.and_then(|url| self.shop_img_box(&url, size, 252.));
                // `externalProductWrapper`: 252 high and centred, inside the card's bottom padding of 56.
                div()
                    .size_full()
                    .when(!no_footer_pad, |el| el.pb(px(56.)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w_full()
                            .h(px(252.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(art.map(|art| {
                                if badge {
                                    img(art)
                                        .flex_none()
                                        .size(px(120.))
                                        .object_fit(ObjectFit::Contain)
                                        .into_any_element()
                                } else {
                                    img(art)
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full()
                                        .object_fit(ObjectFit::Contain)
                                        .into_any_element()
                                }
                            })),
                    )
                    .into_any_element()
            }
            data::KIND_SOCIAL_LAYER_GAME_ITEM => {
                // Module 366523 (`d`): social-layer card background + foreground art.
                let bg = self.shop_cover_at(product.bg_static.as_deref(), size, size, (0.5, 0.5));
                let fg = product
                    .fg_static
                    .as_deref()
                    .and_then(|url| self.shop_img_box(url, size, size));
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(bg)
                    .children(fg.map(|art| {
                        img(art)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                    }))
                    .into_any_element()
            }
            data::KIND_AVATAR_DECORATION => {
                let id = item
                    .filter(|item| !item.sku_id.is_empty())
                    .map_or(product.sku_id.clone(), |item| item.sku_id.clone());
                let label = item.map_or(product.name.as_str(), |item| item.label.as_str());
                if no_footer_pad {
                    let (avatar_px, ring_px) = if surface == "wishlist" {
                        // Module 607123 (`SIZE_80`) + CSS `scaledSkuPreview_PJ8wak` (`scale(.613)` on 90px tiles).
                        (size * 0.54, size * 0.65)
                    } else {
                        (size * 0.46, size * 0.55)
                    };
                    deco(self, window, cx, &id, label, avatar_px, ring_px)
                } else {
                    // `SIZE_120` with its 144px decoration, centred in the preview area above the 56px foot
                    // (`productPreviewContainer_UGbKo5.hasBottomContent`), at the scale of a 242px card.
                    let scale = size / 242.;
                    div()
                        .size_full()
                        .px(px(8. * scale))
                        .pb(px(56. * scale))
                        .child(deco(
                            self,
                            window,
                            cx,
                            &id,
                            label,
                            120. * scale,
                            144. * scale,
                        ))
                        .into_any_element()
                }
            }
            data::KIND_NAMEPLATE if surface == "card" => {
                let id = item
                    .filter(|item| !item.sku_id.is_empty())
                    .map_or(product.sku_id.clone(), |item| item.sku_id.clone());
                let label = item.map(|item| item.label.clone());
                self.shop_card_nameplate_preview(&id, label.as_deref(), size, hovering, window, cx)
            }
            data::KIND_NAMEPLATE => {
                let id = item
                    .filter(|item| !item.sku_id.is_empty())
                    .map_or(product.sku_id.clone(), |item| item.sku_id.clone());
                let palette = item.map(|item| item.palette.as_str()).unwrap_or_default();
                let label = item.map(|item| item.label.clone());
                self.shop_small_nameplate_preview(
                    &id,
                    palette,
                    label.as_deref(),
                    surface,
                    size,
                    hovering,
                    window,
                    cx,
                )
            }
            data::KIND_PROFILE_EFFECT | data::KIND_PROFILE_FRAME => {
                self.shop_profile_preview(product, surface, (size, size), hovering, window, cx)
            }
            _ => {
                let art = self.shop_img_box(&item_static(&product.sku_id), size * 0.5, size * 0.5);
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(
                        art.map(|art| img(art).size(px(size * 0.5)).object_fit(ObjectFit::Contain)),
                    )
                    .into_any_element()
            }
        }
    }

    /// A nameplate card's preview (module 761365): five member rows in `nameplatePreviewList_LUxk78` (column, 4px
    /// apart), two placeholder rows (module 130147) above and below the shopper's row (module 872200), which wears the
    /// plate. The row shows the placeholder user until the card is hovered (`showPlaceholderUser: !isHighlighted`), then
    /// fades the shopper's avatar, status and name in over 0.4s (`avatarContainer_PaSpLC`). The list sits in the card's
    /// preview box (`productPreviewContainer_UGbKo5`: 8px side padding, 56px foot) and is faded out at both ends by
    /// `nameplatePreviewContainer_LUxk78`'s mask (20% at the edges, opaque from 30% to 70%), drawn here as the card's
    /// own colour laid over the ends.
    fn shop_card_nameplate_preview(
        &mut self,
        id: &str,
        label: Option<&str>,
        size: f32,
        hovering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scale = size / 242.;
        // `.density-*` heights of `nameplatePreview_PaSpLC`: compact 38, default 42, spacious (`density-cozy`) 48.
        let plate_height = self.ui_density().nameplate_preview_height();
        let width = (size - 16.).min(252.);
        let art = self.shop_animated_media(
            &format!("shop-plate-card-{id}"),
            &item_animated(id),
            &item_static(id),
            item_plays(hovering, AnimatePart::Nameplates),
            (width, plate_height),
            8.,
            true,
            window,
            cx,
        );
        let shown = crate::ui::motion::value(
            crate::ui::motion::key(&("shop-plate-user", id)),
            if hovering { 1. } else { 0. },
            crate::ui::motion::Css::new(400., crate::ui::motion::Ease::Ease),
        )
        .clamp(0., 1.);
        let user = self.stores.current_user.clone();
        let mine = user.as_ref().filter(|_| shown > 0.005).map(|user| {
            let status = self.stores.status(user.id).to_owned();
            let avatar = self.member_avatar(user, &status, false, hovering, cx);
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .opacity(shown)
                .child(div().flex_none().mr(px(12.)).child(avatar))
                .child(
                    text(16., 20., 500., "--text-strong")
                        .min_w(px(0.))
                        .truncate()
                        .child(crate::emoji_font::name(user.display_name().to_owned())),
                )
        });
        // The placeholder user: the gray default avatar with an online dot (`#706F74` on the dark themes) and the
        // `placeholderUsername_PaSpLC` bar (66% wide, 14px, radius 8, 50% opacity, `#706f74`).
        let placeholder = div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .opacity(1. - shown)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .mr(px(12.))
                    .size(px(32.))
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .bg(gpui::rgba(0x717177ff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                gpui::svg()
                                    .path("icons/sb_discord.svg")
                                    .size(px(20.))
                                    .text_color(gpui::rgba(0xb1b1b4ff)),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(-1.))
                            .bottom(px(-1.))
                            .size(px(10.))
                            .rounded_full()
                            .bg(gpui::rgba(0x706f74ff)),
                    ),
            )
            .child(
                div()
                    .w(gpui::relative(0.66))
                    .h(px(14.))
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .opacity(0.5)
                    .bg(gpui::rgba(0x706f74ff)),
            );
        let own = div()
            .id(gpui::SharedString::from(format!(
                "shop-card-nameplate-{id}"
            )))
            .aria_label(nameplate_preview_label(label))
            .relative()
            .flex_none()
            .w_full()
            .h(px(plate_height))
            .rounded(px(crate::ui::theme_radius(8.)))
            .overflow_hidden()
            .children(art)
            .child(
                // `overlayContainer_PaSpLC`: 8px in from the left, 32px from the right.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(8.))
                    .right(px(32.))
                    .child(placeholder)
                    .children(mine),
            );
        let page = color("--background-base-low");
        let fade = |top: bool| {
            let (from, to) = if top { (0.8, 0.) } else { (0., 0.8) };
            div()
                .absolute()
                .left_0()
                .right_0()
                .when(top, |el| el.top_0())
                .when(!top, |el| el.bottom_0())
                .h(gpui::relative(0.3))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(gpui::Rgba { a: from, ..page }, 0.),
                    linear_color_stop(gpui::Rgba { a: to, ..page }, 1.),
                ))
        };
        div()
            .size_full()
            .px(px(8. * scale))
            .pb(px(56. * scale))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .max_h_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(4.))
                    .child(nameplate_placeholder_row(94., 0.7))
                    .child(nameplate_placeholder_row(110., 0.85))
                    .child(own)
                    .child(nameplate_placeholder_row(110., 0.85))
                    .child(nameplate_placeholder_row(94., 0.7))
                    .child(fade(true))
                    .child(fade(false)),
            )
            .into_any_element()
    }

    /// Scaled `size="small"` 3-visible-row mini member-list preview for wishlist and compact surfaces
    /// (modules 607123, 761365, 130147, 872200).
    #[allow(clippy::too_many_arguments)]
    fn shop_small_nameplate_preview(
        &mut self,
        id: &str,
        palette: &str,
        label: Option<&str>,
        surface: &str,
        size: f32,
        hovering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = if size <= 68. {
            (size / 90. * 0.8).clamp(0.48, 0.736)
        } else if size <= 82. {
            0.736
        } else if size <= 160. {
            0.8
        } else {
            (size / 242.).clamp(0.8, 1.)
        };
        let inner_w = (size - 8.).max(16.);
        let row_h = 30. * s;
        let radius = 8. * s;
        let avatar_px = 24. * s;
        let dot_px = (7.5 * s).max(4.);
        let bar_h = 10. * s;
        let light = crate::ui::theme() == dc_tokens::Theme::Light;
        let grad = nameplate_palette_gradient(palette, light, hovering);
        let art = self.shop_animated_media(
            &format!("shop-plate-{surface}-{id}"),
            &item_animated(id),
            &item_static(id),
            item_plays(hovering, AnimatePart::Nameplates),
            (inner_w, row_h),
            radius,
            true,
            window,
            cx,
        );
        let placeholder_row = || {
            div()
                .flex_none()
                .w_full()
                .h(px(28. * s))
                .px(px(8. * s))
                .flex()
                .items_center()
                .opacity(0.55)
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .size(px(avatar_px))
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .bg(color("--background-mod-subtle")),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(-1.))
                                .bottom(px(-1.))
                                .size(px(dot_px))
                                .rounded_full()
                                .bg(color("--border-subtle")),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(bar_h))
                        .ml(px(10. * s))
                        .rounded(px(radius))
                        .bg(color("--background-mod-subtle")),
                )
        };
        let plate_row = div()
            .id(gpui::SharedString::from(format!(
                "shop-small-nameplate-{surface}-{id}"
            )))
            .aria_label(nameplate_preview_label(label))
            .relative()
            .flex_none()
            .w_full()
            .h(px(row_h))
            .rounded(px(radius))
            .overflow_hidden()
            .when_some(grad, |el, bg| el.bg(bg))
            .children(art.map(|layer| {
                div()
                    .absolute()
                    .inset_0()
                    .opacity(if hovering { 1. } else { 0.8 })
                    .child(layer)
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .pl(px(8. * s))
                    .pr(px(24. * s))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .size(px(avatar_px))
                            .child(
                                div()
                                    .size_full()
                                    .rounded_full()
                                    .bg(gpui::rgba(0x717177ff))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        gpui::svg()
                                            .path("icons/sb_discord.svg")
                                            .size(px(15. * s))
                                            .text_color(gpui::rgba(0xb1b1b4ff)),
                                    ),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(-1.))
                                    .bottom(px(-1.))
                                    .size(px(dot_px))
                                    .rounded_full()
                                    .bg(gpui::rgba(0x706f74ff)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h(px(bar_h))
                            .ml(px(10. * s))
                            .rounded(px(radius))
                            .opacity(0.5)
                            .bg(gpui::rgba(0x706f74ff)),
                    ),
            );
        div()
            .size_full()
            .px(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(inner_w))
                    .max_h_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(4. * s))
                    .child(placeholder_row())
                    .child(plate_row)
                    .child(placeholder_row()),
            )
            .into_any_element()
    }

    /// `MINI_PREVIEW` nameplate square thumbnail (modules 14702 / 351952): `42×42`, `rounded(4.)`, full opacity,
    /// right-aligned artwork over the nameplate's palette gradient.
    pub(super) fn shop_nameplate_mini_preview(
        &mut self,
        product: &Product,
        size: f32,
    ) -> AnyElement {
        let item = product.items.first();
        let id = item.map_or(product.sku_id.as_str(), |item| item.sku_id.as_str());
        let palette = item.map(|item| item.palette.as_str()).unwrap_or_default();
        let light = crate::ui::theme() == dc_tokens::Theme::Light;
        let grad = nameplate_palette_gradient(palette, light, true);
        let url = item_static(id);
        let art = self.shop_cover_at(Some(&url), size, size, (1., 0.5));
        div()
            .relative()
            .flex_none()
            .size(px(size))
            .rounded(px(crate::ui::theme_radius(4.)))
            .overflow_hidden()
            .bg(color("--background-mod-subtle"))
            .when_some(grad, |el, bg| el.bg(bg))
            .children(art)
            .into_any_element()
    }

    /// The card's art `width` wide (`productPreview_t4nHPc`, module 601938): a bundle, an effect and a frame take the
    /// whole card, the others stand centred over its foot.
    fn shop_card_preview(
        &mut self,
        product: &Product,
        width: f32,
        hovering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let resolved = product.resolved_variant(self.shop_active_variant_index(product));
        match resolved.kind {
            data::KIND_BUNDLE => self.shop_bundle_preview(
                &resolved,
                "card",
                (width, CARD_INNER),
                hovering,
                false,
                window,
                cx,
            ),
            data::KIND_PROFILE_FRAME
                if let Some(frame) = resolved.items.first().and_then(|item| item.frame.clone()) =>
            {
                let label = resolved.items.first().map(|item| item.label.clone());
                self.shop_frame_preview(&frame, &label.unwrap_or_default(), width, window)
            }
            data::KIND_PROFILE_EFFECT | data::KIND_PROFILE_FRAME => self.shop_profile_preview(
                &resolved,
                "card",
                (width, CARD_INNER),
                hovering,
                window,
                cx,
            ),
            _ => self.shop_preview(product, "card", CARD_INNER, false, hovering, window, cx),
        }
    }

    /// A frame around a small profile (module 395744): two thirds as wide as the card is high, 12px from its top and
    /// foot (`profileFramePreview_t4nHPc`), the profile inside the frame's own overflows, the layers that only show on
    /// some sizes left out (`filterLayer` of module 601938).
    fn shop_frame_preview(
        &mut self,
        frame: &crate::ui::profile_frames::Frame,
        label: &str,
        width: f32,
        window: &Window,
    ) -> AnyElement {
        use crate::ui::profile_frames::{FrameSurface, layer_url};
        let (left, top, frame_width, frame_height) = frame_box(width);
        let card = frame.preview_card(frame_width, frame_height);
        // The mock is kept at the size the effect cards draw it at.
        self.shop_img_box(PROFILE_MOCK, width, width);
        let mock = self.shop_cover_at(
            Some(PROFILE_MOCK),
            (card.width - 4.).max(0.),
            (card.height - 4.).max(0.),
            (0.5, 0.),
        );
        let (back, front) = frame.draw(
            card.width,
            Some(card.height),
            FrameSurface::Preview,
            f32::from(window.viewport_size().height),
            |layer| {
                (!layer.responsive)
                    .then(|| {
                        self.shop_img_box(&layer_url(&frame.sku, &layer.id), CARD_INNER, CARD_INNER)
                    })
                    .flatten()
            },
        );
        div()
            .id(SharedString::from(format!("shop-frame-{}", frame.sku)))
            .parity("shop-frame-preview")
            .aria_label(frame_preview_label(label))
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(frame_width))
            .h(px(frame_height))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left(px(card.left))
                    .top(px(card.top))
                    .w(px(card.width))
                    .h(px(card.height))
                    .children(back)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(crate::ui::theme_radius(8.)))
                            .border(px(2.))
                            .border_color(color("--border-normal"))
                            .bg(crate::ui::settings::client_theme::solid(
                                "--background-surface-higher",
                            ))
                            .overflow_hidden()
                            .children(mock),
                    )
                    .children(front),
            )
            .into_any_element()
    }

    /// An effect or a frame over the profile mock in a `width` x `height` box, the effect as wide as the box.
    fn shop_profile_preview(
        &mut self,
        product: &Product,
        surface: &str,
        (width, height): (f32, f32),
        hovering: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = product.items.first();
        // `preview_lG0NAh`: the profile mock covering the card from its top.
        let radius = if surface == "card" {
            crate::ui::theme_radius(CARD_CORNER)
        } else {
            0.
        };
        let mock =
            self.shop_cover_round(Some(PROFILE_MOCK), (width, height), (0.5, 0.), radius, 1.);
        let mut urls: Vec<String> = Vec::new();
        if let Some(item) = item {
            if let Some(thumbnail) = &item.thumbnail {
                urls.push(thumbnail.clone());
            }
            let frame_sku = if item.sku_id.is_empty() {
                product.sku_id.as_str()
            } else {
                item.sku_id.as_str()
            };
            for layer in &item.layers {
                urls.push(format!(
                    "https://cdn.discordapp.com/media/v1/collectibles-shop/{frame_sku}/{layer}/static",
                ));
            }
        }
        let effect_sku = item
            .and_then(|item| item.sku_id.parse::<u64>().ok())
            .or_else(|| product.sku_id.parse::<u64>().ok());
        let effect = (product.kind == data::KIND_PROFILE_EFFECT)
            .then_some(effect_sku)
            .flatten()
            .and_then(|sku| {
                let mut surface_cfg = crate::ui::profile_effects::Surface::shop_preview(
                    width, hovering, false,
                );
                if surface == "card" {
                    surface_cfg = surface_cfg.without_intro_delay();
                }
                self.profile_effect_layer(
                    &format!("shop-{surface}-{sku}"),
                    sku,
                    surface_cfg,
                    window,
                    cx,
                )
            });
        let layers: Vec<_> = if effect.is_some() {
            Vec::new()
        } else {
            urls.iter()
                .filter_map(|url| self.shop_img_box(url, width, width))
                .collect()
        };
        // Module 395744 on a frame (`role: img`): "Profile Frame Preview: {label}".
        let frame_label = (product.kind == data::KIND_PROFILE_FRAME)
            .then(|| item.map(|item| frame_preview_label(&item.label)))
            .flatten();
        div()
            .id(gpui::SharedString::from(format!(
                "shop-card-preview-{}",
                product.sku_id
            )))
            .when_some(frame_label, |preview, label| preview.aria_label(label))
            .relative()
            .size_full()
            .overflow_hidden()
            .children(mock)
            .children(effect)
            .children(layers.into_iter().map(|art| {
                img(art)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(radius))
                    .object_fit(ObjectFit::Cover)
            }))
            .into_any_element()
    }

    /// A bundle's preview (module 842385). With `fg_static` the art covers the card from its foot
    /// (`preview_4ZmCSI`: `object-fit: cover; object-position: bottom`), the animated art in its place and 8% larger
    /// while hovered. Without it the bundle's own items are laid out (`container_4ZmCSI`): the profile effect at the
    /// left, the avatar decoration at the right and, with all three kinds, the nameplate across the foot.
    #[allow(clippy::too_many_arguments)]
    fn shop_bundle_preview(
        &mut self,
        product: &Product,
        surface: &str,
        (width, size): (f32, f32),
        hovering: bool,
        brand: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if brand {
            // The product modal: backdrop and foreground over the whole preview.
            let bg = self.shop_cover_at(product.bg_static.as_deref(), size, size, (0.5, 0.5));
            let fg = if let (Some(anim), Some(stat)) =
                (product.fg_animated.as_deref(), product.fg_static.as_deref())
            {
                self.shop_animated_media(
                    &format!("shop-bundle-fg-{surface}-{}", product.sku_id),
                    anim,
                    stat,
                    true,
                    (size, size),
                    0.,
                    true,
                    window,
                    cx,
                )
            } else {
                self.shop_cover_at(product.fg_static.as_deref(), size, size, (0.5, 1.))
            };
            return div()
                .relative()
                .size_full()
                .overflow_hidden()
                .children(bg)
                .children(fg)
                .into_any_element();
        }
        if let Some(fg_static) = product.fg_static.clone() {
            let grow_t = crate::ui::motion::value(
                crate::ui::motion::key(&("shop-bundle-grow", surface, &product.sku_id)),
                if hovering { 1. } else { 0. },
                crate::ui::motion::Css::new(300., crate::ui::motion::Ease::EaseInOut),
            )
            .clamp(0., 1.);
            let grow = 1. + 0.08 * grow_t;
            let drawn = (width * grow, size * grow);
            let Some(url) = product.fg_animated.as_deref() else {
                return div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .children(self.shop_cover_round(
                        Some(&fg_static),
                        (width, size),
                        (0.5, 1.),
                        crate::ui::theme_radius(CARD_CORNER),
                        grow,
                    ))
                    .into_any_element();
            };
            let art = self.shop_animated_media(
                &format!("shop-bundle-fg-{surface}-{}", product.sku_id),
                url,
                &fg_static,
                hovering,
                drawn,
                0.,
                true,
                window,
                cx,
            );
            return div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .left(px((width - drawn.0) / 2.))
                        .top(px((size - drawn.1) / 2.))
                        .w(px(drawn.0))
                        .h(px(drawn.1))
                        .children(art),
                )
                .into_any_element();
        }
        let effect = product
            .items
            .iter()
            .find(|item| item.kind == data::KIND_PROFILE_EFFECT)
            .cloned();
        let decoration = product
            .items
            .iter()
            .find(|item| item.kind == data::KIND_AVATAR_DECORATION)
            .cloned();
        let nameplate = product
            .items
            .iter()
            .find(|item| item.kind == data::KIND_NAMEPLATE)
            .cloned();
        let three = effect.is_some() && decoration.is_some() && nameplate.is_some();
        // The preview area above the card's 56px foot, and the 1.1 box inside it.
        let scale = size / 242.;
        let area_height = 186. * scale;
        let box_width = area_height * 1.1;
        let effect_art = effect.as_ref().map(|item| {
            let height = area_height * 0.8;
            let width = height * if three { 0.8 } else { 0.86 };
            let mock = self.shop_cover_at(Some(PROFILE_MOCK), width, height, (0.5, 0.));
            let live_fx = item.sku_id.parse::<u64>().ok().and_then(|sku| {
                let surface_cfg =
                    crate::ui::profile_effects::Surface::shop_preview(width, hovering, false)
                        .without_intro_delay();
                self.profile_effect_layer(
                    &format!("shop-bundle-fx-{surface}-{}", item.sku_id),
                    sku,
                    surface_cfg,
                    window,
                    cx,
                )
            });
            let art = live_fx.or_else(|| {
                let still = item
                    .thumbnail
                    .clone()
                    .unwrap_or_else(|| item_static(&item.sku_id));
                self.shop_cover_at(Some(&still), width, height, (0.5, 0.))
            });
            div()
                .absolute()
                .left(px(box_width * 0.06))
                .top(px(area_height * 0.1))
                .w(px(width))
                .h(px(height))
                .rounded(px(crate::ui::theme_radius(8.)))
                .overflow_hidden()
                .children(mock)
                .children(art)
        });
        let avatar = if three { 72. } else { 80. } * scale;
        let bundle_user_avatar = decoration.as_ref().and_then(|_| {
            self.stores
                .current_user
                .clone()
                .and_then(|u| self.shop_avatar_art(&u, avatar, 160, hovering || brand, cx))
        });
        let decoration_art = decoration.as_ref().map(|item| {
            let ring = avatar * 1.2;
            let art = self.shop_animated_media(
                &format!("shop-bundle-deco-{surface}-{}", item.sku_id),
                &item_animated(&item.sku_id),
                &item_static(&item.sku_id),
                item_plays(hovering || brand, AnimatePart::Icons),
                (ring, ring),
                0.,
                false,
                window,
                cx,
            );
            div()
                .absolute()
                .right(px(box_width * 0.06))
                .top(px(area_height * if three { 0.12 } else { 0.22 }))
                .size(px(ring))
                .flex()
                .items_center()
                .justify_center()
                .child(shop_deco_avatar_circle(
                    surface,
                    &item.sku_id,
                    avatar,
                    brand,
                    hovering,
                    true,
                    bundle_user_avatar,
                ))
                .children(art)
        });
        let nameplate_art = nameplate.filter(|_| three).map(|item| {
            let width = box_width * 0.96;
            let np_height = 42. * scale;
            let art = self.shop_animated_media(
                &format!("shop-bundle-plate-{surface}-{}", item.sku_id),
                &item_animated(&item.sku_id),
                &item_static(&item.sku_id),
                item_plays(hovering, AnimatePart::Nameplates),
                (width, np_height),
                8.,
                true,
                window,
                cx,
            );
            div()
                .absolute()
                .left(px(box_width * 0.02))
                .bottom(px(area_height * 0.14))
                .w(px(width))
                .h(px(np_height))
                .rounded(px(crate::ui::theme_radius(8.)))
                .overflow_hidden()
                .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
                .children(art)
                .child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(24.))
                                .rounded_full()
                                .bg(color("--background-mod-strong")),
                        )
                        .child(skeleton_bar(80.)),
                )
        });
        let no_footer_pad = brand
            || matches!(
                surface,
                "checkout-gift" | "collected" | "orb-checkout" | "wishlist"
            );
        div()
            .size_full()
            .when(!no_footer_pad, |el| el.pb(px(56. * scale)))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(box_width))
                    .h(px(area_height))
                    .children(effect_art)
                    .children(nameplate_art)
                    .children(decoration_art),
            )
            .into_any_element()
    }

    /// When the collection a product belongs to leaves the shop.
    fn shop_category_end(&self, product: &Product) -> Option<&str> {
        self.shop
            .home
            .categories
            .iter()
            .chain(self.shop.orbs.categories.iter())
            .chain(self.shop.collections.iter())
            .find(|category| category.sku_id == product.category_sku_id)?
            .unpublished_at
            .as_deref()
    }

    /// The badge at the card's top left (module 268959).
    fn shop_card_badge(
        &self,
        sku: &str,
        product: &Product,
        discount: Option<i64>,
        with_orbs: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let found = product.card_badge(
            discount,
            with_orbs,
            self.shop_category_end(product),
            chrono::Utc::now().timestamp(),
        )?;
        let shown = badge(&found.label(), found.icon());
        let shown = if found == data::CardBadge::Dynamic {
            self.with_tip(
                format!("shop-card-badge-tip-{sku}"),
                crate::ui::tooltip::Tip::text(
                    dc_intl::t("dCou7i"),
                    crate::ui::tooltip::Side::Top,
                ),
                shown,
                cx,
            )
            .into_any_element()
        } else {
            shown
        };
        Some(
            div()
                .absolute()
                .top(px(12.))
                .left(px(12.))
                .child(shown)
                .into_any_element(),
        )
    }

    /// One card. `width` is the outer width (246 on shelves, the column width in grids); the height is 246.
    pub(super) fn shop_card(
        &mut self,
        sku: &str,
        width: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.shop_card_with(sku, width, false, window, cx)
    }

    /// `shop_card`; `hide_bundle_background` leaves out a bundle's `bg_static` (the feed's
    /// `hideStaticBundleBackgroundAsset`).
    pub(super) fn shop_card_with(
        &mut self,
        sku: &str,
        width: Option<f32>,
        hide_bundle_background: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // `tR` of module 987421: a product still loading is a skeleton card; one the answer left out is no card.
        if self.shop_product(sku).is_none() {
            if self.shop.absent.contains(sku) {
                return div().into_any_element();
            }
            // The page asks for its missing products in one batch (`shop_featured`); a card does not ask alone.
            return super::featured::skeleton_card(0, width, window);
        }
        let hovering = self.shop.hover_card.as_deref() == Some(sku);
        let id = SharedString::from(format!("shop-card-{sku}"));
        let border_col = crate::ui::motion::color(
            crate::ui::motion::key(&("shop-card-border", sku)),
            if hovering {
                color("--border-subtle")
            } else {
                color("--border-muted")
            },
            crate::ui::motion::Css::new(200., crate::ui::motion::Ease::Ease),
        );
        let outer = div()
            .id(id.clone())
            .group(id.clone())
            .parity("shop-card")
            .relative()
            .flex_none()
            .h(px(246.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border(px(2.))
            // `border-muted`, `border-subtle` while hovered (`hovered_UGbKo5`).
            .border_color(border_col)
            .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
            .overflow_hidden()
            .on_hover({
                let sku = sku.to_owned();
                cx.listener(move |this, inside: &bool, _, cx| {
                    let now = if *inside { Some(sku.clone()) } else { None };
                    let mine = this.shop.hover_card.as_deref() == Some(sku.as_str());
                    if (*inside || mine) && this.shop.hover_card != now {
                        this.shop.hover_card = now;
                        cx.notify();
                    }
                })
            });
        let outer = match width {
            Some(width) => outer.w(px(width)),
            None => outer.w_full(),
        };
        let Some(product) = self.shop_product(sku) else {
            return outer.into_any_element();
        };
        let selected_variant = self.shop_active_variant_index(&product);
        let resolved_variant = product.resolved_variant(selected_variant);
        let action_sku = if resolved_variant.sku_id.is_empty() {
            sku.to_owned()
        } else {
            resolved_variant.sku_id.clone()
        };
        let nitro = self.shop_has_nitro();
        // `prioritizedCurrency` of the card: Orbs in the Orbs Shop, money while the product is on sale.
        let sale = super::deals::sale_percent(
            &self.shop.promotions,
            &product.sku_id,
            chrono::Utc::now().timestamp_millis(),
        );
        let prioritized = if self.shop.tab == super::Tab::Orbs {
            Some(data::Prioritized::Orbs)
        } else {
            sale.map(|_| data::Prioritized::Fiat)
        };
        let checkout = resolved_variant.checkout_prices(nitro, self.shop.balance, prioritized);
        let variant_purchased = product.kind == data::KIND_VARIANTS_GROUP
            && product
                .variants
                .get(selected_variant)
                .is_some_and(|v| v.purchased);
        let ownership = if variant_purchased || self.shop_owns_sku(&action_sku) {
            data::Ownership::Purchased
        } else {
            resolved_variant.ownership(|sku| self.shop_owns_sku(sku))
        };
        let purchased = ownership == data::Ownership::Purchased;
        // Inside the card's 2px borders.
        let inner = width.unwrap_or(data::CARD) - 4.;
        let shown_badge =
            self.shop_card_badge(sku, &resolved_variant, sale, checkout.with_orbs, cx);
        let preview = self.shop_card_preview(&product, inner, hovering, window, cx);
        // `faded_t4nHPc`: what the account has is dimmed until the pointer is on it, under a check when all of it is.
        let resting = crate::ui::motion::value(
            crate::ui::motion::key(&("shop-card-owned", sku)),
            if ownership != data::Ownership::None && !hovering {
                1.
            } else {
                0.
            },
            crate::ui::motion::Css::new(150., crate::ui::motion::Ease::EaseOut),
        )
        .clamp(0., 1.);
        let check = (purchased && resting > 0.01).then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom(px(56.))
                .flex()
                .items_center()
                .justify_center()
                .opacity(resting)
                .child(icon("checkmark_large", 40., "--interactive-text-active"))
        });
        // `tb` of module 987421: a bundle with a static foreground does not lift on hover.
        let static_bundle = product.kind == data::KIND_BUNDLE && product.fg_static.is_some();
        let lift = hovering && !static_bundle;
        let lift_t = crate::ui::motion::value(
            crate::ui::motion::key(&("shop-card-lift", sku)),
            if lift { 1. } else { 0. },
            crate::ui::motion::Css::new(250., crate::ui::motion::Ease::Ease),
        )
        .clamp(0., 1.);
        let hover_t = crate::ui::motion::value(
            crate::ui::motion::key(&("shop-card-hover", sku)),
            if hovering { 1. } else { 0. },
            crate::ui::motion::Css::new(250., crate::ui::motion::Ease::EaseOut),
        )
        .clamp(0., 1.);
        // `tg`: the bundle's own backdrop behind the preview, except in the feed.
        let backdrop = (product.kind == data::KIND_BUNDLE && !hide_bundle_background)
            .then(|| self.shop_cover_at(product.bg_static.as_deref(), inner, CARD_INNER, (0.5, 0.5)))
            .flatten();
        let sku_owned = sku.to_owned();
        let wished = self.shop.wishlist.contains(&action_sku);
        let name_row = |product: &Product| -> AnyElement {
            let row = text(16., 20., 500., "--text-strong").truncate();
            match product.piece_count() {
                Some(count) => {
                    let prefix = format!("{count}pc");
                    let bold = gpui::HighlightStyle {
                        font_weight: Some(FontWeight(700.)),
                        ..Default::default()
                    };
                    let shown = format!("{prefix} {}", product.name);
                    row.child(
                        gpui::StyledText::new(shown).with_highlights([(0..prefix.len(), bold)]),
                    )
                    .into_any_element()
                }
                None => row.child(product.name.clone()).into_any_element(),
            }
        };
        let price_note = resolved_variant.price_note(nitro, ownership);
        let price = price_note
            .is_none()
            .then(|| checkout.prices.first())
            .flatten();
        let price_row = price.map(|price| {
            let percent = resolved_variant
                .bundle_discount_in(checkout.with_orbs, nitro)
                .map(|(_, percent)| percent)
                .filter(|percent| *percent >= data::Product::MIN_DISCOUNT_PERCENT);
            // Module 219103: the Orbs mark, or the mark of what lowers the account's prices.
            let mark = if checkout.with_orbs {
                Some("shop_orb_18")
            } else if nitro {
                Some("nitro_wheel")
            } else {
                resolved_variant
                    .fiat_discount(nitro)
                    .map(|_| "shop_tag")
            };
            let tint = if checkout.with_orbs && !checkout.enough_orbs {
                "--text-muted"
            } else {
                "--text-strong"
            };
            let before = price.sale_amount.filter(|sale| *sale < price.amount);
            let paid = data::Price {
                amount: before.unwrap_or(price.amount),
                ..price.clone()
            };
            div()
                .id(SharedString::from(format!("shop-card-price-{sku}")))
                .parity("shop-card-price")
                .aria_label(shop_price_aria_label(
                    &paid.text(),
                    checkout.with_orbs,
                    percent,
                ))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .when(before.is_some(), |row| {
                    row.child(
                        strikethrough_price(
                            format!("shop-orig-price-{sku}"),
                            &price.text(),
                            16.,
                            20.,
                            500.,
                        )
                        .mr(px(8.)),
                    )
                })
                .children(mark.map(|mark| div().mr(px(4.)).child(icon(mark, 18., tint))))
                .child(text(16., 20., 600., tint).child(paid.text()))
                .when_some(percent, |row, percent| {
                    row.child(
                        text(16., 20., 600., "--text-feedback-positive")
                            .child(format!("\u{a0}(-{percent}%)")),
                    )
                })
        });
        let actions = self.shop_card_actions(
            &resolved_variant,
            &action_sku,
            ownership,
            &checkout,
            prioritized == Some(data::Prioritized::Orbs),
            cx,
        );
        let heart = self.shop_item_wishlist_button(
            SharedString::from(format!("shop-card-heart-{sku}")),
            action_sku,
            wished,
            false,
            Some(id.clone()),
            hovering,
            cx,
        );
        let wishlisters = self
            .shop
            .wishlisted_by
            .get(sku)
            .cloned()
            .unwrap_or_default();
        let wishlist_pile = self.shop_wishlisted_avatar_pile(
            format!("shop-card-wishpile-{sku}"),
            &wishlisters,
            8.,
            44.,
            cx,
        );
        let swatches_collapsed = self.shop_variant_swatches(&product, false, Some(4), false, cx);
        let swatches_expanded = self.shop_variant_swatches(&product, true, Some(4), false, cx);
        // `footerInfoShrinkOnHover_UGbKo5` and `footerButtonContainer_UGbKo5`: the price gives its 24px up while the
        // buttons take 46px under the name.
        let price_slot = div()
            .w_full()
            .h(px(24. * (1. - hover_t)))
            .overflow_hidden()
            .flex()
            .items_end()
            .opacity(1. - hover_t)
            .children(price_row)
            .children(price_note.map(|(note, strong)| {
                let (weight, tint) = if strong {
                    (600., "--text-strong")
                } else {
                    (500., "--text-muted")
                };
                text(16., 20., weight, tint)
                    .truncate()
                    .child(dc_intl::t(note))
            }));
        let button_slot = (hover_t > 0.01).then(|| {
            div()
                .relative()
                .h(px(46. * hover_t))
                .overflow_hidden()
                .opacity(hover_t)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(6. * hover_t + 9.2 * (1. - hover_t)))
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .children(actions),
                )
        });
        outer
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.shop_open_product(&sku_owned, cx);
            }))
            .children(backdrop.map(|art| div().absolute().inset_0().child(art)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .top(px(-6. * lift_t))
                    .bottom(px(6. * lift_t))
                    .child(div().size_full().opacity(1. - 0.5 * resting).child(preview))
                    .children(check),
            )
            .child(footer_gradient(static_bundle))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .px(px(12.))
                    .pb(px(12.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(name_row(&product))
                                    .child(price_slot),
                            )
                            .children(
                                if hovering || hover_t > 0.5 {
                                    swatches_expanded
                                } else {
                                    swatches_collapsed
                                }
                                .map(|swatches| div().flex_none().child(swatches)),
                            ),
                    )
                    .children(button_slot),
            )
            .children(shown_badge)
            .children(wishlist_pile)
            .child(heart)
            .into_any_element()
    }

    /// Module 784054 (`ProductVariants`): collapsed (`16px`, `-2px` overlap) / expanded (`20px`, `6px` gap)
    /// circular color swatch picker with owned checkmark (`6cfuDj` `"Acquired"`) and overflow `+` (`+0zcgs`
    /// `"See more variants"`).
    pub(super) fn shop_variant_swatches(
        &self,
        product: &Product,
        expanded: bool,
        max_variants_to_show: Option<usize>,
        wrap: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if product.variants.len() <= 1 {
            return None;
        }
        let visible_cap = max_variants_to_show.unwrap_or(product.variants.len());
        let has_overflow = product.variants.len() > visible_cap;
        let shown_count = if has_overflow {
            visible_cap.saturating_sub(1)
        } else {
            product.variants.len()
        };
        let selected = self
            .shop
            .variant_selections
            .get(&product.sku_id)
            .copied()
            .unwrap_or(0)
            .min(product.variants.len().saturating_sub(1));
        let hovered = self
            .shop
            .variant_hover
            .as_ref()
            .and_then(|(sku, idx)| (sku == &product.sku_id).then_some(*idx));
        let swatch_size = if expanded { 20. } else { 16. };
        let parent_sku = product.sku_id.clone();

        let mut row = div()
            .flex()
            .items_center()
            .when(expanded, |r| r.gap(px(6.)))
            .when(wrap, |r| r.flex_wrap());

        for (i, variant) in product.variants.iter().take(shown_count).enumerate() {
            let active = hovered.unwrap_or(selected) == i;
            let rgb = data::parse_swatch_rgb(&variant.variant_value);
            let fill = gpui::rgba((rgb << 8) | 0xff);
            let click_sku = parent_sku.clone();
            let hover_sku = parent_sku.clone();
            let a11y_label = if variant.purchased {
                format!("{} ({})", variant.variant_label, dc_intl::t("6cfuDj"))
            } else {
                variant.variant_label.clone()
            };
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "shop-variant-{}-{}-{i}",
                        parent_sku,
                        if expanded { "exp" } else { "col" }
                    )))
                    .aria_label(a11y_label)
                    .when(!expanded && i > 0, |d| d.ml(px(-2.)))
                    .size(px(swatch_size))
                    .flex_none()
                    .rounded_full()
                    .bg(fill)
                    .border_2()
                    .border_color(if active {
                        color("--border-focus")
                    } else {
                        color("--background-base-low")
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(expanded, |d| {
                        d.cursor_pointer()
                            .on_hover(cx.listener(move |this, is_hover: &bool, _, cx| {
                                if *is_hover {
                                    this.shop.variant_hover = Some((hover_sku.clone(), i));
                                } else if this
                                    .shop
                                    .variant_hover
                                    .as_ref()
                                    .is_some_and(|(s, idx)| s == &hover_sku && *idx == i)
                                {
                                    this.shop.variant_hover = None;
                                }
                                cx.notify();
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.shop.variant_selections.insert(click_sku.clone(), i);
                                cx.notify();
                            }))
                    })
                    .when(variant.purchased, |d| {
                        d.child(icon("discover_check", 10., "--white"))
                    }),
            );
        }

        if has_overflow {
            let more_sku = parent_sku.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "shop-variant-more-{}-{}",
                        parent_sku,
                        if expanded { "exp" } else { "col" }
                    )))
                    .aria_label(dc_intl::t("+0zcgs"))
                    .when(!expanded, |d| d.ml(px(-2.)))
                    .size(px(swatch_size))
                    .flex_none()
                    .rounded_full()
                    .bg(color("--background-mod-strong"))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.shop_open_product(&more_sku, cx);
                    }))
                    .child(text(11., 12., 700., "--text-strong").child("+")),
            );
        }

        Some(row.into_any_element())
    }

    /// Wishlisted avatar pile badge overlaid on top-right of Shop gifting/recommendation cards
    /// (module 532423 `p` / `n`): shows up to `MAX_WISHLIST_AVATARS` (3) overlapping circular
    /// avatars of users who wishlisted the SKU, wrapped in a `"Wishlisted"` (`OnWY3/`) tooltip.
    pub(super) fn shop_wishlisted_avatar_pile(
        &self,
        id: impl Into<SharedString>,
        users: &[dc_state::Id],
        top_inset: f32,
        right_inset: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if users.is_empty() {
            return None;
        }
        let id = id.into();
        let pile = div().flex().items_center().children(
            users
                .iter()
                .take(MAX_WISHLIST_AVATARS)
                .enumerate()
                .map(|(i, uid)| {
                    let user = self.stores.users.get(uid);
                    let initial = user
                        .map(|u| {
                            u.display_name()
                                .chars()
                                .next()
                                .unwrap_or('?')
                                .to_uppercase()
                                .to_string()
                        })
                        .unwrap_or_else(|| "?".to_owned());
                    let avatar_img = user.and_then(|u| {
                        let (key, _) = super::super::avatar_source(u);
                        self.images.get(&key).cloned()
                    });
                    div()
                        .when(i > 0, |d| d.ml(px(-8.)))
                        .size(px(24.))
                        .rounded_full()
                        .border_2()
                        .border_color(color("--background-base-low"))
                        .bg(color("--background-brand"))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(match avatar_img {
                            Some(image) => img(image)
                                .size_full()
                                .rounded_full()
                                .object_fit(ObjectFit::Cover)
                                .into_any_element(),
                            None => text(10., 12., 700., "--white")
                                .child(initial)
                                .into_any_element(),
                        })
                }),
        );
        let tipped = self.with_tip(
            id,
            super::super::tooltip::Tip::text(
                dc_intl::t("OnWY3/"),
                super::super::tooltip::Side::Top,
            ),
            pile,
            cx,
        );
        Some(
            div()
                .absolute()
                .top(px(top_inset))
                .right(px(right_inset))
                .child(tipped)
                .into_any_element(),
        )
    }

    /// The hover buttons (`tb` and `tv` of module 987421): what the card offers to do, and the gift button.
    fn shop_card_actions(
        &mut self,
        product: &Product,
        action_sku: &str,
        ownership: data::Ownership,
        checkout: &data::CheckoutPrices,
        orbs_shop: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use data::CardButton;
        let sku = action_sku.to_owned();
        let can_use_now = !data::is_fractional_nitro(&sku)
            && sku != data::ORB_BADGE
            && !data::use_now_writes(product).is_empty();
        let button =
            product.card_button(self.shop_has_nitro(), ownership, can_use_now, checkout);
        let face = match &button {
            CardButton::ClaimWithOrbs(amount) => {
                orbs_redeem_row(*amount, 16., 20., 500., 18., "--white").into_any_element()
            }
            button => text(16., 20., 500., "--white")
                .truncate()
                .child(button.label())
                .into_any_element(),
        };
        let buy = {
            let sku = sku.clone();
            let use_product = product.clone();
            div()
                .id(SharedString::from(format!("shop-card-buy-{sku}")))
                .h(px(40.))
                .flex_1()
                .min_w(px(0.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .bg(color("--background-brand"))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|button| button.bg(color("--brand-560")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    match &button {
                        CardButton::UseNow => this.shop_collected_act(
                            data::CollectedAction::UseNow,
                            &use_product,
                            cx,
                        ),
                        CardButton::EditProfile => this.open_profile_editor(cx),
                        CardButton::UnlockWithNitro => this.open_purchase(false, cx),
                        CardButton::ClaimWithOrbs(_) => this.shop_buy_with_orbs(&sku, cx),
                        CardButton::Details | CardButton::PaymentOptions => {
                            this.shop_open_product(&sku, cx)
                        }
                        CardButton::AddToCollection | CardButton::Buy(_) => {
                            this.shop_buy(&sku, false, cx)
                        }
                    }
                }))
                .child(face)
                .into_any_element()
        };
        let mut out = vec![buy];
        // Module 347722: no gift of what is free, comes with Nitro or costs Orbs.
        let giftable = product.premium_type.is_none()
            && !product.is_free()
            && !product.orbs_exclusive()
            && !orbs_shop;
        if giftable {
            let sku = sku.clone();
            let tip = format!("shop-card-gift-tip-{sku}");
            let button = div()
                .id(SharedString::from(format!("shop-card-gift-{sku}")))
                .aria_label(gift_button_label(&product.name))
                .size(px(40.))
                .flex_none()
                .rounded(px(crate::ui::theme_radius(8.)))
                .bg(color("--background-brand"))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|button| button.bg(color("--brand-560")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.shop_buy(&sku, true, cx);
                }))
                .child(icon("shop_gift", 20., "--white"));
            // Module 878112: "Send a gift" over the button.
            out.push(
                self.with_tip(
                    tip,
                    crate::ui::tooltip::Tip::text(
                        dc_intl::t("JCFN/y"),
                        crate::ui::tooltip::Side::Top,
                    ),
                    button,
                    cx,
                )
                .into_any_element(),
            );
        }
        out
    }
}

/// App Storefront / Shop subscription button state (module 376374 `wF`: `6cfuDj`, `Xp5WTn`,
/// `i4T8vz`, `uuzaAK`, `k1ew5N`, `Hs3Y+I`, `DLAKbi`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(in crate::ui) enum SubscriptionPlanButtonState {
    Available,
    Loading,
    UpcomingPlan,
    Subscribed,
    Unavailable,
}

impl SubscriptionPlanButtonState {
    pub(in crate::ui) fn label(self, rate: Option<&str>) -> String {
        match self {
            Self::Available | Self::Loading => match rate {
                Some(r) => dc_intl::format(
                    "i4T8vz",
                    &[("rate", dc_intl::Arg::Str(std::borrow::Cow::Borrowed(r)))],
                ),
                None => dc_intl::t("uuzaAK").to_owned(),
            },
            Self::UpcomingPlan => dc_intl::format(
                "k1ew5N",
                &[(
                    "rate",
                    dc_intl::Arg::Str(std::borrow::Cow::Borrowed(rate.unwrap_or(""))),
                )],
            ),
            Self::Subscribed => dc_intl::format(
                "Hs3Y+I",
                &[(
                    "rate",
                    dc_intl::Arg::Str(std::borrow::Cow::Borrowed(rate.unwrap_or(""))),
                )],
            ),
            Self::Unavailable => dc_intl::t("DLAKbi").to_owned(),
        }
    }

    pub(in crate::ui) fn disabled(self) -> bool {
        matches!(
            self,
            Self::UpcomingPlan | Self::Subscribed | Self::Unavailable
        )
    }
}

/// One-time durable/consumable purchase button label (module 376374 `$P`: `6cfuDj` / `Xp5WTn`).
pub(in crate::ui) fn one_time_purchase_label(owns_durable: bool, price: Option<&str>) -> String {
    if owns_durable {
        dc_intl::t("6cfuDj").to_owned()
    } else if let Some(p) = price {
        dc_intl::format(
            "Xp5WTn",
            &[("price", dc_intl::Arg::Str(std::borrow::Cow::Borrowed(p)))],
        )
    } else {
        dc_intl::t("boqtTA").to_owned()
    }
}

/// Social Layer / Game Shop embedded product details card (module 50777: `GiVd2Q`, `RWouSQ`,
/// `JC15qj`, `Xp5WTn`, `boqtTA`, `IqlPbQ`, `KLBTgF`, `V91tvy`, `JCFN/y`).
#[derive(Clone, Debug)]
pub(crate) struct ShopProductEmbedPreview {
    pub title: String,
    pub price: Option<String>,
    pub orb_price: Option<u64>,
    pub bonus_orbs: Option<u64>,
    pub available: bool,
    pub eligible: bool,
    pub sub_state: Option<(SubscriptionPlanButtonState, String)>,
}

/// Accessible label for the Shop Wishlist button (`7kFjeK`, module 301198).
#[allow(dead_code)]
pub(super) fn wishlist_button_aria_label(product_name: &str) -> String {
    dc_intl::format("7kFjeK", &[("productName", product_name.into())])
}

impl Root {
    /// Shared Shop Wishlist button (module 301198 + hook 124557: `7kFjeK`, `47Rhc3`/`PXjA0b`
    /// first-time NUX tooltip, `50TX9k` disabled, `yr9TTf` Remove, `8DkMEQ` Add; stays visible
    /// on cards when wishlisted and stops propagation so clicking never triggers card open).
    ///
    /// Perf: on grid cards, only attaches the `with_tip` canvas anchor probe when the card is
    /// actively hovered (`attach_tip`), keeping shop scroll frames free of per-card probe overhead.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn shop_item_wishlist_button(
        &self,
        id: SharedString,
        sku: String,
        wished: bool,
        disabled: bool,
        card_hover_group: Option<SharedString>,
        attach_tip: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_card = card_hover_group.is_some();
        let modal_btn_bg = gpui::Rgba {
            a: 0.72,
            ..color("--background-base-lowest")
        };
        let modal_btn_hover = gpui::Rgba {
            a: 0.88,
            ..color("--background-base-lowest")
        };
        let heart_t = if is_card && !wished {
            crate::ui::motion::value(
                crate::ui::motion::key(&("shop-card-heart", &sku)),
                if attach_tip { 1. } else { 0. },
                crate::ui::motion::Css::new(200., crate::ui::motion::Ease::Ease),
            )
            .clamp(0., 1.)
        } else {
            1.
        };
        if is_card && !wished && !attach_tip && heart_t <= 0.01 {
            return div().into_any_element();
        }
        let mut btn = div()
            .id(id)
            .size(px(if is_card { 40. } else { 32. }))
            .rounded(px(crate::ui::theme_radius(8.)))
            .flex()
            .items_center()
            .justify_center()
            .when(is_card, |b| {
                b.backdrop_blur(px(10.))
                    .bg(color("--control-overlay-secondary-background-default"))
                    .hover(|h| h.bg(color("--control-overlay-secondary-background-hover")))
                    .border_1()
                    .border_color(color("--border-muted"))
            })
            .when(!is_card, |b| {
                b.bg(modal_btn_bg)
                    .hover(|h| h.bg(modal_btn_hover))
                    .border_1()
                    .border_color(color("--border-muted"))
            })
            .when(disabled, |b| b.opacity(0.5))
            .when(!disabled, |b| {
                let wished_sku = sku.clone();
                b.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.shop_toggle_wishlist(&wished_sku, cx);
                    }))
            })
            .child(icon(
                if is_card {
                    "shop_heart_card"
                } else {
                    "shop_heart_16"
                },
                if is_card { 20. } else { 16. },
                if wished {
                    "--text-feedback-critical"
                } else if is_card {
                    "--white"
                } else {
                    "--text-strong"
                },
            ));
        if is_card {
            // Module 301198: stay visible when wishlisted; smoothly fade in on hover when un-wishlisted.
            if !wished {
                btn = btn.opacity(heart_t);
            }
            if !attach_tip {
                return btn
                    .absolute()
                    .top(px(12.))
                    .right(px(12.))
                    .into_any_element();
            }
            let tip = self.wishlist_button_tip(wished, disabled);
            return div()
                .absolute()
                .top(px(12.))
                .right(px(12.))
                .child(self.with_tip(format!("wish-tip-{sku}"), tip, btn, cx))
                .into_any_element();
        }
        let tip = self.wishlist_button_tip(wished, disabled);
        self.with_tip(format!("wish-modal-tip-{sku}"), tip, btn, cx)
            .into_any_element()
    }

    fn wishlist_button_tip(&self, wished: bool, disabled: bool) -> super::super::tooltip::Tip {
        let first_time = self.shop.wishlist.is_empty() && !wished;
        let tip_body = if first_time && !disabled {
            super::super::tooltip::Body::Rich(
                dc_intl::t("47Rhc3").into(),
                dc_intl::t("PXjA0b").into(),
            )
        } else if disabled {
            super::super::tooltip::Body::Text(dc_intl::t("50TX9k").into())
        } else if wished {
            super::super::tooltip::Body::Text(dc_intl::t("yr9TTf").into())
        } else {
            super::super::tooltip::Body::Text(dc_intl::t("8DkMEQ").into())
        };
        super::super::tooltip::Tip::body(tip_body, super::super::tooltip::Side::Top)
    }

    /// Renders the Social Layer Storefront product embed preview card (modules 50777 + 376374).
    pub(in crate::ui) fn shop_product_embed_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let card = self.shop_product_embed_preview.as_ref()?;
        let embed_orbs = (card.sub_state.is_none())
            .then_some(card.orb_price)
            .flatten()
            .map(|orbs| {
                orbs_redeem_row(orbs as i64, 13., 16., 600., 14., "--white").into_any_element()
            });
        let buy_label = if let Some((st, ref rate)) = card.sub_state {
            st.label(Some(rate))
        } else if card.orb_price.is_some() {
            String::new()
        } else {
            one_time_purchase_label(!card.eligible, card.price.as_deref())
        };
        let buy_disabled =
            card.sub_state.as_ref().is_some_and(|(st, _)| st.disabled()) || !card.eligible;
        let bonus_badge = card.bonus_orbs.map(|n| {
            dc_intl::format_runs("GiVd2Q", &[("orbCount", dc_intl::Arg::Num(n as f64))])
                .into_iter()
                .filter(|(_, h)| h.as_deref() != Some("orbIconHook"))
                .map(|(s, _)| s)
                .collect::<String>()
        });

        Some(
            gpui::deferred(
                div()
                    .id("shop-product-embed-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.shop_product_embed_preview = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("shop-product-embed-card")
                            .w(px(440.))
                            .p(px(16.))
                            .rounded(px(crate::ui::theme_radius(12.)))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-high"))
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(64.))
                                            .rounded(px(crate::ui::theme_radius(10.)))
                                            .bg(color("--brand-500"))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon("bot_game_controller", 30., "--white")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(color("--text-muted"))
                                                    .child(dc_intl::t("V91tvy")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(16.))
                                                    .font_weight(FontWeight(700.))
                                                    .text_color(color("--text-strong"))
                                                    .truncate()
                                                    .child(card.title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(if !card.available {
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(FontWeight(600.))
                                                            .text_color(color("--text-muted"))
                                                            .child(dc_intl::t("RWouSQ"))
                                                    } else {
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(FontWeight(700.))
                                                            .text_color(color("--text-strong"))
                                                            .child(
                                                                card.price
                                                                    .clone()
                                                                    .unwrap_or_default(),
                                                            )
                                                    })
                                                    .children(bonus_badge.map(|b| {
                                                        div()
                                                            .px(px(6.))
                                                            .py(px(2.))
                                                            .rounded(px(crate::ui::theme_radius(
                                                                4.,
                                                            )))
                                                            .bg(gpui::rgba(0x5865f233))
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.))
                                                            .text_size(px(11.))
                                                            .font_weight(FontWeight(600.))
                                                            .text_color(color("--text-strong"))
                                                            .child(icon(
                                                                "shop_orb_18",
                                                                12.,
                                                                "--white",
                                                            ))
                                                            .child(b)
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        self.with_tip(
                                            "shop-embed-details-tip",
                                            crate::ui::tooltip::Tip::text(
                                                if card.eligible {
                                                    dc_intl::t("KLBTgF")
                                                } else {
                                                    dc_intl::t("IqlPbQ")
                                                },
                                                crate::ui::tooltip::Side::Top,
                                            ),
                                            div()
                                                .id("shop-embed-view-details")
                                                .flex_1()
                                                .min_w_0()
                                                .h(px(36.))
                                                .rounded(px(crate::ui::theme_radius(8.)))
                                                .bg(color("--control-secondary-background-default"))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--text-strong"))
                                                .child(div().min_w_0().truncate().child(dc_intl::t("KLBTgF")))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.shop_product_embed_preview = None;
                                                    cx.notify();
                                                })),
                                            cx,
                                        )
                                        .min_w_0(),
                                    )
                                    .when(card.available, |row| {
                                        row.child(
                                            div()
                                                .id("shop-embed-buy")
                                                .flex_1()
                                                .min_w_0()
                                                .h(px(36.))
                                                .rounded(px(crate::ui::theme_radius(8.)))
                                                .bg(color("--control-primary-background-default"))
                                                .when(buy_disabled, |b| b.opacity(0.5))
                                                .when(!buy_disabled, |b| b.cursor_pointer())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(5.))
                                                .text_size(px(13.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--control-primary-text-default"))
                                                .child(embed_orbs.unwrap_or_else(|| {
                                                    gpui::IntoElement::into_any_element(buy_label)
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("shop-embed-gift")
                                                .aria_label(dc_intl::t("JCFN/y"))
                                                .size(px(36.))
                                                .flex_none()
                                                .rounded(px(crate::ui::theme_radius(8.)))
                                                .bg(color("--control-primary-background-default"))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(icon("shop_gift", 18., "--control-primary-text-default")),
                                        )
                                    }),
                            ),
                    ),
            )
            .with_priority(96)
            .stacked()
            .into_any_element(),
        )
    }

    /// Capture harness: `shop-embed [buy|orbs|sub-current|unavailable|close]` (modules 50777 + 376374).
    #[cfg(feature = "capture")]
    pub(crate) fn script_shop_embed(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        match arg.trim() {
            "close" => {
                self.shop_product_embed_preview = None;
                cx.notify();
                "shop-embed: closed".to_owned()
            }
            "orbs" => {
                self.shop_product_embed_preview = Some(ShopProductEmbedPreview {
                    title: "Starfall Cosmetic Bundle".to_owned(),
                    price: None,
                    orb_price: Some(1200),
                    bonus_orbs: None,
                    available: true,
                    eligible: true,
                    sub_state: None,
                });
                cx.notify();
                "shop-embed: orbs".to_owned()
            }
            "sub-current" => {
                self.shop_product_embed_preview = Some(ShopProductEmbedPreview {
                    title: "Creator Pro Tier".to_owned(),
                    price: Some("$4.99/month".to_owned()),
                    orb_price: None,
                    bonus_orbs: None,
                    available: true,
                    eligible: true,
                    sub_state: Some((
                        SubscriptionPlanButtonState::Subscribed,
                        "$4.99/month".to_owned(),
                    )),
                });
                cx.notify();
                "shop-embed: sub-current".to_owned()
            }
            "unavailable" => {
                self.shop_product_embed_preview = Some(ShopProductEmbedPreview {
                    title: "Limited Founder Pack".to_owned(),
                    price: None,
                    orb_price: None,
                    bonus_orbs: None,
                    available: false,
                    eligible: false,
                    sub_state: None,
                });
                cx.notify();
                "shop-embed: unavailable".to_owned()
            }
            _ => {
                self.shop_product_embed_preview = Some(ShopProductEmbedPreview {
                    title: "Starfall Starter Skin".to_owned(),
                    price: Some("$9.99".to_owned()),
                    orb_price: None,
                    bonus_orbs: Some(250),
                    available: true,
                    eligible: true,
                    sub_state: None,
                });
                cx.notify();
                "shop-embed: buy".to_owned()
            }
        }
    }
}

/// The gift button's accessible name (module 878112, `5UYoSr`): "Send a gift, {product}".
pub(in crate::ui) fn gift_button_label(product: &str) -> String {
    dc_intl::t!(
        "5UYoSr",
        ctaLabel = dc_intl::t("JCFN/y"),
        productLabel = product
    )
    .to_string()
}

/// `footerGradient_UGbKo5` (dark theme): 146 tall from `--background-base-lowest` at the foot, 80% at 30%, clear at
/// the top; 100 tall and in eight steps under a static bundle (`staticBundleFooterGradient_UGbKo5`).
fn footer_gradient(static_bundle: bool) -> AnyElement {
    let base = color("--background-base-lowest");
    let at = |alpha: f32| gpui::Rgba { a: alpha, ..base };
    // Stops from the foot up: (share of the height, opacity).
    let stops: &[(f32, f32)] = if static_bundle {
        &[
            (0., 0.92),
            (0.15, 0.9),
            (0.3, 0.85),
            (0.42, 0.72),
            (0.5, 0.58),
            (0.58, 0.38),
            (0.66, 0.15),
            (0.74, 0.),
            (1., 0.),
        ]
    } else {
        &[(0., 1.), (0.3, 0.8), (1., 0.)]
    };
    let height = if static_bundle { 100. } else { 146. };
    let mut gradient = div().absolute().left_0().right_0().bottom_0().h(px(height));
    for pair in stops.windows(2) {
        let ((low_at, low), (high_at, high)) = (pair[0], pair[1]);
        gradient = gradient.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(height * low_at))
                .h(px(height * (high_at - low_at)))
                .when(low_at == 0., |foot| {
                    foot.rounded_b(px(crate::ui::theme_radius(CARD_CORNER)))
                })
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(at(high), 0.),
                    linear_color_stop(at(low), 1.),
                )),
        );
    }
    gradient.into_any_element()
}

/// The `inverted` badge (`badge_4guu7-`, module 844477): capitals of `text-xs/semibold` in a round pill, 8px at the
/// sides, its picture 4px before them.
pub(super) fn badge(label: &str, glyph: Option<&'static str>) -> AnyElement {
    div()
        .parity("shop-badge")
        .h(px(16.))
        .px(px(8.))
        .rounded_full()
        .bg(color("--badge-inverted-background"))
        .flex()
        .items_center()
        .gap(px(4.))
        .children(glyph.map(|glyph| icon(glyph, 12., "--badge-inverted-text")))
        .child(
            text(12., 16., 600., "--badge-inverted-text")
                .whitespace_nowrap()
                .child(dc_intl::uppercase(label)),
        )
        .into_any_element()
}

/// The "ORBS EXCLUSIVE" badge at a card's top left.
pub(super) fn orbs_badge() -> AnyElement {
    div()
        .absolute()
        .top(px(12.))
        .left(px(12.))
        .child(badge(dc_intl::t("0TmQRG"), Some("shop_orb_12")))
        .into_any_element()
}

/// Where a frame's preview stands in a card `width` wide inside its borders: left, top, width and height.
fn frame_box(width: f32) -> (f32, f32, f32, f32) {
    let frame = (CARD_INNER * 2. / 3.).min(width);
    ((width - frame) / 2., 12., frame, CARD_INNER - 24.)
}

fn skeleton_bar(width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .h(px(8.))
        .rounded(px(crate::ui::theme_radius(4.)))
        .bg(color("--background-mod-strong"))
}

/// A placeholder member row of the nameplate preview (module 130147, `nameplatePlaceholderUserRow_NPXZOq`): 42px tall
/// with 8px side padding, a 32px avatar disc with an online dot in `--border-subtle`, and a 14px bar (radius 8, 12px
/// after the avatar) growing up to `width`; both in `--background-mod-subtle`, the row at `opacity`.
fn nameplate_placeholder_row(width: f32, opacity: f32) -> gpui::Div {
    div()
        .flex_none()
        .h(px(42.))
        .px(px(8.))
        .flex()
        .items_center()
        .opacity(opacity)
        .child(
            div()
                .relative()
                .flex_none()
                .size(px(32.))
                .child(
                    div()
                        .size_full()
                        .rounded_full()
                        .bg(color("--background-mod-subtle")),
                )
                .child(
                    div()
                        .absolute()
                        .right(px(-1.))
                        .bottom(px(-1.))
                        .size(px(10.))
                        .rounded_full()
                        .bg(color("--border-subtle")),
                ),
        )
        .child(
            div()
                .flex_grow(1.)
                .max_w(px(width))
                .h(px(14.))
                .ml(px(12.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .bg(color("--background-mod-subtle")),
        )
}

/// Horizontal palette backdrop gradient for nameplate preview rows (module 351952).
pub(super) fn nameplate_palette_gradient(
    palette: &str,
    light: bool,
    hovered: bool,
) -> Option<gpui::Background> {
    if palette.is_empty() {
        return None;
    }
    let rgb = dc_state::collectibles::Nameplate {
        sku_id: 0,
        label: String::new(),
        palette: palette.to_owned(),
    }
    .background(light)?;
    let with_alpha = |alpha: f32| gpui::Rgba {
        r: ((rgb >> 16) & 0xff) as f32 / 255.,
        g: ((rgb >> 8) & 0xff) as f32 / 255.,
        b: (rgb & 0xff) as f32 / 255.,
        a: alpha,
    };
    let start = if light { 0.14 } else { 0.10 };
    let end = if hovered {
        if light { 0.36 } else { 0.42 }
    } else if light {
        0.26
    } else {
        0.30
    };
    Some(linear_gradient(
        90.,
        linear_color_stop(with_alpha(start), 0.),
        linear_color_stop(with_alpha(end), 1.),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_frame_card_is_a_small_profile_and_the_rest_fill_the_card() {
        // A 278px column: 274px inside the borders, the frame's preview two thirds of the height wide in the middle.
        let (left, top, width, height) = super::frame_box(274.);
        assert!((width - 161.33).abs() < 0.01);
        assert!((left - 56.33).abs() < 0.01);
        assert_eq!((top, height), (12., 218.));
        assert_eq!(super::frame_box(100.).2, 100.);
    }

    /// Module 878112: the gift button is named by its call to action and the product.
    #[test]
    fn the_gift_button_names_the_product() {
        assert_eq!(
            super::gift_button_label("Burnice White"),
            "Send a gift, Burnice White"
        );
    }

    #[test]
    fn product_variants_784054_parse_and_swatch_rgb() {
        let json = serde_json::json!({
            "sku_id": "100",
            "store_listing_id": "200",
            "name": "Galaxy Hoodie",
            "type": 0,
            "variants": [
                {"sku_id": "100", "store_listing_id": "200", "variant_label": "Nebula Pink", "variant_value": "#ff6b9d", "purchased": true},
                {"sku_id": "101", "store_listing_id": "201", "variant_label": "Starlight Blue", "variant_value": "5865f2", "purchased": false}
            ]
        });
        let p = super::data::parse_product(&json).expect("product");
        assert_eq!(p.store_listing_id, "200");
        assert_eq!(p.variants.len(), 2);
        assert!(p.variants[0].purchased);
        assert_eq!(
            super::data::parse_swatch_rgb(&p.variants[0].variant_value),
            0xff6b9d
        );
        assert_eq!(
            super::data::parse_swatch_rgb(&p.variants[1].variant_value),
            0x5865f2
        );
        assert_eq!(super::data::parse_swatch_rgb("invalid"), 0x5865f2);
        assert_eq!(dc_intl::t("6cfuDj"), "Acquired");
        assert_eq!(dc_intl::t("+0zcgs"), "See more variants");
    }

    #[test]
    fn orbs_redeem_runs_replaces_orb_icon_hook() {
        let runs = super::orbs_redeem_runs("JC15qj", 4100);
        assert!(
            runs.contains(&super::OrbsRedeemRun::Icon),
            "expected orb icon run, got {runs:?}"
        );
        assert!(
            runs.iter()
                .any(|r| matches!(r, super::OrbsRedeemRun::Text(s) if s == "4100")),
            "expected 4100 amount run, got {runs:?}"
        );
        for r in &runs {
            if let super::OrbsRedeemRun::Text(s) = r {
                assert!(
                    !s.contains("orbIcon"),
                    "raw orbIconHook leaked into text run: {runs:?}"
                );
            }
        }
    }
}

/// `DT/PwH` of modules 395744 and 665411 (`role: img`): the frame preview's accessible name.
pub(in crate::ui) fn frame_preview_label(label: &str) -> String {
    dc_intl::format("DT/PwH", &[("a11y_text", label.into())])
}

/// `Do2lxE` of module 929283: the avatar decoration preview's accessible name.
pub(in crate::ui) fn decoration_preview_label(label: &str) -> String {
    dc_intl::format("Do2lxE", &[("a11y_text", label.into())])
}

/// Module 872200's `role: img` name: "Nameplate Preview: {label}" for a nameplate, else "Preview of your Nameplate in
/// the member list".
pub(in crate::ui) fn nameplate_preview_label(label: Option<&str>) -> String {
    match label {
        Some(label) => dc_intl::format("YJig7C", &[("a11y_text", label.into())]),
        None => dc_intl::t("SZeUdR").to_owned(),
    }
}

#[cfg(test)]
mod frame_label_tests {
    #[test]
    fn the_frame_preview_is_named_after_its_label() {
        assert_eq!(
            super::frame_preview_label("Cozy Vines"),
            "Profile Frame Preview: Cozy Vines"
        );
        assert_eq!(
            super::decoration_preview_label("Cat Ears"),
            "Avatar Decoration Preview: Cat Ears"
        );
        assert_eq!(
            super::nameplate_preview_label(Some("Koi Pond")),
            "Nameplate Preview: Koi Pond"
        );
        assert_eq!(
            super::nameplate_preview_label(None),
            "Preview of your Nameplate in the member list"
        );
    }

    #[test]
    fn shop_bounds_visible_rejects_offscreen_and_empty_cards() {
        use gpui::{Bounds, point, px, size};
        let mask = Bounds::new(point(px(0.), px(100.)), size(px(800.), px(600.)));
        let inside = Bounds::new(point(px(20.), px(120.)), size(px(242.), px(242.)));
        let below = Bounds::new(point(px(20.), px(700.)), size(px(242.), px(242.)));
        let above = Bounds::new(point(px(20.), px(-200.)), size(px(242.), px(242.)));
        let right = Bounds::new(point(px(850.), px(150.)), size(px(242.), px(242.)));
        let collapsed = Bounds::new(point(px(20.), px(150.)), size(px(0.), px(242.)));
        assert!(super::shop_bounds_visible(inside, mask));
        assert!(!super::shop_bounds_visible(below, mask));
        assert!(!super::shop_bounds_visible(above, mask));
        assert!(!super::shop_bounds_visible(right, mask));
        assert!(!super::shop_bounds_visible(collapsed, mask));
    }
}
