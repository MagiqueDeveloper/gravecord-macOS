//! The searches made before, under the empty search box: SearchHistoryStore (module 586944), kept through module 616252
//! as each search starts. Five per server or conversation, the newest first. The official client empties the store when
//! the account signs out; here an account has its own lists, so switching accounts keeps them and signing out of one
//! forgets that one's.
use super::tokens::{Answer, Filter, Kind, Token};
use super::*;
use crate::ui::tooltip::{Body, Side, Tip};
use serde_json::{Map, Value};

const STORAGE_KEY: &str = "SearchHistory";
/// `r.length > 5 && r.splice(5, r.length)`.
const KEPT: usize = 5;

/// `SEARCH_HISTORY_WEB_ADD_ITEM`: a query searched before moves to the top, one that goes on from the newest replaces
/// it, any other goes above it.
fn add(list: &mut Vec<String>, query: &str) {
    let query = query.trim();
    if query.is_empty() {
        return;
    }
    if let Some(at) = list.iter().position(|old| old == query) {
        list[..=at].rotate_right(1);
    } else if list
        .first()
        .is_some_and(|newest| query.starts_with(newest.as_str()))
    {
        list[0] = query.to_owned();
    } else {
        list.insert(0, query.to_owned());
    }
    list.truncate(KEPT);
}

fn list_of(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|query| !query.trim().is_empty())
        .take(KEPT)
        .map(str::to_owned)
        .collect()
}

/// `store` with the list of one place of one account changed by `edit`; an empty list leaves no entry.
fn edited(
    store: Value,
    account: &str,
    place: &str,
    edit: impl FnOnce(&mut Vec<String>),
) -> Map<String, Value> {
    let Value::Object(mut store) = store else {
        return edited(Value::Object(Map::new()), account, place, edit);
    };
    let mut places = match store.remove(account) {
        Some(Value::Object(places)) => places,
        _ => Map::new(),
    };
    let mut list = places.remove(place).as_ref().map(list_of).unwrap_or_default();
    edit(&mut list);
    if !list.is_empty() {
        places.insert(place.to_owned(), list.into());
    }
    if !places.is_empty() {
        store.insert(account.to_owned(), Value::Object(places));
    }
    store
}

fn save(store: Map<String, Value>) {
    if store.is_empty() {
        crate::storage::remove(STORAGE_KEY);
    } else {
        crate::storage::set(STORAGE_KEY, Value::Object(store));
    }
}

/// The account signed out or left the account list.
pub(crate) fn forget(account: u64) {
    if let Some(Value::Object(mut store)) = crate::storage::get(STORAGE_KEY)
        && store.remove(&account.to_string()).is_some()
    {
        save(store);
    }
}

/// `EH` of module 822382: inside one conversation the rows leave out the `in:` filter and its answer.
pub(super) fn without_channels(query: &str) -> String {
    let mut out = String::new();
    for token in tokens::scan(query, &tokens::Anything) {
        if !matches!(
            token.kind,
            Kind::Filter(Filter::In) | Kind::Answer(Filter::In, _)
        ) {
            out.push_str(&query[token.range]);
        }
    }
    out.trim().to_owned()
}

/// What a row draws of a query (`eT` of module 586944): its parts, without the space around them.
fn pieces<'a>(query: &'a str, tokens: &'a [Token]) -> Vec<(&'a str, &'a Kind)> {
    tokens
        .iter()
        .map(|token| (query[token.range.clone()].trim(), &token.kind))
        .filter(|(part, _)| !part.is_empty())
        .collect()
}

impl Root {
    /// The account and the place whose searches are listed (`Jl` of module 822382): the server, else the open
    /// conversation, which also names the list while the search covers every conversation.
    fn history_place(&self) -> Option<(String, String)> {
        let account = self.stores.current_user.as_ref()?.id;
        let place = self.guild.or(self.channel)?;
        Some((account.to_string(), place.to_string()))
    }

