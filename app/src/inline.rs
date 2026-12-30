//! Inline layout: text runs and inline boxes on shared lines, with wrapping and hit testing. Message content, embeds and
//! the composer render through this. `StyledText` cannot draw a box inside a run.

use crate::bidi::{self, Bidi};
use gpui::{
    App, Background, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element,
    ElementId, Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla, Image, InspectorElementId,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ShapedLine, SharedString, Style, Styled, TextAlign, TextRun,
    TransformationMatrix, Window, fill, point, px, quad, size,
};
use std::cell::{Cell, RefCell};
use std::cmp::{max, min};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct BoxStyle {
    /// An icon before the text, with the room it takes.
    pub icon: Option<(SharedString, Pixels, Pixels)>,
    /// A picture before the text, after the padding, as large as the room it takes (a soundmoji's emoji,
    /// `soundmojiEmoji_t3sUMN`), drawn over the box.
    pub picture: Option<(Arc<Image>, Pixels)>,
    pub padding_x: Pixels,
    pub height: Pixels,
    pub top: Pixels,
    pub background: Hsla,
    pub border: Hsla,
    pub radius: Pixels,
    pub text_line_height: Pixels,
    pub text_top: Pixels,
    /// The box goes on into the piece before (`join_left`) or after (`join_right`) it: that side has no padding and
    /// square corners, so several pieces draw as one box (a mention made of parts).
    pub join_left: bool,
    pub join_right: bool,
    /// How far into its room the icon starts (a margin before it).
    pub icon_inset: Pixels,
    /// What the icon slot shows instead of the svg: a picture, or text on a disc (a server's acronym).
    pub icon_art: Option<IconArt>,
    /// Pieces of one group light up together while the pointer is over any of them.
    pub group: Option<u64>,
    /// Whether a long box may wrap across lines (inline code spans).
    pub wrap: bool,
}

/// How opaque the selection is over a selected picture. Chromium paints a selected `<img>`'s selection rect over it
/// (`ReplacedPainter::Paint`) in the colour `HighlightStyleUtils::HighlightBackgroundColor` gives a replaced node,
/// made translucent by `Color::BlendWithWhite` so the picture shows through; for a blue highlight (any channel under
/// 51) that is the last of its alphas, 204 of 255. The highlight itself is drawn under the picture as under text, so
/// the picture's clear parts match the text beside it.
const PICTURE_TINT_OPACITY: f32 = 204. / 255.;

/// A non-svg icon of a box: a picture with its corner radius, or a short text centred on a round background.
#[derive(Clone)]
pub enum IconArt {
    Image(Arc<Image>, Pixels),
    Text {
        text: SharedString,
        size: Pixels,
        color: Hsla,
        background: Hsla,
        radius: Pixels,
    },
}

impl BoxStyle {
    /// The padding of the left and right sides, swapping joins when a right-to-left box reverses.
    fn paddings_ordered(&self, reversed: bool) -> (Pixels, Pixels) {
        let (join_left, join_right) = if reversed {
            (self.join_right, self.join_left)
        } else {
            (self.join_left, self.join_right)
        };
        (
            if join_left { px(0.) } else { self.padding_x },
            if join_right { px(0.) } else { self.padding_x },
        )
    }

    /// The padding of the left and right sides.
    fn paddings(&self) -> (Pixels, Pixels) {
        self.paddings_ordered(false)
    }

    fn corners_ordered(&self, reversed: bool) -> Corners<Pixels> {
        let (join_left, join_right) = if reversed {
            (self.join_right, self.join_left)
        } else {
            (self.join_left, self.join_right)
        };
        let (left, right) = (
            if join_left { px(0.) } else { self.radius },
            if join_right { px(0.) } else { self.radius },
        );
        Corners {
            top_left: left,
            bottom_left: left,
            top_right: right,
            bottom_right: right,
        }
    }
}

/// How a block of text sets its paragraphs: the direction they start in and the side its lines sit on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    /// Every paragraph starts left to right and sits on the left, as a block without `dir` does.
    #[default]
    Ltr,
    /// Each paragraph takes the direction of its first strong character (`unicode-bidi: plaintext`) and stays on the
    /// left (`text-align: left`), as the content of a cozy message does.
    AutoLeft,
    /// Each paragraph takes the direction of its first strong character and a right-to-left one sits on the right
    /// (`text-align: start`), as the text of an embed does.
    AutoStart,
}

/// `object-fit: contain`: the largest box of the picture's own shape in `area`, in its middle.
pub(crate) fn contained(area: Bounds<Pixels>, picture: gpui::Size<gpui::DevicePixels>) -> Bounds<Pixels> {
    let (width, height) = (picture.width.0 as f32, picture.height.0 as f32);
    if width <= 0. || height <= 0. || width == height {
        return area;
    }
    let scale = (f32::from(area.size.width) / width).min(f32::from(area.size.height) / height);
    let fitted = size(px(width * scale), px(height * scale));
    let left = area.origin.x + (area.size.width - fitted.width) / 2.;
    let top = area.origin.y + (area.size.height - fitted.height) / 2.;
    Bounds::new(point(left, top), fitted)
}

#[derive(Clone)]
pub struct Piece {
    pub text: String,
    pub font: Font,
    pub size: Pixels,
    pub color: Hsla,
    pub underline: bool,
    pub strike: bool,
    pub boxed: Option<BoxStyle>,
    /// An emoji drawn in place of text, with its size.
    pub image: Option<(Arc<Image>, Pixels)>,
    /// The background and text colours while the pointer is over the piece (a mention's `:hover`), reached over
    /// `.05s ease-out`.
    pub hover: Option<(Hsla, Hsla)>,
    /// The piece is underlined while the pointer is over it (`a:hover { text-decoration: underline }` of a link).
    pub hover_underline: bool,
    /// The text is drawn in a role's gradient colours (a role mention of the enhanced role styles, module 332173:
    /// the text sits in a `usernameGradient` span); the slide runs while the pointer is over the piece.
    pub gradient: Option<dc_state::RoleColors>,
    /// WigglyText per-character wave (`style`, `intensity`, `glyph_index`).
    pub wiggle: Option<(u8, f32, usize)>,
    /// Optional search-match background highlight painted behind the glyphs and beneath selection.
    pub highlight: Option<Hsla>,
}

impl Piece {
    fn is_interactive(&self) -> bool {
        self.hover.is_some()
            || self.hover_underline
            || self.image.is_some()
            || self.boxed.as_ref().is_some_and(|box_style| {
                box_style.icon.is_some() || box_style.background == self.color
            })
    }
}

/// A place in the document: a message id, a block inside it, and a byte offset in that block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub key: (u64, u32),
    pub offset: usize,
}

pub const PINNED_BLOCK_OFFSET: u32 = 0x1000_0000;
pub const SEARCH_BLOCK_OFFSET: u32 = 0x2000_0000;
/// The lines of a text attachment's preview card in the chat: `(attachment id, FILE_PREVIEW_BLOCK_OFFSET + line)`.
pub const FILE_PREVIEW_BLOCK_OFFSET: u32 = 0x3000_0000;
/// The lines of a text attachment in the whole-file dialog: `(attachment id, FILE_VIEWER_BLOCK_OFFSET + line)`.
pub const FILE_VIEWER_BLOCK_OFFSET: u32 = 0x3800_0000;
/// The command text in the executed-command popout: `(message id, COMMAND_POPOUT_BLOCK_OFFSET)`.
pub const COMMAND_POPOUT_BLOCK_OFFSET: u32 = 0x4000_0000;
/// The surface of [`FILE_PREVIEW_BLOCK_OFFSET`] lines.
pub const FILE_PREVIEW_SCOPE: u8 = 3;
/// The surface of [`FILE_VIEWER_BLOCK_OFFSET`] lines.
pub const FILE_VIEWER_SCOPE: u8 = 4;
/// The surface of [`COMMAND_POPOUT_BLOCK_OFFSET`].
pub const COMMAND_POPOUT_SCOPE: u8 = 5;
/// The text of a profile: `(user id, PROFILE_BLOCK_OFFSET + surface * PROFILE_SURFACE_STRIDE + field)`, one document
/// per person and surface, its fields in reading order.
pub const PROFILE_BLOCK_OFFSET: u32 = 0x4800_0000;
pub const PROFILE_SURFACE_STRIDE: u32 = 0x1000;
/// The surface of [`PROFILE_BLOCK_OFFSET`].
pub const PROFILE_SCOPE: u8 = 6;
/// The profile surfaces: the full profile, the popout, the DM side panel and the profile editor.
pub const PROFILE_MODAL: u32 = 0;
pub const PROFILE_POPOUT: u32 = 1;
pub const PROFILE_DM: u32 = 2;
pub const PROFILE_EDITOR: u32 = 3;
/// The selectable parts of a profile, in reading order: the custom status (in the header, before the names; its
/// lines under an emoji are the next field), the display name, the username, the pronouns, the bio's blocks from
/// [`PROFILE_BIO`] and the connections' account names from [`PROFILE_CONNECTION`].
pub const PROFILE_STATUS: u32 = 0;
pub const PROFILE_NAME: u32 = 2;
pub const PROFILE_USERNAME: u32 = 3;
pub const PROFILE_PRONOUNS: u32 = 4;
pub const PROFILE_BIO: u32 = 16;
pub const PROFILE_CONNECTION: u32 = 512;

/// The block of `field` of `user`'s profile on `surface`.
pub fn profile_block(user: u64, surface: u32, field: u32) -> (u64, u32) {
    (user, PROFILE_BLOCK_OFFSET + surface * PROFILE_SURFACE_STRIDE + field)
}

/// The person and the surface of a profile block.
pub fn profile_surface((user, block): (u64, u32)) -> Option<(u64, u32)> {
    (block_scope(block) == PROFILE_SCOPE)
        .then(|| (user, (block - PROFILE_BLOCK_OFFSET) / PROFILE_SURFACE_STRIDE))
}
const CARD_BLOCK_SHIFT: u32 = 14;
const MAX_SCOPED_CARD: usize = 16_383;

/// Computes a non-overlapping block offset for a card inside a scoped popout or pane (`PINNED_BLOCK_OFFSET` or
/// `SEARCH_BLOCK_OFFSET`) so adjacent cards stay ordered top-to-bottom and never collide with timeline messages.
pub fn scoped_block_offset(scope_base: u32, card_index: usize) -> u32 {
    scope_base + ((card_index.min(MAX_SCOPED_CARD) as u32) << CARD_BLOCK_SHIFT)
}

/// Identifies the selection surface a block key belongs to: `0` main timeline, `1` pins popout, `2` search pane,
/// `3` a text attachment's preview card, `4` the whole-file dialog, `5` the command popout, `6` a profile.
pub fn block_scope(block: u32) -> u8 {
    if (PINNED_BLOCK_OFFSET..SEARCH_BLOCK_OFFSET).contains(&block) {
        1
    } else if (SEARCH_BLOCK_OFFSET..FILE_PREVIEW_BLOCK_OFFSET).contains(&block) {
        2
    } else if (FILE_PREVIEW_BLOCK_OFFSET..FILE_VIEWER_BLOCK_OFFSET).contains(&block) {
        FILE_PREVIEW_SCOPE
    } else if (FILE_VIEWER_BLOCK_OFFSET..COMMAND_POPOUT_BLOCK_OFFSET).contains(&block) {
        FILE_VIEWER_SCOPE
    } else if (COMMAND_POPOUT_BLOCK_OFFSET..PROFILE_BLOCK_OFFSET).contains(&block) {
        COMMAND_POPOUT_SCOPE
    } else if (PROFILE_BLOCK_OFFSET..COMPACT_TIMESTAMP_BLOCK).contains(&block) {
        PROFILE_SCOPE
    } else {
        0
    }
}

/// The surface of the message rows of SidebarChat's panel, and of its windows. The other rows have surface 0.
pub const SIDEBAR_SURFACE: u8 = 1;
pub const WINDOW_SURFACE: u8 = 2;
/// A message id leaves its two highest bits free until 2050.
const SURFACE_SHIFT: u32 = 62;

thread_local! {
    static SURFACE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Runs `draw`, which makes message rows, with their text on `surface`: a chat that shows the messages another one
/// shows too has a selection of its own.
pub fn on_surface<R>(surface: u8, draw: impl FnOnce() -> R) -> R {
    let before = SURFACE.replace(surface);
    let out = draw();
    SURFACE.set(before);
    out
}

/// `message` as the text of its row is keyed on the surface being drawn.
pub fn surface_message(message: u64) -> u64 {
    message ^ (u64::from(SURFACE.get()) << SURFACE_SHIFT)
}

/// The surface of a message's text ([`on_surface`]).
fn message_surface((message, block): (u64, u32)) -> u8 {
    if block_scope(block) == 0 {
        (message >> SURFACE_SHIFT) as u8
    } else {
        0
    }
}

/// A text file's lines are one document each: a drag stays in the file it started in. So does a profile's text, on
/// the surface it started on.
fn same_document(anchor: (u64, u32), key: (u64, u32)) -> bool {
    let scope = block_scope(anchor.1);
    block_scope(key.1) == scope
        && (!matches!(
            scope,
            FILE_PREVIEW_SCOPE | FILE_VIEWER_SCOPE | COMMAND_POPOUT_SCOPE | PROFILE_SCOPE
        ) || anchor.0 == key.0)
        && profile_surface(anchor) == profile_surface(key)
}

fn document_key((message, block): (u64, u32)) -> (u8, u64, u64) {
    let scope = block_scope(block);
    // Every text file numbers its lines from the same base, so a file's lines sort together, file by file; a
    // profile's fields likewise, person by person.
    if matches!(
        scope,
        FILE_PREVIEW_SCOPE | FILE_VIEWER_SCOPE | COMMAND_POPOUT_SCOPE | PROFILE_SCOPE
    ) {
        return (scope, message, u64::from(block));
    }
    if scope != 0 {
        return (scope, u64::from(block), message);
    }
    let index = match block {
        COMPACT_TIMESTAMP_BLOCK => 0,
        AUTHOR_BLOCK => 1,
        TIMESTAMP_BLOCK => 2,
        _ => u64::from(block) + 3,
    };
    (0, message, index)
}

impl Ord for Position {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (document_key(self.key), self.offset).cmp(&(document_key(other.key), other.offset))
    }
}

impl PartialOrd for Position {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone)]
struct SelectableBlock {
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    laid: Option<Rc<RefCell<Laid>>>,
    text: Rc<String>,
    epoch: u64,
}

pub const TIMESTAMP_BLOCK: u32 = u32::MAX;
pub const AUTHOR_BLOCK: u32 = u32::MAX - 1;
pub const COMPACT_TIMESTAMP_BLOCK: u32 = u32::MAX - 2;

// Blocks that only name spoilers in `Root::revealed`; none of them is a block of a selection.
/// The blocks of a channel's topic in its dialog: `(channel id, TOPIC_BLOCK + block)`.
pub const TOPIC_BLOCK: u32 = 0x7000_0000;
/// The rules of a server: `(server id, RULE_BLOCK + rule)`.
pub const RULE_BLOCK: u32 = 0x7100_0000;
/// A message's translation: `(message id, TRANSLATION_BLOCK)`.
pub const TRANSLATION_BLOCK: u32 = 0x7200_0000;
/// The parts of a message's logged versions: `(message id, LOGGED_BLOCK + 24 bits that name the part)`.
pub const LOGGED_BLOCK: u32 = 0x7300_0000;
/// The blocks of a game's announcement: `(hash of the text, ANNOUNCEMENT_BLOCK + block)`.
pub const ANNOUNCEMENT_BLOCK: u32 = 0x7400_0000;

#[derive(Clone, Copy)]
enum ChatDrag {
    Press(Point<Pixels>, Option<Position>),
    Moved,
}

#[derive(Default)]
pub struct Selection {
    anchor: Option<Position>,
    head: Option<Position>,
    dragging: bool,
    pub drag_pointer: Option<Point<Pixels>>,
    chat_drag: Option<ChatDrag>,
    /// The original double-clicked word, kept intact when the drag changes direction.
    word_anchor: Option<(Position, Position)>,
    /// The anchor is a whole block (a triple click): the drag extends by whole blocks, as it does by words after a
    /// double click.
    whole_blocks: bool,
    blocks: BTreeMap<(u64, u32), SelectableBlock>,
    epoch: u64,
    header_labels: BTreeMap<(u64, u32), Rc<String>>,
    side_messages: std::collections::HashSet<u64>,
}

impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selection")
            .field("anchor", &self.anchor)
            .field("head", &self.head)
            .field("dragging", &self.dragging)
            .field("blocks", &self.blocks.len())
            .finish()
    }
}

pub type SharedSelection = Rc<RefCell<Selection>>;

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut at = index.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharKind {
    Word,
    Space,
    Punct,
}

fn char_kind(ch: char) -> CharKind {
    if ch.is_alphanumeric() || ch == '_' {
        CharKind::Word
    } else if ch.is_whitespace() {
        CharKind::Space
    } else {
        CharKind::Punct
    }
}

impl Selection {
    pub fn begin_frame(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        // A profile's text stays while the profile is shown ([`Self::retain_profiles`]): the DM side panel is a
        // cached view that draws again only when it changes.
        self.blocks.retain(|key, block| {
            block_scope(key.1) == PROFILE_SCOPE || block.epoch.saturating_add(1) >= epoch
        });
    }

    /// Keeps the text of the profiles `shown` says are open and drops the rest. Of a shown profile only the fields of
    /// its last draw stay (a bio cut to fewer blocks leaves none behind).
    pub fn retain_profiles(&mut self, shown: impl Fn(u64, u32) -> bool) {
        let mut drawn: BTreeMap<(u64, u32), u64> = BTreeMap::new();
        for (key, block) in &self.blocks {
            if let Some(profile) = profile_surface(*key) {
                let last = drawn.entry(profile).or_insert(block.epoch);
                *last = (*last).max(block.epoch);
            }
        }
        self.blocks.retain(|key, block| match profile_surface(*key) {
            Some(profile) => {
                shown(profile.0, profile.1) && drawn.get(&profile) == Some(&block.epoch)
            }
            None => true,
        });
    }

    fn register_block(
        &mut self,
        key: (u64, u32),
        bounds: Bounds<Pixels>,
        line_height: Pixels,
        laid: Option<Rc<RefCell<Laid>>>,
        text: Rc<String>,
    ) {
        if matches!(
            key.1,
            AUTHOR_BLOCK | TIMESTAMP_BLOCK | COMPACT_TIMESTAMP_BLOCK
        ) {
            self.header_labels.insert(key, text.clone());
        }
        self.blocks.insert(
            key,
            SelectableBlock {
                bounds,
                line_height,
                laid,
                text,
                epoch: self.epoch,
            },
        );
    }

    fn block_text(&self, key: (u64, u32)) -> Option<Rc<String>> {
        self.blocks.get(&key).map(|block| block.text.clone())
    }

    /// The byte ranges of a block's pictures, each selected whole.
    fn block_atoms(&self, key: (u64, u32)) -> Vec<(usize, usize)> {
        self.blocks
            .get(&key)
            .and_then(|block| block.laid.as_ref())
            .map_or_else(Vec::new, |laid| laid.borrow().atoms())
    }

    /// [`Self::range_in`] with each end moved out of any picture it falls inside, so the picture is copied whole.
    pub fn atomic_range_in(&self, key: (u64, u32), length: usize) -> Option<(usize, usize)> {
        let range = self.range_in(key, length)?;
        Some(snap_to_atoms(range, &self.block_atoms(key)))
    }

    pub fn set_side_messages(&mut self, ids: impl Iterator<Item = u64>) {
        if self.side_messages.is_empty() && ids.size_hint().1 == Some(0) {
            return;
        }
        let old = self.in_side_panel();
        self.side_messages.clear();
        self.side_messages.extend(ids);
        if old != self.in_side_panel() {
            self.clear();
        }
    }

    pub fn in_side_panel(&self) -> bool {
        self.anchor.is_some_and(|a| block_scope(a.key.1) == 0 && self.side_messages.contains(&a.key.0))
    }

    /// The surface the selection started on ([`on_surface`]).
    pub fn surface(&self) -> u8 {
        self.anchor.map_or(0, |anchor| message_surface(anchor.key))
    }

    fn shares_surface(&self, anchor: (u64, u32), key: (u64, u32)) -> bool {
        same_document(anchor, key)
            && message_surface(anchor) == message_surface(key)
            && (block_scope(anchor.1) != 0
                || self.side_messages.contains(&anchor.0) == self.side_messages.contains(&key.0))
    }

    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// A row margin can start a selection on that row (`row`: its message, as
    /// [`surface_message`] has it). A floating toolbar may cover a different
    /// row on the same timeline.
    pub fn arm_chat_drag(&mut self, point: Point<Pixels>, row: u64) {
        self.arm_drag(point, row, false);
    }

    pub fn arm_toolbar_drag(&mut self, point: Point<Pixels>, owner: u64) {
        self.arm_drag(point, owner, true);
    }

