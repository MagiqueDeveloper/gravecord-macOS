//! Ghosted (`src/equicordplugins/ghosted/index.tsx`, GPL-3.0-or-later):
//! tracks unanswered DMs, renders the server-rail indicator & DM row badge,
//! and opens the ghosted conversations modal.

use dc_state::local_time::ToLocal as _;
use super::super::motion::Transitions as _;
use super::super::tooltip::{Body, Tip};
use super::super::{Root, color, icon, modal};
use crate::plugins::State;
use crate::plugins::ghosted::{DmCandidate, Rules, is_dm_ghosted, parse_exempted_channels};
use dc_state::Id;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::*, px, rgba, svg,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;

const ID: &str = "Ghosted";
const UNGHOSTED_STORAGE_KEY: &str = "plugin-ghosted-unghosted";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Config {
    pub show_indicator: bool,
    pub show_dm_icons: bool,
    pub ignore_group_dms: bool,
    pub ignore_bots: bool,
    pub max_inactive_ms: i64,
    pub exempted_raw: String,
}

#[derive(Default)]
struct GhostState {
    modal_open: bool,
    unghosted: Option<HashSet<u64>>,
}

thread_local! {
    static GHOST: RefCell<GhostState> = RefCell::new(GhostState::default());
}

fn read_in(state: &State) -> Option<Config> {
    if !state.is_on(ID) {
        return None;
    }
    Some(Config {
        show_indicator: state.value(ID, "showIndicator") != Value::Bool(false),
        show_dm_icons: state.value(ID, "showDmIcons") != Value::Bool(false),
        ignore_group_dms: state.value(ID, "ignoreGroupDms") == Value::Bool(true),
        ignore_bots: state.value(ID, "ignoreBots") != Value::Bool(false),
        max_inactive_ms: state.value(ID, "maxInactiveTimeMs").as_i64().unwrap_or(0),
        exempted_raw: state
            .value(ID, "exemptedChannels")
            .as_str()
            .unwrap_or("")
            .to_owned(),
    })
}

pub(in crate::ui) fn config() -> Option<Config> {
    if crate::plugins::bypassed() {
        return None;
    }
    (*crate::plugins::kept(read_in)).clone()
}

fn load_unghosted() -> HashSet<u64> {
    let Some(val) = crate::storage::get(UNGHOSTED_STORAGE_KEY) else {
        return HashSet::new();
    };
    val.as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .collect()
}

fn save_unghosted(set: &HashSet<u64>) {
    let mut ids: Vec<u64> = set.iter().copied().collect();
    ids.sort_unstable();
    crate::storage::set(UNGHOSTED_STORAGE_KEY, json!(ids));
}

fn ensure_unghosted<R>(f: impl FnOnce(&mut HashSet<u64>) -> R) -> R {
    GHOST.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.unghosted.is_none() {
            st.unghosted = Some(load_unghosted());
        }
        f(st.unghosted.as_mut().expect("initialized above"))
    })
}

pub(in crate::ui) fn is_open() -> bool {
    GHOST.with(|c| c.borrow().modal_open)
}

pub(in crate::ui) fn close_modal() -> bool {
    GHOST.with(|c| {
        let mut st = c.borrow_mut();
        if st.modal_open {
            st.modal_open = false;
            true
        } else {
            false
        }
    })
}

impl Root {
    /// Clears manual unghost override when a DM receives a fresh message.
    pub(in crate::ui) fn ghosted_on_message(&self, channel_id: Id) {
        if config().is_none() {
            return;
        }
        ensure_unghosted(|set| {
            if set.remove(&channel_id) {
                save_unghosted(set);
            }
        });
    }

    pub(in crate::ui) fn unghost_dm(&mut self, channel_id: Id, cx: &mut Context<Self>) {
        ensure_unghosted(|set| {
            if set.insert(channel_id) {
                save_unghosted(set);
            }
        });
        cx.notify();
    }

