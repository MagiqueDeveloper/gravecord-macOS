//! Message search: the header field, its Filters popout, and the results panel, measured in
//! `design/dom/popouts/search-focus-darker-cozy.json` and `channel/search-results-darker-cozy.json`, requests as
//! `TRAFFIC/search.json` records: `GET /guilds/{id}/messages/search?content=…&sort_by=timestamp&sort_order=desc
//! &offset=0` (or `/channels/{id}/messages/search` in a DM). The panel (`searchResultsWrap_QHVbp3`, 418 wide) groups
//! results by channel, highlights the searched words, and opens a result in its channel on click. The box's text is read
//! by `tokens`, completed by `suggest` and `popout`, and turned into the request by `query`.

use super::{Root, avatar_source, color, editor_style, icon};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::{Id, Message};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, IntoElement, SharedString, StyledText,
    Subscription, Window, deferred, div, img, prelude::*, px,
};

mod history;
mod places;
mod popout;
mod prefill;
mod query;
pub(super) mod stem;
pub(super) mod suggest;
pub(crate) mod tokens;
#[cfg(all(test, feature = "capture"))]
mod window_tests;

pub(crate) use history::forget as forget_history;

pub(super) const RESULTS_KEY: &str = "search-results";
/// `rgba(253, 184, 51, 0.3)` behind matched words in the capture.
pub(super) const HIGHLIGHT: u32 = 0xfdb8334d;

fn first_http_url(content: &str) -> Option<String> {
    content.split_whitespace().find_map(|token| {
        let trimmed = token.trim_start_matches(['(', '[', '<', '"', '\'']);
        let stripped = trimmed.trim_end_matches(['.', ',', ')', '!', '?', ']', '>', '"', '\'']);
        (stripped.starts_with("http://") || stripped.starts_with("https://"))
            .then(|| stripped.to_owned())
    })
}

/// Module 252715 / `BBH`: search result sort modes (`sort-by-option-*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SortMode {
    #[default]
    Newest,
    Oldest,
    MostRelevant,
}

pub(crate) struct Search {
    pub field: Entity<Editor>,
    _events: Subscription,
    /// The list under the box is open.
    pub focused: bool,
    suggestions: popout::Suggestions,
    /// A chosen suggestion was written and searched for: the list stays closed at the change of the text.
    written: bool,
    /// The caret as last drawn. Moving it opens the list again.
    caret: Option<usize>,
    /// The wait before the server is asked for members.
    members_task: Option<gpui::Task<()>>,
    /// The authors of a server's earlier results, in the order they were found (module 268988).
    recent_authors: std::collections::HashMap<Id, Vec<Id>>,
    /// Whose search this is, and those of the other places.
    place: Option<suggest::Place>,
    parked: std::collections::HashMap<suggest::Place, places::Parked>,
    /// The number of the last request of the search on show, and of the last one sent for any.
    request_generation: u64,
    generations: u64,
    /// How often the request was sent again while its place is indexed, and the wait before the next time.
    attempts: u32,
    retry: Option<gpui::Task<()>>,
    _focus_events: Vec<Subscription>,
    /// The text the panel shows results for, and what it asks for.
    pub shown: Option<String>,
    query: query::Query,
    /// Last shown query retained while the search panel plays its close animation.
    pub last_shown: Option<String>,
    pub sort: SortMode,
    pub sort_open: bool,
    /// The menu of the settings button beside Sort is open.
    pub settings_open: bool,
    /// The method and route of the last search request, for the harness.
    pub last_route: Option<String>,
    /// The offset of the page shown (`getSearchResultsOffset`): 25 times the page index.
    pub offset: u64,
    /// While a page of the same query and sort loads, the count of the answer before it (module 477654 keeps it
    /// under `searchResultsPaginationKey`, `{mode}:{query}`), so the pager stays.
    pub carried_total: Option<u64>,
    /// The page number field a gap of the pager opened.
    pub jump: Option<super::search_pager::Jump>,
    /// The results scroller, back at the top for each page.
    pub scroll: gpui::ScrollHandle,
    /// SearchQueryStore `showBlockedResults`: the results of blocked and ignored people are shown too.
    pub show_blocked: bool,
}

/// Builds the `sort_by`, `sort_order`, and `offset` query parameters for the selected [`SortMode`].
pub(super) fn sort_query_params(sort: SortMode, offset: u64) -> Vec<String> {
    match sort {
        SortMode::MostRelevant => vec![
            "sort_by=relevance".to_owned(),
            "sort_order=desc".to_owned(),
            format!("offset={offset}"),
        ],
        SortMode::Newest | SortMode::Oldest => {
            // Not in the pinned client: SearchFix past offset 5000 (`plugin_hooks/search_fix.rs`).
            let (sent_oldest_first, sent_offset) =
                super::plugin_hooks::search_fix(sort == SortMode::Oldest, offset);
            vec![
                "sort_by=timestamp".to_owned(),
                format!(
                    "sort_order={}",
                    if sent_oldest_first { "asc" } else { "desc" }
                ),
                format!("offset={sent_offset}"),
            ]
        }
    }
}

