//! The middle of the editor: the live profile card (`profile_s3DB6Y`, up to 400 wide) and the stage around it
//! (`outer_P1YEjQ`), with the save bar. The card is the profile with its name, pronouns and bio editable in place
//! (module 927071, `profileBody_s3DB6Y`).

use super::{Mode, Tab, text};
use crate::parity::Parity;
use crate::ui::{Root, color, dm_profile, icon, name_styles, profile_theme};
use dc_state::{Id, User};
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, Rgba, SharedString, Window, div, img,
    prelude::*, px, rgba, svg,
};

fn tinted_icon(name: &'static str, size: f32, tint: Rgba) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .text_color(tint)
}

fn tinted_text(
    value: impl Into<SharedString>,
    size: f32,
    line_height: f32,
    weight: f32,
    tint: Rgba,
) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(line_height))
        .font_weight(FontWeight(weight))
        .text_color(tint)
        .child(value.into())
}

fn section(title: &'static str, palette: &dm_profile::Palette) -> Div {
    div().flex().flex_col().gap(px(8.)).child(tinted_text(
        title,
        12.,
        16.,
        500.,
        palette.token("--text-subtle"),
    ))
}

fn round_button(
    id: &'static str,
    glyph: &'static str,
    palette: &dm_profile::Palette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(32.))
        .rounded(px(crate::ui::theme_radius(8.)))
        .bg(palette.token("--control-secondary-background-default"))
        .border_1()
        .border_color(palette.token("--control-secondary-border-default"))
        .flex()
        .items_center()
        .justify_center()
        .child(tinted_icon(
            glyph,
            16.,
            palette.token("--control-secondary-text-default"),
        ))
}

/// Composite `overlay` over `base` when the gradient is painted without stacking translucent layers.
fn blend(base: Rgba, overlay: Rgba) -> Rgba {
    profile_theme::blend_over(base, overlay)
}

impl Root {
    pub(super) fn profile_editor_palette(&self) -> dm_profile::Palette {
        match self.profile_editor_theme() {
            Some([primary, secondary]) => {
                let viewer = super::super::theme();
                let pt = super::super::profile_theme::ProfileTheme::new(
                    (primary, secondary),
                    None,
                    viewer,
                    self.pref_on("sync_profile_themes", false),
                );
                dm_profile::Palette {
                    top: pt.primary,
                    bottom: pt.secondary,
                    overlay: pt.overlay.into(),
                    text: pt.token("--text-default").into(),
                    subtle: pt.token("--interactive-text-default").into(),
                    themed: true,
                    theme: Some(pt),
                }
            }
            None => dm_profile::Palette {
                top: color("--chat-background-default"),
                bottom: color("--chat-background-default"),
                overlay: gpui::hsla(0., 0., 0., 0.),
                text: color("--text-default").into(),
                subtle: color("--interactive-text-default").into(),
                themed: false,
                theme: None,
            },
        }
    }

    pub(super) fn profile_editor_stage(
        &mut self,
        user: &User,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.profile_editor_palette();
        self.profile_editor_sync_field_styles(&palette, cx);
        let light_theme = palette.theme.map_or(
            matches!(super::super::theme(), super::super::Theme::Light),
            |t| t.light(),
        );
        let stage_banner = self.profile_editor_preview_banner();
        let geometry = self
            .profile_editor
            .as_ref()
            .expect("editor is open")
            .geometry;
        let card = self.profile_editor_card(user, window, cx);
        let framed = self.profile_editor_framed(window);
        // `profileContentColumns_s3DB6Y`: the card and the widgets column side by side, down to the editor's bottom.
        let columns = div()
            .relative()
            .flex()
            .w(px(geometry.columns_width()))
            .h(px(geometry.card_height()))
            .child(card)
            .child(self.profile_editor_widgets(&palette, window, cx));
        // `inner_P1YEjQ profileContentInner_s3DB6Y`: the column's padding, the title bar's height at its top. A themed
        // profile (`custom-user-profile-theme`) paints `modal_background` with the 300px overlay fade (`253781`).
        let full_stage = geometry.panel_collapsed || geometry.panel_over;
        let stage_tl = if full_stage { geometry.radius } else { 0. };
        let stage_bl = stage_tl;
        let stage_tr = geometry.radius;
        let stage_br = geometry.radius;
        let inner_tl = (stage_tl - 1.).max(0.);
        let inner_tr = (stage_tr - 1.).max(0.);
        let inner_br = (stage_br - 1.).max(0.);
        let inner_bl = (stage_bl - 1.).max(0.);
        let side_border = if geometry.content_border > 0. { 1. } else { 0. };
        let edge_border = if geometry.tall { 1. } else { 0. };
        let banner_backdrop = stage_banner.map(|image| {
            super::super::full_profile::modal_banner_backdrop(
                image,
                &palette,
                light_theme,
                inner_tl,
                inner_tr,
                "profile-editor-banner-backdrop",
            )
        });
        let mut stage = div()
            // Measured over the borders this element draws itself.
            .probe(
                "profile-editor-stage",
                [
                    edge_border,
                    side_border,
                    edge_border,
                    if full_stage { side_border } else { 0. },
                ],
            )
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .rounded_tl(px(stage_tl))
            .rounded_tr(px(stage_tr))
            .rounded_br(px(stage_br))
            .rounded_bl(px(stage_bl))
            // A frame's crest rises over the editor's top edge (`inner_P1YEjQ` of the modal clips nothing).
            .when(!framed, |stage| stage.overflow_hidden())
            .bg(palette
                .theme
                .as_ref()
                .map_or_else(|| color("--background-base-lower"), |t| t.modal_background))
            .pl(px(geometry.padding))
            .pt(px(geometry.content_top()))
            .when(geometry.content_border > 0., |this| {
                this.border_r_1().when(full_stage, |d| d.border_l_1())
            })
            .when(geometry.tall, |this| this.border_t_1().border_b_1())
            .border_color(color("--border-normal"))
            .children(palette.modal_backdrop_rounded(inner_tl, inner_tr, inner_br, inner_bl))
            .children(banner_backdrop)
            .child(columns);
        if let Some(bar) = self.profile_editor_bar(cx) {
            stage = stage.child(bar);
        }
        stage.into_any_element()
    }

    /// Keep the inline name, pronouns, and bio editors readable against light and dark custom themes.
    fn profile_editor_sync_field_styles(
        &self,
        palette: &dm_profile::Palette,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.profile_editor.as_ref() else {
            return;
        };
        let strong = palette.token("--text-strong");
        let default = palette.token("--text-default");
        let placeholder = palette.token("--input-placeholder-text-default");
        let (name, pronouns, bio) = (open.name.clone(), open.pronouns.clone(), open.bio.clone());
        // The empty name field's placeholder is its preview name (the global name or the username), upright at
        // `opacity: .7` (`placeholderDisplayName_ogDlWQ`).
        let name_preview = Rgba {
            a: strong.a * 0.7,
            ..strong
        };
        name.update(cx, |editor, _| {
            editor.set_style(crate::editor::EditorStyle {
                placeholder_italic: false,
                ..super::profile_field_style(24., 32., 600., strong.into(), name_preview.into())
            });
        });
        pronouns.update(cx, |editor, _| {
            editor.set_style(super::profile_field_style(
                14.,
                18.,
                400.,
                default.into(),
                placeholder.into(),
            ));
        });
        bio.update(cx, |editor, _| {
            editor.set_style(super::profile_field_style(
                14.,
                18.,
                400.,
                default.into(),
                placeholder.into(),
            ));
        });
    }

    /// The banner picture the preview shows (card header and stage backdrop): the Nitro preset in
    /// try-it-out mode, else the pending upload, else the saved (or inherited main) banner.
    pub(super) fn profile_editor_preview_banner(&mut self) -> Option<std::sync::Arc<gpui::Image>> {
        let nitro = self
            .profile_editor
            .as_ref()
            .is_some_and(|open| open.mode == Mode::Nitro);
        nitro
            .then(|| self.profile_editor_preset_banner())
            .flatten()
            .or_else(|| {
                self.profile_editor
                    .as_ref()
                    .and_then(|open| open.banner_image.clone())
            })
            .or_else(|| {
                (!nitro)
                    .then(|| self.profile_editor_saved_banner())
                    .flatten()
            })
    }

    /// The theme colours the preview paints (`useProfileThemeValues`, module 927071 `u3` + 527212
    /// `getPreviewThemeColors`): the try-it-out choice in the Nitro preview, else the pending,
    /// saved, or inherited main-profile colours of a profile that may use them.
    pub(super) fn profile_editor_theme(&self) -> Option<[u32; 2]> {
        let open = self.profile_editor.as_ref()?;
        if open.mode == Mode::Nitro {
            return Some(open.trying.theme_colors());
        }
        if !self.profile_editor_premium() {
            return None;
        }
        open.preview_theme_colors()
    }

    fn profile_editor_card(
        &mut self,
        user: &User,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let nitro = self
            .profile_editor
            .as_ref()
            .is_some_and(|open| open.mode == Mode::Nitro);
        let banner_image = self.profile_editor_preview_banner();
        let palette = self.profile_editor_palette();
        let upsell = self.profile_editor_upsell_shown();
        let open_guild_early = self.profile_editor.as_ref().and_then(|open| open.guild);
        let is_main_profile = open_guild_early.is_none();
        let badge_pill = if nitro {
            None
        } else {
            self.badge_pill_in("profile-editor", user.id, open_guild_early, &palette, cx)
        };
        let badge_edit_trigger = (!nitro && is_main_profile).then(|| {
            let hover_bg = palette.pill_background(true);
            let target = div()
                .id("profile-editor-badge-edit")
                .relative()
                .size(px(24.))
                .rounded(px(crate::ui::theme_radius(9999.)))
                .bg(palette.pill_background(false))
                .hover(move |s| s.bg(hover_bg))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(self.anchor_probe("profile-editor-badge-edit"))
                .child(tinted_icon(
                    "pm_edit",
                    14.,
                    palette.token("--interactive-text-default"),
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.seed_badge_customization();
                    if let Some(open) = this.profile_editor.as_mut() {
                        open.badge_customize_open = !open.badge_customize_open;
                        open.avatar_menu_open = false;
                        open.color_picker = None;
                        open.tag_select_open = false;
                    }
                    cx.notify();
                }));
            self.with_tip(
                "profile-editor-badge-edit-tip",
                super::super::tooltip::Tip::text(
                    dc_intl::t!("PXIyjF"),
                    super::super::tooltip::Side::Top,
                ),
                target,
                cx,
            )
            .into_any_element()
        });
        let server_tag = if nitro {
            None
        } else {
            self.profile_editor_tag_pill(user, &palette, cx)
        };
        let open = self.profile_editor.as_ref().expect("editor is open");
        let open_guild = open.guild;
        let geometry = open.geometry;
        let premium = self.profile_editor_premium();
        let guild_upsell = super::servers::guild_upsell_opens(open_guild, premium);
        let banner = self.profile_editor_banner_color(open, user);
        let custom_avatar = (open.avatar_image.is_some()
            || matches!(open.pending.avatar, Some(None)))
        .then(|| self.profile_editor_avatar_image(user))
        .flatten();
        let equipped = open.preview_equipped();
        let effect = equipped.profile_effect;
        let frame = equipped.profile_frame;
        let prompt = open.prompt;
        let (name, pronouns, bio) = (open.name.clone(), open.pronouns.clone(), open.bio.clone());
        let preview_pronouns = open.preview_pronouns().to_owned();
        let preview_bio = open.preview_bio().to_owned();
        let width = geometry.profile_width;
        let pad = geometry.card_padding();
        let avatar_size = geometry.avatar_size();
        // Module 859161 & 778712: banner cutout ring is `avatar_size + 2 * stroke` (`stroke = 8` for both 96px and 120px).
        let stroke = 8.;
        let ring = avatar_size + stroke * 2.;
        let avatar_x = geometry.avatar_left();
        let avatar_y = 140. - avatar_size / 2.;
        let ring_left = avatar_x - stroke;
        let ring_top = avatar_y - stroke;
        // The status bubble starts 172px in on the full card (12px past the avatar's 136px ring) and moves with it.
        let bubble_left = ring_left + ring + 12.;
        // The ring and the status cut-out take the card's colour, the theme's composited top colour on a themed profile.
        let card_fill = |this: Div| match palette.theme.as_ref() {
            Some(theme) => this.bg(blend(theme.primary, theme.overlay)),
            None => this.bg(color("--background-surface-high")),
        };

