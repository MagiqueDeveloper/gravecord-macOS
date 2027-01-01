//! A thread opened beside its channel (`SIDEBAR_VIEW_CHANNEL` with `sidebarType: VIEW_CHANNEL`, module 138298
//! `openThreadAsSidebar`): the channel keeps the chat column and the thread gets the side panel
//! (`chatLayerWrapper_FrbQJp` / `container_FrbQJp`, 480px at 1280x720 in `design/dom/channel/thread-view`).
//!
//! The panel is a [`SideView`], an independent view of a channel: it draws the thread's own message rows and composer
//! with the code of the chat, whose place the view takes meanwhile (`chat_view.rs`), so both look and behave as they do
//! in the chat. A reply or an edit started on one of its messages goes to the thread (`Root::begin_reply`,
//! `Root::begin_edit`, `menu_channel`).

use super::chat_view::{RowCache, Writing};
use super::settings::client_theme;
use super::{ListAlignment, ListState, Root, Row, color, icon, jump, message_box_style};
use crate::editor::Editor;
use dc_state::Id;
use gpui::{AnyElement, Context, Entity, FontWeight, IntoElement, list, prelude::*, px};

/// The "Replying to {userHook}" line (`8E4GxS`) as the one run of text the official bar cuts at its end (`text_rE8-46`:
/// `white-space: nowrap; text-overflow: ellipsis`), and where its hook run (the name) sits in it, wherever the
/// language puts the name.
pub(super) fn reply_line(name: &str) -> (String, Vec<std::ops::Range<usize>>) {
    reply_line_from(dc_intl::format_runs("8E4GxS", &[("userHook", name.into())]))
}

fn reply_line_from(runs: Vec<(String, Option<Box<str>>)>) -> (String, Vec<std::ops::Range<usize>>) {
    let mut text = String::new();
    let mut hooks = Vec::new();
    for (run, tag) in runs {
        let start = text.len();
        text.push_str(&run);
        if tag.is_some() {
            hooks.push(start..text.len());
        }
    }
    (text, hooks)
}

/// The reply bar's label: one text element, so the ellipsis lands at the end of the whole line. `font` is the family
/// and weight of the name's own style (`displayNameStylesFont`).
pub(super) fn reply_label(
    name: &str,
    name_color: Option<gpui::Hsla>,
    font: Option<(gpui::SharedString, f32)>,
) -> gpui::StyledText {
    let (text, hooks) = reply_line(name);
    let weight = font.as_ref().map_or(600., |(_, weight)| *weight);
    let families: Vec<_> = font
        .iter()
        .flat_map(|(family, _)| hooks.iter().map(|range| (range.clone(), family.clone())))
        .collect();
    gpui::StyledText::new(text)
        .with_highlights(hooks.into_iter().map(|range| {
            (
                range,
                gpui::HighlightStyle {
                    font_weight: Some(FontWeight(weight)),
                    color: name_color,
                    ..Default::default()
                },
            )
        }))
        .with_font_family_overrides(families)
}

/// `.stackedBars_2x8-Qn`: the reply bar's background and the 1px line under it. Under a colour theme the background is
/// the window's gradient under the `lowest` layer (dark) or the `lower` one (light), darker than the text area.
pub(super) fn reply_bar_fill(bar: gpui::Div) -> gpui::Div {
    let bar = bar.border_b_1().border_color(color("--border-subtle"));
    match super::settings::client_theme::stacked_bar_cover(8.) {
        Some(cover) => bar.child(cover),
        None => bar.bg(color("--background-surface-higher")),
    }
}

/// The panel's width at its default size (`design/dom/channel/thread-view`: 480 of the 905px page).
pub(super) const WIDTH: f32 = 480.;
/// The narrowest the resize handle takes the panel.
const MIN_WIDTH: f32 = 400.;
/// The chat column keeps at least this much before the panel floats over it instead (the same capture leaves 417).
pub(super) const CHAT_MIN: f32 = 400.;
/// `--chat-resize-handle-width`: the gap between the chat column and the panel.
pub(super) const HANDLE: f32 = 8.;

/// What a view's rows were last built from: its channel's oldest and newest message, how many there were, and how
/// many rows they made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Built {
    pub(super) first: Id,
    pub(super) last: Id,
    pub(super) messages: usize,
    pub(super) rows: usize,
    /// Whether placeholders stand above the first message and below the last one.
    pub(super) more: (bool, bool),
    /// The messages are only what the gateway brought before the first page, so none of them has a row.
    pub(super) gateway_only: bool,
}

/// How a view's list takes rows built again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ListChange {
    /// Nothing changed.
    Keep,
    /// Messages came after the last ones: the last row and the new ones are laid out again, and the rows above keep
    /// their place, so a reader scrolled up stays where they were (and one at the end follows the new messages).
    Append { from: usize, count: usize },
    /// Anything else (a first build, older messages, a delete): the list starts again at its end.
    Reset(usize),
}

/// What `now` changes in a list built from `before`. `old_last_now` is the message now where `before`'s last one was
/// (by its index): new messages only append when it is still that one, so a delete above it while the list waited
/// (a hidden chat) starts the list again instead of keeping rows whose heights belong to other messages.
pub(super) fn list_change(
    before: Option<Built>,
    now: Built,
    old_last_now: Option<Id>,
) -> ListChange {
    match before {
        Some(before)
            if (before.first, before.last, before.messages, before.more, before.gateway_only)
                == (now.first, now.last, now.messages, now.more, now.gateway_only) =>
        {
            ListChange::Keep
        }
        Some(before)
            if before.first == now.first
                && before.more == now.more
                && before.gateway_only == now.gateway_only
                && old_last_now == Some(before.last)
                && before.rows > 0
                && now.messages > before.messages
                && now.rows >= before.rows =>
        {
            ListChange::Append {
                from: before.rows - 1,
                count: now.rows - before.rows + 1,
            }
        }
        _ => ListChange::Reset(now.rows),
    }
}

/// Which independent view of a channel a [`SideView`] is. Each kind has its own place on `Root` (`side_view`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum SideKind {
    /// A thread opened beside its channel (`Root::thread_side`).
    Thread,
    /// The voice channel's chat in the popped-out call window (`Root::popout_chat`).
    Popout,
    /// SidebarChat's panel beside the chat (`Root::sidebar_chat`).
    Sidebar,
    /// The chat of a window SidebarChat popped out, by the window's number (`Root::chat_windows`).
    Window(u8),
}

impl SideKind {
    /// The window of its own the view is drawn in, named by the view; `None` for the main window.
    pub(super) fn window(self) -> Option<Self> {
        match self {
            Self::Thread | Self::Sidebar => None,
            Self::Popout | Self::Window(_) => Some(self),
        }
    }

    /// The surface the text of the view's rows is selected on (`inline::on_surface`): the chats that can show the main
    /// chat's channel once more beside it have their own.
    fn surface(self) -> u8 {
        match self {
            Self::Thread | Self::Popout => 0,
            Self::Sidebar => crate::inline::SIDEBAR_SURFACE,
            Self::Window(_) => crate::inline::WINDOW_SURFACE,
        }
    }
}

