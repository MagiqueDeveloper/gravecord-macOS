//! The members table of the Members view and of Server Settings > Members (module 920360, `_DC2Jmc` with the headers of
//! `_JHplLf`): the select box, the member with their server tag, two dates, the join method, the roles, the signals
//! and the row's two buttons.
//!
//! The official one is a `<table>` with `width: 100%` and automatic layout, whose cells ask for a share of it in
//! percent (`xsmallCol` 2, the name's `mediumCol` 22, `smallCol` 11, ...). [`column_widths`] is what that layout makes
//! of the shares, so the table is an element of its own ([`MembersTable`]): its cells are laid out once it has its
//! width. Measured in `design/dom/channel/member-safety-darker-cozy.json` and
//! `design/dom/settings/guild-members-darker-cozy.json`.
//!
//! Not drawn: the row of new members, the notice of a running bulk ban and the inviter in the join method's tooltip.

use dc_state::local_time::ToLocal as _;
use super::member_filters::FilterMenu;
use super::server_members::{
    JoinFilter, MANAGE_GUILD, MemberSignals, from_now, member_role_summary, member_safety_signals,
};
use super::settings::client_theme::solid;
use super::settings::measure_text;
use super::tooltip::{Body, Side, Tip};
use super::{Root, avatar_source, color, icon, role_gradient};
use dc_state::{Id, User, permissions};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Element, ElementId, Entity, FontWeight,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, SharedString, Style,
    Window, div, img, prelude::*, px, relative, size,
};
use serde_json::Value;
use std::rc::Rc;

/// The top (8px) and the bottom (16px) padding of `tableHeaderCellContainer_JHplLf`.
const HEADER_PADDING: f32 = 24.;
/// What the space at the end of a header's line may stand out.
const SPACE: f32 = 4.;
/// `max-width` of the text of `memberName_DC2Jmc` and `memberGlobalName_DC2Jmc`.
const NAME_MAX: f32 = 400.;
/// `max-width` of a role's name in the pill (module 417454).
const ROLE_MAX: f32 = 200.;

/// A column of the table: the share of the width its cells ask for, in percent, and the narrowest its contents get.
#[derive(Clone, Debug, PartialEq)]
struct Column {
    kind: Kind,
    share: f32,
    least: f32,
    /// The header's text on one line, and the room its icon takes beside it.
    label: f32,
    beside: f32,
    /// The widths of the pieces the text breaks into, each with the space after it.
    words: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Select,
    Name,
    MemberSince,
    JoinedDiscord,
    JoinMethod,
    Roles,
    Signals,
    Actions,
    /// The header row has one cell more than the others: no share, just its padding.
    Tail,
}

/// Which columns a table has, and how tall its rows are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    /// The settings page's (`compact_DC2Jmc`): cells 4px in instead of 8, so rows of 43px instead of 51.
    compact: bool,
    /// `canAccessBulkActions`: the select boxes.
    select: bool,
    /// Manage Server: the join methods, and the menus of the two dates.
    methods: bool,
    /// Manage Roles: Add Roles.
    add_roles: bool,
}

impl Shape {
    fn row_height(self) -> f32 {
        if self.compact { 43. } else { 51. }
    }

    fn pad(self) -> f32 {
        if self.compact { 4. } else { 8. }
    }

    /// The columns with their shares. The buttons' `fillCol` asks for all of the table, which is what the others leave.
    fn columns(self) -> Vec<(Kind, f32)> {
        let mut columns = Vec::with_capacity(9);
        if self.select {
            columns.push((Kind::Select, 2.));
        }
        columns.extend([
            (Kind::Name, 22.),
            (Kind::MemberSince, 11.),
            (Kind::JoinedDiscord, 11.),
        ]);
        if self.methods {
            columns.push((Kind::JoinMethod, 11.));
        }
        columns.extend([(Kind::Roles, 22.), (Kind::Signals, 11.)]);
        let taken: f32 = columns.iter().map(|(_, share)| share).sum();
        columns.extend([(Kind::Actions, 100. - taken), (Kind::Tail, 0.)]);
        columns
    }
}

/// The widths automatic table layout gives columns that ask for a percentage: each gets its share, or its least width
/// where that is more. Those add up to more than the table, so every column gives up the same part of what it has over
/// its least width. A table narrower than the least widths together is as wide as them.
fn column_widths(table: f32, columns: &[Column]) -> Vec<f32> {
    let asked: Vec<f32> = columns
        .iter()
        .map(|column| (table * column.share / 100.).max(column.least))
        .collect();
    let least: f32 = columns.iter().map(|column| column.least).sum();
    let over = asked.iter().sum::<f32>() - least;
    let part = if over > 0. {
        ((table - least) / over).clamp(0., 1.)
    } else {
        0.
    };
    columns
        .iter()
        .zip(asked)
        .map(|(column, asked)| column.least + (asked - column.least) * part)
        .collect()
}

/// The lines a header's text takes: a second where it does not fit, more where its words ask for them.
fn label_lines(column: &Column, room: f32) -> f32 {
    if column.label <= room + 0.01 {
        return 1.;
    }
    let (mut lines, mut used) = (1., 0.);
    for &word in &column.words {
        if used > 0. && used + word > room + SPACE {
            lines += 1.;
            used = 0.;
        }
        used += word;
    }
    f32::max(lines, 2.)
}

