//! SidebarChat UI hooks (`Equicord/src/equicordplugins/sidebarChat`): a channel, a thread, a DM or a group in a panel
//! beside the chat, and in windows of its own, opened from the context menus. Each is an independent view of its
//! channel ([`SideView`]) with the rows and the message box of the main window's chat.
//!
//! As in the original the panel is away while a thread, the New Thread form, a forum post or Mod View has the place
//! beside the chat (`channelSidebar || guildSidebar`), and it keeps what is written in it meanwhile.

use super::super::tooltip::{Side, Tip};
use super::super::{Root, channel_icon, color, icon, member_avatars, menu_slider, motion};
use crate::plugins::sidebar_chat::{
    close_sidebar, current_channel, current_width, floats, has_previous, open_channel,
    open_previous, persisted_popouts, set_popout_channel, set_width, shown_width,
};
use crate::ui::call_popout::press_listener;
use crate::ui::thread_side::{HANDLE, SideKind, SidePanel, SideView, side_header, side_tool};
use dc_state::{Channel, ChannelKind, Id};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, EntityId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, TitlebarOptions,
    WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, px, size,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

pub(crate) const ID: &str = "SidebarChat";

/// A channel's window: its number ([`SideKind::Window`]) and its handle.
type Popouts = HashMap<Id, (u8, WindowHandle<SidebarPopout>)>;

thread_local! {
    static POPOUT_WINDOWS: RefCell<Popouts> = RefCell::new(HashMap::new());
    static RUNTIME_OPEN: RefCell<Option<(Option<Id>, Id)>> = const { RefCell::new(None) };
    /// The windows of the last run still to open, once their channels are known (`pendingRestoreIds`), and the
    /// session's view they were read for; `None` before they were read.
    static TO_RESTORE: RefCell<Option<(EntityId, Vec<Id>)>> = const { RefCell::new(None) };
}

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(|s| s.is_on(ID))
}

fn flag(key: &str) -> bool {
    on() && crate::plugins::with(|s| s.value(ID, key) == Value::Bool(true))
}

pub(in crate::ui) fn persist_sidebar() -> bool {
    flag("persistSidebar")
}

pub(in crate::ui) fn persist_popout_windows() -> bool {
    flag("persistPopoutWindows")
}

pub(in crate::ui) fn popout_always_on_top() -> bool {
    flag("popoutAlwaysOnTop")
}

pub(in crate::ui) fn active_sidebar_channel() -> Option<(Option<Id>, Id)> {
    if !on() {
        return None;
    }
    RUNTIME_OPEN.with(|slot| {
        if let Some(open) = *slot.borrow() {
            return Some(open);
        }
        if persist_sidebar()
            && let Some((g, ch)) = current_channel(true)
        {
            *slot.borrow_mut() = Some((g, ch));
            return Some((g, ch));
        }
        None
    })
}

pub(in crate::ui) fn has_popout_open(channel_id: Id) -> bool {
    POPOUT_WINDOWS.with(|m| m.borrow().contains_key(&channel_id))
}

/// The number of the window `id`, when it is one of these.
pub(in crate::ui) fn window_number(id: gpui::WindowId) -> Option<u8> {
    POPOUT_WINDOWS.with_borrow(|windows| {
        windows
            .values()
            .find(|(_, handle)| gpui::AnyWindowHandle::from(*handle).window_id() == id)
            .map(|(number, _)| *number)
    })
}

/// One of the windows, for the harness.
#[cfg(feature = "capture")]
pub(in crate::ui) fn any_window() -> Option<gpui::AnyWindowHandle> {
    POPOUT_WINDOWS
        .with_borrow(|windows| windows.values().next().map(|(_, handle)| (*handle).into()))
}

fn forget_popout(channel: Id) {
    set_popout_channel(channel, false, persist_sidebar(), persist_popout_windows());
}

pub(in crate::ui) struct SidebarPopout {
    root: WeakEntity<Root>,
    channel_id: Id,
    kind: SideKind,
    /// The document of the window, as the popped-out call's (`call_popout::Popout`).
    focus: gpui::FocusHandle,
    /// The window's title, a channel's or a person's name, is away while the app is locked.
    title_hidden: bool,
}

