//! The searches made before, under the empty search box: SearchHistoryStore (module 586944), kept through module 616252
//! as each search starts. Five per server or conversation, the newest first. The official client empties the store when
//! the account signs out; here an account has its own lists, so switching accounts keeps them and signing out of one
//! forgets that one's.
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
fn without_channels(query: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    let mut answer_goes = false;
    for span in tokens::lenient(query) {
        out.push_str(&query[at..span.range.start]);
        let channel = if span.filter {
            answer_goes = query[span.range.clone()].eq_ignore_ascii_case("in:");
            answer_goes
        } else {
            std::mem::take(&mut answer_goes)
        };
        if !channel {
            out.push_str(&query[span.range.clone()]);
        }
        at = span.range.end;
    }
    out.push_str(&query[at..]);
    out.trim().to_owned()
}

/// What a row draws of a query (`eT` of module 586944).
#[derive(Debug, PartialEq)]
enum Piece<'a> {
    Text(&'a str),
    Filter(&'a str),
    /// The answer with the filter it belongs to.
    Answer(&'a str, &'a str),
}

fn pieces<'a>(query: &'a str, spans: &[crate::editor::TokenSpan]) -> Vec<Piece<'a>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut filter = "";
    let text = |out: &mut Vec<Piece<'a>>, part: &'a str| {
        if !part.trim().is_empty() {
            out.push(Piece::Text(part.trim()));
        }
    };
    for span in spans {
        text(&mut out, &query[at..span.range.start]);
        let part = &query[span.range.clone()];
        if span.filter {
            filter = part;
            out.push(Piece::Filter(part));
        } else {
            out.push(Piece::Answer(filter, part.trim()));
        }
        at = span.range.end;
    }
    text(&mut out, &query[at..]);
    out
}

impl Root {
    /// The account and the place whose searches are listed (`Jl` of module 822382): the server, else the open
    /// conversation, which also names the list while the search covers every conversation.
    fn search_place(&self) -> Option<(String, String)> {
        let account = self.stores.current_user.as_ref()?.id;
        let place = self.guild.or(self.channel)?;
        Some((account.to_string(), place.to_string()))
    }

    fn edit_search_history(&self, edit: impl FnOnce(&mut Vec<String>)) {
        if let Some((account, place)) = self.search_place() {
            let store = crate::storage::get(STORAGE_KEY).unwrap_or_default();
            save(edited(store, &account, &place, edit));
        }
    }

    pub(super) fn remember_search(&self, query: &str) {
        self.edit_search_history(|list| add(list, query));
    }

    /// The queries the popout lists; none under Streamer Mode's Hide Personal Information.
    fn past_searches(&self) -> Vec<String> {
        if self.streamer_hides_personal() {
            return Vec::new();
        }
        let Some((account, place)) = self.search_place() else {
            return Vec::new();
        };
        let list = crate::storage::read(STORAGE_KEY, |store| list_of(&store[&account][&place]));
        if self.guild.is_some() || self.search_all_dms() {
            return list;
        }
        let mut shown: Vec<String> = Vec::new();
        for query in list {
            let query = without_channels(&query);
            if !query.is_empty() && !shown.contains(&query) {
                shown.push(query);
            }
        }
        shown
    }

