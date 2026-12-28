//! The violations under the Account Standing track (`te` of module 37380): one drawer of active and one of expired
//! classifications, three rows at a time, each row opening the Violation Detail modal (module 163002). They come with
//! the standing in the answer of `GET /safety-hub/@me` (`Yn` of module 308645).

use super::account_nested::{SAFETY_HUB_KEY, standing_request};
use super::{color, mask_icon};
use crate::ui::suspended_safety_hub::{BannerKind, status_banner, violation_text};
use crate::ui::violation_detail::{ViolationAppealState, ViolationDetailModal, ViolationOrigin};
use crate::ui::{Root, icon};
use dc_intl::Arg;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, IntoElement, SharedString, StyledText, div,
    prelude::*, px,
};
use serde_json::Value;

const DAY_MS: i64 = 86_400_000;
/// `A` of module 393033: how long a classification can be appealed.
const APPEAL_WINDOW_MS: i64 = 182 * DAY_MS;
/// Rows a drawer shows at first and adds with each "Show more".
const PAGE: usize = 3;
/// `X2.BAN` of module 739010.
const ACTION_BAN: u64 = 0;
/// `Il.IN_APP` of module 739010.
const INGESTION_IN_APP: u64 = 2;
/// `Wi.REVIEW_PENDING` of module 739010.
const REVIEW_PENDING: u64 = 1;

/// One drawer: whether it is open, and the rows shown past the first page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) struct Drawer {
    pub open: bool,
    pub more: usize,
}

/// The two drawers of the open Account Standing panel, and the classification a notice asked to show before the
/// answer that holds it came.
#[derive(Debug, Default)]
pub(in crate::ui) struct State {
    pub active: Drawer,
    pub expired: Drawer,
    pub wanted: Option<String>,
}

/// One classification of the answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Violation {
    pub id: String,
    pub description: String,
    pub origin: ViolationOrigin,
    pub guild_name: Option<String>,
    /// When it was made, from its id.
    pub at_ms: i64,
    pub expired: bool,
}

fn made_at(id: &str) -> i64 {
    id.parse::<u64>()
        .map_or(0, |id| dc_state::read_state::snowflake_ms(id) as i64)
}