/// The header row: 8px over and 16px under the tallest cell, whose label breaks where it does not fit.
fn header_height(columns: &[Column], widths: &[f32]) -> f32 {
    let tallest = columns
        .iter()
        .zip(widths)
        .map(|(column, width)| match column.kind {
            Kind::Select => 20.,
            Kind::Tail | Kind::Actions => 0.,
            _ => 18. * label_lines(column, width - 16. - column.beside),
        })
        .fold(0., f32::max);
    HEADER_PADDING + tallest
}

/// The widest piece of `text` a line cannot be broken in: a word, or a part of one that ends in a hyphen.
fn widest_word(text: &str, size: f32, weight: f32, window: &mut Window) -> f32 {
    text.split(char::is_whitespace)
        .flat_map(|word| word.split_inclusive('-'))
        .map(|word| f32::from(measure_text(window, word, size, weight)))
        .fold(0., f32::max)
}

/// How a member came in, as its cell shows it (module 589935 `W`).
#[derive(Clone, Debug, PartialEq)]
enum Method {
    Unknown,
    /// Streamer Mode's Hide Invite Links.
    Hidden,
    Source {
        kind: u64,
        code: Option<String>,
        label: String,
        glyph: Option<&'static str>,
    },
}

/// The source of a member of the search: a code without a type is an invite (module 166233).
fn method(entry: &Value, hide_invites: bool) -> Method {
    let code = entry["source_invite_code"].as_str().map(str::to_owned);
    let kind = match entry["join_source_type"].as_u64().unwrap_or(0) {
        0 if code.is_some() => 5,
        kind => kind,
    };
    if hide_invites && (matches!(kind, 5 | 6) || kind == 7 && code.is_some()) {
        return Method::Hidden;
    }
    match super::mod_view::join_source_label(kind, entry) {
        Some((label, glyph)) => Method::Source {
            kind,
            code,
            label,
            glyph,
        },
        None => Method::Unknown,
    }
}

/// What a row shows.
struct Line {
    id: Id,
    user: User,
    name: String,
    username: String,
    roles: Vec<Id>,
    /// The highest role, and how many more there are.
    role: Option<Id>,
    more: usize,
    signals: MemberSignals,
    /// When they came to the server and to Discord, in seconds; `None` for a date the search did not have.
    member_since: Option<i64>,
    joined_discord: i64,
    timed_out_until: Option<i64>,
    method: Method,
    /// Whether the row can be selected for a bulk action.
    selectable: bool,
}

/// What the cells of every row are drawn with.
struct Look {
    guild: Id,
    shape: Shape,
    /// `selectedSort` is one the date column follows.
    by_member_since: bool,
    by_joined_discord: bool,
    now: i64,
}

fn seconds(at: Option<&str>) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at?)
        .ok()
        .map(|at| at.timestamp())
}

/// The date cells' tooltips: "Nov 8, 2026, 5:44 PM".
fn long_date(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|at| {
            let at = at.to_local();
            format!(
                "{}, {}",
                super::timestamps::date_words(at.date_naive(), "yMMMd"),
                super::timestamps::time_words(at.time())
            )
        })
        .unwrap_or_default()
}

/// `body-sm/medium`.
fn text(text: impl IntoElement, tint: &str) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(18.))
        .font_weight(FontWeight(500.))
        .text_color(color(tint))
        .child(text)
}

/// The 20px box of a row and of the header.
fn select_box(ticked: bool, disabled: bool) -> gpui::Div {
    div()
        .size(px(20.))
        .rounded(px(4.))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .map(|this| {
            if ticked {
                this.border_color(color("--control-primary-background-default"))
                    .bg(color("--control-primary-background-default"))
                    .child(icon("checkbox_check", 16., "--white"))
            } else {
                this.border_color(gpui::rgba(0x97979fa3))
                    .bg(gpui::rgba(0x00000014))
            }
        })
        .when(disabled, |this| this.opacity(0.45))
}

/// The table element: as wide as its container, or as its columns' least widths where those are more.
struct MembersTable {
    root: Entity<Root>,
    look: Look,
    lines: Vec<Line>,
}

impl MembersTable {
    /// The columns with the least widths of what is in them.
    fn columns(&self, window: &mut Window, cx: &App) -> Vec<Column> {
        let shape = self.look.shape;
        let guild = self.root.read(cx).stores.guild(self.look.guild);
        let pad = shape.pad() * 2.;
        // `filterIconButton_JHplLf`: 16px, 4px after the label.
        let dates = if shape.methods { 20. } else { 0. };
        let mut columns = Vec::with_capacity(9);
        for (kind, share) in shape.columns() {
            let (label, beside) = match kind {
                Kind::Name => (dc_intl::t("Es7n9c"), 0.),
                Kind::MemberSince => (dc_intl::t("xcKP1P"), dates),
                Kind::JoinedDiscord => (dc_intl::t("sPph4O"), dates),
                Kind::JoinMethod => (dc_intl::t("yn0w1+"), 20.),
                Kind::Roles => (dc_intl::t("2SZsWX"), 20.),
                Kind::Signals => (dc_intl::t("7V3759"), 20.),
                Kind::Select | Kind::Actions | Kind::Tail => ("", 0.),
            };
            let mut least = match kind {
                Kind::Select => 36.,
                Kind::Tail => 16.,
                // Two 28px buttons 8px apart.
                Kind::Actions => 64. + pad,
                _ => 16. + beside + widest_word(label, 14., 500., window),
            };
            for line in &self.lines {
                let inside = self.least_inside(kind, line, guild, window);
                if inside > 0. {
                    least = f32::max(least, inside + pad);
                }
            }
            columns.push(Column {
                kind,
                share,
                least,
                label: f32::from(measure_text(window, label, 14., 500.)),
                beside,
                words: label
                    .split_inclusive([' ', '-'])
                    .map(|word| f32::from(measure_text(window, word, 14., 500.)))
                    .collect(),
            });
        }
        columns
    }

