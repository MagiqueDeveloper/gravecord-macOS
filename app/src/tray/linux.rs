//! The tray icon on Linux: a StatusNotifierItem (KDE's tray, GNOME's AppIndicator extension, waybar and the like)
//! through ksni, with the official menu (`State::menu`) and the icon of the state (unread, connected, speaking, muted,
//! deafened). Clicking it toggles the window between hidden to the tray and shown; closing the window hides it there
//! while "Minimize Discord to System Tray" is on and a tray shows the icon. A tray that starts later, or comes back,
//! still gets the icon.
//!
//! On Wayland hiding unmaps the xdg_toplevel (via `Window::hide_window`); on X11 it falls back to minimizing. After Serein's `tray/linux.rs` and Yapfast's
//! `src/tray.rs` (ksni, blocking API on a thread of its own).

use super::{Action, Icon, State};
use crate::net::Update;
use ksni::{MenuItem as KsniItem, menu::StandardItem};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use tokio::sync::mpsc::UnboundedSender;

/// The sizes the icon is offered at; the tray scales the nearest.
const SIZES: [u32; 3] = [22, 32, 64];

/// A tray shows the icon now.
static ONLINE: AtomicBool = AtomicBool::new(false);
/// "Minimize Discord to System Tray", as the main view last said.
static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(true);

/// Whether closing the main window hides it to the tray instead of quitting.
pub fn hides_on_close() -> bool {
    ONLINE.load(Ordering::Relaxed) && CLOSE_TO_TRAY.load(Ordering::Relaxed)
}

/// Whether Plasma is logging out, restarting or shutting down now (`isShuttingDown` of its session manager). Blocks for
/// the answer; false on every other desktop, where the name has no owner.
pub fn session_ends() -> bool {
    let ask = || -> zbus::Result<bool> {
        zbus::blocking::connection::Builder::session()?
            .method_timeout(std::time::Duration::from_secs(2))
            .build()?
            .call_method(
                Some("org.kde.ksmserver"),
                "/KSMServer",
                Some("org.kde.KSMServerInterface"),
                "isShuttingDown",
                &(),
            )?
            .body()
            .deserialize()
    };
    ask().unwrap_or(false)
}

pub(super) struct Binding {
    updates: mpsc::Sender<State>,
    /// The state last handed over: the main view refreshes it often, and each change is a D-Bus signal.
    sent: std::cell::Cell<State>,
}

impl Binding {
    pub(super) fn new(sender: UnboundedSender<Update>, state: State) -> Option<Self> {
        let (updates, receive) = mpsc::channel();
        CLOSE_TO_TRAY.store(state.close_to_tray, Ordering::Relaxed);
        let item = Item { state, sender };
        std::thread::Builder::new()
            .name("gravecord-tray".into())
            .spawn(move || run(item, receive))
            .ok()?;
        Some(Self {
            updates,
            sent: std::cell::Cell::new(state),
        })
    }

    pub(super) fn refresh(&self, state: State) {
        CLOSE_TO_TRAY.store(state.close_to_tray, Ordering::Relaxed);
        if self.sent.replace(state) != state {
            let _ = self.updates.send(state);
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        ONLINE.store(false, Ordering::Relaxed);
    }
}

fn run(item: Item, states: mpsc::Receiver<State>) {
    use ksni::blocking::TrayMethods;
    // Until registering says otherwise; it reports a missing watcher.
    ONLINE.store(true, Ordering::Relaxed);
    let handle = match item.assume_sni_available(true).spawn() {
        Ok(handle) => handle,
        Err(error) => {
            ONLINE.store(false, Ordering::Relaxed);
            tracing::info!(%error, "no tray icon; closing the window quits gravecord");
            return;
        }
    };
    // The sender is dropped with the binding (the main view went away): the icon goes with it.
    for state in states {
        handle.update(|item| item.state = state);
    }
    handle.shutdown().wait();
    ONLINE.store(false, Ordering::Relaxed);
}

struct Item {
    state: State,
    sender: UnboundedSender<Update>,
}

impl Item {
    fn send(&self, action: Action) {
        let _ = self.sender.send(Update::Tray(action));
    }
}

/// The icon of `icon` as the tray takes it: ARGB in network byte order, not premultiplied.
fn pixmaps(set: crate::branding::IconSet, icon: Icon) -> Vec<ksni::Icon> {
    SIZES
        .iter()
        .filter_map(|&size| crate::branding::tray_rgba(set, icon, size))
        .map(|(size, rgba)| ksni::Icon {
            width: size as i32,
            height: size as i32,
            data: rgba
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
                .collect(),
        })
        .collect()
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "gravecord".into()
    }

