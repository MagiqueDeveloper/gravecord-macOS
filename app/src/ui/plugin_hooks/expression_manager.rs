//! ExpressionManager (Vencord `src/plugins/expressionManager`, GPL-3.0-or-later; ExpressionCloner in the backup). A
//! sticker's menu in the picker and in a message gets Clone Sticker (a dialog: the name to give it, then a server to
//! clone it into, each a round picture or acronym with its name in a tooltip; the sticker is fetched from the media
//! proxy at the largest size under 512 KiB and posted to the server), and with `editAndDelete` Edit Sticker and Delete
//! Sticker in a server whose expressions you manage; `stickerCopyAndOpen` swaps Copy Sticker Image Link for Copy
//! Sticker Link and Open Sticker Link. A custom emoji's menu in the picker gets Clone Emoji, Edit Emoji and Delete Emoji
//! the same way, and a default emoji's Copy Emoji its CopyIcon; Clone Emoji is also in the menus of an emoji in a
//! message, of an emoji's picture and of a forum tag, and a picture's menu has Upload as Emoji: they open Emoji Studio. `recents` adds Remove From Recents after the favourite row of a frecent
//! emoji or sticker: the frecency settings go back without its entry, after a confirmation outside the reaction picker
//! unless Shift is held. Not part of the pinned client.
//!
//! GAP: the emoji of a custom status has no menu of its own here, so no Clone Emoji there. Edit Sticker opens the sticker's server settings on Stickers with its dialog, where the original opens the
//! dialog over the chat. The clone dialog's title has no picture of the sticker before it.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row, Target};
use dc_state::Id;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, div, img, px,
};
use serde_json::Value;
use std::cell::RefCell;

const ID: &str = "ExpressionCloner";
pub(in crate::ui) const CLONE_KEY: &str = "plugin-em-clone:";
const DELETE_KEY: &str = "plugin-em-delete:";
/// `StickerFormatType.LOTTIE`.
const LOTTIE: u64 = 3;
/// `CREATE_GUILD_EXPRESSIONS`.
const CREATE_EXPRESSIONS: u64 = 1 << 43;

/// The open clone dialog.
struct CloneDialog {
    sticker: Id,
    format: u64,
    name: Entity<Editor>,
    tags: String,
    description: String,
    cloning: bool,
    _events: Subscription,
}

use crate::editor::{Editor, EditorEvent};

/// What a confirmation is about.
#[derive(Clone, Debug, PartialEq)]
enum Confirm {
    Delete {
        guild: Id,
        id: Id,
        sticker: bool,
        name: String,
    },
    Recents {
        field: u64,
        key: String,
        sticker: bool,
    },
}

thread_local! {
    static CLONE: RefCell<Option<CloneDialog>> = const { RefCell::new(None) };
    static CONFIRM: RefCell<Option<Confirm>> = const { RefCell::new(None) };
    /// The sticker whose menu is open (picker or message).
    static MENU_STICKER: RefCell<Option<(Id, u64)>> = const { RefCell::new(None) };
    /// The custom emoji whose menu is open in a message.
    static MENU_EMOJI: RefCell<Option<(Id, String)>> = const { RefCell::new(None) };
    /// The server whose sticker dialog should open on Edit once its list has come.
    static PENDING_EDIT: RefCell<Option<(Id, Id)>> = const { RefCell::new(None) };
}

pub(super) fn is_open() -> bool {
    CONFIRM.with_borrow(Option::is_some) || CLONE.with_borrow(Option::is_some)
}

/// Closes the question over the dialog, else the dialog.
pub(super) fn close() {
    if CONFIRM.take().is_none() {
        CLONE.take();
    }
}

/// What an emoji's picture may take to download.
const MAX_EMOJI_DOWNLOAD: usize = 8 * 1024 * 1024;

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugin_on!("ExpressionCloner")
}

fn flag(name: &str) -> bool {
    crate::plugins::with(|state| state.value(ID, name) == Value::Bool(true))
}

/// `StickerExtMap`.
fn sticker_ext(format: u64) -> &'static str {
    match format {
        3 => "json",
        4 => "gif",
        _ => "png",
    }
}

/// `formatStickerURL`.
pub(crate) fn sticker_url(sticker: Id, format: u64, size: u32) -> String {
    format!(
        "https://media.discordapp.net/stickers/{sticker}.{}?size={size}&lossless=true&animated=true",
        sticker_ext(format)
    )
}

/// `formatEmojiURL` at the size Clone Emoji asks for.
fn emoji_url(emoji: Id) -> String {
    format!("https://cdn.discordapp.com/emojis/{emoji}.webp?size=128&lossless=true&animated=true")
}

/// `EmojiURLRegex`: the emoji whose picture `url` is.
fn emoji_of_url(url: &str) -> Option<Id> {
    let (id, kind) = url
        .strip_prefix("https://cdn.discordapp.com/emojis/")?
        .split_once('.')?;
    if !kind.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    id.parse().ok()
}

