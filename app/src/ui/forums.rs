//! Forum browsing: modules 473503 (preview batches), 7909 (archive/search), 207777 (active sorting),
//! 422844 (local filters), and the list geometry in channel/pt-forum-bugs-darker-cozy.
mod new_post;
pub(super) mod states;

use super::{Root, color, editor_style, icon};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::parity::Parity;
use dc_state::{Channel, Id, Message, Thread};
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ListAlignment, ListItemInit, ListOffset,
    ListState, Pixels, SharedString, Subscription, Task, Window, div, img, list, prelude::*, px,
    svg,
};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

/// One virtualized row in a forum's post list (`forum_column`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ForumRow {
    Header,
    Card(Id),
    GalleryRow(Vec<Id>),
    OlderDivider,
    /// A card, or a gallery row of them, that stands for a page on its way.
    Loading(usize),
    /// The account may not read the history: there are no older posts, or no search.
    NoHistory,
    NoSearch,
}

impl ForumRow {
    fn first_post(&self) -> Option<Id> {
        match self {
            Self::Card(id) => Some(*id),
            Self::GalleryRow(ids) => ids.first().copied(),
            _ => None,
        }
    }

    fn contains_post(&self, id: Id) -> bool {
        match self {
            Self::Card(post) => *post == id,
            Self::GalleryRow(ids) => ids.contains(&id),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ForumRowsKey {
    data_revision: u64,
    threads_len: usize,
    generation: u64,
    sort: u64,
    gallery: bool,
    columns: usize,
    tags: BTreeSet<Id>,
    match_all: bool,
    archived_len: usize,
    results_len: Option<usize>,
    below: states::Below,
}

pub(super) struct Forum {
    field: Entity<Editor>,
    _events: Subscription,
    debounce: Option<Task<()>>,
    query: String,
    generation: u64,
    sort: u64,
    gallery: bool,
    tags: BTreeSet<Id>,
    match_all: bool,
    guidelines: bool,
    menu: Option<&'static str>,
    posts: HashMap<Id, Message>,
    requested: HashSet<Id>,
    /// The posts of the loaded archive pages, in the order they came ([`older_threads`] draws the group).
    archived: Vec<Id>,
    /// Where the next archive page starts: 25 further for each page that arrived, as `ArchivedThreadsStore` counts.
    next_offset: usize,
    results: Option<Vec<Id>>,
    loading: bool,
    has_more: bool,
    /// `ArchivedThreadsStore` marks a failed page `failed`, and `getCanLoadMore` is false while it is set (module
    /// 45494); nothing is drawn for it. A 429 lets the next scroll retry once `retry_at` has passed.
    failed: bool,
    retry_at: Option<Instant>,
    list: ListState,
    rows: Vec<ForumRow>,
    row_heights: HashMap<ForumRow, Pixels>,
    thread_index: HashMap<Id, usize>,
    list_width: f32,
    card_width: f32,
    header_key: (bool, bool, bool, usize, Option<usize>, i32),
    rows_key: Option<ForumRowsKey>,
    synced_revision: Option<(u64, usize)>,
    cards_built: Cell<usize>,
    new_post: Option<NewPost>,
    /// `ForumActivePostStore.getCanAckThreads` (module 207777): set when a channel is selected, cleared once the
    /// list acks the forum.
    can_ack: bool,
    /// Whether the list wanted to ack the forum when it was last drawn: the ack goes out only when this turns true,
    /// as module 435470 `V3`'s effect runs when its condition changes.
    ack_wanted: bool,
    guide: states::Guide,
}

struct NewPost {
    title: Entity<Editor>,
    body: Entity<Editor>,
    tags: BTreeSet<Id>,
    sending: bool,
    /// The account tried to post before the title and the message were there.
    incomplete: bool,
    error: Option<String>,
    /// The post's files (`UploadStore.getUploads(id, FirstThreadMessage)`).
    files: Vec<super::uploads::Pending>,
    media: new_post::MediaState,
    /// The "Enter a tag..." field of the open tag list.
    tag_search: Option<(Entity<Editor>, Subscription)>,
    _events: Vec<Subscription>,
}

fn post_body(name: &str, content: &str, archive: Option<u64>, tags: &BTreeSet<Id>) -> Value {
    // Module 971389, forum create; 268761 supplies the three-day fallback. A leading `@silent` (677413) leaves the
    // content and sets `flags` to SUPPRESS_NOTIFICATIONS, which is otherwise left out.
    let (silent, content) = dc_state::split_silent_prefix(content);
    let mut body = json!({"name":name, "auto_archive_duration":archive.unwrap_or(4320),
        "applied_tags":tags.iter().map(Id::to_string).collect::<Vec<_>>(),
        "message":{"content":content,"sticker_ids":[]}});
    if silent {
        body["message"]["flags"] = json!(dc_state::SUPPRESS_NOTIFICATIONS_FLAG);
    }
    body
}

/// The chevron of the Sort & View and tags buttons: it points up while their popout is open.
fn chevron(open: bool) -> gpui::Svg {
    // Chevron, icon and label of both buttons are the captured pixels (171,172,178) = `--interactive-icon-default`.
    let chevron = icon("chevron_down", 20., "--interactive-icon-default");
    if open {
        chevron.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))
    } else {
        chevron
    }
}

/// The byte ranges of `name` that match `query`, ignoring case (the list's search highlight).
fn title_matches(name: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    // Offsets of `name` itself, also where lower-casing changes byte lengths (`İ`).
    super::search::match_ranges(name, &[query.trim()])
}

fn search_route(channel: Id, query: &str, tags: &BTreeSet<Id>, all: bool, offset: usize) -> String {
    let mut route = format!("/channels/{channel}/threads/search?");
    if query.is_empty() {
        route.push_str(&format!(
            "archived=true&sort_by=last_message_time&sort_order=desc&limit=25&offset={offset}"
        ));
    } else {
        route.push_str(&format!("name={}", super::search::encode(query)));
    }
    route.push_str(if all {
        "&tag_setting=match_all"
    } else {
        "&tag_setting=match_some"
    });
    if !tags.is_empty() {
        route.push_str("&tag=");
        route.push_str(&tags.iter().map(Id::to_string).collect::<Vec<_>>().join(","));
    }
    route
}

/// A failed page blocks further loads until the user changes the filter or reopens the forum; a 429 only holds
/// them back until its `retry_after` has passed.
fn can_retry(failed: bool, retry_at: Option<Instant>, now: Instant) -> bool {
    !failed || retry_at.is_some_and(|at| now >= at)
}

fn retry_deadline(report: &Value, now: Instant) -> Option<Instant> {
    if report["status"].as_u64() != Some(429) {
        return None;
    }
    let seconds = report["body"]["retry_after"].as_f64()?;
    (seconds.is_finite() && seconds > 0.).then(|| now + Duration::from_secs_f64(seconds.min(3600.)))
}

/// Text for a failed post creation: the cases of module 971389's catch, each as its toast body.
fn create_failure_text(report: &Value) -> String {
    let body = &report["body"];
    match body["code"].as_u64() {
        Some(160006) => dc_intl::tr("This server has reached the maximum number of active posts. Free up space by archiving a post.").to_owned(),
        Some(160007) => dc_intl::tr("This server has reached the maximum number of active announcement threads. Free up space by archiving a thread.").to_owned(),
        _ if report["status"].as_u64() == Some(429) => dc_intl::tr("You are being rate limited.").to_owned(),
        Some(50035) if body["errors"]["name"].is_object() => body["errors"]["name"]["_errors"][0]
            ["message"]
            .as_str()
            .unwrap_or(dc_intl::tr("An error occurred, please try again."))
            .to_owned(),
        _ => dc_intl::tr("An error occurred, please try again.").to_owned(),
    }
}

fn matching(thread: &Thread, tags: &BTreeSet<Id>, all: bool) -> bool {
    tags.is_empty()
        || if all {
            tags.iter().all(|tag| thread.applied_tags.contains(tag))
        } else {
            tags.iter().any(|tag| thread.applied_tags.contains(tag))
        }
}

fn active_threads(
    threads: &[Thread],
    parent: Id,
    sort: u64,
    tags: &BTreeSet<Id>,
    all: bool,
) -> Vec<Id> {
    let mut threads: Vec<_> = threads
        .iter()
        .filter(|t| t.parent_id == parent && !t.archived && matching(t, tags, all))
        .collect();
    threads.sort_by_key(|t| {
        (
            std::cmp::Reverse(t.pinned()),
            std::cmp::Reverse(sort_key(t, sort)),
        )
    });
    threads.into_iter().map(|t| t.id).collect()
}

fn sort_key(thread: &Thread, sort: u64) -> Id {
    if sort == 0 {
        thread.last_message_id.unwrap_or(thread.id)
    } else {
        thread.id
    }
}

/// The "Older Posts": the loaded archive pages and every other closed post this client knows, so a post closed after
/// the page was loaded moves down here instead of vanishing (`m` of module 45494). While the server has more pages,
/// a closed post older than the last loaded one waits for its page.
fn older_threads(
    threads: &[Thread],
    parent: Id,
    sort: u64,
    tags: &BTreeSet<Id>,
    all: bool,
    loaded: &[Id],
    has_more: bool,
) -> Vec<Id> {
    let last = loaded
        .last()
        .filter(|_| has_more)
        .and_then(|last| threads.iter().find(|t| t.id == *last))
        .map(|last| sort_key(last, sort));
    let mut threads: Vec<_> = threads
        .iter()
        .filter(|t| t.parent_id == parent && t.archived && matching(t, tags, all))
        .filter(|t| {
            last.is_none_or(|last| sort_key(t, sort) >= last) || loaded.contains(&t.id)
        })
        .collect();
    threads.sort_by_key(|t| std::cmp::Reverse(sort_key(t, sort)));
    threads.into_iter().map(|t| t.id).collect()
}

fn page_threads(body: &Value, parent: Id) -> Vec<Thread> {
    body["threads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Thread::from_value)
        .filter(|t| t.parent_id == parent)
        .collect()
}

fn gallery_columns(width: f32) -> (usize, f32) {
    // Module 745431, sR: minimum 320, maximum 450, gap 16.
    if width <= 320. {
        return (1, 320.);
    }
    let columns = ((width / 450. + width / 320.) / 2.).floor().max(1.) as usize;
    (
        columns,
        (width - 16. * (columns - 1) as f32) / columns as f32,
    )
}

fn gallery_height(width: f32, media: bool) -> f32 {
    120. + ((width - 26.) * if media { 0.5625 } else { 2. / 3. }).ceil()
}

/// Builds the virtualized row sequence for a forum channel's list or gallery layout.
fn build_forum_rows(
    active: &[Id],
    archived: &[Id],
    results: Option<&[Id]>,
    known: &HashMap<Id, usize>,
    gallery: bool,
    columns: usize,
) -> Vec<ForumRow> {
    let columns = columns.max(1);
    let mut rows = Vec::with_capacity(1 + active.len() + archived.len());
    rows.push(ForumRow::Header);
    let mut push_group = |ids: &[Id], older: bool| {
        let mut present = ids.iter().copied().filter(|id| known.contains_key(id)).peekable();
        if present.peek().is_none() {
            return;
        }
        if older {
            rows.push(ForumRow::OlderDivider);
        }
        if gallery {
            let mut chunk = Vec::with_capacity(columns);
            for id in present {
                chunk.push(id);
                if chunk.len() == columns {
                    rows.push(ForumRow::GalleryRow(std::mem::replace(
                        &mut chunk,
                        Vec::with_capacity(columns),
                    )));
                }
            }
            if !chunk.is_empty() {
                rows.push(ForumRow::GalleryRow(chunk));
            }
        } else {
            for id in present {
                rows.push(ForumRow::Card(id));
            }
        }
    };
    if let Some(results) = results {
        push_group(results, false);
    } else {
        push_group(active, false);
        // The divider stands between the two groups: alone, the older posts have no title (`sP` of module 745431).
        push_group(archived, active.iter().any(|id| known.contains_key(id)));
    }
    rows
}

/// Candidate anchor post IDs starting from `top_ix` downward, then upward, so deleting the top post still keeps
/// the viewport anchored on the nearest surviving post.
fn row_anchor_candidates(rows: &[ForumRow], top_ix: usize) -> Vec<Id> {
    let mut out = Vec::new();
    let start = top_ix.min(rows.len());
    for row in &rows[start..] {
        if let Some(id) = row.first_post() {
            out.push(id);
        }
    }
    for row in rows[..start].iter().rev() {
        if let Some(id) = row.first_post() {
            out.push(id);
        }
    }
    out
}

fn find_row_for_anchor(rows: &[ForumRow], candidates: &[Id]) -> Option<usize> {
    for &id in candidates {
        if let Some(ix) = rows.iter().position(|row| row.contains_post(id)) {
            return Some(ix);
        }
    }
    None
}

fn estimate_forum_row_height(row: &ForumRow, card_width: f32, media: bool) -> Pixels {
    match row {
        ForumRow::Header => px(118.),
        ForumRow::Card(_) => px(142.),
        ForumRow::GalleryRow(_) => px(gallery_height(card_width, media) + 16.),
        ForumRow::OlderDivider => px(40.),
        ForumRow::Loading(_) => px(states::LOADING_CARD),
        ForumRow::NoHistory | ForumRow::NoSearch => px(44.),
    }
}

/// The reaction a post card shows: the most reacted emoji of the first message, the first of equals (`lQ`, module
/// 435470).
fn top_reaction(message: &Message) -> Option<&dc_state::Reaction> {
    message.reactions.iter().rev().max_by_key(|r| r.count)
}

/// The image key and address of a forum tag's emoji: a custom emoji from the CDN, a unicode one as the web app's
/// picture of it (`getURL(emojiName)`, module 715434).
fn forum_tag_emoji(tag: &dc_state::ForumTag) -> Option<(String, String)> {
    if let Some(id) = tag.emoji_id {
        return Some((
            format!("custom:{id}"),
            format!("https://cdn.discordapp.com/emojis/{id}.webp?size=96"),
        ));
    }
    let name = tag.emoji_name.as_deref().filter(|name| !name.is_empty())?;
    let file = dc_tokens::emoji_file(name)?;
    Some((
        format!("emoji:{name}"),
        format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN),
    ))
}

/// The key a reaction's picture is stored under (`emoji:` for unicode, as a message's reactions use).
fn reaction_image_key(reaction: &dc_state::Reaction) -> String {
    match reaction.emoji_id {
        Some(id) => format!("custom:{id}"),
        None => format!("emoji:{}", reaction.name),
    }
}

/// ChannelChat is measured by a ResizeObserver (456412). The available page
/// has already lost both navigation columns and the theme gutters. Only the
/// preferred post width uses window.innerWidth (964404).
const POST_MIN: f32 = 450.;
const POST_RESERVE: f32 = 240. + 528. - 375.; // renderThreadSidebar, 289287
const POST_HANDLE: f32 = 8.;
const POST_DIVIDER: f32 = 1.;

fn post_sidebar_fits(page_width: f32) -> bool {
    // Module 743898 floats a sidebar when maxWidth <= minWidth.
    page_width - POST_RESERVE > POST_MIN
}

fn preferred_post_width(window_width: f32) -> f32 {
    ((window_width - 240.) / 2.).max(POST_MIN)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PostSplit {
    list: f32,
    pub(super) panel: f32,
}

fn post_split(split_view: bool, window_width: f32, page_width: f32) -> Option<PostSplit> {
    if !post_beside_list(split_view, page_width) {
        return None;
    }
    // 812771 clamps the panel, then adds the resize handle. At 1280
    // with the standard 375px navigation this leaves a 384px forum list.
    let panel = preferred_post_width(window_width).min(page_width - POST_RESERVE);
    Some(PostSplit {
        list: page_width - panel - POST_HANDLE - POST_DIVIDER,
        panel,
    })
}

/// A tag chip's outer width: the label plus `.pill_snX-u4`'s 1px border and 12px padding on both sides.
/// Chromium's inline text box is the text's width rounded UP to a `LayoutUnit` (1/64 px): the capture's chips are
/// 101.09375, 125.390625 and 86.03125 wide for labels our shaper measures 75.082, 99.386 and 60.018. gpui's own text
/// element rounds up to a whole pixel (`TextLayout::layout`'s `.ceil()`), which is why the chip is given this width.
fn tag_chip_width(label_width: f32) -> f32 {
    layout_unit(label_width) + 26.
}

/// The row key of "Open threads in split view" (`dc_proto::settings` `use_thread_sidebar`).
const THREADS_SPLIT_VIEW: &str = "chat_threads_split_view";

/// Whether an open post shows beside its forum's list: only with split view on and a docked sidebar.
fn post_beside_list(split_view: bool, page_width: f32) -> bool {
    split_view && post_sidebar_fits(page_width)
}

/// `divider_BkGrJJ` between the sort button and the tags: 0.797 px in the capture (51/64).
const DIVIDER_WIDTH: f32 = 0.796875;

/// A text width as Chromium's inline box has it: rounded up to 1/64 px.
fn layout_unit(width: f32) -> f32 {
    (width * 64.).ceil() / 64.
}

/// Chromium lays the chips out at fractional x (the list starts at `start`, chips 8px apart, a chip that does not fit
/// wraps to the start) and paints each from the pixel its left edge rounds to up to the pixel its right edge rounds
/// to. gpui rounds an authored width before layout, so the chips take those painted widths: with the capture's
/// 564.125 start, 101.094, 125.391 and 86.031 become 101, 126 and 86 (`pt-forum-bugs-current`).
fn snapped_chip_widths(start: f32, widths: &[f32], limit: f32) -> Vec<f32> {
    // Midpoints round toward zero in gpui and away from it in Chromium; none of these edges sits on one.
    let round = |value: f32| value.round();
    let mut x = start;
    widths
        .iter()
        .map(|width| {
            if x > start && x + width > start + limit {
                x = start;
            }
            let (left, right) = (x, x + width);
            x = right + 8.;
            round(right) - round(left)
        })
        .collect()
}

/// How many chips of the tag list fit on its first row (`.tagList` is 32px high and clips the wrapped rows; chips are
/// 8px apart) and where the last of them ends. The "All" button follows that end by 8px.
fn first_tag_row(widths: &[f32], limit: f32) -> (usize, f32) {
    first_chip_row(widths, 8., limit)
}

/// [`first_tag_row`] of chips `gap` apart.
fn first_chip_row(widths: &[f32], gap: f32, limit: f32) -> (usize, f32) {
    let (mut shown, mut end) = (0, 0.);
    for width in widths {
        let next = if shown == 0 {
            // A first chip wider than the list is clipped to it (`Low Prio…` in `pt-forum-post-open`).
            width.min(limit.max(0.))
        } else {
            end + gap + *width
        };
        if shown > 0 && next > limit {
            break;
        }
        end = next;
        shown += 1;
    }
    (shown, end)
}

/// The count inside "(N New)" (`unreadCount` of `k6`, module 435470): "1+" while it is unknown or zero, else the
/// count capped by the post's messages, and "25+" from 25.
fn unread_count_text(count: Option<u64>, messages: u64) -> String {
    match count {
        Some(n) if n > 0 => {
            let n = n.min(messages);
            if n >= 25 {
                "25+".to_owned()
            } else {
                n.to_string()
            }
        }
        _ => "1+".to_owned(),
    }
}

/// The width a label takes at a size and weight, as the text system shapes it in the active UI font.
fn measure_label(window: &mut Window, text: &str, size: f32, weight: f32) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let mut font = gpui::font(super::ui_font());
    // The families the root's text style falls back to: letters gg sans has not are as wide as they are drawn.
    font.fallbacks = Some(crate::intl::font_fallbacks());
    font.weight = FontWeight(weight);
    font.features = super::kerning();
    font.letter_spacing = super::ui_letter_spacing();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(crate::inline::one_line(text), px(size), &[run], None)
            .width,
    )
}

/// Discord assigns the forum starter the same snowflake as the post.
fn removed_forum_starter(event: &str, data: &Value) -> Option<Id> {
    if event == "THREAD_DELETE" {
        return data["id"].as_str()?.parse().ok();
    }
    let channel = data["channel_id"].as_str()?;
    let includes_first = match event {
        "MESSAGE_DELETE" => data["id"].as_str() == Some(channel),
        "MESSAGE_DELETE_BULK" => data["ids"]
            .as_array()?
            .iter()
            .any(|id| id.as_str() == Some(channel)),
        _ => false,
    };
    if includes_first {
        channel.parse().ok()
    } else {
        None
    }
}

/// Maximum reaction chips drawn in the forum post action strip (`rC` in module 891522):
/// `Math.floor((width - 280) / 58)` once measured, `3` before the first measure.
pub(super) fn max_forum_reactions(width: Option<f32>) -> usize {
    match width {
        Some(w) if w > 0. => ((w - 280.) / 58.).floor().max(0.) as usize,
        _ => 3,
    }
}

/// Whether the forum post action strip should be drawn stuck at the top of `list` (`rC` / `w` in module 891522).
///
/// When `Row::PostActions` is absent from `rows` (e.g. opened further down with the first message not in the loaded
/// window), the strip renders in its stuck header state (`w` in module 891522). When `Row::PostActions` is in `rows`,
/// it sticks as soon as its top edge scrolls above the list's viewport top (`position: sticky; top: -1px`).
pub(super) fn is_forum_strip_stuck(rows: &[super::Row], list: &gpui::ListState) -> bool {
    let Some(ix) = rows
        .iter()
        .position(|row| matches!(row, super::Row::PostActions))
    else {
        return true;
    };
    let viewport = list.viewport_bounds();
    if viewport.size.height <= px(0.) {
        let top = list.logical_scroll_top();
        return top.item_ix > ix && top.item_ix < list.item_count();
    }
    match list.bounds_for_item(ix) {
        Some(bounds) => bounds.top() < viewport.top(),
        None => {
            let top = list.logical_scroll_top();
            top.item_ix >= list.item_count() || ix < top.item_ix
        }
    }
}

