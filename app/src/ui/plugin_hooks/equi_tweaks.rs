//! EquiTweaks UI hooks: 19 toggles wired across camera mirror, activity cards, compact role icons,
//! downloads, bullets, modal animations, onboarding, badges, spellcheck auto-correct, and more
//! (Equicord `src/equicordplugins/equiTweaks`, GPL-3.0-or-later).

use crate::editor::Editor;
use super::super::picker::Tab;
use super::super::settings::{SAFETY_HUB_KEY, Standing, standing_of, standing_request};
use super::super::tooltip::{Side, Tip};
use super::super::{Root, color};
use crate::plugins::equi_tweaks::{
    ID, apply_suggestion_casing, is_word_boundary_char, trailing_word_range,
};
use dc_state::Id;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, px, svg,
};
use serde_json::Value;
use std::cell::Cell;

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(|s| s.is_on(ID))
}

fn flag(key: &str) -> bool {
    on() && crate::plugins::with(|s| s.value(ID, key) == Value::Bool(true))
}

/// Our own camera is drawn unmirrored (`video_tiles::mirrored`).
pub(in crate::ui) fn no_mirrored_camera() -> bool {
    flag("noMirroredCamera")
}

pub(in crate::ui) fn remove_activity_section() -> bool {
    flag("removeActivitySection")
}

pub(in crate::ui) fn show_your_own_activity_buttons() -> bool {
    flag("showYourOwnActivityButtons")
}

pub(in crate::ui) fn refresh_slash_commands() -> bool {
    flag("refreshSlashCommands")
}

pub(in crate::ui) fn force_role_icon() -> bool {
    flag("forceRoleIcon")
}

pub(in crate::ui) fn account_standing_button() -> bool {
    flag("accountStandingButton")
}

pub(in crate::ui) fn restore_file_download_button() -> bool {
    flag("restoreFileDownloadButton")
}

/// `noBulletPoints`' pre-send listener.
pub(crate) fn no_bullet_points_send(content: String) -> String {
    if flag("noBulletPoints") {
        crate::plugins::equi_tweaks::escape_bullets(&content)
    } else {
        content
    }
}

pub(in crate::ui) fn no_modal_animation() -> bool {
    flag("noModalAnimation")
}

pub(crate) fn disable_holiday_notifications() -> bool {
    flag("disableHolidayNotifications")
}

pub(crate) fn json_gateway() -> bool {
    flag("jsonGateway")
}

pub(in crate::ui) fn no_onboarding() -> bool {
    flag("noOnboarding")
}

pub(in crate::ui) fn remove_channel_suggestions() -> bool {
    flag("removeChannelSuggestions")
}

pub(in crate::ui) fn show_all_badges() -> bool {
    flag("showAllBadges")
}

/// `enableAutoCorrect` puts a check row in the chat box menu, which turns `autoCorrect`: its state, or nothing
/// without the row.
pub(in crate::ui) fn auto_correct_row() -> Option<bool> {
    flag("enableAutoCorrect").then(|| flag("autoCorrect"))
}

pub(in crate::ui) fn toggle_auto_correct() {
    let on = !flag("autoCorrect");
    crate::plugins::update(|state| {
        state.set_value(ID, "autoCorrect", &Value::Bool(on));
    });
}

pub(in crate::ui) fn auto_correct_enabled() -> bool {
    auto_correct_row() == Some(true)
}

/// The profile link the plugin gives the connections that have none.
pub(in crate::ui) fn platform_url(kind: &str, id: &str, name: &str) -> Option<String> {
    let url = match kind {
        "xbox" => format!("https://www.xbox.com/play/user/{name}"),
        "epicgames" => format!("https://store.epicgames.com/u/{id}"),
        _ => return None,
    };
    on().then_some(url)
}

