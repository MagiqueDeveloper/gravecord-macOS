//! One code path for every chat of the client. The main window's chat keeps its rows, its composer and its jumps on
//! [`Root`] itself; a chat beside it (a thread's panel, the popped-out call's chat, SidebarChat's panel and windows)
//! keeps its own in a [`SideView`].
//! [`Root::in_view`] puts a view's in the chat's place while something runs, so the composer, the message window and
//! what they open work in a view with the code the chat uses. The state that waits meanwhile is in `Root::parked`,
//! never in the view, so a view that closes while it stands in takes nothing of the chat with it.

use super::thread_side::{SideKind, SideView};
use super::{
    Root, Row, RowHeightEpoch, RowKey, autocomplete, drafts, jump, slash, threads, uploads,
};
use crate::editor::{Editor, EditorEvent};
use dc_state::{Id, Message};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, ListState, Pixels, ScrollHandle, SharedString,
    Window,
};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

/// The measured rows of a list, by row, and what they were measured for (`rebuild_rows`).
#[derive(Default)]
pub(super) struct RowCache {
    keys: Vec<Option<RowKey>>,
    heights: HashMap<RowKey, Pixels>,
    epoch: Option<RowHeightEpoch>,
    /// The placeholders of the channel's loading messages, picked at random once for it.
    skeleton: Option<super::chat_skeleton::Held>,
}

/// What a chat's composer holds besides its text, its files and its reply.
#[derive(Default)]
pub(super) struct Writing {
    pub(super) draft: drafts::ComposerDraft,
    pub(super) autocomplete: autocomplete::State,
    pub(super) slash: slash::State,
    sticker: Option<Id>,
    upload_scroll: ScrollHandle,
    composer_scroll: ScrollHandle,
    caret_seen: Rc<Cell<Option<(usize, usize)>>>,
    typing_sent: Option<Instant>,
}

/// A chat's place on `Root`: its rows and, for a full stand-in, its composer.
struct Chat {
    channel: Option<Id>,
    guild: Option<Id>,
    rows: Vec<Row>,
    list: ListState,
    cache: RowCache,
    unread_from: Option<(Id, Id)>,
    content_width: f32,
    jump: jump::JumpUi,
    composer: Option<Box<Composer>>,
}

struct Composer {
    editor: Entity<Editor>,
    files: Vec<uploads::Pending>,
    replying: Option<Message>,
    reply_ping: bool,
    focused: bool,
    /// The form of a new thread takes the place of the main window's composer only.
    new_thread: Option<threads::NewThread>,
    writing: Writing,
}

/// The chat whose place a view has taken, and which view.
pub(super) struct Parked {
    kind: SideKind,
    chat: Chat,
}

/// The view each layer a composer opens was opened from; `None` is the main window's chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct LayerViews {
    pub(super) picker: Option<SideKind>,
    pub(super) plus: Option<SideKind>,
    pub(super) too_long: Option<SideKind>,
    pub(super) poll: Option<SideKind>,
    pub(super) schedule: Option<SideKind>,
    pub(super) warning: Option<SideKind>,
    pub(super) attachment: Option<SideKind>,
    pub(super) gift: Option<SideKind>,
    /// The menu of the text area.
    pub(super) text: Option<SideKind>,
}

/// What the names of an element of `kind`'s view start with.
fn prefix(kind: SideKind) -> Cow<'static, str> {
    match kind {
        SideKind::Thread => "thread-side".into(),
        SideKind::Popout => "popout-chat".into(),
        SideKind::Sidebar => "sidebar-chat".into(),
        SideKind::Window(number) => format!("{WINDOW_PREFIX}{number}").into(),
    }
}

const WINDOW_PREFIX: &str = "chat-window-";

