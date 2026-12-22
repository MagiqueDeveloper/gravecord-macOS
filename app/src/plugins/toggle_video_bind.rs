//! ToggleVideoBind (`src/equicordplugins/toggleVideoBind`, GPL-3.0-or-later):
//! matches KeyboardEvent.code names (`KeyX`, `F1`, `Space`, etc.) against GPUI keystrokes.

use gpui::Keystroke;

pub(crate) fn keystroke_to_code(keystroke: &Keystroke) -> Option<String> {
    let k = keystroke.key.as_str();
    if k.len() == 1 {
        let ch = k.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(format!("Key{}", ch.to_ascii_uppercase()));
        }
        if ch.is_ascii_digit() {
            return Some(format!("Digit{ch}"));
        }
    }
    let mapped = match k {
        "backspace" => "Backspace",
        "tab" => "Tab",
        "enter" => "Enter",
        "space" => "Space",
        "escape" => "Escape",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "end" => "End",
        "home" => "Home",
        "left" => "ArrowLeft",
        "up" => "ArrowUp",
        "right" => "ArrowRight",
        "down" => "ArrowDown",
        "insert" => "Insert",
        "delete" => "Delete",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        _ => return None,
    };
    Some(mapped.to_owned())
}

fn unshifted_digit_for_macos(key: &str) -> Option<char> {
    match key {
        "!" => Some('1'),
        "@" => Some('2'),
        "#" => Some('3'),
        "$" => Some('4'),
        "%" => Some('5'),
        "^" => Some('6'),
        "&" => Some('7'),
        "*" => Some('8'),
        "(" => Some('9'),
        ")" => Some('0'),
        _ => None,
    }
}

fn matches_keybind_for(
    is_macos: bool,
    keystroke: &Keystroke,
    bind: &str,
    (req_ctrl, req_shift, req_alt): (bool, bool, bool),
) -> bool {
    let m = &keystroke.modifiers;
    let ctrl_ok = if is_macos {
        if req_ctrl {
            m.platform ^ m.control
        } else {
            !m.platform && !m.control
        }
    } else {
        !m.platform && m.control == req_ctrl
    };
    let folded_digit = if is_macos {
        unshifted_digit_for_macos(&keystroke.key)
    } else {
        None
    };
    let effective_shift = m.shift || folded_digit.is_some();
    if !ctrl_ok || effective_shift != req_shift || m.alt != req_alt || m.function {
        return false;
    }
    if let Some(digit) = folded_digit {
        return format!("Digit{digit}") == bind;
    }
    keystroke_to_code(keystroke).is_some_and(|code| code == bind)
}

pub(crate) fn matches_keybind(
    keystroke: &Keystroke,
    bind: &str,
    req_ctrl: bool,
    req_shift: bool,
    req_alt: bool,
) -> bool {
    matches_keybind_for(
        cfg!(target_os = "macos"),
        keystroke,
        bind,
        (req_ctrl, req_shift, req_alt),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_web_keycodes_and_modifiers() {
        let mut ks = Keystroke::parse("ctrl-shift-x").unwrap();
        ks.modifiers.control = true;
        ks.modifiers.shift = true;
        assert!(matches_keybind(&ks, "KeyX", true, true, false));
        assert!(!matches_keybind(&ks, "KeyX", false, true, false));
        assert!(!matches_keybind(&ks, "KeyY", true, true, false));
    }

    #[test]
    fn macos_supports_command_and_folded_shifted_digits() {
        let cmd_shift_x = Keystroke::parse("cmd-shift-x").unwrap();
        assert!(matches_keybind_for(
            true,
            &cmd_shift_x,
            "KeyX",
            (true, true, false)
        ));
        assert!(!matches_keybind_for(
            true,
            &cmd_shift_x,
            "KeyX",
            (false, true, false)
        ));
        assert!(!matches_keybind_for(
            false,
            &cmd_shift_x,
            "KeyX",
            (true, true, false)
        ));

        // On macOS GPUI folds Shift+1 into key "!" with shift == false.
        let mut folded_cmd_shift_1 = Keystroke::parse("cmd-!").unwrap();
        folded_cmd_shift_1.modifiers.shift = false;
        assert!(matches_keybind_for(
            true,
            &folded_cmd_shift_1,
            "Digit1",
            (true, true, false)
        ));
        assert!(!matches_keybind_for(
            true,
            &folded_cmd_shift_1,
            "Digit1",
            (true, false, false)
        ));
    }
}
