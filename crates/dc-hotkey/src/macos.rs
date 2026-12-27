use crate::{KEYBOARD_KEY, KEYBOARD_MODIFIER_KEY, MOUSE_BUTTON, Part};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const SESSION: i32 = 0;
const COMMAND: u32 = 1;
const SHIFT: u32 = 2;
const KEY_DOWN: u16 = 0;
const NO_DEAD_KEYS: u32 = 1;
const KEY_COUNT: usize = 128;
const SHIFT_KEYS: &[u16] = &[56, 60];

static KEYBOARD_LAYOUT: Mutex<Option<KeyboardLayout>> = Mutex::new(None);
static LAYOUT_REVISION: AtomicUsize = AtomicUsize::new(0);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        key: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_state: *mut u32,
        capacity: usize,
        count: *mut usize,
        text: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(value: *const c_void);
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

/// Fixed keys and the ANSI fallback for printable keys without a layout translation.
fn fallback_key_codes(vk: u32) -> &'static [u16] {
    match vk {
        8 => &[51],
        9 => &[48],
        13 => &[36, 76],
        16 => SHIFT_KEYS,
        17 => &[59, 62],
        18 => &[58, 61],
        20 => &[57],
        27 => &[53],
        32 => &[49],
        33 => &[116],
        34 => &[121],
        35 => &[119],
        36 => &[115],
        37 => &[123],
        38 => &[126],
        39 => &[124],
        40 => &[125],
        45 => &[114],
        46 => &[117],
        48..=57 => &[29, 18, 19, 20, 21, 23, 22, 26, 28, 25][(vk - 48) as usize..][..1],
        65..=90 => &[
            0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7,
            16, 6,
        ][(vk - 65) as usize..][..1],
        91 => &[55],
        92 => &[54],
        93 => &[55, 54],
        96..=105 => &[82, 83, 84, 85, 86, 87, 88, 89, 91, 92][(vk - 96) as usize..][..1],
        106 => &[67],
        107 => &[69],
        109 => &[78],
        110 => &[65],
        111 => &[75],
        112..=131 => &[
            122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80,
            90,
        ][(vk - 112) as usize..][..1],
        144 => &[71],
        160 => &[56],
        161 => &[60],
        162 => &[59],
        163 => &[62],
        164 => &[58],
        165 => &[61],
        186 => &[41],
        187 => &[24],
        188 => &[43],
        189 => &[27],
        190 => &[47],
        191 => &[44],
        192 | 223 => &[50],
        219 => &[33],
        220 => &[42],
        221 => &[30],
        222 => &[39],
        226 => &[81],
        _ => &[],
    }
}

fn printable_character(vk: u32) -> Option<char> {
    Some(match vk {
        48..=57 | 65..=90 => char::from(vk as u8),
        186 => ';',
        187 => '=',
        188 => ',',
        189 => '-',
        190 => '.',
        191 => '/',
        192 | 223 => '`',
        219 => '[',
        220 => '\\',
        221 => ']',
        222 => '\'',
        _ => return None,
    })
}

struct KeyboardLayout {
    plain: [Option<char>; KEY_COUNT],
    shifted: [Option<char>; KEY_COUNT],
    command: [Option<char>; KEY_COUNT],
    command_shifted: [Option<char>; KEY_COUNT],
    always_command: bool,
}

impl KeyboardLayout {
    fn new(translate: impl Fn(u16, u32) -> Option<char>) -> Self {
        let table = |modifiers| std::array::from_fn(|code| translate(code as u16, modifiers));
        let plain = table(0);
        let command = table(COMMAND);
        // Match GPUI's handling of non-Latin input sources with a Latin Command layout.
        let always_command = plain[0].is_some_and(|character| !character.is_ascii())
            && command[0].is_some_and(|character| character.is_ascii());
        Self {
            plain,
            shifted: table(SHIFT),
            command,
            command_shifted: table(COMMAND | SHIFT),
            always_command,
        }
    }