        let banner_bg = match palette.theme.as_ref() {
            Some(theme) => blend(theme.primary, theme.overlay),
            None => rgba((banner << 8) | 0xff),
        };
        let banner_fill = div()
            .id("profile-editor-preview-banner")
            .group("profile-editor-preview-banner-group")
            .relative()
            .w_full()
            .h(px(140.))
            .rounded_t(px(crate::ui::theme_radius(16.)))
            .overflow_hidden()
            .bg(banner_bg)
            .cursor_pointer()
            .children(banner_image.map(|image| {
                img(image)
                    .w_full()
                    .h(px(140.))
                    .rounded_t(px(crate::ui::theme_radius(16.)))
                    .object_fit(gpui::ObjectFit::Cover)
            }));
        let banner_fill = if !nitro && !guild_upsell {
            self.profile_editor_banner_control(banner_fill, cx)
        } else {
            let can_edit_banner = !guild_upsell;
            let banner_label = if can_edit_banner {
                dc_intl::t("N0bC3P")
            } else {
                dc_intl::t("O1sT5v")
            };
            let banner_icon = if can_edit_banner {
                "clips_pencil"
            } else {
                "nitro_wheel"
            };
            banner_fill
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded_t(px(crate::ui::theme_radius(16.)))
                        .bg(color("--opacity-black-40"))
                        .opacity(0.)
                        .group_hover("profile-editor-preview-banner-group", |s| s.opacity(1.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child(
                            gpui::svg()
                                .path(format!("icons/{banner_icon}.svg"))
                                .size(px(16.))
                                .text_color(rgba(0xffffffff)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(13.))
                                .font_weight(FontWeight(600.))
                                .text_color(rgba(0xffffffff))
                                .child(banner_label),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if can_edit_banner {
                        this.profile_editor_pick_image(super::upload::Target::Banner, cx);
                    } else {
                        this.profile_editor_open_guild_upsell(cx);
                    }
                }))
        };
        let avatar_ring = card_fill(
            div()
                .absolute()
                .left(px(ring_left))
                .top(px(ring_top))
                .size(px(ring))
                .rounded(px(crate::ui::theme_radius(9999.))),
        );
        let avatar_kind = if avatar_size <= 96. {
            crate::ui::member_avatars::Size::ModalCompact
        } else {
            crate::ui::member_avatars::Size::Modal
        };
        let avatar_menu_open = !guild_upsell && open.avatar_menu_open;
        let avatar_group = if guild_upsell {
            "profile-editor-avatar-upsell"
        } else {
            "profile-editor-avatar-actions-group"
        };
        let avatar_opts = crate::ui::member_avatars::AvatarOptions {
            guild: open_guild,
            status: self.live_status(),
            size: avatar_kind,
            probe: false,
            hovered: true,
            only_animate_decoration_on_hover: false,
            typing: false,
            avatar_override: custom_avatar,
            decoration_override: Some(user.avatar_decoration.as_deref()),
            speaking_ring: None,
            tile_scope: "pedit-preview",
        };
        let avatar = div()
            .absolute()
            .left(px(avatar_x))
            .top(px(avatar_y))
            .size(px(avatar_size))
            // The banner is a sibling behind the top half of the avatar. Stopping a
            // click on release is too late for its hover overlay and press handlers.
            .block_mouse_except_scroll()
            .child(self.decorated_avatar_with_veil(
                user,
                avatar_opts,
                avatar_group,
                avatar_menu_open,
                cx,
            ));
        // `E` of module 641318 + module 531835 (`overlay_zNeEEq`, `overlayIcon_zNeEEq`): on a server profile without
        // Nitro the avatar is a button for `onUpsellClick` (module 63473); the masked `--opacity-black-40` veil sits
        // inside `decorated_avatar_with_veil` below the decoration and status dot, and the 20px white NitroWheel sits
        // centered above.
        let avatar = if guild_upsell {
            avatar
                .id("profile-editor-avatar-upsell")
                .group(avatar_group)
                .cursor_pointer()
                .child(
                    div()
                        .absolute()
                        .left(px((avatar_size - 20.) / 2.))
                        .top(px((avatar_size - 20.) / 2.))
                        .size(px(20.))
                        .opacity(0.)
                        .group_hover(avatar_group, |s| s.opacity(1.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            gpui::svg()
                                .path("icons/nitro_wheel.svg")
                                .size(px(20.))
                                .text_color(rgba(0xffffffff)),
                        ),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.profile_editor_open_guild_upsell(cx);
                }))
                .into_any_element()
        } else {
            let menu_open = avatar_menu_open;
            let btn_offset = (avatar_size - 32.) / 2.;
            let avatar_edit_btn = self
                .overlay_secondary_pencil_button(
                    "profile-editor-avatar-edit-button",
                    dc_intl::t("YAgq3W"),
                )
                .left(px(btn_offset))
                .top(px(btn_offset))
                .when(!menu_open, |s| {
                    s.opacity(0.).group_hover(avatar_group, |s| s.opacity(1.))
                });
            let avatar_menu = menu_open.then(|| {
                let avatar_drop = self.profile_editor_avatar_affordance();
                let deco_drop = self.profile_editor_decoration_affordance();
                let mut labels: Vec<&str> = vec![dc_intl::t("4OynCD"), dc_intl::t("HykynS")];
                if let Some(reset) = avatar_drop {
                    labels.push(dc_intl::t(if reset { "TDjKDm" } else { "twB3fz" }));
                }
                if let Some(reset) = deco_drop {
                    labels.push(dc_intl::t(if reset { "2u5yu0" } else { "9rx5GO" }));
                }
                let mut rows: Vec<AnyElement> = vec![
                    self.profile_editor_menu_row(
                        "change-avatar",
                        dc_intl::t("4OynCD"),
                        false,
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.avatar_menu_open = false;
                            }
                            this.profile_editor_pick_image(super::upload::Target::Avatar, cx);
                        },
                        cx,
                    ),
                    self.profile_editor_menu_row(
                        "change-decoration",
                        dc_intl::t("HykynS"),
                        false,
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.avatar_menu_open = false;
                            }
                            this.profile_editor_pick(super::Kind::Decoration, cx);
                        },
                        cx,
                    ),
                ];
                if let Some(reset) = avatar_drop {
                    let (id, key) = if reset {
                        ("reset-avatar", "TDjKDm")
                    } else {
                        ("remove-avatar", "twB3fz")
                    };
                    rows.push(self.profile_editor_menu_row(
                        id,
                        dc_intl::t(key),
                        true,
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.avatar_menu_open = false;
                            }
                            this.profile_editor_drop_avatar(cx);
                        },
                        cx,
                    ));
                }
                if let Some(reset) = deco_drop {
                    let (id, key) = if reset {
                        ("reset-decoration", "2u5yu0")
                    } else {
                        ("remove-decoration", "9rx5GO")
                    };
                    rows.push(self.profile_editor_menu_row(
                        id,
                        dc_intl::t(key),
                        true,
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.avatar_menu_open = false;
                            }
                            this.profile_editor_drop_decoration(cx);
                        },
                        cx,
                    ));
                }
                // `927071` `uY` / `uz` in `nE.Y` (`265872`: `position: "right", align: "top", spacing: 8`)
                // anchored on the 32x32 centered edit button (`btn_offset + 32 + 8`, `btn_offset`).
                let menu = self
                    .profile_editor_menu_box(
                        "avatar-edit-context",
                        dc_intl::t("YAgq3W"),
                        &labels,
                        window,
                    )
                    .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        // `265872` `clickTrap: false`: close and let the press reach whatever was clicked.
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.avatar_menu_open = false;
                            open.avatar_menu_dismissed_down = true;
                        }
                        let entity = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            let _ = entity.update(cx, |this, _| {
                                if let Some(open) = this.profile_editor.as_mut() {
                                    open.avatar_menu_dismissed_down = false;
                                }
                            });
                        });
                        cx.notify();
                    }))
                    .children(rows);
                div().absolute().left_0().top_0().child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopLeft)
                            .offset(gpui::point(px(btn_offset + 32. + 8.), px(btn_offset)))
                            .snap_to_window_with_margin(px(8.))
                            .child(menu),
                    )
                    .with_priority(3),
                )
            });
            avatar
                .id("profile-editor-avatar-actions-trigger")
                .group(avatar_group)
                .cursor_pointer()
                .child(avatar_edit_btn)
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.banner_menu_dismissed_down = false;
                            if std::mem::take(&mut open.avatar_menu_dismissed_down) {
                                return;
                            }
                            open.banner_menu_open = false;
                            open.avatar_menu_open = true;
                        }
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.banner_menu_open = false;
                            open.avatar_menu_open = !open.avatar_menu_open;
                        }
                        cx.notify();
                    }
                }))
                .children(avatar_menu)
                .into_any_element()
        };
        // Official `e0.A` (`680581.js`, `82171` `.container_rmCN9_` / `.outer_rmCN9_`): hugs text from 42px up to
        // 181px (clamped to `width - bubble_left - 16px`), with 10px/20px dots, border, shadow, hover and two-line clamp.
        let bubble = self.status_bubble_at_with(
            user.id,
            open_guild,
            &palette,
            super::super::full_profile::StatusBubbleOptions {
                parity: "profile-editor-status-bubble",
                probe_id: Some("profile-editor-status-bubble"),
                left: bubble_left,
                top: 132.,
                max_width: (width - bubble_left - 16.).clamp(42., 181.),
                prompt: Some(prompt),
                click_to_edit: true,
                select: None,
            },
            window,
            cx,
        );

        // 927071 uses the styled text as an in-place editor's preview.
        // Its focus handle must be present even before the input is drawn.
        use gpui::Focusable as _;
        let name_focus = name.read(cx).focus_handle(cx);
        let name_focused = name_focus.is_focused(window);
        // `canChangeDisplayName` (module 957383 `uR`): a disabled field shows the name and takes no edits; once the
        // server's permissions are known it also carries the lock (`displayNameTrailing`) and the helper line (`S`).
        let name_access = self.profile_editor_name_allowed(open_guild);
        let name_disabled = name_access != Some(true);
        let name_locked = name_access == Some(false);
        let name_text = name.read(cx).text().trim().to_owned();
        let name_previewed = name_disabled
            || !name_focused && (user.display_name_styles.is_some() || name_text.is_empty());
        let name_row = if name_previewed {
            // `previewValue`: what the field holds, else the global name for a server nickname and the username for
            // the main name.
            let preview = if !name_text.is_empty() {
                name_text
            } else if open_guild.is_some() {
                user.display_name().to_owned()
            } else {
                user.username.clone()
            };
            div()
                .id("profile-editor-styled-name")
                .h(px(32.))
                .flex()
                .items_center()
                .when(!name_disabled, |this| {
                    this.track_focus(&name_focus).cursor_text().on_mouse_down(
                        gpui::MouseButton::Left,
                        crate::editor::Editor::focus_on_padding(&name, cx),
                    )
                })
                .text_size(px(24.))
                .line_height(px(32.))
                .font_weight(FontWeight(600.))
                .text_color(palette.token("--text-strong"))
                .child(name_styles::name(
                    "profile-editor-name",
                    preview,
                    user.display_name_styles.as_deref(),
                    name_styles::Display::Animated,
                ))
                // `permissionLockIcon_ogDlWQ`: a 20px LockIcon in `--icon-subtle`, 4px after the name and 2px up.
                .when(name_locked, |this| {
                    this.child(
                        div()
                            .debug_selector(|| "profile-editor-name-lock".into())
                            .ml(px(4.))
                            .mt(px(-2.))
                            .flex()
                            .items_center()
                            .child(tinted_icon(
                                "access_lock",
                                20.,
                                palette.token("--icon-subtle"),
                            )),
                    )
                })
        } else {
            // The field is as wide as what it holds (`hugContents_CJLDJI`), with room for the caret.
            let width = name.read(cx).hugged_width(window).ceil() + px(2.);
            div()
                .id("profile-editor-name-field")
                .w(width)
                .max_w_full()
                .min_w(px(0.))
                .h(px(32.))
                .overflow_hidden()
                .child(name)
        };
        // The field's box (`container_CJLDJI` in `container_IEutSJ`) reaches 7px past the text on either side and 1px
        // above and below, with `--radius-sm`. Hovered it fills with `--input-background-default` inside a 1px
        // `--border-strong` outline; focused, the outline is 2px `--input-border-active`. A disabled field and its
        // helper line are at half opacity, with no box (`[data-disabled=true]`).
        let field_fill = palette.token("--input-background-default");
        let field_outline = if name_focused {
            palette.token("--input-border-active")
        } else {
            palette.token("--border-strong")
        };
        let name_field = div()
            .flex()
            .flex_col()
            .items_start()
            .mx(px(-7.))
            .when(name_disabled, |this| this.opacity(0.5))
            .child(
                div()
                    .id("profile-editor-name-box")
                    .debug_selector(|| "profile-editor-name-box".into())
                    .group("profile-editor-name-box")
                    .relative()
                    .max_w_full()
                    .px(px(7.))
                    .my(px(-1.))
                    .py(px(1.))
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .when(name_disabled, |this| this.cursor_not_allowed())
                    .when(!name_disabled, |this| {
                        let outline = div()
                            .absolute()
                            .inset_0()
                            .rounded(px(crate::ui::theme_radius(8.)))
                            .border_color(gpui::transparent_black());
                        this.child(if name_focused {
                            outline
                                .bg(field_fill)
                                .border_2()
                                .border_color(field_outline)
                        } else {
                            outline
                                .border_1()
                                .group_hover("profile-editor-name-box", |style| {
                                    style.bg(field_fill).border_color(field_outline)
                                })
                        })
                    })
                    .child(name_row),
            )
            // "You don't have permission to change your nickname in this server." under the field, in
            // body-xs/normal `--text-subtle`.
            .when(name_locked, |this| {
                this.child(
                    tinted_text(
                        dc_intl::t("gzjxQi"),
                        12.,
                        16.,
                        400.,
                        palette.token("--text-subtle"),
                    )
                    .debug_selector(|| "profile-editor-name-helper".into()),
                )
            });
        // `usernameAndPronounsRow_C2XpHA.hasPronouns_C2XpHA` (6px apart, wrapping 4px apart): the handle, `dotSpacer`
        // (4px, 1px aside), the pronouns field (`uf` of 927071: displays inherited/pending/saved preview when blurred,
        // and edits only this profile's own pronouns when focused), the server tag select (`uP`) and the badges (`eW.A`).
        let pronouns_focus = pronouns.read(cx).focus_handle(cx);
        let pronouns_editing = !nitro && pronouns_focus.is_focused(window);
        let pronouns_slot: AnyElement = if pronouns_editing {
            let pronouns_width = pronouns.read(cx).hugged_width(window).ceil();
            div()
                .w(pronouns_width + px(10.))
                .max_w_full()
                .min_w(px(0.))
                .mx(px(-5.))
                .px(px(5.))
                .child(div().w_full().min_w(px(0.)).overflow_hidden().child(pronouns))
                .into_any_element()
        } else if nitro {
            if preview_pronouns.is_empty() {
                div().into_any_element()
            } else {
                tinted_text(
                    preview_pronouns.clone(),
                    14.,
                    18.,
                    400.,
                    palette.token("--text-default"),
                )
                .into_any_element()
            }
        } else {
            let pronouns_placeholder = dc_intl::t(if open_guild.is_some() {
                "AXiE0i"
            } else {
                "76Aqhl"
            });
            let shown = if preview_pronouns.is_empty() {
                tinted_text(
                    pronouns_placeholder,
                    14.,
                    18.,
                    400.,
                    palette.token("--input-placeholder-text-default"),
                )
                .italic()
            } else {
                tinted_text(
                    preview_pronouns.clone(),
                    14.,
                    18.,
                    400.,
                    palette.token("--text-default"),
                )
            };
            div()
                .id("profile-editor-pronouns-preview")
                .min_w_0()
                .track_focus(&pronouns_focus)
                .cursor_text()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    crate::editor::Editor::focus_on_padding(&pronouns, cx),
                )
                .child(shown)
                .into_any_element()
        };
        let show_pronouns_dot = !nitro || !preview_pronouns.is_empty();
        // Module 927071 `uL` / `uR` (465829 `v`): `DiscordTag` (297413, `forceUsername: true`) inside
        // `usernameAndPronounsRow_C2XpHA` (`user-select: text`), obeying Streamer Mode's `hidePersonalInformation`.
        let (shown_username, username_concealed) = self.profile_username(user);
        let username_el = self.streamer_tip(
            format!("profile-editor-username-streamer-{}", user.id),
            username_concealed,
            self.profile_selectable(
                (user.id, crate::inline::PROFILE_EDITOR),
                crate::inline::PROFILE_USERNAME,
                shown_username.clone(),
                tinted_text(
                    shown_username,
                    14.,
                    18.,
                    400.,
                    palette.token("--text-strong"),
                ),
                cx,
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.profile_editor_inline_focused(window, cx) {
                        window.blur(cx);
                    }
                }),
            ),
            cx,
        );
        let handle_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(6.))
            .gap_y(px(4.))
            .when(!nitro, |this| this.min_h(px(24.)).mt(px(3.)))
            .child(username_el)
            .when(show_pronouns_dot, |row| {
                row.child(
                    div()
                        .size(px(4.))
                        .mx(px(1.))
                        .flex_none()
                        .rounded(px(crate::ui::theme_radius(9999.)))
                        .bg(palette.token("--text-default")),
                )
                .child(pronouns_slot)
            })
            .children(server_tag)
            .children(badge_pill)
            .children(badge_edit_trigger);
        let buttons = div()
            .flex()
            .gap(px(8.))
            .child(
                div()
                    .h(px(32.))
                    .px(px(12.))
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .bg(palette.token("--control-primary-background-default"))
                    .opacity(0.5)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(tinted_icon(
                        "chat_bubble",
                        16.,
                        palette.token("--control-primary-text-default"),
                    ))
                    .child(tinted_text(
                        dc_intl::tr("Message"),
                        14.,
                        18.,
                        500.,
                        palette.token("--control-primary-text-default"),
                    )),
            )
            .child(round_button("profile-editor-shop-button", "shop", &palette))
            .child(round_button(
                "profile-editor-more-button",
                "more_horizontal",
                &palette,
            ));
        let sec_bg = palette.token("--control-secondary-background-default");
        let sec_hover = palette.token("--control-secondary-background-hover");
        let sec_border = palette.token("--control-secondary-border-default");
        let sec_fg = palette.token("--control-secondary-text-default");
        let upsell_card = upsell.then(|| {
            upsell_box()
                .w(px(width - 2. * pad))
                .rounded(px(crate::ui::theme_radius(8.)))
                .border_2()
                .border_color(rgba(0x8a6ff0ff))
                .bg(palette.token("--background-surface-highest"))
                .child(
                    div()
                        .flex()
                        .child(div().min_w_0().flex_1().child(tinted_text(
                            dc_intl::tr("Amp up your profile"),
                            14.,
                            18.,
                            400.,
                            palette.token("--text-strong"),
                        )))
                        .child(
                            div()
                                .id("profile-editor-upsell-close")
                                .cursor_pointer()
                                .child(tinted_icon(
                                    "upsell_close",
                                    16.,
                                    palette.token("--icon-subtle"),
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.profile_editor_dismiss_upsell();
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_wrap()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .id("profile-editor-get-nitro")
                                .h(px(32.))
                                .px(px(12.))
                                .rounded(px(crate::ui::theme_radius(8.)))
                                .bg(sec_bg)
                                .hover(move |style| style.bg(sec_hover))
                                .border_1()
                                .border_color(sec_border)
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .child(tinted_icon(
                                    if premium {
                                        "nitro_wheel"
                                    } else {
                                        "settings_nitro"
                                    },
                                    16.,
                                    sec_fg,
                                ))
                                .child(tinted_text(
                                    dc_intl::tr(if premium { "View Perks" } else { "Get Nitro" }),
                                    14.,
                                    18.,
                                    500.,
                                    sec_fg,
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if premium {
                                        // `openApplicationStore` (module 560296 `$`).
                                        this.profile_editor = None;
                                        this.close_settings(cx);
                                        this.open_shop(cx);
                                    } else {
                                        this.open_purchase(false, cx);
                                    }
                                })),
                        )
                        .child(
                            div()
                                .id("profile-editor-upsell-shop")
                                .h(px(32.))
                                .px(px(12.))
                                .rounded(px(crate::ui::theme_radius(8.)))
                                .bg(sec_bg)
                                .hover(move |style| style.bg(sec_hover))
                                .border_1()
                                .border_color(sec_border)
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .child(tinted_icon("shop", 16., sec_fg))
                                .child(tinted_text(
                                    dc_intl::tr("Shop"),
                                    14.,
                                    18.,
                                    500.,
                                    sec_fg,
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.profile_editor = None;
                                    this.close_settings(cx);
                                    this.open_shop(cx);
                                })),
                        ),
                )
        });
        // 927071 `tS` + `tC` + `tA`: heading is "Server Bio" (`jVai8N`) with Nitro wheel icon (`5AFxuK`) when
        // editing a server profile with Nitro, else "Bio" (`ZzAR2Y`). Preview mode renders markdown with links
        // (`self.bio(...)`), falling back to inherited main bio on server profiles; focusing opens the inline editor
        // on THIS profile's own bio only. Without Nitro on a server profile, inherited bio renders read-only muted.
        let bio_section = if !nitro {
            let is_server_bio = open_guild.is_some() && premium;
            let locked_server_bio = open_guild.is_some() && !premium;
            let bio_heading = {
                let heading = tinted_text(
                    dc_intl::t(if is_server_bio { "jVai8N" } else { "ZzAR2Y" }),
                    12.,
                    16.,
                    500.,
                    palette.token("--text-subtle"),
                );
                if is_server_bio {
                    let nitro_mark = self.with_tip(
                        "profile-editor-server-bio-nitro-tip",
                        super::super::tooltip::Tip::text(
                            dc_intl::t("5AFxuK"),
                            super::super::tooltip::Side::Top,
                        ),
                        div()
                            .id("profile-editor-server-bio-nitro")
                            .flex()
                            .items_center()
                            .child(tinted_icon(
                                "settings_nitro",
                                14.,
                                palette.token("--text-subtle"),
                            )),
                        cx,
                    );
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(heading)
                        .child(nitro_mark)
                } else {
                    div().child(heading)
                }
            };
            if locked_server_bio {
                (!preview_bio.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(bio_heading)
                        .child(self.bio(
                            &preview_bio,
                            palette.token("--text-muted").into(),
                            None,
                            cx,
                        ))
                        .into_any_element()
                })
            } else {
                // 927071 `tA`/`tx`: over the cap the field takes `hasError_IEutSJ` (the error background and a 2px
                // inset outline, `--radius-sm` corners) and `previewError_IEutSJ` sits under it: the 16px error
                // icon in `--icon-feedback-critical` and the message in `body-xs/normal`, 4px apart, 4px below.
                let bio_error = self.profile_editor_bio_error(cx);
                let bio_focus = bio.read(cx).focus_handle(cx);
                let bio_editing = bio_focus.is_focused(window);
                let bio_content: AnyElement = if bio_editing {
                    div().child(bio).into_any_element()
                } else {
                    let bio_placeholder = if open_guild.is_some() {
                        dc_intl::t("yPJ9xr")
                    } else {
                        dc_intl::tr("Share a fun fact about yourself")
                    };
                    let inner: AnyElement = if preview_bio.is_empty() {
                        tinted_text(
                            bio_placeholder,
                            14.,
                            18.,
                            400.,
                            palette.token("--input-placeholder-text-default"),
                        )
                        .italic()
                        .into_any_element()
                    } else {
                        self.bio(&preview_bio, palette.token("--text-default").into(), None, cx)
                            .into_any_element()
                    };
                    let bio_target = bio.clone();
                    div()
                        .id("profile-editor-bio-preview")
                        .track_focus(&bio_focus)
                        .cursor_text()
                        .on_click(move |_, window, cx| {
                            window.focus(&bio_target.read(cx).focus_handle(cx), cx);
                        })
                        .child(inner)
                        .into_any_element()
                };
                let field = div()
                    .relative()
                    .ml(px(-7.))
                    .px(px(7.))
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .when(bio_error.is_some(), |field| {
                        field
                            .bg(palette.token("--input-background-error-default"))
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .rounded(px(crate::ui::theme_radius(8.)))
                                    .border_2()
                                    .border_color(palette.token("--input-border-error-default")),
                            )
                    })
                    .child(bio_content);
                let error_row = bio_error.map(|message| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(4.))
                        .pt(px(4.))
                        .child(tinted_icon(
                            "shop_circle_error",
                            16.,
                            palette.token("--icon-feedback-critical"),
                        ))
                        .child(
                            tinted_text(
                                message,
                                12.,
                                16.,
                                400.,
                                palette.token("--text-feedback-critical"),
                            )
                            .flex_1(),
                        )
                });
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(bio_heading)
                        .child(field)
                        .children(error_row)
                        .into_any_element(),
                )
            }
        } else {
            // Module 442228 in 641318 Nitro preview: clamped bio with View Full Bio disabled.
            let me_id = self.stores.current_user.as_ref().map_or(0, |u| u.id);
            let strong = palette.token("--text-strong").into();
            self.clamped_bio_with_opts(
                me_id,
                &preview_bio,
                strong,
                &palette,
                crate::ui::profile_other::ClampedBioOpts {
                    hide_personal_info: self.streamer_hides_personal(),
                    view_full_bio_disabled: true,
                    close_popout: false,
                    surface: None,
                },
                cx,
            )
            .map(|el| section(dc_intl::tr("Bio"), &palette).child(el).into_any_element())
        };
        let member_since_el = self.full_profile_member_since(
            user.id,
            open_guild,
            palette.token("--text-strong").into(),
            palette.token("--text-default").into(),
            palette.token("--text-subtle").into(),
            cx,
        );
        let roles_section = (!nitro).then(|| {
            open_guild.and_then(|guild| {
                self.profile_role_chips_with_palette(
                    guild,
                    user.id,
                    palette.token("--text-default").into(),
                    &palette,
                )
                .map(|chips| {
                    section(dc_intl::t("LPJmL/"), &palette)
                        .parity("profile-editor-roles")
                        .gap(px(4.))
                        .child(chips)
                })
            })
        }).flatten();
        let connections = (!nitro).then(|| {
            let muted = palette.token("--text-muted");
            let profile_body = self.fetched.get(&format!("profile:{}", user.id)).cloned();
            let existing = self.full_profile_connections(
                user.id,
                profile_body.as_ref(),
                &palette,
                None,
                cx,
            );
            // Module 927071: existing connected accounts, then the button that opens Add Connection (`tQ`).
            section(dc_intl::tr("Connections"), &palette)
                .children(existing)
                .child(
                    div()
                        .id("profile-editor-add-connection")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(tinted_icon("plus_small", 18., muted))
                        .child(tinted_text(dc_intl::tr("Add Connection"), 12., 16., 500., muted))
                        .on_click(cx.listener(|this, _, _, cx| this.open_add_connection(cx))),
                )
        });
        // `profileBody_s3DB6Y`: the card's padding, scrolling under the header when it does not fit.
        let body = div()
            .id("profile-editor-card-body")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(24.))
            .pl(px(pad))
            .pr(px(pad))
            .pb(px(pad))
            .pt(px(if nitro { 4. } else { 9. }))
            .mt(px(-4.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(name_field)
                    .child(handle_row),
            )
            .child(div().mt(px(if nitro { 2. } else { 4. })).child(buttons))
            .children(upsell_card)
            .children(bio_section)
            .child(section(dc_intl::tr("Member Since"), &palette).child(member_since_el))
            .children(roles_section)
            .children(connections)
            .child(
                section(dc_intl::tr("Note (only visible to you)"), &palette).child(
                    tinted_text(
                        dc_intl::tr("Click to add a note"),
                        14.,
                        18.,
                        400.,
                        palette.token("--text-muted"),
                    )
                    .italic(),
                ),
            );

        // `profile_s3DB6Y`: rounded at the top only, from the column's padding to the editor's bottom edge,
        // with `box-shadow: var(--shadow-medium)` and `outline: 1px solid var(--border-muted)`.
        let mut card = div()
            .parity_with_border("profile-editor-card", 1.)
            .id("profile-editor-card")
            .relative()
            .w(px(width))
            .h(px(geometry.card_height()))
            .flex_none()
            .rounded_t(px(crate::ui::theme_radius(16.)))
            .overflow_hidden()
            .shadow(vec![super::super::shadow_medium()])
            .bg(palette.theme.as_ref().map_or_else(
                || color("--background-surface-high"),
                |t| t.card_gradient_stops().0,
            ))
            .border_1()
            .border_color(palette.token("--border-muted"))
            .flex()
            .flex_col()
            .children(palette.card_backdrop(140.))
            .child(
                div()
                    .relative()
                    .h(px(220.))
                    .flex_none()
                    .child(banner_fill)
                    .child(avatar_ring)
                    .child(avatar),
            )
            .child(body)
            // After the name, which an open bubble lies on.
            .children(bubble);
        // The frame of module 744808 as the modal draws it on its left card (`profileFrame: tl`, the pending choice
        // first through `profileFrameOverride`, `filterLayer: u5`): the card's box, hanging out of it unclipped.
        if let Some(sku) = frame {
            self.request_frame_product(&sku.to_string());
        }
        let (frame_back, frame_front) = self
            .profile_editor_frame()
            .map(|chosen| {
                self.frame_layers(
                    &chosen,
                    width,
                    Some(geometry.card_height()),
                    super::super::profile_frames::FrameSurface::Modal,
                    f32::from(window.viewport_size().height),
                )
            })
            .unwrap_or_default();
        let effect_layer = effect.and_then(|sku| {
            self.profile_effect_layer(
                "profile-editor",
                sku,
                super::super::profile_effects::Surface::profile(width, false),
                window,
                cx,
            )
        });
        card = card.children(effect_layer);
        div()
            .relative()
            .w(px(width))
            .h(px(geometry.card_height()))
            .flex_none()
            .children(frame_back)
            .child(card)
            .children(frame_front)
            .into_any_element()
    }

    /// Whether the editor's card shows a frame now: one is chosen and in, and the window is taller than 785px.
    pub(in crate::ui) fn profile_editor_framed(&self, window: &Window) -> bool {
        self.profile_editor_frame().is_some()
            && super::super::profile_frames::frame_shown(
                super::super::profile_frames::FrameSurface::Modal,
                f32::from(window.viewport_size().height),
            )
    }

    /// The frame the editor previews: the pending choice, else the saved one, once its product is in.
    fn profile_editor_frame(&self) -> Option<super::super::profile_frames::Frame> {
        let open = self.profile_editor.as_ref()?;
        let sku = open.preview_equipped().profile_frame?;
        self.frame_of_sku(&sku.to_string())
    }

    pub(super) fn profile_editor_eligible_tags(&self) -> Vec<(Id, String, String, Option<String>)> {
        self.stores
            .guilds
            .iter()
            .filter_map(|guild| {
                let (tag, badge) = guild.selectable_server_tag()?;
                Some((
                    guild.id,
                    guild.name.clone(),
                    tag.to_owned(),
                    badge.map(str::to_owned),
                ))
            })
            .collect()
    }

    pub(super) fn profile_editor_request_tag_art(&mut self) {
        let requests: Vec<(String, String)> = self
            .profile_editor_eligible_tags()
            .into_iter()
            .flat_map(|(gid, _, _, badge)| {
                let guild_icon = self
                    .stores
                    .guilds
                    .iter()
                    .find(|g| g.id == gid)
                    .and_then(|g| g.icon.as_deref())
                    .map(|hash| {
                        (
                            format!("guild:{gid}"),
                            format!("https://cdn.discordapp.com/icons/{gid}/{hash}.png?size=64"),
                        )
                    });
                let clan_badge = badge.map(|hash| {
                    let url =
                        format!("https://cdn.discordapp.com/clan-badges/{gid}/{hash}.png?size=16");
                    (url.clone(), url)
                });
                guild_icon.into_iter().chain(clan_badge)
            })
            .collect();
        for (key, url) in requests {
            self.request_image(key, url);
        }
    }

    pub(super) fn profile_editor_pick_tag(&mut self, guild_id: Option<Id>, cx: &mut Context<Self>) {
        let saved = self
            .stores
            .current_user
            .as_ref()
            .and_then(|u| u.tag.as_ref())
            .map(|t| t.guild_id);
        if let Some(open) = self.profile_editor.as_mut() {
            if saved == guild_id {
                open.pending.primary_guild_id = None;
            } else {
                open.pending.primary_guild_id = Some(guild_id);
            }
            open.tag_select_open = false;
        }
        cx.notify();
    }

    /// `uP` of module 927071: the server tag select beside the pronouns, with the account's tag or the Server Tag
    /// placeholder (`dc_intl::t!("Pdd1nd")`).
    fn profile_editor_tag_pill(
        &self,
        user: &User,
        palette: &dm_profile::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tag = user.tag.as_deref();
        let open = self.profile_editor.as_ref()?;
        let eligible = self.profile_editor_eligible_tags();
        let any_tag_server = !eligible.is_empty()
            || self
                .stores
                .guilds
                .iter()
                .any(|guild| guild.features.iter().any(|feature| feature == "GUILD_TAGS"));
        if tag.is_none() && !any_tag_server {
            return None;
        }
        let placeholder = tag.is_none();
        // Module 927071 `uL` / `uP`: Server Tag is always an interactive dropdown in edit mode,
        // on server profiles as well as the main profile.
        let expanded = open.tag_select_open;
        let text_default = palette.token("--text-default");
        let text_placeholder = palette.token("--input-placeholder-text-default");
        let content = match tag {
            Some(tag) => {
                let badge = tag
                    .badge_url()
                    .and_then(|url| self.images.get(&url).cloned());
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .children(badge.map(|image| img(image).size(px(14.))))
                    .child(tinted_text(tag.tag.clone(), 12., 16., 500., text_default))
            }
            None => div().italic().child(tinted_text(
                dc_intl::t!("Pdd1nd"),
                12.,
                16.,
                400.,
                text_placeholder,
            )),
        };
        let pill_hover = palette.pill_background(true);
        // `selectButtonPill_C3qxaU`: 24 high, 8px radius, 8px in (6px for the placeholder) and 6px at the end.
        let pill = div()
            .id("profile-editor-server-tag")
            .relative()
            .h(px(24.))
            .pl(px(if placeholder { 6. } else { 8. }))
            .pr(px(6.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_1()
            .border_color(palette.token("--border-muted"))
            .bg(palette.pill_background(expanded))
            .hover(move |style| style.bg(pill_hover))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                let search = this
                    .profile_editor
                    .as_ref()
                    .map(|open| open.tag_search.clone());
                if let Some(search) = search {
                    search.update(cx, |editor, _| editor.set_text(""));
                }
                if let Some(open) = this.profile_editor.as_mut() {
                    open.tag_select_open = !open.tag_select_open;
                }
                this.profile_editor_request_tag_art();
                cx.notify();
            }))
            .flex()
            .items_center()
            .child(self.anchor_probe("profile-editor-server-tag"))
            .child(content)
            .child(div().ml(px(2.)).child(tinted_icon(
                if expanded {
                    "discover_select_chevron_up"
                } else {
                    "chevron_down"
                },
                12.,
                text_default,
            )));
        Some(pill.into_any_element())
    }

    /// `.listbox_C3qxaU` (`927071` `uk` / `685073` `gC`): `280px` searchable Server Tag menu (`240px` empty state).
    pub(super) fn profile_editor_tag_select_popout(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.profile_editor.as_ref()?;
        if !open.tag_select_open {
            return None;
        }
        let search_editor = open.tag_search.clone();
        let query = search_editor.read(cx).text().trim().to_lowercase();
        let geometry = open.geometry;
        let anchor = self
            .tip_anchors
            .borrow()
            .get("profile-editor-server-tag")
            .copied();
        let eligible = self.profile_editor_eligible_tags();
        let selected_guild = self.profile_editor_user().tag.map(|t| t.guild_id);
        let accent = color("--control-primary-background-default");

        let panel = if eligible.is_empty() {
            div()
                .id("profile-editor-server-tag-popout")
                .occlude()
                .w(px(240.))
                .p(px(12.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-surface-higher"))
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::t!("NV+MBV")),
                )
        } else {
            let filtered: Vec<_> = eligible
                .into_iter()
                .filter(|(_, name, tag, _)| {
                    query.is_empty()
                        || name.to_lowercase().contains(&query)
                        || tag.to_lowercase().contains(&query)
                })
                .collect();
            let clear_selected = selected_guild.is_none();
            let clear_row = div()
                .id("profile-editor-tag-option-none")
                .h(px(36.))
                .px(px(8.))
                .rounded(px(crate::ui::theme_radius(4.)))
                .cursor_pointer()
                .hover(|s| s.bg(color("--interactive-background-hover")))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .italic()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-default"))
                        .child(dc_intl::t!("VxdWWH")),
                )
                .when(clear_selected, |this| {
                    this.child(tinted_icon("select_check", 16., accent))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.profile_editor_pick_tag(None, cx);
                }));
            let guild_rows = filtered
                .into_iter()
                .map(|(gid, name, tag_text, badge_hash)| {
                    let selected = selected_guild == Some(gid);
                    let guild_icon = self.images.get(&format!("guild:{gid}")).cloned();
                    let acronym = self
                        .stores
                        .guilds
                        .iter()
                        .find(|g| g.id == gid)
                        .map(dc_state::Guild::acronym)
                        .unwrap_or_default();
                    let badge_url = badge_hash.map(|hash| {
                        format!("https://cdn.discordapp.com/clan-badges/{gid}/{hash}.png?size=16")
                    });
                    let badge_img = badge_url
                        .as_ref()
                        .and_then(|url| self.images.get(url).cloned());
                    let leading = div()
                        .size(px(20.))
                        .flex_none()
                        .rounded(px(crate::ui::theme_radius(6.)))
                        .overflow_hidden()
                        .bg(color("--background-surface-high"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.))
                        .text_color(color("--text-default"))
                        .child(match guild_icon {
                            Some(image) => img(image).size(px(20.)).rounded(px(crate::ui::theme_radius(6.))).into_any_element(),
                            None => div().child(crate::emoji_font::name(acronym)).into_any_element(),
                        });
                    let chip = div()
                        .h(px(20.))
                        .px(px(6.))
                        .rounded(px(crate::ui::theme_radius(4.)))
                        .bg(color("--background-mod-subtle"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .children(badge_img.map(|image| img(image).size(px(14.))))
                        .child(text(tag_text, 12., 16., 600., "--text-default"));
                    div()
                        .id(SharedString::from(format!(
                            "profile-editor-tag-option-{gid}"
                        )))
                        .h(px(36.))
                        .px(px(8.))
                        .rounded(px(crate::ui::theme_radius(4.)))
                        .cursor_pointer()
                        .hover(|s| s.bg(color("--interactive-background-hover")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(leading)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-strong"))
                                .child(name),
                        )
                        .child(chip)
                        .when(selected, |this| {
                            this.child(tinted_icon("select_check", 16., accent))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.profile_editor_pick_tag(Some(gid), cx);
                        }))
                });
            div()
                .id("profile-editor-server-tag-popout")
                .occlude()
                .w(px(280.))
                .p(px(8.))
                .rounded(px(crate::ui::theme_radius(8.)))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-surface-higher"))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .border_1()
                        .border_color(color("--input-border-default"))
                        .bg(color("--input-background-default"))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(tinted_icon("search", 16., color("--icon-subtle")))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .child(search_editor),
                        ),
                )
                .child(
                    div()
                        .id("profile-editor-server-tag-list")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(clear_row)
                        .children(guild_rows),
                )
        };
        let pos = anchor.map_or_else(
            || {
                gpui::point(
                    px(geometry.left + geometry.panel_width + geometry.padding + 16.),
                    px(geometry.top + geometry.content_top() + 300.),
                )
            },
            |bounds| gpui::point(bounds.left(), bounds.bottom() + px(4.)),
        );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(pos)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel.on_mouse_down_out(cx.listener(
                        |this, event: &gpui::MouseDownEvent, _, cx| {
                            if this
                                .tip_anchors
                                .borrow()
                                .get("profile-editor-server-tag")
                                .is_some_and(|at| at.contains(&event.position))
                            {
                                return;
                            }
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.tag_select_open = false;
                            }
                            cx.notify();
                        },
                    ))),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    /// The bar at the bottom of the stage: Nitro preview exit, or the unsaved-changes bar with Save and Reset.
    fn profile_editor_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.profile_editor.as_ref()?;
        let nitro = open.mode == Mode::Nitro;
        let changed = open.has_changes();
        if !nitro && !changed {
            return None;
        }
        let saving = open.saving.is_some();
        // 974504: Save is `disabled: !canSubmit`.
        let can_submit = self.profile_editor_can_submit();
        let save_error = (!nitro).then(|| open.error.clone()).flatten();
        let message: SharedString = if nitro {
            SharedString::from(dc_intl::tr(
                "You're previewing what your profile could look like with Nitro",
            ))
        } else if let Some(err) = save_error.as_ref() {
            SharedString::from(err.clone())
        } else {
            SharedString::from(dc_intl::tr("Careful — you have unsaved changes!"))
        };
        let message_token = if save_error.is_some() {
            "--text-feedback-critical"
        } else {
            "--text-strong"
        };
        let buttons = if nitro {
            div()
                .flex_wrap()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .id("profile-editor-exit-preview")
                        .h(px(32.))
                        .px(px(12.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .bg(color("--control-secondary-background-default"))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(text(
                            dc_intl::tr("Exit Preview"),
                            14.,
                            18.,
                            500.,
                            "--control-secondary-text-default",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(open) = this.profile_editor.as_mut() {
                                open.mode = Mode::Main;
                                open.tab = Tab::Board;
                                open.color_picker = None;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("profile-editor-bar-get-nitro")
                        .h(px(32.))
                        .px(px(12.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .bg(rgba(0xffffffff))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .child(icon("settings_nitro", 16., "--black-500"))
                        .child(text(dc_intl::tr("Get Nitro"), 14., 18., 500., "--black-500"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_nitro(cx))),
                )
        } else {
            div()
                .flex_wrap()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .id("profile-editor-reset")
                        .h(px(32.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(text(dc_intl::tr("Reset"), 14., 18., 500., "--text-strong"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.profile_editor_reset(cx);
                        })),
                )
                .child(
                    div()
                        .id("profile-editor-save")
                        .h(px(32.))
                        .px(px(12.))
                        .rounded(px(crate::ui::theme_radius(8.)))
                        .bg(color("--control-primary-background-default"))
                        .opacity(if saving || !can_submit { 0.5 } else { 1. })
                        .flex()
                        .items_center()
                        .map(|button| {
                            if can_submit {
                                button.cursor_pointer()
                            } else {
                                button.cursor_not_allowed()
                            }
                        })
                        .child(text(
                            dc_intl::tr("Save Changes"),
                            14.,
                            18.,
                            500.,
                            "--control-primary-text-default",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.profile_editor_save(cx))),
                )
        };
        let geometry = open.geometry;
        let visible_stage = if geometry.panel_over && !open.panel_collapsed {
            geometry.width - geometry.panel_width
        } else {
            geometry.content_width()
        };
        let bar_width = (visible_stage - 84.).clamp(280., 612.);
        let bar_left = ((visible_stage - bar_width) / 2.).clamp(12., 42.);
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .left(px(bar_left))
                .w(px(bar_width))
                .h(px(48.))
                .px(px(12.))
                .rounded(px(crate::ui::theme_radius(12.)))
                .backdrop_blur(px(4.))
                .bg(color("--background-surface-highest"))
                .flex()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .flex_1()
                        .child(text(message, 14., 18., 400., message_token)),
                )
                .child(buttons)
                .into_any_element(),
        )
    }

    pub(super) fn profile_editor_reset(&mut self, cx: &mut Context<Self>) {
        let me = self.stores.current_user.clone().unwrap_or_default();
        let guild = self.profile_editor.as_ref().and_then(|open| open.guild);
        let nick = guild
            .and_then(|id| self.stores.members.get(id, me.id))
            .and_then(|member| member.nick.clone());
        // A server nickname field holds the member's own nick, or nothing.
        let shown_name = match guild {
            Some(_) => nick.unwrap_or_default(),
            None => me.display_name().to_owned(),
        };
        if let Some(open) = self.profile_editor.as_mut() {
            open.pending = super::save::Pending::new(open.guild);
            open.avatar_image = None;
            open.banner_image = None;
            open.avatar_menu_open = false;
            open.banner_menu_open = false;
            open.picker = None;
            open.color_picker = None;
            open.tag_select_open = false;
            open.badge_customize_open = false;
            open.game_picker = None;
            open.widget_modal = None;
            open.widget_confirm_remove = None;
            open.board_widgets = open.saved.widgets.clone();
            open.error = None;
            open.bio_edit = super::InlineEdit::default();
            open.name_edit = super::InlineEdit::default();
            open.pronouns_edit = super::InlineEdit::default();
            let (name, pronouns, bio) =
                (open.name.clone(), open.pronouns.clone(), open.bio.clone());
            let (saved_pronouns, saved_bio) = (open.saved.pronouns.clone(), open.saved.bio.clone());
            name.update(cx, |editor, _| editor.set_text(&shown_name));
            pronouns.update(cx, |editor, _| editor.set_text(&saved_pronouns));
            bio.update(cx, |editor, _| editor.set_text(&saved_bio));
        }
        self.context.badge_display_order.clear();
        self.context.badge_hidden_badges.clear();
        self.better_image_editor_profile_discarded();
        cx.notify();
    }
}

/// The status bubble's prompts (`P2` of module 403918) in their order; one is drawn at random per open (module 645507).
const PROMPTS: [&str; 31] = [
    "What have you been playing?",
    "What have you been listening to?",
    "What have you been watching?",
    "What are you currently obsessed with?",
    "Shower thought?",
    "Today I learned...",
    "What\u{2019}s your hot take?",
    "Best dad joke?",
    "Best emoji to describe your day?",
    "What\u{2019}s the most useless talent you have?",
    "What video game item would you be?",
    "What have you been reading?",
    "Last song stuck in your head?",
    "Most used emoji lately?",
    "Best thing you ate this week?",
    "What fictional world would you live in?",
    "What's your username origin story?",
    "If your life had a theme song...",
    "Favorite collectible?",
    "Most satisfying game mechanic?",
    "Favorite NPC companion?",
    "Food you\u{2019}re craving now?",
    "Pick a mythical creature as a pet",
    "Latest hobby?",
    "Favorite anime lately?",
    "Just ranked up in...",
    "Choose your character class",
    "Hit a high score in...",
    "Just finished playing...",
    "Just finished reading...",
    "Can\u{2019}t wait for...",
];

/// `Math.floor(Math.random() * list.length)` of module 645507, from the clock's nanoseconds.
pub(in crate::ui) fn random_prompt() -> &'static str {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    PROMPTS[nanos as usize % PROMPTS.len()]
}

/// The upsell's box: 86px with its buttons in one row, as high as they need in two. The card's column is lower than
/// what is in it, so the box must not give up height.
fn upsell_box() -> gpui::Div {
    div()
        .flex_none()
        .min_h(px(86.))
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(12.))
}