impl Render for SidebarPopout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(entity) = self.root.upgrade() else {
            return div().into_any_element();
        };
        let locked = super::passcode_lock::locked();
        if self.title_hidden != locked {
            self.title_hidden = locked;
            if locked {
                window.set_window_title("gravecord");
            } else {
                window.set_window_title(&entity.read(cx).channel_label(self.channel_id));
            }
        }
        if locked {
            return super::passcode_lock::cover();
        }
        let kind = self.kind;
        let id = window.window_handle().window_id();
        let area = window.viewport_size();
        let (width, height) = (f32::from(area.width), f32::from(area.height));
        // The reads of this window's animations belong to its own view (`call_popout::Popout`).
        let view = cx.entity_id();
        super::super::image_cache::start(cx);
        let (body, menus, tips, focus) = entity.update(cx, |root, cx| {
            root.note_popout_layers(cx);
            root.composer_voids_frame(cx);
            root.upload_area_frame(cx);
            motion::begin_view(view);
            let body = root.chat_window_body(kind, width, window, cx);
            let focus = root.window_focus(kind, cx);
            let menus = root.window_menus(kind, window, width, height, cx);
            root.flush_image_demands(cx);
            let tips = root.tip_layer_in(id, false);
            motion::leave_view();
            (body, menus, tips, focus)
        });
        focus.apply(&self.focus, window, cx);
        let keys = self.root.clone();
        let dropped = self.root.clone();
        div()
            .id("chat-window")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(color("--background-base-lower"))
            .child(press_listener(self.root.clone()))
            .child(menu_slider::drag_listener(self.root.clone()))
            // Its rows take MessageClickActions' clicks as the main window's do.
            .when(!crate::plugins::bypassed(), |root| {
                super::follow_message_clicks(root, true)
            })
            .on_drag_move(super::super::upload_area::wake_pointer_for_files)
            .on_drop(move |paths: &gpui::ExternalPaths, window, cx| {
                let shift = window.modifiers().shift;
                let _ = dropped.update(cx, |root, cx| {
                    root.drop_files_on_view(kind, paths, shift, cx);
                });
            })
            .capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                let handled = keys
                    .update(cx, |root, cx| root.window_key(kind, event, window, cx))
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" {
                    let _ = keys.update(cx, |root, cx| root.window_escape(kind, window, cx));
                }
            })
            .children(body)
            .children(menus)
            .children(tips)
            .child(motion::region_driver())
            .into_any_element()
    }
}

impl Root {
    fn channel_label(&self, channel_id: Id) -> String {
        for g in &self.stores.guilds {
            if let Some(ch) = g.channels.iter().find(|c| c.id == channel_id) {
                return format!("#{}", self.clean_channel_display_name(ch));
            }
            if let Some(th) = g.threads.iter().find(|t| t.id == channel_id) {
                return format!("#{}", th.name);
            }
        }
        if let Some(dm) = self
            .stores
            .private_channels
            .iter()
            .find(|dm| dm.id == channel_id)
        {
            if let Some(recipient) = self.stores.dm_recipient(dm) {
                return format!("@{}", recipient.display_name());
            }
            if let Some(name) = dm.name.as_deref().filter(|s| !s.is_empty()) {
                return name.to_owned();
            }
        }
        dc_intl::msg!("plugin.scheduled-messages.channel", channel_id = channel_id)
    }

    /// Whether the plugin is on and `channel` can be open in one of its chats: it is known, can be seen and has
    /// messages of its own. A forum has none.
    pub(in crate::ui) fn sidebar_chat_takes(&self, channel: Id) -> bool {
        if !on() {
            return false;
        }
        let Some(guild) = self.stores.guild_of_channel(channel) else {
            return self
                .stores
                .private_channels
                .iter()
                .any(|known| known.id == channel);
        };
        // A category (`isCategory`) and a directory (`isDirectory`).
        let place = guild.channels.iter().find(|known| known.id == channel);
        !place.is_some_and(|known| {
            known.is_forum() || matches!(known.kind, ChannelKind::Category | ChannelKind::Other(14))
        }) && self.can_select_guild_channel(guild, channel)
    }