    fn resolve(&self, character: char, command: bool) -> Option<NativePart> {
        let (plain, shifted) = if command || self.always_command {
            (&self.command, &self.command_shifted)
        } else {
            (&self.plain, &self.shifted)
        };
        for (table, needs_shift) in [(plain, false), (shifted, true)] {
            let keys: Vec<_> = table
                .iter()
                .enumerate()
                // Main-row keys and the numeric keypad have separate stored codes.
                .filter(|(code, _)| {
                    !matches!(
                        code,
                        65 | 67 | 69 | 71 | 75 | 76 | 78 | 81..=89 | 91 | 92 | 95
                    )
                })
                .filter_map(|(code, translated)| {
                    translated
                        .is_some_and(|translated| translated.eq_ignore_ascii_case(&character))
                        .then_some(code as u16)
                })
                .collect();
            if !keys.is_empty() {
                return Some(NativePart::Keyboard { keys, needs_shift });
            }
        }
        None
    }
}

/// Refreshes the mapping for existing global shortcuts when the Mac changes input source.
pub fn refresh_keyboard_layout() {
    // Carbon's Text Input Source Services are main-thread-only. The workers see just the translated map.
    if unsafe { pthread_main_np() } == 0 {
        return;
    }
    let layout = unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            None
        } else {
            let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
            let bytes = if data.is_null() {
                std::ptr::null()
            } else {
                CFDataGetBytePtr(data)
            };
            let layout = (!bytes.is_null()).then(|| {
                let keyboard_type = u32::from(LMGetKbdType());
                KeyboardLayout::new(|code, modifiers| {
                    let mut buffer = [0; 4];
                    let mut count = 0;
                    let mut dead_state = 0;
                    let status = UCKeyTranslate(
                        bytes,
                        code,
                        KEY_DOWN,
                        modifiers,
                        keyboard_type,
                        NO_DEAD_KEYS,
                        &mut dead_state,
                        buffer.len(),
                        &mut count,
                        buffer.as_mut_ptr(),
                    );
                    (status == 0 && count == 1)
                        .then(|| char::from_u32(u32::from(buffer[0])))
                        .flatten()
                })
            });
            CFRelease(source);
            layout
        }
    };
    if let Ok(mut current) = KEYBOARD_LAYOUT.lock() {
        *current = layout;
        LAYOUT_REVISION.fetch_add(1, Ordering::Release);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum NativePart {
    Keyboard { keys: Vec<u16>, needs_shift: bool },
    Mouse(u32),
    Unsupported,
}

fn resolve_shortcut(shortcut: &[Part], layout: Option<&KeyboardLayout>) -> Vec<NativePart> {
    let command = shortcut.iter().any(|[kind, code, _]| {
        matches!(*kind, KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY) && (91..=93).contains(code)
    });
    shortcut
        .iter()
        .map(|&[kind, code, _]| match kind {
            KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY => {
                if let (Some(character), Some(layout)) = (printable_character(code), layout)
                    && let Some(translated) = layout.resolve(character, command)
                {
                    return translated;
                }
                let keys = fallback_key_codes(code);
                if keys.is_empty() {
                    NativePart::Unsupported
                } else {
                    NativePart::Keyboard {
                        keys: keys.to_vec(),
                        needs_shift: false,
                    }
                }
            }
            MOUSE_BUTTON if (1..=31).contains(&code) => NativePart::Mouse(code),
            _ => NativePart::Unsupported,
        })
        .collect()
}

fn current_shortcut(shortcut: &[Part]) -> Vec<NativePart> {
    match KEYBOARD_LAYOUT.lock() {
        Ok(layout) => resolve_shortcut(shortcut, layout.as_ref()),
        Err(_) => resolve_shortcut(shortcut, None),
    }
}

fn down(part: &NativePart) -> bool {
    // These native calls query only the keys and buttons in the user's shortcut.
    unsafe {
        match part {
            NativePart::Keyboard { keys, needs_shift } => {
                (!needs_shift
                    || SHIFT_KEYS
                        .iter()
                        .any(|&key| CGEventSourceKeyState(SESSION, key)))
                    && keys.iter().any(|&key| CGEventSourceKeyState(SESSION, key))
            }
            NativePart::Mouse(button) => CGEventSourceButtonState(SESSION, *button),
            NativePart::Unsupported => false,
        }
    }
}

/// Shift, control, alt/option, and command/windows virtual-key codes (matching `matcher.rs`, plus `93` for
/// right Command on macOS).
fn is_modifier_code(code: u32) -> bool {
    matches!(code, 16..=18 | 91..=93 | 160..=165)
}

/// A part that is not a modifier key: a letter, a function key, or a mouse button.
fn is_main_part(&[kind, code, _]: &Part) -> bool {
    match kind {
        KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY => !is_modifier_code(code),
        MOUSE_BUTTON => true,
        _ => false,
    }
}

fn is_modifier_part(&[kind, code, _]: &Part) -> bool {
    matches!(kind, KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY) && is_modifier_code(code)
}

#[derive(Default)]
struct PollState {
    held: bool,
    main_down_before: bool,
}

impl PollState {
    fn reset_main(&mut self) {
        self.main_down_before = false;
    }

    fn step(
        &mut self,
        shortcut: &[Part],
        native: &[NativePart],
        trigger_on_main: bool,
        is_down: impl Fn(&NativePart) -> bool,
    ) -> Option<bool> {
        let combo = shortcut.iter().any(is_modifier_part) && shortcut.iter().any(is_main_part);
        let main_down = combo
            && shortcut
                .iter()
                .zip(native)
                .filter(|(part, _)| is_main_part(part))
                .all(|(_, native)| is_down(native));
        let main_pressed = main_down && !self.main_down_before;
        self.main_down_before = main_down;
        let all = !native.is_empty() && native.iter().all(&is_down);
        // With trigger-on-main set, a modifier+main combo starts only on a fresh main press, so holding or
        // bouncing the modifier while the main key stays down cannot refire it.
        let next = all && (!combo || !trigger_on_main || self.held || main_pressed);
        (std::mem::replace(&mut self.held, next) != next).then_some(next)
    }
}

pub struct Hook {
    updates: Option<mpsc::Sender<Vec<Part>>>,
    trigger_on_main: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

/// Whether every part can be monitored by Core Graphics outside the app window.
pub fn supports_global_shortcut(shortcut: &[Part]) -> bool {
    shortcut.iter().all(|&[kind, code, _]| match kind {
        KEYBOARD_KEY | KEYBOARD_MODIFIER_KEY => !fallback_key_codes(code).is_empty(),
        MOUSE_BUTTON => (1..=31).contains(&code),
        _ => false,
    })
}

/// macOS has no portal to describe a trigger in: the name and description are ignored.
pub fn start_named(
    _name: &str,
    _description: &str,
    shortcut: Vec<Part>,
    on_change: impl Fn(bool) + Send + Sync + 'static,
) -> Result<Hook, &'static str> {
    start(shortcut, on_change)
}

pub fn start(
    mut shortcut: Vec<Part>,
    on_change: impl Fn(bool) + Send + Sync + 'static,
) -> Result<Hook, &'static str> {
    if !supports_global_shortcut(&shortcut) {
        return Err("This shortcut has a key macOS cannot monitor globally");
    }
    if LAYOUT_REVISION.load(Ordering::Acquire) == 0 {
        refresh_keyboard_layout();
    }
    static REQUEST_PERMISSION: Once = Once::new();
    if !unsafe { CGPreflightListenEventAccess() } {
        REQUEST_PERMISSION.call_once(|| unsafe {
            CGRequestListenEventAccess();
        });
        return Err("Allow gravecord in System Settings → Privacy & Security → Input Monitoring");
    }

    let (updates, changes) = mpsc::channel();
    let trigger_on_main = Arc::new(AtomicBool::new(false));
    let worker_trigger_on_main = Arc::clone(&trigger_on_main);
    let worker = thread::Builder::new()
        .name("gravecord-hotkey".to_owned())
        .spawn(move || {
            let mut poll = PollState::default();
            let mut revision = LAYOUT_REVISION.load(Ordering::Acquire);
            let mut native = current_shortcut(&shortcut);
            loop {
                let current = LAYOUT_REVISION.load(Ordering::Acquire);
                if revision != current {
                    revision = current;
                    native = current_shortcut(&shortcut);
                }
                if let Some(next) = poll.step(
                    &shortcut,
                    &native,
                    worker_trigger_on_main.load(Ordering::Relaxed),
                    down,
                ) {
                    on_change(next);
                }
                match changes.recv_timeout(Duration::from_millis(12)) {
                    Ok(updated) if updated != shortcut => {
                        shortcut = updated;
                        native = current_shortcut(&shortcut);
                        poll.reset_main();
                    }
                    Ok(_) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if poll.held {
                on_change(false);
            }
        })
        .map_err(|_| "Could not start the macOS keybind worker")?;
    Ok(Hook {
        updates: Some(updates),
        trigger_on_main,
        worker: Some(worker),
    })
}

impl Hook {
    /// Core Graphics reads the keys directly, without a desktop portal.
    pub fn portal_state(&self) -> Option<crate::portal::PortalState> {
        None
    }

    pub fn set_shortcut(&self, shortcut: Vec<Part>) {
        if let Some(updates) = &self.updates {
            let _ = updates.send(shortcut);
        }
    }

    /// Opt in (or out) of requiring a non-modifier press to trigger a modifier+main shortcut.
    pub fn set_trigger_on_main(&self, enabled: bool) {
        self.trigger_on_main.store(enabled, Ordering::Relaxed);
    }

    pub fn stop(self) {}
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.updates.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Never made on macOS: the settings page records a mouse button through its own clicks instead.
pub struct MouseTap(());

/// Refuses: macOS has no separate global raw mouse listener. The keybind itself still matches mouse buttons
/// through [`CGEventSourceButtonState`](Self), so only recording a new mouse shortcut in settings is unavailable.
pub fn watch_mouse(
    on_button: impl Fn(u32, bool) + Send + Sync + 'static,
) -> Result<MouseTap, &'static str> {
    let _ = on_button;
    Err("Mouse button shortcuts are recorded from the window on this platform")
}

impl MouseTap {
    pub fn stop(self) {}
}

/// Never active on macOS: there is no global raw mouse hook, only Core Graphics polling.
pub fn raw_mouse_active() -> bool {
    false
}

/// Never made on macOS: the settings page records modifier keys through window events instead.
pub struct ModifierTap(());

/// Refuses: macOS has no separate global modifier listener.
pub fn watch_modifiers(
    on_modifier: impl Fn(u32, bool) + Send + Sync + 'static,
) -> Result<ModifierTap, &'static str> {
    let _ = on_modifier;
    Err("Modifier shortcuts are recorded from the window on this platform")
}

impl ModifierTap {
    pub fn stop(self) {}
}

pub fn resolve_key_code(candidates: &[u32], held: &[u32], down: bool) -> Option<u32> {
    let _ = (candidates, held, down);
    None
}

/// Side-specific modifier query; `None` lets callers fall back to window modifier booleans.
pub fn active_modifier_codes(
    control: bool,
    shift: bool,
    alt: bool,
    platform: bool,
) -> Option<Vec<u32>> {
    let _ = (control, shift, alt, platform);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn key(code: u32) -> Part {
        [KEYBOARD_KEY, code, 1]
    }

    fn keyboard(code: u16, needs_shift: bool) -> NativePart {
        NativePart::Keyboard {
            keys: vec![code],
            needs_shift,
        }
    }

    #[test]
    fn portable_letters_follow_us_and_swapped_non_us_positions() {
        let us = KeyboardLayout::new(|position, _| match position {
            6 => Some('z'),
            16 => Some('y'),
            _ => None,
        });
        let qwertz = KeyboardLayout::new(|position, _| match position {
            6 => Some('y'),
            16 => Some('z'),
            _ => None,
        });
        let shortcut = [key(u32::from(b'Z'))];
        assert_eq!(resolve_shortcut(&shortcut, Some(&us)), [keyboard(6, false)]);
        assert_eq!(
            resolve_shortcut(&shortcut, Some(&qwertz)),
            [keyboard(16, false)]
        );
    }

    #[test]
    fn shifted_top_row_digits_do_not_use_the_keypad() {
        let azerty = KeyboardLayout::new(|position, modifiers| match (position, modifiers) {
            (19, SHIFT) | (84, _) => Some('2'),
            (19, _) => Some('é'),
            _ => None,
        });
        assert_eq!(
            resolve_shortcut(&[key(u32::from(b'2')), key(98)], Some(&azerty)),
            [keyboard(19, true), keyboard(84, false)],
        );
    }

    #[test]
    fn a_command_shortcut_uses_the_command_keyboard_layout() {
        let dvorak_qwerty =
            KeyboardLayout::new(|position, modifiers| match (position, modifiers) {
                (1, COMMAND) | (31, 0) => Some('s'),
                (1, 0) | (31, COMMAND) => Some('o'),
                _ => None,
            });
        let s = key(u32::from(b'S'));
        assert_eq!(
            resolve_shortcut(&[s], Some(&dvorak_qwerty)),
            [keyboard(31, false)]
        );
        assert_eq!(
            resolve_shortcut(&[key(91), s], Some(&dvorak_qwerty)),
            [keyboard(55, false), keyboard(1, false)],
        );
    }

    #[test]
    fn side_specific_modifiers_stay_distinct_while_generic_codes_match_either_side() {
        assert_eq!(fallback_key_codes(160), &[56]);
        assert_eq!(fallback_key_codes(161), &[60]);
        assert_eq!(fallback_key_codes(16), &[56, 60]);
        assert_eq!(fallback_key_codes(162), &[59]);
        assert_eq!(fallback_key_codes(163), &[62]);
        assert_eq!(fallback_key_codes(17), &[59, 62]);
        assert_eq!(fallback_key_codes(164), &[58]);
        assert_eq!(fallback_key_codes(165), &[61]);
        assert_eq!(fallback_key_codes(18), &[58, 61]);
        assert_eq!(fallback_key_codes(91), &[55]);
        assert_eq!(fallback_key_codes(92), &[54]);
        assert_eq!(fallback_key_codes(93), &[55, 54]);

        let down_from = |pressed: &[u16]| {
            let pressed = pressed.to_vec();
            move |part: &NativePart| match part {
                NativePart::Keyboard { keys, needs_shift } => {
                    (!needs_shift || SHIFT_KEYS.iter().any(|k| pressed.contains(k)))
                        && keys.iter().any(|k| pressed.contains(k))
                }
                NativePart::Mouse(_) | NativePart::Unsupported => false,
            }
        };

        // Binding Right Shift (`161`) must not fire on Left Shift (`56`).
        let right_shift = [key(161)];
        let right_native = resolve_shortcut(&right_shift, None);
        let mut poll = PollState::default();
        assert_eq!(poll.step(&right_shift, &right_native, false, down_from(&[56])), None);
        assert_eq!(poll.step(&right_shift, &right_native, false, down_from(&[60])), Some(true));
        assert_eq!(poll.step(&right_shift, &right_native, false, down_from(&[])), Some(false));

        // Binding Left Shift + Right Shift requires both physical keys, not a single Shift key.
        let both_shifts = [key(160), key(161)];
        let both_native = resolve_shortcut(&both_shifts, None);
        let mut both_poll = PollState::default();
        assert_eq!(both_poll.step(&both_shifts, &both_native, false, down_from(&[56])), None);
        assert_eq!(both_poll.step(&both_shifts, &both_native, false, down_from(&[60])), None);
        assert_eq!(
            both_poll.step(&both_shifts, &both_native, false, down_from(&[56, 60])),
            Some(true)
        );
    }

    #[test]
    fn trigger_on_main_works_for_keyboard_key_modifier_combos() {
        // UI recorders store modifiers with `KEYBOARD_KEY` (0), not `KEYBOARD_MODIFIER_KEY` (2).
        let shortcut = [key(164), key(u32::from(b'C'))]; // Left Option (58) + C (8)
        let native = resolve_shortcut(&shortcut, None);
        assert_eq!(native, [keyboard(58, false), keyboard(8, false)]);

        let down_from = |pressed: &[u16]| {
            let pressed = pressed.to_vec();
            move |part: &NativePart| match part {
                NativePart::Keyboard { keys, .. } => keys.iter().any(|k| pressed.contains(k)),
                NativePart::Mouse(_) | NativePart::Unsupported => false,
            }
        };

        let mut poll = PollState::default();
        // Holding C first and tapping Option must NOT fire when `trigger_on_main` is enabled.
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8])), None);
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8, 58])), None);
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8])), None);
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8, 58])), None);

        // Releasing C, holding Option, then pressing C fires once.
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[58])), None);
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[58, 8])), Some(true));
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[58, 8])), None);

        // Releasing and bouncing Option while C stays down ends the combo and does not refire.
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8])), Some(false));
        assert_eq!(poll.step(&shortcut, &native, true, down_from(&[8, 58])), None);
    }

    #[test]
    fn missing_layout_uses_ansi_and_unsupported_keys_fall_back_to_window_input() {
        assert_eq!(
            resolve_shortcut(&[key(u32::from(b'Y'))], None),
            [keyboard(16, false)]
        );
        assert_eq!(resolve_shortcut(&[key(131)], None), [keyboard(90, false)]);
        assert_eq!(
            resolve_shortcut(&[key(132), key(135)], None),
            [NativePart::Unsupported, NativePart::Unsupported]
        );
        assert!(supports_global_shortcut(&[key(131)]));
        assert!(!supports_global_shortcut(&[key(132)]));
        assert!(!supports_global_shortcut(&[key(131), key(135)]));
        assert!(start(vec![key(132)], |_| {}).is_err());
    }
}
