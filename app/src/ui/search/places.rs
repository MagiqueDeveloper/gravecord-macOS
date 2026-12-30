//! One search for each server, each conversation and all direct messages together (`bS` of module 822382 names it): its
//! text, its results and its page stay while another place is open, and answers go to the search that asked.
use super::suggest::Place;
use super::*;
use serde_json::Value;
use std::time::Duration;

/// How often a search is sent again while its place is indexed (`attempts` of module 177068).
const RETRIES: u32 = 5;
/// The wait before that where the server names none.
const RETRY_WAIT: f64 = 5.;
/// The longest wait taken from an answer, as dc-http holds a rate limit's.
const RETRY_MOST: f64 = 60.;

/// The search of a place that is not open.
#[derive(Default)]
pub(super) struct Parked {
    text: String,
    shown: Option<String>,
    query: query::Query,
    sort: SortMode,
    offset: u64,
    carried_total: Option<u64>,
    show_blocked: bool,
    last_route: Option<String>,
    generation: u64,
    attempts: u32,
    answer: Option<Value>,
}

/// What the panel has to show of a search (SearchMessageStore, module 517381).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    Searching,
    /// 202: the place is not indexed yet.
    Indexing,
    Failed,
    Found,
}

pub(super) fn state_of(answer: Option<&Value>) -> State {
    match answer {
        None => State::Searching,
        Some(answer) if crate::net::is_fetch_failure(answer) || answer["ok"] == false => {
            State::Failed
        }
        Some(answer) if results_body(answer)["total_results"].is_u64() => State::Found,
        Some(_) => State::Indexing,
    }
}

/// `documentsIndexed` while older messages are still being indexed (`doing_deep_historical_index`).
pub(super) fn indexed_so_far(answer: &Value) -> Option<u64> {
    let body = if answer.get("status").is_some() {
        &answer["body"]
    } else {
        answer
    };
    let indexing = state_of(Some(answer)) == State::Indexing
        || body["doing_deep_historical_index"].as_bool() == Some(true);
    indexing.then(|| body["documents_indexed"].as_u64().unwrap_or(0))
}

impl Root {
    pub(super) fn search_state(&self) -> State {
        state_of(self.fetched.get(RESULTS_KEY))
    }

    /// Whether the shown search waits for its answer. No other one is started meanwhile (`K` of module 804227).
    pub(in crate::ui) fn is_searching(&self) -> bool {
        self.search_results_open() && self.search_state() == State::Searching
    }

    /// Puts the search of the place left away and takes out the one of the place now open.
    pub(super) fn enter_search_place(&mut self, cx: &mut Context<Self>) {
        let place = self.search_place();
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if place.is_none() || search.place == place {
            return;
        }
        let next = place.and_then(|place| search.parked.remove(&place)).unwrap_or_default();
        let text = search.field.read(cx).text().to_owned();
        let shows = search.shown.is_some();
        if let Some(left) = search.place
            && (shows || !text.is_empty())
        {
            let left_search = Parked {
                text,
                shown: search.shown.take(),
                query: std::mem::take(&mut search.query),
                sort: search.sort,
                offset: search.offset,
                carried_total: search.carried_total,
                show_blocked: search.show_blocked,
                last_route: search.last_route.take(),
                generation: search.request_generation,
                attempts: search.attempts,
                // The panel that closes still draws it.
                answer: match next.shown {
                    _ if !shows => None,
                    None => self.fetched.get(RESULTS_KEY).cloned(),
                    Some(_) => self.fetched.remove(RESULTS_KEY),
                },
            };
            search.parked.insert(left, left_search);
        }
        search.place = place;
        search.field.update(cx, |field, cx| {
            field.set_text(&next.text);
            cx.notify();
        });
        search.caret = search.field.read(cx).collapsed_caret();
        search.focused = false;
        search.sort_open = false;
        search.settings_open = false;
        search.jump = None;
        search.retry = None;
        search.sort = next.sort;
        search.offset = next.offset;
        search.carried_total = next.carried_total;
        search.show_blocked = next.show_blocked;
        search.last_route = next.last_route;
        search.request_generation = next.generation;
        search.attempts = next.attempts;
        search.query = next.query;
        search.shown = next.shown;
        if search.shown.is_none() {
            return;
        }
        search.last_shown = search.shown.clone();
        search.scroll.set_offset(gpui::point(px(0.), px(0.)));
        match next.answer {
            Some(answer) => {
                self.fetched.insert(RESULTS_KEY.to_owned(), answer);
                self.search_answered(cx);
            }
            None => {
                self.fetched.remove(RESULTS_KEY);
            }
        }
    }

    /// Where an answer goes: the results on show, or kept with the search that asked for it. Any other key is not one
    /// of a search.
    pub(in crate::ui) fn search_response_key(&mut self, key: String, body: &Value) -> Option<String> {
        let Some(generation) = key.strip_prefix("search-results:") else {
            return Some(key);
        };
        let generation: u64 = generation.parse().ok()?;
        let search = self.search.as_mut()?;
        if generation == search.request_generation && search.shown.is_some() {
            return Some(RESULTS_KEY.to_owned());
        }
        let asked = |parked: &&mut Parked| parked.generation == generation && parked.shown.is_some();
        if let Some(parked) = search.parked.values_mut().find(asked) {
            parked.answer = Some(body.clone());
        }
        None
    }

