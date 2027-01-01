//! The profile styles panel (`panel_BfN7RR`, 242 wide): the header with the profile select, the groups of tiles
//! (`group_Z5MObs`, `tile_HhFoZE`) that open the pickers, and the locked Nitro block with "Preview Nitro". In the
//! Nitro preview the same panel holds the try-it-out groups (module 927071 and the `premiumTryItOut` components).

use super::{Kind, Mode, Open, label, picker, servers, styles, text};
use crate::parity::Parity;
use crate::ui::settings::client_theme::solid;
use crate::ui::{Root, color, icon, name_styles};
use dc_state::User;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, SharedString, Window, div, img,
    linear_color_stop, linear_gradient, prelude::*, px, rgba, svg,
};

/// Module 930349 (`ProfileCustomizationTile` `Y`/`A`): tile state flags (`disabled`, `hasError`, `showOverlayOnHover`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) struct TileState {
    pub disabled: bool,
    pub has_error: bool,
    pub show_overlay_on_hover: bool,
}

/// Module 930349 (`kzUdSh`): `"Currently set to: {value}"` screen-reader label for a customization tile.
#[allow(dead_code)]
pub(super) fn customization_tile_a11y_label(current_value: &str) -> String {
    dc_intl::format("kzUdSh", &[("value", current_value.into())])
}

/// `tile_HhFoZE` (module 930349): a 12% grey rounded tile with inset 1px `--border-muted` ring.
pub(super) fn tile(id: impl Into<SharedString>, width: f32, height: f32) -> gpui::Stateful<Div> {
    customization_tile(id, width, height, None, TileState::default())
}

/// Module 930349 (`ProfileCustomizationTile` `A`): interactive customization tile supporting
/// `square` (100x100), `bar` (208x42), `full-height-bar` (208x100), error ring (`--input-border-error-default`),
/// disabled opacity (`0.5`), `kzUdSh` accessible label, and optional `--opacity-black-40` hover scrim.
pub(super) fn customization_tile(
    id: impl Into<SharedString>,
    width: f32,
    height: f32,
    current_value: Option<&str>,
    state: TileState,
) -> gpui::Stateful<Div> {
    let mut el = div()
        .id(id.into())
        .relative()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .rounded(px(crate::ui::theme_radius(8.)))
        .overflow_hidden()
        .border_1()
        .border_color(if state.has_error {
            color("--input-border-error-default")
        } else {
            color("--border-muted")
        })
        .bg(if state.has_error {
            color("--input-background-error-default")
        } else {
            color("--background-mod-subtle")
        })
        .when(state.disabled, |d| d.opacity(0.5))
        .when(!state.disabled, |d| {
            d.cursor_pointer()
                .hover(|style| style.bg(color("--background-mod-normal")))
        });
    if let Some(val) = current_value.filter(|s| !s.is_empty()) {
        el = el.aria_label(SharedString::from(customization_tile_a11y_label(val)));
    }
    if state.show_overlay_on_hover && !state.disabled {
        el = el.child(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x00000000))
                .hover(|s| s.bg(color("--opacity-black-40"))),
        );
    }
    el
}

/// `overlayIcon_HhFoZE`: the white 24px plus that marks an empty tile.
pub(super) fn plus_badge() -> Div {
    // `overlayIcon_HhFoZE`: a white disc with the plus cut out of it.
    div().size(px(24.)).child(
        svg()
            .path("icons/plus_overlay.svg")
            .size(px(24.))
            .text_color(rgba(0xffffffff)),
    )
}

/// The "new" badge (`TextBadge` type new, primary) in `newBadgeHost_cuaHiV`.
fn new_pill() -> Div {
    div()
        .flex_none()
        .h(px(16.))
        .px(px(8.))
        .ml(px(4.))
        .rounded(px(crate::ui::theme_radius(8.)))
        .bg(color("--brand-500"))
        .flex()
        .items_center()
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight(600.))
        .text_color(color("--white"))
        .child(dc_intl::tr("NEW"))
}

/// `ii` and `il` of module 927071: the skeleton profile behind an equipped effect or frame, on dark and light themes.
const SKELETON_PROFILE: &str = "https://cdn.discordapp.com/assets/content/6ccc97f30d0e11f23e116bb2534831ca573533a9dd726f5859ae527e82cdf37a.png";
const SKELETON_PROFILE_LIGHT: &str = "https://cdn.discordapp.com/assets/content/82b9aaf680c9ca85c8e9cdb51056df7d33d865e18e645393934b76c03b944611.png";

const EFFECT_TILE: &str = "profile-editor-tile-effect";

/// A 60px wide preview card with the skeleton at its top (`object-position: top`).
fn skeleton_card(skeleton: Option<std::sync::Arc<gpui::Image>>, height: f32) -> Div {
    div()
        .absolute()
        .left(px(20.))
        .w(px(60.))
        .h(px(height))
        .rounded(px(crate::ui::theme_radius(4.)))
        .bg(solid("--background-base-low"))
        .overflow_hidden()
        .children(skeleton.map(|image| {
            img(image)
                .w(px(60.))
                .rounded_t(px(crate::ui::theme_radius(4.)))
        }))
}

fn group(title: &'static str) -> Div {
    div().flex().flex_col().gap(px(8.)).child(label(title))
}

#[derive(Clone, Copy)]
enum EditableTile {
    Avatar,
    Decoration,
    Theme,
    Banner,
}

/// Module 999618 `L`: the decoration tile draws the user's real avatar only on hover/focus when
/// this profile carries its own decoration; unhovered or inheriting from main uses the placeholder.
pub(super) fn decoration_tile_shows_user_avatar(
    has_decoration: bool,
    is_fallback: bool,
    hovered: bool,
) -> bool {
    has_decoration && !is_fallback && hovered
}