    fn arm_drag(&mut self, point: Point<Pixels>, row: u64, toolbar: bool) {
        if self.dragging || self.chat_drag.is_some() {
            return;
        }
        // A tooltip can repaint while the message list reuses its scene. In
        // that case its last paint is still on screen. Once any body in this
        // timeline paints again, don't reach into the old layout.
        let body =
            |key: (u64, u32)| key.1 < PINNED_BLOCK_OFFSET && self.shares_surface((row, 0), key);
        let current = self
            .blocks
            .iter()
            .any(|(&key, block)| block.epoch == self.epoch && body(key));
        let candidate = self
            .blocks
            .iter()
            .filter_map(|(&key, block)| {
                if (current && block.epoch != self.epoch)
                    || !body(key)
                    || (!toolbar && row != key.0)
                    || block.text.is_empty()
                {
                    return None;
                }
                let dx = (block.bounds.left() - point.x)
                    .max(point.x - block.bounds.right())
                    .max(px(0.));
                let dy = (block.bounds.top() - point.y)
                    .max(point.y - block.bounds.bottom())
                    .max(px(0.));
                // A drag from the right-hand end of the bar can start after the
                // last glyph. Elsewhere leave the avatar and row controls alone.
                let beside = dx <= px(14.) || (toolbar && point.x > block.bounds.right());
                (beside && dy <= px(2.)).then_some((key, block, dy, dx))
            })
            .min_by(|a, b| a.2.cmp(&b.2).then(a.3.cmp(&b.3)));
        let at = candidate.map(|(key, block, _, _)| Position {
            key,
            offset: block.offset_at(point),
        });
        if toolbar || at.is_some() {
            self.chat_drag = Some(ChatDrag::Press(point, at));
        }
    }

    pub fn start_chat_drag(&mut self, point: Point<Pixels>) -> bool {
        let Some(ChatDrag::Press(origin, at)) = self.chat_drag else {
            return false;
        };
        if self.dragging || (point - origin).magnitude() <= 3. {
            return false;
        }
        if let Some(at) = at {
            self.begin(at);
        }
        // Suppress a dragged button even over a gap with no selectable text.
        self.chat_drag = Some(ChatDrag::Moved);
        at.is_some()
    }

    pub fn finish_chat_drag(&mut self) -> bool {
        matches!(self.chat_drag.take(), Some(ChatDrag::Moved))
    }

    /// Where the selection started, empty or not.
    pub fn anchor(&self) -> Option<Position> {
        self.anchor
    }

    pub fn begin(&mut self, at: Position) {
        self.chat_drag = None;
        self.anchor = Some(at);
        self.head = Some(at);
        self.dragging = true;
        self.word_anchor = None;
        self.whole_blocks = false;
    }

    /// Triple-click selects the block and keeps the held mouse ready to extend by whole blocks.
    pub fn begin_block(&mut self, at: Position) {
        self.whole_blocks = true;
        let (start, end) = self.word_range(at);
        self.select_range(start, end);
        self.word_anchor = Some((start, end));
        self.dragging = true;
    }

    /// Double-click selects a word and keeps the held mouse ready to extend by whole words.
    pub fn begin_word(&mut self, at: Position) {
        self.whole_blocks = false;
        let (start, end) = self.word_range(at);
        self.select_range(start, end);
        self.word_anchor = Some((start, end));
        self.dragging = true;
    }

    fn word_range(&self, at: Position) -> (Position, Position) {
        if self.whole_blocks {
            let len = self.block_text(at.key).map_or(0, |text| text.len());
            return (
                Position { offset: 0, ..at },
                Position { offset: len, ..at },
            );
        }
        let atoms = self.block_atoms(at.key);
        let (start, end) = self
            .block_text(at.key)
            .map_or((at.offset, at.offset), |text| {
                word_range_with_atoms(&text, at.offset, &atoms)
            });
        (
            Position {
                offset: start,
                ..at
            },
            Position { offset: end, ..at },
        )
    }

    pub fn extend(&mut self, to: Position) {
        if !self.dragging || self.anchor.is_some_and(|a| !self.shares_surface(a.key, to.key)) {
            return;
        }
        if let Some((start, end)) = self.word_anchor {
            let (anchor, head) = if to < start {
                (end, self.word_range(to).0)
            } else if to > end {
                (start, self.word_range(to).1)
            } else {
                (start, end)
            };
            self.anchor = Some(anchor);
            self.head = Some(head);
        } else {
            self.head = Some(to);
        }
    }

    /// Shift+click extends an existing anchor (or starts from `to` if none yet).
    pub fn extend_click(&mut self, to: Position) {
        self.chat_drag = None;
        self.word_anchor = None;
        self.whole_blocks = false;
        if self.anchor.is_none() {
            self.anchor = Some(to);
        }
        self.dragging = true;
        self.extend(to);
    }

    pub fn select_range(&mut self, from: Position, to: Position) {
        self.anchor = Some(from);
        self.head = Some(to);
        self.dragging = false;
        self.chat_drag = None;
        self.drag_pointer = None;
        self.word_anchor = None;
    }

    pub fn end(&mut self) {
        self.dragging = false;
        self.chat_drag = None;
        self.drag_pointer = None;
        self.word_anchor = None;
        self.whole_blocks = false;
    }

    /// Clears only the active selection range (preserving registered selectable blocks across same-frame mouse events).
    pub fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.dragging = false;
        self.chat_drag = None;
        self.drag_pointer = None;
        self.word_anchor = None;
        self.whole_blocks = false;
    }

    /// Clears both the active selection and all registered block geometry (e.g. when switching channels).
    pub fn clear_all(&mut self) {
        *self = Self::default();
    }

    /// Updates the drag head against currently painted blocks in the chat viewport.
    pub fn drag_to_point(&mut self, point: Point<Pixels>) -> bool {
        if !self.dragging || self.blocks.is_empty() {
            return false;
        }
        let anchor = self.anchor.map(|anchor| anchor.key);
        let has_current = self.blocks.iter().any(|(&key, block)| {
            block.epoch == self.epoch
                && anchor.is_none_or(|anchor| self.shares_surface(anchor, key))
        });
        let mut active: Vec<((u64, u32), &SelectableBlock)> = self
            .blocks
            .iter()
            .filter(|(key, block)| {
                (!has_current || block.epoch == self.epoch)
                    && anchor.is_none_or(|anchor| self.shares_surface(anchor, **key))
            })
            .map(|(key, block)| (*key, block))
            .collect();
        if active.is_empty() {
            return false;
        }
        active.sort_by(|(ka, a), (kb, b)| {
            a.bounds
                .origin
                .y
                .partial_cmp(&b.bounds.origin.y)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| document_key(*ka).cmp(&document_key(*kb)))
        });
        let hit = active
            .iter()
            .filter(|(_, block)| block.bounds.top() <= point.y && point.y < block.bounds.bottom())
            .min_by_key(|(key, block)| {
                let distance = (block.bounds.left() - point.x)
                    .max(point.x - block.bounds.right())
                    .max(px(0.));
                let header = matches!(
                    key.1,
                    AUTHOR_BLOCK | TIMESTAMP_BLOCK | COMPACT_TIMESTAMP_BLOCK
                );
                ((f32::from(distance) * 64.) as u32, !header)
            });
        let target = if let Some((key, block)) = hit {
            Position {
                key: *key,
                offset: block.offset_at(point),
            }
        } else if let Some((key, _)) = active
            .iter()
            .find(|(_, block)| point.y < block.bounds.top())
        {
            Position {
                key: *key,
                offset: 0,
            }
        } else {
            let (last_key, last_block) = active.last().copied().expect("non-empty active blocks");
            Position {
                key: last_key,
                offset: last_block.text.len(),
            }
        };
        let before = (self.anchor, self.head);
        self.extend(target);
        before != (self.anchor, self.head)
    }

    pub fn word_range_at(text: &str, offset: usize) -> (usize, usize) {
        if text.is_empty() {
            return (0, 0);
        }
        let mut cursor = floor_char_boundary(text, offset);
        if cursor == text.len() {
            cursor = text.char_indices().last().map_or(0, |(idx, _)| idx);
        }
        let Some(pivot) = text[cursor..].chars().next() else {
            return (0, 0);
        };
        let kind = char_kind(pivot);
        let start = text[..cursor]
            .char_indices()
            .rev()
            .take_while(|(_, ch)| char_kind(*ch) == kind)
            .last()
            .map_or(cursor, |(idx, _)| idx);
        let end = text[cursor..]
            .char_indices()
            .find(|(_, ch)| char_kind(*ch) != kind)
            .map_or(text.len(), |(rel, _)| cursor + rel);
        (start, end)
    }

    /// Start and end in document order, or nothing when the selection is empty.
    pub fn range(&self) -> Option<(Position, Position)> {
        let (anchor, head) = (self.anchor?, self.head?);
        (anchor != head).then(|| (min(anchor, head), max(anchor, head)))
    }

    pub fn selected_timestamp(&self) -> Option<String> {
        let (start, end) = self.range()?;
        if start.key != end.key || !matches!(start.key.1, TIMESTAMP_BLOCK | COMPACT_TIMESTAMP_BLOCK)
        {
            return None;
        }
        self.blocks
            .get(&start.key)?
            .text
            .get(start.offset..end.offset)
            .map(str::to_owned)
    }

    pub fn selected_header(&self, key: (u64, u32), fallback: &str) -> Option<String> {
        let text = self
            .header_labels
            .get(&key)
            .map_or(fallback, |label| label.as_str());
        let (start, end) = self.range_in(key, text.len())?;
        let start = floor_char_boundary(text, start);
        let end = floor_char_boundary(text, end);
        (start < end).then(|| text[start..end].to_owned())
    }

    /// The selected bytes of one block of `length` bytes.
    pub fn range_in(&self, key: (u64, u32), length: usize) -> Option<(usize, usize)> {
        let (start, end) = self.range()?;
        let scope = block_scope(key.1);
        if scope != block_scope(start.key.1) || scope != block_scope(end.key.1)
            || !self.shares_surface(start.key, key) || !self.shares_surface(end.key, key)
        {
            return None;
        }
        if document_key(key) < document_key(start.key) || document_key(key) > document_key(end.key)
        {
            return None;
        }
        let from = if key == start.key { start.offset } else { 0 };
        let to = if key == end.key { end.offset } else { length };
        (from < to).then_some((from, to.min(length)))
    }

    /// The text each line of a drawn block shows, pictures left out.
    #[cfg(all(test, feature = "capture"))]
    pub fn drawn_lines(&self, key: (u64, u32)) -> Option<Vec<String>> {
        Some(self.blocks.get(&key)?.laid.as_ref()?.borrow().line_texts())
    }

    /// Where a block was last drawn.
    #[cfg(all(test, feature = "capture"))]
    pub fn drawn_bounds(&self, key: (u64, u32)) -> Option<Bounds<Pixels>> {
        self.blocks.get(&key).map(|block| block.bounds)
    }

    /// Extracts selected text directly from registered `blocks` (used for pins, search results, embeds, and forwarded blocks).
    pub fn selected_blocks_text(&self) -> String {
        let Some((start, end)) = self.range() else {
            return String::new();
        };
        let scope = block_scope(start.key.1);
        if scope != block_scope(end.key.1) {
            return String::new();
        }
        let mut selected: Vec<((u64, u32), String)> = self
            .blocks
            .iter()
            .filter_map(|(&key, block)| {
                let (from, to) = self.atomic_range_in(key, block.text.len())?;
                let from = floor_char_boundary(&block.text, from);
                let to = floor_char_boundary(&block.text, to);
                (from < to).then(|| (key, block.text[from..to].to_owned()))
            })
            .collect();
        selected.sort_by_key(|(key, _)| document_key(*key));

        let mut lines: Vec<String> = Vec::new();
        let mut header_message: Option<u64> = None;
        let mut header_parts: Vec<String> = Vec::new();
        let flush_header =
            |header_message: &mut Option<u64>, header_parts: &mut Vec<String>, lines: &mut Vec<String>| {
                if !header_parts.is_empty() {
                    lines.push(header_parts.join(" "));
                    header_parts.clear();
                }
                *header_message = None;
            };
        for ((message_id, block_id), slice) in selected {
            let is_header = matches!(
                block_id,
                COMPACT_TIMESTAMP_BLOCK | AUTHOR_BLOCK | TIMESTAMP_BLOCK
            );
            if is_header {
                if header_message != Some(message_id) {
                    flush_header(&mut header_message, &mut header_parts, &mut lines);
                    header_message = Some(message_id);
                }
                if !slice.is_empty() {
                    header_parts.push(slice);
                }
            } else {
                flush_header(&mut header_message, &mut header_parts, &mut lines);
                if !slice.is_empty() {
                    lines.push(slice);
                }
            }
        }
        flush_header(&mut header_message, &mut header_parts, &mut lines);
        lines.join("\n")
    }
}

impl SelectableBlock {
    fn offset_at(&self, point: Point<Pixels>) -> usize {
        if let Some(laid) = &self.laid {
            return laid
                .borrow()
                .index_at(point - self.bounds.origin, self.line_height)
                .min(self.text.len());
        }
        let fraction = (f32::from(point.x - self.bounds.left())
            / f32::from(self.bounds.size.width).max(1.))
        .clamp(0., 1.);
        let character = (fraction * self.text.chars().count() as f32).round() as usize;
        self.text
            .char_indices()
            .nth(character)
            .map_or(self.text.len(), |(offset, _)| offset)
    }
}

/// The word around `offset` ([`Selection::word_range_at`]), where a picture is a word of its own and ends the words
/// beside it, as an `<img>` does in Chromium.
pub fn word_range_with_atoms(
    text: &str,
    offset: usize,
    atoms: &[(usize, usize)],
) -> (usize, usize) {
    let probe = if offset >= text.len() {
        // Past the end the last character counts, as in `word_range_at`.
        text.char_indices().last().map_or(0, |(at, _)| at)
    } else {
        offset
    };
    if let Some(&atom) = atoms
        .iter()
        .find(|(start, end)| *start <= probe && probe < *end)
    {
        return atom;
    }
    let (mut start, mut end) = Selection::word_range_at(text, offset);
    for &(atom_start, atom_end) in atoms {
        if atom_end <= probe {
            start = start.max(atom_end);
        } else if atom_start > probe {
            end = end.min(atom_start);
        }
    }
    (start, end)
}

/// Moves the ends of `from..to` out of any picture they fall inside, so the range takes it whole.
pub fn snap_to_atoms((from, to): (usize, usize), atoms: &[(usize, usize)]) -> (usize, usize) {
    let (mut from, mut to) = (from, to);
    for &(start, end) in atoms {
        if start < from && from < end {
            from = start;
        }
        if start < to && to < end {
            to = end;
        }
    }
    (from, to)
}

/// `key` on the surface being drawn: only the text of a message has a surface.
fn surface_key(key: (u64, u32)) -> (u64, u32) {
    if block_scope(key.1) == 0 {
        (surface_message(key.0), key.1)
    } else {
        key
    }
}

/// A selectable label whose glyphs are painted by a separate styled element.
pub fn selectable_label(
    key: (u64, u32),
    text: String,
    selection: SharedSelection,
    tint: Hsla,
) -> impl IntoElement {
    let key = surface_key(key);
    let text = Rc::new(text);
    gpui::canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let length = text.len();
            {
                let mut state = selection.borrow_mut();
                state.register_block(key, bounds, bounds.size.height, None, text.clone());
                if let Some((from, to)) = state.range_in(key, length) {
                    let from = floor_char_boundary(&text, from);
                    let to = floor_char_boundary(&text, to);
                    let fraction = |offset| {
                        text[..offset].chars().count() as f32 / text.chars().count().max(1) as f32
                    };
                    let left = bounds.size.width * fraction(from);
                    let right = bounds.size.width * fraction(to);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left() + left, bounds.top()),
                            size(right - left, bounds.size.height),
                        ),
                        tint,
                    ));
                }
            }
            let selection = selection.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    let mut state = selection.borrow_mut();
                    if let Some(block) = state.blocks.get(&key) {
                        let at = Position {
                            key,
                            offset: block.offset_at(event.position),
                        };
                        state.begin(at);
                        window.refresh();
                    }
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

struct Fragment {
    shaped: ShapedLine,
    x: Pixels,
    width: Pixels,
    /// Where the text starts inside the fragment, after padding and any icon.
    text_offset: Pixels,
    line: usize,
    piece: usize,
    /// Byte offset of this fragment in the whole text.
    start: usize,
    /// A boxed piece inside an odd BiDi run reverses visually, swapping its inner and outer seams.
    join_reversed: bool,
    /// The byte length of the text a picture stands for (an emoji's `alt`), which the fragment does not shape: the
    /// picture is selected and copied whole. Zero for text.
    atom: usize,
}

impl Fragment {
    /// The byte offset just past the fragment's text.
    fn end(&self) -> usize {
        self.start
            + if self.atom > 0 {
                self.atom
            } else {
                self.shaped.text.len()
            }
    }

    /// The caret a picture's edge nearer to `inside` (measured from the fragment's left) stands for: its start on
    /// the left half, its end on the right, the other way round inside a right-to-left run.
    fn atom_caret(&self, inside: Pixels, rtl: bool) -> usize {
        if (inside < self.width / 2.) != rtl {
            self.start
        } else {
            self.end()
        }
    }
}

/// The motion key of a piece's hover state: scoped to its inline target (`Selectable` message key or non-selectable
/// origin) plus its text and line offset, so distinct rows with the same URL never clear each other's hover.
fn hover_key(piece: &Piece, fragment: &Fragment, target: PressTarget) -> u64 {
    if let Some(group) = piece.boxed.as_ref().and_then(|style| style.group) {
        return crate::ui::motion::key(&("mention-group", group));
    }
    crate::ui::motion::key(&(
        "mention",
        target,
        piece.text.as_str(),
        fragment.line,
        f32::from(fragment.x).round() as i32,
    ))
}

fn fragment_matches_hover(
    pieces: &[Piece],
    fragment: &Fragment,
    over: Option<(usize, usize)>,
) -> bool {
    let group = pieces[fragment.piece]
        .boxed
        .as_ref()
        .and_then(|style| style.group);
    // The piece under the pointer, whichever line of it, or another of its group (an empty piece
    // shares its start with the next one, so the piece index decides). A link that wraps is one
    // piece in several fragments, all underlined together (`a:hover` underlines every line box).
    over.is_some_and(|(_, piece)| {
        piece == fragment.piece
            || group.is_some_and(|group| {
                pieces[piece].boxed.as_ref().and_then(|style| style.group) == Some(group)
            })
    })
}

/// Syncs an inline fragment's hover entry in `motion`, touching active keys so `motion::begin_frame` does not evict
/// them after two animation frames (e.g. an animated DM nameplate or glowing display name while hovering a link).
/// Returns `true` when the hover boolean changed.
fn sync_fragment_hover(key: u64, inside: bool) -> bool {
    if crate::ui::motion::hover_state(key) != inside {
        crate::ui::motion::set_hover(key, inside);
        true
    } else {
        if inside {
            crate::ui::motion::touch_hover(key);
        }
        false
    }
}

#[derive(Default)]
pub struct Laid {
    fragments: Vec<Fragment>,
    lines: usize,
    width: Pixels,
    /// A line clamp left lines out.
    cut: bool,
    /// The levels of the text when any of it is right to left.
    bidi: Option<Rc<Bidi>>,
    /// A line was moved to the right edge of the box.
    right_aligned: bool,
    /// The first and the last line that have fragments, when others were left out ([`Rows`]).
    drawn: Option<(usize, usize)>,
}

/// The room a block was laid out in: the width its lines wrap at and the indent of the first one.
type Room = (Option<Pixels>, Pixels);

/// The last two layouts of a block within one frame. The flex layout asks a block for its size several times and
/// mostly in the same one or two widths, so an answer is kept until a third width comes.
#[derive(Default)]
struct KnownLines {
    /// The room of the lines the block holds now.
    now: Option<Room>,
    /// The lines before those.
    before: Option<(Room, Laid)>,
}

impl KnownLines {
    /// Makes `laid` the lines of the block in `room`, which `lay` works out when they are not known. Without a room
    /// the lines depend on more than that and are worked out each time.
    fn lay(&mut self, laid: &mut Laid, room: Option<Room>, lay: impl FnOnce() -> Laid) {
        let Some(room) = room else {
            *self = Self::default();
            *laid = lay();
            return;
        };
        if self.now == Some(room) {
            return;
        }
        let next = match self.before.take() {
            Some((known, lines)) if known == room => lines,
            _ => lay(),
        };
        let last = std::mem::replace(laid, next);
        self.before = self.now.replace(room).map(|known| (known, last));
    }
}

/// `-webkit-line-clamp`: the lines past `lines` are left out and the last kept line ends in an ellipsis, cut further
/// until the ellipsis fits. An emoji or a boxed piece at the end of that line goes, since the ellipsis follows text.
/// `more` says text follows this block (a later block of a [`ClampGroup`]), so a block that ends on the last line
/// still gets the ellipsis; `blank` is the piece an empty last line draws its ellipsis in.
fn clamp_lines(
    laid: &mut Laid,
    lines: usize,
    pieces: &[Piece],
    max_width: Option<Pixels>,
    (more, blank): (bool, Option<usize>),
    window: &Window,
) {
    if lines == 0 || laid.lines < lines || (laid.lines == lines && !more) {
        return;
    }
    laid.cut = true;
    laid.fragments.retain(|fragment| fragment.line < lines);
    laid.lines = lines;
    let limit = max_width.unwrap_or(laid.width);
    let empty = !laid
        .fragments
        .iter()
        .any(|fragment| fragment.line == lines - 1);
    if let Some(piece) = blank.filter(|_| empty) {
        let shaped = shape(&pieces[piece], "\u{2026}", window);
        laid.fragments.push(Fragment {
            width: shaped.width,
            shaped,
            x: px(0.),
            text_offset: px(0.),
            line: lines - 1,
            piece,
            start: pieces.iter().map(|piece| piece.text.len()).sum(),
            join_reversed: false,
            atom: 0,
        });
    } else {
        cut_last_line(laid, lines - 1, pieces, limit, window);
    }
    laid.width = laid
        .fragments
        .iter()
        .map(|fragment| fragment.x + fragment.width)
        .fold(px(0.), Pixels::max);
}