/// The name of `emoji` in a message (`resolveEmojiName` past the store): of a reaction, of the emoji's own text, or
/// of a link to its picture.
fn emoji_name_in(emoji: Id, message: &dc_state::Message) -> Option<String> {
    if let Some(reaction) = message
        .reactions
        .iter()
        .find(|reaction| reaction.emoji_id == Some(emoji))
    {
        return Some(reaction.name.clone());
    }
    let found = regex::Regex::new(&format!(
        r"<a?:(\w+)(?:~\d+)?:{emoji}>|https://cdn\.discordapp\.com/emojis/{emoji}\.[\w?&=%]*"
    ))
    .ok()?
    .captures(&message.content)?;
    if let Some(name) = found.get(1) {
        return Some(name.as_str().to_owned());
    }
    let named = url::Url::parse(found.get(0)?.as_str()).ok().and_then(|url| {
        url.query_pairs()
            .find(|(key, _)| key == "name")
            .map(|(_, name)| name.into_owned())
    });
    Some(named.unwrap_or_else(|| "FakeNitroEmoji".to_owned()))
}

/// `getGuildMaxStickerSlots`.
fn sticker_slots(guild: &dc_state::Guild) -> usize {
    if guild
        .features
        .iter()
        .any(|feature| feature == "MORE_STICKERS")
        && guild.premium_tier == 3
    {
        return 120;
    }
    match guild.premium_tier {
        1 => 15,
        2 => 30,
        3 => 60,
        _ => 5,
    }
}

/// The name check of the clone dialog's field.
fn name_error(name: &str) -> Option<&'static str> {
    let length = name.chars().count();
    (!(2..=30).contains(&length)).then_some(
        dc_intl::tr("Name must be between 2 and 30 characters and only contain alphanumeric characters"),
    )
}

impl Root {
    /// Whether the plugin is on and a sticker of this format takes its rows (not a Lottie one).
    fn em_sticker_rows(&self, format: u64) -> bool {
        on() && format != LOTTIE
    }

    /// `PermissionStore.can(MANAGE_GUILD_EXPRESSIONS, guild)` with `editAndDelete`.
    fn em_can_manage(&self, guild: Option<Id>) -> Option<Id> {
        let guild = guild?;
        (flag("editAndDelete")
            && self.my_permission(guild, None, dc_state::permissions::MANAGE_GUILD_EXPRESSIONS))
        .then_some(guild)
    }

    /// The frecency settings the app holds.
    fn em_frecency(&self) -> Option<String> {
        self.fetched
            .get(super::super::actions::FRECENCY_KEY)
            .and_then(|body| body["settings"].as_str())
            .map(str::to_owned)
    }

    /// The Remove From Recents row of an expression that is frecent (`buildRemoveFrecentItem`).
    fn em_recent_row(&self, field: u64, key: &str) -> Option<Entry> {
        if !flag("recents") {
            return None;
        }
        let settings = self.em_frecency()?;
        let frecent = if field == dc_proto::frecency::STICKER_FRECENCY {
            let id = key.parse::<u64>().ok()?;
            dc_proto::frecency::id_map(&settings, field)
                .iter()
                .any(|(known, _)| *known == id)
        } else {
            dc_proto::frecency::emoji_map(&settings, field)
                .iter()
                .any(|(known, _)| known == key)
        };
        frecent.then(|| {
            Entry::Row(
                Row::new(Act::PluginRemoveFromRecents, dc_intl::tr("Remove From Recents"))
                    .icon("plugin_history"),
            )
        })
    }

