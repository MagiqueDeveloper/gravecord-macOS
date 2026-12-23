//! Banner, effect and frame actions for the editable card (927071, uq).
//! A server profile can inherit a picture without having a banner of its own.

use super::{Equipped, Kind, Mode, Open, Pending, Root, color};
use crate::ui::{icon, profile_art};
use dc_state::Id;
use gpui::{AnyElement, Context, FontWeight, IntoElement, MouseButton, div, prelude::*, px};
use serde_json::Value;

pub(super) fn banner_at(body: &Value, guild: Option<Id>) -> Option<&str> {
    let Some(guild) = guild else {
        return body["user_profile"]["banner"]
            .as_str()
            .or_else(|| body["user"]["banner"].as_str());
    };
    let profile = &body["guild_member_profile"];
    if profile["guild_id"].as_str()?.parse::<Id>().ok()? != guild {
        return None;
    }
    profile["banner"].as_str()
}

// 919395 Ac checks the pending choice first, including an explicit removal.
fn has_banner(pending: &Pending, saved: bool) -> bool {
    pending.banner.as_ref().map_or(saved, Option::is_some)
}

// 468450 rM cancels an unsaved upload if the profile started out empty.
fn remove_banner(pending: &mut Pending, saved: bool) {
    pending.banner = saved.then_some(None);
}

pub(super) fn equipped_at(body: &Value, guild: Option<Id>, now: f64) -> Equipped {
    let profile = match guild {
        Some(gid) => {
            let member = &body["guild_member_profile"];
            if member["guild_id"]
                .as_str()
                .and_then(|s| s.parse::<Id>().ok())
                != Some(gid)
            {
                return Equipped::default();
            }
            member
        }
        None => &body["user_profile"],
    };
    use dc_state::profile_effects::{COLLECTIBLE_PROFILE_EFFECT, Equipped as Item};
    // Older flat payloads also carry a collectibles array at the root.
    let legacy = |kind| {
        guild
            .is_none()
            .then(|| Item::collectible(&body["collectibles"], kind, now))
            .flatten()
    };
    Equipped {
        profile_effect: Item::from_section(profile, now)
            .or_else(|| legacy(COLLECTIBLE_PROFILE_EFFECT))
            .map(|effect| effect.sku_id),
        profile_frame: Item::collectible(&profile["collectibles"], 3, now)
            .or_else(|| legacy(3))
            .map(|frame| frame.sku_id),
    }
}

impl Open {
    pub(super) fn preview_equipped(&self) -> Equipped {
        Equipped {
            profile_effect: self
                .pending
                .profile_effect
                .unwrap_or(self.saved.equipped.profile_effect)
                .or(self.saved.inherited.equipped.profile_effect),
            profile_frame: self
                .pending
                .profile_frame
                .unwrap_or(self.saved.equipped.profile_frame)
                .or(self.saved.inherited.equipped.profile_frame),
        }
    }
}