/// An independent view of a channel next to the chat: its own message rows and list, drawn with the chat's row
/// renderer (`with_side_rows`), and its own composer with its own reply and files (`chat_view.rs`). The thread side
/// panel is one.
pub(super) struct SideView {
    pub(super) kind: SideKind,
    /// The channel the view shows and sends to.
    pub(super) channel: Id,
    pub(super) list: ListState,
    pub(super) rows: Vec<Row>,
    /// What the rows were last built from.
    pub(super) built_from: Option<Built>,
    /// The chat built its rows again since: what decides which rows there are may have changed for these too.
    stale: bool,
    /// What each row draws, by id, as last built (`row_ids`): the rows hold indices into the messages they were built
    /// from, which a delete shifts, so the place of a view scrolled up is found again by id.
    row_ids: Vec<Id>,
    /// The ack of a thread opened with unread messages: the first build that holds a message after it lands there
    /// (module 891522 `restoreScroll` with `hasUnreads`), and nothing is read before.
    land_after: Option<Id>,
    /// The ack the view's NEW line follows, as the chat's `unread_from`: a thread opened with unread messages has it
    /// until a local ack (module 218461 `eZ`), and reading the thread leaves it.
    pub(super) unread_from: Option<Id>,
    /// Whether the last frame drew the view: a thread panel kept while another page has the chat's place is not on
    /// screen, and nothing reads it there.
    pub(super) drawn: bool,
    pub(super) composer: Entity<Editor>,
    pub(super) width: f32,
    /// A drag of the resize handle: where it started and the width then.
    pub(super) resizing: Option<(f32, f32)>,
    /// What the view's composer holds besides its text: the reply and the files.
    pub(super) draft: SideDraft,
    /// The rest of what its composer holds.
    pub(super) writing: Writing,
    /// Whether its composer had the focus when its window was last drawn.
    pub(super) composer_focus: bool,
    /// Whether the composer had a reply, and how many files, on the last frame (`view_takes_focus`).
    pub(super) seen: (bool, usize),
    /// The measured heights of its rows.
    pub(super) cache: RowCache,
    /// The jump, the flash and the edge loading of its list.
    pub(super) jump: jump::JumpUi,
}

impl SideView {
    fn new(kind: SideKind, channel: Id, composer: Entity<Editor>, width: f32) -> Self {
        Self {
            kind,
            channel,
            list: ListState::new(0, ListAlignment::Bottom, px(1000.)),
            rows: Vec::new(),
            built_from: None,
            stale: false,
            row_ids: Vec::new(),
            land_after: None,
            unread_from: None,
            drawn: false,
            composer,
            width,
            resizing: None,
            draft: SideDraft::default(),
            writing: Writing::default(),
            composer_focus: false,
            seen: (false, 0),
            cache: RowCache::default(),
            jump: jump::JumpUi::default(),
        }
    }
}

/// What stands beside each channel (`sidebars` of ChannelSectionStore, module 799704): a thread or the form of a new
/// one belongs to the channel it was opened in.
#[derive(Default)]
pub(super) struct Beside {
    /// The channel the panel on screen was opened in.
    channel: Option<Id>,
    /// The thread open beside a channel.
    threads: std::collections::HashMap<Id, Id>,
    /// The forms of the channels that are not open, with what was typed in them.
    forms: std::collections::HashMap<Id, super::threads::NewThread>,
    /// The width the handle was last dragged to.
    width: Option<f32>,
}

/// A view composer's reply (`Replying to`), whether it mentions the author, and the files waiting to go.
pub(super) struct SideDraft {
    pub(super) replying: Option<dc_state::Message>,
    pub(super) reply_ping: bool,
    pub(super) pending_files: Vec<super::uploads::Pending>,
}

impl Default for SideDraft {
    fn default() -> Self {
        Self {
            replying: None,
            reply_ping: true,
            pending_files: Vec::new(),
        }
    }
}

/// Whether the popped-out call window's chat view, open on `view`, is kept: while the window is open on a server
/// call (`call`: its server and channel, 0 for a DM call) in that channel. A hidden chat (Show Chat off) keeps it,
/// with its scroll and draft; the window closing, the call ending or another channel's call drops it.
pub(super) fn keeps_popout_chat(view: Id, popped_out: bool, call: Option<(Id, Id)>) -> bool {
    popped_out && call.is_some_and(|(guild, channel)| guild != 0 && channel == view)
}

/// Whether a panel `width` wide sits beside the chat (`false`) or floats over it (`floating_FrbQJp`) in a page
/// `page_width` wide.
pub(super) fn floating(page_width: f32, width: f32) -> bool {
    page_width - width - HANDLE < CHAT_MIN
}

/// The channel an action on `message` (an edit, a menu command) goes to: the channel of the first open view whose
/// messages (`views`: each view's channel and the ids it lists) hold it, else the open chat.
pub(super) fn action_channel<I: IntoIterator<Item = Id>>(
    chat: Option<Id>,
    views: impl IntoIterator<Item = (Id, I)>,
    message: Id,
) -> Option<Id> {
    views
        .into_iter()
        .find_map(|(channel, ids)| ids.into_iter().any(|id| id == message).then_some(channel))
        .or(chat)
}

/// The open view (`views`: each one's kind and channel) a reply to a message of `message_channel` is written in, if
/// any; otherwise the chat's composer takes it. A view claims the replies started in the window it is drawn in
/// (`window`, as [`SideKind::window`] names it). The channel alone can't tell them apart, as the main window's chat can
/// show the channel of another window too.
pub(super) fn reply_view(
    views: impl IntoIterator<Item = (SideKind, Id)>,
    message_channel: Id,
    window: Option<SideKind>,
) -> Option<SideKind> {
    views.into_iter().find_map(|(kind, channel)| {
        (channel == message_channel && kind.window() == window).then_some(kind)
    })
}

/// The width a drag of the resize handle gives: the handle sits at the panel's start, so moving left widens it; never
/// under 400 or past what leaves the chat its 400.
pub(super) fn dragged_width(start_width: f32, start_x: f32, x: f32, page_width: f32) -> f32 {
    let max = (page_width - HANDLE - CHAT_MIN).max(MIN_WIDTH);
    (start_width + (start_x - x)).clamp(MIN_WIDTH, max)
}

/// Whether a view's list follows its bottom: a bottom-aligned list with no anchor sits past its last row, and a
/// scrolled one is at its end (the side view's `isAtBottom`, as `Root::is_at_bottom` for the chat).
pub(super) fn list_at_bottom(list: &ListState) -> bool {
    list.logical_scroll_top().item_ix >= list.item_count() || list.is_scrolled_to_end() == Some(true)
}

/// What each of `rows` draws, by id: its message, the first message of a fold, or 0.
fn row_ids(rows: &[Row], messages: &[dc_state::Message]) -> Vec<Id> {
    rows.iter()
        .map(|row| match row {
            Row::Message { index, .. } => messages.get(*index).map_or(0, |message| message.id),
            Row::Blocked { first, .. } => *first,
            _ => 0,
        })
        .collect()
}

/// Where a list scrolled up is: the first row at or below its top that draws a message (by `ids`), and how far into
/// that row the view starts. `None` at the bottom.
fn place(list: &ListState, ids: &[Id]) -> Option<(Id, f32)> {
    if list_at_bottom(list) {
        return None;
    }
    let top = list.logical_scroll_top();
    let (at, id) = ids
        .iter()
        .enumerate()
        .skip(top.item_ix)
        .find(|(_, id)| **id != 0)?;
    let offset = if at == top.item_ix {
        f32::from(top.offset_in_item)
    } else {
        0.
    };
    Some((*id, offset))
}

/// The scroll that puts `place` back at the top of rows drawing `ids`; the nearest newer message stands in for one
/// that went.
fn place_offset(ids: &[Id], (message, offset): (Id, f32)) -> Option<gpui::ListOffset> {
    let drawn: Vec<Id> = ids.iter().copied().filter(|id| *id != 0).collect();
    let target = super::jump::resolve_anchor_message(&drawn, message)?;
    let row = ids.iter().position(|id| *id == target)?;
    Some(gpui::ListOffset {
        item_ix: row,
        offset_in_item: px(if target == message { offset } else { 0. }),
    })
}

/// A panel beside the chat, for [`Root::side_panel`].
pub(super) struct SidePanel {
    pub(super) kind: SideKind,
    pub(super) width: f32,
    /// Over the end of the page instead of beside the chat.
    pub(super) float: bool,
    /// Whether its handle is being dragged; `None` for a panel without one.
    pub(super) resizing: Option<bool>,
    pub(super) header: gpui::Div,
    pub(super) rows: AnyElement,
    pub(super) composer: AnyElement,
    pub(super) drop_area: Option<AnyElement>,
}