/// Module 927071 `iv` + module 317097 `bJ` + module 498596 `Tr.NonText` (3.0): true when a theme swatch has low
/// contrast against its white 2px border (`isLowContrast_Z2TFt5`).
pub(super) fn swatch_low_contrast(rgb: u32) -> bool {
    let channel = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f32 / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
    (1.0 + 0.05) / (lum + 0.05) < 3.0
}

impl Root {
    /// Module 927071 `iC` + 684732 `ih.l`: server profile Reset Theme button when this server has
    /// its own saved or pending theme colours.
    pub(super) fn profile_editor_theme_affordance(&self) -> Option<bool> {
        let open = self.profile_editor.as_ref()?;
        if open.mode != Mode::Main
            || open.saving.is_some()
            || !self.profile_editor_premium()
            || open.guild.is_none()
            || !open.has_own_theme_colors()
        {
            return None;
        }
        Some(true)
    }

    pub(super) fn profile_editor_drop_theme(&mut self, cx: &mut Context<Self>) {
        if self.profile_editor_theme_affordance().is_none() {
            return;
        }
        if let Some(open) = self.profile_editor.as_mut() {
            open.pending.theme_colors = open.saved.theme_colors.map(|_| None);
            if open
                .color_picker
                .as_ref()
                .is_some_and(|state| matches!(state.target, super::colour::Target::Theme(_)))
            {
                open.color_picker = None;
            }
        }
        cx.notify();
    }