/// Ends `line` in an ellipsis after its last text, cut further until the ellipsis fits in `limit`.
fn cut_last_line(laid: &mut Laid, line: usize, pieces: &[Piece], limit: Pixels, window: &Window) {
    while let Some(last) = laid
        .fragments
        .iter()
        .rposition(|fragment| fragment.line == line)
    {
        let fragment = &laid.fragments[last];
        let piece = &pieces[fragment.piece];
        if piece.image.is_some() || piece.boxed.is_some() {
            laid.fragments.remove(last);
            continue;
        }
        let text = fragment.shaped.text.trim_end().to_owned();
        let ellipsis = shape(piece, "\u{2026}", window).width;
        let room = limit - fragment.x;
        let shaped = if visible_width(&fragment.shaped, text.len()) + ellipsis <= room {
            shape(piece, &format!("{text}\u{2026}"), window)
        } else {
            shorten_text(piece, &text, &fragment.shaped, room, window)
        };
        let fragment = &mut laid.fragments[last];
        fragment.width = shaped.width;
        fragment.shaped = shaped;
        break;
    }
}

/// Splits after each run of whitespace, so a fragment is a word with its trailing spaces.
pub fn words(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (at, character) in text.char_indices() {
        let space = character.is_whitespace();
        if in_space && !space {
            out.push((start, &text[start..at]));
            start = at;
        }
        in_space = space;
    }
    if start < text.len() {
        out.push((start, &text[start..]));
    }
    out
}

