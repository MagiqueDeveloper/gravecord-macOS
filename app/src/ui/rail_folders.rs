//! Server folders in the rail and dragging servers to reorder them (`FolderItem` 283001, the guild drop targets 531053,
//! `SortedGuildStore` 711014, stylesheet classes `folder*_RTMSuZ`, `*_nL08_v`, `dragInner_OkKLIP`). Geometry is read
//! from the captures under `design/golden/windows/rail` and `design/dom/rail`; what no capture shows (the animation
//! timings, unread marks on a closed folder, a drop into an existing folder) comes from the modules and is marked.

use super::motion::{self, Ease, css};
use super::tooltip::{Active, Body, Tip};
use super::{Root, color, icon, unread_badges};
use dc_state::Id;
use dc_state::folders::{Folder, Item};
use gpui::{
    AnyElement, Bounds, Context, DragMoveEvent, FontWeight, Image, IntoElement, MouseButton,
    Pixels, Render, Rgba, SharedString, Window, canvas, div, img, prelude::*, px,
};
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// `--guildbar-avatar-size` and `--guildbar-folder-size` (40/48 in all densities while
/// `.refresh-fast-follow-avatars` is disabled in module 534409).
pub(super) const AVATAR: f32 = 40.;
pub(super) const FOLDER: f32 = 48.;

/// `--custom-guild-list-padding` (`var(--space-md)`): 12 / 16 / 20, or derived from the theme's rail width.
fn rail_padding() -> f32 {
    if super::theme_layout().and_then(|l| l.shell.rail_width).is_some() {
        ((rail_width() - AVATAR) / 2.).max(0.)
    } else {
        super::current_density().rail_padding()
    }
}

/// `--custom-guild-list-width` (`AVATAR + 2 * rail_padding`): 64 / 72 / 80, or the theme's override.
fn rail_width() -> f32 {
    super::themed_rail_width()
}

/// Keep culling, hit tests and drop targets in list order. A reversed row
/// uses the negative x axis so "before" stays before the target.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Down,
    Across,
    Reverse,
}

fn flow() -> Flow {
    match super::horizontal_rail() {
        Some(list) if list.reversed => Flow::Reverse,
        Some(_) => Flow::Across,
        None => Flow::Down,
    }
}

impl Flow {
    fn horizontal(self) -> bool {
        self != Self::Down
    }

    fn start(self, bounds: Bounds<Pixels>) -> f32 {
        f32::from(match self {
            Self::Down => bounds.top(),
            Self::Across => bounds.left(),
            Self::Reverse => -bounds.right(),
        })
    }

    fn length(self, bounds: Bounds<Pixels>) -> f32 {
        f32::from(if self.horizontal() {
            bounds.size.width
        } else {
            bounds.size.height
        })
    }

    fn end(self, bounds: Bounds<Pixels>) -> f32 {
        self.start(bounds) + self.length(bounds)
    }

    /// Wheel events update the handle before layout clamps it. Cull against
    /// the position layout will draw, even after a delta larger than the list.
    fn scrolled(self, offset: gpui::Point<Pixels>, max: gpui::Point<Pixels>) -> f32 {
        let x = (-offset.x).clamp(px(0.), max.x);
        f32::from(match self {
            Self::Down => (-offset.y).clamp(px(0.), max.y),
            Self::Across => x,
            Self::Reverse => -x,
        })
    }

    fn drag_point(self, bounds: Bounds<Pixels>, point: gpui::Point<Pixels>) -> (f32, f32) {
        match self {
            Self::Down => (f32::from(point.x - bounds.left()), f32::from(point.y)),
            Self::Across => (f32::from(point.y - bounds.top()), f32::from(point.x)),
            Self::Reverse => (f32::from(point.y - bounds.top()), -f32::from(point.x)),
        }
    }

    fn space(self, length: f32) -> gpui::Div {
        let width = rail_width();
        if self.horizontal() {
            div().w(px(length)).h(px(width))
        } else {
            div().w(px(width)).h(px(length))
        }
    }

    fn before(self, element: gpui::Div, length: f32) -> gpui::Div {
        match self {
            Self::Down => element.mt(px(length)),
            Self::Across => element.ml(px(length)),
            Self::Reverse => element.mr(px(length)),
        }
    }

    fn line(self, end: bool) -> gpui::Div {
        let line = div().absolute();
        match (self, end) {
            (Self::Down, false) => line.left(px(4.)).top(px(-6.)),
            (Self::Down, true) => line.left(px(4.)).bottom_0(),
            (Self::Across, false) => line.top(px(4.)).left(px(-6.)),
            (Self::Across, true) => line.top(px(4.)).right_0(),
            (Self::Reverse, false) => line.top(px(4.)).right(px(-6.)),
            (Self::Reverse, true) => line.top(px(4.)).left_0(),
        }
    }
}

/// The 40px icon and all of its badges remain upright on either axis.
pub(in crate::ui) fn tile() -> gpui::Div {
    div()
        .relative()
        .w(px(if flow().horizontal() {
            AVATAR
        } else {
            rail_width()
        }))
        .h(px(AVATAR))
        .flex_none()
        .flex()
        .justify_center()
}

pub(super) fn marker(length: f32) -> gpui::Div {
    let center = px((AVATAR - length) / 2.);
    let pad = rail_padding();
    let marker = div().absolute();
    match super::horizontal_rail() {
        Some(list) if list.bottom => marker
            .left(center)
            .top(px(-pad))
            .w(px(length))
            .h(px(4.))
            .rounded_b(px(4.)),
        Some(_) => marker
            .left(center)
            .top(px(AVATAR + pad - 4.))
            .w(px(length))
            .h(px(4.))
            .rounded_t(px(4.)),
        None => marker
            .left_0()
            .top(center)
            .w(px(4.))
            .h(px(length))
            .rounded_r(px(4.)),
    }
}

/// Capture only: every server counts as unread without mentions (the dot beside a closed folder).
#[cfg(feature = "capture")]
static CAPTURE_UNREAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The gap between the rail's rows, and between the servers of an open folder.
pub(super) const GAP: f32 = 8.;

thread_local! {
    /// Where the first row of `rail_entries` starts in the rail's scrolled content, as last laid out.
    static ENTRIES_TOP: std::cell::Cell<Option<(Flow, f32)>> = const { std::cell::Cell::new(None) };
    /// Last observed viewport length of the rail scroller, so layout/resize refreshes the rail mentions pills.
    static LAST_RAIL_VIEW: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
    /// The part of the rows the last build of the rail made (`Root::rail_near`).
    static BUILT: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// The servers far from view whose pill and badge were at rest since the rail was last built for a change, and
    /// whether each has high-importance mentions.
    static AT_REST: RefCell<HashMap<Id, bool>> = RefCell::new(HashMap::new());
}

/// The part of the rail's rows that is built, from the top of the first row: the view and a quarter of it on either
/// side, about three rows at least. Every scroll builds the rail again, so the margin only has to cover what moves
/// between a build and its layout. `entries_top` is where the rows start in the scrolled content, `scrolled` how far
/// that is scrolled.
fn near_span(entries_top: f32, scrolled: f32, view: f32) -> (f32, f32) {
    let top = scrolled - entries_top;
    let margin = (view / 4.).max(3. * (AVATAR + GAP));
    (top - margin, top + view + margin)
}

/// Whether the rows in view, by where they were laid out, reach out of the part that was built.
fn outgrown(built: Option<(f32, f32)>, start: f32, scrolled: f32, view: f32) -> bool {
    let top = scrolled - start;
    built.is_some_and(|(from, to)| top < from - 0.5 || top + view > to + 0.5)
}

/// Whether a row of `height` at `top` lies outside the built part (everything is built when there is none).
fn is_far(near: Option<(f32, f32)>, top: f32, height: f32) -> bool {
    near.is_some_and(|(from, to)| top + height < from || top > to)
}

/// Server tiles in a row that are far from view: they take one empty box of their height and gaps.
#[derive(Default)]
struct FarRun {
    tiles: usize,
    /// The margin over the first tile, when the run starts with the first server of a folder.
    lead: f32,
}

impl FarRun {
    fn add(&mut self, lead: f32) {
        if self.tiles == 0 {
            self.lead = lead;
        }
        self.tiles += 1;
    }

    /// The height the run's tiles take with the gaps between them, and the margin over it.
    fn take(&mut self) -> Option<(f32, f32)> {
        let run = std::mem::take(self);
        (run.tiles > 0).then(|| {
            let tiles = run.tiles as f32;
            (tiles * AVATAR + (tiles - 1.) * GAP, run.lead)
        })
    }

