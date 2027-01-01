//! The list under the search box (`eJ` of module 804227): the filters and earlier searches under an empty one,
//! people, channels and words that complete the text at the caret, and a calendar for the filters that take a day.
//!
//! The list is made again when the text, the caret or the place changes, or when members arrive, never for a frame.
use super::suggest::{Found, Group, Mode, Place, What, mode_at};
use super::tokens::{self, Filter, Token};
use super::*;
use crate::ui::guild_events::pickers;
use crate::ui::search_filters::{SEARCH_START, author_icon, calendar_month, has_icon};
use chrono::{Months, NaiveDate};
use dc_state::PrivateChannel;
use std::ops::Range;
use std::time::{Duration, Instant};

/// `requestMembers` of module 695184: once a minute for a text, 200 ms after it was typed.
const MEMBERS_DELAY: Duration = Duration::from_millis(200);
const MEMBERS_TTL: Duration = Duration::from_secs(60);
const MEMBERS_LIMIT: u64 = 10;

/// A row that can be chosen, in the order the arrow keys go over them.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    /// "Find in {channel}": a search of all direct messages kept to the open one.
    FindHere,
    Filter(Filter),
    /// Not in the pinned client: a filter of BetterSearch (`plugin_hooks/better_search.rs`).
    Plugin(&'static str),
    MoreFilters,
    Past(usize),
    /// "Search for {text}".
    SearchText,
    Found(usize, usize),
}

/// What a list was made for.
struct Key {
    text: String,
    caret: Option<usize>,
    place: Option<Place>,
    channel: Option<Id>,
    streamer: bool,
    language: u64,
}

#[derive(Default)]
pub(super) struct Suggestions {
    /// None: the list is out of date.
    key: Option<Key>,
    mode: Mode,
    /// The text the suggestions are for, and what a chosen one takes the place of.
    query: String,
    at: Range<usize>,
    /// The tokens of the text in the box.
    typed: Vec<Token>,
    groups: Vec<Group>,
    past: Vec<(String, Vec<Token>)>,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// The month the calendar shows.
    month: Option<NaiveDate>,
}

impl Suggestions {
    pub(super) fn outdate(&mut self) {
        self.key = None;
    }

    /// The text a row stands for, by which the chosen one is found again in a new list.
    fn text_of(&self, row: Row) -> Option<&str> {
        match row {
            Row::Found(group, at) => Some(&self.groups[group].found[at].text),
            Row::Past(at) => Some(&self.past[at].0),
            _ => None,
        }
    }

    /// The effect over `itemsData` of module 804227: inside a filter the first row is chosen as the text changes;
    /// elsewhere none is, and a chosen one stays chosen while it is listed.
    fn choose_after(&self, before: &Suggestions) -> Option<usize> {
        let kind = |mode: Mode| match mode {
            Mode::Empty => 0,
            Mode::Filter(_) => 1,
            Mode::All => 2,
        };
        let filter = matches!(self.mode, Mode::Filter(_));
        let first = (!self.rows.is_empty()).then_some(0);
        if kind(self.mode) != kind(before.mode) {
            return first.filter(|_| filter);
        }
        if filter && (self.query != before.query || before.rows.is_empty()) {
            return first;
        }
        let selected = before.selected?;
        let text = before.text_of(*before.rows.get(selected)?);
        let same = text.and_then(|text| {
            self.rows
                .iter()
                .position(|row| self.text_of(*row) == Some(text))
        });
        if same.is_none() && text.is_some() && self.mode == Mode::Empty {
            return None;
        }
        same.or(Some(selected.min(self.rows.len().checked_sub(1)?)))
    }

    /// The next row up or down, round the ends (`y` of module 804227).
    fn step(&self, down: bool) -> Option<usize> {
        let count = self.rows.len();
        match (self.selected, down) {
            _ if count == 0 => None,
            (None, true) => Some(0),
            (Some(at), true) => Some((at + 1) % count),
            (None | Some(0), false) => Some(count - 1),
            (Some(at), false) => Some(at - 1),
        }
    }
}

/// `J` of module 804227: what is written for `text` at `at` in `box_text`, with a space after it and one before it.
fn inserted(box_text: &str, at: usize, text: &str) -> String {
    let before = at > 0 && !box_text[..at].ends_with(' ') && !text.starts_with(' ');
    let after = !text.ends_with(' ');
    format!(
        "{}{text}{}",
        if before { " " } else { "" },
        if after { " " } else { "" }
    )
}

