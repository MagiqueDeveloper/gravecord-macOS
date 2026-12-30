//! Pop Out of the call bar (`handleOpenPopout` of module 540462): the call moves to a window of its own and the
//! place it had says so ("You've popped out the player to another window"). The window draws the same call view
//! as the main one, from the same state; closing it, pressing Pop Out in it again or leaving the call brings the
//! call back.
//!
//! The tooltips of the controls in the window are drawn by its own tooltip layer, at its coordinates; the main
//! window's layer leaves them out (`tooltip::drawn_in`).
//!
//! Not from the official client: the window's first size (960 by 540) and its title.

use super::Root;
use super::thread_side::SideKind;
use gpui::{
    AnyElement, Bounds, Context, IntoElement, Pixels, Render, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowHandle, WindowOptions, canvas, div, prelude::*, px, rgb, size,
};

/// Which window an overlay a message opens (the emoji picker, the delete confirmation, a profile) was opened in, so
/// that window draws it, as each window draws the menus opened in it (`OpenMenu::window`). It follows the overlay's
/// identity: one that opens, or turns into another (a second profile), belongs to the window active at that moment,
/// the one the press or key came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Origin {
    open: Option<u64>,
    window: Option<SideKind>,
}

impl Origin {
    /// Notes the overlay now (`open`: what it shows, `None` when closed) while `active` is the window in use
    /// ([`SideKind::window`]). `there` says whether a window is still open: with it gone, an overlay it opened falls
    /// back to the main window.
    pub(super) fn note(
        &mut self,
        open: Option<u64>,
        active: Option<SideKind>,
        there: impl Fn(SideKind) -> bool,
    ) {
        if open != self.open {
            self.open = open;
            self.window = open.and(active);
        }
        self.window = self.window.filter(|window| there(*window));
    }

    /// The window with a chat of its own that draws it; `None` for the main one.
    pub(super) fn window(self) -> Option<SideKind> {
        self.window
    }
}

/// The overlays of a message a window with a chat of its own can draw, each with the window it was opened in.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PopoutLayers {
    pub(super) picker: Origin,
    pub(super) delete: Origin,
    pub(super) profile: Origin,
}

/// One number for a point in window coordinates, telling one anchor from another.
fn point_key(x: Pixels, y: Pixels) -> u64 {
    (u64::from(f32::from(x).to_bits()) << 32) | u64::from(f32::from(y).to_bits())
}

/// The root view of the popped-out window: the call view of the app's `Root`, at this window's size.
pub(crate) struct Popout {
    root: WeakEntity<Root>,
    /// The document of the window: it has focus when nothing in it does, so its keys reach the handlers below
    /// (a window with no focused element dispatches keys to no element of its view).
    focus: gpui::FocusHandle,
    /// The window's title as last set.
    title: String,
}

#[cfg(all(test, feature = "capture"))]
impl Popout {
    pub(super) fn new_for_test(root: WeakEntity<Root>, cx: &mut Context<Self>) -> Self {
        Self {
            root,
            focus: cx.focus_handle(),
            title: String::new(),
        }
    }
}

/// `onBeforeUnload` of module 140539: intercept closing the popped-out call window while an embedded Activity of this
/// session runs in the call's channel, unless `disableEmbeddedActivityPopOutAlert` is set.
pub(super) fn should_confirm_popout_close(
    running_channel: Option<&str>,
    call_channel: Option<dc_state::Id>,
    alert_disabled: bool,
) -> bool {
    if alert_disabled {
        return false;
    }
    match (running_channel, call_channel) {
        (Some(activity_ch), Some(call_ch)) => {
            activity_ch.parse::<dc_state::Id>().ok() == Some(call_ch)
        }
        _ => false,
    }
}

/// What the popped-out window `id` paints last while it shows the open activity's page (`WebFrames::sweep`): a frame
/// without the page's box hides the page.
pub(super) fn page_sweep(
    root: &WeakEntity<Root>,
    id: gpui::WindowId,
    cx: &gpui::App,
) -> Option<AnyElement> {
    let root = root.upgrade()?;
    let shown = root.read(cx);
    (shown.activity_window() == Some(id)).then(|| {
        shown
            .activities
            .outside
            .sweep(root.entity_id())
            .into_any_element()
    })
}

