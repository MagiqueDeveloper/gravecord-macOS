//! Screen sharing on an X11 session whose desktop has no ScreenCast portal (Cinnamon, XFCE, MATE, i3): an X client may
//! read the screen itself, so gravecord lists the monitors and windows and reads the chosen one. Where the portal
//! works it stays the only way, and it always is on Wayland.

#[cfg(target_os = "linux")]
mod capture;
#[cfg(target_os = "linux")]
mod list;
#[cfg(all(test, target_os = "linux"))]
mod live_tests;
mod pure;
#[cfg(target_os = "linux")]
mod view;

#[cfg(target_os = "linux")]
pub(super) use capture::{Capture, dimensions, thumbnail};
#[cfg(target_os = "linux")]
pub(super) use list::{hears_window, sources, window_pid};

#[cfg(target_os = "linux")]
use std::sync::OnceLock;

/// Whether this app reads the X server itself. Unset until the portal has been asked.
#[cfg(target_os = "linux")]
static CHOSEN: OnceLock<bool> = OnceLock::new();

/// Whether this app reads the X server itself, answered once and kept. Asks the portal over D-Bus the first time, so
/// never on the UI thread. A portal that does not answer in time is taken as there, and asked again the next time.
#[cfg(target_os = "linux")]
pub(super) fn in_use() -> bool {
    if let Some(chosen) = CHOSEN.get() {
        return *chosen;
    }
    if !session() {
        return *CHOSEN.get_or_init(|| false);
    }
    let Some(offered) = zbus::block_on(super::portal::offered()) else {
        tracing::warn!("the desktop portal did not say whether it can share a screen");
        return false;
    };
    *CHOSEN.get_or_init(|| {
        let chosen = !offered && view::real_server();
        tracing::info!(
            portal = offered,
            x11 = chosen,
            "linux screen capture chosen"
        );
        chosen
    })
}

/// [`in_use`] without waiting: false while the portal has not been asked.
#[cfg(target_os = "linux")]
pub(super) fn known_in_use() -> bool {
    CHOSEN.get().copied().unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn session() -> bool {
    pure::x11_session(|name| std::env::var(name).ok())
}