    fn edit_search_history(&self, edit: impl FnOnce(&mut Vec<String>)) {
        if let Some((account, place)) = self.history_place() {
            let store = crate::storage::get(STORAGE_KEY).unwrap_or_default();
            save(edited(store, &account, &place, edit));
        }
    }

    pub(super) fn remember_search(&self, query: &str) {
        self.edit_search_history(|list| add(list, query));
    }

    /// The queries the popout lists, with their tokens; none under Streamer Mode's Hide Personal Information.
    pub(super) fn past_searches(&self) -> Vec<(String, Vec<Token>)> {
        if self.streamer_hides_personal() {
            return Vec::new();
        }
        let Some((account, place)) = self.history_place() else {
            return Vec::new();
        };
        let list = crate::storage::read(STORAGE_KEY, |store| list_of(&store[&account][&place]));
        let one_conversation = self.guild.is_none() && !self.search_all_dms();
        let mut shown: Vec<(String, Vec<Token>)> = Vec::new();
        for query in list {
            let query = if one_conversation {
                without_channels(&query)
            } else {
                query
            };
            if !query.is_empty() && !shown.iter().any(|(known, _)| *known == query) {
                let tokens = self.scan_search(&query);
                shown.push((query, tokens));
            }
        }
        shown
    }

    /// A query with its filters and answers in boxes (`eO` of module 804227).
    pub(super) fn search_label(&self, query: &str, tokens: &[Token]) -> AnyElement {
        let pieces = pieces(query, tokens);
        let last = pieces.len().saturating_sub(1);
        let pieces = pieces.into_iter().enumerate();
        div()
            .flex()
            .items_center()
            .min_w(px(0.))
            .overflow_hidden()
            .font_weight(FontWeight(600.))
            .text_color(color("--text-strong"))
            .children(pieces.map(|(at, (part, kind))| self.search_piece(part, kind, at == last)))
            .into_any_element()
    }