impl Render for Popout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `title` of module 140539: the call's channel. Programs that record a window tell this one from the main one
        // by it.
        if let Some(title) = self.root.upgrade().map(|root| root.read(cx).call_popout_title())
            && title != self.title
        {
            window.set_window_title(&title);
            self.title = title;
        }
        let id = window.window_handle().window_id();
        // Ends the record of the frame the activity's page follows, while this window shows it.
        let page_sweep = page_sweep(&self.root, id, cx);
        if super::plugin_hooks::passcode_lock::locked() {
            return div()
                .size_full()
                .child(super::plugin_hooks::passcode_lock::cover())
                .children(page_sweep)
                .into_any_element();
        }
        let area = window.viewport_size();
        let (width, height) = (f32::from(area.width), f32::from(area.height));
        let active = window.is_window_active();
        // The reads of this window's animations belong to its own view: an entrance (a menu's fade) counts as shown
        // when this window drew it last time, however often the main window was drawn in between. Counted against
        // the main window's draws instead, an open menu here was taken for a new one and faded in again (it blinked).
        let view = cx.entity_id();
        let (body, modal, menus, tips, focus) = self
            .root
            .upgrade()
            .map(|root| {
                super::image_cache::start(cx);
                root.update(cx, |root, cx| {
                    root.note_popout_layers(cx);
                    root.composer_voids_frame(cx);
                    root.activity_outside_frame(window, cx);
                    root.upload_area_frame(cx);
                    super::motion::begin_view(view);
                    let body = root.call_popout_body((width, height), active, window, cx);
                    let focus = root.window_focus(SideKind::Popout, cx);
                    let modal = root.popout_voice_alert_modal(false, cx);
                    let menus = root.window_menus(SideKind::Popout, window, width, height, cx);
                    root.flush_image_demands(cx);
                    let tips = root.tip_layer_in(id, false);
                    super::motion::leave_view();
                    (body, modal, menus, tips, focus)
                })
            })
            .unwrap_or_default();
        focus.apply(&self.focus, window, cx);
        let root_esc = self.root.clone();
        div()
            .id("call-popout")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(rgb(0x000000))
            .child(press_listener(self.root.clone()))
            .child(super::menu_slider::drag_listener(self.root.clone()))
            // Its chat's rows take MessageClickActions' clicks as the main window's do.
            .when(!crate::plugins::bypassed(), |root| {
                super::plugin_hooks::follow_message_clicks(root, true)
            })
            .capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && window.is_fullscreen() && !event.is_held {
                    // Full Screen here is the element fullscreen of this window's document (module 540462,
                    // `currentDocument`): the browser takes Escape to leave it before anything in the page.
                    window.toggle_fullscreen();
                    cx.stop_propagation();
                    return;
                }
                let handled = root_esc
                    .update(cx, |root, cx| {
                        root.window_key(SideKind::Popout, event, window, cx)
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" {
                    let _ = root_esc.update(cx, |root, cx| {
                        // A tile's menu or a call bar menu in this window closes on its own Escape (module 165862).
                        if root.vv.menu.take().is_some() {
                            cx.notify();
                            return;
                        }
                        if matches!(
                            root.voice_alert,
                            Some(super::voice_alerts::VoiceAlert::ReloadActivity {
                                in_popout: true,
                                alone: false,
                                ..
                            })
                        ) {
                            root.voice_alert = None;
                            cx.notify();
                            return;
                        }
                        root.window_escape(SideKind::Popout, window, cx);
                    });
                }
            })
            .children(body)
            .children(modal)
            .children(menus)
            .children(tips)
            // Its own driver, as every view that reads its animations under `begin_view`: one moving here (a menu
            // fading in) asks for this window's next frame, which the main window's draws no longer bring.
            .child(super::motion::region_driver())
            .children(page_sweep)
            .into_any_element()
    }
}

/// Which composer of a window with a chat of its own takes or gives up the focus on this frame.
#[derive(Default)]
pub(super) struct WindowFocus {
    read_only: Option<gpui::FocusHandle>,
    edit: Option<gpui::FocusHandle>,
    takes: Option<gpui::FocusHandle>,
}

impl WindowFocus {
    /// Moves the focus of `window`, whose document is `document`.
    pub(super) fn apply(
        self,
        document: &gpui::FocusHandle,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        if let Some(composer) = self.takes {
            window.focus(&composer, cx);
        }
        if self
            .read_only
            .is_some_and(|composer| composer.is_focused(window))
        {
            window.focus(document, cx);
        }
        // Its document keeps the keys when nothing in it has focus (a press that blurred a control, a menu row gone).
        if window.focused(cx).is_none_or(|handle| {
            !document.contains_focused(window, cx)
                && handle != *document
                && self.edit.as_ref() != Some(&handle)
        }) {
            window.focus(document, cx);
        }
    }
}

/// Each press in a window with a chat of its own starts a new one, as the main window's root does: the latch that lets
/// a press outside close one menu at a time is reset, so a menu open in the window closes on the next press outside it.
/// A listener of the window itself, first in the capture phase: an element's press capture runs only while it is
/// hovered, and what the window shows occludes its root.
pub(super) fn press_listener(root: WeakEntity<Root>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, cx| {
                if phase != gpui::DispatchPhase::Capture {
                    return;
                }
                let _ = root.update(cx, |root, _| {
                    if event.button != gpui::MouseButton::Right
                        && !(event.button == gpui::MouseButton::Left && event.modifiers.shift)
                    {
                        root.selection.borrow_mut().clear();
                    }
                    root.keys.pointer_used();
                });
            });
        },
    )
    .absolute()
    .size_0()
}

impl Root {
    /// The focus of the window whose chat is the view `here`, once its body is built.
    pub(super) fn window_focus(&mut self, here: SideKind, cx: &gpui::App) -> WindowFocus {
        // A read-only composer takes no focus (`canFocus: false`): one that had it when the permission went keeps no
        // caret, the window's document takes the keys.
        let read_only = self
            .side_view(here)
            .map(|view| view.composer.read(cx))
            .filter(|composer| composer.is_disabled())
            .map(|composer| gpui::Focusable::focus_handle(composer, cx));
        // A newly opened inline edit box has focus before its first paint enters the window's dispatch tree.
        let edit = self
            .editing
            .as_ref()
            .map(|(_, editor)| gpui::Focusable::focus_handle(editor.read(cx), cx));
        let takes = self.view_takes_focus(here, cx).filter(|_| edit.is_none());
        WindowFocus {
            read_only,
            edit,
            takes,
        }
    }

