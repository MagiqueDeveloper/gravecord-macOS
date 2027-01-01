//! Region views: the main window's big areas, each its own view, so an animation inside one of them redraws that
//! area and not the whole window.
//!
//! A region holds nothing but a handle to the main view and the area it draws. Its render calls the main view's own
//! build function for the area, so every listener stays bound to the main view. The main view places the region
//! as a cached view of a given size: gpui reuses the area's previous frame (layout result, hit boxes, paint output)
//! until the region is notified. Every notify of the main view notifies all regions (they observe it), so a change of
//! state redraws everything exactly as before; only the animations that name the view they are drawn in
//! (`note_drawn`, `wake`, the region driver of `motion`) leave the other regions alone.

use super::{Root, motion, sidebar_window};
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Context, Entity, EntityId, IntoElement,
    ParentElement, Render, StyleRefinement, Styled, Subscription, WeakEntity, Window, div, list,
    px,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::parity::Parity;

/// The regions the main view is cut into: the areas of fixed size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Titlebar,
    Rail,
    Sidebar,
    Header,
    Messages,
    Members,
    Composer,
    DmProfile,
    Friends,
    Shop,
    UserPanel,
    ShopHeader,
}

pub(crate) const KINDS: usize = 12;
const ALL: [Kind; KINDS] = [
    Kind::Titlebar,
    Kind::Rail,
    Kind::Sidebar,
    Kind::Header,
    Kind::Messages,
    Kind::Members,
    Kind::Composer,
    Kind::DmProfile,
    Kind::Friends,
    Kind::Shop,
    Kind::UserPanel,
    Kind::ShopHeader,
];
pub(crate) const NAMES: [&str; KINDS] = [
    "titlebar",
    "rail",
    "sidebar",
    "header",
    "messages",
    "members",
    "composer",
    "dm_profile",
    "friends",
    "shop",
    "user_panel_region",
    "shop_header",
];

static COUNT: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
static NANOS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// Renders and nanoseconds spent building each region so far.
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub(crate) fn counters() -> [(u64, u64); KINDS] {
    let mut out = [(0, 0); KINDS];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = (
            COUNT[index].load(Ordering::Relaxed),
            NANOS[index].load(Ordering::Relaxed),
        );
    }
    out
}

/// Counts one render of a region and the time until it is dropped.
struct RenderTimer {
    kind: Kind,
    started: std::time::Instant,
}

