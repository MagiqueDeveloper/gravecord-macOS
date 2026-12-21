use super::{Action, State};
use crate::net::Update;
use crate::notifications::macos::{native_window, restore};
use objc2::rc::{Retained, Weak};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength, NSWindow, NSWindowDidExitFullScreenNotification,
    NSWindowStyleMask,
};
use objc2_foundation::{NSData, NSNotification, NSNotificationCenter, NSObject, NSSize, NSString};
use std::cell::Cell;
use std::rc::Rc;
use tokio::sync::mpsc::UnboundedSender;

const OPEN_WINDOW_TAG: isize = 0;
const ACTIONS: [Action; 9] = [
    Action::Mute,
    Action::Deafen,
    Action::VoiceSettings,
    Action::Acknowledgements,
    Action::Quit,
    Action::CheckUpdates,
    Action::Camera,
    Action::Disconnect,
    Action::Restart,
];

struct TargetIvars {
    window: Weak<NSWindow>,
    sender: UnboundedSender<Update>,
    /// Set when close-to-tray is triggered in native fullscreen so `orderOut(None)` runs once the fullscreen Space
    /// finishes exiting instead of orphaning a blank Space.
    pending_hide: Rc<Cell<bool>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. This target only runs on AppKit's main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct GravecordTrayTarget;

    impl GravecordTrayTarget {
        #[unsafe(method(gravecordSelectMenuItem:))]
        fn select(&self, item: &NSMenuItem) {
            let tag = item.tag();
            if (tag == OPEN_WINDOW_TAG || tag == Action::VoiceSettings as isize)
                && let Some(window) = self.ivars().window.load()
            {
                self.ivars().pending_hide.set(false);
                restore(&window);
            }
            if let Some(action) = ACTIONS.iter().find(|action| **action as isize == tag) {
                let _ = self.ivars().sender.send(Update::Tray(*action));
            }
        }

        #[unsafe(method(gravecordDidExitFullScreen:))]
        fn did_exit_full_screen(&self, _notification: &NSNotification) {
            if !self.ivars().pending_hide.replace(false) {
                return;
            }
            if let Some(window) = self.ivars().window.load() {
                window.orderOut(None);
            }
        }
    }
);

pub(super) struct Binding {
    item: Retained<NSStatusItem>,
    target: Retained<GravecordTrayTarget>,
    state: Rc<Cell<Option<State>>>,
}

impl Binding {
    pub(super) fn new(
        window: &gpui::Window,
        cx: &gpui::App,
        sender: UnboundedSender<Update>,
        state: State,
    ) -> Option<Self> {
        let native = native_window(window)?;
        let mtm = native.mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let button = item.button(mtm)?;
        button.setToolTip(Some(&NSString::from_str(crate::branding::PRODUCT_NAME)));
        let pending_hide = Rc::new(Cell::new(false));
        let target = GravecordTrayTarget::alloc(mtm).set_ivars(TargetIvars {
            window: Weak::from_retained(&native),
            sender,
            pending_hide: Rc::clone(&pending_hide),
        });
        // SAFETY: This subclass of NSObject uses its superclass's standard initializer.
        let target: Retained<GravecordTrayTarget> = unsafe { msg_send![super(target), init] };
        // SAFETY: `target` implements `gravecordDidExitFullScreen:`, is retained by `Binding`, and is
        // unregistered in `Binding::drop`.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &target,
                sel!(gravecordDidExitFullScreen:),
                Some(NSWindowDidExitFullScreenNotification),
                Some(&native),
            );
        }

        let binding = Self {
            item,
            target,
            state: Rc::new(Cell::new(None)),
        };
        binding.refresh(state);

        // A different session can replace this binding. When it goes away the old closure allows the close.
        let state = Rc::downgrade(&binding.state);
        let pending_hide = Rc::downgrade(&pending_hide);
        window.on_window_should_close(cx, move |window, _| {
            if state
                .upgrade()
                .and_then(|state| state.get())
                .is_some_and(|state| state.hide_on_close(true))
                && let Some(window) = native_window(window)
            {
                if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                    if let Some(pending) = pending_hide.upgrade() {
                        if !pending.replace(true) {
                            window.toggleFullScreen(None);
                        }
                    } else {
                        window.toggleFullScreen(None);
                    }
                } else {
                    if let Some(pending) = pending_hide.upgrade() {
                        pending.set(false);
                    }
                    window.orderOut(None);
                }
                false
            } else {
                true
            }
        });
        Some(binding)
    }

    pub(super) fn refresh(&self, state: State) {
        let previous = self.state.replace(Some(state));
        let mtm = self.target.mtm();
        if previous.is_none_or(|old| old.icon() != state.icon() || old.icons != state.icons)
            && let Some(button) = self.item.button(mtm)
        {
            if let Some(image) = status_image(state) {
                button.setTitle(&NSString::from_str(""));
                button.setImage(Some(&image));
            } else {
                button.setImage(None);
                button.setTitle(&NSString::from_str(crate::branding::PRODUCT_NAME));
            }
        }
        let items = state.menu();
        if previous.is_some_and(|old| old.menu() == items) {
            return;
        }
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        self.add_item(
            &menu,
            &format!("Show {}", crate::branding::PRODUCT_NAME),
            Some(OPEN_WINDOW_TAG),
            false,
            true,
        );
        for item in items.into_iter().skip(1) {
            if let Some(item) = item {
                let label = item.label.replace("&&", "&");
                self.add_item(
                    &menu,
                    &label,
                    item.action.map(|action| action as isize),
                    item.checked,
                    item.enabled,
                );
            } else {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
        }
        self.item.setMenu(Some(&menu));
    }

    fn add_item(
        &self,
        menu: &NSMenu,
        title: &str,
        tag: Option<isize>,
        checked: bool,
        enabled: bool,
    ) {
        // SAFETY: The selector takes one NSMenuItem argument and the target is retained by this binding.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.target.mtm()),
                &NSString::from_str(title),
                tag.map(|_| sel!(gravecordSelectMenuItem:)),
                &NSString::from_str(""),
            )
        };
        if let Some(tag) = tag {
            item.setTag(tag);
            // SAFETY: The target implements the action selector set above.
            unsafe { item.setTarget(Some(&self.target)) };
        }
        item.setState(if checked {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        item.setEnabled(enabled);
        menu.addItem(&item);
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        // SAFETY: `self.target` was registered with the default notification center in `Binding::new`.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(&self.target);
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

fn status_image(state: State) -> Option<Retained<NSImage>> {
    let png = crate::branding::tray_png(state.icons, state.icon(), 32)?;
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))?;
    image.setSize(NSSize::new(16.0, 16.0));
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_menu_action_is_dispatched() {
        for connected in [false, true] {
            let state = State {
                voice: super::super::Voice {
                    connected,
                    ..Default::default()
                },
                ..Default::default()
            };
            for item in state.menu().into_iter().flatten() {
                if let Some(action) = item.action {
                    assert!(
                        ACTIONS.contains(&action),
                        "tray menu action {action:?} missing from macOS ACTIONS"
                    );
                }
            }
        }
    }
}
