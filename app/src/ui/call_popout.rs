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
use gpui::{
    AnyElement, Bounds, Context, IntoElement, Pixels, Render, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowHandle, WindowOptions, canvas, div, prelude::*, px, rgb, size,
};

/// Which window an overlay a message opens (the emoji picker, the delete confirmation, a profile) was opened in, so
/// that window draws it, as each window draws the menus opened in it (`menu_drawn_here`). It follows the overlay's
/// identity: one that opens, or turns into another (a second profile), belongs to the window active at that moment,
/// the one the press or key came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Origin {
    open: Option<u64>,
    in_popout: bool,
}

impl Origin {
    /// Notes the overlay now (`open`: what it shows, `None` when closed) while the popped-out window is the active one
    /// (`active_popout`) or not, and whether that window is still there (`popped_out`): with the window gone, an
    /// overlay it opened falls back to the main window.
    pub(super) fn note(&mut self, open: Option<u64>, active_popout: bool, popped_out: bool) {
        if open != self.open {
            self.open = open;
            self.in_popout = open.is_some() && active_popout;
        }
        if !popped_out {
            self.in_popout = false;
        }
    }

    /// Whether the popped-out window draws it.
    pub(super) fn in_popout(self) -> bool {
        self.in_popout
    }
}

/// The overlays of a message the popped-out window can draw, each with the window it was opened in.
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

/// Whether a menu opened in the popped-out window (``opened_in_popout``) or the main one is drawn by the window being
/// drawn (``drawing_popout``): each window draws only the menus opened in it, at its own size.
pub(super) fn menu_drawn_here(opened_in_popout: bool, drawing_popout: bool) -> bool {
    opened_in_popout == drawing_popout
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
        if super::plugin_hooks::passcode_lock::locked() {
            return super::plugin_hooks::passcode_lock::cover();
        }
        let area = window.viewport_size();
        let (width, height) = (f32::from(area.width), f32::from(area.height));
        let id = window.window_handle().window_id();
        let active = window.is_window_active();
        // The reads of this window's animations belong to its own view: an entrance (a menu's fade) counts as shown
        // when this window drew it last time, however often the main window was drawn in between. Counted against
        // the main window's draws instead, an open menu here was taken for a new one and faded in again (it blinked).
        let view = cx.entity_id();
        let (body, modal, menus, tips, read_only, edit_focus) = self
            .root
            .upgrade()
            .map(|root| {
                super::image_cache::start(cx);
                root.update(cx, |root, cx| {
                    root.note_popout_layers(cx);
                    root.composer_voids_frame(cx);
                    super::motion::begin_view(view);
                    let body = root.call_popout_body(width, height, active, cx);
                    // A read-only composer takes no focus (`canFocus: false`): one that had it when the permission
                    // went keeps no caret, the window's document takes the keys.
                    let read_only = root
                        .popout_chat
                        .as_ref()
                        .map(|view| view.composer.read(cx))
                        .filter(|composer| composer.is_disabled())
                        .map(|composer| gpui::Focusable::focus_handle(composer, cx));
                    // A newly opened inline edit box has focus before its first paint enters this view's dispatch tree.
                    let edit_focus = root
                        .editing
                        .as_ref()
                        .map(|(_, editor)| gpui::Focusable::focus_handle(editor.read(cx), cx));
                    let modal = root.popout_voice_alert_modal(cx);
                    let menus = root.popout_menus(window, width, height, cx);
                    root.flush_image_demands(cx);
                    let tips = root.tip_layer_in(id, false);
                    super::motion::leave_view();
                    (body, modal, menus, tips, read_only, edit_focus)
                })
            })
            .unwrap_or_default();
        if read_only.is_some_and(|composer| composer.is_focused(window)) {
            window.focus(&self.focus, cx);
        }
        // Its document keeps the keys when nothing in it has focus (a press that blurred a control, a menu row gone).
        if window.focused(cx).is_none_or(|handle| {
            !self.focus.contains_focused(window, cx)
                && handle != self.focus
                && edit_focus.as_ref() != Some(&handle)
        }) {
            window.focus(&self.focus, cx);
        }
        let root_esc = self.root.clone();
        let root_press = self.root.clone();
        div()
            .id("call-popout")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(rgb(0x000000))
            // Each press here starts a new one, as the main window's root does: the latch that lets a press outside
            // close one menu at a time is reset, so a menu open in this window closes on the next press outside it.
            // A listener of the window itself, first in the capture phase: an element's press capture runs only
            // while it is hovered, and the call and its chat occlude this root.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let root = root_press.clone();
                        window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Capture {
                                return;
                            }
                            let _ = root.update(cx, |root, _| {
                                if event.button != gpui::MouseButton::Right
                                    && !(event.button == gpui::MouseButton::Left
                                        && event.modifiers.shift)
                                {
                                    root.selection.borrow_mut().clear();
                                }
                                root.keys.pointer_used();
                            });
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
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
                        root.autocomplete_key(&event.keystroke, window, cx)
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
                                ..
                            })
                        ) {
                            root.voice_alert = None;
                            cx.notify();
                            return;
                        }
                        root.popout_escape(window, cx);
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
            .into_any_element()
    }
}

