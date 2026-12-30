//! Select by List of the members table (module 224789): a dialog that takes up to 100 user ids and usernames, looks
//! them up in the server and ticks the members it found. The button (module 749872) shows with the experiment of
//! module 633340 for somebody who has a bulk action (`lN` of module 134413).
//!
//! Ids the client has no member for go to `POST /guilds/{id}/members/supplemental`, usernames ten at a time to
//! `POST /guilds/{id}/members-search`; a username that ten did not find is searched for once more alone.

use super::interaction_modal::{Notice, notice};
use super::modal::{self, Tone};
use super::server_members::BULK_ACTIONS;
use super::{Root, color, icon};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::Id;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, Subscription, Window, div,
    prelude::*, px,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

/// The answers of the lookup: `{PREFIX}{guild}:{serial}`.
pub(super) const PREFIX: &str = "guild-members-search:list:";
/// The most entries a list may have.
const MOST: usize = 100;
/// How many usernames one search asks for.
const BATCH: usize = 10;
/// How often a search is asked again while the server builds its index.
const RETRIES: u32 = 3;
/// How long Select waits for the members to arrive.
const SETTLE: Duration = Duration::from_secs(5);

/// One entry of the list.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    text: String,
    who: Who,
}

#[derive(Clone, Debug, PartialEq)]
enum Who {
    Id(Id),
    Username(String),
    /// `name#1234`.
    Legacy(String, String),
}

/// The list split at commas and white space, each entry once whatever its case, without a leading `@`.
fn entries(text: &str) -> Vec<Entry> {
    let mut seen = HashSet::new();
    text.split(|c: char| c == ',' || c.is_whitespace())
        .map(|entry| entry.strip_prefix('@').unwrap_or(entry))
        .filter(|entry| !entry.is_empty() && seen.insert(entry.to_lowercase()))
        .map(|entry| Entry {
            text: entry.to_owned(),
            who: who(entry),
        })
        .collect()
}

fn who(text: &str) -> Who {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if (17..=20).contains(&text.len())
        && digits(text)
        && let Ok(id) = text.parse()
    {
        return Who::Id(id);
    }
    if let Some((name, tag)) = text.rsplit_once('#')
        && !name.is_empty()
    {
        if matches!(tag, "0" | "0000") {
            return Who::Username(name.to_lowercase());
        }
        if tag.len() == 4 && digits(tag) {
            return Who::Legacy(name.to_lowercase(), tag.to_owned());
        }
    }
    Who::Username(text.to_lowercase())
}

/// Why an entry has no member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Missed {
    NotMember,
    Ambiguous,
    NotFound,
}

/// What a finished lookup came to.
#[derive(Clone, Debug, Default, PartialEq)]
struct Found {
    ids: Vec<Id>,
    unmatched: Vec<(String, Missed)>,
}

/// A lookup under way, one request at a time.
#[derive(Debug)]
struct Lookup {
    entries: Vec<Entry>,
    /// Ids still to be asked for.
    unknown: Vec<Id>,
    members: HashSet<Id>,
    /// The searches still to be made, each with the entries it is for.
    searches: VecDeque<Vec<usize>>,
    /// What the usernames came to, by entry.
    names: HashMap<usize, Result<Id, Missed>>,
    retries: u32,
}

/// What to do after an answer.
#[derive(Debug, PartialEq)]
enum Next {
    /// The lookup goes on with [`Lookup::request`], after this wait.
    Ask(Duration),
    Failed,
}

impl Lookup {
    fn new(entries: Vec<Entry>, known: impl Fn(Id) -> bool) -> Self {
        let (mut unknown, mut members, mut names) = (Vec::new(), HashSet::new(), Vec::new());
        for (index, entry) in entries.iter().enumerate() {
            match entry.who {
                Who::Id(id) if known(id) => {
                    members.insert(id);
                }
                Who::Id(id) => unknown.push(id),
                Who::Username(_) | Who::Legacy(..) => names.push(index),
            }
        }
        Self {
            entries,
            unknown,
            members,
            searches: names.chunks(BATCH).map(<[usize]>::to_vec).collect(),
            names: HashMap::new(),
            retries: 0,
        }
    }