    /// A key pressed in the window whose chat is the view `here`: its composer's, and what is open over it.
    pub(super) fn window_key(
        &mut self,
        here: SideKind,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.window_warning_key(here, event, window, cx)
            || self.composer_key(&event.keystroke, event.is_held, window, cx)
            || (event.keystroke.key == "enter"
                && !event.keystroke.modifiers.modified()
                && self.voice_record_enter(Some(here), window, cx))
    }

    /// Each frame of any window, before anything is drawn: notes which window each overlay of a message was opened
    /// in (`Origin`).
    pub(super) fn note_popout_layers(&mut self, cx: &gpui::App) {
        let active = self.input_window(cx);
        let popped_out = self.vv.popout.is_some();
        let windows: Vec<SideKind> = self.chat_windows.iter().map(|view| view.kind).collect();
        let there = |window: SideKind| match window {
            SideKind::Popout => popped_out,
            _ => windows.contains(&window),
        };
        let picker = self
            .picker
            .as_ref()
            .map(|picker| point_key(picker.anchor.x, picker.anchor.y));
        let delete = self.confirm_delete.or_else(|| {
            self.menu_extra
                .reactions_confirm
                .as_ref()
                .map(|ask| ask.message)
        });
        let profile = self
            .profile
            .as_ref()
            .map(|popout| popout.user ^ point_key(popout.anchor.origin.x, popout.anchor.origin.y));
        self.popout_layers.picker.note(picker, active, there);
        self.popout_layers.delete.note(delete, active, there);
        self.popout_layers.profile.note(profile, active, there);
    }

    /// Enter and Escape while the content warning of the window's composer is open, as in the main window.
    fn window_warning_key(
        &mut self,
        here: SideKind,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.content_warning_shown(Some(here)) || event.is_held {
            return false;
        }
        match event.keystroke.key.as_str() {
            "enter" if !event.keystroke.modifiers.modified() => self.confirm_content_warning(cx),
            "escape" => self.cancel_content_warning(window, cx),
            _ => return false,
        }
        true
    }

    /// The layer of the window's composer that is on top, closed; false when none is open.
    fn close_window_composer_layer(&mut self, here: SideKind, cx: &mut Context<Self>) -> bool {
        let opened_here = Some(here);
        let views = self.layer_views;
        if self.too_long.is_some() && views.too_long == opened_here {
            self.too_long = None;
        } else if self.modify_attachment.is_some() && views.attachment == opened_here {
            self.modify_attachment = None;
        } else if self.schedule.modal.is_some() && views.schedule == opened_here {
            self.schedule_escape(cx);
        } else if self.poll.is_some() && views.poll == opened_here {
            if !self.close_poll_duration_select() {
                self.poll = None;
            }
        } else if self.plus_menu && views.plus == opened_here {
            self.plus_menu = false;
        } else if self.gift_menu_open && views.gift == opened_here {
            self.gift_menu_open = false;
        } else {
            return self
                .side_view_mut(here)
                .is_some_and(|view| view.writing.slash.launcher.take().is_some());
        }
        true
    }

    /// The layers the window's composer opened, drawn in it, bottom to top.
    fn window_composer_layers(
        &mut self,
        here: SideKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let views = self.layer_views;
        let here = Some(here);
        let mut layers = Vec::new();
        layers.extend(
            self.layer_of(views.plus, here, |this| this.plus_menu_layer(window, cx))
                .flatten(),
        );
        layers.extend(
            self.layer_of(views.warning, here, |this| this.content_warning_layer(cx))
                .flatten(),
        );
        layers.extend(
            self.layer_of(views.poll, here, |this| this.poll_modal(cx))
                .flatten(),
        );
        layers.extend(
            self.layer_of(views.schedule, here, |this| {
                this.schedule_modal_layer(window, cx)
            })
            .into_iter()
            .flatten(),
        );
        layers.extend(
            self.layer_of(views.attachment, here, |this| {
                this.modify_attachment_modal(cx)
            })
            .flatten(),
        );
        layers.extend(
            self.layer_of(views.too_long, here, |this| this.too_long_modal(cx))
                .flatten(),
        );
        layers
    }

    /// Escape in the window whose chat is the view `here`, below the call menus and alert of the popped-out call, as
    /// the main window's chain (module 92960): what was opened there closes, the top one first (a confirmation, the
    /// emoji picker, a profile, the message or right-click menu); then an edit of one of its chat's messages ends,
    /// then its composer's reply goes. True when something happened.
    pub(super) fn window_escape(
        &mut self,
        here: SideKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let layers = self.popout_layers;
        let opened_here = Some(here);
        if layers.delete.window() == opened_here {
            if self.confirm_delete.take().is_none() {
                self.menu_extra.reactions_confirm = None;
            }
        } else if layers.picker.window() == opened_here {
            if !std::mem::take(&mut self.skin_menu) {
                self.picker = None;
            }
        } else if self.close_window_composer_layer(here, cx) {
        } else if layers.profile.window() == opened_here {
            self.close_popout_chain(super::keyboard::Layer::Profile, cx);
        } else if self.message_menu_window() == opened_here {
            // 165862 closes the whole menu on Escape, the submenu with it.
            self.submenu = None;
            self.menu = None;
        } else if self.context.window == opened_here && self.context.open.is_some() {
            self.context.open = None;
            self.context.window = None;
        } else {
            let Some(view) = self.side_view(here) else {
                return false;
            };
            let edits_here = self.editing.as_ref().is_some_and(|(id, _)| {
                self.stores
                    .messages
                    .get(&view.channel)
                    .is_some_and(|list| list.iter().any(|known| known.id == *id))
            });
            let composer = view.composer.clone();
            if edits_here {
                self.clear_editing();
            } else if let Some(view) = self
                .side_view_mut(here)
                .filter(|view| view.draft.replying.is_some())
            {
                view.draft.replying = None;
            } else {
                return false;
            }
            // Ending an edit or a reply hands focus back to the composer (module 699344).
            window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
        }
        cx.notify();
        true
    }