impl Root {
    /// Each frame of either window, before anything is drawn: notes which window each overlay of a message was opened
    /// in (`Origin`).
    pub(super) fn note_popout_layers(&mut self, cx: &gpui::App) {
        let active = self.input_in_popout(cx);
        let popped_out = self.vv.popout.is_some();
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
        self.popout_layers.picker.note(picker, active, popped_out);
        self.popout_layers.delete.note(delete, active, popped_out);
        self.popout_layers.profile.note(profile, active, popped_out);
    }

    /// Escape in the popped-out window below its call menus and alert, as the main window's chain (module 92960): what
    /// was opened there closes, the top one first (a confirmation, the emoji picker, a profile, the message or
    /// right-click menu); then an edit of one of its chat's messages ends, then its composer's reply goes. True when
    /// something happened.
    pub(super) fn popout_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let layers = self.popout_layers;
        if layers.delete.in_popout() {
            if self.confirm_delete.take().is_none() {
                self.menu_extra.reactions_confirm = None;
            }
        } else if layers.picker.in_popout() {
            if !std::mem::take(&mut self.skin_menu) {
                self.picker = None;
            }
        } else if layers.profile.in_popout() {
            self.close_popout_chain(super::keyboard::Layer::Profile, cx);
        } else if self.message_menu_in_popout() {
            // 165862 closes the whole menu on Escape, the submenu with it.
            self.submenu = None;
            self.menu = None;
        } else if self.context.in_popout && self.context.open.is_some() {
            self.context.open = None;
            self.context.in_popout = false;
        } else {
            let Some(view) = self.popout_chat.as_ref() else {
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
                .popout_chat
                .as_mut()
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

    /// Whether the press being handled came from the popped-out call window: the window a press lands in is the
    /// active one, so a menu it opens belongs there.
    pub(super) fn input_in_popout(&self, cx: &gpui::App) -> bool {
        let Some(handle) = self.vv.popout else {
            return false;
        };
        let popout = gpui::AnyWindowHandle::from(handle).window_id();
        cx.active_window()
            .is_some_and(|active| active.window_id() == popout)
    }

    /// Whether the open message menu was opened in the popped-out window.
    pub(super) fn message_menu_in_popout(&self) -> bool {
        self.menu.is_some_and(|menu| menu.in_popout)
    }

    /// The menus opened in the popped-out window (a message's menu and its submenu, a right-click menu), drawn in it
    /// at its size: they are placed and kept on screen against this window, not the main one.
    fn popout_menus(
        &mut self,
        window: &Window,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut menus = Vec::new();
        let message_menu = menu_drawn_here(self.message_menu_in_popout(), true);
        let context_menu = menu_drawn_here(self.context.in_popout, true);
        let layers = self.popout_layers;
        if !message_menu
            && !context_menu
            && !layers.picker.in_popout()
            && !layers.delete.in_popout()
            && !layers.profile.in_popout()
        {
            return menus;
        }
        let main = std::mem::replace(&mut self.viewport, (width, height));
        // What these read of "the open server" is the call's here (a profile's roles and nickname), not the main
        // window's.
        let server = self.guild;
        if let Some(guild) = self
            .popout_chat
            .as_ref()
            .and_then(|view| self.guild_of_channel(view.channel))
        {
            self.guild = Some(guild);
        }
        if layers.profile.in_popout() {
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
        if layers.delete.in_popout() {
            menus.extend(self.delete_modal(cx));
        }
        if layers.picker.in_popout() {
            menus.extend(self.picker_layer(window, cx));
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
                                        });
                                    cx.notify();
                                    return false;
                                }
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
            self.drop_tips_of(gpui::AnyWindowHandle::from(handle).window_id());
            // The window may be the one handling the press that closes it: it goes once this update is over.
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
        cx.notify();
    }

    /// The popped-out window does not outlive the call, nor its chat view the window.
    pub(super) fn call_popout_frame(&mut self, cx: &mut Context<Self>) {
        self.drop_popout_chat_unless_kept();
        // A menu of the window that closed goes with it.
        if self.vv.popout.is_none() {
            if self.message_menu_in_popout() {
                self.menu = None;
            }
            if std::mem::take(&mut self.context.in_popout) {
                self.context.open = None;
            }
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
        width: f32,
        height: f32,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (guild, channel) = self.call.as_ref().map(|call| (call.guild, call.channel))?;
        let chat = guild != 0 && self.vv.chat_open.contains(&channel);
        let (chat_room, chat_width) = super::voice_view::voice_chat_layout(width, chat);
        self.vv.popout_render = true;
        let call = self.call_view(guild, channel, (width - chat_room).max(1.), height, cx);
        self.vv.popout_render = false;
        let panel = if chat {
            self.popout_chat_body(guild, channel, chat_width, cx)
                .map(|(rows, composer)| {
                    self.voice_chat_shell(guild, channel, chat_width, rows, composer, false, cx)
                })
        } else {
            None
        };
        if panel.is_some() && active {
            self.read_side_view(super::thread_side::SideKind::Popout, cx);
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
            .children(panel);
        Some(
            div()
                .id("call-popout-body")
                .absolute()
                .inset_0()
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
    /// The popped-out call window, for the harness's `popout click` and `popout shot`.
    pub(crate) fn call_popout_window(&self) -> Option<gpui::AnyWindowHandle> {
        self.vv.popout.map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::{Origin, menu_drawn_here, should_confirm_popout_close};

    #[test]
    fn an_overlay_is_drawn_by_the_window_it_was_opened_in() {
        let mut picker = Origin::default();
        // Opened while the popped-out window is the active one: drawn there, even once the main window is active.
        picker.note(Some(1), true, true);
        assert!(picker.in_popout());
        picker.note(Some(1), false, true);
        assert!(picker.in_popout());
        // Closed, then opened from the main window.
        picker.note(None, false, true);
        assert!(!picker.in_popout());
        picker.note(Some(2), false, true);
        assert!(!picker.in_popout());
        // Another one (a second profile) opened from the popped-out window takes it there.
        picker.note(Some(3), true, true);
        assert!(picker.in_popout());
        // The window closing hands it to the main window.
        picker.note(Some(3), true, false);
        assert!(!picker.in_popout());
    }

    #[test]
    fn a_menu_opened_in_the_popped_out_window_is_drawn_there_only() {
        // Opened in the popped-out window: drawn by it, not by the main window.
        assert!(menu_drawn_here(true, true));
        assert!(!menu_drawn_here(true, false));
        // Opened in the main window: the other way round.
        assert!(menu_drawn_here(false, false));
        assert!(!menu_drawn_here(false, true));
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
        root.update(cx, |root, cx| {
            root.vv.popout = Some(popout);
            root.popout_chat_body(CALL_GUILD, VOICE, 450., cx);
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
                root.input_in_popout(cx),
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
        root.update(cx, |root, cx| {
            assert!(root.stores.fetch_messages(&spec));
            let page = (100..130).rev().map(payload).collect();
            root.stores
                .messages_loaded(&spec, &serde_json::Value::Array(page));
            root.stores.dispatch("MESSAGE_CREATE", &payload(incoming));
            assert!(root.stores.window(VOICE).has_more_after);
            assert_eq!(root.stores.messages[&VOICE].last().unwrap().id, 129);
            assert_eq!(root.ack_target_id(VOICE), incoming);
            root.popout_chat_body(CALL_GUILD, VOICE, 450., cx);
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
        root.update(cx, |root, cx| {
            root.read_side_view(SideKind::Popout, cx);
            assert!(root.has_unread_or_mentions(VOICE));
            root.popout_chat_body(CALL_GUILD, VOICE, 450., cx);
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
