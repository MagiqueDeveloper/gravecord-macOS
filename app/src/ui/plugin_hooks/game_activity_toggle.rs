//! GameActivityToggle (Vencord `src/plugins/gameActivityToggle`, GPL-3.0-or-later): a user panel button before the
//! microphone that turns "Share my activity" (`status.showCurrentGame`) on and off; while it is off the button glows
//! red and the gamepad is struck through. A right press on it lists the linked Spotify accounts, each with a check box
//! for sharing what plays there. With `location` on the toolbox (and EquicordToolbox on) the toolbox has the switch
//! instead. Not part of the pinned client.

use super::super::motion::{self, Transitions as _};
use super::super::context_menu::{Act, Entry, Row, Target};
use super::super::tooltip::{Side, Tip};
use super::super::{Root, color, icon};
use crate::plugins::State;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

const ID: &str = "GameActivityToggle";

/// `oldIcon`, when the plugin is on.
fn read(state: &State) -> Option<bool> {
    state
        .is_on(ID)
        .then(|| state.value(ID, "oldIcon") == serde_json::Value::Bool(true))
}

/// Whether the toolbox has the switch (`location`); the setting counts only while EquicordToolbox is on.
fn in_toolbox_in(state: &State) -> bool {
    state.is_on(ID)
        && state.is_on("EquicordToolbox")
        && state.value(ID, "location").as_str() == Some("TOOLBOX")
}

pub(super) fn in_toolbox() -> bool {
    crate::plugin_on!("GameActivityToggle") && crate::plugins::with(in_toolbox_in)
}

/// The check rows of the linked Spotify accounts: the label names the account when there are several.
fn spotify_rows(accounts: &[(String, bool)]) -> Vec<Entry> {
    accounts
        .iter()
        .enumerate()
        .map(|(index, (name, shared))| {
            let label = if accounts.len() == 1 {
                dc_intl::tr("Share Spotify Activity").to_owned()
            } else {
                dc_intl::msg!("plugin.game-activity-toggle.share-spotify-activity-2", name = name)
            };
            let mut row = Row::new(Act::PluginSpotifyActivity(index), label);
            row.check = Some(*shared);
            Entry::Row(row)
        })
        .collect()
}

/// `tooltipText`.
pub(super) fn tooltip(showing: bool) -> &'static str {
    if showing {
        dc_intl::tr("Disable Game Activity")
    } else {
        dc_intl::tr("Enable Game Activity")
    }
}

impl Root {
    /// The linked Spotify accounts whose link still holds: id, name, shared.
    fn linked_spotify(&self) -> Vec<(String, String, bool)> {
        self.stores
            .spotify
            .accounts()
            .iter()
            .filter(|account| !account.revoked)
            .map(|account| {
                (
                    account.id.clone(),
                    account.name.clone(),
                    account.show_activity,
                )
            })
            .collect()
    }

    /// The button's menu (`vc-gameActivityToggle-menu`).
    pub(in crate::ui) fn game_activity_items(&self) -> Vec<Entry> {
        let accounts: Vec<(String, bool)> = self
            .linked_spotify()
            .into_iter()
            .map(|(_, name, shared)| (name, shared))
            .collect();
        spotify_rows(&accounts)
    }

    pub(in crate::ui) fn game_activity_spotify(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some((id, _, shared)) = self.linked_spotify().into_iter().nth(index) {
            self.share_spotify_activity(&id, !shared, cx);
        }
    }

    /// The button, or nothing; with it the panel's buttons take 40px more (the name tag's hover box shrinks by that).
    pub(in crate::ui) fn game_activity_toggle(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::plugins::bypassed() {
            return None;
        }
        let old_icon = crate::plugins::with(read)?;
        if in_toolbox() {
            return None;
        }
        // `ShowCurrentGame` is "Share my activity" of Activity Privacy.
        let showing = self.pref_on("activity_privacy_setting", true);
        let glyph = if showing {
            icon("plugin_game", 20., "--interactive-text-default")
                .group_hover("game-activity-toggle", |style| {
                    style.text_color(color("--interactive-text-hover"))
                })
                .into_any_element()
        } else if old_icon {
            // The old icon keeps the gamepad in the button's colour and only the line red.
            div()
                .relative()
                .size(px(20.))
                .child(icon("plugin_game_cut_old", 20., "--icon-voice-muted"))
                .child(div().absolute().inset_0().child(icon(
                    "plugin_game_line_old",
                    20.,
                    "--status-danger",
                )))
                .into_any_element()
        } else {
            icon("plugin_game_off", 20., "--status-danger").into_any_element()
        };
        // The panel `Button` (`.GREEN,positionKeyStemOverride:`): 32px, 8px corners; `redGlow` while sharing is off.
        let button = div()
            .id("game-activity-toggle")
            .group("game-activity-toggle")
            .size(px(32.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .map(|this| {
                if showing {
                    this.hover(|style| style.bg(color("--control-secondary-background-hover")))
                } else {
                    this.bg(color("--background-voice-muted"))
                        .hover(|style| style.bg(color("--opacity-red-24")))
                }
            })
            .transition(
                motion::Props::BACKGROUND,
                motion::css(200., motion::Ease::Ease),
            )
            .child(glyph)
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_pref("activity_privacy_setting", true);
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if !this.linked_spotify().is_empty() {
                        this.tip = None;
                        this.open_context_menu(Target::PluginGameActivity, event.position, cx);
                    }
                }),
            );
        Some(
            div()
                .id("game-activity-toggle-wrap")
                .ml(px(12.))
                .flex_none()
                .child(self.with_tip(
                    "game-activity-toggle",
                    Tip::text(tooltip(showing), Side::Top),
                    button,
                    cx,
                ))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_button_reads_its_settings_and_names_the_next_state() {
        assert_eq!(read(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert_eq!(read(&state), Some(false));
        state.set_value(ID, "oldIcon", &json!(true));
        assert_eq!(read(&state), Some(true));
        assert_eq!(tooltip(true), "Disable Game Activity");
        assert_eq!(tooltip(false), "Enable Game Activity");
    }

    #[test]
    fn the_toolbox_takes_the_switch_only_while_it_is_on() {
        let mut state = State::default();
        state.set_enabled(ID, true);
        state.set_value(ID, "location", &json!("TOOLBOX"));
        assert!(!in_toolbox_in(&state));
        state.set_enabled("EquicordToolbox", true);
        assert!(in_toolbox_in(&state));
        state.set_value(ID, "location", &json!("PANEL"));
        assert!(!in_toolbox_in(&state));
    }

    #[test]
    fn spotify_accounts_are_named_when_there_are_several() {
        let rows = |accounts: &[(String, bool)]| -> Vec<(String, Option<bool>)> {
            spotify_rows(accounts)
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::Row(row) => Some((row.label, row.check)),
                    _ => None,
                })
                .collect()
        };
        let (one, two) = (("one".to_owned(), true), ("two".to_owned(), false));
        assert_eq!(
            rows(std::slice::from_ref(&one)),
            [("Share Spotify Activity".to_owned(), Some(true))]
        );
        assert_eq!(
            rows(&[one, two]),
            [
                ("Share Spotify Activity (one)".to_owned(), Some(true)),
                ("Share Spotify Activity (two)".to_owned(), Some(false)),
            ]
        );
    }
}