    pub(super) fn call_popped_out(&self) -> bool {
        self.vv.popout.is_some()
    }

    /// The window with a chat of its own ([`SideKind::window`]) the press being handled came from: the window a press
    /// lands in is the active one, so a menu it opens belongs there. `None` for the main window.
    pub(super) fn input_window(&self, cx: &gpui::App) -> Option<SideKind> {
        let active = cx.active_window()?.window_id();
        let popout = self
            .vv
            .popout
            .map(|handle| gpui::AnyWindowHandle::from(handle).window_id());
        if popout == Some(active) {
            return Some(SideKind::Popout);
        }
        super::plugin_hooks::sidebar_chat::window_number(active).map(SideKind::Window)
    }

    /// The window with a chat of its own the open message menu was opened in.
    pub(super) fn message_menu_window(&self) -> Option<SideKind> {
        self.menu.and_then(|menu| menu.window)
    }

    /// The menus opened in the window whose chat is the view `here` (a message's menu and its submenu, a right-click
    /// menu), drawn in it at its size: they are placed and kept on screen against that window, not the main one.
    pub(super) fn window_menus(
        &mut self,
        here: SideKind,
        window: &mut Window,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut menus = Vec::new();
        let opened_here = Some(here);
        let message_menu = self.message_menu_window() == opened_here;
        let context_menu = self.context.window == opened_here;
        let layers = self.popout_layers;
        let picker = layers.picker.window() == opened_here;
        let delete = layers.delete.window() == opened_here;
        let profile = layers.profile.window() == opened_here;
        let main = std::mem::replace(&mut self.viewport, (width, height));
        let composer = self.window_composer_layers(here, window, cx);
        self.viewport = main;
        if !message_menu && !context_menu && !picker && !delete && !profile {
            return composer;
        }
        let main = std::mem::replace(&mut self.viewport, (width, height));
        // What these read of "the open server" is the chat's here (a profile's roles and nickname), not the main
        // window's.
        let server = self.guild;
        if let Some(channel) = self.side_view(here).map(|view| view.channel) {
            self.guild = self.guild_shown_with(channel);
        }
        if profile {
            menus.extend(self.profile_layer(window, cx));
        }
        if message_menu {
            menus.extend(
                self.context_menu(window, cx)
                    .map(IntoElement::into_any_element),
            );
            menus.extend(self.menu_submenu(window, cx));
        }
        if context_menu {
            menus.extend(self.context_menu_layer(window, cx));
        }
        if delete {
            menus.extend(self.delete_modal(cx));
        }
        menus.extend(composer);
        if picker {
            let view = self.layer_views.picker;
            menus.extend(
                self.in_view(view, |this| this.picker_layer(window, cx))
                    .flatten(),
            );
        }
        self.guild = server;
        self.viewport = main;
        menus
    }

