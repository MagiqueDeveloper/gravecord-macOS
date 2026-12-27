//! What keeps the current user out of the hub's rankings (modules 606072 and 77915), and the two dialogs that change
//! it: activity sharing (module 499334) and the music contribution (module 70111).

use super::super::modal::{self, Tone};
use super::super::{Root, color, settings};
use super::Modal;
use dc_proto::settings::ACTIVITY_RESTRICTED_GUILDS;
use dc_state::Id;
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px};
use serde_json::Value;

pub(super) const PERSONALIZATION: &str = "personalization";
const ACTIVITY_SHARING: &str = "activity_privacy_setting";
/// `MVz.DATA_USED_FOR_RECOMMENDED` of module 652215.
const PERSONALIZATION_ARTICLE: &str =
    "https://support.discord.com/hc/en-us/articles/21865322754327";
const SPOTIFY: &str = "spotify";

/// `v` of module 606072.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Requirement {
    ActivitySharing,
    Personalization,
    All,
}

/// `T4` of module 606072.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sharing {
    pub activity: bool,
    pub in_guild: bool,
    /// `None` until the consents are here.
    pub personalization: Option<bool>,
}

impl Sharing {
    /// Nothing is asked of the user before their consents are known.
    pub fn requirement(self) -> Option<Requirement> {
        let personalization = self.personalization?;
        match (self.activity && self.in_guild, personalization) {
            (false, false) => Some(Requirement::All),
            (false, true) => Some(Requirement::ActivitySharing),
            (true, false) => Some(Requirement::Personalization),
            (true, true) => None,
        }
    }
}

/// `B6` and `WK` of module 77915: a linked Spotify account that still works, and one shown as the status.
fn spotify_state(connections: &[Value]) -> (bool, bool) {
    let flag = |value: &Value| value.as_bool().unwrap_or(value.as_i64() == Some(1));
    let accounts = || {
        connections
            .iter()
            .filter(|item| item["type"] == SPOTIFY && !flag(&item["revoked"]))
    };
    (
        accounts().next().is_some(),
        accounts().any(|item| flag(&item["show_activity"])),
    )
}

/// A row of these dialogs (`layoutItem` of module 528689): a title and a description beside its control.
fn row(title: SharedString, description: Option<AnyElement>, control: AnyElement) -> gpui::Div {
    div()
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .child(title),
                )
                .children(description.map(|description| {
                    div()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-subtle"))
                        .child(description)
                })),
        )
        .child(div().flex_none().child(control))
}

impl Root {
    pub(super) fn server_hub_sharing(&self, guild: Id) -> Sharing {
        Sharing {
            activity: self.pref_on(ACTIVITY_SHARING, true),
            in_guild: !self
                .stores
                .proto_ids(&ACTIVITY_RESTRICTED_GUILDS)
                .contains(&guild),
            personalization: self.stores.consents.get(PERSONALIZATION).copied(),
        }
    }

    /// Whether a Spotify account is linked, and whether it is shown as the status.
    pub(super) fn hub_spotify(&self) -> (bool, bool) {
        spotify_state(self.settings_extra.connections.as_deref().unwrap_or(&[]))
    }

    /// `isContributing` of module 77915.
    pub(super) fn hub_music_contributes(&self, guild: Id) -> bool {
        let sharing = self.server_hub_sharing(guild);
        self.hub_spotify().1 && sharing.in_guild && sharing.personalization == Some(true)
    }

    /// `ey` of module 220744.
    pub(super) fn open_activity_sharing(
        &mut self,
        guild: Id,
        requirement: Requirement,
        description: &str,
        cx: &mut Context<Self>,
    ) {
        self.server_hub.modal = Some(Modal::Sharing {
            guild,
            requirement,
            description: description.to_owned(),
        });
        cx.notify();
    }

    pub(super) fn open_music_sharing(
        &mut self,
        guild: Id,
        widget_name: String,
        cx: &mut Context<Self>,
    ) {
        self.server_hub.modal = Some(Modal::Music { guild, widget_name });
        cx.notify();
    }

    fn activity_sharing_row(&self, cx: &mut Context<Self>) -> AnyElement {
        row(
            dc_intl::t("WhdCGP").into(),
            Some(dc_intl::t("UQ9RHJ").into_any_element()),
            settings::plain_switch_with(
                "server-hub-share-activity".into(),
                self.pref_on(ACTIVITY_SHARING, true),
                false,
                |this, _, _| this.toggle_pref(ACTIVITY_SHARING, true),
                cx,
            )
            .into_any_element(),
        )
        .into_any_element()
    }

