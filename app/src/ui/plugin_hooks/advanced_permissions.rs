//! AdvancedPermissions (Equicord `src/equicordplugins/advancedPermissions/index.tsx`, GPL-3.0-or-later): a channel's
//! Permissions page always shows the advanced permissions, without their header, and the simplified card (Private
//! Channel) goes, folds under a "Simplified permissions" header, or stays, as `simplifiedCard` says.

use super::super::{Root, color};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

const ID: &str = "AdvancedPermissions";

/// `simplifiedCard`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum SimplifiedCard {
    Hide,
    /// Folds; true while it starts folded (`collapsedByDefault`).
    Collapse(bool),
    Show,
}

impl SimplifiedCard {
    fn of(mode: &str, collapsed: bool) -> Self {
        match mode {
            "collapse" => Self::Collapse(collapsed),
            "show" => Self::Show,
            _ => Self::Hide,
        }
    }

    /// Whether the card is on the page, `opened` being what the user last chose on its header.
    fn shown(self, opened: Option<bool>) -> bool {
        match self {
            Self::Hide => false,
            Self::Collapse(collapsed) => opened.unwrap_or(!collapsed),
            Self::Show => true,
        }
    }
}

/// What the plugin does with the simplified card, `None` while it is off.
pub(in crate::ui) fn simplified_card() -> Option<SimplifiedCard> {
    crate::plugin_on!("AdvancedPermissions").then(|| {
        crate::plugins::with(|state| {
            SimplifiedCard::of(
                state.value(ID, "simplifiedCard").as_str().unwrap_or("hide"),
                state.value(ID, "collapsedByDefault") == serde_json::Value::Bool(true),
            )
        })
    })
}

impl Root {
    /// Whether the simplified card is drawn: always while the plugin is off.
    pub(in crate::ui) fn simplified_permissions_shown(&self, card: Option<SimplifiedCard>) -> bool {
        let opened = self
            .channel_settings
            .as_ref()
            .and_then(|settings| settings.simplified_open);
        card.is_none_or(|card| card.shown(opened))
    }

    /// `CollapsibleCard`'s header.
    pub(in crate::ui) fn simplified_permissions_header(
        &self,
        card: Option<SimplifiedCard>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !matches!(card, Some(SimplifiedCard::Collapse(_))) {
            return None;
        }
        let open = self.simplified_permissions_shown(card);
        Some(
            div()
                .id("channel-permissions-simplified")
                .mt(px(16.))
                .mb(px(16.))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(dc_intl::tr("Simplified permissions")),
                )
                .child(
                    gpui::svg()
                        .path("icons/chevron_right_20.svg")
                        .size(px(20.))
                        .text_color(color("--text-strong"))
                        .when(!open, |this| {
                            this.with_transformation(gpui::Transformation::rotate(gpui::radians(
                                3. * std::f32::consts::FRAC_PI_2,
                            )))
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(settings) = this.channel_settings.as_mut() {
                        settings.simplified_open = Some(!open);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_simplified_card_goes_folds_or_stays() {
        assert!(!SimplifiedCard::of("hide", false).shown(Some(true)));
        assert!(SimplifiedCard::of("show", true).shown(Some(false)));
        let folded = SimplifiedCard::of("collapse", true);
        assert!(!folded.shown(None));
        assert!(folded.shown(Some(true)));
        assert!(SimplifiedCard::of("collapse", false).shown(None));
    }
}