    /// Pop Out: opens the window, or closes it when it is open. With an Activity of this session running, "Reload
    /// Activity" asks first (module 47294, `handleOpenPopout` and the pop-in of module 555444), unless its "Don't show
    /// again" was ticked.
    pub(super) fn toggle_call_popout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activities.running.is_some()
            && !super::voice_alerts::activity_popout_alert_disabled()
        {
            self.voice_alert = Some(super::voice_alerts::VoiceAlert::ReloadActivity {
                dont_show: false,
                in_popout: self.vv.popout.is_some(),
                alone: false,
            });
            cx.notify();
            return;
        }
        self.toggle_call_popout_now(window, cx);
    }

    /// Pop Out or pop in, without asking.
    pub(super) fn toggle_call_popout_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.vv.popout.is_some() {
            self.close_call_popout(cx);
            return;
        }
        if self.call.is_none() {
            return;
        }
        if self.vv.fullscreen {
            self.vv.fullscreen = false;
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        }
        self.vv.menu = None;
        // The call leaves this window's tree with the Pop Out button the pointer was on.
        self.call_controls_moved();
        let root = cx.entity().downgrade();
        // The window draws its first frame as it opens, and that frame reads this view: it opens once this update
        // is over.
        cx.defer(move |cx| {
            let bounds = Bounds::centered(None, size(px(960.), px(540.)), cx);
            let view = root.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(320.), px(180.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(crate::branding::PRODUCT_NAME.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    crate::notifications::observe_window(window);
                    super::settings::dark_title_bar(window);
                    let closed = view.clone();
                    // Module 140539 `onBeforeUnload`: while an Activity of this session runs in the call's channel,
                    // block immediate close and open module 47294 (`usesPopoutContext: true`) inside this window.
                    window.on_window_should_close(cx, move |window, cx| {
                        let id = window.window_handle().window_id();
                        closed
                            .update(cx, |root, cx| {
                                let running_channel = root
                                    .activities
                                    .running
                                    .as_ref()
                                    .and_then(|running| running.instance.channel_id.as_deref());
                                let call_channel = root.call.as_ref().map(|call| call.channel);
                                if should_confirm_popout_close(
                                    running_channel,
                                    call_channel,
                                    super::voice_alerts::activity_popout_alert_disabled(),
                                ) {
                                    root.voice_alert =
                                        Some(super::voice_alerts::VoiceAlert::ReloadActivity {
                                            dont_show: false,
                                            in_popout: true,
                                            alone: false,
                                        });
                                    cx.notify();
                                    return false;
                                }
                                root.close_activity_page_in(id);
                                root.drop_tips_of(id);
                                root.vv.popout_on_top = false;
                                root.vv.popout = None;
                                root.drop_popout_chat();
                                root.call_controls_moved();
                                cx.notify();
                                true
                            })
                            .unwrap_or(true)
                    });
                    cx.new(|cx| {
                        if let Some(entity) = view.upgrade() {
                            // Whatever changes the call redraws this window too.
                            cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                        }
                        let focus = cx.focus_handle();
                        window.focus(&focus, cx);
                        Popout {
                            root: view,
                            focus,
                            title: String::new(),
                        }
                    })
                },
            );
            if let Ok(handle) = opened {
                let _ = root.update(cx, |root, cx| {
                    root.vv.popout = Some(handle);
                    cx.notify();
                });
            }
        });
        cx.notify();
    }

    /// Stay On Top and Remove From Top of the popped-out window (`handleStayOnTop`).
    pub(super) fn toggle_call_popout_on_top(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.vv.popout else {
            return;
        };
        let on = !self.vv.popout_on_top;
        self.vv.popout_on_top = on;
        // The window is being drawn when its own button asks: it is changed once this update is over.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| crate::autostart::set_topmost(window, on));
        });
        cx.notify();
    }

    pub(super) fn close_call_popout(&mut self, cx: &mut Context<Self>) {
        self.vv.popout_on_top = false;
        if let Some(handle) = self.vv.popout.take() {
            self.drop_popout_chat();
            self.call_controls_moved();
            let id = gpui::AnyWindowHandle::from(handle).window_id();
            self.close_activity_page_in(id);
            self.drop_tips_of(id);
            // The window may be the one handling the press that closes it: it goes once this update is over.
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
        cx.notify();
    }

    /// A menu of the window `here` that closed goes with it.
    pub(super) fn drop_menus_of(&mut self, here: SideKind) {
        if self.message_menu_window() == Some(here) {
            self.menu = None;
        }
        if self.context.window == Some(here) {
            self.context.window = None;
            self.context.open = None;
        }
    }

    /// The popped-out window does not outlive the call, nor its chat view the window.
    pub(super) fn call_popout_frame(&mut self, cx: &mut Context<Self>) {
        self.drop_popout_chat_unless_kept();
        if self.vv.popout.is_none() {
            self.drop_menus_of(SideKind::Popout);
        }
        if self.call.is_none() {
            // What belonged to the call that ended.
            self.vv.end_shows.set(super::voice_view::EndButton::Call);
            self.call_drags_end();
            if self.vv.popout.is_some() {
                self.close_call_popout(cx);
            }
        }
    }

    /// The call view for the popped-out window, with the channel's chat docked beside it when Show Chat is on there
    /// (the official popout's chat): the window's own view of the channel (`popout_chat_body`), read while the
    /// window is the active one.
    fn call_popout_body(
        &mut self,
        (width, height): (f32, f32),
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (guild, channel) = self.call.as_ref().map(|call| (call.guild, call.channel))?;
        let chat = guild != 0 && self.vv.chat_open.contains(&channel);
        let (chat_room, chat_width) = super::voice_view::voice_chat_layout(width, chat);
        self.vv.popout_render = true;
        let call = self.call_view(guild, channel, (width - chat_room).max(1.), height, cx);
        self.vv.popout_render = false;
        let panel = if chat {
            self.popout_chat_body(channel, chat_width, window, cx)
                .map(|(rows, composer)| {
                    self.voice_chat_shell(guild, channel, chat_width, rows, composer, false, cx)
                })
        } else {
            None
        };
        let drop_area = panel
            .is_some()
            .then(|| self.side_drop_area(SideKind::Popout, window, cx))
            .flatten();
        if panel.is_some() && active {
            self.read_side_view(SideKind::Popout, cx);
        }
        let body = div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .bottom_0()
                    .right(px(chat_room))
                    .child(call),
            )
            .children(panel)
            .children(chat.then(|| {
                // The chat's own place takes the files dropped on it; the cards of a command's file options are under
                // it only while no area is shown (module 738876 has none while a command is open).
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(chat_width))
                    .children(drop_area)
            }));
        Some(
            div()
                .id("call-popout-body")
                .absolute()
                .inset_0()
                .on_drag_move(super::upload_area::wake_pointer_for_files)
                .on_drop(
                    cx.listener(move |this, paths: &gpui::ExternalPaths, window, cx| {
                        let left = window.viewport_size().width - px(chat_width);
                        if chat && window.mouse_position().x >= left {
                            let shift = window.modifiers().shift;
                            this.drop_files_on_view(SideKind::Popout, paths, shift, cx);
                        }
                    }),
                )
                // Module 156652: a press wakes the controls as a move does; the pointer leaving the area makes it idle at once.
                .capture_any_mouse_down(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    this.voice_view_moved(cx);
                }))
                .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                    if !*inside {
                        this.voice_view_left(cx);
                    }
                }))
                .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                    if event.pressed_button.is_none() {
                        this.call_drags_end();
                    }
                    this.voice_view_moved(cx);
                }))
                .child(body)
                .into_any_element(),
        )
    }

    /// What the call's place in the main window shows while the call is in its own window (`screenMessage`).
    pub(super) fn call_popped_out_message(&self) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(gpui::FontWeight(600.))
            .text_color(rgb(0xffffff))
            .child(dc_intl::tr("You've popped out the player to another window"))
            .into_any_element()
    }
}