    /// The picker's expression menus with the plugin's rows (`patchExpressionPickerMenu`).
    pub(in crate::ui) fn with_expression_manager_rows(
        &self,
        mut items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        if !on() {
            return items;
        }
        let reaction = self.picker_for_reaction();
        match target {
            Target::PickerSticker(id) => {
                let Some(sticker) = self.stores.stickers.sticker(id).cloned() else {
                    return items;
                };
                if !self.em_sticker_rows(sticker.format_type) {
                    return items;
                }
                MENU_STICKER.with(|menu| *menu.borrow_mut() = Some((id, sticker.format_type)));
                if let Some(row) =
                    self.em_recent_row(dc_proto::frecency::STICKER_FRECENCY, &id.to_string())
                {
                    let at = items.len().min(1);
                    items.insert(at, row);
                }
                if flag("stickerCopyAndOpen") {
                    items.retain(|entry| {
                        !matches!(entry, Entry::Row(row) if row.act == Act::CopyExpressionLink)
                    });
                    while matches!(items.last(), Some(Entry::Separator)) {
                        items.pop();
                    }
                    push_group(&mut items, sticker_link_rows());
                }
                let mut manage = vec![Entry::Row(
                    Row::new(Act::PluginCloneSticker, dc_intl::tr("Clone Sticker")).icon("plugin_plus"),
                )];
                if sticker.is_guild()
                    && let Some(guild) = self.em_can_manage(sticker.guild_id)
                {
                    let _ = guild;
                    manage.extend(manage_rows(true));
                }
                push_group(&mut items, manage);
            }
            Target::PickerEmoji => {
                let Some(item) = self.context.picker_emoji.clone() else {
                    return items;
                };
                let field = if reaction {
                    dc_proto::frecency::EMOJI_REACTION_FRECENCY
                } else {
                    dc_proto::frecency::EMOJI_FRECENCY
                };
                match &item {
                    super::super::picker::Item::Custom { id, .. } => {
                        if let Some(row) = self.em_recent_row(field, &id.to_string()) {
                            let at = items.len().min(1);
                            items.insert(at, row);
                        }
                        let guild = self
                            .stores
                            .guilds
                            .iter()
                            .find(|guild| guild.has_emoji(*id))
                            .map(|guild| guild.id);
                        let mut group = vec![clone_emoji_row()];
                        if self.em_can_manage(guild).is_some() {
                            group.extend(manage_rows(false));
                        }
                        push_group(&mut items, group);
                    }
                    super::super::picker::Item::Unicode(index) => {
                        let name = dc_tokens::emoji_data::EMOJIS
                            .get(usize::from(*index))
                            .map(|emoji| emoji.names[0])
                            .unwrap_or_default();
                        if let Some(row) = self.em_recent_row(field, name) {
                            let at = items.len().min(1);
                            items.insert(at, row);
                        }
                        // Discord's Copy Emoji of a default emoji has no icon; the plugin gives it CopyIcon.
                        for entry in &mut items {
                            if let Entry::Row(row) = entry
                                && row.act == Act::CopyEmoji
                            {
                                row.icon = Some("clips_copy");
                            }
                        }
                    }
                }
            }
            Target::Image | Target::ForumTag(_) if self.em_menu_emoji(target).is_some() => {
                push_group(&mut items, vec![clone_emoji_row()]);
            }
            _ => {}
        }
        items
    }

    /// A custom emoji's name in the servers here.
    fn em_known_name(&self, emoji: Id) -> Option<String> {
        self.stores
            .guilds
            .iter()
            .flat_map(|guild| guild.emojis.iter())
            .find(|known| known.id == emoji)
            .map(|known| known.name.clone())
    }

    /// The custom emoji Clone Emoji of the open menu is about.
    fn em_menu_emoji(&self, target: Target) -> Option<(Id, String)> {
        match target {
            Target::PickerEmoji => match self.context.picker_emoji.clone()? {
                super::super::picker::Item::Custom { id, name, .. } => Some((id, name)),
                super::super::picker::Item::Unicode(_) => None,
            },
            Target::Image => {
                let (url, _) = self.context.image_target.as_ref()?;
                let id = emoji_of_url(url)?;
                Some((
                    id,
                    self.em_known_name(id).unwrap_or_else(|| dc_intl::t("XBkDoA").to_owned()),
                ))
            }
            Target::ForumTag(tag) => {
                let tag = self
                    .stores
                    .guilds
                    .iter()
                    .flat_map(|guild| guild.channels.iter())
                    .flat_map(|channel| channel.available_tags.iter())
                    .find(|known| known.id == tag)?;
                let id = tag.emoji_id?;
                let name = self
                    .em_known_name(id)
                    .or_else(|| tag.emoji_name.clone().filter(|name| !name.is_empty()))
                    .unwrap_or_else(|| "emoji".to_owned());
                Some((id, name))
            }
            _ => MENU_EMOJI.with_borrow(Clone::clone),
        }
    }

    /// Whether the menu of the emoji with this favourite key in `message` has Clone Emoji.
    pub(in crate::ui) fn expression_manager_message_emoji(
        &self,
        key: &str,
        message: &dc_state::Message,
    ) -> bool {
        if !on() {
            return false;
        }
        let emoji = key.parse::<Id>().ok().and_then(|id| {
            let name = self
                .em_known_name(id)
                .or_else(|| emoji_name_in(id, message))?;
            Some((id, name))
        });
        let named = emoji.is_some();
        MENU_EMOJI.with_borrow_mut(|open| *open = emoji);
        named
    }

