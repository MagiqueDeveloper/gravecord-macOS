use super::Command;
use crate::net::Update;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSImage, NSView, NSWindow};
use objc2_foundation::{NSData, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tokio::sync::mpsc::{Receiver, UnboundedSender};

#[path = "macos_icon.rs"]
mod icon;

pub(crate) fn native_window(window: &gpui::Window) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // The borrowed window handle keeps its AppKit view alive through this call on the main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    view.window()
}

pub(crate) fn restore(window: &NSWindow) {
    let app = NSApplication::sharedApplication(window.mtm());
    app.unhide(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    if window.isMiniaturized() {
        window.deminiaturize(None);
    }
    if !window.isVisible()
        && let Some(view) = window.contentView()
    {
        view.setNeedsDisplay(true);
    }
    window.makeKeyAndOrderFront(None);
    clear_unseen_notifications();
}

pub(crate) fn restore_if_hidden(window: &NSWindow) {
    if !window.isVisible() || window.isMiniaturized() {
        restore(window);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BadgeState {
    /// The unread/mention count from `dc-state` (`< 0` = unread dot, `0` = none, `> 0` = count).
    unread: i64,
    /// Desktop notifications delivered while the app was unfocused, cleared on focus.
    unseen: u64,
}

/// Combines the unread/mention count with any unseen desktop notifications delivered while unfocused.
fn effective_badge(unread: i64, unseen: u64) -> i64 {
    let unseen = unseen.min(i64::MAX as u64) as i64;
    if unseen > 0 {
        unread.max(unseen)
    } else {
        unread
    }
}

/// The Dock's red badge: a count, a dot when something is unread but nothing is counted, or nothing at all.
pub(super) fn badge_text(count: i64) -> Option<String> {
    match count {
        0 => None,
        ..0 => Some("•".to_owned()),
        count => Some(count.to_string()),
    }
}

fn apply_badge(mtm: MainThreadMarker, state: BadgeState) {
    let dock = NSApplication::sharedApplication(mtm).dockTile();
    let count = effective_badge(state.unread, state.unseen);
    let label = badge_text(count).map(|text| NSString::from_str(&text));
    // The badge is the unread indicator. Leave it enabled and flush the tile immediately.
    dock.setShowsApplicationBadge(true);
    dock.setBadgeLabel(label.as_deref());
    dock.display();
}

/// Sets the Dock badge on the main thread. Returns false when called from anywhere else.
pub(super) fn set_badge(count: i64) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let state = {
        let mut guard = badge_state().lock().unwrap();
        guard.unread = count;
        *guard
    };
    apply_badge(mtm, state);
    true
}

/// Records a new desktop notification delivered while unfocused so the Dock always shows a red badge.
fn note_notification(mtm: MainThreadMarker) {
    if crate::plugin_on!("NoSystemBadge") {
        return;
    }
    let state = {
        let mut guard = badge_state().lock().unwrap();
        guard.unseen = guard.unseen.saturating_add(1);
        *guard
    };
    apply_badge(mtm, state);
}

/// Clears unseen notification badges once the app is focused or a notification is dismissed.
pub(super) fn clear_unseen_notifications() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let state = {
        let mut guard = badge_state().lock().unwrap();
        if guard.unseen == 0 {
            return;
        }
        guard.unseen = 0;
        *guard
    };
    apply_badge(mtm, state);
}

pub(super) fn has_badge() -> bool {
    let guard = badge_state().lock().unwrap();
    effective_badge(guard.unread, guard.unseen) != 0
}

pub(super) fn clear_badge() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let state = {
        let mut guard = badge_state().lock().unwrap();
        *guard = BadgeState::default();
        *guard
    };
    apply_badge(mtm, state);
}

pub(super) fn refresh_icon() {
    use crate::branding::IconSet;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let bytes: &[u8] = match crate::branding::selected() {
        IconSet::Gravecord | IconSet::Custom => {
            include_bytes!("../../assets/branding/gravecord/app/gravecord_256.png")
        }
        IconSet::Original => include_bytes!("../../assets/branding/original/app/app.ico"),
    };
    let Ok(bytes) = icon::padded_png(bytes) else {
        return;
    };
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes)) {
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: The owned image is retained throughout the AppKit call on the main thread.
        unsafe { app.setApplicationIconImage(Some(&image)) };
        // Replacing the Dock icon drops the badge, so put the last badge state back and flush.
        reapply_badge(mtm);
    }
}

