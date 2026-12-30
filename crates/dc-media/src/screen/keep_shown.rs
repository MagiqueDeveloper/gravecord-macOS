//! Keeps a shared game visible while another program is in front.
//!
//! Many games minimize their own window when they lose the focus, those in a borderless window too (Source 2 has it on
//! by default). A minimized window is not drawn, so viewers see the last picture for as long as the streamer is
//! elsewhere. Such a window is opened again behind every other window, without the focus, and the share goes on.
//!
//! Only a window that filled its monitor in front is touched, never one in exclusive fullscreen (opening that would
//! switch the display mode), and never while the desktop itself is in front: then everything was meant to go away.
#![allow(unsafe_code)]

use super::exclusive::{self, ShellState};
use super::gdi::{self, WindowIdentity};
use super::last_look;
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetShellWindow, HWND_BOTTOM, IsIconic, SW_SHOWNOACTIVATE,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
    },
};

/// How often the window is looked at.
const EVERY: Duration = Duration::from_millis(100);
/// A window minimized again this soon after it was opened minimizes itself without the focus: it is left alone.
const REFUSED: Duration = Duration::from_secs(3);

/// The shared window as Windows shows it right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// In front, filling its monitor without exclusive fullscreen.
    Fullscreen,
    /// In front in another way.
    Front,
    Minimized {
        /// The desktop, the taskbar or the window switcher is in front, or nothing yet.
        desktop: bool,
    },
    Behind,
}

#[derive(Debug, Default)]
pub(super) struct KeepShown {
    last: Option<Instant>,
    fullscreen: bool,
    opened: Option<Instant>,
    refused: bool,
}

impl KeepShown {
    /// Looks at the window `now` and then, and opens it again where it minimized itself.
    pub(super) fn poll(&mut self, now: Instant, handle: u64, identity: WindowIdentity) {
        if self.refused
            || self
                .last
                .is_some_and(|last| now.saturating_duration_since(last) < EVERY)
        {
            return;
        }
        let first = self.last.is_none();
        self.last = Some(now);
        let hwnd = HWND(handle as usize as _);
        if !gdi::window_matches_identity(gdi::window_identity(hwnd), identity) {
            return;
        }
        // The share began while the game was away: whether it had filled the screen was noted then.
        if first && last_look::was_borderless(handle, identity) {
            self.fullscreen = true;
        }
        if self.step(now, look(hwnd)) {
            tracing::info!("the shared fullscreen window minimized itself: opened again behind the others");
            // The call waits for the game's own thread, which may be busy.
            let _ = std::thread::Builder::new()
                .name("share-keep-shown".into())
                .spawn(move || open_behind(handle, identity));
        }
    }

    fn step(&mut self, now: Instant, seen: Seen) -> bool {
        match seen {
            Seen::Fullscreen => self.fullscreen = true,
            Seen::Front => self.fullscreen = false,
            Seen::Minimized { desktop: false } if self.fullscreen => {
                self.refused = self
                    .opened
                    .is_some_and(|at| now.saturating_duration_since(at) < REFUSED);
                if self.refused {
                    tracing::info!("the shared window minimized itself again: left minimized");
                    return false;
                }
                self.opened = Some(now);
                return true;
            }
            Seen::Minimized { .. } | Seen::Behind => {}
        }
        // It was in front since: the next time is a new one.
        if matches!(seen, Seen::Fullscreen | Seen::Front) {
            self.opened = None;
        }
        false
    }
}

fn look(hwnd: HWND) -> Seen {
    // SAFETY: read-only queries; a closed handle answers with failure values.
    let (minimized, front) = unsafe { (IsIconic(hwnd).as_bool(), GetForegroundWindow()) };
    if minimized {
        return Seen::Minimized {
            desktop: is_desktop(front),
        };
    }
    if front != hwnd {
        return Seen::Behind;
    }
    match exclusive::fullscreen(hwnd) {
        Some(ShellState::Fullscreen) => Seen::Fullscreen,
        _ => Seen::Front,
    }
}

/// Whether `front` belongs to the shell itself and is not one of its folder windows.
fn is_desktop(front: HWND) -> bool {
    let Some(front_of) = gdi::window_identity(front) else {
        return true;
    };
    // SAFETY: a plain query, and a class name read into a local buffer.
    let (shell, class) = unsafe {
        let mut class = [0u16; 64];
        let len = GetClassNameW(front, &mut class).max(0) as usize;
        (GetShellWindow(), String::from_utf16_lossy(&class[..len]))
    };
    class != "CabinetWClass"
        && gdi::window_identity(shell).is_some_and(|shell| shell.pid == front_of.pid)
}

fn open_behind(handle: u64, identity: WindowIdentity) {
    let hwnd = HWND(handle as usize as _);
    if !gdi::window_matches_identity(gdi::window_identity(hwnd), identity) {
        return;
    }
    // SAFETY: both only change how a top-level window is shown; a closed handle makes them fail. Windows puts an opened
    // window on top even without the focus, so it is moved to the back at once.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GetWindow, SW_MINIMIZE, WS_EX_NOACTIVATE,
    };

    const AWAY: Seen = Seen::Minimized { desktop: false };

    #[test]
    fn only_a_fullscreen_window_that_minimized_itself_is_opened() {
        let now = Instant::now();
        let mut keep = KeepShown::default();
        assert!(!keep.step(now, AWAY), "nobody saw it in fullscreen");
        keep.step(now, Seen::Fullscreen);
        assert!(!keep.step(now, Seen::Minimized { desktop: true }));
        assert!(keep.step(now, AWAY), "another program came to the front");
        keep.step(now, Seen::Front);
        assert!(!keep.step(now, AWAY), "it became a normal window");
    }

    #[test]
    fn a_window_that_minimizes_itself_again_is_left_alone() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut keep = KeepShown::default();
        keep.step(at(0), Seen::Fullscreen);
        assert!(keep.step(at(100), AWAY));
        keep.step(at(200), Seen::Behind);
        // The streamer went back to the game and away again: a new time.
        keep.step(at(300), Seen::Fullscreen);
        assert!(keep.step(at(400), AWAY));
        assert!(!keep.step(at(500), AWAY));
        assert!(keep.refused);
    }

    #[test]
    fn the_window_opens_behind_the_others_without_the_focus() {
        gdi::tests::on_hidden_desktop(|| {
            let window = |x| gdi::tests::TestWindowSpec {
                x,
                y: 40,
                w: 160,
                h: 120,
                rgb: (10, 20, 30),
                ex_style: WS_EX_NOACTIVATE,
            };
            let host = gdi::tests::PumpedWindowHost::spawn(vec![window(40), window(80)]);
            let (game, other) = (host.hwnds[0], host.hwnds[1]);
            // SAFETY: test windows of this process.
            unsafe {
                let _ = ShowWindow(game, SW_MINIMIZE);
                assert!(IsIconic(game).as_bool());
            }
            let front = unsafe { GetForegroundWindow() };
            open_behind(
                game.0 as usize as u64,
                gdi::window_identity(game).expect("the window is open"),
            );
            // SAFETY: as above.
            unsafe {
                assert!(!IsIconic(game).as_bool());
                assert_eq!(GetForegroundWindow(), front);
                let mut below = GetWindow(other, GW_HWNDNEXT);
                while let Ok(hwnd) = below {
                    if hwnd == game {
                        return;
                    }
                    below = GetWindow(hwnd, GW_HWNDNEXT);
                }
            }
            panic!("the window is not behind the other one");
        });
    }
}
