//! RecentDMSwitcher (Equicord `src/equicordplugins/recentDMSwitcher`, GPL-3.0-or-later):
//! tracks recently opened DMs and cycles through them on Ctrl+Tab / Ctrl+Shift+Tab with overlay or toast feedback.

use super::super::{Root, avatar_source, color, icon};
use crate::plugins::State;
use crate::plugins::recent_dm_switcher::{clear, history, push_front, sanitize_snapshot};
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, Keystroke, Modifiers,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, deferred, div, img, px,
};
use serde_json::Value;

const ID: &str = "RecentDMSwitcher";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VisualStyle {
    Overlay,
    Toast,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverlayMode {
    Row,
    Current,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub visual_style: VisualStyle,
    pub overlay_mode: OverlayMode,
    pub amount_of_users: usize,
    pub overlay_row_length: usize,
    pub overlay_show_avatars: bool,
    pub toast_duration_ms: u64,
}

/// The switch is a preview until Ctrl is released. Its owner is the
/// window that started it, on the same page and signed in as the same user.
pub(in crate::ui) struct CycleSession {
    account: Id,
    origin: crate::ui::history::Route,
    snapshot: Vec<Id>,
    index: usize,
}

impl CycleSession {
    fn target(
        &self,
        account: Option<Id>,
        route: crate::ui::history::Route,
        is_dm: impl FnOnce(Id) -> bool,
    ) -> Option<Id> {
        if account != Some(self.account) || route != self.origin {
            return None;
        }
        self.snapshot
            .get(self.index)
            .copied()
            .filter(|id| is_dm(*id))
    }
}

pub(super) fn read_in(state: &State) -> Option<Settings> {
    if !state.is_on(ID) {
        return None;
    }
    let visual_style = match state.value(ID, "visualStyle").as_str().unwrap_or("overlay") {
        "toast" => VisualStyle::Toast,
        "off" => VisualStyle::Off,
        _ => VisualStyle::Overlay,
    };
    let overlay_mode = match state.value(ID, "overlayMode").as_str().unwrap_or("row") {
        "current" => OverlayMode::Current,
        _ => OverlayMode::Row,
    };
    let amount_of_users =
        (state.value(ID, "amountOfUsers").as_f64().unwrap_or(20.) as usize).clamp(5, 100);
    let overlay_row_length =
        (state.value(ID, "overlayRowLength").as_f64().unwrap_or(5.) as usize).clamp(1, 15);
    let overlay_show_avatars = state.value(ID, "overlayShowAvatars") != Value::Bool(false);
    let toast_duration_ms =
        (state.value(ID, "toastDurationMs").as_f64().unwrap_or(600.) as u64).clamp(100, 10_000);
    Some(Settings {
        visual_style,
        overlay_mode,
        amount_of_users,
        overlay_row_length,
        overlay_show_avatars,
        toast_duration_ms,
    })
}

fn current() -> Option<Settings> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read_in)
}

pub(super) fn step_index(current_idx: usize, len: usize, forward: bool) -> usize {
    if len <= 1 {
        return 0;
    }
    if forward {
        (current_idx + 1) % len
    } else if current_idx == 0 {
        len - 1
    } else {
        current_idx - 1
    }
}

/// From a server the first entry is already the most recent DM. In
/// the sole open DM there is nothing to switch to, so leave Ctrl+Tab to
/// the normal server shortcut.
fn initial_choice(current: Option<Id>, snapshot: &[Id], forward: bool) -> Option<usize> {
    let first = *snapshot.first()?;
    if Some(first) != current {
        return Some(if forward { 0 } else { snapshot.len() - 1 });
    }
    (snapshot.len() > 1).then(|| step_index(0, snapshot.len(), forward))
}

impl Root {
    fn is_dm_channel(&self, channel_id: Id) -> bool {
        self.stores
            .private_channels
            .iter()
            .any(|ch| ch.id == channel_id && matches!(ch.kind, 1 | 3))
    }

    fn dm_display_title(&self, channel_id: Id) -> String {
        let Some(ch) = self
            .stores
            .private_channels
            .iter()
            .find(|c| c.id == channel_id)
        else {
            return dc_intl::tr("Direct Message").to_owned();
        };
        if ch.kind == 3 {
            return self.private_channel_name(ch);
        }
        self.stores
            .dm_recipient(ch)
            .map(|u| u.display_name().to_owned())
            .unwrap_or_else(|| dc_intl::tr("Direct Message").to_owned())
    }

    /// Records a newly opened DM / Group DM channel in RecentDMSwitcher history.
    pub(in crate::ui) fn recent_dm_record(&mut self, channel_id: Option<Id>) {
        self.recent_dm_cycle = None;
        let Some(settings) = current() else {
            return;
        };
        let Some(cid) = channel_id.filter(|id| self.is_dm_channel(*id)) else {
            return;
        };
        crate::plugins::note(ID);
        push_front(cid, settings.amount_of_users);
    }

