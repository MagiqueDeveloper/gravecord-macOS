//! What the forum list shows besides posts (module 745431): the cards that stand for a page on its way (`loadingCard`),
//! the notice for an account that may not read the history (`sG`, `sF`), the empty forum (`nP`) and the "Get Started"
//! list of a new forum for those who manage it (`nW`).

use super::{Forum, ForumRow, new_post};
use crate::ui::{Root, color, icon};
use dc_intl::Arg;
use dc_state::permissions::{
    ADMINISTRATOR, MANAGE_CHANNELS, READ_MESSAGE_HISTORY, SEND_MESSAGES, VIEW_CHANNEL,
    everyone_can,
};
use dc_state::{Channel, Guild, Id};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Task, div, prelude::FluentBuilder, px, rgba,
};
use serde_json::{Value, json};
use std::time::Duration;

/// `loadingCard_BkGrJJ`: 102px and 8px under it.
pub(super) const LOADING_CARD: f32 = 110.;

/// `ForumChannelAdminOnboardingGuideStore` (module 947094): the forums whose list was dismissed or done.
const GUIDE_HIDDEN: &str = "ForumChannelAdminOnboardingGuideStore";
/// Module 892110: a forum older than 15 days has no list.
const GUIDE_DAYS: i64 = 15;
const GUIDE_LINGER: Duration = Duration::from_secs(60);

/// The rows under the posts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Below {
    Nothing,
    /// This many cards, or rows of cards in the gallery.
    Loading(usize),
    NoHistory,
    /// Searching needs the history too; no post is listed.
    NoSearch,
}

pub(super) fn below(history: bool, searching: bool, loading: Option<usize>) -> Below {
    match (history, searching, loading) {
        (false, true, _) => Below::NoSearch,
        (false, false, _) => Below::NoHistory,
        (true, _, Some(cards)) => Below::Loading(cards),
        (true, _, None) => Below::Nothing,
    }
}

pub(super) fn push_below(rows: &mut Vec<ForumRow>, below: Below) {
    match below {
        Below::Nothing => {}
        Below::Loading(cards) => rows.extend((0..cards).map(ForumRow::Loading)),
        Below::NoHistory => rows.push(ForumRow::NoHistory),
        Below::NoSearch => {
            rows.truncate(1);
            rows.push(ForumRow::NoSearch);
        }
    }
}

/// `ea` and `ec`: how many cards, or gallery rows, fill the window while a page loads.
pub(super) fn loading_rows(gallery: bool, window: f32, card: f32) -> usize {
    if gallery {
        (window / super::gallery_height(card, false)).ceil().max(1.) as usize
    } else {
        ((window - 200.) / 118.).round().max(0.) as usize
    }
}

/// `loadingCard-0`, `-1` and `-2`.
fn loading_opacity(index: usize) -> f32 {
    [0.33, 1., 0.66][index % 3]
}

fn loading_card(index: usize) -> gpui::Div {
    div()
        .rounded(px(12.))
        .bg(super::super::settings::client_theme::solid("--background-base-low"))
        .opacity(loading_opacity(index))
}

pub(super) fn loading_row(index: usize, gallery: Option<(usize, f32)>) -> AnyElement {
    match gallery {
        None => div()
            .w_full()
            .pb(px(8.))
            .child(loading_card(index).w_full().h(px(LOADING_CARD - 8.)))
            .into_any_element(),
        Some((columns, width)) => div()
            .w_full()
            .flex()
            .gap(px(16.))
            .pb(px(16.))
            .children((0..columns).map(|column| {
                loading_card(index * columns + column)
                    .flex_none()
                    .w(px(width))
                    .h(px(super::gallery_height(width, false)))
            }))
            .into_any_element(),
    }
}