/// The header of a panel beside the chat (`container_ybUK7Z`): 49px with the 16px start padding; the icon, 9px, the
/// name (`H2`, 16px / 24px medium); the toolbar's 8px padding and 8px gaps between its 32px buttons.
pub(super) fn side_header(clearance: f32) -> gpui::Div {
    gpui::div()
        .h(px(super::channel_header_height()))
        .flex_none()
        .pl(px(15.))
        .pr(px(clearance))
        .when(super::theme_layout().is_none(), |header| {
            header
                .border_b_1()
                .border_color(color("--background-mod-subtle"))
        })
        .flex()
        .items_center()
}

/// A button of that header; `selected` as the official `HeaderBar.Icon` has it.
pub(super) fn side_tool(
    id: &'static str,
    name: &'static str,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    let tint = if selected {
        "--interactive-text-active"
    } else {
        "--text-muted"
    };
    gpui::div()
        .id(id)
        .group(id)
        .relative()
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(icon(name, 20., tint).when(!selected, |icon| {
            icon.group_hover(id, |style| {
                style.text_color(color("--interactive-text-default"))
            })
        }))
}

impl Root {
    /// Module 596344 passes `isAtBottom(channelId)` into `receiveMessage`, and every scroller reports its own
    /// channel's dimensions: a channel shown only beside the chat takes the side view's position, so a view kept at
    /// its bottom cuts the oldest messages instead of the newest (module 755364 `truncateTop` / `truncateBottom`).
    pub(super) fn sync_side_scroll_state(&mut self, channel: Id) {
        self.note_shown_twice(channel);
        let mut shown = false;
        let mut at_bottom = false;
        if self.channel != Some(channel) {
            for side in self.side_views().filter(|side| side.channel == channel) {
                shown = true;
                at_bottom |= list_at_bottom(&side.list);
            }
        }
        let Some(window) = self.stores.windows.get_mut(&channel) else {
            return;
        };
        window.shown_beside_only = shown;
        if shown {
            window.at_bottom = at_bottom;
            if at_bottom {
                window.anchor_message_id = None;
            }
        }
    }

    /// Whether more than one chat shows `channel`, for the messages it keeps (`ChannelWindow::shown_twice`).
    pub(super) fn note_shown_twice(&mut self, channel: Id) {
        let beside = self
            .side_views()
            .filter(|side| side.channel == channel)
            .count();
        let chats = beside + usize::from(self.main_channel() == Some(channel));
        if let Some(window) = self.stores.windows.get_mut(&channel) {
            window.shown_twice = chats > 1;
        }
    }

    /// A send from a side view's composer: its window follows the bottom, as the chat's does for its own sends.
    /// Returns whether the views showing `channel` scroll to the sent message once its row is built.
    pub(super) fn side_send_follows(&mut self, channel: Id) -> bool {
        if self.channel == Some(channel) || !self.side_views().any(|side| side.channel == channel) {
            return false;
        }
        match self.stores.windows.get_mut(&channel) {
            Some(window) if window.has_more_after => false,
            Some(window) => {
                window.at_bottom = true;
                window.anchor_message_id = None;
                true
            }
            None => true,
        }
    }

    /// Module 891522 `componentDidUpdate`: a new last message in state SENDING scrolls the list to its bottom
    /// (`setScrollToBottom`), in every view that shows `channel`.
    pub(super) fn scroll_side_views_to_end(&mut self, channel: Id) {
        for kind in self.side_kinds() {
            if self.side_view(kind).is_some_and(|side| side.channel == channel) {
                self.refresh_side_view(kind);
                if let Some(side) = self.side_view(kind) {
                    side.list.scroll_to_end();
                }
            }
        }
    }
}

impl Root {
    /// The open view of `kind`, if any.
    pub(super) fn side_view(&self, kind: SideKind) -> Option<&SideView> {
        match kind {
            SideKind::Thread => self.thread_side.as_ref(),
            SideKind::Popout => self.popout_chat.as_ref(),
            SideKind::Sidebar => self.sidebar_chat.as_ref(),
            SideKind::Window(_) => self.chat_windows.iter().find(|side| side.kind == kind),
        }
    }

    pub(super) fn side_view_mut(&mut self, kind: SideKind) -> Option<&mut SideView> {
        match kind {
            SideKind::Thread => self.thread_side.as_mut(),
            SideKind::Popout => self.popout_chat.as_mut(),
            SideKind::Sidebar => self.sidebar_chat.as_mut(),
            SideKind::Window(_) => self.chat_windows.iter_mut().find(|side| side.kind == kind),
        }
    }

    /// Every open view.
    pub(super) fn side_views(&self) -> impl Iterator<Item = &SideView> {
        self.thread_side
            .iter()
            .chain(self.popout_chat.iter())
            .chain(self.sidebar_chat.iter())
            .chain(self.chat_windows.iter())
    }

    /// The kind of every open view.
    pub(super) fn side_kinds(&self) -> Vec<SideKind> {
        self.side_views().map(|side| side.kind).collect()
    }

    pub(super) fn side_views_mut(&mut self) -> impl Iterator<Item = &mut SideView> {
        self.thread_side
            .iter_mut()
            .chain(self.popout_chat.iter_mut())
            .chain(self.sidebar_chat.iter_mut())
            .chain(self.chat_windows.iter_mut())
    }

    /// A fresh view of `kind` on `channel`, its composer working as the chat's does (`wire_composer`).
    pub(super) fn new_side_view(
        &mut self,
        kind: SideKind,
        channel: Id,
        width: f32,
        cx: &mut Context<Self>,
    ) -> SideView {
        let composer = cx.new(|cx| {
            let mut editor = Editor::new(message_box_style(), cx);
            editor.set_spellcheck(true);
            editor.set_markdown_preview(true);
            editor.set_ellipsis_placeholder(true);
            editor.set_undoable_send(true);
            editor
        });
        Self::wire_composer(Some(kind), &composer, cx);
        self.load_unless_ready(channel);
        SideView::new(kind, channel, composer, width)
    }

    /// Opens `thread` beside the channel in view (`openThreadAsSidebar`), loading its messages.
    pub(super) fn open_thread_side(&mut self, thread: Id, cx: &mut Context<Self>) {
        self.sync_beside(cx);
        self.thread_browser = None;
        self.new_thread = None;
        if let Some(channel) = self.main_channel() {
            self.beside.threads.insert(channel, thread);
        }
        self.show_thread_side(thread, cx);
        cx.notify();
    }

    fn show_thread_side(&mut self, thread: Id, cx: &mut Context<Self>) {
        let width = match &self.thread_side {
            Some(side) => side.width,
            None => self.beside.width.unwrap_or(WIDTH),
        };
        let mut view = self.new_side_view(SideKind::Thread, thread, width, cx);
        self.start_at_unread(&mut view);
        self.place_side_view(view);
    }

    /// Keeps the panel with its channel: on another page it is gone, and back in the channel it is there again
    /// ([`Beside`]).
    pub(super) fn sync_beside(&mut self, cx: &mut Context<Self>) {
        let here = self.main_channel();
        if self.beside.channel == here {
            return;
        }
        self.beside.channel = here;
        if let Some(form) = self.new_thread.take_if(|form| Some(form.parent) != here) {
            self.beside.forms.insert(form.parent, form);
        }
        self.drop_side_view(SideKind::Thread);
        let Some(here) = here else {
            return;
        };
        if self.new_thread.is_some() {
            return;
        }
        if let Some(form) = self.beside.forms.remove(&here) {
            self.new_thread = Some(form);
            return;
        }
        let Some(&thread) = self.beside.threads.get(&here) else {
            return;
        };
        if self
            .stores
            .guild_of_channel(thread)
            .is_some_and(|guild| self.can_select_guild_channel(guild, thread))
        {
            self.show_thread_side(thread, cx);
        } else {
            self.beside.threads.remove(&here);
        }
    }

    /// `SIDEBAR_CLOSE`: the thread beside the open channel closes, and does not come back with the channel.
    pub(super) fn forget_thread_side(&mut self) {
        if let Some(thread) = self.thread_side.as_ref().map(|side| side.channel) {
            self.beside.threads.retain(|_, open| *open != thread);
        }
        self.drop_side_view(SideKind::Thread);
    }