/// The line under the results that hides or shows those of blocked and ignored people (module 36544): what is hidden
/// while they are, and what to hide while they are shown.
/// Byte ranges of `text` where any of `needles` occurs, compared lower-cased, sorted and merged. Lower-casing can
/// change a character's byte length (Turkish `İ` grows from 2 to 3 bytes, the Kelvin sign `K` shrinks from 3 to 1),
/// so offsets found in `text.to_lowercase()` are not offsets of `text`. The search runs on a lower-cased copy that
/// remembers, for each of its bytes, the character of `text` it came from: every range starts and ends on one of
/// `text`'s character boundaries, as a text run needs.
pub(super) fn match_ranges(text: &str, needles: &[&str]) -> Vec<std::ops::Range<usize>> {
    let mut lower = String::with_capacity(text.len());
    let mut origin: Vec<std::ops::Range<usize>> = Vec::with_capacity(text.len());
    for (at, character) in text.char_indices() {
        let span = at..at + character.len_utf8();
        for low in character.to_lowercase() {
            lower.push(low);
            origin.extend(std::iter::repeat_n(span.clone(), low.len_utf8()));
        }
    }
    let mut found: Vec<std::ops::Range<usize>> = Vec::new();
    for needle in needles {
        let needle = needle.to_lowercase();
        if needle.is_empty() {
            continue;
        }
        for (start, matched) in lower.match_indices(needle.as_str()) {
            found.push(origin[start].start..origin[start + matched.len() - 1].end);
        }
    }
    found.sort_by_key(|range| range.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

pub(super) fn blocked_results_text(blocked: u64, ignored: u64, shown: bool) -> String {
    let both = blocked + ignored;
    match (shown, blocked > 0, ignored > 0) {
        (true, true, true) => dc_intl::t!("OvJs9w", count = both),
        (true, true, false) => dc_intl::t!("n/1QFS", count = blocked),
        (true, false, _) => dc_intl::t!("ypezTA", count = ignored),
        (false, true, true) => dc_intl::t!("EJHRcV", count = both),
        (false, true, false) => dc_intl::t!("HTE8JP", count = blocked),
        (false, false, _) => dc_intl::t!("e7f8r9", count = ignored),
    }
}

/// The count of an answer, either search's.
pub(super) fn total_of(fetched: &serde_json::Value) -> Option<u64> {
    results_body(fetched)["total_results"].as_u64()
}

/// What a result's message leaves for its text and pictures: the 378px card without its borders, 72px before the text
/// and 16px after it.
const RESULT_CONTENT_WIDTH: f32 = 288.;

/// "By default, searching in DMs..." (`isCrossDmSearchEnabled`, settings proto `text_and_images.is_cross_dm_search_enabled`,
/// off by default): its second option searches across all DMs.
const CROSS_DM_SEARCH: &str = "message_search_default_dm_search_behavior";
/// `getArticleURL(SEARCH_INDEXING)`.
const INDEXING_ARTICLE: &str = "https://support.discord.com/hc/articles/115000414847";
/// The hint about bots over the results (module 926916): from this many results on, and for this share of them.
const HINT_RESULTS: usize = 10;
const HINT_SHARE: f64 = 0.75;
/// `SEARCH_TABS_DMS`.
const DMS_TABS_ROUTE: &str = "/users/@me/messages/search/tabs";
/// `getLimit` of the DM search (module 753806).
const TABS_LIMIT: u64 = 25;
/// `insertText` of module 804227: the longest text the box takes.
const MAX_TEXT: usize = 512;
/// How many authors of earlier results are kept for a server (module 268988).
const RECENT_AUTHORS: usize = 15;

/// `SearchFetchManager.createRequestPayload` (module 956467) for the messages tab: the query's fields under
/// `tabs.messages` with the sort, the offset and the limit, `track_exact_total_hits` set. Parsed queries (module 822382
/// `Zf`) hold `content` as one string, `pinned` as one boolean, `min_id`/`max_id` as ids, and every other field as a
/// list. The channels searched stand beside the tabs (`channel_ids`).
fn tabs_payload(params: &[String], channels: &[Id]) -> serde_json::Value {
    use serde_json::{Map, Value, json};
    let mut tab = Map::new();
    let mut content = Vec::new();
    for param in params {
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        let value = decode(value);
        match key {
            "content" => content.push(value),
            "sort_by" | "sort_order" | "min_id" | "max_id" => {
                tab.insert(key.to_owned(), Value::String(value));
            }
            "offset" => {
                tab.insert(key.to_owned(), json!(value.parse::<u64>().unwrap_or(0)));
            }
            "pinned" => {
                // Any `pinned: true` of several counts.
                let pinned = tab.get(key).and_then(Value::as_bool).unwrap_or(false);
                tab.insert(key.to_owned(), Value::Bool(pinned || value == "true"));
            }
            _ => {
                let list = tab
                    .entry(key.to_owned())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Value::Array(list) = list {
                    list.push(Value::String(value));
                }
            }
        }
    }
    let content = content.join(" ").trim().to_owned();
    if !content.is_empty() {
        tab.insert("content".to_owned(), Value::String(content));
    }
    tab.insert("limit".to_owned(), json!(TABS_LIMIT));
    let mut body = json!({"tabs": {"messages": tab}, "track_exact_total_hits": true});
    if !channels.is_empty() {
        body["channel_ids"] = channels.iter().map(Id::to_string).collect();
    }
    body
}

/// The reverse of `encode`.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(byte) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The results of either search: a GET's body, or the messages tab of the tabs search's answer (`body.tabs.messages`,
/// which carries `total_results`, `messages`, `threads` as the GET's body does).
pub(super) fn results_body(fetched: &serde_json::Value) -> &serde_json::Value {
    let body = if fetched.get("ok").is_some() && fetched.get("status").is_some() {
        &fetched["body"]
    } else {
        fetched
    };
    match body.get("tabs") {
        Some(tabs) => &tabs["messages"],
        None => body,
    }
}

/// The messages of a search answer (the first of each result) and its threads as (id, name, parent).
pub(super) fn result_messages(
    body: Option<&serde_json::Value>,
) -> (Vec<Message>, Vec<(Id, String, Id)>) {
    let threads = body
        .and_then(|body| body["threads"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|thread| {
            Some((
                thread["id"].as_str()?.parse().ok()?,
                thread["name"].as_str()?.to_owned(),
                thread["parent_id"].as_str()?.parse().ok()?,
            ))
        })
        .collect();
    let results = body
        .and_then(|body| body["messages"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|group| group.as_array().and_then(|group| group.first()))
        .filter_map(Message::from_value)
        .collect();
    (results, threads)
}

pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

impl Root {
    /// The search context of module 775427 `J`: in a DM it is `{type: DMS}` (every DM) when the setting is on, else the
    /// DM itself.
    pub(super) fn search_all_dms(&self) -> bool {
        self.guild.is_none()
            && self.current_dm().is_some()
            && self.pref_index(CROSS_DM_SEARCH, 0) == 1
    }

    /// Capture only: `search last` names the last request; `search answer <total>` answers it as the server would
    /// (no messages), in the shape of the route it went to; `search state` reads the field, the query of the last
    /// search, the number of searches sent and whether the filters popout is open.
    #[cfg(feature = "capture")]
    pub(crate) fn script_search(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["state"] => self.search.as_ref().map_or_else(
                || "no search".to_owned(),
                |search| {
                    let field = search.field.read(cx);
                    format!(
                        "field={:?} caret={:?} searched={:?} requests={} popout={}",
                        field.text(),
                        field.collapsed_caret(),
                        search.shown,
                        search.generations,
                        search.focused,
                    )
                },
            ),
            ["last"] => self
                .search
                .as_ref()
                .and_then(|search| search.last_route.clone())
                .unwrap_or_else(|| "no search".to_owned()),
            ["answer", total] => {
                let total = total.parse::<u64>().unwrap_or(0);
                let tabs = self
                    .search
                    .as_ref()
                    .and_then(|search| search.last_route.as_deref())
                    .is_some_and(|route| route.starts_with("POST"));
                let body = serde_json::json!({"total_results": total, "messages": []});
                let answer = if tabs {
                    serde_json::json!({"ok": true, "status": 200, "body": {"tabs": {"messages": body}}})
                } else {
                    body
                };
                self.fetched.insert(RESULTS_KEY.to_owned(), answer);
                format!("answered with {total}")
            }
            // `search run <query>`: the query typed and sent, as Enter does.
            ["run", query @ ..] => {
                let query = query.join(" ");
                if let Some(search) = &self.search {
                    search.field.update(cx, |field, _| field.set_text(&query));
                }
                self.run_search(query, cx);
                "sent".to_owned()
            }
            _ => "usage: search last | answer <total> | state | run <query>".to_owned(),
        }
    }

    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Editor> {
        if let Some(search) = self.search.as_ref() {
            return search.field.clone();
        }
        let field = cx.new(|cx| {
            let mut style = editor_style();
            style.size = 14.;
            style.line_height = 22.;
            style.font.weight = FontWeight(500.);
            style.placeholder = "--input-placeholder-text-default".into();
            let mut field = Editor::search(style, cx);
            field.set_ellipsis_placeholder(true);
            // Enter leaves the query as typed, trailing space included (module 586944 `K` never edits it).
            field.set_keeps_text(true);
            field.set_token_fallback(tokens::lenient);
            field.set_max_utf16(MAX_TEXT);
            field
        });
        let events = cx.subscribe(&field, |this, editor, event: &EditorEvent, cx| {
            match event {
                // Module 586944 `K`: the search runs and `B` closes the filters popout, but the field keeps the
                // focus, so the query can be edited and searched again.
                EditorEvent::Submit(_) => {
                    let query = editor.read(cx).text().to_owned();
                    this.run_search(query, cx);
                }
                EditorEvent::Cancel => this.clear_search(cx),
                EditorEvent::Edited => {
                    this.refresh_search_tokens(&editor, cx);
                    if let Some(search) = this.search.as_mut()
                        && !std::mem::take(&mut search.written)
                    {
                        search.focused = true;
                    }
                }
            }
            cx.notify();
        });
        let handle = gpui::Focusable::focus_handle(field.read(cx), cx);
        let focus = cx.on_focus(&handle, window, |this, _, cx| {
            if let Some(search) = this.search.as_mut() {
                search.focused = true;
            }
            cx.notify();
        });
        let blur = cx.on_blur(&handle, window, |this, window, cx| {
            // The box is still the one with the focus when another window comes to the front.
            if !window.is_window_active() {
                return;
            }
            // `B` of module 804227: a box left empty takes its results along.
            let empty = |search: &Search| search.field.read(cx).text().is_empty();
            if this.search.as_ref().is_some_and(empty) {
                this.clear_search(cx);
            }
            if let Some(search) = this.search.as_mut() {
                search.focused = false;
            }
            cx.notify();
        });
        self.search = Some(Search {
            suggestions: popout::Suggestions::default(),
            written: false,
            caret: None,
            members_task: None,
            recent_authors: std::collections::HashMap::new(),
            place: self.search_place(),
            parked: std::collections::HashMap::new(),
            request_generation: 0,
            generations: 0,
            attempts: 0,
            retry: None,
            _focus_events: vec![focus, blur],
            field: field.clone(),
            _events: events,
            focused: false,
            shown: None,
            query: query::Query::default(),
            last_shown: None,
            sort: SortMode::default(),
            sort_open: false,
            settings_open: false,
            last_route: None,
            offset: 0,
            carried_total: None,
            jump: None,
            scroll: gpui::ScrollHandle::new(),
            show_blocked: false,
        });
        field
    }

    pub(super) fn search_placeholder(&self) -> String {
        // Module 586944: "Search <name>" for the channel searched, a DM by its person's tag (`E3` of module 822382,
        // `getUserTag`) and a group DM by its name; "Search in DMs" is the search of all DMs.
        if let Some(channel) = self.current_dm() {
            match self.dm_search_name(channel) {
                Some(name) => dc_intl::t!("LDZtFO", name = name.as_str()).to_owned(),
                None => dc_intl::t!("m7OrlR").to_owned(),
            }
        } else {
            dc_intl::t!(
                "LDZtFO",
                name = self.current_guild().map_or("", |guild| guild.name.as_str())
            )
        }
    }

    pub(super) fn search_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let field = self.ensure_search(window, cx);
        self.enter_search_place(cx);
        let placeholder = self.search_placeholder();
        field.update(cx, |editor, _| editor.set_placeholder(placeholder));
        self.refresh_search_tokens(&field, cx);
        // `Z` of module 804227: the list opens as the caret moves too.
        let (caret, focused) = (
            field.read(cx).collapsed_caret(),
            self.search_field_focused(window, cx),
        );
        if let Some(search) = self.search.as_mut()
            && search.caret != caret
        {
            search.caret = caret;
            search.focused |= focused;
        }
        self.sync_search_popout(cx);
        field
    }

    /// The authors of what was found in a server before.
    fn recent_result_authors(&self, guild: Id) -> &[Id] {
        let search = self.search.as_ref();
        search
            .and_then(|search| search.recent_authors.get(&guild))
            .map_or(&[], Vec::as_slice)
    }

    /// Module 268988: the authors of the results, those not known yet after those that are.
    pub(super) fn remember_result_authors(&mut self, messages: &[Message]) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let Some(suggest::Place::Guild(guild)) = search.place else {
            return;
        };
        let known = search.recent_authors.entry(guild).or_default();
        for id in messages.iter().map(|message| message.author.id) {
            if known.len() < RECENT_AUTHORS && !known.contains(&id) {
                known.push(id);
            }
        }
    }

    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.ensure_search(window, cx);
        window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx), cx);
        if let Some(search) = self.search.as_mut() {
            search.focused = true;
        }
        cx.notify();
    }

    pub(super) fn search_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.as_ref().is_some_and(|search| {
            gpui::Focusable::focus_handle(search.field.read(cx), cx).is_focused(window)
        })
    }

    /// Escape in the message search field (module 586944 `X`). A typed query is cleared and the filters popout opens
    /// (`Y(""), I(!0)`), the field keeping the focus. An empty one takes the focus off the field (`q`); its blur (`B`)
    /// finds no query and cleans the search up, which closes the results.
    pub(super) fn search_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.field.read(cx).text().is_empty() {
            self.clear_search(cx);
            window.focus(&self.focus, cx);
        } else {
            search.field.update(cx, |field, cx| {
                field.set_text("");
                cx.notify();
            });
            search.focused = true;
        }
        cx.notify();
    }

    /// The cross in the box (`el` of module 804227): it empties the box and ends the search. The box keeps the focus it
    /// had, and takes it where there is nothing to empty.
    pub(super) fn press_search_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = |search: &Search| !search.field.read(cx).text().is_empty();
        let typed = self.search.as_ref().is_some_and(typed);
        let focused = self.search_field_focused(window, cx);
        if typed {
            self.clear_search(cx);
        }
        if focused || !typed {
            self.focus_search(window, cx);
        }
    }

    /// Whether the results are open. They stand where the member list or the profile does (`w` of module 799704).
    pub(super) fn search_results_open(&self) -> bool {
        self.search.as_ref().is_some_and(|search| search.shown.is_some())
    }

    /// Whether the panel the results stand in for is shown after a press of its button (`j` of module 799704): open
    /// results give way to it (`SEARCH_RESULTS_CLOSE`), else it comes or goes.
    pub(super) fn toggled_beside_search(&mut self, shown: bool, cx: &mut Context<Self>) -> bool {
        if !self.search_results_open() {
            return !shown;
        }
        self.clear_search(cx);
        true
    }

    pub(super) fn clear_search(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = self.search.as_mut() {
            search.field.update(cx, |editor, _| editor.set_text(""));
            search.shown = None;
            search.focused = false;
            search.sort_open = false;
            search.settings_open = false;
            search.retry = None;
            // `cleanUpSearchState`: the choice to show blocked results goes with the search.
            search.show_blocked = false;
        }
        cx.notify();
    }

    /// `K` of module 804227: searches for a text, the newest results first.
    pub(super) fn run_search(&mut self, text: String, cx: &mut Context<Self>) {
        self.start_search(text, SortMode::Newest, cx);
    }

    /// Searches for a text without its filters that have no answer. A search that waits for its answer goes first.
    fn start_search(&mut self, text: String, sort: SortMode, cx: &mut Context<Self>) {
        if self.is_searching() {
            return;
        }
        let tokens = self.scan_search(&text);
        let (text, query) = query::read(&text, &tokens);
        if query.is_empty() {
            return;
        }
        let Some(search) = self.search.as_mut() else {
            return;
        };
        // `searchResultsPaginationKey`: the same query keeps its count while it loads.
        let same = search.shown.as_deref() == Some(text.as_str()) && search.sort == sort;
        search.query = query;
        search.sort = sort;
        search.shown = Some(text.clone());
        search.last_shown = Some(text.clone());
        search.focused = false;
        search.show_blocked = false;
        search.caret = search.field.read(cx).collapsed_caret();
        self.remember_search(&text);
        self.fetch_search(0, same, cx);
    }

    /// Asks for one page of the shown search: `offset` is 25 times the page index. `carry` keeps the count of the
    /// answer before while the page loads.
    pub(super) fn fetch_search(&mut self, offset: u64, carry: bool, cx: &mut Context<Self>) {
        let answered = self.fetched.remove(RESULTS_KEY);
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let known = answered.as_ref().and_then(total_of).or(search.carried_total);
        search.carried_total = known.filter(|_| carry);
        search.offset = offset;
        search.jump = None;
        search.attempts = 0;
        search.retry = None;
        search.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.send_search();
        cx.notify();
    }

    /// Sends the request of the shown page.
    fn send_search(&mut self) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let Some(place) = search.place else {
            return;
        };
        search.generations += 1;
        search.request_generation = search.generations;
        let key = format!("{RESULTS_KEY}:{}", search.request_generation);
        let mut params = search.query.params(place != suggest::Place::Dms);
        params.extend(sort_query_params(search.sort, search.offset));
        let route = match place {
            suggest::Place::Guild(guild) => format!("/guilds/{guild}/messages/search"),
            suggest::Place::Dm(channel) => format!("/channels/{channel}/messages/search"),
            suggest::Place::Dms => {
                // `{type: DMS}` has no GET route: the tabs search (`SearchTabFetcher`, module 177068) posts the query.
                search.last_route = Some(format!("POST {DMS_TABS_ROUTE}"));
                let _ = self.requests.send(Request::Rest {
                    key: Some(key),
                    method: reqwest::Method::POST,
                    route: DMS_TABS_ROUTE.to_owned(),
                    body: Some(tabs_payload(&params, &search.query.channels)),
                });
                return;
            }
        };
        search.last_route = Some(format!("GET {route}"));
        let _ = self.requests.send(Request::Fetch {
            key,
            route: format!("{route}?{}", params.join("&")),
        });
    }

    /// A channel's name with the searched words on the highlight colour. It takes the rest of its style from around it.
    fn highlighted(&self, text: &str, words: &[String]) -> StyledText {
        let style = gpui::HighlightStyle {
            background_color: Some(gpui::rgba(HIGHLIGHT).into()),
            ..Default::default()
        };
        let marked = stem::marked(text, words);
        StyledText::new(text.to_owned()).with_highlights(marked.into_iter().map(|word| (word, style)))
    }

    fn search_system_line(&self, message: &Message, cx: &mut Context<Self>) -> Option<AnyElement> {
        if super::dm::is_system(message) {
            Some(self.system_message(message, cx))
        } else if let Some(embed) = dc_state::message_kinds::automod_embed(message) {
            Some(self.automod_line(message, embed, cx))
        } else if dc_state::message_kinds::presentation(message)
            == dc_state::message_kinds::Presentation::System
        {
            self.kind_line(message, cx)
        } else {
            None
        }
    }

    fn search_result_body(
        &self,
        message: &Message,
        card_index: usize,
        words: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // SearchResult (36544) uses the ordinary message component (636922),
        // including the system content from 117096. A join has no message text.
        if let Some(line) = self.search_system_line(message, cx) {
            return div()
                .min_h(px(48.))
                .py(px(8.))
                .child(line)
                .into_any_element();
        }
        // Asked for here as well as when the results arrive: a member that comes in later can bring a server avatar.
        let (avatar_key, avatar_url) = self.guild_avatar_source(&message.author);
        let avatar = self.images.get(&avatar_key).cloned();
        if avatar.is_none() {
            self.want_image(avatar_key, avatar_url, cx);
        }
        let avatar_trigger = self.message_author_trigger(
            format!("search-avatar-{}", message.id),
            message,
            div()
                .size(px(40.))
                .rounded_full()
                .overflow_hidden()
                .children(avatar.map(|image| img(image).size(px(40.)).rounded_full())),
            cx,
        );
        let author_trigger = self.message_author_trigger(
            format!("search-author-{}", message.id),
            message,
            div()
                .line_height(px(22.))
                .font_weight(FontWeight(500.))
                .text_color(self.guild_author_color(message.author.id, "--text-strong"))
                .child(self.author_name(format!("search-name-{}", message.id), &message.author, false)),
            cx,
        );
        let prev_media_width = self.media_width_override.replace(Some(RESULT_CONTENT_WIDTH));
        let prev_block_offset =
            self.block_offset_override
                .replace(crate::inline::scoped_block_offset(
                    crate::inline::SEARCH_BLOCK_OFFSET,
                    card_index,
                ));
        let prev_words = std::mem::replace(
            &mut *self.search_highlight_words.borrow_mut(),
            words.to_vec(),
        );
        let body = (!message.content.is_empty() && !self.hides_inline_media_content(message))
            .then(|| self.content_in(message, cx));
        let forwarded = self.forwarded_block(message, cx);
        let accessories = self.accessories(message, cx);
        *self.search_highlight_words.borrow_mut() = prev_words;
        self.block_offset_override.set(prev_block_offset);
        self.media_width_override.set(prev_media_width);
        div()
            .relative()
            // Empty text and unsupported media must still fit the full 40px avatar.
            .min_h(px(58.))
            .py(px(8.))
            .pl(px(72.))
            .pr(px(16.))
            .child(
                div()
                    .absolute()
                    .left(px(16.))
                    .top(px(10.))
                    .size(px(40.))
                    .id("search-result-avatar")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(avatar_trigger),
            )
            .child(
                // `.cozy_2i8Bfm .header_2i8Bfm` is a line of text (`display: block`, at least 22px): a name too long
                // for it breaks, and the date goes to the next line.
                div()
                    .min_h(px(22.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .id("search-result-author")
                            .max_w_full()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(author_trigger),
                    )
                    .child(
                        div()
                            .debug_selector(|| "search-result-date".into())
                            .flex_none()
                            .line_height(px(22.))
                            .ml(px(8.))
                            .text_size(px(12.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-muted"))
                            .child(super::header_time(
                                message.local_time(),
                                dc_state::local_time::local_now(),
                            )),
                    ),
            )
            .children(body)
            // Pictures, players, buttons and reactions take a click themselves.
            .child(
                div()
                    .id("search-result-accessories")
                    .debug_selector(|| "search-result-accessories".into())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(forwarded)
                    .children(accessories),
            )
            .into_any_element()
    }

    /// The results' authors in the open server whose roles are not known yet: without them a name has no role colour
    /// (module 949744 requests the members of `SEARCH_MESSAGES_SUCCESS` as it does those of a channel's messages).
    fn request_result_members(&mut self, messages: &[Message]) {
        if let Some(guild) = self.guild {
            let authors = messages
                .iter()
                .filter(|message| message.webhook_id.is_none())
                .map(|message| message.author.id);
            self.request_display_members(guild, authors);
        }
    }

    /// `L` of module 222: a result of a spoiler channel that was not agreed to says who wrote it and no more.
    fn search_result_spoiler(&self, message: &Message) -> AnyElement {
        let author = &message.author;
        let name = author.global_name.as_deref().unwrap_or(&author.username);
        let (avatar_key, avatar_url) = avatar_source(author);
        let avatar = self.images.get(&avatar_key).cloned();
        if avatar.is_none() {
            self.images.want(avatar_key, avatar_url);
        }
        div()
            .debug_selector(|| "search-result-spoiler".into())
            .flex()
            .gap(px(16.))
            .px(px(16.))
            .py(px(8.))
            .text_size(px(14.))
            .line_height(px(18.))
            .child(
                div()
                    .flex_none()
                    .size(px(40.))
                    .children(avatar.map(|image| img(image).size(px(40.)).rounded_full())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-default"))
                            .child(crate::emoji_font::name(name.to_owned())),
                    )
                    .child(
                        div()
                            .italic()
                            .text_color(color("--text-muted"))
                            .child(dc_intl::t("5uaI/7")),
                    ),
            )
            .into_any_element()
    }

    /// `jumpTo` of module 36544: `k.A(e, n) && n()`, the check of module 81437 before the route changes.
    fn jump_to_result(&mut self, message: &Message, cx: &mut Context<Self>) {
        if self.jump_allowed(message) {
            self.jump_to_message_in(self.guild, message.channel_id, message.id, true, None);
        }
        cx.notify();
    }

    fn search_result(
        &self,
        message: &Message,
        card_index: usize,
        words: &[String],
        card: Option<gpui::Rgba>,
        hidden: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = message.clone();
        let click_target = message.clone();
        let menu_target = message.clone();
        let group = SharedString::from(format!("search-card-{}", message.id));
        div()
            .id(SharedString::from(format!("search-result-{}", message.id)))
            .debug_selector(|| "search-result".into())
            .group(group.clone())
            .relative()
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, _| {
                crate::inline::forget_piece_click();
            })
            // Module 36544 `handleMessageClick`: the whole card jumps, but not over selected text or from a link, a
            // button or a picture in it.
            .on_click(cx.listener(move |this, _, _, cx| {
                if crate::inline::piece_took_click() || this.selection.borrow().range().is_some() {
                    return;
                }
                this.jump_to_result(&click_target, cx);
            }))
            // Module 36544 `handleContextMenu`: the result's own menu (module 847342).
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    cx.stop_propagation();
                    if this.menu_hit.is_none()
                        && this.chat_extra.game_mention_hit.is_none()
                        && this.chat_extra.mention_hit.is_none()
                        && this.chat_extra.attachment_hit.is_none()
                        && let Some(url) = first_http_url(&menu_target.content)
                    {
                        this.menu_hit = Some((
                            event.position,
                            super::menu::Hit::Link {
                                label: url.clone(),
                                url,
                            },
                        ));
                    }
                    this.open_search_result_menu(event.position, menu_target.clone(), cx);
                }),
            )
            .mb(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .overflow_hidden()
            // `searchResult_N3Anbl`: the same under the pointer.
            .bg(card.unwrap_or_else(|| color("--background-base-lower")))
            .child(if hidden {
                self.search_result_spoiler(message)
            } else {
                self.search_result_body(message, card_index, words, cx)
            })
            // `buttonsContainer_N3Anbl` with `button_N3Anbl` (module 36544): shown while the card is hovered.
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    .child(
                        div()
                            .id(SharedString::from(format!("search-jump-{}", message.id)))
                            .debug_selector(|| "search-result-jump".into())
                            .h(px(24.))
                            .p(px(4.))
                            .rounded(px(3.))
                            .bg(color("--background-base-lowest"))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-default"))
                            .hover(|style| style.text_color(color("--interactive-text-hover")))
                            .active(|style| {
                                style
                                    .top(px(1.))
                                    .text_color(color("--interactive-text-active"))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.jump_to_result(&target, cx);
                            }))
                            .child(dc_intl::tr("Jump")),
                    ),
            )
            .into_any_element()
    }

    /// `resultsBlocked_3Zk3yP` (stylesheet 1b45d33a96dd1b9c): `--background-mod-normal` with a 1px
    /// `--background-base-lowest` border, 3px corners, 6px by 18px, 14px `--text-muted` (`--text-default` under the
    /// pointer), after the 32px `resultsBlockedImage_3Zk3yP` 20px before the text. A press shows or hides those results
    /// (`SEARCH_SET_SHOW_BLOCKED_RESULTS`) and the list scrolls to its end. The image (`abbc14555963e723.svg` in a dark
    /// theme) is not in the snapshot: its place is kept empty.
    pub(super) fn blocked_results_line(
        &self,
        blocked: u64,
        ignored: u64,
        shown: bool,
        toggle: fn(&mut Self),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("search-results-blocked")
            .flex()
            .items_center()
            .px(px(18.))
            .py(px(6.))
            .rounded(px(3.))
            .border_1()
            .border_color(color("--background-base-lowest"))
            .bg(color("--background-mod-normal"))
            .text_size(px(14.))
            .text_color(color("--text-muted"))
            .cursor_pointer()
            .hover(|style| style.text_color(color("--text-default")))
            .on_click(cx.listener(move |this, _, _, cx| {
                toggle(this);
                cx.notify();
            }))
            .child(div().size(px(32.)).flex_none().mr(px(20.)))
            .child(blocked_results_text(blocked, ignored, shown))
            .into_any_element()
    }

    /// Module 229374 `G`: the results in runs of one channel, each run under its channel's line. `card` is the cards'
    /// background where the list sets its own (Mod View's `innerContainer_Lcors1 li>div`).
    pub(super) fn search_result_groups(
        &self,
        results: &[Message],
        threads: &[(Id, String, Id)],
        words: &[String],
        card: Option<gpui::Rgba>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut groups: Vec<AnyElement> = Vec::new();
        let mut index = 0;
        while index < results.len() {
            let channel = results[index].channel_id;
            let mut end = index;
            while end < results.len() && results[end].channel_id == channel {
                end += 1;
            }
            // A result whose channel is not known is left out.
            if let Some(head) = self.result_channel(channel, threads) {
                let hidden = head.hidden;
                let mut cards: Vec<AnyElement> = Vec::new();
                for (offset, message) in results[index..end].iter().enumerate() {
                    cards.push(self.search_result(
                        message,
                        index + offset,
                        words,
                        card,
                        hidden,
                        cx,
                    ));
                }
                groups.push(
                    div()
                        .mb(px(24.))
                        .child(self.result_channel_line(channel, index, head, words, cx))
                        .children(cards)
                        .into_any_element(),
                );
            }
            index = end;
        }
        groups
    }

    /// The channel of some results; `threads` are those the answer brought.
    fn result_channel(&self, id: Id, threads: &[(Id, String, Id)]) -> Option<ResultChannel> {
        let Some(guild) = self.current_guild() else {
            let dm = self
                .stores
                .private_channels
                .iter()
                .find(|dm| dm.id == id)?;
            return Some(ResultChannel {
                name: self.private_channel_name(dm),
                glyph: if dm.kind == 3 {
                    "roles_group"
                } else {
                    "inbox_at"
                },
                parent: None,
                hidden: false,
            });
        };
        let channel_of = |id: Id| guild.channels.iter().find(|channel| channel.id == id);
        let glyph = |channel| super::server_onboarding::channel_glyph(guild, channel, None);
        let me = self.stores.current_user.as_ref().map(|me| me.id);
        let agreed = |channel: Id| super::spoiler_gate::did_agree(me, channel);
        if let Some(channel) = channel_of(id) {
            let parent = channel.parent_id.and_then(channel_of);
            let hidden = super::spoiler_gate::gating_channel(Some(channel), parent, agreed);
            return Some(ResultChannel {
                name: channel.name.clone(),
                glyph: glyph(channel),
                parent: parent.map(|parent| ResultParent {
                    id: parent.id,
                    name: parent.name.clone(),
                    glyph: "search_category",
                    opens: false,
                }),
                hidden: hidden.is_some(),
            });
        }
        let (name, parent) = match guild.threads.iter().find(|thread| thread.id == id) {
            Some(thread) => (thread.name.clone(), thread.parent_id),
            None => {
                let (_, name, parent) = threads.iter().find(|(thread, _, _)| *thread == id)?;
                (name.clone(), *parent)
            }
        };
        let parent = channel_of(parent);
        Some(ResultChannel {
            name,
            glyph: "search_thread",
            parent: parent.map(|parent| ResultParent {
                id: parent.id,
                name: parent.name.clone(),
                glyph: glyph(parent),
                opens: super::channel_settings::should_slug_channel_name(parent.kind),
            }),
            hidden: super::spoiler_gate::gating_channel(parent, None, agreed).is_some(),
        })
    }

    /// `V` of module 222: the channel of some results is opened, unless it is open.
    fn open_result_channel(&mut self, channel: Id, cx: &mut Context<Self>) {
        if self.channel == Some(channel) {
            return;
        }
        match self.guild {
            Some(guild) => self.select(guild, Some(channel)),
            None => self.select_home(Some(channel)),
        }
        cx.notify();
    }

    /// `channelNameContainer_3Zk3yP` (module 222): the channel over its results, and its category or a thread's
    /// channel after it, which opens too.
    fn result_channel_line(
        &self,
        channel: Id,
        index: usize,
        head: ResultChannel,
        words: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("search-group-{channel}-{index}")))
            .debug_selector(|| "search-group".into())
            .mb(px(8.))
            .h(px(20.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_result_channel(channel, cx)))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .pr(px(4.))
                    .child(icon(head.glyph, 16., "--text-strong")),
            )
            .child(
                div().flex_1().min_w(px(0.)).flex().child(
                    div()
                        .id("search-group-name")
                        .min_w(px(0.))
                        .truncate()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .hover(|style| style.underline())
                        .child(self.highlighted(&head.name, words)),
                ),
            )
            .children(head.parent.map(|parent| {
                let (id, opens) = (parent.id, parent.opens);
                div()
                    .id(SharedString::from(format!("search-group-parent-{index}")))
                    .debug_selector(|| "search-group-parent".into())
                    .flex()
                    .items_center()
                    .min_w(px(0.))
                    .max_w(px(240.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .ml(px(4.))
                            .pr(px(4.))
                            .child(icon(parent.glyph, 12., "--text-default")),
                    )
                    .child(
                        div()
                            .id("search-group-parent-name")
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-default"))
                            .when(opens, |name| name.hover(|style| style.underline()))
                            .child(crate::emoji_font::name(parent.name)),
                    )
                    .when(opens, |parent| {
                        parent.on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_result_channel(id, cx);
                        }))
                    })
            }))
            .into_any_element()
    }

    /// `eJ` of module 926916: the count, or what the search is still doing.
    fn search_status(
        &self,
        search: &Search,
        total: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = |tint: &'static str| {
            div()
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(color(tint))
        };
        // `spinnerWrapper_DAJqRF`
        let spinner = || {
            div()
                .flex_none()
                .size(px(16.))
                .ml(px(8.))
                .child(super::command_popout::spinning_circle(16.))
        };
        let answer = self.fetched.get(RESULTS_KEY);
        if let Some(count) = answer.and_then(places::indexed_so_far) {
            let count = dc_intl::Arg::Num(count as f64);
            let tip = dc_intl::format("4Y3O+O", &[("count", count)]);
            let label = div()
                .flex()
                .items_center()
                .child(
                    line("--text-muted")
                        .id("search-indexing")
                        .cursor_pointer()
                        .hover(|style| style.underline())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.follow_link(INDEXING_ARTICLE, "", cx);
                        }))
                        .child(dc_intl::t("G3EA+4")),
                )
                .child(spinner());
            let tip = super::tooltip::Tip::body(
                super::tooltip::Body::Text(tip.into()),
                super::tooltip::Side::Top,
            );
            return self
                .with_tip("search-indexing", tip, label, cx)
                .into_any_element();
        }
        if self.search_state() == places::State::Searching {
            return div()
                .flex()
                .items_center()
                .child(line("--text-default").child(dc_intl::t("uixzLf")))
                .child(spinner())
                .into_any_element();
        }
        let total = total.or(search.carried_total).unwrap_or(0);
        let count = &[("count", dc_intl::Arg::Num(total as f64))];
        let count = line("--text-strong").child(dc_intl::format("ZGVL3g", count));
        if search.place != Some(suggest::Place::Dms) {
            return count.into_any_element();
        }
        // Across all direct messages: in how many conversations, or in all of them.
        let subtitle = match search.query.channels.len() {
            0 => dc_intl::t("tc619d").to_owned(),
            some => {
                let some = dc_intl::Arg::Num(some as f64);
                dc_intl::format("A2dqWG", &[("filterCount", some)])
            }
        };
        // `totalResultsWithSubtitle_DAJqRF`: a column, 2px above and below; the second line is `body-xs/medium`.
        div()
            .flex()
            .flex_col()
            .py(px(2.))
            .child(count)
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-subtle"))
                    .child(subtitle),
            )
            .into_any_element()
    }

    /// `emptyResultsWrap_QHVbp3`: a line in the middle of the panel, under the 160px its picture takes. The pictures
    /// (`0dfcd735f1a5349c.svg` and `c451b132a4f69f5b.svg` in a dark theme) are not in the snapshot: a magnifier stands
    /// in their place. An index that is still being built has none.
    fn search_message(&self, text: &'static str, width: f32, picture: bool) -> AnyElement {
        div()
            .size_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .pb(px(40.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .when(picture, |content| {
                        content.child(
                            div()
                                .size(px(160.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon("search", 36., "--text-muted")),
                        )
                    })
                    .child(
                        div()
                            .w(px(width))
                            .mt(px(40.))
                            .text_size(px(16.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(500.))
                            .text_center()
                            .text_color(color("--text-default"))
                            .child(text),
                    ),
            )
            .into_any_element()
    }

    /// `eC` of module 926916: whether the first page holds so many bots that the author type filter is brought up.
    fn bots_fill_results(search: &Search, results: &[Message]) -> bool {
        let bots = results
            .iter()
            .filter(|message| message.author.bot || message.webhook_id.is_some())
            .count();
        search.offset == 0
            && results.len() >= HINT_RESULTS
            && bots as f64 / results.len() as f64 >= HINT_SHARE
            && !search.query.has("author_type")
    }

    /// `gQeg/R` in an information notice: its link adds the filter to the query and searches again.
    fn search_bots_hint(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut text = String::new();
        let mut links = Vec::new();
        for (run, tag) in dc_intl::format_runs("gQeg/R", &[]) {
            let start = text.len();
            text.push_str(&run);
            if tag.is_some() {
                links.push(start..text.len());
            }
        }
        let style = gpui::HighlightStyle {
            color: Some(color("--text-link").into()),
            ..Default::default()
        };
        let highlights: Vec<_> = links.iter().map(|link| (link.clone(), style)).collect();
        let add = cx.listener(|this, _: &usize, _, cx| this.leave_out_bots(cx));
        div()
            .id("search-bots-hint")
            .debug_selector(|| "search-bots-hint".into())
            .mb(px(16.))
            .p(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--inlinenotice-border-info"))
            .bg(color("--background-feedback-mod-info"))
            .flex()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .child(icon("settings_notice_info", 16., "--icon-feedback-info")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-strong"))
                    .child(
                        gpui::InteractiveText::new(
                            "search-bots-hint-text",
                            gpui::StyledText::new(text).with_highlights(highlights),
                        )
                        .on_click(links, move |index, window, cx| add(&index, window, cx)),
                    ),
            )
            .into_any_element()
    }

    /// `appendToSearchInputText` with the filter for messages of people.
    fn leave_out_bots(&mut self, cx: &mut Context<Self>) {
        if self.is_searching() {
            return;
        }
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let mut text = search.field.read(cx).text().to_owned();
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        let people = tokens::written(&tokens::AUTHOR_TYPES[0]);
        text.push_str(&format!("{}: {people} ", tokens::Filter::AuthorType.key()));
        search.field.clone().update(cx, |field, cx| {
            field.set_text(&text);
            cx.notify();
        });
        self.run_search(text, cx);
    }

    /// `searchResultsWrap_QHVbp3`: the count, Filters and Sort, then results grouped by channel.
    pub(super) fn search_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        let closing =
            super::motion::side_panel::is_closing(super::motion::side_panel::Slot::Search);
        search
            .shown
            .as_ref()
            .or_else(|| search.last_shown.as_ref().filter(|_| closing))?;
        let words = stem::stems(&search.query.content);
        let body = self.fetched.get(RESULTS_KEY).map(results_body);
        let total = body.and_then(|body| body["total_results"].as_u64());
        let (results, threads) = result_messages(body);
        let hint = Self::bots_fill_results(search, &results);
        // Module 956972: how many results are blocked (or else ignored), and module 36544 leaves them out until the
        // line under the results shows them.
        let (mut blocked, mut ignored) = (0u64, 0u64);
        let results: Vec<Message> = results
            .into_iter()
            .filter(|message| {
                let (is_blocked, is_ignored) = self.hidden_for_message(message);
                if is_blocked {
                    blocked += 1;
                } else if is_ignored {
                    ignored += 1;
                }
                search.show_blocked || !(is_blocked || is_ignored)
            })
            .collect();
        let groups = self.search_result_groups(&results, &threads, &words, None, cx);
        // Module 477654: the count the pager pages and whether page 400's warning stands.
        let pager_total = self.search_pager_total(total);
        let page_warning =
            total.is_some() && super::search_pager::limits(pager_total, search.offset).warning;
        let button = |id: &'static str, name: &'static str, label: Option<SharedString>| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(11.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--control-secondary-border-default"))
                .bg(color("--control-secondary-background-default"))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--control-secondary-text-default"))
                .child(icon(name, 16., "--control-secondary-text-default"))
                .children(label)
        };
        let message = match self.search_state() {
            places::State::Searching => None,
            places::State::Failed => Some(self.search_message(dc_intl::t("uvDZBZ"), 300., true)),
            places::State::Indexing => {
                // `Y7` of module 822382.
                let text = match search.place {
                    Some(suggest::Place::Dm(_)) => "Q0JJjv",
                    Some(suggest::Place::Dms) => "Br0xJA",
                    _ => "AXPbZr",
                };
                Some(self.search_message(dc_intl::t(text), 300., false))
            }
            places::State::Found => {
                (total == Some(0)).then(|| self.search_message(dc_intl::t("V6nAfF"), 280., true))
            }
        };
        let filled = message.is_none();
        let menu = self
            .search_sort_menu(search, cx)
            .or_else(|| self.search_settings_menu(search, cx));
        let status = self.search_status(search, total, cx);
        let in_dms = matches!(
            search.place,
            Some(suggest::Place::Dm(_) | suggest::Place::Dms)
        );
        let filters = match search.query.filters {
            0 => dc_intl::t("UdhTtk").to_owned(),
            some => {
                let some = dc_intl::Arg::Num(some as f64);
                dc_intl::format("uaR4sI", &[("filterCount", some)])
            }
        };
        Some(
            div()
                .flex_none()
                .w(px(419.))
                .h_full()
                .border_l_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-base-lowest"))
                .flex()
                .flex_col()
                .child(
                    div()
                        .map(|header| match search.place {
                            // `searchHeaderWithSubtitle_DAJqRF`: at least 58px.
                            Some(suggest::Place::Dms) => header.min_h(px(58.)),
                            _ => header.h(px(49.)),
                        })
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .child(div().flex_1().min_w(px(0.)).flex().child(status))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    button(
                                        "search-filters",
                                        "search_filters",
                                        Some(filters.into()),
                                    )
                                    .on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.open_search_filters(window, cx);
                                        }),
                                    ),
                                )
                                .child(
                                    button("search-sort", "search_sort", Some(dc_intl::t("XvNMNk").into()))
                                        .relative()
                                        .child(self.anchor_probe("search-sort"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(search) = this.search.as_mut() {
                                                search.sort_open = !search.sort_open;
                                                search.settings_open = false;
                                            }
                                            cx.notify();
                                        })),
                                )
                                // `e5`: only where the search is one of direct messages.
                                .when(in_dms, |buttons| {
                                    buttons.child(
                                        button("search-settings", "settings_small", None)
                                            .debug_selector(|| "search-settings".into())
                                            .relative()
                                            .child(self.anchor_probe("search-settings"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(search) = this.search.as_mut() {
                                                    search.settings_open = !search.settings_open;
                                                    search.sort_open = false;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                }),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .child(
                            div()
                                .id("search-results")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&search.scroll)
                                // `scroller_QHVbp3`: 16px padding, plus the `thin` scroller's stable 8px gutter at the end.
                                .pl(px(16.))
                                .pr(px(24.))
                                .pt(px(16.))
                                // `w && !s.isSearching`: the 400-page warning over the results.
                                .when(page_warning, |this| this.child(self.search_page_warning()))
                                .when(hint, |this| this.child(self.search_bots_hint(cx)))
                                .children(message)
                                .children(groups)
                                .children((blocked > 0 || ignored > 0).then(|| {
                                    self.blocked_results_line(
                                        blocked,
                                        ignored,
                                        search.show_blocked,
                                        |this| {
                                            if let Some(search) = this.search.as_mut() {
                                                search.show_blocked = !search.show_blocked;
                                                search.scroll.scroll_to_bottom();
                                            }
                                        },
                                        cx,
                                    )
                                })),
                        )
                        .child(super::scrollbar::thin_vertical_fade(search.scroll.clone())),
                )
                .when(filled, |panel| {
                    panel.children(self.search_pager(pager_total, search.offset, cx))
                })
                .children(menu)
                .into_any_element(),
        )
    }

    fn search_sort_menu(&self, search: &Search, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !search.sort_open {
            return None;
        }
        let sort = |mode: SortMode, label: &str| MenuRow {
            label: dc_intl::t(label),
            chosen: search.sort == mode,
            choose: Box::new(move |this, cx| {
                if !this.is_searching()
                    && let Some(search) = this.search.as_mut()
                {
                    search.sort = mode;
                    this.fetch_search(0, false, cx);
                }
            }),
        };
        let rows = vec![
            sort(SortMode::Newest, "CbaapP"),
            sort(SortMode::Oldest, "OukXZj"),
            sort(SortMode::MostRelevant, "q8gB52"),
        ];
        self.search_menu("search-sort", None, rows, cx)
    }

    /// "By default..." (`e5` of module 926916): what a search in direct messages covers.
    fn search_settings_menu(&self, search: &Search, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !search.settings_open {
            return None;
        }
        let all_dms = self.search_all_dms();
        let covers = |all: bool, label: &str| MenuRow {
            label: dc_intl::t(label),
            chosen: all_dms == all,
            choose: Box::new(move |this, cx| this.choose_dm_search(all, cx)),
        };
        let rows = vec![covers(false, "jRkYAh"), covers(true, "lWpJ/t")];
        self.search_menu("search-settings", Some(dc_intl::t("/tMwrA")), rows, cx)
    }

    /// A menu of choices under a button of the panel's header.
    fn search_menu(
        &self,
        button: &'static str,
        title: Option<&'static str>,
        rows: Vec<MenuRow>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let anchor = self.tip_anchors.borrow().get(button).copied()?;
        let menu = div()
            .id("search-sort-menu")
            .occlude()
            .min_w(px(188.))
            .p(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .shadow(vec![super::shadow_high()])
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    // The button closes its own menu as it is let go.
                    if !anchor.contains(&event.position) {
                        this.close_search_menus();
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(title.map(|title| {
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-muted"))
                    .child(title)
            }))
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                let choose = row.choose;
                div()
                    .id((button, index))
                    .debug_selector(move || format!("{button}-{index}"))
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--interactive-background-hover")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_search_menus();
                        choose(this, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-default"))
                            .child(row.label),
                    )
                    .child(super::settings::radio_dot(row.chosen))
            }));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopRight)
                    .position(gpui::point(anchor.right(), anchor.bottom() + px(8.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    fn close_search_menus(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.sort_open = false;
            search.settings_open = false;
        }
    }
}

type Choose = Box<dyn Fn(&mut Root, &mut Context<Root>)>;

/// One choice of a menu of the panel's header.
struct MenuRow {
    label: &'static str,
    chosen: bool,
    choose: Choose,
}

/// What the line over some results says of their channel.
struct ResultChannel {
    name: String,
    glyph: &'static str,
    parent: Option<ResultParent>,
    /// Its messages are behind a spoiler that was not opened.
    hidden: bool,
}

struct ResultParent {
    id: Id,
    name: String,
    glyph: &'static str,
    /// A thread's channel opens, a category does not.
    opens: bool,
}

#[cfg(test)]
mod tests {
    use super::match_ranges;

    /// Every range of a match is on a character boundary of the shown text, whatever lower-casing did to the bytes.
    fn assert_on_boundaries(text: &str, ranges: &[std::ops::Range<usize>]) {
        for range in ranges {
            assert!(range.end <= text.len(), "{range:?} past {text:?}");
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
        }
    }

    #[test]
    fn matches_are_offsets_of_the_original_text_when_lower_casing_changes_lengths() {
        // `İ` (2 bytes) lower-cases to `i̇` (3 bytes): offsets in the lower-cased copy run one byte ahead after it.
        let text = "İstanbul'da buluşalım";
        let ranges = match_ranges(text, &["buluş"]);
        assert_eq!(
            ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["buluş"]
        );
        assert_on_boundaries(text, &ranges);
        // The Kelvin sign (3 bytes) lower-cases to `k` (1 byte).
        let text = "\u{212a}elvin kedi";
        let ranges = match_ranges(text, &["kedi", "k"]);
        assert_eq!(
            ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["\u{212a}", "kedi"]
        );
        assert_on_boundaries(text, &ranges);
    }

    #[test]
    fn matches_inside_emoji_and_isolates_stay_on_boundaries() {
        let text = "\u{2068}Çağrı\u{2069} 🎉🎉 ŞİMDİ şimdi";
        let ranges = match_ranges(text, &["çağrı", "🎉", "şi\u{307}mdi\u{307}", "şimdi"]);
        assert_on_boundaries(text, &ranges);
        let shown: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(shown, ["Çağrı", "🎉🎉", "ŞİMDİ", "şimdi"]);
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn overlapping_words_merge_and_empty_words_match_nothing() {
        assert_eq!(match_ranges("abcdef", &["abc", "cde", ""]), [0..5]);
        assert!(match_ranges("abc", &[]).is_empty());
        assert!(match_ranges("", &["a"]).is_empty());
    }

    use super::{
        blocked_results_text, decode, encode, results_body, tabs_payload,
    };

    #[test]
    fn the_blocked_results_line_names_what_it_hides_or_shows() {
        assert_eq!(
            blocked_results_text(2, 0, false),
            "We\u{2019}ve hidden 2 results from users you\u{2019}ve blocked."
        );
        assert_eq!(
            blocked_results_text(1, 2, false),
            "We\u{2019}ve hidden 3 messages from users you\u{2019}ve blocked and ignored."
        );
        assert_eq!(
            blocked_results_text(0, 1, true),
            "Hide 1 message from ignored users"
        );
        assert_eq!(
            blocked_results_text(4, 0, true),
            "Hide 4 messages from blocked users"
        );
    }
    use serde_json::json;

    #[test]
    fn the_dm_wide_search_posts_the_query_under_the_messages_tab() {
        let params = vec![
            format!("content={}", encode("hello world")),
            "author_id=42".to_owned(),
            "has=link".to_owned(),
            "has=image".to_owned(),
            "pinned=true".to_owned(),
            "min_id=100".to_owned(),
            "sort_by=timestamp".to_owned(),
            "sort_order=desc".to_owned(),
            "offset=0".to_owned(),
        ];
        assert_eq!(
            tabs_payload(&params, &[]),
            json!({"tabs": {"messages": {
                "content": "hello world", "author_id": ["42"], "has": ["link", "image"],
                "pinned": true, "min_id": "100", "sort_by": "timestamp", "sort_order": "desc",
                "offset": 0, "limit": 25
            }}, "track_exact_total_hits": true})
        );
        assert_eq!(decode(&encode("a b%ç")), "a b%ç");
        // The conversations of `in:` stand beside the tab.
        let params = ["pinned=true".to_owned(), "pinned=false".to_owned()];
        let payload = tabs_payload(&params, &[7, 8]);
        assert_eq!(payload["channel_ids"], json!(["7", "8"]));
        assert_eq!(payload["tabs"]["messages"], json!({"pinned": true, "limit": 25}));
    }

    #[test]
    fn both_answers_give_the_same_results() {
        let get = json!({"total_results": 3, "messages": []});
        assert_eq!(results_body(&get)["total_results"], 3);
        let tabs = json!({"ok": true, "status": 200,
            "body": {"tabs": {"messages": {"total_results": 5, "messages": []}}}});
        assert_eq!(results_body(&tabs)["total_results"], 5);
        let refused = json!({"ok": false, "status": 0, "body": null, "refused": true});
        assert!(results_body(&refused)["total_results"].is_null());
    }

    #[test]
    fn most_relevant_sort_emits_relevance_and_preserves_tabs_payload() {
        let params = super::sort_query_params(super::SortMode::MostRelevant, 25);
        assert_eq!(
            params,
            vec!["sort_by=relevance", "sort_order=desc", "offset=25"]
        );
        let payload = tabs_payload(&params, &[]);
        assert_eq!(payload["tabs"]["messages"]["sort_by"], "relevance");
        assert_eq!(payload["tabs"]["messages"]["sort_order"], "desc");
        assert_eq!(payload["tabs"]["messages"]["offset"], 25);
    }

    #[test]
    fn split_search_highlight_spans_preserves_links_and_skips_spoilers() {
        use dc_markdown::{Kind, Span, Style};

        let spans = vec![
            Span {
                text: "See rust guide".to_owned(),
                style: Style::default(),
                kind: Kind::Text,
            },
            Span {
                text: "https://example.com/rust".to_owned(),
                style: Style::default(),
                kind: Kind::Link("https://example.com/rust".to_owned()),
            },
            Span {
                text: "secret rust".to_owned(),
                style: Style {
                    spoiler: true,
                    ..Style::default()
                },
                kind: Kind::Text,
            },
        ];
        let words = vec!["rust".to_owned()];
        let (out, matched) = super::super::Root::split_search_highlight_spans(&spans, &words);
        assert_eq!(out.len(), matched.len());

        let summary: Vec<(&str, bool, bool)> = out
            .iter()
            .zip(matched.iter())
            .map(|(span, &hit)| {
                (
                    span.text.as_str(),
                    hit,
                    matches!(&span.kind, Kind::Link(url) if url == "https://example.com/rust"),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("See ", false, false),
                ("rust", true, false),
                (" guide", false, false),
                ("https://example.com/", false, true),
                ("rust", true, true),
                ("secret rust", false, false),
            ]
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod focus_tests {
    use super::Root;
    use crate::net::{Request, RequestQueue, request_channel};
    use gpui::{AppContext, Entity, Focusable, VisualTestContext};

    const GUILD: dc_state::Id = 81_384_788_765_712_384;

    fn root(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update_in(cx, |root, window, cx| {
            root.guild = Some(GUILD);
            root.focus_search(window, cx);
        });
        (root, queue, cx)
    }

    fn field(root: &Entity<Root>, cx: &mut VisualTestContext) -> Entity<crate::editor::Editor> {
        root.read_with(cx, |root, _| root.search.as_ref().unwrap().field.clone())
    }

    /// The results alone, in the 378px their list has.
    struct Results(Entity<Root>, dc_state::Message);

    impl gpui::Render for Results {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement, Styled, px};
            let message = self.1.clone();
            gpui::div().size_full().child(
                gpui::div().w(px(378.)).child(
                    self.0
                        .update(cx, |root, cx| root.search_result(&message, 0, &[], None, false, cx)),
                ),
            )
        }
    }

    #[gpui::test]
    fn a_result_jumps_wherever_it_is_pressed_but_on_a_link(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, Point, point, px};
        use serde_json::json;
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let message = dc_state::Message::from_value(&json!({
            "id": "1581311190500000000", "channel_id": "52", "type": 0,
            "author": {"id": "40", "username": "someone"},
            "content": "https://example.com/a", "timestamp": "2026-12-05T12:14:00Z"
        }))
        .unwrap();
        let mut made = None;
        let (_, cx) = cx.add_window_view(|_, cx| {
            let root = cx.new(|cx| Root::new(requests, updates, cx));
            made = Some(root.clone());
            Results(root, message)
        });
        let root = made.unwrap();
        cx.run_until_parked();
        let card = cx.debug_bounds("search-result").expect("the card");
        // The button is there while the pointer is over the card.
        cx.simulate_mouse_move(card.center(), None, Modifiers::default());
        let jump = cx.debug_bounds("search-result-jump").expect("its button");
        assert_eq!(card.size.width, px(378.));
        assert_eq!(jump.size.height, px(24.));
        // Avatar 40 at 16, text at 72: the first line of the text is at 1 + 8 + 22.
        let text = card.origin + point(px(1. + 72.), px(1. + 8. + 22.));
        assert!(jump.bottom() <= text.y + px(2.), "the button ends where the text starts");
        let mut pressed = |at: Point<gpui::Pixels>| {
            root.update(cx, |root, _| root.channel = None);
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
            root.read_with(cx, |root, _| root.channel == Some(52))
        };
        assert!(pressed(jump.center()), "the button");
        assert!(pressed(card.origin + point(px(40.), px(58.))), "under the avatar");
        assert!(pressed(text + point(px(270.), px(11.))), "beside the text");
        assert!(!pressed(text + point(px(20.), px(11.))), "the link");
        assert!(!pressed(card.origin + point(px(37.), px(31.))), "the avatar");
    }

    #[gpui::test]
    fn a_long_name_leaves_the_date_inside_the_card(cx: &mut gpui::TestAppContext) {
        use gpui::px;
        use serde_json::json;
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let message = dc_state::Message::from_value(&json!({
            "id": "1581311190500000000", "channel_id": "52", "type": 0,
            "author": {"id": "40", "username": "someone", "global_name": "a name of many words ".repeat(5)},
            "content": "hello", "timestamp": "2026-12-05T12:14:00Z"
        }))
        .unwrap();
        let (_, cx) = cx.add_window_view(|_, cx| {
            let root = cx.new(|cx| Root::new(requests, updates, cx));
            Results(root, message)
        });
        cx.run_until_parked();
        let card = cx.debug_bounds("search-result").expect("the card");
        let date = cx.debug_bounds("search-result-date").expect("the date");
        assert!(date.size.width > px(0.));
        assert!(date.right() <= card.right() - px(16.), "{date:?} in {card:?}");
        assert!(date.top() >= card.top() + px(1. + 8. + 22.), "under the name");
    }

    #[gpui::test]
    fn the_members_who_wrote_the_results_are_asked_for(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, _| {
            let message = |id: &str, author: &str, webhook: bool| {
                let mut message = json!({
                    "id": id, "channel_id": "52", "type": 0, "content": "hello",
                    "author": {"id": author, "username": "someone"},
                    "timestamp": "2026-12-05T12:14:00Z"
                });
                if webhook {
                    message["webhook_id"] = json!(author);
                }
                dc_state::Message::from_value(&message).unwrap()
            };
            root.request_result_members(&[
                message("1", "40", false),
                message("2", "40", false),
                message("3", "41", true),
            ]);
        });
        let asked: Vec<_> = std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::GuildMembers { guilds, user_ids, .. } => Some((guilds, user_ids)),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [(vec![GUILD], vec![40])]);
    }

    fn type_and_enter(root: &Entity<Root>, text: &str, cx: &mut VisualTestContext) {
        let field = field(root, cx);
        field.update(cx, |field, cx| field.insert(text, cx));
        assert!(
            root.read_with(cx, |root, _| root.search.as_ref().unwrap().focused),
            "typing opens the filters popout"
        );
        field.update(cx, |field, cx| field.submit(cx));
        cx.run_until_parked();
    }

    /// The search found nothing, so the next one may start.
    fn answered(root: &Entity<Root>, cx: &mut VisualTestContext) {
        let nothing = serde_json::json!({"total_results": 0, "messages": []});
        root.update(cx, |root, _| {
            root.fetched.insert(super::RESULTS_KEY.to_owned(), nothing);
        });
    }

    fn searched(queue: &mut RequestQueue) -> Vec<String> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::Fetch { route, .. } if route.contains("/messages/search?") => Some(route),
                _ => None,
            })
            .collect()
    }

    fn assert_field_kept(root: &Entity<Root>, text: &str, cx: &mut VisualTestContext) {
        let field = field(root, cx);
        let (focused, root_focused, kept, caret, popout) = cx.update(|window, cx| {
            let editor = field.read(cx);
            (
                editor.focus_handle(cx).is_focused(window),
                root.read(cx).focus.is_focused(window),
                editor.text().to_owned(),
                editor.collapsed_caret(),
                root.read(cx).search.as_ref().unwrap().focused,
            )
        });
        assert!(focused, "the search field keeps the focus after Enter");
        assert!(
            !root_focused,
            "the window's own handle does not take the focus"
        );
        assert_eq!(kept, text, "the query stays in the field");
        assert_eq!(
            caret,
            Some(text.len()),
            "the caret is at the end of the query"
        );
        assert!(!popout, "the search closes the filters popout");
    }

    #[gpui::test]
    fn empty_join_results_use_the_system_line_and_source_permissions(
        cx: &mut gpui::TestAppContext,
    ) {
        use serde_json::json;
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.stores.dispatch("READY", &json!({
                "user": {"id": "1", "username": "me"},
                "guilds": [{
                    "id": GUILD.to_string(), "properties": {"name": "Example", "owner_id": "2"},
                    "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
                    "channels": [
                        {"id":"51", "name":"general", "type":0},
                        {"id":"52", "name":"welcome", "type":0,
                         "permission_overwrites":[{"type":1, "id":"1", "allow":"0", "deny":"2048"}]}
                    ]
                }]
            }));
            root.guild = Some(GUILD);
            root.channel = Some(51);
            let mut join = dc_state::Message::from_value(&json!({
                "id":"1581311190500000000", "channel_id":"52", "type":7,
                "author":{"id":"40", "username":"new-member"},
                "content":"", "timestamp":"2026-12-05T12:14:00Z"
            })).unwrap();
            assert!(root.search_system_line(&join, cx).is_some());
            assert!(!root.welcome_cta_shown(&join), "the welcome channel is read-only");
            root.channel = Some(52);
            join.channel_id = 51;
            assert!(root.welcome_cta_shown(&join), "the search result is writable");
            assert!(root.search_system_line(&join, cx).is_some());
            join.author.bot = true;
            assert!(!root.welcome_cta_shown(&join));
            assert!(root.search_system_line(&join, cx).is_some());
            join.kind = dc_state::message_kinds::GUILD_BOOST;
            assert!(root.search_system_line(&join, cx).is_some());
            join.kind = 0;
            assert!(root.search_system_line(&join, cx).is_none());
        });
    }

    #[gpui::test]
    fn enter_searches_and_the_field_keeps_the_focus(cx: &mut gpui::TestAppContext) {
        let (root, mut queue, cx) = root(cx);

        type_and_enter(&root, "hello", cx);
        assert_field_kept(&root, "hello", cx);
        let first = searched(&mut queue);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(
            first[0].starts_with(&format!("/guilds/{GUILD}/messages/search?content=hello&")),
            "{first:?}"
        );

        // Typing again goes to the field, and Enter sends a second search with the edited query.
        answered(&root, cx);
        type_and_enter(&root, " world", cx);
        assert_field_kept(&root, "hello world", cx);
        let second = searched(&mut queue);
        assert_eq!(second.len(), 1, "{second:?}");
        assert!(second[0].contains("content=hello%20world&"), "{second:?}");

        // A trailing space stays in the field, so the next word starts after it; the search trims it.
        answered(&root, cx);
        type_and_enter(&root, " ", cx);
        assert_field_kept(&root, "hello world ", cx);
        let third = searched(&mut queue);
        assert_eq!(third.len(), 1, "{third:?}");
        assert!(third[0].contains("content=hello%20world&"), "{third:?}");
    }

    #[gpui::test]
    fn escape_clears_the_query_then_leaves_the_field_and_closes_the_results(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, mut queue, cx) = root(cx);
        type_and_enter(&root, "hello", cx);
        assert_eq!(searched(&mut queue).len(), 1);
        let field = field(&root, cx);

        // A typed query: cleared, the popout opens and the field keeps the focus; the results stay.
        root.update_in(cx, |root, window, cx| root.search_escape(window, cx));
        let (focused, text) = cx.update(|window, cx| {
            let editor = field.read(cx);
            (
                editor.focus_handle(cx).is_focused(window),
                editor.text().to_owned(),
            )
        });
        assert!(focused);
        assert_eq!(text, "");
        root.read_with(cx, |root, _| {
            let search = root.search.as_ref().unwrap();
            assert!(search.focused, "the filters popout opens");
            assert_eq!(
                search.shown.as_deref(),
                Some("hello"),
                "the results stay open"
            );
        });

        // An empty query: the field gives the focus up and the results close.
        root.update_in(cx, |root, window, cx| root.search_escape(window, cx));
        cx.run_until_parked();
        let focused = cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window));
        assert!(!focused, "the field gives the focus up");
        root.read_with(cx, |root, _| {
            let search = root.search.as_ref().unwrap();
            assert!(!search.focused);
            assert_eq!(search.shown, None, "the results close");
        });
        assert!(searched(&mut queue).is_empty(), "Escape searches nothing");
    }
}