    // The square image/theme controls share module 930349's overlay.
    // A removal appears on hover. A reset to the main profile stays visible.
    fn profile_tile_button(
        &self,
        target: EditableTile,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let (id, button, group, reset, restore, remove) = match target {
            EditableTile::Avatar => (
                "profile-editor-avatar-delete",
                "profile-editor-avatar-delete-button",
                "profile-editor-tile-avatar-group",
                self.profile_editor_avatar_affordance()?,
                "Y0mxy1",
                "twB3fz",
            ),
            EditableTile::Decoration => (
                "profile-editor-decoration-delete",
                "profile-editor-decoration-delete-button",
                "profile-editor-tile-decoration-group",
                self.profile_editor_decoration_affordance()?,
                "pJsnPf",
                "2U4Bga",
            ),
            EditableTile::Theme => (
                "profile-editor-theme-delete",
                "profile-editor-theme-delete-button",
                "profile-editor-tile-theme-group",
                self.profile_editor_theme_affordance()?,
                "L+GmoR",
                "L+GmoR",
            ),
            EditableTile::Banner => (
                "profile-editor-banner-delete",
                "profile-editor-banner-delete-button",
                "profile-editor-tile-banner-group",
                self.profile_editor_banner_affordance()?,
                "jHlJNS",
                "tT9n7D",
            ),
        };
        let (glyph, tip, label) = if reset {
            ("clips_retry", dc_intl::t("wgIPss"), dc_intl::t(restore))
        } else {
            ("clips_trash", dc_intl::t("N86XcP"), dc_intl::t(remove))
        };
        // Not blocking the mouse: the tile under it stays hovered (`isInteracting` of module 999618), so the
        // decoration tile keeps the real avatar and the button stays shown. Its click stops at the button.
        let control = crate::ui::keyboard::ring_when_focused(div().id(button))
            .debug_selector(move || button.into())
            .focusable()
            .tab_index(0)
            .aria_label(label)
            .size(px(28.))
            .rounded(px(crate::ui::theme_radius(9999.)))
            .bg(color("--control-overlay-secondary-background-default"))
            .hover(|style| style.bg(color("--control-overlay-secondary-background-hover")))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(glyph, 16., "--control-overlay-secondary-text-default"))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                match target {
                    EditableTile::Avatar => this.profile_editor_drop_avatar(cx),
                    EditableTile::Decoration => this.profile_editor_drop_decoration(cx),
                    EditableTile::Theme => this.profile_editor_drop_theme(cx),
                    EditableTile::Banner => this.profile_editor_drop_banner(cx),
                }
            }));
        Some(
            self.with_tip(
                id,
                crate::ui::tooltip::Tip::text(tip, crate::ui::tooltip::Side::Top),
                control,
                cx,
            )
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .when(!reset, |button| {
                button
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.))
                    .in_focus(|style| style.opacity(1.))
            }),
        )
    }

    pub(super) fn profile_editor_panel(
        &mut self,
        user: &User,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(open) = self.profile_editor.as_ref() else {
            return div().into_any_element();
        };
        let mode = open.mode;
        let geometry = open.geometry;
        let body = match mode {
            Mode::Main => self.profile_editor_main_panel(user, window, cx),
            Mode::Nitro => self.profile_editor_nitro_panel(user, cx),
        };
        // `editingPanel_s3DB6Y`: the 240px inner panel between its borders (the start one from 1169px), padded under
        // the title bar below 785px. Explicit `.rounded_l(radius)` keeps the left outer corners curved in GPUI.
        let radius = if geometry.panel_over {
            0.
        } else {
            geometry.radius
        };
        let start_border = if geometry.panel_width > 241. { 1. } else { 0. };
        let edge_border = if geometry.tall && !geometry.panel_over {
            1.
        } else {
            0.
        };
        div()
            // Measured over the borders this element draws itself.
            .probe(
                "profile-editor-panel",
                [edge_border, 0., edge_border, start_border],
            )
            .w(px(geometry.panel_width))
            .h_full()
            .flex_none()
            .rounded_l(px(radius))
            .bg(solid("--background-surface-high"))
            .pt(px(geometry.system_bar))
            .relative()
            .when(geometry.panel_width > 241., |this| this.border_l_1())
            .when(geometry.tall && !geometry.panel_over, |this| {
                this.border_t_1().border_b_1()
            })
            .border_color(color("--border-normal"))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .border_r_1()
                    .border_color(color("--border-subtle"))
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .into_any_element()
    }

    /// `header_cuaHiV`: the profile select and the collapse button.
    fn profile_editor_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = match self.profile_editor.as_ref().and_then(|open| open.guild) {
            None => dc_intl::tr("Main Profile").to_owned(),
            Some(guild) => self
                .stores
                .guilds
                .iter()
                .find(|known| known.id == guild)
                .map(|known| known.name.clone())
                .unwrap_or_default(),
        };
        let guild = self.profile_editor.as_ref().and_then(|open| open.guild);
        let leading = guild.map(|id| {
            let image = self.images.get(&format!("guild:{id}")).cloned();
            let tile = div()
                .size(px(24.))
                .flex_none()
                .rounded(px(crate::ui::theme_radius(4.)))
                .overflow_hidden()
                .bg(color("--background-surface-highest"));
            match image {
                Some(image) => tile.child(img(image).size(px(24.)).rounded(px(crate::ui::theme_radius(4.)))),
                None => tile,
            }
        });
        div()
            .h(px(49.))
            .flex_none()
            .px(px(8.))
            .pt(px(4.))
            .flex()
            .items_start()
            .child(
                // `container_VrghH6`: `flex: 1; min-width: 0`.
                div().flex_1().min_w(px(0.)).flex().child(
                    div()
                        .id("profile-editor-select")
                        .relative()
                        .mt(px(4.))
                        .h(px(32.))
                        .pl(px(8.))
                        .pr(px(4.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(color("--background-mod-subtle")))
                        // `selectButton_VrghH6`: `max-width: 100%` inside the `flex: 1; min-width: 0` container, with
                        // the label clamped to one line (`lineClamp: 1`).
                        .max_w_full()
                        .min_w(px(80.))
                        .child(self.anchor_probe("profile-editor-select"))
                        .children(leading)
                        .child(div().flex_1().min_w(px(0.)).truncate().child(text(
                            name,
                            16.,
                            20.,
                            500.,
                            "--text-strong",
                        )))
                        .child(
                            div()
                                .flex_none()
                                .child(icon("chevron_down", 18., "--text-strong")),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.select_open = !open.select_open;
                            }
                            cx.notify();
                        })),
                ),
            )
            .child(
                div()
                    .id("profile-editor-collapse")
                    .size(px(32.))
                    .mt(px(4.))
                    .when(
                        self.profile_editor
                            .as_ref()
                            .is_some_and(|open| open.geometry.panel_over),
                        |this| this.mr(px(36.)),
                    )
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .hover(|style| style.bg(color("--background-mod-subtle")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.panel_collapsed = !open.panel_collapsed;
                            if open.panel_collapsed {
                                open.color_picker = None;
                            }
                        }
                        cx.notify();
                    }))
                    .child(icon("profile_editor_collapse", 16., "--icon-subtle")),
            )
            .into_any_element()
    }

    fn profile_editor_main_panel(
        &mut self,
        user: &User,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.profile_editor.as_ref().expect("editor is open");
        let open_guild = open.guild;
        let avatar_image = self.profile_editor_avatar_image(user);
        let custom_avatar = (open.avatar_image.is_some()
            || matches!(open.pending.avatar, Some(None)))
        .then(|| avatar_image.clone())
        .flatten();
        let banner = self.profile_editor_banner_color(open, user);
        let equipped = open.preview_equipped();
        let effect = equipped.profile_effect;
        let frame = equipped.profile_frame;
        let premium = self.profile_editor_premium();
        let guild_mode = open.guild.is_some();
        let theme_colors = self.profile_editor_theme_tile_colors(open, user);
        let banner_image = open
            .banner_image
            .clone()
            .or_else(|| self.profile_editor_saved_banner());

        let nameplate =
            tile("profile-editor-tile-nameplate", 208., 42.)
                .child(self.nameplate_preview(user, 208., true))
                .child(div().absolute().right(px(8.)).top(px(9.)).child(
                    if user.nameplate.is_some() {
                        div()
                    } else {
                        plus_badge()
                    },
                ))
                .on_click(
                    cx.listener(|this, _, _, cx| this.profile_editor_pick(Kind::Nameplate, cx)),
                );
        let plain_avatar = div().relative().size(px(72.)).rounded(px(crate::ui::theme_radius(9999.))).child(
            div()
                .size(px(72.))
                .rounded(px(crate::ui::theme_radius(9999.)))
                .overflow_hidden()
                .children(
                    avatar_image
                        .clone()
                        .map(|image| img(image).size(px(72.)).rounded(px(crate::ui::theme_radius(9999.)))),
                ),
        );
        let affordance = self.profile_tile_button(EditableTile::Avatar, cx);
        let avatar_tile = tile("profile-editor-tile-avatar", 100., 100.)
            .group("profile-editor-tile-avatar-group")
            .flex()
            .items_center()
            .justify_center()
            .child(plain_avatar)
            .children(affordance)
            .on_click(cx.listener(|this, _, _, cx| {
                this.profile_editor_pick_image(super::upload::Target::Avatar, cx);
            }));
        let deco_affordance = self.profile_tile_button(EditableTile::Decoration, cx);
        let deco_is_fallback = user.avatar_decoration.is_some() && deco_affordance.is_none();
        let deco_hovered = self.avatar_hovered("profile-editor-tile-decoration");
        let deco_a11y = if user.avatar_decoration.is_some() {
            dc_intl::t("HykynS")
        } else {
            dc_intl::t("3Xph0/")
        };
        let placeholder_avatar = || {
            div()
                .relative()
                .size(px(72.))
                .rounded(px(crate::ui::theme_radius(9999.)))
                .bg(rgba(0x46494fff))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path("icons/sb_discord.svg")
                        .size(px(44.))
                        .text_color(rgba(0x6f7073ff)),
                )
        };
        let decoration_tile = tile("profile-editor-tile-decoration", 100., 100.)
            .group("profile-editor-tile-decoration-group")
            .aria_label(deco_a11y)
            .on_hover(self.avatar_hover("profile-editor-tile-decoration".to_owned(), cx))
            .flex()
            .items_center()
            .justify_center()
            .child(
                if decoration_tile_shows_user_avatar(
                    user.avatar_decoration.is_some(),
                    deco_is_fallback,
                    deco_hovered,
                ) {
                    self.decorated_avatar_custom(
                        user,
                        crate::ui::member_avatars::AvatarOptions {
                            guild: open_guild,
                            status: crate::ui::member_avatars::HIDDEN_STATUS,
                            size: crate::ui::member_avatars::Size::PanelTile,
                            probe: false,
                            hovered: deco_hovered,
                            only_animate_decoration_on_hover: true,
                            typing: false,
                            avatar_override: custom_avatar,
                            decoration_override: Some(user.avatar_decoration.as_deref()),
                            speaking_ring: None,
                            tile_scope: "pedit-panel",
                        },
                        cx,
                    )
                    .into_any_element()
                } else if let Some(decoration) = user.avatar_decoration.as_deref() {
                    // Module 999618 `L`: unhovered or main-profile fallback draws the decoration
                    // around the placeholder Clyde avatar (`avatarPlaceholderSrc`).
                    let tile_key = format!("pedit-panel-deco-{}", decoration.sku_id);
                    placeholder_avatar()
                        .children(self.panel_tile_decoration_overlay(
                            decoration,
                            deco_hovered,
                            tile_key,
                            cx,
                        ))
                        .into_any_element()
                } else {
                    // `emptyPreview_-9W-th`: the avatar dimmed to gray inside a dotted ring 8px outside it.
                    placeholder_avatar()
                        .child(
                            div()
                                .absolute()
                                .top(px(-8.))
                                .left(px(-8.))
                                .size(px(88.))
                                .rounded(px(crate::ui::theme_radius(9999.)))
                                .border_2()
                                .border_dashed()
                                .border_color(rgba(0x97979f33)),
                        )
                        .into_any_element()
                },
            )
            .children(user.avatar_decoration.is_none().then(|| {
                div()
                    .absolute()
                    .top(px(38.))
                    .left(px(38.))
                    .child(plus_badge())
            }))
            .children(deco_affordance)
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_pick(Kind::Decoration, cx)));
        let banner_tile = tile("profile-editor-tile-banner", 208., 42.)
            .bg(rgba((banner << 8) | 0xff))
            .child(self.anchor_probe("profile-editor-tile-banner"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.profile_editor_open_banner_color(cx);
            }));
        // `profilePreviewContainer_ywx4Ps` / `_3nEv4C`: the skeleton profile picture, 60x88 pinned to the tile's bottom
        // for an effect and 60x60 with a dotted outline for a frame.
        let skeleton = self.shop_img(if crate::ui::theme() == dc_tokens::Theme::Light {
            SKELETON_PROFILE_LIGHT
        } else {
            SKELETON_PROFILE
        });
        let effect_hovered = self.profile_effect_hovered(EFFECT_TILE);
        let effect_art = effect.and_then(|sku| {
            self.profile_effect_layer(
                EFFECT_TILE,
                sku,
                crate::ui::profile_effects::Surface::editor_tile(60., effect_hovered),
                window,
                cx,
            )
        });
        let effect_tile = tile(EFFECT_TILE, 100., 100.)
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                this.profile_effect_hover(EFFECT_TILE, *inside, cx);
            }))
            .child(
                skeleton_card(skeleton.clone(), 88.)
                    .top(px(12.))
                    .children(effect_art),
            )
            .children(effect.is_none().then(|| {
                div()
                    .absolute()
                    .top(px(38.))
                    .left(px(38.))
                    .child(plus_badge())
            }))
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_pick(Kind::Effect, cx)));
        // `frameContainer_3nEv4C`: every layer lies under the card (`z-index: -1`) and hangs out around it.
        let (frame_back, frame_front) = frame
            .and_then(|sku| {
                self.request_frame_product(&sku.to_string());
                self.frame_of_sku(&sku.to_string())
            })
            .map(|frame| {
                self.frame_layers(
                    &frame,
                    60.,
                    Some(60.),
                    crate::ui::profile_frames::FrameSurface::Preview,
                    f32::from(window.viewport_size().height),
                )
            })
            .unwrap_or_default();
        let frame_tile = tile("profile-editor-tile-frame", 100., 100.)
            .child(
                div()
                    .absolute()
                    .left(px(20.))
                    .top(px(20.))
                    .size(px(60.))
                    .children(frame_back)
                    .children(frame_front),
            )
            .child(skeleton_card(skeleton, 60.).top(px(20.)))
            .children(frame.is_none().then(|| {
                // `emptyPreview_3nEv4C:after`: 8px outside the card.
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(12.))
                    .size(px(76.))
                    .rounded(px(crate::ui::theme_radius(4.)))
                    .border_2()
                    .border_dashed()
                    .border_color(rgba(0x97979f33))
            }))
            .children(frame.is_none().then(|| {
                div()
                    .absolute()
                    .top(px(38.))
                    .left(px(38.))
                    .child(plus_badge())
            }))
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_pick(Kind::Frame, cx)));

        // `h = m && !p` of module 927071: a server profile without Nitro shows its groups locked.
        let locked = guild_mode && !premium;
        let nitro_groups = premium || guild_mode;
        let display_styles = user.display_name_styles.as_deref().cloned();
        // `nH` of module 927071: the styled name in `heading-xl/semibold`, or the plain name muted
        // (`previewTextUnstyled_ewY9mf`); `nY`'s affordance is the add badge while no style is set.
        let unstyled = display_styles.is_none();
        let name_bar = tile("profile-editor-tile-name-style", 208., 42.)
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .px(px(8.))
                    .flex()
                    .justify_center()
                    .overflow_hidden()
                    .text_size(px(20.))
                    .line_height(px(24.))
                    .font_weight(FontWeight(600.))
                    .text_color(color(if unstyled {
                        "--text-muted"
                    } else {
                        "--text-default"
                    }))
                    .child(name_styles::name(
                        "profile-editor-tile-name-style",
                        self.profile_editor_shown_name(user),
                        display_styles.as_ref(),
                        name_styles::Display::Animated,
                    )),
            )
            .children(unstyled.then(|| div().flex_none().mr(px(8.)).child(plus_badge())))
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_open_styles(cx)));
        // `iC` / `iy` / `iI` / `iv` / `ib` / `ij` of module 927071: the theme's two colours as a top-to-bottom
        // gradient with two clickable swatches (`gradient_Z2TFt5`, `swatchButton_Z2TFt5`, `swatchOuter_Z2TFt5` 32px,
        // `swatchInner_Z2TFt5` 24px with a 2px white border and low-contrast ring on light colours). Each swatch's
        // `:before` spans the full tile width and half its height (`50px`) so the top half opens Primary and the
        // bottom half opens Accent.
        let theme_tile = self
            .profile_editor_theme_tile("profile-editor-tile-theme", 100., theme_colors, locked, cx)
            .group("profile-editor-tile-theme-group")
            .children(self.profile_tile_button(EditableTile::Theme, cx))
            .when(
                super::super::plugin_hooks::fake_profile_themes::enabled_nitro_first().is_some(),
                |this| {
                    this.child(
                        div()
                            .id("fake-profile-themes-copy-tile")
                            .block_mouse_except_scroll()
                            .absolute()
                            .top(px(41.))
                            .left(px(20.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(crate::ui::theme_radius(4.)))
                            .bg(rgba(0x0000_00aa))
                            .text_size(px(10.))
                            .font_weight(FontWeight(700.))
                            .text_color(color("--white"))
                            .cursor_pointer()
                            .child(dc_intl::tr("Copy 3y3"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.fake_profile_themes_copy_from_editor(theme_colors, cx);
                            })),
                    )
                },
            );

        // `nG`: the banner over the profile's colour; the add badge while there is no picture.
        let banner_picture = tile("profile-editor-tile-banner-image", 100., 100.)
            .group("profile-editor-tile-banner-group")
            .aria_label(dc_intl::t("W86r+Q"))
            .bg(rgba((banner << 8) | 0xff))
            .flex()
            .items_center()
            .justify_center()
            .children(banner_image.clone().map(|image| {
                img(image)
                    .w(px(100.))
                    .h(px(100.))
                    .rounded(px(crate::ui::theme_radius(7.)))
                    .object_fit(gpui::ObjectFit::Cover)
            }))
            .children(banner_image.is_none().then(plus_badge))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(color("--opacity-black-40"))
                    .opacity(0.)
                    .group_hover("profile-editor-tile-banner-group", |s| s.opacity(1.)),
            )
            .children(self.profile_tile_button(EditableTile::Banner, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.profile_editor_pick_image(super::upload::Target::Banner, cx);
            }));
        // `ly`: the NEW badge until `DISPLAY_NAME_STYLES_FLYWHEEL_NEW_BADGE_PROFILE_PAGE` is dismissed (opening the
        // styles takes that action); not on a disabled group.
        let new_styles = !locked
            && !self
                .stores
                .content_dismissed(super::NAME_STYLES_NEW_CONTENT);
        let section = |heading: Div, content: Div, locked: bool| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(heading)
                .child(servers::locked(content, locked))
        };
        let mut groups = div().flex().flex_col().gap(px(24.));
        if guild_mode && let Some(intro) = self.profile_editor_server_intro(premium, cx) {
            groups = groups.child(div().when(!premium, |this| this.mb(px(-12.))).child(intro));
        }
        groups = groups
            .child(section(
                servers::group_label(dc_intl::tr("Nameplate"), locked),
                div().child(nameplate),
                locked,
            ))
            .child(section(
                servers::group_label(dc_intl::tr("Avatar & Decoration"), locked),
                div()
                    .flex()
                    .gap(px(8.))
                    .child(avatar_tile)
                    .child(decoration_tile),
                locked,
            ))
            // Not in the pinned client: Decor's tile (`plugin_hooks/decor.rs`).
            .children(self.decor_profile_section(guild_mode, cx));
        if nitro_groups {
            groups = groups
                .child(section(
                    servers::nitro_label(dc_intl::tr("Display Name Style"), locked)
                        .children(new_styles.then(new_pill)),
                    div().child(name_bar),
                    locked,
                ))
                .child(section(
                    servers::nitro_label(dc_intl::tr("Theme & Banner"), locked),
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(theme_tile)
                        .child(banner_picture),
                    locked,
                ));
        } else {
            groups = groups.child(group(dc_intl::tr("Banner Color")).child(banner_tile));
        }
        groups = groups
            .child(section(
                servers::group_label(dc_intl::tr("Profile Effect & Frame"), locked),
                div()
                    .flex()
                    .gap(px(8.))
                    .child(effect_tile)
                    .child(frame_tile),
                locked,
            ))
            .children(self.profile_sets_panel_section(open_guild, cx));

        let scroller = div()
            .id("profile-editor-panel-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p(px(16.))
            .child(groups);
        let nitro_block = (!premium && !guild_mode).then(|| self.profile_editor_nitro_block(cx));
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(self.profile_editor_header(cx))
            .child(scroller)
            .children(nitro_block)
            .into_any_element()
    }

    /// `premiumTryItOutSection_cuaHiV`: the lock, the pitch and the Preview Nitro button.
    fn profile_editor_nitro_block(&self, cx: &mut Context<Self>) -> AnyElement {
        let bl = self.profile_editor.as_ref().map_or(0., |open| {
            if open.geometry.panel_over {
                0.
            } else {
                (open.geometry.radius - 1.).max(0.)
            }
        });
        div()
            .relative()
            .flex_none()
            .rounded_bl(px(bl))
            .px(px(16.))
            .pt(px(22.))
            .pb(px(20.))
            .bg(linear_gradient(
                90.,
                linear_color_stop(rgba(0x402448ff), 0.),
                linear_color_stop(rgba(0x282151ff), 1.),
            ))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .absolute()
                    .top(px(-14.))
                    .left(px(106.))
                    .size(px(28.))
                    .rounded(px(crate::ui::theme_radius(9999.)))
                    .bg(color("--background-surface-highest"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("channel_lock", 16., "--icon-subtle")),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(crate::ui::message_text::split_message("TmfgI2", &[], "$link").0)
                    .child(
                        div()
                            .id("profile-editor-nitro-link")
                            .cursor_pointer()
                            .text_color(color("--text-link"))
                            .child(dc_intl::tr("Nitro"))
                            .on_click(cx.listener(|this, _, _, cx| this.open_nitro(cx))),
                    )
                    .child(crate::ui::message_text::split_message("TmfgI2", &[], "$link").2),
            )
            .child(
                div()
                    .id("profile-editor-preview-nitro")
                    .h(px(32.))
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .bg(color("--control-primary-background-default"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .child(icon(
                        "settings_nitro",
                        16.,
                        "--control-primary-text-default",
                    ))
                    .child(text(
                        dc_intl::tr("Preview Nitro"),
                        14.,
                        18.,
                        500.,
                        "--control-primary-text-default",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.mode = Mode::Nitro;
                            open.tab = super::Tab::Activity;
                            open.color_picker = None;
                            open.trying.start();
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The Nitro preview panel: back arrow, the pitch, Surprise Me! and the four try-it-out groups.
    fn profile_editor_nitro_panel(&mut self, user: &User, cx: &mut Context<Self>) -> AnyElement {
        let open = self.profile_editor.as_ref().expect("editor is open");
        let trying = &open.trying;
        let shown = trying.styles.clone();
        let theme = trying.theme_colors();
        let header = div()
            .h(px(49.))
            .flex_none()
            .px(px(8.))
            .pt(px(4.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                // `backButtonWrapper_F5GIU2`: a 32px icon button with a 16px arrow, 8px left of the 16px gutter.
                div()
                    .id("profile-editor-nitro-back")
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon("shop_arrow_left", 16., "--icon-default"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.mode = Mode::Main;
                            open.tab = super::Tab::Board;
                            open.color_picker = None;
                        }
                        cx.notify();
                    })),
            )
            .child(text(
                dc_intl::tr("Preview Nitro"),
                16.,
                20.,
                500.,
                "--text-default",
            ));
        let name_preview = tile("profile-editor-try-name", 208., 42.)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-default"))
                    .child(name_styles::name(
                        "profile-editor-try-name",
                        user.display_name().to_owned(),
                        shown.as_ref(),
                        name_styles::Display::Animated,
                    )),
            )
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_open_styles(cx)));
        let theme_tile =
            self.profile_editor_theme_tile("profile-editor-try-theme", 208., theme, false, cx);
        let banner_tile = tile("profile-editor-try-banner", 208., 100.)
            .children(self.profile_editor_preset_banner().map(|image| {
                img(image)
                    .w(px(208.))
                    .h(px(100.))
                    .rounded(px(crate::ui::theme_radius(7.)))
                    .object_fit(gpui::ObjectFit::Cover)
            }))
            .child(div().absolute().inset_0().bg(rgba(0x00000066)));
        let avatar = self.profile_editor_avatar_image(user);
        let animated = tile("profile-editor-try-avatar", 208., 100.)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(72.))
                    .rounded(px(crate::ui::theme_radius(9999.)))
                    .overflow_hidden()
                    .children(avatar.map(|image| img(image).size(px(72.)).rounded(px(crate::ui::theme_radius(9999.))))),
            );
        let surprise = div()
            .id("profile-editor-surprise")
            .h(px(32.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .bg(color("--control-secondary-background-default"))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(color("--control-secondary-background-hover")))
            .child(
                gpui::svg()
                    .path("icons/profile_editor_dice.svg")
                    .size(px(16.))
                    .text_color(color("--control-secondary-text-default")),
            )
            .child(text(
                dc_intl::tr("Surprise Me!"),
                14.,
                18.,
                500.,
                "--control-secondary-text-default",
            ))
            .on_click(cx.listener(|this, _, _, cx| this.profile_editor_surprise(cx)));
        let body = div()
            .id("profile-editor-nitro-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p(px(16.))
            .pt(px(8.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(208.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .child(dc_intl::tr(
                                "You're previewing what your profile could look like with Nitro",
                            )),
                    )
                    .child(surprise),
            )
            .child(group(dc_intl::tr("Display Name Style")).child(name_preview))
            .child(group(dc_intl::tr("Profile Theme")).child(theme_tile))
            .child(group(dc_intl::tr("Profile Banner")).child(banner_tile))
            .child(group(dc_intl::tr("Animated Avatar")).child(animated));
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }

    pub(super) fn profile_editor_pick(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let current = self.profile_editor.as_ref().map(|open| match kind {
            Kind::Nameplate => open.pending.nameplate.unwrap_or_else(|| {
                if open.guild.is_some() {
                    open.saved.nameplate
                } else {
                    self.stores
                        .current_user
                        .as_ref()
                        .and_then(|user| user.nameplate.as_ref().map(|plate| plate.sku_id))
                }
            }),
            Kind::Decoration => open.pending.avatar_decoration.unwrap_or_else(|| {
                let me = self.stores.current_user.as_ref()?;
                match open.guild {
                    Some(guild_id) => self
                        .stores
                        .members
                        .get(guild_id, me.id)
                        .and_then(|member| member.avatar_decoration.as_ref())
                        .map(|d| d.sku_id),
                    None => me.avatar_decoration.as_deref().map(|d| d.sku_id),
                }
            }),
            Kind::Effect => open
                .pending
                .profile_effect
                .unwrap_or(open.saved.equipped.profile_effect),
            Kind::Frame => open
                .pending
                .profile_frame
                .unwrap_or(open.saved.equipped.profile_frame),
        });
        if let Some(open) = self.profile_editor.as_mut() {
            open.picker = Some(picker::State::new(kind, current.flatten()));
        }
        cx.notify();
    }

    /// Module 927071 `iy` / `iI` / `iv` / `ib` / `ij` + module 871524 (`Z2TFt5`) + module 930349 `nk.Y`:
    /// renders the profile theme gradient tile with clickable primary (top half) and accent (bottom half) swatches.
    fn profile_editor_theme_tile(
        &self,
        id: &'static str,
        width: f32,
        colors: [u32; 2],
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let swatch = |slot: usize, value: u32| {
            let (hit_id, swatch_id, group_name, label_key) = if slot == 0 {
                (
                    "profile-editor-theme-primary-hit",
                    "profile-editor-theme-primary",
                    "profile-editor-theme-primary-group",
                    "1PvTpO",
                )
            } else {
                (
                    "profile-editor-theme-secondary-hit",
                    "profile-editor-theme-secondary",
                    "profile-editor-theme-secondary-group",
                    "stG76C",
                )
            };
            let low_contrast = swatch_low_contrast(value);
            let inner = div()
                .size(px(24.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .border_2()
                .border_color(color("--white"))
                .bg(rgba((value << 8) | 0xff))
                .when(low_contrast, |d| {
                    let ring = color("--neutral-33").into();
                    d.shadow(vec![
                        gpui::BoxShadow {
                            color: ring,
                            offset: gpui::point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(1.),
                            inset: true,
                        },
                        gpui::BoxShadow {
                            color: ring,
                            offset: gpui::point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(1.),
                            inset: false,
                        },
                        crate::ui::shadow_high(),
                    ])
                })
                .when(!disabled, |d| {
                    d.group_hover(group_name, |s| s.size(px(28.)))
                });
            let outer = div()
                .id(swatch_id)
                .relative()
                .size(px(32.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .flex()
                .items_center()
                .justify_center()
                .child(self.anchor_probe(swatch_id))
                .child(inner);
            let mut hit = crate::ui::keyboard::ring_when_focused(div().id(hit_id))
                .group(group_name)
                .relative()
                .flex_1()
                .w_full()
                .flex()
                .justify_center()
                .aria_label(dc_intl::t(label_key))
                .child(self.anchor_probe(hit_id))
                .child(outer);
            hit = if slot == 0 {
                hit.items_start()
            } else {
                hit.items_end()
            };
            if !disabled {
                hit = hit
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.profile_editor_open_theme_color(slot, cx);
                    }));
            }
            hit
        };
        div()
            .id(id)
            .relative()
            .w(px(width))
            .h(px(100.))
            .flex_none()
            .rounded(px(crate::ui::theme_radius(8.)))
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-muted"))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgba((colors[0] << 8) | 0xff), 0.),
                linear_color_stop(rgba((colors[1] << 8) | 0xff), 1.),
            ))
            .when(disabled, |d| d.opacity(0.5))
            .flex()
            .flex_col()
            .child(swatch(0, colors[0]))
            .child(swatch(1, colors[1]))
    }

    pub(super) fn profile_editor_open_banner_color(&mut self, cx: &mut Context<Self>) {
        if self.profile_editor.as_ref().is_some_and(|open| {
            open.color_picker
                .as_ref()
                .is_some_and(|state| state.target == super::colour::Target::Banner)
        }) {
            if let Some(open) = self.profile_editor.as_mut() {
                open.color_picker = None;
            }
            cx.notify();
            return;
        }
        let initial = self
            .profile_editor
            .as_ref()
            .zip(self.stores.current_user.as_ref())
            .map(|(open, user)| self.profile_editor_banner_color(open, user))
            .unwrap_or(0x5c64f4);
        if let Some(open) = self.profile_editor.as_mut() {
            open.banner_menu_open = false;
            open.avatar_menu_open = false;
            open.badge_customize_open = false;
            open.tag_select_open = false;
            open.select_open = false;
            open.color_picker = Some(super::colour::State::new(
                super::colour::Target::Banner,
                initial,
                cx,
            ));
        }
        cx.notify();
    }

    /// Module 927071 `iC` / `iQ` / `ij`: opens or toggles the colour picker popout for the primary (`slot == 0`) or
    /// accent (`slot == 1`) profile theme swatch. Locked on `Mode::Main` without Nitro; works in `Mode::Nitro`
    /// try-it-out preview and for Nitro accounts on both main and server profiles.
    pub(super) fn profile_editor_open_theme_color(&mut self, slot: usize, cx: &mut Context<Self>) {
        if slot >= 2 {
            return;
        }
        let premium = self.profile_editor_premium();
        let Some(open) = self.profile_editor.as_ref() else {
            return;
        };
        if open.saving.is_some() || (open.mode == Mode::Main && !premium) {
            return;
        }
        let target = super::colour::Target::Theme(slot);
        if open
            .color_picker
            .as_ref()
            .is_some_and(|state| state.target == target)
        {
            if let Some(open) = self.profile_editor.as_mut() {
                open.color_picker = None;
            }
            cx.notify();
            return;
        }
        let initial = self
            .stores
            .current_user
            .as_ref()
            .map(|user| self.profile_editor_theme_tile_colors(open, user)[slot])
            .unwrap_or(0x5c64f4);
        if let Some(open) = self.profile_editor.as_mut() {
            open.banner_menu_open = false;
            open.avatar_menu_open = false;
            open.badge_customize_open = false;
            open.tag_select_open = false;
            open.select_open = false;
            open.color_picker = Some(super::colour::State::new(target, initial, cx));
        }
        cx.notify();
    }

    /// Module 101928 `A` + module 927071 `iC` / `iJ`: the `[primary, secondary]` pair shown in the theme tile and
    /// used as the starting value when picking a swatch.
    pub(super) fn profile_editor_theme_tile_colors(&self, open: &Open, user: &User) -> [u32; 2] {
        if open.mode == Mode::Nitro {
            return open.trying.theme_colors();
        }
        open.preview_theme_colors()
            .or_else(|| self.avatar_palette_pair(user))
            .unwrap_or_else(|| {
                let banner = self.profile_editor_banner_color(open, user);
                [banner, banner]
            })
    }

    pub(super) fn profile_editor_open_styles(&mut self, cx: &mut Context<Self>) {
        // `ly`'s `onOpen`: the NEW badge's content is dismissed with `TAKE_ACTION`.
        if self
            .profile_editor
            .as_ref()
            .is_some_and(|open| open.mode == Mode::Main)
        {
            self.dismiss_profile_content(super::NAME_STYLES_NEW_CONTENT);
        }
        let user = self.profile_editor_user();
        if let Some(open) = self.profile_editor.as_mut() {
            let start = open
                .trying
                .styles
                .clone()
                .or_else(|| user.display_name_styles.as_deref().cloned());
            open.styles = Some(styles::State::new(start));
        }
        cx.notify();
    }

    fn profile_editor_surprise(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.profile_editor.as_mut() {
            open.trying.surprise();
            open.color_picker = None;
        }
        cx.notify();
    }
    /// The banner colour the profile shows: the pending choice, the saved accent/theme colour,
    /// or the avatar's extracted dominant colour (matching `dm_profile::profile_banner_fill`).
    pub(super) fn profile_editor_banner_color(&self, open: &Open, user: &User) -> u32 {
        banner_color_with_fallback(open, self.avatar_palette_pair(user).map(|[first, _]| first))
    }
}