    /// What a panel docked beside the chat takes from the page: its width, the handle before it and the border that
    /// ends the chat.
    pub(super) fn beside_room(&self) -> f32 {
        if self.new_thread.is_some() {
            WIDTH + HANDLE + 1.
        } else if self.thread_side_docked() {
            self.thread_side_width() + HANDLE + 1.
        } else {
            0.
        }
    }

    /// A view of a channel with unread messages opens at the first of them, with the NEW line over it.
    pub(super) fn start_at_unread(&self, view: &mut SideView) {
        view.land_after = self.stores.is_unread(view.channel).then(|| {
            let joined = self
                .stores
                .guild_of_channel(view.channel)
                .map_or(0, dc_state::Guild::joined_snowflake);
            self.stores.read_states.acked(view.channel, joined)
        });
        view.unread_from = view.land_after;
    }

    /// The panel's width, or 0 without one.
    pub(super) fn thread_side_width(&self) -> f32 {
        self.thread_side.as_ref().map_or(0., |side| side.width)
    }

    /// The channel an edit or a menu command on `message` acts on (`action_channel`).
    pub(super) fn message_channel(&self, message: Id) -> Option<Id> {
        let views = self.side_views().map(|side| {
            let ids = self
                .stores
                .messages
                .get(&side.channel)
                .into_iter()
                .flatten()
                .map(|known| known.id);
            (side.channel, ids)
        });
        action_channel(self.channel, views, message)
    }

    /// A message of an open view, when `message` is one.
    pub(super) fn thread_message(&self, message: Id) -> Option<&dc_state::Message> {
        self.side_views().find_map(|side| {
            self.stores
                .messages
                .get(&side.channel)?
                .iter()
                .find(|known| known.id == message)
        })
    }

    /// The view that shows `message` in the window in use; `None` for the chat.
    pub(super) fn view_of_message(&self, message: Id, cx: &gpui::App) -> Option<SideKind> {
        self.view_of_channel(self.message_channel(message)?, cx)
    }

    /// The view that shows `channel` where something was asked of it: the one that stands in, else one of the window
    /// in use. `None` for the main window's chat, which comes before the views beside it.
    fn view_of_channel(&self, channel: Id, cx: &gpui::App) -> Option<SideKind> {
        let standing = self.rows_view().filter(|kind| {
            self.side_view(*kind)
                .is_some_and(|side| side.channel == channel)
        });
        if standing.is_some() {
            return standing;
        }
        let window = self.input_window(cx);
        if window.is_none() && self.main_channel() == Some(channel) {
            return None;
        }
        let views = self.side_views().map(|side| (side.kind, side.channel));
        reply_view(views, channel, window)
    }

    /// The composer that writes to `channel` in the window in use: an open view's, or the chat's.
    pub(super) fn composer_for(&self, channel: Id, cx: &gpui::App) -> Entity<Editor> {
        self.view_of_channel(channel, cx)
            .and_then(|kind| self.side_view(kind))
            .map_or_else(|| self.main_composer(), |side| &side.composer)
            .clone()
    }