    /// The route (after the server's own) and the body of the next request; `None` once everything is known.
    fn request(&self) -> Option<(&'static str, Value)> {
        if !self.unknown.is_empty() {
            let ids: Vec<String> = self.unknown.iter().map(Id::to_string).collect();
            return Some(("members/supplemental", json!({ "user_ids": ids })));
        }
        let names: Vec<&str> = self
            .searches
            .front()?
            .iter()
            .filter_map(|index| match &self.entries[*index].who {
                Who::Username(name) | Who::Legacy(name, _) => Some(name.as_str()),
                Who::Id(_) => None,
            })
            .collect();
        let query = json!({"usernames": {"or_query": names}});
        Some(("members-search", json!({"and_query": query, "limit": 1000})))
    }

    fn answered(&mut self, report: &Value) -> Next {
        let body = &report["body"];
        if report["ok"] != true {
            return Next::Failed;
        }
        if !self.unknown.is_empty() {
            self.unknown.clear();
            self.members.extend(
                body.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|member| member["user_id"].as_str()?.parse::<Id>().ok()),
            );
            return Next::Ask(Duration::ZERO);
        }
        let Some(members) = body["members"]
            .as_array()
            .filter(|_| report["status"] != 202)
        else {
            // The server is still indexing its members.
            let Some(wait) = body["retry_after"].as_f64() else {
                return Next::Failed;
            };
            self.retries += 1;
            if self.retries > RETRIES {
                return Next::Failed;
            }
            return Next::Ask(Duration::try_from_secs_f64(wait).unwrap_or_default());
        };
        self.retries = 0;
        let asked = self.searches.pop_front().unwrap_or_default();
        let mut again = Vec::new();
        for &index in &asked {
            let ids: HashSet<Id> = members
                .iter()
                .map(|member| &member["member"]["user"])
                .filter(|user| is(&self.entries[index].who, user))
                .filter_map(|user| user["id"].as_str()?.parse().ok())
                .collect();
            let came_to = match (ids.len(), ids.iter().next()) {
                (1, Some(&id)) => Ok(id),
                (0, _) if asked.len() > 1 => {
                    again.push(vec![index]);
                    continue;
                }
                (0, _) => Err(Missed::NotFound),
                _ => Err(Missed::Ambiguous),
            };
            self.names.insert(index, came_to);
        }
        for search in again.into_iter().rev() {
            self.searches.push_front(search);
        }
        Next::Ask(Duration::ZERO)
    }

    /// The members in the order of the list, each once, and the entries without one: the ids, then the usernames.
    fn found(&self) -> Found {
        let mut found = Found::default();
        let mut names = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let came_to = match entry.who {
                Who::Id(id) if self.members.contains(&id) => Ok(id),
                Who::Id(_) => Err(Missed::NotMember),
                _ => self
                    .names
                    .get(&index)
                    .copied()
                    .unwrap_or(Err(Missed::NotFound)),
            };
            match came_to {
                Ok(id) if !found.ids.contains(&id) => found.ids.push(id),
                Ok(_) => {}
                Err(why) if matches!(entry.who, Who::Id(_)) => {
                    found.unmatched.push((entry.text.clone(), why));
                }
                Err(why) => names.push((entry.text.clone(), why)),
            }
        }
        found.unmatched.append(&mut names);
        found
    }
}

/// Whether a user of a search is exactly the one an entry names.
fn is(who: &Who, user: &Value) -> bool {
    let username = user["username"].as_str().unwrap_or_default().to_lowercase();
    match who {
        Who::Username(name) => username == *name,
        Who::Legacy(name, tag) => username == *name && user["discriminator"] == tag.as_str(),
        Who::Id(_) => false,
    }
}

/// `Intl.ListFormat` of the entries without a member.
fn unmatched_line(unmatched: &[(String, Missed)]) -> String {
    let parts: Vec<String> = unmatched
        .iter()
        .map(|(entry, why)| {
            let key = match why {
                Missed::NotMember => "J63jJO",
                Missed::Ambiguous => "wCQ7ar",
                Missed::NotFound => "s5752J",
            };
            dc_intl::format(key, &[("entry", entry.as_str().into())])
        })
        .collect();
    match parts.as_slice() {
        // GAP: only English has its conjunction here; other languages list the entries with commas.
        [rest @ .., last] if !rest.is_empty() && dc_intl::locale().starts_with("en") => {
            let comma = if rest.len() > 1 { "," } else { "" };
            format!("{}{comma} and {last}", rest.join(", "))
        }
        parts => parts.join(", "),
    }
}

