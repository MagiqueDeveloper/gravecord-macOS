//! IgnoreCalls (Equicord `src/equicordplugins/ignoreCalls`, GPL-3.0-or-later):
//! the menus of a person and of a group DM end with "Temporarily Ignore Calls" (until the app closes) and
//! "Permanently Ignore Calls" (kept in the setting); an ignored call shows no card and makes no sound. The card of any
//! other call gets an "Ignore" button, which ends the ring here. The caller is told nothing in any of these.

use super::super::context_menu::{Act, Entry, Row, Target};
use super::super::incoming_call::BUTTON_FILL;
use super::super::motion::{Props, Transitions as _};
use super::super::tooltip::{Side, Tip};
use super::super::{Root, color, icon};
use crate::plugins::State;
use dc_state::Id;
use gpui::{AnyElement, Context, div, prelude::*, px};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashSet;

const ID: &str = "IgnoreCalls";

thread_local! {
    /// Whose calls are ignored until the app closes (`ignoredChannelIds`), by the same ids as the setting.
    static FOR_NOW: RefCell<HashSet<Id>> = RefCell::default();
    /// The calls whose ring the card's button ended, by channel.
    static ENDED: RefCell<HashSet<Id>> = RefCell::default();
}

/// Parses comma/whitespace-separated user or DM channel IDs.
pub(super) fn parse_ids(raw: &str) -> HashSet<Id> {
    raw.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(|part| {
            let trimmed = part.trim();
            (!trimmed.is_empty())
                .then(|| trimmed.parse().ok())
                .flatten()
        })
        .collect()
}

/// Formats ignored IDs in Equicord's comma-space list order.
fn format_ids(ids: &[Id]) -> String {
    ids.iter().map(Id::to_string).collect::<Vec<_>>().join(", ")
}

pub(super) fn read_in(state: &State) -> Option<HashSet<Id>> {
    state.is_on(ID).then(|| {
        parse_ids(
            state
                .value(ID, "permanentlyIgnoredUsers")
                .as_str()
                .unwrap_or_default(),
        )
    })
}

fn current() -> Option<HashSet<Id>> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read_in)
}

impl Root {
    /// Returns `true` when an incoming call on `channel` (from optional `sender`) should be ignored.
    pub(in crate::ui) fn call_ignored(&self, channel: Id, sender: Option<Id>) -> bool {
        let Some(ignored) = current() else {
            return false;
        };
        crate::plugins::note(ID);
        if ENDED.with_borrow(|ended| ended.contains(&channel)) {
            return true;
        }
        let has = |id: Id| ignored.contains(&id) || FOR_NOW.with_borrow(|ids| ids.contains(&id));
        has(channel) || sender.is_some_and(has) || self.dm_user(channel).is_some_and(has)
    }

    /// A ring that is over is no longer kept as ended, so the next one shows its card.
    pub(in crate::ui) fn ignore_calls_forget_ended(&self) {
        ENDED.with_borrow_mut(|ended| {
            ended.retain(|channel| self.stores.calls.is_incoming_call(*channel));
        });
    }

