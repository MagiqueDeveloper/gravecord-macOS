//! System-wide push to talk: the keybind recorded on Voice & Video keeps working while another window has the focus.
//!
//! On Windows a low-level keyboard and mouse hook (`SetWindowsHookExW`) reads what is pressed, the way the official
//! client's native input does, and reports when the whole keybind is down. On Linux the desktop portal's
//! GlobalShortcuts binds them on Wayland and XInput 2 raw events read them on X11. Nothing is swallowed and nothing is
//! logged. macOS reads the current state of the configured keys through Core Graphics.
//! [`matcher`] holds the platform independent part. Elsewhere [`start`] refuses and only in-window keybinds work.

pub mod idle;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub mod linux_keys;
#[cfg(target_os = "macos")]
mod macos;
pub mod matcher;
pub mod portal;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod unsupported;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{
    APP_ID, Hook, ModifierTap, MouseTap, active_modifier_codes, raw_mouse_active, resolve_key_code,
    start, start_named, watch_modifiers, watch_mouse,
};
#[cfg(target_os = "macos")]
pub use macos::{
    Hook, ModifierTap, MouseTap, active_modifier_codes, raw_mouse_active, refresh_keyboard_layout,
    resolve_key_code, start, start_named, supports_global_shortcut, watch_modifiers, watch_mouse,
};
pub use matcher::{
    GAMEPAD_BUTTON, KEYBOARD_KEY, KEYBOARD_MODIFIER_KEY, MOUSE_BUTTON, Matcher, Part, key_matches,
};
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::{
    Hook, ModifierTap, MouseTap, active_modifier_codes, raw_mouse_active, resolve_key_code, start,
    start_named, watch_modifiers, watch_mouse,
};
#[cfg(windows)]
pub use windows::{
    Hook, ModifierTap, MouseTap, active_modifier_codes, raw_mouse_active, resolve_key_code, start,
    start_named, watch_modifiers, watch_mouse,
};