impl Drop for RenderTimer {
    fn drop(&mut self) {
        let index = self.kind as usize;
        COUNT[index].fetch_add(1, Ordering::Relaxed);
        NANOS[index].fetch_add(self.started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
}

thread_local! {
    /// The regions' view ids, and the main view's, for the wakes that name no view.
    static IDS: RefCell<(Option<EntityId>, Vec<EntityId>)> = const { RefCell::new((None, Vec::new())) };
    /// The window hosting the main view's cached regions.
    static MAIN_WINDOW: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// The views animated things were drawn in since the last wake (`None`: drawn where no view was known).
    static DRAWN: RefCell<HashSet<Option<EntityId>>> = RefCell::new(HashSet::new());
    /// The region views built during the current frame.
    static RENDERED: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Cached region views mounted during the current frame.
    static MOUNTED: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Cached region views that were mounted in the previous frame and reused their frame without rendering.
    static REUSED: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// Region views built since the last `image_cache::sweep` consumed painted images for the main window.
    static SWEPT_RENDERED: RefCell<HashSet<EntityId>> = RefCell::new(HashSet::new());
    /// The main view's pulse, once placed in its tree (`Regions::place_pulse`).
    static PULSE: std::cell::Cell<Option<EntityId>> = const { std::cell::Cell::new(None) };
    /// The regions (`reader_bit`) redrawn for a change since they were last built: the main view was notified, or
    /// `wake_kinds` named them.
    static CHANGED: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
    /// The main view was notified since its last render, so that render draws every region again.
    #[cfg(feature = "capture")]
    static ALL_ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// See `only_moves`.
    static ONLY_MOVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the region being built now is redrawn only because something in it moves or scrolls, and for no change of
/// state: what it reads is what its last frame read.
pub(crate) fn only_moves() -> bool {
    ONLY_MOVES.get()
}

/// Runs `f` as a build of a region that only moves.
#[cfg(all(test, feature = "capture"))]
pub(crate) fn as_only_moving<T>(f: impl FnOnce() -> T) -> T {
    let before = ONLY_MOVES.replace(true);
    let out = f();
    ONLY_MOVES.set(before);
    out
}

/// Whether `kind` was redrawn for a change since this was last asked.
fn take_changed(kind: Kind) -> bool {
    let changed = CHANGED.get();
    CHANGED.set(changed & !reader_bit(kind));
    changed & reader_bit(kind) != 0
}

/// Capture only: counts a render of the main view under the line that asked for it first, as `draw_all` when it draws
/// every region again and as `draw_some` when it leaves the others alone. `perf ticks` lists them.
#[cfg(feature = "capture")]
pub(crate) fn name_draw(window: &Window) {
    let what = if ALL_ASKED.replace(false) {
        "draw_all"
    } else {
        "draw_some"
    };
    match window.became_dirty_by() {
        Some(at) => crate::perf::tally_at(what, at),
        None => crate::perf::tally(what),
    }
}

/// Starts a render of the main view: computes which cached regions mounted in the previous frame reused their
/// cached output (did not render), and resets the current frame's mounted/rendered tracking.
pub(crate) fn begin_frame(window_id: u64) {
    MAIN_WINDOW.set(Some(window_id));
    let rendered = RENDERED.with(|rendered| std::mem::take(&mut *rendered.borrow_mut()));
    let last_mounted = MOUNTED.with(|mounted| std::mem::take(&mut *mounted.borrow_mut()));
    let reused = compute_reused(&last_mounted, &rendered);
    REUSED.with(|cell| *cell.borrow_mut() = reused);
}

fn compute_reused(mounted: &HashSet<EntityId>, rendered: &HashSet<EntityId>) -> HashSet<EntityId> {
    mounted.difference(rendered).copied().collect()
}

/// The cached region views that were mounted in the previous frame and reused their cached frame.
pub(crate) fn reused() -> HashSet<EntityId> {
    REUSED.with(|reused| reused.borrow().clone())
}

/// Whether `kind` was mounted in the previous frame and reused its cached frame without rendering.
pub(crate) fn is_reused(kind: Kind) -> bool {
    if !enabled(kind) {
        return false;
    }
    let Some(id) = id_of(kind) else {
        return false;
    };
    REUSED.with(|reused| reused.borrow().contains(&id))
}

/// Whether `kind` is configured as a cached region view.
pub(crate) fn is_cached(kind: Kind) -> bool {
    enabled(kind)
}

/// Cached region views mounted in the current frame that reused their cached output during prepaint.
/// Valid during paint (after all views' prepaint has run).
pub(crate) fn reused_views_this_frame() -> HashSet<EntityId> {
    MOUNTED.with(|mounted| {
        RENDERED.with(|rendered| compute_reused(&mounted.borrow(), &rendered.borrow()))
    })
}

/// Whether `view` is one of the region views (as opposed to the main view or an overlay).
pub(crate) fn is_region_view(view: EntityId) -> bool {
    IDS.with(|ids| ids.borrow().1.contains(&view))
}

/// Called by `image_cache::sweep` when `window_id` produced newly painted images. Returns `true` if every
/// currently mounted cached region rendered since the last call (so `gpui::take_painted_images` saw every
/// on-screen image), or `false` if any mounted cached region reused its cached paint output.
pub(crate) fn take_full_paint(window_id: u64) -> bool {
    if MAIN_WINDOW.get() != Some(window_id) {
        return true;
    }
    let rendered = SWEPT_RENDERED.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    MOUNTED.with(|mounted| {
        let mounted = mounted.borrow();
        mounted.is_empty() || mounted.iter().all(|id| rendered.contains(id))
    })
}

/// The bit a region reads presences under (`dc_state::presence::reading`).
pub(crate) fn reader_bit(kind: Kind) -> u32 {
    1 << kind as u32
}

/// The regions whose bits are set in `readers`.
pub(crate) fn kinds_of(readers: u32) -> Vec<Kind> {
    ALL.iter()
        .copied()
        .filter(|kind| readers & reader_bit(*kind) != 0)
        .collect()
}

/// Whether `view` is a cached region that the last frame placed in the window.
pub(crate) fn in_window(view: EntityId) -> bool {
    MOUNTED.with(|mounted| mounted.borrow().contains(&view))
}

/// Takes `views` as the cached regions the last frame placed in the window.
#[cfg(test)]
pub(crate) fn place_for_tests(views: &[EntityId]) {
    MOUNTED.with(|mounted| *mounted.borrow_mut() = views.iter().copied().collect());
}

/// What `view` is called in a log: a region by its name in `NAMES`, the main view, or some other view.
pub(crate) fn name_of(view: EntityId) -> &'static str {
    IDS.with(|ids| {
        let ids = ids.borrow();
        if ids.0 == Some(view) {
            return "main";
        }
        let index = ids.1.iter().position(|region| *region == view);
        index.map_or("other", |index| NAMES[index])
    })
}

/// Whether the window with this id shows the main view's regions.
pub(crate) fn is_main_window(window_id: u64) -> bool {
    MAIN_WINDOW.get() == Some(window_id)
}

fn id_of(kind: Kind) -> Option<EntityId> {
    IDS.with(|ids| ids.borrow().1.get(kind as usize).copied())
}

/// Redraws only the listed region kinds when all of them are cached and created; returns `false` if the caller
/// should fall back to notifying the main view.
#[track_caller]
pub(crate) fn wake_kinds(cx: &mut App, kinds: &[Kind]) -> bool {
    let bits = kinds.iter().fold(0, |bits, kind| bits | reader_bit(*kind));
    CHANGED.set(CHANGED.get() | bits);
    move_kinds(cx, kinds)
}

/// [`wake_kinds`] for areas whose content only moves (a scroll, a row that slides): no state they read changed.
#[track_caller]
pub(crate) fn move_kinds(cx: &mut App, kinds: &[Kind]) -> bool {
    if kinds.is_empty() {
        return false;
    }
    let mut views = Vec::with_capacity(kinds.len());
    for &kind in kinds {
        if !enabled(kind) {
            return false;
        }
        let Some(id) = id_of(kind) else {
            return false;
        };
        views.push(id);
    }
    wake_views(cx, &views);
    true
}

/// Redraws `view` alone: for a listener set while painting it (`Window::current_view`), of something only that view
/// shows, such as its scrollbar. The main view leaves its regions as they are.
#[track_caller]
pub(crate) fn wake_painted(cx: &mut App, view: EntityId) {
    wake_views(cx, &[view]);
}

/// [`wake_painted`] for `views` that read something that changed.
#[track_caller]
pub(crate) fn wake_changed(cx: &mut App, views: &[EntityId]) {
    CHANGED.set(u32::MAX);
    wake_views(cx, views);
}

/// The view of the region named in `NAMES`, or the main view for `root`.
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub(crate) fn view_named(name: &str) -> Option<EntityId> {
    IDS.with(|ids| {
        let ids = ids.borrow();
        if name == "root" {
            return ids.0;
        }
        let index = NAMES.iter().position(|known| *known == name)?;
        ids.1.get(index).copied()
    })
}

/// Redraws these views on the next frame and nothing else (the main view renders every frame anyway, as their
/// parent). The main view itself is woken through its pulse, so what it alone draws does not redraw every region.
#[track_caller]
pub(crate) fn wake_views(cx: &mut App, views: &[EntityId]) {
    #[cfg(feature = "capture")]
    crate::perf::tally_at("wake", std::panic::Location::caller());
    let root = IDS.with(|ids| ids.borrow().0);
    let pulse = PULSE.get();
    for view in views {
        cx.notify(wake_target(*view, root, pulse));
    }
}

/// The view to notify to redraw `view`: the pulse in place of the main view once the pulse was placed in it.
fn wake_target(view: EntityId, root: Option<EntityId>, pulse: Option<EntityId>) -> EntityId {
    match pulse {
        Some(pulse) if root == Some(view) => pulse,
        _ => view,
    }
}

/// Redraws the main view on the next frame, and none of the regions: for something only the main view draws (the
/// composer, the typing line, the layers above the regions). A notify of the main view itself redraws every region
/// (they observe it); the pulse is a child view of it, and gpui renders a notified view's ancestors again without
/// telling their observers.
#[track_caller]
pub(crate) fn wake_main(cx: &mut App) {
    #[cfg(feature = "capture")]
    crate::perf::tally_at("wake_main", std::panic::Location::caller());
    match PULSE.get() {
        Some(pulse) => cx.notify(pulse),
        None => notify_root(cx),
    }
}

impl Root {
    /// Redraws the message rows of the main window for a change that shows on nothing else (the row the pointer is
    /// on): the chat's region, and with it the main view, which draws the rows of a thread beside the chat and of a
    /// call's chat itself. Another window may show rows of its own, so with one open everything is redrawn.
    #[track_caller]
    pub(super) fn wake_rows(&self, cx: &mut Context<Self>) {
        if !main_apart() || cx.windows().len() > 1 || !wake_kinds(cx, &[Kind::Messages]) {
            cx.notify();
            return;
        }
        wake_main(cx);
    }

    /// Redraws the channel list of the main window for a change that shows on nothing else (the row the pointer is on).
    #[track_caller]
    pub(super) fn wake_sidebar(&self, cx: &mut Context<Self>) {
        if !wake_kinds(cx, &[Kind::Sidebar]) {
            cx.notify();
        }
    }

    /// Redraws the tooltips, which the main view draws over its regions; every window with another one open, where
    /// they are drawn by that window's own view.
    #[track_caller]
    pub(super) fn wake_tips(&self, cx: &mut Context<Self>) {
        if !main_apart() || cx.windows().len() > 1 {
            cx.notify();
            return;
        }
        wake_main(cx);
    }
}

/// Whether the main view can be redrawn without its regions (`wake_main`).
pub(crate) fn main_apart() -> bool {
    PULSE.get().is_some()
}

/// Asks for the next frame of something that moves where it is painted now: `Window::request_animation_frame` that
/// redraws the view it is painted in and, for one the main view paints itself, none of the regions.
pub(crate) fn request_frame(window: &Window) {
    let view = window.current_view();
    window.on_next_frame(move |_, cx| wake_views(cx, &[view]));
}

/// Redraws the Shop's scroller and the main view's own drawing (the Shop's header, its dialogs and menus), and none
/// of the other regions: for a Shop picture that arrived.
#[track_caller]
pub(crate) fn wake_shop(cx: &mut App) {
    if wake_kinds(cx, &[Kind::Shop]) {
        wake_main(cx);
    } else {
        notify_root(cx);
    }
}

/// Notifies every region (the main view's observers do the same on its own notify).
#[track_caller]
pub(crate) fn notify_all(cx: &mut App) {
    #[cfg(feature = "capture")]
    crate::perf::tally_at("wake_all", std::panic::Location::caller());
    CHANGED.set(u32::MAX);
    let ids = IDS.with(|ids| ids.borrow().1.clone());
    for id in ids {
        cx.notify(id);
    }
}

/// Notifies the main view (`Root`) so all observed regions render on the next frame (producing a full paint).
#[track_caller]
pub(crate) fn notify_root(cx: &mut App) {
    #[cfg(feature = "capture")]
    crate::perf::tally_at("wake_root", std::panic::Location::caller());
    if let Some(root) = IDS.with(|ids| ids.borrow().0) {
        cx.notify(root);
    }
}

/// Redraws the main view, and with it every region, on the next frame: for a measure taken while painting that
/// changes what the regions build.
#[track_caller]
pub(crate) fn notify_root_next_frame(window: &mut Window) {
    if let Some(root) = IDS.with(|ids| ids.borrow().0) {
        window.on_next_frame(move |_, cx| cx.notify(root));
    }
}

/// Called where something animated is built (a playing sticker, a GIF tile): the view being built now is where it
/// is drawn, and the next wake of its timer redraws that view.
pub(crate) fn note_drawn() {
    let view = motion::current_view();
    DRAWN.with(|drawn| drawn.borrow_mut().insert(view));
}

/// A frame timer of an animated thing fired: redraws the views it was drawn in and nothing else. When it was drawn
/// where no view was known, or nowhere, the whole window is redrawn.
#[track_caller]
pub(crate) fn wake(cx: &mut App) {
    let drawn: Vec<Option<EntityId>> = DRAWN.with(|drawn| drawn.borrow_mut().drain().collect());
    let root = IDS.with(|ids| ids.borrow().0);
    if drawn.is_empty() || drawn.contains(&None) {
        if let Some(root) = root {
            cx.notify(root);
        }
        return;
    }
    let views: Vec<EntityId> = drawn.into_iter().flatten().collect();
    wake_views(cx, &views);
}

/// An empty child view of the main view. Notifying it redraws the main view (its parent) and leaves the regions'
/// cached frames alone.
pub(crate) struct Pulse;

impl Render for Pulse {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().absolute().size_0()
    }
}

/// One area of the main view.
pub(crate) struct Region {
    root: WeakEntity<Root>,
    kind: Kind,
    _observing: Subscription,
}

impl Region {
    fn new(root: &Entity<Root>, kind: Kind, cx: &mut Context<Self>) -> Self {
        Self {
            root: root.downgrade(),
            kind,
            // Whatever the main view notifies, every region redraws.
            _observing: cx.observe(root, move |_, _, cx| {
                CHANGED.set(CHANGED.get() | reader_bit(kind));
                #[cfg(feature = "capture")]
                ALL_ASKED.set(true);
                cx.notify();
            }),
        }
    }
}

impl Render for Region {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer = RenderTimer {
            kind: self.kind,
            started: std::time::Instant::now(),
        };
        let _step = gpui::turns::step("render", gpui::turns::Detail::None);
        let cached = enabled(self.kind);
        let entity_id = cx.entity_id();
        crate::latency::region_rendered();
        RENDERED.with(|rendered| rendered.borrow_mut().insert(entity_id));
        SWEPT_RENDERED.with(|rendered| rendered.borrow_mut().insert(entity_id));
        if cached {
            motion::begin_view(entity_id);
        } else {
            motion::leave_view();
        }
        let kind = self.kind;
        // A presence this area asks for is one it shows: an update of it redraws the area (`presence_readers`).
        let _reading = dc_state::presence::reading(reader_bit(kind));
        ONLY_MOVES.set(!take_changed(kind) && cached);
        let content = match self.root.upgrade() {
            Some(root) => root.update(cx, |root, cx| {
                let content = root.render_region(kind, window, cx);
                if kind == Kind::Sidebar {
                    root.voice_hover_rows_done(cx);
                }
                root.flush_image_demands(cx);
                content
            }),
            None => div().into_any_element(),
        };
        ONLY_MOVES.set(false);
        motion::leave_view();
        if !cached {
            return content;
        }
        // The wrapper gives the area's own element the cached size to fill.
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(content)
            .child(motion::region_driver())
            .into_any_element()
    }
}