    pub(in crate::ui) fn sidebar_chat_open(
        &mut self,
        guild_id: Option<Id>,
        channel_id: Id,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_sidebar_dm();
        if !self.sidebar_chat_takes(channel_id) {
            return;
        }
        RUNTIME_OPEN.with(|slot| *slot.borrow_mut() = Some((guild_id, channel_id)));
        open_channel(
            guild_id,
            channel_id,
            persist_sidebar(),
            persist_popout_windows(),
        );
        self.sync_sidebar_view(cx);
        cx.notify();
    }

    pub(in crate::ui) fn sidebar_chat_open_user(
        &mut self,
        user_id: Id,
        as_popout: bool,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_sidebar_dm();
        if let Some(channel) = self.dm_channel_for_user(user_id) {
            self.open_sidebar_dm(channel, as_popout, cx);
        } else {
            self.request_sidebar_dm(user_id, as_popout);
        }
    }

    pub(in crate::ui) fn open_sidebar_dm(
        &mut self,
        channel: Id,
        as_popout: bool,
        cx: &mut Context<Self>,
    ) {
        if as_popout {
            self.sidebar_chat_toggle_popout(channel, cx);
        } else {
            self.sidebar_chat_open(None, channel, cx);
        }
    }

    pub(in crate::ui) fn sidebar_chat_open_previous(&mut self, cx: &mut Context<Self>) {
        if !on() {
            return;
        }
        if let Some((guild_id, channel_id)) =
            open_previous(persist_sidebar(), persist_popout_windows())
        {
            RUNTIME_OPEN.with(|slot| *slot.borrow_mut() = Some((guild_id, channel_id)));
            self.sync_sidebar_view(cx);
            cx.notify();
        }
    }

    pub(in crate::ui) fn sidebar_chat_close(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_sidebar_dm();
        RUNTIME_OPEN.with(|slot| *slot.borrow_mut() = None);
        close_sidebar(persist_sidebar(), persist_popout_windows());
        self.drop_chat_with_edit(SideKind::Sidebar);
        cx.notify();
    }

    pub(in crate::ui) fn sidebar_chat_swap_with_main(&mut self, cx: &mut Context<Self>) {
        let Some((_, beside)) = active_sidebar_channel() else {
            return;
        };
        let main = self.channel;
        // Each chat leaves its channel first, so that what is written in one is in the other afterwards.
        self.drop_chat_with_edit(SideKind::Sidebar);
        match self.guild_of_channel(beside) {
            Some(guild) => self.select(guild, Some(beside)),
            None => self.select_home(Some(beside)),
        }
        match main.filter(|main| self.sidebar_chat_takes(*main)) {
            Some(main) => self.sidebar_chat_open(self.guild_of_channel(main), main, cx),
            None => self.sidebar_chat_close(cx),
        }
    }

    pub(in crate::ui) fn sidebar_chat_toggle_popout(
        &mut self,
        channel_id: Id,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_sidebar_dm();
        if has_popout_open(channel_id) {
            forget_popout(channel_id);
            self.close_popout_window(channel_id, cx);
        } else if self.sidebar_chat_takes(channel_id) {
            self.open_popout_window(channel_id, cx);
        }
    }

    /// Closes the window of `channel` and drops its chat.
    fn close_popout_window(&mut self, channel: Id, cx: &mut Context<Self>) {
        let Some((number, handle)) =
            POPOUT_WINDOWS.with_borrow_mut(|windows| windows.remove(&channel))
        else {
            return;
        };
        self.drop_tips_of(gpui::AnyWindowHandle::from(handle).window_id());
        self.drop_chat_window(number);
        // The window may be the one handling the press that closes it: it goes once this update is over.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
        cx.notify();
    }

    /// The window `number` closed: its chat goes, with the menu that was open in it.
    fn drop_chat_window(&mut self, number: u8) {
        self.drop_menus_of(SideKind::Window(number));
        self.drop_chat_with_edit(SideKind::Window(number));
    }

