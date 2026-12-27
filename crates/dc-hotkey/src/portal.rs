//! What the settings can say about keybinds that the desktop portal binds (Wayland): whether the desktop bound one, and
//! to which trigger. On X11, Windows and elsewhere no portal takes part and every function here says so.

use crate::matcher::{KEYBOARD_KEY, KEYBOARD_MODIFIER_KEY, Part};

/// What the desktop answered for one keybind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortalState {
    /// Whether the desktop bound the keybind.
    pub bound: bool,
    /// The trigger the desktop bound, in its own words (`Ctrl+Alt+M`, `Press <Control><Alt>m`), if it names one.
    pub trigger: Option<String>,
    /// Whether that is the recorded shortcut, where it can be told.
    pub matches: Option<bool>,
}

/// Whether the portal can be asked for the shortcut: keys only, exactly one of which is no modifier.
pub fn can_bind(shortcut: &[Part]) -> bool {
    let modifier = |code: u32| matches!(code, 16..=18 | 91 | 92 | 160..=165);
    shortcut
        .iter()
        .all(|part| matches!(part[0], KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY))
        && shortcut.iter().filter(|part| !modifier(part[1])).count() == 1
}

/// A trigger as its modifiers (control, alt, shift, logo) and its key in lower case. `None` for words that are none of
/// the names desktops use in English, so a translated trigger is never taken for another one.
#[cfg(any(test, target_os = "linux"))]
fn parse_trigger(text: &str) -> Option<([bool; 4], String)> {
    let mut words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '+' | '<' | '>'))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    // GNOME writes "Press <Control>m".
    if words.len() > 1 && words[0] == "press" {
        words.remove(0);
    }
    let key = words.pop()?;
    let mut modifiers = [false; 4];
    for word in &words {
        let slot = match word.as_str() {
            "ctrl" | "control" | "primary" => 0,
            "alt" => 1,
            "shift" => 2,
            "logo" | "meta" | "super" => 3,
            _ => return None,
        };
        modifiers[slot] = true;
    }
    Some((modifiers, key))
}

/// Whether the trigger the desktop gives is the one it was asked for, `None` when that cannot be told: a key both write
/// the same way is the same, and only letters, digits and function keys are surely written in one way.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn same_trigger(asked: &str, given: &str) -> Option<bool> {
    let plain = |key: &str| {
        let mut chars = key.chars();
        match (chars.next(), chars.as_str()) {
            (Some(first), "") => first.is_ascii_alphanumeric(),
            (Some('f'), number) => number.parse::<u8>().is_ok(),
            _ => false,
        }
    };
    let (asked_modifiers, asked_key) = parse_trigger(asked)?;
    let (given_modifiers, given_key) = parse_trigger(given)?;
    if asked_key == given_key {
        return Some(asked_modifiers == given_modifiers);
    }
    (plain(&asked_key) && plain(&given_key)).then_some(false)
}

#[cfg(target_os = "linux")]
pub use crate::linux::{active, on_change, open_settings, settings_available};

/// Whether keybinds go through the desktop portal.
#[cfg(not(target_os = "linux"))]
pub fn active() -> bool {
    false
}

/// Whether [`open_settings`] can open the desktop's own settings of the keybinds.
#[cfg(not(target_os = "linux"))]
pub fn settings_available() -> bool {
    false
}

/// Asks the desktop to show its settings of the keybinds.
#[cfg(not(target_os = "linux"))]
pub fn open_settings() {}

/// Calls `changed` whenever an answer of this module may have changed. The last caller stays.
#[cfg(not(target_os = "linux"))]
pub fn on_change(changed: impl Fn() + Send + Sync + 'static) {
    let _ = changed;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::{GAMEPAD_BUTTON, MOUSE_BUTTON};

    #[test]
    fn the_portal_takes_one_key_with_any_modifiers() {
        let key = |code| [KEYBOARD_KEY, code, 1];
        assert!(can_bind(&[key(120)]));
        assert!(can_bind(&[
            key(162),
            [KEYBOARD_MODIFIER_KEY, 160, 1],
            key(77)
        ]));
        assert!(can_bind(&[key(93)]), "menu is a key of its own");
        assert!(!can_bind(&[key(165)]), "a lone modifier");
        assert!(!can_bind(&[key(65), key(66)]), "two keys");
        assert!(!can_bind(&[key(162), [MOUSE_BUTTON, 4, 1]]));
        assert!(!can_bind(&[[GAMEPAD_BUTTON, 1, 1]]));
        assert!(!can_bind(&[]));
    }

    #[test]
    fn triggers_are_compared_as_desktops_write_them() {
        let asked = "CTRL+ALT+m";
        assert_eq!(same_trigger(asked, "Ctrl+Alt+M"), Some(true));
        assert_eq!(same_trigger(asked, "Alt+Ctrl+M"), Some(true));
        assert_eq!(same_trigger(asked, "Press <Control><Alt>m"), Some(true));
        assert_eq!(same_trigger(asked, "Ctrl+M"), Some(false));
        assert_eq!(same_trigger(asked, "Ctrl+Alt+N"), Some(false));
        assert_eq!(same_trigger(asked, "F9"), Some(false));
        assert_eq!(same_trigger("LOGO+space", "Meta+Space"), Some(true));
        assert_eq!(same_trigger("F9", "Press F9"), Some(true));
        // Names that differ between desktops, translations and several triggers say nothing.
        assert_eq!(same_trigger("grave", "`"), None);
        assert_eq!(same_trigger("KP_6", "Num+6"), None);
        assert_eq!(same_trigger(asked, "Strg+Alt+M"), None);
        assert_eq!(same_trigger(asked, "Ctrl+Alt+M, Ctrl+N"), None);
        assert_eq!(same_trigger(asked, "Ctrl++"), None);
        assert_eq!(same_trigger(asked, ""), None);
    }
}