/// `StandingConfig`: the label, the colour under the pointer and the icon.
fn standing_look(standing: Option<Standing>) -> (&'static str, &'static str, &'static str) {
    let (tint, glyph) = match standing {
        None | Some(Standing::AllGood) => {
            return (dc_intl::tr("All good!"), "--status-positive", "plugin_shield");
        }
        Some(Standing::Limited) => ("--status-warning", "warning_triangle"),
        Some(Standing::VeryLimited) => ("--orange-345", "warning_triangle"),
        Some(Standing::AtRisk) => ("--status-danger", "warning_triangle"),
        Some(Standing::Suspended) => ("--interactive-muted", "warning_triangle"),
    };
    (standing.unwrap_or(Standing::AllGood).label(), tint, glyph)
}

thread_local! {
    /// The account whose standing was asked for (`fetchSafetyHub` while the store is empty).
    static STANDING_ASKED: Cell<Option<Id>> = const { Cell::new(None) };
    /// The channel the open GIF picker types in, and the number of its loop.
    static GIF_TYPING: Cell<(Option<Id>, u64)> = const { Cell::new((None, 0)) };
}

/// `setInterval(type, 8000)`.
const GIF_TYPING_EVERY: std::time::Duration = std::time::Duration::from_secs(8);

impl Root {
    /// The title bar's account standing (`StandingButton`).
    pub(in crate::ui) fn account_standing_header_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !account_standing_button() {
            return None;
        }
        let me = self.stores.current_user.as_ref()?.id;
        let answer = self.fetched.get(SAFETY_HUB_KEY);
        if answer.is_none() && STANDING_ASKED.replace(Some(me)) != Some(me) {
            let _ = self.requests.send(standing_request());
        }
        let (label, hovered, glyph) = standing_look(answer.and_then(standing_of));
        let button = div()
            .id("equitweaks-standing")
            .group("equitweaks-standing")
            .size(px(24.))
            .mr(px(12.))
            .rounded(px(6.))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(color("--background-mod-normal")))
            .child(
                svg()
                    .path(SharedString::from(format!("icons/{glyph}.svg")))
                    .size(px(18.))
                    .flex_none()
                    .text_color(color("--icon-muted"))
                    .group_hover("equitweaks-standing", move |style| {
                        style.text_color(color(hovered))
                    }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.tip = None;
                this.open_standing_panel(cx);
            }));
        Some(
            self.with_tip(
                "equitweaks-standing-tip",
                Tip::text(label, Side::Bottom),
                button,
                cx,
            )
            .into_any_element(),
        )
    }

    /// `useGifPickerTyping`: typing is sent when the GIF picker opens in a channel, and every 8 seconds while it is
    /// open there.
    pub(in crate::ui) fn gif_picker_typing_start(&mut self, cx: &mut Context<Self>) {
        if !flag("gifPickerTyping") {
            return;
        }
        let Some(channel) = self.gif_picker_channel() else {
            return;
        };
        let (typing, turn) = GIF_TYPING.get();
        if typing == Some(channel) {
            return;
        }
        let turn = turn + 1;
        GIF_TYPING.set((Some(channel), turn));
        cx.spawn(async move |this, cx| {
            loop {
                let open = this.update(cx, |this, _| {
                    let open = GIF_TYPING.get().1 == turn
                        && this.gif_picker_channel() == Some(channel)
                        && flag("gifPickerTyping");
                    if open {
                        let _ = this
                            .requests
                            .send(crate::net::Request::Typing { channel });
                    } else if GIF_TYPING.get().1 == turn {
                        GIF_TYPING.set((None, turn));
                    }
                    open
                });
                if !open.unwrap_or(false) {
                    break;
                }
                cx.background_executor().timer(GIF_TYPING_EVERY).await;
            }
        })
        .detach();
    }

    /// The channel whose GIF picker is open.
    fn gif_picker_channel(&self) -> Option<Id> {
        self.picker
            .as_ref()
            .filter(|picker| picker.tab == Tab::Gifs)
            .and(self.channel)
    }
}