    pub(in crate::ui) fn is_dm_ghosted_here(&self, channel_id: Id) -> bool {
        let Some(cfg) = config() else {
            return false;
        };
        let Some(ch) = self
            .stores
            .private_channels
            .iter()
            .find(|c| c.id == channel_id)
        else {
            return false;
        };
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let exempted = parse_exempted_channels(&cfg.exempted_raw);
        let recipient_is_bot = ch.kind != 3
            && self
                .stores
                .dm_recipient(ch)
                .is_some_and(|u| u.bot || u.system);
        let msgs = self.stores.messages.get(&channel_id);
        let (has_last_message, last_from_other, last_ts_ms) =
            if let Some(last) = msgs.and_then(|list| list.last()) {
                let from_me = me.is_some_and(|id| last.author.id == id);
                (true, !from_me, last.timestamp.timestamp_millis())
            } else {
                (false, false, 0)
            };
        let now_ms = chrono::Utc::now().timestamp_millis();
        ensure_unghosted(|unghosted| {
            let candidate = DmCandidate {
                channel_id,
                is_group: ch.kind == 3,
                recipient_is_bot,
                last_message_from_other: last_from_other,
                has_last_message,
                last_message_at_ms: last_ts_ms,
            };
            is_dm_ghosted(
                &candidate,
                &Rules {
                    ignore_group_dms: cfg.ignore_group_dms,
                    ignore_bots: cfg.ignore_bots,
                    max_inactive_ms: cfg.max_inactive_ms,
                    exempted_channels: &exempted,
                    unghosted_channels: unghosted,
                    now_ms,
                },
            )
        })
    }

    pub(in crate::ui) fn ghosted_dm_channels(&self) -> Vec<(Id, String)> {
        if config().is_none() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for ch in &self.stores.private_channels {
            if self.is_dm_ghosted_here(ch.id) {
                let name = if ch.kind == 3 {
                    ch.name
                        .clone()
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| dc_intl::tr("Unnamed Group").to_owned())
                } else {
                    self.stores
                        .dm_recipient(ch)
                        .map_or_else(|| dc_intl::tr("Unknown User").to_owned(), |user| user.username.clone())
                };
                out.push((ch.id, name));
            }
        }
        out
    }

    /// The ghost tile at the top of the server list with the number of conversations (`ServerListItem`), with
    /// `showIndicator` and while there is one.
    pub(in crate::ui) fn ghosted_rail_indicator(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let cfg = config()?;
        if !cfg.show_indicator {
            return None;
        }
        let ghosted = self.ghosted_dm_channels();
        if ghosted.is_empty() {
            return None;
        }
        let names: Vec<String> = ghosted.iter().map(|(_, name)| name.clone()).collect();
        let tile = div()
            .id("ghosted-rail-btn")
            .flex_none()
            .size(px(40.))
            .rounded(px(12.))
            .bg(color(super::super::motion::rail::tile_token()))
            .hover(|style| style.bg(color("--background-brand")))
            .rule(super::super::motion::Rule::CircleIconButton)
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| this.ghosted_open(cx)))
            .child(icon("plugin_ghost", 24., "--text-default"));
        Some(
            div()
                .relative()
                .flex_none()
                .map(|row| {
                    if super::super::horizontal_rail().is_some() {
                        row.size(px(40.))
                    } else {
                        row.w(px(self.rail_width())).h(px(40.))
                    }
                })
                .flex()
                .justify_center()
                .child(self.with_tip(
                    "ghosted-indicator",
                    Tip::rail(Body::Heading(indicator_tip(&names).into())),
                    tile,
                    cx,
                ))
                .children(super::super::unread_badges::animated_rail_number(
                    super::super::motion::key(&"ghosted-rail-badge"),
                    names.len() as u64,
                    false,
                    None,
                ))
                .into_any_element(),
        )
    }

    /// The ghost on the row of an unanswered conversation, with `showDmIcons`: orange when the message asks something.
    pub(in crate::ui) fn ghosted_dm_badge(&self, channel_id: Id) -> Option<AnyElement> {
        let cfg = config()?;
        if !cfg.show_dm_icons || !self.is_dm_ghosted_here(channel_id) {
            return None;
        }
        let asks = self
            .stores
            .messages
            .get(&channel_id)
            .and_then(|list| list.last())
            .is_some_and(|message| message.content.contains('?'));
        Some(
            div()
                .ml(px(4.))
                .flex_none()
                .child(
                    svg()
                        .path("icons/plugin_ghost.svg")
                        .size(px(24.))
                        .flex_none()
                        .text_color(if asks {
                            rgba(0xff80_00ff)
                        } else {
                            color("--text-default")
                        }),
                )
                .into_any_element(),
        )
    }

    /// Opens the "Ghosted Users" dialog.
    pub(in crate::ui) fn ghosted_open(&mut self, cx: &mut Context<Self>) {
        for (id, _) in self.ghosted_dm_channels() {
            for (key, url) in self.rail_dm_pictures(id) {
                self.request_image(key, url);
            }
        }
        GHOST.with(|c| c.borrow_mut().modal_open = true);
        cx.notify();
    }

    pub(in crate::ui) fn ghosted_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !is_open() {
            return None;
        }
        let list = self.ghosted_dm_channels();
        let count = list.len();
        let all: Vec<Id> = list.iter().map(|(id, _)| *id).collect();
        let rows = list.into_iter().filter_map(|(id, name)| {
            let channel = self.stores.private_channels.iter().find(|c| c.id == id)?;
            let date = self
                .stores
                .messages
                .get(&id)
                .and_then(|messages| messages.last())
                .map(|message| message_date(&message.timestamp.to_local()));
            Some(
                div()
                    .id(SharedString::from(format!("ghosted-row-{id}")))
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(crate::ui::settings::client_theme::solid(
                        "--background-base-lower",
                    ))
                    .hover(|style| style.bg(color("--background-mod-subtle")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        close_modal();
                        this.select_home(Some(id));
                        cx.notify();
                    }))
                    .child(self.rail_dm_art(channel, false))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-default"))
                                    .child(name),
                            )
                            .children(date.map(|date| {
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-muted"))
                                    .child(date)
                            })),
                    )
                    .child(
                        super::action_chip(
                            SharedString::from(format!("ghosted-unghost-{id}")),
                            dc_intl::tr("Clear"),
                            false,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.unghost_dm(id, cx);
                        })),
                    )
                    .into_any_element(),
            )
        });
        let body = if count == 0 {
            div()
                .py(px(16.))
                .text_size(px(16.))
                .line_height(px(20.))
                .text_color(color("--text-default"))
                .child(dc_intl::tr("No ghosts here!"))
        } else {
            div()
                .py(px(16.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(rows)
        };
        let clear_all = (count > 0).then(|| {
            modal::button(
                "ghosted-clear-all",
                dc_intl::tr("Clear All"),
                modal::Tone::Primary,
                move |_, _, cx| {
                    ensure_unghosted(|set| {
                        set.extend(all.iter().copied());
                        save_unghosted(set);
                    });
                    cx.notify();
                },
            )
        });
        let spec = modal::Spec {
            id: "ghosted-modal",
            title: dc_intl::msg!("plugin.ghosted.ghosted-users", count = count).into(),
            subtitle: None,
            body: Some(body.into_any_element()),
            buttons: clear_all.into_iter().collect(),
            close: Box::new(|_: &mut Root, _, cx| {
                close_modal();
                cx.notify();
            }),
        };
        Some(modal::render(spec, cx))
    }
}