    fn open_popout_window(&mut self, channel_id: Id, cx: &mut Context<Self>) {
        let taken = |number: u8| self.side_view(SideKind::Window(number)).is_some();
        let Some(number) = (0..u8::MAX).find(|number| !taken(*number)) else {
            return;
        };
        let kind = SideKind::Window(number);
        let (width, height) = (854., 480.);
        self.place_chat(kind, channel_id, width, cx);
        let title = self.channel_label(channel_id);
        let on_top = popout_always_on_top();
        set_popout_channel(
            channel_id,
            true,
            persist_sidebar(),
            persist_popout_windows(),
        );
        let root = cx.entity().downgrade();
        cx.defer(move |cx| {
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let view = root.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(280.), px(240.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some(title.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    if crate::ui::theme() != dc_tokens::Theme::Light {
                        crate::ui::settings::dark_title_bar(window);
                    }
                    crate::notifications::observe_window(window);
                    if on_top {
                        crate::autostart::set_topmost(window, true);
                    }
                    let closed = view.clone();
                    window.on_window_should_close(cx, move |window, cx| {
                        let id = window.window_handle().window_id();
                        POPOUT_WINDOWS.with_borrow_mut(|windows| windows.remove(&channel_id));
                        forget_popout(channel_id);
                        let _ = closed.update(cx, |root, cx| {
                            root.drop_tips_of(id);
                            root.drop_chat_window(number);
                            cx.notify();
                        });
                        true
                    });
                    cx.new(|cx| {
                        if let Some(entity) = view.upgrade() {
                            cx.observe(&entity, |_, _, cx| cx.notify()).detach();
                        }
                        let focus = cx.focus_handle();
                        window.focus(&focus, cx);
                        SidebarPopout {
                            root: view,
                            channel_id,
                            kind,
                            focus,
                            title_hidden: false,
                        }
                    })
                },
            );
            match opened {
                Ok(handle) => POPOUT_WINDOWS.with_borrow_mut(|windows| {
                    windows.insert(channel_id, (number, handle));
                }),
                Err(error) => {
                    tracing::warn!(%error, "the chat's window did not open");
                    let _ = root.update(cx, |root, _| root.drop_chat_window(number));
                }
            }
        });
        cx.notify();
    }

    /// A chat of the plugin on `channel`, with the page it needs asked for and at its first unread message.
    fn place_chat(&mut self, kind: SideKind, channel: Id, width: f32, cx: &mut Context<Self>) {
        let mut view = self.new_side_view(kind, channel, width, cx);
        match self.unread_from.filter(|_| self.channel == Some(channel)) {
            // The main window's chat has the channel open: the same line, and the newest messages.
            Some((_, line)) => view.unread_from = Some(line),
            None if self.channel == Some(channel) => {}
            None => self.start_at_unread(&mut view),
        }
        self.place_side_view(view);
        self.note_shown_twice(channel);
    }

    /// Each frame of the main window: the panel's chat and the windows are what the plugin's state says.
    pub(in crate::ui) fn sidebar_chat_sync(&mut self, cx: &mut Context<Self>) {
        if !on() {
            self.sidebar_chat_stop(cx);
            return;
        }
        self.restore_popout_windows(cx);
        self.sync_sidebar_view(cx);
        self.sidebar_beside = self.sidebar_chat.is_some() && self.page_takes_sidebar();
        let width = shown_width(current_width(), self.viewport.0);
        if let Some(view) = self.sidebar_chat.as_mut()
            && view.resizing.is_none()
        {
            view.width = width;
        }
    }

    /// `stop()`: the panel and the windows go, and open again with the plugin.
    fn sidebar_chat_stop(&mut self, cx: &mut Context<Self>) {
        TO_RESTORE.with_borrow_mut(|pending| *pending = None);
        self.sidebar_beside = false;
        if self.sidebar_chat.is_some() {
            self.drop_chat_with_edit(SideKind::Sidebar);
        }
        let open: Vec<Id> = POPOUT_WINDOWS.with_borrow(|windows| windows.keys().copied().collect());
        for channel in open {
            self.close_popout_window(channel, cx);
        }
    }