#[cfg(all(test, feature = "capture"))]
mod upsell_tests {
    use super::*;

    #[gpui::test]
    fn the_upsell_keeps_its_height_in_a_low_column(cx: &mut gpui::TestAppContext) {
        for (inside, height) in [(62., 86.), (102., 122.)] {
            let (_, cx) = crate::harness::overflow::sticking_out(cx, move || {
                div()
                    .h(px(60.))
                    .flex()
                    .flex_col()
                    .child(
                        upsell_box()
                            .debug_selector(|| "upsell".into())
                            .child(div().h(px(inside)).child("1")),
                    )
                    .into_any_element()
            });
            let upsell = cx.debug_bounds("upsell").expect("the upsell");
            assert_eq!(upsell.size.height, px(height));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::profile_theme::ProfileTheme;
    use super::{PROMPTS, blend, random_prompt};
    use dc_tokens::Theme;
    use gpui::rgba;

    /// Every prompt is an en-US message, and a random one comes from the list.
    #[test]
    fn the_prompts_are_messages() {
        for prompt in PROMPTS {
            assert!(
                dc_intl::keys_of(prompt).next().is_some(),
                "{prompt:?} is not an en-US message"
            );
        }
        assert!(PROMPTS.contains(&random_prompt()));
    }

    /// Dark themes stay dark under the black 60% overlay; light themes lift under the white 60% overlay.
    #[test]
    fn the_overlay_uses_profile_theme() {
        let dark = ProfileTheme::new((0x000000, 0x000000), None, Theme::Darker, false);
        assert_eq!(blend(dark.primary, dark.overlay), rgba(0x000000ff));
        let light = ProfileTheme::new((0xffffff, 0xffffff), None, Theme::Darker, false);
        assert!(light.light());
        assert_eq!(blend(light.primary, light.overlay), rgba(0xffffffff));
    }

    #[cfg(feature = "capture")]
    fn with_editor_window(
        f: impl FnOnce(gpui::Entity<crate::ui::Root>, gpui::VisualTestContext) + Send + 'static,
    ) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut cx = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let window = cx.open_window(
                    gpui::size(gpui::px(1280.), gpui::px(720.)),
                    |_, cx| crate::ui::Root::new(requests, updates, cx),
                );
                let root = window.entity(&cx).unwrap();
                let mut vcx = gpui::VisualTestContext::from_window(window.into(), &cx);
                root.update(&mut vcx, |root, cx| {
                    root.stores.dispatch(
                        "READY",
                        &serde_json::json!({
                            "user": {
                                "id": "42",
                                "username": "tester",
                                "global_name": "Tester",
                                "premium_type": 2
                            },
                            "guilds": [],
                            "private_channels": [],
                            "user_settings_proto": ""
                        }),
                    );
                    root.stores.status = "dnd".to_owned();
                    root.open_profile_editor(cx);
                    // Provide a solid white PNG so avatar composition paints synchronously in tests.
                    let pixels = image::RgbaImage::from_pixel(
                        120,
                        120,
                        image::Rgba([255, 255, 255, 255]),
                    );
                    let mut bytes = std::io::Cursor::new(Vec::new());
                    pixels
                        .write_to(&mut bytes, image::ImageFormat::Png)
                        .unwrap();
                    let img = std::sync::Arc::new(gpui::Image::from_bytes(
                        gpui::ImageFormat::Png,
                        bytes.into_inner(),
                    ));
                    if let Some(open) = root.profile_editor.as_mut() {
                        open.avatar_image = Some(img);
                    }
                    cx.notify();
                });
                vcx.run_until_parked();
                f(root, vcx);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "capture")]
    #[test]
    fn banner_and_avatar_menus_switch_in_one_click_and_own_trigger_closes() {
        with_editor_window(|root, mut vcx| {
        let (banner_pt, banner_pencil_pt, avatar_center_pt, avatar_top_pt, name_pt) =
            root.read_with(&vcx, |root, _| {
                let g = root.profile_editor.as_ref().unwrap().geometry;
                let card_left = g.left + g.panel_width + g.padding;
                let card_top = g.top + g.content_top();
                let avatar_left = card_left + g.avatar_left();
                let avatar_top = card_top + (140. - g.avatar_size() / 2.);
                (
                    gpui::point(gpui::px(card_left + 260.), gpui::px(card_top + 40.)),
                    gpui::point(gpui::px(card_left + g.profile_width - 24.), gpui::px(card_top + 24.)),
                    gpui::point(
                        gpui::px(avatar_left + g.avatar_size() / 2.),
                        gpui::px(avatar_top + g.avatar_size() / 2.),
                    ),
                    gpui::point(
                        gpui::px(avatar_left + g.avatar_size() / 2.),
                        gpui::px(avatar_top + 20.),
                    ),
                    gpui::point(gpui::px(card_left + 60.), gpui::px(card_top + 240.)),
                )
            });

        // 1. Open banner menu, then click avatar once -> banner closes, avatar opens.
        root.update(&mut vcx, |root, cx| {
            root.profile_editor_open_banner_actions(cx);
        });
        vcx.run_until_parked();
        assert_eq!(
            root.read_with(&vcx, |r, _| {
                let o = r.profile_editor.as_ref().unwrap();
                (o.banner_menu_open, o.avatar_menu_open)
            }),
            (true, false)
        );

        vcx.simulate_click(avatar_center_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(
            root.read_with(&vcx, |r, _| {
                let o = r.profile_editor.as_ref().unwrap();
                (o.banner_menu_open, o.avatar_menu_open)
            }),
            (false, true),
            "clicking avatar while banner menu is open should switch menus in one click"
        );

        // 2. With avatar menu open, click banner once -> avatar closes, banner opens.
        vcx.simulate_click(banner_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(
            root.read_with(&vcx, |r, _| {
                let o = r.profile_editor.as_ref().unwrap();
                (o.banner_menu_open, o.avatar_menu_open)
            }),
            (true, false),
            "clicking banner while avatar menu is open should switch menus in one click"
        );

        // 3. Clicking banner's own pencil trigger closes banner menu and does not reopen it.
        vcx.simulate_click(banner_pencil_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(
            !root.read_with(&vcx, |r, _| r.profile_editor.as_ref().unwrap().banner_menu_open),
            "clicking banner pencil trigger while open should close without reopening"
        );

        // 4. Open banner menu, click top half of avatar (overlapping banner) -> switches in one click.
        vcx.simulate_click(banner_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(root.read_with(&vcx, |r, _| r.profile_editor.as_ref().unwrap().banner_menu_open));
        vcx.simulate_click(avatar_top_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(
            root.read_with(&vcx, |r, _| {
                let o = r.profile_editor.as_ref().unwrap();
                (o.banner_menu_open, o.avatar_menu_open)
            }),
            (false, true),
            "clicking top half of avatar overlapping banner should switch menus in one click"
        );

        // 5. Clicking avatar's own trigger closes avatar menu and does not reopen it.
        vcx.simulate_click(avatar_center_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(
            !root.read_with(&vcx, |r, _| r.profile_editor.as_ref().unwrap().avatar_menu_open),
            "clicking avatar trigger while open should close without reopening"
        );

        // 6. With banner menu open, clicking the display name field closes menu AND focuses field in one click.
        vcx.simulate_click(banner_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert!(root.read_with(&vcx, |r, _| r.profile_editor.as_ref().unwrap().banner_menu_open));
        vcx.simulate_click(name_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        let (banner_open, name_focused) = vcx.update(|window, cx| {
            use gpui::Focusable as _;
            let r = root.read(cx);
            let o = r.profile_editor.as_ref().unwrap();
            (o.banner_menu_open, o.name.read(cx).focus_handle(cx).is_focused(window))
        });
        assert!(!banner_open, "clicking name field should close banner menu");
        assert!(name_focused, "clicking name field should focus it in the same click");

        // 7. Other profile_editor popouts (server switcher) also let outside clicks through (265872 clickTrap: false).
        root.update(&mut vcx, |root, cx| {
            root.profile_editor.as_mut().unwrap().select_open = true;
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.simulate_click(banner_pt, gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(
            root.read_with(&vcx, |r, _| {
                let o = r.profile_editor.as_ref().unwrap();
                (o.select_open, o.banner_menu_open)
            }),
            (false, true),
            "clicking banner while server switcher popout is open should close switcher and open banner menu in one click"
        );
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn status_bubble_hugs_short_and_emoji_text_and_caps_long_text() {
        with_editor_window(|root, mut vcx| {
        let set_status = |root: &gpui::Entity<crate::ui::Root>,
                          vcx: &mut gpui::VisualTestContext,
                          text: &str,
                          emoji_name: &str| {
            root.update(vcx, |root, cx| {
                let custom = dc_proto::settings::CustomStatus {
                    text: text.to_owned(),
                    emoji_id: 0,
                    emoji_name: emoji_name.to_owned(),
                    expires_at_ms: 0,
                };
                let _ = root.stores.set_custom_status(Some(&custom), 0);
                assert_eq!(
                    root.resolve_custom_status_in(42, None).map(|s| s.text),
                    Some(text.to_owned()),
                    "custom status should be stored in settings"
                );
                cx.notify();
            });
            vcx.run_until_parked();
            root.read_with(vcx, |root, _| {
                root.tip_anchors
                    .borrow()
                    .get("profile-editor-status-bubble")
                    .copied()
                    .expect("status bubble laid out")
            })
        };

        let short = set_status(&root, &mut vcx, "Nitrous", "");
        assert!(
            short.size.width >= gpui::px(42.) && short.size.width < gpui::px(130.),
            "short status 'Nitrous' should hug its text, got {:?}",
            short.size.width
        );

        let long = set_status(
            &root,
            &mut vcx,
            "This is a very long custom status message that wraps onto two lines and stays capped",
            "",
        );
        assert!(
            long.size.width <= gpui::px(181.) && long.size.width > short.size.width,
            "long status should grow up to 181px max, got {:?} (short was {:?})",
            long.size.width,
            short.size.width
        );

        let emoji_only = set_status(&root, &mut vcx, "", "\u{1f525}");
        assert!(
            emoji_only.size.width >= gpui::px(42.) && emoji_only.size.width < gpui::px(80.),
            "emoji-only status should hug the 32px emoji, got {:?}",
            emoji_only.size.width
        );

        let emoji_short = set_status(&root, &mut vcx, "Hi", "\u{1f525}");
        assert!(
            emoji_short.size.width >= gpui::px(42.) && emoji_short.size.width < gpui::px(110.),
            "emoji + short text should hug its content, got {:?}",
            emoji_short.size.width
        );
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn avatar_veil_uses_masked_hover_frame_and_edit_buttons_match_official_32px_size() {
        with_editor_window(|root, mut vcx| {
        // Check banner edit button is 32x32 inset 8px from banner top-right (927071 uq / 514905 / 65406).
        let (banner_bounds, banner_pencil) = root.read_with(&vcx, |root, _| {
            let anchors = root.tip_anchors.borrow();
            (
                anchors.get("profile-editor-preview-banner").copied().unwrap(),
                anchors.get("profile-editor-menu-pencil").copied().unwrap(),
            )
        });
        assert_eq!(banner_pencil.size.width, gpui::px(32.));
        assert_eq!(banner_pencil.size.height, gpui::px(32.));
        assert_eq!(banner_bounds.right() - banner_pencil.right(), gpui::px(8.));
        assert_eq!(banner_pencil.top() - banner_bounds.top(), gpui::px(8.));

        // Open banner menu: popout sits 8px right of the 32x32 edit button, top-aligned (`927071` `uq`, `265872`).
        root.update(&mut vcx, |root, cx| {
            root.profile_editor_open_banner_actions(cx);
        });
        vcx.run_until_parked();
        let banner_menu_inner = root.read_with(&vcx, |root, _| {
            root.tip_anchors
                .borrow()
                .get("banner-edit-context")
                .copied()
                .expect("banner menu laid out")
        });
        // `anchor_probe` sits inside the 1px menu border.
        let banner_menu_w = banner_menu_inner.size.width + gpui::px(2.);
        assert!(
            banner_menu_w >= gpui::px(144.) && banner_menu_w <= gpui::px(320.),
            "banner menu width must follow flexible_M3qk4j (144..=320px), got {banner_menu_w:?}"
        );
        assert_eq!(
            banner_menu_inner.left() - gpui::px(1.),
            banner_pencil.right() + gpui::px(8.),
            "banner menu must sit 8px right of the banner edit button"
        );
        assert_eq!(
            banner_menu_inner.top() - gpui::px(1.),
            banner_pencil.top(),
            "banner menu must align with the top of the banner edit button"
        );

        // Open avatar menu so `.menuOpen_2IR9L0` shows the masked hover veil and centered 32x32 edit button.
        root.update(&mut vcx, |root, cx| {
            let open = root.profile_editor.as_mut().unwrap();
            open.banner_menu_open = false;
            open.avatar_menu_open = true;
            cx.notify();
        });
        vcx.run_until_parked();
        let has_masked_veil = root.read_with(&vcx, |root, _| {
            root.member_avatars.borrow().has_hover_frame_for_test(
                42,
                crate::ui::member_avatars::Size::Modal,
                "pedit-preview",
            )
        });
        assert!(
            has_masked_veil,
            "profile editor avatar veil must be composited inside member_avatars with status cutout"
        );
        let (avatar_btn, avatar_menu_inner) = root.read_with(&vcx, |root, _| {
            let anchors = root.tip_anchors.borrow();
            (
                anchors
                    .get("profile-editor-avatar-edit-button")
                    .copied()
                    .expect("avatar edit button laid out"),
                anchors
                    .get("avatar-edit-context")
                    .copied()
                    .expect("avatar menu laid out"),
            )
        });
        assert_eq!(avatar_btn.size.width, gpui::px(32.));
        assert_eq!(avatar_btn.size.height, gpui::px(32.));
        let avatar_menu_w = avatar_menu_inner.size.width + gpui::px(2.);
        assert!(
            avatar_menu_w >= gpui::px(144.) && avatar_menu_w <= gpui::px(320.),
            "avatar menu width must follow flexible_M3qk4j (144..=320px), got {avatar_menu_w:?}"
        );
        assert_eq!(
            avatar_menu_inner.left() - gpui::px(1.),
            avatar_btn.right() + gpui::px(8.),
            "avatar menu must sit 8px right of the avatar edit button"
        );
        assert_eq!(
            avatar_menu_inner.top() - gpui::px(1.),
            avatar_btn.top(),
            "avatar menu must align with the top of the avatar edit button"
        );
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn server_profile_inherits_main_profile_fields_and_isolates_overrides() {
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                // Seed Nitro account with a main avatar decoration and two guilds.
                let ready_guilds = serde_json::json!({
                    "user": {
                        "id": "42",
                        "username": "alice",
                        "global_name": "Alice",
                        "premium_type": 2,
                        "avatar_decoration_data": { "sku_id": "9001", "asset": "a_main_deco" }
                    },
                    "guilds": [
                        {
                            "id": "100",
                            "name": "Alpha",
                            "features": ["GUILD_TAGS"],
                            "profile": { "tag": "ALPH", "badge": "badge_a" },
                            "joined_at": "2024-03-10T12:00:00.000000+00:00",
                            "roles": [
                                { "id": "100", "name": "@everyone", "color": 0, "position": 0 },
                                { "id": "101", "name": "Founders", "color": 0x5865f2, "position": 2 }
                            ],
                            "members": [
                                {
                                    "user": { "id": "42", "username": "alice" },
                                    "roles": ["101"],
                                    "joined_at": "2024-03-10T12:00:00.000000+00:00"
                                }
                            ]
                        },
                        {
                            "id": "200",
                            "name": "Beta",
                            "features": [],
                            "joined_at": "2025-01-05T00:00:00.000000+00:00",
                            "roles": [{ "id": "200", "name": "@everyone", "color": 0, "position": 0 }],
                            "members": [
                                {
                                    "user": { "id": "42", "username": "alice" },
                                    "roles": [],
                                    "joined_at": "2025-01-05T00:00:00.000000+00:00"
                                }
                            ]
                        }
                    ],
                    "user_settings_proto": ""
                });
                root.stores.dispatch("READY", &ready_guilds);
                let main_profile = serde_json::json!({
                    "user_profile": {
                        "bio": "Hello [world](https://example.com)",
                        "pronouns": "he",
                        "banner": "main_banner_hash",
                        "accent_color": 0x112233,
                        "theme_colors": [0x220044, 0x110022]
                    }
                });
                root.fetched
                    .insert("profile:42".to_owned(), main_profile.clone());
                root.profile_editor_apply_profile(&main_profile, true, cx);

                // Switch to Guild 100 (no server overrides yet).
                root.profile_editor_select_guild(Some(100), cx);
                let guild_100_profile = serde_json::json!({
                    "user_profile": main_profile["user_profile"],
                    "guild_member_profile": null,
                    "guild_member": {
                        "roles": ["101"],
                        "joined_at": "2024-03-10T12:00:00.000000+00:00"
                    }
                });
                root.profile_editor_apply_profile(&guild_100_profile, true, cx);
                cx.notify();
            });
            vcx.run_until_parked();

            // Verify inheritance on Guild 100 without copying main values into server inputs or showing Reset.
            root.read_with(&vcx, |root, cx| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.guild, Some(100));
                assert_eq!(root.profile_editor_theme(), Some([0x220044, 0x110022]));
                assert!(!open.has_own_theme_colors());
                assert_eq!(open.preview_bio(), "Hello [world](https://example.com)");
                assert_eq!(open.bio.read(cx).text(), "");
                assert_eq!(open.preview_pronouns(), "he");
                assert_eq!(open.pronouns.read(cx).text(), "");
                assert_eq!(root.profile_editor_decoration_affordance(), None);
                assert!(!open.has_changes());
                // Roles anchor/chip data exists for Guild 100.
                assert!(root.stores.members.get(100, 42).is_some());
            });

            // Server Tag selector works on a server profile without dirtying guild fields.
            root.update(&mut vcx, |root, cx| {
                root.profile_editor.as_mut().unwrap().tag_select_open = true;
                cx.notify();
            });
            vcx.run_until_parked();
            root.update(&mut vcx, |root, cx| {
                root.profile_editor_pick_tag(Some(100), cx);
                let open = root.profile_editor.as_ref().unwrap();
                assert!(!open.tag_select_open);
                assert_eq!(open.pending.primary_guild_id, Some(Some(100)));
                let writes = open.pending.writes(&open.saved.equipped);
                assert_eq!(writes.len(), 1);
                assert_eq!(writes[0].route, "/users/@me/clan");
                // Clear tag change before switching servers.
                root.profile_editor_pick_tag(None, cx);
            });

            // Switch to Guild 200 with its own overrides, then reset theme -> immediately previews main theme.
            root.update(&mut vcx, |root, cx| {
                root.profile_editor_select_guild(Some(200), cx);
                let guild_200_profile = serde_json::json!({
                    "user_profile": {
                        "bio": "Hello [world](https://example.com)",
                        "pronouns": "he",
                        "theme_colors": [0x220044, 0x110022]
                    },
                    "guild_member_profile": {
                        "guild_id": "200",
                        "bio": "Beta bio",
                        "pronouns": "they",
                        "theme_colors": [0xaa0000, 0x0000aa]
                    }
                });
                root.profile_editor_apply_profile(&guild_200_profile, true, cx);
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.preview_bio(), "Beta bio");
                assert_eq!(open.bio.read(cx).text(), "Beta bio");
                assert_eq!(open.preview_pronouns(), "they");
                assert_eq!(root.profile_editor_theme(), Some([0xaa0000, 0x0000aa]));
                assert!(open.has_own_theme_colors());

                root.profile_editor_drop_theme(cx);
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.pending.theme_colors, Some(None));
                assert_eq!(root.profile_editor_theme(), Some([0x220044, 0x110022]));
                assert!(!open.has_own_theme_colors());

                // Switching back to Guild 100 isolates Guild 200's pending edits.
                root.profile_editor_select_guild(Some(100), cx);
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.guild, Some(100));
                assert_eq!(open.pending.theme_colors, None);
                assert_eq!(open.bio.read(cx).text(), "");
                assert_eq!(root.profile_editor_theme(), Some([0x220044, 0x110022]));
            });
            vcx.run_until_parked();
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn profile_theme_swatches_open_picker_and_save_on_main_and_server_profiles() {
        use super::super::colour::{SUGGESTED, Target};
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                let ready = serde_json::json!({
                    "user": {
                        "id": "42",
                        "username": "alice",
                        "global_name": "Alice",
                        "premium_type": 2
                    },
                    "guilds": [
                        {
                            "id": "100",
                            "name": "Alpha",
                            "features": [],
                            "joined_at": "2024-03-10T12:00:00.000000+00:00",
                            "roles": [{ "id": "100", "name": "@everyone", "color": 0, "position": 0 }],
                            "members": [
                                {
                                    "user": { "id": "42", "username": "alice" },
                                    "roles": [],
                                    "joined_at": "2024-03-10T12:00:00.000000+00:00"
                                }
                            ]
                        }
                    ],
                    "user_settings_proto": ""
                });
                root.stores.dispatch("READY", &ready);
                let main_profile = serde_json::json!({
                    "user_profile": {
                        "theme_colors": [0x220044, 0x110022]
                    }
                });
                root.fetched
                    .insert("profile:42".to_owned(), main_profile.clone());
                root.profile_editor_apply_profile(&main_profile, true, cx);
                cx.notify();
            });
            vcx.run_until_parked();

            let anchor = |root: &gpui::Entity<crate::ui::Root>,
                          vcx: &gpui::VisualTestContext,
                          key: &str| {
                root.read_with(vcx, |root, _| {
                    root.tip_anchors
                        .borrow()
                        .get(key)
                        .copied()
                        .unwrap_or_else(|| panic!("missing anchor {key}"))
                })
            };

            // 1. Main profile: click primary swatch -> opens Theme(0) picker 8px to its right.
            let primary_box = anchor(&root, &vcx, "profile-editor-theme-primary");
            let secondary_box = anchor(&root, &vcx, "profile-editor-theme-secondary");
            vcx.simulate_click(primary_box.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.color_picker.as_ref().map(|s| s.target),
                    Some(Target::Theme(0)),
                    "clicking primary theme box must open the primary colour picker"
                );
            });
            let popout_box = anchor(&root, &vcx, "profile-editor-colour-popout");
            assert_eq!(
                popout_box.left() - gpui::px(1.),
                primary_box.right() + gpui::px(8.),
                "theme colour popout must open 8px right of the clicked 32px swatch"
            );

            // Pick a suggested colour for Primary and verify pending change + live preview.
            let swatch2 = anchor(&root, &vcx, "colour-suggested-2");
            vcx.simulate_click(swatch2.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.pending.theme_colors,
                    Some(Some([SUGGESTED[2], 0x110022]))
                );
                assert_eq!(root.profile_editor_theme(), Some([SUGGESTED[2], 0x110022]));
                assert!(open.has_changes());
            });

            // 2. Click accent swatch while primary popout is open -> switches to Theme(1) in one click.
            vcx.simulate_click(secondary_box.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.color_picker.as_ref().map(|s| s.target),
                    Some(Target::Theme(1)),
                    "clicking accent theme box must switch to the accent colour picker"
                );
            });
            let swatch4 = anchor(&root, &vcx, "colour-suggested-4");
            vcx.simulate_click(swatch4.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.pending.theme_colors,
                    Some(Some([SUGGESTED[2], SUGGESTED[4]]))
                );
                let writes = open.pending.writes(&open.saved.equipped);
                assert_eq!(writes.len(), 1);
                assert_eq!(writes[0].method, reqwest::Method::PATCH);
                assert_eq!(writes[0].route, "/users/@me/profile");
                assert_eq!(
                    writes[0].body,
                    serde_json::json!({"theme_colors": [SUGGESTED[2], SUGGESTED[4]]})
                );
            });

            // Clicking the active swatch toggles the popout closed.
            vcx.simulate_click(secondary_box.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                assert!(
                    root.profile_editor.as_ref().unwrap().color_picker.is_none(),
                    "clicking active theme swatch again must toggle the popout closed"
                );
            });

            // 3. Server profile: switch to Guild 100 (inheriting main's saved [0x220044, 0x110022]).
            root.update(&mut vcx, |root, cx| {
                root.profile_editor_select_guild(Some(100), cx);
                let guild_profile = serde_json::json!({
                    "user_profile": { "theme_colors": [0x220044, 0x110022] },
                    "guild_member_profile": null
                });
                root.profile_editor_apply_profile(&guild_profile, true, cx);
                cx.notify();
            });
            vcx.run_until_parked();

            let srv_primary = anchor(&root, &vcx, "profile-editor-theme-primary");
            let srv_secondary = anchor(&root, &vcx, "profile-editor-theme-secondary");
            vcx.simulate_click(srv_primary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.guild, Some(100));
                assert_eq!(
                    open.color_picker.as_ref().map(|s| s.target),
                    Some(Target::Theme(0))
                );
            });
            let swatch3 = anchor(&root, &vcx, "colour-suggested-3");
            vcx.simulate_click(swatch3.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            vcx.simulate_click(srv_secondary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            let swatch0 = anchor(&root, &vcx, "colour-suggested-0");
            vcx.simulate_click(swatch0.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.pending.theme_colors,
                    Some(Some([SUGGESTED[3], SUGGESTED[0]]))
                );
                assert!(open.has_own_theme_colors());
                let writes = open.pending.writes(&open.saved.equipped);
                assert_eq!(writes.len(), 1);
                assert_eq!(writes[0].method, reqwest::Method::PATCH);
                assert_eq!(writes[0].route, "/guilds/100/profile/@me");
                assert_eq!(
                    writes[0].body,
                    serde_json::json!({"theme_colors": [SUGGESTED[3], SUGGESTED[0]]})
                );
            });

            // Server Reset Theme clears the unsaved server override and closes the theme picker.
            root.update(&mut vcx, |root, cx| {
                root.profile_editor_drop_theme(cx);
            });
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.pending.theme_colors, None);
                assert!(open.color_picker.is_none());
                assert_eq!(root.profile_editor_theme(), Some([0x220044, 0x110022]));
            });
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn profile_theme_swatches_no_nitro_server_locked_and_preview_nitro_edits_trying() {
        use super::super::colour::{SUGGESTED, Target};
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                let ready = serde_json::json!({
                    "user": {
                        "id": "42",
                        "username": "freeuser",
                        "global_name": "FreeUser",
                        "premium_type": 0
                    },
                    "guilds": [
                        {
                            "id": "100",
                            "name": "Alpha",
                            "features": [],
                            "joined_at": "2024-03-10T12:00:00.000000+00:00",
                            "roles": [{ "id": "100", "name": "@everyone", "color": 0, "position": 0 }],
                            "members": [
                                {
                                    "user": { "id": "42", "username": "freeuser" },
                                    "roles": [],
                                    "joined_at": "2024-03-10T12:00:00.000000+00:00"
                                }
                            ]
                        }
                    ],
                    "user_settings_proto": ""
                });
                root.stores.dispatch("READY", &ready);
                // Enter Preview Nitro try-it-out mode from the main profile.
                if let Some(open) = root.profile_editor.as_mut() {
                    open.mode = super::super::Mode::Nitro;
                    open.tab = super::super::Tab::Activity;
                    open.trying.set_preset(0);
                }
                cx.notify();
            });
            vcx.run_until_parked();

            let anchor = |root: &gpui::Entity<crate::ui::Root>,
                          vcx: &gpui::VisualTestContext,
                          key: &str| {
                root.read_with(vcx, |root, _| {
                    root.tip_anchors
                        .borrow()
                        .get(key)
                        .copied()
                        .unwrap_or_else(|| panic!("missing anchor {key}"))
                })
            };

            // 1. In Preview Nitro (Mode::Nitro), clicking primary and accent boxes opens the picker and
            // updates `trying` without creating any saveable pending changes.
            let try_primary = anchor(&root, &vcx, "profile-editor-theme-primary");
            let try_secondary = anchor(&root, &vcx, "profile-editor-theme-secondary");
            vcx.simulate_click(try_primary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(
                    open.color_picker.as_ref().map(|s| s.target),
                    Some(Target::Theme(0))
                );
            });
            let swatch2 = anchor(&root, &vcx, "colour-suggested-2");
            vcx.simulate_click(swatch2.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            vcx.simulate_click(try_secondary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            let swatch4 = anchor(&root, &vcx, "colour-suggested-4");
            vcx.simulate_click(swatch4.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.trying.theme_colors(), [SUGGESTED[2], SUGGESTED[4]]);
                assert_eq!(root.profile_editor_theme(), Some([SUGGESTED[2], SUGGESTED[4]]));
                assert_eq!(open.pending.theme_colors, None);
                assert!(!open.has_changes());
            });

            // 2. On a Server Profile without Nitro, Theme & Banner is locked (module 927071 lC disabled):
            // clicking the swatches does not open the picker or set pending changes.
            root.update(&mut vcx, |root, cx| {
                if let Some(open) = root.profile_editor.as_mut() {
                    open.mode = super::super::Mode::Main;
                    open.tab = super::super::Tab::Board;
                    open.color_picker = None;
                }
                root.profile_editor_select_guild(Some(100), cx);
                cx.notify();
            });
            vcx.run_until_parked();

            let locked_primary = anchor(&root, &vcx, "profile-editor-theme-primary");
            let locked_secondary = anchor(&root, &vcx, "profile-editor-theme-secondary");
            vcx.simulate_click(locked_primary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            vcx.simulate_click(locked_secondary.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            root.update(&mut vcx, |root, cx| {
                // Direct call is also guarded on Mode::Main without Nitro.
                root.profile_editor_open_theme_color(0, cx);
                let open = root.profile_editor.as_ref().unwrap();
                assert!(open.color_picker.is_none());
                assert_eq!(open.pending.theme_colors, None);
                assert!(!open.has_changes());
            });
        });
    }

    /// The name field of a server profile (module 957383 `uR`) holds only the server nickname: it starts empty with the
    /// global name as its preview, and whatever is typed, even the global name, becomes the nickname. Without Change
    /// Nickname or Manage Nicknames it takes no edits and carries the lock and the helper line.
    #[cfg(feature = "capture")]
    #[test]
    fn a_server_nickname_starts_empty_and_needs_the_nickname_permission() {
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                let nickname = dc_state::permissions::CHANGE_NICKNAME.to_string();
                for (id, everyone) in [("700", nickname.as_str()), ("800", "1024")] {
                    root.stores.dispatch(
                        "GUILD_CREATE",
                        &serde_json::json!({
                            "id": id, "name": "Server", "owner_id": "1", "channels": [],
                            "roles": [{"id": id, "name": "@everyone", "position": 0, "permissions": everyone}],
                            "members": [{"user": {"id": "42", "username": "tester"}, "roles": []}]
                        }),
                    );
                }
                root.profile_editor_select_guild(Some(700), cx);
                cx.notify();
            });
            vcx.run_until_parked();
            let name = |root: &gpui::Entity<crate::ui::Root>, vcx: &mut gpui::VisualTestContext| {
                root.read_with(vcx, |root, cx| {
                    let open = root.profile_editor.as_ref().unwrap();
                    (
                        open.name.read(cx).text().to_owned(),
                        open.pending.nickname.clone(),
                    )
                })
            };
            assert_eq!(name(&root, &mut vcx), (String::new(), None));
            assert!(vcx.debug_bounds("profile-editor-name-lock").is_none());
            assert!(vcx.debug_bounds("profile-editor-name-helper").is_none());

            let field = vcx
                .debug_bounds("profile-editor-name-box")
                .expect("the name field");
            vcx.simulate_click(field.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            vcx.simulate_input("Tester");
            vcx.run_until_parked();
            assert_eq!(
                name(&root, &mut vcx),
                ("Tester".to_owned(), Some(Some("Tester".to_owned())))
            );
            vcx.update(|window, cx| window.blur(cx));

            root.update(&mut vcx, |root, cx| {
                root.profile_editor_select_guild(Some(800), cx);
                cx.notify();
            });
            vcx.run_until_parked();
            assert!(vcx.debug_bounds("profile-editor-name-lock").is_some());
            assert!(vcx.debug_bounds("profile-editor-name-helper").is_some());
            let field = vcx
                .debug_bounds("profile-editor-name-box")
                .expect("the name field");
            vcx.simulate_click(field.center(), gpui::Modifiers::default());
            vcx.run_until_parked();
            vcx.simulate_input("Nope");
            vcx.run_until_parked();
            assert_eq!(name(&root, &mut vcx), (String::new(), None));
            let focused = vcx.update(|window, cx| {
                use gpui::Focusable as _;
                let root = root.read(cx);
                let open = root.profile_editor.as_ref().unwrap();
                open.name.read(cx).focus_handle(cx).is_focused(window)
            });
            assert!(!focused, "a disabled name field does not take focus");
        });
    }

    /// A server whose members were never loaded opens the field empty; the profile reply's member brings the
    /// nickname into it, so an edit starts from it instead of clearing it.
    #[cfg(feature = "capture")]
    #[test]
    fn the_profile_reply_fills_a_server_nickname_the_editor_did_not_know() {
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                let nickname = dc_state::permissions::CHANGE_NICKNAME.to_string();
                root.stores.dispatch(
                    "GUILD_CREATE",
                    &serde_json::json!({
                        "id": "700", "name": "Server", "owner_id": "1", "channels": [], "members": [],
                        "roles": [{"id": "700", "name": "@everyone", "position": 0, "permissions": nickname}],
                    }),
                );
                root.profile_editor_select_guild(Some(700), cx);
                cx.notify();
            });
            vcx.run_until_parked();
            let name = |root: &gpui::Entity<crate::ui::Root>, vcx: &mut gpui::VisualTestContext| {
                root.read_with(vcx, |root, cx| {
                    let open = root.profile_editor.as_ref().unwrap();
                    (
                        open.name.read(cx).text().to_owned(),
                        open.pending.nickname.clone(),
                    )
                })
            };
            assert_eq!(name(&root, &mut vcx), (String::new(), None));
            root.update(&mut vcx, |root, cx| {
                let user = serde_json::json!({"id": "42", "username": "tester"});
                root.profile_editor_apply_profile(
                    &serde_json::json!({
                        "user": user,
                        "guild_member": {"user": user, "nick": "Nick", "roles": []},
                    }),
                    false,
                    cx,
                );
            });
            vcx.run_until_parked();
            assert_eq!(name(&root, &mut vcx), ("Nick".to_owned(), None));
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn the_decoration_tile_stays_hovered_with_the_pointer_on_its_remove_button() {
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                if let Some(me) = root.stores.current_user.as_mut() {
                    me.avatar_decoration = dc_state::collectibles::AvatarDecoration::from_value(
                        &serde_json::json!({"asset": "a_test", "sku_id": "1"}),
                    )
                    .map(Box::new);
                }
                cx.notify();
            });
            vcx.run_until_parked();
            let button = vcx
                .debug_bounds("profile-editor-decoration-delete-button")
                .expect("the decoration's remove button is drawn");
            vcx.simulate_mouse_move(button.center(), None, gpui::Modifiers::none());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                assert!(root.avatar_hovered("profile-editor-tile-decoration"));
            });
        });
    }

    #[cfg(feature = "capture")]
    fn drag_editor_username(
        root: &gpui::Entity<crate::ui::Root>,
        user_id: u64,
        vcx: &mut gpui::VisualTestContext,
    ) -> (gpui::Bounds<gpui::Pixels>, String) {
        let bounds = root.read_with(vcx, |root, _| {
            root.selection
                .borrow()
                .drawn_bounds(crate::inline::profile_block(
                    user_id,
                    crate::inline::PROFILE_EDITOR,
                    crate::inline::PROFILE_USERNAME,
                ))
                .expect("profile editor username drawn")
        });
        let start = gpui::point(bounds.left() + gpui::px(1.), bounds.center().y);
        let end = gpui::point(bounds.right() - gpui::px(1.), bounds.center().y);
        vcx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), gpui::Modifiers::none());
        vcx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.run_until_parked();
        let selected = root.read_with(vcx, |root, _| root.selected_text());
        (bounds, selected)
    }

    #[cfg(feature = "capture")]
    #[test]
    fn main_profile_username_can_be_highlighted_copied_and_right_clicked() {
        with_editor_window(|root, mut vcx| {
            let (bounds, selected) = drag_editor_username(&root, 42, &mut vcx);
            assert_eq!(selected, "tester");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("tester"),
                "Ctrl+C must copy the highlighted username from the Main Profile preview"
            );

            // Right-clicking the highlighted username opens Text Actions with the selection.
            let at = gpui::point(bounds.left() + gpui::px(6.), bounds.center().y);
            vcx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            vcx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            vcx.simulate_mouse_up(at, gpui::MouseButton::Right, gpui::Modifiers::none());
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                let open = root.context.open.as_ref().expect("text actions menu opened");
                assert!(matches!(open.target, crate::ui::context_menu::Target::TextSelection));
                assert_eq!(root.context.text_selection_target.as_deref(), Some("tester"));
            });

            // Closing the editor clears the selection so stale text cannot be copied afterward.
            root.update(&mut vcx, |root, cx| root.close_profile_editor(cx));
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                assert_eq!(root.selected_text(), "");
                assert!(root.selection.borrow().anchor().is_none());
            });
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn profile_editor_username_respects_streamer_mode_privacy() {
        const USER: u64 = 990_042;
        with_editor_window(|root, mut vcx| {
            crate::notifications::set_switch("streaming_enable_streamer_mode", true, Some(USER));
            crate::notifications::set_switch(
                "streamer_mode_hide_personal_information",
                true,
                Some(USER),
            );
            root.update(&mut vcx, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &serde_json::json!({
                        "user": {
                            "id": USER.to_string(),
                            "username": "passive_platypus_28347",
                            "discriminator": "0",
                            "global_name": "CC",
                            "premium_type": 2
                        },
                        "guilds": [],
                        "private_channels": [],
                        "user_settings_proto": ""
                    }),
                );
                root.open_profile_editor(cx);
                cx.notify();
            });
            vcx.run_until_parked();

            let (_, selected) = drag_editor_username(&root, USER, &mut vcx);
            assert_eq!(selected, "p\u{2026}");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("p\u{2026}"),
                "Streamer Mode with Hide Personal Information must conceal the copied username"
            );

            crate::notifications::set_switch("streaming_enable_streamer_mode", false, Some(USER));
            crate::notifications::set_switch(
                "streamer_mode_hide_personal_information",
                false,
                Some(USER),
            );
        });
    }

    #[cfg(feature = "capture")]
    #[test]
    fn profile_editor_username_selection_preserves_editable_fields_and_server_profiles() {
        with_editor_window(|root, mut vcx| {
            root.update(&mut vcx, |root, cx| {
                let nickname = dc_state::permissions::CHANGE_NICKNAME.to_string();
                root.stores.dispatch(
                    "GUILD_CREATE",
                    &serde_json::json!({
                        "id": "700", "name": "Server", "owner_id": "1", "channels": [],
                        "members": [{"user": {"id": "42", "username": "tester"}, "nick": "ServerNick", "roles": []}],
                        "roles": [{"id": "700", "name": "@everyone", "position": 0, "permissions": nickname}],
                    }),
                );
                cx.notify();
            });
            vcx.run_until_parked();

            // Focusing an editable field (display name) still edits and copies its own selection.
            vcx.update(|window, cx| {
                use gpui::Focusable as _;
                let name = root.read(cx).profile_editor.as_ref().unwrap().name.clone();
                let focus = name.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                name.update(cx, |editor, _| {
                    editor.set_text("EditedName");
                });
            });
            vcx.run_until_parked();
            vcx.simulate_keystrokes("ctrl-a");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("EditedName"),
                "Ctrl+C in a focused inline field must copy that field's selection"
            );

            // Committing the inline edit blurs the window; highlighting and copying the username must still work.
            vcx.simulate_keystrokes("enter");
            vcx.run_until_parked();
            let (_, selected) = drag_editor_username(&root, 42, &mut vcx);
            assert_eq!(selected, "tester");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("tester"),
                "Ctrl+C must still copy the username after an inline editor blurs the window"
            );

            // Keyboard-focusing bio clears the username selection so bio keeps its own Ctrl+C routing.
            vcx.update(|window, cx| {
                use gpui::Focusable as _;
                let bio = root.read(cx).profile_editor.as_ref().unwrap().bio.clone();
                let focus = bio.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                bio.update(cx, |editor, _| {
                    editor.set_text("My bio text");
                });
            });
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                assert_eq!(root.selected_text(), "");
            });
            vcx.simulate_keystrokes("ctrl-a");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("My bio text"),
                "focusing bio must clear the preview username selection so Ctrl+C copies bio text"
            );

            // Dragging the username while bio is focused blurs bio and copies the username.
            let (_, selected) = drag_editor_username(&root, 42, &mut vcx);
            assert_eq!(selected, "tester");
            assert!(
                !vcx.update(|window, cx| root.read(cx).profile_editor_inline_focused(window, cx)),
                "dragging the username must blur the previously focused inline editor"
            );
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("tester"),
                "Ctrl+C must copy the username dragged while an inline editor was focused"
            );

            // Switching to a Server Profile clears the stale selection,
            // and the Server Profile preview also supports highlighting and copying the username.
            root.update(&mut vcx, |root, cx| {
                root.profile_editor_select_guild(Some(700), cx);
                cx.notify();
            });
            vcx.run_until_parked();
            root.read_with(&vcx, |root, _| {
                assert_eq!(root.selected_text(), "");
                let open = root.profile_editor.as_ref().unwrap();
                assert_eq!(open.guild, Some(700));
            });

            let (_, server_selected) = drag_editor_username(&root, 42, &mut vcx);
            assert_eq!(server_selected, "tester");
            vcx.simulate_keystrokes("ctrl-c");
            assert_eq!(
                vcx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some("tester"),
                "Server Profile preview must also support highlighting and copying own username"
            );
        });
    }
}
