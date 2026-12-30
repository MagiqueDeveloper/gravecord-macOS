//! The server's Members view (`/channels/{guild}/member-safety`, module 116778 with the table of module 920360): the
//! channel list's Members row replaces the chat with "Recent Members", the table of `POST /guilds/{id}/members-search`
//! with the search, Sort, Select by List and Prune the settings page has (they share `members_state`, and the table
//! of `members_table.rs`). Measured in `design/dom/channel/member-safety-darker-cozy.json`.
//!
//! The row appears when the member can reach the page (`canAccessMemberSafetyPage`: Administrator, Manage Server, Ban,
//! Kick, Timeout, Manage Roles or Manage Nicknames) on a Community server, or on one whose Members row the settings
//! page switched on (`ENABLED_MODERATION_EXPERIENCE_FOR_NON_COMMUNITY`).
//!
//! The column headers open the settings table's filter menus (`member_filters.rs`), and an empty or still-indexing
//! search shows module 920360's `R`.
//! Not drawn: the join-request tabs of a server with manual approval.

use super::{Root, color, icon};
use crate::parity::Parity;
use crate::ui::settings::client_theme::solid;
use dc_state::{Id, permissions};
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};

const MODERATION_FEATURE: &str = "ENABLED_MODERATION_EXPERIENCE_FOR_NON_COMMUNITY";
/// `canAccessMemberSafetyPage`'s permissions (module 402655); Manage Nicknames is bit 27.
const MANAGE_NICKNAMES: u64 = 1 << 27;
const REACH: [u64; 7] = [
    permissions::ADMINISTRATOR,
    permissions::MANAGE_GUILD,
    permissions::BAN_MEMBERS,
    permissions::KICK_MEMBERS,
    permissions::MODERATE_MEMBERS,
    permissions::MANAGE_ROLES,
    MANAGE_NICKNAMES,
];

impl Root {
    /// `canAccessMemberSafetyPage` and the feature that lists the row.
    pub(super) fn member_safety_listed(&self, guild: Id) -> bool {
        let Some((known, me)) = self.stores.guild(guild).zip(self.stores.me()) else {
            return false;
        };
        let reach = permissions::guild_permissions(known, me);
        REACH.iter().any(|bit| reach & bit == *bit)
            && known
                .features
                .iter()
                .any(|feature| feature == "COMMUNITY" || feature == MODERATION_FEATURE)
    }

    /// The channel list's Members row, between Events and Server Boosts.
    pub(super) fn member_safety_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let guild = self.guild?;
        if !self.member_safety_listed(guild) {
            return None;
        }
        let selected = self
            .member_view
            .as_ref()
            .is_some_and(|view| view.guild == guild);
        let tint = if selected {
            "--text-strong"
        } else {
            "--channels-default"
        };
        let density = self.ui_density();
        let row_h = density.channel_row_height();
        let space_xs = density.space_xs();
        Some(
            div()
                .flex_none()
                .h(px(row_h))
                .pt(px(1.))
                .pl(px(space_xs))
                .child(
                    div()
                        .id("channel-members")
                        .h(px(row_h - 2.))
                        .w(px(self.sidebar_row_width() + 8. - space_xs))
                        .px(px(space_xs))
                        .overflow_hidden()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(space_xs))
                        .when(selected, |this| this.bg(color("--background-mod-strong")))
                        .when(!selected, |this| {
                            this.hover(|style| style.bg(color("--background-mod-subtle")))
                        })
                        .child(icon("members_nav", 20., tint).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(16.))
                                .line_height(px(24.))
                                .font_weight(FontWeight(500.))
                                .text_color(color(if selected {
                                    "--text-strong"
                                } else {
                                    "--channels-default"
                                }))
                                .child("Members"),
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_member_view(guild, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The header and the card, in the place of the chat.
    pub(super) fn member_safety_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let layout = super::theme_layout();
        // `.header_zjGJlN` (102247): 49px plus a 1px `--app-frame-border` top border over its own background.
        let header = div()
            .flex_none()
            .relative()
            .h(px(super::channel_header_height() + 1.))
            .pt(px(1.))
            .pl(px(26.))
            .flex()
            .items_center()
            .gap(px(6.))
            // A floating-panel theme's header is a panel with a border of its own.
            .when(layout.is_none(), |header| {
                header
                    .child(super::settings::client_theme::frame_border_overlay(
                        super::settings::client_theme::BorderOver::Painted,
                    ))
                    .border_b_1()
                    .border_color(color("--background-mod-subtle"))
                    .bg(super::settings::client_theme::header_bar_background())
            })
            .child(icon("members_nav", 20., "--channels-default"))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child("Members"),
            );
        // `content_z_gUBg container_zjGJlN` in a `thin` scroller, whose 8px gutter is part of the 14px on the right.
        let body = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .bg(solid("--background-base-lower"))
            .children(self.member_view.as_ref().map(|view| {
                div()
                    .id("member-safety-scroller")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&view.state.page_scroll)
                    .child(
                        div()
                            .pt(px(16.))
                            .pb(px(16.))
                            .pl(px(16.))
                            .pr(px(14.))
                            .flex()
                            .flex_col()
                            .gap(px(24.))
                            .children(self.guild_raid_alert_banner(view.guild, "member-safety", cx))
                            .child(self.member_safety_card(view.guild, cx)),
                    )
            }))
            .children(
                self.member_view
                    .as_ref()
                    .map(|view| super::scrollbar::thin_vertical(view.state.page_scroll.clone())),
            );
        let bulk_bar = self
            .member_view
            .as_ref()
            .and_then(|v| self.member_safety_bulk_bar(v.guild, cx));
        let ban_modal = self.member_view
            .as_ref()
            .and_then(|v| self.member_safety_bulk_ban_modal(v.guild, cx));
        // midnight's `.chat_z_gUBg > .header_zjGJlN` and `.chat_z_gUBg > .scrollerBase_tqapBM`.
        if let Some(layout) = layout {
            let body = div()
                .parity("chat")
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(body)
                .children(bulk_bar)
                .children(ban_modal);
            return self.theme_page_panels(
                layout,
                header.into_any_element(),
                body.into_any_element(),
                cx,
            );
        }
        div()
            .parity("chat")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_hidden()
            .child(header)
            .child(body)
            .children(bulk_bar)
            .children(ban_modal)
            .into_any_element()
    }

    fn member_safety_card(&self, guild: Id, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .rounded(px(12.))
            .border_1()
            .border_color(gpui::rgba(0x97979f1f))
            .bg(solid("--background-base-low"))
            .flex()
            .flex_col()
            .child(self.members_card_header(guild, cx))
            .child(self.members_card_table(guild, false, cx))
            .into_any_element()
    }
}