/// Puts the last badge state back on the Dock tile.
fn reapply_badge(mtm: MainThreadMarker) {
    let state = *badge_state().lock().unwrap();
    apply_badge(mtm, state);
}

/// How long after posting a notification the Dock badge is put back. The notification center applies a delivered
/// notification's (absent) badge to the app icon asynchronously, which wipes the label set on the Dock tile; and
/// `Runtime::badge` skips unchanged counts, so nothing else would restore it until the count changed.
const BADGE_REAPPLY: [std::time::Duration; 2] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(1500),
];

fn badge_state() -> &'static std::sync::Mutex<BadgeState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<BadgeState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(BadgeState::default()))
}

pub(super) fn start(
    cx: &gpui::App,
    mut commands: Receiver<Command>,
    updates: UnboundedSender<Update>,
) -> gpui::Task<()> {
    cx.spawn(async move |cx| {
        // A session's notification can only activate a channel in that same session.
        let prefix = format!("gravecord-{}/", uuid::Uuid::new_v4());
        let click_prefix = prefix.clone();
        cx.update(|cx| {
            cx.on_system_notification_response(move |response, _| {
                if let Some(channel) = response
                    .tag
                    .strip_prefix(&click_prefix)
                    .and_then(|id| id.parse().ok())
                {
                    let _ = updates.send(Update::NotificationClicked(channel));
                }
            });
        });
        let mtm = MainThreadMarker::new()
            .expect("GPUI's foreground notifications task runs on the main thread");
        let mut shown = std::collections::HashSet::new();
        while let Some(command) = commands.recv().await {
            match command {
                Command::Show(notice, _) => {
                    shown.insert(notice.channel);
                    if !NSApplication::sharedApplication(mtm).isActive() {
                        note_notification(mtm);
                    }
                    cx.update(|cx| {
                        cx.show_system_notification(gpui::SystemNotification {
                            tag: format!("{prefix}{}", notice.channel).into(),
                            title: notice.title.into(),
                            body: notice.body.into(),
                            actions: Vec::new(),
                        });
                    });
                    // The Dock tile's badge is the app's, not the notification center's: restore it once the
                    // delivery has settled.
                    cx.spawn(async move |cx| {
                        for delay in BADGE_REAPPLY {
                            cx.background_executor().timer(delay).await;
                            if let Some(mtm) = MainThreadMarker::new() {
                                reapply_badge(mtm);
                            }
                        }
                    })
                    .detach();
                }
                Command::Clear(channel) => {
                    shown.remove(&channel);
                    clear_unseen_notifications();
                    cx.update(|cx| cx.dismiss_system_notification(&format!("{prefix}{channel}")));
                }
                Command::ClearAll => {
                    clear_unseen_notifications();
                    let channels: Vec<_> = shown.drain().collect();
                    if !channels.is_empty() {
                        cx.update(|cx| {
                            for channel in channels {
                                cx.dismiss_system_notification(&format!("{prefix}{channel}"));
                            }
                        });
                    }
                }
                Command::Badge(count, _) => {
                    let _ = set_badge(count);
                }
                Command::Flash(false) => {
                    clear_unseen_notifications();
                }
                // The Dock badge carries the count. Bouncing the icon for each notice does not.
                Command::Window(_) | Command::TaskbarReady | Command::Flash(true) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{badge_text, effective_badge};

    #[test]
    fn dock_badge_is_a_count_a_dot_or_cleared() {
        assert_eq!(badge_text(0), None);
        assert_eq!(badge_text(-1).as_deref(), Some("•"));
        assert_eq!(badge_text(1).as_deref(), Some("1"));
        assert_eq!(badge_text(42).as_deref(), Some("42"));
    }

    #[test]
    fn unseen_notifications_show_red_dock_badge_without_double_counting() {
        assert_eq!(effective_badge(0, 0), 0);
        assert_eq!(effective_badge(0, 1), 1);
        assert_eq!(effective_badge(-1, 0), -1);
        assert_eq!(effective_badge(-1, 2), 2);
        assert_eq!(effective_badge(3, 1), 3);
        assert_eq!(effective_badge(1, 3), 3);
    }
}
