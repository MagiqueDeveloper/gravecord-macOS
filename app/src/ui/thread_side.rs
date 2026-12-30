//! A thread opened beside its channel (`SIDEBAR_VIEW_CHANNEL` with `sidebarType: VIEW_CHANNEL`, module 138298
//! `openThreadAsSidebar`): the channel keeps the chat column and the thread gets the side panel
//! (`chatLayerWrapper_FrbQJp` / `container_FrbQJp`, 480px at 1280x720 in `design/dom/channel/thread-view`).
//!
//! The panel is a [`SideView`], an independent view of a channel: it draws the thread's own message rows with the
//! chat's row renderer, and while a row is drawn the view's channel and rows stand in for the chat's
//! (`with_side_rows`), so the messages look and behave as they do in the chat. Its composer is its own field with its own reply and files; Enter sends to the thread. A reply or an edit
//! started on one of its messages goes to the thread (`Root::begin_reply`, `Root::begin_edit`, `menu_channel`).

use super::{ListAlignment, ListState, Root, Row, color, icon, message_box_style};
use crate::editor::{Editor, EditorEvent};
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
const CHAT_MIN: f32 = 400.;
/// `--chat-resize-handle-width`: the gap between the chat column and the panel.
const HANDLE: f32 = 8.;

/// What a view's rows were last built from: its channel's oldest and newest message, how many there were, and how
/// many rows they made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Built {
    pub(super) first: Id,
    pub(super) last: Id,
    pub(super) messages: usize,
    pub(super) rows: usize,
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
            if (before.first, before.last, before.messages)
                == (now.first, now.last, now.messages) =>
        {
            ListChange::Keep
        }
        Some(before)
            if before.first == now.first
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SideKind {
    /// A thread opened beside its channel (`Root::thread_side`).
    Thread,
    /// The voice channel's chat in the popped-out call window (`Root::popout_chat`).
    Popout,
}

/// A part of a view that carries an element id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    ReplyPing,
    ReplyClose,
    FileRemove,
    Composer,
    Attach,
    Emoji,
    Send,
}

impl SideKind {
    /// The element id of `part` in a view of this kind.
    fn id(self, part: Part) -> &'static str {
        match (self, part) {
            (Self::Thread, Part::ReplyPing) => "thread-side-reply-ping",
            (Self::Thread, Part::ReplyClose) => "thread-side-reply-close",
            (Self::Thread, Part::FileRemove) => "thread-side-file-remove",
            (Self::Thread, Part::Composer) => "thread-side-composer",
            (Self::Thread, Part::Attach) => "thread-side-attach",
            (Self::Thread, Part::Emoji) => "thread-side-emoji",
            (Self::Thread, Part::Send) => "thread-side-send",
            (Self::Popout, Part::ReplyPing) => "popout-chat-reply-ping",
            (Self::Popout, Part::ReplyClose) => "popout-chat-reply-close",
            (Self::Popout, Part::FileRemove) => "popout-chat-file-remove",
            (Self::Popout, Part::Composer) => "popout-chat-composer",
            (Self::Popout, Part::Attach) => "popout-chat-attach",
            (Self::Popout, Part::Emoji) => "popout-chat-emoji",
            (Self::Popout, Part::Send) => "popout-chat-send",
        }
    }
}

/// An independent view of a channel next to the chat: its own message rows and list, drawn with the chat's row
/// renderer (`with_side_rows`), and its own composer with its own reply and files. The thread side panel is one.
pub(super) struct SideView {
    pub(super) kind: SideKind,
    /// The channel the view shows and sends to.
    pub(super) channel: Id,
    pub(super) list: ListState,
    pub(super) rows: Vec<Row>,
    /// What the rows were last built from.
    built_from: Option<Built>,
    /// What each row draws, by id, as last built (`row_ids`): the rows hold indices into the messages they were built
    /// from, which a delete shifts, so the place of a view scrolled up is found again by id.
    row_ids: Vec<Id>,
    /// The ack of a thread opened with unread messages: the first build that holds a message after it lands there
    /// (module 891522 `restoreScroll` with `hasUnreads`), and nothing is read before.
    land_after: Option<Id>,
    /// The ack the view's NEW line follows, as the chat's `unread_from`: a thread opened with unread messages has it
    /// until a local ack (module 218461 `eZ`), and reading the thread leaves it.
    unread_from: Option<Id>,
    /// Whether the last frame drew the view: a thread panel kept while another page has the chat's place is not on
    /// screen, and nothing reads it there.
    pub(super) drawn: bool,
    pub(super) composer: Entity<Editor>,
    /// The composer's hint while the account may send here (`IYKTTc` stands in when it may not).
    placeholder: String,
    pub(super) width: f32,
    /// A drag of the resize handle: where it started and the width then.
    pub(super) resizing: Option<(f32, f32)>,
    /// What the view's composer holds besides its text: the reply and the files.
    pub(super) draft: SideDraft,
}