/// The name `key` has in `kind`'s copy of an element the chat draws too, made once.
fn named(kind: SideKind, key: &'static str) -> &'static str {
    thread_local! {
        static NAMES: RefCell<HashMap<(SideKind, &'static str), &'static str>> = RefCell::default();
        static KNOWN: RefCell<HashSet<&'static str>> = RefCell::default();
    }
    if KNOWN.with_borrow(|known| known.contains(key)) {
        return key;
    }
    NAMES.with_borrow_mut(|names| {
        *names.entry((kind, key)).or_insert_with(|| {
            let name: &'static str = Box::leak(format!("{}-{key}", prefix(kind)).into_boxed_str());
            KNOWN.with_borrow_mut(|known| known.insert(name));
            name
        })
    })
}

/// The chat whose message list the group of focus stops `name` is; `None` for another group.
pub(super) fn message_list_of(name: &str) -> Option<Option<SideKind>> {
    const LIST: &str = "messages";
    if name == LIST {
        return Some(None);
    }
    let view = name.strip_suffix(LIST)?.strip_suffix('-')?;
    if let Some(number) = view.strip_prefix(WINDOW_PREFIX) {
        return number
            .parse()
            .ok()
            .map(|number| Some(SideKind::Window(number)));
    }
    [SideKind::Thread, SideKind::Popout, SideKind::Sidebar]
        .into_iter()
        .find(|kind| prefix(*kind) == view)
        .map(Some)
}

/// `key` with the name of `kind`'s view before it, once.
fn name_in(kind: SideKind, key: SharedString) -> SharedString {
    let view = prefix(kind);
    if key.starts_with(view.as_ref()) {
        key
    } else {
        format!("{view}-{key}").into()
    }
}

impl Chat {
    /// What `side` shows, taken out of it; with `writing`, what its composer holds as well. The composer itself and
    /// the list stay readable there.
    fn of(side: &mut SideView, guild: Option<Id>, writing: bool) -> Self {
        Self {
            channel: Some(side.channel),
            guild,
            rows: std::mem::take(&mut side.rows),
            list: side.list.clone(),
            cache: std::mem::take(&mut side.cache),
            unread_from: side.unread_from.map(|acked| (side.channel, acked)),
            // The panel's border and a row's 72px and 40px insets.
            content_width: side.width - 2. - 112.,
            jump: std::mem::take(&mut side.jump),
            composer: writing.then(|| {
                let draft = std::mem::take(&mut side.draft);
                Box::new(Composer {
                    editor: side.composer.clone(),
                    files: draft.pending_files,
                    replying: draft.replying,
                    reply_ping: draft.reply_ping,
                    focused: side.composer_focus,
                    new_thread: None,
                    writing: std::mem::take(&mut side.writing),
                })
            }),
        }
    }

    /// Gives `side` back what [`Self::of`] took.
    fn give_back(self, side: &mut SideView) {
        side.rows = self.rows;
        side.cache = self.cache;
        side.jump = self.jump;
        if let Some(composer) = self.composer {
            side.draft.pending_files = composer.files;
            side.draft.replying = composer.replying;
            side.draft.reply_ping = composer.reply_ping;
            side.composer_focus = composer.focused;
            side.writing = composer.writing;
        }
    }

    /// What is left of a view that closed while the chat stood in its place again: its channel, with nothing in it.
    fn closed(&self) -> Self {
        Self {
            channel: self.channel,
            guild: self.guild,
            rows: Vec::new(),
            list: self.list.clone(),
            cache: RowCache::default(),
            unread_from: None,
            content_width: self.content_width,
            jump: jump::JumpUi::default(),
            composer: self.composer.as_ref().map(|composer| {
                Box::new(Composer {
                    editor: composer.editor.clone(),
                    files: Vec::new(),
                    replying: None,
                    reply_ping: true,
                    focused: false,
                    new_thread: None,
                    writing: Writing::default(),
                })
            }),
        }
    }
}

impl Root {
    /// The view standing in the chat's place with its composer.
    pub(super) fn view(&self) -> Option<SideKind> {
        self.parked
            .as_ref()
            .filter(|parked| parked.chat.composer.is_some())
            .map(|parked| parked.kind)
    }

    /// The view whose rows stand in for the chat's, with its composer or without it.
    pub(super) fn rows_view(&self) -> Option<SideKind> {
        self.parked.as_ref().map(|parked| parked.kind)
    }

    /// The channel the main window's chat shows, also while a view stands in its place.
    pub(super) fn main_channel(&self) -> Option<Id> {
        match &self.parked {
            Some(parked) => parked.chat.channel,
            None => self.channel,
        }
    }

    /// `key` as the view standing in names it: two composers on screen share no element id, hover state or anchor.
    pub(super) fn view_key(&self, key: &'static str) -> &'static str {
        self.view().map_or(key, |kind| named(kind, key))
    }

    /// [`Self::view_key`] for what the rows draw, which stand in without the composer.
    pub(super) fn rows_key(&self, key: &'static str) -> &'static str {
        self.rows_view().map_or(key, |kind| named(kind, key))
    }

    /// [`Self::view_key`] for a name made while drawing.
    pub(super) fn view_name(&self, key: SharedString) -> SharedString {
        match self.view() {
            None => key,
            Some(kind) => name_in(kind, key),
        }
    }

    /// The name of what a message row draws once for each message. A row of a chat that can show the main chat's channel
    /// once more takes its view's name, as the same message is then drawn twice.
    pub(super) fn copy_name(&self, key: SharedString) -> SharedString {
        match self.rows_view() {
            Some(kind @ (SideKind::Sidebar | SideKind::Window(_))) => name_in(kind, key),
            _ => key,
        }
    }

    /// [`Self::view_name`] and [`Self::copy_name`], for what a composer and a message row both draw.
    pub(super) fn row_name(&self, key: SharedString) -> SharedString {
        self.view_name(self.copy_name(key))
    }

    /// The composer of the main window's chat, also while a view stands in its place.
    pub(super) fn main_composer(&self) -> &Entity<Editor> {
        self.parked
            .as_ref()
            .and_then(|parked| parked.chat.composer.as_ref())
            .map_or(&self.composer, |composer| &composer.editor)
    }

    /// Whether the message rows being drawn or acted on are the copy that `view` has: a channel can be open in more
    /// than one chat, and what the pointer, a menu or an edit does to a message shows in the chat it was done in. A
    /// channel open once has one copy.
    pub(super) fn rows_are_of(&self, view: Option<SideKind>) -> bool {
        self.rows_view() == view || !self.shown_twice()
    }

    /// Whether another chat on screen shows the channel of the one standing in.
    fn shown_twice(&self) -> bool {
        let here = self.rows_view();
        let Some(channel) = self.channel else {
            return false;
        };
        (here.is_some() && self.main_channel() == Some(channel))
            || self.side_views().any(|side| {
                Some(side.kind) != here
                    && side.channel == channel
                    && (side.kind != SideKind::Sidebar || self.sidebar_chat_shown())
            })
    }

    /// Puts `side` on screen in the place of its kind, with the reply, the files and the sticker that wait for its
    /// channel. What it replaces goes as [`Self::drop_side_view`] says.
    pub(super) fn place_side_view(&mut self, mut side: SideView) {
        self.drop_side_view(side.kind);
        self.in_main(|this| {
            this.composer_draft
                .hand_over(side.channel, &mut side.writing.draft);
            match side.kind {
                SideKind::Thread => this.thread_side = Some(side),
                SideKind::Popout => this.popout_chat = Some(side),
                SideKind::Sidebar => this.sidebar_chat = Some(side),
                SideKind::Window(_) => this.chat_windows.push(side),
            }
            // Its messages may be here already, without their people and pictures.
            this.request_images();
        });
    }

    /// Closes the view of `kind`: its text is saved, what else its composer held waits for the channel, and what was
    /// opened from it closes. False when none is open.
    pub(super) fn drop_side_view(&mut self, kind: SideKind) -> bool {
        self.in_main(|this| {
            this.in_view(Some(kind), Self::leave_draft);
            let taken = match kind {
                SideKind::Thread => this.thread_side.take(),
                SideKind::Popout => this.popout_chat.take(),
                SideKind::Sidebar => this.sidebar_chat.take(),
                SideKind::Window(_) => this
                    .chat_windows
                    .iter()
                    .position(|side| side.kind == kind)
                    .map(|at| this.chat_windows.remove(at)),
            };
            let Some(mut side) = taken else {
                return false;
            };
            side.writing
                .draft
                .hand_over(side.channel, &mut this.composer_draft);
            this.close_layers_of(kind);
            // A recording of the channel stops and waits as its draft, as when the channel is left.
            this.voice_record_stop_leaving(this.channel);
            true
        })
    }

    fn close_layers_of(&mut self, kind: SideKind) {
        let here = |view: &mut Option<SideKind>| view.take_if(|view| *view == kind).is_some();
        let mut views = std::mem::take(&mut self.layer_views);
        if here(&mut views.picker) {
            self.picker = None;
            self.picker_field = None;
        }
        if here(&mut views.plus) {
            self.plus_menu = false;
        }
        if here(&mut views.too_long) {
            self.too_long = None;
        }
        if here(&mut views.poll) {
            self.poll = None;
        }
        if here(&mut views.schedule) {
            self.schedule.modal = None;
        }
        if here(&mut views.warning) {
            self.content_warning = None;
        }
        if here(&mut views.attachment) {
            self.modify_attachment = None;
        }
        if here(&mut views.gift) {
            self.gift_menu_open = false;
        }
        self.layer_views = views;
    }

    /// The view whose composer has the focus of `window`.
    pub(super) fn focused_view(&self, window: &Window, cx: &App) -> Option<SideKind> {
        self.side_views()
            .find(|side| side.composer.focus_handle(cx).is_focused(window))
            .map(|side| side.kind)
    }

    /// Whether `handle` is the composer of a view beside the chat.
    pub(super) fn is_view_composer(&self, handle: &FocusHandle, cx: &App) -> bool {
        self.side_views()
            .any(|side| side.composer.focus_handle(cx) == *handle)
    }

    /// Whether the Apps launcher of any chat's composer is open.
    pub(super) fn launcher_open(&self) -> bool {
        self.slash.launcher.is_some()
            || self
                .side_views()
                .any(|side| side.writing.slash.launcher.is_some())
    }

    /// Closes the Apps launcher of whichever composer has it open.
    pub(super) fn close_launcher(&mut self) -> bool {
        let mut closed = self.slash.launcher.take().is_some();
        for side in self.side_views_mut() {
            closed |= side.writing.slash.launcher.take().is_some();
        }
        closed
    }

    fn exchange(&mut self, chat: &mut Chat) {
        use std::mem::swap;
        swap(&mut self.channel, &mut chat.channel);
        swap(&mut self.guild, &mut chat.guild);
        swap(&mut self.rows, &mut chat.rows);
        swap(&mut self.list, &mut chat.list);
        swap(&mut self.row_keys, &mut chat.cache.keys);
        swap(&mut self.row_heights, &mut chat.cache.heights);
        swap(&mut self.row_heights_epoch, &mut chat.cache.epoch);
        swap(&mut self.chat_extra.skeleton, &mut chat.cache.skeleton);
        swap(&mut self.unread_from, &mut chat.unread_from);
        swap(&mut self.content_width, &mut chat.content_width);
        self.jump.swap_view(&mut chat.jump);
        let Some(composer) = chat.composer.as_deref_mut() else {
            return;
        };
        swap(&mut self.composer, &mut composer.editor);
        swap(&mut self.pending_files, &mut composer.files);
        swap(&mut self.replying, &mut composer.replying);
        swap(&mut self.reply_ping, &mut composer.reply_ping);
        swap(&mut self.new_thread, &mut composer.new_thread);
        composer.focused = self.composer_focus.replace(composer.focused);
        let writing = &mut composer.writing;
        swap(&mut self.composer_draft, &mut writing.draft);
        self.autocomplete.swap_view(&mut writing.autocomplete);
        self.slash.swap_view(&mut writing.slash);
        let staged = self.sticker_ui.take_staged();
        self.sticker_ui.set_staged(writing.sticker.take());
        writing.sticker = staged;
        swap(&mut self.upload_scroll, &mut writing.upload_scroll);
        swap(&mut self.composer_scroll, &mut writing.composer_scroll);
        swap(&mut self.composer_caret_seen, &mut writing.caret_seen);
        swap(&mut self.last_typing_sent, &mut writing.typing_sent);
    }

    /// Runs `f` with a view in the chat's place, or with the chat in its own for `None`: its channel, rows, list,
    /// jump and composer. `None` when the view is not open: what was asked of it is dropped, never done in the chat.
    pub(super) fn in_view<R>(
        &mut self,
        view: Option<SideKind>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        match view {
            None => Some(self.in_main(f)),
            Some(kind) if self.view() == Some(kind) => Some(f(self)),
            Some(kind) => self.stand_in(kind, true, f),
        }
    }

    /// Runs `f` with the view's channel and rows standing in for the chat's, and the message width of the view. The
    /// chat's composer stays.
    pub(super) fn with_side_rows<R>(
        &mut self,
        kind: SideKind,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if self
            .parked
            .as_ref()
            .is_some_and(|parked| parked.kind == kind)
        {
            return Some(f(self));
        }
        self.stand_in(kind, false, f)
    }

    fn stand_in<R>(
        &mut self,
        kind: SideKind,
        writing: bool,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        self.in_main(|this| {
            let channel = this.side_view(kind)?.channel;
            let guild = this.guild_shown_with(channel);
            let mut chat = Chat::of(this.side_view_mut(kind)?, guild, writing);
            this.exchange(&mut chat);
            this.parked = Some(Box::new(Parked { kind, chat }));
            let rendering = this.side_view_rendering.replace(true);
            let out = f(this);
            this.side_view_rendering.set(rendering);
            if let Some(parked) = this.parked.take() {
                let Parked { kind, mut chat } = *parked;
                this.exchange(&mut chat);
                if let Some(side) = this.same_side(kind, &chat) {
                    chat.give_back(side);
                }
            }
            Some(out)
        })
    }

    /// The server that stands in with `channel`, none with a private one: a view's channel need not be in the server
    /// open in the main window, and its rows look up their members, roles and emoji there.
    pub(super) fn guild_shown_with(&self, channel: Id) -> Option<Id> {
        let found = self.guild_of_channel(channel);
        let private = || {
            let mut known = self.stores.private_channels.iter();
            known.any(|known| known.id == channel)
        };
        if found.is_some() || private() {
            found
        } else {
            self.guild
        }
    }

    /// The open view `chat` was taken from.
    fn same_side(&mut self, kind: SideKind, chat: &Chat) -> Option<&mut SideView> {
        let channel = chat.channel;
        let editor = chat
            .composer
            .as_ref()
            .map(|composer| composer.editor.entity_id());
        self.side_view_mut(kind).filter(|side| {
            Some(side.channel) == channel && editor.is_none_or(|id| side.composer.entity_id() == id)
        })
    }

    /// Runs `f` with the main window's chat in its own place, whatever stands in it now.
    pub(super) fn in_main<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(parked) = self.parked.take() else {
            return f(self);
        };
        let Parked { kind, mut chat } = *parked;
        self.exchange(&mut chat);
        let closed = chat.closed();
        let writing = chat.composer.is_some();
        if let Some(side) = self.same_side(kind, &chat) {
            chat.give_back(side);
        }
        let rendering = self.side_view_rendering.replace(false);
        let out = f(self);
        self.side_view_rendering.set(rendering);
        let guild = closed.guild;
        let mut chat = match self.same_side(kind, &closed) {
            Some(side) => Chat::of(side, guild, writing),
            // The view closed meanwhile: what still runs for it acts on an empty view of its channel.
            None => closed,
        };
        self.exchange(&mut chat);
        self.parked = Some(Box::new(Parked { kind, chat }));
        out
    }

    /// Runs `f` in the chat that shows `channel`: the main window's chat first, then a view beside it. The main
    /// window's chat takes what no open chat shows.
    pub(super) fn in_chat_of<R>(
        &mut self,
        channel: Id,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let view = if self.main_channel() == Some(channel) {
            None
        } else {
            self.side_views()
                .find(|side| side.channel == channel)
                .map(|side| side.kind)
        };
        self.in_view(view, f)
    }

    /// Runs `f` in the chat the open picker belongs to. A view that stands in already keeps its place.
    pub(super) fn in_picker_view<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let view = match &self.picker {
            Some(_) if self.view().is_none() => self.layer_views.picker,
            _ => self.view(),
        };
        self.in_view(view, f)
    }

    /// Runs `f`, which draws a layer opened from `view`, when that layer belongs to the window being drawn (`window`,
    /// as [`SideKind::window`] names it).
    pub(super) fn layer_of<R>(
        &mut self,
        view: Option<SideKind>,
        window: Option<SideKind>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if view.and_then(SideKind::window) != window {
            return None;
        }
        self.in_view(view, f)
    }

    /// Whether the composer of `kind`'s view takes the focus on this frame, as the main one does in `sync_focus`: an
    /// emoji went into it from the picker, its reply ended or files were attached to it.
    pub(super) fn view_takes_focus(&mut self, kind: SideKind, cx: &App) -> Option<FocusHandle> {
        let asked = self
            .keys
            .pending_view_focus
            .take_if(|view| *view == kind)
            .is_some();
        let side = self.side_view_mut(kind)?;
        let now = (
            side.draft.replying.is_some(),
            side.draft.pending_files.len(),
        );
        let before = std::mem::replace(&mut side.seen, now);
        let returns = asked || (before.0 && !now.0) || now.1 > before.1;
        let composer = side.composer.read(cx);
        (returns && !composer.is_disabled()).then(|| composer.focus_handle(cx))
    }

    /// Runs `f` with the rows of the chat `view` names in place, and the main window's composer.
    pub(super) fn with_rows_of<R>(
        &mut self,
        view: Option<SideKind>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        match view {
            None => Some(self.in_main(f)),
            Some(kind) => self.with_side_rows(kind, f),
        }
    }

    /// The chat the message being edited is in.
    pub(super) fn editing_view(&self, cx: &App) -> Option<SideKind> {
        let message = self.editing.as_ref().map(|(message, _)| *message)?;
        let channel = self.message_channel(message);
        self.editing_in
            .filter(|kind| {
                self.side_view(*kind)
                    .is_some_and(|side| Some(side.channel) == channel)
            })
            .or_else(|| self.view_of_message(message, cx))
    }

    /// Runs `f` for the main window's chat and for every view open beside it.
    pub(super) fn each_chat(&mut self, mut f: impl FnMut(&mut Self)) {
        self.in_main(&mut f);
        for kind in self.side_kinds() {
            self.in_view(Some(kind), &mut f);
        }
    }

    /// Runs `f` in every view beside the chat that shows `channel`.
    pub(super) fn each_side_view_of(&mut self, channel: Id, mut f: impl FnMut(&mut Self)) {
        for kind in self.side_kinds() {
            if self
                .side_view(kind)
                .is_some_and(|side| side.channel == channel)
            {
                self.in_view(Some(kind), &mut f);
            }
        }
    }

    /// `cx.listener` for what a composer draws and opens: the handler runs in the view it was made in.
    pub(super) fn on_view<E, F>(
        &self,
        cx: &Context<Self>,
        f: F,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static + use<E, F>
    where
        E: ?Sized + 'static,
        F: Fn(&mut Self, &E, &mut Window, &mut Context<Self>) + 'static,
    {
        Self::listener_in(self.view(), cx, f)
    }

    /// [`Self::on_view`] for what a message row draws: rows are drawn with the chat's composer in place.
    pub(super) fn on_row<E, F>(
        &self,
        cx: &Context<Self>,
        f: F,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static + use<E, F>
    where
        E: ?Sized + 'static,
        F: Fn(&mut Self, &E, &mut Window, &mut Context<Self>) + 'static,
    {
        Self::listener_in(self.rows_view(), cx, f)
    }

    fn listener_in<E, F>(
        view: Option<SideKind>,
        cx: &Context<Self>,
        f: F,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static + use<E, F>
    where
        E: ?Sized + 'static,
        F: Fn(&mut Self, &E, &mut Window, &mut Context<Self>) + 'static,
    {
        let root = cx.weak_entity();
        move |event, window, cx| {
            let _ = root.update(cx, |this, cx| {
                this.in_view(view, |this| f(this, event, window, cx));
            });
        }
    }

    /// The composer of `view` with its events wired: what is typed and sent there goes through the chat's own path.
    pub(super) fn wire_composer(
        view: Option<SideKind>,
        composer: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe(composer, move |this, composer, event, cx| {
            this.in_view(view, |this| {
                // A view opened on another channel since has a composer of its own.
                if this.composer == composer {
                    this.composer_event(event, cx);
                }
            });
        })
        .detach();
        // The editor notifies on every edit and caret move; the suggestion list follows the word at the caret.
        cx.observe(composer, move |this, composer, cx| {
            this.in_view(view, |this| {
                if this.composer == composer {
                    this.draft_edited(cx);
                    this.refresh_autocomplete(false, cx);
                }
            });
        })
        .detach();
    }

    fn composer_event(&mut self, event: &EditorEvent, cx: &mut Context<Self>) {
        match event {
            EditorEvent::Submit(_) if self.screening_pending() => {}
            EditorEvent::Submit(content) if !self.can_send_here() => {
                self.composer.update(cx, |editor, cx| {
                    editor.set_text(content);
                    cx.notify();
                });
            }
            EditorEvent::Submit(_) if self.slash.pending.is_some() => self.submit_pending(cx),
            EditorEvent::Submit(content) => {
                if self.split_large_messages_submit(content, cx)
                    || self.scheduled_messages_submit(content, cx)
                    || self.hold_too_long(content, cx)
                    || self.hold_slowmode(content, cx)
                {
                    return;
                }
                self.last_typing_sent = None;
                self.send_typed(content.clone(), cx);
            }
            EditorEvent::Edited => {
                self.slash_composer_edited(cx);
                self.party_mode_on_type();
                let composer = self.composer.clone();
                if self.pref_on("chat_emoji_convert_emoticons", true)
                    && let Some(converted) = super::emoticons::convert(composer.read(cx).text())
                {
                    composer.update(cx, |editor, _| editor.set_text(&converted));
                }
                if !composer.read(cx).text().is_empty() {
                    self.notify_typing();
                }
            }
            EditorEvent::Cancel => {}
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod sidebar_tests;
#[cfg(all(test, feature = "capture"))]
mod view_tests;
