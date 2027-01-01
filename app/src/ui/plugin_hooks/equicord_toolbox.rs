//! EquicordToolbox (`src/equicordplugins/equicordToolbox/index.tsx`, GPL-3.0-or-later):
//! header-bar toolbox button opening quick plugin actions and live plugin toggles.

use super::super::tooltip::{Side, Tip};
use super::super::{Root, color, editor_style, icon};
use crate::editor::{Editor, EditorEvent};
use crate::plugins::{self, State};
use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, deferred, div, prelude::*, px,
};
use std::cell::RefCell;

const ID: &str = "EquicordToolbox";

#[derive(Default)]
struct ToolboxUi {
    open: bool,
    search: Option<Entity<Editor>>,
    _sub: Option<Subscription>,
}

thread_local! {
    static UI: RefCell<ToolboxUi> = RefCell::new(ToolboxUi::default());
}

fn read_in(state: &State) -> Option<bool> {
    if !state.is_on(ID) {
        return None;
    }
    Some(state.value(ID, "showPluginMenu").as_bool().unwrap_or(true))
}

pub(in crate::ui) fn show_button() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(read_in).is_some()
}

pub(in crate::ui) fn close() -> bool {
    UI.with(|c| {
        let mut ui = c.borrow_mut();
        if ui.open {
            ui.open = false;
            true
        } else {
            false
        }
    })
}