impl SideView {
    fn new(
        kind: SideKind,
        channel: Id,
        composer: Entity<Editor>,
        placeholder: String,
        width: f32,
    ) -> Self {
        Self {
            kind,
            channel,
            list: ListState::new(0, ListAlignment::Bottom, px(1000.)),
            rows: Vec::new(),
            built_from: None,
            row_ids: Vec::new(),
            land_after: None,
            unread_from: None,
            drawn: false,
            composer,
            placeholder,
            width,
            resizing: None,
            draft: SideDraft::default(),
        }
    }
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

impl SideDraft {
    /// Starts a reply to `message` in this view, `ping` saying whether it mentions the author.
    pub(super) fn reply_to(&mut self, message: dc_state::Message, ping: bool) {
        self.replying = Some(message);
        self.reply_ping = ping;
    }

    /// Takes what the composer's Submit sends with `content`: the files waiting and the reply (in `guild`), leaving
    /// the view clear for the next message. Nothing goes when there is neither text nor a file.
    pub(super) fn take_send(&mut self, content: &str, guild: Option<Id>) -> Option<SideSend> {
        if content.trim().is_empty() && self.pending_files.is_empty() {
            return None;
        }
        let files = self
            .pending_files
            .drain(..)
            .map(|pending| pending.upload())
            .collect();
        let ping = self.reply_ping;
        let reply = self
            .replying
            .take()
            .map(|message| (guild, message.id, ping));
        Some(SideSend { files, reply })
    }
}

/// What a view's composer sends: its files and the reply it was writing (`start_local_send`'s parts).
pub(super) struct SideSend {
    pub(super) files: Vec<crate::net::Upload>,
    pub(super) reply: Option<(Option<Id>, Id, bool)>,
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
/// any; otherwise the chat's composer takes it. A view claims the replies started where it is drawn: the popped-out
/// window's chat those started there (`in_popout`), the others those started in the main window. The channel alone
/// can't tell them apart, as the main window's chat can show the popped-out call's channel too.
pub(super) fn reply_view(
    views: impl IntoIterator<Item = (SideKind, Id)>,
    message_channel: Id,
    in_popout: bool,
) -> Option<SideKind> {
    views.into_iter().find_map(|(kind, channel)| {
        (channel == message_channel && (kind == SideKind::Popout) == in_popout).then_some(kind)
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

impl Root {
    /// Module 596344 passes `isAtBottom(channelId)` into `receiveMessage`, and every scroller reports its own
    /// channel's dimensions: a channel shown only beside the chat takes the side view's position, so a view kept at
    /// its bottom cuts the oldest messages instead of the newest (module 755364 `truncateTop` / `truncateBottom`).
    pub(super) fn sync_side_scroll_state(&mut self, channel: Id) {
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
        for kind in [SideKind::Thread, SideKind::Popout] {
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
        }
    }

    pub(super) fn side_view_mut(&mut self, kind: SideKind) -> Option<&mut SideView> {
        match kind {
            SideKind::Thread => self.thread_side.as_mut(),
            SideKind::Popout => self.popout_chat.as_mut(),
        }
    }

    /// Every open view.
    pub(super) fn side_views(&self) -> impl Iterator<Item = &SideView> {
        self.thread_side.iter().chain(self.popout_chat.iter())
    }

    pub(super) fn side_views_mut(&mut self) -> impl Iterator<Item = &mut SideView> {
        self.thread_side
            .iter_mut()
            .chain(self.popout_chat.iter_mut())
    }

    /// A fresh view of `kind` on `channel`: its composer, with `placeholder`, sends what is written there to the
    /// channel with the view's own reply and files.
    fn new_side_view(
        &mut self,
        kind: SideKind,
        channel: Id,
        placeholder: String,
        width: f32,
        cx: &mut Context<Self>,
    ) -> SideView {
        let composer = cx.new(|cx| {
            let mut editor = Editor::new(message_box_style(), cx);
            editor.set_spellcheck(true);
            editor.set_markdown_preview(true);
            editor.set_ellipsis_placeholder(true);
            editor.set_placeholder(placeholder.clone());
            editor.set_undoable_send(true);
            editor
        });
        cx.subscribe(&composer, move |this, composer, event, cx| {
            if let EditorEvent::Submit(content) = event {
                // A read-only composer sends nothing (no Send Messages, or a locked thread), as the chat's.
                if this.side_input_disabled(kind) {
                    return;
                }
                let content = crate::plugins::outgoing(content);
                // The reply names the channel's server, which is not the open one for a popped-out call's chat.
                let guild = this.guild_of_channel(channel).or(this.guild);
                let Some(send) = this
                    .side_view_mut(kind)
                    .filter(|side| side.channel == channel)
                    .and_then(|side| side.draft.take_send(&content, guild))
                else {
                    return;
                };
                this.start_local_send(channel, content, send.files, send.reply, Vec::new());
                composer.update(cx, |editor, cx| {
                    editor.clear_sent();
                    cx.notify();
                });
                cx.notify();
            }
        })
        .detach();
        if !self.stores.messages.contains_key(&channel) {
            let _ = self
                .requests
                .send(crate::net::Request::LoadMessages { channel });
        }
        SideView::new(kind, channel, composer, placeholder, width)
    }

    /// Opens `thread` beside the channel in view (`openThreadAsSidebar`), loading its messages.
    pub(super) fn open_thread_side(&mut self, thread: Id, cx: &mut Context<Self>) {
        self.thread_browser = None;
        self.new_thread = None;
        let name = self
            .current_guild()
            .and_then(|guild| guild.threads.iter().find(|t| t.id == thread))
            .map(|t| t.name.clone())
            .unwrap_or_default();
        // Module 480870, as the chat's composer: `Message "{name}"` for a thread.
        let placeholder = dc_intl::t!("8lzR/R", channel = format!("\"{name}\""));
        let width = self.thread_side.as_ref().map_or(WIDTH, |side| side.width);
        let mut view = self.new_side_view(SideKind::Thread, thread, placeholder, width, cx);
        view.land_after = self.stores.is_unread(thread).then(|| {
            let joined = self
                .stores
                .guild_of_channel(thread)
                .map_or(0, dc_state::Guild::joined_snowflake);
            self.stores.read_states.acked(thread, joined)
        });
        view.unread_from = view.land_after;
        self.thread_side = Some(view);
        cx.notify();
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

    /// The composer that writes to `channel` in the window in use: an open view's, or the chat's.
    pub(super) fn composer_for(&self, channel: Id, cx: &gpui::App) -> Entity<Editor> {
        let in_popout = self.input_in_popout(cx);
        let views = self.side_views().map(|side| (side.kind, side.channel));
        reply_view(views, channel, in_popout)
            .and_then(|kind| self.side_view(kind))
            .map_or(&self.composer, |side| &side.composer)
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
        let in_popout = self.input_in_popout(cx);
        let views = self.side_views().map(|side| (side.kind, side.channel));
        let Some(kind) = reply_view(views, message.channel_id, in_popout) else {
            return false;
        };
        let Some(side) = self.side_view_mut(kind) else {
            return false;
        };
        side.draft.reply_to(message.clone(), ping);
        let focus = gpui::Focusable::focus_handle(side.composer.read(cx), cx);
        window.focus(&focus, cx);
        cx.notify();
        true
    }

    fn apply_picked_side_files(
        &mut self,
        kind: SideKind,
        target: Id,
        target_guild: Option<Id>,
        target_user: Option<Id>,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let current_user = self.stores.current_user.as_ref().map(|user| user.id);
        if target_user.is_some() && current_user != target_user {
            return;
        }
        if self.side_view(kind).map(|side| side.channel) != Some(target) {
            return;
        }
        if !self.can_attach_files_for(target_guild, target) {
            return;
        }
        self.attach_side_files(kind, paths, cx);
    }

    pub(super) fn pick_side_files_with(
        &mut self,
        kind: SideKind,
        open: impl FnOnce(
            gpui::PathPromptOptions,
            &'static [super::native_dialog::FileFilter],
            &gpui::App,
        ) -> tokio::sync::oneshot::Receiver<anyhow::Result<Option<Vec<std::path::PathBuf>>>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.side_view(kind).map(|side| side.channel) else {
            return false;
        };
        let target_guild = self.guild_of_channel(target);
        if !self.can_attach_files_for(target_guild, target) {
            return false;
        }
        let target_user = self.stores.current_user.as_ref().map(|user| user.id);
        let picked = open(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: None,
            },
            super::native_dialog::ALL_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| {
                    this.apply_picked_side_files(kind, target, target_guild, target_user, paths, cx);
                });
            }
        })
        .detach();
        true
    }

    /// Files picked from a view's attach button join that view's composer.
    fn pick_side_files(&mut self, kind: SideKind, cx: &mut Context<Self>) {
        let _ = self.pick_side_files_with(kind, super::native_dialog::open_paths, cx);
    }

    /// `attach_files` with a view's files standing in for the chat composer's.
    pub(super) fn attach_side_files(
        &mut self,
        kind: SideKind,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.sync_channel_attachments();
        if self.side_input_disabled(kind) {
            return;
        }
        let Some(side) = self.side_view_mut(kind) else {
            return;
        };
        let mut files = std::mem::take(&mut side.draft.pending_files);
        std::mem::swap(&mut self.pending_files, &mut files);
        self.attach_files_to_row(paths, cx);
        std::mem::swap(&mut self.pending_files, &mut files);
        if let Some(side) = self.side_view_mut(kind) {
            side.draft.pending_files = files;
        }
    }

    /// Escape in a view's composer takes the files waiting there away, then the reply. False when it holds neither or
    /// has no focus.
    pub(super) fn side_composer_escape(&mut self, window: &gpui::Window, cx: &mut Context<Self>) -> bool {
        let Some(side) = self.side_views_mut().find(|side| {
            (!side.draft.pending_files.is_empty() || side.draft.replying.is_some())
                && gpui::Focusable::focus_handle(side.composer.read(cx), cx).is_focused(window)
        }) else {
            return false;
        };
        if side.draft.pending_files.is_empty() {
            side.draft.replying = None;
        } else {
            side.draft.pending_files.clear();
        }
        cx.notify();
        true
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
        guild: Id,
        channel: Id,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, AnyElement)> {
        if self
            .popout_chat
            .as_ref()
            .is_none_or(|view| view.channel != channel)
        {
            // A voice channel's chat names it without the hash, as the docked chat's composer does.
            let name = self
                .stores
                .guild(guild)
                .and_then(|known| known.channels.iter().find(|c| c.id == channel))
                .map(|c| c.name.clone())
                .unwrap_or_default();
            let placeholder = dc_intl::t!("8lzR/R", channel = name);
            let view = self.new_side_view(SideKind::Popout, channel, placeholder, width, cx);
            self.popout_chat = Some(view);
        }
        if let Some(view) = self.popout_chat.as_mut() {
            view.width = width;
        }
        self.side_view_body(SideKind::Popout, cx)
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
            self.popout_chat = None;
        }
    }