    /// The account's session ended, and with it this view: the windows close, to open again with the account.
    pub(in crate::ui) fn sidebar_chat_session_ended(&mut self, cx: &mut Context<Self>) {
        self.sidebar_chat_stop(cx);
        RUNTIME_OPEN.with_borrow_mut(|open| *open = None);
        TO_RESTORE.with_borrow_mut(|pending| *pending = Some((cx.entity_id(), Vec::new())));
    }

    /// Opens the windows of the last run whose channels are known by now (`restorePersistedPopouts`).
    fn restore_popout_windows(&mut self, cx: &mut Context<Self>) {
        let here = cx.entity_id();
        let pending = TO_RESTORE.with_borrow_mut(|pending| {
            let left = pending
                .take_if(|(root, _)| *root == here)
                .map(|(_, left)| left);
            *pending = Some((here, Vec::new()));
            left.unwrap_or_else(|| {
                if persist_popout_windows() {
                    persisted_popouts()
                } else {
                    Vec::new()
                }
            })
        });
        if pending.is_empty() {
            return;
        }
        let (known, unknown): (Vec<Id>, Vec<Id>) = pending
            .into_iter()
            .partition(|channel| self.sidebar_chat_takes(*channel));
        TO_RESTORE.with_borrow_mut(|pending| *pending = Some((here, unknown)));
        for channel in known {
            if !has_popout_open(channel) {
                self.open_popout_window(channel, cx);
            }
        }
    }

    /// The panel's chat is on the channel that is open there; without one it is dropped, and nothing is loaded.
    fn sync_sidebar_view(&mut self, cx: &mut Context<Self>) {
        let open = active_sidebar_channel()
            .map(|(_, channel)| channel)
            .filter(|channel| self.sidebar_chat_takes(*channel));
        if self.sidebar_chat.as_ref().map(|view| view.channel) == open {
            return;
        }
        self.drop_chat_with_edit(SideKind::Sidebar);
        if let Some(channel) = open {
            let width = shown_width(current_width(), self.viewport.0);
            self.place_chat(SideKind::Sidebar, channel, width, cx);
        }
    }

    /// Whether the open page is a chat with nothing beside it that has the panel's place.
    fn page_takes_sidebar(&self) -> bool {
        self.channel.is_some()
            && self.thread_side.is_none()
            && self.new_thread.is_none()
            && !self.mod_view_here()
            && self.forum_post_layout(self.viewport.0).is_none()
            && !self.voice_view_open()
            && !self.stage_view_open()
            && !self.guild_guide_open
            && !self.guild_space_open
            && !self.channel_browser_open
            && !self.message_requests_active()
            && !self.current_channel().is_some_and(Channel::is_forum)
    }

    /// Whether the panel is on the page.
    pub(in crate::ui) fn sidebar_chat_shown(&self) -> bool {
        self.sidebar_beside && self.sidebar_chat.is_some()
    }

    /// Whether the panel is beside the chat, not over it.
    pub(in crate::ui) fn sidebar_chat_docked(&self) -> bool {
        self.sidebar_chat_shown() && !floats(self.viewport.0)
    }

    /// What the panel takes from the page: its width, the handle before it and the border that ends the chat.
    pub(in crate::ui) fn sidebar_chat_room(&self) -> f32 {
        match &self.sidebar_chat {
            Some(view) if self.sidebar_chat_docked() => view.width + HANDLE + 1.,
            _ => 0.,
        }
    }

    /// The channels open in the panel and in the windows.
    pub(in crate::ui) fn sidebar_chat_channels(&self) -> Vec<Id> {
        self.side_views()
            .filter(|view| matches!(view.kind, SideKind::Sidebar | SideKind::Window(_)))
            .map(|view| view.channel)
            .collect()
    }

    /// Channels that were deleted leave the panel, which has none then, and their windows close.
    pub(in crate::ui) fn sidebar_chats_lost(
        &mut self,
        gone: impl Fn(Id) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .sidebar_chat
            .as_ref()
            .is_some_and(|view| gone(view.channel))
        {
            self.drop_chat_with_edit(SideKind::Sidebar);
        }
        let open: Vec<Id> = POPOUT_WINDOWS.with_borrow(|windows| {
            windows
                .keys()
                .copied()
                .filter(|channel| gone(*channel))
                .collect()
        });
        for channel in open {
            forget_popout(channel);
            self.close_popout_window(channel, cx);
        }
    }