fn apply_reaction_to_message(
    message: &mut Message,
    name: &str,
    emoji_id: Option<Id>,
    me: bool,
    add: bool,
) {
    let found = message
        .reactions
        .iter()
        .position(|reaction| reaction.name == name && reaction.emoji_id == emoji_id);
    match (found, add) {
        (Some(index), true) => {
            let reaction = &mut message.reactions[index];
            if !me || !reaction.me {
                reaction.count += 1;
                if me {
                    reaction.me = true;
                }
            }
        }
        (Some(index), false) => {
            let reaction = &mut message.reactions[index];
            if !me || reaction.me {
                reaction.count = reaction.count.saturating_sub(1);
                if me {
                    reaction.me = false;
                }
                if reaction.count == 0 && reaction.burst_count == 0 {
                    message.reactions.remove(index);
                }
            }
        }
        (None, true) => message.reactions.push(dc_state::Reaction {
            name: name.to_owned(),
            emoji_id,
            count: 1,
            me,
            ..dc_state::Reaction::default()
        }),
        (None, false) => {}
    }
}

impl Root {
    /// Keep the independent post preview in sync with message deletions.
    pub(super) fn forget_forum_starter(
        &mut self,
        event: &str,
        data: &Value,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            event,
            "THREAD_DELETE" | "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK"
        ) {
            return;
        }
        let Some(thread) = removed_forum_starter(event, data) else {
            return;
        };
        let mut changed = self.forum_starters.remove(&thread).is_some();
        for view in self.forums.values_mut() {
            if view.posts.remove(&thread).is_some() {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Mirrors own optimistic reaction toggles onto cached forum starter messages (used when the first message is
    /// outside the loaded message window).
    pub(super) fn apply_forum_starter_own_reaction(
        &mut self,
        channel: Id,
        message_id: Id,
        name: &str,
        emoji_id: Option<Id>,
        add: bool,
    ) {
        if channel != message_id {
            return;
        }
        if let Some(msg) = self.forum_starters.get_mut(&channel) {
            apply_reaction_to_message(msg, name, emoji_id, true, add);
        }
        for view in self.forums.values_mut() {
            if let Some(msg) = view.posts.get_mut(&channel) {
                apply_reaction_to_message(msg, name, emoji_id, true, add);
            }
        }
    }

    /// Mirrors gateway reaction events onto cached forum starter messages so the sticky strip stays live when the
    /// first message isn't in `stores.messages`.
    pub(super) fn sync_forum_starter_reaction(
        &mut self,
        event: &str,
        data: &Value,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            event,
            "MESSAGE_REACTION_ADD"
                | "MESSAGE_REACTION_REMOVE"
                | "MESSAGE_REACTION_REMOVE_ALL"
                | "MESSAGE_REACTION_REMOVE_EMOJI"
        ) {
            return;
        }
        let Some(channel) = data["channel_id"]
            .as_str()
            .and_then(|s| s.parse::<Id>().ok())
        else {
            return;
        };
        let Some(message_id) = data["message_id"]
            .as_str()
            .and_then(|s| s.parse::<Id>().ok())
        else {
            return;
        };
        if channel != message_id {
            return;
        }
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let actor = data["user_id"].as_str().and_then(|s| s.parse::<Id>().ok());
        let is_me = me.is_some() && actor == me;
        let emoji_name = data["emoji"]["name"].as_str().unwrap_or_default();
        let emoji_id = data["emoji"]["id"].as_str().and_then(|s| s.parse::<Id>().ok());
        let update = |msg: &mut Message| match event {
            "MESSAGE_REACTION_ADD" => {
                apply_reaction_to_message(msg, emoji_name, emoji_id, is_me, true);
            }
            "MESSAGE_REACTION_REMOVE" => {
                apply_reaction_to_message(msg, emoji_name, emoji_id, is_me, false);
            }
            "MESSAGE_REACTION_REMOVE_ALL" => msg.reactions.clear(),
            "MESSAGE_REACTION_REMOVE_EMOJI" => {
                msg.reactions
                    .retain(|r| !(r.name == emoji_name && r.emoji_id == emoji_id));
            }
            _ => {}
        };
        let mut changed = false;
        if let Some(msg) = self.forum_starters.get_mut(&channel) {
            update(msg);
            changed = true;
        }
        for view in self.forums.values_mut() {
            if let Some(msg) = view.posts.get_mut(&channel) {
                update(msg);
                changed = true;
            }
        }
        if changed {
            super::regions::wake_kinds(cx, &[super::regions::Kind::Messages]);
        }
    }

    /// The first message of a forum post (`rh.OA` in module 473503): prefers the live message in `stores.messages`,
    /// falling back to the cached starter preview when the loaded window does not reach the first message.
    fn forum_post_first_message(&self, forum: Id, post: Id) -> Option<&Message> {
        self.stores
            .messages
            .get(&post)
            .and_then(|messages| messages.iter().find(|m| m.id == post))
            .or_else(|| self.forums.get(&forum).and_then(|view| view.posts.get(&post)))
            .or_else(|| self.forum_starters.get(&post))
    }

    /// Requests `/channels/{forum}/post-data` for an open forum post whose starter message isn't loaded yet (`rh.OA`).
    pub(super) fn ensure_forum_starter_requested(&mut self) {
        let Some(forum) = self.open_post_forum() else {
            return;
        };
        let Some(post) = self.channel else {
            return;
        };
        if self.forum_post_first_message(forum, post).is_some() {
            return;
        }
        if !self
            .stores
            .windows
            .get(&post)
            .is_some_and(|w| w.has_more_before)
        {
            return;
        }
        if !self.requested.insert(format!("forum-starter:{post}")) {
            return;
        }
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("forum-starter:{forum}:{post}")),
            method: reqwest::Method::POST,
            route: format!("/channels/{forum}/post-data"),
            body: Some(json!({ "thread_ids": [post.to_string()] })),
        });
    }

    /// Copies a forum post's link and switches the Copy Link button to "Copied" for 2 seconds (`(0, ak.A)(!1, 2e3)` in
    /// module 891522).
    pub(super) fn copy_forum_post_link(&mut self, guild: Id, post: Id, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!(
            "https://discord.com/channels/{guild}/{post}"
        )));
        let copied_at = Instant::now();
        self.forum_link_copied = Some((post, copied_at));
        self.forum_link_copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(2))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .forum_link_copied
                    .is_some_and(|(id, at)| id == post && at == copied_at)
                {
                    this.forum_link_copied = None;
                    super::regions::wake_kinds(cx, &[super::regions::Kind::Messages]);
                    cx.notify();
                }
            });
        }));
        super::regions::wake_kinds(cx, &[super::regions::Kind::Messages]);
        cx.notify();
    }

    /// Forum previews can have the opener even when the thread's history
    /// has never been requested. An arbitrary reply is not the opener.
    pub(super) fn forum_starter_author(&self, forum: Id, thread: Id) -> Option<Id> {
        self.stores
            .messages
            .get(&thread)
            .and_then(|messages| messages.iter().find(|message| message.id == thread))
            .or_else(|| self.forums.get(&forum)?.posts.get(&thread))
            .filter(|message| message.channel_id == thread && message.id == thread)
            .map(|message| message.author.id)
    }

    /// The forum on screen: the open forum channel, or the forum of the open post (the list stays beside the post).
    pub(super) fn forum_id(&self) -> Option<Id> {
        let channel = self.channel?;
        let guild = self.current_guild()?;
        if guild
            .channels
            .iter()
            .any(|c| c.id == channel && c.is_forum())
        {
            return Some(channel);
        }
        let parent = guild.threads.iter().find(|t| t.id == channel)?.parent_id;
        guild
            .channels
            .iter()
            .any(|c| c.id == parent && c.is_forum())
            .then_some(parent)
    }

    pub(super) fn forum_channel(&self, id: Id) -> Option<&Channel> {
        self.current_guild()?.channels.iter().find(|c| c.id == id)
    }

    /// The forum whose post is open beside its list.
    pub(super) fn open_post_forum(&self) -> Option<Id> {
        self.forum_id().filter(|forum| self.channel != Some(*forum))
    }

    pub(super) fn forum_post_layout(&self, window_width: f32) -> Option<PostSplit> {
        self.open_post_forum()?;
        let split_view = match self.forum_post_full_view {
            Some(full) => !full,
            None => self.threads_split_view(),
        };
        post_split(split_view, window_width, self.page_width_for(window_width))
    }

    pub(super) fn forum_post_in_split_width(&self, window_width: f32) -> bool {
        self.forum_post_layout(window_width).is_some()
    }

    pub(super) fn forum_post_in_split(&self, window: &Window) -> bool {
        self.forum_post_in_split_width(f32::from(window.viewport_size().width))
    }

    pub(super) fn forum_post_in_split_viewport(&self) -> bool {
        self.forum_post_in_split_width(self.viewport.0)
    }

    pub(super) fn forum_post_can_split(&self) -> bool {
        post_sidebar_fits(self.page_width_for(self.viewport.0))
    }

    pub(super) fn open_forum_post_full_view(&mut self, id: Id, cx: &mut Context<Self>) {
        if let Some(guild) = self.guild_of_channel(id).or(self.guild) {
            self.select(guild, Some(id));
        }
        self.forum_post_full_view = Some(true);
        self.save_channel_full_view();
        cx.notify();
    }

    pub(super) fn open_forum_post_split_view(&mut self, id: Id, cx: &mut Context<Self>) {
        if let Some(guild) = self.guild_of_channel(id).or(self.guild) {
            self.select(guild, Some(id));
        }
        self.forum_post_full_view = Some(false);
        self.save_channel_full_view();
        cx.notify();
    }

    pub(super) fn forum_menu_is_open(&self) -> bool {
        self.forum_id()
            .and_then(|id| self.forums.get(&id))
            .is_some_and(|view| view.menu.is_some())
    }

    pub(super) fn close_forum_menu(&mut self) -> bool {
        self.forum_id()
            .and_then(|id| self.forums.get_mut(&id))
            .is_some_and(|view| view.menu.take().is_some())
    }
    #[cfg(feature = "capture")]
    pub(super) fn forum_editors(&self) -> Vec<Entity<Editor>> {
        let Some(view) = self.channel.and_then(|id| self.forums.get(&id)) else {
            return Vec::new();
        };
        if let Some(form) = &view.new_post {
            vec![form.title.clone(), form.body.clone()]
        } else {
            vec![view.field.clone()]
        }
    }

    fn open_forum_post(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .forum_channel(id)
            .is_some_and(|channel| self.can_write_post(channel))
        {
            return;
        }
        // Module 745431 opens the guidelines with the form until the account has posted here once.
        let guidelines = !new_post::guidelines_seen(id);
        let title = cx.new(|cx| {
            let mut style = editor_style();
            // `title_owUmX8`: `heading-lg/semibold`.
            style.size = 20.;
            style.line_height = 24.;
            style.font.weight = FontWeight(600.);
            let mut editor = Editor::new(style, cx);
            editor.set_placeholder_message("Title");
            editor.set_keeps_text(true);
            editor
        });
        let body = cx.new(|cx| {
            let mut editor = Editor::new(super::message_box_style(), cx);
            editor.set_keeps_text(true);
            editor.set_placeholder_message("Enter a message...");
            editor.set_markdown_preview(true);
            editor.set_max_height(px(360.));
            editor.set_enter_inserts_newline(true);
            editor
        });
        let events = [&title, &body]
            .into_iter()
            .map(|editor| {
                cx.subscribe(editor, move |this, _, event: &EditorEvent, cx| {
                    match event {
                        EditorEvent::Cancel => {
                            this.close_post_form(id);
                        }
                        // Enter in the title sends the form (`onSubmit` of module 745431 `ij`).
                        EditorEvent::Submit(_) => this.submit_forum_post(id, cx),
                        _ => {}
                    }
                    cx.notify();
                })
            })
            .collect();
        window.focus(&gpui::Focusable::focus_handle(title.read(cx), cx), cx);
        if let Some(view) = self.forums.get_mut(&id) {
            view.guidelines |= guidelines;
            view.new_post = Some(NewPost {
                title,
                body,
                tags: BTreeSet::new(),
                sending: false,
                incomplete: false,
                error: None,
                files: Vec::new(),
                media: Default::default(),
                tag_search: None,
                _events: events,
            });
        }
        cx.notify();
    }

    fn submit_forum_post(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some(channel) = self.forum_channel(id).cloned() else {
            return;
        };
        if !self.can_write_post(&channel) || self.post_slowed(&channel) {
            return;
        }
        let Some(form) = self.forums.get_mut(&id).and_then(|v| v.new_post.as_mut()) else {
            return;
        };
        let name = form.title.read(cx).text().trim().to_owned();
        let content = form.body.read(cx).text().trim().to_owned();
        form.incomplete =
            name.is_empty() || (content.is_empty() && form.files.is_empty());
        if form.sending
            || !new_post::ready(
                &name,
                &content,
                form.files.len(),
                new_post::tag_missing(&channel, &form.tags),
            )
        {
            return;
        }
        form.sending = true;
        form.error = None;
        form.media.open = false;
        let key = format!("forum-create:{id}");
        let body = post_body(
            &name,
            &content,
            channel.default_auto_archive_duration,
            &form.tags,
        );
        let (files, thumbnail) = new_post::uploads_of(&form.files);
        let _ = self.requests.send(if files.is_empty() {
            Request::Rest {
                key: Some(key),
                method: reqwest::Method::POST,
                route: format!("/channels/{id}/threads?use_nested_fields=true"),
                body: Some(body),
            }
        } else {
            Request::CreatePost {
                key,
                channel: id,
                body,
                files,
                thumbnail,
            }
        });
        cx.notify();
    }

    fn ensure_forum(&mut self, channel: &Channel, cx: &mut Context<Self>) {
        let id = channel.id;
        // `forum-fixture-empty` shows "Search or create a post..." to a member who may post, `pt-forum-bugs` plain
        // "Search" to one who may not.
        let can_post = !self.screening_pending()
            && self.can_in_channel(channel, dc_state::permissions::SEND_MESSAGES);
        if let std::collections::hash_map::Entry::Vacant(entry) = self.forums.entry(id) {
            let field = cx.new(|cx| {
                let mut style = editor_style();
                style.size = 20.;
                style.line_height = 28.;
                style.font.weight = FontWeight(600.);
                let mut editor = Editor::new(style, cx);
                editor.set_scrolling_single_line();
                if can_post {
                    editor.set_placeholder_message("Search or create a post...");
                } else {
                    editor.set_placeholder_key("5h0QOP");
                }
                editor
            });
            let events = cx.subscribe(&field, move |this, editor, event: &EditorEvent, cx| {
                let query = match event {
                    EditorEvent::Submit(text) => {
                        editor.update(cx, |editor, _| editor.set_text(text));
                        text.clone()
                    }
                    EditorEvent::Edited => editor.read(cx).text().to_owned(),
                    EditorEvent::Cancel => {
                        editor.update(cx, |editor, _| editor.set_text(""));
                        String::new()
                    }
                };
                let Some(view) = this.forums.get_mut(&id) else {
                    return;
                };
                view.query = query;
                view.generation += 1;
                let generation = view.generation;
                view.debounce = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(350))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .forums
                            .get(&id)
                            .is_some_and(|v| v.generation == generation)
                        {
                            this.reload_forum(id);
                            cx.notify();
                        }
                    });
                }));
                cx.notify();
            });
            let (override_gallery, override_sort) =
                super::plugin_hooks::override_forum_defaults::forum_defaults()
                    .map_or((None, None), |(gallery, sort)| (Some(gallery), Some(sort)));
            let list = ListState::new(0, ListAlignment::Top, px(400.));
            let weak = cx.weak_entity();
            list.set_scroll_handler(move |event, _, cx| {
                if event.count > 1 && event.visible_range.end >= event.count.saturating_sub(2) {
                    let _ = weak.update(cx, |this, cx| {
                        this.load_forum_page(id);
                        cx.notify();
                    });
                }
            });
            entry.insert(Forum {
                field,
                _events: events,
                debounce: None,
                query: String::new(),
                generation: 0,
                sort: override_sort.unwrap_or(channel.default_sort_order.unwrap_or(0)),
                gallery: override_gallery
                    .unwrap_or(channel.is_media() || channel.default_forum_layout == 2),
                tags: BTreeSet::new(),
                match_all: false,
                guidelines: false,
                menu: None,
                posts: HashMap::new(),
                requested: HashSet::new(),
                archived: Vec::new(),
                next_offset: 0,
                results: None,
                loading: false,
                has_more: true,
                failed: false,
                retry_at: None,
                list,
                rows: Vec::new(),
                row_heights: HashMap::new(),
                thread_index: HashMap::new(),
                list_width: 0.,
                card_width: 320.,
                header_key: (false, false, false, 0, None, 0),
                rows_key: None,
                synced_revision: None,
                cards_built: Cell::new(0),
                new_post: None,
                can_ack: true,
                ack_wanted: false,
                guide: states::Guide::default(),
            });
            self.load_forum_page(id);
        }
        let threads_len = self.current_guild().map_or(0, |g| g.threads.len());
        let rev_key = (self.data_revision, threads_len);
        if self
            .forums
            .get(&id)
            .is_some_and(|view| view.synced_revision == Some(rev_key))
        {
            return;
        }
        if let Some(view) = self.forums.get_mut(&id) {
            view.synced_revision = Some(rev_key);
        }
        self.check_guide(channel, cx);
        let known: Vec<_> = self
            .current_guild()
            .into_iter()
            .flat_map(|g| &g.threads)
            .filter(|t| t.parent_id == id && !t.archived)
            .map(|t| t.id)
            .collect();
        let view = self.forums.get_mut(&id).unwrap();
        let missing: Vec<_> = known
            .into_iter()
            .filter(|post| !view.posts.contains_key(post) && view.requested.insert(*post))
            .collect();
        for batch in missing.chunks(10) {
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("forum-preview:{id}:{}", batch[0])),
                method: reqwest::Method::POST,
                route: format!("/channels/{id}/post-data"),
                body: Some(
                    json!({"thread_ids":batch.iter().map(Id::to_string).collect::<Vec<_>>()}),
                ),
            });
        }
        // `REQUEST_FORUM_UNREADS` (module 435470, up to 180 posts): the unread posts whose count is not known yet,
        // each with the message its read state is acked to.
        let unknown: Vec<(Id, Id)> = self
            .current_guild()
            .into_iter()
            .flat_map(|g| &g.threads)
            .filter(|t| t.parent_id == id && !t.archived)
            .map(|t| t.id)
            .filter(|post| {
                self.stores.is_unread(*post)
                    && self
                        .stores
                        .account_events
                        .forum_unread_count(*post)
                        .is_none()
            })
            .map(|post| (post, self.stores.read_states.acked(post, 0)))
            .collect();
        let mut unknown = unknown;
        unknown.retain(|(post, _)| self.requested.insert(format!("forum-unreads:{post}")));
        unknown.truncate(180);
        if let Some(guild) = self.guild
            && !unknown.is_empty()
        {
            let _ = self.requests.send(Request::ForumUnreads {
                guild,
                channel: id,
                threads: unknown,
            });
        }
    }

    /// Opening the forum again retries a failed page (the failed entry is dropped when the filter changes in 45494).
    pub(super) fn forum_reopened(&mut self, channel: Id) {
        if let Some(view) = self.forums.get_mut(&channel)
            && view.failed
        {
            view.failed = false;
            view.retry_at = None;
        }
        // `CHANNEL_SELECT` refreshes the list's posts, which lets it ack the forum again.
        for view in self.forums.values_mut() {
            view.can_ack = true;
            view.ack_wanted = false;
        }
    }

    pub(super) fn forum_can_ack(&self, forum: Id) -> bool {
        self.forums.get(&forum).is_some_and(|view| view.can_ack)
    }

    pub(super) fn forum_acked(&mut self, forum: Id) {
        if let Some(view) = self.forums.get_mut(&forum) {
            view.can_ack = false;
        }
    }

    /// Records whether the list wants to ack `forum` now; true only when it did not on the previous draw.
    pub(super) fn forum_ack_turned_on(&mut self, forum: Id, wanted: bool) -> bool {
        self.forums.get_mut(&forum).is_some_and(|view| {
            let turned_on = wanted && !view.ack_wanted;
            view.ack_wanted = wanted;
            turned_on
        })
    }

    fn reload_forum(&mut self, channel: Id) {
        if let Some(view) = self.forums.get_mut(&channel) {
            view.generation += 1;
            view.archived.clear();
            view.next_offset = 0;
            view.results = None;
            view.loading = false;
            view.has_more = true;
            view.failed = false;
            view.retry_at = None;
            view.requested.clear();
            view.rows_key = None;
            view.synced_revision = None;
            view.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
        self.load_forum_page(channel);
    }

    fn load_forum_page(&mut self, channel: Id) {
        // Module 424798 `loadMore`: no history, no archive.
        if self
            .forum_channel(channel)
            .is_some_and(|forum| !self.can_read_forum(forum))
        {
            return;
        }
        let Some(view) = self.forums.get_mut(&channel) else {
            return;
        };
        if view.loading || !view.has_more || !can_retry(view.failed, view.retry_at, Instant::now())
        {
            return;
        }
        view.failed = false;
        view.retry_at = None;
        view.loading = true;
        let route = search_route(
            channel,
            &view.query,
            &view.tags,
            view.match_all,
            view.next_offset,
        );
        let _ = self.requests.send(Request::Rest {
            key: Some(format!("forum-page:{channel}:{}", view.generation)),
            method: reqwest::Method::GET,
            route,
            body: None,
        });
    }

    pub(super) fn forum_fetched(
        &mut self,
        key: &str,
        report: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(id) = key.strip_prefix("forum-create:") {
            if let Ok(id) = id.parse::<Id>() {
                let created = if report["ok"].as_bool() == Some(true) {
                    Thread::from_value(&report["body"]).filter(|t| t.parent_id == id)
                } else {
                    None
                };
                let guild_id = self
                    .stores
                    .guilds
                    .iter()
                    .find(|g| g.channels.iter().any(|c| c.id == id))
                    .map(|g| g.id);
                if let (Some(mut thread), Some(guild_id)) = (created, guild_id) {
                    thread.joined = true;
                    let post = thread.id;
                    if let Some(guild) = self.stores.guilds.iter_mut().find(|g| g.id == guild_id) {
                        guild.threads.retain(|t| t.id != post);
                        guild.threads.push(thread);
                    }
                    self.close_post_form(id);
                    if let Some(view) = self.forums.get_mut(&id) {
                        view.rows_key = None;
                        view.guidelines = false;
                    }
                    new_post::mark_guidelines_seen(id);
                    // `SLOWMODE_RESET_COOLDOWN` for `CreateThread` (module 971389).
                    self.set_slowmode(id, dc_state::slowmode::Kind::CreateThread, None, cx);
                    if self.channel == Some(id) {
                        self.select(guild_id, Some(post));
                    }
                } else {
                    self.post_failed(id, report, cx);
                }
            }
            cx.notify();
            return true;
        }
        let Some((kind, tail)) = key.split_once(':') else {
            return false;
        };
        if !matches!(kind, "forum-page" | "forum-preview" | "forum-starter") {
            return false;
        }
        let Some((channel, serial)) = tail.split_once(':') else {
            return true;
        };
        let Ok(channel) = channel.parse::<Id>() else {
            return true;
        };
        if kind == "forum-starter" {
            if report["ok"].as_bool() != Some(true) {
                return true;
            }
            let body = &report["body"];
            let mut images = Vec::new();
            for entry in body["threads"]
                .as_object()
                .into_iter()
                .flat_map(|v| v.values())
            {
                if let Some(message) = Message::from_value(&entry["first_message"]) {
                    for reaction in &message.reactions {
                        let url = match reaction.emoji_id {
                            Some(id) => Some(format!(
                                "https://cdn.discordapp.com/emojis/{id}.webp?size=96"
                            )),
                            None => dc_tokens::emoji_file(&reaction.name).map(|file| {
                                format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN)
                            }),
                        };
                        images.extend(url.map(|url| (reaction_image_key(reaction), url)));
                    }
                    self.stores
                        .users
                        .insert(message.author.id, message.author.clone());
                    if let Some(view) = self.forums.get_mut(&channel) {
                        view.posts.insert(message.channel_id, message.clone());
                    }
                    self.forum_starters.insert(message.channel_id, message);
                }
            }
            for (key, url) in images {
                self.request_image(key, url);
            }
            super::regions::wake_kinds(cx, &[super::regions::Kind::Messages]);
            cx.notify();
            return true;
        }
        let Some(view) = self.forums.get_mut(&channel) else {
            return true;
        };
        if kind == "forum-page" && serial.parse::<u64>().ok() != Some(view.generation) {
            return true;
        }
        if kind == "forum-page" {
            view.loading = false;
            view.rows_key = None;
        }
        if report["ok"].as_bool() != Some(true) {
            if kind == "forum-page" {
                view.failed = true;
                view.retry_at = retry_deadline(report, Instant::now());
                if !view.query.is_empty() {
                    // FORUM_SEARCH_FAILURE: loading ends and the results become an empty list (768953).
                    view.results = Some(Vec::new());
                }
            }
            cx.notify();
            return true;
        }
        let body = &report["body"];
        let mut messages = Vec::new();
        let guild_id = self
            .stores
            .guilds
            .iter()
            .find(|guild| guild.channels.iter().any(|known| known.id == channel))
            .map(|guild| guild.id);
        if kind == "forum-preview" {
            for entry in body["threads"]
                .as_object()
                .into_iter()
                .flat_map(|v| v.values())
            {
                messages.extend(Message::from_value(&entry["first_message"]));
                if let Some(guild) = guild_id
                    && let Some(member) =
                        dc_state::members::Member::from_value(&entry["owner"], None)
                {
                    self.stores.members.upsert(guild, member);
                }
            }
        } else {
            let threads = page_threads(body, channel);
            if let Some(guild) = guild_id {
                for thread in body["threads"].as_array().into_iter().flatten() {
                    if let Some(member) =
                        dc_state::members::Member::from_value(&thread["owner"], None)
                    {
                        self.stores.members.upsert(guild, member);
                    }
                }
            }
            let ids: Vec<_> = threads.iter().map(|t| t.id).collect();
            if view.query.is_empty() {
                for id in ids {
                    if !view.archived.contains(&id) {
                        view.archived.push(id);
                    }
                }
                view.next_offset += 25;
                view.has_more = body["has_more"].as_bool().unwrap_or(false) && !threads.is_empty();
            } else {
                view.results = Some(ids);
                view.has_more = false;
            }
            if let Some(guild) = self
                .stores
                .guilds
                .iter_mut()
                .find(|g| g.channels.iter().any(|c| c.id == channel))
            {
                for mut thread in threads {
                    if let Some(old) = guild.threads.iter_mut().find(|old| old.id == thread.id) {
                        thread.joined |= old.joined;
                        *old = thread;
                    } else {
                        guild.threads.push(thread);
                    }
                }
            }
            messages.extend(
                body["first_messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Message::from_value),
            );
        }
        let mut images = Vec::new();
        for message in messages {
            for attachment in &message.attachments {
                if attachment.is_image() {
                    images.push((
                        format!("forum-thumbnail:{}", attachment.id),
                        attachment.proxy_url.clone(),
                    ));
                }
            }
            if let Some(reaction) = top_reaction(&message) {
                let url = match reaction.emoji_id {
                    Some(id) => Some(format!(
                        "https://cdn.discordapp.com/emojis/{id}.webp?size=96"
                    )),
                    None => dc_tokens::emoji_file(&reaction.name)
                        .map(|file| format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN)),
                };
                images.extend(url.map(|url| (reaction_image_key(reaction), url)));
            }
            self.stores
                .users
                .insert(message.author.id, message.author.clone());
            view.posts.insert(message.channel_id, message);
        }
        for (key, url) in images {
            self.request_image(key, url);
        }
        cx.notify();
        true
    }

    /// A post's first message as one line of text with the inline styles it keeps (`formatInline` in module 745431's
    /// `e4`: bold, italic, underline and strikethrough; links and mentions stay plain).
    fn post_preview_text(
        &self,
        content: &str,
    ) -> (String, Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>) {
        let mut text = String::new();
        let mut runs = Vec::new();
        for span in dc_markdown::inline(content) {
            let start = text.len();
            text.push_str(&span.source().replace(['\r', '\n'], " "));
            let style = span.style;
            let mut run = gpui::HighlightStyle::default();
            if style.bold {
                run.font_weight = Some(FontWeight(700.));
            }
            if style.italic {
                run.font_style = Some(gpui::FontStyle::Italic);
            }
            if style.strike {
                run.strikethrough = Some(gpui::StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                });
            }
            if style.underline {
                run.underline = Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                });
            }
            if run != gpui::HighlightStyle::default() && text.len() > start {
                runs.push((start..text.len(), run));
            }
        }
        (text, runs)
    }

    fn forum_card(&self, channel: &Channel, thread: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.forums[&channel.id];
        let message = view.posts.get(&thread.id);
        let unread = self.stores.is_unread(thread.id);
        // `isNewForumThread` (module 218461): never opened, past the forum's ack when it was selected, and created
        // after the account joined the server.
        let joined = self.current_guild().map_or(u64::MAX, |guild| {
            dc_state::forum_counts::joined_or_now_ms(
                guild,
                chrono::Utc::now().timestamp_millis().max(0) as u64,
            )
        });
        let is_new = !thread.archived
            && self
                .stores
                .is_new_forum_thread(thread.id, channel.id, joined);
        let open = self.channel == Some(thread.id);
        let id = thread.id;
        let guild = self.guild;
        let tags: Vec<_> = thread
            .applied_tags
            .iter()
            .filter_map(|id| channel.available_tags.iter().find(|tag| tag.id == *id))
            .collect();
        let timestamp = if view.sort == 1 {
            id
        } else {
            thread.last_message_id.unwrap_or(id)
        };
        let elapsed =
            chrono::Utc::now().timestamp_millis() - ((timestamp >> 22) + 1_420_070_400_000) as i64;
        let ago = if elapsed > 30 * 86_400_000 {
            dc_intl::tr(">30d ago").to_owned()
        } else {
            super::threads::short_ago(elapsed)
        };
        let first_hidden = message
            .is_some_and(|m| self.is_blocked(m.author.id) || self.stores.is_ignored(m.author.id));
        let first_att = (!first_hidden)
            .then(|| {
                message.and_then(|m| {
                    m.attachments.iter().find(|a| {
                        a.is_image()
                            || a.content_type
                                .as_deref()
                                .is_some_and(|t| t.starts_with("video/"))
                    })
                })
            })
            .flatten();
        let thumbnail_obscured =
            first_att.is_some_and(|a| attachment_obscured(a, channel.nsfw));
        let thumbnail_video = first_att.is_some_and(|a| {
            a.content_type
                .as_deref()
                .is_some_and(|t| t.starts_with("video/"))
        });
        let thumbnail = (!first_hidden && !thumbnail_obscured)
            .then(|| {
                message
                    .and_then(|m| m.attachments.iter().find(|a| a.is_image()))
                    .and_then(|a| {
                        let key = format!("forum-thumbnail:{}", a.id);
                        let img = self.images.get(&key).cloned();
                        if img.is_none() {
                            self.images.want(key, a.proxy_url.clone());
                        }
                        img
                    })
            })
            .flatten();
        // The footer's reaction button (`.reaction_UNkajC.updateReactionButton`): the most reacted emoji of the first
        // message with its count, 28px high, read only here.
        let chip = message.and_then(top_reaction).map(|reaction| {
            let key = reaction_image_key(reaction);
            let picture = self.images.get(&key).cloned();
            if picture.is_none() {
                let url = match reaction.emoji_id {
                    Some(id) => Some(format!(
                        "https://cdn.discordapp.com/emojis/{id}.webp?size=96"
                    )),
                    None => dc_tokens::emoji_file(&reaction.name)
                        .map(|file| format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN)),
                };
                if let Some(url) = url {
                    self.images.want(key, url);
                }
            }
            div()
                .h(px(28.))
                .flex_none()
                .mr(px(4.))
                .px(px(6.))
                .rounded(px(8.))
                .border_1()
                .map(|chip| match super::settings::client_theme::reaction_look(false) {
                    Some((fill, border)) => chip.bg(fill).border_color(border),
                    None => chip
                        .border_color(gpui::transparent_black())
                        .bg(color("--reaction-background-default"))
                        .hover(|s| {
                            s.bg(color("--reaction-background-hover"))
                                .border_color(color("--reaction-border-hover"))
                        }),
                })
                .flex()
                .items_center()
                .child(
                    div()
                        .size(px(20.))
                        .children(picture.map(|picture| img(picture).size(px(20.)))),
                )
                .child(
                    div()
                        .ml(px(6.))
                        .min_w(px(12.))
                        .flex()
                        .justify_center()
                        .text_size(px(14.))
                        .line_height(px(14.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-subtle"))
                        .child(reaction.count.to_string()),
                )
        });
        div()
            .id(SharedString::from(format!("forum-post-{id}")))
            .when(thread.pinned(), |row| {
                row.parity_with_border("forum-pinned-card", 1.)
            })
            .w_full()
            .flex_none()
            .px(px(10.))
            .py(px(12.))
            .border_1()
            .rounded(px(12.))
            // `.container_SOY5H6` (5aa4942e5de32d82): hover and the open post take the raised surface and the strong
            // border; the open post one step higher.
            .when(open, |card| {
                card.border_color(color("--border-strong"))
                    .bg(color("--background-surface-higher"))
            })
            .when(!open, |card| {
                card.border_color(color("--border-subtle"))
                    .bg(color("--background-base-low"))
                    .hover(|s| {
                        s.bg(color("--background-surface-high"))
                            .border_color(color("--border-strong"))
                    })
            })
            .relative()
            .children(super::settings::client_theme::high_cover(11.))
            .cursor_pointer()
            .map(|row| Self::middle_click_tab(row, guild, Some(id), cx))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                let mods = event.modifiers();
                if (mods.control || mods.platform) && this.background_tab(guild, Some(id), cx) {
                    return;
                }
                if mods.shift {
                    this.open_forum_post_full_view(id, cx);
                } else if let Some(guild) = guild {
                    this.select(guild, Some(id));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    this.open_context_menu(
                        super::context_menu::Target::Thread(id),
                        event.position,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .flex()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .when(is_new || thread.pinned() || !tags.is_empty(), |row| {
                        row.child(
                            div()
                                .h(px(24.))
                                .mb(px(8.))
                                .flex()
                                .gap(px(8.))
                                .items_center()
                                // The NEW badge leads the tags row (`Ay` in module 52933).
                                .when(is_new, |row| {
                                    row.child(
                                        div()
                                            .h(px(16.))
                                            .px(px(8.))
                                            .rounded(px(8.))
                                            .bg(color("--brand-500"))
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--white"))
                                            .child(dc_intl::tr("NEW")),
                                    )
                                })
                                .when(thread.pinned(), |row| {
                                    row.child(
                                        div()
                                            .size(px(22.))
                                            .rounded_full()
                                            .bg(color("--brand-500"))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon("forum_pin", 16., "--white")),
                                    )
                                })
                                // `.pill_snX-u4.small`: 24px, 1px subtle border, 0 8px, `body-xs/semibold`.
                                .children(tags.iter().map(|tag| {
                                    let tag_id = tag.id;
                                    div()
                                        .id(SharedString::from(format!(
                                            "forum-post-{id}-tag-{tag_id}"
                                        )))
                                        // A tag's menu takes the press in developer mode; otherwise the post's does.
                                        .on_mouse_up(
                                            gpui::MouseButton::Right,
                                            cx.listener(
                                                move |this, event: &gpui::MouseUpEvent, _, cx| {
                                                    if this.open_forum_tag_menu(
                                                        tag_id,
                                                        event.position,
                                                        cx,
                                                    ) {
                                                        cx.stop_propagation();
                                                    }
                                                },
                                            ),
                                        )
                                        .rounded_full()
                                        .border_1()
                                        .border_color(color("--border-subtle"))
                                        .px(px(8.))
                                        .h(px(24.))
                                        .flex_none()
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .flex()
                                        .items_center()
                                        .font_weight(FontWeight(600.))
                                        .bg(color("--control-secondary-background-default"))
                                        .text_color(color("--control-secondary-text-default"))
                                        .child(crate::emoji_font::name(tag.name.clone()))
                                })),
                        )
                    })
                    // `.header_SOY5H6` pads 6px under `.headerText` (8px end margin, two lines at most).
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(600.))
                            .text_color(color(if unread {
                                "--text-strong"
                            } else {
                                "--text-muted"
                            }))
                            .mb(px(6.))
                            .mr(px(8.))
                            .max_h(px(48.))
                            .overflow_hidden()
                            .line_clamp(2)
                            .child(
                                crate::emoji_font::name_with(
                                    thread.name.clone(),
                                    title_matches(&thread.name, &view.query).into_iter().map(
                                        |range| {
                                            (
                                                range,
                                                gpui::HighlightStyle {
                                                    // `.highlight_*`: search matches, rgba(253, 184, 51, 0.3).
                                                    background_color: Some(
                                                        gpui::rgba(0xfdb8334d).into(),
                                                    ),
                                                    ..Default::default()
                                                },
                                            )
                                        },
                                    ).collect(),
                                ),
                            ),
                    )
                    // `.message_SOY5H6`: the author (`body-sm/semibold`, the role colour over the muted link
                    // colour, strong once the post has unread messages), ":", then the content at 4px,
                    // `font-weight: medium`, on one line.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(18.))
                            .overflow_hidden()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .child(match message {
                                Some(m) => {
                                    // Module 173404: a first message by someone blocked or ignored is not shown; the
                                    // line says so instead (`body-sm/medium`, `--text-muted`, `blockedMessage_SOY5H6`
                                    // italic).
                                    let hidden = if self.is_blocked(m.author.id) {
                                        Some(dc_intl::t("Lkp2fB"))
                                    } else if self.stores.is_ignored(m.author.id) {
                                        Some(dc_intl::t("yWK7ZM"))
                                    } else {
                                        None
                                    };
                                    if let Some(hidden) = hidden {
                                        div()
                                            .w_full()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .italic()
                                            .font_weight(FontWeight(500.))
                                            .text_color(color("--text-muted"))
                                            .child(hidden.to_owned())
                                            .into_any_element()
                                    } else {
                                        let name = self.guild_display_name(&m.author);
                                        let author_color = self.guild_author_color(
                                            m.author.id,
                                            if unread {
                                                "--text-strong"
                                            } else {
                                                "--text-muted"
                                            },
                                        );
                                        // A name with a display name style keeps its font.
                                        let author_id = m.author.id;
                                        let author_guild = self.guild;
                                        let author_aria = dc_intl::format(
                                            "CSIeU1",
                                            &[("name", name.as_str().into())],
                                        );
                                        let author_anchor = format!("forum-card-author-{}", m.id);
                                        let author_anchor_click = author_anchor.clone();
                                        let name_element = match self
                                            .name_styles(&m.author, self.guild)
                                        {
                                            Some(styles) => super::name_styles::name(
                                                format!("post-preview-{}", m.id),
                                                name,
                                                Some(&styles),
                                                super::name_styles::Display::Font,
                                            )
                                            .into_any_element(),
                                            None => match self.role_gradient_of(&m.author) {
                                                Some(colors) => div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(super::role_gradient::name(name, colors))
                                                    .into_any_element(),
                                                None => {
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(crate::emoji_font::name(name))
                                                        .into_any_element()
                                                }
                                            },
                                        };
                                        let (text, runs) = self.post_preview_text(&m.content);
                                        div()
                                            .flex()
                                            .items_center()
                                            .w_full()
                                            .min_w(px(0.))
                                            .child(
                                                div()
                                                    .id(SharedString::from(author_anchor.clone()))
                                                    .aria_label(author_aria)
                                                    .relative()
                                                    .cursor_pointer()
                                                    .flex()
                                                    .flex_none()
                                                    .font_weight(FontWeight(600.))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .id(SharedString::from(format!(
                                                                "{author_anchor}-name"
                                                            )))
                                                            .text_color(author_color)
                                                            .hover(|s| s.underline())
                                                            .child(name_element),
                                                    )
                                                    .child(self.anchor_probe(author_anchor))
                                                    .child(
                                                        div()
                                                            .text_color(color("--text-default"))
                                                            .child(":"),
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let bounds = this
                                                            .tip_anchors
                                                            .borrow()
                                                            .get(author_anchor_click.as_str())
                                                            .copied();
                                                        if let Some(bounds) = bounds {
                                                            this.open_profile(
                                                                author_id, bounds, false, cx,
                                                            );
                                                        }
                                                    }))
                                                    .on_mouse_up(
                                                        gpui::MouseButton::Right,
                                                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                                                            cx.stop_propagation();
                                                            this.open_context_menu(
                                                                super::context_menu::Target::User {
                                                                    user: author_id,
                                                                    guild: author_guild,
                                                                },
                                                                event.position,
                                                                cx,
                                                            );
                                                        }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .ml(px(4.))
                                                    .h(px(18.))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .font_weight(FontWeight(500.))
                                                    .text_color(color(if unread {
                                                        "--text-default"
                                                    } else {
                                                        "--text-muted"
                                                    }))
                                                    .child(
                                                        gpui::StyledText::new(text)
                                                            .with_highlights(runs),
                                                    ),
                                            )
                                            .into_any_element()
                                    }
                                }
                                None => div()
                                    .w_full()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .italic()
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::t("mE3KJN"))
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .mt(px(8.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .children(chip)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(icon("forum_reply_count", 14., "--text-default"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight(500.))
                                            .child(thread.message_count.to_string()),
                                    )
                                    // `unreadCount` (`k6`, module 435470): "1+" while the number of new messages is
                                    // unknown, else the count capped by the post's messages, "25+" from 25.
                                    .when(unread, |row| {
                                        let count = unread_count_text(
                                            self.stores
                                                .account_events
                                                .forum_unread_count(thread.id),
                                            thread.message_count,
                                        );
                                        row.child(
                                            div()
                                                .ml(px(4.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--text-brand"))
                                                .child(format!(
                                                    "({})",
                                                    dc_intl::format(
                                                        "z3PEth",
                                                        &[(
                                                            "count",
                                                            dc_intl::Arg::Str(
                                                                std::borrow::Cow::Owned(count)
                                                            ),
                                                        )],
                                                    )
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(16.))
                                    .text_color(color("--border-subtle"))
                                    .child("\u{2022}"),
                            )
                            .child({
                                let posted_tip = dc_intl::format(
                                    "13euCd",
                                    &[(
                                        "timestamp",
                                        dc_intl::Arg::Str(std::borrow::Cow::Borrowed(&ago)),
                                    )],
                                );
                                self.with_tip(
                                    format!("forum-posted-{id}"),
                                    super::tooltip::Tip::body(
                                        super::tooltip::Body::Text(posted_tip.into()),
                                        super::tooltip::Side::Top,
                                    ),
                                    div().id(format!("forum-ago-{id}")).child(ago.clone()),
                                    cx,
                                )
                            }),
                    ),
            )
            .children(if thumbnail_obscured {
                Some(
                    div()
                        .id(format!("forum-obscured-{id}"))
                        .aria_label(dc_intl::t("hqwnc2"))
                        .size(px(72.))
                        .rounded(px(8.))
                        .bg(super::settings::client_theme::solid("--background-base-lowest"))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.))
                        .font_weight(FontWeight(700.))
                        .text_color(color("--text-muted"))
                        .child("SPOILER")
                        .into_any_element(),
                )
            } else if let Some(picture) = thumbnail {
                Some(
                    img(picture)
                        .size(px(72.))
                        .rounded(px(8.))
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element(),
                )
            } else if thumbnail_video {
                Some(
                    div()
                        .id(format!("forum-video-{id}"))
                        .aria_label(dc_intl::t("FlNoSV"))
                        .size(px(72.))
                        .rounded(px(8.))
                        .bg(super::settings::client_theme::solid("--background-base-lowest"))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-muted"))
                        .child(div().max_w_full().text_center().child(dc_intl::t("FlNoSV")))
                        .into_any_element(),
                )
            } else {
                None
            })
            .into_any_element()
    }

    fn forum_gallery_card(
        &self,
        channel: &Channel,
        thread: &Thread,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = &self.forums[&channel.id];
        let message = view.posts.get(&thread.id);
        let id = thread.id;
        let guild = self.guild;
        let elapsed =
            chrono::Utc::now().timestamp_millis() - ((id >> 22) + 1_420_070_400_000) as i64;
        let ago = if elapsed > 30 * 86_400_000 {
            dc_intl::tr(">30d ago").to_owned()
        } else {
            super::threads::short_ago(elapsed)
        };
        let hidden_text = message.and_then(|m| match self.hidden_for_message(m) {
            (true, _) => Some(dc_intl::t("Lkp2fB")),
            (_, true) => Some(dc_intl::t("yWK7ZM")),
            _ => None,
        });
        let first_hidden = hidden_text.is_some();
        let first_att = (!first_hidden)
            .then(|| {
                message.and_then(|m| {
                    m.attachments.iter().find(|a| {
                        a.is_image()
                            || a.content_type
                                .as_deref()
                                .is_some_and(|t| t.starts_with("video/"))
                    })
                })
            })
            .flatten();
        let thumbnail_obscured =
            first_att.is_some_and(|a| attachment_obscured(a, channel.nsfw));
        let thumbnail_video = first_att.is_some_and(|a| {
            a.content_type
                .as_deref()
                .is_some_and(|t| t.starts_with("video/"))
        });
        let thumbnail = (!first_hidden && !thumbnail_obscured)
            .then(|| {
                message
                    .and_then(|m| m.attachments.iter().find(|a| a.is_image()))
                    .and_then(|a| {
                        let key = format!("forum-thumbnail:{}", a.id);
                        let img = self.images.get(&key).cloned();
                        if img.is_none() {
                            self.images.want(key, a.proxy_url.clone());
                        }
                        img
                    })
            })
            .flatten();
        let height = gallery_height(width, channel.is_media());
        div()
            .id(SharedString::from(format!("forum-gallery-post-{id}")))
            .when(thread.pinned(), |row| {
                row.parity_with_border("forum-pinned-gallery-card", 1.)
            })
            .w(px(width))
            .h(px(height))
            .flex_none()
            .border_1()
            .border_color(color("--border-subtle"))
            .rounded(px(12.))
            .bg(color("--background-base-low"))
            .relative()
            .children(super::settings::client_theme::high_cover(11.))
            .overflow_hidden()
            .cursor_pointer()
            .map(|row| Self::middle_click_tab(row, guild, Some(id), cx))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                let mods = event.modifiers();
                if (mods.control || mods.platform) && this.background_tab(guild, Some(id), cx) {
                    return;
                }
                if mods.shift {
                    this.open_forum_post_full_view(id, cx);
                } else if let Some(guild) = guild {
                    this.select(guild, Some(id));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    this.open_context_menu(
                        super::context_menu::Target::Thread(id),
                        event.position,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .px(px(12.))
                    .pt(px(12.))
                    .h(px(66.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .children(message.map(|m| {
                                // `.author_nwIAlp` body-sm/semibold; `.postCreationTimestamp_x1LvFB` is text-strong.
                                let author_id = m.author.id;
                                let author_guild = self.guild;
                                let display = self.guild_display_name(&m.author);
                                let author_aria =
                                    dc_intl::format("CSIeU1", &[("name", display.as_str().into())]);
                                let anchor_id = format!("forum-gallery-author-{}", m.id);
                                let anchor_click = anchor_id.clone();
                                div()
                                    .id(SharedString::from(anchor_id.clone()))
                                    .aria_label(author_aria)
                                    .relative()
                                    .cursor_pointer()
                                    .font_weight(FontWeight(600.))
                                    .text_color(
                                        self.guild_author_color(m.author.id, "--text-strong"),
                                    )
                                    .hover(|s| s.underline())
                                    .child(self.anchor_probe(anchor_id))
                                    .child(
                                        match self.role_gradient_of(&m.author).filter(|_| {
                                            self.name_styles(&m.author, self.guild).is_none()
                                        }) {
                                            Some(colors) => {
                                                super::role_gradient::name(display, colors)
                                                    .into_any_element()
                                            }
                                            None => super::name_styles::name(
                                                format!("post-author-{}", m.id),
                                                display,
                                                self.name_styles(&m.author, self.guild).as_ref(),
                                                super::name_styles::Display::Font,
                                            )
                                            .into_any_element(),
                                        },
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let bounds = this
                                            .tip_anchors
                                            .borrow()
                                            .get(anchor_click.as_str())
                                            .copied();
                                        if let Some(bounds) = bounds {
                                            this.open_profile(author_id, bounds, false, cx);
                                        }
                                    }))
                                    .on_mouse_up(
                                        gpui::MouseButton::Right,
                                        cx.listener(
                                            move |this, event: &gpui::MouseUpEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.open_context_menu(
                                                    super::context_menu::Target::User {
                                                        user: author_id,
                                                        guild: author_guild,
                                                    },
                                                    event.position,
                                                    cx,
                                                );
                                            },
                                        ),
                                    )
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight(400.))
                                    .text_color(color("--text-strong"))
                                    .child(ago),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(600.))
                            .text_color(color(if self.stores.is_unread(id) {
                                "--text-strong"
                            } else {
                                "--text-muted"
                            }))
                            .child(crate::emoji_font::name(thread.name.clone())),
                    ),
            )
            .child(
                div()
                    .mx(px(12.))
                    .h(px(height - 120.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .overflow_hidden()
                    .relative()
                    .child(if thumbnail_obscured {
                        div()
                            .id(format!("forum-gallery-obscured-{id}"))
                            .aria_label(dc_intl::t("hqwnc2"))
                            .size_full()
                            .bg(super::settings::client_theme::solid("--background-base-lowest"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .px(px(10.))
                                    .py(px(4.))
                                    .rounded_full()
                                    .bg(color("--background-mod-strong"))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(color("--text-strong"))
                                    .child("SPOILER"),
                            )
                            .into_any_element()
                    } else if let Some(picture) = thumbnail {
                        img(picture)
                            .w_full()
                            .h_full()
                            .rounded(px(7.))
                            .object_fit(gpui::ObjectFit::Cover)
                            .into_any_element()
                    } else if thumbnail_video {
                        div()
                            .id(format!("forum-gallery-video-{id}"))
                            .aria_label(dc_intl::t("FlNoSV"))
                            .size_full()
                            .bg(super::settings::client_theme::solid("--background-base-lowest"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-muted"))
                            .child(dc_intl::t("FlNoSV"))
                            .into_any_element()
                    } else if let Some(hidden) = hidden_text {
                        // `iV` of module 745431.
                        div()
                            .p(px(12.))
                            .italic()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-muted"))
                            .child(hidden)
                            .into_any_element()
                    } else {
                        div()
                            .p(px(12.))
                            .text_color(color("--text-muted"))
                            // `.textContentRead_x1LvFB`: a read post's preview text is muted.
                            .children(message.map(|m| {
                                self.content_tinted(
                                    m,
                                    if self.stores.is_unread(id) {
                                        "--text-default"
                                    } else {
                                        "--text-muted"
                                    },
                                )
                            }))
                            .into_any_element()
                    })
                    .when(thread.pinned(), |row| {
                        row.child(
                            div()
                                .absolute()
                                .left(px(12.))
                                .bottom(px(8.))
                                .size(px(22.))
                                .rounded_full()
                                .bg(color("--brand-500"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon("forum_pin", 16., "--white")),
                        )
                    }),
            )
            .child(
                div()
                    .px(px(12.))
                    .pt(px(12.))
                    .h(px(48.))
                    .flex()
                    .gap(px(6.))
                    .text_size(px(14.))
                    .line_height(px(24.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-muted"))
                    .child(icon("forum_reply_count", 14., "--text-muted"))
                    .child(thread.message_count.to_string()),
            )
            .into_any_element()
    }

    pub(super) fn forum_view_in(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(channel) = self.current_channel().cloned() else {
            return div().into_any_element();
        };
        self.forum_column(channel, None, window, cx)
    }

    /// Script step `unread posts`: every post of `forum` gets a message newer than the last ack.
    #[cfg(feature = "capture")]
    pub(crate) fn script_unread_posts(&mut self, forum: Id, cx: &mut Context<Self>) {
        let posts: Vec<Id> = self
            .current_guild()
            .into_iter()
            .flat_map(|g| &g.threads)
            .filter(|t| t.parent_id == forum)
            .map(|t| t.id)
            .collect();
        for post in posts {
            self.stores
                .read_states
                .message_created(post, u64::MAX >> 1, None, false);
        }
        cx.notify();
    }

    /// The member list does not count: `getSection` (module 799704) answers `SIDEBAR_CHAT`
    /// whenever a sidebar is open, so the member list is hidden beside an open post.
    /// "Open threads in split view" (`useThreadSidebar`, settings proto `text_and_images.use_thread_sidebar`, on by
    /// default). Off, `openThreadSidebarForViewing` (module 747926 `JA`) closes the sidebar and opens the thread as
    /// its own channel, so a post fills the chat view instead of opening beside its forum's list.
    pub(super) fn threads_split_view(&self) -> bool {
        self.pref_on(THREADS_SPLIT_VIEW, true)
    }

    /// A forum's list beside its open post (`threadSidebarOpen_z_gUBg`): the 385px list column and the 512px post
    /// panel, 8px apart on the lowest surface. `None` when no post of a forum is open.
    pub(super) fn forum_split_view(
        &mut self,
        split: PostSplit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let forum = self.open_post_forum()?;
        let channel = self.forum_channel(forum)?.clone();
        let list_width = split.list;
        let list = self.forum_column(channel, Some(list_width), window, cx);
        let panel = self.forum_post_panel(forum, split.panel, cx);
        Some(
            div()
                .flex()
                .flex_1()
                .min_w(px(0.))
                .h_full()
                .child(
                    div()
                        .flex()
                        .w(px(list_width))
                        .flex_none()
                        .h_full()
                        .child(list),
                )
                .child(
                    div()
                        .w(px(POST_DIVIDER + POST_HANDLE))
                        .flex_none()
                        .h_full()
                        // Between a floating-panel theme's panels the window shows.
                        .when(super::theme_layout().is_none(), |gap| {
                            gap.bg(color("--background-base-lowest"))
                        }),
                )
                .child(panel)
                .into_any_element(),
        )
    }

    /// The panel of an open post: its header (title, More, Close), the messages and the composer.
    fn forum_post_panel(&mut self, forum: Id, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let layout = super::theme_layout();
        let title = self.current_thread().map(|t| t.name).unwrap_or_default();
        let thread = self.channel;
        let guild = self.guild;
        let button = |id: &'static str, name: &'static str| {
            div()
                .id(id)
                .group(id)
                .relative()
                .size(px(32.))
                // `toolbar_ybUK7Z` (pt-forum-post-open): the 32px buttons sit at y 41, one pixel under the 48px
                // bar's centre.
                .mt(px(2.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(
                    svg()
                        .path(format!("icons/{name}.svg"))
                        .size(px(20.))
                        .flex_none()
                        .text_color(color("--text-muted")),
                )
        };
        let header = div()
            .flex_none()
            .h(px(super::channel_header_height()))
            // A floating-panel theme's header is a panel with a border of its own.
            .when(layout.is_none(), |header| {
                header
                    .border_b_1()
                    .border_color(color("--background-mod-subtle"))
                    .when_some(super::settings::client_theme::over_chat_fill(), |header, fill| {
                        header.bg(fill)
                    })
                    .relative()
                    .children(super::settings::client_theme::header_bar_cover())
            })
            .pl(px(16.))
            // The toolbar ends 9px short of the panel edge (1271 of 1280 in pt-forum-post-open).
            .pr(px(self.title_clearance(9., 0.)))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("forum-post-panel-title")
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .when_some(thread, |el, id| {
                        el.cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_forum_post_full_view(id, cx);
                            }))
                    })
                    .child(crate::emoji_font::name(title)),
            )
            .children(thread.map(|id| {
                let slashed = self.thread_bell_slashed(id);
                self.with_tip(
                    "forum-post-notifications",
                    super::tooltip::Tip::text(
                        dc_intl::tr("Notification Settings"),
                        super::tooltip::Side::Bottom,
                    ),
                    button(
                        "forum-post-notifications",
                        if slashed { "bell_muted" } else { "bell" },
                    )
                    .child(self.anchor_probe("forum-post-notifications")),
                    cx,
                )
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    this.tip = None;
                    this.toggle_thread_notify_menu(
                        id,
                        "forum-post-notifications",
                        event.modifiers().shift,
                        cx,
                    );
                }))
            }))
            .child(
                button("forum-post-more", "more_horizontal").on_click(cx.listener(
                    move |this, event: &gpui::ClickEvent, _, cx| {
                        if let Some(thread) = thread {
                            this.context.thread_surface =
                                super::context_menu::ThreadMenuSurface::Toolbar;
                            this.open_context_menu(
                                super::context_menu::Target::Thread(thread),
                                event.position(),
                                cx,
                            );
                        }
                    },
                )),
            )
            .child(button("forum-post-close", "x_small").on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(guild) = guild {
                        this.select(guild, Some(forum));
                    }
                    cx.notify();
                },
            )));
        let messages = self.regions.place(
            super::regions::Kind::Messages,
            super::regions::style_of(super::regions::Kind::Messages),
        );
        let composer = if self.screening_pending() {
            self.screening_composer(cx)
        } else if self.follow_blocker_applies() {
            self.follow_composer(cx)
        } else {
            self.regions
                .place_composer()
                .unwrap_or_else(|| self.composer_bar(cx).into_any_element())
        };
        if let Some(layout) = layout {
            let body = div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(messages)
                .child(composer);
            return super::theme_side_chat(layout, width, header, body).into_any_element();
        }
        div()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-base-lower"))
            .child(header)
            .child(messages)
            .child(composer)
            .into_any_element()
    }

    /// `container_Wp3SYH`: the 64px icon over the post title at 32px, 16px in from the list's edges.
    pub(super) fn forum_post_intro(&self) -> AnyElement {
        let title = self.current_thread().map(|t| t.name).unwrap_or_default();
        div()
            .px(px(16.))
            .pt(px(16.))
            // `container_Wp3SYH` is 136px: 16 + 64 icon + 8 + 40 title + 8 (`pt-forum-post-open`).
            .pb(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .size(px(64.))
                    .flex()
                    .items_center()
                    .justify_center()
                    // `icon_Wp3SYH`: 40px in the 64px circle, drawn in the grey of the captured pixels (171,172,178).
                    .child(icon("forum_reply_count", 40., "--interactive-icon-default")),
            )
            .child(
                div()
                    .mt(px(8.))
                    .text_size(px(32.))
                    .line_height(px(40.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(crate::emoji_font::name(title)),
            )
            .into_any_element()
    }

    /// Measured content width of the forum strip inside `list` (clearing the 16px scrollbar gutter in main chat).
    fn forum_strip_width(&self, list: &gpui::ListState, has_gutter: bool) -> Option<f32> {
        let w = f32::from(list.viewport_bounds().size.width);
        if w <= 0. {
            None
        } else if has_gutter {
            Some((w - 16.).max(0.))
        } else {
            Some(w)
        }
    }

    /// `container_HeWz1C` (module 891522 `rC`): reactions + add-reaction on the left, Follow / Copy Link / (when
    /// stuck) Jump To Top on the right.
    fn forum_post_actions_bar(
        &self,
        stuck: bool,
        width: Option<f32>,
        side: Option<super::thread_side::SideKind>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thread = self.current_thread();
        let id = thread.as_ref().map_or(0, |t| t.id);
        let parent_id = thread.as_ref().map_or(0, |t| t.parent_id);
        let following = thread.as_ref().is_some_and(|t| t.joined);
        let guild = self.guild.unwrap_or_default();
        let lurking = self.lurked_guild_of(id).is_some();
        let forum = self.forum_channel(parent_id);
        // The control is hidden while a member is still screened or cannot react (`pt-forum-post-open` has none).
        let can_react = !self.screening_pending()
            && forum.is_some_and(|forum| {
                self.can_in_channel(forum, dc_state::permissions::ADD_REACTIONS)
            });
        let max_chips = max_forum_reactions(width);
        let starter = self.forum_post_first_message(parent_id, id);
        let has_reactions = starter.is_some_and(|message| {
            message
                .reactions
                .iter()
                .any(|reaction| reaction.count > 0 || reaction.burst_count > 0)
        });
        let scope = match (stuck, side) {
            (false, None) => "forum-strip-",
            (true, None) => "forum-stuck-",
            (false, Some(_)) => "forum-side-strip-",
            (true, Some(_)) => "forum-side-stuck-",
        };
        let chips = starter
            .filter(|_| has_reactions && max_chips > 0)
            .and_then(|message| {
                let mut trimmed = message.clone();
                trimmed.reactions.truncate(max_chips);
                self.reactions_scoped(&trimmed, scope, false, cx)
            });
        let tip_side = if stuck {
            super::tooltip::Side::Bottom
        } else {
            super::tooltip::Side::Top
        };
        // Official `rC`: when there are no reactions yet and the forum defines `default_reaction_emoji`, show it as a
        // count-less quick-react pill before the "React to Post" button.
        let default_chip = (!has_reactions && can_react && starter.is_some())
            .then(|| forum.and_then(|f| f.default_reaction_emoji.as_ref()))
            .flatten()
            .and_then(|default_emoji| {
                let (emoji_id, emoji_name, animated) = match default_emoji.emoji_id {
                    Some(eid) => {
                        let custom = self
                            .current_guild()
                            .and_then(|g| g.emojis.iter().find(|e| e.id == eid));
                        let name = custom
                            .map(|e| e.name.clone())
                            .or_else(|| default_emoji.emoji_name.clone())?;
                        (Some(eid), name, custom.is_some_and(|e| e.animated))
                    }
                    None => (None, default_emoji.emoji_name.clone()?, false),
                };
                let image = match emoji_id {
                    Some(eid) => {
                        let key = format!("emoji-id:{eid}");
                        let img = self.images.get(&key).cloned();
                        if img.is_none() {
                            self.images.want(
                                key,
                                super::media_image::custom_reaction_emoji_url(
                                    eid,
                                    animated,
                                    self.pref_on("animate_emojis", true),
                                ),
                            );
                        }
                        img
                    }
                    None => {
                        let key = format!("emoji:{emoji_name}");
                        let img = self.images.get(&key).cloned();
                        if img.is_none()
                            && let Some(file) = dc_tokens::emoji_file(&emoji_name)
                        {
                            self.images.want(
                                key,
                                format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN),
                            );
                        }
                        img
                    }
                };
                let route_emoji = match emoji_id {
                    Some(eid) => format!("{emoji_name}:{eid}"),
                    None => emoji_name.clone(),
                };
                let emoji_el = match image {
                    Some(picture) => img(picture).size(px(20.)).into_any_element(),
                    None => div()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .child(emoji_name.clone())
                        .into_any_element(),
                };
                Some(
                    div()
                        .id(SharedString::from(format!("{scope}default-reaction")))
                        .h(px(30.))
                        .px(px(6.))
                        .mr(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .map(|chip| match super::settings::client_theme::reaction_look(false) {
                            Some((fill, border)) => chip.bg(fill).border_color(border),
                            None => chip
                                .border_color(gpui::transparent_black())
                                .bg(color("--reaction-background-default"))
                                .hover(|s| {
                                    s.bg(color("--reaction-background-hover"))
                                        .border_color(color("--reaction-border-hover"))
                                })
                                .active(|s| {
                                    s.bg(color("--reaction-background-active"))
                                        .border_color(color("--reaction-border-active"))
                                }),
                        })
                        .cursor_pointer()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .child(emoji_el)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(guild) = this.lurked_guild_of(id) {
                                this.open_lurker_popout(
                                    guild,
                                    super::blocked::LurkerPopoutKind::Reactions,
                                    cx,
                                );
                                return;
                            }
                            this.track_reaction(&route_emoji);
                            this.send_and_apply_reaction(
                                id,
                                id,
                                super::menu::ReactionOp {
                                    emoji: route_emoji.clone(),
                                    add: true,
                                    location: "Forum Toolbar",
                                    burst: false,
                                },
                                cx,
                            );
                        })),
                )
            });
        // `.addReactButton_HeWz1C`: shown both when empty (with "React to Post") and next to existing chips (icon only).
        let add_button = (can_react && starter.is_some()).then(|| {
            let btn = div()
                .id(SharedString::from(format!("{scope}add-reaction")))
                .h(px(30.))
                .min_w(px(32.))
                .when(!has_reactions, |b| b.pl(px(9.)).pr(px(10.)).gap(px(8.)))
                .when(has_reactions, |b| b.px(px(6.)))
                .border_1()
                .border_color(color("--control-secondary-border-default"))
                .rounded(px(8.))
                .bg(color("--control-secondary-background-default"))
                .hover(|s| {
                    s.bg(color("--control-secondary-background-hover"))
                        .border_color(color("--control-secondary-border-hover"))
                })
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .text_size(px(14.))
                .line_height(px(16.))
                .font_weight(FontWeight(500.))
                .text_color(color("--control-secondary-text-default"))
                .child(icon(
                    "menu_add_reaction",
                    18.,
                    "--control-secondary-text-default",
                ))
                .when(!has_reactions, |b| b.child(dc_intl::t("xpOyTO")))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_picker(
                        super::picker::Target::Reaction {
                            channel: id,
                            message: id,
                        },
                        event.position(),
                        window,
                        cx,
                    );
                }));
            self.with_tip(
                format!("{scope}add-reaction-tip"),
                super::tooltip::Tip::text(dc_intl::t("lfIHs4"), tip_side),
                btn,
                cx,
            )
        });
        let secondary = |name: String| {
            div()
                .id(SharedString::from(name))
                .h(px(32.))
                .border_1()
                .border_color(color("--border-subtle"))
                .rounded(px(8.))
                .bg(color("--control-secondary-background-default"))
                .hover(|s| s.bg(color("--control-secondary-background-hover")))
                .cursor_pointer()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
        };
        let copied = self
            .forum_link_copied
            .is_some_and(|(copied_id, at)| copied_id == id && at.elapsed() < Duration::from_secs(2));
        let follow_btn = (!lurking).then(|| {
            let btn = secondary(format!("{scope}follow"))
                .px(px(11.))
                .gap(px(4.))
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--control-secondary-text-default"))
                .child(icon(
                    if following { "checkmark_large" } else { "bell" },
                    16.,
                    "--control-secondary-text-default",
                ))
                .child(if following {
                    dc_intl::t("7OkUzs")
                } else {
                    dc_intl::t("3aOv+h")
                })
                .on_click(cx.listener(move |this, _, _, _| {
                    // `joinThread` / `leaveThread` (module 7909) with the "Forum Toolbar" location of the
                    // Follow button (module 891522): the gateway's THREAD_MEMBER_UPDATE follows.
                    let (method, route) = if following {
                        (
                            reqwest::Method::DELETE,
                            format!("/channels/{id}/thread-members/@me?location=Forum%20Toolbar"),
                        )
                    } else {
                        (
                            reqwest::Method::POST,
                            format!("/channels/{id}/thread-members/@me?location=Forum%20Toolbar"),
                        )
                    };
                    let _ = this.requests.send(Request::Rest {
                        key: None,
                        method,
                        route,
                        body: None,
                    });
                }));
            self.with_tip(
                format!("{scope}follow-tip"),
                super::tooltip::Tip::text(dc_intl::t("F7oeDv"), tip_side),
                btn,
                cx,
            )
        });
        let copy_btn = {
            let btn = if copied {
                secondary(format!("{scope}copy-link"))
                    .px(px(11.))
                    .gap(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--control-secondary-text-default"))
                    .child(icon(
                        "checkmark_large",
                        16.,
                        "--control-secondary-text-default",
                    ))
                    .child(dc_intl::t("t5VZ88"))
            } else {
                secondary(format!("{scope}copy-link"))
                    .w(px(32.))
                    .child(icon("share_link", 16., "--control-secondary-text-default"))
            }
            .on_click(cx.listener(move |this, _, _, cx| {
                this.copy_forum_post_link(guild, id, cx);
            }));
            self.with_tip(
                format!("{scope}copy-link-tip"),
                super::tooltip::Tip::text(dc_intl::t("WqhZss"), tip_side),
                btn,
                cx,
            )
        };
        let jump_top_btn = stuck.then(|| {
            let btn = secondary(format!("{scope}jump-top"))
                .w(px(32.))
                .child(icon(
                    "arrow_large_up",
                    16.,
                    "--control-secondary-text-default",
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    match side {
                        Some(side_kind) => this.jump_side_to_top(side_kind, cx),
                        None => {
                            this.jump_to_message_id(id, id, true, None);
                            cx.notify();
                        }
                    }
                }));
            self.with_tip(
                format!("{scope}jump-top-tip"),
                super::tooltip::Tip::text(dc_intl::t("nFP4oa"), tip_side),
                btn,
                cx,
            )
        });
        div()
            .w_full()
            .min_h(px(45.))
            .py(px(6.))
            .pl(px(12.))
            .pr(px(if !stuck && side.is_none() { 28. } else { 12. }))
            .when(!stuck, |row| {
                row.mt(px(8.))
                    .border_t_1()
                    .border_color(color("--border-subtle"))
            })
            .flex()
            .justify_between()
            .items_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .mr(px(20.))
                    .children(default_chip)
                    .children(chips)
                    .children(add_button),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .children(follow_btn)
                    .child(copy_btn)
                    .children(jump_top_btn),
            )
            .into_any_element()
    }

    /// Caches the measured strip width outside `List::request_layout` so `Row::PostActions` can read it without
    /// re-borrowing `ListState`.
    pub(super) fn cache_forum_strip_width(&self, list: &gpui::ListState, has_gutter: bool) {
        self.forum_strip_width_px
            .set(self.forum_strip_width(list, has_gutter).unwrap_or(0.));
    }

    /// `container_HeWz1C`: unstuck row under the first message, followed by the 8px rule on the lowest surface (`aJ`).
    pub(super) fn forum_post_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.forum_strip_width_px.get();
        let width = (w > 0.).then_some(w);
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(self.forum_post_actions_bar(false, width, None, cx))
            .child(div().h(px(8.)).bg(super::settings::client_theme::solid(
                "--background-base-lowest",
            )))
            .into_any_element()
    }

    /// Sticky overlay for the main message list (`Kind::Messages`): shown when a regular forum post's action strip
    /// has scrolled above the viewport or when the first message is not in the loaded window.
    pub(super) fn stuck_forum_post_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.stuck_forum_post_actions_with(&self.list, None, cx)
    }

    /// Sticky overlay for any message list (`Kind::Messages`, side thread, or popped-out chat).
    pub(super) fn stuck_forum_post_actions_with(
        &self,
        list: &gpui::ListState,
        side: Option<super::thread_side::SideKind>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.open_post_forum()?;
        let thread = self.current_thread()?;
        if thread.flags & dc_state::IS_MODERATOR_REPORT_CHANNEL != 0 {
            return None;
        }
        if !is_forum_strip_stuck(&self.rows, list) {
            return None;
        }
        let has_gutter = side.is_none();
        let width = self.forum_strip_width(list, has_gutter);
        let fill = super::theme_layout()
            .map(super::theme_panel_fill)
            .unwrap_or_else(|| color("--background-base-lower"));
        let fill = gpui::Rgba { a: 1., ..fill };
        Some(
            div()
                .debug_selector(|| "forum-post-sticky-strip".to_owned())
                .id(if side.is_some() {
                    "forum-post-side-sticky-strip"
                } else {
                    "forum-post-sticky-strip"
                })
                .absolute()
                .top_0()
                .left_0()
                .right(px(if has_gutter { 16. } else { 0. }))
                // Floats over the message list: swallow clicks while letting wheel scroll through.
                .block_mouse_except_scroll()
                .bg(fill)
                .shadow(super::unread::elevation_low())
                // `.container_HeWz1C`: the chat's surface.
                .children(super::settings::client_theme::token_cover(
                    "--background-base-lower",
                    0.,
                ))
                .child(self.forum_post_actions_bar(true, width, side, cx))
                .into_any_element(),
        )
    }

    /// The forum's own header while its post is open (`title_z_gUBg` with `threadSidebarOpen`): the icon and name, the
    /// notification and member buttons and the collapsed 64px search box.
    fn forum_column_header(&self, channel: &Channel, cx: &mut Context<Self>) -> impl IntoElement {
        let glyph = |id: &'static str, name: &'static str, active: bool| {
            div()
                .id(id)
                .size(px(32.))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(format!("icons/{name}.svg"))
                        .size(px(20.))
                        .flex_none()
                        .text_color(color(if active {
                            "--interactive-text-active"
                        } else {
                            "--text-muted"
                        }))
                        .hover(|s| s.text_color(color("--interactive-text-default"))),
                )
        };
        let facts = super::channel_icon::Facts {
            locked: false,
            ..self.channel_icon_facts(channel, false)
        };
        let bell_active =
            self.notify_open && self.notify_anchor == Some("forum-col-notifications");
        div()
            .flex_none()
            .h(px(super::channel_header_height()))
            // A floating-panel theme's header is a panel with a border of its own.
            .when(super::theme_layout().is_none(), |header| {
                header
                    .border_b_1()
                    .border_color(color("--background-mod-subtle"))
                    .when_some(super::settings::client_theme::over_chat_fill(), |header, fill| {
                        header.bg(fill)
                    })
                    .relative()
                    .children(super::settings::client_theme::chat_header_bar_cover())
            })
            .pl(px(15.))
            .pr(px(8.))
            .flex()
            .items_center()
            .child(icon(
                super::channel_icon::name(&facts),
                20.,
                "--channels-default",
            ))
            .child(
                div()
                    .min_w_0()
                    .ml(px(9.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(crate::emoji_font::name(channel.name.clone())),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    // Module 187360: slashed while the forum is muted or its level is not All Messages.
                    .child(
                        self.with_tip(
                            "forum-col-notifications",
                            super::tooltip::Tip::text(
                                dc_intl::tr("Notification Settings"),
                                super::tooltip::Side::Bottom,
                            ),
                            glyph(
                                "forum-col-notifications-btn",
                                if self.channel_bell_slashed() {
                                    "bell_muted"
                                } else {
                                    "bell"
                                },
                                bell_active,
                            ),
                            cx,
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                            this.tip = None;
                            if event.modifiers().shift {
                                this.toggle_channel_mute_now();
                            } else if this.notify_open
                                && this.notify_anchor != Some("forum-col-notifications")
                            {
                                this.notify_anchor = Some("forum-col-notifications");
                                this.notify_submenu = None;
                            } else {
                                this.notify_open = !this.notify_open;
                                this.notify_anchor =
                                    this.notify_open.then_some("forum-col-notifications");
                                this.notify_submenu = None;
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        self.with_tip(
                            "forum-col-members",
                            super::tooltip::Tip::text(
                                if self.show_members && !self.search_results_open() {
                                    dc_intl::t("Axvx8c")
                                } else {
                                    dc_intl::t("gxChDx")
                                },
                                super::tooltip::Side::Bottom,
                            ),
                            glyph(
                                "forum-col-members-btn",
                                "members",
                                self.show_members && !self.search_results_open(),
                            ),
                            cx,
                        )
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tip = None;
                            this.show_members = this.toggled_beside_search(this.show_members, cx);
                            this.sections_toggled();
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            // `searchBar_i16Ad0` in `pt-forum-post-open`: 64px at x 687, 12px after the member button,
                            // 8px radius, 1px border.
                            .id("forum-col-search")
                            .ml(px(4.))
                            .w(px(64.))
                            .flex_none()
                            .h(px(self.ui_density().search_bar_height()))
                            .rounded(px(8.))
                            .bg(color("--input-background-default"))
                            .border_1()
                            // `.searchBar_i16Ad0` (`599618`): `border: 1px solid var(--input-border-default)`.
                            .border_color(color("--input-border-default"))
                            .pl(px(8.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .cursor_text()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus_search(window, cx);
                            }))
                            .child(
                                div()
                                    // `.searchBar_jDHkVJ` in a 64px collapsed box: the placeholder ellipsizes to "S…".
                                    .w(px(24.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::t("5h0QOP")),
                            )
                            .child(icon("search", 16., "--text-muted")),
                    ),
            )
    }

    /// Synchronizes `view.rows`, `view.thread_index`, and `view.list` for `channel` at `list_width`, preserving the
    /// scroll position across post arrivals, bumps, deletions, page appends, and split-view width changes.
    fn sync_forum_rows(&mut self, channel: &Channel, list_width: f32) {
        let id = channel.id;
        let media = channel.is_media();
        let (columns, card_width) = gallery_columns(list_width - 48.);
        let history = self.can_read_forum(channel);
        let below = {
            let view = &self.forums[&id];
            let window = self.viewport.1;
            states::below(
                history,
                !view.query.is_empty(),
                view.loading
                    .then(|| states::loading_rows(view.gallery, window, card_width)),
            )
        };
        let threads = self.current_guild().map_or(&[][..], |g| &g.threads);
        let (rows_key, header_key, width_changed, skip_rows) = {
            let view = &self.forums[&id];
            let width_changed = (view.list_width - list_width).abs() >= 0.5;
            let header_key = (
                view.new_post.is_some(),
                view.guidelines,
                view.loading,
                view.query.len(),
                view.results.as_ref().map(Vec::len),
                list_width.round() as i32,
            );
            let rows_key = ForumRowsKey {
                data_revision: self.data_revision,
                threads_len: threads.len(),
                generation: view.generation,
                sort: view.sort,
                gallery: view.gallery,
                columns,
                tags: view.tags.clone(),
                match_all: view.match_all,
                archived_len: view.archived.len(),
                results_len: view.results.as_ref().map(Vec::len),
                below,
            };
            let skip_rows = !width_changed && view.rows_key.as_ref() == Some(&rows_key);
            (rows_key, header_key, width_changed, skip_rows)
        };
        if skip_rows {
            let view = self.forums.get_mut(&id).unwrap();
            let header_changed = view.header_key != header_key || view.new_post.is_some();
            view.header_key = header_key;
            if header_changed && !view.rows.is_empty() {
                view.list.remeasure_items(0..1);
            }
            return;
        }
        let (new_rows, thread_index) = {
            let view = &self.forums[&id];
            let active = active_threads(threads, id, view.sort, &view.tags, view.match_all);
            let mut thread_index = HashMap::with_capacity(threads.len());
            for (ix, thread) in threads.iter().enumerate() {
                if thread.parent_id == id {
                    thread_index.insert(thread.id, ix);
                }
            }
            // Nothing older before the first page has answered: its posts would push in between the known ones.
            let older = if !history || (view.next_offset == 0 && !view.failed) {
                Vec::new()
            } else {
                older_threads(
                    threads,
                    id,
                    view.sort,
                    &view.tags,
                    view.match_all,
                    &view.archived,
                    view.has_more,
                )
            };
            let mut new_rows = build_forum_rows(
                &active,
                &older,
                view.results.as_deref(),
                &thread_index,
                view.gallery,
                columns,
            );
            states::push_below(&mut new_rows, below);
            (new_rows, thread_index)
        };
        let view = self.forums.get_mut(&id).unwrap();
        let header_changed = view.header_key != header_key || view.new_post.is_some();
        view.list_width = list_width;
        view.card_width = card_width;
        view.header_key = header_key;
        view.rows_key = Some(rows_key);
        view.thread_index = thread_index;

        if !width_changed && new_rows == view.rows {
            if header_changed && !view.rows.is_empty() {
                view.list.remeasure_items(0..1);
            }
            return;
        }

        // Only the tail changed (an archive page, or the cards that stood for it): splice without disturbing measured
        // heights or scroll offset.
        let kept = view
            .rows
            .iter()
            .take_while(|row| !matches!(row, ForumRow::Loading(_)))
            .count();
        if !width_changed && kept > 0 && new_rows.starts_with(&view.rows[..kept]) {
            let old_len = view.rows.len();
            let added = new_rows.len() - kept;
            view.rows = new_rows;
            view.list.splice(kept..old_len, added);
            if header_changed {
                view.list.remeasure_items(0..1);
            }
            return;
        }

        // Capture scroll anchor before modifying `view.list` so bumps, inserts, deletions, or split toggles don't
        // move the post the user is reading.
        let top = view.list.logical_scroll_top();
        let header_offset = (top.item_ix == 0 && top.offset_in_item > px(0.)).then_some(top.offset_in_item);
        let anchor = if top.item_ix == 0 {
            None
        } else {
            let candidates = row_anchor_candidates(&view.rows, top.item_ix);
            (!candidates.is_empty()).then_some((candidates, top.offset_in_item))
        };

        if width_changed {
            view.row_heights.clear();
        } else {
            if view.row_heights.len() > 2048 {
                view.row_heights.clear();
            }
            for (ix, row) in view.rows.iter().enumerate() {
                if let Some(size) = view.list.measured_size(ix) {
                    view.row_heights.insert(row.clone(), size.height);
                }
            }
        }

        let items: Vec<ListItemInit> = new_rows
            .iter()
            .map(|row| {
                let height = view
                    .row_heights
                    .get(row)
                    .copied()
                    .unwrap_or_else(|| estimate_forum_row_height(row, card_width, media));
                ListItemInit::Estimated(height)
            })
            .collect();
        view.rows = new_rows;
        view.list.reset_with_items(items);

        if let Some(offset) = header_offset {
            view.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: offset,
            });
        } else if let Some((candidates, offset)) = anchor
            && let Some(new_ix) = find_row_for_anchor(&view.rows, &candidates)
        {
            view.list.scroll_to(ListOffset {
                item_ix: new_ix,
                offset_in_item: offset,
            });
        }
    }

    /// Looks up `post` in the current guild's threads in O(1) using the cached index, falling back to a scan if the
    /// thread vec was mutated between syncs.
    fn forum_thread_by_id(&self, forum: Id, post: Id) -> Option<&Thread> {
        let threads = &self.current_guild()?.threads;
        if let Some(&ix) = self.forums.get(&forum)?.thread_index.get(&post)
            && let Some(thread) = threads.get(ix)
            && thread.id == post
        {
            return Some(thread);
        }
        threads.iter().find(|t| t.id == post)
    }

    /// Renders one virtualized row of the forum post list (`ForumRow`).
    fn forum_list_row(
        &mut self,
        forum: Id,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = self
            .forums
            .get(&forum)
            .and_then(|view| view.rows.get(index))
            .cloned()
        else {
            return div().into_any_element();
        };
        let Some(channel) = self.forum_channel(forum).cloned() else {
            return div().into_any_element();
        };
        let element = match row {
            ForumRow::Header => self.forum_header_row(&channel, window, cx),
            ForumRow::OlderDivider => {
                let gallery = self.forums.get(&forum).is_some_and(|v| v.gallery);
                div()
                    .w_full()
                    .pt(px(16.))
                    .pb(px(if gallery { 24. } else { 8. }))
                    .text_size(px(14.))
                    // `archivedDivider_BkGrJJ` is 16px tall inside the 40px `archivedDividerRow_BkGrJJ`.
                    .line_height(px(16.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::tr("Older Posts"))
                    .into_any_element()
            }
            ForumRow::Loading(row) => {
                let gallery = self.forums.get(&forum).filter(|view| view.gallery);
                let gallery =
                    gallery.map(|view| (gallery_columns(view.list_width - 48.).0, view.card_width));
                states::loading_row(row, gallery)
            }
            ForumRow::NoHistory => states::notice_row("TycmzM", &channel.name),
            ForumRow::NoSearch => states::notice_row("OWZJdS", &channel.name),
            ForumRow::Card(post) => {
                if let Some(view) = self.forums.get(&forum) {
                    view.cards_built.set(view.cards_built.get() + 1);
                }
                let card = self
                    .forum_thread_by_id(forum, post)
                    .map(|thread| self.forum_card(&channel, thread, cx));
                div()
                    .w_full()
                    // Padding, not margin: gpui lists measure an item without its outer margins.
                    .pb(px(16.))
                    .children(card)
                    .into_any_element()
            }
            ForumRow::GalleryRow(posts) => {
                let card_width = self
                    .forums
                    .get(&forum)
                    .map_or(320., |view| view.card_width);
                if let Some(view) = self.forums.get(&forum) {
                    view.cards_built.set(view.cards_built.get() + posts.len());
                }
                let cards: Vec<AnyElement> = posts
                    .into_iter()
                    .filter_map(|post| {
                        let thread = self.forum_thread_by_id(forum, post)?;
                        Some(self.forum_gallery_card(&channel, thread, card_width, cx))
                    })
                    .collect();
                div()
                    .w_full()
                    .flex()
                    .gap(px(16.))
                    .pb(px(16.))
                    .children(cards)
                    .into_any_element()
            }
        };
        self.flush_image_demands(cx);
        element
    }

    /// Row 0 of the forum list: search row, new post form, search status bar, Post Guidelines, and Sort & View / tags.
    fn forum_header_row(
        &self,
        channel: &Channel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = channel.id;
        let view = &self.forums[&id];
        let list_width = view.list_width;
        let field = view.field.clone();
        let query = view.query.clone();
        let search_status = if view.loading {
            dc_intl::tr("Searching...").to_owned()
        } else {
            match view.results.as_ref().map(Vec::len) {
                Some(0) => dc_intl::tr("No matching posts").to_owned(),
                Some(count) => dc_intl::format(
                    "tBz/8b",
                    &[("numPosts", dc_intl::Arg::Num(count as f64)), ("query", dc_intl::Arg::shown(&query))],
                ),
                None => dc_intl::tr("No matching posts").to_owned(),
            }
        };
        let composing = view.new_post.is_some();
        // `canCreatePost`: `canChatInGuild` (false while membership screening is pending) and the permission.
        let can_post = self.can_write_post(channel);
        let can_manage_channel =
            self.can_in_channel(channel, dc_state::permissions::MANAGE_CHANNELS);
        let guidelines = view.guidelines;
        let tags = view.tags.clone();
        // The tag list (`.tagList_BkGrJJ`) is what is left of the row after the sort button, the divider (16px
        // margins) and the hidden placeholder of the "All" button (62px and an 8px margin).
        let row_width = list_width - 48.;
        // The label is 70.328125 wide in the capture (`sortDropdownText_BkGrJJ`), the divider 0.796875.
        let sort_label = layout_unit(measure_label(window, dc_intl::tr("Sort & View"), 14., 500.));
        let sort_width = 70. + sort_label;
        let all_label = if tags.is_empty() {
            dc_intl::t("fZ8hzm").to_owned()
        } else {
            tags.len().to_string()
        };
        let all_width =
            (layout_unit(measure_label(window, &all_label, 14., 400.)) + 42.).max(62.);
        let tag_left = sort_width + 16. + DIVIDER_WIDTH + 16.;
        let tag_limit = (row_width - tag_left - 8. - all_width).max(0.);
        let tag_widths: Vec<f32> = channel
            .available_tags
            .iter()
            .map(|tag| {
                // `.emoji_snX-u4 { width: 14px; margin-inline-end: 6px }`.
                let emoji_w = if forum_tag_emoji(tag).is_some() { 20. } else { 0. };
                let label_w = measure_label(window, &tag.name, 14., 600.);
                let exact = tag_chip_width(emoji_w + label_w);
                // Keep exact Chromium 1/64px widths on the default font with plain text; for custom
                // fonts or emoji tags round up each child to a whole pixel so nothing clips inside the pill.
                if emoji_w > 0. || super::ui_font().as_ref() != super::SANS {
                    exact.max(emoji_w + label_w.ceil() + 26.)
                } else {
                    exact
                }
            })
            .collect();
        let (_, tags_end) = first_tag_row(&tag_widths, tag_limit);
        let chip_pixels = snapped_chip_widths(tag_left, &tag_widths, tag_limit);
        let all_left = if tags_end > 0. {
            tag_left + tags_end + 8.
        } else {
            tag_left
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .parity_with_border("forum-search", 1.)
                    .h(px(50.))
                    .pl(px(12.))
                    .pr(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .rounded(px(12.))
                    .when(!query.is_empty(), |row| row.rounded_b(px(0.)))
                    .bg(color("--input-background-default"))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(composing, |row| row.hidden())
                    .child(icon("forum_search", 26., "--text-muted"))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(field))
                    .children(self.post_guidelines_button("forum-guidelines", channel, cx))
                    .child(
                        div()
                            .id("forum-new-post-button")
                            .h(px(32.))
                            .px(px(12.))
                            .rounded(px(8.))
                            .bg(color("--brand-500"))
                            .when(!can_post, |row| row.opacity(0.5))
                            .when(can_post, |row| row.cursor_pointer())
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(px(14.))
                            .text_color(color("--white"))
                            .child(icon("forum_new_post", 16., "--white"))
                            .child(dc_intl::tr("New Post"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if can_post {
                                    this.open_forum_post(id, window, cx);
                                }
                            })),
                    ),
            )
            .children(self.forum_form(channel, row_width, window, cx))
            .when(!query.is_empty() && !composing, |list| {
                list.child(
                    div()
                        .parity_with_border("forum-matching-posts", 1.)
                        .h(px(33.))
                        .px(px(12.))
                        .rounded_b(px(12.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--input-background-default"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-default"))
                        .child(div().min_w_0().truncate().child(search_status))
                        .child(
                            div()
                                .id("forum-clear-search")
                                .cursor_pointer()
                                .text_color(color("--text-brand"))
                                .font_weight(FontWeight(600.))
                                .child(dc_intl::t("VkKicb"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(view) = this.forums.get_mut(&id) {
                                        view.query.clear();
                                        view.field.update(cx, |field, _| field.set_text(""));
                                    }
                                    this.reload_forum(id);
                                    cx.notify();
                                })),
                        )
                        .child(div().flex_1())
                        .when(!can_post, |row| {
                            row.child(
                                div()
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::tr("You do not have permission to post in this channel.")),
                            )
                        }),
                )
            })
            .when(
                guidelines
                    && channel
                        .topic
                        .as_ref()
                        .is_some_and(|topic| !topic.is_empty()),
                |list| {
                    // `container_hbPaoT` (modules 745431 `nX`, 257701): 12px padding in a 1px border, the header
                    // row, then `descriptionContainer_hbPaoT` with the topic as markdown in `body-sm/normal`,
                    // at most 220px tall.
                    let topic = channel.topic.clone().unwrap_or_default();
                    list.child(
                        div()
                            .mt(px(16.))
                            .p(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .rounded(px(12.))
                            .bg(super::settings::client_theme::solid("--background-base-low"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .h(px(24.))
                                            .text_size(px(20.))
                                            .line_height(px(24.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-strong"))
                                            .child(icon("ob_book_check", 20., "--text-strong"))
                                            .child(dc_intl::tr("Post Guidelines"))
                                            // `vk` of module 257701: the pencil opens the forum's settings.
                                            .when(can_manage_channel, |title| {
                                                title.child(
                                                    div()
                                                        .id("forum-guidelines-edit")
                                                        .cursor_pointer()
                                                        .child(icon(
                                                            "ob_pencil",
                                                            16.,
                                                            "--interactive-text-default",
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.open_channel_settings(
                                                                    id, window, cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .id("forum-guidelines-close")
                                                    .cursor_pointer()
                                                    .child(icon(
                                                        "x_small",
                                                        16.,
                                                        "--interactive-text-default",
                                                    ))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            if let Some(v) =
                                                                this.forums.get_mut(&id)
                                                            {
                                                                v.guidelines = false;
                                                            }
                                                            cx.notify();
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(12.))
                                    .p(px(16.))
                                    .rounded(px(8.))
                                    .bg(color("--background-mod-subtle"))
                                    .overflow_hidden()
                                    .child(div().max_h(px(220.)).overflow_hidden().child(
                                        self.markup_lines(
                                            id,
                                            &topic,
                                            super::hsla("--text-default"),
                                            cx,
                                        ),
                                    )),
                            ),
                    )
                },
            )
            .child(
                div()
                    .h(px(68.))
                    .pt(px(16.))
                    .relative()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("forum-sort")
                            .parity_with_border("forum-sort", 1.)
                            .flex_none()
                            .relative()
                            .child(self.anchor_probe("forum-sort-anchor"))
                            // `sortDropdown_BkGrJJ` sits at y 168.5 beside the tag list at y 168 (`pt-forum-bugs-current`).
                            .mt(px(0.5))
                            .h(px(32.))
                            .pl(px(12.))
                            .pr(px(8.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(color("--background-mod-subtle"))
                            .flex()
                            .items_center()
                            .gap(px(0.))
                            .text_size(px(14.))
                            .text_color(color("--interactive-icon-default"))
                            .child(
                                icon("forum_sort", 16., "--interactive-icon-default").flex_none(),
                            )
                            .child(
                                div()
                                    .ml(px(8.))
                                    .mr(px(4.))
                                    .min_w(px(sort_label))
                                    .font_weight(FontWeight(500.))
                                    .whitespace_nowrap()
                                    .child(dc_intl::tr("Sort & View")),
                            )
                            .child(chevron(view.menu == Some("sort")).flex_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(v) = this.forums.get_mut(&id) {
                                    v.menu = if v.menu == Some("sort") {
                                        None
                                    } else {
                                        Some("sort")
                                    };
                                }
                                cx.notify();
                            })),
                    )
                    .when(!channel.available_tags.is_empty(), |row| {
                        row.child(
                            div()
                                .mx(px(8.))
                                .mt(px(4.))
                                .h(px(24.))
                                .w(px(DIVIDER_WIDTH))
                                .flex_none()
                                .bg(color("--border-subtle")),
                        )
                        .child(
                            div()
                                .w(px(tag_limit.max(0.)))
                                .flex_none()
                                .flex()
                                .flex_wrap()
                                .h(px(32.))
                                .gap(px(8.))
                                .overflow_hidden()
                                .when(tags_end > 0., |list| {
                                    list.children(channel.available_tags.iter().enumerate().map(
                                        |(index, tag)| {
                                        let tag_id = tag.id;
                                        let needs_ellipsis = tag_widths[index] > tag_limit;
                                        div()
                                            .id(SharedString::from(format!("forum-tag-{tag_id}")))
                                            .when(index == 0, |chip| {
                                                chip.parity_with_border("forum-tag-first", 1.)
                                            })
                                            .aria_label(dc_intl::format(
                                                "iyRTLm",
                                                &[("tagName", tag.name.as_str().into())],
                                            ))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            // The chip is its measured label plus 2 x (12 padding + 1 border), as
                                            // `pill_snX-u4` is in Chromium (101.094 for a 75.094 label), painted
                                            // between the pixels its fractional edges round to. gpui rounds an
                                            // authored width before layout, so it gets that pixel width.
                                            .w(px(chip_pixels[index]))
                                            .max_w(px(tag_limit.max(0.)))
                                            .overflow_hidden()
                                            .h(px(32.))
                                            .px(px(12.))
                                            .rounded_full()
                                            .cursor_pointer()
                                            // `.pill_snX-u4`: 1px border; chosen tags use the reacted colours.
                                            .border_1()
                                            .when(tags.contains(&tag_id), |chip| {
                                                chip.border_color(color("--brand-500"))
                                                    .bg(color(
                                                        "--reaction-background-reacted-default",
                                                    ))
                                                    .text_color(color(
                                                        "--reaction-text-reacted-default",
                                                    ))
                                            })
                                            .when(!tags.contains(&tag_id), |chip| {
                                                chip.border_color(color("--border-subtle"))
                                                    .bg(color(
                                                        "--control-secondary-background-default",
                                                    ))
                                                    .text_color(color(
                                                        "--control-secondary-text-default",
                                                    ))
                                                    .hover(|s| {
                                                        s.bg(color(
                                                            "--control-secondary-background-hover",
                                                        ))
                                                    })
                                            })
                                            .text_size(px(14.))
                                            .line_height(px(30.))
                                            .font_weight(FontWeight(600.))
                                            // Module 715434 draws the tag's emoji as a picture in a 14px box.
                                            .children(forum_tag_emoji(tag).map(|(key, url)| {
                                                let picture = self.images.get(&key).cloned();
                                                if picture.is_none() {
                                                    self.images.want(key, url);
                                                }
                                                div()
                                                    .parity("forum-tag-emoji")
                                                    .flex_none()
                                                    .size(px(14.))
                                                    .mr(px(6.))
                                                    .children(
                                                        picture.map(|picture| img(picture).size(px(14.))),
                                                    )
                                            }))
                                            // Module 376310: tag label uses `lineClamp: 1` so an over-wide first chip
                                            // truncates with an ellipsis instead of hard-clipping mid-word.
                                            .child(
                                                div()
                                                    .when(index == 0, |label| {
                                                        label.parity("forum-tag-first-label")
                                                    })
                                                    .min_w_0()
                                                    .whitespace_nowrap()
                                                    .when(needs_ellipsis, |label| label.truncate())
                                                    .child(crate::emoji_font::name(tag.name.clone())),
                                            )
                                            .on_mouse_up(
                                                gpui::MouseButton::Right,
                                                cx.listener(
                                                    move |this,
                                                          event: &gpui::MouseUpEvent,
                                                          _,
                                                          cx| {
                                                        let _ = this.open_forum_tag_menu(
                                                            tag_id,
                                                            event.position,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(v) = this.forums.get_mut(&id)
                                                    && !v.tags.remove(&tag_id)
                                                {
                                                    v.tags.insert(tag_id);
                                                }
                                                this.reload_forum(id);
                                                cx.notify();
                                            }))
                                        },
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .id("forum-all-tags")
                                .parity_with_border("forum-all-tags", 1.)
                                // `.tagsButton_BkGrJJ` is absolute, 8px after the last chip of the first row.
                                .absolute()
                                .top(px(16.))
                                .left(px(all_left))
                                .child(self.anchor_probe("forum-tags-anchor"))
                                .flex_none()
                                .h(px(32.))
                                .min_w(px(all_width))
                                .pl(px(12.))
                                .pr(px(4.))
                                .border_1()
                                .border_color(color("--border-subtle"))
                                .rounded_full()
                                .bg(color("--control-secondary-background-default"))
                                .cursor_pointer()
                                .text_size(px(14.))
                                .text_color(color("--interactive-icon-default"))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .whitespace_nowrap()
                                        .child(all_label),
                                )
                                .child(chevron(view.menu == Some("tags")).flex_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(v) = this.forums.get_mut(&id) {
                                        v.menu = if v.menu == Some("tags") {
                                            None
                                        } else {
                                            Some("tags")
                                        };
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(self.forum_state(channel, cx))
            .into_any_element()
    }

    /// The forum's list column. `split` is its width when a post is open beside it.
    fn forum_column(
        &mut self,
        channel: Channel,
        split: Option<f32>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let show_members = self.show_members && split.is_none();
        let list_width = split.unwrap_or(
            self.page_width_for(self.viewport.0)
                - if self.show_members {
                    Self::member_list_separation() + self.member_list_width()
                } else {
                    0.
                },
        );
        self.ensure_forum(&channel, cx);
        let id = channel.id;
        self.ack_shown_forum(id);
        self.sync_forum_rows(&channel, list_width);
        let (gallery, list_state, near_end) = {
            let view = &self.forums[&id];
            view.cards_built.set(0);
            let threshold = if view.gallery {
                gallery_height(view.card_width, channel.is_media()).max(200.)
            } else {
                200.
            };
            let max = f32::from(view.list.max_offset_for_scrollbar().y);
            let scrolled = -f32::from(view.list.scroll_px_offset_for_scrollbar().y);
            let near_end = (max > 0. && scrolled >= max - threshold)
                || (view.rows.len() > 1 && view.list.is_scrolled_to_end() == Some(true));
            (view.gallery, view.list.clone(), near_end)
        };
        if near_end {
            let was_loading = self.forums[&id].loading;
            self.load_forum_page(id);
            if self.forums[&id].loading && !was_loading {
                self.sync_forum_rows(&channel, list_width);
            }
        }
        let rows = list(
            list_state.clone(),
            cx.processor(move |this, index, window, cx| this.forum_list_row(id, index, window, cx)),
        )
        .size_full()
        .pl(px(16.))
        .pr(px(32.))
        .pt(px(20.))
        .when(gallery, |row| row.px(px(24.)).pt(px(24.)))
        .pb(px(24.));
        let header = if split.is_some() {
            self.forum_column_header(&channel, cx).into_any_element()
        } else {
            self.header(cx).into_any_element()
        };
        // `scrollerBase_tqapBM auto_tqapBM`: the list keeps a stable 16px gutter, thumb 4px clear of it
        // (`pt-forum-bugs-current`: x 1003..1010, y 86..215).
        let list = div()
            .id("forum-scroll")
            .parity("forum-list")
            .relative()
            .flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .child(rows)
            .child(super::scrollbar::list_vertical(
                list_state,
                super::scrollbar::AUTO,
                false,
                None,
                None,
            ));
        let members = super::motion::side_panel::step(
            super::motion::side_panel::Slot::ForumMembers,
            show_members,
            Self::member_list_separation() + self.member_list_width(),
        );
        // midnight's `.chat_z_gUBg > .subtitleContainer_z_gUBg`, `.container_BkGrJJ` and
        // `.content_z_gUBg > .membersWrap_86es0b`.
        if let Some(layout) = super::theme_layout() {
            let body = div().relative().flex().flex_1().min_h(px(0.)).child(list);
            let members = members.map(|frame| {
                let panel = div()
                    .relative()
                    .flex_none()
                    .w(px(frame.full_width))
                    .h_full()
                    .pl(px(layout.gap))
                    .child(
                        super::theme_panel(
                            "panel-frame-members",
                            layout,
                            self.member_panel(cx),
                        )
                        .size_full()
                        .flex()
                        .flex_col()
                        .when(!super::has_theme_panel_labels(), |p| p.overflow_hidden()),
                    )
                    .child(self.member_width_handle(cx))
                    .into_any_element();
                super::motion::side_panel::wrap(frame, panel)
            });
            return self.theme_page_panels_with(
                layout,
                header,
                body.into_any_element(),
                members,
                cx,
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            // Under a colour theme the header carries its own layer over the window's gradient, as in a chat.
            .map(|page| {
                if super::settings::client_theme::active().is_some() {
                    page.child(super::settings::client_theme::frame_border_row(
                        super::settings::client_theme::BorderOver::ChatOnLower,
                    ))
                } else {
                    page.pt(px(1.)).bg(color("--background-base-lower"))
                }
            })
            .child(header)
            .child(
                div()
                    .when(super::settings::client_theme::active().is_some(), |body| {
                        body.bg(color("--background-base-lower"))
                    })
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(list)
                    .when_some(members, |row, frame| {
                        let panel = div()
                            .relative()
                            .flex_none()
                            .w(px(frame.full_width))
                            .h_full()
                            .flex()
                            .flex_row()
                            .child(
                                div()
                                    .w(px(1.))
                                    .flex_none()
                                    .h_full()
                                    .bg(color("--background-mod-subtle")),
                            )
                            .child(self.member_panel(cx))
                            .child(self.member_width_handle(cx))
                            .into_any_element();
                        row.child(super::motion::side_panel::wrap(frame, panel))
                    }),
            )
            .into_any_element()
    }

    pub(super) fn forum_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.forum_channel(self.forum_id()?)?;
        let id = channel.id;
        let view = self.forums.get(&id)?;
        let menu = view.menu?;
        if menu == new_post::TAG_MENU {
            return self.post_tag_list(channel, cx);
        }
        let sort = view.sort;
        let gallery = view.gallery;
        let default_sort = channel.default_sort_order.unwrap_or(0);
        let default_gallery = channel.is_media() || channel.default_forum_layout == 2;
        let anchor = self
            .tip_anchors
            .borrow()
            .get(if menu == "sort" {
                "forum-sort-anchor"
            } else {
                "forum-tags-anchor"
            })
            .copied()?;
        // The sort probe is inside its 1px border; popouts align to the button's outer box.
        let top = f32::from(anchor.bottom()) + if menu == "sort" { 9.5 } else { 9. };
        let left = if menu == "sort" {
            f32::from(anchor.left()) - 1.
        } else {
            (f32::from(anchor.right()) - 370.).max(0.)
        };
        let all = view.match_all;
        let mut layer = div().absolute().top_0().left_0().size_full();
        if menu == "sort" {
            // Module 745431: "View as" is left out for a media channel, and "Tag Matching" for a channel with no tags.
            let mut entries = vec![
                (dc_intl::tr("Sort by"), None),
                (dc_intl::tr("Recently Active"), Some(("sort", 0))),
                (dc_intl::tr("Date Posted"), Some(("sort", 1))),
            ];
            if !channel.is_media() {
                entries.extend([
                    (dc_intl::tr("View as"), None),
                    (dc_intl::tr("List"), Some(("layout", 0))),
                    (dc_intl::tr("Gallery"), Some(("layout", 1))),
                ]);
            }
            if !channel.available_tags.is_empty() {
                entries.extend([
                    (dc_intl::tr("Tag Matching"), None),
                    (dc_intl::tr("Match Some"), Some(("tags", 0))),
                    (dc_intl::tr("Match All"), Some(("tags", 1))),
                ]);
            }
            entries.push((dc_intl::tr("Reset to default"), Some(("reset", 0))));
            let last = entries.len() - 1;
            layer =
                layer.child(super::keyboard::outside(
                    div()
                        .id("forum-sort-popout")
                        .parity_with_border("forum-sort-popout", 1.)
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(180.))
                        .px(px(8.))
                        .pt(px(9.))
                        .pb(px(7.))
                        .occlude()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-high"))
                        .children(entries.into_iter().enumerate().map(
                            |(index, (label, action))| {
                                let selected = action.is_some_and(|(kind, value)| {
                                    if kind == "sort" {
                                        sort == value
                                    } else if kind == "layout" {
                                        gallery == (value == 1)
                                    } else if kind == "tags" {
                                        all == (value == 1)
                                    } else {
                                        false
                                    }
                                });
                                div()
                                    .id(SharedString::from(format!("forum-menu-{index}")))
                                    .relative()
                                    .h(px(if index == last { 34. } else { 36. }))
                                    .px(px(8.))
                                    .when((action.is_none() && index > 0) || index == last, |row| {
                                        row.mt(px(17.)).child(
                                            div()
                                                .absolute()
                                                .top(px(-9.))
                                                .left_0()
                                                .right_0()
                                                .h(px(1.))
                                                .bg(color("--border-subtle")),
                                        )
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(14.))
                                    .line_height(px(if action.is_some() { 18. } else { 20. }))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color(if action.is_some() {
                                        "--text-strong"
                                    } else {
                                        "--text-muted"
                                    }))
                                    .when(action.is_some(), |row| {
                                        row.cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-subtle")))
                                    })
                                    .child(div().min_w_0().flex_1().child(label))
                                    .when(action.is_some() && index != last, |row| {
                                        row.child(super::settings::radio_dot(selected))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some((kind, value)) = action {
                                            if let Some(v) = this.forums.get_mut(&id) {
                                                if kind == "sort" {
                                                    v.sort = value
                                                } else if kind == "layout" {
                                                    v.gallery = value == 1
                                                } else if kind == "reset" {
                                                    v.sort = default_sort;
                                                    v.gallery = default_gallery;
                                                    v.match_all = false;
                                                } else {
                                                    v.match_all = value == 1
                                                }
                                                v.menu = None;
                                            }
                                            this.reload_forum(id);
                                            cx.notify();
                                        }
                                    }))
                            },
                        )),
                    super::keyboard::Layer::ForumMenu,
                    cx,
                ));
        }
        if menu == "tags" {
            layer = layer.child(super::keyboard::outside(
                div()
                    .id("forum-tags-popout")
                    .parity_with_border("forum-tags-popout", 1.)
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(370.))
                    .p(px(16.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-high"))
                    .occlude()
                    .child(
                        // `.header_r0937z`: `.headerText` heading-sm/semibold, then `.countContainer` (20px brand disc,
                        // `body-xs/medium` count in white) 8px after it.
                        div()
                            .h(px(28.))
                            .pl(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-default"))
                                    .child(dc_intl::tr("Select Tags")),
                            )
                            .child(
                                div()
                                    .size(px(20.))
                                    .rounded_full()
                                    .bg(color("--brand-500"))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(gpui::white())
                                    .child(view.tags.len().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(8.))
                            .mb(px(16.))
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(
                                channel
                                    .available_tags
                                    .iter()
                                    .filter(|tag| {
                                        !tag.moderated
                                            || self.can_in_channel(
                                                channel,
                                                dc_state::permissions::MANAGE_THREADS,
                                            )
                                    })
                                    .map(|tag| {
                                        let tag_id = tag.id;
                                        div()
                                        .id(SharedString::from(format!(
                                            "forum-popout-tag-{tag_id}"
                                        )))
                                        // `.tag_r0937z` on `.pill_snX-u4`: 1px border, `body-sm/semibold`.
                                        .h(px(32.))
                                        .px(px(12.))
                                        .aria_label(dc_intl::format(
                                            "iyRTLm",
                                            &[("tagName", tag.name.as_str().into())],
                                        ))
                                        .border_1()
                                        .border_color(color("--border-subtle"))
                                        .rounded_full()
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .bg(color(if view.tags.contains(&tag_id) {
                                            "--brand-500"
                                        } else {
                                            "--background-mod-subtle"
                                        }))
                                        .text_size(px(14.))
                                        .line_height(px(30.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--text-default"))
                                        .children(
                                            tag.emoji_name
                                                .clone()
                                                .filter(|e| !e.is_empty())
                                                .map(crate::emoji_font::name),
                                        )
                                        .child(div().min_w_0().truncate().child(crate::emoji_font::name(tag.name.clone())))
                                        .on_mouse_up(
                                            gpui::MouseButton::Right,
                                            cx.listener(
                                                move |this, event: &gpui::MouseUpEvent, _, cx| {
                                                    let _ = this.open_forum_tag_menu(
                                                        tag_id,
                                                        event.position,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(v) = this.forums.get_mut(&id)
                                                && !v.tags.remove(&tag_id)
                                            {
                                                v.tags.insert(tag_id);
                                            }
                                            this.reload_forum(id);
                                            cx.notify();
                                        }))
                                    }),
                            ),
                    )
                    .child(
                        // `.separator_r0937z`: 1px rule inset 4px, then the `textButton` "Clear all" 8px under it.
                        div()
                            .id("forum-clear-tags")
                            .mx(px(4.))
                            .border_t_1()
                            .border_color(color("--border-subtle"))
                            .cursor_pointer()
                            .child(
                                div()
                                    .mt(px(8.))
                                    .mx(px(-4.))
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-link"))
                                    .child(dc_intl::tr("Clear all")),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(v) = this.forums.get_mut(&id) {
                                    v.tags.clear();
                                    v.menu = None;
                                }
                                this.reload_forum(id);
                                cx.notify();
                            })),
                    ),
                super::keyboard::Layer::ForumMenu,
                cx,
            ));
        }
        Some(gpui::deferred(layer).into_any_element())
    }
}

/// Whether a forum/media post's thumbnail must be obscured by spoiler/sensitive-content rules (`745431.js`).
fn attachment_obscured(att: &dc_state::Attachment, nsfw_channel: bool) -> bool {
    att.filename.starts_with("SPOILER_")
        || (att.flags & super::media_image::ATTACHMENT_FLAG_SPOILER) != 0
        || (att.flags
            & if nsfw_channel {
                super::media_image::ATTACHMENT_HARM_FLAGS_NSFW
            } else {
                super::media_image::ATTACHMENT_HARM_FLAGS_ALL
            })
            != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gallery_columns_and_card_heights_follow_the_bundle() {
        assert_eq!(gallery_columns(592.), (1, 592.));
        assert_eq!(gallery_columns(856.), (2, 420.));
        assert_eq!(gallery_columns(300.), (1, 320.));
        assert_eq!(gallery_height(592., false), 498.);
        assert_eq!(gallery_height(592., true), 439.);
    }
    #[test]
    fn a_search_highlights_every_case_insensitive_match_in_a_title() {
        assert_eq!(
            title_matches("Missing baby Physics", "physics"),
            vec![13..20]
        );
        assert_eq!(title_matches("aa aa", "aa"), vec![0..2, 3..5]);
        assert!(title_matches("anything", "  ").is_empty());
        // `İ` lower-cases to three bytes: the match is still found, at offsets of the title.
        let title = "İzmir buluşması";
        let found = title_matches(title, "BULUŞ");
        assert_eq!(
            found.iter().map(|r| &title[r.clone()]).collect::<Vec<_>>(),
            ["buluş"]
        );
    }

    #[test]
    fn only_a_removed_opener_or_thread_clears_a_forum_preview() {
        let one = |id| removed_forum_starter("MESSAGE_DELETE", &json!({"channel_id":"83","id":id}));
        let bulk = |ids: &[&str]| {
            removed_forum_starter("MESSAGE_DELETE_BULK", &json!({"channel_id":"83","ids":ids}))
        };
        assert_eq!(one("84"), None);
        assert_eq!(bulk(&["84", "86"]), None);
        assert_eq!(one("83"), Some(83));
        assert_eq!(bulk(&["87", "83"]), Some(83));
        assert_eq!(
            removed_forum_starter("THREAD_DELETE", &json!({"id":"83"})),
            Some(83)
        );
        assert_eq!(
            removed_forum_starter("MESSAGE_CREATE", &json!({"channel_id":"83","id":"83"})),
            None
        );
    }

    #[test]
    fn the_tag_list_keeps_the_chips_of_its_first_row() {
        // The measured row of pt-forum-bugs-current: three chips fit 348.9px, the All button follows the third.
        let widths = [101.1, 125.4, 86.0, 84.9, 122.5];
        let (shown, end) = first_tag_row(&widths, 348.9);
        assert_eq!(shown, 3);
        assert!((end - 328.5).abs() < 0.01);
        assert_eq!(first_tag_row(&widths, 1000.).0, 5);
        assert_eq!(first_tag_row(&[400.], 100.), (1, 100.));
        // Painted from the pixel the left edge rounds to up to the one the right edge rounds to.
        assert_eq!(
            snapped_chip_widths(173.125, &[101.09375, 125.390625, 86.03125], 348.9),
            [101., 126., 86.]
        );
        // The capture's chip widths (`pt-forum-bugs-colors`) from the labels as measured here.
        assert_eq!(tag_chip_width(75.082), 101.09375);
        assert_eq!(tag_chip_width(99.386), 125.390625);
        assert_eq!(tag_chip_width(60.018), 86.03125);
    }

    #[test]
    fn split_view_off_opens_a_post_as_its_own_channel() {
        assert!(post_beside_list(true, 1280.));
        assert!(!post_beside_list(false, 1280.));
        assert!(!post_beside_list(true, 843.));
        let pages = include_str!("settings/pages.rs");
        assert!(pages.contains(&format!("key: \"{THREADS_SPLIT_VIEW}\"")));
    }

    #[test]
    fn the_post_sidebar_docks_above_843_available_px_and_prefers_half_the_window() {
        assert!(post_sidebar_fits(1280.));
        assert!(post_sidebar_fits(844.));
        assert!(!post_sidebar_fits(843.));
        assert_eq!(preferred_post_width(1280.), 520.);
        // The preferred width is clamped to the page in post_split.
        assert_eq!(preferred_post_width(900.), 450.);
        assert_eq!(preferred_post_width(1920.), 840.);
        assert_eq!(preferred_post_width(1000.), 450.);
    }

    #[test]
    fn an_open_folder_uses_the_measured_forum_page_for_the_split() {
        // The handle and divider sit outside the post. They count once.
        assert_eq!(
            post_split(true, 1280., 905.),
            Some(PostSplit {
                list: 384.,
                panel: 512.
            })
        );
        assert_eq!(post_split(true, 1280., 833.), None);
        assert_eq!(
            post_split(true, 1360., 913.),
            Some(PostSplit {
                list: 384.,
                panel: 520.
            })
        );
        assert_eq!(
            post_split(true, 1707., 1260.),
            Some(PostSplit {
                list: 517.5,
                panel: 733.5
            })
        );
        assert_eq!(post_split(true, 1920., 843.), None);
        assert_eq!(
            post_split(true, 1920., 844.),
            Some(PostSplit {
                list: 384.,
                panel: 451.
            })
        );
        assert_eq!(post_split(false, 2560., 2113.), None);
    }

    #[test]
    fn a_folder_slide_never_moves_post_controls_past_the_window() {
        for window in [916_f32, 1220., 1280., 1360., 1707., 2560.] {
            for navigation in [0., 72., 303., 375., 432.] {
                for step in 0..=144 {
                    let folder = step as f32 / 2.;
                    for gutters in [0., 32.] {
                        let page = window - navigation - folder - gutters;
                        if let Some(split) = post_split(true, window, page) {
                            assert!(split.panel >= POST_MIN);
                            assert!(split.list >= 384.);
                            assert_eq!(split.list + POST_DIVIDER + POST_HANDLE + split.panel, page);
                        } else {
                            assert!(page <= 843.);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unread_counts_follow_the_official_text() {
        assert_eq!(unread_count_text(None, 9), "1+");
        assert_eq!(unread_count_text(Some(0), 9), "1+");
        assert_eq!(unread_count_text(Some(3), 9), "3");
        assert_eq!(unread_count_text(Some(30), 90), "25+");
        assert_eq!(unread_count_text(Some(30), 4), "4");
    }
    #[test]
    fn a_post_shows_its_most_reacted_emoji() {
        let reaction = |name: &str, count| dc_state::Reaction {
            name: name.to_owned(),
            emoji_id: None,
            count,
            me: false,
            ..dc_state::Reaction::default()
        };
        let mut message = Message::from_value(&json!({"id":"1","channel_id":"2","content":"",
            "timestamp":"2026-01-01T00:00:00+00:00","author":{"id":"3","username":"a"}}))
        .unwrap();
        assert!(top_reaction(&message).is_none());
        message.reactions = vec![reaction("a", 2), reaction("b", 3), reaction("c", 3)];
        assert_eq!(top_reaction(&message).unwrap().name, "b");
    }
    #[test]
    fn a_new_post_sends_its_first_message_in_the_thread_request() {
        let body = post_body("A title", "A body", None, &BTreeSet::from([7]));
        assert_eq!(
            body,
            json!({"name":"A title","auto_archive_duration":4320,"applied_tags":["7"],"message":{"content":"A body","sticker_ids":[]}})
        );
        let silent = post_body("T", "@silent quiet", None, &BTreeSet::new());
        assert_eq!(
            silent["message"],
            json!({"content":"quiet","sticker_ids":[],"flags":4096})
        );
        assert_eq!(
            post_body("Title", "Body", Some(1440), &BTreeSet::new())["auto_archive_duration"],
            1440
        );
        assert!(body.get("type").is_none());
    }
    #[test]
    fn archive_and_name_search_use_distinct_queries() {
        let tags = BTreeSet::from([4, 7]);
        assert_eq!(
            search_route(2, "", &tags, true, 25),
            "/channels/2/threads/search?archived=true&sort_by=last_message_time&sort_order=desc&limit=25&offset=25&tag_setting=match_all&tag=4,7"
        );
        assert_eq!(
            search_route(2, "a & b", &BTreeSet::new(), false, 0),
            "/channels/2/threads/search?name=a%20%26%20b&tag_setting=match_some"
        );
    }
    #[test]
    fn active_posts_pin_first_then_sort_and_match_tags() {
        let a = Thread {
            id: 10,
            parent_id: 2,
            last_message_id: Some(100),
            applied_tags: vec![4],
            ..Thread::default()
        };
        let b = Thread {
            id: 11,
            parent_id: 2,
            last_message_id: Some(50),
            applied_tags: vec![4, 7],
            ..Thread::default()
        };
        let pinned = Thread {
            id: 9,
            parent_id: 2,
            flags: 2,
            ..Thread::default()
        };
        let archived = Thread {
            id: 12,
            parent_id: 2,
            archived: true,
            ..Thread::default()
        };
        let other = Thread {
            id: 13,
            parent_id: 3,
            ..Thread::default()
        };
        let list = [a, b, pinned, archived, other];
        assert_eq!(
            active_threads(&list, 2, 0, &BTreeSet::new(), false),
            [9, 10, 11]
        );
        assert_eq!(
            active_threads(&list, 2, 1, &BTreeSet::new(), false),
            [9, 11, 10]
        );
        assert_eq!(
            active_threads(&list, 2, 0, &BTreeSet::from([4, 7]), true),
            [11]
        );
        assert_eq!(
            active_threads(&list, 2, 0, &BTreeSet::from([4, 7]), false),
            [10, 11]
        );
    }
    #[test]
    fn older_posts_hold_every_closed_post_the_loaded_pages_reach() {
        let post = |id: Id, last: Id, archived: bool| Thread {
            id,
            parent_id: 2,
            last_message_id: Some(last),
            applied_tags: vec![4],
            archived,
            ..Thread::default()
        };
        // 20 and 21 came with the page; 22 was closed afterwards; 21 was opened again; 5 is on a later page.
        let list = [
            post(20, 200, true),
            post(21, 300, false),
            post(22, 250, true),
            post(5, 50, true),
            Thread {
                parent_id: 3,
                ..post(23, 400, true)
            },
        ];
        let none = BTreeSet::new();
        let older = |tags: &BTreeSet<Id>, has_more| {
            older_threads(&list, 2, 0, tags, false, &[21, 20], has_more)
        };
        assert_eq!(older(&none, true), [22, 20]);
        assert_eq!(older(&none, false), [22, 20, 5]);
        assert!(older(&BTreeSet::from([7]), false).is_empty());
        // An archive that was empty when the forum opened.
        assert_eq!(older_threads(&list, 2, 1, &none, false, &[], false), [22, 20, 5]);
    }
    #[test]
    fn a_failed_page_stops_scroll_loading_until_retried() {
        let now = Instant::now();
        assert!(can_retry(false, None, now));
        assert!(!can_retry(true, None, now));
        let report = json!({"ok":false,"status":429,"body":{"retry_after":2.5}});
        let at = retry_deadline(&report, now).unwrap();
        assert!(!can_retry(true, Some(at), now));
        assert!(can_retry(true, Some(at), now + Duration::from_secs(3)));
        assert!(
            retry_deadline(
                &json!({"ok":false,"status":403,"body":{"retry_after":2.5}}),
                now
            )
            .is_none()
        );
        assert!(retry_deadline(&json!({"ok":false,"status":429,"body":{}}), now).is_none());
    }
    #[test]
    fn create_failures_use_the_official_texts() {
        let text = |status, body: Value| {
            create_failure_text(&json!({"ok":false,"status":status,"body":body}))
        };
        assert!(
            text(400, json!({"code":160006}))
                .starts_with("This server has reached the maximum number of active posts")
        );
        assert_eq!(text(429, json!({})), "You are being rate limited.");
        assert_eq!(
            text(
                400,
                json!({"code":50035,"errors":{"name":{"_errors":[{"message":"Too long"}]}}})
            ),
            "Too long"
        );
        assert_eq!(text(500, json!({})), "An error occurred, please try again.");
        // A 2xx that carries no thread is reported the same way.
        assert_eq!(
            create_failure_text(&json!({"ok":true,"status":200,"body":{}})),
            "An error occurred, please try again."
        );
    }
    #[test]
    fn a_page_cannot_inject_another_forums_posts() {
        let body = json!({"threads":[{"id":"10","parent_id":"2","type":11},{"id":"11","parent_id":"3","type":11}]});
        assert_eq!(
            page_threads(&body, 2)
                .iter()
                .map(|t| t.id)
                .collect::<Vec<_>>(),
            [10]
        );
    }

    #[test]
    fn forum_spoilers_obscure_filename_flag_and_harm_flags() {
        let plain = dc_state::Attachment::from_value(&json!({
            "id": "1",
            "filename": "photo.png",
            "url": "https://cdn.discordapp.com/attachments/1/1/photo.png",
            "proxy_url": "https://media.discordapp.net/attachments/1/1/photo.png",
            "size": 100
        }))
        .unwrap();
        assert!(!attachment_obscured(&plain, false));
        let by_flag = dc_state::Attachment::from_value(&json!({
            "id": "2",
            "filename": "photo.png",
            "flags": crate::ui::media_image::ATTACHMENT_FLAG_SPOILER,
            "url": "https://cdn.discordapp.com/attachments/1/2/photo.png",
            "proxy_url": "https://media.discordapp.net/attachments/1/2/photo.png",
            "size": 100
        }))
        .unwrap();
        assert!(attachment_obscured(&by_flag, false));
        assert!(attachment_obscured(&by_flag, true));
        let explicit = dc_state::Attachment::from_value(&json!({
            "id": "3",
            "filename": "photo.png",
            "flags": crate::ui::media_image::ATTACHMENT_FLAG_EXPLICIT,
            "url": "https://cdn.discordapp.com/attachments/1/3/photo.png",
            "proxy_url": "https://media.discordapp.net/attachments/1/3/photo.png",
            "size": 100
        }))
        .unwrap();
        assert!(attachment_obscured(&explicit, false));
        assert!(!attachment_obscured(&explicit, true));
    }

    #[test]
    fn forum_post_full_view_preference_persists_across_round_trip() {
        let pref = super::super::voice_view::PersistedFullView {
            forum_post_full_view: Some(true),
            ..Default::default()
        };
        let encoded = pref.to_value();
        let restored = super::super::voice_view::PersistedFullView::from_value(&encoded);
        assert_eq!(restored.forum_post_full_view, Some(true));

        let split = super::super::voice_view::PersistedFullView {
            forum_post_full_view: Some(false),
            ..Default::default()
        };
        let restored_split =
            super::super::voice_view::PersistedFullView::from_value(&split.to_value());
        assert_eq!(restored_split.forum_post_full_view, Some(false));
    }

    #[test]
    fn max_forum_reactions_matches_module_891522_formula() {
        // Before first measure: 3 (`useState(3)` in module 891522 `rC`).
        assert_eq!(max_forum_reactions(None), 3);
        assert_eq!(max_forum_reactions(Some(0.)), 3);
        // `Math.floor((width - 280) / 58)`, clamped at 0 for narrow panels.
        assert_eq!(max_forum_reactions(Some(250.)), 0);
        assert_eq!(max_forum_reactions(Some(338.)), 1);
        assert_eq!(max_forum_reactions(Some(494.)), 3);
        assert_eq!(max_forum_reactions(Some(512.)), 4);
        assert_eq!(max_forum_reactions(Some(884.)), 10);
    }

    pub(in crate::ui::forums) fn make_channel(
        id: Id,
        kind: dc_state::ChannelKind,
        name: &str,
        default_reaction: Option<&str>,
    ) -> Channel {
        Channel {
            id,
            name: name.to_owned(),
            kind,
            position: 0,
            parent_id: None,
            last_message_id: None,
            overwrites: Vec::new(),
            user_limit: 0,
            bitrate: 0,
            video_quality_mode: 0,
            extras: dc_state::ChannelExtras {
                default_reaction_emoji: default_reaction.map(|emoji| {
                    dc_state::DefaultReactionEmoji {
                        emoji_id: None,
                        emoji_name: Some(emoji.to_owned()),
                    }
                }),
                ..Default::default()
            }
            .into(),
            topic: None,
            rate_limit_per_user: 0,
            flags: 0,
            nsfw: false,
            default_auto_archive_duration: None,
            application_id: None,
        }
    }

    #[cfg(feature = "capture")]
    pub(super) mod strip_window_tests {
        use super::*;
        use crate::net::request_channel;
        use crate::ui::Row;
        use dc_state::{Guild, message_window::ChannelWindow};
        use gpui::{
            ListOffset, Modifiers, Render, ScrollDelta, ScrollEvent, ScrollSource,
            TestAppContext, TouchPhase, list, point,
        };

        const GUILD_ID: Id = 500;
        const FORUM_ID: Id = 501;
        const TEXT_ID: Id = 502;
        const POST_ID: Id = 600;
        const NORMAL_THREAD_ID: Id = 601;
        const MOD_REPORT_POST_ID: Id = 602;

        fn window_test(test: fn(&mut TestAppContext)) {
            std::thread::Builder::new()
                .stack_size(128 << 20)
                .spawn(move || {
                    let mut app = TestAppContext::single();
                    test(&mut app);
                    app.run_until_parked();
                    app.update(|cx| cx.quit());
                    app.run_until_parked();
                })
                .unwrap()
                .join()
                .unwrap();
        }

        fn make_message(channel: Id, id: Id, content: &str, reactions: Value) -> Message {
            Message::from_value(&json!({
                "id": id.to_string(),
                "channel_id": channel.to_string(),
                "type": 0,
                "content": content,
                "timestamp": "2026-12-16T12:00:00+00:00",
                "author": { "id": "42", "username": "alice" },
                "attachments": [],
                "embeds": [],
                "reactions": reactions,
            }))
            .unwrap()
        }

        fn seed_forum_env(root: &mut Root) {
            let forum = make_channel(
                FORUM_ID,
                dc_state::ChannelKind::Other(15),
                "bugs",
                Some("\u{1f44d}"),
            );
            let text = make_channel(TEXT_ID, dc_state::ChannelKind::Text, "general", None);
            let post = Thread {
                id: POST_ID,
                parent_id: FORUM_ID,
                name: "Sticky strip post".to_owned(),
                ..Thread::default()
            };
            let normal_thread = Thread {
                id: NORMAL_THREAD_ID,
                parent_id: TEXT_ID,
                name: "Normal thread".to_owned(),
                ..Thread::default()
            };
            let mod_report_post = Thread {
                id: MOD_REPORT_POST_ID,
                parent_id: FORUM_ID,
                name: "Mod report".to_owned(),
                flags: dc_state::IS_MODERATOR_REPORT_CHANNEL,
                ..Thread::default()
            };
            let guild = Guild {
                id: GUILD_ID,
                name: "Test".to_owned(),
                owner_id: Some(1),
                channels: vec![forum, text],
                threads: vec![post, normal_thread, mod_report_post],
                ..Guild::default()
            };
            root.stores.current_user = Some(dc_state::User {
                id: 1,
                username: "me".to_owned(),
                global_name: Some("Me".to_owned()),
                ..dc_state::User::default()
            });
            root.stores.guilds = vec![guild];
            root.guild = Some(GUILD_ID);
        }

        struct StripHost {
            root: Entity<Root>,
            behind_clicks: usize,
        }

        impl Render for StripHost {
            fn render(
                &mut self,
                _: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                crate::ui::motion::begin_frame(true);
                let list_state = self.root.read(cx).list.clone();
                self.root
                    .read(cx)
                    .cache_forum_strip_width(&list_state, true);
                let root_for_rows = self.root.clone();
                let rows = list(
                    list_state,
                    cx.processor(move |_this, ix, _, cx| {
                        let is_actions = matches!(
                            root_for_rows.read(cx).rows.get(ix),
                            Some(Row::PostActions)
                        );
                        if is_actions {
                            root_for_rows.update(cx, |root, cx| root.forum_post_actions(cx))
                        } else {
                            div()
                                .id(SharedString::from(format!("test-msg-row-{ix}")))
                                .w_full()
                                .h(px(64.))
                                .on_click(cx.listener(|host, _, _, _| host.behind_clicks += 1))
                                .into_any_element()
                        }
                    }),
                )
                .size_full();
                let stuck = self
                    .root
                    .update(cx, |root, cx| root.stuck_forum_post_actions(cx));
                div()
                    .w(px(512.))
                    .h(px(400.))
                    .relative()
                    .child(rows)
                    .children(stuck)
            }
        }

        #[test]
        fn sticky_strip_sticks_after_scrolling_past_and_blocks_clicks_only() {
            window_test(|app| {
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(app, |root, _| {
                    seed_forum_env(root);
                    root.channel = Some(POST_ID);
                    let mut msgs = vec![make_message(
                        POST_ID,
                        POST_ID,
                        "First message",
                        json!([{"count": 5, "me": false, "emoji": {"id": null, "name": "\u{1f44d}"}}]),
                    )];
                    for i in 1..=25u64 {
                        msgs.push(make_message(POST_ID, POST_ID + i, "Reply", json!([])));
                    }
                    root.stores.messages.insert(POST_ID, msgs);
                    let mut win = ChannelWindow::default();
                    win.has_fetched = true;
                    win.has_more_before = false;
                    win.has_more_after = false;
                    root.stores.windows.insert(POST_ID, win);
                    root.rebuild_rows();
                    // Start at the top so Row::PostActions is visible (not stuck).
                    root.list.scroll_to(ListOffset {
                        item_ix: 0,
                        offset_in_item: px(0.),
                    });
                });

                let shown = root.clone();
                let (host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    StripHost {
                        root: shown,
                        behind_clicks: 0,
                    }
                });
                cx.run_until_parked();
                // At the top: unstuck overlay must NOT be drawn.
                assert!(
                    cx.debug_bounds("forum-post-sticky-strip").is_none(),
                    "strip should not be stuck at top of post"
                );

                // Scroll past Row::PostActions: sticky strip MUST appear.
                root.update(cx, |root, cx| {
                    root.list.scroll_to(ListOffset {
                        item_ix: 10,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                });
                cx.run_until_parked();
                let strip = cx
                    .debug_bounds("forum-post-sticky-strip")
                    .expect("strip should be stuck after scrolling past Row::PostActions");

                // Click on the stuck overlay: must NOT reach the message row underneath.
                let hit = point(strip.center().x, strip.center().y);
                cx.simulate_click(hit, Modifiers::default());
                cx.run_until_parked();
                assert_eq!(
                    host.read_with(cx, |h, _| h.behind_clicks),
                    0,
                    "click on sticky strip must not reach message underneath"
                );

                // Wheel scroll on the stuck overlay: must still scroll the list underneath.
                let before_top = root.read_with(cx, |r, _| r.list.logical_scroll_top());
                cx.simulate_event(ScrollEvent {
                    position: hit,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                });
                cx.run_until_parked();
                let after_top = root.read_with(cx, |r, _| r.list.logical_scroll_top());
                assert!(
                    (after_top.item_ix, after_top.offset_in_item)
                        > (before_top.item_ix, before_top.offset_in_item),
                    "wheel scroll over sticky strip must pass through to the list"
                );
            });
        }

        #[test]
        fn sticky_strip_shows_when_first_message_is_not_loaded_and_is_absent_in_normal_thread() {
            window_test(|app| {
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(app, |root, _| {
                    seed_forum_env(root);
                    root.channel = Some(POST_ID);
                    // Starter message cached in forum_starters, NOT in stores.messages (opened further down).
                    root.forum_starters.insert(
                        POST_ID,
                        make_message(
                            POST_ID,
                            POST_ID,
                            "Unloaded opener",
                            json!([{"count": 9, "me": true, "emoji": {"id": null, "name": "\u{1f525}"}}]),
                        ),
                    );
                    let msgs: Vec<Message> = (50..65u64)
                        .map(|i| make_message(POST_ID, POST_ID + i, "Later reply", json!([])))
                        .collect();
                    root.stores.messages.insert(POST_ID, msgs);
                    let mut win = ChannelWindow::default();
                    win.has_fetched = true;
                    win.has_more_before = true;
                    win.has_more_after = false;
                    root.stores.windows.insert(POST_ID, win);
                    root.rebuild_rows();
                    // Verify Row::PostActions is absent when first message isn't loaded.
                    assert!(
                        !root
                            .rows
                            .iter()
                            .any(|r| matches!(r, Row::PostActions))
                    );
                });

                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    StripHost {
                        root: shown,
                        behind_clicks: 0,
                    }
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("forum-post-sticky-strip").is_some(),
                    "strip must appear stuck immediately when first message isn't loaded"
                );

                // Switch to a normal thread: strip must be absent.
                root.update(cx, |root, cx| {
                    root.channel = Some(NORMAL_THREAD_ID);
                    root.stores.messages.insert(
                        NORMAL_THREAD_ID,
                        vec![make_message(NORMAL_THREAD_ID, 900, "Hi", json!([]))],
                    );
                    root.rebuild_rows();
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("forum-post-sticky-strip").is_none(),
                    "strip must never appear in a normal thread"
                );

                // Switch to a moderator report forum post: reaction strip must be absent.
                root.update(cx, |root, cx| {
                    root.channel = Some(MOD_REPORT_POST_ID);
                    root.stores.messages.insert(
                        MOD_REPORT_POST_ID,
                        vec![make_message(MOD_REPORT_POST_ID, MOD_REPORT_POST_ID, "Report", json!([]))],
                    );
                    root.rebuild_rows();
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("forum-post-sticky-strip").is_none(),
                    "reaction strip must not appear on moderator report channels"
                );
            });
        }

        struct ForumListHost {
            root: Entity<Root>,
            channel: Channel,
            split: Option<f32>,
        }

        impl Render for ForumListHost {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                crate::ui::motion::begin_frame(true);
                let channel = self.channel.clone();
                let split = self.split;
                let column = self
                    .root
                    .update(cx, |root, cx| root.forum_column(channel, split, window, cx));
                div().w(px(900.)).h(px(600.)).flex().child(column)
            }
        }

        fn seed_many_forum_posts(root: &mut Root, count: usize) -> (Channel, Vec<Id>) {
            let mut forum = make_channel(
                FORUM_ID,
                dc_state::ChannelKind::Other(15),
                "bugs",
                Some("\u{1f44d}"),
            );
            forum.available_tags = vec![
                dc_state::ForumTag {
                    id: 701,
                    name: "Bug".to_owned(),
                    moderated: false,
                    emoji_name: None,
                    emoji_id: None,
                },
                dc_state::ForumTag {
                    id: 702,
                    name: "Perf".to_owned(),
                    moderated: false,
                    emoji_name: None,
                    emoji_id: None,
                },
            ];
            let mut threads = Vec::with_capacity(count);
            let mut ids = Vec::with_capacity(count);
            for i in 0..count {
                let tid = 10_000 + (count - i) as u64;
                ids.push(tid);
                threads.push(Thread {
                    id: tid,
                    parent_id: FORUM_ID,
                    name: format!("Post #{i}: variable height title for virtualization test"),
                    last_message_id: Some(100_000 + (count - i) as u64 * 10),
                    message_count: (i % 20 + 1) as u64,
                    applied_tags: vec![if i % 2 == 0 { 701 } else { 702 }],
                    ..Thread::default()
                });
            }
            let guild = Guild {
                id: GUILD_ID,
                name: "Test".to_owned(),
                owner_id: Some(1),
                channels: vec![forum.clone()],
                threads,
                ..Guild::default()
            };
            root.stores.current_user = Some(dc_state::User {
                id: 1,
                username: "me".to_owned(),
                global_name: Some("Me".to_owned()),
                ..dc_state::User::default()
            });
            root.stores.guilds = vec![guild];
            root.guild = Some(GUILD_ID);
            root.channel = Some(FORUM_ID);
            root.viewport = (1280., 600.);
            (forum, ids)
        }

        #[test]
        fn forum_column_builds_bounded_cards_for_300_posts() {
            window_test(|app| {
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (forum, ids) = root.update(app, |root, _| seed_many_forum_posts(root, 300));
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: None,
                    }
                });
                cx.run_until_parked();
                // Populate previews with markdown, reactions, and image attachments.
                root.update(cx, |root, cx| {
                    if let Some(view) = root.forums.get_mut(&FORUM_ID) {
                        for &tid in &ids {
                            let msg = Message::from_value(&json!({
                                "id": tid.to_string(),
                                "channel_id": tid.to_string(),
                                "type": 0,
                                "content": "Preview with **bold**, *italic*, and thumbnail.",
                                "timestamp": "2026-12-16T12:00:00+00:00",
                                "author": { "id": "42", "username": "alice" },
                                "attachments": [{
                                    "id": (tid + 500_000).to_string(),
                                    "filename": "pic.png",
                                    "content_type": "image/png",
                                    "size": 100,
                                    "url": "https://media.discordapp.net/attachments/1/2/pic.png",
                                    "proxy_url": "https://media.discordapp.net/attachments/1/2/pic.png"
                                }],
                                "embeds": [],
                                "reactions": [{"count": 4, "me": false, "emoji": {"id": null, "name": "\u{1f44d}"}}],
                            }))
                            .unwrap();
                            view.posts.insert(tid, msg);
                        }
                    }
                    cx.notify();
                });
                cx.run_until_parked();
                let list_built = root.read_with(cx, |r, _| r.forums[&FORUM_ID].cards_built.get());
                assert!(
                    list_built > 0 && list_built <= 25,
                    "list view with 300 posts must only build visible + overdraw cards, built {list_built}"
                );

                // Gallery view with 300 posts must also build only a bounded number of cards.
                root.update(cx, |root, cx| {
                    root.forums.get_mut(&FORUM_ID).unwrap().gallery = true;
                    cx.notify();
                });
                cx.run_until_parked();
                let gallery_built =
                    root.read_with(cx, |r, _| r.forums[&FORUM_ID].cards_built.get());
                assert!(
                    gallery_built > 0 && gallery_built <= 24,
                    "gallery view with 300 posts must only build visible + overdraw cards, built {gallery_built}"
                );
            });
        }

        #[test]
        fn scrolling_forum_to_end_loads_next_page_and_reaches_last_post() {
            window_test(|app| {
                let (requests, mut queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (forum, ids) = root.update(app, |root, _| seed_many_forum_posts(root, 60));
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: None,
                    }
                });
                cx.run_until_parked();
                // Drain the initial ensure_forum page fetch and mark ready for next page.
                while queue.try_recv().is_some() {}
                root.update(cx, |root, _| {
                    let view = root.forums.get_mut(&FORUM_ID).unwrap();
                    view.loading = false;
                    view.has_more = true;
                });

                // Scroll to the very end of the 60-post list.
                root.update(cx, |root, cx| {
                    let view = &root.forums[&FORUM_ID];
                    let last_ix = view.rows.len() - 1;
                    view.list.scroll_to(ListOffset {
                        item_ix: last_ix,
                        offset_in_item: px(0.),
                    });
                    cx.notify();
                });
                cx.run_until_parked();
                // Verify the last post is reachable and laid out inside the viewport.
                let (last_bounds, viewport, loading) = root.read_with(cx, |r, _| {
                    let view = &r.forums[&FORUM_ID];
                    // The cards of the page on its way stand under it.
                    let last_ix = view
                        .rows
                        .iter()
                        .rposition(|row| matches!(row, ForumRow::Card(_)))
                        .unwrap();
                    assert_eq!(view.rows[last_ix], ForumRow::Card(*ids.last().unwrap()));
                    assert!(matches!(view.rows.last(), Some(ForumRow::Loading(_))));
                    (
                        view.list.bounds_for_item(last_ix),
                        view.list.viewport_bounds(),
                        view.loading,
                    )
                });
                let last_bounds = last_bounds.expect("last forum post should be laid out in view");
                assert!(
                    last_bounds.top() >= viewport.top() - px(1.)
                        && last_bounds.bottom() <= viewport.bottom() + px(1.),
                    "last post ({last_bounds:?}) must be reachable inside viewport ({viewport:?})"
                );
                assert!(loading, "scrolling to the end must trigger load_forum_page");
                let mut saw_page_request = false;
                while let Some(req) = queue.try_recv() {
                    if let Request::Rest { route, .. } = req
                        && route.contains("/threads/search?")
                    {
                        saw_page_request = true;
                    }
                }
                assert!(
                    saw_page_request,
                    "load_forum_page must issue a threads/search request"
                );
            });
        }

        #[test]
        fn a_post_closed_after_the_forum_opened_moves_to_the_older_posts() {
            window_test(|app| {
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (forum, ids) = root.update(app, |root, _| seed_many_forum_posts(root, 3));
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: None,
                    }
                });
                cx.run_until_parked();
                let rows = |cx: &mut gpui::VisualTestContext| {
                    root.read_with(cx, |r, _| r.forums[&FORUM_ID].rows.clone())
                };
                let set_archived = |cx: &mut gpui::VisualTestContext, archived: bool| {
                    root.update(cx, |root, cx| {
                        let threads = &mut root.stores.guilds[0].threads;
                        threads.iter_mut().find(|t| t.id == ids[1]).unwrap().archived = archived;
                        root.data_revision += 1;
                        cx.notify();
                    });
                    cx.run_until_parked();
                };
                // The archive is empty when the forum opens.
                root.update(cx, |root, cx| {
                    let page = json!({"ok": true, "status": 200,
                        "body": {"threads": [], "has_more": false}});
                    assert!(root.forum_fetched(&format!("forum-page:{FORUM_ID}:0"), &page, cx));
                });
                cx.run_until_parked();
                let open = vec![
                    ForumRow::Header,
                    ForumRow::Card(ids[0]),
                    ForumRow::Card(ids[1]),
                    ForumRow::Card(ids[2]),
                ];
                assert_eq!(rows(cx), open);
                set_archived(cx, true);
                assert_eq!(
                    rows(cx),
                    [
                        ForumRow::Header,
                        ForumRow::Card(ids[0]),
                        ForumRow::Card(ids[2]),
                        ForumRow::OlderDivider,
                        ForumRow::Card(ids[1]),
                    ]
                );
                // Opened again, it is back in its place and only there.
                set_archived(cx, false);
                assert_eq!(rows(cx), open);
            });
        }

        #[test]
        fn a_forum_without_posts_or_without_history_says_so() {
            window_test(|app| {
                let (requests, mut queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (forum, _) = root.update(app, |root, _| seed_many_forum_posts(root, 0));
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: None,
                    }
                });
                cx.run_until_parked();
                let rows = |cx: &mut gpui::VisualTestContext| {
                    root.read_with(cx, |r, _| r.forums[&FORUM_ID].rows.clone())
                };
                // A page on its way: cards, and nothing about an empty forum yet.
                assert!(matches!(rows(cx)[1..], [ForumRow::Loading(0), ..]));
                assert!(cx.debug_bounds("forum-empty").is_none());
                let page = json!({"ok": true, "status": 200,
                    "body": {"threads": [], "has_more": false}});
                root.update(cx, |root, cx| {
                    root.forum_fetched(&format!("forum-page:{FORUM_ID}:0"), &page, cx)
                });
                cx.run_until_parked();
                assert_eq!(rows(cx), [ForumRow::Header]);
                assert!(cx.debug_bounds("forum-empty").is_some());

                // Someone who may see the forum but not its history.
                while queue.try_recv().is_some() {}
                root.update(cx, |root, cx| {
                    let guild = &mut root.stores.guilds[0];
                    guild.owner_id = Some(77);
                    guild
                        .role_permissions
                        .insert(guild.id, dc_state::permissions::VIEW_CHANNEL);
                    root.data_revision += 1;
                    root.reload_forum(FORUM_ID);
                    cx.notify();
                });
                cx.run_until_parked();
                assert_eq!(rows(cx), [ForumRow::Header, ForumRow::NoHistory]);
                assert!(cx.debug_bounds("forum-no-history").is_some());
                assert!(cx.debug_bounds("forum-empty").is_none());
                while let Some(request) = queue.try_recv() {
                    assert!(
                        !matches!(&request, Request::Rest { route, .. } if route.contains("/threads/search?")),
                        "the archive is not asked for without the permission"
                    );
                }
            });
        }

        #[test]
        fn who_may_post_stays_open_until_every_write_went_through() {
            window_test(|app| {
                let (requests, mut queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(app, |root, cx| {
                    seed_forum_env(root);
                    root.open_forum_post_perms(GUILD_ID, FORUM_ID, cx);
                    let modal = root.forum_post_perms_modal.as_mut().unwrap();
                    modal.let_everyone_post = true;
                    modal.selected_roles.insert(9);
                });
                let mut save = |app: &mut TestAppContext, answers: [bool; 2]| {
                    root.update(app, |root, cx| {
                        while queue.try_recv().is_some() {}
                        root.save_forum_post_perms(cx);
                        root.save_forum_post_perms(cx);
                        let mut keys = Vec::new();
                        while let Some(request) = queue.try_recv() {
                            if let Request::Rest { key: Some(key), .. } = request {
                                keys.push(key);
                            }
                        }
                        assert_eq!(keys.len(), 2, "one write per role, once");
                        for (key, ok) in keys.iter().zip(answers) {
                            assert!(root.forum_post_perms_modal.is_some());
                            root.forum_post_perms_answered(key, ok, cx);
                        }
                        root.forum_post_perms_modal
                            .as_ref()
                            .map(|modal| modal.has_error)
                    })
                };
                assert_eq!(save(app, [false, true]), Some(true));
                assert_eq!(save(app, [true, true]), None);
            });
        }

        #[test]
        fn bumping_a_post_while_scrolled_keeps_the_viewport_on_the_same_post() {
            window_test(|app| {
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (forum, ids) = root.update(app, |root, _| seed_many_forum_posts(root, 100));
                let shown = root.clone();
                let (_host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: None,
                    }
                });
                cx.run_until_parked();

                // Scroll down to post #40 (row index 41 because row 0 is Header).
                let anchor_post = ids[40];
                let bumped_post = ids[90];
                root.update(cx, |root, cx| {
                    let view = &root.forums[&FORUM_ID];
                    assert_eq!(view.rows[41], ForumRow::Card(anchor_post));
                    view.list.scroll_to(ListOffset {
                        item_ix: 41,
                        offset_in_item: px(12.),
                    });
                    cx.notify();
                });
                cx.run_until_parked();

                // Bump post #90 to the top (above post #40).
                root.update(cx, |root, cx| {
                    let thread = root.stores.guilds[0]
                        .threads
                        .iter_mut()
                        .find(|t| t.id == bumped_post)
                        .unwrap();
                    thread.last_message_id = Some(999_999);
                    root.data_revision += 1;
                    cx.notify();
                });
                cx.run_until_parked();

                // Anchor post shifted from row 41 -> 42; viewport must follow it so the view doesn't jump.
                let (top, row_at_top) = root.read_with(cx, |r, _| {
                    let view = &r.forums[&FORUM_ID];
                    let top = view.list.logical_scroll_top();
                    (top, view.rows.get(top.item_ix).cloned())
                });
                assert_eq!(row_at_top, Some(ForumRow::Card(anchor_post)));
                assert_eq!(top.item_ix, 42);
                assert_eq!(top.offset_in_item, px(12.));

                // Deleting the anchored post while scrolled keeps the viewport on the next surviving post.
                let next_post = ids[41];
                root.update(cx, |root, cx| {
                    root.stores.guilds[0]
                        .threads
                        .retain(|t| t.id != anchor_post);
                    root.data_revision += 1;
                    cx.notify();
                });
                cx.run_until_parked();
                let row_after_delete = root.read_with(cx, |r, _| {
                    let view = &r.forums[&FORUM_ID];
                    let top = view.list.logical_scroll_top();
                    view.rows.get(top.item_ix).cloned()
                });
                assert_eq!(row_after_delete, Some(ForumRow::Card(next_post)));
            });
        }

        #[cfg(feature = "capture")]
        #[test]
        fn forum_toolbar_keeps_sort_single_line_and_chips_non_overlapping_with_wide_font() {
            use gpui::{VisualContext, size};
            window_test(|app| {
                let _wide_font = crate::themes::TestQuickCssGuard::install(
                    r#":root { --font-primary: "Verdana"; }"#,
                );
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                let (mut forum, _) = root.update(app, |root, _| seed_many_forum_posts(root, 4));
                forum.available_tags = vec![
                    dc_state::ForumTag {
                        id: 701,
                        name: "Done".to_owned(),
                        moderated: false,
                        emoji_name: Some("\u{1f7e2}".to_owned()),
                        emoji_id: None,
                    },
                    dc_state::ForumTag {
                        id: 702,
                        name: "Very Long Forum Tag Name".to_owned(),
                        moderated: false,
                        emoji_name: None,
                        emoji_id: None,
                    },
                ];
                root.update(app, |root, _| {
                    root.stores.guilds[0].channels[0] = forum.clone();
                });
                let shown = root.clone();
                let (host, cx) = app.add_window_view(|_, cx| {
                    cx.observe(&shown, |_, _, cx| cx.notify()).detach();
                    ForumListHost {
                        root: shown,
                        channel: forum.clone(),
                        split: Some(565.),
                    }
                });
                let win = cx.window_handle();
                cx.simulate_window_resize(win, size(px(940.), px(500.)));
                root.update(cx, |root, cx| {
                    root.viewport = (940., 500.);
                    cx.notify();
                });
                cx.run_until_parked();
                crate::parity::clear();
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let bounds: std::collections::HashMap<String, [f32; 4]> =
                    crate::parity::snapshot().into_iter().collect();

                assert_eq!(crate::ui::ui_font().as_ref(), "Verdana");
                let sort = bounds["forum-sort"];
                let first_tag = bounds["forum-tag-first"];
                let all_btn = bounds["forum-all-tags"];
                // `.emoji_snX-u4 { height: 14px; width: 14px; margin-inline-end: 6px }`.
                let emoji = bounds["forum-tag-emoji"];
                let label = bounds["forum-tag-first-label"];
                assert!(
                    (emoji[2] - 14.).abs() <= 0.5 && (emoji[3] - 14.).abs() <= 0.5,
                    "the tag emoji is a 14px picture: {emoji:?}"
                );
                assert!(
                    (label[0] - (emoji[0] + emoji[2]) - 6.).abs() <= 0.5,
                    "6px between the tag emoji {emoji:?} and its name {label:?}"
                );
                assert!(
                    (sort[3] - 32.).abs() <= 0.5,
                    "Sort & View pill wrapped or grew vertically under wide font: {sort:?}"
                );
                assert!(
                    first_tag[2] >= 78.,
                    "emoji tag 'Done' was clipped too narrow under wide font: {first_tag:?}"
                );
                assert!(
                    sort[0] + sort[2] + 30. <= first_tag[0] + 0.5,
                    "Sort & View {sort:?} overlaps divider or first tag {first_tag:?}"
                );
                assert!(
                    first_tag[0] + first_tag[2] + 7.5 <= all_btn[0] + 0.5,
                    "first tag {first_tag:?} overlaps All button {all_btn:?}"
                );
                assert!(
                    (all_btn[3] - 32.).abs() <= 0.5 && all_btn[0] + all_btn[2] <= 565.5,
                    "All button {all_btn:?} wrapped or overflowed 565px forum column"
                );

                // A first tag wider than the whole tag list is cut to the list with an ellipsis and leaves the
                // All button where it was.
                forum.available_tags = vec![dc_state::ForumTag {
                    id: 703,
                    name: "A Forum Tag Name Far Too Long For The Toolbar Tag List".to_owned(),
                    moderated: false,
                    emoji_name: None,
                    emoji_id: None,
                }];
                root.update(cx, |root, _| {
                    root.stores.guilds[0].channels[0] = forum.clone();
                });
                host.update(cx, |host, cx| {
                    host.channel = forum.clone();
                    cx.notify();
                });
                cx.run_until_parked();
                crate::parity::clear();
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let bounds: std::collections::HashMap<String, [f32; 4]> =
                    crate::parity::snapshot().into_iter().collect();
                let wide_tag = bounds["forum-tag-first"];
                let wide_all = bounds["forum-all-tags"];
                assert!(
                    wide_tag[2] > 40. && wide_tag[0] + wide_tag[2] + 7.5 <= wide_all[0] + 0.5,
                    "the over-wide first tag {wide_tag:?} stops before the All button {wide_all:?}"
                );
                assert!(
                    (wide_all[3] - 32.).abs() <= 0.5 && wide_all[0] + wide_all[2] <= 565.5,
                    "All button {wide_all:?} wrapped or overflowed the forum column next to an over-wide tag"
                );
            });
        }
    }
}