/// Decorations are painted by `paint_decorations`, not the run: gpui places them differently from Chromium.
fn run_for(piece: &Piece, length: usize) -> TextRun {
    TextRun {
        len: length,
        font: piece.font.clone(),
        color: piece.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Blink's rules: thickness is a tenth of the font size, at least 1px; the underline sits 1px under the baseline and the
/// line-through two thirds of the way down the ascent.
fn paint_decorations(
    piece: &Piece,
    fragment: &Fragment,
    target: PressTarget,
    origin: Point<Pixels>,
    line_height: Pixels,
    window: &mut Window,
) {
    let ascent = fragment.shaped.ascent.round();
    let descent = fragment.shaped.descent.round();
    let top = origin.y + ((line_height - ascent - descent) / 2.).floor();
    let thickness = (piece.size / 10.).floor().max(px(1.));
    let bar = |y: Pixels| Bounds::new(point(origin.x, y), size(fragment.shaped.width, thickness));
    if piece.underline
        || (piece.hover_underline && crate::ui::motion::hovered(hover_key(piece, fragment, target)))
    {
        window.paint_quad(fill(bar(top + ascent + px(1.)), piece.color));
    }
    if piece.strike {
        window.paint_quad(fill(bar(top + (ascent * 2. / 3.).floor()), piece.color));
    }
}

/// `text` as one shaped line takes it: each line break a space, as CSS collapses a newline in a line of text, and the
/// byte length unchanged, so runs measured on `text` still cover it. gpui's `shape_line` stops on a `\n`.
pub(crate) fn one_line(text: &str) -> SharedString {
    if text.contains(['\n', '\r']) {
        SharedString::from(text.replace(['\n', '\r'], " "))
    } else {
        SharedString::from(text.to_owned())
    }
}

fn shape(piece: &Piece, text: &str, window: &Window) -> ShapedLine {
    shape_directed(piece, text, false, window)
}

/// [`shape`]; `right_to_left`: all of `text` runs that way.
fn shape_directed(
    piece: &Piece,
    text: &str,
    right_to_left: bool,
    window: &Window,
) -> ShapedLine {
    // A channel mention's name, or an emoji whose picture is not drawn, takes the colour emoji font as text does.
    let runs = crate::emoji_font::split_run(text, run_for(piece, text.len()));
    shape_runs(piece.size, text, runs, right_to_left, window)
}

/// `text` in `runs`; `right_to_left`: all of it runs that way.
pub(crate) fn shape_runs(
    size: Pixels,
    text: &str,
    mut runs: Vec<TextRun>,
    right_to_left: bool,
    window: &Window,
) -> ShapedLine {
    // Text that starts without a letter ("(" or "!)") does not show that it runs right to left: a mark before it does,
    // so its brackets are mirrored and its order is right. The mark is cut off again.
    const MARK: &str = "\u{200f}";
    let line = |text: String, runs: &[TextRun]| {
        window
            .text_system()
            .shape_line(SharedString::from(text), size, runs, None)
    };
    match runs.first_mut() {
        Some(first) if right_to_left && !text.trim().is_empty() && !bidi::starts_rtl(text) => {
            first.len += MARK.len();
            line(format!("{MARK}{text}"), &runs)
                .split_at(MARK.len())
                .1
        }
        _ => line(text.to_owned(), &runs),
    }
}

fn place(
    laid: &mut Laid,
    x: &mut Pixels,
    max_width: Option<Pixels>,
    fragment: (ShapedLine, usize, usize),
    padding: (Pixels, Pixels),
    icon: Pixels,
    hang_spaces: bool,
) {
    let (shaped, piece, start) = fragment;
    let width = shaped.width + padding.0 + padding.1 + icon;
    // Collapsible spaces hang outside the line box; non-breaking spaces and inline boxes do not.
    let visible_width = if hang_spaces {
        let kept = shaped.text.trim_end_matches([' ', '\t']).len();
        visible_width(&shaped, kept)
    } else {
        width
    };
    let overflow = max_width.is_some_and(|limit| *x + visible_width > limit);
    if overflow && *x > px(0.) {
        laid.lines += 1;
        *x = px(0.);
    }
    laid.fragments.push(Fragment {
        shaped,
        x: *x,
        width,
        text_offset: padding.0 + icon,
        line: laid.lines - 1,
        piece,
        start,
        join_reversed: false,
        atom: 0,
    });
    laid.width = laid.width.max(*x + visible_width);
    *x += width;
}

/// `words`, cut again wherever the direction level changes.
fn split_words<'a>(bidi: Option<&Bidi>, text: &'a str, offset: usize) -> Vec<(usize, &'a str)> {
    let words = words(text);
    let Some(bidi) = bidi else {
        return words;
    };
    words
        .into_iter()
        .flat_map(|(at, word)| {
            bidi.runs(word, offset + at)
                .into_iter()
                .map(move |(range, _)| (at + range.start, &word[range]))
        })
        .collect()
}

/// Splits an oversized word into scalar-aligned slices whose measured width stays within `limit`
/// (taking at least one Unicode scalar per slice so progress is guaranteed).
fn split_long_word_slices(
    word: &str,
    limit: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<(usize, &str)> {
    if word.is_empty() || limit <= 0. || measure(word) <= limit {
        return vec![(0, word)];
    }
    let mut ends: Vec<usize> = word.char_indices().skip(1).map(|(i, _)| i).collect();
    ends.push(word.len());
    let mut slices = Vec::new();
    let mut start = 0;
    let mut end_ix = 0;
    while start < word.len() {
        if measure(&word[start..]) <= limit {
            slices.push((start, &word[start..]));
            break;
        }
        let candidates = &ends[end_ix..ends.len() - 1];
        if candidates.is_empty() {
            slices.push((start, &word[start..]));
            break;
        }
        let fit = candidates.partition_point(|&end| measure(&word[start..end]) <= limit);
        let pick = fit.saturating_sub(1);
        let cut = candidates[pick];
        slices.push((start, &word[start..cut]));
        start = cut;
        end_ix += pick + 1;
    }
    slices
}

/// Plans line-by-line byte ranges `(new_line_before, start, end)` for a wrappable inline box (such as
/// `code.inline`), coalescing consecutive words on the same line into a single box fragment and splitting
/// oversized unbreakable tokens with [`split_long_word_slices`].
fn plan_wrapped_boxed_lines(
    seg_text: &str,
    words: &[(usize, &str, Option<u8>)],
    start_x: f32,
    limit: f32,
    chrome: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<(bool, usize, usize)> {
    let inner_limit = (limit - chrome).max(1.);
    let mut line_x = start_x;
    let mut out: Vec<(bool, usize, usize)> = Vec::new();
    let mut current: Option<(bool, usize, usize, Option<u8>)> = None;
    let mut pending_nl = false;

    for &(at, word, level) in words {
        let end = at + word.len();
        if let Some((nl, s, e, cur_level)) = current {
            if at == e && level == cur_level {
                if line_x + measure(&seg_text[s..end]) + chrome <= limit {
                    current = Some((nl, s, end, cur_level));
                    continue;
                }
            } else {
                let cur_w = measure(&seg_text[s..e]) + chrome;
                if line_x + cur_w + measure(word) + chrome <= limit {
                    out.push((nl, s, e));
                    line_x += cur_w;
                    current = Some((false, at, end, level));
                    continue;
                }
            }
            out.push((nl, s, e));
            current = None;
            line_x = 0.;
            pending_nl = true;
        }

        let word_w = measure(word) + chrome;
        if line_x + word_w <= limit {
            current = Some((pending_nl, at, end, level));
            pending_nl = false;
        } else {
            if line_x > 0. {
                line_x = 0.;
                pending_nl = true;
            }
            if word_w <= limit {
                current = Some((pending_nl, at, end, level));
                pending_nl = false;
            } else {
                let slices = split_long_word_slices(word, inner_limit, &measure);
                let last = slices.len().saturating_sub(1);
                for (i, (sub_at, sub)) in slices.into_iter().enumerate() {
                    let sub_start = at + sub_at;
                    let sub_end = sub_start + sub.len();
                    if i < last {
                        out.push((pending_nl, sub_start, sub_end));
                        line_x = 0.;
                        pending_nl = true;
                    } else {
                        current = Some((pending_nl, sub_start, sub_end, level));
                        pending_nl = false;
                    }
                }
            }
        }
    }
    if let Some((nl, s, e, _)) = current {
        out.push((nl, s, e));
    }
    out
}

struct SegmentBox {
    max_width: Option<Pixels>,
    truncate: bool,
    /// Left and right.
    padding: (Pixels, Pixels),
    icon: Pixels,
}

fn lay_out_segment(
    laid: &mut Laid,
    x: &mut Pixels,
    piece: &Piece,
    index: usize,
    seg: (usize, &str),
    cfg: &SegmentBox,
    window: &Window,
) -> bool {
    let (seg_offset, seg_text) = seg;
    let directions = laid.bidi.clone();
    // `text` of the segment, from its byte `at` on, in the direction it runs there.
    let shape_part = |at: usize, text: &str| {
        let level = directions
            .as_deref()
            .and_then(|bidi| bidi.level_of(text, seg_offset + at));
        shape_directed(
            piece,
            text,
            level.is_some_and(|level| level % 2 == 1),
            window,
        )
    };
    let whole = shape_part(0, seg_text);
    let fits = cfg
        .max_width
        .is_none_or(|limit| *x + whole.width + (cfg.padding.0 + cfg.padding.1) + cfg.icon <= limit);
    if cfg.truncate && !fits {
        let limit = cfg.max_width.unwrap_or(px(0.));
        let shortened = shorten_text(
            piece,
            seg_text,
            &whole,
            limit - *x - (cfg.padding.0 + cfg.padding.1) - cfg.icon,
            window,
        );
        place(
            laid,
            x,
            None,
            (shortened, index, seg_offset),
            cfg.padding,
            cfg.icon,
            false,
        );
        return true;
    }
    let boxed_wrap = piece.boxed.as_ref().is_some_and(|style| style.wrap);
    if fits || (piece.boxed.is_some() && !boxed_wrap) || seg_text.is_empty() {
        // Text that changes direction is cut where the level changes, so each part is one shaped fragment.
        if piece.boxed.is_none()
            && let Some(levels) = laid.bidi.clone()
        {
            let parts = levels.runs(seg_text, seg_offset);
            if parts.len() > 1 {
                let last = parts.len() - 1;
                for (part, (range, _)) in parts.into_iter().enumerate() {
                    let shaped = shape_part(range.start, &seg_text[range.clone()]);
                    place(
                        laid,
                        x,
                        None,
                        (shaped, index, seg_offset + range.start),
                        cfg.padding,
                        cfg.icon,
                        part == last,
                    );
                }
                return false;
            }
        }
        place(
            laid,
            x,
            cfg.max_width,
            (whole, index, seg_offset),
            cfg.padding,
            cfg.icon,
            piece.boxed.is_none(),
        );
        return false;
    }
    let levels = laid.bidi.clone();
    if boxed_wrap && let Some(limit) = cfg.max_width {
        let words: Vec<(usize, &str, Option<u8>)> = split_words(levels.as_deref(), seg_text, seg_offset)
            .into_iter()
            .map(|(at, word)| {
                let level = levels
                    .as_deref()
                    .map(|bidi| bidi.level_at(seg_offset + at));
                (at, word, level)
            })
            .collect();
        let chrome = f32::from(cfg.padding.0 + cfg.padding.1 + cfg.icon);
        let planned = plan_wrapped_boxed_lines(
            seg_text,
            &words,
            f32::from(*x),
            f32::from(limit),
            chrome,
            |sub| f32::from(shape(piece, sub, window).width),
        );
        for (new_line, start, end) in planned {
            if new_line {
                laid.lines += 1;
                *x = px(0.);
            }
            let shaped = shape_part(start, &seg_text[start..end]);
            place(
                laid,
                x,
                None,
                (shaped, index, seg_offset + start),
                cfg.padding,
                cfg.icon,
                false,
            );
        }
        return false;
    }
    for (at, word) in split_words(levels.as_deref(), seg_text, seg_offset) {
        let shaped = shape_part(at, word);
        let trimmed_len = word.trim_end_matches([' ', '\t']).len();
        let word_visible =
            visible_width(&shaped, trimmed_len) + (cfg.padding.0 + cfg.padding.1) + cfg.icon;
        if let Some(limit) = cfg.max_width
            && word_visible > limit
        {
            if *x > px(0.) {
                laid.lines += 1;
                *x = px(0.);
            }
            let inner_limit =
                f32::from((limit - (cfg.padding.0 + cfg.padding.1) - cfg.icon).max(px(1.)));
            let slices = split_long_word_slices(word, inner_limit, |sub| {
                let trimmed = sub.trim_end_matches([' ', '\t']);
                if trimmed.is_empty() {
                    0.
                } else {
                    f32::from(shape(piece, trimmed, window).width)
                }
            });
            for (sub_at, sub) in slices {
                let sub_shaped = shape_part(at + sub_at, sub);
                place(
                    laid,
                    x,
                    cfg.max_width,
                    (sub_shaped, index, seg_offset + at + sub_at),
                    cfg.padding,
                    cfg.icon,
                    true,
                );
            }
        } else {
            place(
                laid,
                x,
                cfg.max_width,
                (shaped, index, seg_offset + at),
                cfg.padding,
                cfg.icon,
                true,
            );
        }
    }
    false
}

fn lay_out(
    pieces: &[Piece],
    max_width: Option<Pixels>,
    truncate: bool,
    indent: Pixels,
    direction: Direction,
    window: &Window,
) -> Laid {
    let bidi = pieces
        .iter()
        .any(|piece| bidi::has_rtl(&piece.text))
        .then(|| {
            let whole: String = pieces.iter().map(|piece| piece.text.as_str()).collect();
            Bidi::new(&whole, direction != Direction::Ltr).map(Rc::new)
        })
        .flatten();
    let mut laid = Laid {
        lines: 1,
        bidi,
        ..Laid::default()
    };
    // `text-indent`: the first line starts this far in (the header of a compact message sits before it).
    let mut x = indent;
    let mut offset = 0;
    for (index, piece) in pieces.iter().enumerate() {
        if let Some((_, size)) = &piece.image {
            if truncate && max_width.is_some_and(|limit| x + *size > limit) {
                let ellipsis = shape(piece, "\u{2026}", window);
                if max_width.is_none_or(|limit| x + ellipsis.width <= limit) {
                    place(
                        &mut laid,
                        &mut x,
                        None,
                        (ellipsis, index, offset),
                        (px(0.), px(0.)),
                        px(0.),
                        false,
                    );
                }
                break;
            }
            let empty = shape(piece, "", window);
            place(
                &mut laid,
                &mut x,
                if truncate { None } else { max_width },
                (empty, index, offset),
                (px(0.), px(0.)),
                *size,
                false,
            );
            // Chromium selects and copies an `<img>` whole, as its `alt`: the picture stands for the piece's text.
            if let Some(fragment) = laid.fragments.last_mut() {
                fragment.atom = piece.text.len();
            }
            offset += piece.text.len();
            continue;
        }
        let padding = piece
            .boxed
            .as_ref()
            .map_or((px(0.), px(0.)), BoxStyle::paddings);
        let icon = piece
            .boxed
            .as_ref()
            .and_then(|style| style.icon.as_ref())
            .map_or(px(0.), |(_, _, room)| *room)
            + piece
                .boxed
                .as_ref()
                .and_then(|style| style.picture.as_ref())
                .map_or(px(0.), |(_, size)| *size);
        let cfg = SegmentBox {
            max_width,
            truncate,
            padding,
            icon,
        };
        if !truncate && piece.text.contains('\n') {
            let mut seg_offset = offset;
            let split_cfg = SegmentBox {
                truncate: false,
                ..cfg
            };
            for (seg_idx, seg) in piece.text.split('\n').enumerate() {
                if seg_idx > 0 {
                    laid.lines += 1;
                    x = px(0.);
                }
                let _ = lay_out_segment(
                    &mut laid,
                    &mut x,
                    piece,
                    index,
                    (seg_offset, seg),
                    &split_cfg,
                    window,
                );
                seg_offset += seg.len() + 1;
            }
        } else if lay_out_segment(
            &mut laid,
            &mut x,
            piece,
            index,
            (offset, &piece.text),
            &cfg,
            window,
        ) {
            break;
        }
        offset += piece.text.len();
    }
    laid
}

/// Some rows of one long line of text, laid out once and drawn for as long as they stay in view. The rows left out keep
/// their place: each is as high as the line height.
#[derive(Clone)]
pub struct Rows {
    /// The whole line, which the rows are selected in.
    text: Rc<String>,
    pieces: Rc<Vec<Piece>>,
    laid: Rc<RefCell<Laid>>,
}

impl Rows {
    /// `rows`, top to bottom: the place of each among the `count` of the line, the byte it starts at and its pieces.
    pub fn new(
        text: Rc<String>,
        count: usize,
        rows: impl Iterator<Item = (usize, usize, Vec<Piece>)>,
        window: &Window,
    ) -> Self {
        let mut pieces = Vec::new();
        let mut laid = Laid {
            lines: count,
            ..Laid::default()
        };
        for (row, start, row_pieces) in rows {
            let part = lay_out(&row_pieces, None, false, px(0.), Direction::Ltr, window);
            laid.width = laid.width.max(part.width);
            laid.drawn = Some((laid.drawn.map_or(row, |(first, _)| first), row));
            laid.fragments
                .extend(part.fragments.into_iter().map(|fragment| Fragment {
                    line: row,
                    piece: fragment.piece + pieces.len(),
                    start: fragment.start + start,
                    ..fragment
                }));
            pieces.extend(row_pieces);
        }
        Self {
            text,
            pieces: Rc::new(pieces),
            laid: Rc::new(RefCell::new(laid)),
        }
    }

    /// All of the line, wrapped at `width`: for text that runs right to left, whose order is that of the whole line.
    pub fn whole(
        text: Rc<String>,
        pieces: Vec<Piece>,
        width: Option<Pixels>,
        window: &Window,
    ) -> Self {
        let mut laid = lay_out(&pieces, width, false, px(0.), Direction::Ltr, window);
        order_lines(&mut laid, &pieces, width, Direction::Ltr);
        Self {
            text,
            pieces: Rc::new(pieces),
            laid: Rc::new(RefCell::new(laid)),
        }
    }

    pub fn text(&self) -> Rc<String> {
        self.text.clone()
    }

    /// How many rows the line has, with those left out.
    pub fn count(&self) -> usize {
        self.laid.borrow().lines
    }

    /// The text of each row; nothing for one left out.
    #[cfg(all(test, feature = "capture"))]
    pub fn drawn_lines(&self) -> Vec<String> {
        self.laid.borrow().line_texts()
    }

    /// The byte of the line at `position`, measured from the first row.
    #[cfg(all(test, feature = "capture"))]
    pub fn index_at(&self, position: Point<Pixels>, line_height: Pixels) -> usize {
        self.laid.borrow().index_at(position, line_height)
    }
}

/// Draws `rows` in a box as high as all rows of their line.
pub fn rows(rows: &Rows, line_height: Pixels) -> Inline {
    Inline {
        pieces: rows.pieces.clone(),
        laid: rows.laid.clone(),
        text: Some(rows.text.clone()),
        ..inline(Vec::new(), line_height)
    }
}

/// The byte each row of `pieces` but the first starts at when they wrap at `width`.
pub fn row_starts(pieces: &[Piece], width: Pixels, window: &Window) -> Vec<usize> {
    let laid = lay_out(pieces, Some(width), false, px(0.), Direction::Ltr, window);
    laid.fragments
        .windows(2)
        .filter(|pair| pair[1].line > pair[0].line)
        .map(|pair| pair[1].start)
        .collect()
}

/// How wide `pieces` are on one line.
pub fn width_of(pieces: &[Piece], window: &Window) -> Pixels {
    lay_out(pieces, None, false, px(0.), Direction::Ltr, window).width
}

/// Where each item of a line starts: items come in reading order with their levels and widths and are drawn in
/// visual order from `start`, or against the right edge of a box `container` wide.
fn line_positions(
    levels: &[u8],
    widths: &[Pixels],
    start: Pixels,
    container: Option<Pixels>,
) -> Vec<Pixels> {
    let mut x = match container {
        Some(container) => container - widths.iter().fold(px(0.), |sum, width| sum + *width),
        None => start,
    };
    let mut positions = vec![px(0.); widths.len()];
    for at in bidi::visual_order(levels) {
        positions[at] = x;
        x += widths[at];
    }
    positions
}

/// Puts the fragments of each line in visual order, applies UAX #9 Rule L1 for trailing whitespace, reverses
/// seam joins on right-to-left boxed pieces, and aligns right-to-left paragraphs to the right edge when `AutoStart`.
fn order_lines(laid: &mut Laid, pieces: &[Piece], limit: Option<Pixels>, direction: Direction) {
    let Some(bidi) = laid.bidi.clone() else {
        return;
    };
    let container = limit.unwrap_or(laid.width);
    let mut lines: Vec<Vec<usize>> = vec![Vec::new(); laid.lines];
    for (at, fragment) in laid.fragments.iter().enumerate() {
        if let Some(line) = lines.get_mut(fragment.line) {
            line.push(at);
        }
    }
    for members in lines.iter().filter(|members| !members.is_empty()) {
        let first = &laid.fragments[members[0]];
        let para_level = bidi.paragraph_level_at(first.start);
        let right = direction == Direction::AutoStart && para_level % 2 == 1;
        let mut levels: Vec<u8> = members
            .iter()
            .map(|at| bidi.level_at(laid.fragments[*at].start))
            .collect();
        for (slot, &at) in levels.iter_mut().zip(members.iter()).rev() {
            let frag = &laid.fragments[at];
            let piece = &pieces[frag.piece];
            if piece.boxed.is_some()
                || piece.image.is_some()
                || frag.shaped.text.is_empty()
                || !frag.shaped.text.chars().all(|c| matches!(c, ' ' | '\t'))
            {
                break;
            }
            *slot = para_level;
        }
        let widths: Vec<Pixels> = members.iter().map(|at| laid.fragments[*at].width).collect();
        let positions = line_positions(&levels, &widths, first.x, right.then_some(container));
        laid.right_aligned |= right;
        for ((&at, &level), x) in members.iter().zip(&levels).zip(positions) {
            let frag = &mut laid.fragments[at];
            frag.x = x;
            if level % 2 == 1
                && let Some(style) = &pieces[frag.piece].boxed
                && (style.join_left || style.join_right)
            {
                let (old_left, _) = style.paddings_ordered(frag.join_reversed);
                let (new_left, _) = style.paddings_ordered(true);
                frag.join_reversed = true;
                frag.text_offset = frag.text_offset - old_left + new_left;
            }
        }
    }
}

/// The longest prefix that fits with an ellipsis after it.
fn shorten_text(
    piece: &Piece,
    source: &str,
    whole: &ShapedLine,
    width: Pixels,
    window: &Window,
) -> ShapedLine {
    let ellipsis = shape(piece, "\u{2026}", window).width;
    let room = (width - ellipsis).max(px(0.));
    let rtl = shaped_rtl(whole);
    let cut = caret_positions(whole)
        .into_iter()
        .take_while(|(_, x)| (if rtl { whole.width - *x } else { *x }) <= room)
        .last()
        .map_or(0, |(at, _)| at)
        .min(source.len());
    let cut = floor_char_boundary(source, cut);
    let text = format!("{}\u{2026}", source[..cut].trim_end());
    shape(piece, &text, window)
}

/// Called with the index of the piece a click landed on.
type PieceClick = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Called with the index of the piece a click landed on and where that piece is drawn, in window coordinates.
/// A right press on a piece, with where the pointer is.
type PieceContext = Rc<dyn Fn(usize, Point<Pixels>, &mut Window, &mut App)>;

type PieceClickAt = Rc<dyn Fn(usize, Bounds<Pixels>, &mut Window, &mut App)>;

/// Called when the pointer moves onto another piece (with where it is drawn) or leaves them all.
type PieceHover = Rc<dyn Fn(Option<(usize, Bounds<Pixels>)>, &mut Window, &mut App)>;

/// What `PieceHover` was last told: the piece and the fragment of it, or that the pointer is on none.
type Reported = Option<(usize, usize)>;

/// `-webkit-line-clamp` over a column of blocks (the `.truncate_414Hsw` box of an event description): the blocks
/// share one budget of lines in order, a block past it takes no room, and the last line kept ends in an ellipsis when
/// more text follows it, even an empty line.
pub struct ClampGroup {
    lines: usize,
    /// Each block's pieces and how far in from the group's left edge it starts (a list item's indent).
    blocks: RefCell<Vec<(Rc<Vec<Piece>>, Pixels)>>,
}

impl ClampGroup {
    pub fn new(lines: usize) -> Rc<Self> {
        Rc::new(Self {
            lines,
            blocks: RefCell::default(),
        })
    }
}

/// A block of a [`ClampGroup`]: the lines of the blocks before it, laid out at their own widths, come out of the
/// budget first. A block past the budget is left empty.
fn clamp_in_group(
    laid: &mut Laid,
    (group, index, inset): &(Rc<ClampGroup>, usize, Pixels),
    pieces: &[Piece],
    wrap_at: Option<Pixels>,
    direction: Direction,
    window: &Window,
) {
    let blocks = group.blocks.borrow();
    let mut before = 0;
    for (other, other_inset) in blocks.iter().take(*index) {
        if before >= group.lines {
            break;
        }
        let width = wrap_at.map(|width| (width + *inset - *other_inset).max(px(1.)));
        before += lay_out(other, width, false, px(0.), direction, window).lines;
    }
    let left = group.lines.saturating_sub(before);
    if left == 0 {
        laid.fragments.clear();
        laid.lines = 0;
        laid.width = px(0.);
        laid.cut = true;
        return;
    }
    let more = index + 1 < blocks.len();
    clamp_lines(
        laid,
        left,
        pieces,
        wrap_at,
        (more, pieces.len().checked_sub(1)),
        window,
    );
}

pub struct Inline {
    pieces: Rc<Vec<Piece>>,
    /// The text the pieces are only a part of ([`Rows`]).
    text: Option<Rc<String>>,
    line_height: Pixels,
    laid: Rc<RefCell<Laid>>,
    selectable: Option<Selectable>,
    fill_width: bool,
    truncate: bool,
    /// `white-space: pre`: one line however wide, overflowing the box.
    nowrap: bool,
    /// `-webkit-line-clamp`, and where to say whether lines were left out.
    clamp: Option<(usize, Rc<std::cell::Cell<bool>>)>,
    /// The [`ClampGroup`] this block is in, its place there and its inset.
    group: Option<(Rc<ClampGroup>, usize, Pixels)>,
    on_piece_click: Option<PieceClick>,
    on_piece_click_at: Option<PieceClickAt>,
    on_piece_hover: Option<PieceHover>,
    on_piece_context: Option<PieceContext>,
    /// The pieces that are links, and what a middle click on one of them does (`onAuxClick` of MaskedLink).
    on_link_aux_click: Option<(Rc<Vec<bool>>, PieceClick)>,
    /// How far in the first line starts, measured when laid out.
    first_line_indent: Option<FirstLineIndent>,
    direction: Direction,
}

/// The first line's indent, measured with the window's text system when the text is laid out.
pub type FirstLineIndent = Rc<dyn Fn(&Window) -> Pixels>;

#[derive(Clone)]
struct Selectable {
    key: (u64, u32),
    selection: SharedSelection,
    highlight: Hsla,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PressTarget {
    Selectable((u64, u32)),
    Position(i32, i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PressState {
    target: PressTarget,
    piece: usize,
}

thread_local! {
    static ACTIVE_PRESS: std::cell::Cell<Option<PressState>> = const { std::cell::Cell::new(None) };
    /// The link a middle press went down on: the element's press target and the piece.
    static AUX_PRESS: std::cell::Cell<Option<PressState>> = const { std::cell::Cell::new(None) };
    /// Where the link under the pointer is drawn, in window coordinates, as the last pointer move found it.
    static LINK_UNDER_POINTER: std::cell::Cell<Option<Bounds<Pixels>>> = const { std::cell::Cell::new(None) };
}

thread_local! {
    /// Whether the press going on clicked a link, a mention, a spoiler or a picture in a text.
    static PIECE_CLICKED: Cell<bool> = const { Cell::new(false) };
}

/// A press starts on something that is clickable itself and holds text.
pub fn forget_piece_click() {
    PIECE_CLICKED.set(false);
}

/// Whether the press that ends now belonged to something in a text, and so not to what holds the text. The text gets
/// a release before what holds it.
pub fn piece_took_click() -> bool {
    PIECE_CLICKED.get()
}

/// The content moved under the pointer (a wheel scroll, other rows): the link found by the last move is no longer
/// known to be there.
pub fn forget_link_under_pointer() {
    LINK_UNDER_POINTER.set(None);
}

/// Whether a middle press at `position` lands on a link. Blink starts no middle-click autoscroll on a live link
/// (`MouseEventManager`: `!hit.IsLiveLink()`): the press is the link's, whose `auxclick` opens it.
pub fn middle_press_on_link(position: Point<Pixels>) -> bool {
    LINK_UNDER_POINTER
        .get()
        .is_some_and(|bounds| bounds.contains(&position))
}

/// Autoscroll took the middle press that is down on a link: its release opens nothing.
pub fn forget_middle_press() {
    AUX_PRESS.set(None);
}

fn press_target(selectable: Option<&Selectable>, bounds: Bounds<Pixels>) -> PressTarget {
    match selectable {
        Some(selectable) => PressTarget::Selectable(selectable.key),
        None => PressTarget::Position(
            f32::from(bounds.origin.x).round() as i32,
            f32::from(bounds.origin.y).round() as i32,
        ),
    }
}

fn press_matches_release(
    pressed: Option<PressState>,
    current_target: PressTarget,
    release_piece: usize,
    has_selection: bool,
) -> bool {
    !has_selection
        && pressed
            .is_some_and(|press| press.target == current_target && press.piece == release_piece)
}

/// Whether a selection keeps a release from being a click. A press and release on one picture still click it, as the
/// browser's `click` on one `<img>` does, even when the pointer crossed the picture's middle and so selected it.
fn selection_blocks_click(
    range: Option<(Position, Position)>,
    picture: Option<(usize, usize)>,
) -> bool {
    range.is_some_and(|(from, to)| {
        !(from.key == to.key
            && picture.is_some_and(|(start, end)| start <= from.offset && to.offset <= end))
    })
}

pub fn inline(pieces: Vec<Piece>, line_height: Pixels) -> Inline {
    Inline {
        pieces: Rc::new(pieces),
        text: None,
        line_height,
        laid: Rc::default(),
        selectable: None,
        fill_width: false,
        truncate: false,
        nowrap: false,
        clamp: None,
        group: None,
        on_piece_click: None,
        on_piece_click_at: None,
        on_piece_hover: None,
        on_piece_context: None,
        on_link_aux_click: None,
        first_line_indent: None,
        direction: Direction::Ltr,
    }
}

impl Inline {
    /// The direction paragraphs start in and the side their lines sit on.
    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Starts the first line `indent` in (`text-indent`); the lines after it start at the left edge.
    pub fn first_line_indent(mut self, indent: FirstLineIndent) -> Self {
        self.first_line_indent = Some(indent);
        self
    }

    /// Reports clicks on pieces, for spoilers that open where they are clicked.
    pub fn on_piece_click(
        mut self,
        handler: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_piece_click = Some(Rc::new(handler));
        self
    }

    /// Adds a click handler beside the one already set (a plugin's piece next to the app's own).
    pub fn also_on_piece_click(
        mut self,
        handler: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        let previous = self.on_piece_click.take();
        self.on_piece_click = Some(Rc::new(move |piece, window, cx| {
            if let Some(previous) = &previous {
                previous(piece, window, cx);
            }
            handler(piece, window, cx);
        }));
        self
    }

    /// As `on_piece_click`, with the bounds of the piece that was clicked (for popouts that open beside it).
    pub fn on_piece_click_at(
        mut self,
        handler: impl Fn(usize, Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_piece_click_at = Some(Rc::new(handler));
        self
    }

    /// Reports the piece under the pointer when it changes, with its bounds (for tooltips on pieces), and again on
    /// the first move after a repaint.
    pub fn on_piece_hover(
        mut self,
        handler: impl Fn(Option<(usize, Bounds<Pixels>)>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_piece_hover = Some(Rc::new(handler));
        self
    }

    /// Reports a right press on a piece with the pointer position (for the menu of a link). It does not stop the
    /// event, so the surrounding message menu still opens, and can read what this recorded.
    pub fn on_piece_context(
        mut self,
        handler: impl Fn(usize, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_piece_context = Some(Rc::new(handler));
        self
    }

    /// At most `lines` lines, the last one ending in an ellipsis when more text follows (`-webkit-line-clamp`).
    /// `cut` is set after each layout to whether lines were left out.
    pub fn line_clamp(mut self, lines: usize, cut: Rc<std::cell::Cell<bool>>) -> Self {
        self.clamp = Some((lines, cut));
        self
    }

    /// Makes this the next block of `group`, starting `inset` in from the group's left edge. `blank` is the style an
    /// ellipsis on an empty last line takes; it is kept as a last piece without text.
    pub fn clamp_group(mut self, group: &Rc<ClampGroup>, inset: Pixels, mut blank: Piece) -> Self {
        blank.text.clear();
        Rc::make_mut(&mut self.pieces).push(blank);
        let mut blocks = group.blocks.borrow_mut();
        self.group = Some((group.clone(), blocks.len(), inset));
        blocks.push((self.pieces.clone(), inset));
        drop(blocks);
        self
    }

    /// Reports a middle click (press and release on the same piece) on one of the pieces `links` marks: MaskedLink's
    /// `onAuxClick: e => { 1 === e.button && x(e) }` (module 9578), the same handler as a left click.
    pub fn on_link_aux_click(
        mut self,
        links: Vec<bool>,
        handler: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_link_aux_click = Some((Rc::new(links), Rc::new(handler)));
        self
    }

    /// One line, cut with an ellipsis.
    pub fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    /// Never wraps: the text runs past the right edge (`white-space: pre`).
    pub fn nowrap(mut self) -> Self {
        self.nowrap = true;
        self
    }

    pub fn selectable(
        mut self,
        key: (u64, u32),
        selection: SharedSelection,
        highlight: Hsla,
    ) -> Self {
        self.selectable = Some(Selectable {
            key: surface_key(key),
            selection,
            highlight,
        });
        self.fill_width = true;
        self
    }

    /// Shrinks the laid-out width to the measured text instead of filling the available width.
    pub fn shrink_width(mut self) -> Self {
        self.fill_width = false;
        self
    }

    /// The length of the whole text in bytes.
    fn length(&self) -> usize {
        self.text.as_ref().map_or_else(
            || self.pieces.iter().map(|piece| piece.text.len()).sum(),
            |text| text.len(),
        )
    }

    /// The selected bytes of this text.
    fn selected_bytes(&self) -> Option<(usize, usize)> {
        let selectable = self.selectable.as_ref()?;
        let length = self.length();
        selectable
            .selection
            .borrow()
            .range_in(selectable.key, length)
    }

    fn paint_selection(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let Some(selectable) = &self.selectable else {
            return;
        };
        let laid = self.laid.borrow();
        let length = self.length();
        let selection = selectable.selection.borrow();
        let Some((from, to)) = selection.range_in(selectable.key, length) else {
            return;
        };
        for fragment in &laid.fragments {
            let end = fragment.end();
            if to <= fragment.start || from >= end {
                continue;
            }
            // A picture is selected whole, over its width; its tint goes over it once it is drawn, in `paint`.
            if fragment.atom > 0 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            bounds.origin.x + fragment.x,
                            bounds.origin.y + self.line_height * fragment.line as f32,
                        ),
                        size(fragment.width, self.line_height),
                    ),
                    selectable.highlight,
                ));
                continue;
            }
            let padding = fragment.text_offset;
            let from_x = caret_x(&fragment.shaped, from.max(fragment.start) - fragment.start);
            let to_x = caret_x(&fragment.shaped, to.min(end) - fragment.start);
            let (left, right) = (from_x.min(to_x), from_x.max(to_x));
            let origin = point(
                bounds.origin.x + fragment.x + padding + left,
                bounds.origin.y + self.line_height * fragment.line as f32,
            );
            window.paint_quad(fill(
                Bounds::new(origin, size(right - left, self.line_height)),
                selectable.highlight,
            ));
        }
    }

    /// Whether the text answers the mouse at all: only then it gets a hitbox.
    fn listens(&self) -> bool {
        self.selectable.is_some()
            || self.on_piece_click.is_some()
            || self.on_piece_click_at.is_some()
            || self.on_piece_hover.is_some()
            || self.on_piece_context.is_some()
            || self
                .pieces
                .iter()
                .any(|piece| piece.hover.is_some() || piece.hover_underline)
    }

    /// The listeners ask the hitbox, not the bounds: a layer above the text (User Settings, a dialog, a menu) takes
    /// the mouse, and a link under it must not open or light up.
    fn listen(&self, bounds: Bounds<Pixels>, hitbox: &Hitbox, window: &mut Window) {
        if self
            .pieces
            .iter()
            .any(|piece| piece.hover.is_some() || piece.hover_underline)
        {
            let laid = self.laid.clone();
            let pieces = self.pieces.clone();
            let line_height = self.line_height;
            let hitbox = hitbox.clone();
            let target = press_target(self.selectable.as_ref(), bounds);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let over = hitbox
                    .is_hovered(window)
                    .then(|| {
                        laid.borrow()
                            .hover_piece_at(event.position - bounds.origin, line_height)
                    })
                    .flatten();
                let laid = laid.borrow();
                for fragment in &laid.fragments {
                    if pieces[fragment.piece].hover.is_none()
                        && !pieces[fragment.piece].hover_underline
                    {
                        continue;
                    }
                    let key = hover_key(&pieces[fragment.piece], fragment, target);
                    let inside = fragment_matches_hover(&pieces, fragment, over);
                    if sync_fragment_hover(key, inside) {
                        window.refresh();
                    }
                }
            });
        }
        if let Some(handler) = self.on_piece_hover.clone() {
            let laid = self.laid.clone();
            let line_height = self.line_height;
            // Painting starts over without knowing what the last report was, so the first move after it always
            // reports: a pointer that leaves right after a repaint is still seen leaving.
            let last: Cell<Option<Reported>> = Cell::default();
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let over = if hitbox.is_hovered(window) {
                    laid.borrow()
                        .fragment_at(event.position - bounds.origin, line_height)
                } else {
                    None
                };
                let now = over.map(|(piece, fragment, _)| (piece, fragment));
                if last.replace(Some(now)) == Some(now) {
                    return;
                }
                handler(
                    over.map(|(piece, _, rect)| {
                        (piece, Bounds::new(bounds.origin + rect.origin, rect.size))
                    }),
                    window,
                    cx,
                );
            });
        }
        if let Some(handler) = self.on_piece_context.clone() {
            let laid = self.laid.clone();
            let line_height = self.line_height;
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Right
                    && hitbox.is_hovered(window)
                    && let Some(piece) = laid
                        .borrow()
                        .piece_at(event.position - bounds.origin, line_height)
                {
                    handler(piece, event.position, window, cx);
                }
            });
        }
        if let Some((links, handler)) = self.on_link_aux_click.clone() {
            let laid = self.laid.clone();
            let line_height = self.line_height;
            let target = press_target(self.selectable.as_ref(), bounds);
            let is_link = move |piece: usize| links.get(piece).copied().unwrap_or(false);
            let moved_laid = laid.clone();
            let moved_hitbox = hitbox.clone();
            let moved_link = is_link.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let over = moved_hitbox
                    .is_hovered(window)
                    .then(|| {
                        moved_laid
                            .borrow()
                            .fragment_at(event.position - bounds.origin, line_height)
                    })
                    .flatten()
                    .filter(|(piece, _, _)| moved_link(*piece))
                    .map(|(_, _, rect)| Bounds::new(bounds.origin + rect.origin, rect.size));
                match over {
                    Some(rect) => LINK_UNDER_POINTER.set(Some(rect)),
                    None => {
                        if LINK_UNDER_POINTER
                            .get()
                            .is_some_and(|rect| !rect.contains(&event.position))
                        {
                            LINK_UNDER_POINTER.set(None);
                        }
                    }
                }
            });
            let down_laid = laid.clone();
            let down_hitbox = hitbox.clone();
            let down_link = is_link.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Middle
                    && down_hitbox.is_hovered(window)
                {
                    let press = down_laid
                        .borrow()
                        .piece_at(event.position - bounds.origin, line_height)
                        .filter(|piece| down_link(*piece))
                        .map(|piece| PressState { target, piece });
                    if press.is_some() {
                        AUX_PRESS.set(press);
                    }
                }
            });
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Middle {
                    return;
                }
                let Some(pressed) = AUX_PRESS.get().filter(|press| press.target == target) else {
                    return;
                };
                AUX_PRESS.set(None);
                if !hitbox.is_hovered(window) {
                    return;
                }
                if let Some((piece, _, _)) = laid
                    .borrow()
                    .fragment_at(event.position - bounds.origin, line_height)
                    && piece == pressed.piece
                    && is_link(piece)
                {
                    handler(piece, window, cx);
                }
            });
        }
        if self.on_piece_click_at.is_some() || self.on_piece_click.is_some() {
            let click_at = self.on_piece_click_at.clone();
            let click = self.on_piece_click.clone();
            let laid = self.laid.clone();
            let line_height = self.line_height;
            let hitbox = hitbox.clone();
            let down_laid = laid.clone();
            let down_hitbox = hitbox.clone();
            let target = press_target(self.selectable.as_ref(), bounds);
            let selection = self.selectable.as_ref().map(|s| s.selection.clone());
            let pieces = self.pieces.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && down_hitbox.is_hovered(window)
                {
                    let press = down_laid
                        .borrow()
                        .piece_at(event.position - bounds.origin, line_height)
                        .map(|piece| PressState { target, piece });
                    ACTIVE_PRESS.set(press);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if !hitbox.is_hovered(window) {
                    if ACTIVE_PRESS
                        .get()
                        .is_some_and(|press| press.target == target)
                    {
                        ACTIVE_PRESS.set(None);
                    }
                    return;
                }
                let pressed = ACTIVE_PRESS.take();
                let picture = laid
                    .borrow()
                    .atom_at(event.position - bounds.origin, line_height);
                let has_selection = selection
                    .as_ref()
                    .is_some_and(|sel| selection_blocks_click(sel.borrow().range(), picture));
                if let Some((piece, _, rect)) = laid
                    .borrow()
                    .fragment_at(event.position - bounds.origin, line_height)
                    && press_matches_release(pressed, target, piece, has_selection)
                {
                    if pieces.get(piece).is_some_and(Piece::is_interactive) {
                        PIECE_CLICKED.set(true);
                    }
                    if let Some(handler) = &click_at {
                        handler(
                            piece,
                            Bounds::new(bounds.origin + rect.origin, rect.size),
                            window,
                            cx,
                        );
                    }
                    if let Some(handler) = &click {
                        handler(piece, window, cx);
                    }
                }
            });
        }
        let Some(selectable) = self.selectable.clone() else {
            // Text that cannot be selected (a bio, a description) still shows the hand over its links.
            if self.on_piece_click.is_some() || self.on_piece_click_at.is_some() {
                let laid = self.laid.clone();
                let pieces = self.pieces.clone();
                let line_height = self.line_height;
                let on_link = move |position: Point<Pixels>| {
                    laid.borrow()
                        .piece_at(position - bounds.origin, line_height)
                        .and_then(|piece| pieces.get(piece))
                        .is_some_and(|piece| piece.hover.is_some() || piece.hover_underline)
                };
                let initial = hitbox.is_hovered(window) && on_link(window.mouse_position());
                if initial {
                    window.set_cursor_style(CursorStyle::PointingHand, hitbox);
                }
                let last = Cell::new(initial);
                let cursor_hitbox = hitbox.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let over = cursor_hitbox.is_hovered(window) && on_link(event.position);
                    if last.replace(over) != over {
                        window.refresh();
                    }
                });
            }
            return;
        };
        let line_height = self.line_height;
        let laid = self.laid.clone();
        let down = selectable.clone();
        let down_laid = laid.clone();
        let hitbox_down = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && hitbox_down.is_hovered(window)
            {
                let point = event.position - bounds.origin;
                let layout = down_laid.borrow();
                let offset = if event.click_count >= 2 {
                    let Some(offset) = layout.word_hit(point, line_height) else {
                        return;
                    };
                    offset
                } else {
                    // A drag or Shift-click can still extend all the way to a line end.
                    layout.index_at(point, line_height)
                };
                let at = Position {
                    key: down.key,
                    offset,
                };
                let mut selection = down.selection.borrow_mut();
                if event.click_count >= 3 {
                    selection.begin_block(at);
                } else if event.click_count == 2 {
                    selection.begin_word(at);
                } else if event.modifiers.shift {
                    selection.extend_click(at);
                } else {
                    selection.begin(at);
                }
                window.refresh();
            }
        });
        let pieces = self.pieces.clone();
        let cursor_at = move |position: Point<Pixels>| {
            laid.borrow()
                .selection_cursor(position - bounds.origin, line_height, &pieces)
        };
        let initial = hitbox
            .is_hovered(window)
            .then(|| cursor_at(window.mouse_position()))
            .flatten();
        if let Some(cursor) = initial {
            window.set_cursor_style(cursor, hitbox);
        }
        let last = Cell::new(initial);
        let cursor_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let cursor = cursor_hitbox
                .is_hovered(window)
                .then(|| cursor_at(event.position))
                .flatten();
            if last.replace(cursor) != cursor {
                window.refresh();
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Bubble {
                selectable.selection.borrow_mut().end();
            }
        });
    }
}