#[cfg(feature = "capture")]
impl Root {
    /// Drives only this run's windows; the close step posts the same native message as the popout's X.
    pub(crate) fn script_call_window(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        match action {
            "fullscreen" => self.toggle_call_fullscreen(window, cx),
            "fullscreen-native" => {
                if let Err(error) = crate::harness::native::allow_fullscreen(window) {
                    return format!("call-window refused: {error}");
                }
                self.toggle_call_fullscreen(window, cx);
            }
            "popout" => self.toggle_call_popout(window, cx),
            "popout-fullscreen-native" => {
                if let Some(handle) = self.vv.popout {
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, _| {
                            match crate::harness::native::allow_fullscreen(window) {
                                Ok(()) => window.toggle_fullscreen(),
                                Err(error) => tracing::warn!(%error, "native fullscreen test refused"),
                            }
                        });
                    });
                }
            }
            "popout-state" => {
                return self.vv.popout.map_or_else(|| "no popout".into(), |handle| {
                    handle.update(cx, |_, window, _| format!(
                        "native_fullscreen={} native=[{}]", window.is_fullscreen(),
                        crate::harness::native::window_state(window),
                    )).unwrap_or_else(|error| error.to_string())
                });
            }
            "minimize-native" | "restore-native" => {
                if let Err(error) = crate::harness::native::minimize_or_restore(window, action == "minimize-native") {
                    return format!("call-window refused: {error}");
                }
            }
            "close-native" => {
                if let Some(handle) = self.vv.popout {
                    match handle.update(cx, |_, window, cx| crate::harness::native::close(window, cx)) {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => return format!("call-window refused: {error}"),
                        Err(error) => return format!("call-window unavailable: {error}"),
                    }
                }
            }
            "state" => {}
            _ => return "call-window: expected fullscreen, fullscreen-native, popout, popout-fullscreen-native, popout-state, close-native, minimize-native, restore-native or state".into(),
        }
        format!(
            "native_fullscreen={} call_fullscreen={} popped_out={} native=[{}]",
            window.is_fullscreen(),
            self.vv.fullscreen,
            self.vv.popout.is_some(),
            crate::harness::native::window_state(window)
        )
    }
}

/// The handle `Root` keeps of the window.
pub(crate) type Handle = WindowHandle<Popout>;