pub(super) struct SelectByList {
    input: Entity<Editor>,
    /// Under the field: an empty list, or one that is too long.
    error: Option<String>,
    failed: bool,
    lookup: Option<Lookup>,
    found: Option<Found>,
    /// Select was clicked and the members are awaited.
    selecting: bool,
    /// Which lookup answers are for: editing the list leaves the ones under way behind.
    serial: u64,
    _events: Subscription,
}

impl SelectByList {
    fn reset(&mut self) {
        self.error = None;
        self.failed = false;
        self.lookup = None;
        self.found = None;
        self.selecting = false;
        self.serial += 1;
    }
}

impl Root {
    /// Whether the table has the Select by List button.
    pub(super) fn members_list_offered(&self, guild: Id) -> bool {
        self.guild_experiment_on(BULK_ACTIONS, guild) && self.can_bulk_act(guild)
    }

    pub(super) fn members_list_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("server-members-list")
            .debug_selector(|| "server-members-list".into())
            .h(px(32.))
            .px(px(11.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--control-secondary-border-default"))
            .bg(color("--control-secondary-background-default"))
            .cursor_pointer()
            .flex()
            .items_center()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(500.))
            .whitespace_nowrap()
            .text_color(color("--control-secondary-text-default"))
            .child(dc_intl::t("w6lmZW"))
            .on_click(cx.listener(|this, _, window, cx| this.open_members_list(window, cx)))
            .into_any_element()
    }