/// Module 123393 (`useGuildJoinRequestActions`): maximum rejection reason length (`867276`).
pub(crate) const JOIN_REQUEST_REJECTION_MAX_LEN: usize = 160;

/// Module 123393 (`624458.A.updateGuildJoinRequest`): `PATCH /guilds/{guildId}/requests/{requestId}`
/// with `{ "action": "APPROVED" }`.
#[allow(dead_code)]
pub(crate) fn approve_join_request_request(guild_id: Id, request_id: Id) -> crate::net::Request {
    crate::net::Request::Rest {
        key: Some(format!("join-request:approve:{guild_id}:{request_id}")),
        method: reqwest::Method::PATCH,
        route: format!("/guilds/{guild_id}/requests/{request_id}"),
        body: Some(serde_json::json!({ "action": "APPROVED" })),
    }
}

/// Module 123393 + 867276: `PATCH /guilds/{guildId}/requests/{requestId}` with
/// `{ "action": "REJECTED", "rejection_reason"?: reason }` (clamped to 160 chars).
pub(crate) fn reject_join_request_request(
    guild_id: Id,
    request_id: Id,
    reason: Option<&str>,
) -> crate::net::Request {
    let mut body = serde_json::json!({ "action": "REJECTED" });
    if let Some(text) = reason.map(str::trim).filter(|s| !s.is_empty()) {
        let clamped: String = text.chars().take(JOIN_REQUEST_REJECTION_MAX_LEN).collect();
        body["rejection_reason"] = serde_json::Value::String(clamped);
    }
    crate::net::Request::Rest {
        key: Some(format!("join-request:reject:{guild_id}:{request_id}")),
        method: reqwest::Method::PATCH,
        route: format!("/guilds/{guild_id}/requests/{request_id}"),
        body: Some(body),
    }
}

/// Module 123393 (`624458.A.createOrEnterJoinRequestInterview`): `POST /join-requests/{requestId}/interview`.
#[allow(dead_code)]
pub(crate) fn create_join_request_interview_request(request_id: Id) -> crate::net::Request {
    crate::net::Request::Rest {
        key: Some(format!("join-request:interview:{request_id}")),
        method: reqwest::Method::POST,
        route: format!("/join-requests/{request_id}/interview"),
        body: None,
    }
}

/// Module 123393 + 867276: open Join Request rejection confirmation modal state.
#[derive(Clone, Debug)]
pub(crate) struct JoinRequestRejectModalState {
    pub guild_id: Id,
    pub request_id: Id,
    pub applicant_name: String,
    pub reason: String,
    pub submitting: bool,
}