/// `eb` of module 804227: the text a suggestion writes, after its filter where that is not written yet.
fn answer_text(mode: Mode, filter: Filter, found: &Found) -> String {
    let text = match found.what {
        What::Channel(_) => tokens::quote(&found.text),
        _ => found.text.clone(),
    };
    match mode {
        Mode::All => format!("{}: {text}", filter.key()),
        _ => text,
    }
}

/// The symbol, the title and the hint of a filter in the list (`d` and `sh`).
fn filter_row(filter: Filter) -> (&'static str, &'static str, &'static str) {
    match filter {
        Filter::From => ("search_from", "ktr6z5", "E466pL"),
        Filter::In => ("search_in", "VMjDvS", "GpM+/7"),
        Filter::Has => ("search_has", "IhIpc7", "bhSYbc"),
        _ => ("search_mentions", "fpKv9Y", "BYvFWl"),
    }
}

/// `eA` of module 804227.
fn group_title(filter: Filter) -> &'static str {
    match filter {
        Filter::From => dc_intl::t("catERA"),
        Filter::In => dc_intl::t("vHyCgl"),
        Filter::Mentions => dc_intl::t("l3K4B/"),
        Filter::Has => dc_intl::t("IC7gHM"),
        _ => "",
    }
}

fn text(content: impl Into<SharedString>, weight: f32, tint: &'static str) -> gpui::Div {
    div()
        .min_w(px(0.))
        .truncate()
        .font_weight(FontWeight(weight))
        .text_color(color(tint))
        .child(crate::emoji_font::name(content))
}

fn nothing() -> AnyElement {
    div().into_any_element()
}

/// The mark, the label and the line under it of a row.
type RowParts = (AnyElement, AnyElement, Option<AnyElement>);

impl Root {
    fn search_rows(&self, list: &Suggestions) -> Vec<Row> {
        let mut filters: Vec<Row> = [Filter::From, Filter::In, Filter::Has, Filter::Mentions]
            .into_iter()
            .filter(|filter| self.search_offers(*filter))
            .map(Row::Filter)
            .collect();
        let plugin = crate::ui::plugin_hooks::better_search_keys();
        filters.extend(plugin.into_iter().map(Row::Plugin));
        filters.push(Row::MoreFilters);
        let found = list
            .groups
            .iter()
            .enumerate()
            .flat_map(|(at, group)| (0..group.found.len()).map(move |row| Row::Found(at, row)));
        let mut rows = Vec::new();
        match list.mode {
            Mode::Empty => {
                if self.search_place() == Some(Place::Dms) {
                    rows.push(Row::FindHere);
                }
                rows.extend(filters);
                rows.extend((0..list.past.len()).map(Row::Past));
            }
            Mode::Filter(_) => rows.extend(found),
            Mode::All => {
                let typed = list.key.as_ref();
                if typed.is_some_and(|key| !key.text.trim().is_empty()) {
                    rows.push(Row::SearchText);
                }
                if list.groups.is_empty() {
                    rows.extend(filters);
                } else {
                    rows.push(Row::MoreFilters);
                    rows.extend(found);
                }
            }
        }
        rows
    }

    /// Brings the open list up to date with the box.
    pub(super) fn sync_search_popout(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.as_ref().filter(|search| search.focused) else {
            return;
        };
        let (place, channel) = (self.search_place(), self.channel);
        let (streamer, language) = (self.streamer_hides_personal(), dc_intl::generation());
        let editor = search.field.read(cx);
        let caret = editor.collapsed_caret();
        if search.suggestions.key.as_ref().is_some_and(|key| {
            key.caret == caret
                && key.place == place
                && key.channel == channel
                && key.streamer == streamer
                && key.language == language
                && key.text == editor.text()
        }) {
            return;
        }
        let text = editor.text().to_owned();
        let typed = self.scan_search(&text);
        let (mode, query, at) = mode_at(&typed, caret);
        let query = query.map_or(String::new(), |query| text[query].to_owned());
        let mut list = Suggestions {
            groups: self.search_suggestions(mode, &query, &typed),
            past: if mode == Mode::Empty {
                self.past_searches()
            } else {
                Vec::new()
            },
            key: Some(Key {
                text,
                caret,
                place,
                channel,
                streamer,
                language,
            }),
            mode,
            query,
            at,
            typed,
            ..Suggestions::default()
        };
        list.rows = self.search_rows(&list);
        self.request_search_pictures(&list);
        let Some(search) = self.search.as_mut() else {
            return;
        };
        list.selected = list.choose_after(&search.suggestions);
        if list.mode == search.suggestions.mode {
            list.month = search.suggestions.month;
        }
        search.suggestions = list;
        let list = &search.suggestions;
        let people = matches!(
            list.mode,
            Mode::All | Mode::Filter(Filter::From | Filter::Mentions)
        );
        let query = if people { list.query.clone() } else { String::new() };
        self.schedule_search_members(&query, cx);
    }