    /// Upload as Emoji for the picture the message menu was opened on.
    pub(in crate::ui) fn expression_manager_upload_picture(&mut self, cx: &mut Context<Self>) {
        let (key, url) = self.menu_media_source();
        let Some(url) = self
            .original_source(key.as_deref(), url.as_deref())
            .or_else(|| self.resolve_image_source(key.as_deref(), url))
        else {
            return;
        };
        let file = url::Url::parse(&url)
            .ok()
            .and_then(|url| url.path_segments()?.next_back().map(str::to_owned))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "emoji.png".to_owned());
        self.em_open_studio(url, file, cx);
    }

    /// `openEmojiUploadModal`: Emoji Studio with the picture of `url`, named after `file`.
    fn em_open_studio(&mut self, url: String, file: String, cx: &mut Context<Self>) {
        if self.emoji_studio.is_some() {
            return;
        }
        let fetched = cx
            .background_executor()
            .spawn(async move { crate::sounds::fetch_url_limited(&url, MAX_EMOJI_DOWNLOAD) });
        cx.spawn(async move |this, cx| {
            let fetched = fetched.await;
            let _ = this.update(cx, |this, cx| match fetched {
                Ok(_) if this.emoji_studio.is_some() => {}
                Ok(bytes) => {
                    this.open_emoji_studio_bytes(None, file, bytes, cx);
                }
                Err(error) => {
                    this.em_critical_toast(dc_intl::msg!("plugin.expression-manager.failed-to-open-emoji-modal", error = error), cx);
                }
            });
        })
        .detach();
    }

    /// Whether the open picker is the reaction picker (`EmojiIntention.REACTION`).
    fn picker_for_reaction(&self) -> bool {
        self.picker.as_ref().is_some_and(|picker| {
            matches!(
                picker.target,
                super::super::picker::Target::Reaction { .. }
                    | super::super::picker::Target::InventoryReply(_)
            )
        })
    }

    /// The menu's chosen row, for the sticker or emoji the menu is about.
    pub(in crate::ui) fn expression_manager_act(
        &mut self,
        act: Act,
        target: Target,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        match act {
            Act::PluginCloneSticker => {
                if let Some((sticker, format)) = MENU_STICKER.with(|menu| *menu.borrow()) {
                    self.em_open_clone(sticker, format, cx);
                }
            }
            Act::PluginCloneEmoji => {
                if let Some((emoji, name)) = self.em_menu_emoji(target) {
                    self.em_open_studio(emoji_url(emoji), name, cx);
                }
            }
            Act::PluginEditExpression if target == Target::PickerEmoji => {
                if let Some(super::super::picker::Item::Custom { id, name, .. }) =
                    self.context.picker_emoji.clone()
                    && let Some((guild, animated)) = self.stores.guilds.iter().find_map(|guild| {
                        let known = guild.emojis.iter().find(|known| known.id == id)?;
                        Some((guild.id, known.animated))
                    })
                {
                    self.edit_server_emoji(guild, id, name, animated, cx);
                }
            }
            Act::PluginCopyStickerLink => {
                if let Some((sticker, format)) = MENU_STICKER.with(|menu| *menu.borrow()) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(sticker_url(
                        sticker, format, 512,
                    )));
                    self.show_success_toast(dc_intl::tr("Link copied!").to_owned(), cx);
                }
            }
            Act::PluginOpenStickerLink => {
                if let Some((sticker, format)) = MENU_STICKER.with(|menu| *menu.borrow()) {
                    cx.open_url(&sticker_url(sticker, format, 512));
                }
            }
            Act::PluginEditExpression => {
                if let Some((sticker, _)) = MENU_STICKER.with(|menu| *menu.borrow())
                    && let Some(guild) = self
                        .stores
                        .stickers
                        .sticker(sticker)
                        .and_then(|known| known.guild_id)
                {
                    PENDING_EDIT.with(|pending| *pending.borrow_mut() = Some((guild, sticker)));
                    self.open_server_settings_at(
                        guild,
                        super::super::server_settings::Page::Stickers,
                        cx,
                    );
                    self.request_stickers(guild);
                }
            }
            Act::PluginDeleteExpression => {
                let confirm = match target {
                    Target::PickerSticker(id) => {
                        self.stores.stickers.sticker(id).and_then(|known| {
                            Some(Confirm::Delete {
                                guild: known.guild_id?,
                                id,
                                sticker: true,
                                name: known.name.clone(),
                            })
                        })
                    }
                    Target::PickerEmoji => match self.context.picker_emoji.clone() {
                        Some(super::super::picker::Item::Custom { id, name, .. }) => self
                            .stores
                            .guilds
                            .iter()
                            .find(|guild| guild.has_emoji(id))
                            .map(|guild| Confirm::Delete {
                                guild: guild.id,
                                id,
                                sticker: false,
                                name,
                            }),
                        _ => None,
                    },
                    _ => None,
                };
                CONFIRM.with(|open| *open.borrow_mut() = confirm);
            }
            Act::PluginRemoveFromRecents => {
                let reaction = self.picker_for_reaction();
                let confirm = match target {
                    Target::PickerSticker(id) => Some(Confirm::Recents {
                        field: dc_proto::frecency::STICKER_FRECENCY,
                        key: id.to_string(),
                        sticker: true,
                    }),
                    Target::PickerEmoji => {
                        self.context
                            .picker_emoji
                            .clone()
                            .map(|item| Confirm::Recents {
                                field: if reaction {
                                    dc_proto::frecency::EMOJI_REACTION_FRECENCY
                                } else {
                                    dc_proto::frecency::EMOJI_FRECENCY
                                },
                                key: match item {
                                    super::super::picker::Item::Custom { id, .. } => id.to_string(),
                                    super::super::picker::Item::Unicode(index) => {
                                        dc_tokens::emoji_data::EMOJIS
                                            .get(usize::from(index))
                                            .map(|emoji| emoji.names[0].to_owned())
                                            .unwrap_or_default()
                                    }
                                },
                                sticker: false,
                            })
                    }
                    _ => None,
                };
                // "The confirm modal closes the reaction popup, so skip confirmation."
                if let Some(confirm) = confirm {
                    if shift || reaction {
                        self.em_confirmed(confirm, cx);
                    } else {
                        CONFIRM.with(|open| *open.borrow_mut() = Some(confirm));
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// The message menu's sticker under the pointer (for its rows).
    pub(in crate::ui) fn expression_manager_message_sticker(&self, sticker: Id) -> Option<bool> {
        let format = self
            .stores
            .stickers
            .sticker(sticker)
            .map(|known| known.format_type)
            .or_else(|| self.message_sticker_format(sticker))?;
        if !self.em_sticker_rows(format) {
            return None;
        }
        MENU_STICKER.with(|menu| *menu.borrow_mut() = Some((sticker, format)));
        Some(flag("stickerCopyAndOpen"))
    }

    /// A sticker's format from the open channel's messages (`message.stickerItems`).
    fn message_sticker_format(&self, sticker: Id) -> Option<u64> {
        let channel = self.channel?;
        self.stores
            .messages
            .get(&channel)?
            .iter()
            .flat_map(|message| message.sticker_items.iter())
            .find(|(id, _, _)| *id == sticker)
            .map(|(_, _, format)| *format)
    }

    pub(super) fn em_open_clone(&mut self, sticker: Id, format: u64, cx: &mut Context<Self>) {
        let known = self.stores.stickers.sticker(sticker).cloned();
        let name = known
            .as_ref()
            .map(|known| known.name.clone())
            .or_else(|| {
                let channel = self.channel?;
                self.stores
                    .messages
                    .get(&channel)?
                    .iter()
                    .flat_map(|message| message.sticker_items.iter())
                    .find(|(id, _, _)| *id == sticker)
                    .map(|(_, name, _)| name.clone())
            })
            .unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(super::super::editor_style(), cx);
            editor.set_single_line(true);
            editor.set_text(&name);
            editor
        });
        let events = cx.subscribe(&editor, |_, _, _: &EditorEvent, cx| cx.notify());
        self.request_image(
            format!("em-sticker:{sticker}"),
            sticker_url(sticker, format, 128),
        );
        CLONE.with(|open| {
            *open.borrow_mut() = Some(CloneDialog {
                sticker,
                format,
                name: editor,
                tags: known
                    .as_ref()
                    .and_then(|known| known.tags.clone())
                    .unwrap_or_default(),
                description: known
                    .as_ref()
                    .and_then(|known| known.description.clone())
                    .unwrap_or_default(),
                cloning: false,
                _events: events,
            })
        });
    }

    /// `getGuildCandidates`: the servers you may add a sticker to that have a free slot, by name.
    fn em_candidates(&self) -> Vec<&dc_state::Guild> {
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let mut guilds: Vec<&dc_state::Guild> = self
            .stores
            .guilds
            .iter()
            .filter(|guild| {
                (guild.owner_id.is_some() && guild.owner_id == me)
                    || self.my_permission(guild.id, None, CREATE_EXPRESSIONS)
            })
            .filter(|guild| {
                self.stores.stickers.guild_stickers(guild.id).len() < sticker_slots(guild)
            })
            .collect();
        guilds.sort_by(|a, b| a.name.cmp(&b.name));
        guilds
    }

    /// `doClone` into `guild`.
    fn em_clone_into(&mut self, guild: Id, cx: &mut Context<Self>) {
        let Some((sticker, format, name, tags, description)) = CLONE.with(|open| {
            let mut open = open.borrow_mut();
            let dialog = open.as_mut().filter(|dialog| !dialog.cloning)?;
            dialog.cloning = true;
            Some((
                dialog.sticker,
                dialog.format,
                dialog.name.read(cx).text().to_owned(),
                dialog.tags.clone(),
                dialog.description.clone(),
            ))
        }) else {
            return;
        };
        let _ = self.requests.send(crate::net::Request::PluginCloneSticker {
            key: format!("{CLONE_KEY}{guild}"),
            guild,
            sticker,
            format,
            name,
            tags,
            description,
        });
        cx.notify();
    }

    /// A clone's answer. True when the key was the plugin's.
    pub(in crate::ui) fn expression_manager_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(guild) = key.strip_prefix(CLONE_KEY) {
            CLONE.with(|open| {
                if let Some(dialog) = open.borrow_mut().as_mut() {
                    dialog.cloning = false;
                }
            });
            let name = body["name"].as_str().unwrap_or_default().to_owned();
            if body["ok"] == true {
                let place = guild
                    .parse::<Id>()
                    .ok()
                    .and_then(|guild| self.stores.guild(guild))
                    .map_or_else(|| dc_intl::tr("your server").to_owned(), |guild| guild.name.clone());
                self.show_success_toast(dc_intl::msg!("plugin.expression-manager.cloned", name = name, place = place), cx);
            } else {
                let message = body["message"]
                    .as_str()
                    .unwrap_or(dc_intl::tr("Something went wrong (check console!)"))
                    .to_owned();
                self.em_critical_toast(dc_intl::msg!("plugin.expression-manager.failed-to-clone", message = message), cx);
            }
            cx.notify();
            return true;
        }
        if let Some(rest) = key.strip_prefix(DELETE_KEY) {
            let sticker = rest.starts_with("sticker");
            if body["ok"] == true {
                let text = if sticker {
                    dc_intl::tr("Sticker deleted successfully.")
                } else {
                    dc_intl::tr("Emoji deleted successfully.")
                };
                self.show_success_toast(text.to_owned(), cx);
            } else {
                let text = if sticker {
                    dc_intl::tr("Failed to delete Sticker")
                } else {
                    dc_intl::tr("Failed to delete Emoji")
                };
                self.em_critical_toast(text.to_owned(), cx);
            }
            return true;
        }
        false
    }

    /// The server's sticker list came: an Edit Sticker waiting for it opens its dialog.
    pub(in crate::ui) fn expression_manager_stickers_listed(
        &mut self,
        guild: Id,
        cx: &mut Context<Self>,
    ) {
        let Some((pending_guild, sticker)) = PENDING_EDIT.with(|pending| *pending.borrow()) else {
            return;
        };
        if pending_guild != guild {
            return;
        }
        PENDING_EDIT.with(|pending| pending.borrow_mut().take());
        let listed = self
            .fetched
            .get(&format!(
                "{}{guild}",
                super::super::server_stickers::STICKERS_PREFIX
            ))
            .and_then(|body| body.as_array().cloned())
            .unwrap_or_default();
        if let Some(value) = listed
            .iter()
            .find(|value| value["id"].as_str() == Some(sticker.to_string().as_str()))
        {
            self.edit_sticker(guild, value, cx);
        }
    }

    /// `variant: "critical"`.
    fn em_critical_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.put_icon_toast(
            text,
            ("icons/login_error.svg", "--icon-feedback-critical"),
            cx,
        );
    }

    /// A confirmed Delete or Remove From Recents.
    fn em_confirmed(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        match confirm {
            Confirm::Delete {
                guild, id, sticker, ..
            } => {
                let kind = if sticker { "stickers" } else { "emojis" };
                let _ = self.requests.send(crate::net::Request::Rest {
                    key: Some(format!(
                        "{DELETE_KEY}{}:{id}",
                        if sticker { "sticker" } else { "emoji" }
                    )),
                    method: reqwest::Method::DELETE,
                    route: format!("/guilds/{guild}/{kind}/{id}"),
                    body: None,
                });
            }
            Confirm::Recents {
                field,
                key,
                sticker,
            } => {
                let Some(settings) = self.em_frecency() else {
                    return;
                };
                let entry = if sticker {
                    key.parse::<u64>()
                        .ok()
                        .map(dc_proto::frecency::EntryKey::Id)
                } else {
                    Some(dc_proto::frecency::EntryKey::Text(&key))
                };
                let Some(updated) = entry
                    .and_then(|entry| dc_proto::frecency::without_entry(&settings, field, entry))
                else {
                    return;
                };
                // `FrecencyUserSettingsActionCreators.updateAsync`: the settings go back whole, and the app's copy
                // follows at once.
                if let Some(body) = self.fetched.get_mut(super::super::actions::FRECENCY_KEY) {
                    body["settings"] = Value::from(updated.clone());
                }
                let _ = self.requests.send(crate::net::Request::Rest {
                    key: None,
                    method: reqwest::Method::PATCH,
                    route: "/users/@me/settings-proto/2".to_owned(),
                    body: Some(serde_json::json!({"settings": updated})),
                });
            }
        }
        cx.notify();
    }

    /// The clone dialog and the confirmations.
    pub(in crate::ui) fn expression_manager_dialogs(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use super::super::{color, modal};
        if let Some(confirm) = CONFIRM.with(|open| open.borrow().clone()) {
            let (title, subtitle, confirm_text) = match &confirm {
                Confirm::Delete { sticker, name, .. } => (
                    dc_intl::msg!("plugin.expression-manager.delete", name = name),
                    if *sticker {
                        dc_intl::tr("Are you sure you want to delete this sticker?")
                    } else {
                        dc_intl::tr("Are you sure you want to delete this emoji?")
                    },
                    dc_intl::t("oyYWHE"),
                ),
                Confirm::Recents { sticker, .. } => (
                    dc_intl::tr("Remove From Recents").to_owned(),
                    if *sticker {
                        dc_intl::t("plugin.expression-manager.reset-sticker")
                    } else {
                        dc_intl::t("plugin.expression-manager.reset-emoji")
                    },
                    dc_intl::tr("Do it"),
                ),
            };
            let chosen = confirm.clone();
            let spec = modal::Spec {
                id: "em-confirm",
                title: title.into(),
                subtitle: Some(div().child(subtitle).into_any_element()),
                body: None,
                buttons: vec![
                    modal::button(
                        "em-confirm-cancel",
                        dc_intl::tr("Cancel"),
                        modal::Tone::Secondary,
                        |_, _, cx| {
                            CONFIRM.with(|open| open.borrow_mut().take());
                            cx.notify();
                        },
                    ),
                    modal::button(
                        "em-confirm-ok",
                        confirm_text,
                        modal::Tone::Critical,
                        move |this, _, cx| {
                            CONFIRM.with(|open| open.borrow_mut().take());
                            this.em_confirmed(chosen.clone(), cx);
                        },
                    ),
                ],
                close: Box::new(|_: &mut Root, _, cx| {
                    CONFIRM.with(|open| open.borrow_mut().take());
                    cx.notify();
                }),
            };
            return Some(modal::render(spec, cx));
        }
        let (name, editor, cloning) = CLONE.with(|open| {
            open.borrow()
                .as_ref()
                .map(|dialog| (dialog.name.clone(), dialog.name.clone(), dialog.cloning))
        })?;
        let typed = name.read(cx).text().to_owned();
        let error = name_error(&typed);
        let guilds = self.em_candidates();
        let tiles = guilds.iter().map(|guild| {
            let id = guild.id;
            let picture = guild
                .icon
                .as_ref()
                .and_then(|_| self.images.get(&format!("guild:{id}")).cloned());
            let acronym = super::server_info::acronym(&guild.name);
            // `getAcronymFontSize`: by the acronym's length.
            let font = [20., 20., 18., 18., 16., 14., 12.]
                .get(acronym.chars().count())
                .copied()
                .unwrap_or(4.);
            let tile = div()
                .id(SharedString::from(format!("em-guild-{id}")))
                .size(px(64.))
                .rounded_full()
                .overflow_hidden()
                .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                .flex()
                .items_center()
                .justify_center()
                .when(cloning, |this| this.opacity(0.5))
                .when(!cloning, |this| this.cursor_pointer())
                .child(match picture {
                    Some(picture) => img(picture).size(px(64.)).rounded_full().into_any_element(),
                    None => div()
                        .w_full()
                        .text_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(font))
                        .text_color(color("--text-default"))
                        .child(crate::emoji_font::name(acronym))
                        .into_any_element(),
                })
                .on_click(cx.listener(move |this, _, _, cx| this.em_clone_into(id, cx)));
            self.with_tip(
                format!("em-guild-tip-{id}"),
                super::super::tooltip::Tip::body(
                    super::super::tooltip::Body::Text(guild.name.clone().into()),
                    super::super::tooltip::Side::Top,
                ),
                tile,
                cx,
            )
            .into_any_element()
        });
        let body = div()
            .pb(px(16.))
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::tr("Custom Name")),
            )
            .child(
                div()
                    .h(px(40.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color(if error.is_some() {
                        "--text-feedback-critical"
                    } else {
                        "--input-border-default"
                    }))
                    .bg(color("--input-background-default"))
                    .flex()
                    .items_center()
                    .child(editor),
            )
            .children(error.map(|error| {
                div()
                    .mt(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-feedback-critical"))
                    .child(error)
            }))
            .child(
                div()
                    .mt(px(16.))
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .items_center()
                    .gap(px(8.))
                    .children(tiles),
            )
            .into_any_element();
        let spec = modal::Spec {
            id: "em-clone",
            title: dc_intl::msg!("plugin.expression-manager.clone", name = typed).into(),
            subtitle: None,
            body: Some(body),
            buttons: Vec::new(),
            close: Box::new(|_: &mut Root, _, cx| {
                CLONE.with(|open| open.borrow_mut().take());
                cx.notify();
            }),
        };
        Some(modal::render(spec, cx))
    }
}