    /// The narrowest a cell's contents get.
    fn least_inside(
        &self,
        kind: Kind,
        line: &Line,
        guild: Option<&dc_state::Guild>,
        window: &mut Window,
    ) -> f32 {
        let mut wide = |text: &str, size: f32, weight: f32| {
            f32::from(measure_text(window, text, size, weight))
        };
        match kind {
            Kind::Name => {
                let tag = line.user.tag.as_ref().map_or(0., |tag| {
                    let badge = if tag.badge.is_some() { 16. } else { 0. };
                    4. + 8. + badge + wide(&tag.tag, 12., 600.)
                });
                let username = wide(&line.username, 12., 400.);
                let name = widest_word(&line.name, 14., 500., window) + tag;
                40. + name.max(username).min(NAME_MAX)
            }
            Kind::MemberSince => line.member_since.map_or(0., |at| {
                widest_word(&from_now(self.look.now - at), 14., 500., window)
            }),
            Kind::JoinedDiscord => {
                let ago = from_now(self.look.now - line.joined_discord);
                widest_word(&ago, 14., 500., window)
            }
            Kind::JoinMethod => match &line.method {
                Method::Unknown => wide(dc_intl::t("yobFdm"), 14., 500.),
                Method::Hidden => wide(dc_intl::t("4upToT"), 14., 500.),
                Method::Source { label, glyph, .. } => {
                    8. + if glyph.is_some() { 16. } else { 0. } + wide(label, 14., 500.)
                }
            },
            Kind::Roles => {
                let boxes = usize::from(line.more > 0) + usize::from(self.look.shape.add_roles);
                let boxes = boxes as f32 * 28.;
                match line.role.zip(guild) {
                    Some((role, guild)) => {
                        let name = guild.roles.get(&role).map_or("", String::as_str);
                        let picture = if guild.role_icons.contains_key(&role) {
                            20.
                        } else {
                            0.
                        };
                        // 4px in on both sides, the circle with 4px around it, the text with 4px after it.
                        32. + picture + wide(name, 12., 500.).min(ROLE_MAX) + boxes
                    }
                    // The gap is only between boxes.
                    None => (boxes - 4.).max(0.),
                }
            }
            Kind::Signals => (line.signals.count() as f32 * 28. - 8.).max(0.),
            Kind::Select | Kind::Actions | Kind::Tail => 0.,
        }
    }
}

impl IntoElement for MembersTable {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for MembersTable {
    type RequestLayoutState = Rc<Vec<Column>>;
    type PrepaintState = AnyElement;

    fn id(&self) -> Option<ElementId> {
        Some("members-table".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let columns = Rc::new(self.columns(window, cx));
        let least = px(columns.iter().map(|column| column.least).sum());
        let rows = self.lines.len() as f32 * self.look.shape.row_height();
        let mut style = Style {
            flex_shrink: 0.,
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        style.min_size.width = least.into();
        let measured = columns.clone();
        let id = window.request_measured_layout(style, move |known, available, _, _| {
            let width = known
                .width
                .unwrap_or(match available.width {
                    AvailableSpace::Definite(width) => width,
                    _ => least,
                })
                .max(least);
            let widths = column_widths(f32::from(width), &measured);
            size(width, px(header_height(&measured, &widths) + rows))
        });
        (id, columns)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        columns: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let widths = column_widths(f32::from(bounds.size.width), columns);
        let header = header_height(columns, &widths);
        let cells: Vec<(Kind, f32)> = columns
            .iter()
            .map(|column| column.kind)
            .zip(widths)
            .collect();
        let mut table = self.root.update(cx, |root, cx| {
            root.members_table_cells(&self.look, &self.lines, &cells, header, cx)
        });
        let space = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::Definite(bounds.size.height),
        );
        table.layout_as_root(space, window, cx);
        table.prepaint_at(bounds.origin, window, cx);
        table
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        table: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        table.paint(window, cx);
    }
}

impl Root {
    /// The rows of the page of the search that shows.
    fn members_table_lines(&self, guild: Id, now: i64) -> Vec<Line> {
        let hide_invites = self.streamer_hides_invites();
        let known = self.stores.guild(guild);
        self.listed_members(guild)
            .iter()
            .filter_map(|entry| {
                let member = &entry["member"];
                let user = User::from_value(&member["user"])?;
                let id = user.id;
                // What the gateway has said about them is newer than the search's index.
                let stored = self.stores.members.get(guild, id);
                let roles = stored.map_or_else(
                    || super::server_members::listed_roles(entry),
                    |stored| stored.roles.clone(),
                );
                let nick = match stored {
                    Some(stored) => stored.shown_nick(),
                    None => member["nick"].as_str(),
                };
                let name = nick
                    .filter(|nick| !nick.is_empty())
                    .map_or_else(|| self.concealed_display_name(&user).0, str::to_owned);
                let (role, more) = known.map_or((None, 0), |known| {
                    member_role_summary(guild, &known.roles, &known.role_info, &roles)
                });
                let timed_out_until = seconds(match stored {
                    Some(stored) => stored.timeout_until.as_deref(),
                    None => member["communication_disabled_until"].as_str(),
                });
                let mut signals = member_safety_signals(entry, now);
                signals.timed_out = timed_out_until.is_some_and(|until| until > now);
                Some(Line {
                    id,
                    name,
                    username: self.profile_username(&user).0,
                    role,
                    more,
                    signals,
                    member_since: seconds(member["joined_at"].as_str()),
                    joined_discord: ((id >> 22) as i64 + 1_420_070_400_000) / 1000,
                    timed_out_until,
                    method: method(entry, hide_invites),
                    selectable: self.can_select_member(guild, id, &roles),
                    roles,
                    user,
                })
            })
            .collect()
    }

