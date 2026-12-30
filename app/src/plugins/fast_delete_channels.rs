//! FastDeleteChannels (`src/equicordplugins/fastDeleteChannels/index.tsx`, GPL-3.0-or-later):
//! validates keybind matching for showing the inline channel-delete trash button.

pub(crate) const VALID_KEYCODES: &[&str] = &[
    "KeyA",
    "KeyB",
    "KeyC",
    "KeyD",
    "KeyE",
    "KeyF",
    "KeyG",
    "KeyH",
    "KeyI",
    "KeyJ",
    "KeyK",
    "KeyL",
    "KeyM",
    "KeyN",
    "KeyO",
    "KeyP",
    "KeyQ",
    "KeyR",
    "KeyS",
    "KeyT",
    "KeyU",
    "KeyV",
    "KeyW",
    "KeyX",
    "KeyY",
    "KeyZ",
    "Digit0",
    "Digit1",
    "Digit2",
    "Digit3",
    "Digit4",
    "Digit5",
    "Digit6",
    "Digit7",
    "Digit8",
    "Digit9",
    "Space",
    "Backspace",
    "Tab",
    "Enter",
    "ShiftLeft",
    "ShiftRight",
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "Pause",
    "CapsLock",
    "Escape",
    "PageUp",
    "PageDown",
    "End",
    "Home",
    "ArrowLeft",
    "ArrowUp",
    "ArrowRight",
    "ArrowDown",
    "PrintScreen",
    "Insert",
    "Delete",
    "MetaLeft",
    "MetaRight",
    "ContextMenu",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadMultiply",
    "NumpadAdd",
    "NumpadSubtract",
    "NumpadDecimal",
    "NumpadDivide",
    "NumLock",
    "ScrollLock",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
];

/// Converts a web `KeyboardEvent.code` name (e.g. `KeyZ`, `Digit1`, `ArrowUp`) into the name the app gives the key. The
/// two sides of a modifier, and a number of the row and of the pad, are one key to the app; Pause, Caps Lock, Num Lock,
/// Scroll Lock and Print Screen do not reach it.
pub(crate) fn normalize_keycode(code: &str) -> String {
    let trimmed = code.trim();
    if let Some(letter) = trimmed.strip_prefix("Key") {
        return letter.to_ascii_lowercase();
    }
    if let Some(digit) = trimmed.strip_prefix("Digit") {
        return digit.to_ascii_lowercase();
    }
    if let Some(key) = trimmed.strip_prefix("Numpad") {
        return match key {
            "Multiply" => "*".to_owned(),
            "Add" => "+".to_owned(),
            "Subtract" => "-".to_owned(),
            "Decimal" => ".".to_owned(),
            "Divide" => "/".to_owned(),
            digit => digit.to_ascii_lowercase(),
        };
    }
    if let Some(way) = trimmed.strip_prefix("Arrow") {
        return way.to_ascii_lowercase();
    }
    match trimmed {
        "ShiftLeft" | "ShiftRight" => "shift".to_owned(),
        "ControlLeft" | "ControlRight" => "control".to_owned(),
        "AltLeft" | "AltRight" => "alt".to_owned(),
        "MetaLeft" | "MetaRight" => "platform".to_owned(),
        "ContextMenu" => "menu".to_owned(),
        _ => trimmed.to_ascii_lowercase(),
    }
}

pub(crate) struct HeldKeyState<'a> {
    pub key: Option<&'a str>,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

pub(crate) struct HotkeyRule<'a> {
    pub bind: &'a str,
    pub req_ctrl: bool,
    pub req_shift: bool,
    pub req_alt: bool,
}

pub(crate) fn is_valid_keycode(code: &str) -> bool {
    let trimmed = code.trim();
    VALID_KEYCODES
        .iter()
        .any(|valid| valid.eq_ignore_ascii_case(trimmed))
        || (trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_alphanumeric()))
}

pub(crate) fn hotkey_active(held: HeldKeyState<'_>, rule: HotkeyRule<'_>) -> bool {
    let Some(pressed) = held.key else {
        return false;
    };
    if !is_valid_keycode(rule.bind) {
        return false;
    }
    if (rule.req_ctrl && !held.ctrl)
        || (rule.req_shift && !held.shift)
        || (rule.req_alt && !held.alt)
    {
        return false;
    }
    normalize_keycode(pressed) == normalize_keycode(rule.bind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_of_the_original_is_taken_and_named_as_the_app_does() {
        for (code, key) in [
            ("ArrowUp", "up"),
            ("Enter", "enter"),
            ("PageDown", "pagedown"),
            ("ContextMenu", "menu"),
            ("Numpad7", "7"),
            ("NumpadAdd", "+"),
            ("ShiftLeft", "shift"),
            ("MetaRight", "platform"),
        ] {
            assert!(is_valid_keycode(code), "{code}");
            assert!(
                hotkey_active(
                    HeldKeyState {
                        key: Some(key),
                        ctrl: false,
                        shift: false,
                        alt: false,
                    },
                    HotkeyRule {
                        bind: code,
                        req_ctrl: false,
                        req_shift: false,
                        req_alt: false,
                    },
                ),
                "{code}"
            );
        }
    }

    #[test]
    fn matches_configured_keycode_with_required_modifiers() {
        let rule = HotkeyRule {
            bind: "KeyZ",
            req_ctrl: true,
            req_shift: true,
            req_alt: false,
        };
        assert!(hotkey_active(
            HeldKeyState {
                key: Some("z"),
                ctrl: true,
                shift: true,
                alt: false,
            },
            HotkeyRule { ..rule },
        ));
        assert!(!hotkey_active(
            HeldKeyState {
                key: Some("z"),
                ctrl: true,
                shift: false,
                alt: false,
            },
            HotkeyRule { ..rule },
        ));
        assert!(!hotkey_active(
            HeldKeyState {
                key: None,
                ctrl: true,
                shift: true,
                alt: false,
            },
            rule,
        ));
    }
}
