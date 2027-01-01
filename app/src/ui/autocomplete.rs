//! The composer's suggestion popup for `@`, `#`, `#!`, `:` and a first word `+:` (the reaction shortcut). The rules (what is offered, in which order, what
//! goes into the text) live in `dc_state::autocomplete`, ported from modules 84046, 31498, 997625 and 927659; the
//! rows and sizes are from `design/dom/channel/autocomplete-*-darker-cozy.json`.

use super::{Root, avatar_source, color, icon, picker, status_dot_sized};
use crate::editor::Editor;
use crate::net::Request;
use dc_state::autocomplete::{self as ac, ChannelHit, Global, HitKind, Kind, Trigger};
use dc_state::{Channel, Id, User, permissions};
use dc_tokens::emoji_data::EMOJIS;
use gpui::{
    AnyElement, App, Bounds, Context, Element, Entity, EntityId, Focusable, FontWeight,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, MouseButton, Pixels, Point,
    ScrollHandle, Size, Window, canvas, deferred, div, img, point, prelude::*, px, relative,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// `useRequestMembers`: the wait before asking the gateway, and how long an answer stays good.
const REQUEST_DELAY: Duration = Duration::from_millis(200);
const REQUEST_TTL: Duration = Duration::from_secs(60);
/// Emoji the list shows at most (`MAX_EMOJI_RESULTS` when stickers are off).
const EMOJI_LIMIT: usize = 50;
/// `spacing: 8` of `ReferencePositionLayer` in module 133746 (`alwaysUseLayer: true`).
const POPOUT_GAP: f32 = 8.;
/// Margin kept inside the window when nudging or flipping (`nudgeAlignIntoViewport`, module 133746).
const POPOUT_MARGIN: f32 = 8.;
/// `maxHeight` of a list attached to the composer (module 133746): 490px, or what a window `window` px tall leaves over
/// a composer of `composer` px (its text and the bars on it) less 120px. A window too small for that keeps two rows.
fn list_height(window: f32, composer: f32) -> f32 {
    if window <= 0. {
        return 490.;
    }
    (window - 120. - composer).clamp(62., 490.)
}

/// `.autocompletePopout_rg6La1` (`116815.74cb4903a839930c.css`, module 940169): `min-width: 430px; max-width: 800px`.
const POPOUT_MIN_WIDTH: f32 = 430.;
const POPOUT_MAX_WIDTH: f32 = 800.;
/// `small: true` on `oU.EDIT` (module 355622): `ei = W.autocomplete?.small ? 200 : ...` (module 133746).
const POPOUT_SMALL_MAX_HEIGHT: f32 = 200.;

/// Which text field an autocomplete list belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Composer,
    /// Inline message edit box (main chat, thread side panel, or popped-out call chat).
    Edit {
        message: Id,
        channel: Option<Id>,
        editor: Entity<Editor>,
    },
    /// Inbox scheduled-message inline edit box (`EditBox::Scheduled`, `91624.Nr` / `oU.EDIT` in module 713024).
    Scheduled {
        id: Id,
        channel: Option<Id>,
        editor: Entity<Editor>,
    },
}

impl Owner {
    pub(super) fn is_composer(&self) -> bool {
        matches!(self, Self::Composer)
    }

    pub(super) fn is_edit(&self) -> bool {
        matches!(self, Self::Edit { .. })
    }

    pub(super) fn is_scheduled(&self) -> bool {
        matches!(self, Self::Scheduled { .. })
    }

    fn matches_editor(&self, editor: &Entity<Editor>) -> bool {
        match self {
            Self::Composer => false,
            Self::Edit { editor: own, .. } | Self::Scheduled { editor: own, .. } => own == editor,
        }
    }

    fn editor(&self, root: &Root) -> Entity<Editor> {
        match self {
            Self::Composer => root.composer.clone(),
            Self::Edit { editor, .. } | Self::Scheduled { editor, .. } => editor.clone(),
        }
    }

    fn entity_id(&self, root: &Root) -> EntityId {
        match self {
            Self::Composer => root.composer.entity_id(),
            Self::Edit { editor, .. } | Self::Scheduled { editor, .. } => editor.entity_id(),
        }
    }

    fn channel(&self, root: &Root) -> Option<Id> {
        match self {
            Self::Composer => root.channel,
            Self::Edit { channel, .. } | Self::Scheduled { channel, .. } => *channel,
        }
    }