/// The region views of one main view.
#[derive(Default)]
pub(crate) struct Regions {
    views: Vec<Entity<Region>>,
    pulse: Option<Entity<Pulse>>,
    composer: std::rc::Rc<ComposerSize>,
}

/// The composer form's height: what it measured last paint and what the main view laid its region out at.
#[derive(Default)]
pub(crate) struct ComposerSize {
    measured: std::cell::Cell<f32>,
    used: std::cell::Cell<f32>,
}

/// The form's height before it has been measured: its 58px box and the 8px under it.
const COMPOSER_GUESS: f32 = 58. + 8.;

impl Regions {
    /// Creates the views at the first render.
    pub(crate) fn ensure(&mut self, root: &Entity<Root>, cx: &mut Context<Root>) {
        if !self.views.is_empty() {
            return;
        }
        // Each draw knows who asked for it (`name_draw`).
        #[cfg(feature = "capture")]
        gpui::set_dirty_stamps(true);
        self.views = ALL
            .iter()
            .map(|kind| cx.new(|cx| Region::new(root, *kind, cx)))
            .collect();
        let ids = self.views.iter().map(Entity::entity_id).collect();
        IDS.with(|cell| *cell.borrow_mut() = (Some(root.entity_id()), ids));
        self.pulse = Some(cx.new(|_| Pulse));
    }