    /// Puts a mention of `user` at the caret of the composer that writes to `channel`: an open view's, or the chat's.
    pub(super) fn mention_in(
        &mut self,
        channel: Id,
        user: Id,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer_for(channel, cx);
        // The press began or stretched a text selection on the name.
        self.selection.borrow_mut().clear();
        composer.update(cx, |composer, cx| composer.insert(&format!("<@{user}> "), cx));
        let focus = gpui::Focusable::focus_handle(composer.read(cx), cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// A reply started on a message of an open view goes into that view's composer.
    pub(super) fn begin_thread_reply(
        &mut self,
        message: &dc_state::Message,
        ping: bool,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(kind) = self.view_of_channel(message.channel_id, cx) else {
            return false;
        };
        self.in_view(Some(kind), |this| {
            this.write_reply(message.clone(), ping, window, cx);
        })
        .is_some()
    }

    pub(super) fn thread_side_resize_move(&mut self, x: f32, cx: &mut Context<Self>) {
        let page = self.page_width_for(self.viewport.0);
        let Some(side) = self.thread_side.as_mut() else {
            return;
        };
        let Some((start_x, start_width)) = side.resizing else {
            return;
        };
        let next = dragged_width(start_width, start_x, x, page);
        if (next - side.width).abs() > 0.25 {
            side.width = next;
            cx.notify();
        }
    }

    pub(super) fn thread_side_resize_end(&mut self, cx: &mut Context<Self>) {
        if let Some(side) = self.thread_side.as_mut()
            && side.resizing.take().is_some()
        {
            self.beside.width = Some(side.width);
            cx.notify();
        }
    }

    pub(super) fn thread_side_resizing(&self) -> bool {
        self.thread_side
            .as_ref()
            .is_some_and(|side| side.resizing.is_some())
    }

    /// The popped-out call window's chat of `channel`, `width` wide: its messages and composer, the view made the
    /// first time Show Chat opens there.
    pub(super) fn popout_chat_body(
        &mut self,
        channel: Id,
        width: f32,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, AnyElement)> {
        if self
            .popout_chat
            .as_ref()
            .is_none_or(|view| view.channel != channel)
        {
            let view = self.new_side_view(SideKind::Popout, channel, width, cx);
            self.place_side_view(view);
        }
        if let Some(view) = self.popout_chat.as_mut() {
            view.width = width;
        }
        self.side_view_body(SideKind::Popout, window, cx)
    }

    /// Drops the popped-out window's chat view once it is not kept (`keeps_popout_chat`), freeing its rows.
    pub(super) fn drop_popout_chat_unless_kept(&mut self) {
        let popped_out = self.call_popped_out();
        let call = self.call.as_ref().map(|call| (call.guild, call.channel));
        if self
            .popout_chat
            .as_ref()
            .is_some_and(|view| !keeps_popout_chat(view.channel, popped_out, call))
        {
            self.drop_side_view(SideKind::Popout);
        }
    }

    /// A chat of SidebarChat closed: its view goes with the edit begun in it and what its composer opened.
    pub(super) fn drop_chat_with_edit(&mut self, kind: SideKind) -> bool {
        if self.editing_in == Some(kind) {
            self.clear_editing();
        }
        self.drop_side_view(kind)
    }

    /// The popped-out window closed (its X or `close_call_popout`): its chat view goes at once, not at the main
    /// window's next draw, with what pointed into it: an edit of one of its messages and what its composer opened.
    pub(super) fn drop_popout_chat(&mut self) {
        let Some(channel) = self.popout_chat.as_ref().map(|view| view.channel) else {
            return;
        };
        let edits_here = self.editing.as_ref().is_some_and(|(id, _)| {
            self.stores
                .messages
                .get(&channel)
                .is_some_and(|list| list.iter().any(|known| known.id == *id))
        });
        if edits_here {
            self.clear_editing();
        }
        self.drop_side_view(SideKind::Popout);
    }

    /// Reading a view's channel there acks it, as reading it in the main window does (`read_current_channel_live`),
    /// unless Mark Unread holds it.
    pub(super) fn read_side_view(&mut self, kind: SideKind, cx: &mut Context<Self>) {
        let Some(view) = self.side_view(kind) else {
            return;
        };
        let channel = view.channel;
        // Module 218461 `eP`: "Is idle".
        if !self.has_unread_or_mentions(channel) || self.idle_for_reads() {
            return;
        }
        // A focused call may show an older page, or be scrolled up within
        // the latest one. Check this view's rows and scroll position, not
        // those of the main window, before acknowledging the newest message.
        let latest = self.ack_target_id(channel);
        // A view still to land on its unread messages is not at its bottom ("Not at bottom").
        if view.land_after.is_some()
            || self
                .stores
                .windows
                .get(&channel)
                .is_some_and(|page| page.has_more_after)
            || view
                .built_from
                .is_none_or(|page| page.rows == 0 || page.last < latest)
            || (view.list.logical_scroll_top().item_ix < view.list.item_count()
                && view.list.is_scrolled_to_end() != Some(true))
        {
            return;
        }
        if self
            .stores
            .read_states
            .states
            .get(&channel)
            .is_some_and(|state| state.manual)
        {
            return;
        }
        self.notification_runtime.clear(channel);
        self.send_channel_ack(channel, latest);
        // The sidebar's unread mark and badge follow at once, not at some later redraw.
        cx.notify();
    }

    /// Module 218461 `eP` reads what is open beside the chat, a thread or SidebarChat's channel, as it reads the chat:
    /// the window focused and in front with nothing over it, and the list at its bottom.
    pub(super) fn read_side_chats(&mut self, active: bool, cx: &mut Context<Self>) {
        for kind in [SideKind::Thread, SideKind::Sidebar] {
            let Some(side) = self.side_view_mut(kind) else {
                continue;
            };
            // Drawn on the last frame; this frame's draw marks it again.
            let drawn = std::mem::take(&mut side.drawn);
            let channel = side.channel;
            if !drawn
                || !self.has_unread_or_mentions(channel)
                || !self.notification_focused
                || !active
                || self.layer_count() != 0
                || !self.notification_runtime.foreground(active)
            {
                continue;
            }
            self.read_side_view(kind, cx);
        }
    }

    /// Moves the NEW line of the views that show `channel` after `acked`, or takes it away.
    pub(super) fn set_side_unread_line(&mut self, channel: Id, acked: Option<Id>) {
        for side in self.side_views_mut() {
            if side.channel == channel && side.unread_from != acked {
                side.unread_from = acked;
                side.built_from = None;
            }
        }
    }

    /// Escape acks the thread beside the chat as it acks the chat (module 92960 `b(c)`), Mark Unread or not.
    pub(super) fn mark_side_thread_read(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.thread_side.as_ref().map(|side| side.channel) else {
            return;
        };
        if let Some(state) = self.stores.read_states.states.get_mut(&channel) {
            state.manual = false;
        }
        if self.has_unread_or_mentions(channel) {
            let latest = self.ack_target_id(channel);
            self.notification_runtime.clear(channel);
            self.send_channel_ack(channel, latest);
        }
        cx.notify();
    }

    /// Escape takes the thread beside the chat back to its newest messages when its window is cut off from them
    /// (module 92960 `b(c)`: `jumpToPresent(c, 30)`), the panel at its bottom.
    pub(super) fn side_thread_to_present(&mut self) {
        let Some(side) = self.thread_side.as_ref() else {
            return;
        };
        let channel = side.channel;
        side.list.scroll_to_end();
        // The same page as the chat's own Escape (`jump_to_present_with`).
        self.jump_channel_to_present(channel, dc_state::message_window::INITIAL_PAGE);
    }

    pub(super) fn close_thread_side(&mut self, cx: &mut Context<Self>) {
        self.forget_thread_side();
        self.clear_edit_autocomplete();
        cx.notify();
    }

    pub(super) fn open_thread_full_view(&mut self, id: Id, cx: &mut Context<Self>) {
        let is_forum_post = self
            .guild_of_channel(id)
            .or(self.guild)
            .and_then(|g| self.stores.guild(g))
            .and_then(|guild| {
                let thread = guild.threads.iter().find(|t| t.id == id)?;
                guild.channels.iter().find(|c| c.id == thread.parent_id)
            })
            .is_some_and(dc_state::Channel::is_forum);
        if is_forum_post {
            self.open_forum_post_full_view(id, cx);
            return;
        }
        // First, so that what is written there is in the chat's composer when the thread opens.
        self.forget_thread_side();
        if let Some(guild) = self.guild_of_channel(id).or(self.guild) {
            self.select(guild, Some(id));
        }
        cx.notify();
    }

    pub(super) fn open_thread_in_split_view(&mut self, id: Id, cx: &mut Context<Self>) {
        let found = self.guild_of_channel(id).or(self.guild).and_then(|g| {
            let guild = self.stores.guild(g)?;
            let thread = guild.threads.iter().find(|t| t.id == id)?;
            let is_forum = guild
                .channels
                .iter()
                .find(|c| c.id == thread.parent_id)
                .is_some_and(dc_state::Channel::is_forum);
            Some((g, thread.parent_id, is_forum))
        });
        let Some((guild, parent_id, is_forum)) = found else {
            return;
        };
        if is_forum {
            self.open_forum_post_split_view(id, cx);
            return;
        }
        if self.channel != Some(parent_id) {
            self.select(guild, Some(parent_id));
        }
        self.open_thread_side(id, cx);
    }

    /// Scrolls a side or popped-out forum post to its first row.
    pub(super) fn jump_side_to_top(&mut self, kind: SideKind, cx: &mut Context<Self>) {
        if let Some(side) = self.side_view(kind) {
            side.list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    /// What a build of `channel`'s rows reads from its messages; `rows` is filled in by the build.
    fn built_now(&self, channel: Id) -> Option<Built> {
        let messages = self.stores.messages.get(&channel)?;
        let window = self.stores.windows.get(&channel);
        Some(Built {
            first: messages.first().map_or(0, |m| m.id),
            last: messages.last().map_or(0, |m| m.id),
            messages: messages.len(),
            rows: 0,
            more: window
                .filter(|window| window.has_fetched)
                .map_or((false, false), |window| {
                    (
                        window.has_more_before,
                        window.has_more_after && !window.error,
                    )
                }),
            gateway_only: super::chat_skeleton::gateway_only(window),
        })
    }

    /// The chat built its rows again: the views beside it look again at theirs (`refresh_side_view`), as what changed
    /// may decide their rows too (a fold opened, a blocked account, a setting).
    pub(super) fn side_rows_stale(&mut self) {
        for side in self.side_views_mut() {
            side.stale = true;
        }
    }

    /// The view standing in built its rows itself: they are what the next `refresh_side_view` compares with.
    pub(super) fn note_view_rows(&mut self) {
        let (Some(kind), Some(channel)) = (self.view(), self.channel) else {
            return;
        };
        let rows = self.rows.len();
        let built = self.built_now(channel).map(|built| Built { rows, ..built });
        let ids = row_ids(
            &self.rows,
            self.stores
                .messages
                .get(&channel)
                .map_or(&[][..], Vec::as_slice),
        );
        if let Some(side) = self.side_view_mut(kind) {
            side.built_from = built;
            side.row_ids = ids;
            side.stale = false;
        }
    }

    /// Rebuilds a view's rows when its channel's messages changed since they were last built.
    pub(super) fn refresh_side_view(&mut self, kind: SideKind) {
        let Some(side) = self.side_view(kind) else {
            return;
        };
        let channel = side.channel;
        let before = side.built_from;
        let stale = side.stale;
        let Some(now) = self.built_now(channel) else {
            return;
        };
        let old_last_now = before
            .and_then(|built| {
                self.stores
                    .messages
                    .get(&channel)?
                    .get(built.messages.checked_sub(1)?)
            })
            .map(|m| m.id);
        let same = before.is_some_and(|built| {
            Built {
                rows: now.rows,
                ..built
            } == now
        });
        if same && !stale {
            return;
        }
        // Where a view scrolled up is, found by id before the rows change under it.
        let kept = self
            .side_view(kind)
            .and_then(|side| place(&side.list, &side.row_ids));
        self.in_view(Some(kind), |this| {
            this.keep_row_heights();
            let keys = std::mem::take(&mut this.row_keys);
            this.rebuild_rows_only();
            this.refresh_row_keys();
            let now = Built {
                rows: this.rows.len(),
                ..now
            };
            let change = match list_change(before, now, old_last_now) {
                // The same messages in other rows.
                ListChange::Keep if this.row_keys != keys => ListChange::Reset(now.rows),
                change => change,
            };
            this.note_view_rows();
            match change {
                ListChange::Keep => {}
                ListChange::Append { from, count } => this.list.splice(from..from + 1, count),
                ListChange::Reset(_) => {
                    this.lay_out_rows();
                    // A view scrolled up keeps its place (the chat's `restore_scroll_anchor`).
                    if let Some(side) = this.side_view(kind)
                        && let Some(at) = kept.and_then(|kept| place_offset(&side.row_ids, kept))
                    {
                        this.list.scroll_to(at);
                    }
                    this.on_rows_rebuilt();
                }
            }
        });
        // The first rows that draw messages land on the first one after the ack, or stay at the bottom when none is
        // after it.
        if let Some(side) = self.side_view_mut(kind)
            && let Some(line) = side.land_after
            && side.row_ids.iter().any(|id| *id != 0)
        {
            side.land_after = None;
            if let Some(row) = side.row_ids.iter().position(|id| *id > line) {
                side.list.scroll_to(gpui::ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
            }
        }
    }

    /// A jump in a view takes the place of its landing on the first unread message.
    pub(super) fn end_side_landing(&mut self, kind: SideKind) {
        if let Some(side) = self.side_view_mut(kind) {
            side.land_after = None;
        }
    }

    /// Whether a view still waits to land on the first unread message.
    pub(super) fn side_landing(&self, kind: SideKind) -> bool {
        self.side_view(kind)
            .is_some_and(|side| side.land_after.is_some())
    }

    /// One of a view's rows, drawn by the chat's row renderer.
    fn side_view_row(
        &mut self,
        kind: SideKind,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.with_side_rows(kind, |this| {
            crate::inline::on_surface(kind.surface(), || this.row(index, cx))
        })
        .unwrap_or_else(|| gpui::div().into_any_element())
    }

    /// A view's messages and its composer, under whatever header its place gives it, both drawn by the chat's code with
    /// the view in the chat's place.
    pub(super) fn side_view_body(
        &mut self,
        kind: SideKind,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, AnyElement)> {
        self.in_view(Some(kind), |this| {
            this.drafts_frame(cx);
            this.restore_slowmode_draft(cx);
            this.composer_focus
                .set(gpui::Focusable::focus_handle(this.composer.read(cx), cx).is_focused(window));
        })?;
        self.refresh_side_view(kind);
        let shared = self.main_channel() == self.side_view(kind).map(|side| side.channel);
        self.in_view(Some(kind), |this| this.pump_rows(!shared, window));
        let side_list = self.side_view(kind)?.list.clone();
        self.cache_forum_strip_width(&side_list, false);
        let rows = list(
            side_list.clone(),
            cx.processor(move |this, index, _, cx| this.side_view_row(kind, index, cx)),
        )
        .size_full();
        let stuck_strip = self
            .with_side_rows(kind, |this| {
                this.stuck_forum_post_actions_with(&side_list, Some(kind), cx)
            })
            .flatten();
        self.in_view(Some(kind), |this| {
            let rows = gpui::div()
                .id(this.view_key("messages"))
                .relative()
                .size_full()
                .child(this.messages_entry(cx))
                .child(rows)
                .children(stuck_strip)
                .children(this.chat_skeleton(this.viewport.1))
                .children(this.messages_load_error(cx))
                .children(this.messages_error_bar(cx))
                .children(this.jump_to_present_bar(cx));
            let form = this
                .chat_form(cx)
                .unwrap_or_else(|| this.composer_bar(cx).into_any_element());
            // The names of what the form holds are the same in every chat.
            let form = gpui::div()
                .id(this.view_key("chat-form"))
                .flex_none()
                .flex()
                .flex_col()
                .child(form);
            (rows.into_any_element(), form.into_any_element())
        })
    }

    /// The panel: the thread's header (icon, name, Notification Settings, More, Close), its messages and its composer.
    pub(super) fn thread_side_panel(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (rows, composer_bar) = self.side_view_body(SideKind::Thread, window, cx)?;
        self.thread_side.as_mut()?.drawn = true;
        let drop_area = self.side_drop_area(SideKind::Thread, window, cx);
        let side = self.thread_side.as_ref()?;
        let thread = side.channel;
        let name = self
            .current_guild()
            .and_then(|guild| guild.threads.iter().find(|t| t.id == thread))
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let page = self.page_width_for(self.viewport.0);
        let width = side.width;
        let float = floating(page, width);
        let dragging = side.resizing.is_some();
        let tool = |id: &'static str, name: &'static str| side_tool(id, name, false);
        let header = side_header(self.title_clearance(8., 0.))
            .child(icon("threads_title", 20., "--channels-default"))
            .child(
                gpui::div()
                    .id("thread-side-title")
                    .ml(px(9.))
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_thread_full_view(thread, cx);
                    }))
                    .on_mouse_up(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.context.thread_surface =
                                super::context_menu::ThreadMenuSurface::Toolbar;
                            this.open_context_menu(
                                super::context_menu::Target::Thread(thread),
                                event.position,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(name.clone()),
            )
            .child(
                gpui::div()
                    .pl(px(8.))
                    .flex()
                    .gap(px(8.))
                    .child({
                        let slashed = self.thread_bell_slashed(thread);
                        self.with_tip(
                            "thread-side-notifications",
                            super::tooltip::Tip::text(
                                dc_intl::tr("Notification Settings"),
                                super::tooltip::Side::Bottom,
                            ),
                            tool(
                                "thread-side-notifications",
                                if slashed { "bell_muted" } else { "bell" },
                            )
                            .child(self.anchor_probe("thread-side-notifications")),
                            cx,
                        )
                        .on_click(cx.listener(
                            move |this, event: &gpui::ClickEvent, _, cx| {
                                this.tip = None;
                                this.toggle_thread_notify_menu(
                                    thread,
                                    "thread-side-notifications",
                                    event.modifiers().shift,
                                    cx,
                                );
                            },
                        ))
                    })
                    .child(
                        tool("thread-side-more", "more_horizontal").on_click(cx.listener(
                            move |this, event: &gpui::ClickEvent, _, cx| {
                                this.tip = None;
                                this.context.thread_surface =
                                    super::context_menu::ThreadMenuSurface::Toolbar;
                                this.open_context_menu(
                                    super::context_menu::Target::Thread(thread),
                                    event.position(),
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        tool("thread-side-close", "modal_close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_thread_side(cx))),
                    ),
            );
        Some(self.side_panel(
            SidePanel {
                kind: SideKind::Thread,
                width,
                float,
                resizing: Some(dragging),
                header,
                rows,
                composer: composer_bar,
                drop_area,
            },
            cx,
        ))
    }

    /// A panel beside the chat, or over its end in a narrow page, with its resize handle.
    pub(super) fn side_panel(&self, panel: SidePanel, cx: &mut Context<Self>) -> AnyElement {
        let SidePanel {
            kind,
            width,
            float,
            resizing,
            header,
            rows,
            composer,
            drop_area,
        } = panel;
        let (id, handle_id, place) = match kind {
            SideKind::Sidebar => (
                "sidebar-chat",
                "sidebar-chat-resize",
                super::upload_area::SIDEBAR_SIDE,
            ),
            _ => (
                "thread-side",
                "thread-side-resize",
                super::upload_area::THREAD_SIDE,
            ),
        };
        // `resizeHandle_FrbQJp`: the 8px between the chat and the panel drags the panel's width.
        let handle = resizing.map(|dragging| {
            gpui::div()
                .id(handle_id)
                .group(handle_id)
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-HANDLE))
                .w(px(HANDLE))
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .flex()
                .justify_center()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(side) = this.side_view_mut(kind) {
                            side.resizing = Some((f32::from(event.position.x), side.width));
                        }
                        cx.notify();
                    }),
                )
                .child(
                    gpui::div()
                        .w(px(2.))
                        .h_full()
                        .when(dragging, |bar| bar.bg(color("--background-mod-strong")))
                        .when(!dragging, |bar| {
                            bar.group_hover(handle_id, |s| s.bg(color("--background-mod-strong")))
                        }),
                )
        });
        let dropped = cx.listener(move |this, paths: &gpui::ExternalPaths, window, cx| {
            this.drop_files_on_view(kind, paths, window.modifiers().shift, cx);
        });
        if let Some(layout) = super::theme_layout() {
            let body = gpui::div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(gpui::div().flex_1().min_h(px(0.)).child(rows))
                .child(composer);
            return super::theme_side_chat(layout, width, header, body)
                .id(id)
                .relative()
                .when(float, |this| this.occlude().absolute().top_0().right_0())
                .on_drop(dropped)
                .children(handle)
                .child(self.anchor_probe(place))
                .children(drop_area)
                .into_any_element();
        }
        // The handle sits outside the panel's clip, over the gap before it.
        let panel = gpui::div()
            .id(id)
            .relative()
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded_tl(px(12.))
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(color(if float {
                "--background-base-lower"
            } else {
                "--background-mod-subtle"
            }))
            .bg(color("--background-base-lower"))
            .when(float, |this| {
                // `floating_FrbQJp`: with `0 8px 40px --opacity-black-52`; the wrapper puts it over the chat at the page's end.
                // Keep clicks and wheel events inside the panel when it covers the chat.
                this.occlude().shadow(vec![gpui::BoxShadow {
                    color: color("--opacity-black-52").into(),
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(40.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            })
            .on_drop(dropped)
            .child(header)
            .child(gpui::div().flex_1().min_h(px(0.)).child(rows))
            .child(composer)
            .child(self.anchor_probe(place))
            .children(drop_area);
        gpui::div()
            .relative()
            .h_full()
            .flex_none()
            .when(float, |this| this.absolute().top_0().right_0())
            .child(panel)
            .children(
                (!float)
                    .then(|| client_theme::frame_corner(12., client_theme::Side::Left))
                    .flatten(),
            )
            .children(handle)
            .into_any_element()
    }

    /// The start of a thread (`container_w6h4R2` with `iconWrapper_ii8eNV`, design/dom/channel/thread-view): a 64px
    /// circle on `--background-mod-strong` holding the 32px thread icon, the name (32px / 40px bold, `margin: 8px 0`)
    /// and "Started by" (`sO` of module 891522, 2px under it) with the owner's name in semibold and their role colour
    /// (`iH`).
    pub(super) fn thread_welcome(&self, thread: &dc_state::Thread) -> AnyElement {
        let owner = thread
            .owner_id
            .and_then(|owner| self.stores.users.get(&owner))
            .map(|user| (user.id, self.role_named(user, self.guild_display_name(user))));
        gpui::div()
            .pt(px(16.))
            .px(px(16.))
            .child(
                gpui::div()
                    .mt(px(16.))
                    .size(px(64.))
                    .rounded_full()
                    .bg(color("--background-mod-strong"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("threads_title", 32., "--interactive-text-default")),
            )
            .child(
                gpui::div()
                    .my(px(8.))
                    .text_size(px(32.))
                    .line_height(px(40.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--text-strong"))
                    .child(crate::emoji_font::name(thread.name.clone())),
            )
            .children(owner.map(|(id, owner)| {
                let (before, after) = super::message_text::around_message("imPXd5", "-", "usernameHook");
                gpui::div()
                    .mb(px(2.))
                    .flex()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(before)
                    .child(
                        gpui::div()
                            .font_weight(FontWeight(600.))
                            .text_color(self.guild_author_color(id, "--text-strong"))
                            .child(owner),
                    )
                    .child(after)
            }))
            .into_any_element()
    }

    /// The New Thread panel or an open thread sits beside the chat.
    pub(super) fn side_panel_open(&self) -> bool {
        self.new_thread.is_some() || self.thread_side_docked()
    }

    /// The panel takes the member list's place and narrows the chat (`threadSidebarOpen_z_gUBg`) unless it floats.
    pub(super) fn thread_side_docked(&self) -> bool {
        self.thread_side.is_some()
            && !floating(
                self.page_width_for(self.viewport.0),
                self.thread_side_width(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Built, ListChange, SideKind, action_channel, dragged_width, floating, keeps_popout_chat,
        list_change, reply_line_from, reply_view,
    };
    use dc_state::Id;

    #[test]
    fn the_reply_line_is_one_run_with_the_name_marked_wherever_it_sits() {
        let runs = |parts: &[(&str, bool)]| {
            parts
                .iter()
                .map(|(text, hook)| ((*text).to_owned(), hook.then(|| "$b".into())))
                .collect::<Vec<_>>()
        };
        let (text, hooks) = reply_line_from(runs(&[("Replying to ", false), ("Ayşe", true)]));
        assert_eq!(text, "Replying to Ayşe");
        assert_eq!(&text[hooks[0].clone()], "Ayşe");
        // A language that opens with the name keeps it first, and the whole line is still one string to cut.
        let (text, hooks) = reply_line_from(runs(&[
            ("Ayşe", true),
            (" kişisine yanıt veriliyor", false),
        ]));
        assert_eq!(text, "Ayşe kişisine yanıt veriliyor");
        assert_eq!(&text[hooks[0].clone()], "Ayşe");
    }

    #[test]
    fn an_edit_or_menu_command_on_a_panel_message_targets_the_thread() {
        let (parent, thread) = (10, 20);
        let panel = || Some((thread, vec![1, 2]));
        assert_eq!(action_channel(Some(parent), panel(), 2), Some(thread));
        // A chat message keeps the open channel, with or without the panel.
        assert_eq!(action_channel(Some(parent), panel(), 3), Some(parent));
        assert_eq!(
            action_channel(Some(parent), None::<(Id, Vec<Id>)>, 2),
            Some(parent)
        );
    }

    #[test]
    fn a_reply_to_a_panel_message_is_written_in_the_panel() {
        let (parent, thread) = (10, 20);
        let panel = || Some((SideKind::Thread, thread));
        assert_eq!(reply_view(panel(), thread, None), Some(SideKind::Thread));
        assert_eq!(reply_view(panel(), parent, None), None);
        assert_eq!(reply_view(None, thread, None), None);
    }

    #[test]
    fn the_popout_chat_view_lives_with_the_window_and_the_call() {
        let (guild, voice, other) = (1, 10, 11);
        // Open on the call's channel in the popped-out window: kept, Show Chat on or off.
        assert!(keeps_popout_chat(voice, true, Some((guild, voice))));
        // The window closed, the call ended, a call in another channel, or a DM call (no Show Chat): dropped.
        assert!(!keeps_popout_chat(voice, false, Some((guild, voice))));
        assert!(!keeps_popout_chat(voice, true, None));
        assert!(!keeps_popout_chat(voice, true, Some((guild, other))));
        assert!(!keeps_popout_chat(voice, true, Some((0, voice))));
    }

    #[test]
    fn a_popout_message_routes_to_the_call_channel_beside_a_thread() {
        let (chat, thread, voice) = (10, 20, 30);
        // Both views open: each message goes to the channel of the view that lists it.
        let views = || vec![(thread, vec![1, 2]), (voice, vec![5, 6])];
        assert_eq!(action_channel(Some(chat), views(), 2), Some(thread));
        assert_eq!(action_channel(Some(chat), views(), 6), Some(voice));
        assert_eq!(action_channel(Some(chat), views(), 9), Some(chat));
        let kinds = || vec![(SideKind::Thread, thread), (SideKind::Popout, voice)];
        let popout = Some(SideKind::Popout);
        assert_eq!(reply_view(kinds(), voice, popout), popout);
        assert_eq!(reply_view(kinds(), thread, None), Some(SideKind::Thread));
        assert_eq!(reply_view(kinds(), chat, None), None);
    }

    #[test]
    fn a_reply_goes_to_the_window_it_started_in_when_both_show_the_channel() {
        let voice = 30;
        // The main window's chat and the popped-out window's chat both show the call's channel.
        let kinds = || vec![(SideKind::Popout, voice)];
        // Started in the popped-out window: its chat's composer.
        let popout = Some(SideKind::Popout);
        assert_eq!(reply_view(kinds(), voice, popout), popout);
        // Started in the main window's chat: the chat's own composer, not the popped-out one.
        assert_eq!(reply_view(kinds(), voice, None), None);
        // Each window SidebarChat popped out takes its own.
        let kinds = || vec![(SideKind::Window(0), 40), (SideKind::Window(1), voice)];
        let second = Some(SideKind::Window(1));
        assert_eq!(reply_view(kinds(), voice, second), second);
        assert_eq!(reply_view(kinds(), voice, Some(SideKind::Window(0))), None);
    }

    #[test]
    fn new_messages_keep_the_scroll_and_anything_else_starts_at_the_end() {
        let built = |first, last, messages, rows| Built {
            first,
            last,
            messages,
            rows,
            more: (false, false),
            gateway_only: false,
        };
        // Messages 1 to 5 in 7 rows; message 5 was the last, at index 4.
        let before = built(1, 5, 5, 7);
        // Nothing new: the list stays as it is.
        assert_eq!(
            list_change(Some(before), built(1, 5, 5, 7), Some(5)),
            ListChange::Keep
        );
        // Two messages after the last: the last row and the new ones, the rows above untouched.
        assert_eq!(
            list_change(Some(before), built(1, 7, 7, 9), Some(5)),
            ListChange::Append { from: 6, count: 3 }
        );
        // A first build, older messages loaded, or a delete: from the end again.
        assert_eq!(
            list_change(None, built(1, 5, 5, 7), None),
            ListChange::Reset(7)
        );
        assert_eq!(
            list_change(Some(before), built(0, 5, 6, 8), Some(4)),
            ListChange::Reset(8)
        );
        assert_eq!(
            list_change(Some(before), built(1, 5, 4, 6), None),
            ListChange::Reset(6)
        );
        // The first page of the channel is reached: its placeholders go.
        let more = Built {
            more: (true, false),
            ..before
        };
        assert_eq!(
            list_change(Some(more), built(1, 5, 5, 7), Some(5)),
            ListChange::Reset(7)
        );
        // The first page has the one message the gateway had brought: it gets its row.
        let waiting = Built {
            gateway_only: true,
            ..built(5, 5, 1, 0)
        };
        assert_eq!(
            list_change(Some(waiting), built(5, 5, 1, 2), Some(5)),
            ListChange::Reset(2)
        );
        // A delete above the last and two new messages while the chat was hidden: more messages than before, but
        // message 5 moved up (index 4 now holds message 6), so the rows start again.
        assert_eq!(
            list_change(Some(before), built(1, 7, 6, 8), Some(6)),
            ListChange::Reset(8)
        );
    }

    #[test]
    fn the_panel_floats_when_the_chat_would_be_too_narrow() {
        // design/dom/channel/thread-view: a 905px page keeps 417 for the chat beside the 480 panel.
        assert!(!floating(905., 480.));
        assert!(floating(565., 480.));
        assert!(floating(905., 600.));
        use super::{CHAT_MIN, HANDLE, WIDTH};
        let boundary = CHAT_MIN + HANDLE + WIDTH;
        assert!(!floating(boundary, WIDTH));
        assert!(floating(boundary - 1., WIDTH));
    }

    #[test]
    fn the_handle_widens_to_the_left_within_its_limits() {
        assert_eq!(dragged_width(480., 800., 760., 905.), 497.);
        assert_eq!(dragged_width(480., 800., 900., 905.), 400.);
        assert_eq!(dragged_width(480., 800., 100., 1545.), 1137.);
    }
}

#[cfg(all(test, feature = "capture"))]
mod send_tests {
    use crate::{
        net::{Request, Update, request_channel},
        ui::Root,
    };
    use dc_state::Id;
    use gpui::Focusable as _;
    use serde_json::json;

    const ME: Id = 1;
    const GUILD: Id = 100;
    const CHAT: Id = 32;
    const THREAD: Id = 33;

    #[test]
    fn undo_after_a_send_beside_the_channel_brings_the_message_back() {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                undo_after_a_send_beside_the_channel_brings_the_message_back_body(&mut app);
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn undo_after_a_send_beside_the_channel_brings_the_message_back_body(
        app: &mut gpui::TestAppContext,
    ) {
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "me"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"name": "fixture", "owner_id": ME.to_string()},
                        "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
                        "channels": [{"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0}],
                        "threads": [{
                            "id": THREAD.to_string(), "guild_id": GUILD.to_string(),
                            "parent_id": CHAT.to_string(), "owner_id": ME.to_string(), "type": 11,
                            "name": "plans", "thread_metadata": {"archived": false, "locked": false},
                        }],
                    }],
                    "private_channels": [],
                }),
            );
            root.select(GUILD, Some(CHAT));
            root.open_thread_side(THREAD, cx);
        });
        cx.run_until_parked();
        let composer = root.read_with(cx, |root, _| {
            root.thread_side
                .as_ref()
                .expect("the side panel")
                .composer
                .clone()
        });
        composer.update(cx, |editor, cx| {
            editor.insert("hello", cx);
            editor.submit(cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let sent = root
                .stores
                .messages
                .get(&THREAD)
                .is_some_and(|list| list.iter().any(|message| message.content == "hello"));
            assert!(sent, "the message went out");
            assert_eq!(composer.read(cx).text(), "");
        });
        // A file someone sends there brings its icon, and so do the files of a page it loads.
        let file = |id: u64, name: &str| {
            json!({
                "id": id.to_string(), "channel_id": THREAD.to_string(), "type": 0, "content": "",
                "author": {"id": "2", "username": "a"}, "timestamp": "2026-12-22T12:48:00Z",
                "attachments": [{
                    "id": (id + 1).to_string(), "filename": name, "size": 34_763,
                    "url": format!("https://cdn.discordapp.com/attachments/33/{id}/{name}"),
                }],
            })
        };
        let mut asked = |key: &str| {
            std::iter::from_fn(|| queue.try_recv())
                .any(|request| matches!(request, Request::Image { key: asked, .. } if asked == key))
        };
        assert!(!asked("filekind:archive"));
        root.update(cx, |root, cx| {
            let data = file(1_400_000_000_000_000_000, "report.zip");
            root.update(Update::Dispatch { name: "MESSAGE_CREATE".into(), data }, cx);
        });
        assert!(asked("filekind:archive"), "the icon of a new file");
        root.update(cx, |root, cx| {
            let page = json!([file(1_300_000_000_000_000_000, "notes.pdf")]);
            root.update(Update::Messages { channel: THREAD, page, started_ms: 0 }, cx);
        });
        assert!(asked("filekind:acrobat"), "the icon of a file in the page");
        cx.update(|window, cx| window.focus(&composer.read(cx).focus_handle(cx), cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        });
        composer.read_with(cx, |editor, _| {
            assert_eq!(
                (editor.text(), editor.collapsed_caret()),
                ("hello", Some(5))
            );
        });
    }
}

#[cfg(all(test, feature = "capture"))]
mod layout_tests {
    use super::reply_label;
    use gpui::{
        Bounds, Context, IntoElement, Pixels, Render, Window, canvas, div, prelude::*, px, size,
    };
    use std::{cell::Cell, rc::Rc};

    struct Bar {
        name: &'static str,
        label: Rc<Cell<Option<Bounds<Pixels>>>>,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let slot = self.label.clone();
            div()
                .flex()
                .w(px(200.))
                .items_start()
                .text_size(px(14.))
                .line_height(px(18.))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .child(reply_label(self.name, None, None))
                        .child(
                            canvas(move |bounds, _, _| slot.set(Some(bounds)), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        ),
                )
        }
    }

    fn laid_out(cx: &mut gpui::TestAppContext, name: &'static str) -> Bounds<Pixels> {
        let label = Rc::new(Cell::new(None));
        let view = Bar {
            name,
            label: label.clone(),
        };
        cx.open_window(size(px(300.), px(60.)), |_, _| view);
        cx.run_until_parked();
        label.get().expect("label laid out")
    }

    #[gpui::test]
    fn a_long_reply_line_stays_one_line_inside_its_column(cx: &mut gpui::TestAppContext) {
        let bounds = laid_out(
            cx,
            "A very long display name that cannot possibly fit in two hundred pixels",
        );
        assert_eq!(bounds.size.width, px(200.));
        assert_eq!(bounds.size.height, px(18.), "one line");
    }
}