/// The banner colour the profile shows: the pending choice, the saved or inherited accent/theme colour,
/// or `fallback` (module 927071 suggests a colour from the avatar when none is set).
pub(super) fn banner_color_with_fallback(open: &Open, fallback: Option<u32>) -> u32 {
    open.preview_accent_color()
        .or_else(|| open.preview_theme_colors().map(|pair| pair[0]))
        .or(fallback)
        .unwrap_or(0x5c64f4)
}

#[cfg(test)]
mod tests {
    use super::{
        TileState, customization_tile_a11y_label, decoration_tile_shows_user_avatar,
        swatch_low_contrast,
    };

    #[test]
    fn profile_customization_tile_930349_copy_and_state() {
        for k in ["N86XcP", "wgIPss", "kzUdSh"] {
            assert!(dc_intl::has_key(k), "missing 930349 key {k}");
        }
        let label = customization_tile_a11y_label("Sakura");
        assert!(label.contains("Sakura"), "got {label}");
        assert_eq!(
            TileState::default(),
            TileState {
                disabled: false,
                has_error: false,
                show_overlay_on_hover: false,
            }
        );
    }

    #[test]
    fn decoration_tile_only_shows_user_avatar_on_hover_for_own_decoration() {
        assert!(!decoration_tile_shows_user_avatar(true, false, false));
        assert!(!decoration_tile_shows_user_avatar(true, true, false));
        assert!(!decoration_tile_shows_user_avatar(false, false, false));
        assert!(!decoration_tile_shows_user_avatar(true, true, true));
        assert!(!decoration_tile_shows_user_avatar(false, false, true));
        assert!(decoration_tile_shows_user_avatar(true, false, true));
    }