    fn recent_dm_target(&self, session: &CycleSession) -> Option<Id> {
        if self.modal_open() > 0 || self.is_recording_shortcut() {
            return None;
        }
        session.target(
            self.stores.current_user.as_ref().map(|user| user.id),
            self.route(),
            |id| self.is_dm_channel(id),
        )
    }

    /// Intercepts Ctrl+Tab / Ctrl+Shift+Tab (and Escape while the switcher overlay is open).
    pub(in crate::ui) fn recent_dm_key_down(
        &mut self,
        keys: &Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(settings) = current() else {
            self.recent_dm_cycle = None;
            return false;
        };
        if keys.key == "escape" && self.recent_dm_cycle.take().is_some() {
            cx.notify();
            return true;
        }
        if keys.key != "tab"
            || !keys.modifiers.control
            || keys.modifiers.alt
            || keys.modifiers.platform
        {
            return false;
        }
        if self.modal_open() > 0 || self.is_recording_shortcut() {
            self.recent_dm_cycle = None;
            return false;
        }
        let Some(account) = self.stores.current_user.as_ref().map(|user| user.id) else {
            self.recent_dm_cycle = None;
            return false;
        };
        crate::plugins::note(ID);
        let forward = !keys.modifiers.shift;
        let session = match self.recent_dm_cycle.take() {
            Some(mut session) if self.recent_dm_target(&session).is_some() => {
                session.index = step_index(session.index, session.snapshot.len(), forward);
                session
            }
            _ => {
                let current_dm = self.current_dm().map(|c| c.id);
                let mut stored = history();
                for ch in &self.stores.private_channels {
                    if matches!(ch.kind, 1 | 3) && !stored.contains(&ch.id) {
                        stored.push(ch.id);
                    }
                }
                let snapshot =
                    sanitize_snapshot(current_dm, &stored, settings.amount_of_users, |id| {
                        self.is_dm_channel(id)
                    });
                let Some(index) = initial_choice(current_dm, &snapshot, forward) else {
                    return false;
                };
                CycleSession {
                    account,
                    origin: self.route(),
                    snapshot,
                    index,
                }
            }
        };
        let target = session.snapshot[session.index];
        if settings.visual_style == VisualStyle::Off {
            self.select_home(Some(target));
            cx.notify();
            return true;
        }
        self.recent_dm_cycle = Some(session);
        if settings.visual_style == VisualStyle::Toast {
            let name = self.dm_display_title(target);
            let _keep_ms = settings.toast_duration_ms;
            self.show_success_toast(dc_intl::msg!("plugin.recent-dm-switcher.dm", name = name), cx);
        }
        cx.notify();
        true
    }

    /// A different route, a closed DM or disabling the plugin cancels the
    /// preview. Releasing Ctrl cannot undo a more recent navigation.
    pub(in crate::ui) fn recent_dm_modifiers(
        &mut self,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if modifiers.control {
            return;
        }
        let Some(session) = self.recent_dm_cycle.take() else {
            return;
        };
        if current().is_some()
            && let Some(channel) = self.recent_dm_target(&session)
        {
            self.select_home(Some(channel));
        }
        cx.notify();
    }