    /// Counts how often each region (by its kind) and the main view alone (last) are asked to draw again.
    #[cfg(all(test, feature = "capture"))]
    pub(crate) fn watch_for_tests(
        &self,
        cx: &mut App,
    ) -> (
        std::rc::Rc<[std::cell::Cell<u32>; KINDS + 1]>,
        Vec<Subscription>,
    ) {
        WATCHED.set(true);
        LOOK.set(None);
        let counts: std::rc::Rc<[std::cell::Cell<u32>; KINDS + 1]> = Default::default();
        let count = |index: usize| {
            let counts = counts.clone();
            move || counts[index].set(counts[index].get() + 1)
        };
        let mut watching = Vec::new();
        for (index, view) in self.views.iter().enumerate() {
            let count = count(index);
            watching.push(cx.observe(view, move |_, _| count()));
        }
        if let Some(pulse) = &self.pulse {
            let count = count(KINDS);
            watching.push(cx.observe(pulse, move |_, _| count()));
        }
        (counts, watching)
    }

    /// The pulse as a child of the main view's tree; an empty element before `ensure`. From the first time it is
    /// placed, `wake_main` and the wakes naming the main view go through it.
    pub(crate) fn place_pulse(&self) -> AnyElement {
        match &self.pulse {
            Some(pulse) => {
                PULSE.set(Some(pulse.entity_id()));
                AnyView::from(pulse.clone()).into_any_element()
            }
            None => div().into_any_element(),
        }
    }

    /// The area as a cached view laid out at `style`; an empty element before `ensure`.
    pub(crate) fn place(&self, kind: Kind, style: StyleRefinement) -> AnyElement {
        match self.views.get(kind as usize) {
            Some(view) if !enabled(kind) => AnyView::from(view.clone()).into_any_element(),
            Some(view) => {
                let id = view.entity_id();
                MOUNTED.with(|mounted| mounted.borrow_mut().insert(id));
                AnyView::from(view.clone()).cached(style).into_any_element()
            }
            None => div().into_any_element(),
        }
    }
}