    /// The table, in the scroller it needs where its columns do not fit.
    pub(super) fn members_table(
        &self,
        guild: Id,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.members_state() else {
            return div().into_any_element();
        };
        let now = chrono::Utc::now().timestamp();
        let look = Look {
            guild,
            shape: Shape {
                compact,
                select: self.can_bulk_act(guild),
                methods: self.my_permission(guild, None, MANAGE_GUILD),
                add_roles: self.my_permission(guild, None, permissions::MANAGE_ROLES),
            },
            by_member_since: state.sort == 2,
            by_joined_discord: matches!(state.sort, 3 | 4),
            now,
        };
        div()
            .id("members-table-scroller")
            .w_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .flex()
            .items_start()
            .child(MembersTable {
                root: cx.entity(),
                look,
                lines: self.members_table_lines(guild, now),
            })
            .into_any_element()
    }

    /// The header and the rows, at the widths the table came to.
    fn members_table_cells(
        &self,
        look: &Look,
        lines: &[Line],
        cells: &[(Kind, f32)],
        header: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let guild = look.guild;
        let head = cells
            .iter()
            .map(|&(kind, width)| {
                let content = match kind {
                    Kind::Select => self.members_select_all(guild, lines, cx),
                    Kind::Name => text(dc_intl::t("Es7n9c"), "--text-default").into_any_element(),
                    Kind::MemberSince => {
                        self.members_filter_header(guild, FilterMenu::Joined, "xcKP1P", cx)
                    }
                    Kind::JoinedDiscord => {
                        self.members_filter_header(guild, FilterMenu::Account, "sPph4O", cx)
                    }
                    Kind::JoinMethod => self.members_join_header(guild, cx),
                    Kind::Roles => {
                        self.members_filter_header(guild, FilterMenu::Roles, "2SZsWX", cx)
                    }
                    Kind::Signals => {
                        self.members_filter_header(guild, FilterMenu::Signals, "7V3759", cx)
                    }
                    Kind::Actions | Kind::Tail => div().into_any_element(),
                };
                div()
                    .debug_selector(move || format!("members-head-{kind:?}"))
                    .w(px(width))
                    .h_full()
                    .flex_none()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(16.))
                    .flex()
                    .items_center()
                    // As wide as the column at the most, so that a label that does not fit breaks.
                    .child(
                        div()
                            .debug_selector(move || format!("members-label-{kind:?}"))
                            .min_w_0()
                            .child(content),
                    )
            })
            .collect::<Vec<_>>();
        let hovered = self.members_state().and_then(|state| state.hovered);
        let mut above = None;
        let rows = lines
            .iter()
            .map(|line| {
                // A line parts two rows, unless the pointer is on one of them.
                let parted = above.is_some_and(|above| {
                    hovered.is_none_or(|hovered| hovered != above && hovered != line.id)
                });
                above = Some(line.id);
                self.members_table_row(look, line, cells, parted, cx)
            })
            .collect::<Vec<_>>();
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(div().h(px(header)).flex_none().flex().children(head))
            .children(rows)
            .into_any_element()
    }