    /// `F6` of module 606072: the server's own switch, with the server's name under `title`.
    fn guild_sharing_row(
        &self,
        guild: Id,
        title: &'static str,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        row(
            title.into(),
            self.stores
                .guild(guild)
                .map(|guild| guild.name.clone().into_any_element()),
            settings::plain_switch_with(
                "server-hub-share-guild".into(),
                self.server_hub_sharing(guild).in_guild,
                disabled,
                move |this, on, _| this.activity_guild_toggled(guild, on),
                cx,
            )
            .into_any_element(),
        )
        .into_any_element()
    }

    fn personalization_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let (mut before, mut link) = (String::new(), String::new());
        for (text, tag) in dc_intl::format_runs("2SiYln", &[]) {
            if tag.is_some() {
                link += &text;
            } else {
                before += &text;
            }
        }
        row(
            dc_intl::t("MNKzyg").into(),
            Some(self.text_with_link(
                "server-hub-personalization-help",
                &before,
                &link,
                "",
                cx,
                |this, cx| this.follow_untrusted_link(PERSONALIZATION_ARTICLE, cx),
            )),
            settings::plain_switch_with(
                "server-hub-personalization".into(),
                self.stores
                    .consents
                    .get(PERSONALIZATION)
                    .copied()
                    .unwrap_or(false),
                false,
                |this, on, _| this.personalization_toggled(on),
                cx,
            )
            .into_any_element(),
        )
        .into_any_element()
    }

    fn sharing_modal(
        title: &'static str,
        subtitle: String,
        rows: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        modal::render(
            modal::Spec {
                id: "server-hub-sharing",
                title: title.into(),
                subtitle: Some(subtitle.into_any_element()),
                body: Some(div().flex().flex_col().children(rows).into_any_element()),
                buttons: Vec::new(),
                close: Box::new(|this, _, cx| {
                    this.close_server_hub_modal();
                    cx.notify();
                }),
            },
            cx,
        )
    }

    pub(super) fn activity_sharing_modal(
        &self,
        guild: Id,
        requirement: Requirement,
        description: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        if requirement != Requirement::Personalization {
            let disabled = !self.pref_on(ACTIVITY_SHARING, true);
            rows.push(self.activity_sharing_row(cx));
            rows.push(self.guild_sharing_row(guild, dc_intl::t("eZhXQa"), disabled, cx));
        }
        if requirement != Requirement::ActivitySharing {
            rows.push(self.personalization_row(cx));
        }
        Self::sharing_modal(dc_intl::t("3LJ1u9"), description.to_owned(), rows, cx)
    }

    pub(super) fn music_sharing_modal(
        &self,
        guild: Id,
        widget_name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (connected, shown) = self.hub_spotify();
        let account = if connected {
            div()
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-default"))
                .child(dc_intl::t("LV+CXH"))
                .into_any_element()
        } else {
            modal::small_footer_button(
                modal::button(
                    "server-hub-connect-spotify",
                    dc_intl::t("V5eNx6"),
                    Tone::Secondary,
                    |this, _, cx| this.connection_authorize(SPOTIFY, cx),
                ),
                cx,
            )
        };
        let rows = vec![
            row(
                dc_intl::t("B39UTK").into(),
                Some(dc_intl::t("bZ0yGQ").into_any_element()),
                account,
            )
            .into_any_element(),
            row(
                dc_intl::format("6u6J0q", &[("platform", "Spotify".into())]).into(),
                None,
                settings::plain_switch_with(
                    "server-hub-spotify-status".into(),
                    shown,
                    !connected,
                    |this, on, cx| this.spotify_activity_toggled(on, cx),
                    cx,
                )
                .into_any_element(),
            )
            .into_any_element(),
            self.guild_sharing_row(guild, dc_intl::t("FoqwvH"), false, cx),
            self.personalization_row(cx),
        ];
        Self::sharing_modal(
            dc_intl::t("WhdCGP"),
            dc_intl::format("BeCUHZ", &[("widgetName", widget_name.to_owned().into())]),
            rows,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sharing(activity: bool, in_guild: bool, personalization: Option<bool>) -> Sharing {
        Sharing {
            activity,
            in_guild,
            personalization,
        }
    }

    #[test]
    fn only_what_is_missing_is_asked_for() {
        assert_eq!(sharing(true, true, None).requirement(), None);
        assert_eq!(sharing(false, false, None).requirement(), None);
        assert_eq!(sharing(true, true, Some(true)).requirement(), None);
        assert_eq!(
            sharing(true, false, Some(true)).requirement(),
            Some(Requirement::ActivitySharing)
        );
        assert_eq!(
            sharing(true, true, Some(false)).requirement(),
            Some(Requirement::Personalization)
        );
        assert_eq!(
            sharing(false, true, Some(false)).requirement(),
            Some(Requirement::All)
        );
    }

    #[test]
    fn a_revoked_spotify_account_does_not_count() {
        assert_eq!(spotify_state(&[]), (false, false));
        let account = |revoked: bool, shown: bool| json!({"type": "spotify", "id": "a", "revoked": revoked, "show_activity": shown});
        assert_eq!(spotify_state(&[account(true, true)]), (false, false));
        assert_eq!(spotify_state(&[account(false, false)]), (true, false));
        assert_eq!(
            spotify_state(&[json!({"type": "steam", "id": "b"}), account(false, true)]),
            (true, true)
        );
    }
}
