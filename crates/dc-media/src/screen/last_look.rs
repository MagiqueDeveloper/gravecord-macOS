//! A small picture of the fullscreen game, taken now and then while it is in front.
//!
//! A game in fullscreen minimizes its window when another program comes to the front, so it has no picture at the
//! moment the picker opens. The last one taken here is shown in its place. It stays in memory and goes with the game.
#![allow(unsafe_code)]

use super::gdi::{self, WindowIdentity};
use super::exclusive::ShellState;
use super::{capture, exclusive, thumbnail_from};
use crate::Picture;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND, Graphics::Gdi::HMONITOR, UI::WindowsAndMessaging::GetForegroundWindow,
};

/// The size of a card in the picker.
const MAX_SIZE: (u32, u32) = (447, 251);
/// How long the game must be in front first: the mode switch and the loading screen are over by then.
const SETTLE: Duration = Duration::from_secs(8);
/// The first picture is often still a logo or a menu, so a second one follows soon. After that they are rare: reading
/// the screen costs the game a moment.
const SECOND_AFTER: Duration = Duration::from_secs(60);
const LATER_AFTER: Duration = Duration::from_secs(10 * 60);

/// When to take the next picture of a window.
#[derive(Clone, Copy, Debug, Default)]
struct Schedule {
    front_since: Option<Instant>,
    tries: u32,
    last_try: Option<Instant>,
}

impl Schedule {
    /// The window is in front at `now`. Returns whether to take a picture, and counts it.
    fn in_front(&mut self, now: Instant) -> bool {
        let since = *self.front_since.get_or_insert(now);
        let wait = if self.tries < 2 {
            SECOND_AFTER
        } else {
            LATER_AFTER
        };
        let due = now.duration_since(since) >= SETTLE
            && self
                .last_try
                .is_none_or(|last| now.duration_since(last) >= wait);
        if due {
            self.tries = self.tries.saturating_add(1);
            self.last_try = Some(now);
        }
        due
    }
}

struct Look {
    window: u64,
    identity: WindowIdentity,
    schedule: Schedule,
    picture: Option<Picture>,
    /// It filled its monitor without exclusive fullscreen when it was last in front.
    borderless: bool,
}

static LAST: Mutex<Option<Look>> = Mutex::new(None);

fn last() -> MutexGuard<'static, Option<Look>> {
    LAST.lock().unwrap_or_else(|error| error.into_inner())
}

/// Called every few seconds with the running games, and the one that fills the screen in front, if any.
pub(super) fn watch(running: &[u32], in_front: Option<u32>) {
    let front = in_front.and_then(|pid| {
        // SAFETY: plain query without arguments.
        let hwnd = unsafe { GetForegroundWindow() };
        let identity = gdi::window_identity(hwnd).filter(|identity| identity.pid == pid)?;
        Some((hwnd.0 as usize as u64, identity))
    });
    let due = note(&mut last(), running, front, Instant::now());
    let Some((window, identity)) = front else {
        return;
    };
    let shown = exclusive::fullscreen(HWND(window as usize as _));
    if let (Some(shown), Some(look)) = (shown, last().as_mut()) {
        look.borderless = shown == ShellState::Fullscreen;
    }
    if !due {
        return;
    }
    let Some(picture) = take(window, identity) else {
        return;
    };
    if let Some(look) = last()
        .as_mut()
        .filter(|look| look.window == window && look.identity == identity)
    {
        look.picture = Some(picture);
    }
}

/// Forgets a game that ended and starts over with another window. Returns whether a picture is due.
fn note(
    look: &mut Option<Look>,
    running: &[u32],
    front: Option<(u64, WindowIdentity)>,
    now: Instant,
) -> bool {
    if look
        .as_ref()
        .is_some_and(|look| !running.contains(&look.identity.pid))
    {
        *look = None;
    }
    let Some((window, identity)) = front else {
        if let Some(look) = look {
            look.schedule.front_since = None;
        }
        return false;
    };
    if look
        .as_ref()
        .is_none_or(|look| look.window != window || look.identity != identity)
    {
        *look = Some(Look {
            window,
            identity,
            schedule: Schedule::default(),
            picture: None,
            borderless: false,
        });
    }
    look.as_mut()
        .is_some_and(|look| look.schedule.in_front(now))
}