/// `missingReadHistoryPermission_BkGrJJ`: one centred line, the channel in bold.
pub(super) fn notice_row(key: &'static str, channel: &str) -> AnyElement {
    let mut text = String::new();
    let mut bold = Vec::new();
    for (run, tag) in dc_intl::format_runs(key, &[("channelName", channel.into())]) {
        let start = text.len();
        text.push_str(&run);
        if tag.is_some() {
            bold.push((
                start..text.len(),
                gpui::HighlightStyle {
                    font_weight: Some(FontWeight(700.)),
                    ..Default::default()
                },
            ));
        }
    }
    div()
        .w_full()
        .pt(px(4.))
        .child(
            div()
                .debug_selector(|| "forum-no-history".into())
                .w_full()
                .min_h(px(40.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .bg(super::super::settings::client_theme::solid("--background-base-lowest"))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.))
                .line_height(px(20.))
                .text_color(color("--text-muted"))
                .child(gpui::StyledText::new(text).with_highlights(bold)),
        )
        .into_any_element()
}

/// Whether the account has put the list away, or finished it.
fn guide_hidden(forum: Id) -> bool {
    let forum = forum.to_string();
    crate::storage::read(GUIDE_HIDDEN, |hidden| {
        hidden
            .as_array()
            .is_some_and(|hidden| hidden.iter().any(|id| id.as_str() == Some(&forum)))
    })
}

fn hide_guide(forum: Id) {
    if guide_hidden(forum) {
        return;
    }
    let mut hidden = crate::storage::get(GUIDE_HIDDEN)
        .and_then(|hidden| hidden.as_array().cloned())
        .unwrap_or_default();
    hidden.push(json!(forum.to_string()));
    crate::storage::set(GUIDE_HIDDEN, Value::Array(hidden));
}

fn guide_age_ok(forum: Id, now_millis: i64) -> bool {
    let created = ((forum >> 22) + 1_420_070_400_000) as i64;
    now_millis - created < GUIDE_DAYS * 86_400_000
}

/// What a post takes: `SEND_MESSAGES`, and `VIEW_CHANNEL` too where @everyone does not see the forum.
pub(in crate::ui) fn post_permission(guild: &Guild, forum: &Channel) -> u64 {
    if everyone_can(guild, forum, VIEW_CHANNEL) {
        SEND_MESSAGES
    } else {
        VIEW_CHANNEL | SEND_MESSAGES
    }
}

/// `N` of module 387255: whether a member with nothing but `role` could post.
fn role_can_post(guild: &Guild, forum: &Channel, role: Id) -> bool {
    let of = |role: Id| guild.role_permissions.get(&role).copied().unwrap_or(0);
    if of(role) & ADMINISTRATOR != 0 {
        return true;
    }
    let mut total = of(role) | of(guild.id);
    for id in [guild.id, role] {
        if let Some(entry) = forum
            .overwrites
            .iter()
            .find(|entry| entry.kind == 0 && entry.id == id)
        {
            total = (total & !entry.deny) | entry.allow;
        }
    }
    let wanted = post_permission(guild, forum);
    total & wanted == wanted
}