    fn flush(&mut self, out: &mut Vec<AnyElement>) {
        if let Some((height, lead)) = self.take() {
            let axis = flow();
            out.push(
                axis.before(axis.space(height), lead)
                    .flex_none()
                    .into_any_element(),
            );
        }
    }
}

/// `FOLDER_ITEM_ANIMATION_DURATION` (module 319060) and `--custom-folder-item-animation-duration` (150ms).
const FOLDER_MS: f64 = 150.;
/// The persisted `ExpandedGuildFolderStore` (`persistKey`, module 383394).
const EXPANDED_KEY: &str = "ExpandedGuildFolderStore";

/// What is being dragged: a server or a folder. The drag image is the item's own icon.
#[derive(Clone)]
pub(super) struct RailDrag {
    pub id: Id,
    pub folder: bool,
    pub image: Option<Arc<Image>>,
    pub label: SharedString,
}

struct Ghost {
    drag: RailDrag,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let size = if self.drag.folder { FOLDER } else { AVATAR };
        let radius = folder_radius_or(12.);
        let tile = div()
            .size(px(size))
            .rounded(px(radius))
            .overflow_hidden()
            .opacity(0.7)
            .flex()
            .items_center()
            .justify_center()
            .bg(color("--background-mod-subtle"));
        match &self.drag.image {
            Some(image) => tile.child(img(image.clone()).size(px(size)).rounded(px(radius))),
            None => tile
                .text_size(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-default"))
                .child(self.drag.label.clone()),
        }
    }
}

/// Where a drop would land. Each is one of the transparent targets of the capture (`target_nL08_v`,
/// `centerTarget_nL08_v`, `folderTarget_nL08_v`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Over {
    /// The upper target of a row: dropped there, the source goes above it.
    Above(Id),
    /// The lower target of a root row: combine into it (a folder is made around a lone server).
    Center(Id),
    /// The 24px target at the end of an open folder: append to the folder.
    FolderEnd(Id),
    /// The target over the Add a Server tile: below the last root item.
    BelowLast(Id),
}

#[derive(Default)]
pub(super) struct State {
    /// The item being dragged, once the drag has moved.
    pub drag: Option<(Id, bool)>,
    pub over: Option<Over>,
    pub menu: Option<super::rail_folder_menu::FolderMenu>,
    pub settings: Option<super::rail_folder_menu::FolderSettings>,
    loaded: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Where the rows were painted, for the drop targets
// ---------------------------------------------------------------------------------------------------------------

/// One painted row: an item of the rail (a root server, a folder header, a server inside a folder).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowRect {
    pub id: Id,
    pub folder: bool,
    pub parent: Option<Id>,
    pub top: f32,
    pub height: f32,
}

#[derive(Default)]
struct Frame {
    rows: Vec<RowRect>,
    /// (folder, bottom of its group) of every open folder, in order.
    ends: Vec<(Id, f32)>,
    /// Top of the Add a Server tile.
    add_top: Option<f32>,
    last_root: Option<Id>,
    /// Left edge of BetterFolders' column; the rail has none.
    left: Option<f32>,
}

thread_local! {
    static FRAME: RefCell<Frame> = RefCell::default();
    /// The rows of BetterFolders' column (`plugin_hooks/better_folders.rs`), drawn apart from the rail.
    static COLUMN: RefCell<Frame> = RefCell::default();
}

/// Which list a row is drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    Rail,
    Column,
}

fn with_frame(lane: Lane, f: impl FnOnce(&mut Frame)) {
    match lane {
        Lane::Rail => FRAME.with(|frame| f(&mut frame.borrow_mut())),
        Lane::Column => COLUMN.with(|frame| f(&mut frame.borrow_mut())),
    }
}

fn record(lane: Lane, row: RowRect) {
    with_frame(lane, |frame| frame.rows.push(row));
}

/// Forgets the column's rows: before it is built again, and when it is not drawn.
pub(super) fn clear_column() {
    with_frame(Lane::Column, |frame| *frame = Frame::default());
}

/// A part of the column a drag needs to know the place of.
#[derive(Clone, Copy)]
pub(super) enum ColumnPart {
    Column,
    Header(Id),
    Group(Id),
}