/// The tile's tooltip (`getTooltipText`): up to five names, else how many.
fn indicator_tip(names: &[String]) -> String {
    if names.len() <= 5 {
        names.join(", ")
    } else {
        dc_intl::msg!("plugin.ghosted.ghosted-users-2", count = names.len())
    }
}

/// `formatMessageDate`: MM/DD/YY.
fn message_date<T: chrono::TimeZone<Offset: std::fmt::Display>>(
    time: &chrono::DateTime<T>,
) -> String {
    time.format("%m/%d/%y").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_and_settings_follow_ghosted() {
        let mut state = State::default();
        assert_eq!(read_in(&state), None);
        state.set_enabled(ID, true);
        let cfg = read_in(&state).unwrap();
        assert!(cfg.show_indicator);
        assert!(cfg.show_dm_icons);
        assert!(cfg.ignore_bots);
        assert!(!cfg.ignore_group_dms);
        assert_eq!(cfg.max_inactive_ms, 0);

        state.set_value(ID, "ignoreGroupDms", &json!(true));
        state.set_value(ID, "exemptedChannels", &json!("111,222"));
        state.set_value(ID, "maxInactiveTimeMs", &json!(86_400_000));
        let cfg2 = read_in(&state).unwrap();
        assert!(cfg2.ignore_group_dms);
        assert_eq!(cfg2.exempted_raw, "111,222");
        assert_eq!(cfg2.max_inactive_ms, 86_400_000);
    }

    #[test]
    fn the_tile_names_five_and_counts_more() {
        let names = |count: usize| -> Vec<String> { (0..count).map(|n| format!("p{n}")).collect() };
        assert_eq!(indicator_tip(&names(2)), "p0, p1");
        assert_eq!(indicator_tip(&names(5)), "p0, p1, p2, p3, p4");
        assert_eq!(indicator_tip(&names(6)), "6 Ghosted Users");
        let time = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert_eq!(message_date(&time), "11/14/23");
    }
}