/// Apply just the two edited kinds. Keep metadata for an unchanged sku,
/// including its expiry, and don't touch the other profile's collectibles.
pub(super) fn sync_equipped(root: &mut Value, section: &str, pending: &Pending) {
    use dc_state::profile_effects::COLLECTIBLE_PROFILE_EFFECT;
    let changes = [
        (COLLECTIBLE_PROFILE_EFFECT, pending.profile_effect),
        (3, pending.profile_frame),
    ];
    for (kind, change) in changes {
        let Some(sku) = change else { continue };
        if section == "user_profile"
            && let Some(list) = root["collectibles"].as_array_mut()
        {
            list.retain(|entry| entry["type"].as_i64() != Some(kind));
        }
        let profile = &mut root[section];
        if kind == COLLECTIBLE_PROFILE_EFFECT {
            profile["profile_effect"] = Value::Null;
        }
        if let Some(list) = profile["collectibles"].as_array_mut() {
            list.retain(|entry| entry["type"].as_i64() != Some(kind));
        }
        if let Some(id) = sku {
            let entry = serde_json::json!({"type":kind,"sku_id": id.to_string()});
            if let Some(list) = profile["collectibles"].as_array_mut() {
                list.push(entry);
            } else {
                profile["collectibles"] = Value::Array(vec![entry]);
            }
        }
    }
}
impl Open {
    fn had_banner(&self) -> bool {
        self.saved.banner.is_some()
            || (self.pending.banner.is_none() && self.banner_image.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    ChangeBanner,
    ChangeEffect,
    ChangeFrame,
    DropBanner(bool),
    DropEffect(bool),
    DropFrame(bool),
}

impl Item {
    fn label(self) -> &'static str {
        match self {
            Self::ChangeBanner => dc_intl::t("N0bC3P"),
            Self::ChangeEffect => dc_intl::t("/6nv6N"),
            Self::ChangeFrame => dc_intl::t("oTSa/q"),
            Self::DropBanner(false) => dc_intl::t("tT9n7D"),
            Self::DropBanner(true) => dc_intl::t("jHlJNS"),
            Self::DropEffect(false) => dc_intl::t("zUOlT6"),
            Self::DropEffect(true) => dc_intl::t("Lb7lu9"),
            Self::DropFrame(false) => dc_intl::t("8DfADq"),
            Self::DropFrame(true) => dc_intl::t("A0pzWn"),
        }
    }

    fn danger(self) -> bool {
        matches!(
            self,
            Self::DropBanner(_) | Self::DropEffect(_) | Self::DropFrame(_)
        )
    }

    fn id(self) -> &'static str {
        match self {
            Self::ChangeBanner => "change-banner",
            Self::ChangeEffect => "change-effect",
            Self::ChangeFrame => "change-frame",
            Self::DropBanner(false) => "remove-banner",
            Self::DropBanner(true) => "reset-banner",
            Self::DropEffect(false) => "remove-effect",
            Self::DropEffect(true) => "reset-effect",
            Self::DropFrame(false) => "remove-frame",
            Self::DropFrame(true) => "reset-frame",
        }
    }
}

fn actions(
    premium: bool,
    pending: &Pending,
    equipped: &Equipped,
    banner: Option<bool>,
    inherited: &Equipped,
) -> Vec<Item> {
    let mut items = Vec::new();
    let guild = pending.guild.is_some();
    if !premium && guild {
        return items;
    }
    if premium {
        items.push(Item::ChangeBanner);
    }
    items.extend([Item::ChangeEffect, Item::ChangeFrame]);
    if let Some(reset) = banner.filter(|_| premium) {
        items.push(Item::DropBanner(reset));
    }
    if pending
        .profile_effect
        .unwrap_or(equipped.profile_effect)
        .is_some()
    {
        items.push(Item::DropEffect(
            guild && inherited.profile_effect.is_some(),
        ));
    }
    if pending
        .profile_frame
        .unwrap_or(equipped.profile_frame)
        .is_some()
    {
        items.push(Item::DropFrame(guild && inherited.profile_frame.is_some()));
    }
    items
}

impl Root {
    /// Only show Reset when a server override hides a main-profile picture.
    pub(super) fn profile_editor_banner_affordance(&self) -> Option<bool> {
        let open = self.profile_editor.as_ref()?;
        if open.mode != Mode::Main
            || open.saving.is_some()
            || !self.profile_editor_premium()
            || !has_banner(&open.pending, open.had_banner())
        {
            return None;
        }
        Some(
            open.guild.is_some()
                && self
                    .editor_main_profile()
                    .and_then(|body| banner_at(body, None))
                    .is_some(),
        )
    }

    pub(super) fn editor_main_profile(&self) -> Option<&Value> {
        let me = self.stores.current_user.as_ref()?.id;
        self.fetched
            .get(&format!("profile:{me}"))
            .or_else(|| self.fetched.get(&format!("{}profile", super::FETCH_PREFIX)))
    }