/// Clone Emoji (`buildCloneItem`).
fn clone_emoji_row() -> Entry {
    Entry::Row(Row::new(Act::PluginCloneEmoji, dc_intl::tr("Clone Emoji")).icon("plugin_plus"))
}

/// Copy Sticker Link and Open Sticker Link (`buildStickerLinkItems`).
fn sticker_link_rows() -> Vec<Entry> {
    vec![
        Entry::Row(Row::new(Act::PluginCopyStickerLink, dc_intl::tr("Copy Sticker Link")).icon("plugin_link")),
        Entry::Row(
            Row::new(Act::PluginOpenStickerLink, dc_intl::tr("Open Sticker Link"))
                .icon("plugin_link")
                .trailing("plugin_top_right_arrow"),
        ),
    ]
}

/// Edit and Delete (`buildManageExpressionItems`).
fn manage_rows(sticker: bool) -> Vec<Entry> {
    let (edit, delete) = if sticker {
        (dc_intl::tr("Edit Sticker"), dc_intl::tr("Delete Sticker"))
    } else {
        (dc_intl::tr("Edit Emoji"), dc_intl::tr("Delete Emoji"))
    };
    let mut delete = Row::new(Act::PluginDeleteExpression, delete).icon("plugin_trash");
    delete.danger = true;
    vec![
        Entry::Row(
            Row::new(Act::PluginEditExpression, edit).icon("menu_edit_message"),
        ),
        Entry::Row(delete),
    ]
}