    /// Alt+Tab-style centered DM switcher overlay shown while cycling with `visualStyle = overlay`.
    pub(in crate::ui) fn recent_dm_switcher_layer(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.recent_dm_cycle.as_ref()?;
        let Some(settings) = current().filter(|_| self.recent_dm_target(session).is_some()) else {
            self.recent_dm_cycle = None;
            return None;
        };
        if settings.visual_style != VisualStyle::Overlay {
            return None;
        }
        let snapshot = &session.snapshot;
        let selected_idx = session.index;
        let row_len = if settings.overlay_mode == OverlayMode::Current {
            1
        } else {
            settings.overlay_row_length.min(snapshot.len())
        };
        let window_start = (selected_idx + 1).saturating_sub(row_len);
        let slice_end = (window_start + row_len).min(snapshot.len());
        let visible = &snapshot[window_start..slice_end];

        let cards: Vec<AnyElement> = visible
            .iter()
            .enumerate()
            .map(|(offset, &cid)| {
                let real_idx = window_start + offset;
                let selected = real_idx == selected_idx;
                let name = self.dm_display_title(cid);
                let avatar = if settings.overlay_show_avatars {
                    self.stores
                        .private_channels
                        .iter()
                        .find(|ch| ch.id == cid && ch.kind == 1)
                        .and_then(|ch| self.stores.dm_recipient(ch))
                        .and_then(|u| {
                            let (key, url) = avatar_source(u);
                            let cached = self.images.get(&key).cloned();
                            if cached.is_none() {
                                self.want_image(key, url, cx);
                            }
                            cached
                        })
                } else {
                    None
                };
                div()
                    .id(SharedString::from(format!("rdms-item-{cid}")))
                    .w(px(110.))
                    .px(px(10.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(color(if selected {
                        "--border-strong"
                    } else {
                        "--border-subtle"
                    }))
                    .bg(color(if selected {
                        "--interactive-background-selected"
                    } else {
                        "--background-base-lower"
                    }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .when(settings.overlay_show_avatars, |card| {
                        card.child(
                            div()
                                .size(px(36.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(color("--background-mod-subtle"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(match avatar {
                                    Some(pic) => {
                                        img(pic).size(px(36.)).rounded_full().into_any_element()
                                    }
                                    None => icon("chat_bubble", 18., "--interactive-text-default")
                                        .into_any_element(),
                                }),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight(if selected { 600. } else { 500. }))
                            .text_color(color(if selected {
                                "--text-strong"
                            } else {
                                "--text-default"
                            }))
                            .child(crate::emoji_font::name(name)),
                    )
                    .into_any_element()
            })
            .collect();

        let count_label = format!("{} / {}", selected_idx + 1, snapshot.len());
        Some(
            deferred(
                div()
                    .id("rdms-overlay-backdrop")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("rdms-overlay-card")
                            .occlude()
                            .p(px(14.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-highest"))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(10.))
                            .child(div().flex().items_center().gap(px(8.)).children(cards))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::msg!("plugin.recent-dm-switcher.recent-dms-release-ctrl-to-switch", count_label = count_label)),
                            ),
                    ),
            ).stacked()
            .into_any_element(),
        )
    }

    /// Card section offering "Clear RDMS History" button cleanly inside settings.
    pub(in crate::ui) fn recent_dm_switcher_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("rdms-clear-history")
            .h(px(36.))
            .px(px(14.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(color("--control-critical-primary-background-default"))
            .hover(|style| style.bg(color("--control-critical-primary-background-hover")))
            .text_size(px(14.))
            .font_weight(FontWeight(500.))
            .text_color(color("--white"))
            .child(dc_intl::tr("Clear RDMS History"))
            .on_click(cx.listener(|this, _, _, cx| {
                clear();
                this.recent_dm_cycle = None;
                this.show_success_toast(dc_intl::tr("Cleared RDMS history").to_owned(), cx);
                cx.notify();
            }))
            .into_any_element()
    }
}

use gpui::prelude::FluentBuilder as _;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycling_from_a_server_starts_at_the_most_recent_dm_and_skips_empty_cycles() {
        assert_eq!(initial_choice(None, &[41, 42, 43], true), Some(0));
        assert_eq!(initial_choice(None, &[41, 42, 43], false), Some(2));
        assert_eq!(initial_choice(Some(41), &[41, 42, 43], true), Some(1));
        assert_eq!(initial_choice(Some(41), &[41, 42, 43], false), Some(2));
        assert_eq!(initial_choice(Some(41), &[41], true), None);
        assert_eq!(initial_choice(None, &[], false), None);
        assert_eq!(initial_choice(None, &[41], false), Some(0));
    }

    #[test]
    fn a_pending_dm_switch_only_belongs_to_its_original_account_and_page() {
        use crate::ui::history::Route;
        let page = Route {
            channel: Some(41),
            ..Route::default()
        };
        let cycle = CycleSession {
            account: 7,
            origin: page,
            snapshot: vec![41, 42],
            index: 1,
        };
        let guild = Route {
            guild: Some(12),
            channel: Some(31),
            ..Route::default()
        };
        let other_dm = Route {
            channel: Some(43),
            ..page
        };
        assert_eq!(cycle.target(Some(7), page, |id| id == 42), Some(42));
        assert_eq!(cycle.target(Some(7), page, |_| false), None);
        assert_eq!(cycle.target(Some(7), guild, |_| true), None);
        assert_eq!(cycle.target(Some(7), other_dm, |_| true), None);
        assert_eq!(cycle.target(Some(8), page, |_| true), None);
        assert_eq!(cycle.target(None, page, |_| true), None);
    }

    #[test]
    fn off_state_and_step_wrapping_follow_recent_dm_switcher() {
        assert!(read_in(&State::default()).is_none());
        let mut state = State::default();
        state.set_enabled(ID, true);
        let s = read_in(&state).unwrap();
        assert_eq!(s.visual_style, VisualStyle::Overlay);
        assert_eq!(s.overlay_mode, OverlayMode::Row);
        assert_eq!(s.amount_of_users, 20);
        assert_eq!(s.overlay_row_length, 5);
        assert!(s.overlay_show_avatars);
        assert_eq!(s.toast_duration_ms, 600);

        assert_eq!(step_index(0, 4, true), 1);
        assert_eq!(step_index(3, 4, true), 0);
        assert_eq!(step_index(0, 4, false), 3);
        assert_eq!(step_index(0, 1, true), 0);
    }
}
