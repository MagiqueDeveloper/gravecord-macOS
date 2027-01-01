//! WhosWatching (`src/equicordplugins/whosWatching`, GPL-3.0-or-later): who watches your stream, over the stream's
//! icon and, with `showPanel`, under the row of the stream's card. Its texts are Equicord's `Heading` and `Paragraph`
//! (`src/components/Text.tsx`) and its avatars Discord's `UserSummaryItem` (module 104171).

use super::super::stream_viewers::spectators;
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color};
use crate::plugins::State;
use dc_state::Id;
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, img, prelude::*, px};
use serde_json::Value;

const ID: &str = "WhosWatching";

pub(super) fn read_in(state: &State) -> Option<bool> {
    if !state.is_on(ID) {
        return None;
    }
    Some(state.value(ID, "showPanel") != Value::Bool(false))
}

pub(in crate::ui) fn show_panel() -> Option<bool> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read_in)
}

/// `max` of the panel's `UserSummaryItem`.
const MAX_AVATARS: usize = 12;

/// How many of the `known` viewers show their avatar, and the number on the "+n" after them, which counts the ones
/// the client does not know too (`count` is everybody).
fn panel_layout(known: usize, count: usize) -> (usize, usize) {
    let shown = if known == MAX_AVATARS {
        known
    } else {
        known.min(MAX_AVATARS - 1)
    };
    (shown, count.saturating_sub(shown))
}

impl Root {
    fn known_viewers(&self, viewers: &[Id]) -> Vec<Id> {
        viewers
            .iter()
            .copied()
            .filter(|id| self.stores.users.contains_key(id))
            .collect()
    }

    /// The server the account's stream is in.
    fn watched_guild(&self) -> Option<Id> {
        self.call
            .as_ref()
            .map(|call| call.guild)
            .filter(|guild| *guild != 0)
    }

    fn spectators_tip(&self, viewers: &[Id]) -> Tip {
        Tip::body(
            Body::Spectators {
                guild: self.watched_guild(),
                viewers: viewers.to_vec(),
            },
            Side::Top,
        )
    }

    /// `Watching`: the count over a row for each viewer (a 16px picture with 8px corners, and the name beside it), then
    /// how many the client does not know.
    pub(in crate::ui) fn spectators_body(&self, guild: Option<Id>, viewers: &[Id]) -> gpui::Div {
        let list = div()
            .flex()
            .flex_col()
            .items_start()
            .text_size(px(14.))
            .line_height(px(16.))
            .font_weight(FontWeight(500.));
        if viewers.is_empty() {
            return list.child(dc_intl::tr("No spectators"));
        }
        let known = self.known_viewers(viewers);
        let missing = viewers.len() - known.len();
        list.child(
            div()
                .text_size(px(16.))
                .line_height(px(20.))
                .child(spectators(viewers.len())),
        )
        .children(known.into_iter().filter_map(|id| {
            let user = self.stores.users.get(&id)?;
            let name = self
                .stores
                .friend_nickname(id)
                .unwrap_or(user.display_name())
                .to_owned();
            let (key, url) = self.voice_summary_avatar(guild, id);
            let picture = self.images.get(&key).cloned();
            if picture.is_none() {
                self.images.want(key, url);
            }
            Some(
                div()
                    .flex()
                    .max_w_full()
                    .child(
                        div()
                            .flex_none()
                            .size(px(16.))
                            .children(picture.map(|image| img(image).size_full().rounded(px(8.)))),
                    )
                    .child(div().min_w(px(0.)).child(crate::emoji_font::name(name))),
            )
        }))
        .when(missing > 0, |list| {
            list.child(format!(
                "+{}",
                dc_intl::format("3uHFUR", &[("num", missing.into())])
            ))
        })
    }

    pub(in crate::ui) fn whos_watching_icon(
        &self,
        viewers: Option<&[Id]>,
        picture: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match viewers.filter(|_| show_panel().is_some()) {
            Some(viewers) => self
                .with_tip(
                    "whos-watching-icon-tip",
                    self.spectators_tip(viewers),
                    picture,
                    cx,
                )
                .into_any_element(),
            None => picture.into_any_element(),
        }
    }

    /// `spectating-panel`, inside the stream's card: 8px under the row (its margin and the header's are one), the
    /// header 20px semibold in capitals, then the avatars, 24px and 6px into each other.
    pub(in crate::ui) fn whos_watching_panel(
        &self,
        viewers: &[Id],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if show_panel() != Some(true) {
            return None;
        }
        let guild = self.watched_guild();
        let known = self.known_viewers(viewers);
        let (shown, more) = panel_layout(known.len(), viewers.len());
        let users = if known.is_empty() {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .child(dc_intl::tr("No spectators"))
        } else {
            div()
                .flex()
                .items_center()
                .children(known.iter().take(shown).enumerate().map(|(index, id)| {
                    let id = *id;
                    let last = more == 0 && index + 1 == shown;
                    let (key, url) = self.voice_summary_avatar(guild, id);
                    let picture = self.images.get(&key).cloned();
                    if picture.is_none() {
                        self.images.want(key, url);
                    }
                    div()
                        .id(SharedString::from(format!("whos-watching-avatar-{id}")))
                        .relative()
                        .flex_none()
                        .size(px(24.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_full_profile(id, window, cx);
                        }))
                        .children(picture.map(|image| img(image).size_full().rounded_full()))
                        .when(!last, |item| {
                            // `svg-mask-voice-user-summary-item`: the next one's edge, in the card's own fill.
                            item.mr(px(-6.)).child(
                                div()
                                    .absolute()
                                    .left(px(16.))
                                    .top(px(-1.))
                                    .size(px(26.))
                                    .rounded_full()
                                    .bg(color("--background-surface-high")),
                            )
                        })
                }))
                .when(more > 0, |row| {
                    row.child(
                        self.with_tip(
                            "whos-watching-more",
                            self.spectators_tip(viewers),
                            // `moreUsers_m-EqeQ`.
                            div()
                                .h(px(24.))
                                .min_w(px(24.))
                                .px(px(8.))
                                .rounded(px(12.))
                                .bg(super::super::settings::client_theme::solid(
                                    "--background-base-lowest",
                                ))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.))
                                .line_height(px(12.))
                                .font_weight(FontWeight(600.))
                                .child(format!("+{more}")),
                            cx,
                        ),
                    )
                })
        };
        Some(
            div()
                .mt(px(8.))
                .w_full()
                .flex()
                .flex_col()
                .text_color(color("--text-default"))
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(FontWeight(600.))
                        .child(dc_intl::uppercase(&spectators(viewers.len()))),
                )
                .child(users)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_more_bubble_takes_the_twelfth_place_and_counts_unknown_viewers() {
        assert_eq!(panel_layout(3, 3), (3, 0));
        assert_eq!(panel_layout(12, 12), (12, 0));
        assert_eq!(panel_layout(13, 13), (11, 2));
        assert_eq!(panel_layout(3, 5), (3, 2));
    }

    #[test]
    fn off_state_and_show_panel_setting() {
        let mut state = State::default();
        assert_eq!(read_in(&state), None);
        state.set_enabled(ID, true);
        assert_eq!(read_in(&state), Some(true));
        state.set_value(ID, "showPanel", &json!(false));
        assert_eq!(read_in(&state), Some(false));
    }
}