    fn search_piece(&self, piece: Piece, last: bool) -> AnyElement {
        let pill = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .py(px(3.))
                .bg(color("--background-mod-strong"))
        };
        let (filter, answer) = match piece {
            Piece::Text(text) => {
                return div()
                    .map(|text| match last {
                        // The end of a query wider than the row gives way.
                        true => text.flex_1().min_w(px(0.)).truncate(),
                        false => text.flex_none().mr(px(8.)),
                    })
                    .child(text.to_owned())
                    .into_any_element();
            }
            Piece::Filter(text) => {
                return pill()
                    .rounded_l(px(4.))
                    .pl(px(6.))
                    .pr(px(2.))
                    .child(text.to_owned())
                    .into_any_element();
            }
            Piece::Answer(filter, answer) => (filter.to_ascii_lowercase(), answer),
        };
        let pill = pill()
            .rounded_r(px(4.))
            .pl(px(2.))
            .pr(px(6.))
            .mr(px(8.))
            .gap(px(4.));
        let user = matches!(filter.as_str(), "from:" | "mentions:")
            .then(|| self.search_user_id(answer))
            .flatten()
            .map(|id| self.user_of(id));
        if let Some(user) = user {
            let picture = self.images.get(&avatar_source(&user).0).cloned();
            return pill
                .children(picture.map(|picture| img(picture).size(px(16.)).rounded_full()))
                .child(user.username.clone())
                .into_any_element();
        }
        let channel = (filter == "in:")
            .then(|| self.search_channel_id(&tokens::unquote(answer)))
            .flatten();
        let named = channel.and_then(|id| {
            if let Some(guild) = self.current_guild() {
                if let Some(channel) = guild.channels.iter().find(|channel| channel.id == id) {
                    let glyph =
                        crate::ui::server_onboarding::channel_glyph(guild, channel, None);
                    return Some((Some(glyph), channel.name.clone()));
                }
                let thread = guild.threads.iter().find(|thread| thread.id == id)?;
                return Some((Some("search_thread"), thread.name.clone()));
            }
            let dm = self.stores.private_channels.iter().find(|dm| dm.id == id)?;
            Some((None, self.private_channel_name(dm)))
        });
        match named {
            Some((glyph, name)) => pill
                .gap(px(2.))
                .children(glyph.map(|glyph| icon(glyph, 16., "--text-default")))
                .child(name)
                .into_any_element(),
            None => pill.child(answer.to_owned()).into_any_element(),
        }
    }

    /// The History group under the filters of an empty search box (module 586944, `ed(HISTORY)`): a press searches for
    /// the query again, the bin (`clearSearchHistory_lm2_KW`) empties the list.
    pub(super) fn search_history_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let empty = self
            .search
            .as_ref()
            .is_some_and(|search| search.field.read(cx).text().is_empty());
        let past = if empty {
            self.past_searches()
        } else {
            Vec::new()
        };
        if past.is_empty() {
            return Vec::new();
        }
        let clear = div()
            .id("search-history-clear")
            .group("search-history-clear")
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit_search_history(Vec::clear);
                cx.notify();
            }))
            .child(
                icon("search_trash", 18., "--text-subtle")
                    .group_hover("search-history-clear", |style| {
                        style.text_color(color("--text-strong"))
                    }),
            );
        let mut rows = vec![
            // `divider_lm2_KW` reaches the popout's edges; 4 px of its 8 above and below are the column's gap.
            div()
                .flex_none()
                .h(px(1.))
                .mx(px(-8.))
                .my(px(4.))
                .bg(color("--border-subtle"))
                .into_any_element(),
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-subtle"))
                .child(dc_intl::t!("tSZd5c"))
                .child(self.with_tip(
                    "search-history-clear",
                    Tip::body(Body::Text(dc_intl::t!("dwAvX1").into()), Side::Left),
                    clear,
                    cx,
                ))
                .into_any_element(),
        ];
        rows.extend(past.into_iter().enumerate().map(|(index, query)| {
            let spans = self.search_tokens(&query);
            let pieces = pieces(&query, &spans);
            let last = pieces.len().saturating_sub(1);
            let label: Vec<AnyElement> = pieces
                .into_iter()
                .enumerate()
                .map(|(at, piece)| self.search_piece(piece, at == last))
                .collect();
            div()
                .id(("search-history", index))
                .flex()
                .items_center()
                .min_h(px(28.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .overflow_hidden()
                .cursor_pointer()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-strong"))
                .whitespace_nowrap()
                .hover(|style| style.bg(color("--background-mod-subtle")))
                .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                    window.prevent_default()
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(search) = &this.search {
                        // `J` ends the query it puts in the box with a space.
                        search.field.update(cx, |field, cx| {
                            field.set_text(&format!("{query} "));
                            cx.notify();
                        });
                    }
                    this.run_search(query.clone(), cx);
                }))
                .child(
                    div()
                        .flex_none()
                        .mr(px(8.))
                        .child(icon("search", 20., "--text-muted")),
                )
                .children(label)
                .into_any_element()
        }));
        rows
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
        assert_eq!(
            pieces(query, &tokens::lenient(query)),
            vec![
                Piece::Text("hello"),
                Piece::Filter("from:"),
                Piece::Answer("from:", "lorean"),
                Piece::Filter("has:"),
                Piece::Answer("has:", "image"),
                Piece::Text("cat food"),
            ]
        );
    }
}