impl Root {
    pub(in crate::ui) fn equicord_toolbox_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !show_button() {
            return None;
        }
        let open = UI.with(|c| c.borrow().open);
        let btn = div()
            .id("equicord-toolbox-btn")
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(open, |s| s.bg(color("--background-mod-subtle")))
            .hover(|s| s.bg(color("--background-mod-subtle")))
            .child(icon(
                "settings_plugins",
                18.,
                if open {
                    "--text-strong"
                } else {
                    "--interactive-icon-default"
                },
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.tip = None;
                UI.with(|c| {
                    let mut st = c.borrow_mut();
                    st.open = !st.open;
                });
                cx.notify();
            }));
        Some(
            self.with_tip(
                "equicord-toolbox",
                Tip::text(dc_intl::tr("Plugin Toolbox"), Side::Bottom),
                btn,
                cx,
            )
            .into_any_element(),
        )
    }

    pub(in crate::ui) fn equicord_toolbox_popout(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let show_plugins = crate::plugins::with(read_in)?;
        let is_open = UI.with(|c| c.borrow().open);
        if !is_open {
            return None;
        }
        let search_ed = UI.with(|cell| {
            let mut st = cell.borrow_mut();
            if let Some(ed) = st.search.as_ref() {
                return ed.clone();
            }
            let ed = cx.new(|cx| {
                let mut e = Editor::new(editor_style(), cx);
                e.set_keeps_text(true);
                e.set_single_line(true);
                e.set_placeholder(dc_intl::tr("Filter plugins...").to_owned());
                e
            });
            let sub = cx.subscribe(&ed, |_, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited | EditorEvent::Submit(_)) {
                    cx.notify();
                }
            });
            st._sub = Some(sub);
            st.search = Some(ed.clone());
            ed
        });
        let query = search_ed.read(cx).text().trim().to_lowercase();
        let snapshot = plugins::snapshot();
        let filtered: Vec<&'static plugins::Def> = plugins::DEFS
            .iter()
            .filter(|def| query.is_empty() || def.name.to_lowercase().contains(&query))
            .take(40)
            .collect();

        let action_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(28.))
                .px(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .flex()
                .items_center()
                .text_size(px(13.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-default"))
                .hover(|s| s.bg(color("--interactive-background-hover")))
                .child(div().min_w_0().truncate().child(label))
        };

        let panel = div()
            .id("equicord-toolbox-menu")
            .occlude()
            .w(px(290.))
            .p(px(10.))
            .rounded(px(10.))
            .bg(color("--background-surface-higher"))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![super::super::shadow_high()])
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::uppercase(dc_intl::tr("Plugin Toolbox"))),
            )
            .child(
                action_btn("tb-open-plugins", dc_intl::tr("Open Plugins Settings")).on_click(cx.listener(
                    |this, _, _, cx| {
                        close();
                        this.open_settings_section("Plugins", cx);
                    },
                )),
            )
            .child(
                action_btn(
                    "tb-master-switch",
                    if snapshot.master {
                        dc_intl::tr("Disable All Plugins")
                    } else {
                        dc_intl::tr("Enable All Plugins")
                    },
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    plugins::update(|s| s.master = !s.master);
                    cx.notify();
                })),
            )
            .when(plugins::on("CommandPalette"), |this| {
                this.child(
                    action_btn("tb-cmd-palette", dc_intl::tr("Open Command Palette")).on_click(cx.listener(
                        |this, _, window, cx| {
                            close();
                            this.open_command_palette(window, cx);
                        },
                    )),
                )
            })
            .when(plugins::on("KeyboardNavigation"), |this| {
                this.child(
                    action_btn("tb-keyboard-nav", dc_intl::tr("Open Keyboard Navigation")).on_click(cx.listener(
                        |this, _, window, cx| {
                            close();
                            this.keyboard_navigation_open(window, cx);
                        },
                    )),
                )
            })
            .when(plugins::on("RandomVoice"), |this| {
                this.child(
                    action_btn("tb-random-voice", dc_intl::tr("Join Random Voice Channel")).on_click(
                        cx.listener(|this, _, _, cx| {
                            close();
                            this.join_random_voice_channel(cx);
                        }),
                    ),
                )
            })
            .when(super::game_activity_toggle::in_toolbox(), |this| {
                let sharing = self.pref_on("activity_privacy_setting", true);
                this.child(
                    action_btn("tb-game-activity", dc_intl::tr("Enable Game Activity"))
                        .justify_between()
                        .child(super::super::context_menu::menu_check_box(sharing))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_pref("activity_privacy_setting", true);
                            cx.notify();
                        })),
                )
            })
            .when(plugins::on("VoiceChannelLog"), |this| {
                this.child(
                    action_btn("tb-voice-channel-log", dc_intl::tr("Voice Channel Logs")).on_click(cx.listener(
                        |this, _, _, cx| {
                            close();
                            if let Some(channel) = this.call.as_ref().map(|call| call.channel) {
                                this.open_voice_channel_log(channel, cx);
                            }
                            cx.notify();
                        },
                    )),
                )
            })
            .when(plugins::on("Ghosted"), |this| {
                this.child(
                    action_btn("tb-ghosted", dc_intl::tr("View Ghosted DMs")).on_click(cx.listener(
                        |this, _, _, cx| {
                            close();
                            this.ghosted_open(cx);
                        },
                    )),
                )
            })
            .when(show_plugins, |this| {
                this.child(div().h(px(1.)).bg(color("--border-subtle")))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(color("--input-background-default"))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .child(search_ed),
                    )
                    .child(
                        div()
                            .id("tb-plugin-scroll")
                            .max_h(px(220.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(filtered.into_iter().map(|def| {
                                let pid = def.id;
                                let enabled = snapshot.enabled(pid);
                                div()
                                    .id(SharedString::from(format!("tb-plugin-{pid}")))
                                    .h(px(28.))
                                    .px(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(color("--interactive-background-hover")))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.switch_plugin(pid, !enabled);
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(color(if enabled {
                                                "--text-strong"
                                            } else {
                                                "--text-muted"
                                            }))
                                            .truncate()
                                            .child(def.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color(if enabled {
                                                "--text-feedback-positive"
                                            } else {
                                                "--text-muted"
                                            }))
                                            .child(if enabled { dc_intl::tr("ON") } else { dc_intl::tr("OFF") }),
                                    )
                            })),
                    )
            });

        Some(
            deferred(
                div()
                    .id("equicord-toolbox-overlay")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            close();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(52.))
                            .right(px(56.))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .child(panel),
                    ),
            )
            .with_priority(6)
            .stacked()
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_show_plugin_menu() {
        let mut state = State::default();
        assert!(read_in(&state).is_none());
        state.set_enabled(ID, true);
        assert_eq!(read_in(&state), Some(true));
    }
}
