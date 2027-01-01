use super::{Command, Place};
use crate::net::Update;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSImage, NSView, NSWindow};
use objc2_foundation::{NSBundle, NSData, NSError, NSString};
use objc2_user_notifications::UNUserNotificationCenter;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::collections::HashMap;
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

#[derive(Default)]
struct BadgeState {
    /// The unread/mention count from `dc-state` (`< 0` = unread dot, `0` = none, `> 0` = count).
    unread: i64,
    /// Desktop notifications delivered while the app was unfocused, cleared on focus.
    unseen: HashMap<Place, u64>,
}

impl BadgeState {
    fn note(&mut self, place: Place) {
        let count = self.unseen.entry(place).or_default();
        *count = count.saturating_add(1);
    }

    fn dismiss(&mut self, place: Option<Place>) -> bool {
        if let Some(id) = place {
            return self.unseen.remove(&id).is_some();
        }
        let changed = !self.unseen.is_empty();
        self.unseen.clear();
        changed
    }

    fn count(&self) -> i64 {
        let unseen = self.unseen.values().copied().fold(0, u64::saturating_add);
        effective_badge(self.unread, unseen)
    }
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

/// AppKit owns the shape and positioning of the red badge. The tile's
/// showsApplicationBadge flag is for the app icon on a minimized window.
fn draw_label(mtm: MainThreadMarker, count: i64) {
    let dock = NSApplication::sharedApplication(mtm).dockTile();
    let label = badge_text(count).map(|text| NSString::from_str(&text));
    dock.setBadgeLabel(label.as_deref());
    dock.display();
}

fn apply_badge(mtm: MainThreadMarker, count: i64) {
    draw_label(mtm, count);
    // UserNotifications requires an application bundle. A cargo run still has the AppKit label.
    if NSBundle::mainBundle().bundleIdentifier().is_none() {
        return;
    }

    // Sync the number with Notification Center as well as the live tile. Zero removes
    // the system count, including when switching back to an unnumbered unread dot.
    let completion = RcBlock::new(|error: *mut NSError| {
        // SAFETY: the completion handler borrows the error for the duration of this call.
        if let Some(error) = unsafe { error.as_ref() } {
            tracing::debug!(
                "macOS could not update the Dock count: {}",
                error.localizedDescription()
            );
        }
        DispatchQueue::main().exec_async(|| {
            // A read, logout or newer message can race this callback. Always use the
            // current label, especially after clearing a number to show a dot.
            if let Some(mtm) = MainThreadMarker::new() {
                reapply_badge(mtm);
            }
        });
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .setBadgeCount_withCompletionHandler(count.max(0) as isize, Some(&completion));
}

/// Sets the Dock badge on the main thread. Returns false when called from anywhere else.
pub(super) fn set_badge(count: i64) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let total = {
        let mut state = badge_state().lock().unwrap();
        state.unread = count;
        state.count()
    };
    apply_badge(mtm, total);
    true
}

/// The cached unread count can outlive the Dock tile, for example after replacing the icon.
pub(super) fn restore_missing_badge(unread: i64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let count = {
        let mut state = badge_state().lock().unwrap();
        state.unread = unread;
        state.count()
    };
    if count == 0 {
        return;
    }
    let dock = NSApplication::sharedApplication(mtm).dockTile();
    let actual = dock.badgeLabel().map(|label| label.to_string());
    if actual != badge_text(count) {
        apply_badge(mtm, count);
    }
}

fn note_notification(mtm: MainThreadMarker, place: Place) {
    if crate::plugin_on!("NoSystemBadge") {
        return;
    }
    let count = {
        let mut state = badge_state().lock().unwrap();
        state.note(place);
        state.count()
    };
    apply_badge(mtm, count);
}

/// Reading a channel dismisses only that channel's notices. Focusing the app
/// dismisses all transient notices, while preserving unread mentions and requests.
fn dismiss_unseen(mtm: MainThreadMarker, place: Option<Place>) {
    let count = {
        let mut state = badge_state().lock().unwrap();
        if !state.dismiss(place) {
            return;
        }
        state.count()
    };
    apply_badge(mtm, count);
}

pub(super) fn clear_unseen_notifications() {
    if let Some(mtm) = MainThreadMarker::new() {
        dismiss_unseen(mtm, None);
    }
}

pub(super) fn has_badge() -> bool {
    badge_state().lock().unwrap().count() != 0
}

pub(super) fn clear_badge() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    *badge_state().lock().unwrap() = BadgeState::default();
    apply_badge(mtm, 0);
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
    let count = badge_state().lock().unwrap().count();
    draw_label(mtm, count);
}

/// Repaint the current label while macOS finishes delivering a banner.
const BADGE_REAPPLY: [std::time::Duration; 2] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(1500),
];

