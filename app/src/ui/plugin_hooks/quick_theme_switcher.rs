//! QuickThemeSwitcher (`src/equicordplugins/quickThemeSwitcher.discordDesktop/index.tsx`, GPL-3.0-or-later):
//! Ctrl/Cmd+Shift+Arrows theme cycling across built-in palettes, presets, and local theme JSON files.

use super::super::settings::client_theme::PRESET_IDS;
use super::super::{Root, color};
use crate::plugins::State;
use crate::plugins::quick_theme_switcher::{
    CustomThemePreset, ThemeTarget, sort_targets, step_index,
};
use gpui::{
    AnyElement, Context, IntoElement, Keystroke, Modifiers, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use std::cell::RefCell;

const ID: &str = "QuickThemeSwitcher";

#[derive(Clone, Debug)]
struct Config {
    include_local: bool,
    include_presets: bool,
    sort_order: String,
    auto_refresh: bool,
    show_notifications: bool,
}

#[derive(Default)]
struct SwitcherState {
    targets: Vec<ThemeTarget>,
    index: usize,
    loaded: bool,
}

thread_local! {
    static STATE: RefCell<SwitcherState> = RefCell::new(SwitcherState::default());
}

fn read_in(state: &State) -> Option<Config> {
    if !state.is_on(ID) {
        return None;
    }
    Some(Config {
        include_local: state.value(ID, "includeLocal").as_bool().unwrap_or(true),
        include_presets: state.value(ID, "includeOnline").as_bool().unwrap_or(true),
        sort_order: state
            .value(ID, "sortOrder")
            .as_str()
            .unwrap_or("alphabetical")
            .to_owned(),
        auto_refresh: state.value(ID, "autoRefresh").as_bool().unwrap_or(true),
        show_notifications: state
            .value(ID, "showNotifications")
            .as_bool()
            .unwrap_or(true),
    })
}

fn load_local_themes() -> Vec<CustomThemePreset> {
    let Some(dir) = crate::storage::data_dir().map(|d| d.join("themes")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(parsed) = serde_json::from_slice::<CustomThemePreset>(&bytes)
            && !parsed.colors.is_empty()
        {
            out.push(parsed);
        }
    }
    out
}

fn build_target_list(cfg: &Config) -> Vec<ThemeTarget> {
    let mut out = vec![
        ThemeTarget::BuiltIn {
            name: "Ash".to_owned(),
            theme_proto: 1,
        },
        ThemeTarget::BuiltIn {
            name: "Light".to_owned(),
            theme_proto: 2,
        },
        ThemeTarget::BuiltIn {
            name: "Dark".to_owned(),
            theme_proto: 3,
        },
        ThemeTarget::BuiltIn {
            name: "Onyx".to_owned(),
            theme_proto: 4,
        },
    ];
    if cfg.include_presets {
        for &(name, pid) in PRESET_IDS {
            out.push(ThemeTarget::ClientPreset {
                name: name.to_owned(),
                theme_proto: 3,
                preset_id: pid,
            });
        }
    }
    if cfg.include_local {
        for local in load_local_themes() {
            out.push(ThemeTarget::LocalCustom(local));
        }
    }
    sort_targets(&mut out, &cfg.sort_order);
    out
}

fn matches_quick_theme_modifiers(is_macos: bool, modifiers: Modifiers, typing: bool) -> bool {
    if !modifiers.shift {
        return false;
    }
    if is_macos {
        if modifiers.control && !modifiers.platform {
            return true;
        }
        return modifiers.platform && !modifiers.control && !typing;
    }
    modifiers.control && !modifiers.platform
}

impl Root {
    fn refresh_quick_themes(&self, cfg: &Config) -> Vec<ThemeTarget> {
        let list = build_target_list(cfg);
        STATE.with(|c| {
            let mut st = c.borrow_mut();
            let prev_id = st.targets.get(st.index).map(ThemeTarget::id);
            st.targets = list.clone();
            st.loaded = true;
            if let Some(pid) = prev_id
                && let Some(pos) = st.targets.iter().position(|t| t.id() == pid)
            {
                st.index = pos;
            } else if st.index >= st.targets.len() {
                st.index = 0;
            }
        });
        list
    }

    pub(in crate::ui) fn quick_theme_cycle(&mut self, forward: bool, cx: &mut Context<Self>) {
        if crate::plugins::bypassed() {
            return;
        }
        let Some(cfg) = crate::plugins::with(read_in) else {
            return;
        };
        if cfg.auto_refresh || STATE.with(|c| !c.borrow().loaded) {
            self.refresh_quick_themes(&cfg);
        }
        let target = STATE.with(|c| {
            let mut st = c.borrow_mut();
            if st.targets.is_empty() {
                return None;
            }
            st.index = step_index(st.targets.len(), st.index, forward);
            st.targets.get(st.index).cloned()
        });
        if let Some(target) = target {
            self.quick_apply_theme_target(&target);
            if cfg.show_notifications {
                self.put_app_toast(dc_intl::msg!("plugin.quick-theme-switcher.theme", display_name = dc_intl::tr(target.display_name())), true, cx);
            }
            cx.notify();
        }
    }

    pub(in crate::ui) fn quick_theme_key_down(
        &mut self,
        ks: &Keystroke,
        is_held: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if is_held || crate::plugins::bypassed() {
            return false;
        }
        let Some(cfg) = crate::plugins::with(read_in) else {
            return false;
        };
        let typing = window
            .focused(cx)
            .is_some_and(|handle| crate::editor::is_field(&handle));
        if !matches_quick_theme_modifiers(cfg!(target_os = "macos"), ks.modifiers, typing) {
            return false;
        }
        if ks.modifiers.alt && matches!(ks.key.as_str(), "right" | "left" | "up" | "down" | "r") {
            let list = self.refresh_quick_themes(&cfg);
            if cfg.show_notifications {
                self.put_app_toast(dc_intl::msg!("plugin.quick-theme-switcher.reloaded-themes", list = list.len()), true, cx);
            }
            cx.notify();
            return true;
        }
        match ks.key.as_str() {
            "right" => {
                self.quick_theme_cycle(true, cx);
                true
            }
            "left" => {
                self.quick_theme_cycle(false, cx);
                true
            }
            "down" => {
                self.quick_apply_theme_target(&ThemeTarget::BuiltIn {
                    name: "Dark".to_owned(),
                    theme_proto: 3,
                });
                if cfg.show_notifications {
                    self.put_app_toast(dc_intl::tr("Reset theme to Dark").to_owned(), true, cx);
                }
                cx.notify();
                true
            }
            "up" => {
                self.quick_theme_cycle(true, cx);
                true
            }
            _ => false,
        }
    }

    pub(in crate::ui) fn quick_theme_switcher_settings(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let local_count = STATE.with(|c| {
            let st = c.borrow();
            st.targets.iter().filter(|t| t.is_local()).count()
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(color("--text-muted"))
                    .child(if cfg!(target_os = "macos") {
                        format!(
                            "Cmd+Shift+Left/Right (or Ctrl+Shift+Left/Right while typing) cycles themes; Cmd+Shift+Down resets to Dark; Cmd+Shift+Option reloads ({local_count} local JSON files loaded)."
                        )
                    } else {
                        dc_intl::msg!("plugin.quick-theme-switcher.ctrl-shift-left-right-cycles-themes", local_count = local_count)
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        super::action_chip("qts-prev", dc_intl::tr("Prev Theme"), false, false).on_click(
                            cx.listener(|this, _, _, cx| this.quick_theme_cycle(false, cx)),
                        ),
                    )
                    .child(
                        super::action_chip("qts-next", dc_intl::tr("Next Theme"), true, false).on_click(
                            cx.listener(|this, _, _, cx| this.quick_theme_cycle(true, cx)),
                        ),
                    )
                    .child(
                        super::action_chip("qts-save-local", dc_intl::tr("Save Current Custom"), false, false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_current_custom_theme_file(cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_all_settings() {
        let mut state = State::default();
        assert!(read_in(&state).is_none());
        state.set_enabled(ID, true);
        let cfg = read_in(&state).unwrap();
        assert!(cfg.include_local);
        assert!(cfg.include_presets);
        assert_eq!(cfg.sort_order, "alphabetical");
        assert!(cfg.auto_refresh);
        assert!(cfg.show_notifications);
    }

    #[test]
    fn macos_cmd_shift_yields_while_typing_while_ctrl_shift_still_cycles() {
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let both = Modifiers {
            control: true,
            platform: true,
            shift: true,
            ..Default::default()
        };
        assert!(matches_quick_theme_modifiers(true, cmd_shift, false));
        assert!(!matches_quick_theme_modifiers(true, cmd_shift, true));
        assert!(matches_quick_theme_modifiers(true, ctrl_shift, false));
        assert!(matches_quick_theme_modifiers(true, ctrl_shift, true));
        assert!(!matches_quick_theme_modifiers(true, both, false));
        assert!(matches_quick_theme_modifiers(false, ctrl_shift, true));
        assert!(!matches_quick_theme_modifiers(false, cmd_shift, false));
    }
}
