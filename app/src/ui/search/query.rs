//! What a search asks the server for, read off the tokens of the box: `Zf` of module 822382, and the text `K` of module
//! 586944 searches, without the filters that have no answer.
use super::encode;
use super::tokens::{Answer, Filter, Kind, Token};
use crate::ui::plugin_hooks;
use crate::ui::search_filters::snowflake;
use chrono::{Local, NaiveDate, TimeZone};
use dc_state::Id;

/// The fields of a request. Every list holds each of its values once, in the order typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Query {
    pub content: String,
    fields: Vec<(&'static str, Vec<String>)>,
    pub channels: Vec<Id>,
    min_id: Option<u64>,
    max_id: Option<u64>,
    /// `totalFilters` of module 121806 `vj`: how many of its filters the dialog can show.
    pub filters: usize,
}

/// The query of `tokens`, which are those of `text`, and the text that is searched for it.
pub(crate) fn read(text: &str, tokens: &[Token]) -> (String, Query) {
    let mut query = Query::default();
    let mut searched = String::with_capacity(text.len());
    let mut content: Vec<&str> = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let part = &text[token.range.clone()];
        match &token.kind {
            Kind::Filter(_) => {
                // `Zh`: only with an answer.
                if matches!(tokens.get(at + 1).map(|next| &next.kind), Some(Kind::Answer(..))) {
                    searched.push_str(part);
                }
                continue;
            }
            Kind::Text => {
                if !content.contains(&part.trim()) {
                    content.push(part.trim());
                }
            }
            Kind::Answer(filter, answer) => query.answer(*filter, answer),
        }
        searched.push_str(part);
    }
    // Not in the pinned client: BetterSearch's filters (`plugin_hooks/better_search.rs`), which are plain text here.
    let mut words = Vec::new();
    let content = content.join(" ");
    let mut parts = content.split(' ').peekable();
    while let Some(word) = parts.next() {
        let found = word.split_once(':').and_then(|(key, value)| {
            // The answer may stand after a space, as the list writes it.
            let next = parts.peek().copied().filter(|_| value.is_empty());
            let found = plugin_hooks::better_search_filter(key, next.unwrap_or(value));
            if found.is_some() && next.is_some() {
                parts.next();
            }
            found
        });
        match found {
            Some((key, value)) => query.add(key, value),
            None => words.push(word),
        }
    }
    query.content = words.join(" ").trim().to_owned();
    (searched, query)
}

impl Query {
    fn add(&mut self, key: &'static str, value: String) {
        let at = self.fields.iter().position(|(known, _)| *known == key);
        let at = at.unwrap_or_else(|| {
            self.fields.push((key, Vec::new()));
            self.fields.len() - 1
        });
        let values = &mut self.fields[at].1;
        if !values.contains(&value) {
            values.push(value);
        }
    }

    fn answer(&mut self, filter: Filter, answer: &Answer) {
        let key = match filter {
            Filter::From => "author_id",
            Filter::Mentions => "mentions",
            Filter::Has => "has",
            Filter::LinkFrom => "link_hostname",
            Filter::FileType => "attachment_extension",
            Filter::FileName => "attachment_filename",
            Filter::In => "channel_id",
            Filter::Pinned => "pinned",
            Filter::AuthorType => "author_type",
            Filter::Before | Filter::On | Filter::After => "",
        };
        if !matches!(filter, Filter::LinkFrom | Filter::FileType | Filter::FileName) {
            self.filters += 1;
        }
        match answer {
            Answer::User(id) => self.add(key, id.to_string()),
            Answer::Word(word) | Answer::Text(word) => self.add(key, word.clone()),
            Answer::Pinned(pinned) => self.add(key, pinned.to_string()),
            Answer::Channels(channels) => {
                for channel in channels {
                    if !self.channels.contains(channel) {
                        self.channels.push(*channel);
                    }
                }
            }
            // The last date of each end counts.
            Answer::Days(start, end) => {
                self.min_id = start.and_then(|day| first_id(&Local, day)).or(self.min_id);
                self.max_id = end.and_then(|day| first_id(&Local, day)).or(self.max_id);
            }
        }
    }

    /// Nothing to search for: no text and no filter that was answered.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The query of a request, without its sort and page. The search of all messages names its channels elsewhere.
    pub(crate) fn params(&self, with_channels: bool) -> Vec<String> {
        let mut params = Vec::new();
        if !self.content.is_empty() {
            params.push(format!("content={}", encode(&self.content)));
        }
        for (key, values) in &self.fields {
            params.extend(values.iter().map(|value| format!("{key}={}", encode(value))));
        }
        if with_channels {
            params.extend(self.channels.iter().map(|id| format!("channel_id={id}")));
        }
        params.extend(self.min_id.map(|id| format!("min_id={id}")));
        params.extend(self.max_id.map(|id| format!("max_id={id}")));
        params
    }

    /// The values of one field, for the hints over the results.
    pub(crate) fn has(&self, key: &str) -> bool {
        self.fields.iter().any(|(known, _)| *known == key)
    }
}

/// The first id of a day here (`fromTimestamp`).
fn first_id<Tz: TimeZone>(zone: &Tz, day: NaiveDate) -> Option<u64> {
    let start = zone.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest()?;
    Some(snowflake(start.timestamp_millis()))
}

#[cfg(test)]
mod tests {
    use super::super::tokens::{Names, scan};
    use super::*;

    struct Known;
    impl Names for Known {
        fn user(&self, value: &str) -> Option<Id> {
            ["@me", "lorean"].iter().position(|name| *name == value).map(|at| at as Id + 1)
        }
        fn channels(&self, name: &str) -> Vec<Id> {
            if name == "general" { vec![10, 11] } else { Vec::new() }
        }
        fn today(&self) -> NaiveDate {
            NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()
        }
    }

    fn read(text: &str) -> (String, Query) {
        super::read(text, &scan(text, &Known))
    }

    fn params(text: &str) -> String {
        read(text).1.params(true).join("&")
    }

    #[test]
    fn every_filter_is_sent_under_its_own_name() {
        assert_eq!(params("From: @me cat in:general"), "content=cat&author_id=1&channel_id=10&channel_id=11");
        assert_eq!(
            params("mentions: lorean has:forward has:-link has:-link pinned:true authorType:bot"),
            "mentions=2&has=snapshot&has=-link&pinned=true&author_type=bot"
        );
        assert_eq!(
            params("linkFrom: a.b fileType:png fileName: x_y"),
            "link_hostname=a.b&attachment_extension=png&attachment_filename=x_y"
        );
        assert_eq!(read("linkFrom: a.b has:link from:@me x").1.filters, 2);
    }

    #[test]
    fn a_filter_without_an_answer_leaves_its_text_to_be_searched() {
        let (searched, query) = read("from: ghost has: hello");
        assert_eq!(searched, " ghost  hello");
        assert_eq!(query.content, "ghost hello");
        assert!(query.fields.is_empty());
        let (_, query) = read("from: ");
        assert!(query.is_empty());
        assert!(read("  ").1.is_empty());
        assert!(!read("has:link").1.is_empty());
    }

    #[test]
    fn date_words_bound_the_search_and_the_last_one_counts() {
        let id = |y, m, d| first_id(&Local, NaiveDate::from_ymd_opt(y, m, d).unwrap()).unwrap();
        assert_eq!(
            params("during: month"),
            format!("min_id={}&max_id={}", id(2026, 12, 1), id(2027, 1, 1))
        );
        assert_eq!(
            params("after: 2024 before: yesterday before: today"),
            format!("min_id={}&max_id={}", id(2025, 1, 1), id(2026, 12, 16))
        );
    }
}