fn badge_state() -> &'static std::sync::Mutex<BadgeState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<BadgeState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(BadgeState::default()))
}

// The same channel may have notifications from several signed-in accounts.
fn notification_tag(prefix: &str, (account, channel): Place) -> String {
    match account {
        Some(account) => format!("{prefix}{account}/{channel}"),
        None => format!("{prefix}{channel}"),
    }
}

fn notification_place(prefix: &str, tag: &str) -> Option<Place> {
    let target = tag.strip_prefix(prefix)?;
    match target.split_once('/') {
        Some((account, channel)) => Some((Some(account.parse().ok()?), channel.parse().ok()?)),
        None => Some((None, target.parse().ok()?)),
    }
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
                if let Some((account, channel)) = notification_place(&click_prefix, &response.tag) {
                    let _ = updates.send(Update::clicked(account, channel));
                }
            });
        });
        let mtm = MainThreadMarker::new()
            .expect("GPUI's foreground notifications task runs on the main thread");
        let mut shown = std::collections::HashSet::new();
        while let Some(command) = commands.recv().await {
            match command {
                Command::Show(notice, _) => {
                    let place = notice.place();
                    shown.insert(place);
                    if !NSApplication::sharedApplication(mtm).isActive() {
                        note_notification(mtm, place);
                    }
                    cx.update(|cx| {
                        cx.show_system_notification(gpui::SystemNotification {
                            tag: notification_tag(&prefix, place).into(),
                            title: notice.title.into(),
                            body: match notice.account_line {
                                Some(line) => format!("{}\n{line}", notice.body).into(),
                                None => notice.body.into(),
                            },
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
                Command::Clear(place) => {
                    shown.remove(&place);
                    dismiss_unseen(mtm, Some(place));
                    cx.update(|cx| {
                        cx.dismiss_system_notification(&notification_tag(&prefix, place))
                    });
                }
                Command::ClearAll => {
                    clear_unseen_notifications();
                    let places: Vec<_> = shown.drain().collect();
                    if !places.is_empty() {
                        cx.update(|cx| {
                            for place in places {
                                cx.dismiss_system_notification(&notification_tag(&prefix, place));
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
    use super::{BadgeState, badge_text, effective_badge, notification_place, notification_tag};

    #[test]
    fn notification_clicks_and_dismissals_are_scoped_to_the_account() {
        let mut state = BadgeState::default();
        let active = (None, 22);
        let other = (Some(7), 22);
        for place in [active, other] {
            let tag = notification_tag("session/", place);
            assert_eq!(notification_place("session/", &tag), Some(place));
            assert_eq!(notification_place("old/", &tag), None);
            state.note(place);
        }
        assert!(state.dismiss(Some(active)));
        assert_eq!(state.count(), 1);
        assert!(state.dismiss(Some(other)));
        assert_eq!(state.count(), 0);
    }

    #[test]
    fn reading_one_channel_keeps_the_other_channels_dock_count() {
        let mut state = BadgeState::default();
        state.note((None, 11));
        state.note((None, 22));
        state.note((None, 22));
        assert!(!state.dismiss(Some((None, 33))));
        assert_eq!(state.count(), 3);
        assert!(state.dismiss(Some((None, 11))));
        assert_eq!(badge_text(state.count()).as_deref(), Some("2"));
        assert!(state.dismiss(Some((None, 22))));
        assert_eq!(badge_text(state.count()), None);
    }

    #[test]
    fn focusing_the_app_keeps_the_unread_count_until_acknowledged() {
        let mut state = BadgeState::default();
        state.unread = 93;
        state.note((None, 11));
        state.note((None, 22));
        assert_eq!(state.count(), 93);
        assert!(state.dismiss(None));
        assert_eq!(badge_text(state.count()).as_deref(), Some("93"));
        state.unread = -1;
        assert_eq!(badge_text(state.count()).as_deref(), Some("•"));
        state.unread = 0;
        assert_eq!(badge_text(state.count()), None);
    }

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