/// The roles the first step lists, highest first: those that can post and are set on this forum, and @everyone.
pub(in crate::ui) fn posting_roles(guild: &Guild, forum: &Channel) -> Vec<Id> {
    crate::ui::plugin_hooks::permissions_viewer::sorted_roles(guild)
        .into_iter()
        .filter(|role| {
            *role == guild.id
                || forum
                    .overwrites
                    .iter()
                    .any(|entry| entry.kind == 0 && entry.id == *role)
        })
        .filter(|role| role_can_post(guild, forum, *role))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKind {
    Permissions,
    Guidelines,
    Tags,
    DefaultReaction,
    FirstPost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    kind: StepKind,
    done: bool,
    /// Some roles may post, but not everyone.
    warn: bool,
}

fn guide_steps(guild: &Guild, forum: &Channel, any_post: bool) -> Vec<Step> {
    let roles = posting_roles(guild, forum);
    let everyone = roles.contains(&guild.id);
    let step = |kind, done| Step {
        kind,
        done,
        warn: false,
    };
    vec![
        Step {
            kind: StepKind::Permissions,
            done: everyone,
            warn: !roles.is_empty() && !everyone,
        },
        step(
            StepKind::Guidelines,
            forum.topic.as_ref().is_some_and(|topic| !topic.is_empty()),
        ),
        step(StepKind::Tags, !forum.available_tags.is_empty()),
        step(
            StepKind::DefaultReaction,
            forum.default_reaction_emoji.is_some(),
        ),
        step(StepKind::FirstPost, any_post),
    ]
}

/// The list's state in an open forum.
pub(super) struct Guide {
    expanded: bool,
    /// Every step was done when the forum opened, or a minute has passed since the last one.
    checked: bool,
    leaving: Option<Task<()>>,
}

impl Default for Guide {
    fn default() -> Self {
        Self {
            expanded: true,
            checked: false,
            leaving: None,
        }
    }
}

impl Forum {
    /// Whether any post is listed.
    pub(super) fn lists_posts(&self) -> bool {
        self.rows.iter().any(|row| row.first_post().is_some())
    }
}

impl Root {
    pub(super) fn can_read_forum(&self, forum: &Channel) -> bool {
        self.can_in_channel(forum, READ_MESSAGE_HISTORY)
    }

    fn forum_guild(&self, forum: Id) -> Option<&Guild> {
        self.stores.guild_channel(forum).map(|(guild, _)| guild)
    }

    fn any_forum_post(&self, forum: Id) -> bool {
        self.forum_guild(forum)
            .is_some_and(|guild| guild.threads.iter().any(|post| post.parent_id == forum))
    }

    fn guide_shown(&self, forum: &Channel) -> bool {
        !forum.is_media()
            && self.can_in_channel(forum, MANAGE_CHANNELS)
            && guide_age_ok(forum.id, chrono::Utc::now().timestamp_millis())
            && !guide_hidden(forum.id)
    }

    /// A finished list is gone the next time the forum opens, and a minute after its last step while it is open.
    pub(super) fn check_guide(&mut self, forum: &Channel, cx: &mut Context<Self>) {
        let id = forum.id;
        let done = self.guide_shown(forum)
            && self.forum_guild(id).is_some_and(|guild| {
                guide_steps(guild, forum, self.any_forum_post(id))
                    .iter()
                    .all(|step| step.done)
            });
        let Some(view) = self.forums.get_mut(&id) else {
            return;
        };
        let first = !std::mem::replace(&mut view.guide.checked, true);
        if !done {
            view.guide.leaving = None;
        } else if first {
            hide_guide(id);
        } else if view.guide.leaving.is_none() {
            view.guide.leaving = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(GUIDE_LINGER).await;
                let _ = this.update(cx, |_, cx| {
                    hide_guide(id);
                    cx.notify();
                });
            }));
        }
    }

    /// What stands under the tags row: the "Get Started" list, or the empty forum's card.
    pub(super) fn forum_state(
        &self,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.forums.get(&channel.id)?;
        if view.loading {
            return None;
        }
        if self.guide_shown(channel) {
            return self.forum_guide(channel, cx);
        }
        let quiet = view.query.is_empty() && !view.lists_posts() && self.can_read_forum(channel);
        quiet.then(|| self.empty_forum(channel, cx))
    }

    /// `container_R5EalT`.
    fn empty_forum(&self, channel: &Channel, cx: &mut Context<Self>) -> AnyElement {
        let id = channel.id;
        let tags = self.forums.get(&id).map_or(0, |view| view.tags.len());
        let can_post = self.can_write_post(channel);
        let can_manage = self.can_in_channel(channel, MANAGE_CHANNELS);
        let examples = tags == 0 && can_manage && !channel.is_media();
        let (title, text) = if tags > 0 {
            let count = [("numTags", Arg::Num(tags as f64))];
            (
                dc_intl::format("lvPci0", &count),
                dc_intl::format("AAeye1", &count),
            )
        } else {
            (
                dc_intl::t("PwTMG0").to_owned(),
                dc_intl::format("YtsXFD", &[("channelName", channel.name.as_str().into())]),
            )
        };
        let guild = self.guild;
        div()
            .debug_selector(|| "forum-empty".into())
            .w_full()
            .p(px(16.))
            .mb(px(16.))
            .rounded(px(12.))
            .bg(super::super::settings::client_theme::solid("--background-base-low"))
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .child(
                div()
                    .mt(px(8.))
                    .mb(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-default"))
                    .child(text),
            )
            .when(can_post || can_manage, |card| {
                card.child(
                    new_post::small_button("forum-empty-action", "secondary", true)
                        .mt(px(16.))
                        .px(px(15.))
                        .child(dc_intl::t(if examples { "DgatTQ" } else { "wOKE8I" }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if examples {
                                this.open_forum_demo(guild, false, cx);
                            } else {
                                this.open_forum_post(id, window, cx);
                            }
                        })),
                )
            })
            .into_any_element()
    }

    /// `container_LpNLOM`.
    fn forum_guide(&self, channel: &Channel, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = channel.id;
        let guild = self.forum_guild(id)?;
        let steps = guide_steps(guild, channel, self.any_forum_post(id));
        let done = steps.iter().filter(|step| step.done).count();
        let expanded = self.forums.get(&id)?.guide.expanded;
        let count = dc_intl::format(
            "9L+8bz",
            &[
                ("numCompleted", done.to_string().as_str().into()),
                ("numSteps", steps.len().to_string().as_str().into()),
            ],
        );
        let header_button = |name: &'static str, picture: &'static str, label: &'static str| {
            div()
                .id(name)
                .debug_selector(move || name.to_owned())
                .aria_label(label)
                .h(px(24.))
                .pl(px(8.))
                .cursor_pointer()
                .flex()
                .items_center()
                .child(icon(picture, 16., "--interactive-text-default"))
        };
        Some(
            div()
                .debug_selector(|| "forum-guide".into())
                .w_full()
                .mb(px(12.))
                .p(px(16.))
                .border_1()
                .border_color(color("--border-subtle"))
                .rounded(px(12.))
                .bg(super::super::settings::client_theme::solid("--background-base-low"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(24.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-strong"))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight(600.))
                                .child(dc_intl::t("LhlgY9")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .ml(px(8.))
                                .font_weight(FontWeight(500.))
                                .child(count),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color("--text-default"))
                                .child(icon("circle_info", 12., "--text-default"))
                                .child(div().min_w_0().child(dc_intl::t("znhX2R"))),
                        )
                        .child(
                            header_button(
                                "forum-guide-toggle",
                                if expanded { "minimize" } else { "maximize" },
                                dc_intl::t(if expanded { "iTcuma" } else { "dcl9MQ" }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(view) = this.forums.get_mut(&id) {
                                    view.guide.expanded = !view.guide.expanded;
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            header_button("forum-guide-dismiss", "x_small", dc_intl::t("WAI6xu"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    hide_guide(id);
                                    cx.notify();
                                })),
                        ),
                )
                .when(expanded, |list| {
                    list.child(
                        div().mt(px(16.)).children(
                            steps
                                .iter()
                                .map(|step| self.guide_step(guild, channel, step, cx)),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    /// `stepContainer_LpNLOM`.
    fn guide_step(
        &self,
        guild: &Guild,
        channel: &Channel,
        step: &Step,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = channel.id;
        let guild_id = guild.id;
        let kind = step.kind;
        let (selector, title, text) = match kind {
            StepKind::Permissions => ("forum-step-permissions", "/Ax2gs", "gAIOfg"),
            StepKind::Guidelines => ("forum-step-guidelines", "UgJu1e", "3C6/G1"),
            StepKind::Tags => ("forum-step-tags", "xiBFCi", "wCv4Oz"),
            StepKind::DefaultReaction => ("forum-step-reaction", "QlyC9s", "+50LJg"),
            StepKind::FirstPost => ("forum-step-post", "6A0O64", "ysxcAw"),
        };
        let status = if step.warn {
            icon("standing_circle_error", 20., "--icon-feedback-critical").into_any_element()
        } else if step.done {
            div()
                .size(px(20.))
                .rounded_full()
                .bg(color("--status-positive-background"))
                .flex()
                .items_center()
                .justify_center()
                .child(icon("checkmark_large", 12., "--white"))
                .into_any_element()
        } else {
            div()
                .size(px(20.))
                .rounded_full()
                .border_2()
                .border_color(color("--interactive-text-default"))
                .into_any_element()
        };
        let text = if kind == StepKind::FirstPost {
            // "See Examples" is a link inside the sentence.
            div()
                .flex()
                .flex_wrap()
                .children(
                    dc_intl::format_runs(text, &[])
                        .into_iter()
                        .map(|(run, link)| match link {
                            Some(_) => div()
                                .id("forum-step-examples")
                                .debug_selector(|| "forum-step-examples".into())
                                .text_color(color("--text-link"))
                                .hover(|link| link.underline())
                                .child(run)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_forum_demo(Some(guild_id), false, cx);
                                }))
                                .into_any_element(),
                            // A flex row drops the space at the end of its text.
                            None => div()
                                .mr(px(4.))
                                .child(run.trim_end().to_owned())
                                .into_any_element(),
                        }),
                )
                .into_any_element()
        } else {
            div().child(dc_intl::t(text)).into_any_element()
        };
        let roles = (kind == StepKind::Permissions)
            .then(|| posting_roles(guild, channel))
            .filter(|roles| !roles.is_empty())
            .map(|roles| {
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .children(roles.into_iter().map(|role| role_pill(guild, role)))
            });
        div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .mt(px(8.))
            .px(px(18.))
            .py(px(12.))
            .rounded(px(8.))
            .bg(super::super::settings::client_theme::solid("--background-base-lower"))
            .hover(|step| step.bg(color("--background-mod-normal")))
            .cursor_pointer()
            .flex()
            .items_start()
            .child(div().mt(px(10.)).flex_none().child(status))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .ml(px(16.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color(if step.done {
                                "--text-default"
                            } else {
                                "--text-strong"
                            }))
                            .when(step.done, |title| title.opacity(0.5))
                            .child(dc_intl::t(title)),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .when(step.done, |text| text.opacity(0.5))
                            .child(text),
                    )
                    .children(roles),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex_none()
                    .child(icon("plugin_chevron_right", 16., "--text-default")),
            )
            .on_click(cx.listener(move |this, _, window, cx| match kind {
                StepKind::Permissions => this.open_forum_post_perms(guild_id, id, cx),
                StepKind::Guidelines => this.open_channel_settings(id, window, cx),
                StepKind::Tags => {
                    this.open_channel_settings(id, window, cx);
                    this.open_forum_tag_editor(id, None, String::new(), None, None, false, cx);
                }
                StepKind::DefaultReaction => this.open_forum_default_reaction(id, cx),
                StepKind::FirstPost => this.open_forum_post(id, window, cx),
            }))
            .into_any_element()
    }
}

/// `rolePill_LpNLOM`: the role's dot and name.
fn role_pill(guild: &Guild, role: Id) -> AnyElement {
    let name = guild.roles.get(&role).cloned().unwrap_or_default();
    div()
        .px(px(6.))
        .py(px(4.))
        .rounded(px(4.))
        .border_1()
        .border_color(color("--border-subtle"))
        .bg(super::super::settings::client_theme::solid("--background-base-lowest"))
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(px(14.))
        .line_height(px(20.))
        .child(div().flex_none().size(px(8.)).rounded_full().bg(role_dot(guild, role)))
        .child(div().min_w_0().child(SharedString::from(name)))
        .into_any_element()
}

/// The role's colour, or the grey of a role without one.
pub(in crate::ui) fn role_dot(guild: &Guild, role: Id) -> gpui::Rgba {
    match guild.role_info.get(&role).map(|info| info.color) {
        Some(value) if value != 0 => rgba((value << 8) | 0xff),
        _ => rgba(0xc4c9ceff),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::forums::tests::make_channel;
    use dc_state::permissions::Overwrite;

    fn forum(overwrites: Vec<Overwrite>) -> Channel {
        let kind = dc_state::ChannelKind::Other(15);
        let mut forum = make_channel(20, kind, "help", None);
        forum.overwrites = overwrites;
        forum
    }

    fn guild() -> Guild {
        Guild {
            id: 1,
            roles: [(1, "@everyone"), (2, "Members"), (3, "Admins"), (4, "Muted")]
                .map(|(id, name)| (id, name.to_owned()))
                .into(),
            role_permissions: [
                (1, VIEW_CHANNEL | SEND_MESSAGES),
                (2, 0),
                (3, ADMINISTRATOR),
                (4, 0),
            ]
            .into(),
            ..Guild::default()
        }
    }

    fn overwrite(id: Id, allow: u64, deny: u64) -> Overwrite {
        Overwrite {
            id,
            kind: 0,
            allow,
            deny,
        }
    }

    #[test]
    fn the_rows_under_the_posts_follow_the_permission_and_the_page() {
        let posts = || vec![ForumRow::Header, ForumRow::Card(5)];
        let rows = |below| {
            let mut rows = posts();
            push_below(&mut rows, below);
            rows
        };
        assert_eq!(rows(below(true, false, None)), posts());
        assert_eq!(
            rows(below(true, false, Some(2)))[2..],
            [ForumRow::Loading(0), ForumRow::Loading(1)]
        );
        assert_eq!(
            rows(below(false, false, Some(2))),
            [ForumRow::Header, ForumRow::Card(5), ForumRow::NoHistory]
        );
        assert_eq!(
            rows(below(false, true, None)),
            [ForumRow::Header, ForumRow::NoSearch]
        );
        assert_eq!(loading_rows(false, 790., 0.), 5);
        assert_eq!(loading_rows(false, 100., 0.), 0);
        assert!(loading_rows(true, 800., 320.) >= 2);
    }

    #[test]
    fn the_first_step_is_done_when_everyone_may_post() {
        let guild = guild();
        let open = forum(vec![overwrite(4, 0, SEND_MESSAGES)]);
        assert_eq!(posting_roles(&guild, &open), [1]);
        let first = |forum: &Channel| guide_steps(&guild, forum, false).remove(0);
        assert!(first(&open).done && !first(&open).warn);

        // Closed to everyone, open to one role.
        let some = forum(vec![
            overwrite(1, 0, SEND_MESSAGES),
            overwrite(2, SEND_MESSAGES, 0),
        ]);
        assert_eq!(posting_roles(&guild, &some), [2]);
        assert!(!first(&some).done && first(&some).warn);

        // A hidden forum asks for the view permission as well.
        let private = forum(vec![
            overwrite(1, 0, VIEW_CHANNEL),
            overwrite(2, SEND_MESSAGES, 0),
        ]);
        assert_eq!(
            post_permission(&guild, &private),
            VIEW_CHANNEL | SEND_MESSAGES
        );
        assert!(posting_roles(&guild, &private).is_empty());
        assert!(!first(&private).done && !first(&private).warn);
    }

    #[test]
    fn a_forum_has_the_list_for_its_first_fifteen_days() {
        let now = 1_797_000_000_000_i64;
        let made = |days: i64| ((now - days * 86_400_000 - 1_420_070_400_000) as u64) << 22;
        assert!(guide_age_ok(made(1), now));
        assert!(guide_age_ok(made(14), now));
        assert!(!guide_age_ok(made(16), now));
    }

    #[test]
    fn the_messages_of_the_empty_forum_and_the_notice_are_filled() {
        assert_eq!(
            dc_intl::format("lvPci0", &[("numTags", Arg::Num(2.))]),
            "There are no posts with these tags yet!"
        );
        assert_eq!(
            dc_intl::format("YtsXFD", &[("channelName", "help".into())]),
            "What do you want to post about in #help?"
        );
        let runs = dc_intl::format_runs("TycmzM", &[("channelName", "help".into())]);
        assert!(runs.iter().any(|(text, tag)| text.contains("help") && tag.is_some()));
    }
}