    #[test]
    fn per_server_profile_strings_resolve_from_locale() {
        assert!(dc_intl::t("gBIG/N").contains("for each server."));
        assert!(!dc_intl::t("rSe9ra").is_empty());
        assert_eq!(dc_intl::t("jVai8N"), "Server Bio");
        assert_eq!(dc_intl::t("ZzAR2Y"), "Bio");
        assert!(!dc_intl::t("5AFxuK").is_empty());
        assert!(!dc_intl::t("yPJ9xr").is_empty());
        assert!(!dc_intl::t("AXiE0i").is_empty());
        assert!(!dc_intl::t("LPJmL/").is_empty());
        assert!(!dc_intl::t("L+GmoR").is_empty());
    }

    #[test]
    fn theme_swatch_low_contrast_and_labels_match_927071() {
        for k in ["1PvTpO", "stG76C", "WTqQ5e", "XFIqyk"] {
            assert!(dc_intl::has_key(k), "missing theme swatch key {k}");
        }
        // `#422586` vs white (~12.1:1) is not low contrast; `#e4e2d3` vs white (~1.3:1) is.
        assert!(!swatch_low_contrast(0x422586));
        assert!(swatch_low_contrast(0xe4e2d3));
        assert!(swatch_low_contrast(0xffffff));
        assert!(!swatch_low_contrast(0x000000));
    }
}