impl Root {
    /// Renders the `123393`/`867276` Join Request rejection confirmation modal when open.
    pub(super) fn join_request_reject_modal_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.join_request_reject_modal.as_ref()?;
        let guild_id = state.guild_id;
        let request_id = state.request_id;
        let reason = state.reason.clone();
        let submitting = state.submitting;
        let title = if dc_intl::has_key("mFP/qw") {
            dc_intl::t("mFP/qw").to_owned()
        } else {
            "Reject Application".to_owned()
        };
        let reject_cta = if dc_intl::has_key("hDtbsz") {
            dc_intl::t("hDtbsz").to_owned()
        } else {
            "Reject".to_owned()
        };
        Some(
            gpui::deferred(
                div()
                    .id("join-request-reject-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x000000b8))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !submitting {
                                this.join_request_reject_modal = None;
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        div()
                            .id("join-request-reject-modal")
                            .w(px(440.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(solid("--background-surface-high"))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                div()
                                    .px(px(20.))
                                    .pt(px(20.))
                                    .pb(px(12.))
                                    .flex()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.))
                                            .child(
                                                div()
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight(700.))
                                                    .text_color(color("--text-strong"))
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .text_color(color("--text-muted"))
                                                    .child(format!(
                                                        "Applicant: {}",
                                                        state.applicant_name
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("join-request-reject-close")
                                            .size(px(28.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-subtle")))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.join_request_reject_modal = None;
                                                cx.notify();
                                            }))
                                            .child(icon("modal_close", 16., "--icon-subtle")),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(20.))
                                    .pb(px(16.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .p(px(10.))
                                            .min_h(px(72.))
                                            .rounded(px(8.))
                                            .border_1()
                                            .border_color(color("--border-normal"))
                                            .bg(color("--input-background-default"))
                                            .text_size(px(13.))
                                            .text_color(color(if state.reason.is_empty() {
                                                "--text-muted"
                                            } else {
                                                "--text-default"
                                            }))
                                            .child(if state.reason.is_empty() {
                                                "Optional rejection reason (max 160 characters)"
                                                    .to_owned()
                                            } else {
                                                state.reason.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .justify_end()
                                            .text_size(px(11.))
                                            .text_color(color("--text-muted"))
                                            .child(format!(
                                                "{}/{}",
                                                state.reason.chars().count(),
                                                JOIN_REQUEST_REJECTION_MAX_LEN
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(20.))
                                    .py(px(14.))
                                    .bg(solid("--background-base-lower"))
                                    .border_t_1()
                                    .border_color(color("--border-subtle"))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .id("join-request-reject-cancel")
                                            .h(px(36.))
                                            .px(px(14.))
                                            .rounded(px(8.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-subtle")))
                                            .flex()
                                            .items_center()
                                            .text_size(px(14.))
                                            .text_color(color("--text-default"))
                                            .child(dc_intl::t("ETE/oC"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.join_request_reject_modal = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("join-request-reject-confirm")
                                            .h(px(36.))
                                            .px(px(16.))
                                            .rounded(px(8.))
                                            .bg(color("--status-danger"))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--white"))
                                            .child(reject_cta)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this.requests.send(
                                                    reject_join_request_request(
                                                        guild_id,
                                                        request_id,
                                                        Some(&reason),
                                                    ),
                                                );
                                                this.join_request_reject_modal = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_join_request_reject(
        &mut self,
        arg: &str,
        cx: &mut Context<Self>,
    ) -> String {
        if arg.trim() == "close" {
            self.join_request_reject_modal = None;
            cx.notify();
            return "join-request-reject: closed".to_owned();
        }
        self.join_request_reject_modal = Some(JoinRequestRejectModalState {
            guild_id: self.guild.unwrap_or(1),
            request_id: 9001,
            applicant_name: "new_applicant".to_owned(),
            reason: "Please fill out all membership questions before reapplying.".to_owned(),
            submitting: false,
        });
        cx.notify();
        "join-request-reject: opened".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_reached_by_any_of_seven_permissions() {
        assert!(REACH.contains(&permissions::BAN_MEMBERS));
        assert!(REACH.contains(&MANAGE_NICKNAMES));
        assert_eq!(REACH.len(), 7);
    }

    #[test]
    fn join_request_moderation_123393_requests_and_intl() {
        assert_eq!(dc_intl::t("R0RpRX"), "Oops, something went wrong...");
        assert!(matches!(
            approve_join_request_request(10, 20),
            crate::net::Request::Rest { route, body: Some(ref b), .. }
                if route == "/guilds/10/requests/20" && b["action"] == "APPROVED"
        ));
        let long_reason = "x".repeat(200);
        let req = reject_join_request_request(10, 20, Some(&long_reason));
        let crate::net::Request::Rest {
            route,
            body: Some(b),
            ..
        } = req
        else {
            panic!("expected Rest");
        };
        assert_eq!(route, "/guilds/10/requests/20");
        assert_eq!(b["action"], "REJECTED");
        assert_eq!(
            b["rejection_reason"].as_str().unwrap().len(),
            JOIN_REQUEST_REJECTION_MAX_LEN
        );
        assert!(matches!(
            create_join_request_interview_request(20),
            crate::net::Request::Rest { route, .. } if route == "/join-requests/20/interview"
        ));
    }
}
