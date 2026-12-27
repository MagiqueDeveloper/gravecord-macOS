//! The notices about keybinds that go through the desktop portal (Wayland): modules 158935 and 579370.

use super::{color, mask_icon};
use dc_hotkey::{Part, portal};
use gpui::{
    AnyElement, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledText, div,
    prelude::FluentBuilder as _, px,
};
use portal::PortalState;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    /// The portal cannot be asked for the shortcut.
    Unsupported,
    /// The desktop has not bound it.
    NotAllowed,
    /// The desktop bound another trigger.
    OtherTrigger(String),
}

/// Over a keybind's row (`lB`), with the portal in use. `state`: the desktop's answer, once there is one.
fn row_notice(shortcut: &[Part], enabled: bool, state: Option<&PortalState>) -> Option<Notice> {
    if shortcut.is_empty() || !enabled {
        return None;
    }
    if !portal::can_bind(shortcut) {
        return Some(Notice::Unsupported);
    }
    let state = state?;
    if !state.bound {
        return Some(Notice::NotAllowed);
    }
    match (&state.trigger, state.matches) {
        (Some(trigger), Some(false)) => Some(Notice::OtherTrigger(trigger.clone())),
        _ => None,
    }
}

/// Under the push to talk recorder (`r9`), which says nothing of another trigger.
fn recorder_notice(shortcut: &[Part], state: Option<&PortalState>) -> Option<Notice> {
    row_notice(shortcut, true, state).filter(|notice| !matches!(notice, Notice::OtherTrigger(_)))
}

pub(super) fn over_row(
    shortcut: &[Part],
    enabled: bool,
    hook: Option<&dc_hotkey::Hook>,
) -> Option<AnyElement> {
    if !portal::active() {
        return None;
    }
    let state = hook.and_then(dc_hotkey::Hook::portal_state);
    row_notice(shortcut, enabled, state.as_ref()).map(|notice| draw(&notice))
}

pub(super) fn under_recorder(
    shortcut: &[Part],
    hook: Option<&dc_hotkey::Hook>,
) -> Option<AnyElement> {
    if !portal::active() {
        return None;
    }
    let state = hook.and_then(dc_hotkey::Hook::portal_state);
    recorder_notice(shortcut, state.as_ref()).map(|notice| draw(&notice))
}

/// Over the list (`lJ`): the desktop registers the keybinds, with a way to its settings where it has one.
pub(super) fn over_list() -> Option<AnyElement> {
    portal::active().then(|| {
        let button = portal::settings_available().then(|| {
            div()
                .id("keybind-desktop-settings")
                .flex_none()
                .h(px(32.))
                .px(px(11.))
                .rounded(px(crate::ui::theme_radii().sm_or(8.)))
                .border_1()
                .border_color(color("--control-secondary-border-default"))
                .bg(color("--control-secondary-background-default"))
                .hover(|style| style.bg(color("--control-secondary-background-hover")))
                .cursor_pointer()
                .flex()
                .items_center()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--control-secondary-text-default"))
                .whitespace_nowrap()
                .on_click(|_, _, _| portal::open_settings())
                .child(dc_intl::t("ZPHaPE"))
                .into_any_element()
        });
        inline(false, dc_intl::t("AcH7R7").into_any_element(), button)
    })
}

fn draw(notice: &Notice) -> AnyElement {
    match notice {
        Notice::Unsupported => inline(true, dc_intl::t("J0m3aK").into_any_element(), None),
        Notice::NotAllowed => inline(true, dc_intl::t("PTCrUP").into_any_element(), None),
        Notice::OtherTrigger(trigger) => {
            let (text, bold) = other_trigger_text(trigger);
            let bold = bold.into_iter().map(|range| {
                (
                    range,
                    HighlightStyle {
                        font_weight: Some(FontWeight(700.)),
                        ..HighlightStyle::default()
                    },
                )
            });
            inline(
                false,
                StyledText::new(text)
                    .with_highlights(bold)
                    .into_any_element(),
                None,
            )
        }
    }
}

/// "Your desktop has this action bound to **Ctrl+M**.", and what of it is bold.
fn other_trigger_text(trigger: &str) -> (String, Vec<std::ops::Range<usize>>) {
    let mut text = String::new();
    let mut bold = Vec::new();
    for (part, tag) in dc_intl::format_runs("wu2lqV", &[("trigger", trigger.to_owned().into())]) {
        let start = text.len();
        text.push_str(&part);
        if tag.as_deref() == Some("$b") {
            bold.push(start..text.len());
        }
    }
    (text, bold)
}

/// `container_0v8Ae1` of type `warning` or `info`.
fn inline(warning: bool, text: AnyElement, action: Option<AnyElement>) -> AnyElement {
    let (border, background, icon, tint) = if warning {
        (
            "--inlinenotice-border-warning",
            "--background-feedback-mod-warning",
            "warning_triangle",
            "--icon-feedback-warning",
        )
    } else {
        (
            "--inlinenotice-border-info",
            "--background-feedback-mod-info",
            "settings_notice_info",
            "--icon-feedback-info",
        )
    };
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .p(px(12.))
        .rounded(px(crate::ui::theme_radii().sm_or(8.)))
        .border_1()
        .border_color(color(border))
        .bg(color(background))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .child(mask_icon(icon, 16., tint)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-strong"))
                        .child(text),
                ),
        )
        .when_some(action, |this, action| this.child(action))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_hotkey::KEYBOARD_KEY;

    const CTRL_M: [Part; 2] = [[KEYBOARD_KEY, 162, 1], [KEYBOARD_KEY, 77, 1]];
    const RIGHT_ALT: [Part; 1] = [[KEYBOARD_KEY, 165, 1]];

    fn bound(trigger: &str, matches: Option<bool>) -> PortalState {
        PortalState {
            bound: true,
            trigger: Some(trigger.to_owned()),
            matches,
        }
    }

    #[test]
    fn a_row_says_what_keeps_its_keybind_from_working() {
        let row = |state: Option<&PortalState>| row_notice(&CTRL_M, true, state);
        assert_eq!(row(None), None, "the desktop has not answered");
        assert_eq!(row(Some(&PortalState::default())), Some(Notice::NotAllowed));
        assert_eq!(row(Some(&bound("Ctrl+M", Some(true)))), None);
        assert_eq!(row(Some(&bound("Strg+M", None))), None);
        let other = bound("Ctrl+N", Some(false));
        assert_eq!(
            row(Some(&other)),
            Some(Notice::OtherTrigger("Ctrl+N".to_owned()))
        );
        assert_eq!(recorder_notice(&CTRL_M, Some(&other)), None);

        assert_eq!(row_notice(&RIGHT_ALT, true, None), Some(Notice::Unsupported));
        assert_eq!(recorder_notice(&RIGHT_ALT, None), Some(Notice::Unsupported));
        assert_eq!(row_notice(&RIGHT_ALT, false, None), None, "switched off");
        assert_eq!(row_notice(&[], true, None), None);
    }

    #[test]
    fn the_notices_have_their_words() {
        for key in ["J0m3aK", "AcH7R7", "PTCrUP", "ZPHaPE"] {
            assert!(!dc_intl::t(key).is_empty(), "{key}");
        }
        let (text, bold) = other_trigger_text("Ctrl+N");
        assert_eq!(text, "Your desktop has this action bound to Ctrl+N.");
        assert_eq!(bold.len(), 1);
        assert_eq!(&text[bold[0].clone()], "Ctrl+N");
    }
}