    /// The windows of channels the account can no longer see close.
    pub(in crate::ui) fn sidebar_chat_windows_seen(&mut self, cx: &mut Context<Self>) {
        let hidden: Vec<Id> = self
            .chat_windows
            .iter()
            .map(|view| view.channel)
            .filter(|channel| {
                self.stores
                    .guild_of_channel(*channel)
                    .is_some_and(|guild| !self.can_select_guild_channel(guild, *channel))
            })
            .collect();
        if !hidden.is_empty() {
            self.sidebar_chats_lost(|channel| hidden.contains(&channel), cx);
        }
    }

    pub(in crate::ui) fn sidebar_chat_resize_move(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let window = self.viewport.0;
        let Some(view) = self.sidebar_chat.as_mut() else {
            return;
        };
        let Some((start_x, start_width)) = view.resizing else {
            return;
        };
        if !event.dragging() {
            self.sidebar_chat_resize_end(cx);
            return;
        }
        let next = shown_width(start_width + start_x - f32::from(event.position.x), window);
        if (next - view.width).abs() > 0.25 {
            view.width = next;
            cx.notify();
        }
    }

    pub(in crate::ui) fn sidebar_chat_resize_end(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.sidebar_chat.as_mut()
            && view.resizing.take().is_some()
        {
            set_width(view.width, persist_sidebar(), persist_popout_windows());
            cx.notify();
        }
    }