    /// The popped-out window closed (its X or `close_call_popout`): its chat view goes at once, not at the main
    /// window's next draw, with what pointed into it: an edit of one of its messages and the emoji picker writing into
    /// its composer.
    pub(super) fn drop_popout_chat(&mut self) {
        let Some(view) = self.popout_chat.take() else {
            return;
        };
        let edits_here = self.editing.as_ref().is_some_and(|(id, _)| {
            self.stores
                .messages
                .get(&view.channel)
                .is_some_and(|list| list.iter().any(|known| known.id == *id))
        });
        if edits_here {
            self.clear_editing();
        }
        if self.picker_field.as_ref() == Some(&view.composer) {
            self.picker_field = None;
            self.picker = None;
        }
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

    /// Module 218461 `eP` reads the thread open beside the chat as it reads the chat: the window focused and in
    /// front with nothing over it, and the thread's list at its bottom.
    pub(super) fn read_side_thread(&mut self, active: bool, cx: &mut Context<Self>) {
        let Some(side) = self.thread_side.as_mut() else {
            return;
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
            return;
        }
        self.read_side_view(SideKind::Thread, cx);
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
        self.thread_side = None;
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
        if let Some(guild) = self.guild_of_channel(id).or(self.guild) {
            self.select(guild, Some(id));
        }
        self.thread_side = None;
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

    /// What the view's text area allows in its own channel (`chat_input`), whatever the main window has open.
    fn side_chat_input(&mut self, kind: SideKind) -> Option<dc_state::permissions::ChatInput> {
        self.with_side_rows(kind, |this| this.chat_input())
            .flatten()
    }

    /// Whether the view's composer is read-only, as the chat's is without Send Messages (`composer_disabled`).
    pub(super) fn side_input_disabled(&mut self, kind: SideKind) -> bool {
        self.side_chat_input(kind)
            .is_some_and(|input| input.disabled)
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

    /// Runs `f` with the view's channel and rows standing in for the chat's, and the message width of the view.
    fn with_side_rows<R>(&mut self, kind: SideKind, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let side = self.side_view_mut(kind)?;
        let channel = side.channel;
        let view_width = side.width;
        let side_line = side.unread_from;
        let mut rows = std::mem::take(&mut side.rows);
        std::mem::swap(&mut self.rows, &mut rows);
        let chat = self.channel.replace(channel);
        let line = side_line.map(|acked| (channel, acked));
        let chat_line = std::mem::replace(&mut self.unread_from, line);
        // The channel's server stands in too: a popped-out call's channel need not be in the server open in the main
        // window, and its rows look up their members, roles and emoji there.
        let server = self.guild;
        if let Some(guild) = self.guild_of_channel(channel) {
            self.guild = Some(guild);
        }
        let width = self.content_width;
        self.content_width = view_width - 2. - 112.;
        let prev_side = self.side_view_rendering.replace(true);
        let out = f(self);
        self.side_view_rendering.set(prev_side);
        self.content_width = width;
        self.guild = server;
        self.channel = chat;
        self.unread_from = chat_line;
        std::mem::swap(&mut self.rows, &mut rows);
        if let Some(side) = self.side_view_mut(kind) {
            side.rows = rows;
        }
        Some(out)
    }

    /// Rebuilds a view's rows when its channel's messages changed since they were last built.
    pub(super) fn refresh_side_view(&mut self, kind: SideKind) {
        let Some(side) = self.side_view(kind) else {
            return;
        };
        let channel = side.channel;
        let before = side.built_from;
        let Some((first, last, messages, old_last_now)) =
            self.stores.messages.get(&channel).map(|messages| {
                let old_last_now = before
                    .and_then(|built| messages.get(built.messages.checked_sub(1)?))
                    .map(|m| m.id);
                (
                    messages.first().map_or(0, |m| m.id),
                    messages.last().map_or(0, |m| m.id),
                    messages.len(),
                    old_last_now,
                )
            })
        else {
            return;
        };
        if before.is_some_and(|built| {
            (built.first, built.last, built.messages) == (first, last, messages)
        }) {
            return;
        }
        // Where a view scrolled up is, found by id before the rows change under it.
        let kept = place(&side.list, &side.row_ids);
        self.with_side_rows(kind, |this| this.rebuild_rows_only());
        let ids = self.side_view(kind).map_or_else(Vec::new, |side| {
            row_ids(
                &side.rows,
                self.stores.messages.get(&channel).map_or(&[][..], Vec::as_slice),
            )
        });
        if let Some(side) = self.side_view_mut(kind) {
            let now = Built {
                first,
                last,
                messages,
                rows: side.rows.len(),
            };
            match list_change(before, now, old_last_now) {
                ListChange::Keep => {}
                ListChange::Append { from, count } => side.list.splice(from..from + 1, count),
                ListChange::Reset(rows) => {
                    side.list.reset(rows);
                    // A view scrolled up keeps its place (the chat's `restore_scroll_anchor`).
                    if let Some(at) = kept.and_then(|kept| place_offset(&ids, kept)) {
                        side.list.scroll_to(at);
                    }
                }
            }
            // The first rows that draw messages land on the first one after the ack, or stay at the bottom when
            // none is after it.
            if let Some(line) = side.land_after
                && ids.iter().any(|id| *id != 0)
            {
                side.land_after = None;
                if let Some(row) = ids.iter().position(|id| *id > line) {
                    side.list.scroll_to(gpui::ListOffset {
                        item_ix: row,
                        offset_in_item: px(0.),
                    });
                }
            }
            side.built_from = Some(now);
            side.row_ids = ids;
        }
    }

    /// One of a view's rows, drawn by the chat's row renderer.
    fn side_view_row(
        &mut self,
        kind: SideKind,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.with_side_rows(kind, |this| this.row(index, cx))
            .unwrap_or_else(|| gpui::div().into_any_element())
    }

    /// A view's messages and its composer (with its reply bar and files), under whatever header its place gives it.
    fn side_view_body(
        &mut self,
        kind: SideKind,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, AnyElement)> {
        self.refresh_side_view(kind);
        // Module 989161 `nS`, as the chat's composer: without Send Messages the text area is read-only, shows `IYKTTc`
        // (unless a lurker previews), and its buttons go.
        let input = self.side_chat_input(kind);
        let disabled = input.is_some_and(|input| input.disabled);
        let shows_disabled = input.is_some_and(|input| input.shows_disabled());
        let side = self.side_view(kind)?;
        let placeholder = if shows_disabled {
            dc_intl::t("IYKTTc").to_owned()
        } else {
            side.placeholder.clone()
        };
        side.composer.update(cx, |composer, _| {
            composer.set_placeholder(placeholder.clone());
            composer.set_disabled(disabled);
        });
        let text_cursor = if shows_disabled {
            gpui::CursorStyle::OperationNotAllowed
        } else if disabled {
            gpui::CursorStyle::Arrow
        } else {
            gpui::CursorStyle::IBeam
        };
        let side = self.side_view(kind)?;
        let channel = side.channel;
        let can_upload = !disabled && self.can_attach_files_for(self.guild_of_channel(channel), channel);
        let replying = side.draft.replying.clone();
        let ping = side.draft.reply_ping;
        let files: Vec<(usize, String)> = side
            .draft
            .pending_files
            .iter()
            .enumerate()
            .map(|(index, pending)| (index, pending.name.clone()))
            .collect();
        let side_list = side.list.clone();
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
        let rows = gpui::div()
            .relative()
            .size_full()
            .child(rows)
            .children(stuck_strip);
        let side = self.side_view(kind)?;
        let composer = side.composer.clone();
        // The reply bar over the text area, as the chat composer's (`8E4GxS` "Replying to {userHook}", 36px on
        // `--background-surface-higher`), and the files waiting to go.
        let own_id = self.stores.current_user.as_ref().map(|me| me.id);
        let reply_bar = replying.map(|message| {
            let own = own_id == Some(message.author.id);
            gpui::div()
                .h(px(36.))
                .relative()
                .rounded_t(px(8.))
                .map(reply_bar_fill)
                .flex()
                .items_center()
                .pl(px(16.))
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-default"))
                // `text_rE8-46` in the `1fr` column of `replyBar_rE8-46`: `overflow: hidden; text-overflow: ellipsis;
                // white-space: nowrap`: the whole line is one run of text, cut at its end before the mention toggle.
                .child(
                    gpui::div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .child(reply_label(
                            message.author.display_name(),
                            None,
                            self.name_font(&message.author),
                        )),
                )
                .children((!own).then(|| {
                    gpui::div()
                        .flex()
                        .items_center()
                        .child(
                            gpui::div()
                                .id(kind.id(Part::ReplyPing))
                                .px(px(12.))
                                .py(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(600.))
                                .text_color(color(if ping {
                                    "--text-link"
                                } else {
                                    "--text-muted"
                                }))
                                .child(
                                    gpui::div()
                                        .w(px(16.))
                                        .text_size(px(16.))
                                        .line_height(px(16.))
                                        .child("@"),
                                )
                                .child(if ping {
                                    dc_intl::t("p9jC2r")
                                } else {
                                    dc_intl::t("U7f3bK")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(side) = this.side_view_mut(kind) {
                                        side.draft.reply_ping = !side.draft.reply_ping;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            gpui::div()
                                .w(px(1.))
                                .h(px(20.))
                                .bg(color("--border-subtle")),
                        )
                }))
                .child(
                    gpui::div()
                        .id(kind.id(Part::ReplyClose))
                        .w(px(40.))
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(color("--interactive-text-default"))
                        .hover(|style| style.text_color(color("--interactive-text-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(side) = this.side_view_mut(kind) {
                                side.draft.replying = None;
                            }
                            cx.notify();
                        }))
                        .child(
                            gpui::svg()
                                .path("icons/reply_close.svg")
                                .size(px(16.))
                                .flex_none(),
                        ),
                )
        });
        let tray = (!files.is_empty()).then(|| {
            gpui::div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .p(px(8.))
                .children(files.into_iter().map(|(index, name)| {
                    gpui::div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .bg(color("--background-surface-higher"))
                        .text_size(px(14.))
                        .text_color(color("--text-default"))
                        .child(name)
                        .child(
                            gpui::div()
                                .id((kind.id(Part::FileRemove), index))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(side) = this.side_view_mut(kind)
                                        && index < side.draft.pending_files.len()
                                    {
                                        side.draft.pending_files.remove(index);
                                    }
                                    cx.notify();
                                }))
                                .child(icon("modal_close", 12., "--interactive-text-default")),
                        )
                }))
        });
        let no_content = disabled
            || (composer.read(cx).text().is_empty() && side.draft.pending_files.is_empty());
        let send = self.composer_send_button(
            kind.id(Part::Send),
            no_content,
            move |this, cx| {
                if let Some(side) = this.side_view(kind) {
                    let composer = side.composer.clone();
                    composer.update(cx, |editor, cx| editor.submit(cx));
                }
            },
            cx,
        );
        // `form_z_gUBg` of the panel: `--space-xs` in, over the list's last 16px; the 58px text area with the attach button,
        // the text, and Emoji and Apps (the narrow text area keeps only those two, as module 989161 condenses it).
        let inset = self.ui_density().space_xs();
        let composer_bar =
            gpui::div()
                .flex_none()
                .mt(px(-16.))
                .px(px(inset))
                .pb(px(inset))
                .children(reply_bar)
                .children(tray)
                .child(
                    gpui::div()
                        .id((kind.id(Part::Composer), channel as usize))
                        .min_h(px(58.))
                        .rounded(px(8.))
                        .bg(color("--chat-background-default"))
                        .border_1()
                        .border_color(color("--background-mod-subtle"))
                        .flex()
                        .items_start()
                        .pl(px(11.))
                        .pr(px(12.))
                        .cursor(text_cursor)
                        .when(can_upload, |bar| {
                            bar.child(
                                gpui::div()
                                    .id(kind.id(Part::Attach))
                                    .mt(px(12.))
                                    .size(px(32.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pick_side_files(kind, cx)
                                    }))
                                    .child(icon("attach", 20., "--interactive-text-default")),
                            )
                        })
                        .child(
                            gpui::div()
                                // `.sansAttachButton_2x8-Qn`: with no attach button the text starts 15px in.
                                .ml(px(if !can_upload { 15. - 11. } else { 20. }))
                                .flex_1()
                                .min_w(px(0.))
                                .py(px(17.))
                                // The read-only text area draws no field (no caret, no text cursor), only its
                                // placeholder, one line cut with an ellipsis, as the chat's.
                                .when(!disabled, |text| text.child(composer.clone()))
                                .when(disabled, |text| {
                                    text.child(
                                        gpui::div()
                                            .w_full()
                                            .truncate()
                                            .text_size(px(crate::editor::FONT_SIZE))
                                            .line_height(px(crate::editor::LINE_HEIGHT))
                                            .text_color(super::message_placeholder())
                                            .child(placeholder),
                                    )
                                }),
                        )
                        .child(
                            gpui::div()
                                .mt(px(12.))
                                .flex()
                                .gap(px(8.))
                                .when(!disabled, |bar| {
                                    bar.child({
                                        // The emoji picker writes into this view's field, as it does for an edit box.
                                        let field = composer;
                                        gpui::div()
                                    .id(kind.id(Part::Emoji))
                                    .size(px(32.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .rounded(px(8.))
                                    .hover(|style| {
                                        style.bg(color("--interactive-background-selected"))
                                    })
                                    .on_click(cx.listener(
                                        move |this, event: &gpui::ClickEvent, window, cx| {
                                            let at = event.position();
                                            this.picker_field = Some(field.clone());
                                            this.open_picker(
                                                super::picker::Target::Field,
                                                gpui::point(at.x, at.y - px(24.)),
                                                window,
                                                cx,
                                            );
                                        },
                                    ))
                                    .children(
                                        self.images
                                            .get("emoji_button")
                                            .cloned()
                                            .map(|image| gpui::img(image).size(px(20.))),
                                    )
                                    })
                                    .child(
                                        gpui::div()
                                            .size(px(32.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon("apps", 20., "--interactive-text-default")),
                                    )
                                })
                                .children(send),
                        ),
                );
        Some((rows.into_any_element(), composer_bar.into_any_element()))
    }

    /// The panel: the thread's header (icon, name, Notification Settings, More, Close), its messages and its composer.
    pub(super) fn thread_side_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (rows, composer_bar) = self.side_view_body(SideKind::Thread, cx)?;
        self.thread_side.as_mut()?.drawn = true;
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
        let tool = |id: &'static str, name: &'static str| {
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
                .child(icon(name, 20., "--text-muted").group_hover(id, |style| {
                    style.text_color(color("--interactive-text-default"))
                }))
        };
        // `container_ybUK7Z` of the panel: 49px with the 16px start padding; the icon, 9px, the name (`H2`, 16px / 24px
        // medium); the toolbar's 8px padding and 8px gaps between its three 32px buttons.
        let layout = super::theme_layout();
        let header = gpui::div()
            .h(px(super::channel_header_height()))
            .flex_none()
            .pl(px(15.))
            .pr(px(self.title_clearance(8., 0.)))
            .when(layout.is_none(), |header| {
                header
                    .border_b_1()
                    .border_color(color("--background-mod-subtle"))
            })
            .flex()
            .items_center()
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
        // `resizeHandle_FrbQJp`: the 8px between the chat and the panel drags the panel's width.
        let handle = gpui::div()
            .id("thread-side-resize")
            .group("thread-side-resize")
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
                    if let Some(side) = this.thread_side.as_mut() {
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
                        bar.group_hover("thread-side-resize", |s| {
                            s.bg(color("--background-mod-strong"))
                        })
                    }),
            );
        if let Some(layout) = layout {
            let body = gpui::div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(gpui::div().flex_1().min_h(px(0.)).child(rows))
                .child(composer_bar);
            return Some(
                super::theme_side_chat(layout, width, header, body)
                    .id("thread-side")
                    .relative()
                    .when(float, |this| this.occlude().absolute().top_0().right_0())
                    .child(handle)
                    .into_any_element(),
            );
        }
        // The handle sits outside the panel's clip, over the gap before it.
        let panel = gpui::div()
            .id("thread-side")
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
            .child(header)
            .child(gpui::div().flex_1().min_h(px(0.)).child(rows))
            .child(if self.stores.can_send_messages_to(thread) {
                composer_bar.into_any_element()
            } else {
                self.read_only_composer()
            });
        Some(
            gpui::div()
                .relative()
                .h_full()
                .flex_none()
                .when(float, |this| this.absolute().top_0().right_0())
                .child(panel)
                .child(handle)
                .into_any_element(),
        )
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
                    .child(thread.name.clone()),
            )
            .children(owner.map(|(id, owner)| {
                gpui::div()
                    .mb(px(2.))
                    .flex()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child("Started by\u{a0}")
                    .child(
                        gpui::div()
                            .font_weight(FontWeight(600.))
                            .text_color(self.guild_author_color(id, "--text-strong"))
                            .child(owner),
                    )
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
        Built, ListChange, SideDraft, SideKind, action_channel, dragged_width, floating,
        keeps_popout_chat, list_change, reply_line_from, reply_view,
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
        assert_eq!(reply_view(panel(), thread, false), Some(SideKind::Thread));
        assert_eq!(reply_view(panel(), parent, false), None);
        assert_eq!(reply_view(None, thread, false), None);
    }

    #[test]
    fn a_view_draft_takes_a_reply_and_sends_it_once() {
        let (guild, thread) = (Some(5), 20);
        let theirs = dc_state::Message::from_value(&serde_json::json!({
            "id": "2",
            "channel_id": thread.to_string(),
            "author": { "id": "3", "username": "someone" },
            "timestamp": "2026-12-11T00:00:00.000Z",
            "content": "hi",
            "embeds": []
        }))
        .unwrap();
        // A fresh draft holds nothing.
        let mut draft = SideDraft::default();
        assert!(draft.replying.is_none() && draft.reply_ping && draft.pending_files.is_empty());
        draft.reply_to(theirs.clone(), true);
        assert!(draft.reply_ping);
        draft.reply_to(theirs.clone(), false);
        // Nothing goes without text or a file, and the reply stays.
        assert!(draft.take_send("  ", guild).is_none());
        assert!(draft.replying.is_some());
        let send = draft
            .take_send("hello", guild)
            .expect("a reply with text goes");
        assert_eq!(send.reply, Some((guild, theirs.id, false)));
        assert!(send.files.is_empty());
        // Sending clears the reply for the next message.
        assert!(draft.replying.is_none());
        assert!(draft.take_send("again", guild).unwrap().reply.is_none());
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
        assert_eq!(reply_view(kinds(), voice, true), Some(SideKind::Popout));
        assert_eq!(reply_view(kinds(), thread, false), Some(SideKind::Thread));
        assert_eq!(reply_view(kinds(), chat, false), None);
    }

    #[test]
    fn a_reply_goes_to_the_window_it_started_in_when_both_show_the_channel() {
        let voice = 30;
        // The main window's chat and the popped-out window's chat both show the call's channel.
        let kinds = || vec![(SideKind::Popout, voice)];
        // Started in the popped-out window: its chat's composer.
        assert_eq!(reply_view(kinds(), voice, true), Some(SideKind::Popout));
        // Started in the main window's chat: the chat's own composer, not the popped-out one.
        assert_eq!(reply_view(kinds(), voice, false), None);
    }

    #[test]
    fn new_messages_keep_the_scroll_and_anything_else_starts_at_the_end() {
        let built = |first, last, messages, rows| Built {
            first,
            last,
            messages,
            rows,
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
    use crate::{net::request_channel, ui::Root};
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
        let (requests, _queue) = request_channel();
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
