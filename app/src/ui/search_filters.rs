//! The Filters dialog behind the search popout's More filters (module 561965, option lists in 121806 and 224467):
//! From, In, Has, Mentions, Date, Author Type and Pinned, with Clear Filters (n), Cancel and Apply Filters. Measured in
//! `design/dom/modals/search-filters*.json`. Apply puts the filters in the search field and runs the search.
//!
//! A click opens the date picker (582306). Typing a date in either supported format also works.
//! From, In and Mentions list what the search box suggests after the same filter (`search/suggest.rs`), the chosen
//! ones first.

use super::search::suggest::{Found, Mode, Place, What};
use super::search::tokens::{self, AUTHOR_TYPES, Answer, Filter, HAS, Kind};
use super::{Root, color, editor_style, icon};
use crate::editor::{Editor, EditorEvent};
use crate::parity::Parity;
use crate::ui::motion::Transitions as _;
use chrono::{Datelike, Duration, Local, Months, NaiveDate};
use dc_state::Id;
use std::cell::RefCell;

use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ScrollHandle, SharedString, Subscription,
    Window, deferred, div, prelude::*, px,
};

/// Search accepts at most four date filters (module 561965 `N`).
const MAX_DATES: usize = 4;
/// The longest text of the search box (`dY` of module 121806).
const MAX_TEXT: usize = 512;
/// Every select keeps its own probe so the list finds its field on the frame it opens.
fn probe_key(field: Field) -> SharedString {
    SharedString::from(format!("search-filters-probe-{field:?}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DateKind {
    Before,
    After,
    During,
}

impl DateKind {
    const ALL: [DateKind; 3] = [DateKind::Before, DateKind::After, DateKind::During];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Before => dc_intl::tr("Before"),
            Self::After => dc_intl::tr("After"),
            Self::During => dc_intl::tr("During"),
        }
    }

    fn filter(self) -> Filter {
        match self {
            Self::Before => Filter::Before,
            Self::After => Filter::After,
            Self::During => Filter::On,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Field {
    From,
    In,
    Has,
    Mentions,
    AuthorType,
    Pinned,
    /// The type select of the date filter at this index.
    DateKind(usize),
    Calendar(usize),
}

impl Field {
    /// The search filter a field with several values is for.
    fn filter(self) -> Option<Filter> {
        match self {
            Self::From => Some(Filter::From),
            Self::In => Some(Filter::In),
            Self::Has => Some(Filter::Has),
            Self::Mentions => Some(Filter::Mentions),
            Self::AuthorType => Some(Filter::AuthorType),
            Self::Pinned | Self::DateKind(_) | Self::Calendar(_) => None,
        }
    }

    fn multiple(self) -> bool {
        self.filter().is_some()
    }
}

pub(crate) struct DateFilter {
    pub kind: DateKind,
    pub date: NaiveDate,
    month: NaiveDate,
    pub text: Entity<Editor>,
    _events: Subscription,
}

/// The values of the filters (`prefilledSearchFilters`). A `has:` or author type is kept as it is sent.
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Chosen {
    pub from: Vec<Id>,
    pub mentions: Vec<Id>,
    pub channels: Vec<Id>,
    pub has: Vec<String>,
    pub dates: Vec<(DateKind, NaiveDate)>,
    pub authors: Vec<String>,
    pub pinned: Option<bool>,
}

/// What a list was made for, and what it found.
type Listed = (Field, String, Vec<Found>);

pub(crate) struct SearchFilters {
    pub from: Vec<Id>,
    pub channels: Vec<Id>,
    pub has: Vec<String>,
    pub mentions: Vec<Id>,
    pub authors: Vec<String>,
    pub pinned: Option<bool>,
    pub dates: Vec<DateFilter>,
    /// The filters the dialog opened with: Apply waits for a change.
    opened_with: Chosen,
    /// The text of the search field outside the filters, which stays in the query.
    pub rest: String,
    /// The people or channels found last, kept while the field's text stays.
    listed: RefCell<Option<Listed>>,
    pub open: Option<Field>,
    pub from_text: Entity<Editor>,
    pub in_text: Entity<Editor>,
    pub mentions_text: Entity<Editor>,
    pub scroll: ScrollHandle,
    _events: Vec<Subscription>,
}

/// The filters of `text` (`vj` of module 121806), and the plain text around them (`Pp` of module 822382).
fn chosen_in(text: &str, tokens: &[tokens::Token]) -> (Chosen, String) {
    fn once<T: PartialEq>(list: &mut Vec<T>, value: T) {
        if !list.contains(&value) {
            list.push(value);
        }
    }
    let mut chosen = Chosen::default();
    let mut rest = Vec::new();
    for token in tokens {
        let (filter, answer) = match &token.kind {
            Kind::Text => {
                let part = text[token.range.clone()].trim();
                rest.extend((!part.is_empty()).then_some(part));
                continue;
            }
            Kind::Filter(_) => continue,
            Kind::Answer(filter, answer) => (*filter, answer),
        };
        match (filter, answer) {
            (Filter::From, Answer::User(id)) => once(&mut chosen.from, *id),
            (Filter::Mentions, Answer::User(id)) => once(&mut chosen.mentions, *id),
            (_, Answer::Channels(ids)) => {
                ids.iter().for_each(|id| once(&mut chosen.channels, *id));
            }
            (Filter::Has, Answer::Word(word)) => once(&mut chosen.has, word.clone()),
            (_, Answer::Word(word)) => once(&mut chosen.authors, word.clone()),
            // Of several, `true` counts.
            (_, Answer::Pinned(pinned)) => {
                chosen.pinned = Some(*pinned || chosen.pinned == Some(true));
            }
            (filter, Answer::Days(start, end)) => {
                let date = match filter {
                    Filter::Before => end.map(|day| (DateKind::Before, day)),
                    Filter::After => start.map(|day| (DateKind::After, day - Duration::days(1))),
                    _ => start.map(|day| (DateKind::During, day)),
                };
                chosen.dates.extend(date);
            }
            _ => {}
        }
    }
    chosen.dates.truncate(MAX_DATES);
    (chosen, rest.join(" "))
}

/// The query of the filters in the official order (module 561965 `eA`): from, mentions, in, has, dates, author type,
/// pinned. `person` and `channel` say how an answer is written.
fn filter_query(
    chosen: &Chosen,
    person: impl Fn(Id) -> Option<String>,
    channel: impl Fn(Id) -> Option<String>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut add = |filter: Filter, answer: &str| parts.push(format!("{}: {answer}", filter.key()));
    for (filter, people) in [(Filter::From, &chosen.from), (Filter::Mentions, &chosen.mentions)] {
        for name in people.iter().filter_map(|id| person(*id)) {
            add(filter, &name);
        }
    }
    for name in chosen.channels.iter().filter_map(|id| channel(*id)) {
        add(Filter::In, &tokens::quote(&name));
    }
    for word in &chosen.has {
        add(Filter::Has, &tokens::written_as(word, &HAS));
    }
    for (kind, date) in &chosen.dates {
        add(kind.filter(), &date.format("%Y-%m-%d").to_string());
    }
    for word in &chosen.authors {
        add(Filter::AuthorType, &tokens::written_as(word, &AUTHOR_TYPES));
    }
    if let Some(pinned) = chosen.pinned {
        add(Filter::Pinned, if pinned { "true" } else { "false" });
    }
    parts.join(" ")
}

/// Snowflake of a millisecond timestamp (`fromTimestamp`).
pub(crate) fn snowflake(millis: i64) -> u64 {
    const DISCORD_EPOCH: i64 = 1_420_070_400_000;
    ((millis - DISCORD_EPOCH).max(0) as u64) << 22
}

/// `Nov 9, 2026` (the picker's format) or `2026-11-09`.
pub(crate) fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(text, "%b %-d, %Y"))
        .ok()
}

/// The picker's format in English, else the numbers, which [`parse_date`] reads in every language.
fn date_text(date: NaiveDate) -> String {
    if dc_intl::locale() != dc_intl::DEFAULT_LOCALE {
        return date.format("%Y-%m-%d").to_string();
    }
    date.format("%b %-d, %Y").to_string()
}

const CALENDAR_WIDTH: f32 = 322.;
const CALENDAR_HEIGHT: f32 = 364.8;

fn first_day(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

pub(super) fn calendar_month(date: NaiveDate, today: NaiveDate) -> NaiveDate {
    first_day(date.clamp(SEARCH_START, today.max(SEARCH_START)))
}

pub(super) const SEARCH_START: NaiveDate = NaiveDate::from_ymd_opt(2015, 5, 15).unwrap();

fn picker_position(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    viewport: (f32, f32),
) -> (f32, f32) {
    let x = left + (width - CALENDAR_WIDTH) / 2.;
    let below = top + height + 4.;
    let above = top - CALENDAR_HEIGHT - 4.;
    let y = if below + CALENDAR_HEIGHT + 8. <= viewport.1
        || (above < 8. && viewport.1 - below >= top)
    {
        below
    } else {
        above
    };
    (
        x.clamp(8., (viewport.0 - CALENDAR_WIDTH - 8.).max(8.)),
        y.clamp(8., (viewport.1 - CALENDAR_HEIGHT - 8.).max(8.)),
    )
}

impl SearchFilters {
    fn dates_valid(&self, cx: &gpui::App) -> bool {
        self.dates
            .iter()
            .all(|row| parse_date(row.text.read(cx).text()).is_some())
    }

    /// People or channels may have come that the list does not name yet.
    pub(super) fn outdate(&self) {
        self.listed.replace(None);
    }

    fn chosen(&self) -> Chosen {
        Chosen {
            from: self.from.clone(),
            mentions: self.mentions.clone(),
            channels: self.channels.clone(),
            has: self.has.clone(),
            dates: self.dates.iter().map(|row| (row.kind, row.date)).collect(),
            authors: self.authors.clone(),
            pinned: self.pinned,
        }
    }

    /// `eP` of module 561965: whether anything differs from what the dialog opened with. Dates count in any order.
    fn changed(&self) -> bool {
        let sorted = |mut chosen: Chosen| {
            chosen.dates.sort_by_key(|(kind, date)| (*kind as u8, *date));
            chosen
        };
        sorted(self.chosen()) != sorted(self.opened_with.clone())
    }

    /// The editor of a field that takes text.
    fn text_of(&self, field: Field) -> Option<&Entity<Editor>> {
        match field {
            Field::From => Some(&self.from_text),
            Field::In => Some(&self.in_text),
            Field::Mentions => Some(&self.mentions_text),
            _ => None,
        }
    }

    /// How many filters are chosen: the number in Clear Filters (n).
    pub(crate) fn count(&self) -> usize {
        self.from.len()
            + self.channels.len()
            + self.has.len()
            + self.mentions.len()
            + self.dates.len()
            + self.authors.len()
            + usize::from(self.pinned.is_some())
    }
}

impl Root {
    /// Opens the dialog from the popout's More filters or the results panel's Filters.
    pub(super) fn open_search_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .search
            .as_ref()
            .map(|search| search.field.read(cx).text().to_owned())
            .unwrap_or_default();
        window.focus(&self.focus, cx);
        let (chosen, rest) = chosen_in(&text, &self.scan_search(&text));
        let field = |placeholder: String, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| {
                let mut editor = Editor::search(editor_style(), cx);
                editor.set_keeps_text(true);
                editor.set_placeholder(placeholder);
                editor
            });
            let events = cx.subscribe(&editor, |this, editor, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::Edited) {
                    let typed = editor.read(cx).text().to_owned();
                    if this.search_filters.as_ref().is_some_and(|filters| filters.in_text != editor) {
                        this.schedule_search_members(&typed, cx);
                    }
                    this.request_filter_pictures(cx);
                }
                cx.notify();
            });
            (editor, events)
        };
        let me = self
            .stores
            .current_user
            .as_ref()
            .map(|user| user.username.clone())
            .unwrap_or_else(|| dc_intl::t("cqpybK").to_owned());
        let channel = self
            .channel
            .and_then(|id| self.search_channel_name(id))
            .unwrap_or_else(|| "general".to_owned());
        let (from_text, a) = field(dc_intl::format("V4WMj/", &[("username", me.clone().into())]), cx);
        let (in_text, b) = field(dc_intl::format("K4l507", &[("channelName", channel.into())]), cx);
        let (mentions_text, c) = field(dc_intl::format("zka3aJ", &[("username", me.into())]), cx);
        self.search_filters = Some(SearchFilters {
            from: chosen.from.clone(),
            channels: chosen.channels.clone(),
            has: chosen.has.clone(),
            mentions: chosen.mentions.clone(),
            authors: chosen.authors.clone(),
            pinned: chosen.pinned,
            dates: Vec::new(),
            rest,
            listed: RefCell::new(None),
            open: None,
            from_text,
            in_text,
            mentions_text,
            scroll: ScrollHandle::new(),
            _events: vec![a, b, c],
            opened_with: chosen.clone(),
        });
        for (kind, date) in chosen.dates {
            self.push_date_filter(kind, date, cx);
        }
        self.request_filter_pictures(cx);
        if let Some(search) = self.search.as_mut() {
            search.focused = false;
        }
        cx.notify();
    }

    /// The pictures of the chosen people and conversations, and of the open list.
    fn request_filter_pictures(&mut self, cx: &mut Context<Self>) {
        let Some(filters) = self.search_filters.as_ref() else {
            return;
        };
        let people = filters.from.iter().chain(&filters.mentions);
        let mut found: Vec<What> = people.map(|id| What::User(*id)).collect();
        found.extend(filters.channels.iter().map(|id| What::Channel(*id)));
        if let Some(field) = filters.open.filter(|field| filters.text_of(*field).is_some()) {
            found.extend(self.filter_options(field, cx).iter().map(|option| option.what));
        }
        self.request_found_pictures(found.into_iter());
    }

    /// The query Apply Filters puts in the search field.
    fn filters_query(&self, chosen: &Chosen) -> String {
        filter_query(
            chosen,
            |id| self.search_person(id).map(dc_state::User::user_tag),
            |id| self.search_channel_name(id),
        )
    }

    fn apply_search_filters(&mut self, cx: &mut Context<Self>) {
        let applies = |filters: &SearchFilters| filters.changed() && filters.dates_valid(cx);
        if !self.search_filters.as_ref().is_some_and(applies) {
            return;
        }
        let Some(filters) = self.search_filters.take() else {
            return;
        };
        let query = format!("{} {}", self.filters_query(&filters.chosen()), filters.rest)
            .trim()
            .to_owned();
        if query.is_empty() {
            self.clear_search(cx);
        } else {
            if let Some(search) = &self.search {
                search.field.update(cx, |field, cx| {
                    field.set_text(&query);
                    cx.notify();
                });
            }
            self.run_search(query, cx);
        }
        cx.notify();
    }

    /// `validateFilter` of module 121806: whether the query keeps within the search box with this filter added.
    fn filter_fits(&self, filters: &SearchFilters, filter: Filter, answer: &str) -> bool {
        let length = |text: &str| text.encode_utf16().count();
        let (query, rest) = (self.filters_query(&filters.chosen()), &filters.rest);
        let spaces = usize::from(!query.is_empty()) + usize::from(!rest.is_empty());
        let added = length(filter.key()) + 2 + length(answer);
        length(&query) + length(rest) + spaces + added <= MAX_TEXT
    }

    fn pick_filter(&mut self, field: Field, index: usize, cx: &mut Context<Self>) {
        let Some(option) = self.filter_options(field, cx).into_iter().nth(index) else {
            return;
        };
        if let (Some(filter), Some(filters)) = (field.filter(), self.search_filters.as_ref())
            && !option.checked
            && !self.filter_fits(filters, filter, &option.label)
        {
            return;
        }
        let Some(filters) = self.search_filters.as_mut() else {
            return;
        };
        fn toggle<T: PartialEq>(list: &mut Vec<T>, value: T) {
            if let Some(position) = list.iter().position(|known| *known == value) {
                list.remove(position);
            } else {
                list.push(value);
            }
        }
        // The multiple selects stay open, the single ones close.
        filters.open = field.multiple().then_some(field);
        match (field, option.what) {
            (Field::From, What::User(id)) => toggle(&mut filters.from, id),
            (Field::Mentions, What::User(id)) => toggle(&mut filters.mentions, id),
            (Field::In, What::Channel(id)) => toggle(&mut filters.channels, id),
            (Field::Has, _) => toggle(&mut filters.has, option.sent),
            (Field::AuthorType, _) => toggle(&mut filters.authors, option.sent),
            (Field::Pinned, _) => filters.pinned = Some(option.sent == "true"),
            (Field::DateKind(at), _) => {
                if let (Some(filter), Some(kind)) = (filters.dates.get_mut(at), DateKind::ALL.get(index)) {
                    filter.kind = *kind;
                }
            }
            _ => {}
        }
        if let Some(editor) = filters.text_of(field).cloned() {
            editor.update(cx, |editor, _| editor.set_text(""));
            self.request_filter_pictures(cx);
        }
        cx.notify();
    }

    fn add_date_filter(&mut self, cx: &mut Context<Self>) {
        self.push_date_filter(DateKind::Before, Local::now().date_naive(), cx);
    }

    fn push_date_filter(&mut self, kind: DateKind, date: NaiveDate, cx: &mut Context<Self>) {
        let Some(filters) = self.search_filters.as_mut() else {
            return;
        };
        if filters.dates.len() >= MAX_DATES {
            return;
        }
        let text = cx.new(|cx| {
            let mut editor = Editor::search(editor_style(), cx);
            editor.set_keeps_text(true);
            editor.set_text(&date_text(date));
            editor
        });
        // Earlier rows can be removed. Resolve the editor still in the
        // dialog on every change instead of retaining its original index.
        let events = cx.subscribe(&text, |this, editor, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited)
                && let Some(filters) = this.search_filters.as_mut()
                && let Some((index, filter)) = filters
                    .dates
                    .iter_mut()
                    .enumerate()
                    .find(|(_, row)| row.text.entity_id() == editor.entity_id())
            {
                if let Some(date) = parse_date(editor.read(cx).text()) {
                    filter.date = date;
                }
                if filters.open == Some(Field::Calendar(index)) {
                    filters.open = None;
                }
                cx.notify();
            }
        });
        filters.dates.push(DateFilter {
            kind,
            date,
            month: first_day(date),
            text,
            _events: events,
        });
        cx.notify();
    }

    fn remove_date_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(filters) = self.search_filters.as_mut()
            && index < filters.dates.len()
        {
            filters.dates.remove(index);
            filters.open = None;
        }
        cx.notify();
    }

    fn toggle_filter_calendar(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(filters) = self.search_filters.as_mut()
            && let Some(row) = filters.dates.get_mut(index)
        {
            let field = Field::Calendar(index);
            filters.open = (filters.open != Some(field)).then_some(field);
            row.month = calendar_month(row.date, dc_state::local_time::local_now().date_naive());
            cx.notify();
        }
    }

    /// What the box would suggest for the text of a field, looked up once for each text.
    fn filter_found(&self, filters: &SearchFilters, field: Field, cx: &Context<Self>) -> Vec<Found> {
        let (Some(filter), Some(editor)) = (field.filter(), filters.text_of(field)) else {
            return Vec::new();
        };
        let text = editor.read(cx).text();
        if let Some((of, typed, found)) = &*filters.listed.borrow()
            && *of == field
            && typed == text
        {
            return found.clone();
        }
        let groups = self.search_suggestions(Mode::Filter(filter), text, &[]);
        let found: Vec<Found> = groups.into_iter().flat_map(|group| group.found).collect();
        filters.listed.replace(Some((field, text.to_owned(), found.clone())));
        found
    }

    fn person_option(&self, id: Id) -> Option<FilterOption> {
        let user = self.search_person(id)?;
        Some(FilterOption {
            label: self.guild_display_name(user),
            trailing: Some(user.username.clone()),
            ..FilterOption::of(What::User(id))
        })
    }

    fn channel_option(&self, id: Id) -> Option<FilterOption> {
        Some(FilterOption {
            label: self.search_channel_name(id)?,
            ..FilterOption::of(What::Channel(id))
        })
    }

    /// The rows of the open field's list.
    fn filter_options(&self, field: Field, cx: &Context<Self>) -> Vec<FilterOption> {
        let Some(filters) = self.search_filters.as_ref() else {
            return Vec::new();
        };
        // The people or channels found, and the chosen ones they lack before them.
        let listed = |chosen: &[Id]| {
            let found = self.filter_found(filters, field, cx);
            let id_of = |found: &Found| match found.what {
                What::User(id) | What::Channel(id) => Some(id),
                What::Word => None,
            };
            let mut ids: Vec<Id> = found.iter().filter_map(id_of).collect();
            for id in chosen {
                if !ids.contains(id) {
                    ids.insert(0, *id);
                }
            }
            ids.into_iter()
                .filter_map(|id| {
                    let option = match field {
                        Field::In => self.channel_option(id),
                        _ => self.person_option(id),
                    };
                    Some(FilterOption {
                        checked: chosen.contains(&id),
                        ..option?
                    })
                })
                .collect()
        };
        // The chosen words come first.
        let words = |chosen: &[String], list: &[tokens::Word], icon: fn(&str) -> &'static str| {
            let others = list
                .iter()
                .map(|word| word.0.to_owned())
                .filter(|word| !chosen.contains(word));
            let all = chosen.iter().cloned().chain(others);
            all.map(|sent| FilterOption {
                label: tokens::written_as(&sent, list),
                icon: Some(icon(&sent)),
                checked: chosen.contains(&sent),
                sent,
                ..FilterOption::of(What::Word)
            })
            .collect()
        };
        match field {
            Field::From => listed(&filters.from),
            Field::Mentions => listed(&filters.mentions),
            Field::In => listed(&filters.channels),
            Field::Has => words(&filters.has, &HAS, has_icon),
            Field::AuthorType => words(&filters.authors, &AUTHOR_TYPES, author_icon),
            Field::Pinned => [true, false]
                .into_iter()
                .map(|pinned| FilterOption {
                    label: pinned.to_string(),
                    sent: pinned.to_string(),
                    checked: filters.pinned == Some(pinned),
                    ..FilterOption::of(What::Word)
                })
                .collect(),
            Field::Calendar(_) => Vec::new(),
            Field::DateKind(at) => DateKind::ALL
                .iter()
                .map(|kind| FilterOption {
                    label: kind.label().to_owned(),
                    checked: filters.dates.get(at).is_some_and(|f| f.kind == *kind),
                    ..FilterOption::of(What::Word)
                })
                .collect(),
        }
    }

    /// The symbol or the picture before an option.
    fn option_mark(&self, option: &FilterOption, size: f32, tint: &'static str) -> Option<AnyElement> {
        match option.what {
            What::User(id) => Some(self.search_avatar(self.search_person(id)?, size)),
            What::Channel(id) => self.search_channel_mark(id, size, tint),
            What::Word => Some(icon(option.icon?, size, tint).into_any_element()),
        }
    }

    pub(super) fn search_filters_modal(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(filters) = self.search_filters.as_ref() else {
            return Vec::new();
        };
        let count = filters.count();
        let section = |first: bool, last: bool, body: AnyElement| {
            div()
                .flex_none()
                .pt(px(if first { 24. } else { 0. }))
                .pb(px(if last { 12. } else { 20. }))
                .child(body)
        };
        let title = |label: &'static str, hint: &'static str| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(20.))
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .child(label),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .h(px(18.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-subtle"))
                        .child(hint),
                )
        };
        let labelled = |label: &'static str, hint: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .child(title(label, hint))
                .child(div().mt(px(8.)).child(control))
                .into_any_element()
        };
        let words = |chosen: &[String], list: &[tokens::Word], icon: fn(&str) -> &'static str| {
            let tag = |sent: &String| FilterOption {
                label: tokens::written_as(sent, list),
                icon: Some(icon(sent)),
                ..FilterOption::of(What::Word)
            };
            chosen.iter().map(tag).collect::<Vec<_>>()
        };
        let people = |chosen: &[Id]| {
            let tag = |id: &Id| {
                self.person_option(*id).unwrap_or_else(|| FilterOption {
                    label: id.to_string(),
                    ..FilterOption::of(What::Word)
                })
            };
            chosen.iter().map(tag).collect::<Vec<_>>()
        };
        let from = self.filter_field(
            Field::From,
            people(&filters.from),
            Some(filters.from_text.clone()),
            "",
            cx,
        );
        let channel_tag = |id: &Id| {
            self.channel_option(*id).unwrap_or_else(|| FilterOption {
                label: id.to_string(),
                ..FilterOption::of(What::Word)
            })
        };
        let channels = self.filter_field(
            Field::In,
            filters.channels.iter().map(channel_tag).collect(),
            Some(filters.in_text.clone()),
            "",
            cx,
        );
        let has = self.filter_field(
            Field::Has,
            words(&filters.has, &HAS, has_icon),
            None,
            dc_intl::t("tROvHH"),
            cx,
        );
        let mentions = self.filter_field(
            Field::Mentions,
            people(&filters.mentions),
            Some(filters.mentions_text.clone()),
            "",
            cx,
        );
        let authors = self.filter_field(
            Field::AuthorType,
            words(&filters.authors, &AUTHOR_TYPES, author_icon),
            None,
            dc_intl::t("CAdOdf"),
            cx,
        );
        let pinned = self.filter_field(
            Field::Pinned,
            Vec::new(),
            None,
            filters
                .pinned
                .map_or(dc_intl::t("AQpFbX"), |pinned| if pinned { "true" } else { "false" }),
            cx,
        );
        let offers = |filter: Filter| self.search_offers(filter);
        let date_rows: Vec<AnyElement> = filters
            .dates
            .iter()
            .enumerate()
            .map(|(index, filter)| self.date_row(index, filter, cx))
            .collect();
        let dates = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(20.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::tr("Date")),
                    )
                    .child(
                        div()
                            .h(px(18.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-subtle"))
                            .child(dc_intl::tr("When the message was sent")),
                    ),
            )
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(date_rows)
                    .when(filters.dates.len() < MAX_DATES, |this| {
                        this.child(
                            div()
                                .id("search-filters-add-date")
                                .h(px(40.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(color("--border-subtle"))
                                .bg(color("--control-secondary-background-default"))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(4.))
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--control-secondary-text-default"))
                                .child(icon("search_plus", 20., "--control-secondary-text-default"))
                                .child(dc_intl::tr("Add date"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.add_date_filter(cx);
                                })),
                        )
                    }),
            )
            .into_any_element();
        let in_dms = self.search_place() == Some(Place::Dms);
        let content = div()
            .w(px(430.))
            .flex()
            .flex_col()
            .when(offers(Filter::From), |content| {
                let field = labelled(dc_intl::t("Qz6eOR"), dc_intl::t("2JyXnO"), from);
                content.child(section(true, false, field))
            })
            .when(offers(Filter::In), |content| {
                let hint = dc_intl::t(if in_dms { "b+abYv" } else { "x8cC0z" });
                let field = labelled(dc_intl::t("kLrM/s"), hint, channels);
                content.child(section(!offers(Filter::From), false, field))
            })
            .child(section(
                !offers(Filter::From) && !offers(Filter::In),
                false,
                labelled(dc_intl::t("892qg1"), dc_intl::t("Oa//IE"), has),
            ))
            .when(offers(Filter::Mentions), |content| {
                let field = labelled(dc_intl::t("HEBnRU"), dc_intl::t("PdfTqT"), mentions);
                content.child(section(false, false, field))
            })
            .child(section(false, false, dates))
            .child(section(
                false,
                false,
                labelled(
                    dc_intl::tr("Author Type"),
                    dc_intl::tr("Sent by any of the selected types of author"),
                    authors,
                ),
            ))
            .child(section(
                false,
                true,
                labelled(
                    dc_intl::tr("Pinned"),
                    dc_intl::tr("If the message is pinned or not"),
                    pinned,
                ),
            ));
        let scroll = filters.scroll.clone();
        // Module 430993 with a scrolling body: `bodySpacerTopBorder` and `bodyScrollingSpacerBottom` draw 1px
        // `--border-subtle` lines above and below the 444px scroller (frame modals/search-filters: rows 129 and 574).
        let body = div()
            .relative()
            .ml(px(-24.))
            .w(px(478.))
            .h(px(446.))
            .border_t_1()
            .border_b_1()
            .border_color(color("--border-subtle"))
            .child(
                div()
                    .id("search-filters-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .child(div().w(px(454.)).pl(px(24.)).child(content)),
            )
            .child(super::settings::auto_scrollbar(scroll))
            .into_any_element();
        let clear_label = if count == 0 {
            dc_intl::tr("Clear Filters").to_owned()
        } else {
            format!("{} ({count})", dc_intl::tr("Clear Filters"))
        };
        let clear = div()
            .id("search-filters-clear")
            .flex()
            .items_center()
            .h(px(20.))
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--text-brand"))
            .when(count == 0, |this| this.opacity(0.5))
            .when(count > 0, |this| this.cursor_pointer())
            .child(div().min_w_0().truncate().child(clear_label))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(filters) = this.search_filters.as_mut() {
                    filters.from.clear();
                    filters.channels.clear();
                    filters.has.clear();
                    filters.mentions.clear();
                    filters.authors.clear();
                    filters.pinned = None;
                    filters.dates.clear();
                    filters.open = None;
                }
                cx.notify();
            }))
            .into_any_element();
        let changed = filters.changed() && filters.dates_valid(cx);
        let dropdown = self.filters_dropdown(cx);
        let modal = super::modal::render_with_input(
            super::modal::Spec {
                id: "search-filters",
                title: dc_intl::tr("Filters").into(),
                subtitle: None,
                body: Some(body),
                buttons: vec![
                    super::modal::button(
                        "search-filters-cancel",
                        dc_intl::tr("Cancel"),
                        super::modal::Tone::Secondary,
                        |this, _, _| this.search_filters = None,
                    ),
                    super::modal::button(
                        "search-filters-apply",
                        dc_intl::tr("Apply Filters"),
                        if changed {
                            super::modal::Tone::Primary
                        } else {
                            super::modal::Tone::PrimaryDisabled
                        },
                        |this, _, cx| this.apply_search_filters(cx),
                    ),
                ],
                close: Box::new(|this, _, _| this.search_filters = None),
            },
            clear,
            cx,
        );
        std::iter::once(modal).chain(dropdown).collect()
    }

    /// One select: the field with its tags or placeholder and chevron, a click opens its list.
    fn filter_field(
        &self,
        field: Field,
        tags: Vec<FilterOption>,
        text: Option<Entity<Editor>>,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self
            .search_filters
            .as_ref()
            .is_some_and(|filters| filters.open == Some(field));
        let id = SharedString::from(format!("search-filters-field-{field:?}"));
        let editor = text.clone();
        let tag_views: Vec<AnyElement> = tags
            .iter()
            .enumerate()
            .map(|(index, tag)| {
                div()
                    .id(SharedString::from(format!("{id}-tag-{index}")))
                    .flex_none()
                    .h(px(30.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .bg(color("--control-secondary-background-default"))
                    .pl(px(8.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--control-secondary-text-default"))
                    .children(self.option_mark(tag, 16., "--control-secondary-text-default"))
                    .child(div().min_w_0().truncate().child(tag.label.clone()))
                    .child(
                        div()
                            .flex_none()
                            .id(SharedString::from(format!("{id}-tag-{index}-remove")))
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(icon("close", 12., "--control-secondary-text-default"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_filter_tag(field, index, cx);
                                cx.stop_propagation();
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = tag_views.is_empty();
        div()
            .id(id)
            .relative()
            .child(self.anchor_probe(probe_key(field)))
            .min_h(px(40.))
            .rounded(px(8.))
            .border_1()
            .border_color(if open {
                color("--input-border-active")
            } else {
                color("--input-border-default")
            })
            .rule(crate::ui::motion::Rule::TextField)
            .bg(color("--input-background-default"))
            .flex()
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .when(!empty, |this| this.p(px(3.)))
                    .when(empty, |this| this.pl(px(12.)).pr(px(8.)))
                    .children(tag_views)
                    .child(match editor {
                        Some(editor) => div()
                            .flex_1()
                            .min_w(px(60.))
                            .when(!empty, |this| this.px(px(8.)))
                            .child(editor)
                            .into_any_element(),
                        None => div()
                            .flex_1()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(
                                if matches!(field, Field::Pinned)
                                    && placeholder.len() <= 5
                                    && placeholder != "ex. True"
                                {
                                    color("--text-strong")
                                } else {
                                    color("--channel-text-area-placeholder")
                                },
                            )
                            .when(!empty, |this| this.h(px(0.)).overflow_hidden())
                            .child(if empty { placeholder } else { "" })
                            .into_any_element(),
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(36.))
                    .h(px(38.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .path("icons/select_chevron.svg")
                            .size(px(20.))
                            .text_color(color("--text-strong"))
                            .when(open, |this| {
                                this.with_transformation(gpui::Transformation::rotate(
                                    gpui::radians(std::f32::consts::PI),
                                ))
                            }),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(filters) = this.search_filters.as_mut() {
                    filters.open = if filters.open == Some(field) {
                        None
                    } else {
                        Some(field)
                    };
                    if let Some(typed) = filters.text_of(field) {
                        window.focus(&gpui::Focusable::focus_handle(typed.read(cx), cx), cx);
                    }
                }
                this.request_filter_pictures(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn remove_filter_tag(&mut self, field: Field, index: usize, cx: &mut Context<Self>) {
        if let Some(filters) = self.search_filters.as_mut() {
            match field {
                Field::From if index < filters.from.len() => {
                    filters.from.remove(index);
                }
                Field::Mentions if index < filters.mentions.len() => {
                    filters.mentions.remove(index);
                }
                Field::In if index < filters.channels.len() => {
                    filters.channels.remove(index);
                }
                Field::Has if index < filters.has.len() => {
                    filters.has.remove(index);
                }
                Field::AuthorType if index < filters.authors.len() => {
                    filters.authors.remove(index);
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// `dateFilter_R726Px`: the type select 120 wide, the date field 254, and the trash button.
    fn date_row(&self, index: usize, filter: &DateFilter, cx: &mut Context<Self>) -> AnyElement {
        let kind_open = self
            .search_filters
            .as_ref()
            .is_some_and(|filters| filters.open == Some(Field::DateKind(index)));
        let field = Field::Calendar(index);
        let calendar_open = self
            .search_filters
            .as_ref()
            .is_some_and(|filters| filters.open == Some(field));
        let valid = parse_date(filter.text.read(cx).text()).is_some();
        div()
            .flex()
            .gap(px(8.))
            .child(
                div()
                    .id(SharedString::from(format!(
                        "search-filters-date-kind-{index}"
                    )))
                    .relative()
                    .child(self.anchor_probe(probe_key(Field::DateKind(index))))
                    .flex_none()
                    .w(px(120.))
                    .h(px(40.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if kind_open {
                        color("--input-border-active")
                    } else {
                        color("--input-border-default")
                    })
                    .rule(crate::ui::motion::Rule::TextField)
                    .bg(color("--input-background-default"))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .flex_1()
                            .pl(px(12.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-strong"))
                            .child(filter.kind.label()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(36.))
                            .pr(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("settings_select_chevron", 20., "--text-strong")),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(filters) = this.search_filters.as_mut() {
                            let field = Field::DateKind(index);
                            filters.open = (filters.open != Some(field)).then_some(field);
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id(("search-filter-date", index))
                    .relative()
                    .child(self.anchor_probe(probe_key(field)))
                    .flex_none()
                    .w(px(254.))
                    .h(px(40.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color(if !valid {
                        "--text-feedback-critical"
                    } else if calendar_open {
                        "--input-border-active"
                    } else {
                        "--input-border-default"
                    }))
                    .bg(color("--input-background-default"))
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_filter_calendar(index, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .cursor_text()
                            .child(filter.text.clone()),
                    )
                    .child(
                        div()
                            .id(("search-filter-calendar", index))
                            .focusable()
                            .tab_index(0)
                            .flex_none()
                            .w(px(42.))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_filter_calendar(index, cx);
                            }))
                            .child(icon(
                                "search_date_calendar",
                                18.,
                                if calendar_open {
                                    "--text-brand"
                                } else {
                                    "--text-strong"
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "search-filters-date-remove-{index}"
                    )))
                    .flex_none()
                    .size(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(icon("search_trash", 24., "--text-muted"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_date_filter(index, cx);
                    })),
            )
            .into_any_element()
    }

    /// The open field's list under (or, when it would leave the dialog, over) the field.
    fn filters_dropdown(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let field = self.search_filters.as_ref()?.open?;
        let anchor = self.tip_anchors.borrow().get(&probe_key(field)).copied()?;
        let close = cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
            let on_field = event.button == gpui::MouseButton::Left
                && this
                    .tip_anchors
                    .borrow()
                    .get(&probe_key(field))
                    .is_some_and(|bounds| bounds.dilate(px(1.)).contains(&event.position));
            if !on_field
                && this.press_outside(super::keyboard::Layer::SearchFilters, cx)
                && event.button != gpui::MouseButton::Right
            {
                cx.stop_propagation();
            }
        });
        if let Field::Calendar(index) = field {
            let row = self.search_filters.as_ref()?.dates.get(index)?;
            let (x, y) = picker_position(
                f32::from(anchor.left()),
                f32::from(anchor.top()),
                f32::from(anchor.size.width),
                f32::from(anchor.size.height),
                self.viewport,
            );
            let calendar = super::guild_events::pickers::calendar(
                row.month,
                row.date,
                SEARCH_START,
                dc_state::local_time::local_now().date_naive(),
                move |this, day, _, cx| {
                    if let Some(filters) = this.search_filters.as_mut()
                        && filters.open == Some(field)
                        && let Some(row) = filters.dates.get_mut(index)
                    {
                        row.date = day;
                        row.text.update(cx, |editor, cx| {
                            editor.set_text(&date_text(day));
                            cx.notify();
                        });
                        filters.open = None;
                    }
                },
                move |this, step, _, _| {
                    if let Some(filters) = this.search_filters.as_mut()
                        && filters.open == Some(field)
                        && let Some(row) = filters.dates.get_mut(index)
                    {
                        let month = if step < 0 {
                            row.month.checked_sub_months(Months::new(1))
                        } else {
                            row.month.checked_add_months(Months::new(1))
                        };
                        if let Some(month) = month {
                            row.month = calendar_month(month, dc_state::local_time::local_now().date_naive());
                        }
                    }
                },
                cx,
            );
            return Some(
                deferred(
                    div()
                        .id("search-filter-calendar-popover")
                        .occlude()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(CALENDAR_WIDTH))
                        .h(px(CALENDAR_HEIGHT))
                        .on_mouse_down_out(close)
                        .child(calendar),
                )
                .with_priority(3)
                .into_any_element(),
            );
        }
        let options = self.filter_options(field, cx);
        let anchor = anchor.dilate(px(1.));
        let rows_height = if options.is_empty() {
            56.
        } else {
            options.len() as f32 * 40.
        };
        let height = (rows_height + 8.).min(208.) + 2.;
        let window_height = self.viewport.1;
        // The dialog's own bottom edge: the list may not cross into its footer.
        let below = f32::from(anchor.bottom()) + 4. + height <= window_height - 56. - 64.;
        let top = if below {
            anchor.bottom() + px(4.)
        } else {
            anchor.top() - px(4.) - px(height)
        };
        let rows: Vec<AnyElement> = options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                div()
                    .id(SharedString::from(format!("search-filters-option-{index}")))
                    .flex_none()
                    .h(px(40.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--background-mod-normal")))
                    .flex()
                    .items_center()
                    .pl(px(8.))
                    .pr(px(4.))
                    .gap(px(4.))
                    .when_some(self.option_mark(option, 20., "--text-subtle"), |this, mark| {
                        this.child(
                            div()
                                .w(px(28.))
                                .ml(px(-4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(mark),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .pl(px(0.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-strong"))
                            .child(option.label.clone()),
                    )
                    .when_some(option.trailing.clone(), |this, trailing| {
                        this.child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-subtle"))
                                .child(trailing),
                        )
                    })
                    .when(field.multiple(), |this| {
                        this.child(
                            div()
                                .p(px(4.))
                                .child(super::server_games::checkbox(option.checked)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_filter(field, index, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        Some(
            deferred(
                div()
                    .parity_with_border("search-filters-dropdown", 1.)
                    .id("search-filters-dropdown")
                    .occlude()
                    .absolute()
                    .left(anchor.left())
                    .top(top)
                    .w(anchor.size.width)
                    .h(px(height))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-higher"))
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.16),
                        offset: gpui::point(px(0.), px(2.)),
                        blur_radius: px(8.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_mouse_down_out(close)
                    .child(if rows.is_empty() {
                        div()
                            .size_full()
                            .p(px(4.))
                            .child(
                                div()
                                    .h(px(56.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(500.))
                                    .italic()
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::tr("No items to show")),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .id("search-filters-list")
                            .size_full()
                            .p(px(4.))
                            .pr(px(16.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(rows)
                            .into_any_element()
                    }),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

struct FilterOption {
    what: What,
    label: String,
    trailing: Option<String>,
    icon: Option<&'static str>,
    checked: bool,
    /// A word as it is sent.
    sent: String,
}

impl FilterOption {
    fn of(what: What) -> Self {
        Self {
            what,
            label: String::new(),
            trailing: None,
            icon: None,
            checked: false,
            sent: String::new(),
        }
    }
}

/// Icons of the `has:` rows: the six captured ones, and the three beyond the list's first screen from the nearest
/// assets (the list was not scrolled in the capture).
pub(super) fn has_icon(has: &str) -> &'static str {
    match has {
        "image" => "search_has_image",
        "video" => "search_has_video",
        "link" => "search_has_link",
        "file" => "search_has_file",
        "embed" => "search_has_embed",
        "sound" => "search_has_sound",
        "poll" => "cp_poll",
        "sticker" => "sticker",
        _ => "forwarded_icon",
    }
}

pub(super) fn author_icon(author: &str) -> &'static str {
    match author {
        "bot" => "oauth_entry_robot",
        "webhook" => "integrations_webhook",
        _ => "search_from",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn search_calendar_stays_on_screen_and_uses_whole_months() {
        let today = day(2026, 12, 15);
        assert_eq!(calendar_month(day(2010, 1, 1), today), day(2015, 5, 1));
        assert_eq!(calendar_month(day(2030, 1, 1), today), day(2026, 12, 1));
        assert_eq!(calendar_month(day(2024, 2, 29), today), day(2024, 2, 1));
        let (x, y) = picker_position(110., 140., 254., 40., (1000., 800.));
        assert_eq!(x, 76.);
        assert_eq!(y, 184.);
        let (x, y) = picker_position(780., 610., 254., 40., (1000., 800.));
        assert!(x + CALENDAR_WIDTH < 1000. && y + CALENDAR_HEIGHT < 610.);
        assert_eq!(
            picker_position(-55., 20., 250., 40., (300., 300.)),
            (8., 8.)
        );
    }

    struct Known;
    impl tokens::Names for Known {
        fn user(&self, value: &str) -> Option<Id> {
            ["ghost", "lorean"].iter().position(|name| *name == value).map(|at| at as Id)
        }
        fn channels(&self, name: &str) -> Vec<Id> {
            if name == "my thread" { vec![7, 8] } else { Vec::new() }
        }
    }

    fn query(chosen: &Chosen) -> String {
        let person = |id: Id| (id == 1).then(|| "lorean".to_owned());
        filter_query(chosen, person, |_| Some("my thread".to_owned()))
    }

    #[test]
    fn the_filters_of_the_box_are_read_and_written_in_the_official_order() {
        let text = "two pinned:true has:-forward words during: 2026-01-02 in:\"my thread\" from: lorean \
                    from:lorean authorType:bot after:2026-11-09 before:2026-03-04 pinned:false";
        let (chosen, rest) = chosen_in(text, &tokens::scan(text, &Known));
        assert_eq!(rest, "two words");
        assert_eq!(
            chosen,
            Chosen {
                from: vec![1],
                channels: vec![7, 8],
                has: vec!["-snapshot".to_owned()],
                dates: vec![
                    (DateKind::During, day(2026, 1, 2)),
                    (DateKind::After, day(2026, 11, 9)),
                    (DateKind::Before, day(2026, 3, 4)),
                ],
                authors: vec!["bot".to_owned()],
                pinned: Some(true),
                ..Chosen::default()
            }
        );
        let chosen = Chosen {
            channels: vec![7],
            mentions: vec![1, 9],
            ..chosen
        };
        assert_eq!(
            query(&chosen),
            "from: lorean mentions: lorean in: \"my thread\" has: -forward during: 2026-01-02 \
             after: 2026-11-09 before: 2026-03-04 authorType: bot pinned: true"
        );
        // What is written is read back the same.
        let text = query(&chosen);
        let (read, rest) = chosen_in(&text, &tokens::scan(&text, &Known));
        assert_eq!((read.dates, read.has, rest.as_str()), (chosen.dates, chosen.has, ""));
        assert_eq!(query(&Chosen::default()), "");
    }

    #[test]
    fn the_snowflake_clock_starts_at_the_discord_epoch() {
        assert_eq!(snowflake(1_420_070_400_000), 0);
        assert_eq!(snowflake(1_420_070_400_001), 1 << 22);
        assert_eq!(snowflake(0), 0);
    }

    #[test]
    fn typed_dates_read_in_the_pickers_format_and_iso() {
        assert_eq!(parse_date("Nov 9, 2026"), Some(day(2026, 11, 9)));
        assert_eq!(parse_date(" 2026-11-09 "), Some(day(2026, 11, 9)));
        assert_eq!(parse_date("2026-13-09"), None);
        assert_eq!(parse_date("tomorrow"), None);
        assert_eq!(date_text(day(2026, 11, 9)), "Nov 9, 2026");
        // The field is read back to the same day.
        assert_eq!(
            parse_date(&date_text(day(2026, 1, 31))),
            Some(day(2026, 1, 31))
        );
    }

    #[test]
    fn a_word_that_is_sent_is_shown_as_it_is_written() {
        assert_eq!(tokens::written_as("snapshot", &HAS), "forward");
        assert_eq!(tokens::written_as("-image", &HAS), "-image");
        assert_eq!(has_icon("image"), "search_has_image");
        assert_eq!(has_icon("snapshot"), "forwarded_icon");
    }
}