    fn search_piece(&self, part: &str, kind: &Kind, last: bool) -> AnyElement {
        let pill = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .py(px(3.))
                .bg(color("--background-mod-strong"))
        };
        let answer = match kind {
            Kind::Text => {
                return div()
                    .map(|text| match last {
                        // The end of a query wider than the row gives way.
                        true => text.flex_1().min_w(px(0.)).truncate(),
                        false => text.flex_none().mr(px(8.)),
                    })
                    .child(part.to_owned())
                    .into_any_element();
            }
            Kind::Filter(_) => {
                return pill()
                    .rounded_l(px(4.))
                    .pl(px(6.))
                    .pr(px(2.))
                    .child(part.to_owned())
                    .into_any_element();
            }
            Kind::Answer(_, answer) => answer,
        };
        let pill = pill()
            .rounded_r(px(4.))
            .pl(px(2.))
            .pr(px(6.))
            .mr(px(8.))
            .gap(px(4.));
        let named = match answer {
            Answer::User(id) => self
                .search_person(*id)
                .map(|user| (Some(self.search_avatar(user, 16.)), user.username.clone())),
            Answer::Channels(ids) => ids.first().and_then(|id| {
                let mark = self.search_channel_mark(*id, 16., "--text-default");
                Some((mark, self.search_channel_name(*id)?))
            }),
            _ => None,
        };
        match named {
            Some((mark, name)) => pill.children(mark).child(crate::emoji_font::name(name)),
            None => pill.child(part.to_owned()),
        }
        .into_any_element()
    }

    /// `E3` of module 822382: a channel by its name, told apart from others of it, a thread by its name, a direct
    /// message by the other person's.
    pub(in crate::ui) fn search_channel_name(&self, id: Id) -> Option<String> {
        if let Some(guild) = self.current_guild() {
            let Some(channel) = guild.channels.iter().find(|channel| channel.id == id) else {
                let thread = guild.threads.iter().find(|thread| thread.id == id)?;
                return Some(thread.name.clone());
            };
            let mut others = guild.channels.iter().filter(|other| other.id != id);
            if others.any(|other| other.name == channel.name) {
                let names = super::prefill::guild_channel_names(guild);
                let name = names.into_iter().find(|(known, _)| *known == id);
                return name.map(|(_, name)| name);
            }
            return Some(channel.name.clone());
        }
        let dm = self.stores.private_channels.iter().find(|dm| dm.id == id)?;
        self.dm_search_name(dm)
    }

    /// The bin at the head of the earlier searches (`clearSearchHistory_lm2_KW`), which empties the list.
    pub(super) fn clear_searches_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let clear = div()
            .id("search-history-clear")
            .group("search-history-clear")
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit_search_history(Vec::clear);
                this.refresh_search_suggestions();
                cx.notify();
            }))
            .child(
                icon("search_trash", 18., "--text-subtle")
                    .group_hover("search-history-clear", |style| {
                        style.text_color(color("--text-strong"))
                    }),
            );
        self.with_tip(
            "search-history-clear",
            Tip::body(Body::Text(dc_intl::t!("dwAvX1").into()), Side::Left),
            clear,
            cx,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searched(queries: &[&str]) -> Vec<String> {
        let mut list = Vec::new();
        for query in queries {
            add(&mut list, query);
        }
        list
    }

    #[test]
    fn the_newest_five_searches_are_kept_without_repeats() {
        assert_eq!(searched(&["cat", " ", "dog "]), ["dog", "cat"]);
        assert_eq!(searched(&["a1", "b", "c", "a1"]), ["a1", "c", "b"]);
        assert_eq!(
            searched(&["a", "b", "c", "d", "e", "f"]),
            ["f", "e", "d", "c", "b"]
        );
    }

    #[test]
    fn a_search_that_goes_on_from_the_newest_replaces_it() {
        assert_eq!(searched(&["dog", "cat", "cat food"]), ["cat food", "dog"]);
        // Only from the newest one.
        assert_eq!(
            searched(&["cat", "dog", "cat food"]),
            ["cat food", "dog", "cat"]
        );
    }

    #[test]
    fn each_account_and_place_has_its_own_list() {
        let store = edited(Value::Null, "1", "10", |list| add(list, "one"));
        let store = edited(Value::Object(store), "1", "20", |list| add(list, "two"));
        let store = edited(Value::Object(store), "2", "10", |list| add(list, "three"));
        let store = Value::Object(store);
        assert_eq!(list_of(&store["1"]["10"]), ["one"]);
        assert_eq!(list_of(&store["1"]["20"]), ["two"]);
        assert_eq!(list_of(&store["2"]["10"]), ["three"]);
        // Clearing the last list of an account leaves nothing of it.
        let store = edited(store, "2", "10", Vec::clear);
        assert!(!store.contains_key("2"));
        assert!(store.contains_key("1"));
    }

    #[test]
    fn a_conversations_rows_leave_out_the_channel_filter() {
        assert_eq!(without_channels("in:lorean hello"), "hello");
        assert_eq!(
            without_channels("hello in:\"my group\" has:image"),
            "hello  has:image"
        );
        assert_eq!(without_channels("in:lorean "), "");
        assert_eq!(without_channels("from:lorean x"), "from:lorean x");
    }

    #[test]
    fn a_row_splits_a_query_into_text_filters_and_answers() {
        let query = "hello from: lorean has:image cat food";
        let tokens = tokens::scan(query, &tokens::Anything);
        let filter = |filter| Kind::Filter(filter);
        let word = Answer::Word("image".to_owned());
        assert_eq!(
            pieces(query, &tokens),
            vec![
                ("hello", &Kind::Text),
                ("from:", &filter(Filter::From)),
                ("lorean", &Kind::Answer(Filter::From, Answer::User(0))),
                ("has:", &filter(Filter::Has)),
                ("image", &Kind::Answer(Filter::Has, word)),
                ("cat food", &Kind::Text),
            ]
        );
    }
}