/// The sizes the main view lays the regions out at (each is the size of the area's own root element).
pub(crate) fn style_of(kind: Kind) -> StyleRefinement {
    let style = StyleRefinement::default();
    match kind {
        // `title_LnjVAX`: the bar across the window.
        Kind::Titlebar => style.flex_none().w_full().h(px(super::top_bar_height())),
        // `wrapper_5dqHTG` of the server rail.
        Kind::Rail => style_of_rail(super::current_density().rail_width()),
        // The channel list and the direct message list, default 303 wide.
        Kind::Sidebar => style_of_sidebar(303.),
        // `.title_f75fb0`: 48 plus its 1px bottom border.
        Kind::Header => style
            .flex_none()
            .w_full()
            .h(px(super::channel_header_height())),
        Kind::Messages => style.flex_1().min_h(px(0.)).w_full(),
        // The member list, density-dependent width (256 / 264 / 268).
        Kind::Members => style_of_members(264.),
        // The height is measured, see `Regions::place_composer`.
        Kind::Composer => style.flex_none().w_full(),
        // The DM profile sidebar, width depends on redesign / frame margins.
        Kind::DmProfile => style_of_dm_profile(320.),
        // The Home / Friends panel filling the main column.
        Kind::Friends => style.flex_1().min_w(px(0.)).h_full(),
        // The Shop's scroller under its header (`.view` of module 367234).
        Kind::Shop => style.size_full(),
        // Over the whole column: the panel places itself 8px from its left and bottom (`panels_pog62O`).
        Kind::UserPanel => style.absolute().inset_0(),
        // The Shop's bar: 48 and its 1px bottom border.
        Kind::ShopHeader => style
            .flex_none()
            .w_full()
            .h(px(super::channel_header_height())),
    }
}

/// Width-aware layout style for the server rail region (varies with UI density: 64 / 72 / 80).
pub(crate) fn style_of_rail(rail_width: f32) -> StyleRefinement {
    let style = StyleRefinement::default();
    if super::horizontal_rail().is_some() {
        style.flex_none().w_full().h(px(rail_width))
    } else {
        style.flex_none().w(px(rail_width)).h_full()
    }
}

/// Width-aware layout style for the resizable channel / DM sidebar region.
pub(crate) fn style_of_sidebar(sidebar_width: f32) -> StyleRefinement {
    StyleRefinement::default()
        .flex_none()
        .w(px(sidebar_width))
        .h_full()
}

/// Width-aware layout style for the member list region (varies with UI density).
pub(crate) fn style_of_members(member_width: f32) -> StyleRefinement {
    StyleRefinement::default()
        .flex_none()
        .w(px(member_width))
        .h_full()
}

/// Width-aware layout style for the DM profile sidebar region.
pub(crate) fn style_of_dm_profile(profile_width: f32) -> StyleRefinement {
    StyleRefinement::default()
        .flex_none()
        .w(px(profile_width))
        .h_full()
}

/// The bottom fade of the chat as (height, where it turns solid), by module 891522's choice of class: `chatGradient`
/// (16px, solid at its bottom) without the typing row, `chatTypingGradientAtBottom` (32px, solid from 8px) with it
/// at the bottom of the channel, `chatTypingGradientNotAtBottom` (96px, solid from 72px) with it while scrolled up.
/// The masks of a colour theme (`gradientDefault`, `typingGradientAtBottom`, `typingGradientNotAtBottom`) have the
/// same extents.
pub(crate) fn chat_fade_extent(typing_gradient: bool, at_bottom: bool) -> (f32, f32) {
    match (typing_gradient, at_bottom) {
        (false, _) => (16., 16.),
        (true, true) => (32., 8.),
        (true, false) => (96., 72.),
    }
}

/// The docked form overlaps the message list. Typing and slowmode need
/// the extra space of the solid part of the typing gradient even when
/// a theme moves the input below the list.
fn chat_clip_inset(detached: bool, height: f32, solid_at: f32) -> f32 {
    (height - solid_at).max(if detached { 0. } else { 16. })
}

/// A second coat of translucent panel colour leaves a bright or dark
/// stripe across the input. Clip the rows and their hit boxes instead.
/// Give the list its original height so scroll position and anchoring
/// stay stable as the typing row comes and goes.
fn clipped_rows(rows: impl IntoElement, inset: f32) -> AnyElement {
    if inset <= 0. {
        return rows.into_any_element();
    }
    div()
        .absolute()
        .inset_0()
        .bottom(px(inset))
        .overflow_hidden()
        .child(div().absolute().inset_0().bottom(px(-inset)).child(rows))
        .into_any_element()
}

impl Root {
    /// `messagesTypingGradient` of module 699344: someone else is typing in the open channel (blocked and ignored
    /// people left out, module 620014 `rj`) or it has slowmode. The activity invite education and the legacy game
    /// invite banner, the other two terms, are not drawn by this client.
    pub(super) fn messages_typing_gradient(&self) -> bool {
        let Some(channel) = self.channel else {
            return false;
        };
        let slowmode = self
            .current_channel()
            .is_some_and(|channel| channel.rate_limit_per_user > 0);
        slowmode
            || self
                .stores
                .typing_users(channel, std::time::Instant::now())
                .into_iter()
                .any(|user| !self.is_blocked(user) && !self.stores.is_ignored(user))
    }
}