#[cfg(feature = "capture")]
impl Root {
    /// The popped-out call window, or without one a chat SidebarChat popped out, for the harness's `popout click` and
    /// `popout shot`.
    pub(crate) fn call_popout_window(&self) -> Option<gpui::AnyWindowHandle> {
        let chat = super::plugin_hooks::sidebar_chat::any_window;
        self.vv.popout.map(Into::into).or_else(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, should_confirm_popout_close};
    use crate::ui::thread_side::SideKind;

    #[test]
    fn an_overlay_is_drawn_by_the_window_it_was_opened_in() {
        let popout = Some(SideKind::Popout);
        let chat = Some(SideKind::Window(0));
        let mut picker = Origin::default();
        // Opened while the popped-out window is the active one: drawn there, even once the main window is active.
        picker.note(Some(1), popout, |_| true);
        assert_eq!(picker.window(), popout);
        picker.note(Some(1), None, |_| true);
        assert_eq!(picker.window(), popout);
        // Closed, then opened from the main window.
        picker.note(None, None, |_| true);
        assert_eq!(picker.window(), None);
        picker.note(Some(2), None, |_| true);
        assert_eq!(picker.window(), None);
        // Another one (a second profile) opened from another window takes it there.
        picker.note(Some(3), chat, |_| true);
        assert_eq!(picker.window(), chat);
        // The window closing hands it to the main window.
        picker.note(Some(3), chat, |window| Some(window) != chat);
        assert_eq!(picker.window(), None);
    }

    #[test]
    fn popout_close_confirms_only_for_active_activity_in_same_channel_when_enabled() {
        assert!(should_confirm_popout_close(Some("123"), Some(123), false));
        assert!(!should_confirm_popout_close(Some("123"), Some(123), true));
        assert!(!should_confirm_popout_close(Some("123"), Some(456), false));
        assert!(!should_confirm_popout_close(None, Some(123), false));
        assert!(!should_confirm_popout_close(Some("123"), None, false));
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::{Popout, Root};
    use crate::net::{Request, RequestQueue, request_channel};
    use crate::ui::thread_side::SideKind;
    use dc_state::{Guild, Id, Message, User};
    use gpui::{AppContext, Entity, VisualTestContext};
    use serde_json::json;

    const ME: Id = 7;
    const OTHER: Id = 8;
    // The call's server and voice channel, and the server and channel the main window has open.
    const CALL_GUILD: Id = 1_000;
    const VOICE: Id = 1_001;
    const MAIN_GUILD: Id = 2_000;
    const TEXT: Id = 2_001;
    const THEIRS: Id = 5_000;

    fn guild(id: Id, channel: Id, kind: u64) -> Guild {
        Guild::from_value(&json!({
            "id": id.to_string(),
            "name": "server",
            "owner_id": ME.to_string(),
            "channels": [{"id": channel.to_string(), "type": kind, "name": "chat"}],
            "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "0"}]
        }))
        .unwrap()
    }

    fn message(id: Id, channel: Id, author: Id) -> Message {
        Message::from_value(&json!({
            "id": id.to_string(),
            "channel_id": channel.to_string(),
            "content": "hello",
            "timestamp": "2026-01-01T00:00:00Z",
            "author": {"id": author.to_string(), "username": "someone"},
            "attachments": [],
            "embeds": [],
            "mentions": [],
            "mention_roles": []
        }))
        .unwrap()
    }

    fn root(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update(cx, |root, _| {
            root.stores.current_user = Some(User {
                id: ME,
                username: "me".to_owned(),
                ..User::default()
            });
            root.stores.guilds = vec![guild(CALL_GUILD, VOICE, 2), guild(MAIN_GUILD, TEXT, 0)];
            root.stores
                .messages
                .insert(VOICE, vec![message(THEIRS, VOICE, OTHER)]);
            // The voice channel has a message the account has not read.
            root.stores.read_states.latest.insert(VOICE, THEIRS);
            // The main window is on another server.
            root.guild = Some(MAIN_GUILD);
            root.channel = Some(TEXT);
        });
        (root, queue, cx)
    }

    fn drain(queue: &mut RequestQueue) -> Vec<Request> {
        std::iter::from_fn(|| queue.try_recv()).collect()
    }

    #[gpui::test]
    fn a_menu_slider_in_the_popout_follows_the_drag_and_the_window_is_named_after_the_channel(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::ui::menu_slider::ActiveSliderDrag;
        use gpui::{Bounds, Modifiers, MouseButton, point, px, size};
        use std::cell::Cell;
        use std::rc::Rc;

        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, _| root.fake_guild_call(CALL_GUILD, VOICE));
        let weak = root.downgrade();
        let popout = cx.update(|_, cx| {
            cx.open_window(Default::default(), move |_, cx| {
                cx.new(|cx| Popout::new_for_test(weak, cx))
            })
            .unwrap()
        });
        let window = gpui::AnyWindowHandle::from(popout);
        let shown = Rc::new(Cell::new(0));
        let value = shown.clone();
        root.update(cx, |root, _| {
            root.vv.popout = Some(popout);
            let track = Bounds::new(point(px(100.), px(100.)), size(px(200.), px(24.)));
            root.active_menu_slider_drag = Some(ActiveSliderDrag {
                id: "slider".into(),
                tip_key: "slider-tip".into(),
                window: window.window_id(),
                track,
                hit_bounds: track,
                min: 0,
                max: 200,
                format: Rc::new(|value| value.to_string()),
                on_change: Rc::new(move |_, to, _| value.set(to)),
            });
        });
        let mut inside = VisualTestContext::from_window(window, cx);
        inside.run_until_parked();
        // Away from the row too: the window follows the pointer, not the row.
        inside.simulate_mouse_move(point(px(200.), px(110.)), MouseButton::Left, Modifiers::none());
        let half = shown.get();
        assert!((90..=110).contains(&half), "{half}");
        inside.simulate_mouse_move(point(px(290.), px(400.)), MouseButton::Left, Modifiers::none());
        assert!(shown.get() > half);
        inside.simulate_mouse_up(point(px(290.), px(400.)), MouseButton::Left, Modifiers::none());
        assert!(root.read_with(&inside, |root, _| root.active_menu_slider_drag.is_none()));
        assert_eq!(inside.window_title().as_deref(), Some("chat"));
    }

    #[gpui::test]
    fn the_popout_chat_sends_replies_and_reads_in_its_own_server(cx: &mut gpui::TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        // The popped-out window, the active one.
        let weak = root.downgrade();
        let popout = cx.update(|_, cx| {
            cx.open_window(Default::default(), move |_, cx| {
                cx.new(|cx| Popout::new_for_test(weak, cx))
            })
            .unwrap()
        });
        root.update_in(cx, |root, window, cx| {
            root.vv.popout = Some(popout);
            root.popout_chat_body(VOICE, 450., window, cx);
        });
        popout
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        drain(&mut queue);

        // Its composer sends to the call's channel, whatever the main window has open.
        let composer = root.read_with(cx, |root, _| {
            root.popout_chat.as_ref().unwrap().composer.clone()
        });
        composer.update(cx, |editor, cx| {
            editor.insert("first", cx);
            editor.submit(cx);
        });
        cx.run_until_parked();
        let sent: Vec<_> = drain(&mut queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::SendLocal {
                    nonce,
                    channel,
                    content,
                    reply,
                    ..
                } => Some((nonce, channel, content, reply)),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), 1, "one message sent");
        let (nonce, channel, content, reply) = sent[0].clone();
        assert_eq!((channel, content, reply), (VOICE, "first".to_owned(), None));
        // It is answered, as the request's result would, so the queue takes the next one.
        root.update(cx, |root, cx| {
            root.send_finished(VOICE, &nonce, crate::send_policy::Outcome::Dropped, cx);
        });

        // A reply started in the popped-out window goes into its composer and names the call's server.
        let theirs = message(THEIRS, VOICE, OTHER);
        root.update_in(cx, |root, window, cx| {
            assert!(
                root.input_window(cx) == Some(SideKind::Popout),
                "the popped-out window is the active one"
            );
            root.begin_reply(theirs, window, cx);
            assert!(
                root.replying.is_none(),
                "the main window's composer is left alone"
            );
            assert_eq!(
                root.side_view(SideKind::Popout)
                    .and_then(|view| view.draft.replying.as_ref())
                    .map(|message| message.id),
                Some(THEIRS)
            );
        });
        composer.update(cx, |editor, cx| {
            editor.insert("answer", cx);
            editor.submit(cx);
        });
        cx.run_until_parked();
        let replies: Vec<_> = drain(&mut queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::SendLocal { channel, reply, .. } => Some((channel, reply)),
                _ => None,
            })
            .collect();
        assert_eq!(
            replies,
            vec![(VOICE, Some((Some(CALL_GUILD), THEIRS, true)))]
        );