    /// The results on show arrived: their people, pictures and stickers. A place still being indexed is asked again.
    pub(in crate::ui) fn search_answered(&mut self, cx: &mut Context<Self>) {
        if self.search_state() == State::Indexing {
            self.search_again_later(cx);
        }
        let Some(answer) = self.fetched.get(RESULTS_KEY) else {
            return;
        };
        let raw_messages: Vec<Value> = results_body(answer)["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|group| group.as_array().and_then(|group| group.first()).cloned())
            .collect();
        for raw in &raw_messages {
            self.stores.merge_message_users(raw);
        }
        let messages: Vec<Message> = raw_messages.iter().filter_map(Message::from_value).collect();
        self.request_result_members(&messages);
        self.prefetch_pin_assets(&messages);
        self.remember_result_authors(&messages);
        // Search can surface a system message from a channel that has never been opened. Fetch its icons without
        // loading the source channel's history or acknowledging it.
        for (key, url) in crate::ui::message_kinds::wanted(&messages) {
            self.request_image(key, url);
        }
        for message in messages.iter().filter(|m| m.kind == crate::ui::dm::USER_JOIN) {
            self.request_image("inbox:join".into(), crate::ui::dm::JOIN_ARROW.into());
            if self.welcome_cta_shown(message) {
                let me = self.stores.current_user.as_ref().map(|me| me.id);
                let (id, format) = crate::ui::dm::welcome_sticker(me, message.id);
                let format = dc_state::stickers::Format::from_wire(format);
                self.request_image(
                    crate::ui::stickers::art_key(id),
                    crate::ui::stickers::format_art_url(id, format),
                );
            }
        }
    }

    /// `retryLater` of module 177068.
    fn search_again_later(&mut self, cx: &mut Context<Self>) {
        let Some(answer) = self.fetched.get(RESULTS_KEY) else {
            return;
        };
        let asked = [&answer["body"]["retry_after"], &answer["retry_after"]];
        let wait = asked
            .into_iter()
            .find_map(Value::as_f64)
            .filter(|wait| wait.is_finite() && *wait > 0.)
            .map_or(RETRY_WAIT, |wait| wait.min(RETRY_MOST));
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.attempts >= RETRIES {
            return;
        }
        let generation = search.request_generation;
        search.retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs_f64(wait)).await;
            let _ = this.update(cx, |this, _| {
                let Some(search) = this.search.as_mut() else {
                    return;
                };
                if search.request_generation == generation && search.shown.is_some() {
                    search.attempts += 1;
                    this.send_search();
                }
            });
        }));
    }

    /// "By default..." of the results' settings (`e5` of module 926916): the open search goes on in the other place.
    pub(super) fn choose_dm_search(&mut self, all: bool, cx: &mut Context<Self>) {
        if self.search_all_dms() == all {
            return;
        }
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let text = search.field.read(cx).text().to_owned();
        let sort = search.sort;
        self.clear_search(cx);
        self.choose_pref(CROSS_DM_SEARCH, usize::from(all));
        self.enter_search_place(cx);
        let text = if all {
            text.trim().to_owned()
        } else {
            history::without_channels(&text)
        };
        if let Some(search) = self.search.as_mut() {
            // `cleanUpPrivateChannelSearchState`: the searches of single conversations end.
            if all {
                search.parked.retain(|place, _| !matches!(place, Place::Dm(_)));
            }
            search.field.update(cx, |field, _| field.set_text(&text));
        }
        self.start_search(text, sort, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_answer_says_whether_there_are_results_yet() {
        assert_eq!(state_of(None), State::Searching);
        let found = json!({"total_results": 0, "messages": []});
        assert_eq!(state_of(Some(&found)), State::Found);
        assert_eq!(indexed_so_far(&found), None);
        let old = json!({"total_results": 3, "messages": [], "doing_deep_historical_index": true,
            "documents_indexed": 40});
        assert_eq!(indexed_so_far(&old), Some(40));
        let indexing = json!({"message": "Index not yet available", "code": 110000,
            "documents_indexed": 7, "retry_after": 2});
        assert_eq!(state_of(Some(&indexing)), State::Indexing);
        assert_eq!(indexed_so_far(&indexing), Some(7));
        let posted = json!({"ok": true, "status": 202, "body": indexing});
        assert_eq!(state_of(Some(&posted)), State::Indexing);
        assert_eq!(indexed_so_far(&posted), Some(7));
        for failed in [
            json!({"ok": false, "fetch_failed": true, "status": 500, "body": null}),
            json!({"ok": false, "status": 0, "body": null}),
        ] {
            assert_eq!(state_of(Some(&failed)), State::Failed);
            assert_eq!(indexed_so_far(&failed), None);
        }
    }
}