    pub(super) fn profile_editor_drop_banner(&mut self, cx: &mut Context<Self>) {
        if self.profile_editor_banner_affordance().is_none() {
            return;
        }
        let Some(open) = self.profile_editor.as_mut() else {
            return;
        };
        let saved = open.had_banner();
        remove_banner(&mut open.pending, saved);
        open.banner_image = None;
        open.banner_menu_open = false;
        open.error = None;
        let guild = open.guild;
        let key = guild.map(|id| id.to_string()).unwrap_or_default();
        self.better_image_editor_note_pending("BANNER", &key, None);
        if guild.is_some()
            && let Some(me) = self.stores.current_user.as_ref().map(|user| user.id)
            && let Some(body) = self.editor_main_profile()
            && let Some((key, url)) = profile_art::banner_source(me, None, body)
        {
            self.request_image(key, url);
        }
        cx.notify();
    }

    pub(in crate::ui) fn profile_editor_open_banner_actions(&mut self, cx: &mut Context<Self>) {
        let premium = self.profile_editor_premium();
        let Some(open) = self.profile_editor.as_mut() else {
            return;
        };
        if open.saving.is_some() || open.mode != Mode::Main || (open.guild.is_some() && !premium) {
            return;
        }
        open.avatar_menu_open = false;
        open.banner_menu_open = true;
        cx.notify();
    }

    fn banner_action(&mut self, item: Item, cx: &mut Context<Self>) {
        let Some(open) = self.profile_editor.as_mut() else {
            return;
        };
        if !open.banner_menu_open || open.mode != Mode::Main || open.saving.is_some() {
            return;
        }
        open.banner_menu_open = false;
        match item {
            Item::ChangeBanner => self.profile_editor_pick_image(super::upload::Target::Banner, cx),
            Item::ChangeEffect => self.profile_editor_pick(Kind::Effect, cx),
            Item::ChangeFrame => self.profile_editor_pick(Kind::Frame, cx),
            Item::DropBanner(_) => self.profile_editor_drop_banner(cx),
            Item::DropEffect(_) => {
                open.pending.profile_effect = open.saved.equipped.profile_effect.map(|_| None);
            }
            Item::DropFrame(_) => {
                open.pending.profile_frame = open.saved.equipped.profile_frame.map(|_| None);
            }
        }
        cx.notify();
    }

    /// Both the navigator and the renderer need to agree that this is a
    /// live menu. Otherwise sync_focus drops the row on the next frame.
    pub(in crate::ui) fn profile_editor_banner_menu_open(&self) -> bool {
        self.profile_editor.as_ref().is_some_and(|open| {
            open.banner_menu_open
                && open.mode == Mode::Main
                && open.saving.is_none()
                && (open.guild.is_none() || self.profile_editor_premium())
        })
    }

    /// `t8.K` (`408278` -> `657718` `S`, `65406` `.button_F7qvhY.sm_F7qvhY.overlay-secondary_F7qvhY`,
    /// `22231` `PencilIcon`, `27989` `T["sm"] = "xs"` = 16px): 32x32 rounded-sm (8px) button with 1px
    /// border and 16px pencil, shared by `927071` `uq` (banner, `514905` `.editButton_Pi_vdk`) and
    /// `uY` (avatar, `884362` `.editButton_2IR9L0`). Outer wrapper carries the probe so border-box is 32x32.
    pub(super) fn overlay_secondary_pencil_button(
        &self,
        id: &'static str,
        aria_label: &'static str,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .aria_label(aria_label)
            .absolute()
            .size(px(32.))
            .child(self.anchor_probe(id))
            .child(
                div()
                    .id(gpui::SharedString::from(format!("{id}-face")))
                    .size_full()
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_color(color("--control-overlay-secondary-border-default"))
                    .bg(color("--control-overlay-secondary-background-default"))
                    .hover(|style| {
                        style
                            .bg(color("--control-overlay-secondary-background-hover"))
                            .border_color(color("--control-overlay-secondary-border-hover"))
                    })
                    .active(|style| {
                        style
                            .bg(color("--control-overlay-secondary-background-active"))
                            .border_color(color("--control-overlay-secondary-border-active"))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        "clips_pencil",
                        16.,
                        "--control-overlay-secondary-text-default",
                    )),
            )
    }