    fn guild(&self, root: &Root) -> Option<Id> {
        match self {
            Self::Composer => root.guild,
            Self::Edit { channel, .. } | Self::Scheduled { channel, .. } => {
                channel.and_then(|id| root.guild_of_channel(id))
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Entry {
    User {
        user: User,
        name: String,
    },
    Role {
        id: Id,
        name: String,
        color: u32,
    },
    Global(Global),
    Channel {
        hit: ChannelHit,
        secondary: String,
    },
    Emoji {
        item: picker::Item,
        name: String,
        insert: String,
        /// The server a custom emoji belongs to, named on the row's right side (module 927659).
        guild: Option<Id>,
    },
    /// A sticker the `:` list offers while "Show stickers in autocomplete results" is on (module 496533). The row's
    /// right side names the server or pack it belongs to.
    Sticker {
        sticker: dc_state::stickers::Sticker,
        source: String,
    },
}

impl Entry {
    /// What accepting the row puts in the text.
    fn markup(&self) -> String {
        match self {
            Self::User { user, .. } => ac::user_markup(user.id),
            Self::Role { id, .. } => ac::role_markup(*id),
            Self::Global(global) => global.text().to_owned(),
            Self::Channel { hit, .. } => ac::channel_markup(hit.id),
            Self::Emoji { insert, .. } => insert.clone(),
            // Choosing a sticker sends it; the text it replaces is removed.
            Self::Sticker { .. } => String::new(),
        }
    }
}

pub(super) struct Open {
    pub owner: Owner,
    pub trigger: Trigger,
    pub entries: Vec<Entry>,
    pub selected: usize,
    pub scroll: ScrollHandle,
}

#[derive(Default)]
pub(super) struct State {
    pub open: Option<Open>,
    /// The field that last drove autocomplete (so `GUILD_MEMBERS_CHUNK` refreshes the owner, not always the composer).
    owner: Option<Owner>,
    /// Escape hides the list until the text changes: the field and text it was hidden at.
    pub(super) hidden: Option<(EntityId, String)>,
    /// The field, text and caret the list was last built for.
    signature: Option<(EntityId, String, usize)>,
    /// `guild:query` (or `ids:...`) to when op 8 was asked, so a repeat inside a minute is skipped.
    searches: HashMap<String, Instant>,
    scheduled: Option<String>,
    /// The mention query the list is built for now.
    query: Option<String>,
    /// Module 717020 (`LegacyChatInputExplanationModal`): `"You're using the legacy chat input"` (`G9HG5O`).
    pub(super) legacy_explanation_modal: bool,
    /// The last list of people `@` can offer and what it was built from: typing reads it on every keystroke.
    candidates: std::cell::RefCell<Option<(CandidatesKey, Candidates)>>,
}

impl State {
    /// Exchanges what belongs to one composer (`Root::in_view`). The members asked for and the dialog about the legacy
    /// input are the client's.
    pub(super) fn swap_view(&mut self, other: &mut Self) {
        std::mem::swap(self, other);
        std::mem::swap(&mut self.searches, &mut other.searches);
        std::mem::swap(
            &mut self.legacy_explanation_modal,
            &mut other.legacy_explanation_modal,
        );
    }
}

/// The people `@` can offer, with the name each is ranked and shown by.
pub(super) type Candidates = std::rc::Rc<Vec<(User, Option<String>)>>;

/// What the list of people `@` can offer depends on. The stores only change through an update, which moves the
/// data revision, and a change of guild or channel moves it as well; the ids are kept anyway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CandidatesKey {
    revision: u64,
    plugins: u64,
    scope: super::plugin_hooks::universal_mention::MentionScope,
    guild: Option<Id>,
    channel: Option<Id>,
}

/// The cached list when it was built for `key`.
fn cached_candidates(
    cell: &std::cell::RefCell<Option<(CandidatesKey, Candidates)>>,
    key: CandidatesKey,
) -> Option<Candidates> {
    match &*cell.borrow() {
        Some((built_for, list)) if *built_for == key => Some(list.clone()),
        _ => None,
    }
}

/// One line of the popup: a title, a rule or a row (an index into `entries`).
enum Line {
    Heading(String),
    Divider,
    Row(usize),
}

/// The section title of module 496533 (`_`): the plain title without a query, or the "matching" one with the query
/// as the section types it (`getQuery`).
fn title(with_query: &str, without: &str, query: &str, typed: &str) -> String {
    if query.is_empty() {
        dc_intl::t(without).to_owned()
    } else {
        dc_intl::format(with_query, &[("prefix", dc_intl::Arg::from(typed))])
    }
}

fn lines(open: &Open) -> Vec<Line> {
    let query = &open.trigger.query;
    let users = open
        .entries
        .iter()
        .any(|entry| matches!(entry, Entry::User { .. }));
    let globals = open
        .entries
        .iter()
        .any(|entry| matches!(entry, Entry::Global(_)));
    let mut out = Vec::new();
    let mut last_group = None;
    for (index, entry) in open.entries.iter().enumerate() {
        let group = match entry {
            Entry::User { .. } => 0,
            Entry::Global(_) => 1,
            Entry::Role { .. } => 2,
            Entry::Channel { hit, .. } if hit.kind == HitKind::Voice => 3,
            Entry::Channel { .. } => 4,
            Entry::Emoji { .. } => 5,
            Entry::Sticker { .. } => 6,
        };
        if last_group != Some(group) {
            if last_group.is_some() && matches!(group, 1 | 2 | 6) {
                out.push(Line::Divider);
            }
            let heading = match group {
                // The mention section has one title (module 496533): Members, or Options when it lists no member but
                // global mentions, or Roles when it lists only roles; a rule parts the three groups.
                0..=2 if last_group.is_none() => Some(if users {
                    title("rPNimn", "9Oq93m", query, &format!("@{query}"))
                } else if globals {
                    title("pg0anB", "+1H47t", query, &format!("@{query}"))
                } else {
                    title("MLiD1e", "LPJmL/", query, &format!("@{query}"))
                }),
                // A voice channel's query keeps the `!` it starts with out of the title.
                3 => Some(title("rMUL3+", "CYnO4s", query, &format!("#!{query}"))),
                4 => Some(title("UhnmJD", "nIfr0Y", query, &format!("#{query}"))),
                // `REACTIONS`: "Add reaction +:query" (`getQuery`).
                5 if open.trigger.kind == Kind::Reaction => {
                    Some(title("o1Nmpc", "sMOuuS", query, &format!("+:{query}")))
                }
                5 => Some(title("ksAVYt", "sMOuuS", query, &format!(":{query}"))),
                6 => Some(title("uferGG", "fT+Yjp", query, &format!(":{query}"))),
                _ => None,
            };
            out.extend(heading.map(Line::Heading));
            last_group = Some(group);
        }
        out.push(Line::Row(index));
    }
    out
}

impl Root {
    /// Rebuilds the list for the word before the caret. Called from the composer's observer (`force == false`) and
    /// after `GUILD_MEMBERS_CHUNK` (`force == true`, where it refreshes whichever field owns the list).
    pub(super) fn refresh_autocomplete(&mut self, force: bool, cx: &mut Context<Self>) {
        let owner = if force {
            self.active_autocomplete_owner()
        } else {
            Owner::Composer
        };
        self.refresh_autocomplete_for(owner, force, cx);
    }

    /// Which field owns autocomplete right now, if its editor is still open; else the composer.
    fn active_autocomplete_owner(&self) -> Owner {
        let candidate = self
            .autocomplete
            .open
            .as_ref()
            .map(|open| &open.owner)
            .or(self.autocomplete.owner.as_ref());
        match candidate {
            Some(owner @ Owner::Edit { message, editor, .. })
                if self
                    .editing
                    .as_ref()
                    .is_some_and(|(id, current)| id == message && current == editor) =>
            {
                owner.clone()
            }
            Some(owner @ Owner::Scheduled { id, editor, .. })
                if self
                    .schedule
                    .edit
                    .as_ref()
                    .is_some_and(|edit| edit.id == *id && &edit.field == editor && !edit.saving) =>
            {
                owner.clone()
            }
            _ => Owner::Composer,
        }
    }

    /// Rebuilds the list for the word before the caret in `owner` (the composer or an edit box).
    pub(super) fn refresh_autocomplete_for(
        &mut self,
        owner: Owner,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if force {
            // A forced refresh follows new members (`GUILD_MEMBERS_CHUNK`), applied before the data revision moves.
            *self.autocomplete.candidates.borrow_mut() = None;
        }
        let editor = owner.editor(self);
        let editor_id = editor.entity_id();
        let (text, caret) = {
            let field = editor.read(cx);
            (field.text().to_owned(), field.collapsed_caret())
        };
        let guild_id = owner.guild(self);
        let channel_id = owner.channel(self);
        // The sticker rows need the pack list, which is otherwise fetched when the picker's tab opens.
        // Module 355622 `oU.EDIT` has no stickers.
        if owner.is_composer()
            && self.pref_on("chat_stickers_autocomplete", false)
            && !self.stores.stickers.has_loaded_packs()
            && self.requested.insert(super::stickers::PACKS_KEY.to_owned())
        {
            let _ = self.requests.send(crate::net::Request::Fetch {
                key: super::stickers::PACKS_KEY.to_owned(),
                route: super::stickers::PACKS_ROUTE.to_owned(),
            });
        }
        let signature = caret.map(|caret| (editor_id, text.clone(), caret));
        if !force && signature == self.autocomplete.signature {
            return;
        }
        self.autocomplete.signature = signature;
        self.autocomplete.owner = Some(owner.clone());
        if owner.is_composer() {
            if self.slash_convert(&text, cx) {
                return;
            }
            if self.slash.pending.is_some() {
                self.request_slash_autocomplete(cx);
            }
        }
        if self
            .autocomplete
            .hidden
            .as_ref()
            .is_none_or(|(hidden_id, hidden_text)| *hidden_id != editor_id || *hidden_text != text)
        {
            self.autocomplete.hidden = None;
        }
        let trigger = match (caret, &self.autocomplete.hidden) {
            (Some(caret), None) if owner.is_composer() => {
                ac::detect(&text, caret, guild_id.is_none())
                    // Not in the pinned client: BetterPlusReacts (`plugin_hooks/better_plus_reacts.rs`).
                    .or_else(|| super::plugin_hooks::better_plus_reacts_trigger(&text, caret))
            }
            (Some(caret), None) => ac::detect(&text, caret, guild_id.is_none())
                // Module 355622 `oU.EDIT`: no `commands`, no `autocomplete.addReactionShortcut`.
                .filter(|trigger| !matches!(trigger.kind, Kind::Command | Kind::Reaction)),
            _ => None,
        };
        let trigger = if owner.is_composer() {
            // `/` has its own list, with its own rail and rows.
            let slash_query = trigger
                .as_ref()
                .filter(|trigger| trigger.kind == Kind::Command)
                .map(|_| text[1..].to_lowercase());
            self.refresh_slash(slash_query.as_deref(), cx);
            trigger.filter(|trigger| trigger.kind != Kind::Command)
        } else {
            trigger
        };
        let previous = self.autocomplete.open.take();
        let prev_owner = previous.as_ref().map(|open| open.owner.clone());
        self.autocomplete.query = trigger
            .as_ref()
            .filter(|trigger| trigger.kind == Kind::Mention)
            .map(|trigger| trigger.query.clone());
        let Some(trigger) = trigger else {
            if let Some(prev_owner) = prev_owner {
                self.redraw_autocomplete_owner(&prev_owner, cx);
            }
            return;
        };
        let entries = match trigger.kind {
            Kind::Mention => self.mention_entries_for(guild_id, channel_id, &trigger.query),
            Kind::Channel => self.channel_entries_for(guild_id, &trigger.query, false),
            Kind::VoiceChannel => self.channel_entries_for(guild_id, &trigger.query, true),
            Kind::Emoji => {
                self.emoji_entries_for(guild_id, channel_id, &trigger.query, owner.is_composer())
            }
            Kind::Reaction if owner.is_composer() => {
                self.reaction_entries_for(guild_id, channel_id, &trigger.query)
            }
            Kind::Reaction | Kind::Command => Vec::new(),
        };
        self.request_autocomplete_images(&entries);
        if trigger.kind == Kind::Mention {
            self.schedule_member_search_for(guild_id, channel_id, &trigger.query, cx);
        }
        if entries.is_empty() {
            if let Some(prev_owner) = prev_owner {
                self.redraw_autocomplete_owner(&prev_owner, cx);
            }
            return;
        }
        let (selected, scroll) = match previous {
            Some(open)
                if open.owner == owner
                    && open.trigger.kind == trigger.kind
                    && open.trigger.query == trigger.query =>
            {
                (open.selected.min(entries.len() - 1), open.scroll)
            }
            _ => (0, ScrollHandle::new()),
        };
        let redraw_prev = prev_owner.filter(|prev| *prev != owner);
        self.autocomplete.open = Some(Open {
            owner: owner.clone(),
            trigger,
            entries,
            selected,
            scroll,
        });
        if let Some(prev) = redraw_prev {
            self.redraw_autocomplete_owner(&prev, cx);
        }
        self.redraw_autocomplete_owner(&owner, cx);
    }

    /// Redraws the composer, where the suggestion lists are drawn, and only what contains it. A notify of the main
    /// view would redraw every region with it, the message list included, on each keystroke while a list is open.
    pub(super) fn redraw_composer(&self, cx: &mut Context<Self>) {
        super::regions::wake_views(cx, &[self.composer.entity_id()]);
    }

    /// Redraws only the region or view that holds `owner`'s text field, leaving sibling regions cached.
    fn redraw_autocomplete_owner(&self, owner: &Owner, cx: &mut Context<Self>) {
        super::regions::wake_views(cx, &[owner.entity_id(self)]);
    }

    /// Clears all open autocomplete state (without waking a view; callers already redrawing use this).
    pub(super) fn clear_autocomplete_state(&mut self) {
        self.autocomplete.open = None;
        self.autocomplete.owner = None;
        self.autocomplete.hidden = None;
        self.autocomplete.signature = None;
        self.autocomplete.query = None;
    }

    /// Closes autocomplete if it belongs to a chat message edit box (`Owner::Edit`).
    pub(super) fn clear_edit_autocomplete(&mut self) {
        let owned = self
            .autocomplete
            .open
            .as_ref()
            .is_some_and(|open| open.owner.is_edit())
            || self
                .autocomplete
                .owner
                .as_ref()
                .is_some_and(Owner::is_edit);
        if owned {
            self.clear_autocomplete_state();
        }
    }

    /// Closes autocomplete if it belongs to a scheduled message edit box (`Owner::Scheduled`).
    pub(super) fn clear_scheduled_autocomplete(&mut self) {
        let owned = self
            .autocomplete
            .open
            .as_ref()
            .is_some_and(|open| open.owner.is_scheduled())
            || self
                .autocomplete
                .owner
                .as_ref()
                .is_some_and(Owner::is_scheduled);
        if owned {
            self.clear_autocomplete_state();
        }
    }

    /// Closes autocomplete when `editor` loses focus (module 31498 `shouldShow`: requires `focused`).
    pub(super) fn close_autocomplete_for_editor(
        &mut self,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) {
        let was_open = self
            .autocomplete
            .open
            .as_ref()
            .is_some_and(|open| open.owner.matches_editor(editor));
        let was_owner = self
            .autocomplete
            .owner
            .as_ref()
            .is_some_and(|owner| owner.matches_editor(editor));
        if was_open || was_owner {
            self.clear_autocomplete_state();
            if was_open {
                super::regions::wake_views(cx, &[editor.entity_id()]);
            }
        }
    }

    /// Closes any non-composer autocomplete when focus moves back to the composer.
    pub(super) fn close_stale_edit_autocomplete_on_composer_focus(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.autocomplete.open.as_ref()
            && !open.owner.is_composer()
        {
            let owner = open.owner.clone();
            self.clear_autocomplete_state();
            self.redraw_autocomplete_owner(&owner, cx);
        }
    }

    /// The channel `@` and `#` are about: the current one, or a thread's parent.
    pub(super) fn autocomplete_channel(&self) -> Option<Channel> {
        self.autocomplete_channel_for(self.guild, self.channel)
    }

    /// The channel `@` and `#` are about for `(guild_id, channel_id)`: the channel itself, or a thread's parent.
    fn autocomplete_channel_for(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
    ) -> Option<Channel> {
        let channel_id = channel_id?;
        let guild = guild_id.and_then(|id| self.stores.guild(id))?;
        if let Some(channel) = guild.channels.iter().find(|c| c.id == channel_id) {
            return Some(channel.clone());
        }
        let thread = guild.threads.iter().find(|t| t.id == channel_id)?;
        guild
            .channels
            .iter()
            .find(|channel| channel.id == thread.parent_id)
            .cloned()
    }

    /// The people `@` can offer, with the name each is ranked and shown by. Built once per change of the stores,
    /// the guild, the channel or the plugin settings: copying every member on each keystroke stalled typing in
    /// large servers.
    pub(super) fn mention_candidates(&self) -> Candidates {
        self.mention_candidates_for(self.guild, self.channel)
    }

    fn mention_candidates_for(&self, guild_id: Option<Id>, channel_id: Option<Id>) -> Candidates {
        let scope = super::plugin_hooks::universal_mention::scope();
        let key = CandidatesKey {
            revision: self.data_revision,
            plugins: crate::plugins::revision(),
            scope,
            guild: guild_id,
            channel: channel_id,
        };
        if let Some(list) = cached_candidates(&self.autocomplete.candidates, key) {
            return list;
        }
        let list = Candidates::new(self.build_mention_candidates_for(guild_id, channel_id, scope));
        *self.autocomplete.candidates.borrow_mut() = Some((key, list.clone()));
        list
    }

    fn build_mention_candidates_for(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
        scope: super::plugin_hooks::universal_mention::MentionScope,
    ) -> Vec<(User, Option<String>)> {
        let mut out: Vec<(User, Option<String>)> = Vec::new();
        if let Some(guild) = guild_id.and_then(|id| self.stores.guild(id)) {
            let channel = self.autocomplete_channel_for(guild_id, channel_id);
            for member in self.stores.members.of(guild.id) {
                if member.pending && !scope.bypass_channel_access {
                    continue;
                }
                if !scope.bypass_channel_access
                    && let Some(channel) = &channel
                    && !ac::member_can_view(guild, channel, member)
                {
                    continue;
                }
                out.push((member.user.clone(), member.shown_nick().map(str::to_owned)));
            }
        } else if let Some(dm) = channel_id.and_then(|id| {
            self.stores
                .private_channels
                .iter()
                .find(|dm| dm.id == id)
        }) {
            // `queryChannelUsers` in a DM or group DM: each recipient is ranked by the friend nickname given to
            // them (`RelationshipStore.getNickname`) as well as by their own names.
            for id in &dm.recipients {
                if let Some(user) = self.stores.users.get(id) {
                    out.push((user.clone(), self.nickname_for(*id).map(str::to_owned)));
                }
            }
        }
        super::plugin_hooks::universal_mention::append_extra_users(
            &mut out,
            &self.stores.users,
            &self.stores.private_channels,
            scope,
        );
        if let Some(me) = &self.stores.current_user
            && !out.iter().any(|(user, _)| user.id == me.id)
        {
            out.push((me.clone(), None));
        }
        out
    }

    fn mention_entries_for(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
        query: &str,
    ) -> Vec<Entry> {
        let guild = guild_id.and_then(|id| self.stores.guild(id));
        let candidates = self.mention_candidates_for(guild_id, channel_id);
        let users: Vec<usize> = if query.is_empty() {
            // `getRecentlyTalkedUsers`: authors of the channel's messages, newest first.
            let mut picked: Vec<usize> = Vec::new();
            if let Some(messages) = channel_id.and_then(|channel| self.stores.messages.get(&channel))
            {
                for message in messages.iter().rev() {
                    if picked.len() >= ac::LIMIT {
                        break;
                    }
                    if message.author.bot || message.webhook_id.is_some() {
                        continue;
                    }
                    if let Some(index) = candidates
                        .iter()
                        .position(|(user, _)| user.id == message.author.id)
                        && !picked.contains(&index)
                    {
                        picked.push(index);
                    }
                }
            }
            picked
        } else {
            let refs: Vec<(&User, Option<&str>)> = candidates
                .iter()
                .map(|(user, nick)| (user, nick.as_deref()))
                .collect();
            ac::rank_members(query, &refs, ac::LIMIT)
                .into_iter()
                .map(|ranked| ranked.index)
                .collect()
        };
        let everyone = self
            .autocomplete_channel_for(guild_id, channel_id)
            .is_some_and(|channel| self.can_in_channel(&channel, ac::MENTION_EVERYONE));
        let rules = ac::MentionRules {
            everyone,
            private: guild_id.is_none(),
        };
        let found = ac::mention_results(query, users, guild, rules);
        let mut entries = Vec::new();
        for index in found.users {
            let (user, nick) = &candidates[index];
            let name = self
                .smyn_first_name(
                    user,
                    guild_id,
                    super::plugin_hooks::show_me_your_name::Place::SearchAutocomplete,
                )
                .unwrap_or_else(|| {
                    // In a server the candidate's name is the server nickname; in a DM it is already the friend
                    // nickname, and the row looks the friend nickname up for anyone else the list holds.
                    let (server_nick, friend_nick) = match guild_id {
                        Some(_) => (nick.as_deref(), None),
                        None => (None, nick.as_deref().or(self.nickname_for(user.id))),
                    };
                    ac::user_row_name(user, server_nick, friend_nick, guild_id.is_some())
                });
            entries.push(Entry::User {
                user: user.clone(),
                name,
            });
        }
        let roles: Vec<Entry> = guild
            .map(|guild| {
                found
                    .roles
                    .iter()
                    .map(|&id| Entry::Role {
                        id,
                        name: guild.roles.get(&id).cloned().unwrap_or_default(),
                        color: guild.role_info.get(&id).map_or(0, |info| info.color),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let listed = entries.len() + roles.len() + found.globals.len();
        entries.extend(found.globals.into_iter().map(Entry::Global));
        // `@game` (while the games setting is on) and `@time` follow `@everyone` and `@here`.
        entries.extend(
            ac::extra_globals_with(
                query,
                listed,
                self.pref_on("chat_game_mentions_autocomplete", true),
                super::plugin_hooks::at_someone::at_someone_on(),
            )
            .into_iter()
            .map(Entry::Global),
        );
        // Module 496533's mention `renderResults`: members, then the global mentions, then the roles.
        entries.extend(roles);
        entries
    }

    fn channel_entries_for(&self, guild_id: Option<Id>, query: &str, voice: bool) -> Vec<Entry> {
        let Some(guild) = guild_id.and_then(|id| self.stores.guild(id)) else {
            return Vec::new();
        };
        let hits = ac::channel_results(
            guild,
            query,
            voice,
            self.stores.current_user.as_ref().map(|user| user.id),
            |channel| self.can_in_channel(channel, permissions::VIEW_CHANNEL),
        );
        hits.into_iter()
            .take(ac::LIMIT)
            .map(|hit| {
                let secondary = hit
                    .parent
                    .and_then(|parent| guild.channels.iter().find(|channel| channel.id == parent))
                    .map(|parent| parent.name.clone())
                    .unwrap_or_default();
                Entry::Channel { hit, secondary }
            })
            .collect()
    }

    /// `REACTIONS` of module 496533: with `addReactionShortcut` (the chat input), and Add Reactions here or a DM, the
    /// emoji for the query (`queryEmojiResults` with the reaction intention, at most 50, no stickers); an empty query
    /// finds none.
    fn reaction_entries_for(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
        query: &str,
    ) -> Vec<Entry> {
        let allowed = guild_id.is_none()
            || self
                .autocomplete_channel_for(guild_id, channel_id)
                .as_ref()
                .is_some_and(|channel| self.can_in_channel(channel, permissions::ADD_REACTIONS));
        if !allowed || query.is_empty() {
            return Vec::new();
        }
        self.emoji_entries_for(guild_id, channel_id, query, false)
    }

    /// Whether a message in the channel can carry a server's emoji: this server's, and every other server's with Nitro
    /// and USE_EXTERNAL_EMOJIS; an animated one with Nitro. Discord turns any other back into its `:name:`.
    pub(super) fn custom_emoji_rule(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
    ) -> impl Fn(Id, &dc_state::GuildEmoji) -> bool + use<> {
        let tier = self.account_premium();
        let channel_allows_external = guild_id.is_none()
            || self
                .autocomplete_channel_for(guild_id, channel_id)
                .as_ref()
                .is_none_or(|ch| self.can_in_channel(ch, permissions::USE_EXTERNAL_EMOJIS));
        // FakeNitro's emoji bypass lets the `CHAT` intention past the external, premium and animated checks of
        // `getEmojiUnavailableReason`; `preSend` then sends the ones the account may not use as links.
        let fake_nitro = super::plugin_hooks::fake_nitro::emoji_bypass();
        let external = fake_nitro
            || (tier.has(dc_state::premium::Feature::EmojisEverywhere) && channel_allows_external);
        let animated = fake_nitro || tier.has(dc_state::premium::Feature::AnimatedEmojis);
        move |guild, emoji| {
            emoji.available
                && (external || Some(guild) == guild_id)
                && (animated || !emoji.animated)
        }
    }

    fn emoji_entries_for(
        &self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
        query: &str,
        stickers: bool,
    ) -> Vec<Entry> {
        let now = picker::now_ms();
        let scores = self.emoji_frecency().scores(now);
        let tone = self.skin_tone();
        let wanted = ac::EmojiQuery::new(query);
        let mut found: Vec<(f64, String, Entry)> = Vec::new();
        for (index, emoji) in EMOJIS.iter().enumerate() {
            // Skin tone variants are the picker's; the list offers the base.
            if !emoji.diversity.is_empty() {
                continue;
            }
            if !super::plugin_hooks::whitelisted_emojis::allows_unicode_emoji(
                emoji.surrogates,
                emoji.names[0],
            ) {
                continue;
            }
            let Some(score) = emoji
                .names
                .iter()
                .filter(|name| wanted.matches(name))
                .map(|name| wanted.score(name, scores.get(emoji.names[0]).copied()))
                .reduce(f64::max)
            else {
                continue;
            };
            let shown = picker::toned(emoji, tone);
            found.push((
                score,
                emoji.names[0].to_owned(),
                Entry::Emoji {
                    item: picker::Item::Unicode(index as u16),
                    name: emoji.names[0].to_owned(),
                    insert: ac::unicode_markup(shown.surrogates),
                    guild: None,
                },
            ));
        }
        let usable = self.custom_emoji_rule(guild_id, channel_id);
        for guild in &self.stores.guilds {
            // Not in the pinned client: NoServerEmojis' `shouldSkip` (`plugin_hooks.rs`).
            if super::plugin_hooks::no_server_emojis_skip(guild.id, guild_id) {
                continue;
            }
            for emoji in guild.emojis.iter().filter(|emoji| usable(guild.id, emoji)) {
                if !wanted.matches(&emoji.name) {
                    continue;
                }
                let score = wanted.score(&emoji.name, scores.get(&emoji.id.to_string()).copied());
                found.push((
                    score,
                    emoji.name.clone(),
                    Entry::Emoji {
                        item: picker::Item::Custom {
                            id: emoji.id,
                            name: emoji.name.clone(),
                            animated: emoji.animated,
                        },
                        name: emoji.name.clone(),
                        insert: ac::custom_emoji_markup(&emoji.name, emoji.id, emoji.animated),
                        guild: Some(guild.id),
                    },
                ));
            }
        }
        found.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        // Not in the pinned client: FavoriteEmojiFirst sorts every match (`maxCount: Infinity`) with the favourites
        // first, then the list is cut where it was (`plugin_hooks.rs`).
        if let Some(favorites) = self.favorite_emoji_first() {
            let (first, rest): (Vec<_>, Vec<_>) =
                found.into_iter().partition(|(_, _, entry)| match entry {
                    Entry::Emoji { item, .. } => favorites.contains(item),
                    _ => false,
                });
            found = first.into_iter().chain(rest).collect();
        }
        // `queryResults` of module 496533: with stickers on, at most 10 emoji are searched and the list keeps
        // `max(6, 10 - stickers)` of them after `max(4, 8 - emoji)` stickers; off, 50 emoji.
        let stickers_on = stickers
            && self.pref_on("chat_stickers_autocomplete", false)
            && query.chars().count() > 1;
        let limit = if stickers_on { 10 } else { EMOJI_LIMIT };
        let mut emoji: Vec<Entry> = found
            .into_iter()
            .take(limit)
            .map(|(_, _, entry)| entry)
            .collect();
        if !stickers_on {
            return emoji;
        }
        let stickers = self.sticker_entries(query, 4.max(8usize.saturating_sub(emoji.len())));
        emoji.truncate(6.max(limit.saturating_sub(stickers.len())));
        emoji.extend(stickers);
        emoji
    }

    /// `queryStickers([query], true, [channel, sendable])`: the stickers this account can send here.
    fn sticker_entries(&self, query: &str, take: usize) -> Vec<Entry> {
        let now = picker::now_ms();
        self.stores
            .stickers
            .search(
                query,
                now,
                |tags| {
                    tags.split(',')
                        .filter_map(|tag| {
                            dc_tokens::emoji_by_name(tag.trim()).map(|e| e.surrogates.to_owned())
                        })
                        .collect()
                },
                |guild| self.stores.guild(guild).map(|guild| guild.name.clone()),
                |sticker| self.sticker_is_sendable(sticker),
            )
            .into_iter()
            .take(take)
            .map(|hit| {
                let source = match (hit.sticker.guild_id, hit.sticker.pack_id) {
                    (Some(guild), _) => self
                        .stores
                        .guild(guild)
                        .map(|guild| guild.name.clone())
                        .unwrap_or_default(),
                    (None, Some(pack)) => self
                        .stores
                        .stickers
                        .pack(pack)
                        .map(|pack| pack.name.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                Entry::Sticker {
                    sticker: hit.sticker,
                    source,
                }
            })
            .collect()
    }

    fn request_autocomplete_images(&mut self, entries: &[Entry]) {
        let mut sheet_cells = Vec::new();
        for entry in entries {
            match entry {
                Entry::User { user, .. } => {
                    let (key, url) = avatar_source(user);
                    self.request_image(key, url);
                }
                Entry::Sticker { sticker, .. } => self.request_sticker_art(sticker),
                Entry::Emoji { item, .. } => match item {
                    picker::Item::Custom { id, .. } => self.request_image(
                        item.image_key(0),
                        super::media_image::custom_reaction_emoji_url(*id, false, false),
                    ),
                    picker::Item::Unicode(index) => {
                        let key = item.image_key(0);
                        if picker::is_emoji_cell_key(&key) {
                            sheet_cells.push(key);
                        } else {
                            self.request_emoji_image(EMOJIS[usize::from(*index)].surrogates);
                        }
                    }
                },
                _ => {}
            }
        }
        if !sheet_cells.is_empty() {
            self.ensure_emoji_sheet();
            self.request_emoji_cells(sheet_cells);
        }
    }

    pub(super) fn request_open_autocomplete_emoji_cells(&mut self) {
        let Some(open) = self.autocomplete.open.as_ref() else {
            return;
        };
        let mut cells = Vec::new();
        let mut pictures = Vec::new();
        for entry in &open.entries {
            let Entry::Emoji {
                item: item @ picker::Item::Unicode(index),
                ..
            } = entry
            else {
                continue;
            };
            let key = item.image_key(0);
            if picker::is_emoji_cell_key(&key) {
                cells.push(key);
            } else {
                pictures.push(EMOJIS[usize::from(*index)].surrogates);
            }
        }
        for text in pictures {
            self.request_emoji_image(text);
        }
        if !cells.is_empty() {
            self.request_emoji_cells(cells);
        }
    }

    /// `useRequestMembers`: a query the loaded members may not cover goes to the gateway after 200 ms, once a minute
    /// per query; an empty query asks for the people who wrote in the channel instead. Answers arrive as
    /// `GUILD_MEMBERS_CHUNK` and refresh the list.
    fn schedule_member_search_for(
        &mut self,
        guild_id: Option<Id>,
        channel_id: Option<Id>,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(guild) = guild_id else {
            return;
        };
        let (key, user_ids) = if query.is_empty() {
            let ids = self.unknown_authors_in(guild, channel_id);
            if ids.is_empty() {
                return;
            }
            (
                format!("{guild}:ids:{}", channel_id.unwrap_or_default()),
                ids,
            )
        } else {
            (format!("{guild}:{query}"), Vec::new())
        };
        let fresh = self
            .autocomplete
            .searches
            .get(&key)
            .is_some_and(|asked| asked.elapsed() < REQUEST_TTL);
        if fresh || self.autocomplete.scheduled.as_deref() == Some(key.as_str()) {
            return;
        }
        self.autocomplete.scheduled = Some(key.clone());
        let query = query.to_owned();
        let view = self.view();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REQUEST_DELAY).await;
            let _ = this.update(cx, |this, _| {
                this.in_view(view, |this| {
                    this.autocomplete.scheduled = None;
                    // Only when the word is still the one that was asked for.
                    if this.autocomplete.query.as_deref() != Some(query.as_str()) {
                        return;
                    }
                    this.autocomplete.searches.insert(key, Instant::now());
                    let _ = this.requests.send(Request::GuildMembers {
                        guilds: vec![guild],
                        query,
                        limit: ac::LIMIT as u64,
                        user_ids,
                    });
                });
            });
        })
        .detach();
    }

    /// Authors of `channel_id`'s loaded messages whose member this session has not seen.
    fn unknown_authors_in(&self, guild: Id, channel_id: Option<Id>) -> Vec<u64> {
        let mut ids: Vec<u64> = Vec::new();
        for message in channel_id
            .and_then(|channel| self.stores.messages.get(&channel))
            .into_iter()
            .flatten()
        {
            if message.webhook_id.is_none()
                && self.stores.members.get(guild, message.author.id).is_none()
                && !ids.contains(&message.author.id)
            {
                ids.push(message.author.id);
            }
        }
        ids
    }

    /// Up, Down, Tab, Enter and Escape while the list is open for the focused field. True when the key was used.
    pub(super) fn autocomplete_key(
        &mut self,
        keys: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((owner, count, selected)) = self
            .autocomplete
            .open
            .as_ref()
            .map(|open| (open.owner.clone(), open.entries.len(), open.selected))
        else {
            return false;
        };
        if owner.is_composer() && self.composer_disabled() {
            return false;
        }
        let editor = owner.editor(self);
        if !editor.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let plain = !(keys.modifiers.control || keys.modifiers.alt || keys.modifiers.platform);
        match keys.key.as_str() {
            "up" if plain && !keys.modifiers.shift => {
                if let Some(open) = self.autocomplete.open.as_mut() {
                    open.selected = (open.selected + count - 1) % count;
                }
                self.scroll_autocomplete_to_selection();
            }
            "down" if plain && !keys.modifiers.shift => {
                if let Some(open) = self.autocomplete.open.as_mut() {
                    open.selected = (open.selected + 1) % count;
                }
                self.scroll_autocomplete_to_selection();
            }
            "tab" | "enter" if plain && !keys.modifiers.shift => {
                self.accept_autocomplete(selected, window, cx);
                return true;
            }
            "escape" if plain => {
                let text = editor.read(cx).text().to_owned();
                self.autocomplete.hidden = Some((editor.entity_id(), text));
                self.autocomplete.open = None;
            }
            _ => return false,
        }
        self.redraw_autocomplete_owner(&owner, cx);
        true
    }

    fn scroll_autocomplete_to_selection(&self) {
        let Some(open) = &self.autocomplete.open else {
            return;
        };
        let at = lines(open)
            .iter()
            .position(|line| matches!(line, Line::Row(index) if *index == open.selected));
        if let Some(at) = at {
            open.scroll.scroll_to_item(at);
        }
    }

    /// Puts the row's markup where the word was, with a space after it, and keeps typing in the owning field.
    pub(super) fn accept_autocomplete(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.autocomplete.open.take() else {
            return;
        };
        let Some(entry) = open.entries.get(index) else {
            return;
        };
        let owner = open.owner;
        let editor = owner.editor(self);
        if owner.is_composer()
            && let Entry::Sticker { sticker, .. } = entry
        {
            // `sendSticker` after `insertText("")`: the typed `:word` goes, the sticker is sent or staged.
            let id = sticker.id;
            let Trigger { start, end, .. } = open.trigger;
            self.composer.update(cx, |composer, cx| {
                composer.replace_range(start..end, "", cx);
            });
            self.choose_sticker(id, false, cx);
            let focus = self.composer.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        // `REACTIONS.onSelect`: `sendMessage("+:name:")`, which the send path's reaction rule takes.
        if owner.is_composer()
            && open.trigger.kind == Kind::Reaction
            && let Entry::Emoji { name, .. } = entry
        {
            // The typed pluses go with it: one in the pinned client, more with BetterPlusReacts.
            let pluses = self
                .composer
                .read(cx)
                .text()
                .get(open.trigger.start..)
                .unwrap_or("")
                .chars()
                .take_while(|ch| *ch == '+')
                .count()
                .max(1);
            let content = format!("{}:{name}:", "+".repeat(pluses));
            self.composer.update(cx, |composer, _| composer.clear_sent());
            self.last_typing_sent = None;
            self.send_typed(content, cx);
            let focus = self.composer.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let insert = format!("{} ", entry.markup());
        let Trigger { start, end, .. } = open.trigger;
        editor.update(cx, |field, cx| {
            field.replace_range(start..end, &insert, cx);
        });
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.redraw_autocomplete_owner(&owner, cx);
    }

    fn autocomplete_row(
        &self,
        index: usize,
        entry: &Entry,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (height_pad, content): (f32, AnyElement) = match entry {
            Entry::User { user, name } => {
                let (key, _) = avatar_source(user);
                // The account's own presence is its live status; others come from presences and member chunks.
                let status = if self
                    .stores
                    .current_user
                    .as_ref()
                    .is_some_and(|me| me.id == user.id)
                {
                    self.live_status().to_owned()
                } else {
                    self.stores.status(user.id).to_owned()
                };
                let avatar = div()
                    .relative()
                    .size(px(24.))
                    .flex_none()
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .overflow_hidden()
                            .children(
                                self.images
                                    .get(&key)
                                    .map(|image| img(image.clone()).size(px(24.)).rounded_full()),
                            ),
                    )
                    .child(status_dot_sized(
                        &status,
                        "--background-surface-high",
                        8.,
                        3.,
                    ));
                (
                    8.,
                    self.row_content(
                        Some(avatar.into_any_element()),
                        name,
                        None,
                        ac::user_row_tag(user).to_owned(),
                        selected,
                    ),
                )
            }
            Entry::Role {
                name, color: tint, ..
            } => (
                8.,
                self.row_content(
                    None,
                    &format!("@{name}"),
                    (*tint != 0).then_some(*tint),
                    dc_intl::tr("Notify users with this role who have permission to view this channel.")
                        .to_owned(),
                    selected,
                ),
            ),
            Entry::Global(global) => (
                8.,
                self.row_content(
                    None,
                    global.text(),
                    None,
                    global.description().to_owned(),
                    selected,
                ),
            ),
            Entry::Channel { hit, secondary } => {
                let name = match hit.kind {
                    HitKind::Voice => "channel_type_voice",
                    HitKind::Thread => "system_thread",
                    _ => "text_channel",
                };
                (
                    8.,
                    self.row_content(
                        Some(icon(name, 16., "--interactive-text-default").into_any_element()),
                        &hit.name,
                        None,
                        secondary.clone(),
                        selected,
                    ),
                )
            }
            Entry::Sticker { sticker, source } => (
                4.,
                self.row_content(
                    Some(
                        div()
                            .size(px(40.))
                            .flex_none()
                            .children(self.sticker_picture(sticker.id, 40.))
                            .into_any_element(),
                    ),
                    &sticker.name,
                    None,
                    source.clone(),
                    selected,
                ),
            ),
            Entry::Emoji {
                item, name, guild, ..
            } => {
                let image = self.emoji_preview(item, 0, 20., selected, false);
                let source = guild
                    .and_then(|guild| self.stores.guild(guild))
                    .map(|guild| guild.name.clone())
                    .unwrap_or_default();
                (
                    4.,
                    self.row_content(
                        Some(
                            div()
                                .h(px(23.))
                                .flex()
                                .items_center()
                                .child(image)
                                .into_any_element(),
                        ),
                        &format!(":{name}:"),
                        None,
                        source,
                        selected,
                    ),
                )
            }
        };
        div()
            .id(("autocomplete-row", index))
            .px(px(8.))
            .cursor_pointer()
            .child(
                div()
                    .px(px(8.))
                    .py(px(height_pad))
                    .rounded(px(3.))
                    .when(selected, |this| {
                        this.bg(color("--interactive-background-hover"))
                    })
                    .child(content),
            )
            .on_mouse_move(self.on_view(cx, move |this, _, _, cx| {
                if let Some(open) = this.autocomplete.open.as_mut()
                    && open.selected != index
                {
                    open.selected = index;
                    let owner = open.owner.clone();
                    this.redraw_autocomplete_owner(&owner, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                self.on_view(cx, move |this, _, window, cx| {
                    this.accept_autocomplete(index, window, cx);
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    fn row_content(
        &self,
        lead: Option<AnyElement>,
        primary: &str,
        tint: Option<u32>,
        secondary: String,
        _selected: bool,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .min_h(px(if secondary.is_empty() { 23. } else { 0. }))
            .gap(px(8.))
            .children(lead)
            .child(
                div()
                    .flex_none()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(400.))
                    .text_color(match tint {
                        Some(rgb) => gpui::rgb(rgb).into(),
                        None => gpui::Hsla::from(color("--interactive-text-active")),
                    })
                    .child(crate::emoji_font::name(primary.to_owned())),
            )
            .when(!secondary.is_empty(), |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .ml(px(8.))
                        .truncate()
                        .text_right()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(400.))
                        .text_color(color("--interactive-text-default"))
                        .child(crate::emoji_font::name(secondary)),
                )
            })
            .into_any_element()
    }

    /// Builds the popup card shared by both the attached composer popup and the floating edit-box layer.
    fn autocomplete_card(
        &self,
        open: &Open,
        max_height: f32,
        popout: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let children: Vec<AnyElement> = lines(open)
            .into_iter()
            .map(|line| match line {
                Line::Heading(text) => div()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(8.))
                    .child(
                        div()
                            .py(px(4.))
                            .text_size(px(14.))
                            .line_height(px(18.6667))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--interactive-text-default"))
                            .child(text),
                    )
                    .into_any_element(),
                Line::Divider => div()
                    .px(px(16.))
                    .h(px(17.))
                    .pt(px(8.))
                    .child(div().h(px(1.)).bg(color("--border-subtle")))
                    .into_any_element(),
                Line::Row(index) => {
                    self.autocomplete_row(index, &open.entries[index], index == open.selected, cx)
                }
            })
            .collect();
        // `.autocomplete_rg6La1` (`116815.74cb4903a839930c.css`): `border-radius: 5px; overflow: hidden;`
        // with `--shadow-border` and `--shadow-high`.
        let card = div()
            .id("autocomplete")
            .debug_selector(|| "autocomplete-popup".into())
            .occlude()
            .overflow_hidden()
            .rounded(px(5.))
            .bg(super::settings::client_theme::solid(
                "--background-surface-high",
            ))
            .when_some(
                super::theme_interactions::Popup::Autocomplete.surface(),
                |panel, surface| surface.paint(panel),
            )
            .shadow(vec![
                super::shadow_border(),
                gpui::BoxShadow {
                    color: gpui::hsla(0., 0., 0., 0.24),
                    offset: gpui::point(px(0.), px(12.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ]);
        if popout {
            // `.autocompletePopout_rg6La1` (`min-width: 430px; max-width: 800px`), `.autocompleteInner_rg6La1`
            // (`padding-bottom: 0`), `.scroller_rg6La1` (`padding-bottom: 8px`).
            let avail_w = (self.viewport.0 - 2. * POPOUT_MARGIN).max(200.);
            let min_w = POPOUT_MIN_WIDTH.min(avail_w);
            let max_w = POPOUT_MAX_WIDTH.min(avail_w);
            card.min_w(px(min_w)).max_w(px(max_w)).child(
                div()
                    .id("autocomplete-scroll")
                    .pb(px(8.))
                    .max_h(px(max_height))
                    .overflow_y_scroll()
                    .track_scroll(&open.scroll)
                    .children(children),
            )
        } else {
            card.pb(px(8.)).pr(px(8.)).child(
                div()
                    .id("autocomplete-scroll")
                    .max_h(px(max_height))
                    .overflow_y_scroll()
                    .track_scroll(&open.scroll)
                    .children(children),
            )
        }
    }

    /// How tall a list over the composer grows before it scrolls ([`list_height`]), from the composer as last drawn.
    pub(super) fn composer_list_height(&self) -> f32 {
        let composer = self
            .tip_anchors
            .borrow()
            .get(self.view_key("composer-box"))
            .map_or(0., |bounds| f32::from(bounds.size.height));
        list_height(self.viewport.1, composer)
    }

    /// The composer's attached popup, placed 8px above the composer and spanning it.
    pub(super) fn autocomplete_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.autocomplete.open.as_ref()?;
        if !open.owner.is_composer() {
            return None;
        }
        Some(
            self.autocomplete_card(open, self.composer_list_height(), false, cx)
                .absolute()
                .left(px(8.))
                .right(px(16.))
                .bottom(relative(1.))
                .mb(px(8.))
                .into_any_element(),
        )
    }

    /// The edit box's floating suggestion list (module 355622 `oU.EDIT`: `alwaysUseLayer: true, small: true`;
    /// module 133746: `position: "top", align: "left", spacing: 8, autoInvert: true, nudgeAlignIntoViewport: true`,
    /// `maxHeight: 200`). Returns a bounds probe for the edit box and the deferred layer above the message list.
    pub(super) fn edit_autocomplete_layer(
        &self,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, AnyElement)> {
        let open = self.autocomplete.open.as_ref()?;
        if !open.owner.matches_editor(editor) {
            return None;
        }
        // `ei` in module 133746: `small: true` caps at 200px, further clamped to viewport space.
        let max_h = if self.viewport.1 > 0. {
            POPOUT_SMALL_MAX_HEIGHT.min((self.viewport.1 - 120. - 58.).max(80.))
        } else {
            POPOUT_SMALL_MAX_HEIGHT
        };
        let card = self.autocomplete_card(open, max_h, true, cx);
        let bounds_cell = Rc::new(Cell::new(Bounds::default()));
        let bounds_write = bounds_cell.clone();
        let probe = canvas(
            move |bounds, _, _| {
                bounds_write.set(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element();
        let layer = deferred(EditPopupAnchor {
            target: bounds_cell,
            child: card.into_any_element(),
        })
        .with_priority(4)
        .into_any_element();
        Some((probe, layer))
    }

    #[cfg(feature = "capture")]
    pub(crate) fn autocomplete_debug_state(&self) -> String {
        match self.autocomplete.open.as_ref() {
            None => "autocomplete: closed".to_owned(),
            Some(open) => {
                let owner = match &open.owner {
                    Owner::Composer => "composer",
                    Owner::Edit { .. } => "edit",
                    Owner::Scheduled { .. } => "scheduled",
                };
                format!(
                    "autocomplete: owner={owner} kind={:?} query={:?} count={} selected={}",
                    open.trigger.kind,
                    open.trigger.query,
                    open.entries.len(),
                    open.selected
                )
            }
        }
    }

    /// Module 717020 (`LegacyChatInputExplanationModal`): 480px modal opened from legacy `/`
    /// autocomplete header link (`8a0P0y`). Title `G9HG5O`, subtitle `ZtUieE` with clickable
    /// `"User Settings > Accessibility"` link, primary `"Turn It Off"` (`VdzwlA`) disabling
    /// `enable_legacy_chat_input`.
    pub(super) fn legacy_chat_input_explanation_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.autocomplete.legacy_explanation_modal {
            return None;
        }
        let _trigger_link = dc_intl::t("8a0P0y");
        let subtitle_runs = dc_intl::format_runs("ZtUieE", &[]);
        let mut lead_text = String::new();
        let mut link_text = String::new();
        let mut tail_text = String::new();
        let mut saw_link = false;
        for (chunk, hook) in subtitle_runs {
            if hook.as_deref() == Some("openSettingsHook") {
                link_text.push_str(&chunk);
                saw_link = true;
            } else if !saw_link {
                lead_text.push_str(&chunk);
            } else {
                tail_text.push_str(&chunk);
            }
        }
        let subtitle_row = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(color("--text-default"))
            .child(div().w_full().child(lead_text))
            .when(!link_text.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .items_baseline()
                        .child(
                            div()
                                .id("legacy-chat-settings-link")
                                .cursor_pointer()
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .hover(|s| s.underline())
                                .child(link_text)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.autocomplete.legacy_explanation_modal = false;
                                    this.open_settings_section("Accessibility", cx);
                                })),
                        )
                        .when(!tail_text.is_empty(), |row| row.child(tail_text)),
                )
            });
        Some(
            gpui::deferred(
                div()
                    .id("legacy-chat-modal-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.autocomplete.legacy_explanation_modal = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("legacy-chat-explanation-modal")
                            .occlude()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .w(px(480.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-high"))
                            .shadow_lg()
                            .p(px(24.))
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(20.))
                                            .line_height(px(24.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-strong"))
                                            .child(dc_intl::t("G9HG5O")),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .id("legacy-chat-modal-close")
                                            .size(px(24.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .child(icon("lb_close", 20., "--text-muted"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.autocomplete.legacy_explanation_modal = false;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(subtitle_row)
                            .child(
                                div().mt(px(8.)).flex().justify_end().child(
                                    div()
                                        .id("legacy-chat-turn-off")
                                        .h(px(38.))
                                        .px(px(20.))
                                        .rounded(px(8.))
                                        .bg(color("--control-primary-background-default"))
                                        .hover(|s| {
                                            s.bg(color("--control-primary-background-hover"))
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--control-primary-text-default"))
                                        .child(dc_intl::t("VdzwlA"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.setting_choices.insert(
                                                "enable_legacy_chat_input",
                                                super::settings::Choice::On(false),
                                            );
                                            this.autocomplete.legacy_explanation_modal = false;
                                            cx.notify();
                                        })),
                                ),
                            ),
                    ),
            )
            .with_priority(6)
            .stacked()
            .into_any_element(),
        )
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_legacy_chat_modal(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        self.autocomplete.legacy_explanation_modal = !arg.eq_ignore_ascii_case("close");
        cx.notify();
        format!(
            "legacy-chat-modal: open={}",
            self.autocomplete.legacy_explanation_modal
        )
    }
}

/// Positions the floating edit-box autocomplete card above `target` (`spacing: 8`, `align: "left"`), flipping
/// below when the top overflows and below fits better (`autoInvert: true`), then clamping into `viewport`
/// (`nudgeAlignIntoViewport: true`, module 133746).
fn edit_popup_origin(
    target: Bounds<Pixels>,
    popup_size: Size<Pixels>,
    viewport: Size<Pixels>,
) -> Point<Pixels> {
    let gap = px(POPOUT_GAP);
    let margin = px(POPOUT_MARGIN);
    let above_y = target.origin.y - gap - popup_size.height;
    let below_y = target.bottom() + gap;
    let overflow_for = |y: Pixels| {
        (margin - y).max(px(0.)) + (y + popup_size.height - (viewport.height - margin)).max(px(0.))
    };
    let mut y = if overflow_for(below_y) < overflow_for(above_y) {
        below_y
    } else {
        above_y
    };
    if y + popup_size.height > viewport.height - margin {
        y = viewport.height - margin - popup_size.height;
    }
    if y < margin {
        y = margin;
    }
    let mut x = target.origin.x;
    if x + popup_size.width > viewport.width - margin {
        x = viewport.width - margin - popup_size.width;
    }
    if x < margin {
        x = margin;
    }
    point(x, y)
}

/// Deferred anchor that reads the edit box's freshly prepainted window bounds in the same frame so the floating
/// suggestion list tracks scrolling with zero lag and is never clipped by the scrolling message list.
struct EditPopupAnchor {
    target: Rc<Cell<Bounds<Pixels>>>,
    child: AnyElement,
}

impl Element for EditPopupAnchor {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let child_layout_id = self.child.request_layout(window, cx);
        let style = gpui::Style {
            position: gpui::Position::Absolute,
            display: gpui::Display::Flex,
            ..gpui::Style::default()
        };
        let layout_id = window.request_layout(style, [child_layout_id], cx);
        (layout_id, child_layout_id)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        child_layout_id: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let popup_size = window.layout_bounds(*child_layout_id).size;
        let target = self.target.get();
        let viewport = window.viewport_size();
        let desired = edit_popup_origin(target, popup_size, viewport);
        let offset = desired - bounds.origin;
        let offset = point(offset.x.round(), offset.y.round());
        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut LayoutId,
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

impl IntoElement for EditPopupAnchor {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_over_a_tall_composer_stays_in_the_window() {
        assert_eq!(list_height(1080., 56.), 490.);
        // Half of a 738px window is text: the official list is 253px tall there.
        assert_eq!(list_height(738., 365.), 253.);
        assert_eq!(list_height(300., 200.), 62.);
        assert_eq!(list_height(0., 0.), 490., "not measured yet");
    }

    #[test]
    fn the_mention_list_is_reused_until_what_it_was_built_from_changes() {
        let key = CandidatesKey {
            revision: 4,
            plugins: 1,
            scope: Default::default(),
            guild: Some(10),
            channel: Some(20),
        };
        let cell = std::cell::RefCell::new(None);
        assert!(cached_candidates(&cell, key).is_none());
        let list = Candidates::new(Vec::new());
        *cell.borrow_mut() = Some((key, list.clone()));
        // Typing again with nothing else changed: the same list, not a copy.
        let again = cached_candidates(&cell, key).unwrap();
        assert!(std::rc::Rc::ptr_eq(&again, &list));
        for changed in [
            CandidatesKey { revision: 5, ..key },
            CandidatesKey { plugins: 2, ..key },
            CandidatesKey {
                scope: super::super::plugin_hooks::universal_mention::MentionScope {
                    bypass_channel_access: true,
                    ..Default::default()
                },
                ..key
            },
            CandidatesKey {
                guild: Some(11),
                ..key
            },
            CandidatesKey {
                channel: Some(21),
                ..key
            },
        ] {
            assert!(cached_candidates(&cell, changed).is_none());
        }
    }

    fn open(entries: Vec<Entry>, query: &str) -> Open {
        Open {
            owner: Owner::Composer,
            trigger: Trigger {
                kind: Kind::Mention,
                query: query.to_owned(),
                start: 0,
                end: 1,
            },
            entries,
            selected: 0,
            scroll: ScrollHandle::new(),
        }
    }

    fn user(id: Id) -> Entry {
        Entry::User {
            user: User {
                id,
                ..User::default()
            },
            name: String::new(),
        }
    }

    #[test]
    fn members_then_a_rule_then_the_global_mentions_with_titles_where_the_official_has_them() {
        let list = lines(&open(
            vec![
                user(1),
                user(2),
                Entry::Global(Global::Everyone),
                Entry::Global(Global::Here),
            ],
            "",
        ));
        let shape: Vec<&str> = list
            .iter()
            .map(|line| match line {
                Line::Heading(_) => "title",
                Line::Divider => "rule",
                Line::Row(_) => "row",
            })
            .collect();
        assert_eq!(shape, ["title", "row", "row", "rule", "row", "row"]);
        assert!(matches!(&list[0], Line::Heading(text) if text == "Members"));
    }

    fn role(id: u64) -> Entry {
        Entry::Role {
            id,
            name: String::new(),
            color: 0,
        }
    }

    #[test]
    fn the_mention_section_has_one_title_and_rules_between_its_groups() {
        let list = lines(&open(
            vec![user(1), Entry::Global(Global::Everyone), role(3)],
            "",
        ));
        let shape: Vec<&str> = list
            .iter()
            .map(|line| match line {
                Line::Heading(_) => "title",
                Line::Divider => "rule",
                Line::Row(_) => "row",
            })
            .collect();
        assert_eq!(shape, ["title", "row", "rule", "row", "rule", "row"]);
        assert!(matches!(&list[0], Line::Heading(text) if text == "Members"));
    }

    #[test]
    fn without_members_the_title_is_options_or_roles() {
        let list = lines(&open(vec![Entry::Global(Global::Here), role(3)], "h"));
        assert!(matches!(&list[0], Line::Heading(text) if text == "Options matching @h"));
        let list = lines(&open(vec![role(3)], "mo"));
        assert!(matches!(&list[0], Line::Heading(text) if text == "Roles matching @mo"));
        let list = lines(&open(vec![role(3)], ""));
        assert!(matches!(&list[0], Line::Heading(text) if text == "Roles"));
    }

    #[test]
    fn a_query_is_named_in_the_title() {
        let list = lines(&open(vec![user(1)], "ab"));
        assert!(matches!(&list[0], Line::Heading(text) if text == "Members matching @ab"));
    }

    #[test]
    fn rows_put_their_official_markup_into_the_text() {
        assert_eq!(user(7).markup(), "<@7>");
        assert_eq!(
            Entry::Role {
                id: 9,
                name: String::new(),
                color: 0
            }
            .markup(),
            "<@&9>"
        );
        assert_eq!(Entry::Global(Global::Here).markup(), "@here");
        let channel = Entry::Channel {
            hit: ChannelHit {
                id: 5,
                name: "x".to_owned(),
                kind: HitKind::Text,
                parent: None,
                score: 1.,
            },
            secondary: String::new(),
        };
        assert_eq!(channel.markup(), "<#5>");
    }

    #[test]
    fn legacy_chat_input_modal_717020_strings() {
        assert_eq!(dc_intl::t("G9HG5O"), "You're using the legacy chat input");
        assert_eq!(dc_intl::t("VdzwlA"), "Turn It Off");
        assert!(dc_intl::has_key("ZtUieE"));
        assert!(dc_intl::has_key("8a0P0y"));
    }

    #[cfg(feature = "capture")]
    mod edit_autocomplete_tests {
        use super::*;
        use crate::net::{Request, RequestQueue, request_channel};
        use dc_state::{Guild, Message};
        use gpui::{Entity, Focusable, KeyDownEvent, Keystroke, PlatformInput, VisualTestContext};
        use serde_json::json;

        const ME: Id = 10;
        const OTHER: Id = 11;
        const GUILD: Id = 100;
        const CHAN: Id = 200;
        const MSG: Id = 300;

        fn make_guild(id: Id, chan_id: Id, chan_name: &str) -> Guild {
            Guild::from_value(&json!({
                "id": id.to_string(),
                "name": "Test Server",
                "owner_id": ME.to_string(),
                "channels": [
                    {"id": chan_id.to_string(), "type": 0, "name": chan_name},
                    {"id": (chan_id + 1).to_string(), "type": 2, "name": "voice-room"}
                ],
                "roles": [{"id": id.to_string(), "name": "@everyone", "permissions": "3072"}]
            }))
            .unwrap()
        }

        fn make_message(id: Id, channel: Id, author: Id, username: &str, content: &str) -> Message {
            Message::from_value(&json!({
                "id": id.to_string(),
                "channel_id": channel.to_string(),
                "content": content,
                "timestamp": "2026-01-01T00:00:00Z",
                "author": {"id": author.to_string(), "username": username},
                "attachments": [],
                "embeds": [],
                "mentions": [],
                "mention_roles": []
            }))
            .unwrap()
        }

        fn setup(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
            let (requests, queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, cx| {
                root.stores.current_user = Some(User {
                    id: ME,
                    username: "me".to_owned(),
                    ..User::default()
                });
                root.stores.guilds = vec![make_guild(GUILD, CHAN, "general")];
                root.stores.messages.insert(
                    CHAN,
                    vec![
                        make_message(MSG, CHAN, ME, "me", "hello"),
                        make_message(MSG + 1, CHAN, OTHER, "alice", "hey"),
                    ],
                );
                root.guild = Some(GUILD);
                root.channel = Some(CHAN);
                root.rebuild_rows();
                cx.notify();
            });
            cx.run_until_parked();
            (root, queue, cx)
        }

        fn drain(queue: &mut RequestQueue) -> Vec<Request> {
            std::iter::from_fn(|| queue.try_recv()).collect()
        }

        fn press(cx: &mut VisualTestContext, stroke: &'static str) {
            let keystroke = Keystroke::parse(stroke).unwrap();
            cx.update(|window, cx| {
                window.dispatch_event(
                    PlatformInput::KeyDown(KeyDownEvent {
                        keystroke,
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            });
            cx.run_until_parked();
        }

        fn with_app(
            f: impl FnOnce(Entity<Root>, RequestQueue, &mut VisualTestContext) + Send + 'static,
        ) {
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn(move || {
                    let mut app = gpui::TestAppContext::single();
                    let (root, queue, cx) = setup(&mut app);
                    f(root, queue, cx);
                })
                .expect("spawn test thread")
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        }

        /// A typed `:name:` becomes an emoji only where the list offers it too: Discord would send the others back as
        /// text. Of two with the same name this server's is taken.
        #[test]
        fn a_typed_emoji_name_follows_the_same_rule_as_the_list() {
            with_app(|root, _, cx| {
                root.update(cx, |root, _| {
                    let emoji = |id, name: &str, animated| dc_state::GuildEmoji {
                        id,
                        name: name.to_owned(),
                        animated,
                        available: true,
                    };
                    let mut other = make_guild(GUILD + 1, CHAN + 50, "elsewhere");
                    other.emojis = vec![emoji(1, "both", false), emoji(2, "far", false)];
                    root.stores.guilds.insert(0, other);
                    let here = &mut root.stores.guilds[1];
                    here.owner_id = Some(OTHER);
                    here.emojis = vec![emoji(3, "both", false), emoji(4, "moving", true)];
                    let check = |root: &Root, name: &str, token: Option<&str>| {
                        let typed = format!(":{name}:");
                        let sent = root.finish_emoji_codes(typed.clone());
                        assert_eq!(sent, token.unwrap_or(&typed), "{name}");
                        let listed = root
                            .emoji_entries_for(Some(GUILD), Some(CHAN), name, false)
                            .iter()
                            .any(|entry| entry.markup() == sent);
                        assert_eq!(listed, token.is_some(), "{name} in the list");
                    };
                    // Nitro, in a channel without USE_EXTERNAL_EMOJIS.
                    root.stores.account.premium_type = Some(2);
                    check(root, "both", Some("<:both:3>"));
                    check(root, "far", None);
                    check(root, "moving", Some("<a:moving:4>"));
                    // No Nitro.
                    root.stores.account.premium_type = None;
                    check(root, "both", Some("<:both:3>"));
                    check(root, "far", None);
                    check(root, "moving", None);
                    // Nitro where external emoji are allowed: the owner may everything.
                    root.stores.account.premium_type = Some(2);
                    root.stores.guilds[1].owner_id = Some(ME);
                    check(root, "far", Some("<:far:2>"));
                });
            });
        }

        #[test]
        fn edit_box_sob_opens_emoji_list_and_enter_accepts_without_saving_or_touching_composer() {
            with_app(|root, mut queue, cx| {
                let composer = root.read_with(cx, |root, _| root.composer.clone());
                composer.update(cx, |ed, cx| ed.insert("draft", cx));
                cx.run_until_parked();
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();
                drain(&mut queue);

                let edit_editor =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit_editor.update(cx, |editor, cx| editor.insert(" :sob", cx));
                cx.run_until_parked();

                root.read_with(cx, |root, cx| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("typing :sob in edit box should open autocomplete");
                    assert_eq!(open.trigger.kind, Kind::Emoji);
                    assert!(
                        open.entries.iter().any(
                            |entry| matches!(entry, Entry::Emoji { name, .. } if name == "sob")
                        ),
                        "expected :sob: emoji entry"
                    );
                    assert_eq!(root.composer.read(cx).text(), "draft");
                });
                assert!(
                    !drain(&mut queue)
                        .iter()
                        .any(|req| matches!(req, Request::Typing { .. })),
                    "typing in edit box must not send a typing notice"
                );

                // Enter accepts the selected emoji row and must NOT save/submit the edit.
                press(cx, "enter");

                let sent = drain(&mut queue);
                assert!(
                    !sent.iter().any(|req| matches!(req, Request::Edit { .. })),
                    "Enter with autocomplete open must not send Request::Edit"
                );
                root.read_with(cx, |root, cx| {
                    assert!(
                        root.editing.is_some(),
                        "edit must stay open after Enter accept"
                    );
                    assert!(root.autocomplete.open.is_none(), "list closes after accept");
                    assert_eq!(root.composer.read(cx).text(), "draft");
                });
                let edited_text = edit_editor.read_with(cx, |ed, _| ed.text().to_owned());
                assert!(
                    edited_text.starts_with("hello ")
                        && !edited_text.contains(":sob")
                        && edited_text.ends_with(' '),
                    "expected emoji markup + trailing space in edit box, got {edited_text:?}"
                );
                let still_focused = cx.update(|window, cx| {
                    edit_editor.read(cx).focus_handle(cx).is_focused(window)
                });
                assert!(
                    still_focused,
                    "focus must stay in the edit box after accept"
                );

                // Now with no list open, Enter saves the edit as usual.
                press(cx, "enter");
                let sent = drain(&mut queue);
                assert!(
                    sent.iter().any(|req| matches!(
                        req,
                        Request::Edit {
                            channel: CHAN,
                            message: MSG,
                            ..
                        }
                    )),
                    "Enter with no list open should send Request::Edit"
                );
                root.read_with(cx, |root, _| {
                    assert!(root.editing.is_none(), "saving ends the edit");
                });
            });
        }

        #[test]
        fn edit_box_escape_closes_list_first_then_cancels_edit() {
            with_app(|root, _queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();

                let edit_editor =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit_editor.update(cx, |editor, cx| editor.insert(" :sob", cx));
                cx.run_until_parked();

                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_some());
                });

                // First Escape closes the autocomplete list only; edit box stays open.
                press(cx, "escape");
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_none(), "first Escape closes list");
                    assert!(root.editing.is_some(), "first Escape keeps edit open");
                });

                // Second Escape cancels the edit.
                press(cx, "escape");
                root.read_with(cx, |root, _| {
                    assert!(root.editing.is_none(), "second Escape cancels edit");
                });
            });
        }

        #[test]
        fn edit_box_rejects_commands_reactions_and_stickers() {
            with_app(|root, _queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.setting_choices.insert(
                        "chat_stickers_autocomplete",
                        crate::ui::settings::Choice::On(true),
                    );
                    root.stores.stickers.set_packs(&json!({
                        "sticker_packs": [{
                            "id": "900",
                            "name": "Pack",
                            "stickers": [{
                                "id": "901",
                                "pack_id": "900",
                                "name": "sobbing",
                                "tags": "sob",
                                "format_type": 1,
                                "type": 1,
                                "available": true
                            }]
                        }]
                    }));
                    root.begin_edit(MSG, "", window, cx);
                });
                cx.run_until_parked();

                let edit_editor =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                // `/` commands must not open anything in edit box.
                edit_editor.update(cx, |editor, cx| editor.insert("/gif", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_none());
                    assert!(root.slash.list.is_none());
                });

                // `+:` reaction shortcut must not open anything in edit box.
                edit_editor.update(cx, |editor, cx| {
                    editor.set_text("");
                    editor.insert("+:sob", cx);
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_none());
                });

                // `:sob` opens emoji list with NO sticker entries even when sticker autocomplete is enabled.
                edit_editor.update(cx, |editor, cx| {
                    editor.set_text("");
                    editor.insert(":sob", cx);
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("expected emoji autocomplete in edit box");
                    assert!(
                        !open
                            .entries
                            .iter()
                            .any(|entry| matches!(entry, Entry::Sticker { .. })),
                        "edit box autocomplete must not offer stickers"
                    );
                });
            });
        }

        #[test]
        fn edit_box_cancel_closes_list_and_composer_still_works() {
            with_app(|root, _queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();

                let edit_editor =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit_editor.update(cx, |editor, cx| editor.insert(" :sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_some());
                });

                // Cancelling edit closes the list.
                root.update_in(cx, |root, window, cx| {
                    root.end_edit(window, cx);
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(root.editing.is_none());
                    assert!(root.autocomplete.open.is_none(), "cancel must close edit list");
                });

                // Composer autocomplete still works as before.
                let composer = root.read_with(cx, |root, _| root.composer.clone());
                cx.update(|window, cx| {
                    window.focus(&composer.read(cx).focus_handle(cx), cx);
                });
                composer.update(cx, |editor, cx| editor.insert(":sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("composer :sob should open autocomplete");
                    assert_eq!(open.trigger.kind, Kind::Emoji);
                });
                press(cx, "tab");
                let text = composer.read_with(cx, |ed, _| ed.text().to_owned());
                assert!(
                    !text.contains(":sob") && text.ends_with(' '),
                    "composer Tab accept should insert emoji + space, got {text:?}"
                );
            });
        }

        #[test]
        fn edit_box_up_down_and_click_accept_keep_focus() {
            with_app(|root, mut queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();
                drain(&mut queue);

                let edit_editor =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit_editor.update(cx, |editor, cx| editor.insert(" :so", cx));
                cx.run_until_parked();

                let count = root.read_with(cx, |root, _| {
                    let open = root.autocomplete.open.as_ref().expect("list open for :so");
                    assert_eq!(open.selected, 0);
                    assert!(open.entries.len() >= 2, "need multiple matches for :so");
                    open.entries.len()
                });

                press(cx, "down");
                root.read_with(cx, |root, _| {
                    assert_eq!(root.autocomplete.open.as_ref().unwrap().selected, 1);
                });

                press(cx, "up");
                root.read_with(cx, |root, _| {
                    assert_eq!(root.autocomplete.open.as_ref().unwrap().selected, 0);
                });

                // Wrapping up goes to last entry.
                press(cx, "up");
                root.read_with(cx, |root, _| {
                    assert_eq!(
                        root.autocomplete.open.as_ref().unwrap().selected,
                        count - 1
                    );
                });

                // Clicking row 1 accepts it directly and keeps focus in edit box without saving.
                let expected = root.read_with(cx, |root, _| {
                    root.autocomplete.open.as_ref().unwrap().entries[1].markup()
                });
                root.update_in(cx, |root, window, cx| {
                    root.accept_autocomplete(1, window, cx);
                });
                cx.run_until_parked();
                assert!(
                    !drain(&mut queue)
                        .iter()
                        .any(|req| matches!(req, Request::Edit { .. })),
                    "row click must not save edit"
                );
                let text = edit_editor.read_with(cx, |ed, _| ed.text().to_owned());
                assert_eq!(text, format!("hello {expected} "));
                let focused = cx.update(|window, cx| {
                    edit_editor.read(cx).focus_handle(cx).is_focused(window)
                });
                assert!(focused, "focus must remain in edit box after row click");
            });
        }

        #[test]
        fn edit_box_lifecycle_events_and_composer_focus_close_list() {
            with_app(|root, _queue, cx| {
                // 1. Focusing composer while edit is open must not leave a stale edit list.
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();
                let edit1 = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit1.update(cx, |ed, cx| ed.insert(" :sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));

                let composer = root.read_with(cx, |root, _| root.composer.clone());
                cx.update(|window, cx| {
                    window.focus(&composer.read(cx).focus_handle(cx), cx);
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(
                        root.autocomplete.open.is_none(),
                        "focusing composer must close stale edit autocomplete"
                    );
                });

                // 2. Starting another edit closes the previous list.
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();
                let edit2 = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit2.update(cx, |ed, cx| ed.insert(" :sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));

                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG + 1, "other", window, cx);
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(
                        root.autocomplete.open.is_none(),
                        "starting another edit must close previous list"
                    );
                });

                // 3. MESSAGE_DELETE of the edited message ends edit and closes list.
                let edit3 = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit3.update(cx, |ed, cx| ed.insert(" :sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));

                root.update(cx, |root, cx| {
                    root.apply_update(
                        crate::net::Update::Dispatch {
                            name: "MESSAGE_DELETE".to_owned(),
                            data: json!({
                                "id": (MSG + 1).to_string(),
                                "channel_id": CHAN.to_string(),
                            }),
                        },
                        cx,
                    );
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert!(root.editing.is_none(), "deleted message ends edit");
                    assert!(
                        root.autocomplete.open.is_none(),
                        "deleted message closes edit autocomplete"
                    );
                });

                // 4. Channel switch closes the list and keeps the unfinished edit.
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello", window, cx);
                });
                cx.run_until_parked();
                let edit4 = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit4.update(cx, |ed, cx| ed.insert(" :sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));

                root.update(cx, |root, _| {
                    root.select(GUILD, Some(CHAN + 1));
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let (id, editor) = root.editing.as_ref().expect("the edit is kept");
                    assert_eq!(*id, MSG);
                    assert_eq!(editor, &edit4);
                    assert!(
                        root.autocomplete.open.is_none(),
                        "channel switch closes edit autocomplete"
                    );
                });
                edit4.read_with(cx, |editor, _| assert_eq!(editor.text(), "hello :sob"));
            });
        }

        #[test]
        fn guild_members_chunk_refreshes_owning_edit_box() {
            with_app(|root, _queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hi ", window, cx);
                });
                cx.run_until_parked();
                let edit = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit.update(cx, |ed, cx| ed.insert("@zeph", cx));
                cx.run_until_parked();
                // Nobody named zeph yet.
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_none());
                });

                // A GUILD_MEMBERS_CHUNK brings in user "zephyr".
                root.update(cx, |root, cx| {
                    root.apply_update(
                        crate::net::Update::Dispatch {
                            name: "GUILD_MEMBERS_CHUNK".to_owned(),
                            data: json!({
                                "guild_id": GUILD.to_string(),
                                "members": [{
                                    "user": {
                                        "id": "555",
                                        "username": "zephyr",
                                        "discriminator": "0"
                                    },
                                    "roles": []
                                }]
                            }),
                        },
                        cx,
                    );
                });
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("GUILD_MEMBERS_CHUNK should refresh the owning edit box");
                    assert!(open.owner.is_edit());
                    assert!(
                        open.entries
                            .iter()
                            .any(|e| matches!(e, Entry::User { user, .. } if user.id == 555)),
                        "expected newly arrived member in edit autocomplete"
                    );
                });
            });
        }

        #[test]
        fn edit_in_thread_side_and_call_popout_scopes_mentions_and_channels() {
            with_app(|root, mut queue, cx| {
                const THREAD_ID: Id = 400;
                const THREAD_MSG: Id = 401;
                const THREAD_USER: Id = 42;
                const CALL_GUILD: Id = 700;
                const CALL_CHAN: Id = 701;
                const CALL_MSG: Id = 702;
                const CALL_USER: Id = 77;

                root.update(cx, |root, cx| {
                    root.stores.guilds[0].threads.push(dc_state::Thread {
                        id: THREAD_ID,
                        parent_id: CHAN,
                        name: "side-thread".to_owned(),
                        ..dc_state::Thread::default()
                    });
                    root.stores.members.dispatch(
                        "GUILD_MEMBERS_CHUNK",
                        &json!({
                            "guild_id": GUILD.to_string(),
                            "members": [
                                {"user": {"id": OTHER.to_string(), "username": "alice", "discriminator": "0"}, "roles": []},
                                {"user": {"id": THREAD_USER.to_string(), "username": "threader", "discriminator": "0"}, "roles": []}
                            ]
                        }),
                    );
                    root.stores.messages.insert(
                        THREAD_ID,
                        vec![
                            make_message(THREAD_MSG, THREAD_ID, ME, "me", "in thread"),
                            make_message(THREAD_MSG + 1, THREAD_ID, THREAD_USER, "threader", "hi"),
                        ],
                    );
                    root.open_thread_side(THREAD_ID, cx);

                    // Second guild for call popout chat.
                    let call_guild = make_guild(CALL_GUILD, CALL_CHAN, "call-room");
                    root.stores.guilds.push(call_guild);
                    root.stores.members.dispatch(
                        "GUILD_MEMBERS_CHUNK",
                        &json!({
                            "guild_id": CALL_GUILD.to_string(),
                            "members": [
                                {"user": {"id": CALL_USER.to_string(), "username": "caller", "discriminator": "0"}, "roles": []}
                            ]
                        }),
                    );
                    root.stores.messages.insert(
                        CALL_CHAN,
                        vec![make_message(CALL_MSG, CALL_CHAN, ME, "me", "in call")],
                    );
                });
                cx.run_until_parked();

                // 1. Editing a message in the thread side panel scopes `@` (empty query -> recently talked) to the thread.
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(THREAD_MSG, "in thread", window, cx);
                });
                cx.run_until_parked();
                let thread_edit =
                    root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                thread_edit.update(cx, |ed, cx| ed.insert(" @", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("thread edit @ should open autocomplete");
                    let user_ids: Vec<Id> = open
                        .entries
                        .iter()
                        .filter_map(|e| match e {
                            Entry::User { user, .. } => Some(user.id),
                            _ => None,
                        })
                        .collect();
                    assert!(
                        user_ids.contains(&THREAD_USER),
                        "expected thread author in @ list, got {user_ids:?}"
                    );
                    assert!(
                        !user_ids.contains(&OTHER),
                        "main channel author must not appear as recently talked in thread @ list, got {user_ids:?}"
                    );
                });

                // 2. Editing a message in the call popout chat scopes `#` and `@` to the call's guild/channel.
                #[cfg(feature = "capture")]
                {
                    let weak = root.downgrade();
                    let popout = cx.update(|_, cx| {
                        cx.open_window(Default::default(), move |_, cx| {
                            cx.new(|cx| crate::ui::call_popout::Popout::new_for_test(weak, cx))
                        })
                        .unwrap()
                    });
                    root.update_in(cx, |root, window, cx| {
                        root.fake_guild_call(CALL_GUILD, CALL_CHAN);
                        root.vv.chat_open.insert(CALL_CHAN);
                        root.vv.popout = Some(popout);
                        root.popout_chat_body(CALL_CHAN, 450., window, cx);
                    });
                    let popout_win = gpui::AnyWindowHandle::from(popout);
                    popout_win
                        .update(cx, |_, window, cx| {
                            window.activate_window();
                            root.update(cx, |root, cx| {
                                root.begin_edit(CALL_MSG, "in call", window, cx);
                            });
                        })
                        .unwrap();
                    cx.run_until_parked();
                    drain(&mut queue);

                    let call_edit =
                        root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                    call_edit.update(cx, |ed, cx| ed.insert(" #call", cx));
                    cx.run_until_parked();
                    root.read_with(cx, |root, _| {
                        let open = root
                            .autocomplete
                            .open
                            .as_ref()
                            .expect("call popout edit #call should open autocomplete");
                        assert!(
                            open.entries.iter().any(|e| matches!(
                                e,
                                Entry::Channel { hit, .. } if hit.id == CALL_CHAN && hit.name == "call-room"
                            )),
                            "expected call guild channel in popout edit # autocomplete"
                        );
                    });
                    // Enter in popout window accepts the channel mention without sending Request::Edit.
                    popout_win
                        .update(cx, |_, window, cx| {
                            window.dispatch_event(
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke: Keystroke::parse("enter").unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                }),
                                cx,
                            );
                        })
                        .unwrap();
                    cx.run_until_parked();
                    assert!(
                        !drain(&mut queue)
                            .iter()
                            .any(|req| matches!(req, Request::Edit { .. })),
                        "Enter in popout edit with autocomplete open must not save edit"
                    );
                    assert_eq!(
                        call_edit.read_with(cx, |ed, _| ed.text().to_owned()),
                        format!("in call <#{CALL_CHAN}> ")
                    );

                    // First Escape in popout closes autocomplete only; second Escape cancels edit.
                    call_edit.update(cx, |ed, cx| ed.insert(":sob", cx));
                    cx.run_until_parked();
                    root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));
                    popout_win
                        .update(cx, |_, window, cx| {
                            window.dispatch_event(
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke: Keystroke::parse("escape").unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                }),
                                cx,
                            );
                        })
                        .unwrap();
                    cx.run_until_parked();
                    root.read_with(cx, |root, _| {
                        assert!(root.autocomplete.open.is_none());
                        assert!(root.editing.is_some());
                    });
                    popout_win
                        .update(cx, |_, window, cx| {
                            window.dispatch_event(
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke: Keystroke::parse("escape").unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                }),
                                cx,
                            );
                        })
                        .unwrap();
                    cx.run_until_parked();
                    root.read_with(cx, |root, _| {
                        assert!(root.editing.is_none());
                    });
                }
                let _ = &mut queue;
            });
        }

        #[test]
        fn edit_box_scheduled_message_in_inbox_opens_accepts_and_escapes() {
            with_app(|root, mut queue, cx| {
                const SCHED_ID: Id = 999;
                const SCHED_GUILD: Id = 800;
                const SCHED_CHAN: Id = 801;

                root.update(cx, |root, _| {
                    root.stores
                        .guilds
                        .push(make_guild(SCHED_GUILD, SCHED_CHAN, "sched-room"));
                    let item = dc_state::scheduled_message::ScheduledMessageSend::from_value(
                        &json!({
                            "scheduled_message_id": SCHED_ID.to_string(),
                            "user_id": ME.to_string(),
                            "send_at_timestamp": "2027-01-01T12:00:00Z",
                            "state": 1,
                            "create_args": {
                                "channel_id": SCHED_CHAN.to_string(),
                                "content": "later",
                                "flags": 0
                            },
                            "attachment_uploads": [],
                            "message_preview": {
                                "id": SCHED_ID.to_string(),
                                "channel_id": SCHED_CHAN.to_string(),
                                "content": "later",
                                "author": {"id": ME.to_string(), "username": "me"}
                            }
                        }),
                    )
                    .unwrap();
                    root.stores.scheduled_messages.put(item);
                    root.inbox = Some(crate::ui::inbox::InboxTab::Scheduled);
                });
                root.update_in(cx, |root, window, cx| {
                    root.edit_scheduled_text(SCHED_ID, window, cx);
                });
                cx.run_until_parked();
                drain(&mut queue);

                let sched_edit = root.read_with(cx, |root, _| {
                    root.schedule.edit.as_ref().unwrap().field.clone()
                });
                // `#sched` resolves against the scheduled message's guild, not the main channel's guild.
                sched_edit.update(cx, |ed, cx| ed.insert(" #sched", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    let open = root
                        .autocomplete
                        .open
                        .as_ref()
                        .expect("scheduled edit #sched should open autocomplete");
                    assert!(open.owner.is_scheduled());
                    assert!(open.entries.iter().any(|e| matches!(
                        e,
                        Entry::Channel { hit, .. } if hit.id == SCHED_CHAN
                    )));
                });

                // Enter accepts without issuing a PATCH.
                press(cx, "enter");
                assert!(drain(&mut queue).is_empty(), "accept must not PATCH");
                assert_eq!(
                    sched_edit.read_with(cx, |ed, _| ed.text().to_owned()),
                    format!("later <#{SCHED_CHAN}> ")
                );
                root.read_with(cx, |root, _| {
                    assert!(root.schedule.edit.is_some());
                });

                // Type `:sob`, first Escape closes list only, second Escape closes scheduled edit (keeping Inbox open).
                sched_edit.update(cx, |ed, cx| ed.insert(":sob", cx));
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.autocomplete.open.is_some()));

                press(cx, "escape");
                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_none());
                    assert!(root.schedule.edit.is_some());
                    assert!(root.inbox.is_some());
                });

                press(cx, "escape");
                root.read_with(cx, |root, _| {
                    assert!(root.schedule.edit.is_none());
                    assert!(root.inbox.is_some());
                });
            });
        }

        #[test]
        fn edit_popup_origin_places_above_flips_below_nudges_and_follows_scroll() {
            let viewport = gpui::size(px(1200.), px(700.));
            let popup = gpui::size(px(430.), px(200.));
            // Room above: sits 8px above target, left-aligned.
            let mid = Bounds::new(point(px(300.), px(400.)), gpui::size(px(600.), px(58.)));
            assert_eq!(
                edit_popup_origin(mid, popup, viewport),
                point(px(300.), px(192.))
            );

            // Scrolled up by 100px: popup follows by 100px.
            let scrolled = Bounds::new(point(px(300.), px(300.)), gpui::size(px(600.), px(58.)));
            assert_eq!(
                edit_popup_origin(scrolled, popup, viewport),
                point(px(300.), px(92.))
            );

            // Near top with no room above: flips 8px below the box.
            let near_top = Bounds::new(point(px(300.), px(60.)), gpui::size(px(600.), px(58.)));
            assert_eq!(
                edit_popup_origin(near_top, popup, viewport),
                point(px(300.), px(126.))
            );

            // Near right edge (e.g. thread side panel): nudges left inside 8px viewport margin.
            let right_edge = Bounds::new(point(px(900.), px(400.)), gpui::size(px(280.), px(58.)));
            assert_eq!(
                edit_popup_origin(right_edge, popup, viewport),
                point(px(762.), px(192.))
            );
        }

        #[test]
        fn edit_box_keystroke_wakes_only_its_region_not_root_observers() {
            with_app(|root, _queue, cx| {
                root.update_in(cx, |root, window, cx| {
                    root.begin_edit(MSG, "hello ", window, cx);
                });
                cx.run_until_parked();

                let root_notified = Rc::new(Cell::new(0usize));
                let counter = root_notified.clone();
                let _sub = cx.update(|_, cx| {
                    cx.observe(&root, move |_, _| counter.set(counter.get() + 1))
                });

                let edit = root.read_with(cx, |root, _| root.editing.as_ref().unwrap().1.clone());
                edit.update(cx, |ed, cx| ed.insert(":sob", cx));
                cx.run_until_parked();

                root.read_with(cx, |root, _| {
                    assert!(root.autocomplete.open.is_some());
                });
                assert_eq!(
                    root_notified.get(),
                    0,
                    "typing in edit box with autocomplete open must not notify Root (which would redraw every region)"
                );

                // Moving selection with Down also must not notify Root.
                press(cx, "down");
                assert_eq!(
                    root_notified.get(),
                    0,
                    "moving autocomplete selection must not notify Root"
                );
            });
        }
    }
}