impl IntoElement for Inline {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Inline {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let pieces = self.pieces.clone();
        let laid = self.laid.clone();
        let line_height = self.line_height;
        let fill_width = self.fill_width;
        let truncate = self.truncate;
        let nowrap = self.nowrap;
        let clamp = self.clamp.clone();
        let group = self.group.clone();
        let indent = self.first_line_indent.clone();
        let direction = self.direction;
        let known_lines = RefCell::new(KnownLines::default());
        let id =
            window.request_measured_layout(Style::default(), move |known, available, window, _| {
                let limit = known.width.or(match available.width {
                    gpui::AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let wrap_at = if nowrap { None } else { limit };
                let indent = indent
                    .as_ref()
                    .map_or(px(0.), |indent| indent(window).max(px(0.)));
                let mut laid = laid.borrow_mut();
                // A block of a group is cut by what the blocks before it took, which its own room does not tell.
                let room = group.is_none().then_some((wrap_at, indent));
                known_lines.borrow_mut().lay(&mut laid, room, || {
                    let mut result = lay_out(&pieces, wrap_at, truncate, indent, direction, window);
                    if let Some(group) = &group {
                        clamp_in_group(&mut result, group, &pieces, wrap_at, direction, window);
                    } else if let Some((lines, _)) = &clamp {
                        clamp_lines(&mut result, *lines, &pieces, wrap_at, (false, None), window);
                    }
                    order_lines(&mut result, &pieces, wrap_at, direction);
                    result
                });
                let result = &*laid;
                if let Some((_, cut)) = clamp.as_ref().filter(|_| group.is_none()) {
                    cut.set(result.cut);
                }
                let width = if fill_width || result.right_aligned {
                    limit.map_or(result.width, |w| result.width.max(w))
                } else {
                    result.width
                };
                size(width, line_height * result.lines as f32)
            });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Option<Hitbox> {
        self.listens()
            .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(selectable) = &self.selectable {
            let text = self.text.clone().unwrap_or_else(|| {
                Rc::new(
                    self.pieces
                        .iter()
                        .map(|piece| piece.text.as_str())
                        .collect::<String>(),
                )
            });
            selectable.selection.borrow_mut().register_block(
                selectable.key,
                bounds,
                self.line_height,
                Some(self.laid.clone()),
                text,
            );
        }
        if let Some(hitbox) = hitbox.as_ref() {
            self.listen(bounds, hitbox, window);
        }
        {
            let laid = self.laid.borrow();
            for fragment in &laid.fragments {
                if let Some(highlight) = self.pieces[fragment.piece].highlight {
                    let top = bounds.origin.y + self.line_height * fragment.line as f32;
                    let left = bounds.origin.x + fragment.x;
                    window.paint_quad(fill(
                        Bounds::new(point(left, top), size(fragment.width, self.line_height)),
                        highlight,
                    ));
                }
            }
        }
        self.paint_selection(bounds, window);
        let target = press_target(self.selectable.as_ref(), bounds);
        let laid = self.laid.borrow();
        if self
            .pieces
            .iter()
            .any(|piece| piece.hover.is_some() || piece.hover_underline)
        {
            let over = hitbox
                .as_ref()
                .filter(|hitbox| hitbox.is_hovered(window))
                .and_then(|_| {
                    laid.hover_piece_at(window.mouse_position() - bounds.origin, self.line_height)
                });
            for fragment in &laid.fragments {
                let piece = &self.pieces[fragment.piece];
                if piece.hover.is_none() && !piece.hover_underline {
                    continue;
                }
                let key = hover_key(piece, fragment, target);
                let inside = fragment_matches_hover(&self.pieces, fragment, over);
                sync_fragment_hover(key, inside);
                if inside {
                    crate::ui::motion::hover_built_in(key, window.current_view());
                }
            }
        }
        let selected = self.selected_bytes();
        // Plain text of different sizes shares a baseline, set by the line's largest text, as inline boxes do.
        let mut main: Vec<(Pixels, Pixels, Pixels)> = Vec::new();
        for fragment in &laid.fragments {
            let piece = &self.pieces[fragment.piece];
            if piece.boxed.is_some() || piece.image.is_some() {
                continue;
            }
            if main.len() <= fragment.line {
                main.resize(fragment.line + 1, (px(0.), px(0.), px(0.)));
            }
            if piece.size > main[fragment.line].0 {
                main[fragment.line] = (
                    piece.size,
                    fragment.shaped.ascent.round(),
                    fragment.shaped.descent.round(),
                );
            }
        }
        for fragment in &laid.fragments {
            let piece = &self.pieces[fragment.piece];
            let top = bounds.origin.y + self.line_height * fragment.line as f32;
            let left = bounds.origin.x + fragment.x;
            if let Some((image, size)) = &piece.image {
                if let Some(data) = image.clone().use_render_image(window, cx) {
                    gpui::note_painted_image(window, image, &data);
                    // Chromium snaps replaced images to whole pixels.
                    let area =
                        Bounds::new(point(left.round(), top.round()), gpui::size(*size, *size));
                    let area = contained(area, data.size(0));
                    let frame = crate::ui::frame_clock::frame_index(&data, window, cx);
                    let _ = window.paint_image(area, area, Corners::default(), data, frame, false);
                }
                // `ReplacedPainter::Paint`: a selected picture is tinted over its width and the line's height.
                if let Some((selectable, (from, to))) = self.selectable.as_ref().zip(selected)
                    && fragment.atom > 0
                    && from < fragment.end()
                    && to > fragment.start
                {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(left.round(), top.round()),
                            gpui::size(fragment.width, self.line_height),
                        ),
                        selectable.highlight.opacity(PICTURE_TINT_OPACITY),
                    ));
                }
                continue;
            }
            let mut recolored: Option<Hsla> = None;
            let (text_origin, text_height): (Point<Pixels>, Pixels) = match &piece.boxed {
                Some(style) => {
                    // The box goes under its icon: `.interactive:hover` paints an opaque `--brand-500`.
                    let (background, text) = match piece.hover {
                        Some((hover_background, hover_text)) => {
                            let key = hover_key(piece, fragment, target);
                            let target = crate::ui::motion::hovered(key);
                            let ease =
                                crate::ui::motion::css(50., crate::ui::motion::Ease::EaseOut);
                            let shade = |base: Hsla, over: Hsla, tag: u64| {
                                let shown = crate::ui::motion::color(
                                    key ^ tag,
                                    gpui::Rgba::from(if target { over } else { base }),
                                    ease,
                                );
                                Hsla::from(shown)
                            };
                            (
                                shade(style.background, hover_background, 0x11),
                                shade(piece.color, hover_text, 0x12),
                            )
                        }
                        None => (style.background, piece.color),
                    };
                    if text != piece.color {
                        recolored = Some(text);
                    }
                    window.paint_quad(quad(
                        Bounds::new(
                            point(left, top + style.top),
                            size(fragment.width, style.height),
                        ),
                        style.corners_ordered(fragment.join_reversed),
                        Background::from(background),
                        Edges::all(px(1.)),
                        style.border,
                        BorderStyle::Solid,
                    ));
                    if let Some((path, icon_size, _)) = &style.icon {
                        let at = point(
                            left + style.paddings_ordered(fragment.join_reversed).0 + style.icon_inset,
                            top + style.top + (style.height - *icon_size) / 2.,
                        );
                        let area = Bounds::new(at, size(*icon_size, *icon_size));
                        match &style.icon_art {
                            Some(IconArt::Image(image, radius)) => {
                                if let Some(data) = image.clone().use_render_image(window, cx) {
                                    gpui::note_painted_image(window, image, &data);
                                    let _ = window.paint_image(
                                        area,
                                        area,
                                        Corners::all(*radius),
                                        data,
                                        0,
                                        false,
                                    );
                                }
                            }
                            Some(IconArt::Text {
                                text,
                                size: text_size,
                                color: text_color,
                                background,
                                radius,
                            }) => {
                                window.paint_quad(quad(
                                    area,
                                    Corners::all(*radius),
                                    Background::from(*background),
                                    Edges::all(px(0.)),
                                    Hsla::transparent_black(),
                                    BorderStyle::Solid,
                                ));
                                let mut run_piece = piece.clone();
                                run_piece.size = *text_size;
                                run_piece.color = *text_color;
                                run_piece.underline = false;
                                run_piece.strike = false;
                                let line = window.text_system().shape_line(
                                    text.clone(),
                                    *text_size,
                                    &[run_for(&run_piece, text.len())],
                                    None,
                                );
                                let origin = point(
                                    at.x + (*icon_size - line.width) / 2.,
                                    at.y + (*icon_size - *text_size) / 2. - px(1.),
                                );
                                let _ = line.paint(
                                    origin,
                                    *text_size + px(2.),
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                            None => {
                                let _ = window.paint_svg(
                                    area,
                                    path.clone(),
                                    None,
                                    TransformationMatrix::unit(),
                                    // `color: currentColor` (module 232042): the icon takes the text's colour.
                                    text,
                                    cx,
                                );
                            }
                        }
                    }
                    if let Some((image, image_size)) = &style.picture
                        && let Some(data) = image.clone().use_render_image(window, cx)
                    {
                        gpui::note_painted_image(window, image, &data);
                        let at = point(
                            (left + style.padding_x).round(),
                            (top + style.top + (style.height - *image_size) / 2.).round(),
                        );
                        let area = Bounds::new(at, gpui::size(*image_size, *image_size));
                        let frame = crate::ui::frame_clock::frame_index(&data, window, cx);
                        let _ =
                            window.paint_image(area, area, Corners::default(), data, frame, false);
                    }
                    (
                        point(left + fragment.text_offset, top + style.text_top),
                        style.text_line_height,
                    )
                }
                None => match main.get(fragment.line) {
                    Some(&(largest, ascent, descent)) if piece.size < largest => {
                        let baseline =
                            top + ((self.line_height - ascent - descent) / 2.).floor() + ascent;
                        let own_ascent = fragment.shaped.ascent.round();
                        let own_height = own_ascent + fragment.shaped.descent.round();
                        (point(left, baseline - own_ascent), own_height)
                    }
                    _ => (point(left, top), self.line_height),
                },
            };
            let right_to_left = fragment.shaped.runs.iter().all(|run| run.rtl);
            let shaped = if let Some(colors) = &piece.gradient {
                // The gradient slides while the pointer is on the mention (`gradientUsernameAnimation`).
                let sliding = piece.hover.is_some()
                    && crate::ui::motion::hovered(hover_key(piece, fragment, target))
                    && !crate::ui::motion::reduced();
                if sliding && (window.is_window_active() || cfg!(feature = "capture")) {
                    window.request_animation_frame();
                }
                let text = fragment.shaped.text.as_ref();
                let offset = if sliding {
                    crate::ui::role_gradient::offset_now()
                } else {
                    0.
                };
                // The emoji keep the font `shape` measured them in.
                let runs = crate::emoji_font::split_runs(
                    text,
                    crate::ui::role_gradient::runs_for(
                        text,
                        &fragment.shaped,
                        &run_for(piece, 0),
                        colors,
                        offset,
                    ),
                );
                Some(shape_runs(piece.size, text, runs, right_to_left, window))
            } else {
                recolored.map(|text| {
                    let mut shown = piece.clone();
                    shown.color = text;
                    shape_directed(
                        &shown,
                        fragment.shaped.text.as_ref(),
                        right_to_left,
                        window,
                    )
                })
            };
            let wiggle_offset = if let Some((code, amp, glyph_idx)) = piece.wiggle
                && !crate::ui::motion::reduced()
                && let Some(style) = crate::plugins::wiggly_text::WiggleStyle::from_code(code)
            {
                if window.is_window_active() || cfg!(feature = "capture") {
                    window.request_animation_frame();
                }
                let time_secs = (crate::ui::motion::now() / 1000.0) as f32;
                let (dx, dy) =
                    crate::plugins::wiggly_text::glyph_offset(style, amp, time_secs, glyph_idx);
                point(px(dx), px(dy))
            } else {
                point(px(0.), px(0.))
            };
            let _ = shaped.as_ref().unwrap_or(&fragment.shaped).paint(
                text_origin + wiggle_offset,
                text_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            paint_decorations(piece, fragment, target, text_origin, text_height, window);
        }
    }
}

/// A ligature is one glyph over several characters. gpui reports a character inside one at the glyph's end, so it shares
/// its x with the next caret. Like Chromium, this divides the glyph evenly between its characters.
fn spread_ligatures(carets: &mut [(usize, Pixels)]) {
    let mut index = 1;
    while index + 1 < carets.len() {
        if carets[index].1 != carets[index + 1].1 {
            index += 1;
            continue;
        }
        let mut last = index + 1;
        while last + 1 < carets.len() && carets[last + 1].1 == carets[index].1 {
            last += 1;
        }
        let (from, to) = (carets[index - 1].1, carets[last].1);
        let steps = (last - index + 1) as f32;
        for (step, caret) in carets[index..last].iter_mut().enumerate() {
            caret.1 = from + (to - from) * ((step + 1) as f32 / steps);
        }
        index = last + 1;
    }
}

/// Whether the line was shaped right to left: its run carries `rtl`, its glyphs walk backwards through the text, or
/// a single-cluster line starts with a strong right-to-left character.
fn shaped_rtl(line: &ShapedLine) -> bool {
    if line.runs.iter().any(|run| run.rtl) {
        return true;
    }
    let mut indices = line
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.index));
    match (indices.next(), indices.last()) {
        (Some(first), Some(last)) if first != last => first > last,
        _ => bidi::starts_rtl(line.text.as_ref()),
    }
}

/// Visible width of a fragment keeping `kept` leading bytes (hanging any trailing collapsible spaces after `kept`).
fn visible_width(shaped: &ShapedLine, kept: usize) -> Pixels {
    if kept >= shaped.text.len() {
        shaped.width
    } else if shaped_rtl(shaped) {
        shaped.width - caret_x(shaped, kept)
    } else {
        shaped.x_for_index(kept)
    }
}

/// The x of every caret position of text shaped right to left. `glyphs` holds each glyph's text index and x in the
/// order they are drawn, `width` is the line's, and `text` its text. A caret before a letter is on that letter's right
/// edge, and the one after the last letter is on the left edge.
fn rtl_caret_positions(
    text: &str,
    glyphs: &[(usize, Pixels)],
    width: Pixels,
) -> Vec<(usize, Pixels)> {
    // (text index, left edge, right edge) of each cluster.
    let mut clusters: Vec<(usize, Pixels, Pixels)> = Vec::new();
    for (index, x) in glyphs {
        match clusters.last_mut() {
            Some(cluster) if cluster.0 == *index => {}
            Some(cluster) => {
                cluster.2 = *x;
                clusters.push((*index, *x, width));
            }
            None => clusters.push((*index, *x, width)),
        }
    }
    let end = clusters
        .iter()
        .map(|(_, left, _)| *left)
        .fold(width, Pixels::min);
    let mut next = end;
    let mut carets = vec![(text.len(), end)];
    for (at, _) in text.char_indices().rev() {
        // A character inside a ligature has no glyph of its own: it shares its caret with the one after it.
        let x = clusters
            .iter()
            .find(|cluster| cluster.0 == at)
            .map_or(next, |cluster| cluster.2);
        carets.push((at, x));
        next = x;
    }
    carets.reverse();
    spread_ligatures(&mut carets);
    carets
}

/// The x of every caret position.
fn caret_positions(line: &ShapedLine) -> Vec<(usize, Pixels)> {
    let text = line.text.as_ref();
    if shaped_rtl(line) {
        let glyphs: Vec<(usize, Pixels)> = line
            .runs
            .iter()
            .flat_map(|run| {
                run.glyphs
                    .iter()
                    .map(|glyph| (glyph.index, glyph.position.x))
            })
            .collect();
        return rtl_caret_positions(text, &glyphs, line.width);
    }
    let mut carets: Vec<(usize, Pixels)> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .map(|at| (at, line.x_for_index(at)))
        .collect();
    spread_ligatures(&mut carets);
    carets
}

fn caret_x(line: &ShapedLine, index: usize) -> Pixels {
    caret_positions(line)
        .iter()
        .find(|(at, _)| *at >= index)
        .map_or(line.width, |(_, x)| *x)
}

/// The caret position nearest to `x`, as a browser picks it: the closer of a character's two edges.
fn nearest_caret(line: &ShapedLine, x: Pixels) -> usize {
    caret_positions(line)
        .into_iter()
        .min_by(|a, b| {
            let (left, right) = ((a.1 - x).abs(), (b.1 - x).abs());
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(0, |(at, _)| at)
}

impl Laid {
    /// The text of each line, pictures left out.
    #[cfg(all(test, feature = "capture"))]
    fn line_texts(&self) -> Vec<String> {
        let mut lines = vec![String::new(); self.lines];
        for fragment in &self.fragments {
            if let Some(line) = lines.get_mut(fragment.line) {
                line.push_str(&fragment.shaped.text);
            }
        }
        lines
    }

    /// The byte ranges of the pictures, each selected and copied whole.
    fn atoms(&self) -> Vec<(usize, usize)> {
        self.fragments
            .iter()
            .filter(|fragment| fragment.atom > 0)
            .map(|fragment| (fragment.start, fragment.end()))
            .collect()
    }

    /// Module 74096 renders ordinary selectable markup (stylesheets 738015 and 44141).
    /// The block fills the row. Only the fragments on the pointer's own line
    /// are text targets. Drag endpoints use the nearest caret instead.
    fn hit_fragment(&self, position: Point<Pixels>, line_height: Pixels) -> Option<&Fragment> {
        if position.y < px(0.) || line_height <= px(0.) {
            return None;
        }
        let line = (position.y / line_height).floor() as usize;
        self.fragments.iter().find(|fragment| {
            fragment.line == line
                && position.x >= fragment.x
                && position.x < fragment.x + fragment.width
        })
    }

    fn selection_cursor(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
        pieces: &[Piece],
    ) -> Option<CursorStyle> {
        let piece = pieces.get(self.piece_at(position, line_height)?)?;
        Some(if piece.is_interactive() {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        })
    }

    /// Use the character under the pointer. The nearest insertion caret on
    /// the right half of a word's last glyph can be in the following space.
    fn word_hit(&self, position: Point<Pixels>, line_height: Pixels) -> Option<usize> {
        let fragment = self.hit_fragment(position, line_height)?;
        if fragment.atom > 0 {
            return Some(fragment.start);
        }
        let x = position.x - fragment.x - fragment.text_offset;
        let offset = caret_positions(&fragment.shaped)
            .windows(2)
            .find_map(|pair| {
                let ((offset, a), (_, b)) = (pair[0], pair[1]);
                (a.min(b) <= x && x < a.max(b)).then_some(offset)
            })
            .unwrap_or(0);
        Some(fragment.start + offset)
    }

    /// The byte range of the picture under a point.
    fn atom_at(&self, position: Point<Pixels>, line_height: Pixels) -> Option<(usize, usize)> {
        self.hit_fragment(position, line_height)
            .filter(|fragment| fragment.atom > 0)
            .map(|fragment| (fragment.start, fragment.end()))
    }

    /// The piece drawn under a point, if any.
    pub fn piece_at(&self, position: Point<Pixels>, line_height: Pixels) -> Option<usize> {
        self.hit_fragment(position, line_height)
            .map(|fragment| fragment.piece)
    }

    /// The piece under a point, the fragment's start, and the fragment's rectangle relative to the element's origin.
    fn fragment_at(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Option<(usize, usize, Bounds<Pixels>)> {
        self.hit_fragment(position, line_height).map(|fragment| {
            (
                fragment.piece,
                fragment.start,
                Bounds::new(
                    point(fragment.x, line_height * fragment.line as f32),
                    size(fragment.width, line_height),
                ),
            )
        })
    }

    /// The start of the fragment under a point, when it is one with a hover look.
    fn hover_piece_at(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Option<(usize, usize)> {
        self.hit_fragment(position, line_height)
            .map(|fragment| (fragment.start, fragment.piece))
    }

    pub fn index_at(&self, position: Point<Pixels>, line_height: Pixels) -> usize {
        let line = (position.y / line_height).floor().max(0.) as usize;
        let (first, last) = self.drawn.unwrap_or((0, self.lines.saturating_sub(1)));
        let line = line.clamp(first, last);
        if self.bidi.is_some() {
            return self.index_at_reordered(position.x, line);
        }
        let on_line = self
            .fragments
            .iter()
            .filter(|fragment| fragment.line == line);
        let mut last = 0;
        for fragment in on_line {
            if position.x < fragment.x + fragment.width {
                if fragment.atom > 0 {
                    return fragment.atom_caret(position.x - fragment.x, false);
                }
                let inside = (position.x - fragment.x - fragment.text_offset).max(px(0.));
                return fragment.start + nearest_caret(&fragment.shaped, inside);
            }
            last = fragment.end();
        }
        last
    }
}

impl Laid {
    /// The byte offset nearest to `x` on a line whose fragments are reordered visually.
    fn index_at_reordered(&self, x: Pixels, line: usize) -> usize {
        let on_line: Vec<&Fragment> = self
            .fragments
            .iter()
            .filter(|fragment| fragment.line == line)
            .collect();
        // `from_left` is measured from the fragment's left edge, before its padding and icon.
        let caret_in = |fragment: &Fragment, from_left: Pixels| {
            if fragment.atom > 0 {
                let rtl = self
                    .bidi
                    .as_ref()
                    .is_some_and(|bidi| bidi.level_at(fragment.start) % 2 == 1);
                return fragment.atom_caret(from_left, rtl);
            }
            fragment.start
                + nearest_caret(
                    &fragment.shaped,
                    (from_left - fragment.text_offset).max(px(0.)),
                )
        };
        if let Some(fragment) = on_line
            .iter()
            .find(|fragment| x >= fragment.x && x < fragment.x + fragment.width)
        {
            return caret_in(fragment, x - fragment.x);
        }
        let Some(first) = on_line.first().copied() else {
            return 0;
        };
        let para_rtl = self
            .bidi
            .as_ref()
            .is_some_and(|b| b.paragraph_level_at(first.start) % 2 == 1);
        let by_x = |a: &&&Fragment, b: &&&Fragment| {
            a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal)
        };
        let leftmost = on_line.iter().min_by(by_x).copied().unwrap_or(first);
        let rightmost = on_line.iter().max_by(by_x).copied().unwrap_or(first);
        let line_start = on_line.iter().map(|f| f.start).min().unwrap_or(0);
        let line_end = on_line.iter().map(|f| f.end()).max().unwrap_or(line_start);
        if x < leftmost.x {
            return if para_rtl { line_end } else { line_start };
        }
        if x >= rightmost.x + rightmost.width {
            return if para_rtl { line_start } else { line_end };
        }
        on_line
            .iter()
            .copied()
            .min_by(|a, b| {
                let da = (x - a.x).abs().min((x - (a.x + a.width)).abs());
                let db = (x - b.x).abs().min((x - (b.x + b.width)).abs());
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map_or(line_start, |fragment| {
                let inside =
                    if (x - fragment.x).abs() <= (x - (fragment.x + fragment.width)).abs() {
                        px(0.)
                    } else {
                        fragment.width
                    };
                caret_in(fragment, inside)
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_emoji_keeps_its_shape() {
        use gpui::{Bounds, DevicePixels, point, size};
        let area = Bounds::new(point(px(10.), px(20.)), size(px(48.), px(48.)));
        let picture = |width, height| size(DevicePixels(width), DevicePixels(height));
        assert_eq!(super::contained(area, picture(96, 96)), area);
        assert_eq!(
            super::contained(area, picture(96, 48)),
            Bounds::new(point(px(10.), px(32.)), size(px(48.), px(24.)))
        );
        assert_eq!(
            super::contained(area, picture(24, 96)),
            Bounds::new(point(px(28.), px(20.)), size(px(12.), px(48.)))
        );
    }

    use super::{
        Laid, Position, Selection, line_positions, one_line, rtl_caret_positions,
        spread_ligatures, visible_width, words,
    };
    use gpui::px;

    #[test]
    fn a_thread_drag_skips_interleaved_parent_messages_in_both_directions() {
        let mut selection = Selection::default();
        selection.set_side_messages([10, 30].into_iter());
        let point = |id| Position { key: (id, 0), offset: 0 };
        selection.begin(point(10));
        selection.extend(point(20));
        assert!(selection.range().is_none());
        selection.extend(point(30));
        assert!(selection.in_side_panel());
        assert_eq!(selection.range_in((20, 0), 5), None);
        selection.begin(point(9));
        selection.extend(point(31));
        assert_eq!(selection.range_in((10, 0), 5), None);
        assert_eq!(selection.range_in((20, 0), 5), Some((0, 5)));
    }

    /// Text file lines sit in their own surfaces, apart from search cards and the timeline's own blocks, and a drag
    /// that starts in one file never reaches another file or the other surface of the same file.
    #[test]
    fn text_file_lines_are_their_own_documents() {
        use super::{
            AUTHOR_BLOCK, COMPACT_TIMESTAMP_BLOCK, FILE_PREVIEW_BLOCK_OFFSET, FILE_PREVIEW_SCOPE,
            FILE_VIEWER_BLOCK_OFFSET, FILE_VIEWER_SCOPE, SEARCH_BLOCK_OFFSET, TIMESTAMP_BLOCK,
            block_scope, same_document, scoped_block_offset,
        };
        let last_search = scoped_block_offset(SEARCH_BLOCK_OFFSET, usize::MAX) + 16_383;
        assert_eq!(block_scope(last_search), 2);
        assert_eq!(block_scope(FILE_PREVIEW_BLOCK_OFFSET), FILE_PREVIEW_SCOPE);
        assert_eq!(
            block_scope(FILE_VIEWER_BLOCK_OFFSET - 1),
            FILE_PREVIEW_SCOPE
        );
        assert_eq!(
            block_scope(FILE_VIEWER_BLOCK_OFFSET + 50_000),
            FILE_VIEWER_SCOPE
        );
        for block in [TIMESTAMP_BLOCK, AUTHOR_BLOCK, COMPACT_TIMESTAMP_BLOCK, 0, 7] {
            assert_eq!(block_scope(block), 0);
        }

        let card = |file: u64, line: u32| (file, FILE_PREVIEW_BLOCK_OFFSET + line);
        let dialog = |file: u64, line: u32| (file, FILE_VIEWER_BLOCK_OFFSET + line);
        assert!(same_document(card(1, 0), card(1, 5)));
        assert!(!same_document(card(1, 0), card(2, 0)));
        assert!(!same_document(card(1, 0), dialog(1, 0)));
        assert!(same_document(dialog(1, 0), dialog(1, 900)));
        assert!(!same_document(dialog(1, 0), (1, 0)));
        // Messages of the timeline still select across one another.
        assert!(same_document((10, 0), (11, 3)));

        let mut selection = Selection::default();
        let (start, end) = (
            Position {
                key: dialog(1, 0),
                offset: 0,
            },
            Position {
                key: dialog(1, 59),
                offset: 4,
            },
        );
        selection.select_range(start, end);
        assert_eq!(selection.anchor(), Some(start));

        // Lines 2 to 5 of one card never paint the same lines of another card.
        selection.select_range(
            Position {
                key: card(1, 2),
                offset: 0,
            },
            Position {
                key: card(1, 5),
                offset: 3,
            },
        );
        assert_eq!(selection.range_in(card(1, 3), 10), Some((0, 10)));
        assert_eq!(selection.range_in(card(1, 5), 10), Some((0, 3)));
        assert_eq!(selection.range_in(card(2, 3), 10), None);
        assert_eq!(selection.range_in(card(0, 3), 10), None);
        assert_eq!(selection.range_in(dialog(1, 3), 10), None);
    }

    #[test]
    fn one_line_turns_line_breaks_into_spaces_and_keeps_the_byte_length() {
        for text in [
            "Çağrı\nbaşladı",
            "a\r\nb",
            "\u{2068}İsim\u{2069}\n🎉",
            "no break",
        ] {
            let line = one_line(text);
            assert!(!line.contains('\n') && !line.contains('\r'));
            assert_eq!(line.len(), text.len());
        }
        assert_eq!(one_line("a\r\nb").as_ref(), "a  b");
        assert_eq!(one_line("Çağrı\nbaşladı").as_ref(), "Çağrı başladı");
    }

    #[test]
    fn line_end_spaces_hang_but_nonbreaking_spaces_and_boxes_do_not() {
        use super::{Laid, place};
        use gpui::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, point};
        use std::sync::Arc;
        let shaped = |text: &str| {
            let mut line = ShapedLine::default();
            line.text = text.to_owned().into();
            *line = Arc::new(LineLayout {
                width: px(10.),
                len: text.len(),
                runs: vec![ShapedRun {
                    font_id: FontId(0),
                    glyphs: text
                        .char_indices()
                        .enumerate()
                        .map(|(i, (index, _))| ShapedGlyph {
                            id: GlyphId(0),
                            position: point(px(i as f32 * 3.), px(0.)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                    rtl: false,
                }],
                ..Default::default()
            });
            line
        };
        for (text, hang_spaces, expected_line) in [
            ("abc ", true, 0),
            ("abc\u{a0}", true, 1),
            ("abc ", false, 1),
        ] {
            let mut laid = Laid {
                lines: 1,
                ..Default::default()
            };
            let mut x = px(1.);
            place(
                &mut laid,
                &mut x,
                Some(px(10.)),
                (shaped(text), 0, 0),
                (px(0.), px(0.)),
                px(0.),
                hang_spaces,
            );
            assert_eq!(laid.fragments[0].line, expected_line);
            if hang_spaces && text.ends_with(' ') {
                assert_eq!(laid.width, px(10.));
                assert_eq!(x, px(11.));
                place(
                    &mut laid,
                    &mut x,
                    Some(px(10.)),
                    (shaped("next"), 0, 4),
                    (px(0.), px(0.)),
                    px(0.),
                    true,
                );
                assert_eq!(laid.fragments[1].line, 1);
                assert_eq!(laid.fragments[1].start, 4);
            }
        }
    }

    /// A box with an icon and no text (Translate+'s icon before its translation) is placed like any box: the
    /// segment with no text skips the word split (`seg_text.is_empty()`), and the fragment takes the icon's room.
    #[test]
    fn an_empty_boxed_piece_keeps_its_room() {
        use super::{Laid, place};
        let mut laid = Laid {
            lines: 1,
            ..Default::default()
        };
        let mut x = px(0.);
        place(
            &mut laid,
            &mut x,
            Some(px(200.)),
            (gpui::ShapedLine::default(), 0, 0),
            (px(0.), px(0.)),
            px(20.),
            false,
        );
        assert_eq!(laid.fragments.len(), 1);
        assert_eq!(laid.fragments[0].width, px(20.));
        assert_eq!(laid.fragments[0].text_offset, px(20.));
        assert_eq!(x, px(20.));
        assert!(super::words("").is_empty());
    }

    #[test]
    fn a_ligature_is_divided_evenly() {
        // "fi" as one glyph ending at 8, then "l" ending at 12.
        let mut carets = [(0, px(0.)), (1, px(8.)), (2, px(8.)), (3, px(12.))];
        spread_ligatures(&mut carets);
        assert_eq!(carets[1].1, px(4.));
        assert_eq!(carets[2].1, px(8.));
        assert_eq!(carets[3].1, px(12.));
    }

    #[test]
    fn a_three_character_ligature_gets_thirds() {
        let mut carets = [(0, px(3.)), (1, px(9.)), (2, px(9.)), (3, px(9.))];
        spread_ligatures(&mut carets);
        assert_eq!(carets[1].1, px(5.));
        assert_eq!(carets[2].1, px(7.));
        assert_eq!(carets[3].1, px(9.));
    }

    #[test]
    fn plain_text_is_untouched() {
        let mut carets = [(0, px(0.)), (1, px(4.)), (2, px(9.))];
        spread_ligatures(&mut carets);
        assert_eq!(carets, [(0, px(0.)), (1, px(4.)), (2, px(9.))]);
    }

    fn at(message: u64, block: u32, offset: usize) -> Position {
        Position {
            key: (message, block),
            offset,
        }
    }

    #[test]
    fn empty_selection_has_no_range() {
        let mut selection = Selection::default();
        assert_eq!(selection.range(), None);
        selection.begin(at(1, 0, 3));
        assert_eq!(selection.range(), None);
    }

    #[test]
    fn backwards_drag_is_normalized() {
        let mut selection = Selection::default();
        selection.begin(at(5, 0, 2));
        selection.extend(at(3, 1, 4));
        assert_eq!(selection.range(), Some((at(3, 1, 4), at(5, 0, 2))));
    }

    #[test]
    fn range_in_covers_whole_middle_blocks_and_partial_ends() {
        let mut selection = Selection::default();
        selection.begin(at(1, 0, 2));
        selection.extend(at(3, 0, 4));
        assert_eq!(selection.range_in((1, 0), 10), Some((2, 10)));
        assert_eq!(selection.range_in((2, 0), 7), Some((0, 7)));
        assert_eq!(selection.range_in((3, 0), 10), Some((0, 4)));
        assert_eq!(selection.range_in((4, 0), 10), None);
    }

    #[test]
    fn extending_stops_after_the_mouse_is_released() {
        let mut selection = Selection::default();
        selection.begin(at(1, 0, 0));
        selection.extend(at(1, 0, 2));
        selection.end();
        selection.extend(at(1, 0, 9));
        assert_eq!(selection.range(), Some((at(1, 0, 0), at(1, 0, 2))));
    }

    /// gpui's wrapped text (settings copy, tooltips, embeds) follows CSS `white-space: normal`: a space after the
    /// last word that fits hangs past the line box instead of pushing that word down. The no-op text system gives
    /// every character 9.6px at 16px.
    #[test]
    fn wrapped_text_lets_trailing_spaces_hang() {
        use gpui::{NoopTextSystem, TextRun, TextSystem, WindowTextSystem, font};
        use std::sync::Arc;
        let system =
            WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem::new()))));
        let breaks = |text: &str, width: f32| -> Vec<usize> {
            let run = TextRun {
                len: text.len(),
                font: font("Test"),
                color: Default::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let lines = system
                .shape_text(
                    text.to_owned().into(),
                    px(16.),
                    &[run],
                    Some(px(width)),
                    None,
                )
                .unwrap();
            lines[0]
                .wrap_boundaries()
                .iter()
                .map(|boundary| boundary.glyph_ix)
                .collect()
        };
        // "aa bbb" is 57.6px wide, so 58px holds it and the following space overflows.
        assert_eq!(breaks("aa bbb cc", 58.), [7]);
        assert_eq!(breaks("aa bbb  cc", 58.), [8]);
        assert_eq!(breaks("aa bbb\tcc", 58.), [7]);
        assert!(breaks("aaaa  ", 39.).is_empty());
        // One glyph over the width still wraps the whole word.
        assert_eq!(breaks("aa bbbb cc", 58.), [3, 8]);
    }

    #[test]
    fn words_keep_their_trailing_spaces() {
        assert_eq!(words("a bc  d"), [(0, "a "), (2, "bc  "), (6, "d")]);
    }

    #[test]
    fn words_cover_every_byte_of_multibyte_text() {
        let text = "çığ öş  ü";
        let parts = words(text);
        assert_eq!(
            parts.iter().map(|(_, word)| *word).collect::<String>(),
            text
        );
        assert_eq!(parts[1].0, "çığ ".len());
    }

    #[test]
    fn leading_space_stays_with_the_first_fragment() {
        assert_eq!(words("  a"), [(0, "  "), (2, "a")]);
    }

    #[test]
    fn empty_text_has_no_words() {
        assert!(words("").is_empty());
    }

    #[test]
    fn press_matches_release_survives_repaint_on_same_piece_and_rejects_selection_or_other_piece() {
        use super::{ACTIVE_PRESS, PressState, PressTarget, press_matches_release};
        let target = PressTarget::Selectable((42, 3));
        ACTIVE_PRESS.set(Some(PressState { target, piece: 1 }));
        assert!(press_matches_release(
            ACTIVE_PRESS.get(),
            PressTarget::Selectable((42, 3)),
            1,
            false
        ));
        assert!(!press_matches_release(
            ACTIVE_PRESS.get(),
            PressTarget::Selectable((42, 3)),
            2,
            false
        ));
        assert!(!press_matches_release(
            ACTIVE_PRESS.get(),
            PressTarget::Selectable((99, 0)),
            1,
            false
        ));
        assert!(!press_matches_release(
            ACTIVE_PRESS.get(),
            PressTarget::Selectable((42, 3)),
            1,
            true
        ));
        ACTIVE_PRESS.set(None);
    }

    #[test]
    fn split_long_word_slices_respects_ascii_and_turkish_utf8_boundaries() {
        let ascii = "abcdefghijklmnopqrstuvwxyz0123456789";
        let slices = super::split_long_word_slices(ascii, 50., |s| s.chars().count() as f32 * 10.);
        assert!(slices.len() > 1);
        assert!(slices.iter().all(|(_, s)| s.chars().count() <= 5));
        assert_eq!(slices.iter().map(|(_, s)| *s).collect::<String>(), ascii);

        let turkish = "ğüşiöçĞÜŞİÖÇğüşiöç";
        let slices =
            super::split_long_word_slices(turkish, 25., |s| s.chars().count() as f32 * 10.);
        assert!(slices.iter().all(|(_, s)| s.chars().count() <= 2));
        assert_eq!(slices.iter().map(|(_, s)| *s).collect::<String>(), turkish);
    }

    #[test]
    fn word_range_at_handles_ascii_and_multibyte_words() {
        let text = "merhaba dünya!!";
        let (a, b) = Selection::word_range_at(text, 2);
        assert_eq!(&text[a..b], "merhaba");
        let mid = "merhaba ".len() + 2;
        let (c, d) = Selection::word_range_at(text, mid);
        assert_eq!(&text[c..d], "dünya");
        let (e, f) = Selection::word_range_at(text, text.len());
        assert_eq!(&text[e..f], "!!");
    }

    #[test]
    fn shift_click_extends_selection_and_clear_preserves_registered_blocks() {
        use super::Laid;
        use gpui::{Bounds, point, size};
        use std::{cell::RefCell, rc::Rc};

        let mut selection = Selection::default();
        selection.begin(at(1, 0, 1));
        selection.extend_click(at(1, 0, 5));
        assert_eq!(selection.range(), Some((at(1, 0, 1), at(1, 0, 5))));
        selection.end();
        selection.extend_click(at(2, 0, 3));
        assert_eq!(selection.range(), Some((at(1, 0, 1), at(2, 0, 3))));

        let laid = Rc::new(RefCell::new(Laid::default()));
        selection.register_block(
            (1, 0),
            Bounds::new(point(px(0.), px(0.)), size(px(100.), px(20.))),
            px(20.),
            Some(laid),
            Rc::new("hello".to_owned()),
        );
        selection.clear();
        assert_eq!(selection.range(), None);
        assert!(selection.block_text((1, 0)).is_some());
        selection.clear_all();
        assert!(selection.block_text((1, 0)).is_none());
    }

    #[test]
    fn a_toolbar_click_stays_a_click_but_its_drag_starts_underneath() {
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut selection = Selection::default();
        let p = |x, y| point(px(x), px(y));
        selection.begin_frame();
        selection.register_block(
            (1, 0),
            Bounds::new(p(100., 100.), size(px(100.), px(20.))),
            px(20.),
            None,
            Rc::new("abcdefghij".into()),
        );
        selection.arm_toolbar_drag(p(180., 110.), 1);
        assert!(!selection.start_chat_drag(p(178., 111.)));
        assert!(!selection.finish_chat_drag());
        assert!(selection.anchor().is_none());
        assert!(!selection.start_chat_drag(p(105., 110.)));

        selection.arm_toolbar_drag(p(180., 110.), 1);
        assert!(selection.start_chat_drag(p(120., 110.)));
        assert!(selection.drag_to_point(p(120., 110.)));
        assert_eq!(selection.range_in((1, 0), 10), Some((2, 8)));
        assert!(selection.finish_chat_drag());
        selection.end();
        assert!(!selection.finish_chat_drag());
        assert_eq!(selection.range_in((1, 0), 10), Some((2, 8)));
    }

    #[test]
    fn a_toolbar_can_select_through_a_reused_timeline_but_not_a_different_surface() {
        use gpui::{Bounds, point, size};
        use std::rc::Rc;
        let mut selection = Selection::default();
        let p = |x, y| point(px(x), px(y));
        let put = |s: &mut Selection, key, y| {
            s.register_block(
                key,
                Bounds::new(p(100., y), size(px(100.), px(20.))),
                px(20.),
                None,
                Rc::new("abcdefghij".into()),
            );
        };
        selection.begin_frame();
        put(&mut selection, (1, 0), 100.);
        selection.begin_frame();
        // A separate view drew while the toolbar stayed above the last paint.
        put(&mut selection, (3, super::SEARCH_BLOCK_OFFSET), 100.);
        selection.set_side_messages([12].into_iter());
        put(&mut selection, (12, 0), 100.);
        selection.arm_toolbar_drag(p(245., 110.), 2);
        assert!(selection.start_chat_drag(p(120., 110.)));
        assert!(selection.drag_to_point(p(120., 110.)));
        assert_eq!(selection.range_in((1, 0), 10), Some((2, 10)));
        assert!(selection.finish_chat_drag());
        selection.clear();
        // The old position is now empty, so moving cancels the button but
        // doesn't select the previous paint, a result card or the side panel.
        put(&mut selection, (2, 0), 150.);
        selection.arm_toolbar_drag(p(165., 110.), 2);
        assert!(!selection.start_chat_drag(p(152., 110.)));
        assert!(selection.finish_chat_drag());
        assert!(selection.anchor().is_none());
        selection.arm_toolbar_drag(p(165., 110.), 2);
        assert!(!selection.finish_chat_drag());
    }

    #[test]
    fn a_drag_can_begin_in_the_text_padding_but_stays_out_of_other_surfaces() {
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut selection = Selection::default();
        let p = |x, y| point(px(x), px(y));
        selection.begin_frame();
        for key in [(1, 0), (2, super::SEARCH_BLOCK_OFFSET)] {
            selection.register_block(
                key,
                Bounds::new(p(100., 100.), size(px(100.), px(20.))),
                px(20.),
                None,
                Rc::new("açık".into()),
            );
        }
        for (at, row) in [(p(82., 110.), 1), (p(94., 110.), 2), (p(102., 124.), 1)] {
            selection.arm_chat_drag(at, row);
            assert!(!selection.start_chat_drag(p(152., 110.)));
        }
        selection.arm_chat_drag(p(94., 109.), 1);
        assert!(selection.start_chat_drag(p(150., 110.)));
        assert!(selection.drag_to_point(p(150., 110.)));
        assert_eq!(selection.range_in((1, 0), 6), Some((0, 3)));
        selection.clear_all();
        assert!(!selection.finish_chat_drag());
        selection.begin_frame();
        selection.arm_chat_drag(p(100., 100.), 1);
        assert!(!selection.start_chat_drag(p(150., 110.)));
    }

    #[test]
    fn drag_to_point_selects_across_blocks_gaps_and_viewport_edges() {
        use super::{Fragment, Laid};
        use gpui::{
            Bounds, FontId, GlyphId, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, point, size,
        };
        use std::{cell::RefCell, rc::Rc, sync::Arc};

        let make_laid = |text: &str| {
            let mut line = ShapedLine::default();
            line.text = text.to_owned().into();
            *line = Arc::new(LineLayout {
                width: px(text.len() as f32 * 10.),
                len: text.len(),
                runs: vec![ShapedRun {
                    font_id: FontId(0),
                    glyphs: text
                        .char_indices()
                        .enumerate()
                        .map(|(i, (index, _))| ShapedGlyph {
                            id: GlyphId(0),
                            position: point(px(i as f32 * 10.), px(0.)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                    rtl: false,
                }],
                ..Default::default()
            });
            Rc::new(RefCell::new(Laid {
                fragments: vec![Fragment {
                    shaped: line,
                    x: px(0.),
                    width: px(text.len() as f32 * 10.),
                    text_offset: px(0.),
                    line: 0,
                    piece: 0,
                    start: 0,
                    join_reversed: false,
                    atom: 0,
                }],
                lines: 1,
                drawn: None,
                width: px(text.len() as f32 * 10.),
                cut: false,
                bidi: None,
                right_aligned: false,
            }))
        };

        let mut selection = Selection::default();
        selection.register_block(
            (10, 0),
            Bounds::new(point(px(10.), px(100.)), size(px(100.), px(20.))),
            px(20.),
            Some(make_laid("first")),
            Rc::new("first".to_owned()),
        );
        selection.register_block(
            (20, 0),
            Bounds::new(point(px(10.), px(140.)), size(px(100.), px(20.))),
            px(20.),
            Some(make_laid("second")),
            Rc::new("second".to_owned()),
        );

        selection.begin(at(10, 0, 2));
        // Inside gap above second block selects up to start of second block.
        assert!(selection.drag_to_point(point(px(20.), px(130.))));
        assert_eq!(selection.range(), Some((at(10, 0, 2), at(20, 0, 0))));
        // Below all blocks selects through end of last block.
        assert!(selection.drag_to_point(point(px(20.), px(200.))));
        assert_eq!(selection.range(), Some((at(10, 0, 2), at(20, 0, 6))));
        // Backwards above first block clamps to start of first block.
        assert!(selection.drag_to_point(point(px(20.), px(40.))));
        assert_eq!(selection.range(), Some((at(10, 0, 0), at(10, 0, 2))));
    }

    #[test]
    fn a_line_is_drawn_in_visual_order_from_where_it_starts() {
        let widths = [px(10.), px(20.), px(30.)];
        assert_eq!(
            line_positions(&[0, 0, 0], &widths, px(5.), None),
            [px(5.), px(15.), px(35.)]
        );
        assert_eq!(
            line_positions(&[1, 1, 1], &widths, px(0.), None),
            [px(50.), px(30.), px(0.)]
        );
        assert_eq!(
            line_positions(&[1, 1, 1], &widths, px(0.), Some(px(100.))),
            [px(90.), px(70.), px(40.)]
        );
        assert_eq!(
            line_positions(
                &[1, 2, 2, 1],
                &widths.iter().chain(&[px(40.)]).copied().collect::<Vec<_>>(),
                px(0.),
                None,
            ),
            [px(90.), px(40.), px(60.), px(0.)]
        );
    }

    #[test]
    fn right_to_left_carets_sit_on_the_right_edge_of_the_letter_after_them() {
        let glyphs = [(4, px(0.)), (2, px(10.)), (0, px(20.))];
        assert_eq!(
            rtl_caret_positions("ابج", &glyphs, px(30.)),
            [(0, px(30.)), (2, px(20.)), (4, px(10.)), (6, px(0.))]
        );
    }

    #[test]
    fn right_to_left_ligatures_are_divided_between_their_letters() {
        assert_eq!(
            rtl_caret_positions("لا", &[(0, px(0.))], px(12.)),
            [(0, px(12.)), (2, px(6.)), (4, px(0.))]
        );
    }

    #[test]
    fn visible_width_for_rtl_keeps_full_width_without_trailing_spaces_and_hangs_trailing_space() {
        use gpui::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, point};
        use std::sync::Arc;
        let text = "اب ";
        let mut shaped = ShapedLine::default();
        shaped.text = text.to_owned().into();
        *shaped = Arc::new(LineLayout {
            width: px(25.),
            len: text.len(),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                rtl: true,
                glyphs: vec![
                    ShapedGlyph {
                        id: GlyphId(0),
                        position: point(px(0.), px(0.)),
                        index: 4,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(1),
                        position: point(px(5.), px(0.)),
                        index: 2,
                        is_emoji: false,
                    },
                    ShapedGlyph {
                        id: GlyphId(2),
                        position: point(px(15.), px(0.)),
                        index: 0,
                        is_emoji: false,
                    },
                ],
            }],
            ..Default::default()
        });
        assert_eq!(visible_width(&shaped, text.len()), px(25.));
        assert_eq!(visible_width(&shaped, text.trim_end().len()), px(20.));
    }

    #[test]
    fn index_at_reordered_handles_mixed_rtl_line_bounds_on_both_sides() {
        use super::Fragment;
        use crate::bidi::Bidi;
        use gpui::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, point};
        use std::rc::Rc;
        use std::sync::Arc;
        let text = "مرحبا hello";
        let bidi = Rc::new(Bidi::new(text, true).unwrap());
        let rtl_part = "مرحبا ";
        let ltr_part = "hello";
        let mut s_rtl = ShapedLine::default();
        s_rtl.text = rtl_part.to_owned().into();
        *s_rtl = Arc::new(LineLayout {
            width: px(40.),
            len: rtl_part.len(),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                rtl: true,
                glyphs: vec![ShapedGlyph {
                    id: GlyphId(0),
                    position: point(px(0.), px(0.)),
                    index: 0,
                    is_emoji: false,
                }],
            }],
            ..Default::default()
        });
        let mut s_ltr = ShapedLine::default();
        s_ltr.text = ltr_part.to_owned().into();
        *s_ltr = Arc::new(LineLayout {
            width: px(30.),
            len: ltr_part.len(),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                rtl: false,
                glyphs: vec![ShapedGlyph {
                    id: GlyphId(0),
                    position: point(px(0.), px(0.)),
                    index: 0,
                    is_emoji: false,
                }],
            }],
            ..Default::default()
        });
        let laid = Laid {
            fragments: vec![
                Fragment {
                    shaped: s_rtl,
                    x: px(30.),
                    width: px(40.),
                    text_offset: px(0.),
                    line: 0,
                    piece: 0,
                    start: 0,
                    join_reversed: false,
                    atom: 0,
                },
                Fragment {
                    shaped: s_ltr,
                    x: px(0.),
                    width: px(30.),
                    text_offset: px(0.),
                    line: 0,
                    piece: 1,
                    start: rtl_part.len(),
                    join_reversed: false,
                    atom: 0,
                },
            ],
            lines: 1,
            drawn: None,
            width: px(70.),
            cut: false,
            bidi: Some(bidi),
            right_aligned: true,
        };
        assert_eq!(laid.index_at(point(px(100.), px(5.)), px(20.)), 0);
        assert_eq!(laid.index_at(point(px(-10.), px(5.)), px(20.)), text.len());
    }

    #[test]
    fn order_lines_applies_rule_l1_trailing_space_and_reverses_rtl_box_joins() {
        use super::{BoxStyle, Direction, Fragment, Piece, order_lines};
        use crate::bidi::Bidi;
        use gpui::{FontId, GlyphId, Hsla, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, font, point};
        use std::rc::Rc;
        use std::sync::Arc;

        let shaped_part = |t: &str, rtl: bool, w: f32| {
            let mut l = ShapedLine::default();
            l.text = t.to_owned().into();
            *l = Arc::new(LineLayout {
                width: px(w),
                len: t.len(),
                runs: vec![ShapedRun {
                    font_id: FontId(0),
                    rtl,
                    glyphs: vec![ShapedGlyph {
                        id: GlyphId(0),
                        position: point(px(0.), px(0.)),
                        index: 0,
                        is_emoji: false,
                    }],
                }],
                ..Default::default()
            });
            l
        };
        let pieces = vec![
            Piece {
                text: "مرحبا".into(),
                font: font("Segoe UI"),
                size: px(14.),
                color: Hsla::default(),
                underline: false,
                strike: false,
                boxed: Some(BoxStyle {
                    padding_x: px(4.),
                    join_left: false,
                    join_right: true,
                    ..Default::default()
                }),
                image: None,
                hover: None,
                hover_underline: false,
                gradient: None,
                wiggle: None,
                highlight: None,
            },
            Piece {
                text: " ".into(),
                font: font("Segoe UI"),
                size: px(14.),
                color: Hsla::default(),
                underline: false,
                strike: false,
                boxed: None,
                image: None,
                hover: None,
                hover_underline: false,
                gradient: None,
                wiggle: None,
                highlight: None,
            },
        ];
        let bidi = Rc::new(Bidi::new("مرحبا ", true).unwrap());
        let mut laid = Laid {
            fragments: vec![
                Fragment {
                    shaped: shaped_part("مرحبا", true, 30.),
                    x: px(0.),
                    width: px(34.),
                    text_offset: px(4.),
                    line: 0,
                    piece: 0,
                    start: 0,
                    join_reversed: false,
                    atom: 0,
                },
                Fragment {
                    shaped: shaped_part(" ", false, 5.),
                    x: px(34.),
                    width: px(5.),
                    text_offset: px(0.),
                    line: 0,
                    piece: 1,
                    start: "مرحبا".len(),
                    join_reversed: false,
                    atom: 0,
                },
            ],
            lines: 1,
            drawn: None,
            width: px(39.),
            cut: false,
            bidi: Some(bidi),
            right_aligned: false,
        };
        order_lines(&mut laid, &pieces, Some(px(100.)), Direction::AutoStart);
        assert!(laid.fragments[0].join_reversed);
        assert_eq!(laid.fragments[0].text_offset, px(0.));
        assert_eq!(laid.fragments[1].x, px(61.));
    }

    #[test]
    fn drag_to_point_breaks_same_y_ties_by_document_key() {
        use super::AUTHOR_BLOCK;
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        sel.begin_frame();
        let row_bounds = Bounds::new(point(px(60.), px(20.)), size(px(80.), px(18.)));
        sel.register_block(
            (10, 0),
            row_bounds,
            px(18.),
            None,
            Rc::new("hello".to_owned()),
        );
        sel.register_block(
            (10, AUTHOR_BLOCK),
            row_bounds,
            px(18.),
            None,
            Rc::new("Alice".to_owned()),
        );
        sel.begin(Position {
            key: (10, AUTHOR_BLOCK),
            offset: 0,
        });
        assert!(sel.drag_to_point(point(px(200.), px(200.))));
        assert_eq!(
            sel.head,
            Some(Position {
                key: (10, 0),
                offset: 5,
            })
        );
    }

    #[test]
    fn a_triple_click_drag_extends_by_whole_blocks() {
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        sel.begin_frame();
        for (row, text) in [(0, "first line"), (1, "second line"), (2, "third line")] {
            sel.register_block(
                (10, row),
                Bounds::new(point(px(0.), px(row as f32 * 20.)), size(px(80.), px(18.))),
                px(18.),
                None,
                Rc::new(text.to_owned()),
            );
        }
        let at = |row, offset| Position { key: (10, row), offset };
        sel.begin_block(at(0, 3));
        assert!(sel.is_dragging());
        assert_eq!((sel.anchor, sel.head), (Some(at(0, 0)), Some(at(0, 10))));
        sel.extend(at(2, 2));
        assert_eq!((sel.anchor, sel.head), (Some(at(0, 0)), Some(at(2, 10))));
        sel.end();
        assert!(!sel.is_dragging());
    }

    #[test]
    fn selected_blocks_text_extracts_scoped_cards_top_to_bottom_and_clamps_utf8() {
        use super::{PINNED_BLOCK_OFFSET, SEARCH_BLOCK_OFFSET, scoped_block_offset};
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        sel.begin_frame();
        let bounds = |y: f32| Bounds::new(point(px(20.), px(y)), size(px(240.), px(20.)));
        let chat_key = (500, 0);
        let pin0_key = (200, scoped_block_offset(PINNED_BLOCK_OFFSET, 0));
        let pin1_line0 = (900, scoped_block_offset(PINNED_BLOCK_OFFSET, 1));
        let pin1_line1 = (900, scoped_block_offset(PINNED_BLOCK_OFFSET, 1) + 1);
        let search_key = (500, scoped_block_offset(SEARCH_BLOCK_OFFSET, 0));

        sel.register_block(chat_key, bounds(100.), px(20.), None, Rc::new("timeline text".to_owned()));
        sel.register_block(pin0_key, bounds(20.), px(20.), None, Rc::new("Alpha İstanbul".to_owned()));
        sel.register_block(pin1_line0, bounds(44.), px(20.), None, Rc::new("Second card".to_owned()));
        sel.register_block(pin1_line1, bounds(64.), px(20.), None, Rc::new("Third line".to_owned()));
        sel.register_block(search_key, bounds(140.), px(20.), None, Rc::new("search result".to_owned()));

        // Intentionally pick byte offset 7 inside 2-byte UTF-8 'İ' (at byte 6..8) in "Alpha İstanbul".
        sel.select_range(
            Position { key: pin0_key, offset: 7 },
            Position { key: pin1_line1, offset: 5 },
        );

        assert_eq!(sel.range_in(chat_key, 13), None);
        assert_eq!(sel.range_in(search_key, 13), None);
        assert_eq!(
            sel.selected_blocks_text(),
            "İstanbul\nSecond card\nThird"
        );
    }

    #[test]
    fn drag_to_point_stays_within_anchor_scope() {
        use super::{PINNED_BLOCK_OFFSET, scoped_block_offset};
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        sel.begin_frame();
        let pin0_key = (10, scoped_block_offset(PINNED_BLOCK_OFFSET, 0));
        let pin1_key = (11, scoped_block_offset(PINNED_BLOCK_OFFSET, 1));
        let chat_key = (12, 0);

        sel.register_block(
            pin0_key,
            Bounds::new(point(px(20.), px(10.)), size(px(120.), px(20.))),
            px(20.),
            None,
            Rc::new("pin one".to_owned()),
        );
        sel.register_block(
            pin1_key,
            Bounds::new(point(px(20.), px(34.)), size(px(120.), px(20.))),
            px(20.),
            None,
            Rc::new("pin two".to_owned()),
        );
        sel.register_block(
            chat_key,
            Bounds::new(point(px(20.), px(200.)), size(px(120.), px(20.))),
            px(20.),
            None,
            Rc::new("main chat".to_owned()),
        );

        sel.begin(Position {
            key: pin0_key,
            offset: 0,
        });
        assert!(sel.drag_to_point(point(px(80.), px(210.))));
        assert_eq!(
            sel.head,
            Some(Position {
                key: pin1_key,
                offset: "pin two".len(),
            })
        );
    }

    #[test]
    fn a_profile_is_a_document_per_person_and_surface() {
        use super::{
            COMMAND_POPOUT_BLOCK_OFFSET, COMMAND_POPOUT_SCOPE, PROFILE_BIO, PROFILE_DM,
            PROFILE_EDITOR, PROFILE_MODAL, PROFILE_NAME, PROFILE_POPOUT, PROFILE_SCOPE,
            PROFILE_USERNAME, block_scope, profile_block, profile_surface, same_document,
        };
        assert_eq!(block_scope(COMMAND_POPOUT_BLOCK_OFFSET), COMMAND_POPOUT_SCOPE);
        let name = profile_block(1, PROFILE_MODAL, PROFILE_NAME);
        assert_eq!(block_scope(name.1), PROFILE_SCOPE);
        assert_eq!(
            block_scope(profile_block(1, PROFILE_DM, PROFILE_BIO + 40).1),
            PROFILE_SCOPE
        );
        let editor_username = profile_block(1, PROFILE_EDITOR, PROFILE_USERNAME);
        assert_eq!(block_scope(editor_username.1), PROFILE_SCOPE);
        assert_eq!(profile_surface(editor_username), Some((1, PROFILE_EDITOR)));
        assert_eq!(profile_surface(name), Some((1, PROFILE_MODAL)));
        assert_eq!(profile_surface((1, COMMAND_POPOUT_BLOCK_OFFSET)), None);
        assert!(same_document(name, profile_block(1, PROFILE_MODAL, PROFILE_BIO)));
        // Another person, the same person on another surface, and the chat are other documents.
        assert!(!same_document(name, profile_block(2, PROFILE_MODAL, PROFILE_BIO)));
        assert!(!same_document(name, profile_block(1, PROFILE_POPOUT, PROFILE_BIO)));
        assert!(!same_document(name, editor_username));
        assert!(!same_document(name, (1, 0)));
    }

    #[test]
    fn a_shown_profile_keeps_its_text_until_it_closes() {
        use super::{PROFILE_BIO, PROFILE_DM, PROFILE_MODAL, PROFILE_NAME, profile_block};
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        let at = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(18.)));
        let text = || Rc::new("text".to_owned());
        let dm_name = profile_block(7, PROFILE_DM, PROFILE_NAME);
        let dm_bio = profile_block(7, PROFILE_DM, PROFILE_BIO);
        let dm_second = profile_block(7, PROFILE_DM, PROFILE_BIO + 1);
        let modal_name = profile_block(7, PROFILE_MODAL, PROFILE_NAME);
        sel.begin_frame();
        for key in [dm_name, dm_bio, dm_second, modal_name, (7, 0)] {
            sel.register_block(key, at, px(18.), None, text());
        }
        // The DM panel is a cached view: frames go by without it drawing, and its text stays while it is shown.
        for _ in 0..5 {
            sel.begin_frame();
            sel.retain_profiles(|_, _| true);
        }
        assert!(sel.blocks.contains_key(&dm_name) && sel.blocks.contains_key(&dm_second));
        assert!(!sel.blocks.contains_key(&(7, 0)));
        // It draws again with one bio block: the second one goes.
        sel.register_block(dm_name, at, px(18.), None, text());
        sel.register_block(dm_bio, at, px(18.), None, text());
        sel.begin_frame();
        sel.retain_profiles(|_, _| true);
        assert!(sel.blocks.contains_key(&dm_bio));
        assert!(!sel.blocks.contains_key(&dm_second));
        // The full profile closes; the DM panel stays.
        sel.retain_profiles(|_, surface| surface != PROFILE_MODAL);
        assert!(!sel.blocks.contains_key(&modal_name));
        assert!(sel.blocks.contains_key(&dm_name));
    }

    #[test]
    fn a_profile_selection_copies_its_fields_in_reading_order() {
        use super::{
            PROFILE_BIO, PROFILE_MODAL, PROFILE_NAME, PROFILE_POPOUT, PROFILE_USERNAME,
            profile_block,
        };
        use gpui::{Bounds, point, size};
        use std::rc::Rc;

        let mut sel = Selection::default();
        sel.begin_frame();
        let at = |y: f32| Bounds::new(point(px(20.), px(y)), size(px(200.), px(18.)));
        let name = profile_block(7, PROFILE_MODAL, PROFILE_NAME);
        let username = profile_block(7, PROFILE_MODAL, PROFILE_USERNAME);
        let first = profile_block(7, PROFILE_MODAL, PROFILE_BIO);
        let second = profile_block(7, PROFILE_MODAL, PROFILE_BIO + 1);
        // The same person's popout under the modal, and the chat behind both.
        let popout = profile_block(7, PROFILE_POPOUT, PROFILE_BIO);
        for (key, y, text) in [
            (name, 0., "Name"),
            (username, 24., "username"),
            (first, 60., "line one"),
            (second, 78., "line two"),
            (popout, 70., "popout bio"),
            ((7, 0), 300., "a message"),
        ] {
            sel.register_block(key, at(y), px(18.), None, Rc::new(text.to_owned()));
        }
        sel.begin(Position { key: name, offset: 0 });
        // A drag down past everything ends at the modal's last block.
        assert!(sel.drag_to_point(point(px(100.), px(400.))));
        assert_eq!(
            sel.head,
            Some(Position {
                key: second,
                offset: "line two".len(),
            })
        );
        sel.end();
        assert_eq!(
            sel.selected_blocks_text(),
            "Name\nusername\nline one\nline two"
        );
    }

    #[test]
    fn sync_fragment_hover_survives_animation_frames_and_clears_when_left() {
        use super::{PressTarget, sync_fragment_hover};

        crate::ui::motion::reset_for_tests();
        crate::ui::motion::freeze(Some(0.));
        let k = crate::ui::motion::key(&("inline-hover-test", PressTarget::Position(52, 88)));
        crate::ui::motion::begin_frame(false);
        assert!(sync_fragment_hover(k, true));
        assert!(crate::ui::motion::hovered(k));

        // Animated rows (e.g. a DM nameplate under a MessagePeek link) advance `motion::begin_frame`
        // without moving the mouse; re-syncing during paint keeps the hover active past 2 frames.
        for _ in 0..8 {
            crate::ui::motion::begin_frame(false);
            assert!(!sync_fragment_hover(k, true));
            assert!(crate::ui::motion::hovered(k));
        }

        // Moving off the fragment clears it immediately.
        assert!(sync_fragment_hover(k, false));
        assert!(!crate::ui::motion::hovered(k));
    }

    #[test]
    fn distinct_targets_do_not_collide_for_identical_inline_links() {
        use super::{Fragment, Piece, PressTarget, hover_key};
        use gpui::{Hsla, ShapedLine};

        let piece = Piece {
            text: "https://github.com/LoreanXavier/gravecord/releases/tag/nightly".to_owned(),
            color: Hsla::black(),
            size: px(12.),
            font: gpui::font("gg sans"),
            underline: false,
            hover_underline: true,
            strike: false,
            boxed: None,
            hover: None,
            highlight: None,
            image: None,
            gradient: None,
            wiggle: None,
        };
        let fragment = Fragment {
            shaped: ShapedLine::default(),
            x: px(28.),
            width: px(120.),
            text_offset: px(0.),
            line: 0,
            piece: 1,
            start: 5,
            join_reversed: false,
            atom: 0,
        };
        let row_a = hover_key(&piece, &fragment, PressTarget::Position(52, 88));
        let row_b = hover_key(&piece, &fragment, PressTarget::Position(52, 132));
        assert_ne!(row_a, row_b);
    }

    #[test]
    fn wrapped_inline_code_coalesces_words_per_line_and_splits_long_tokens() {
        use super::{plan_wrapped_boxed_lines, words};

        // 10px per char, 8px horizontal chrome, 120px max width -> 112px (11 chars) per line.
        let measure = |s: &str| (s.chars().count() as f32) * 10.;
        let chrome = 8.;
        let limit = 120.;

        let text = "alpha beta gamma delta";
        let w: Vec<(usize, &str, Option<u8>)> = words(text)
            .into_iter()
            .map(|(at, word)| (at, word, None))
            .collect();
        let planned = plan_wrapped_boxed_lines(text, &w, 0., limit, chrome, measure);
        let lines: Vec<(bool, &str)> = planned
            .iter()
            .map(|&(nl, s, e)| (nl, &text[s..e]))
            .collect();
        assert_eq!(
            lines,
            vec![(false, "alpha beta "), (true, "gamma delta")]
        );
        for &(_, s, e) in &planned {
            assert!(measure(&text[s..e]) + chrome <= limit);
        }

        // A single long unbreakable token starting mid-line moves to a new line and splits within limit.
        let long = "abcdefghijklmnopqrstuvwxyz";
        let lw: Vec<(usize, &str, Option<u8>)> = words(long)
            .into_iter()
            .map(|(at, word)| (at, word, None))
            .collect();
        let planned_long = plan_wrapped_boxed_lines(long, &lw, 40., limit, chrome, measure);
        let long_lines: Vec<(bool, &str)> = planned_long
            .iter()
            .map(|&(nl, s, e)| (nl, &long[s..e]))
            .collect();
        assert_eq!(
            long_lines,
            vec![
                (true, "abcdefghijk"),
                (true, "lmnopqrstuv"),
                (true, "wxyz"),
            ]
        );
        for &(_, s, e) in &planned_long {
            assert!(measure(&long[s..e]) + chrome <= limit);
        }

        // Inline code box opts into wrapping while mention pills stay atomic.
        assert!(crate::ui::inline_code_box().wrap);
        assert!(!crate::ui::pill(2., 3., "--mention-background").wrap);
    }

    #[test]
    fn a_long_date_breaks_between_its_words() {
        use super::{plan_wrapped_boxed_lines, words};
        let date = "Monday, December 28, 2026 11:28 AM";
        let parts: Vec<(usize, &str, Option<u8>)> = words(date)
            .into_iter()
            .map(|(at, word)| (at, word, None))
            .collect();
        // 7px a character in a field 150px wide, 4px of padding.
        let measure = |text: &str| text.chars().count() as f32 * 7.;
        let lines: Vec<&str> = plan_wrapped_boxed_lines(date, &parts, 0., 150., 4., measure)
            .into_iter()
            .map(|(_, start, end)| &date[start..end])
            .collect();
        assert_eq!(lines, vec!["Monday, December ", "28, 2026 11:28 AM"]);
    }

    /// A message laid out on one line the way `lay_out` places it: text at 10px a character, each emoji a 22px
    /// picture standing for its `alt` (`crate::ui::emoji_alt`), with no shaped text of its own.
    fn emoji_line(content: &str) -> (std::rc::Rc<std::cell::RefCell<Laid>>, String) {
        use super::Fragment;
        use gpui::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedLine, ShapedRun, point};
        use std::{cell::RefCell, rc::Rc, sync::Arc};
        let shaped = |text: &str| {
            let mut line = ShapedLine::default();
            line.text = text.to_owned().into();
            *line = Arc::new(LineLayout {
                width: px(text.chars().count() as f32 * 10.),
                len: text.len(),
                runs: vec![ShapedRun {
                    font_id: FontId(0),
                    glyphs: text
                        .char_indices()
                        .enumerate()
                        .map(|(i, (index, _))| ShapedGlyph {
                            id: GlyphId(0),
                            position: point(px(i as f32 * 10.), px(0.)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                    rtl: false,
                }],
                ..Default::default()
            });
            line
        };
        let mut laid = Laid {
            lines: 1,
            ..Laid::default()
        };
        let mut text = String::new();
        let mut x = px(0.);
        for (piece, span) in dc_markdown::inline(content).iter().enumerate() {
            let alt = crate::ui::emoji_alt(&span.kind, &span.text);
            let (line, width, atom, label) = match alt {
                Some(alt) => (shaped(""), px(22.), alt.len(), alt),
                None => {
                    let line = shaped(&span.text);
                    let width = line.width;
                    (line, width, 0, span.text.clone())
                }
            };
            laid.fragments.push(Fragment {
                shaped: line,
                x,
                width,
                text_offset: if atom > 0 { width } else { px(0.) },
                line: 0,
                piece,
                start: text.len(),
                join_reversed: false,
                atom,
            });
            x += width;
            text.push_str(&label);
        }
        laid.width = x;
        (Rc::new(RefCell::new(laid)), text)
    }

    #[test]
    fn the_end_of_a_short_line_is_a_drag_endpoint_but_not_a_word_or_text_cursor() {
        use gpui::{CursorStyle, Hsla, point};
        let (layout, _) = emoji_line("hi ya");
        let mut layout = layout.borrow_mut();
        let height = px(22.);
        let p = |x, y| point(px(x), px(y));
        let mut pieces = [super::Piece {
            text: "hi ya".to_owned(),
            color: Hsla::black(),
            size: px(12.),
            font: gpui::font("gg sans"),
            underline: false,
            hover_underline: false,
            strike: false,
            boxed: None,
            hover: None,
            highlight: None,
            image: None,
            gradient: None,
            wiggle: None,
        }];
        assert_eq!(
            layout.selection_cursor(p(10., 11.), height, &pieces),
            Some(CursorStyle::IBeam)
        );
        assert_eq!(layout.word_hit(p(19., 11.), height), Some(1));
        assert_eq!(layout.word_hit(p(49., 11.), height), Some(4));
        for at in [
            p(50., 11.),
            p(730., 11.),
            p(15., 22.),
            p(-1., 11.),
            p(12., -1.),
        ] {
            assert_eq!(layout.selection_cursor(at, height, &pieces), None);
            assert_eq!(layout.word_hit(at, height), None);
        }
        assert_eq!(layout.index_at(p(730., 11.), height), 5);
        pieces[0].hover_underline = true;
        assert_eq!(
            layout.selection_cursor(p(15., 11.), height, &pieces),
            Some(CursorStyle::PointingHand)
        );
        // A different line can occupy the same x, even when the first is empty there.
        layout.fragments[0].x = px(720.);
        layout.fragments[0].line = 1;
        layout.lines = 2;
        assert_eq!(layout.word_hit(p(735., 11.), height), None);
        assert_eq!(layout.word_hit(p(718., 33.), height), None);
        assert_eq!(layout.word_hit(p(735., 33.), height), Some(1));
    }

    #[test]
    fn double_click_uses_the_glyph_not_the_next_caret_or_atom() {
        let (layout, _) = emoji_line("üç <:blob:1> ya");
        let layout = layout.borrow();
        let at = |x| layout.word_hit(gpui::point(px(x), px(11.)), px(22.));
        assert_eq!(at(19.), Some("ü".len()));
        assert_eq!(at(31.), Some("üç ".len()));
        assert_eq!(at(51.), Some("üç ".len()));
        assert_eq!(at(79.), Some("üç :blob: y".len()));
        assert_eq!(at(82.), None);
    }

    /// The selection of one emoji line, registered as the inline element registers it when painted.
    fn emoji_selection(
        content: &str,
    ) -> (Selection, std::rc::Rc<std::cell::RefCell<Laid>>, String) {
        use gpui::{Bounds, point, size};
        let (laid, text) = emoji_line(content);
        let mut selection = Selection::default();
        let width = laid.borrow().width;
        selection.register_block(
            (1, 0),
            Bounds::new(point(px(0.), px(0.)), size(width, px(22.))),
            px(22.),
            Some(laid.clone()),
            std::rc::Rc::new(text.clone()),
        );
        (selection, laid, text)
    }

    /// A drag from `from` to `to` (x positions on the line) and what it copies.
    fn drag_copy(content: &str, from: f32, to: f32) -> String {
        let (mut selection, laid, _) = emoji_selection(content);
        let at = |x: f32| Position {
            key: (1, 0),
            offset: laid.borrow().index_at(gpui::point(px(x), px(11.)), px(22.)),
        };
        selection.begin(at(from));
        selection.extend(at(to));
        selection.end();
        selection.selected_blocks_text()
    }

    /// Module 565645 draws a message emoji as an `<img>` whose `alt` is what Chromium copies: a unicode emoji as
    /// written, a custom one (animated too) as `:name:`, never the `<:name:id>` token.
    #[test]
    fn emoji_alt_is_what_the_official_img_carries() {
        let alt = |content: &str| {
            let spans = dc_markdown::inline(content);
            crate::ui::emoji_alt(&spans[0].kind, &spans[0].text)
        };
        assert_eq!(alt("\u{1f600}").as_deref(), Some("\u{1f600}"));
        assert_eq!(alt("<:blob:123>").as_deref(), Some(":blob:"));
        assert_eq!(alt("<a:party:456>").as_deref(), Some(":party:"));
        assert_eq!(alt("plain"), None);
    }

    /// A drag over a unicode emoji highlights and copies it whole; a drag that ends on its left half leaves it out,
    /// one that ends on its right half takes it.
    #[test]
    fn drag_copies_unicode_emoji() {
        // "a " is 20px, the emoji 20..42, " b" 42..62.
        let content = "a \u{1f600} b";
        assert_eq!(drag_copy(content, 0., 61.), "a \u{1f600} b");
        assert_eq!(drag_copy(content, 0., 36.), "a \u{1f600}");
        assert_eq!(drag_copy(content, 0., 26.), "a ");
        // Past the end of a line that ends on an emoji.
        assert_eq!(drag_copy("hi \u{1f600}", 0., 200.), "hi \u{1f600}");
    }

    /// Custom emoji, static and animated, copy as `:name:` in mixed text.
    #[test]
    fn drag_copies_custom_and_animated_emoji() {
        // "hi " 0..30, :blob: 30..52, " and " 52..102, :party: 102..124, "!" 124..134.
        let content = "hi <:blob:123> and <a:party:456>!";
        assert_eq!(drag_copy(content, 0., 134.), "hi :blob: and :party:!");
        assert_eq!(drag_copy(content, 45., 110.), " and ");
        assert_eq!(drag_copy(content, 35., 120.), ":blob: and :party:");
    }

    /// A selection that starts or ends on an emoji takes it whole from the half it starts on.
    #[test]
    fn selection_starting_or_ending_on_an_emoji() {
        let content = "x <:blob:1> y";
        // Starts on the left half of the emoji (20..42): the emoji is in.
        assert_eq!(drag_copy(content, 25., 62.), ":blob: y");
        // Starts on its right half: the emoji is out.
        assert_eq!(drag_copy(content, 38., 62.), " y");
        // Backwards, ending on its left half.
        assert_eq!(drag_copy(content, 62., 22.), ":blob: y");
        // Inside one emoji, from its left half to its right half.
        assert_eq!(drag_copy(content, 23., 40.), ":blob:");
    }

    /// An emoji-only (jumbo) message is the same pictures in a row: every one is selected and copied.
    #[test]
    fn jumbo_emoji_line_copies_every_emoji() {
        let content = "\u{1f600}<:blob:1><a:party:2>";
        assert!(dc_markdown::is_jumbo(&dc_markdown::inline(content)));
        assert_eq!(drag_copy(content, 0., 200.), "\u{1f600}:blob::party:");
        assert_eq!(drag_copy(content, 30., 200.), ":blob::party:");
        assert_eq!(drag_copy("\u{1f44b}", 0., 22.), "\u{1f44b}");
        assert_eq!(drag_copy("\u{1f44b}", 2., 8.), "");
    }

    /// A press and release on one spot of an emoji selects nothing, so its click still opens the popout; a release
    /// on the other half of the same emoji selects it and still clicks it, while a drag onto it from text does not.
    #[test]
    fn click_on_an_emoji_selects_nothing() {
        let (mut selection, laid, _) = emoji_selection("hi <:blob:1>");
        let offset = laid
            .borrow()
            .index_at(gpui::point(px(40.), px(11.)), px(22.));
        selection.begin(Position {
            key: (1, 0),
            offset,
        });
        selection.end();
        assert_eq!(selection.range(), None);

        let picture = laid
            .borrow()
            .atom_at(gpui::point(px(40.), px(11.)), px(22.));
        let at = |x: f32| Position {
            key: (1, 0),
            offset: laid.borrow().index_at(gpui::point(px(x), px(11.)), px(22.)),
        };
        selection.begin(at(33.));
        selection.extend(at(48.));
        selection.end();
        assert_eq!(selection.selected_blocks_text(), ":blob:");
        assert!(!super::selection_blocks_click(selection.range(), picture));
        selection.begin(at(5.));
        selection.extend(at(48.));
        selection.end();
        assert!(super::selection_blocks_click(selection.range(), picture));
    }

    /// A double click on an emoji selects that emoji; a word beside one stops at it. A triple click takes the line.
    #[test]
    fn double_and_triple_click_treat_an_emoji_as_one_word() {
        let (mut selection, laid, _) = emoji_selection("go!<:blob:1>now");
        // "go!" 0..30, :blob: 30..52, "now" 52..82.
        let (start, _) = laid
            .borrow()
            .atom_at(gpui::point(px(48.), px(11.)), px(22.))
            .expect("emoji under the pointer");
        selection.begin_word(Position {
            key: (1, 0),
            offset: start,
        });
        selection.end();
        assert_eq!(selection.selected_blocks_text(), ":blob:");
        // On the "!", the punctuation run stops at the emoji's colon.
        selection.begin_word(Position {
            key: (1, 0),
            offset: 2,
        });
        selection.end();
        assert_eq!(selection.selected_blocks_text(), "!");
        // On "now", the word does not reach back into the emoji.
        selection.begin_word(Position {
            key: (1, 0),
            offset: "go!:blob:".len() + 1,
        });
        selection.end();
        assert_eq!(selection.selected_blocks_text(), "now");
        selection.begin_block(Position {
            key: (1, 0),
            offset: 0,
        });
        selection.end();
        assert_eq!(selection.selected_blocks_text(), "go!:blob:now");
    }

    /// An end that falls inside an emoji's text moves out of it, so a copy never cuts `:name:` apart.
    #[test]
    fn range_inside_an_emoji_snaps_to_the_whole_emoji() {
        use super::{snap_to_atoms, word_range_with_atoms};
        let atoms = [(3, 9)];
        assert_eq!(snap_to_atoms((5, 7), &atoms), (3, 9));
        assert_eq!(snap_to_atoms((0, 4), &atoms), (0, 9));
        assert_eq!(snap_to_atoms((8, 12), &atoms), (3, 12));
        assert_eq!(snap_to_atoms((3, 9), &atoms), (3, 9));
        assert_eq!(snap_to_atoms((0, 3), &atoms), (0, 3));
        // Past the end of a line ending on an emoji, the word is the emoji.
        assert_eq!(word_range_with_atoms("ab:blob:", 8, &[(2, 8)]), (2, 8));

        let (mut selection, _, text) = emoji_selection("a <:blob:1> b");
        selection.select_range(
            Position {
                key: (1, 0),
                offset: 4,
            },
            Position {
                key: (1, 0),
                offset: text.len(),
            },
        );
        assert_eq!(selection.selected_blocks_text(), ":blob: b");
    }
}

#[cfg(test)]
mod known_lines_tests {
    use super::*;

    /// The rooms a flex layout asks for, in any order: the block always holds the lines of the room asked last, as
    /// when they are worked out every time, and a room among the last two is not worked out again.
    #[test]
    fn a_room_asked_again_is_not_laid_out_again() {
        let lines_in = |room: Room| Laid {
            lines: room.0.map_or(1, |width| (900. / f32::from(width)) as usize),
            width: room.0.unwrap_or(px(900.)) + room.1,
            ..Laid::default()
        };
        let widths = [None, Some(px(100.)), Some(px(300.)), Some(px(450.))];
        let mut seed = 0x9e37_79b9_u32;
        let mut known = KnownLines::default();
        let mut laid = Laid::default();
        let (mut asked, mut worked_out) = (Vec::new(), 0);
        for _ in 0..4000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let room = (widths[seed as usize % 4], px((seed >> 8 & 1) as f32 * 40.));
            let expect_known = asked.iter().rev().take(2).any(|last| *last == room);
            let before = worked_out;
            known.lay(&mut laid, Some(room), || {
                worked_out += 1;
                lines_in(room)
            });
            assert_eq!(worked_out == before, expect_known, "{room:?} after {asked:?}");
            let plain = lines_in(room);
            assert_eq!((laid.lines, laid.width), (plain.lines, plain.width));
            asked.retain(|last| *last != room);
            asked.push(room);
        }
        // Lines that depend on more than the room are worked out each time, and not taken for known ones after.
        let room = (Some(px(100.)), px(0.));
        for _ in 0..2 {
            let before = worked_out;
            known.lay(&mut laid, None, || {
                worked_out += 1;
                Laid::default()
            });
            assert_eq!(worked_out, before + 1);
        }
        known.lay(&mut laid, Some(room), || lines_in(room));
        assert_eq!(laid.lines, 9);
    }
}