    /// The pictures of the people and conversations of a list.
    pub(in crate::ui) fn request_found_pictures(&mut self, found: impl Iterator<Item = What>) {
        let mut sources = Vec::new();
        for what in found {
            match what {
                What::User(id) => {
                    let user = self.search_person(id);
                    sources.extend(user.map(|user| self.guild_avatar_source(user)));
                }
                What::Channel(id) => {
                    let dm = self.stores.private_channels.iter().find(|dm| dm.id == id);
                    sources.extend(dm.and_then(|dm| self.dm_picture(dm)));
                }
                What::Word => {}
            }
        }
        for (key, url) in sources {
            self.request_image(key, url);
        }
    }

    fn request_search_pictures(&mut self, list: &Suggestions) {
        let found = list.groups.iter().flat_map(|group| &group.found);
        let tokens = list.past.iter().map(|(_, tokens)| tokens);
        let answers = tokens.chain([&list.typed]).flatten().filter_map(|token| {
            let tokens::Kind::Answer(_, answer) = &token.kind else {
                return None;
            };
            match answer {
                tokens::Answer::User(id) => Some(What::User(*id)),
                tokens::Answer::Channels(ids) => Some(What::Channel(*ids.first()?)),
                _ => None,
            }
        });
        let here = self.current_dm().map(|dm| What::Channel(dm.id));
        self.request_found_pictures(found.map(|found| found.what).chain(answers).chain(here));
    }

    /// The picture of a conversation: the other person's, or the group's.
    fn dm_picture(&self, dm: &PrivateChannel) -> Option<(String, String)> {
        if dm.kind == 1 {
            return self.stores.dm_recipient(dm).map(avatar_source);
        }
        Some(crate::ui::unread_dms::group_icon(dm))
    }