    fn title(&self) -> String {
        "gravecord".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Communications
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        pixmaps(self.state.icons, self.state.icon())
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "gravecord".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Action::Toggle);
    }

    fn menu(&self) -> Vec<KsniItem<Self>> {
        let (label, action) = first_item(self.state.hidden);
        let mut menu: Vec<KsniItem<Self>> = vec![
            StandardItem {
                label: label.into(),
                activate: Box::new(move |item: &mut Self| item.send(action)),
                ..Default::default()
            }
            .into(),
        ];
        for entry in self.state.menu().into_iter().skip(1) {
            let Some(entry) = entry else {
                menu.push(KsniItem::Separator);
                continue;
            };
            // The Windows menu's labels double an ampersand for its accelerator syntax.
            let label = entry.label.replace("&&", "&");
            let action = entry.action;
            let activate: Box<dyn Fn(&mut Self) + Send> = Box::new(move |item: &mut Self| {
                if let Some(action) = action {
                    item.send(action);
                }
            });
            menu.push(
                if action.is_some_and(|a| matches!(a, Action::Mute | Action::Deafen)) {
                    ksni::menu::CheckmarkItem {
                        label,
                        enabled: entry.enabled,
                        checked: entry.checked,
                        activate,
                        ..Default::default()
                    }
                    .into()
                } else {
                    StandardItem {
                        label,
                        enabled: entry.enabled && action.is_some(),
                        activate,
                        ..Default::default()
                    }
                    .into()
                },
            );
        }
        menu
    }

    fn watcher_online(&self) {
        ONLINE.store(true, Ordering::Relaxed);
    }

    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        tracing::info!(?reason, "no tray to show the icon");
        ONLINE.store(false, Ordering::Relaxed);
        // Wait for it to come back.
        true
    }
}

/// The icon's first menu item: it restores the window while hidden and hides it while shown.
fn first_item(hidden: bool) -> (&'static str, Action) {
    if hidden {
        (dc_intl::tr("Open gravecord"), Action::Show)
    } else {
        (dc_intl::tr("Hide gravecord"), Action::Hide)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_menu_item_follows_hidden_state() {
        assert_eq!(first_item(false).1, Action::Hide);
        assert_eq!(first_item(true).1, Action::Show);
    }

    #[test]
    fn every_icon_comes_at_each_size_as_argb() {
        for icon in [
            Icon::Default,
            Icon::Unread,
            Icon::Connected,
            Icon::Speaking,
            Icon::Muted,
            Icon::Deafened,
        ] {
            let icons = pixmaps(crate::branding::IconSet::Gravecord, icon);
            assert_eq!(icons.len(), SIZES.len(), "{icon:?}");
            for found in &icons {
                assert_eq!(found.data.len(), (found.width * found.height * 4) as usize);
            }
        }
        let (_, rgba) =
            crate::branding::tray_rgba(crate::branding::IconSet::Gravecord, Icon::Default, 22)
                .unwrap();
        let argb = &pixmaps(crate::branding::IconSet::Gravecord, Icon::Default)[0].data;
        let opaque = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .position(|pixel| pixel[3] == 255)
            .unwrap();
        assert_eq!(
            &argb[opaque * 4..opaque * 4 + 4],
            &[
                255,
                rgba[opaque * 4],
                rgba[opaque * 4 + 1],
                rgba[opaque * 4 + 2]
            ]
        );
    }
}