        // Its message menu reads the message's own server: as that server's owner the account may delete another
        // member's message there, though the main window has another server open.
        root.read_with(cx, |root, _| {
            assert_eq!(root.menu_guild(THEIRS), Some(CALL_GUILD));
            assert!(root.saved_flags(THEIRS).delete_other);
        });

        // The sends above acked the channel at their own ids (module 218461 `eZ`), which are newer than the ids
        // below: the channel goes back to read up to the message replied to.
        root.update(cx, |root, _| {
            root.stores.read_states.ack_local(VOICE, THEIRS, false);
        });

        use dc_state::message_window::{FetchSpec, Jump};
        let incoming = THEIRS + 1;
        let payload = |id: Id| {
            json!({
                "id": id.to_string(), "channel_id": VOICE.to_string(),
                "guild_id": CALL_GUILD.to_string(), "author": {"id": OTHER.to_string(), "username":"other"},
                "content":"voice chat", "type":0, "timestamp":"2026-11-01T12:00:00Z"
            })
        };
        let spec = FetchSpec {
            channel: VOICE,
            limit: 30,
            jump: Some(Jump::to_message(115, true, None)),
            ..FetchSpec::default()
        };
        root.update_in(cx, |root, window, cx| {
            assert!(root.stores.fetch_messages(&spec));
            let page = (100..130).rev().map(payload).collect();
            root.stores
                .messages_loaded(&spec, &serde_json::Value::Array(page));
            root.stores.dispatch("MESSAGE_CREATE", &payload(incoming));
            assert!(root.stores.window(VOICE).has_more_after);
            assert_eq!(root.stores.messages[&VOICE].last().unwrap().id, 129);
            assert_eq!(root.ack_target_id(VOICE), incoming);
            root.popout_chat_body(VOICE, 450., window, cx);
            root.read_side_view(SideKind::Popout, cx);
        });
        cx.run_until_parked();
        assert!(
            !drain(&mut queue)
                .into_iter()
                .any(|request| { matches!(request, Request::Ack { channel: VOICE, .. }) })
        );
        root.update(cx, |root, _| {
            let present = FetchSpec {
                jump: Some(Jump::to_present()),
                ..spec
            };
            assert!(root.stores.fetch_messages(&present));
            root.stores
                .messages_loaded(&present, &json!([payload(incoming), payload(THEIRS)]));
            assert!(!root.stores.window(VOICE).has_more_after);
        });

        // Loading the newest page alone is not a read. The popout has
        // to show it, and the reader has to reach the end of that list.
        root.update_in(cx, |root, window, cx| {
            root.read_side_view(SideKind::Popout, cx);
            assert!(root.has_unread_or_mentions(VOICE));
            root.popout_chat_body(VOICE, 450., window, cx);
            let list = root.side_view(SideKind::Popout).unwrap().list.clone();
            assert!(list.item_count() > 0);
            list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            root.read_side_view(SideKind::Popout, cx);
            assert!(root.has_unread_or_mentions(VOICE));
            list.scroll_to_end();
            root.read_side_view(SideKind::Popout, cx);
            assert!(!root.has_unread_or_mentions(VOICE));
            // A second paint never queues a duplicate acknowledgement.
            root.read_side_view(SideKind::Popout, cx);
        });
        cx.run_until_parked();
        let acked: Vec<_> = drain(&mut queue)
            .into_iter()
            .filter_map(|request| match request {
                Request::Ack {
                    channel, message, ..
                } => Some((channel, message)),
                _ => None,
            })
            .collect();
        assert_eq!(acked, vec![(VOICE, incoming)]);
    }
}