/// A group of its own at the end (`children.push(<MenuGroup>)`).
fn push_group(items: &mut Vec<Entry>, group: Vec<Entry>) {
    if group.is_empty() {
        return;
    }
    if !items.is_empty() {
        items.push(Entry::Separator);
    }
    items.extend(group);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_is_found_by_its_picture_and_named_from_the_message() {
        assert_eq!(emoji_of_url(&emoji_url(7)), Some(7));
        assert_eq!(emoji_of_url("https://cdn.discordapp.com/emojis/7"), None);
        assert_eq!(emoji_of_url("https://example.com/emojis/7.png"), None);
        let named = |content: &str, reactions: Value| {
            let message = dc_state::Message::from_value(&serde_json::json!({
                "id": "1", "channel_id": "2", "content": content, "reactions": reactions,
                "timestamp": "2026-01-01T00:00:00+00:00",
                "author": {"id": "3", "username": "a"},
            }))
            .unwrap();
            emoji_name_in(7, &message)
        };
        let none = || serde_json::json!([]);
        assert_eq!(named("hi <a:wave:7>", none()).as_deref(), Some("wave"));
        assert_eq!(named("hi <:wave~1:7>", none()).as_deref(), Some("wave"));
        assert_eq!(named("hi <:wave:8>", none()), None);
        let link = "https://cdn.discordapp.com/emojis/7.webp?size=48";
        assert_eq!(named(link, none()).as_deref(), Some("FakeNitroEmoji"));
        assert_eq!(
            named(&format!("{link}&name=blob"), none()).as_deref(),
            Some("blob")
        );
        let reaction = serde_json::json!([{"emoji": {"id": "7", "name": "party"}, "count": 1}]);
        assert_eq!(named("", reaction).as_deref(), Some("party"));
    }

    #[test]
    fn stickers_follow_the_originals_tables() {
        assert_eq!(
            sticker_url(5, 4, 512),
            "https://media.discordapp.net/stickers/5.gif?size=512&lossless=true&animated=true"
        );
        assert_eq!(sticker_ext(2), "png");
        assert_eq!(sticker_ext(3), "json");
        assert!(name_error("a").is_some());
        assert!(name_error("ab").is_none());
        assert!(name_error(&"x".repeat(31)).is_some());
        let mut guild = dc_state::Guild::from_value(
            &serde_json::json!({"id": "1", "name": "g", "channels": []}),
        )
        .unwrap();
        assert_eq!(sticker_slots(&guild), 5);
        guild.premium_tier = 3;
        assert_eq!(sticker_slots(&guild), 60);
        guild.features.push("MORE_STICKERS".to_owned());
        assert_eq!(sticker_slots(&guild), 120);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;

    #[test]
    fn a_custom_emoji_can_be_cloned_from_every_menu_and_edited_where_you_manage_it() {
        super::super::test_root::run(ID, |root, _| {
            let labels = |root: &Root, target: Target| -> Vec<String> {
                root.with_expression_manager_rows(Vec::new(), target)
                    .into_iter()
                    .filter_map(|entry| match entry {
                        Entry::Row(row) => Some(row.label),
                        _ => None,
                    })
                    .collect()
            };
            let pick = |id| super::super::super::picker::Item::Custom {
                id,
                name: "wave".to_owned(),
                animated: false,
            };
            root.stores.dispatch(
                "GUILD_EMOJIS_UPDATE",
                &serde_json::json!({
                    "guild_id": "40",
                    "emojis": [{"id": "7", "name": "wave", "available": true}],
                }),
            );
            root.context.picker_emoji = Some(pick(7));
            assert_eq!(
                labels(root, Target::PickerEmoji),
                ["Clone Emoji", "Edit Emoji", "Delete Emoji"]
            );
            root.context.picker_emoji = Some(pick(8));
            assert_eq!(labels(root, Target::PickerEmoji), ["Clone Emoji"]);
            root.context.image_target = Some((emoji_url(7), None));
            assert_eq!(labels(root, Target::Image), ["Clone Emoji"]);
            assert_eq!(
                root.em_menu_emoji(Target::Image),
                Some((7, "wave".to_owned()))
            );
            root.context.image_target = Some(("https://example.com/a.png".to_owned(), None));
            assert!(labels(root, Target::Image).is_empty());
        });
    }
}