/// Laid over that part, it notes where the part was painted.
pub(super) fn column_probe(part: ColumnPart) -> impl IntoElement {
    canvas(
        move |bounds: Bounds<Pixels>, _, _| {
            with_frame(Lane::Column, |frame| match part {
                ColumnPart::Column => frame.left = Some(f32::from(bounds.left())),
                ColumnPart::Header(id) => frame.rows.push(RowRect {
                    id,
                    folder: true,
                    parent: None,
                    top: f32::from(bounds.top()),
                    height: f32::from(bounds.size.height),
                }),
                ColumnPart::Group(id) => frame.ends.push((id, f32::from(bounds.bottom()))),
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The target in the column at a point of the window; `None` when the point is not over the column.
fn column_target(frame: &Frame, source: (Id, bool), x: f32, y: f32) -> Option<Option<Over>> {
    let x = x - frame.left?;
    if !(0. ..rail_width()).contains(&x) {
        return None;
    }
    let header = |id: Id| frame.rows.iter().any(|row| row.folder && row.id == id);
    Some(
        target_at(frame, source, x, y)
            // The whole icon of a folder means "into this folder": its place among the servers is the rail's.
            .map(|over| match over {
                Over::Above(id) if header(id) => Over::Center(id),
                over => over,
            })
            .filter(|over| can_drop(source, *over, &frame.rows)),
    )
}

/// A zone of the transparent drop layer, `y0..y1` from the top of the window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Zone {
    y0: f32,
    y1: f32,
    x1: f32,
    over: Over,
}

/// The wrappers `wrapper_nL08_v`: `top: -16px; bottom: -4px` around every row, halved into the upper and the lower
/// target for a root row (a row inside a folder has the upper one only), then the open folders' end targets, then
/// the one over Add a Server. Later zones lie over earlier ones, as the later elements of the page do.
fn zones(frame: &Frame) -> Vec<Zone> {
    let width = rail_width();
    let mut out = Vec::new();
    let mut ended = 0;
    for (index, row) in frame.rows.iter().enumerate() {
        let (y0, y1) = (row.top - 16., row.top + row.height + 4.);
        if row.parent.is_none() {
            let mid = (y0 + y1) / 2.;
            out.push(Zone {
                y0,
                y1: mid,
                x1: width,
                over: Over::Above(row.id),
            });
            out.push(Zone {
                y0: mid,
                y1,
                x1: width,
                over: Over::Center(row.id),
            });
        } else {
            out.push(Zone {
                y0,
                y1,
                x1: width,
                over: Over::Above(row.id),
            });
        }
        // The end target of a folder comes after its last child.
        let next_parent = frame.rows.get(index + 1).map(|next| next.parent);
        if let Some(parent) = row.parent
            && next_parent != Some(Some(parent))
            && let Some((_, bottom)) = frame.ends.iter().find(|(folder, _)| *folder == parent)
        {
            out.push(Zone {
                y0: bottom - 24.,
                y1: *bottom,
                x1: width,
                over: Over::FolderEnd(parent),
            });
            ended += 1;
        }
    }
    let _ = ended;
    if let (Some(top), Some(last)) = (frame.add_top, frame.last_root) {
        out.push(Zone {
            y0: top - 16.,
            y1: top + AVATAR + 4.,
            x1: width - 8.,
            over: Over::BelowLast(last),
        });
    }
    out
}

/// What may be dropped where (`canDrop`, module 531053 `p`): never on itself; a folder is not combined and never
/// goes inside a folder; only a server joins a folder.
fn can_drop(source: (Id, bool), over: Over, rows: &[RowRect]) -> bool {
    let (id, folder) = source;
    let row_of = |target: Id| rows.iter().find(|row| row.id == target);
    match over {
        Over::Above(target) | Over::BelowLast(target) => {
            target != id && (!folder || row_of(target).is_none_or(|row| row.parent.is_none()))
        }
        Over::Center(target) => target != id && !folder,
        Over::FolderEnd(target) => target != id && !folder,
    }
}

/// The target the pointer is over, for a drag of `source`.
fn target_at(frame: &Frame, source: (Id, bool), x: f32, y: f32) -> Option<Over> {
    zones(frame)
        .into_iter()
        .rev()
        .find(|zone| {
            x >= 0.
                && x < zone.x1
                && y >= zone.y0
                && y < zone.y1
                && can_drop(source, zone.over, &frame.rows)
        })
        .map(|zone| zone.over)
}

/// `moveById(source, target, below, combine)` arguments of a drop (module 531053 `p`).
pub(super) fn drop_move(source: Id, over: Over) -> (Id, Id, bool, bool) {
    match over {
        Over::Above(target) => (source, target, false, false),
        Over::BelowLast(target) => (source, target, true, false),
        Over::Center(target) | Over::FolderEnd(target) => (source, target, true, true),
    }
}

/// The request that saves the order and the folders: `PATCH /users/@me/settings-proto/1` with the `guild_folders`
/// message (module 817281 `um` through `updateAsync`, module 594061).
pub(super) fn guild_folders_request(patch: &str) -> Option<crate::net::Request> {
    (!patch.is_empty()).then(|| crate::net::Request::Rest {
        key: None,
        method: reqwest::Method::PATCH,
        route: "/users/@me/settings-proto/1".to_owned(),
        body: Some(json!({"settings": patch})),
    })
}

pub(super) fn folder_color(value: Option<u64>) -> Option<Rgba> {
    value.map(|value| gpui::rgb(value as u32))
}

pub(super) fn with_alpha(mut colour: Rgba, alpha: f32) -> Rgba {
    colour.a = alpha;
    colour
}

impl Root {
    /// Once a frame: the open folders come back from the previous run, and a finished drag clears its marks.
    pub(super) fn rail_folders_frame(&mut self, cx: &mut Context<Self>) {
        if !self.rail_folders.loaded && !self.stores.guilds.is_empty() {
            self.rail_folders.loaded = true;
            let ids: Vec<u64> = crate::storage::get(EXPANDED_KEY)
                .and_then(|value| value["expandedFolders"].as_array().cloned())
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_u64())
                .collect();
            self.stores.folders.restore_expanded(ids);
        }
        if self.rail_folders.drag.is_some() && !cx.has_active_drag() {
            self.rail_folders.drag = None;
            self.rail_folders.over = None;
        }
    }

    fn save_expanded(&self) {
        let ids: Vec<u64> = self.stores.folders.expanded().collect();
        crate::storage::set(EXPANDED_KEY, json!({ "expandedFolders": ids }));
    }

    /// `toggleGuildFolderExpand`.
    pub(super) fn toggle_folder(&mut self, folder: Id, cx: &mut Context<Self>) {
        self.stores.folders.toggle_expanded(folder);
        // Not in the pinned client: BetterFolders' Close Others (`plugin_hooks/better_folders.rs`).
        self.better_folders_toggled(folder);
        self.save_expanded();
        cx.notify();
    }

    /// `collapseAllFolders` (the menu's Close All Folders).
    pub(super) fn collapse_all_folders(&mut self, cx: &mut Context<Self>) {
        if self.stores.folders.collapse_all() {
            self.save_expanded();
        }
        cx.notify();
    }

    /// Sends the settings write (the harness runs keep it off: `GRAVECORD_NO_SETTINGS_WRITE`). Empty until the
    /// account's settings have arrived.
    pub(super) fn send_rail_patch(&mut self, patch: String) {
        if let Some(request) = guild_folders_request(&patch) {
            let _ = self.requests.send(request);
        }
    }

    /// Writes the tree as it is now to the account's settings (`updateAsync("guildFolders", ...)`).
    pub(super) fn commit_rail(&mut self, cx: &mut Context<Self>) {
        let patch = self.stores.commit_guild_folders();
        self.send_rail_patch(patch);
        cx.notify();
    }

    /// "Move to... First in List / Last in List" of a server's menu (module 865815 `moveFirst`, `moveLast`).
    pub(super) fn move_guild(
        &mut self,
        id: Id,
        placement: dc_state::folders::Placement,
        cx: &mut Context<Self>,
    ) {
        let patch = self.stores.move_guild(id, placement);
        self.send_rail_patch(patch);
        cx.notify();
    }

    /// The drop of a drag: the move, then the write.
    fn rail_drop(&mut self, source: Id, over: Over, cx: &mut Context<Self>) {
        let (source, target, below, combine) = drop_move(source, over);
        if self
            .stores
            .folders
            .move_by_id(source, target, below, combine)
        {
            // A folder that was just made around a server opens: the official client leaves it closed.
            self.commit_rail(cx);
        }
        self.rail_folders.drag = None;
        self.rail_folders.over = None;
        self.save_expanded();
        cx.notify();
    }

    /// The rail's server entries: root servers and folders, in order.
    /// Marks where the rows of `rail_entries` start: laid over the separator that precedes them.
    pub(super) fn rail_entries_probe(&self) -> impl IntoElement {
        let scroll = self.rail_scroll.clone();
        canvas(
            move |bounds: Bounds<Pixels>, window, cx| {
                let axis = flow();
                let view = axis.length(scroll.bounds());
                let start = axis.end(bounds) - axis.start(scroll.bounds())
                    + axis.scrolled(scroll.offset(), scroll.max_offset());
                let next_start = start + GAP;
                let changed = ENTRIES_TOP.get().is_none_or(|(old_axis, old_start)| {
                    old_axis != axis || (old_start - next_start).abs() > 0.5
                }) || (LAST_RAIL_VIEW.get() - view).abs() > 0.5;
                ENTRIES_TOP.set(Some((axis, next_start)));
                LAST_RAIL_VIEW.set(view);
                let scrolled = axis.scrolled(scroll.offset(), scroll.max_offset());
                // While a tile grows in, the rows move with every frame, and the next one reads where they start.
                let changed = changed && !motion::redraws(window.current_view())
                    || outgrown(BUILT.get(), next_start, scrolled, view);
                if changed && view > 1. && !super::regions::move_kinds(cx, &[super::regions::Kind::Rail]) {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The part of the rail's rows to build (`near_span`); `None` builds them all: before the first layout, while
    /// a row is dragged (every row is a drop target) and while the keyboard moves through the rows.
    fn rail_near(&self) -> Option<(f32, f32)> {
        if self.rail_folders.drag.is_some() || self.keyboard_mode() {
            return None;
        }
        #[cfg(feature = "capture")]
        if crate::perf::legacy("rail") {
            return None;
        }
        let axis = flow();
        let view = axis.length(self.rail_scroll.bounds());
        let (_, start) = ENTRIES_TOP
            .get()
            .filter(|(old, _)| *old == axis && view > 1.)?;
        Some(near_span(
            start,
            axis.scrolled(self.rail_scroll.offset(), self.rail_scroll.max_offset()),
            view,
        ))
    }

    /// What building the tile of a server does besides drawing it, for a tile far from view: its icon stays asked
    /// for, and its pill and mention badge keep their place in their transitions. Returns whether the guild has
    /// high-importance mentions (`GuildReadStateStore`, module 458294).
    fn rail_item_far(&self, guild: &dc_state::Guild) -> bool {
        let id = guild.id;
        // While the rail only moves, a row at rest stays as it is.
        if super::regions::only_moves()
            && let Some(mentioned) = AT_REST.with(|rows| rows.borrow().get(&id).copied())
        {
            return mentioned;
        }
        if self.images.get(&format!("guild:{id}")).is_none()
            && let Some(hash) = guild.icon.as_deref()
        {
            self.images
                .want(format!("guild:{id}"), super::guild_icon_url(id, hash));
        }
        let selected = self.guild == Some(id) && !self.in_favorites();
        let counts = self.guild_rail_counts_as(guild, false);
        let row_key = format!("guild-{id}");
        // Not drawn: they move by the clock and ask for no frame.
        let hovered = motion::unseen(|| {
            let hovered = motion::hovered(motion::rail::hover_key(&row_key));
            motion::rail::pill_pose(
                &row_key,
                motion::rail::Mark::of(selected, hovered, counts.unread),
            );
            motion::badges::frame_with_tone(
                motion::key(&("rail-badge", id)),
                counts.mentions,
                counts.high_mentions == 0,
            );
            hovered
        });
        let mentioned = counts.high_mentions > 0;
        if !hovered && !motion::unseen_moved() {
            AT_REST.with(|rows| rows.borrow_mut().insert(id, mentioned));
        }
        mentioned
    }

    pub(super) fn rail_entries_with_mentions(
        &self,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, (Option<f32>, Option<f32>)) {
        FRAME.with(|frame| *frame.borrow_mut() = Frame::default());
        if !super::regions::only_moves() {
            AT_REST.with(|rows| rows.borrow_mut().clear());
        }
        let roots = self.stores.folders.roots();
        FRAME.with(|frame| {
            frame.borrow_mut().last_root = roots.last().map(Item::id);
        });
        let axis = flow();
        let (entries_top, mut scan) = if axis == Flow::Down
            && let Some((_, start)) = ENTRIES_TOP.get().filter(|(old, _)| *old == Flow::Down)
        {
            let view = f32::from(self.rail_scroll.bounds().size.height);
            let max_scroll = f32::from(self.rail_scroll.max_offset().y).max(0.);
            let scroll_top = (-f32::from(self.rail_scroll.offset().y)).clamp(0., max_scroll);
            let mut scan = super::rail_mentions::RailMentionsScan::new(
                scroll_top,
                view,
                max_scroll,
                super::rail_mentions::RailMetrics::for_density(self.ui_density()),
            );
            scan.visit_home_dms(self.has_rail_dm_mentions());
            (start, scan)
        } else {
            (0., super::rail_mentions::RailMentionsScan::inactive())
        };
        let near = self.rail_near();
        BUILT.set(near);
        // The top of the next row, from the top of the first.
        let mut top = 0.;
        let mut far = FarRun::default();
        let mut out: Vec<AnyElement> = Vec::new();
        for item in roots {
            match item {
                Item::Guild(id) => {
                    if self.is_rail_guild_hidden(*id) {
                        continue;
                    }
                    if let Some(guild) = self.stores.guild(*id) {
                        if is_far(near, top, AVATAR) {
                            let mentioned = self.rail_item_far(guild);
                            scan.visit_row(entries_top + top, AVATAR, mentioned);
                            far.add(0.);
                        } else {
                            let counts = self.guild_rail_counts(guild);
                            scan.visit_row(entries_top + top, AVATAR, counts.high_mentions > 0);
                            far.flush(&mut out);
                            out.push(self.rail_draggable(
                                Lane::Rail,
                                *id,
                                false,
                                None,
                                AVATAR,
                                cx,
                                |this, cx| {
                                    this.rail_item_with_counts(guild, counts, cx)
                                        .into_any_element()
                                },
                            ));
                        }
                        top += AVATAR + GAP;
                    }
                }
                Item::Folder(folder) => {
                    if self.is_rail_folder_hidden(folder) {
                        continue;
                    }
                    far.flush(&mut out);
                    let (group, height) =
                        self.rail_folder(folder, near, top, entries_top, &mut scan, cx);
                    out.push(group);
                    top += height + GAP;
                }
            }
        }
        far.flush(&mut out);
        // The target over Add a Server: it sits in the rail's flow with no height, so the tile after it keeps its place.
        out.push(self.rail_below_last(cx));
        (out, scan.finish())
    }

    fn rail_below_last(&self, _cx: &mut Context<Self>) -> AnyElement {
        let last = self.stores.folders.roots().last().map(Item::id);
        let line = (last.is_some() && self.rail_folders.over == last.map(Over::BelowLast))
            .then(|| drop_line(4., rail_width() - 8. - 8.));
        flow()
            .space(0.)
            .relative()
            .flex_none()
            // The flex gap that follows is the Add tile's own; this marker takes none.
            .map(|node| match flow() {
                Flow::Down => node.mb(px(-GAP)),
                Flow::Across => node.mr(px(-GAP)),
                Flow::Reverse => node.ml(px(-GAP)),
            })
            .child(
                canvas(
                    |bounds, _, _| {
                        FRAME.with(|frame| {
                            frame.borrow_mut().add_top = Some(flow().start(bounds));
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(line.map(|line| flow().line(false).child(line)))
            .into_any_element()
    }

    /// One row of the rail as a drag source and a drop target. While it is the item being dragged its place shows the
    /// dashed placeholder (`dragInner_OkKLIP`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn rail_draggable(
        &self,
        lane: Lane,
        id: Id,
        folder: bool,
        parent: Option<Id>,
        height: f32,
        cx: &mut Context<Self>,
        body: impl FnOnce(&Self, &mut Context<Self>) -> AnyElement,
    ) -> AnyElement {
        let dragging = self.rail_folders.drag == Some((id, folder));
        let guild = (!folder).then(|| self.stores.guild(id)).flatten();
        let image = (!folder)
            .then(|| self.images.get(&format!("guild:{id}")).cloned())
            .flatten();
        if image.is_none()
            && let Some(hash) = guild.and_then(|guild| guild.icon.as_deref())
        {
            self.images
                .want(format!("guild:{id}"), super::guild_icon_url(id, hash));
        }
        let drag = RailDrag {
            id,
            folder,
            image,
            label: guild
                .map(|guild| guild.acronym())
                .unwrap_or_default()
                .into(),
        };
        let over = self.rail_folders.over;
        let combine = over == Some(Over::Center(id));
        let axis = flow();
        let mut row = axis
            .space(height)
            .id(SharedString::from(format!("rail-row-{id}")))
            .relative()
            .flex_none()
            .when(axis.horizontal(), |v| {
                v.flex().items_center().justify_center()
            })
            .on_drag(drag, |drag, _, _, cx| {
                cx.new(|_| Ghost { drag: drag.clone() })
            })
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| {
                        record(lane, RowRect {
                            id,
                            folder,
                            parent,
                            top: axis.start(bounds),
                            height: axis.length(bounds),
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        row = if dragging {
            row.child(placeholder(folder))
        } else if combine && !folder {
            row.child(self.combine_preview(id))
        } else {
            row.child(body(self, cx))
        };
        if over == Some(Over::Above(id)) {
            row = row.child(axis.line(false).child(drop_line(4., rail_width() - 8.)));
        }
        if combine {
            row = row.child(
                div()
                    .absolute()
                    .left(px(4.))
                    .top(px(12.))
                    .size(px(16.))
                    .rounded_full()
                    .bg(color("--status-positive"))
                    .shadow(vec![gpui::BoxShadow {
                        color: with_alpha(color("--opacity-black-28"), 0.28).into(),
                        offset: gpui::point(px(0.), px(0.)),
                        blur_radius: px(3.),
                        spread_radius: px(0.),
                        inset: false,
                    }]),
            );
        }
        row.into_any_element()
    }

    /// A server another is held over to make a folder: drawn as the folder it would be, one mini icon in a small
    /// folder preview (`folderHeaderSmall`, `folderDragPreview_RTMSuZ`).
    fn combine_preview(&self, id: Id) -> AnyElement {
        div()
            .w(px(if flow().horizontal() {
                AVATAR
            } else {
                rail_width()
            }))
            .h(px(AVATAR))
            .flex()
            .justify_center()
            .child(
                div()
                    .size(px(AVATAR))
                    .rounded(px(folder_radius_or(12.)))
                    .bg(color("--background-mod-subtle"))
                    .p(px(3.))
                    .child(self.mini(id, 16., 0, 10.)),
            )
            .into_any_element()
    }

    /// A mini server icon of a folder preview: `corner` is its quarter of the 2x2 grid (the rounded one is the
    /// outer corner: 13px at 19px, 10px at 16px; the others 4px).
    fn mini(&self, id: Id, size: f32, corner: usize, outer: f32) -> AnyElement {
        let inner = folder_radius_or(4.);
        let outer = folder_radius_or(outer);
        let radii = |tile: gpui::Div| {
            let tile = tile.rounded(px(inner));
            match corner {
                0 => tile.rounded_tl(px(outer)),
                1 => tile.rounded_tr(px(outer)),
                2 => tile.rounded_bl(px(outer)),
                _ => tile.rounded_br(px(outer)),
            }
        };
        let tile = radii(div().size(px(size)).flex_none().overflow_hidden());
        match self.stores.guild(id) {
            Some(guild) => match self.images.get(&format!("guild:{id}")) {
                Some(image) => tile
                    .child(
                        img(image.clone())
                            .size(px(size))
                            .rounded(px(inner))
                            .map_corner(corner, outer),
                    )
                    .into_any_element(),
                None => {
                    if let Some(hash) = guild.icon.as_deref() {
                        self.images
                            .want(format!("guild:{id}"), super::guild_icon_url(id, hash));
                    }
                    tile
                        .bg(color("--background-base-lower"))
                        .flex()
                        .items_center()
                        .justify_center()
                        // `.acronym_qqAqr1` at the mini size: 10px over a 20px line.
                        .text_size(px(10.))
                        .line_height(px(20.))
                        .text_color(color("--text-default"))
                        .child(guild.acronym())
                        .into_any_element()
                }
            },
            // An unknown server: the red error tile (`folderPreviewGuildIconError`).
            None => tile
                .bg(color("--background-feedback-mod-critical"))
                .into_any_element(),
        }
    }

    /// The default folder name: its servers' names in order (`defaultFolderName`).
    pub(super) fn folder_label(&self, folder: &Folder) -> String {
        match folder.name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => name.to_owned(),
            None => folder
                .guilds
                .iter()
                .filter_map(|id| self.stores.guild(*id))
                .map(|guild| guild.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// An open or closed folder: the header row (the pill, the folder button) and, below, its servers.
    /// The folder's group and its height. `top` is where it starts among the rows; its servers outside `near` are
    /// not built (`rail_entries`).
    fn rail_folder(
        &self,
        folder: &Folder,
        near: Option<(f32, f32)>,
        top: f32,
        entries_top: f32,
        scan: &mut super::rail_mentions::RailMentionsScan,
        cx: &mut Context<Self>,
    ) -> (AnyElement, f32) {
        let id = folder.id;
        // Not in the pinned client: BetterFolders moves an open folder's servers out (`plugin_hooks/better_folders.rs`).
        let (expanded, listed) = Self::better_folders_rail(self.stores.folders.is_expanded(id));
        let dragging = self.rail_folders.drag == Some((id, true));
        let selected = self
            .guild
            .is_some_and(|guild| folder.guilds.contains(&guild));
        let tint = folder_color(folder.color);
        let (mut unread, mut mentions, mut high, mut visible_high) = (false, 0u64, 0u64, 0u64);
        for guild in folder.guilds.iter().filter_map(|id| self.stores.guild(*id)) {
            let counts = self.guild_rail_counts(guild);
            unread |= counts.unread;
            #[cfg(feature = "capture")]
            {
                unread |= CAPTURE_UNREAD.load(std::sync::atomic::Ordering::Relaxed);
            }
            mentions += counts.mentions;
            high += counts.high_mentions;
            if !self.is_rail_guild_hidden(guild.id) {
                visible_high += counts.high_mentions;
            }
        }
        let row_key = format!("folder-{id}");
        let grow = motion::value(
            motion::key(&("folder-height", id)),
            f32::from(listed),
            css(FOLDER_MS, Ease::Linear),
        );
        let slide = if super::plugin_hooks::plain_folder_icon::is_enabled() {
            1.
        } else {
            motion::value(
                motion::key(&("folder-slide", id)),
                f32::from(expanded),
                css(FOLDER_MS, Ease::EaseOut),
            )
        };
        let n = folder.guilds.len() as f32;
        let label = self.folder_label(folder);
        let over = self.rail_folders.over;
        let header = self.rail_draggable(Lane::Rail, id, true, None, FOLDER, cx, |this, cx| {
            this.folder_header(
                folder,
                expanded,
                slide,
                tint,
                selected,
                (unread, mentions, high),
                &row_key,
                &label,
                cx,
            )
        });
        let hovered_over = over == Some(Over::Center(id)) || over == Some(Over::FolderEnd(id));
        let axis = flow();
        let width = rail_width();
        let folder_size = super::current_density().rail_folder_size();
        let folder_inset = (width - folder_size) / 2.;
        let mut group = div()
            .relative()
            .flex_none()
            .flex()
            .map(|v| match axis {
                Flow::Down => v.w(px(width)).flex_col(),
                Flow::Across => v.h(px(width)).flex_row(),
                Flow::Reverse => v.h(px(width)).flex_row_reverse(),
            })
            .child(header);
        // The strip behind an open folder (`folderGroupBackground_RTMSuZ`): not drawn while the folder is dragged.
        if !dragging && (expanded || grow > 0.) {
            let height = FOLDER + n * FOLDER * grow;
            let positive = hovered_over && expanded;
            let strip = div()
                .absolute()
                .when_else(
                    axis.horizontal(),
                    |v| v.top(px(folder_inset)).left_0().h(px(FOLDER)).w(px(height)),
                    |v| v.left(px(folder_inset)).top_0().w(px(FOLDER)).h(px(height)),
                )
                .rounded(px(16.))
                .border_1()
                .border_color(if positive {
                    color("--status-positive")
                } else {
                    color("--border-muted")
                })
                .bg(if positive {
                    color("--opacity-green-28")
                } else {
                    // `color-mix(in srgb, var(--custom-folder-color), transparent 85%)`.
                    tint.map_or(color("--background-mod-subtle"), |tint| {
                        with_alpha(tint, 0.15)
                    })
                })
                .opacity(motion::value(
                    motion::key(&("folder-strip", id)),
                    f32::from(expanded),
                    css(FOLDER_MS, Ease::EaseOut),
                ));
            group = group.child(strip);
        }
        let mut height = FOLDER;
        let scan_children = listed && !dragging && grow > 0.;
        if scan_children {
            scan.visit_row(entries_top + top, FOLDER, false);
        } else {
            scan.visit_row(entries_top + top, FOLDER, visible_high > 0);
        }
        if !dragging && grow > 0. {
            height += n * FOLDER * grow;
            // While the folder opens or closes its servers move: they are all built.
            let near = near.filter(|_| grow == 1.);
            let mut child_top = top + FOLDER;
            let mut far = FarRun::default();
            let mut children: Vec<AnyElement> = Vec::new();
            for (index, guild_id) in folder
                .guilds
                .iter()
                .filter(|guild_id| !self.is_rail_guild_hidden(**guild_id))
                .enumerate()
            {
                let Some(guild) = self.stores.guild(*guild_id) else {
                    continue;
                };
                // `.folderGuildsList>:first-child { margin-top: calc(var(--space-xs) - var(--custom-folder-padding)) }`.
                let lead = if index == 0 { 4. } else { 0. };
                child_top += lead;
                if is_far(near, child_top, AVATAR) {
                    let mentioned = self.rail_item_far(guild);
                    if scan_children {
                        scan.visit_row(entries_top + child_top, AVATAR, mentioned);
                    }
                    far.add(lead);
                } else {
                    let counts = self.guild_rail_counts(guild);
                    if scan_children {
                        scan.visit_row(entries_top + child_top, AVATAR, counts.high_mentions > 0);
                    }
                    far.flush(&mut children);
                    let child =
                        self.rail_draggable(Lane::Rail, *guild_id, false, Some(id), AVATAR, cx, |this, cx| {
                            this.rail_item_with_counts(guild, counts, cx)
                                .into_any_element()
                        });
                    children.push(if index == 0 {
                        axis.before(div(), 4.)
                            .flex_none()
                            .child(child)
                            .into_any_element()
                    } else {
                        child
                    });
                }
                child_top += AVATAR + GAP;
            }
            far.flush(&mut children);
            group = group.child(
                axis.space(n * FOLDER * grow)
                    .flex_none()
                    .overflow_hidden()
                    .flex()
                    .map(|v| match axis {
                        Flow::Down => v.flex_col(),
                        Flow::Across => v.flex_row(),
                        Flow::Reverse => v.flex_row_reverse(),
                    })
                    .gap(px(GAP))
                    .children(children),
            );
        }
        if expanded && !dragging {
            // With BetterFolders the end of the folder is in its column.
            let bottom_line = listed && over == Some(Over::FolderEnd(id));
            group = group
                .child(
                    canvas(
                        move |bounds: Bounds<Pixels>, _, _| {
                            FRAME.with(|frame| {
                                frame.borrow_mut().ends.push((id, axis.end(bounds)));
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .children(
                    bottom_line.then(|| axis.line(true).child(drop_line(4., rail_width() - 8.))),
                );
        }
        (group.into_any_element(), height)
    }

    #[allow(clippy::too_many_arguments)]
    fn folder_header(
        &self,
        folder: &Folder,
        expanded: bool,
        slide: f32,
        tint: Option<Rgba>,
        selected: bool,
        marks: (bool, u64, u64),
        row_key: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = folder.id;
        let (unread, mentions, high) = marks;
        let hovered_over = self.rail_folders.over == Some(Over::Center(id));
        // The icon half and the preview half of `folderButtonContent_RTMSuZ` slide over the 48px window, 150ms
        // ease-out: the preview shows while closed, the icon while open.
        let folder_radius = folder_radius_or(12.);
        let folder_outer_radius = folder_radius_or(16.);
        let icon_half = div().flex_none().size(px(FOLDER)).p(px(4.)).child(
            div()
                .id(SharedString::from(format!("folder-icon-{id}")))
                .size(px(AVATAR))
                .rounded(px(folder_radius))
                .flex()
                .items_center()
                .justify_center()
                .text_color(tint.unwrap_or_else(|| color("--background-brand")))
                .hover(|style| style.bg(color("--background-mod-subtle")))
                .child(
                    icon("clips_folder", 18., "--background-brand")
                        .text_color(tint.unwrap_or_else(|| color("--background-brand"))),
                ),
        );
        let minis = folder.guilds.iter().take(4).enumerate();
        let preview = mini_grid(minis.map(|(index, id)| self.mini(*id, 19., index, 13.)));
        let preview_half = if let Some((image, size_pct, solid)) = self.custom_folder_icon(id, cx) {
            let icon_px = AVATAR * (size_pct as f32 / 100.0);
            div()
                .flex_none()
                .size(px(FOLDER))
                .p(px(4.))
                .rounded(px(folder_outer_radius))
                // An icon may be up to twice the tile.
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .bg(tint.map_or_else(|| color(motion::rail::tile_token()), |tint| {
                    if solid { tint } else { with_alpha(tint, 0.4) }
                }))
                .child(
                    img(image)
                        .flex_none()
                        .size(px(icon_px))
                        .rounded(px(folder_radius_or(8.))),
                )
        } else {
            div()
                .flex_none()
                .size(px(FOLDER))
                .p(px(4.))
                .rounded(px(folder_outer_radius))
                // `color-mix(in srgb, var(--custom-folder-color), transparent 60%)`.
                .bg(tint.map_or_else(|| color(motion::rail::tile_token()), |tint| {
                    with_alpha(tint, 0.4)
                }))
                .child(preview)
        };
        let content = div()
            .absolute()
            .left(px(0.))
            .top(px(-FOLDER * (1. - slide)))
            .w(px(FOLDER))
            .h(px(FOLDER * 2.))
            .flex()
            .flex_col()
            .child(icon_half)
            .child(preview_half);
        let mut button = div()
            .id(SharedString::from(format!("folder-{id}")))
            .relative()
            .size(px(FOLDER))
            .rounded(px(folder_radius))
            .overflow_hidden()
            .cursor_pointer()
            .child(content)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(id, cx)))
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    this.open_folder_menu(id, event.position, cx);
                    cx.stop_propagation();
                }),
            );
        if hovered_over && !expanded {
            // `[data-drop-hovering=true]:not(.isExpanded) .folderHeader`: green wash and outline.
            button = button
                .bg(color("--opacity-green-28"))
                .border_1()
                .border_color(color("--status-positive"));
        }
        let button = self.group_stop(
            button,
            "rail",
            super::keyboard::Nav::List,
            row_key,
            selected,
            cx,
        );
        // Closed, the pill shows for the folder (an open folder's pill is `disabled`); selected when a server in it is.
        let pill = (!expanded).then(|| {
            div()
                .absolute()
                .left(px(if flow().horizontal() { 4. } else { 0. }))
                .top(px(4.))
                .w(px(4.))
                .h(px(AVATAR))
                .child(motion::rail::pill(row_key, selected, unread))
        });
        let folder_badge_right = rail_padding() - 6.;
        let badge = unread_badges::animated_rail_number(
            motion::key(&("folder-badge", id)),
            if expanded { 0 } else { mentions },
            high == 0,
            None,
        )
        .map(|badge| {
            badge.right(px(if flow().horizontal() {
                -2.
            } else {
                folder_badge_right
            }))
        });
        let upper_badge = (!expanded)
            .then(|| super::unread_dms::guild_media_badge(self.folder_media_state(&folder.guilds)))
            .flatten()
            .map(|(glyph, bg)| {
                super::unread_dms::render_rail_upper_badge(glyph, bg, folder_badge_right)
            });
        div()
            .relative()
            .w(px(if flow().horizontal() {
                FOLDER
            } else {
                rail_width()
            }))
            .h(px(FOLDER))
            .flex_none()
            .flex()
            .justify_center()
            .children(pill)
            .child(motion::hover_probe(motion::rail::hover_key(row_key)))
            .child(self.with_tip(
                format!("folder-{id}"),
                Tip::rail(Body::Heading(label.to_owned().into())),
                button,
                cx,
            ))
            .children(badge)
            .children(upper_badge)
            .into_any_element()
    }

    /// Drag moves over the rail: which target the pointer is over.
    pub(super) fn rail_drag_moved(
        &mut self,
        event: &DragMoveEvent<RailDrag>,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx).clone();
        let source = (drag.id, drag.folder);
        let at = event.event.position;
        let (cross, along) = flow().drag_point(self.rail_scroll.bounds(), at);
        let column = COLUMN.with(|frame| {
            column_target(&frame.borrow(), source, f32::from(at.x), f32::from(at.y))
        });
        let over = column.unwrap_or_else(|| {
            FRAME.with(|frame| target_at(&frame.borrow(), source, cross, along))
        });
        if self.rail_folders.drag != Some(source) || self.rail_folders.over != over {
            self.rail_folders.drag = Some(source);
            self.rail_folders.over = over;
            // The pointer stays on the server it would join, so its tooltip is open (capture: drag-combine).
            self.tip = match over {
                Some(Over::Center(id)) if self.stores.folders.folder(id).is_none() => {
                    let key = format!("guild-{id}");
                    let anchor = self.tip_anchors.borrow().get(key.as_str()).copied();
                    let name = self.stores.guild(id).map(|guild| guild.name.clone());
                    anchor.zip(name).map(|(mut anchor, name)| {
                        // The capture's tooltip sits 9.5px lower than the one of a plain hover.
                        anchor.origin.y += px(9.5);
                        Active::new(key.into(), Tip::rail(Body::Heading(name.into())), anchor)
                    })
                }
                _ => None,
            };
            cx.notify();
        }
    }

    /// The drop on the rail.
    pub(super) fn rail_dropped(&mut self, drag: &RailDrag, cx: &mut Context<Self>) {
        match self.rail_folders.over {
            Some(over) => self.rail_drop(drag.id, over, cx),
            None => {
                self.rail_folders.drag = None;
                cx.notify();
            }
        }
    }
}

fn placeholder(folder: bool) -> AnyElement {
    let size = if folder { FOLDER } else { AVATAR };
    div()
        .w(px(if flow().horizontal() {
            size
        } else {
            rail_width()
        }))
        .h(px(size))
        .flex()
        .justify_center()
        .child(
            div()
                .size(px(size))
                .rounded(px(12.))
                .border_1()
                .border_dashed()
                .border_color(color("--border-subtle"))
                .bg(color("--background-mod-normal")),
        )
        .into_any_element()
}

/// The green line of an upper target (`.target.dragOver:before`): 4px, 2px corners, a soft shadow.
pub(super) fn drop_line(height: f32, width: f32) -> gpui::Div {
    let (height, width) = if flow().horizontal() {
        (width, height)
    } else {
        (height, width)
    };
    div()
        .w(px(width))
        .h(px(height))
        .rounded(px(2.))
        .bg(color("--status-positive"))
        .shadow(vec![gpui::BoxShadow {
            color: with_alpha(color("--opacity-black-28"), 0.28).into(),
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// A server image with the one rounded corner of its quarter of a folder preview.
trait MapCorner {
    fn map_corner(self, corner: usize, outer: f32) -> Self;
}

/// The 2x2 grid of `folderPreview_RTMSuZ`: 19px tiles 2px apart in 40px.
fn mini_grid(tiles: impl Iterator<Item = AnyElement>) -> gpui::Div {
    super::tile_rows::tile_rows(2, 2., tiles).size(px(AVATAR))
}

/// A folder's corner radius: the official literal (`.folderPreviewGuildIcon_RTMSuZ`, `.folderPreviewWrapper_RTMSuZ`),
/// square only under a theme that squares the rail icons.
fn folder_radius_or(default: f32) -> f32 {
    if super::theme_radii()
        .rail_icon
        .is_some_and(|radius| radius <= 0.5)
    {
        0.
    } else {
        default
    }
}

impl MapCorner for gpui::Img {
    fn map_corner(self, corner: usize, outer: f32) -> Self {
        let this = self.rounded(px(folder_radius_or(4.)));
        match corner {
            0 => this.rounded_tl(px(outer)),
            1 => this.rounded_tr(px(outer)),
            2 => this.rounded_bl(px(outer)),
            _ => this.rounded_br(px(outer)),
        }
    }
}

/// Capture-only script steps: more servers and a folder than the test account has, injected into the local stores
/// (official-shaped data, nothing is sent: the settings write stays off in harness runs).
#[cfg(feature = "capture")]
impl Root {
    pub(crate) fn script_rail(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        let parse = |text: &&str| text.parse::<u64>().ok();
        let note = match words {
            ["fake", count] => {
                let Ok(count) = count.parse::<u64>() else {
                    return "usage: rail fake <count>".into();
                };
                for index in 0..count {
                    let id = 9_100_000_000_000_000_000u64 + index;
                    self.stores.dispatch(
                        "GUILD_CREATE",
                        &json!({
                            "id": id.to_string(),
                            "joined_at": format!("2026-11-{:02}T00:00:00+00:00", 1 + index % 9),
                            "properties": {"name": format!("Fake Server {}", index + 1), "icon": null},
                            "channels": [],
                        }),
                    );
                }
                format!("rail: {count} fake servers (ids from 9100000000000000000)")
            }
            ["order", ids @ ..] => {
                let ids: Vec<u64> = ids.iter().filter_map(parse).collect();
                self.stores.set_rail_order(&ids);
                self.stores.commit_guild_folders();
                format!("rail: order {ids:?}")
            }
            ["folder", id, name, color, ids @ ..] => {
                let (Some(id), ids) = (
                    id.parse::<u64>().ok(),
                    ids.iter().filter_map(parse).collect::<Vec<u64>>(),
                ) else {
                    return "usage: rail folder <id> <name|-> <hex|-> <guild ids...>".into();
                };
                let name = (*name != "-").then(|| name.replace('_', " "));
                let color = u64::from_str_radix(color.trim_start_matches('#'), 16).ok();
                let made = self
                    .stores
                    .folders
                    .create_folder_as(Some(id), &ids, name.as_deref());
                if made.is_some() {
                    self.stores
                        .folders
                        .set_folder_look(id, name.as_deref().unwrap_or(""), color);
                }
                self.stores.commit_guild_folders();
                format!("rail: folder {id} made={}", made.is_some())
            }
            ["open", id] | ["close", id] => {
                let Some(id) = id.parse::<u64>().ok() else {
                    return "usage: rail open|close <folder id>".into();
                };
                self.stores.folders.set_expanded(id, words[0] == "open");
                format!("rail: folder {id} {}", words[0])
            }
            ["unread", value] => {
                CAPTURE_UNREAD.store(*value == "on", std::sync::atomic::Ordering::Relaxed);
                cx.notify();
                format!("rail: unread {value}")
            }
            ["state"] => format!(
                "rail: {:?} expanded {:?}",
                self.stores
                    .folders
                    .roots()
                    .iter()
                    .map(|item| match item {
                        Item::Guild(id) => id.to_string(),
                        Item::Folder(folder) => format!("[{}:{:?}]", folder.id, folder.guilds),
                    })
                    .collect::<Vec<_>>(),
                self.stores.folders.expanded().collect::<Vec<_>>()
            ),
            _ => "usage: rail fake|order|folder|open|close|state".into(),
        };
        cx.notify();
        note
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_horizontal_row_uses_the_pointer_x_for_dragging_even_below_a_title_bar() {
        use gpui::{point, size};
        let rail = Bounds::new(point(px(12.), px(648.)), size(px(1024.), px(72.)));
        let tile = Bounds::new(point(px(132.), px(648.)), size(px(40.), px(72.)));
        let at = point(px(142.), px(678.));
        for (axis, start, along, expected) in [
            (Flow::Across, 132., 142., Over::Above(10)),
            (Flow::Reverse, -172., -142., Over::Center(10)),
        ] {
            let (cross, pos) = axis.drag_point(rail, at);
            assert_eq!((cross, pos), (30., along));
            assert_eq!(axis.start(tile), start);
            assert_eq!(axis.length(tile), 40.);
            let frame = Frame {
                rows: vec![RowRect {
                    id: 10,
                    folder: false,
                    parent: None,
                    top: axis.start(tile),
                    height: axis.length(tile),
                }],
                ..Frame::default()
            };
            assert_eq!(target_at(&frame, (123, false), cross, pos), Some(expected));
        }
        assert_eq!(Flow::Down.drag_point(rail, at), (130., 678.));
    }

    #[test]
    fn large_wheel_steps_keep_the_first_and_last_groups_visible() {
        let max = gpui::point(px(2725.), px(3130.));
        for (dx, dy, across, down) in [
            (5250., 9120., 0., 0.),
            (-480., -20., 480., 20.),
            (-6400., -7780., 2725., 3130.),
        ] {
            let offset = gpui::point(px(dx), px(dy));
            assert_eq!(Flow::Across.scrolled(offset, max), across);
            assert_eq!(Flow::Down.scrolled(offset, max), down);
            assert_eq!(Flow::Reverse.scrolled(offset, max), -across);
        }
    }

    #[test]
    fn changing_axis_does_not_reuse_the_other_viewport_for_culling() {
        use gpui::{point, size};
        let bounds = Bounds::new(point(px(0.), px(32.)), size(px(900.), px(72.)));
        let offset = point(px(-2000.), px(0.));
        let visible = |axis: Flow, start| {
            near_span(
                start,
                axis.scrolled(offset, point(px(3000.), px(0.))),
                axis.length(bounds),
            )
        };
        assert_eq!(visible(Flow::Across, 100.), (1675., 3025.));
        assert_eq!(visible(Flow::Reverse, -3000.), (775., 2125.));
        assert_eq!(visible(Flow::Down, 0.), (-144., 216.));
    }

    #[test]
    fn rows_within_a_quarter_view_of_the_view_are_near() {
        // The rows start 200px into the content, the view is 800px high and scrolled by 2000px.
        let near = Some(near_span(200., 2000., 800.));
        assert_eq!(near, Some((1600., 2800.)));
        // A tile that ends above the span or starts below it is far.
        assert!(is_far(near, 1500., AVATAR));
        assert!(!is_far(near, 1560., AVATAR));
        assert!(!is_far(near, 2800., AVATAR));
        assert!(is_far(near, 2801., AVATAR));
        // What slides or scrolls between the build and its layout stays inside; a jump does not and is built again.
        assert!(!outgrown(near, 200., 2000., 800.));
        assert!(!outgrown(near, 256., 2200., 800.));
        assert!(outgrown(near, 200., 2201., 800.));
        assert!(outgrown(near, 200., 0., 800.));
        assert!(!outgrown(None, 200., 0., 800.));
        // With no span every row is built.
        assert!(!is_far(None, 9000., AVATAR));
    }

    #[test]
    fn far_tiles_keep_the_height_of_the_rows_they_stand_for() {
        // Twelve tiles with their gaps take 12 * 40 + 11 * 8; cut into far runs around built tiles the column
        // is as high, the gap between two of its children being the column's own.
        let column = |built: &[usize]| {
            let (mut far, mut children) = (FarRun::default(), Vec::new());
            for tile in 0..12 {
                if built.contains(&tile) {
                    children.extend(far.take().map(|(height, _)| height));
                    children.push(AVATAR);
                } else {
                    far.add(0.);
                }
            }
            children.extend(far.take().map(|(height, _)| height));
            children.iter().sum::<f32>() + (children.len() - 1) as f32 * GAP
        };
        let whole = 12. * AVATAR + 11. * GAP;
        assert_eq!(column(&[]), whole);
        assert_eq!(column(&[0, 1, 2]), whole);
        assert_eq!(column(&[4, 5, 9]), whole);
        assert_eq!(column(&(0..12).collect::<Vec<_>>()), whole);
        // A run that starts with a folder's first server carries that server's margin.
        let mut far = FarRun::default();
        far.add(4.);
        far.add(0.);
        assert_eq!(far.take(), Some((2. * AVATAR + GAP, 4.)));
        assert_eq!(far.take(), None);
    }

    struct Minis;

    impl gpui::Render for Minis {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            mini_grid((0..4).map(|index| {
                div()
                    .size(px(19.))
                    .flex_none()
                    .debug_selector(move || format!("mini-{index}"))
                    .into_any_element()
            }))
        }
    }

    /// A display at 125, 150 or 175 % with the app's zoom on top: the four servers stay two by two.
    #[gpui::test]
    fn a_closed_folder_is_a_grid_at_every_scale(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Minis);
        let window = cx.update(|window, _| window.window_handle());
        for scale in [0.8375, 0.875, 0.9375, 1., 1.25, 1.35, 1.4, 1.5625, 1.875, 1.925, 2.1875] {
            cx.simulate_window_scale_factor_change(window, scale);
            cx.run_until_parked();
            let [a, b, c, d] = ["mini-0", "mini-1", "mini-2", "mini-3"]
                .map(|name| cx.debug_bounds(name).expect("a tile"));
            assert!(a.top() == b.top() && c.top() == d.top(), "{scale}");
            assert!(a.left() == c.left() && b.left() == d.left(), "{scale}");
            assert!(a.right() < b.left() && a.bottom() < c.top(), "{scale}");
        }
    }

    fn row(id: Id, folder: bool, parent: Option<Id>, top: f32, height: f32) -> RowRect {
        RowRect {
            id,
            folder,
            parent,
            top,
            height,
        }
    }

    /// The layout of `drag-line-top`: two servers at 89 and 137, Add a Server at 185.
    fn two_servers() -> Frame {
        Frame {
            rows: vec![
                row(1, false, None, 89., 40.),
                row(2, false, None, 137., 40.),
            ],
            ends: Vec::new(),
            add_top: Some(185.),
            last_root: Some(2),
            left: None,
        }
    }

    #[test]
    fn zones_are_the_captured_wrappers() {
        // `wrapper_nL08_v` of the first row is 73..133 (`top: -16px`, 60px), halved at 103.
        let frame = two_servers();
        let all = zones(&frame);
        assert_eq!((all[0].y0, all[0].y1), (73., 103.));
        assert_eq!((all[1].y0, all[1].y1), (103., 133.));
        // The Add a Server wrapper is 169..229 and 64 wide.
        let last = all.last().unwrap();
        assert_eq!((last.y0, last.y1, last.x1), (169., 229., 64.));
    }

    #[test]
    fn the_later_row_covers_the_end_of_the_earlier_ones_lower_target() {
        let frame = two_servers();
        // 125 is inside the first row's lower target (103..133) and the second row's upper one (121..151).
        assert_eq!(
            target_at(&frame, (9, false), 36., 125.),
            Some(Over::Above(2))
        );
        assert_eq!(
            target_at(&frame, (9, false), 36., 110.),
            Some(Over::Center(1))
        );
        assert_eq!(
            target_at(&frame, (9, false), 36., 80.),
            Some(Over::Above(1))
        );
        assert_eq!(target_at(&frame, (9, false), 80., 80.), None);
    }

    #[test]
    fn below_the_last_row_is_the_add_tile_target() {
        let frame = two_servers();
        assert_eq!(
            target_at(&frame, (1, false), 36., 200.),
            Some(Over::BelowLast(2))
        );
    }

    #[test]
    fn a_folder_cannot_be_combined_nor_put_inside_a_folder() {
        let frame = Frame {
            rows: vec![
                row(100, true, None, 89., 48.),
                row(1, false, Some(100), 141., 40.),
                row(2, false, Some(100), 189., 40.),
                row(3, false, None, 245., 40.),
            ],
            ends: vec![(100, 233.)],
            add_top: Some(293.),
            last_root: Some(3),
            left: None,
        };
        // Over the lower target of a root server, a folder source finds nothing to combine with.
        assert!(!can_drop((100, true), Over::Center(3), &frame.rows));
        // Nor does it go beside a server inside a folder.
        assert!(!can_drop((100, true), Over::Above(1), &frame.rows));
        assert!(can_drop((100, true), Over::Above(3), &frame.rows));
        // A server may join a folder at its end, and not itself.
        assert!(can_drop((3, false), Over::FolderEnd(100), &frame.rows));
        assert!(!can_drop((1, false), Over::Above(1), &frame.rows));
        // The end target lies after the last child: 209..233.
        assert_eq!(
            target_at(&frame, (3, false), 36., 231.),
            Some(Over::FolderEnd(100))
        );
    }

    #[test]
    fn the_folder_column_takes_drops_between_its_servers() {
        // An open folder at the top of a column that starts 72px from the left: its icon, then two servers.
        let frame = Frame {
            rows: vec![
                row(100, true, None, 40., 48.),
                row(1, false, Some(100), 92., 40.),
                row(2, false, Some(100), 140., 40.),
            ],
            ends: vec![(100, 184.)],
            left: Some(72.),
            ..Frame::default()
        };
        let at = |source, x, y| column_target(&frame, source, x, y);
        // Left and right of the column is not its business.
        assert_eq!(at((9, false), 60., 100.), None);
        assert_eq!(at((9, false), 72. + rail_width() + 1., 100.), None);
        // The icon puts a server into the folder, wherever on the icon it is held.
        assert_eq!(at((9, false), 100., 45.), Some(Some(Over::Center(100))));
        assert_eq!(at((9, false), 100., 70.), Some(Some(Over::Center(100))));
        assert_eq!(at((9, false), 100., 100.), Some(Some(Over::Above(1))));
        assert_eq!(at((9, false), 100., 140.), Some(Some(Over::Above(2))));
        assert_eq!(at((9, false), 100., 175.), Some(Some(Over::FolderEnd(100))));
        // A server of the folder can be put elsewhere in it; a folder finds no place here.
        assert_eq!(at((2, false), 100., 100.), Some(Some(Over::Above(1))));
        assert_eq!(at((200, true), 100., 45.), Some(None));
        assert_eq!(at((200, true), 100., 100.), Some(None));
        // Below the last folder there is nothing to drop on.
        assert_eq!(at((9, false), 100., 400.), Some(None));
        // No column, no target.
        assert_eq!(column_target(&Frame::default(), (9, false), 100., 100.), None);
    }

    #[test]
    fn the_write_is_the_settings_proto_patch_of_the_folders() {
        use dc_proto::settings::{GuildFolderEntry, decode, guild_folders, set_guild_folders};
        let entries = vec![
            GuildFolderEntry {
                guild_ids: vec![7],
                ..GuildFolderEntry::default()
            },
            GuildFolderEntry {
                id: Some(99),
                name: Some("night folder".into()),
                color: Some(0x2ecc71),
                guild_ids: vec![8, 9],
            },
        ];
        let (patch, _) = set_guild_folders(&[], &entries);
        let Some(crate::net::Request::Rest {
            method,
            route,
            body: Some(body),
            ..
        }) = guild_folders_request(&patch)
        else {
            panic!("a patch makes a request");
        };
        assert_eq!(method, reqwest::Method::PATCH);
        assert_eq!(route, "/users/@me/settings-proto/1");
        assert_eq!(body.as_object().unwrap().len(), 1);
        let sent = decode(body["settings"].as_str().unwrap());
        assert_eq!(guild_folders(&sent).0, entries);
        assert!(guild_folders_request("").is_none());
    }

    #[test]
    fn drops_become_the_official_move_arguments() {
        assert_eq!(drop_move(1, Over::Above(2)), (1, 2, false, false));
        assert_eq!(drop_move(1, Over::BelowLast(2)), (1, 2, true, false));
        assert_eq!(drop_move(1, Over::Center(2)), (1, 2, true, true));
        assert_eq!(drop_move(1, Over::FolderEnd(2)), (1, 2, true, true));
    }

    /// A server far from view keeps what its last frame read while the rail only moves, and only once its badge has
    /// come to rest; a build for a change reads it again.
    #[cfg(feature = "capture")]
    #[test]
    fn a_far_server_at_rest_is_left_alone_while_the_rail_moves() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(&mut app, |root, _| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "1", "username": "me"},
                            "guilds": [{
                                "id": "10", "name": "Guild", "owner_id": "1",
                                "channels": [{"id": "20", "type": 0, "name": "chat"}],
                            }],
                            "private_channels": [],
                        }),
                    );
                    let far = |root: &Root| root.rail_item_far(root.stores.guild(10).unwrap());
                    let resting = || AT_REST.with(|rows| rows.borrow().get(&10).copied());
                    let clear = || AT_REST.with(|rows| rows.borrow_mut().clear());
                    motion::freeze(Some(0.));
                    motion::begin_frame(false);
                    assert!(!far(root));
                    assert_eq!(resting(), Some(false));
                    root.stores.dispatch(
                        "MESSAGE_CREATE",
                        &json!({
                            "id": "1000", "channel_id": "20", "guild_id": "10",
                            "timestamp": "2026-11-09T12:00:00Z", "content": "hello",
                            "author": {"id": "2", "username": "other"},
                            "mentions": [{"id": "1", "username": "me"}],
                        }),
                    );
                    let moves = |root: &Root| super::super::regions::as_only_moving(|| far(root));
                    assert!(!moves(root));
                    clear();
                    assert!(far(root));
                    if motion::unseen_moved() {
                        assert_eq!(resting(), None, "its badge grows in");
                    }
                    motion::freeze(Some(5000.));
                    motion::begin_frame(false);
                    assert!(moves(root));
                    motion::begin_frame(false);
                    assert!(moves(root));
                    assert_eq!(resting(), Some(true));
                    clear();
                    motion::freeze(None);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