/// The monitor's picture while the window alone is on it, checked before and after like a share does.
fn take(window: u64, identity: WindowIdentity) -> Option<Picture> {
    let alone = || {
        exclusive::window_gate(window, identity, true)
            .ok()
            .filter(|owned| !owned.covered)
    };
    let owned = alone()?;
    let monitor = HMONITOR(owned.monitor as _);
    let mut dib = None;
    let (bgra, width, height) = gdi::capture_display_bitblt(monitor, false, &mut dib)
        .ok()
        .filter(|(bgra, width, height)| !gdi::is_all_black_bgra(bgra, *width, *height))
        .or_else(|| capture::capture_display_duplication_once(monitor).ok())
        .filter(|(bgra, width, height)| !gdi::is_all_black_bgra(bgra, *width, *height))?;
    let after = alone()?;
    if after.monitor != owned.monitor {
        return None;
    }
    thumbnail_from(&bgra, width, height, MAX_SIZE.0, MAX_SIZE.1).ok()
}

fn about<T>(
    window: u64,
    identity: WindowIdentity,
    read: impl FnOnce(&Look) -> T,
) -> Option<T> {
    last()
        .as_ref()
        .filter(|look| look.window == window && look.identity == identity)
        .map(read)
}

/// Whether the window is the running game that was last in front over its whole monitor.
pub(super) fn is_game(window: u64, identity: WindowIdentity) -> bool {
    about(window, identity, |_| ()).is_some()
}

/// Whether that game was in a borderless window then.
pub(super) fn was_borderless(window: u64, identity: WindowIdentity) -> bool {
    about(window, identity, |look| look.borderless) == Some(true)
}

/// The last picture of a window that has none right now, at most `max_width` x `max_height`.
pub(super) fn recall(window: u64, max_width: u32, max_height: u32) -> Option<Picture> {
    let identity = gdi::window_identity(HWND(window as usize as _))?;
    recall_from(last().as_ref()?, window, identity, (max_width, max_height))
}

fn recall_from(
    look: &Look,
    window: u64,
    identity: WindowIdentity,
    (max_width, max_height): (u32, u32),
) -> Option<Picture> {
    if look.window != window || look.identity != identity {
        return None;
    }
    look.picture
        .as_ref()
        .filter(|picture| picture.width <= max_width && picture.height <= max_height)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: WindowIdentity = WindowIdentity { pid: 7, tid: 70 };

    fn picture() -> Picture {
        Picture::rgba(2, 1, vec![9; 8]).unwrap()
    }

    #[test]
    fn a_game_in_front_gets_a_picture_early_another_soon_and_then_rarely() {
        let start = Instant::now();
        let mut look = None;
        let taken: Vec<u64> = (0..=1500)
            .step_by(10)
            .filter(|second| {
                let now = start + Duration::from_secs(*second);
                note(&mut look, &[7], Some((1, GAME)), now)
            })
            .collect();
        assert_eq!(taken, [10, 70, 670, 1270]);
    }

    #[test]
    fn coming_back_to_the_game_settles_again_before_a_picture() {
        let start = Instant::now();
        let at = |second| start + Duration::from_secs(second);
        let mut look = None;
        assert!(!note(&mut look, &[7], Some((1, GAME)), at(0)));
        assert!(!note(&mut look, &[7], None, at(10)));
        assert!(!note(&mut look, &[7], Some((1, GAME)), at(20)));
        assert!(note(&mut look, &[7], Some((1, GAME)), at(30)));
    }

    #[test]
    fn the_picture_stays_while_the_game_is_minimized_and_goes_when_it_ends() {
        let now = Instant::now();
        let mut look = Some(Look {
            window: 1,
            identity: GAME,
            schedule: Schedule::default(),
            picture: Some(picture()),
            borderless: false,
        });
        note(&mut look, &[7, 8], None, now);
        let kept = look.as_ref().unwrap();
        assert!(recall_from(kept, 1, GAME, (447, 251)).is_some());
        note(&mut look, &[8], None, now);
        assert!(look.is_none());
    }

    /// A console the game opened belongs to the same process, and a closed window's handle can be given out again.
    #[test]
    fn another_window_never_gets_the_games_picture() {
        let look = Look {
            window: 1,
            identity: GAME,
            schedule: Schedule::default(),
            picture: Some(picture()),
            borderless: false,
        };
        assert!(recall_from(&look, 2, GAME, (447, 251)).is_none());
        let reused = WindowIdentity { pid: 9, tid: 70 };
        assert!(recall_from(&look, 1, reused, (447, 251)).is_none());
        assert!(recall_from(&look, 1, GAME, (1, 1)).is_none());
    }
}
