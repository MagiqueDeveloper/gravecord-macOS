//! Ctrl+F and the token checks of the search box, against what the client knows of channels, threads and people.
use super::tokens::{self, Filter, Names, Scope, Token};
use super::*;
use dc_state::{Channel, ChannelKind, Guild};

/// The names a server's channels are searched by: a text channel under its name, the second of a name as `name~1`
/// (`getTextChannelNameDisambiguations`, counted in channel order), any other channel under its name.
pub(in crate::ui) fn guild_channel_names(guild: &Guild) -> Vec<(Id, String)> {
    let text_like =
        |channel: &&Channel| crate::ui::channel_settings::should_slug_channel_name(channel.kind);
    let mut text: Vec<&Channel> = guild.channels.iter().filter(text_like).collect();
    text.sort_by_key(|channel| (channel.position, channel.id));
    let names = tokens::disambiguate(text.iter().map(|channel| channel.name.as_str()));
    let mut out: Vec<(Id, String)> = text
        .iter()
        .zip(names)
        .map(|(channel, name)| (channel.id, name))
        .collect();
    out.extend(
        guild
            .channels
            .iter()
            .filter(|channel| channel.kind != ChannelKind::Category && !text_like(channel))
            .map(|channel| (channel.id, channel.name.clone())),
    );
    out
}

/// What the search box checks a typed answer against.
struct Known<'a>(&'a Root);

impl Names for Known<'_> {
    fn user(&self, value: &str) -> Option<Id> {
        let stores = &self.0.stores;
        if value == "@me" {
            return stores.current_user.as_ref().map(|me| me.id);
        }
        // Where a tag has a number, the name alone names nobody.
        let (name, number) = match value.split_once('#') {
            Some((name, number)) => (name, Some(number)),
            None => (value, None),
        };
        let named = |user: &&dc_state::User| {
            user.username == name && user.legacy_discriminator() == number
        };
        let mut known = stores.current_user.iter().chain(stores.users.values());
        let found = known.find(named).or_else(|| {
            let members = stores.members.of(self.0.guild?);
            members.iter().map(|member| &member.user).find(named)
        });
        found.map(|user| user.id)
    }

    fn channels(&self, name: &str) -> Vec<Id> {
        let root = self.0;
        if let Some(guild) = root.current_guild() {
            // Every channel of the name, or the one told apart by its number.
            let told_apart = guild_channel_names(guild).into_iter();
            let channels = told_apart.filter(|(id, known)| {
                known == name
                    || guild
                        .channels
                        .iter()
                        .any(|channel| channel.id == *id && channel.name == name)
            });
            let threads = guild.threads.iter().filter(|thread| thread.name == name);
            return channels
                .map(|(id, _)| id)
                .chain(threads.map(|thread| thread.id))
                .collect();
        }
        root.stores
            .private_channels
            .iter()
            .filter(|dm| root.dm_search_name(dm).is_some_and(|known| known == name))
            .map(|dm| dm.id)
            .collect()
    }

    fn offers(&self, filter: Filter) -> bool {
        self.0.search_offers(filter)
    }
}

impl Root {
    /// Brings the token boxes of the search box up to date with its text.
    pub(super) fn refresh_search_tokens(&self, field: &Entity<Editor>, cx: &mut Context<Self>) {
        let editor = field.read(cx);
        if editor.tokens_checked() {
            return;
        }
        let text = editor.text().to_owned();
        let spans = self.search_tokens(&text);
        field.update(cx, |editor, _| editor.set_tokens(&text, spans));
    }

    /// The filters and answers of a query, each answer checked against the known names.
    pub(super) fn search_tokens(&self, text: &str) -> Vec<crate::editor::TokenSpan> {
        tokens::tokenize(text, &Known(self))
    }

    /// The tokens of a query with what each answer stands for.
    pub(in crate::ui) fn scan_search(&self, text: &str) -> Vec<Token> {
        tokens::scan(text, &Known(self))
    }

    /// The text Ctrl+F puts in the box (`FOCUS_SEARCH` with `prefillCurrentChannel`, module 586944 `ee`): the filter
    /// for the open channel, thread or conversation. Nothing for a place the filter cannot name: no open channel, or
    /// one the server obfuscates.
    pub(super) fn search_prefill(&self) -> Option<String> {
        if let Some(guild) = self.current_guild() {
            if let Some(channel) = self.current_channel() {
                if channel.is_obfuscated() {
                    return None;
                }
                let name = guild_channel_names(guild)
                    .into_iter()
                    .find(|(id, _)| *id == channel.id)
                    .map_or_else(|| channel.name.clone(), |(_, name)| name);
                return (!name.is_empty()).then(|| tokens::prefill(Scope::Channel(&name)));
            }
            let thread = self.current_thread()?;
            return (!thread.name.is_empty()).then(|| tokens::prefill(Scope::Thread(&thread.name)));
        }
        // A search of one conversation has no `in:` filter: the box is only focused.
        let dm = self.current_dm().filter(|_| self.search_all_dms())?;
        let name = self.dm_search_name(dm)?;
        Some(tokens::prefill(if dm.kind == 1 {
            Scope::Dm(&name)
        } else {
            Scope::Group(&name)
        }))
    }

    /// Ctrl+F: the box is replaced by the open place's `in:` filter and focused, with the caret after it. Where
    /// there is none to name, it is only focused (Ctrl+Shift+F always only focuses).
    pub(in crate::ui) fn focus_search_in_channel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = self.search_prefill() else {
            self.focus_search(window, cx);
            return;
        };
        let field = self.ensure_search(window, cx);
        // The header takes out the place's own search; done here so the filter is not wiped after.
        self.enter_search_place(cx);
        field.update(cx, |editor, cx| {
            editor.set_text(&query);
            cx.notify();
        });
        self.focus_search(window, cx);
    }
}