    /// The icon and the name of the channel, as the channel's own header has them; the view stands in.
    fn chat_title(&self, header: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let dm = self.current_dm();
        let person = dm
            .filter(|dm| !self.stores.is_system_dm(dm))
            .and_then(|dm| self.stores.dm_recipient(dm))
            .cloned();
        let lead = if let Some(person) = person {
            let presence = self.stores.status(person.id).to_owned();
            self.status_avatar(
                &person,
                &presence,
                member_avatars::Size::Small20,
                self.view_key("dm-header"),
                cx,
            )
            .into_any_element()
        } else if let Some(group) = dm.filter(|dm| dm.kind == 3) {
            // `group_header_name`: a stack of two is 24px in the same 20px.
            let art = if group.icon.is_none() && group.recipients.len() >= 2 {
                24.
            } else {
                20.
            };
            div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(self.group_art(group, art, None))
                .into_any_element()
        } else if self.current_thread().is_some() {
            icon("threads_title", 20., "--channels-default").into_any_element()
        } else {
            let name = self.current_channel().map_or("header_hash", |channel| {
                let rules = self
                    .current_guild()
                    .and_then(|guild| guild.rules_channel_id)
                    == Some(channel.id);
                channel_icon::name(&channel_icon::Facts {
                    locked: false,
                    ..self.channel_icon_facts(channel, rules)
                })
            });
            icon(name, 20., "--channels-default").into_any_element()
        };
        header.child(div().flex_none().child(lead)).child(
            div()
                .ml(px(9.))
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(16.))
                .line_height(px(24.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .child(crate::emoji_font::text(self.channel_title())),
        )
    }

    /// The panel: the channel's header with the plugin's buttons, and the chat.
    pub(in crate::ui) fn sidebar_chat_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const KIND: SideKind = SideKind::Sidebar;
        if !self.sidebar_chat_shown() {
            return None;
        }
        let (rows, composer) = self.side_view_body(KIND, window, cx)?;
        let drop_area = self.side_drop_area(KIND, window, cx);
        let view: &mut SideView = self.sidebar_chat.as_mut()?;
        view.drawn = true;
        let (channel, width, dragging) = (view.channel, view.width, view.resizing.is_some());
        let header = side_header(self.title_clearance(8., 0.));
        let header = self.in_view(Some(KIND), |this| this.chat_title(header, cx))?;
        let popped_out = has_popout_open(channel);
        let float = floats(self.viewport.0);
        let button = |this: &Self,
                      id: &'static str,
                      glyph: &'static str,
                      name: &'static str,
                      selected: bool,
                      run: fn(&mut Self, Id, &mut Context<Self>),
                      cx: &mut Context<Self>| {
            this.with_tip(
                id,
                Tip::text(name, Side::Bottom),
                side_tool(id, glyph, selected),
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tip = None;
                run(this, channel, cx);
            }))
        };
        let header = header.child(
            div()
                .flex_none()
                .pl(px(8.))
                .flex()
                .gap(px(8.))
                .child(button(
                    self,
                    "sidebar-chat-swap",
                    "plugin_switch_channels",
                    dc_intl::tr("Switch channels"),
                    false,
                    |this, _, cx| this.sidebar_chat_swap_with_main(cx),
                    cx,
                ))
                .child(button(
                    self,
                    "sidebar-chat-popout",
                    if popped_out {
                        "modal_close"
                    } else {
                        "voice_view_popout"
                    },
                    popout_label(popped_out),
                    popped_out,
                    |this, channel, cx| this.sidebar_chat_toggle_popout(channel, cx),
                    cx,
                ))
                .child(button(
                    self,
                    "sidebar-chat-close",
                    "modal_close",
                    dc_intl::tr("Close Sidebar Chat"),
                    false,
                    |this, _, cx| this.sidebar_chat_close(cx),
                    cx,
                )),
        );
        Some(self.side_panel(
            SidePanel {
                kind: KIND,
                width,
                float,
                resizing: (!float).then_some(dragging),
                header,
                rows,
                composer,
                drop_area,
            },
            cx,
        ))
    }

    /// What a window shows: the channel's header and the chat, read while the window is in use.
    fn chat_window_body(
        &mut self,
        kind: SideKind,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.side_view_mut(kind)?.width = width;
        let (rows, composer) = self.side_view_body(kind, window, cx)?;
        let drop_area = self.side_drop_area(kind, window, cx);
        let header = self.in_view(Some(kind), |this| this.chat_title(side_header(8.), cx))?;
        if window.is_window_active() {
            self.read_side_view(kind, cx);
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .child(header)
                .child(div().flex_1().min_h(px(0.)).child(rows))
                .child(composer)
                .children(drop_area)
                .into_any_element(),
        )
    }

    /// The button in the header of the main window's chat: it closes the panel, or opens the chat that was there last,
    /// or the open channel.
    pub(in crate::ui) fn sidebar_chat_header_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() {
            return None;
        }
        let open = active_sidebar_channel().is_some();
        let previous = !open && has_previous();
        let (channel, guild) = (self.channel, self.guild);
        let label = if open {
            dc_intl::tr("Close Sidebar Chat")
        } else if previous {
            dc_intl::tr("Open Previous Chat")
        } else {
            dc_intl::tr("Open Sidebar Chat")
        };
        let glyph = if open {
            "modal_close"
        } else {
            "voice_view_popout"
        };
        let button = self.with_tip(
            "header-sidebar-chat",
            Tip::text(label, Side::Bottom),
            side_tool("header-sidebar-chat", glyph, open),
            cx,
        );
        Some(
            self.header_stop(button, "sidebar-chat", cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tip = None;
                    if open {
                        this.sidebar_chat_close(cx);
                    } else if previous {
                        this.sidebar_chat_open_previous(cx);
                    } else if let Some(channel) = channel {
                        this.sidebar_chat_open(guild, channel, cx);
                    }
                }))
                .into_any_element(),
        )
    }
}

/// `getPopoutMenuLabel`, for the panel's button and the context menus.
pub(in crate::ui) fn popout_label(open: bool) -> &'static str {
    if open {
        dc_intl::tr("Close popout chat")
    } else {
        dc_intl::tr("Popout chat")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_keeps_sidebar_chat_closed_and_defaults_inactive() {
        assert!(!persist_sidebar());
        assert!(!persist_popout_windows());
        assert!(!popout_always_on_top());
        assert_eq!(active_sidebar_channel(), None);
    }
}
