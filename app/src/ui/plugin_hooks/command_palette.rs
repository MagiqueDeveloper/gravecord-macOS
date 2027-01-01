//! CommandPalette (Equicord `src/equicordplugins/commandPalette`, GPL-3.0-or-later):
//! keyboard-first action palette for navigation, settings pages, plugin toggles, and status controls.

use super::super::modal::{self, Spec, Tone};
use super::super::{Root, color};
use super::action_chip;
use crate::editor::{Editor, EditorEvent};
use crate::plugins::command_palette::{
    combo_from_keystroke, format_combo, hotkey, is_pinned, match_score, record_use, set_hotkey,
    toggle_pin, use_count,
};
use crate::plugins::{self, DEFS, State};
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, Focusable, FontWeight,
    InteractiveElement, IntoElement, Keystroke, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use serde_json::Value;
use std::cell::RefCell;

const ID: &str = "CommandPalette";

#[derive(Clone)]
enum ActionKind {
    OpenQuickSwitcher,
    OpenFriends,
    OpenSettings(&'static str),
    OpenDraftNavigator,
    OpenScheduledMessages,
    TogglePlugin(&'static str),
    SwitchStatus(&'static str),
    ToggleMute,
    ToggleDeafen,
    CopyUserId,
    CopyChannelId,
    SelectChannel(Option<dc_state::Id>, dc_state::Id),
}

#[derive(Clone)]
struct ActionItem {
    id: String,
    label: String,
    category: &'static str,
    keywords: String,
    badge: Option<String>,
    kind: ActionKind,
}

struct PaletteModal {
    search: Entity<Editor>,
    selected: usize,
    _sub: Subscription,
}

#[derive(Default)]
struct ModalHolder {
    modal: Option<PaletteModal>,
    recording: bool,
}

thread_local! {
    static HOLDER: RefCell<ModalHolder> = RefCell::new(ModalHolder::default());
}

pub(in crate::ui) fn read_close_after_execute(state: &State) -> bool {
    if crate::plugins::bypassed() || !state.is_on(ID) {
        return false;
    }
    state.value(ID, "closeAfterExecute") != Value::Bool(false)
}

fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(|s| s.is_on(ID))
}

pub(in crate::ui) fn is_open() -> bool {
    HOLDER.with(|h| h.borrow().modal.is_some())
}

#[cfg(feature = "capture")]
pub(in crate::ui) fn editors() -> Vec<Entity<Editor>> {
    HOLDER.with(|h| {
        h.borrow()
            .modal
            .as_ref()
            .map(|m| vec![m.search.clone()])
            .unwrap_or_default()
    })
}

pub(super) fn close_modal() {
    HOLDER.with(|h| h.borrow_mut().modal = None);
}

impl Root {
    pub(in crate::ui) fn open_command_palette(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !on() {
            return;
        }
        crate::plugins::note(ID);
        let search = cx.new(|cx| {
            let mut style = super::super::editor_style();
            style.line_height = 20.;
            style.placeholder = "--input-placeholder-text-default".into();
            let mut editor = Editor::new(style, cx);
            editor.set_keeps_text(true);
            editor.set_single_line(true);
            editor
                .set_placeholder(dc_intl::tr("Type a command, plugin, settings page, or channel...").to_owned());
            editor
        });
        let handle = search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        let sub = cx.subscribe(&search, |_, _, event: &EditorEvent, cx| match event {
            EditorEvent::Edited => {
                HOLDER.with(|h| {
                    if let Some(m) = h.borrow_mut().modal.as_mut() {
                        m.selected = 0;
                    }
                });
                cx.notify();
            }
            EditorEvent::Submit(_) => {}
            EditorEvent::Cancel => {
                close_modal();
                cx.notify();
            }
        });
        HOLDER.with(|h| {
            h.borrow_mut().modal = Some(PaletteModal {
                search,
                selected: 0,
                _sub: sub,
            });
        });
        cx.notify();
    }

    fn build_palette_actions(&self) -> Vec<ActionItem> {
        let mut items = vec![
            ActionItem {
                id: "nav.quickswitcher".into(),
                label: dc_intl::tr("Open Quick Switcher").into(),
                category: dc_intl::t("yGE+jg"),
                keywords: if cfg!(target_os = "macos") {
                    "cmd k command k switch channel dm server"
                } else {
                    "ctrl k switch channel dm server"
                }
                .into(),
                badge: Some(if cfg!(target_os = "macos") {
                    "Cmd+K"
                } else {
                    "Ctrl+K"
                }
                .into()),
                kind: ActionKind::OpenQuickSwitcher,
            },
            ActionItem {
                id: "nav.friends".into(),
                label: dc_intl::tr("Go to Friends").into(),
                category: dc_intl::t("yGE+jg"),
                keywords: "home direct messages dms".into(),
                badge: None,
                kind: ActionKind::OpenFriends,
            },
            ActionItem {
                id: "settings.plugins".into(),
                label: dc_intl::tr("Open Plugins Settings").into(),
                category: dc_intl::tr("Settings"),
                keywords: "mods plugins configuration".into(),
                badge: None,
                kind: ActionKind::OpenSettings("Plugins"),
            },
            ActionItem {
                id: "settings.account".into(),
                label: dc_intl::tr("Open My Account").into(),
                category: dc_intl::tr("Settings"),
                keywords: "profile security email".into(),
                badge: None,
                kind: ActionKind::OpenSettings("My Account"),
            },
            ActionItem {
                id: "settings.appearance".into(),
                label: dc_intl::tr("Open Appearance Settings").into(),
                category: dc_intl::tr("Settings"),
                keywords: "theme dark light compact".into(),
                badge: None,
                kind: ActionKind::OpenSettings("Appearance"),
            },
            ActionItem {
                id: "settings.voice".into(),
                label: dc_intl::tr("Open Voice & Video Settings").into(),
                category: dc_intl::tr("Settings"),
                keywords: "mic audio output camera".into(),
                badge: None,
                kind: ActionKind::OpenSettings("Voice & Video"),
            },
            ActionItem {
                id: "settings.accessibility".into(),
                label: dc_intl::tr("Open Accessibility Settings").into(),
                category: dc_intl::tr("Settings"),
                keywords: "motion contrast font".into(),
                badge: None,
                kind: ActionKind::OpenSettings("Accessibility"),
            },
            ActionItem {
                id: "settings.backup".into(),
                label: dc_intl::tr("Open Backup & Restore").into(),
                category: dc_intl::tr("Settings"),
                keywords: "export import json settings".into(),
                badge: None,
                kind: ActionKind::OpenSettings("Backup & Restore"),
            },
            ActionItem {
                id: "status.online".into(),
                label: dc_intl::tr("Set Status: Online").into(),
                category: dc_intl::t("oypxxw"),
                keywords: "presence green available".into(),
                badge: None,
                kind: ActionKind::SwitchStatus("online"),
            },
            ActionItem {
                id: "status.idle".into(),
                label: dc_intl::tr("Set Status: Idle").into(),
                category: dc_intl::t("oypxxw"),
                keywords: "presence away yellow".into(),
                badge: None,
                kind: ActionKind::SwitchStatus("idle"),
            },
            ActionItem {
                id: "status.dnd".into(),
                label: dc_intl::tr("Set Status: Do Not Disturb").into(),
                category: dc_intl::t("oypxxw"),
                keywords: "presence dnd red mute notifications".into(),
                badge: None,
                kind: ActionKind::SwitchStatus("dnd"),
            },
            ActionItem {
                id: "status.invisible".into(),
                label: dc_intl::tr("Set Status: Invisible").into(),
                category: dc_intl::t("oypxxw"),
                keywords: "presence offline hidden".into(),
                badge: None,
                kind: ActionKind::SwitchStatus("invisible"),
            },
            ActionItem {
                id: "audio.mute".into(),
                label: if self.engine_mute() {
                    dc_intl::tr("Unmute Microphone").into()
                } else {
                    dc_intl::tr("Mute Microphone").into()
                },
                category: dc_intl::t("0kBmow"),
                keywords: "mic voice toggle".into(),
                badge: None,
                kind: ActionKind::ToggleMute,
            },
            ActionItem {
                id: "audio.deafen".into(),
                label: if self.self_deaf {
                    dc_intl::tr("Undeafen Audio").into()
                } else {
                    dc_intl::tr("Deafen Audio").into()
                },
                category: dc_intl::t("0kBmow"),
                keywords: "headphones voice toggle".into(),
                badge: None,
                kind: ActionKind::ToggleDeafen,
            },
            ActionItem {
                id: "util.copy_user".into(),
                label: dc_intl::tr("Copy Own User ID").into(),
                category: dc_intl::tr("Utility"),
                keywords: "clipboard id me".into(),
                badge: None,
                kind: ActionKind::CopyUserId,
            },
            ActionItem {
                id: "util.copy_channel".into(),
                label: dc_intl::tr("Copy Current Channel ID").into(),
                category: dc_intl::tr("Utility"),
                keywords: "clipboard channel id".into(),
                badge: None,
                kind: ActionKind::CopyChannelId,
            },
        ];

        if super::draft_navigator::on() {
            items.push(ActionItem {
                id: "plugin.draft_navigator".into(),
                label: dc_intl::tr("Open Draft Navigator").into(),
                category: dc_intl::tr("Plugins"),
                keywords: "drafts unsent search".into(),
                badge: None,
                kind: ActionKind::OpenDraftNavigator,
            });
        }
        if super::scheduled_messages::on() {
            items.push(ActionItem {
                id: "plugin.scheduled_messages".into(),
                label: dc_intl::tr("View Scheduled Messages").into(),
                category: dc_intl::tr("Plugins"),
                keywords: "schedule timer queued messages".into(),
                badge: None,
                kind: ActionKind::OpenScheduledMessages,
            });
        }

        for dm in self.stores.private_channels.iter().take(12) {
            items.push(ActionItem {
                id: format!("dm.{}", dm.id),
                label: dc_intl::msg!("plugin.command-palette.go-to-dm", name = self.private_channel_name(dm)),
                category: dc_intl::tr("Direct Messages"),
                keywords: "channel message jump".into(),
                badge: None,
                kind: ActionKind::SelectChannel(None, dm.id),
            });
        }

        plugins::with(|state| {
            for def in DEFS {
                let enabled = state.is_on(def.id);
                items.push(ActionItem {
                    id: format!("toggle.{}", def.id),
                    label: format!(
                        "{} {}",
                        if enabled { dc_intl::tr("Disable") } else { dc_intl::tr("Enable") },
                        def.name
                    ),
                    category: dc_intl::tr("Plugins"),
                    keywords: format!("{} {}", def.id, def.description),
                    badge: Some(if enabled { dc_intl::tr("ON") } else { dc_intl::tr("OFF") }.into()),
                    kind: ActionKind::TogglePlugin(def.id),
                });
            }
        });

        items
    }

    fn filtered_actions(&self, query: &str) -> Vec<ActionItem> {
        let mut ranked: Vec<(bool, i32, u64, ActionItem)> = self
            .build_palette_actions()
            .into_iter()
            .filter_map(|item| {
                let score = match_score(query, &item.label, item.category, &item.keywords)?;
                let pinned = is_pinned(&item.id);
                let uses = use_count(&item.id);
                Some((pinned, score, uses, item))
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.3.label.cmp(&b.3.label))
        });
        ranked.into_iter().map(|(_, _, _, item)| item).collect()
    }

    fn execute_action(&mut self, item: &ActionItem, window: &mut Window, cx: &mut Context<Self>) {
        record_use(&item.id);
        let should_close = plugins::with(read_close_after_execute);
        if should_close {
            close_modal();
        }
        match &item.kind {
            ActionKind::OpenQuickSwitcher => self.open_quick_switcher(window, cx),
            ActionKind::OpenFriends => self.select_home(None),
            ActionKind::OpenSettings(section) => self.open_settings_section(section, cx),
            ActionKind::OpenDraftNavigator => self.open_draft_navigator(window, cx),
            ActionKind::OpenScheduledMessages => self.open_scheduled_messages_list(window, cx),
            ActionKind::TogglePlugin(id) => {
                let next = !plugins::with(|state| state.is_on(id));
                self.switch_plugin(id, next);
            }
            ActionKind::SwitchStatus(status) => {
                let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
                let patch = self.stores.set_status(status, 0, now);
                self.patch_settings(patch);
                self.refresh_own_presence();
                self.ring_reconcile(cx);
            }
            ActionKind::ToggleMute => self.toggle_self_mute(cx),
            ActionKind::ToggleDeafen => self.toggle_self_deaf(cx),
            ActionKind::CopyUserId => {
                if let Some(me) = self.stores.current_user.as_ref() {
                    cx.write_to_clipboard(ClipboardItem::new_string(me.id.to_string()));
                }
            }
            ActionKind::CopyChannelId => {
                if let Some(channel) = self.channel {
                    cx.write_to_clipboard(ClipboardItem::new_string(channel.to_string()));
                }
            }
            ActionKind::SelectChannel(guild, channel) => {
                if let Some(g) = guild {
                    self.select(*g, Some(*channel));
                } else {
                    self.select_home(Some(*channel));
                }
            }
        }
        cx.notify();
    }

    pub(in crate::ui) fn command_palette_key_down(
        &mut self,
        keys: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let recording = HOLDER.with(|h| h.borrow().recording);
        if recording {
            if keys.key == "escape" {
                HOLDER.with(|h| h.borrow_mut().recording = false);
                cx.notify();
                return true;
            }
            if let Some(combo) = combo_from_keystroke(
                &keys.key,
                keys.modifiers.control,
                keys.modifiers.shift,
                keys.modifiers.alt,
                keys.modifiers.platform,
            ) {
                set_hotkey(combo);
                HOLDER.with(|h| h.borrow_mut().recording = false);
                cx.notify();
                return true;
            }
            return false;
        }
        if !on() {
            close_modal();
            return false;
        }
        if let Some(combo) = combo_from_keystroke(
            &keys.key,
            keys.modifiers.control,
            keys.modifiers.shift,
            keys.modifiers.alt,
            keys.modifiers.platform,
        ) && combo == hotkey()
        {
            crate::plugins::note(ID);
            if is_open() {
                close_modal();
                cx.notify();
            } else {
                self.open_command_palette(window, cx);
            }
            return true;
        }
        if !is_open() {
            return false;
        }
        let query = HOLDER
            .with(|h| h.borrow().modal.as_ref().map(|m| m.search.clone()))
            .map(|ed| ed.read(cx).text().to_owned())
            .unwrap_or_default();
        let results = self.filtered_actions(&query);
        match keys.key.as_str() {
            "escape" => {
                close_modal();
                cx.notify();
                true
            }
            "up" | "arrowup" => {
                HOLDER.with(|h| {
                    if let Some(m) = h.borrow_mut().modal.as_mut()
                        && !results.is_empty()
                    {
                        m.selected = if m.selected == 0 {
                            results.len() - 1
                        } else {
                            m.selected - 1
                        };
                    }
                });
                cx.notify();
                true
            }
            "down" | "arrowdown" => {
                HOLDER.with(|h| {
                    if let Some(m) = h.borrow_mut().modal.as_mut()
                        && !results.is_empty()
                    {
                        m.selected = (m.selected + 1) % results.len();
                    }
                });
                cx.notify();
                true
            }
            "tab" => {
                let selected = HOLDER.with(|h| h.borrow().modal.as_ref().map_or(0, |m| m.selected));
                if let Some(item) = results.get(selected) {
                    toggle_pin(&item.id);
                    cx.notify();
                }
                true
            }
            "enter" | "return" => {
                let selected = HOLDER.with(|h| h.borrow().modal.as_ref().map_or(0, |m| m.selected));
                if let Some(item) = results.get(selected).cloned() {
                    self.execute_action(&item, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    pub(in crate::ui) fn command_palette_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() {
            close_modal();
            return None;
        }
        let (search, selected) = HOLDER.with(|h| {
            h.borrow()
                .modal
                .as_ref()
                .map(|m| (m.search.clone(), m.selected))
        })?;
        let query = search.read(cx).text().to_owned();
        let results = self.filtered_actions(&query);
        let rows: Vec<AnyElement> = results
            .iter()
            .take(40)
            .enumerate()
            .map(|(idx, item)| {
                let active = idx == selected;
                let pinned = is_pinned(&item.id);
                let action_clone = item.clone();
                let pin_id = item.id.clone();
                div()
                    .id(SharedString::from(format!("cmdpal-row-{idx}")))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(color(if active {
                        "--interactive-background-selected"
                    } else {
                        "--background-base-lower"
                    }))
                    .hover(|s| s.bg(color("--interactive-background-hover")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute_action(&action_clone, window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(item.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(color("--text-muted"))
                                    .child(if pinned {
                                        dc_intl::msg!("plugin.command-palette.pinned", category = item.category)
                                    } else {
                                        item.category.to_owned()
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(item.badge.clone().map(|badge| {
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(color("--background-mod-strong"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-default"))
                                    .child(badge)
                            }))
                            .child(
                                action_chip(
                                    SharedString::from(format!("cmdpal-pin-{idx}")),
                                    if pinned { dc_intl::tr("Unpin") } else { dc_intl::t("uKw3A+") },
                                    false,
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        toggle_pin(&pin_id);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .h(px(38.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .bg(color("--input-background-default"))
                    .border_1()
                    .border_color(color("--input-border-default"))
                    .flex()
                    .items_center()
                    .child(search),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("Up/Down: navigate • Enter: run • Tab: pin • Esc: close")),
            )
            .child(if rows.is_empty() {
                div()
                    .py(px(20.))
                    .flex()
                    .justify_center()
                    .text_size(px(14.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("No matching commands."))
                    .into_any_element()
            } else {
                div()
                    .id("command-palette-list")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(rows)
                    .into_any_element()
            });
        Some(modal::render_large(
            Spec {
                id: "command-palette-modal",
                title: dc_intl::tr("Command Palette").into(),
                subtitle: None,
                body: Some(body.into_any_element()),
                buttons: vec![modal::button(
                    "cmdpal-close",
                    dc_intl::tr("Close"),
                    Tone::Secondary,
                    |_, _, cx| {
                        close_modal();
                        cx.notify();
                    },
                )],
                close: Box::new(|_, _, cx| {
                    close_modal();
                    cx.notify();
                }),
            },
            cx,
        ))
    }

    pub(in crate::ui) fn command_palette_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let recording = HOLDER.with(|h| h.borrow().recording);
        let label = if recording {
            dc_intl::tr("Press key combo...").to_owned()
        } else {
            format_combo(&hotkey())
        };
        div()
            .pt(px(6.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr("Open palette hotkey")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(color("--text-muted"))
                            .child(dc_intl::msg!("plugin.command-palette.current-binding", keys = format_combo(&hotkey()))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        action_chip("cmdpal-hotkey-record", label, false, false).on_click(
                            cx.listener(|_, _, _, cx| {
                                HOLDER.with(|h| h.borrow_mut().recording = true);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        action_chip("cmdpal-open-now", dc_intl::tr("Open Palette"), true, false).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.open_command_palette(window, cx);
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_disables_palette_and_setting() {
        assert!(!read_close_after_execute(&State::default()));
        let mut st = State::default();
        st.set_enabled(ID, true);
        assert!(read_close_after_execute(&st));
        st.set_value(ID, "closeAfterExecute", &Value::Bool(false));
        assert!(!read_close_after_execute(&st));
    }
}