/// Runs automatic spellcheck correction right after typing a whitespace/punctuation boundary.
pub(crate) fn maybe_auto_correct_after_insert(
    editor: &mut Editor,
    inserted: &str,
    cx: &mut Context<Editor>,
) {
    if !auto_correct_enabled() || !crate::spellcheck::is_enabled() {
        return;
    }
    let Some(last) = inserted.chars().next_back() else {
        return;
    };
    if !is_word_boundary_char(last) || inserted.chars().count() > 2 {
        return;
    }
    let Some(caret) = editor.collapsed_caret() else {
        return;
    };
    let text = editor.text().to_owned();
    let word_end = caret.saturating_sub(last.len_utf8());
    let Some(range) = trailing_word_range(&text, word_end) else {
        return;
    };
    let word = text[range.clone()].to_owned();
    if crate::spellcheck::has_learned_word(&word) {
        return;
    }
    let expected = word.clone();
    cx.spawn(async move |this, cx| {
        let suggestions = cx
            .background_executor()
            .spawn(async move {
                crate::spellcheck::ensure_languages();
                let mut miss = crate::spellcheck::service()
                    .check(expected.clone())
                    .recv()
                    .ok()?;
                if miss.is_empty() {
                    return None;
                }
                let range = miss.swap_remove(0);
                if range.start != 0 || range.end != expected.len() {
                    return None;
                }
                crate::spellcheck::service().suggest(&expected).recv().ok()
            })
            .await;
        if let Some(list) = suggestions
            && let Some(first) = list.first()
        {
            let replacement = apply_suggestion_casing(&word, first);
            if replacement != word {
                let _ = this.update(cx, |editor, cx| {
                    let current = editor.text();
                    if current.get(range.clone()) == Some(word.as_str()) {
                        editor.replace_range(range, &replacement, cx);
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_disables_all_equitweaks_flags() {
        assert!(!on());
        assert!(!no_mirrored_camera());
        assert!(!remove_activity_section());
        assert!(!show_your_own_activity_buttons());
        assert!(!refresh_slash_commands());
        assert!(!force_role_icon());
        assert!(!account_standing_button());
        assert!(!restore_file_download_button());
        assert_eq!(no_bullet_points_send("- a".to_owned()), "- a");
        assert_eq!(platform_url("xbox", "1", "ivy"), None);
        assert!(!no_modal_animation());
        assert!(!disable_holiday_notifications());
        assert!(!json_gateway());
        assert!(!no_onboarding());
        assert!(!remove_channel_suggestions());
        assert!(!show_all_badges());
        assert_eq!(auto_correct_row(), None);
        assert!(!auto_correct_enabled());
    }

    #[test]
    fn the_standing_button_names_the_standing() {
        assert_eq!(standing_look(None).0, "All good!");
        assert_eq!(
            standing_look(Some(Standing::AtRisk)),
            ("At risk", "--status-danger", "warning_triangle")
        );
    }

    #[cfg(feature = "capture")]
    #[test]
    fn its_own_places_follow_the_settings() {
        super::super::test_root::run(ID, |root, cx| {
            let set = |key: &'static str| {
                crate::plugins::update_on_this_thread(|state| {
                    state.set_value(ID, key, &Value::Bool(true));
                });
            };
            assert_eq!(
                platform_url("xbox", "1", "ivy").as_deref(),
                Some("https://www.xbox.com/play/user/ivy")
            );
            assert_eq!(
                platform_url("epicgames", "1", "ivy").as_deref(),
                Some("https://store.epicgames.com/u/1")
            );
            // The list marker is escaped in what is sent.
            assert_eq!(crate::plugins::outgoing_send("- a", None), "- a");
            set("noBulletPoints");
            assert_eq!(crate::plugins::outgoing_send("- a", None), "\\- a");
            // The chat box menu gains its row.
            assert_eq!(auto_correct_row(), None);
            set("enableAutoCorrect");
            assert_eq!(auto_correct_row(), Some(false));
            set("autoCorrect");
            assert!(auto_correct_enabled());
            // The command stands in the list of commands.
            let named = |root: &Root| {
                root.plugin_commands()
                    .iter()
                    .any(|command| command.name == "refresh-commands")
            };
            assert!(!named(root));
            set("refreshSlashCommands");
            assert!(named(root));
            // The title bar's button.
            assert!(root.account_standing_header_button(cx).is_none());
            set("accountStandingButton");
            assert!(root.account_standing_header_button(cx).is_some());
        });
    }
}