    /// The header's box: it selects the rows of the page that can be, or lets go of the selection when they all are.
    fn members_select_all(&self, guild: Id, lines: &[Line], cx: &mut Context<Self>) -> AnyElement {
        let page: Vec<Id> = lines
            .iter()
            .filter(|line| line.selectable)
            .map(|line| line.id)
            .collect();
        let all = self
            .members_state()
            .is_some_and(|state| page.iter().all(|id| state.selected_user_ids.contains(id)));
        if page.is_empty() {
            return self
                .with_tip(
                    "members-select-all",
                    Tip::text(dc_intl::t("tJEY0G"), Side::Top),
                    select_box(all, true),
                    cx,
                )
                .into_any_element();
        }
        div()
            .id("members-select-all")
            .cursor_pointer()
            .child(select_box(all, false))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.know_listed_members(guild, &page);
                if let Some(state) = this.members_state_mut() {
                    if all {
                        state.selected_user_ids.clear();
                    } else {
                        state.selected_user_ids.extend(&page);
                    }
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn members_table_row(
        &self,
        look: &Look,
        line: &Line,
        cells: &[(Kind, f32)],
        parted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (guild, id) = (look.guild, line.id);
        let group = SharedString::from(format!("members-row-{id}"));
        let columns = cells
            .iter()
            .filter(|(kind, _)| *kind != Kind::Tail)
            .map(|&(kind, width)| {
                let content = match kind {
                    Kind::Select => self.members_select_cell(guild, line, cx),
                    Kind::Name => self.members_name_cell(guild, line),
                    Kind::MemberSince => match line.member_since {
                        Some(at) => self.members_date_cell(
                            format!("members-since-{id}"),
                            at,
                            look.now,
                            look.by_member_since,
                            cx,
                        ),
                        None => div().into_any_element(),
                    },
                    Kind::JoinedDiscord => self.members_date_cell(
                        format!("members-joined-{id}"),
                        line.joined_discord,
                        look.now,
                        look.by_joined_discord,
                        cx,
                    ),
                    Kind::JoinMethod => self.members_method_cell(guild, line, cx),
                    Kind::Roles => self.members_roles_cell(look, line, &group, cx),
                    Kind::Signals => self.members_signals_cell(line, cx),
                    Kind::Actions => self.members_actions_cell(guild, line, cx),
                    Kind::Tail => div().into_any_element(),
                };
                let pad = if kind == Kind::Select {
                    8.
                } else {
                    look.shape.pad()
                };
                div()
                    .debug_selector(move || format!("members-cell-{kind:?}-{id}"))
                    .w(px(width))
                    .h_full()
                    .flex_none()
                    .px(px(pad))
                    .flex()
                    .items_center()
                    .when(kind == Kind::Actions, |this| this.justify_end())
                    .child(content)
            })
            .collect::<Vec<_>>();
        div()
            .id(group.clone())
            .group(group.clone())
            .relative()
            .h(px(look.shape.row_height()))
            .w_full()
            .flex_none()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|style| style.bg(color("--interactive-background-hover")))
            .flex()
            .children(columns)
            .when(parted, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(1.))
                        .bg(color("--border-subtle")),
                )
            })
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                let Some(state) = this.members_state_mut() else {
                    return;
                };
                if *inside {
                    state.hovered = Some(id);
                } else if state.hovered == Some(id) {
                    state.hovered = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.know_listed_member(guild, id);
                this.open_full_profile(id, window, cx);
                cx.notify();
            }))
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_listed_member_menu(guild, id, event.position, cx);
                }),
            )
            .into_any_element()
    }

    fn members_select_cell(&self, guild: Id, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let id = line.id;
        let ticked = self
            .members_state()
            .is_some_and(|state| state.selected_user_ids.contains(&id));
        let mark = div()
            .id(SharedString::from(format!("members-select-{id}")))
            .debug_selector(move || format!("members-select-{id}"))
            .child(select_box(ticked, !line.selectable));
        if !line.selectable {
            return self
                .with_tip(
                    format!("members-select-{id}"),
                    Tip::text(dc_intl::t("Se4c7+"), Side::Top),
                    mark.on_click(|_, _, cx| cx.stop_propagation()),
                    cx,
                )
                .into_any_element();
        }
        mark.cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                // Whether they can be banned is told from the roles the store has.
                this.know_listed_members(guild, &[id]);
                if let Some(state) = this.members_state_mut()
                    && !state.selected_user_ids.remove(&id)
                {
                    state.selected_user_ids.insert(id);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// `e0`: the avatar, the name in the role's colour with the server tag after it, and the username under them. The
    /// official cell breaks a name of several words where it does not fit; here it ends in an ellipsis.
    fn members_name_cell(&self, guild: Id, line: &Line) -> AnyElement {
        let id = line.id;
        let known = self.stores.guild(guild);
        let picture = self.images.get(&avatar_source(&line.user).0).cloned();
        let role_color = known.and_then(|known| known.role_color(&line.roles));
        let tint = if self.stores.members.get(guild, id).is_some() {
            self.guild_author_color_opt_in(Some(guild), id, true)
        } else {
            role_color
                .filter(|_| self.role_names_colored())
                .map(|rgb| self.custom_color(rgb))
        };
        let gradient = known.and_then(|known| known.role_gradient(&line.roles));
        let dot = role_color
            .filter(|_| self.role_dots_shown())
            .map(|rgb| match &gradient {
                Some(colors) => super::role_dot::dot_gradient(colors),
                None => super::role_dot::dot(rgb),
            });
        let name = match gradient.filter(|_| self.role_names_colored()) {
            Some(colors) => role_gradient::name(line.name.clone(), colors).into_any_element(),
            None => line.name.clone().into_any_element(),
        };
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(32.))
                    .flex_none()
                    .rounded_full()
                    .children(picture.map(|image| img(image).size(px(32.)).rounded_full())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(NAME_MAX))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .children(dot.map(|dot| dot.flex_none().mr(px(4.))))
                            .child(
                                text(name, "--text-default")
                                    .debug_selector(move || format!("members-name-{id}"))
                                    .min_w_0()
                                    .truncate()
                                    .when_some(tint, |this, tint| this.text_color(tint)),
                            )
                            .children(line.user.tag.as_ref().map(|tag| {
                                self.server_tag_chip(tag)
                                    .ml(px(4.))
                                    .debug_selector(move || format!("members-tag-{id}"))
                            })),
                    )
                    .child(
                        div()
                            .pt(px(1.))
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-default"))
                            .child(line.username.clone()),
                    ),
            )
            .into_any_element()
    }

    /// `tt` and `tl`: how long ago, in the brand colour when the table is sorted by it, with the date in a tooltip.
    fn members_date_cell(
        &self,
        key: String,
        at: i64,
        now: i64,
        sorted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tint = if sorted {
            "--text-brand"
        } else {
            "--text-default"
        };
        self.with_tip(
            key,
            Tip::body(Body::Text(long_date(at).into()), Side::Top),
            text(from_now(now - at), tint),
            cx,
        )
        .flex_shrink_1()
        .min_w_0()
        .into_any_element()
    }

    /// `W` of module 589935: the source in a pill that narrows the search to it.
    fn members_method_cell(&self, guild: Id, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let id = line.id;
        let (kind, code, label, glyph) = match &line.method {
            Method::Unknown | Method::Hidden => {
                let (shown, tip) = if line.method == Method::Hidden {
                    ("4upToT", "OrCp9h")
                } else {
                    ("yobFdm", "vu/MiQ")
                };
                return self
                    .with_tip(
                        format!("members-method-{id}"),
                        Tip::text(dc_intl::t(tip), Side::Top),
                        text(dc_intl::t(shown), "--text-muted"),
                        cx,
                    )
                    .into_any_element();
            }
            Method::Source {
                kind,
                code,
                label,
                glyph,
            } => (*kind, code.clone(), label.clone(), *glyph),
        };
        div()
            .id(SharedString::from(format!("members-method-{id}")))
            .h(px(18.))
            .px(px(4.))
            .rounded(px(4.))
            .bg(color("--background-mod-subtle"))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(4.))
            .children(glyph.map(|name| {
                // `robot_wTuOih`.
                let tint = if kind == 1 {
                    "--text-link"
                } else {
                    "--text-default"
                };
                icon(name, 12., tint)
            }))
            .child(text(label, "--text-default").whitespace_nowrap())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.pick_join_filter(guild, JoinFilter::source(kind, code.as_deref()), cx);
            }))
            .into_any_element()
    }

    /// `e6`: the highest role in its pill (module 950072 over 417454), `+N` for the others, whose click lists them all,
    /// and Add Roles while the pointer is on the row.
    fn members_roles_cell(
        &self,
        look: &Look,
        line: &Line,
        row: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (guild, id) = (look.guild, line.id);
        let Some(known) = self.stores.guild(guild) else {
            return div().into_any_element();
        };
        let square = |key: String| {
            div()
                .id(SharedString::from(key))
                .size(px(24.))
                .flex_none()
                .rounded(px(4.))
                .bg(solid("--background-base-lower"))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
        };
        let pill = line.role.map(|role| {
            let rgb = known.role_info.get(&role).map_or(0, |info| info.color);
            let tint = if rgb == 0 {
                color("--primary-300")
            } else {
                self.custom_color(rgb)
            };
            let circle = match known.role_colors_of(role) {
                Some(colors) => img(role_gradient::circle(&colors, 12, 1.))
                    .size(px(12.))
                    .into_any_element(),
                None => div()
                    .size(px(12.))
                    .rounded_full()
                    .bg(tint)
                    .into_any_element(),
            };
            div()
                .id(SharedString::from(format!("members-role-{id}")))
                .debug_selector(move || format!("members-role-{id}"))
                .min_w_0()
                .h(px(24.))
                .p(px(4.))
                .rounded(px(4.))
                .bg(gpui::Rgba {
                    a: tint.a * f32::from(0x27_u8) / 255.,
                    ..tint
                })
                .flex()
                .items_center()
                .child(div().flex_none().mx(px(4.)).child(circle))
                .children(
                    self.role_icon_art(known, role, 16.)
                        .map(|art| div().flex_none().mr(px(4.)).child(art)),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(ROLE_MAX))
                        .mr(px(4.))
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-default"))
                        .child(known.roles.get(&role).cloned().unwrap_or_default()),
                )
                .on_mouse_up(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                        if this.open_role_chip_menu(role, event.position, cx) {
                            cx.stop_propagation();
                        }
                    }),
                )
        });
        let more = (line.more > 0).then(|| {
            let names = role_names(known, &line.roles);
            self.with_tip(
                format!("members-more-roles-{id}"),
                Tip::text(dc_intl::t("DY6n4q"), Side::Top),
                square(format!("members-more-roles-{id}"))
                    .debug_selector(move || format!("members-more-roles-{id}"))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(format!("+{}", line.more))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_invite_roles_menu(event.position(), names.clone(), cx);
                        cx.notify();
                    })),
                cx,
            )
        });
        let add = look.shape.add_roles.then(|| {
            self.with_tip(
                format!("members-add-roles-{id}"),
                Tip::text(dc_intl::t("h3pSLR"), Side::Top),
                square(format!("members-add-roles-{id}"))
                    .child(icon("plus_small", 16., "--interactive-text-default"))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.know_listed_member(guild, id);
                        this.open_context_menu(
                            super::context_menu::Target::ModerationRoles { guild, user: id },
                            event.position(),
                            cx,
                        );
                        cx.notify();
                    })),
                cx,
            )
            .opacity(0.)
            .group_hover(row.clone(), |style| style.opacity(1.))
        });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .children(pill)
            .children(more)
            .children(add)
            .into_any_element()
    }

    /// `e7`: the safety signals, 20px each.
    fn members_signals_cell(&self, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let id = line.id;
        let shown = line.signals;
        let mut signals = Vec::new();
        if shown.unusual_dm {
            let tip = Body::Text(dc_intl::t("QrfVTp").into());
            signals.push(("mod_info_chat_warning", "--text-muted", tip));
        }
        if shown.timed_out {
            let left = line.timed_out_until.map_or_else(String::new, |until| {
                let now = chrono::Utc::now().timestamp_millis();
                super::mod_view::timeout_left(now, until * 1000)
            });
            let tip = Body::Text(format!("{}\n{left}", dc_intl::t("xfJP+u")).into());
            signals.push(("mod_info_clock_warning", "--text-feedback-critical", tip));
        }
        if shown.spammer {
            let tip = Body::Text(dc_intl::t("PK9FQ2").into());
            signals.push(("member_unusual_account", "--text-feedback-critical", tip));
        }
        if shown.quarantined {
            let tip = Body::Text(dc_intl::t("qOVbaX").into());
            signals.push(("member_chat_x", "--text-muted", tip));
        }
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(signals.into_iter().map(|(name, tint, tip)| {
                self.with_tip(
                    format!("members-signal-{name}-{id}"),
                    Tip::body(tip, Side::Top),
                    icon(name, 20., tint),
                    cx,
                )
            }))
            .into_any_element()
    }

    /// Open Mod View and More Options, 28px round buttons 8px apart.
    fn members_actions_cell(&self, guild: Id, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let id = line.id;
        let button = |key: String, name: &'static str| {
            div()
                .id(SharedString::from(key))
                .size(px(28.))
                .flex_none()
                .rounded_full()
                .bg(solid("--background-base-lower"))
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(name, 18., "--interactive-text-default"))
        };
        // Without access to Mod View the button is the profile's.
        let moderates = self.can_open_mod_view(guild);
        let (first, tip) = if moderates {
            ("member_mod_view", "nHfkf4")
        } else {
            ("app_page_user", "uTre2y")
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.with_tip(
                format!("members-view-{id}"),
                Tip::text(dc_intl::t(tip), Side::Top),
                button(format!("members-view-{id}"), first).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.know_listed_member(guild, id);
                        if moderates {
                            this.open_mod_view(guild, id, cx);
                        } else {
                            this.open_full_profile(id, window, cx);
                        }
                        cx.notify();
                    },
                )),
                cx,
            ))
            .child(self.with_tip(
                format!("members-options-{id}"),
                Tip::text(dc_intl::t("x8Nn4M"), Side::Top),
                button(format!("members-options-{id}"), "more_dots").on_click(cx.listener(
                    move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_listed_member_menu(guild, id, event.position(), cx);
                    },
                )),
                cx,
            ))
            .into_any_element()
    }

    /// The menu of a row (module 485304 with `showTransferOwnershipItem`).
    fn open_listed_member_menu(
        &mut self,
        guild: Id,
        user: Id,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.know_listed_member(guild, user);
        self.open_context_menu(
            super::context_menu::Target::ModerationUser {
                user,
                guild,
                channel: None,
                alert_id: None,
                show_transfer_ownership: true,
            },
            at,
            cx,
        );
        cx.notify();
    }
}