    /// Asks the server for the members a text could mean. The list is made again as they arrive.
    pub(in crate::ui) fn schedule_search_members(&mut self, query: &str, cx: &mut Context<Self>) {
        let place = self.search_place();
        let hidden = self.streamer_hides_personal();
        let Some(search) = self.search.as_mut() else {
            return;
        };
        search.members_task = None;
        let Some(Place::Guild(guild)) = place.filter(|_| !hidden) else {
            return;
        };
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let key = (Some(guild), query.to_lowercase());
        let asked = self.switcher_member_searches.get(&key);
        if asked.is_some_and(|asked| asked.elapsed() < MEMBERS_TTL) {
            return;
        }
        search.members_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MEMBERS_DELAY).await;
            let _ = this.update(cx, |this, _| {
                this.switcher_member_searches.insert(key, Instant::now());
                let _ = this.requests.send(Request::GuildMembers {
                    guilds: vec![guild],
                    query,
                    limit: MEMBERS_LIMIT,
                    user_ids: Vec::new(),
                });
            });
        }));
    }

    /// Members arrived: the open list may name more people.
    pub(in crate::ui) fn refresh_search_suggestions(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.suggestions.outdate();
        }
        if let Some(filters) = &self.search_filters {
            filters.outdate();
        }
    }

    /// Up, Down and Enter in the box while its list is open (`X` of module 804227). Tab takes nothing.
    pub(in crate::ui) fn search_popout_key(
        &mut self,
        keys: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(keys.key.as_str(), "up" | "down" | "enter")
            || keys.modifiers.modified()
            || !self.search_field_focused(window, cx)
        {
            return false;
        }
        self.sync_search_popout(cx);
        let Some(search) = self.search.as_mut().filter(|search| search.focused) else {
            return false;
        };
        let list = &mut search.suggestions;
        if keys.key == "enter" {
            let Some(row) = list.selected.and_then(|at| list.rows.get(at)).copied() else {
                return false;
            };
            self.choose_search_row(row, window, cx);
            return true;
        }
        list.selected = list.step(keys.key == "down");
        cx.notify();
        true
    }

    fn choose_search_row(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let here = || {
            let name = self.current_dm().and_then(|dm| self.dm_search_name(dm))?;
            Some(format!("{}: {}", Filter::In.key(), tokens::quote(&name)))
        };
        let here = (row == Row::FindHere).then(here).flatten();
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let list = &mut search.suggestions;
        list.selected = None;
        let at = list.at.clone();
        let (written, search_now) = match row {
            Row::FindHere => match here {
                Some(here) => (here, true),
                None => return,
            },
            Row::Filter(filter) => (format!("{}: ", filter.key()), false),
            Row::Plugin(key) => (format!("{key}: "), false),
            Row::MoreFilters => return self.open_search_filters(window, cx),
            Row::Past(index) => (list.past[index].0.clone(), true),
            Row::SearchText => {
                let query = search.field.read(cx).text().to_owned();
                return self.run_search(query, cx);
            }
            Row::Found(group, index) => {
                let group = &list.groups[group];
                let text = answer_text(list.mode, group.filter, &group.found[index]);
                (text, matches!(list.mode, Mode::Filter(_)))
            }
        };
        self.write_in_search(at, &written, search_now, window, cx);
    }

    /// `J` of module 804227.
    fn write_in_search(
        &mut self,
        at: Range<usize>,
        written: &str,
        search_now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = self.search.as_mut() else {
            return;
        };
        let field = search.field.clone();
        // The change is told of after the search has closed the list, which must not open it again.
        search.written = search_now;
        let written = inserted(field.read(cx).text(), at.start, written);
        field.update(cx, |field, cx| field.replace_range(at, &written, cx));
        self.refresh_search_tokens(&field, cx);
        self.focus_search(window, cx);
        if search_now {
            let query = field.read(cx).text().to_owned();
            self.run_search(query, cx);
        }
    }

    /// The symbol of a channel or the picture of a conversation (module 315059).
    pub(in crate::ui) fn search_channel_mark(
        &self,
        id: Id,
        size: f32,
        tint: &'static str,
    ) -> Option<AnyElement> {
        if let Some(guild) = self.current_guild() {
            let channel = guild.channels.iter().find(|channel| channel.id == id);
            let glyph = channel.map_or("search_thread", |channel| {
                crate::ui::server_onboarding::channel_glyph(guild, channel, None)
            });
            return Some(icon(glyph, size, tint).into_any_element());
        }
        let dm = self.stores.private_channels.iter().find(|dm| dm.id == id)?;
        Some(self.search_picture(self.dm_picture(dm), size))
    }

    /// A round picture, or the space it takes while it loads.
    fn search_picture(&self, source: Option<(String, String)>, size: f32) -> AnyElement {
        let picture = source.and_then(|(key, url)| {
            let picture = self.images.get(&key).cloned();
            if picture.is_none() {
                self.images.want(key, url);
            }
            picture
        });
        div()
            .debug_selector(|| "search-picture".into())
            .flex_none()
            .size(px(size))
            .children(picture.map(|picture| img(picture).size(px(size)).rounded_full()))
            .into_any_element()
    }

    pub(in crate::ui) fn search_avatar(&self, user: &dc_state::User, size: f32) -> AnyElement {
        self.search_picture(Some(self.guild_avatar_source(user)), size)
    }

    fn search_row_parts(&self, list: &Suggestions, row: Row) -> RowParts {
        let symbol = |name: &'static str| {
            div()
                .flex_none()
                .child(icon(name, 20., "--text-muted"))
                .into_any_element()
        };
        let strong = |content: &str| text(content.to_owned(), 500., "--text-strong");
        // `eT`: the filter, then what it is for or the answer.
        let hint = |filter: Filter, answer: &str| {
            let answer = text(answer.to_owned(), 500., "--text-muted");
            div()
                .flex()
                .gap(px(4.))
                .child(text(format!("{}:", filter.key()), 600., "--text-subtle").flex_none())
                .child(answer)
                .into_any_element()
        };
        let line = || div().flex().items_center().gap(px(4.)).min_w(px(0.));
        // `ej`
        let channel = |id: Id, name: &str| {
            line()
                .children(self.search_channel_mark(id, 16., "--text-strong"))
                .child(text(name.to_owned(), 600., "--text-strong"))
        };
        match row {
            Row::FindHere => {
                let name = |dm: &PrivateChannel| Some((dm.id, self.dm_search_name(dm)?));
                let (id, name) = self.current_dm().and_then(name).unwrap_or_default();
                let sentence = dc_intl::format("VGEH/0", &[("channelName", "\u{1}".into())]);
                let (before, after) = sentence.split_once('\u{1}').unwrap_or((&sentence, ""));
                let part = |part: &str| {
                    let part = part.trim();
                    (!part.is_empty()).then(|| strong(part).flex_none())
                };
                let label = line()
                    .children(part(before))
                    .child(channel(id, &name))
                    .children(part(after));
                (symbol("search"), label.into_any_element(), None)
            }
            Row::Filter(filter) => {
                let (name, title, answer) = filter_row(filter);
                let title = strong(dc_intl::t(title)).into_any_element();
                (symbol(name), title, Some(hint(filter, dc_intl::t(answer))))
            }
            // `icon: () => null`, `label: null`.
            Row::Plugin(key) => (
                nothing(),
                strong(&format!("{key}:")).into_any_element(),
                None,
            ),
            Row::MoreFilters => {
                let listed = list.groups.is_empty();
                let label = strong(dc_intl::t(if listed { "diOL4i" } else { "M1tf+7" }));
                let hint = listed.then(|| text(dc_intl::t("1axf1T"), 500., "--text-muted"));
                (
                    symbol("search_more"),
                    label.into_any_element(),
                    hint.map(IntoElement::into_any_element),
                )
            }
            Row::Past(index) => {
                let (query, tokens) = &list.past[index];
                (symbol("search"), self.search_label(query, tokens), None)
            }
            Row::SearchText => {
                let typed = list.key.as_ref().map_or("", |key| key.text.as_str());
                let mut label = line();
                for (part, tag) in dc_intl::format_runs("rCnaoo", &[("value", "\u{1}".into())]) {
                    label = match tag.as_deref() {
                        Some("$b") => label.child(self.search_label(typed, &list.typed)),
                        _ if part.trim().is_empty() => label,
                        _ => label.child(strong(part.trim()).flex_none()),
                    };
                }
                (symbol("search"), label.into_any_element(), None)
            }
            Row::Found(group, index) => {
                let group = &list.groups[group];
                let (filter, found) = (group.filter, &group.found[index]);
                let inside = matches!(list.mode, Mode::Filter(_));
                match found.what {
                    What::User(id) => {
                        let Some(user) = self.search_person(id) else {
                            return (nothing(), nothing(), None);
                        };
                        let name = text(self.guild_display_name(user), 600., "--text-default");
                        if inside {
                            let tag = text(user.username.clone(), 500., "--text-subtle");
                            let label = line().child(name).child(tag).into_any_element();
                            return (self.search_avatar(user, 20.), label, None);
                        }
                        let label = line().child(self.search_avatar(user, 16.)).child(name);
                        (
                            symbol(filter_row(filter).0),
                            label.into_any_element(),
                            Some(hint(filter, &user.username)),
                        )
                    }
                    What::Channel(id) if inside => {
                        let mark = self.search_channel_mark(id, 20., "--text-muted");
                        let name = text(found.text.clone(), 600., "--text-strong");
                        (mark.unwrap_or_else(nothing), name.into_any_element(), None)
                    }
                    What::Channel(id) => {
                        let key = strong(&format!("{}:", filter.key())).flex_none();
                        let label = line().child(key).child(channel(id, &found.text));
                        (symbol("search_in"), label.into_any_element(), None)
                    }
                    What::Word => {
                        let sent = |words: &[(&'static str, &'static str)]| {
                            words
                                .iter()
                                .find(|word| tokens::written(word) == found.text)
                                .map_or("", |word| word.0)
                        };
                        let mark = match filter {
                            Filter::Has => symbol(has_icon(sent(&tokens::HAS))),
                            Filter::AuthorType => symbol(author_icon(sent(&tokens::AUTHOR_TYPES))),
                            _ => nothing(),
                        };
                        (mark, strong(&found.text).into_any_element(), None)
                    }
                }
            }
        }
    }

    fn search_row(&self, list: &Suggestions, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = list.rows[index];
        let (mark, label, hint) = self.search_row_parts(list, row);
        // `DB` of module 804227's styles: 4 by 8 around a 20px mark 8px before the text.
        div()
            .id(("search-suggestion", index))
            .debug_selector(move || format!("search-suggestion-{index}"))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(28.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(8.))
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor_pointer()
            .text_size(px(14.))
            .line_height(px(18.))
            .when(list.selected == Some(index), |row| {
                row.bg(color("--background-mod-subtle"))
            })
            .hover(|style| style.bg(color("--background-mod-subtle")))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.choose_search_row(row, window, cx);
            }))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(label)
                    .children(hint),
            )
            .into_any_element()
    }

    /// `eL` of module 804227, after a rule where rows come before it.
    fn search_group_header(title: &str, first: bool, end: Option<AnyElement>) -> Vec<AnyElement> {
        // `divider_lm2_KW` reaches the popout's edges; 4 px of its 8 above and below are the column's gap.
        let rule = (!first).then(|| {
            div()
                .flex_none()
                .h(px(1.))
                .mx(px(-8.))
                .my(px(4.))
                .bg(color("--border-subtle"))
                .into_any_element()
        });
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .min_h(px(29.))
            .px(px(8.))
            .py(px(4.))
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight(600.))
            .text_color(color("--text-subtle"))
            .child(div().min_w_0().child(title.to_owned()))
            .children(end)
            .into_any_element();
        rule.into_iter().chain([header]).collect()
    }

    fn search_calendar(&self, month: Option<NaiveDate>, cx: &mut Context<Self>) -> AnyElement {
        let today = dc_state::local_time::local_now().date_naive();
        pickers::calendar(
            month.unwrap_or_else(|| calendar_month(today, today)),
            today,
            SEARCH_START,
            today,
            |this, day, window, cx| {
                let list = this.search.as_ref().map(|search| &search.suggestions);
                if let Some(at) = list.map(|list| list.at.clone()) {
                    let day = day.format("%Y-%m-%d").to_string();
                    this.write_in_search(at, &day, true, window, cx);
                }
            },
            move |this, step, _, _| {
                if let Some(search) = this.search.as_mut() {
                    let shown = search.suggestions.month.unwrap_or(today);
                    let next = if step < 0 {
                        shown.checked_sub_months(Months::new(1))
                    } else {
                        shown.checked_add_months(Months::new(1))
                    };
                    search.suggestions.month = next.map(|month| calendar_month(month, today));
                }
            },
            cx,
        )
    }

    /// The list under the focused box.
    pub(in crate::ui) fn search_popout(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        if !search.focused || !self.search_field_focused(window, cx) {
            return None;
        }
        let list = &search.suggestions;
        list.key.as_ref()?;
        let anchor = self.tip_anchors.borrow().get("header-search").copied()?;
        let days = matches!(list.mode, Mode::Filter(filter) if filter.is_date());
        if !days && list.rows.is_empty() {
            return None;
        }
        let mut content = Vec::new();
        if days {
            content.push(self.search_calendar(list.month, cx));
        }
        let mut group = None;
        for (index, row) in list.rows.iter().enumerate() {
            // The filters are one group, with the row for more of them; alone that row has no title.
            let (next, title) = match row {
                Row::Filter(_) | Row::Plugin(_) => (Some(0), dc_intl::t("UdhTtk")),
                Row::MoreFilters if list.groups.is_empty() => (Some(0), dc_intl::t("UdhTtk")),
                Row::Past(_) => (Some(1), dc_intl::t("tSZd5c")),
                Row::Found(at, _) => (Some(2 + at), group_title(list.groups[*at].filter)),
                _ => (None, ""),
            };
            if next != group && next.is_some() {
                let bin = (next == Some(1)).then(|| self.clear_searches_button(cx));
                content.extend(Self::search_group_header(title, index == 0, bin));
            }
            group = next;
            content.push(self.search_row(list, index, cx));
        }
        let width: f32 = if days { 322. } else { 356. };
        let popout = div()
            .id("search-popout")
            .debug_selector(|| "search-popout".into())
            .occlude()
            // The box keeps the focus.
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    let in_box = this
                        .tip_anchors
                        .borrow()
                        .get("header-search")
                        .is_some_and(|bounds| bounds.contains(&event.position));
                    if !in_box {
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }),
            )
            .w(px(width.min((self.viewport.0 - 16.).max(260.))))
            .when(!days, |popout| {
                popout
                    .px(px(8.))
                    .py(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-high"))
                    .when_some(
                        crate::ui::theme_interactions::Popup::Suggestions.surface(),
                        |panel, surface| surface.paint(panel),
                    )
                    .shadow(vec![crate::ui::shadow_high()])
                    .flex()
                    .flex_col()
                    .gap(px(4.))
            })
            .children(content);
        Some(
            deferred(
                div()
                    .absolute()
                    .left((anchor.right() - px(width + 4.)).max(px(8.)))
                    .top(anchor.bottom() + px(8.))
                    .child(popout),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(mode: Mode, query: &str, names: &[&str]) -> Suggestions {
        let found = names.iter().map(|name| Found {
            text: (*name).to_owned(),
            what: What::Word,
        });
        Suggestions {
            mode,
            query: query.to_owned(),
            rows: (0..names.len()).map(|at| Row::Found(0, at)).collect(),
            groups: vec![Group {
                filter: Filter::From,
                found: found.collect(),
            }],
            ..Suggestions::default()
        }
    }

    #[test]
    fn inside_a_filter_the_first_suggestion_is_chosen() {
        let from = Mode::Filter(Filter::From);
        let before = list(Mode::All, "a", &["x"]);
        assert_eq!(list(from, "", &["x", "y"]).choose_after(&before), Some(0));
        assert_eq!(list(from, "", &[]).choose_after(&before), None);
        let mut before = list(from, "a", &["x", "y"]);
        before.selected = Some(1);
        assert_eq!(list(from, "ab", &["x", "y"]).choose_after(&before), Some(0));
        // Members arrived for the same text: the chosen one stays the chosen one.
        let more = list(from, "a", &["w", "x", "y"]);
        assert_eq!(more.choose_after(&before), Some(2));
        assert_eq!(list(from, "a", &["w"]).choose_after(&before), Some(0));
        let none = list(from, "a", &[]);
        assert_eq!(list(from, "a", &["w"]).choose_after(&none), Some(0));
    }

    #[test]
    fn a_plain_word_chooses_nothing_so_enter_searches_it() {
        let before = list(Mode::Filter(Filter::From), "a", &["x"]);
        assert_eq!(list(Mode::All, "a", &["x"]).choose_after(&before), None);
        let before = list(Mode::All, "a", &["x"]);
        assert_eq!(list(Mode::All, "ab", &["x"]).choose_after(&before), None);
    }

    #[test]
    fn the_arrows_go_round_all_rows() {
        let mut list = list(Mode::All, "a", &["x", "y"]);
        let mut seen = Vec::new();
        for down in [true, true, true, false, false] {
            list.selected = list.step(down);
            seen.push(list.selected.unwrap());
        }
        assert_eq!(seen, [0, 1, 0, 1, 0]);
        list.selected = None;
        assert_eq!(list.step(false), Some(1));
    }

    #[test]
    fn a_chosen_answer_has_a_space_on_both_sides() {
        assert_eq!(inserted("from:", 5, "lorean"), " lorean ");
        assert_eq!(inserted("from: ", 6, "lorean"), "lorean ");
        assert_eq!(inserted("", 0, "from: "), "from: ");
        assert_eq!(inserted("cat", 0, "from: lorean"), "from: lorean ");
    }

    #[test]
    fn a_channel_is_written_in_quotes_and_after_its_filter() {
        let found = |text: &str, what| Found {
            text: text.to_owned(),
            what,
        };
        let thread = found("my thread", What::Channel(1));
        let inside = Mode::Filter(Filter::In);
        assert_eq!(answer_text(inside, Filter::In, &thread), "\"my thread\"");
        assert_eq!(answer_text(Mode::All, Filter::In, &thread), "in: \"my thread\"");
        let person = found("lorean", What::User(1));
        assert_eq!(answer_text(Mode::All, Filter::Mentions, &person), "mentions: lorean");
    }
}