impl Root {
    /// Builds the area `kind` with the main view's own function for it.
    pub(super) fn render_region(
        &mut self,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if enabled(kind) {
            // What this area laid out for the keyboard last time is laid out again below.
            self.keys.stops.begin_region(motion::current_view());
        }
        if matches!(kind, Kind::Members | Kind::Messages) {
            // The member list (beside a channel, or inside a forum) asks for the rows in view.
            self.member_list_frame(cx);
        }
        if kind == Kind::Sidebar && self.home_dm_sidebar_visible() {
            self.message_peek_frame(cx);
        }
        match kind {
            Kind::Titlebar => self.titlebar(cx).into_any_element(),
            Kind::Rail => self.rail(cx).into_any_element(),
            Kind::Sidebar if self.in_favorites() => self.favorites_sidebar(cx).into_any_element(),
            Kind::Sidebar if self.guild.is_some() => {
                self.sidebar_window.borrow_mut().look(
                    sidebar_window::Grid::new(window.scale_factor()),
                    window.mouse_position(),
                );
                self.sidebar(cx).into_any_element()
            }
            Kind::Sidebar => self.home_sidebar(cx).into_any_element(),
            Kind::Header => self.header(cx).into_any_element(),
            Kind::Members => self.member_panel(cx).into_any_element(),
            Kind::Composer => self.composer_bar(cx).into_any_element(),
            Kind::DmProfile => self
                .dm_profile(window, cx)
                .unwrap_or_else(|| div().into_any_element()),
            Kind::Friends => self.friends_panel(window, cx),
            Kind::Shop => self.shop_body(window, cx),
            Kind::UserPanel => self.user_panel(cx).into_any_element(),
            Kind::ShopHeader => self.shop_header_region(window, cx),
            Kind::Messages if hidden("messages") => div().into_any_element(),
            Kind::Messages => {
                if enabled(Kind::Messages) {
                    super::hover_bar::begin_frame();
                }
                let rows = list(
                    self.list.clone(),
                    cx.processor(|this, index, window, cx| {
                        #[cfg(feature = "capture")]
                        let _row = crate::perf::Timer::row();
                        // The rows are built while the list is prepared, after the region's own render ended.
                        let _reading = enabled(Kind::Messages)
                            .then(|| dc_state::presence::reading(reader_bit(Kind::Messages)));
                        if enabled(Kind::Messages) {
                            motion::enter_view(window.current_view());
                        }
                        let _rows = crate::latency::MessageRows::enter();
                        let row = this.row(index, cx);
                        let row = this.arrival_row(index, row);
                        let row = this.departure_row(index, row, cx);
                        this.flush_image_demands(cx);
                        motion::leave_view();
                        row
                    }),
                )
                .size_full();
                // Module 891522 `lQ` while the first page loads (`chat_skeleton.rs`).
                let skeleton = self.chat_skeleton(f32::from(window.viewport_size().height));
                let (height, solid_at) =
                    chat_fade_extent(self.messages_typing_gradient(), self.is_at_bottom());
                let chat = div()
                    .parity("messages")
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.messages_entry(cx));
                let chat = if super::theme_chat_card().is_none()
                    && let Some(cover) = super::settings::client_theme::fade_cover(
                        "--background-base-lower",
                        solid_at,
                    )
                {
                    // A built-in colour theme masks the scrollbar as well.
                    chat.child(rows).child(
                        div()
                            .parity("chat-bottom-gradient")
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(height))
                            .child(cover),
                    )
                } else {
                    // Match the actual panel, including a floating CSS panel.
                    let layout = super::theme_layout();
                    let fade_to = layout
                        .map(super::theme_panel_fill)
                        .or_else(|| super::theme_chat_card().map(|c| gpui::rgba(c.background)))
                        .unwrap_or_else(|| super::color("--background-base-lower"));
                    if fade_to.a < 1. {
                        let detached = self.detached_input(layout).is_some();
                        chat.child(clipped_rows(
                            rows,
                            chat_clip_inset(detached, height, solid_at),
                        ))
                    } else {
                        // chatGradientBase_8AE1Qq (33176) ends before the scrollbar.
                        let fade_from = gpui::Rgba { a: 0., ..fade_to };
                        chat.child(rows).child(
                            div()
                                .parity("chat-bottom-gradient")
                                .absolute()
                                .left_0()
                                .right(px(16.))
                                .bottom_0()
                                .h(px(height))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(fade_from, 0.),
                                    gpui::linear_color_stop(fade_to, solid_at / height),
                                )),
                        )
                    }
                };
                self.cache_forum_strip_width(&self.list, true);
                if self.open_post_forum().is_some()
                    && (self.forum_strip_recheck.replace(false)
                        || f32::from(self.list.viewport_bounds().size.height) <= 0.)
                {
                    window.on_next_frame(|_, cx| {
                        wake_kinds(cx, &[Kind::Messages]);
                    });
                }
                self.ensure_forum_starter_requested();
                chat.child(self.chat_thumb())
                    .children(self.stuck_forum_post_actions(cx))
                    .children(skeleton)
                    .children(self.messages_load_error(cx))
                    .children(self.new_messages_bar(cx))
                    .children(self.messages_error_bar(cx))
                    .children(self.jump_to_present_bar(cx))
                    .into_any_element()
            }
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod picture_tests {
    use super::*;
    use crate::net::{Update, request_channel};
    use serde_json::json;
    use std::cell::Cell;
    use std::rc::Rc;

    /// Pictures of a page come in by the hundred, most of them out of sight: those redraw nothing, and one a view left
    /// a place for redraws the areas that show it.
    #[test]
    fn an_arrived_picture_redraws_the_areas_that_drew_without_it() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.simulate_resize(gpui::size(px(1280.), px(720.)));
                root.update(cx, |root, cx| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "1", "username": "me"},
                            "guilds": [],
                            "private_channels": [{
                                "id": "41", "type": 1,
                                "recipients": [{"id": "4", "username": "a", "avatar": "abc"}],
                            }],
                        }),
                    );
                    root.ready = true;
                    root.select_home(Some(41));
                    root.update(
                        Update::Messages {
                            channel: 41,
                            page: json!([]),
                            started_ms: 0,
                        },
                        cx,
                    );
                    cx.notify();
                });
                cx.run_until_parked();
                let redrawn: Rc<[Cell<u32>; KINDS]> = Rc::default();
                let views = root.read_with(cx, |root, _| root.regions.views.clone());
                let _subs: Vec<Subscription> = views
                    .iter()
                    .enumerate()
                    .map(|(index, view)| {
                        let redrawn = redrawn.clone();
                        cx.update(|_, cx| {
                            cx.observe(view, move |_, _| {
                                redrawn[index].set(redrawn[index].get() + 1);
                            })
                        })
                    })
                    .collect();
                let mut arrive = |key: &str| {
                    root.update(cx, |root, cx| {
                        let bytes = key.as_bytes().to_vec();
                        root.update(
                            Update::Image {
                                key: key.to_owned(),
                                bytes,
                                source: None,
                            },
                            cx,
                        );
                    });
                    cx.run_until_parked();
                    redrawn.iter().map(Cell::take).collect::<Vec<u32>>()
                };
                assert_eq!(arrive("avatar:77:nobody"), [0; KINDS]);
                let user = dc_state::User {
                    id: 4,
                    avatar: Some("abc".into()),
                    ..Default::default()
                };
                let areas = arrive(&super::super::avatar_source(&user).0);
                // The title bar shows it too, on the open tab.
                for shown in [Kind::Sidebar, Kind::Titlebar] {
                    assert!(areas[shown as usize] > 0, "{areas:?}");
                }
                for without in [Kind::Rail, Kind::Composer, Kind::UserPanel] {
                    assert_eq!(areas[without as usize], 0, "{areas:?}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

/// Which regions are cached views. All regions are cached by default so animations inside one area (such as
/// sidebar nameplates or composer cursor blinks) reuse the other areas' previous frames. The capture build can
/// override them (`GRAVECORD_REGIONS=0` turns all off, `all` or a comma-separated list enables specific regions).
// Keep `Kind::Composer` (index 6) uncached so focus/caret and platform input handler registration never
// serve stale paints after rapid DM/channel switches.
const CACHED: [bool; KINDS] = [
    true, true, true, true, true, true, false, true, true, true, true, true,
];

fn enabled(kind: Kind) -> bool {
    #[cfg(feature = "capture")]
    {
        static ON: std::sync::OnceLock<[bool; KINDS]> = std::sync::OnceLock::new();
        ON.get_or_init(|| match std::env::var("GRAVECORD_REGIONS").as_deref() {
            Ok("1" | "all") => [true; KINDS],
            Ok("0") => [false; KINDS],
            Ok(list) => {
                let mut on = [false; KINDS];
                for name in list.split(',') {
                    if let Some(index) = NAMES.iter().position(|known| *known == name) {
                        on[index] = true;
                    }
                }
                on
            }
            Err(_) => CACHED,
        })[kind as usize]
    }
    #[cfg(not(feature = "capture"))]
    CACHED[kind as usize]
}

/// Whether the capture build was told to leave `part` out (`GRAVECORD_HIDE=composer,user_panel,messages`), to measure
/// what the rest of the window costs a frame without it.
pub(crate) fn hidden(part: &str) -> bool {
    #[cfg(feature = "capture")]
    {
        static LIST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        LIST.get_or_init(|| std::env::var("GRAVECORD_HIDE").unwrap_or_default())
            .split(',')
            .any(|item| item == part)
    }
    #[cfg(not(feature = "capture"))]
    {
        let _ = part;
        false
    }
}

impl Regions {
    /// The composer as a region laid out at its measured height (the form overlaps the list by 16px, which the
    /// region's box does not include), or `None` when the composer is drawn inline.
    pub(crate) fn place_composer(&self) -> Option<AnyElement> {
        let view = self.views.get(Kind::Composer as usize)?;
        if !enabled(Kind::Composer) {
            return None;
        }
        let measured = self.composer.measured.get();
        let height = if measured > 0. {
            measured
        } else {
            COMPOSER_GUESS
        };
        self.composer.used.set(height);
        let style = style_of(Kind::Composer).h(px(height - 16.));
        let id = view.entity_id();
        MOUNTED.with(|mounted| mounted.borrow_mut().insert(id));
        Some(AnyView::from(view.clone()).cached(style).into_any_element())
    }

    /// The composer form's height at its last paint.
    #[cfg(all(test, feature = "capture"))]
    pub(crate) fn composer_measured(&self) -> f32 {
        self.composer.measured.get()
    }

    /// Measures the composer form while it paints. A height that differs from the one the region was laid out at
    /// redraws the main view, which lays the region out again at the new height.
    pub(crate) fn composer_probe(&self) -> impl IntoElement {
        let size = self.composer.clone();
        gpui::canvas(
            move |bounds, window, _| {
                let height = f32::from(bounds.size.height);
                size.measured.set(height);
                if (height - size.used.get()).abs() > 0.01
                    && size.used.get() > 0.
                    && let Some(root) = IDS.with(|ids| ids.borrow().0)
                {
                    window.on_next_frame(move |_, cx| cx.notify(root));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// Redraws the main view and every region: for a change of how things look that no state of the main view carries
/// (a global such as the theme, the saturation, the zoom or a reduced-motion switch). The regions reuse their last
/// frame until they are notified, so whatever changes a global the regions read calls this.
pub(crate) fn invalidate_all(cx: &mut App) {
    if let Some(root) = IDS.with(|ids| ids.borrow().0) {
        cx.notify(root);
    }
    notify_all(cx);
}

thread_local! {
    /// What the globals the regions read looked like at the last render of the main view.
    static LOOK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, feature = "capture"))]
thread_local! {
    /// A test counts what this thread's window draws again (`watch_for_tests`).
    static WATCHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A counter of the whole process as a part of the key of [`sync_look`]. The tests that run beside a watched window
/// move the same counters, so its key leaves them out.
pub(crate) fn shared_look(counter: u64) -> u64 {
    #[cfg(all(test, feature = "capture"))]
    if WATCHED.get() {
        return 0;
    }
    counter
}

/// Called each render of the main view with a key of the globals the regions read (theme, saturation, zoom, motion
/// preference, window activity, high contrast, the client theme). A key that differs from the last redraws every
/// region on the next frame, so a global that changed without a notify of the main view is never left stale.
pub(crate) fn sync_look(key: u64, window: &mut Window) {
    let before = LOOK.with(|look| look.replace(Some(key)));
    if before.is_some_and(|before| before != key) {
        window.on_next_frame(|_, cx| invalidate_all(cx));
    }
}

/// Whether a harness draw leaves the regions' cached frames alone (`GRAVECORD_NATURAL_DRAW=1`), as the window's own
/// frames do, instead of forcing every view to render again.
#[cfg(feature = "capture")]
pub(crate) fn natural_draw() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("GRAVECORD_NATURAL_DRAW").as_deref() == Ok("1"))
}

/// What the harness does before it draws a frame by hand. By default every view renders again. A natural draw
/// redraws only the views the window itself would: the dirty ones, and the ones that asked for another frame (the
/// next-frame callbacks a window runs between two draws are not run by a hand draw, so they are notified here).
#[cfg(feature = "capture")]
pub(crate) fn prepare_hand_draw(window: &mut Window, cx: &mut App) {
    if !natural_draw() {
        window.refresh();
        return;
    }
    let (views, everywhere) = motion::animating_views();
    for view in views {
        cx.notify(view);
    }
    if everywhere {
        invalidate_all(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_reused_includes_only_mounted_regions_that_did_not_render() {
        let a: EntityId = 1u64.into();
        let b: EntityId = 2u64.into();
        let c: EntityId = 3u64.into();
        let mounted: HashSet<EntityId> = [a, b].into_iter().collect();
        let rendered: HashSet<EntityId> = [a, c].into_iter().collect();
        let reused = compute_reused(&mounted, &rendered);
        assert!(reused.contains(&b));
        assert!(!reused.contains(&a));
        assert!(!reused.contains(&c));
    }

    #[test]
    fn a_wake_of_the_main_view_goes_through_its_pulse_once_placed() {
        let root: EntityId = 1u64.into();
        let region: EntityId = 2u64.into();
        let pulse: EntityId = 3u64.into();
        // Before the pulse is placed the main view itself is notified.
        assert_eq!(wake_target(root, Some(root), None), root);
        // Then the pulse stands in for it, so its observers (every region) are not told.
        assert_eq!(wake_target(root, Some(root), Some(pulse)), pulse);
        // A region is always woken itself.
        assert_eq!(wake_target(region, Some(root), Some(pulse)), region);
        assert_eq!(wake_target(region, None, Some(pulse)), region);
    }

    #[test]
    fn take_full_paint_tracks_partial_vs_full_region_renders() {
        let a: EntityId = 10u64.into();
        let b: EntityId = 20u64.into();
        MAIN_WINDOW.set(Some(7));
        MOUNTED.with(|m| *m.borrow_mut() = [a, b].into_iter().collect());
        // Only region `a` rendered: partial paint.
        SWEPT_RENDERED.with(|r| *r.borrow_mut() = [a].into_iter().collect());
        assert!(!take_full_paint(7));
        // Unrelated popout window always counts as full paint.
        assert!(take_full_paint(99));
        // Both mounted regions rendered: full paint.
        SWEPT_RENDERED.with(|r| *r.borrow_mut() = [a, b].into_iter().collect());
        assert!(take_full_paint(7));
        // Clean up thread-local state.
        MAIN_WINDOW.set(None);
        MOUNTED.with(|m| m.borrow_mut().clear());
        SWEPT_RENDERED.with(|r| r.borrow_mut().clear());
    }
}

#[cfg(test)]
mod fade_tests {
    #[test]
    fn translucent_panels_protect_the_input_and_the_typing_row() {
        for at_bottom in [true, false] {
            let inset = |typing, detached| {
                let (height, solid_at) = super::chat_fade_extent(typing, at_bottom);
                super::chat_clip_inset(detached, height, solid_at)
            };
            assert_eq!(inset(false, false), 16.);
            assert_eq!(inset(false, true), 0.);
            assert_eq!(inset(true, false), 24.);
            assert_eq!(inset(true, true), 24.);
        }
    }

    /// The three classes of module 33176: 16px clear to solid, and the typing row's 32px (solid from 8) and 96px
    /// (solid from 72).
    #[test]
    fn chat_fade_follows_the_typing_row_and_the_scroll() {
        assert_eq!(super::chat_fade_extent(false, true), (16., 16.));
        assert_eq!(super::chat_fade_extent(false, false), (16., 16.));
        assert_eq!(super::chat_fade_extent(true, true), (32., 8.));
        assert_eq!(super::chat_fade_extent(true, false), (96., 72.));
    }
}

#[cfg(all(test, feature = "capture"))]
mod named_draw_tests {
    use super::super::settings::client_theme;
    use super::super::watched::{frame, in_a_guild, one_channel};
    use super::wake_main;

    /// A test beside this one that shows a custom theme moves the count of the whole process: this window keeps the
    /// areas it has.
    #[test]
    fn a_theme_shown_by_another_test_redraws_no_area_here() {
        in_a_guild(one_channel(), |_, cx, watch| {
            for _ in 0..2 {
                frame(cx, 16);
            }
            watch.take();
            client_theme::count_change_for_test();
            cx.update(|_, cx| wake_main(cx));
            for _ in 0..3 {
                frame(cx, 16);
            }
            watch.main_alone("the theme of another test");
        });
    }

    /// Every draw is counted under the line that asked for it, and one of the whole window apart from one of a part.
    #[test]
    fn a_draw_is_counted_under_the_line_that_asked_for_it() {
        in_a_guild(one_channel(), |root, cx, _| {
            let count = |what: &str, line: u32| {
                let name = format!("{what}@regions.rs:{line}");
                crate::perf::tallies().get(name.as_str()).copied().unwrap_or(0)
            };
            let line = std::cell::Cell::new(0);
            for _ in 0..3 {
                root.update(cx, |_, cx| {
                    line.set(line!() + 1);
                    cx.notify();
                });
                cx.run_until_parked();
            }
            assert_eq!((count("draw_all", line.get()), count("draw_some", line.get())), (3, 0));
            for _ in 0..2 {
                root.update(cx, |_, cx| wake_main(cx));
                cx.run_until_parked();
            }
            let pulses: u64 = crate::perf::tallies()
                .iter()
                .filter(|(name, _)| name.starts_with("draw_some@regions.rs"))
                .map(|(_, count)| count)
                .sum();
            assert!(pulses >= 2, "the main view alone: {pulses}");
        });
    }
}