    /// Official `oX.W` (`165862`, `476662` `.menu_M3qk4j.flexible_M3qk4j` / `.scroller_M3qk4j`):
    /// 144..=320px width hugging its widest row, 8px padding, 8px radius, 1px menu border,
    /// `--background-surface-higher` + theme surface, `shadow_high`, 0px row gap.
    pub(super) fn profile_editor_menu_box(
        &self,
        id: &'static str,
        aria_label: &'static str,
        labels: &[&str],
        window: &gpui::Window,
    ) -> gpui::Stateful<gpui::Div> {
        let widest = labels
            .iter()
            .map(|label| crate::ui::menu::menu_label_width(window, label) + 16.)
            .fold(0.0_f32, f32::max);
        let width = crate::ui::menu::flexible_width(widest);
        div()
            .id(id)
            .aria_label(aria_label)
            .occlude()
            .w(px(width))
            .p(px(8.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_1()
            .border_color(color(crate::ui::settings::client_theme::menu_border()))
            .bg(color("--background-surface-higher"))
            .when_some(
                crate::ui::theme_interactions::Popup::Menu.surface(),
                |menu, surface| surface.paint(menu),
            )
            .shadow(vec![crate::ui::shadow_high()])
            .flex()
            .flex_col()
            .child(self.anchor_probe(id))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
    }

    /// Official `oK.Dr` (`477782`, `476662` `.item_M3qk4j`, `736541` `body-sm/medium_RAOoio`):
    /// `min-height: 32px`, `padding: 8px`, `border-radius: 2px` -> `4px` on hover/active, 14/18px 500.
    pub(super) fn profile_editor_menu_row(
        &self,
        id: &'static str,
        label: &'static str,
        danger: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover_bg = if danger {
            "--background-feedback-mod-critical"
        } else {
            "--interactive-background-hover"
        };
        let active_bg = if danger {
            "--background-feedback-mod-critical"
        } else {
            "--background-mod-subtle"
        };
        let row = div()
            .id(id)
            .min_h(px(32.))
            .p(px(8.))
            .flex()
            .items_center()
            .rounded(px(crate::ui::theme_radius(2.)))
            .cursor_pointer()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(500.))
            .text_color(color(if danger {
                "--text-feedback-critical"
            } else {
                "--text-strong"
            }))
            .hover(move |style| style.bg(color(hover_bg)).rounded(px(crate::ui::theme_radius(4.))))
            .active(move |style| style.bg(color(active_bg)).rounded(px(crate::ui::theme_radius(4.))))
            .child(div().flex_1().min_w(px(0.)).truncate().child(label))
            .on_click(cx.listener(on_click));
        self.menu_stop(row, id, color(hover_bg), cx)
            .into_any_element()
    }

    pub(super) fn profile_editor_banner_actions(
        &self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.profile_editor.as_ref()?;
        if !self.profile_editor_banner_menu_open() {
            return None;
        }
        let items = actions(
            self.profile_editor_premium(),
            &open.pending,
            &open.saved.equipped,
            self.profile_editor_banner_affordance(),
            &open.saved.inherited.equipped,
        );
        if items.is_empty() {
            return None;
        }
        // `927071` `uq` -> `nE.Y` (`265872`): `position: "right", align: "top", spacing: 8` on the 32x32 edit button.
        let anchors = self.tip_anchors.borrow();
        let origin = if let Some(btn) = anchors.get("profile-editor-menu-pencil").copied() {
            gpui::point(btn.right() + px(8.), btn.top())
        } else {
            let at = anchors.get("profile-editor-preview-banner").copied()?;
            gpui::point(at.right(), at.top() + px(8.))
        };
        drop(anchors);
        let labels: Vec<&str> = items.iter().map(|item| item.label()).collect();
        let menu = self
            .profile_editor_menu_box("banner-edit-context", dc_intl::t("FzU73A"), &labels, window)
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                // `265872` `clickTrap: false`: close and let the press reach whatever was clicked.
                if let Some(open) = this.profile_editor.as_mut() {
                    open.banner_menu_open = false;
                    open.banner_menu_dismissed_down = true;
                }
                let entity = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = entity.update(cx, |this, _| {
                        if let Some(open) = this.profile_editor.as_mut() {
                            open.banner_menu_dismissed_down = false;
                        }
                    });
                });
                cx.notify();
            }))
            .children(items.into_iter().map(|item| {
                self.profile_editor_menu_row(
                    item.id(),
                    item.label(),
                    item.danger(),
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.banner_action(item, cx);
                    },
                    cx,
                )
            }));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(origin)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    /// In edit mode the banner itself accepts either mouse button (uq's
    /// onMouseDown). Keep the Nitro trial and locked server paths separate.
    pub(super) fn profile_editor_banner_control(
        &self,
        tile: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let opened = self.profile_editor_banner_menu_open();
        const TRIGGER: &str = "profile-editor-banner-actions";
        let group = "profile-editor-preview-banner-group";
        let pencil = self
            .overlay_secondary_pencil_button("profile-editor-menu-pencil", dc_intl::t("FzU73A"))
            .right(px(8.))
            .top(px(8.));
        crate::ui::keyboard::ring_when_focused(tile)
            .track_focus(&self.stop(TRIGGER, cx).tab_index(0).tab_stop(true))
            .aria_label(dc_intl::t("FzU73A"))
            .child(self.anchor_probe("profile-editor-preview-banner"))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_t(px(crate::ui::theme_radius(16.)))
                    .bg(color("--opacity-black-40"))
                    .when(!opened, |s| {
                        s.opacity(0.).group_hover(group, |s| s.opacity(1.))
                    }),
            )
            .child(pencil.when(!opened, |s| {
                s.opacity(0.).group_hover(group, |s| s.opacity(1.))
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(open) = this.profile_editor.as_mut() {
                        open.avatar_menu_dismissed_down = false;
                        if std::mem::take(&mut open.banner_menu_dismissed_down) {
                            return;
                        }
                    }
                    window.focus(&this.stop(TRIGGER, cx), cx);
                    this.profile_editor_open_banner_actions(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(open) = this.profile_editor.as_mut() {
                        open.avatar_menu_dismissed_down = false;
                        if std::mem::take(&mut open.banner_menu_dismissed_down) {
                            return;
                        }
                    }
                    window.focus(&this.stop(TRIGGER, cx), cx);
                    this.profile_editor_open_banner_actions(cx);
                }),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                    this.profile_editor_open_banner_actions(cx);
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::profile_editor::{Saved, apply_saved_to_profile_json, save::Picked};
    use serde_json::json;

    fn upload() -> Picked {
        Picked {
            image_uri: "data:image/png;base64,AA==".into(),
            description: None,
            avatar_id: None,
        }
    }

    #[test]
    fn removing_a_new_banner_cancels_an_upload_but_removing_a_saved_one_sends_null() {
        let mut changes = Pending::new(None);
        assert!(!has_banner(&changes, false));
        changes.banner = Some(Some(upload()));
        assert!(has_banner(&changes, false));
        remove_banner(&mut changes, false);
        assert!(changes.is_empty());
        assert!(changes.writes(&Equipped::default()).is_empty());

        assert!(has_banner(&changes, true));
        changes.banner = Some(Some(upload()));
        remove_banner(&mut changes, true);
        assert!(!has_banner(&changes, true));
        let requests = changes.writes(&Equipped::default());
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].route, "/users/@me/profile");
        assert_eq!(requests[0].body, json!({"banner":null}));
    }

    #[test]
    fn reset_changes_only_the_selected_server_and_main_removal_clears_both_cached_sources() {
        let mut body = json!({
            "user":{"banner":"global"},
            "user_profile":{"banner":"global","accent_color":123},
            "guild_member_profile":{"guild_id":"9","banner":"server"}
        });
        assert_eq!(banner_at(&body, None), Some("global"));
        assert_eq!(banner_at(&body, Some(9)), Some("server"));
        assert_eq!(banner_at(&body, Some(8)), None);
        let mut server = Pending::new(Some(9));
        remove_banner(&mut server, true);
        let req = server.profile_write(&Equipped::default()).unwrap();
        assert_eq!(req.route, "/guilds/9/profile/@me");
        assert_eq!(req.body, json!({"banner":null}));
        apply_saved_to_profile_json(&mut body, Some(9), &server, &Saved::default(), &None);
        assert_eq!(banner_at(&body, Some(9)), None);
        assert_eq!(banner_at(&body, None), Some("global"));
        assert_eq!(body["user"]["banner"], "global");
        let mut main = Pending::new(None);
        remove_banner(&mut main, true);
        apply_saved_to_profile_json(&mut body, None, &main, &Saved::default(), &None);
        assert_eq!(banner_at(&body, None), None);
        assert!(body["user"]["banner"].is_null());
        assert_eq!(body["user_profile"]["accent_color"], 123);
    }

    #[test]
    fn inherited_items_are_previewed_but_are_not_server_overrides() {
        let body = json!({
            "user_profile":{"banner":"global","profile_effect":{"id":"10"},"collectibles":[{"type":3,"sku_id":"4"}]},
            "guild_member_profile":{"guild_id":"9","collectibles":[]}
        });
        let inherited = equipped_at(&body, None, 0.);
        assert_eq!(
            inherited,
            Equipped {
                profile_effect: Some(10),
                profile_frame: Some(4)
            }
        );
        let own = equipped_at(&body, Some(9), 0.);
        assert_eq!(own, Equipped::default());
        let mut changes = Pending::new(Some(9));
        assert!(!has_banner(&changes, banner_at(&body, Some(9)).is_some()));
        assert_eq!(
            actions(true, &changes, &own, None, &inherited),
            [Item::ChangeBanner, Item::ChangeEffect, Item::ChangeFrame]
        );
        assert!(actions(false, &changes, &own, None, &inherited).is_empty());
        changes.profile_frame = Some(Some(2));
        let choices = actions(true, &changes, &own, Some(true), &inherited);
        assert_eq!(
            choices[3..],
            [Item::DropBanner(true), Item::DropFrame(true)]
        );
        assert_eq!(choices[3].id(), "reset-banner");
        let main = Pending::default();
        let free = actions(false, &main, &inherited, None, &Equipped::default());
        assert_eq!(
            free,
            [
                Item::ChangeEffect,
                Item::ChangeFrame,
                Item::DropEffect(false),
                Item::DropFrame(false)
            ]
        );
        let paid = actions(true, &main, &inherited, Some(false), &Equipped::default());
        assert_eq!(paid[3], Item::DropBanner(false));
        assert_eq!(paid[3].id(), "remove-banner");
    }

    #[test]
    fn removal_preserves_other_items_and_cannot_resurrect_an_expired_or_legacy_effect() {
        let mut profile = json!({
            "user_profile":{"collectibles":[
                 {"type":1,"sku_id":"6","expires_at":"2020-01-01T00:00:00Z"},
                 {"type":3,"sku_id":"7","expires_at":"2099-01-01T00:00:00Z"},
                 {"type":12,"sku_id":"13"}
            ]},
            "guild_member_profile":{"guild_id":"9","profile_effect":{"id":"8"}}
        });
        let now = 1_790_000_000_000.;
        assert_eq!(
            equipped_at(&profile, None, now),
            Equipped {
                profile_effect: None,
                profile_frame: Some(7)
            }
        );
        profile["user_profile"]["profile_effect"] = json!({"id":"90"});
        profile["collectibles"] = json!([{"type":1,"sku_id":"10"}]);
        let mut pending = Pending::new(None);
        pending.profile_effect = Some(None);
        apply_saved_to_profile_json(&mut profile, None, &pending, &Saved::default(), &None);
        assert_eq!(equipped_at(&profile, None, now).profile_effect, None);
        assert_eq!(equipped_at(&profile, Some(9), now).profile_effect, Some(8));
        assert_eq!(
            profile["user_profile"]["collectibles"][0]["expires_at"],
            "2099-01-01T00:00:00Z"
        );
        assert_eq!(profile["user_profile"]["collectibles"][1]["type"], 12);
        pending.profile_effect = Some(Some(55));
        apply_saved_to_profile_json(&mut profile, None, &pending, &Saved::default(), &None);
        assert_eq!(
            equipped_at(&profile, None, now),
            Equipped {
                profile_effect: Some(55),
                profile_frame: Some(7)
            }
        );
    }
}