/// The names and colours of the roles somebody has, the highest first.
fn role_names(guild: &dc_state::Guild, roles: &[Id]) -> Vec<(String, u32)> {
    let mut held: Vec<Id> = roles
        .iter()
        .copied()
        .filter(|role| *role != guild.id && guild.roles.contains_key(role))
        .collect();
    held.sort_by_key(|role| {
        let position = guild.role_info.get(role).map_or(0, |info| info.position);
        (std::cmp::Reverse(position), *role)
    });
    held.iter()
        .map(|role| {
            (
                guild.roles.get(role).cloned().unwrap_or_default(),
                guild.role_info.get(role).map_or(0, |info| info.color),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FULL: Shape = Shape {
        compact: false,
        select: true,
        methods: true,
        add_roles: true,
    };

    /// The columns of `shape` with these least widths.
    fn columns(shape: Shape, least: &[f32]) -> Vec<Column> {
        let columns = shape.columns();
        assert_eq!(columns.len(), least.len());
        columns
            .into_iter()
            .zip(least)
            .map(|((kind, share), &least)| Column {
                kind,
                share,
                least,
                label: 0.,
                beside: 0.,
                words: Vec::new(),
            })
            .collect()
    }

    fn close(widths: &[f32], measured: &[f32]) {
        assert_eq!(widths.len(), measured.len());
        for (width, measured) in widths.iter().zip(measured) {
            assert!(
                (width - measured).abs() < 0.7,
                "{widths:?} against {measured:?}"
            );
        }
    }

    #[test]
    fn the_shares_add_up_to_the_table() {
        for select in [false, true] {
            for methods in [false, true] {
                let shape = Shape {
                    select,
                    methods,
                    ..FULL
                };
                let total: f32 = shape.columns().iter().map(|(_, share)| share).sum();
                assert_eq!(total, 100.);
            }
        }
    }

    /// The two measured tables: the least widths come from the widths of their texts, the columns from their cells.
    #[test]
    fn the_columns_come_out_as_the_official_table_has_them() {
        // `member-safety-darker-cozy.json`, 857px: the longest name is 61.8 wide, "Member" 50.8, "Discord" 45.98, the
        // code's pill 78.34, "Roles" 33.14 and "Signals" 43.11, with 24px for the filter icon and its gap.
        let page = columns(
            FULL,
            &[36., 117.8, 90.8, 85.98, 94.34, 73.14, 83.11, 80., 16.],
        );
        let measured = [36., 177.38, 93.69, 92.89, 94.34, 169.5, 92.42, 84.73, 16.05];
        close(&column_widths(857., &page), &measured);
        // `guild-members-darker-cozy.json`, 928px: the cells are 4px in, the longest name 64.95 and "Method" 47.28.
        let settings = columns(
            Shape {
                compact: true,
                ..FULL
            },
            &[36., 112.95, 90.8, 85.98, 87.28, 73.14, 83.11, 72., 16.],
        );
        let measured = [36., 194.75, 100.5, 100., 100.12, 190.23, 99.7, 90.64, 16.05];
        close(&column_widths(928., &settings), &measured);
    }

    #[test]
    fn a_wide_table_gives_every_column_more_and_a_narrow_one_its_least() {
        let least = [36., 117.8, 86.8, 82., 94.3, 73.1, 79.1, 80., 16.];
        let columns = columns(FULL, &least);
        for table in [700., 857., 1100., 1531., 2400.] {
            let widths = column_widths(table, &columns);
            let total: f32 = widths.iter().sum();
            assert!((total - table).abs() < 0.1, "{total} in {table}");
        }
        // At 1531 a 22 percent column has about twice the width of an 11 percent one, and three times what it had.
        let wide = column_widths(1531., &columns);
        assert!((wide[1] - 331.).abs() < 3., "{wide:?}");
        assert!((wide[2] - 166.).abs() < 3., "{wide:?}");
        assert!((wide[5] - 331.).abs() < 3., "{wide:?}");
        // Narrower than what the contents need, the table keeps their widths and scrolls.
        assert_eq!(column_widths(500., &columns), least);
    }

    #[test]
    fn the_header_is_one_line_taller_where_a_label_breaks() {
        let mut one = columns(FULL, &[36., 100., 90., 90., 90., 90., 90., 80., 16.]);
        one[2].label = 88.;
        one[2].beside = 20.;
        let widths = |since: f32| [36., 200., since, 100., 100., 200., 100., 90., 16.];
        assert_eq!(header_height(&one, &widths(100.)), 60.);
        assert_eq!(header_height(&one, &widths(124.)), 44.);
        // Without the select boxes the labels alone are the row.
        assert_eq!(header_height(&one[1..], &widths(124.)[1..]), 42.);
    }

    #[test]
    fn a_header_of_long_words_takes_a_line_for_each() {
        let mut all = columns(FULL, &[36., 100., 90., 90., 90., 90., 90., 80., 16.]);
        // "Присъедини се към Discord".
        all[3].label = 197.;
        all[3].beside = 20.;
        all[3].words = vec![88., 20., 30., 59.];
        let widths = |joined: f32| [36., 200., 100., joined, 100., 200., 100., 90., 16.];
        assert_eq!(header_height(&all, &widths(121.)), HEADER_PADDING + 54.);
        assert_eq!(header_height(&all, &widths(146.)), HEADER_PADDING + 36.);
        assert_eq!(header_height(&all, &widths(233.)), 44.);
    }

    #[test]
    fn the_join_method_reads_like_the_cell() {
        let source = |entry: Value| match method(&entry, false) {
            Method::Source { kind, label, .. } => Some((kind, label)),
            _ => None,
        };
        // A code without a type is an invite.
        assert_eq!(
            source(json!({"join_source_type": 0, "source_invite_code": "uBEeuET"})),
            Some((5, "uBEeuET".to_owned()))
        );
        assert_eq!(
            source(json!({"join_source_type": 6, "source_invite_code": "gf"})),
            Some((6, "gf".to_owned()))
        );
        assert_eq!(
            source(json!({"join_source_type": 3})),
            Some((3, "Server Discovery".to_owned()))
        );
        assert_eq!(
            source(json!({"join_source_type": 7, "source_invite_code": "ab"})),
            Some((7, "Manual Verification (ab)".to_owned()))
        );
        assert_eq!(method(&json!({}), false), Method::Unknown);
        // Streamer Mode hides the codes, and nothing else.
        let invite = json!({"join_source_type": 5, "source_invite_code": "uBEeuET"});
        assert_eq!(method(&invite, true), Method::Hidden);
        assert!(matches!(
            method(&json!({"join_source_type": 3}), true),
            Method::Source { kind: 3, .. }
        ));
    }
}

#[cfg(feature = "capture")]
mod demo;
#[cfg(all(test, feature = "capture"))]
pub(super) mod window_tests;