    /// The card's "Ignore" button (`renderIgnore`).
    pub(in crate::ui) fn ignore_call_button(
        &self,
        channel: Id,
        live: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        current()?;
        let button = div()
            .id(gpui::SharedString::from(format!(
                "incoming-ignore-{channel}"
            )))
            .w(px(50.))
            .h(px(50.))
            .rounded(px(12.))
            .bg(color("--control-primary-background-default"))
            .hover(|style| style.bg(color("--control-primary-background-hover")))
            .active(|style| style.bg(color("--control-primary-background-active")))
            .transition(Props::BACKGROUND, BUTTON_FILL)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(icon("plugin_uvs_deaf", 20., "--control-primary-text-default"));
        if !live {
            return Some(button.into_any_element());
        }
        Some(
            self.with_tip(
                format!("incoming-ignore-{channel}"),
                Tip::text(dc_intl::t("ICYEfY"), Side::Top),
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.tip = None;
                    ENDED.with_borrow_mut(|ended| ended.insert(channel));
                    this.ring_reconcile(cx);
                    cx.notify();
                })),
                cx,
            )
            .into_any_element(),
        )
    }

    fn ignore_calls_key(&self, target: Target) -> Option<(Id, Option<Id>)> {
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        match target {
            Target::Dm(channel) | Target::OverlayDm(channel) => {
                let dm = self
                    .stores
                    .private_channels
                    .iter()
                    .find(|dm| dm.id == channel)?;
                if dm.kind == 1 {
                    let user = self
                        .stores
                        .dm_recipient(dm)
                        .map(|u| u.id)
                        .unwrap_or(channel);
                    (Some(user) != me).then_some((user, Some(channel)))
                } else {
                    Some((channel, Some(channel)))
                }
            }
            Target::User { user, .. } | Target::OverlayUser { user, .. } => {
                let bot = self.stores.users.get(&user).is_some_and(|u| u.bot);
                if Some(user) == me || bot {
                    return None;
                }
                let dm = self.dm_channel_for_user(user);
                Some((user, dm))
            }
            _ => None,
        }
    }

    /// The two check rows, a group of their own at the end of the menu.
    pub(in crate::ui) fn with_ignore_calls_rows(
        &self,
        mut items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        let (Some(ignored), Some((key, channel))) = (current(), self.ignore_calls_key(target))
        else {
            return items;
        };
        crate::plugins::note(ID);
        let among =
            |ids: &HashSet<Id>| ids.contains(&key) || channel.is_some_and(|ch| ids.contains(&ch));
        let mut for_now = Row::new(Act::PluginIgnoreCallsForNow, dc_intl::tr("Temporarily Ignore Calls"));
        for_now.check = Some(FOR_NOW.with_borrow(among));
        let mut always = Row::new(Act::PluginIgnoreCalls, dc_intl::tr("Permanently Ignore Calls"));
        always.check = Some(among(&ignored));
        items.push(Entry::Separator);
        items.push(Entry::Row(for_now));
        items.push(Entry::Row(always));
        items
    }

    /// "Temporarily Ignore Calls": on or off until the app closes.
    pub(in crate::ui) fn ignore_calls_for_now(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some((key, channel)) = self.ignore_calls_key(target) else {
            return;
        };
        FOR_NOW.with_borrow_mut(|ids| {
            let before = ids.len();
            ids.retain(|id| *id != key && Some(*id) != channel);
            if ids.len() == before {
                ids.insert(key);
            }
        });
        self.ring_reconcile(cx);
        cx.notify();
    }

    /// Toggles `target`'s user or DM channel in `permanentlyIgnoredUsers`.
    pub(in crate::ui) fn ignore_calls_toggle(
        &mut self,
        target: Target,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some((key, channel)) = self.ignore_calls_key(target) else {
            return;
        };
        crate::plugins::update(|state| {
            let mut list: Vec<Id> = state
                .value(ID, "permanentlyIgnoredUsers")
                .as_str()
                .unwrap_or_default()
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter_map(|part| {
                    let t = part.trim();
                    (!t.is_empty()).then(|| t.parse::<Id>().ok()).flatten()
                })
                .collect();
            let was_ignored = list.contains(&key) || channel.is_some_and(|ch| list.contains(&ch));
            if was_ignored {
                list.retain(|&id| id != key && channel != Some(id));
            } else {
                list.push(key);
            }
            state.set_value(
                ID,
                "permanentlyIgnoredUsers",
                &Value::from(format_ids(&list)),
            );
        });
        self.ring_reconcile(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_and_id_parsing() {
        assert!(read_in(&State::default()).is_none());
        let mut state = State::default();
        state.set_enabled(ID, true);
        state.set_value(ID, "permanentlyIgnoredUsers", &Value::from("123, 456"));
        let ids = read_in(&state).unwrap();
        assert!(ids.contains(&123));
        assert!(ids.contains(&456));
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;

    fn checks(root: &Root, target: Target) -> Vec<(String, Option<bool>)> {
        root.with_ignore_calls_rows(Vec::new(), target)
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Row(row) => Some((row.label.to_string(), row.check)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn calls_are_ignored_for_now_for_good_or_once() {
        super::super::test_root::run(ID, |root, cx| {
            let rows = |for_now, always| {
                vec![
                    ("Temporarily Ignore Calls".to_owned(), Some(for_now)),
                    ("Permanently Ignore Calls".to_owned(), Some(always)),
                ]
            };
            assert_eq!(checks(root, Target::Dm(30)), rows(false, false));
            root.ignore_calls_for_now(Target::Dm(30), cx);
            assert_eq!(checks(root, Target::Dm(30)), rows(true, false));
            assert!(root.call_ignored(30, None));
            // Nothing is kept for it.
            assert_eq!(current(), Some(HashSet::new()));
            root.ignore_calls_for_now(Target::Dm(30), cx);
            assert!(!root.call_ignored(30, None));
            root.ignore_calls_toggle(Target::Dm(32), cx);
            assert_eq!(checks(root, Target::Dm(32)), rows(false, true));
            assert!(root.call_ignored(32, Some(21)));
            assert!(!root.call_ignored(31, Some(21)));
            // The card's button: this ring only.
            ENDED.with_borrow_mut(|ended| ended.insert(31));
            assert!(root.call_ignored(31, Some(21)));
            root.ignore_calls_forget_ended();
            assert!(!root.call_ignored(31, Some(21)));
        });
    }
}