    pub(super) fn open_members_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut style = super::editor_style();
            // The line pitch of a `<textarea>` with `line-height: normal`.
            style.line_height = 21.;
            let mut input = Editor::new(style, cx);
            input.set_keeps_text(true);
            input.set_enter_inserts_newline(true);
            input.set_max_height(px(6. * 21.));
            input
        });
        let events = cx.subscribe(&input, |this, _, event: &EditorEvent, cx| {
            match event {
                EditorEvent::Edited => {
                    if let Some(list) = this.members_list_mut() {
                        list.reset();
                    }
                }
                EditorEvent::Submit(_) => {}
                EditorEvent::Cancel => this.close_members_list(),
            }
            cx.notify();
        });
        window.focus(&input.focus_handle(cx), cx);
        if let Some(state) = self.members_state_mut() {
            state.list = Some(SelectByList {
                input,
                error: None,
                failed: false,
                lookup: None,
                found: None,
                selecting: false,
                serial: 0,
                _events: events,
            });
        }
        cx.notify();
    }

    fn members_list_mut(&mut self) -> Option<&mut SelectByList> {
        self.members_state_mut()?.list.as_mut()
    }

    fn close_members_list(&mut self) {
        if let Some(state) = self.members_state_mut() {
            state.list = None;
        }
    }

    pub(super) fn members_list_editor(&self) -> Option<Entity<Editor>> {
        Some(self.members_state()?.list.as_ref()?.input.clone())
    }

    /// Find Members.
    fn look_up_members_list(&mut self, guild: Id, cx: &mut Context<Self>) {
        let Some(input) = self.members_list_editor() else {
            return;
        };
        let entries = entries(input.read(cx).text());
        let error = match entries.len() {
            0 => Some(dc_intl::t("BGdrAB").to_owned()),
            1..=MOST => None,
            _ => Some(dc_intl::format("8B1n+M", &[("max", (MOST as f64).into())])),
        };
        let lookup = error
            .is_none()
            .then(|| Lookup::new(entries, |id| self.stores.members.get(guild, id).is_some()));
        let Some(list) = self.members_list_mut() else {
            return;
        };
        list.reset();
        list.error = error;
        list.lookup = lookup;
        self.ask_members_list(guild, cx);
    }

    /// Sends the lookup's next request, or ends it with what it found.
    fn ask_members_list(&mut self, guild: Id, cx: &mut Context<Self>) {
        cx.notify();
        let Some(list) = self.members_list_mut() else {
            return;
        };
        let Some(lookup) = list.lookup.as_ref() else {
            return;
        };
        if let Some((route, body)) = lookup.request() {
            let key = format!("{PREFIX}{guild}:{}", list.serial);
            let _ = self.requests.send(Request::Rest {
                key: Some(key),
                method: reqwest::Method::POST,
                route: format!("/guilds/{guild}/{route}"),
                body: Some(body),
            });
            return;
        }
        let found = lookup.found();
        let ids = found.ids.clone();
        list.lookup = None;
        list.found = Some(found);
        let missing: Vec<Id> = ids
            .into_iter()
            .filter(|id| self.stores.members.get(guild, *id).is_none())
            .collect();
        if !missing.is_empty() {
            let _ = self.requests.send(Request::GuildMembers {
                guilds: vec![guild],
                query: String::new(),
                limit: 0,
                user_ids: missing,
            });
        }
    }

    pub(super) fn members_list_fetched(&mut self, key: &str, cx: &mut Context<Self>) {
        let report = self.fetched.remove(key).unwrap_or_default();
        let Some((guild, serial)) = key
            .strip_prefix(PREFIX)
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(guild, serial)| {
                Some((guild.parse::<Id>().ok()?, serial.parse::<u64>().ok()?))
            })
        else {
            return;
        };
        let Some(list) = self.members_list_mut().filter(|list| list.serial == serial) else {
            return;
        };
        let Some(lookup) = list.lookup.as_mut() else {
            return;
        };
        match lookup.answered(&report) {
            Next::Failed => {
                list.lookup = None;
                list.failed = true;
                cx.notify();
            }
            Next::Ask(wait) if wait.is_zero() => self.ask_members_list(guild, cx),
            Next::Ask(wait) => cx
                .spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .members_list_mut()
                            .is_some_and(|list| list.serial == serial)
                        {
                            this.ask_members_list(guild, cx);
                        }
                    });
                })
                .detach(),
        }
    }

    /// Select: the members are ticked once the client has them, or after five seconds.
    fn pick_members_list(&mut self, guild: Id, cx: &mut Context<Self>) {
        let Some(list) = self.members_list_mut() else {
            return;
        };
        list.selecting = true;
        let serial = list.serial;
        self.members_list_arrived(guild, false, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .members_list_mut()
                    .is_some_and(|list| list.serial == serial)
                {
                    this.members_list_arrived(guild, true, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Members came in: a Select that was waiting for them ends. `late`: it has waited long enough.
    pub(super) fn members_list_arrived(&mut self, guild: Id, late: bool, cx: &mut Context<Self>) {
        let ids = match self.members_state().and_then(|state| state.list.as_ref()) {
            Some(list) if list.selecting => match &list.found {
                Some(found) => found.ids.clone(),
                None => return,
            },
            _ => return,
        };
        let here = |id: &Id| self.stores.members.get(guild, *id).is_some();
        if !(late || ids.iter().all(here)) {
            return;
        }
        if let Some(state) = self.members_state_mut() {
            state.selected_user_ids.extend(ids);
            state.list = None;
        }
        cx.notify();
    }

    pub(super) fn members_list_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.members_state()?.list.as_ref()?;
        let guild = self.members_guild()?;
        let count = list.found.as_ref().map_or(0, |found| found.ids.len());
        let counted = |key: &str| dc_intl::format(key, &[("count", (count as f64).into())]);
        let above = if list.failed {
            Some(notice(dc_intl::t("oQQn8z").to_owned(), Notice::Critical))
        } else {
            list.found.as_ref().map(|found| {
                if found.unmatched.is_empty() {
                    return notice(counted("AKXptd"), Notice::Info);
                }
                let unmatched = unmatched_line(&found.unmatched);
                let line = dc_intl::format(
                    "4v3Uck",
                    &[
                        ("count", (count as f64).into()),
                        ("unmatched", unmatched.as_str().into()),
                    ],
                );
                notice(line, Notice::Warning)
            })
        };
        let focus = list.input.focus_handle(cx);
        let focused = focus.is_focused(window);
        let border = if list.error.is_some() {
            "--input-border-error-default"
        } else if focused {
            "--input-border-active"
        } else {
            "--input-border-default"
        };
        let field = div()
            .id("members-list-field")
            .debug_selector(|| "members-list-field".into())
            // Six rows of 21px with 12px over and under them.
            .h(px(152.))
            .w_full()
            .rounded(px(8.))
            .bg(color("--input-background-default"))
            .when(focused, |this| this.border_2().pt(px(11.)).px(px(9.)))
            .when(!focused, |this| this.border_1().pt(px(12.)).px(px(10.)))
            .border_color(color(border))
            .cursor_text()
            .on_click(cx.listener(move |_, _, window, cx| {
                window.focus(&focus, cx);
                cx.notify();
            }))
            .child(list.input.clone());
        let body = div()
            .flex()
            .flex_col()
            .children(above.map(|above| above.mb(px(16.))))
            .child(
                div()
                    .mb(px(8.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::t("qQBqNv")),
            )
            .child(field)
            .children(list.error.clone().map(|error| {
                div()
                    .mt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(color("--text-feedback-critical"))
                    .child(icon("login_error", 16., "--icon-feedback-critical"))
                    .child(div().min_w_0().child(error))
            }));
        let action = if list.found.is_some() {
            modal::button(
                "members-list-select",
                counted("b6K+9r"),
                match count {
                    0 => Tone::PrimaryDisabled,
                    _ if list.selecting => Tone::PrimaryLoading,
                    _ => Tone::Primary,
                },
                move |this, _, cx| this.pick_members_list(guild, cx),
            )
        } else {
            modal::button(
                "members-list-find",
                dc_intl::t("hPpw6H"),
                if list.lookup.is_some() {
                    Tone::PrimaryLoading
                } else if list.input.read(cx).text().trim().is_empty() {
                    Tone::PrimaryDisabled
                } else {
                    Tone::Primary
                },
                move |this, _, cx| this.look_up_members_list(guild, cx),
            )
        };
        let subtitle = dc_intl::format("X7ClgM", &[("max", (MOST as f64).into())]);
        Some(modal::render(
            modal::Spec {
                id: "members-list-modal",
                title: dc_intl::t("57SgYx").into(),
                subtitle: Some(subtitle.into_any_element()),
                body: Some(body.into_any_element()),
                buttons: vec![
                    modal::button(
                        "members-list-cancel",
                        dc_intl::t("ETE/oC"),
                        Tone::Secondary,
                        |this, _, _| this.close_members_list(),
                    ),
                    action,
                ],
                close: Box::new(|this, _, _| this.close_members_list()),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNA: Id = 903573240566399026;
    const BEN: Id = 903573240566399027;

    fn answer(users: &[(&str, &str, &str)]) -> Value {
        let members: Vec<Value> = users
            .iter()
            .map(|(id, username, tag)| {
                json!({"member": {"user": {"id": id, "username": username, "discriminator": tag}}})
            })
            .collect();
        json!({"ok": true, "status": 200, "body": {"members": members}})
    }

    #[test]
    fn a_list_reads_as_ids_usernames_and_old_tags() {
        let read = entries(
            "903573240566399026, @Anna\nanna  ben#0 cara#0000,dora#1234 903573240566399026 12345,,@",
        );
        let read: Vec<(&str, Who)> = read
            .iter()
            .map(|entry| (entry.text.as_str(), entry.who.clone()))
            .collect();
        assert_eq!(
            read,
            vec![
                ("903573240566399026", Who::Id(ANNA)),
                ("Anna", Who::Username("anna".into())),
                ("ben#0", Who::Username("ben".into())),
                ("cara#0000", Who::Username("cara".into())),
                ("dora#1234", Who::Legacy("dora".into(), "1234".into())),
                ("12345", Who::Username("12345".into())),
            ]
        );
        assert!(entries(" ,\n @ ").is_empty());
    }

    #[test]
    fn ids_are_asked_for_first_and_only_the_unknown_ones() {
        let list = entries("903573240566399026 903573240566399027 903573240566399028");
        let mut lookup = Lookup::new(list, |id| id == ANNA);
        assert_eq!(
            lookup.request(),
            Some((
                "members/supplemental",
                json!({"user_ids": ["903573240566399027", "903573240566399028"]})
            ))
        );
        let body = json!([{"user_id": "903573240566399027"}]);
        let next = lookup.answered(&json!({"ok": true, "status": 200, "body": body}));
        assert_eq!(next, Next::Ask(Duration::ZERO));
        assert_eq!(lookup.request(), None);
        assert_eq!(
            lookup.found(),
            Found {
                ids: vec![ANNA, BEN],
                unmatched: vec![("903573240566399028".into(), Missed::NotMember)],
            }
        );
    }

    #[test]
    fn usernames_go_ten_at_a_time_and_a_missed_one_goes_alone() {
        let list: Vec<String> = (0..12).map(|at| format!("user{at}")).collect();
        let mut lookup = Lookup::new(entries(&list.join(" ")), |_| false);
        let asked = |lookup: &Lookup| {
            let (route, body) = lookup.request().unwrap();
            assert_eq!(route, "members-search");
            assert_eq!(body["limit"], 1000);
            body["and_query"]["usernames"]["or_query"].clone()
        };
        assert_eq!(asked(&lookup).as_array().unwrap().len(), 10);
        // The search matches loosely: only the whole username counts, whatever its case.
        let ids: Vec<(String, String)> = (0..9)
            .map(|at| (format!("90357324056639900{at}"), format!("User{at}")))
            .collect();
        let mut users: Vec<(&str, &str, &str)> = ids
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str(), "0"))
            .collect();
        users.push(("903573240566399099", "user9x", "0"));
        lookup.answered(&answer(&users));
        assert_eq!(asked(&lookup), json!(["user9"]));
        lookup.answered(&answer(&[]));
        assert_eq!(asked(&lookup), json!(["user10", "user11"]));
        lookup.answered(&answer(&[
            ("903573240566399010", "user10", "0"),
            ("903573240566399011", "user11", "0"),
        ]));
        assert_eq!(lookup.request(), None);
        let found = lookup.found();
        assert_eq!(found.ids.len(), 11);
        assert_eq!(found.unmatched, vec![("user9".into(), Missed::NotFound)]);
    }

    #[test]
    fn old_tags_need_their_number_and_two_of_a_name_are_ambiguous() {
        let list = entries("bot#1234 twin nobody 903573240566399050");
        let mut lookup = Lookup::new(list, |_| false);
        lookup.answered(&json!({"ok": true, "status": 200, "body": []}));
        lookup.answered(&answer(&[
            ("903573240566399026", "Bot", "1234"),
            ("903573240566399031", "bot", "4321"),
            ("903573240566399032", "twin", "0001"),
            ("903573240566399033", "twin", "0002"),
        ]));
        lookup.answered(&answer(&[]));
        assert_eq!(lookup.request(), None);
        let found = lookup.found();
        assert_eq!(found.ids, vec![ANNA]);
        // Ids come first among the unmatched.
        assert_eq!(
            unmatched_line(&found.unmatched),
            "903573240566399050 (not a member of this server), twin (matches more than one member), and nobody (no member found)"
        );
        assert_eq!(
            unmatched_line(&found.unmatched[1..]),
            "twin (matches more than one member) and nobody (no member found)"
        );
    }

    #[test]
    fn an_index_in_the_making_is_waited_for_three_times() {
        let mut lookup = Lookup::new(entries("anna"), |_| false);
        let busy = json!({"ok": true, "status": 202, "body": {"retry_after": 2}});
        for _ in 0..3 {
            assert_eq!(lookup.answered(&busy), Next::Ask(Duration::from_secs(2)));
            assert!(lookup.request().is_some());
        }
        assert_eq!(lookup.answered(&busy), Next::Failed);
        let mut lookup = Lookup::new(entries("anna"), |_| false);
        assert_eq!(
            lookup.answered(&json!({"ok": false, "status": 403, "body": {}})),
            Next::Failed
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::Update;
    use crate::ui::jump::first_page_tests::{GUILD, root, with_window};
    use crate::ui::members_table::window_tests::{LONG, PLAIN, harmless, open, two};
    use gpui::{Modifiers, size};

    /// The button opens the dialog, Find Members asks for the ids and the usernames, and Select ticks those found.
    #[test]
    fn a_list_is_looked_up_and_ticked() {
        with_window(|cx| {
            let (root, mut queue, cx) = root(cx);
            cx.simulate_resize(size(px(1280.), px(720.)));
            open(&root, cx, &two());
            assert!(cx.debug_bounds("server-members-list").is_none());
            root.update(cx, |root, cx| {
                root.stores.guild_experiments.force(BULK_ACTIONS, GUILD, 1);
                let me = root.stores.me().map(|me| me.id);
                let mut guilds = root.stores.guilds.iter_mut();
                guilds.find(|guild| guild.id == GUILD).unwrap().owner_id = me;
                cx.notify();
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("server-members-list").expect("the button");
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            assert!(cx.debug_bounds("members-list-find").is_some());
            harmless(&mut queue);

            // An empty list says so and asks for nothing.
            root.update(cx, |root, cx| root.look_up_members_list(GUILD, cx));
            let error = |root: &mut Root| root.members_list_mut().unwrap().error.clone();
            assert_eq!(
                root.update(cx, |root, _| error(root)).as_deref(),
                Some(dc_intl::t("BGdrAB"))
            );

            const STRANGER: Id = 900_000_000_000_000_003;
            root.update(cx, |root, cx| {
                let input = root.members_list_editor().unwrap();
                input.update(cx, |input, _| {
                    input.set_text(&format!("{STRANGER}\nperson1, nobody"));
                });
                root.look_up_members_list(GUILD, cx);
            });
            let mut asked = || {
                std::iter::from_fn(|| queue.try_recv()).find_map(|request| match request {
                    Request::Rest {
                        key: Some(key),
                        route,
                        body,
                        ..
                    } if key.starts_with(PREFIX) => Some((key, route, body.unwrap())),
                    _ => None,
                })
            };
            let user = |id: Id, name: &str| json!({"member": {"user": {"id": id.to_string(), "username": name}}});
            for (route, body, answer) in [
                (
                    "members/supplemental",
                    json!({"user_ids": [STRANGER.to_string()]}),
                    json!([{"user_id": STRANGER.to_string()}]),
                ),
                (
                    "members-search",
                    json!({"and_query": {"usernames": {"or_query": ["person1", "nobody"]}}, "limit": 1000}),
                    json!({"members": [user(LONG, "person1"), user(PLAIN, "person12")]}),
                ),
                (
                    "members-search",
                    json!({"and_query": {"usernames": {"or_query": ["nobody"]}}, "limit": 1000}),
                    json!({"members": []}),
                ),
            ] {
                let (key, asked_route, asked_body) = asked().expect(route);
                assert_eq!(asked_route, format!("/guilds/{GUILD}/{route}"));
                assert_eq!(asked_body, body);
                root.update(cx, |root, cx| {
                    let body = json!({"ok": true, "status": 200, "body": answer});
                    root.update(Update::Fetched { key, body }, cx);
                });
                cx.run_until_parked();
            }
            assert!(asked().is_none());
            root.update(cx, |root, cx| {
                let list = root.members_list_mut().unwrap();
                assert!(!list.failed && list.lookup.is_none());
                let found = list.found.as_ref().unwrap();
                assert_eq!(found.ids, [STRANGER, LONG]);
                assert_eq!(found.unmatched, [("nobody".into(), Missed::NotFound)]);
                root.pick_members_list(GUILD, cx);
            });
            // Whoever the client has no member for yet is waited for.
            let ticked = |root: &Root| {
                let state = root.members_state().unwrap();
                let mut ids: Vec<Id> = state.selected_user_ids.iter().copied().collect();
                ids.sort_unstable();
                (state.list.is_some(), ids)
            };
            assert_eq!(root.update(cx, |root, _| ticked(root)), (true, vec![]));
            root.update(cx, |root, cx| root.members_list_arrived(GUILD, true, cx));
            assert_eq!(
                root.update(cx, |root, _| ticked(root)),
                (false, vec![LONG, STRANGER])
            );
            harmless(&mut queue);
        });
    }
}