fn origin_of(classification: &Value) -> ViolationOrigin {
    match &classification["guild_metadata"] {
        Value::Null => ViolationOrigin::User,
        // `Z9.OWNER` of module 739010.
        guild if guild["member_type"].as_u64() == Some(1) => ViolationOrigin::OwnedGuild,
        _ => ViolationOrigin::JoinedGuild,
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// `classifications` and `guild_classifications` of the answer, in that order.
fn classifications(body: &Value) -> impl Iterator<Item = &Value> {
    ["classifications", "guild_classifications"]
        .into_iter()
        .filter_map(|list| body[list].as_array())
        .flatten()
}

/// `o` of module 985481: the answer's violations, the newest first; `CI` and `XK` part them at `max_expiration_time`.
pub(in crate::ui) fn violations_of(body: &Value, now_ms: i64) -> Vec<Violation> {
    let mut found: Vec<Violation> = classifications(body)
        .filter_map(|entry| {
            let id = text(&entry["id"])?;
            let until = entry["max_expiration_time"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map_or(0, |at| at.timestamp_millis());
            Some(Violation {
                at_ms: made_at(&id),
                id,
                description: text(&entry["description"]).unwrap_or_default(),
                origin: origin_of(entry),
                guild_name: text(&entry["guild_metadata"]["name"]),
                expired: until <= now_ms,
            })
        })
        .collect();
    found.sort_by_key(|violation| std::cmp::Reverse(violation.at_ms));
    found
}

/// What the Violation Detail modal shows of classification `id` (`ie` of module 163002).
pub(in crate::ui) fn detail_of(
    body: &Value,
    id: &str,
    now_ms: i64,
) -> Option<ViolationDetailModal> {
    let entry = classifications(body).find(|entry| entry["id"].as_str() == Some(id))?;
    let actions = entry["actions"].as_array().map_or(&[][..], Vec::as_slice);
    // `$r` of module 393033: a ban and an indefinite suspension have no end to name.
    let endless = entry["has_indefinite_suspension"].as_bool() == Some(true)
        || actions
            .iter()
            .any(|action| action["action_type"].as_u64() == Some(ACTION_BAN));
    let appeal = if !entry["appeal_status"].is_null() {
        ViolationAppealState::Appealed
    } else if now_ms - made_at(id) > APPEAL_WINDOW_MS {
        ViolationAppealState::Expired
    } else {
        ViolationAppealState::Eligible
    };
    Some(ViolationDetailModal {
        id: id.to_owned(),
        classification: text(&entry["description"]).unwrap_or_default(),
        guild_name: text(&entry["guild_metadata"]["name"]),
        origin: origin_of(entry),
        actions: actions
            .iter()
            .filter_map(|action| action["descriptions"].as_array())
            .flatten()
            .filter_map(text)
            .collect(),
        expiration_date: entry["max_expiration_time"]
            .as_str()
            .filter(|_| !endless)
            .and_then(super::billing::medium_date),
        explainer_url: text(&entry["explainer_link"])
            .unwrap_or_else(|| "https://discord.com/guidelines".to_owned()),
        appeal,
        appeal_here: body["is_appeal_eligible"].as_bool() == Some(true),
        // `E` of module 894683.
        appeal_in_app: entry["is_coppa"].as_bool() != Some(true)
            && entry["is_developer_classification"].as_bool() != Some(true)
            && entry["appeal_ingestion_type"]
                .as_u64()
                .is_none_or(|kind| kind == INGESTION_IN_APP),
        is_dsa_eligible: body["is_dsa_eligible"].as_bool() == Some(true),
    })
}

/// `SAFETY_HUB_REQUEST_REVIEW_SUCCESS`: the classification's appeal is under review from now on.
fn mark_appealed(body: &mut Value, id: &str) {
    for list in ["classifications", "guild_classifications"] {
        for entry in body
            .get_mut(list)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if entry["id"].as_str() == Some(id) {
                entry["appeal_status"] = serde_json::json!({"status": REVIEW_PENDING});
            }
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Root {
    /// Account Standing opened: its drawers are closed, and the standing is asked for again.
    pub(in crate::ui) fn standing_opened(&mut self) {
        self.settings_extra.violations = State::default();
        let _ = self.requests.send(standing_request());
    }

    /// Opens the detail of classification `id` (module 163002), asking for it first when the last answer lacks it.
    pub(in crate::ui) fn open_violation(&mut self, id: &str, cx: &mut Context<Self>) {
        let detail = self
            .fetched
            .get(SAFETY_HUB_KEY)
            .and_then(|body| detail_of(body, id, now_ms()));
        if detail.is_some() {
            self.violation_detail_modal = detail;
        } else {
            self.settings_extra.violations.wanted = Some(id.to_owned());
            let _ = self.requests.send(standing_request());
        }
        cx.notify();
    }

    /// The answer of `/safety-hub/@me` is in `fetched`: the violation a notice waits for opens, or the Account
    /// Standing page when the answer does not name it (`onError`).
    pub(in crate::ui) fn standing_answered(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.settings_extra.violations.wanted.take() else {
            return;
        };
        let detail = self
            .fetched
            .get(SAFETY_HUB_KEY)
            .and_then(|body| detail_of(body, &id, now_ms()));
        if detail.is_some() {
            self.violation_detail_modal = detail;
        } else {
            self.open_settings_page("account", cx);
            self.account_panel_open(super::account_panels::Panel::Standing, cx);
        }
        cx.notify();
    }

    /// An appeal was taken: the detail says so when it is opened again.
    pub(in crate::ui) fn violation_appealed(&mut self, id: &str) {
        if let Some(body) = self.fetched.get_mut(SAFETY_HUB_KEY) {
            mark_appealed(body, id);
        }
    }

    /// The notice in place of the panel when the standing could not be loaded (`TDRvqs`, Retry `R1AN4F`).
    pub(in crate::ui) fn standing_failed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = self.fetched.get(SAFETY_HUB_KEY)?;
        (body["fetch_failed"].as_bool() == Some(true)).then(|| {
            status_banner(
                "standing-load-error",
                BannerKind::Critical,
                div()
                    .text_size(px(14.))
                    .text_color(color("--text-default"))
                    .child(dc_intl::t("TDRvqs"))
                    .into_any_element(),
                Some((
                    "standing-load-retry",
                    dc_intl::t("R1AN4F").to_owned(),
                    Box::new(|this, cx| {
                        let _ = this.requests.send(standing_request());
                        cx.notify();
                    }),
                )),
                cx,
            )
        })
    }

    /// `te` of module 37380: nothing without a violation, else both drawers.
    pub(in crate::ui) fn violation_drawers(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = now_ms();
        let found = violations_of(self.fetched.get(SAFETY_HUB_KEY)?, now);
        if found.is_empty() {
            return None;
        }
        let (expired, active): (Vec<_>, Vec<_>) =
            found.into_iter().partition(|violation| violation.expired);
        Some(
            div()
                .flex()
                .flex_col()
                .child(self.violation_drawer(false, active, now, cx))
                .child(self.violation_drawer(true, expired, now, cx))
                .into_any_element(),
        )
    }

    /// `tt`: `dropdown_tVJ6Al` with its header `X` and, when open, its rows.
    fn violation_drawer(
        &self,
        expired: bool,
        rows: Vec<Violation>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, state, title, note, tint) = if expired {
            (
                "standing-expired",
                self.settings_extra.violations.expired,
                "fZAHBT",
                "SzGV0g",
                "--icon-muted",
            )
        } else {
            (
                "standing-active",
                self.settings_extra.violations.active,
                "IeV2oY",
                "XJ2YVR",
                "--interactive-text-active",
            )
        };
        let title = dc_intl::format(title, &[("count", Arg::Num(rows.len() as f64))]);
        let header = self
            .settings_stop(
                div()
                    .id(id)
                    .w_full()
                    .p(px(8.))
                    .flex()
                    .items_center()
                    .cursor_pointer(),
                id,
                8.,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let drawers = &mut this.settings_extra.violations;
                let drawer = if expired {
                    &mut drawers.expired
                } else {
                    &mut drawers.active
                };
                drawer.open = !drawer.open;
                cx.notify();
            }))
            .child(
                div()
                    .flex_none()
                    .m(px(5.))
                    .size(px(40.))
                    .rounded(px(16.))
                    .bg(super::client_theme::solid("--background-base-lowest"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mask_icon("standing_warning", 24., tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .ml(px(10.))
                    .flex()
                    .flex_col()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .child(
                        div()
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-default"))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_color(color("--text-muted"))
                            .child(dc_intl::t(note)),
                    ),
            )
            .child(div().flex_none().m(px(8.)).child(mask_icon(
                if state.open {
                    "chevron_up"
                } else {
                    "chevron_down"
                },
                18.,
                "--interactive-text-default",
            )));
        let mut drawer = div()
            .w_full()
            .mb(px(8.))
            .rounded(px(8.))
            .bg(super::client_theme::solid("--background-base-lower"))
            .child(header);
        if state.open {
            drawer = drawer.child(self.violation_rows(expired, rows, state.more, now, cx));
        }
        drawer.into_any_element()
    }

    /// `items_tVJ6Al` of an open drawer.
    fn violation_rows(
        &self,
        expired: bool,
        rows: Vec<Violation>,
        more: usize,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let separator = || div().w_full().h(px(1.)).bg(color("--border-subtle"));
        let left = rows.len().saturating_sub(PAGE + more);
        let items = div()
            .p(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(separator());
        if rows.is_empty() {
            return items
                .child(if expired { no_expired() } else { no_active() })
                .into_any_element();
        }
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .take(PAGE + more)
            .map(|row| self.violation_row(row, now, cx))
            .collect();
        let items = items.children(rows);
        if left == 0 {
            return items.into_any_element();
        }
        let next = left.min(PAGE);
        let id = if expired {
            "standing-expired-more"
        } else {
            "standing-active-more"
        };
        items
            .child(separator())
            .child(
                self.settings_stop(
                    div()
                        .id(id)
                        .mt(px(-8.))
                        .px(px(64.))
                        .py(px(8.))
                        .rounded_b(px(8.))
                        .bg(color("--background-mod-subtle"))
                        .text_size(px(13.))
                        .text_color(color("--white"))
                        .cursor_pointer(),
                    id,
                    8.,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let drawers = &mut this.settings_extra.violations;
                    if expired {
                        drawers.expired.more += next;
                    } else {
                        drawers.active.more += next;
                    }
                    cx.notify();
                }))
                .child(dc_intl::format(
                    "9Ml56H",
                    &[("nextPageSize", Arg::Num(next as f64))],
                )),
            )
            .into_any_element()
    }

    /// `J`: when it was made (or New within a day) above the sentence that names it.
    fn violation_row(&self, row: Violation, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let new = (row.at_ms - now).abs() < DAY_MS;
        let (sentence, strong) =
            violation_text(row.origin, row.guild_name.as_deref(), &row.description);
        let badge = div()
            .rounded(px(8.))
            .px(px(6.))
            .py(px(3.))
            .text_size(px(12.))
            .line_height(px(16.));
        let badge = if new {
            badge
                .bg(color("--brand-500"))
                .text_color(color("--white"))
                .font_weight(FontWeight(600.))
                .child(dc_intl::t("QKMRC4"))
        } else {
            badge
                .bg(super::client_theme::solid("--background-base-lowest"))
                .text_color(color("--text-default"))
                .child(dc_intl::humanize(row.at_ms - now, true))
        };
        let key = format!("standing-violation-{}", row.id);
        self.settings_stop(
            div()
                .id(SharedString::from(key.clone()))
                .w_full()
                .mt(px(8.))
                .p(px(16.))
                .rounded(px(8.))
                .bg(color("--background-mod-strong"))
                .when(new, |row| row.border_1().border_color(color("--brand-500")))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.)),
            &key,
            8.,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.open_violation(&row.id, cx)))
        .child(badge)
        .child(
            div()
                .w_full()
                .text_size(px(20.))
                .line_height(px(24.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .child(
                    StyledText::new(sentence).with_highlights(strong.into_iter().map(|range| {
                        (
                            range,
                            HighlightStyle {
                                font_weight: Some(FontWeight(600.)),
                                ..Default::default()
                            },
                        )
                    })),
                ),
        )
        .into_any_element()
    }
}

/// `emptyState_tVJ6Al`.
fn empty(content: impl IntoElement) -> gpui::Div {
    div()
        .my(px(12.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(color("--text-default"))
        .child(content)
}

/// `$`: the trophy, `reLFaV` and `ERdH1o`.
fn no_active() -> AnyElement {
    empty(
        div()
            .mb(px(16.))
            .p(px(10.))
            .rounded(px(36.))
            .bg(super::client_theme::solid("--background-base-lowest"))
            .child(div().mt(px(4.)).mx(px(2.)).child(icon(
                "inventory_trophy",
                42.,
                "--text-default",
            ))),
    )
    .child(
        div()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(600.))
            .text_color(color("--text-strong"))
            .child(dc_intl::t("reLFaV")),
    )
    .child(dc_intl::t("ERdH1o"))
    .into_any_element()
}

/// `Q`: `RV3AXf`.
fn no_expired() -> AnyElement {
    empty(dc_intl::t("RV3AXf")).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> i64 {
        chrono::DateTime::parse_from_rfc3339("2026-12-27T12:00:00Z")
            .unwrap()
            .timestamp_millis()
    }

    fn id_at(days_ago: i64) -> String {
        dc_state::read_state::snowflake_at((now() - days_ago * DAY_MS) as u64).to_string()
    }

    fn answer() -> Value {
        json!({
            "account_standing": {"state": 200},
            "is_appeal_eligible": true,
            "is_dsa_eligible": false,
            "classifications": [
                {
                    "id": id_at(400),
                    "description": "harassment",
                    "max_expiration_time": "2026-01-10T00:00:00+00:00",
                    "actions": [{"id": "1", "action_type": 4, "descriptions": ["a warning"]}],
                    "explainer_link": "https://example.com/harassment",
                },
                {
                    "id": id_at(3),
                    "description": "spam",
                    "max_expiration_time": "2027-03-27T00:00:00+00:00",
                    "actions": [
                        {"id": "2", "action_type": 9, "descriptions": ["one", "two"]},
                        {"id": "3", "action_type": 5, "descriptions": []},
                    ],
                },
            ],
            "guild_classifications": [{
                "id": id_at(1),
                "description": "raids",
                "max_expiration_time": "2027-01-27T00:00:00+00:00",
                "guild_metadata": {"name": "a server", "member_type": 1},
                "actions": [{"id": "4", "action_type": 0, "descriptions": ["removed"]}],
                "appeal_status": {"status": 1},
            }],
        })
    }

    #[test]
    fn violations_come_newest_first_and_part_at_their_end() {
        let found = violations_of(&answer(), now());
        let read: Vec<_> = found
            .iter()
            .map(|violation| (violation.description.as_str(), violation.expired))
            .collect();
        assert_eq!(
            read,
            [("raids", false), ("spam", false), ("harassment", true)]
        );
        assert_eq!(found[0].origin, ViolationOrigin::OwnedGuild);
        assert_eq!(found[0].guild_name.as_deref(), Some("a server"));
        assert!(violations_of(&json!({"account_standing": {"state": 100}}), now()).is_empty());
    }

    #[test]
    fn a_detail_names_the_actions_the_end_and_the_appeal() {
        let body = answer();
        let spam = detail_of(&body, &id_at(3), now()).unwrap();
        assert_eq!(spam.actions, ["one", "two"]);
        assert_eq!(spam.expiration_date.as_deref(), Some("Mar 27, 2027"));
        assert_eq!(spam.appeal, ViolationAppealState::Eligible);
        assert!(spam.appeal_here && spam.appeal_in_app && !spam.is_dsa_eligible);
        // Older than the 182 days an appeal is taken for.
        let old = detail_of(&body, &id_at(400), now()).unwrap();
        assert_eq!(old.appeal, ViolationAppealState::Expired);
        assert_eq!(old.explainer_url, "https://example.com/harassment");
        // A ban names no end, and this one was appealed.
        let ban = detail_of(&body, &id_at(1), now()).unwrap();
        assert_eq!(ban.expiration_date, None);
        assert_eq!(ban.appeal, ViolationAppealState::Appealed);
        assert!(detail_of(&body, "5", now()).is_none());
    }

    #[test]
    fn a_taken_appeal_stays_with_its_classification() {
        let mut body = answer();
        mark_appealed(&mut body, &id_at(3));
        let appeal = |id: &str| detail_of(&body, id, now()).unwrap().appeal;
        assert_eq!(appeal(&id_at(3)), ViolationAppealState::Appealed);
        assert_eq!(appeal(&id_at(400)), ViolationAppealState::Expired);
    }

    #[test]
    fn the_sentence_marks_what_it_names() {
        for origin in [
            ViolationOrigin::User,
            ViolationOrigin::OwnedGuild,
            ViolationOrigin::JoinedGuild,
        ] {
            let (sentence, strong) = violation_text(origin, Some("a server"), "spam");
            assert_eq!(strong.len(), 1, "{sentence}");
            assert_eq!(&sentence[strong[0].clone()], "spam");
        }
    }
}
