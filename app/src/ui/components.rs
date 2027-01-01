//! What a bot or an app shows under a message: buttons, selects, sections, text, thumbnails, galleries, files,
//! separators and containers (the component renderers of module 232430, the visual state of 911408).
//!
//! Every value is read from the pinned stylesheet; the class it comes from is named beside it. There is no official
//! golden of a components message, so nothing here has a parity id yet.
//!
//! * Button (`button_9OQtot`, size small): 1px border, radius 8, 14/16 medium, 32 high, 60 wide at least, content
//!   padding `calc(4 - 1)` by `calc(12 - 1)`.
//! * Select (`select_VXPAMp`, `select_uFkqU2`): 400 wide, 40 high at least, radius 8 like the other design-system
//!   select, a list under it that shows five options.
//! * Section (`section_5m-AKz`): text children left, the accessory right at no more than half the width less 12.
//! * Container (`container_rc97-L`): `--background-surface-high`, 1px `--border-subtle`, radius 8, padding 16, gap 8,
//!   a 4px accent bar on the start side.

use super::keyboard::{Layer, focusable, outside};
use super::motion::{self, Transitions as _};
use super::{Root, color, hsla, icon};
use crate::editor::Editor;
use dc_state::components::{
    self as model, ButtonStyle, Component, ComponentEmoji, EntityKind, GalleryItem, Media, Select,
};
use dc_state::interactions::{Chosen, Kind as InteractionKind, State as InteractionState};
use dc_state::{Id, Message};
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Entity, FontWeight, IntoElement,
    SharedString, Subscription, deferred, div, img, prelude::*, px, relative,
};
use std::time::Duration;

/// The select whose list is open.
pub(super) struct OpenSelect {
    pub message: Id,
    pub component: String,
    /// What is picked while a multi select is open; applied when it closes.
    pub draft: Vec<(String, String)>,
    /// The values the select held when it opened.
    pub initial: Vec<String>,
    /// The search field of an entity select.
    pub search: Option<Entity<Editor>>,
    pub _event: Option<Subscription>,
}

#[derive(Default)]
pub(super) struct State {
    pub open: Option<OpenSelect>,
    /// The spoilers opened by a click, by message and [`spoiler_key`]. The official wrapper (module 302031 `_`) keeps
    /// `visible` per item and a spoiler only ever opens (`removeObscurity`): there is no way back.
    pub revealed: std::collections::HashSet<(Id, String)>,
    /// Set while the children of a hidden spoiler container draw: nothing in it takes a press or the keyboard
    /// (`pointer-events: none` of `isHidden_rc97-L`, `inert` of `spoilerInnerContainer`).
    pub inert: std::cell::Cell<bool>,
}

/// Which spoiler of a message a reveal belongs to: the component's id, and the item's place in a gallery.
pub(super) fn spoiler_key(component: &str, item: Option<usize>) -> String {
    match item {
        Some(index) => format!("{component}#{index}"),
        None => component.to_owned(),
    }
}

/// Whether a component marked `spoiler` draws covered: module 302031 shows the content when the channel's
/// `Bs` context says so (`m || u || !l`; module 891522 provides 863439 `A` of "Show spoiler content": Always, or If
/// moderator for someone with Manage Messages), or once this item was clicked open.
pub(super) fn spoiler_hidden(
    revealed: &std::collections::HashSet<(Id, String)>,
    message: Id,
    key: &str,
    spoilers_shown: bool,
) -> bool {
    !spoilers_shown && !revealed.contains(&(message, key.to_owned()))
}

/// A thing of the entity lists: its value (an id), its label, and what picture goes with it.
#[derive(Clone)]
pub(super) struct Entity_ {
    pub value: String,
    pub label: String,
    pub avatar: Option<(String, String)>,
}

/// Every top-level component drawn under a message: its own, then those of its link embeds.
pub(super) fn drawn(message: &Message) -> impl Iterator<Item = &Component> {
    message
        .extra
        .components
        .iter()
        .chain(message.embeds.iter().flat_map(embed_components))
}

/// The components a link embed is drawn from (`Auw.COMPONENTS` in module 679636), none for every other embed.
pub(super) fn embed_components(embed: &dc_state::Embed) -> &[Component] {
    if embed.kind == "components" {
        &embed.components
    } else {
        &[]
    }
}

pub(super) fn wanted(
    message: &Message,
    animate_emoji: bool,
    checkpoint_cards_enabled: bool,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for component in drawn(message) {
        collect_wanted_in(message.id, component, false, checkpoint_cards_enabled, &mut out);
        emoji_wanted_in(component, animate_emoji, &mut out);
    }
    out
}

/// The emoji of the buttons and select options of `component` and the components in it.
fn emoji_wanted_in(component: &Component, animate: bool, out: &mut Vec<(String, String)>) {
    match component {
        Component::ActionRow { components, .. } | Component::Container { components, .. } => {
            for inner in components {
                emoji_wanted_in(inner, animate, out);
            }
        }
        Component::Section {
            components,
            accessory,
            ..
        } => {
            for inner in components {
                emoji_wanted_in(inner, animate, out);
            }
            emoji_wanted_in(accessory, animate, out);
        }
        Component::Button {
            emoji: Some(emoji), ..
        } => out.extend(emoji_picture(emoji, animate)),
        Component::Select(select) => out.extend(
            select
                .options
                .iter()
                .filter_map(|option| emoji_picture(option.emoji.as_ref()?, animate)),
        ),
        _ => {}
    }
}

/// The SKUs of the message's Premium buttons (a forward's included), each read once for its label (module 232430 `D`).
pub(super) fn premium_skus(message: &Message) -> Vec<Id> {
    fn walk(component: &Component, out: &mut Vec<Id>) {
        match component {
            Component::Button {
                style: ButtonStyle::Premium,
                sku_id: Some(sku),
                ..
            } => out.push(*sku),
            Component::ActionRow { components, .. } | Component::Container { components, .. } => {
                components.iter().for_each(|inner| walk(inner, out));
            }
            Component::Section {
                components,
                accessory,
                ..
            } => {
                components.iter().for_each(|inner| walk(inner, out));
                walk(accessory, out);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for component in drawn(message) {
        walk(component, &mut out);
    }
    if let Some(copy) = message.forwarded_copy() {
        for component in drawn(&copy) {
            walk(component, &mut out);
        }
    }
    out
}

pub(super) fn media_key(message: Id, component: &str, index: usize) -> String {
    format!("comp:{message}:{component}:{index}")
}

/// The picture of a button's or an option's emoji, its key and address: the moving file of an animated one while
/// "Play animated emoji" is on (565645 `Emoji` of 713235: `animated: y && shouldAnimate`).
fn emoji_picture(emoji: &ComponentEmoji, animate: bool) -> Option<(String, String)> {
    if let Some(id) = emoji.id {
        return Some(if emoji.animated && animate {
            (
                format!("custom-animated:{id}"),
                format!("https://cdn.discordapp.com/emojis/{id}.webp?size=96&animated=true"),
            )
        } else {
            (
                format!("custom:{id}"),
                format!("https://cdn.discordapp.com/emojis/{id}.webp?size=96"),
            )
        });
    }
    let name = emoji.name.as_ref()?;
    let file = dc_tokens::emoji_file(name)?;
    Some((
        format!("emoji:{name}"),
        format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN),
    ))
}

fn collect_wanted_in(
    message: Id,
    component: &Component,
    inside_container: bool,
    checkpoint_cards_enabled: bool,
    out: &mut Vec<(String, String)>,
) {
    match component {
        Component::ActionRow { components, .. } => {
            for inner in components {
                collect_wanted_in(message, inner, inside_container, checkpoint_cards_enabled, out);
            }
        }
        Component::Container { components, .. } => {
            for inner in components {
                collect_wanted_in(message, inner, true, checkpoint_cards_enabled, out);
            }
        }
        Component::Section {
            components,
            accessory,
            ..
        } => {
            for inner in components {
                collect_wanted_in(message, inner, inside_container, checkpoint_cards_enabled, out);
            }
            collect_wanted_in(message, accessory, inside_container, checkpoint_cards_enabled, out);
        }
        Component::File { file, name, .. } => {
            let title = name
                .clone()
                .unwrap_or_else(|| file.url.rsplit('/').next().unwrap_or("file").to_owned());
            let kind = super::uploads::file_kind(&title, None);
            out.push((
                super::uploads::kind_icon_key(kind),
                super::uploads::kind_icon_url(kind),
            ));
        }
        Component::Thumbnail { id, media, .. } => {
            out.push((
                media_key(message, id, 0),
                super::media_image::scaled_image_url(
                    media.source(),
                    media.is_animated(),
                    THUMBNAIL as u32,
                    THUMBNAIL as u32,
                ),
            ));
        }
        Component::MediaGallery { id, items } => {
            for (index, item) in items.iter().enumerate() {
                out.push((
                    media_key(message, id, index),
                    gallery_media_url(items.len(), index, &item.media, inside_container),
                ));
            }
        }
        Component::CheckpointCard { data, .. } => {
            out.extend(Root::checkpoint_card_wanted_images(data, checkpoint_cards_enabled));
        }
        _ => {}
    }
}

/// Thumbnail: 85 by 85 (`custom-...` of module 232430's `nj`).
const THUMBNAIL: f64 = 85.;
/// The widest a V2 message gets: `min(600px, 100%)` (`container_uEFz2z` with the V2 modifier, `243794.css`).
const V2_WIDTH: f32 = 600.;
/// `container_rc97-L` (`243794.css`): 16px padding + 1px border on both horizontal edges.
const V2_CONTAINER_INSET: f32 = 34.;
/// Loose V2 component max width (`v2-bare-p0`).
const V2_LOOSE_MAX: f32 = 516.;
/// `394839` `I` default `maxHeight` and `267387.css` `.oneByOneGrid_idVBIj { max-height: 350px }`.
const SINGLE_GALLERY_MAX_HEIGHT: f32 = 350.;
/// `267387.css` `.oneByOneGridMosaic_idVBIj { max-height: 280px; width: 100% }`.
const MOSAIC_FULL_ROW_MAX_HEIGHT: f32 = 280.;

/// Maximum horizontal width available to a `MediaGallery` inside or outside a `Container`.
fn gallery_max_width(inside_container: bool, available_content_width: f32) -> f32 {
    if inside_container {
        (V2_WIDTH.min(available_content_width) - V2_CONTAINER_INSET).max(1.)
    } else {
        V2_LOOSE_MAX.min(available_content_width).max(1.)
    }
}

fn encoded_image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|&(w, h)| w > 0 && h > 0)
}

/// Single-item gallery size (`394839` `g` with `isSingleImage: true`, `251843` `Uj`, `267387.css`
/// `.oneByOneGrid_idVBIj`): fits proportionally into `max_width` x 350 without upscaling.
fn single_gallery_size(
    media_width: u32,
    media_height: u32,
    decoded: Option<(u32, u32)>,
    max_width: f32,
) -> (f32, f32) {
    let dims = if media_width > 0 && media_height > 0 {
        Some((media_width, media_height))
    } else {
        decoded.filter(|&(w, h)| w > 0 && h > 0)
    };
    let Some((w, h)) = dims else {
        let side = 256f32.min(max_width).max(1.);
        return (side, side);
    };
    let (fit_w, fit_h) = dc_state::fit_rounded(
        f64::from(w),
        f64::from(h),
        f64::from(max_width),
        f64::from(SINGLE_GALLERY_MAX_HEIGHT),
        0.,
        0.,
    );
    ((fit_w as f32).max(1.), (fit_h as f32).max(1.))
}

/// Full-width leading tile of a 5+ gallery with `count % 3 == 1` (`394839` `g` with `isSingleImage: false`,
/// `267387.css` `.oneByOneGridMosaic_idVBIj { max-height: 280px; width: 100% }`).
fn mosaic_full_row_size(
    media_width: u32,
    media_height: u32,
    decoded: Option<(u32, u32)>,
    width: f32,
) -> (f32, f32) {
    let dims = if media_width > 0 && media_height > 0 {
        Some((media_width, media_height))
    } else {
        decoded.filter(|&(w, h)| w > 0 && h > 0)
    };
    let height = dims.map_or(MOSAIC_FULL_ROW_MAX_HEIGHT, |(w, h)| {
        (width * h as f32 / w as f32)
            .round()
            .clamp(1., MOSAIC_FULL_ROW_MAX_HEIGHT)
    });
    (width, height)
}

/// Cell dimensions for one tile of a multi-item gallery (`count >= 2`, `394839`).
fn mosaic_tile_size(count: usize, index: usize, media: &Media, width: f32) -> (f32, f32) {
    let half = ((width - 4.) / 2.).round();
    match count {
        2 => (half, half),
        3 => {
            let large = 2. * (width - 4.) / 3.;
            if index == 0 {
                (large, large)
            } else {
                (width - 4. - large, (large - 4.) / 2.)
            }
        }
        4 => (half, 173.),
        _ => match count % 3 {
            1 if index == 0 => mosaic_full_row_size(media.width, media.height, None, width),
            2 if index < 2 => (half, half),
            _ => {
                let third = ((width - 8.) / 3.).round();
                (third, third)
            }
        },
    }
}

/// Fetch URL for a gallery item (`394839` + `619517` + `776231` `AE`): single images request their proportional
/// fitted size (or the source verbatim when dimensions are missing) so Discord's media proxy never crops them to a
/// square; multi-item mosaic tiles request their cell proportions.
fn gallery_media_url(count: usize, index: usize, media: &Media, inside_container: bool) -> String {
    let max_width = gallery_max_width(inside_container, V2_WIDTH);
    if count == 1 {
        if media.width == 0 || media.height == 0 {
            return media.source().to_owned();
        }
        let (w, h) = single_gallery_size(media.width, media.height, None, max_width);
        return super::media_image::scaled_image_url(
            media.source(),
            media.is_animated(),
            w.round().max(1.) as u32,
            h.round().max(1.) as u32,
        );
    }
    let (w, h) = mosaic_tile_size(count, index, media, max_width);
    super::media_image::scaled_image_url(
        media.source(),
        media.is_animated(),
        w.round().max(1.) as u32,
        h.round().max(1.) as u32,
    )
}

/// The three dots of a pending interaction (`594808`): 7px circles 1.75 apart whose radius runs 0.8 to 1 of 3.5 and
/// whose opacity runs 0.3 to 1 on a triangle wave, 1200ms a cycle, each dot a quarter cycle behind the one before.
pub(super) fn dots(key: &str, tint: &'static str) -> AnyElement {
    let dot = |index: usize| {
        let name = SharedString::from(format!("{key}-dot-{index}"));
        div()
            .size(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .rounded_full()
                    .bg(color(tint))
                    .size(px(7.))
                    .with_animation(
                        name,
                        Animation::new(Duration::from_millis(1200)).repeat(),
                        move |element, delta| {
                            let cycle = (delta - 0.25 * index as f32).rem_euclid(1.);
                            let wave = 1. - (2. * cycle - 1.).abs();
                            let size = 7. * (0.8 + 0.2 * wave);
                            element.size(px(size)).opacity(0.3 + 0.7 * wave)
                        },
                    ),
            )
    };
    div()
        .flex()
        .items_center()
        .gap(px(1.75))
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
        .into_any_element()
}

/// What a button looks like in each state: background, hover, pressed, border, text.
struct Look {
    background: &'static str,
    hover: &'static str,
    active: &'static str,
    border: &'static str,
    text: &'static str,
}

fn look(style: ButtonStyle) -> Look {
    match style {
        // `colorBrand`: primary and premium.
        ButtonStyle::Primary | ButtonStyle::Premium => Look {
            background: "--control-primary-background-default",
            hover: "--control-primary-background-hover",
            active: "--control-primary-background-active",
            border: "--control-primary-border-default",
            text: "--control-primary-text-default",
        },
        // `colorGreen`.
        ButtonStyle::Success => Look {
            background: "--control-connected-background-default",
            hover: "--control-connected-background-hover",
            active: "--control-connected-background-active",
            border: "--control-connected-border-default",
            text: "--white",
        },
        // `colorRed`.
        ButtonStyle::Destructive => Look {
            background: "--control-critical-primary-background-default",
            hover: "--control-critical-primary-background-hover",
            active: "--control-critical-primary-background-active",
            border: "--control-critical-primary-border-default",
            text: "--white",
        },
        // Secondary, and a link button (which is a secondary one with a launch icon).
        ButtonStyle::Secondary | ButtonStyle::Link => Look {
            background: "--control-secondary-background-default",
            hover: "--control-secondary-background-hover",
            active: "--control-secondary-background-active",
            border: "--border-muted",
            text: "--control-secondary-text-default",
        },
    }
}

/// The state a component draws in (module 911408).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Visual {
    Normal,
    Loading,
    Disabled,
}

#[derive(Clone, Copy)]
enum PictureMenu {
    MessageMedia { video: bool },
    StandaloneImage,
}

pub(super) fn is_video_media(media: &dc_state::components::Media) -> bool {
    if media
        .content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("video/"))
    {
        return true;
    }
    let path = media.url.split(['?', '#']).next().unwrap_or_default();
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".mp4") || lower.ends_with(".webm") || lower.ends_with(".mov")
}

impl Root {
    /// The components of a message, or nothing.
    pub(super) fn message_components(
        &self,
        message: &Message,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let v2 = message.flags & model::FLAG_IS_COMPONENTS_V2 != 0;
        self.component_list(message, &message.extra.components, v2, cx)
    }

    /// The body of a link embed made of components (`aG` in module 679636): the layout list of a message. Its links
    /// work; a control that would call the app does not.
    pub(super) fn embed_component_list(
        &self,
        message: &Message,
        components: &[Component],
        covered: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let was_inert = self
            .components
            .inert
            .replace(covered || self.components.inert.get());
        let list = self.component_list(message, components, true, cx);
        self.components.inert.set(was_inert);
        list
    }

    fn component_list(
        &self,
        message: &Message,
        components: &[Component],
        v2: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if components.is_empty() {
            return None;
        }
        let v2_max = V2_WIDTH.min(self.effective_content_width());
        let parts: Vec<AnyElement> = components
            .iter()
            .map(|component| {
                let part = self.component(message, component, false, cx);
                // Dump: a loose V2 component is at most 516 wide, a container 528.
                if v2 && !matches!(component, Component::Container { .. }) {
                    div()
                        .flex()
                        .flex_col()
                        .max_w(px(V2_LOOSE_MAX.min(v2_max)))
                        .child(part)
                        .into_any_element()
                } else {
                    part
                }
            })
            .collect();
        // `243794.css` `.container_uEFz2z.isComponentsV2_uEFz2z`: `width: fit-content; max-width: min(600px, 100%);
        // align-items: stretch; row-gap: 8px;`. Classic `.container_uEFz2z` is `width: 100%; row-gap: 6px;`.
        let list = div()
            .flex()
            .flex_col()
            .when(!v2, |this| this.w_full())
            .when(v2, |this| this.flex_none().max_w(px(v2_max)))
            .gap(px(if v2 { 8. } else { 6. }))
            .children(parts);
        Some(if v2 {
            div().flex().child(list).into_any_element()
        } else {
            list.into_any_element()
        })
    }

    /// How a component of this message draws: the pressed one loads, every other control waits.
    fn visual(&self, message: &Message, component: &Component) -> Visual {
        // `shouldDisableInteractiveComponents` of a link embed.
        if component.in_embed() && component.is_interactive() {
            return Visual::Disabled;
        }
        let Some(interaction) = self.stores.interactions.for_message(message.id) else {
            return Visual::Normal;
        };
        if interaction.state == InteractionState::Failed {
            return Visual::Normal;
        }
        if let InteractionKind::Component { component_id } = &interaction.kind
            && component_id == component.id()
        {
            return Visual::Loading;
        }
        if component.is_interactive() {
            Visual::Disabled
        } else {
            Visual::Normal
        }
    }

    /// The error text a failed press leaves under the row that holds the pressed component.
    fn failed_under(&self, message: &Message, holds: &[&Component]) -> Option<AnyElement> {
        let interaction = self.stores.interactions.for_message(message.id)?;
        if interaction.state != InteractionState::Failed {
            return None;
        }
        let InteractionKind::Component { component_id } = &interaction.kind else {
            return None;
        };
        holds
            .iter()
            .any(|component| component.contains(component_id))
            .then(|| {
                super::interaction_flow::failure_line(
                    interaction.error_message.as_deref(),
                    interaction.reason_code,
                )
            })
    }

    fn component(
        &self,
        message: &Message,
        component: &Component,
        inside_container: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match component {
            Component::ActionRow { components, .. } => {
                let held: Vec<&Component> = components.iter().collect();
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div().flex().flex_wrap().gap(px(8.)).children(
                            components
                                .iter()
                                .map(|inner| self.component(message, inner, inside_container, cx)),
                        ),
                    )
                    .children(
                        self.failed_under(message, &held)
                            .map(|line| div().my(px(4.)).child(line)),
                    )
                    .into_any_element()
            }
            Component::Button {
                id,
                custom_id,
                style,
                label,
                emoji,
                url,
                disabled,
                ..
            } => self.button(
                message,
                component,
                id,
                custom_id.as_deref(),
                *style,
                label.as_deref(),
                emoji.as_ref(),
                url.as_deref(),
                *disabled,
                cx,
            ),
            Component::Select(select) => self.component_select(message, component, select, cx),
            Component::TextInput(_)
            | Component::Label { .. }
            | Component::FileUpload(_)
            | Component::RadioGroup(_)
            | Component::CheckboxGroup(_)
            | Component::Checkbox(_) => {
                // These belong to a modal; in a message the official renderer shows its placeholder.
                self.unsupported()
            }
            Component::CheckpointCard { id, data } => {
                // Module 713235 (`tm`): V2025 (`version == 0`) always renders; V2026 (`version == 1`) is strictly
                // gated by `2026-09-build-a-bear-cards` (`142617.Hd`); any other version falls back to unsupported.
                let version = data["version"].as_u64();
                if !super::checkpoint::card_version_allowed(version, self.checkpoint_cards_enabled())
                {
                    self.unsupported()
                } else if version == Some(0) {
                    self.render_checkpoint_card_v2025(data, cx)
                } else {
                    self.render_checkpoint_card_component(message.id, id, data, cx)
                }
            }
            Component::Section {
                components,
                accessory,
                ..
            } => {
                let held: Vec<&Component> = std::iter::once(accessory.as_ref()).collect();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    // `verticallyCenterAlign_5m-AKz`: beside a button the text centers on it.
                                    .when(
                                        !matches!(accessory.as_ref(), Component::Thumbnail { .. }),
                                        |this| this.justify_center(),
                                    )
                                    .children(components.iter().map(|inner| {
                                        self.component(message, inner, inside_container, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .min_w(px(0.))
                                    .max_w(relative(0.5))
                                    .child(self.component(
                                        message,
                                        accessory,
                                        inside_container,
                                        cx,
                                    )),
                            ),
                    )
                    .children(self.failed_under(message, &held))
                    .into_any_element()
            }
            Component::TextDisplay { id, content } => {
                self.text_display(message, id, content, inside_container)
            }
            Component::Thumbnail {
                id,
                media,
                description,
                spoiler,
            } => {
                // `nZ` of module 232430: a spoiler thumbnail sits in the attachment ObscureWrapper.
                let hidden = *spoiler && self.component_spoiler_hidden(message.id, id);
                let picture = self.picture_with_kind(
                    message,
                    id,
                    (0, media),
                    (THUMBNAIL as f32, THUMBNAIL as f32, true),
                    [8.; 4],
                    description.as_deref(),
                    is_video_media(media),
                    hidden,
                    PictureMenu::StandaloneImage,
                    cx,
                );
                self.spoiler_wrapped(message.id, id, hidden, (true, true), picture, cx)
            }
            Component::MediaGallery { id, items } => {
                self.gallery(message, id, items, inside_container, cx)
            }
            Component::File {
                id,
                file,
                name,
                size,
                spoiler,
            } => {
                // `np` of module 232430: the card is drawn at `opacity: 0` under the cover (`fileHidden_aMNXbv`).
                let hidden = *spoiler && self.component_spoiler_hidden(message.id, id);
                let card = self.file_component(message, file, name.as_deref(), *size, hidden, cx);
                self.spoiler_wrapped(message.id, id, hidden, (false, true), card, cx)
            }
            Component::Separator { divider, large, .. } => div()
                .w_full()
                .when(*large, |this| this.my(px(8.)))
                .when(*divider, |this| {
                    this.border_b_1()
                        .border_color(color("--background-mod-strong"))
                })
                .into_any_element(),
            Component::Container {
                id,
                accent_color,
                components,
                spoiler,
            } => {
                // `lx` of module 232430: an empty container draws nothing; a spoiler one is blurred under the cover
                // (`isHidden_rc97-L`) and nothing in it can be used.
                if components.is_empty() {
                    return div().into_any_element();
                }
                let hidden = *spoiler && self.component_spoiler_hidden(message.id, id);
                let was_inert = self
                    .components
                    .inert
                    .replace(hidden || self.components.inert.get());
                let accent = *accent_color;
                let body = div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .overflow_hidden()
                    .rounded(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color(crate::ui::settings::client_theme::card_fill()))
                    .when_some(accent, |this, accent| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .h_full()
                                .w(px(4.))
                                .bg(gpui::rgb(accent)),
                        )
                    })
                    .children(
                        components
                            .iter()
                            .map(|inner| self.component(message, inner, true, cx)),
                    )
                    .into_any_element();
                self.components.inert.set(was_inert);
                self.spoiler_wrapped(message.id, id, hidden, (true, false), body, cx)
            }
        }
    }

    /// `true` while a spoiler component of this message is still covered (see [`spoiler_hidden`]); RevealAllSpoilers
    /// (not in the pinned client) opens every one of a message it opened.
    fn component_spoiler_hidden(&self, message: Id, key: &str) -> bool {
        spoiler_hidden(
            &self.components.revealed,
            message,
            key,
            self.spoilers_shown()
                || super::plugin_hooks::all_spoilers_revealed(&self.revealed, message),
        )
    }

    /// The attachment ObscureWrapper around a component (module 302031, reason SPOILER): the content under the
    /// cover, which opens it on a click and is gone afterwards. The content is drawn in the same frame as its cover,
    /// so a spoiler is never seen uncovered.
    fn spoiler_wrapped(
        &self,
        message: Id,
        key: &str,
        hidden: bool,
        (blur, fit): (bool, bool),
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !hidden {
            return content;
        }
        let reveal = (message, key.to_owned());
        div()
            .relative()
            .flex()
            .flex_col()
            .when(fit, |this| this.self_start())
            .rounded(px(crate::ui::theme_radius(8.)))
            .overflow_hidden()
            .bg(color("--spoiler-hidden-background"))
            .child(content)
            .child(
                super::media_image::spoiler_cover(&format!("comp-spoiler-{message}-{key}"), blur)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.components.revealed.insert(reveal.clone());
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// `nJ`: what a component the client does not know is drawn as.
    fn unsupported(&self) -> AnyElement {
        div()
            .text_size(px(14.))
            .line_height(px(18.))
            .text_color(color("--text-muted"))
            .child(dc_intl::tr("Please update Discord to view this message"))
            .into_any_element()
    }

    fn text_display(
        &self,
        message: &Message,
        id: &str,
        content: &str,
        inside_container: bool,
    ) -> AnyElement {
        let key = (
            message.id,
            40_000 + id.bytes().map(u32::from).sum::<u32>() % 5000 * 16,
        );
        // Inside a container the text is `reduced` (14/19.25), outside it 16/22 (dumps of v2-container-p0 and
        // v2-bare-p0: the text display is 27.5 + 8 + 19.25, respectively 27.5 + 8 + 22, tall). gpui rounds a measured
        // text leaf UP to a whole pixel (taffy.rs), so a 19.25 line became 20 and the message drifted; the line
        // box is therefore given its exact height and the text inside it a whole-pixel line.
        let (size, line, box_height) = if inside_container {
            (14., 19., 19.25)
        } else {
            (16., 22., 22.)
        };
        let paragraph = |text: &str, block_key: (u64, u32)| {
            div()
                .min_h(px(box_height))
                .child(self.embed_text_sized(text, block_key, size, line))
                .into_any_element()
        };
        let mut parts: Vec<AnyElement> = Vec::new();
        let mut rest = String::new();
        // Each heading and each block of a paragraph gets its own key in the display's range; a paragraph has at
        // most one block a line.
        let mut next_key = key.1;
        let mut take_keys = |count: usize| {
            let block_key = (key.0, next_key);
            next_key += count.max(1) as u32;
            block_key
        };
        let mut lines = content.lines().peekable();
        while let Some(text_line) = lines.next() {
            // The markup CSS (`.markup h1/h2/h3`): 24/33, 20/27.5, 16/22 bold, 16 above (none on the first
            // block of a text display) and 8 below. A text display is parsed as a message (`nW` of module 232430), so
            // a heading holds emoji, mentions and emphasis too.
            let heading = [("### ", 16., 22.), ("## ", 20., 27.5), ("# ", 24., 33.)]
                .into_iter()
                .find_map(|(prefix, size, line_height)| {
                    text_line
                        .strip_prefix(prefix)
                        .map(|text| (text, size, line_height))
                });
            if let Some((heading, size, line_height)) = heading {
                let first = parts.is_empty() && rest.is_empty();
                if !rest.is_empty() {
                    let block_key = take_keys(rest.lines().count());
                    parts.push(paragraph(&std::mem::take(&mut rest), block_key));
                }
                let heading_spans = dc_markdown::inline(heading);
                let plain_short = heading_spans
                    .iter()
                    .all(|span| span.kind == dc_markdown::Kind::Text)
                    && heading.len() < 36;
                let heading_key = take_keys(1);
                let strong = self
                    .official_text
                    .get()
                    .map_or_else(|| hsla("--text-strong"), gpui::Hsla::from);
                parts.push(
                    div()
                        .when(plain_short, |this| this.h(px(line_height)))
                        .when(!first, |this| this.mt(px(16.)))
                        .when(lines.peek().is_some(), |this| this.mb(px(8.)))
                        .child(self.embed_inline_block(
                            &heading_spans,
                            strong,
                            size,
                            700.,
                            line_height,
                            heading_key,
                        ))
                        .into_any_element(),
                );
            } else {
                if !rest.is_empty() {
                    rest.push('\n');
                }
                rest.push_str(text_line);
            }
        }
        if !rest.is_empty() {
            let block_key = take_keys(rest.lines().count());
            parts.push(paragraph(&rest, block_key));
        }
        div().flex().flex_col().children(parts).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn picture_with_kind(
        &self,
        message: &Message,
        id: &str,
        (index, media): (usize, &dc_state::components::Media),
        (width, height, cover): (f32, f32, bool),
        corners: [f32; 4],
        description: Option<&str>,
        video: bool,
        obscured: bool,
        menu_kind: PictureMenu,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let url = Some(media.url.as_str());
        let key = media_key(message.id, id, index);
        let shown = self.images.get(&key).cloned();
        let moving = shown
            .as_deref()
            .is_some_and(|picture| super::gif_tiles::animated(picture.bytes()));
        let ready = shown.is_some()
            && (!moving || obscured || self.media_tile_ready(shown.as_deref(), &key, true));
        let broken = moving && self.media_tile_broken(shown.as_deref(), &key);
        let loading = !obscured && !ready && !broken && !self.image_has_failed(&key);
        let layer = self.picture_loading(&key, loading, media.placeholder.as_deref(), corners, cx);
        let [tl, tr, br, bl] = corners.map(px);
        let interactive = !obscured && !self.components.inert.get() && url.is_some();
        let alt = interactive
            .then(|| self.alt_text_overlay_for(format!("comp-alt-{key}"), description, cx))
            .flatten();
        // A right press on a gallery tile opens the message's menu with this media item (module 232430 `nP` calls
        // `getOnMediaItemContextMenu`, built by `VL` of module 21299 for any message but an ephemeral one); module
        // 761304 then adds the image/video and link groups.
        // A Thumbnail (module 232430 `nZ`) falls through to the standalone Image Actions menu (module 177079).
        let menu = match menu_kind {
            PictureMenu::MessageMedia { .. } => url
                .filter(|_| message.flags & (1 << 6) == 0)
                .map(str::to_owned),
            PictureMenu::StandaloneImage => url.filter(|u| !u.is_empty()).map(str::to_owned),
        };
        let weak = self.weak.clone();
        let clicked = message.clone();
        let (open_key, tile_key) = (key.clone(), key.clone());
        div()
            .id(SharedString::from(format!("comp-media-{key}")))
            .relative()
            .overflow_hidden()
            .when(interactive, |this| {
                let probe = self.anchor_probe(super::lightbox::source_key(&key));
                let (hover_msg, hover_key, press_msg, press_key) = (
                    clicked.clone(),
                    open_key.clone(),
                    clicked.clone(),
                    open_key.clone(),
                );
                this.cursor_pointer()
                    .child(probe)
                    .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                        if moving {
                            this.media_hover(&hover_key, *inside, cx);
                        }
                        if *inside {
                            this.preload_lightbox_item(&hover_msg, &hover_key);
                        }
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, _| {
                            this.preload_lightbox_item(&press_msg, &press_key);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_lightbox(&clicked, &open_key, cx);
                        cx.stop_propagation();
                    }))
            })
            .when(interactive && !video, |this| {
                self.middle_click_media(this, media.url.as_str(), cx)
            })
            .when_some(menu, |this, url| {
                this.on_mouse_up(
                    gpui::MouseButton::Right,
                    move |event: &gpui::MouseUpEvent, _, app: &mut gpui::App| {
                        let (url, key) = (url.clone(), key.clone());
                        let pos = event.position;
                        match menu_kind {
                            PictureMenu::MessageMedia { video } => {
                                let _ = weak.update(app, |this, _| {
                                    this.menu_hit = Some((
                                        pos,
                                        if video {
                                            super::menu::Hit::Video {
                                                src: url.clone(),
                                                url,
                                            }
                                        } else {
                                            super::menu::Hit::Media { url, key }
                                        },
                                    ));
                                });
                            }
                            PictureMenu::StandaloneImage => {
                                let _ = weak.update(app, |this, cx| {
                                    this.open_image_context_menu(url, Some(key), pos, cx);
                                });
                            }
                        }
                    },
                )
            })
            .flex_none()
            .w(px(width))
            .h(px(height))
            .rounded_tl(tl)
            .rounded_tr(tr)
            .rounded_br(br)
            .rounded_bl(bl)
            .when(!ready || video, |this| {
                this.bg(color("--background-base-low"))
            })
            .children(layer)
            .when_some(shown, |this, image| {
                if moving {
                    let scale = self.ui_scale.get().max(1.);
                    let pixels = |side: f32| (side * scale).round().max(1.) as u32;
                    let look = super::gif_tiles::TileLook {
                        pixels: (pixels(width), pixels(height)),
                        radius: 0.,
                        cover,
                        post: None,
                        wanted: !obscured && self.media_wants_play(&tile_key),
                    };
                    let corners = gpui::Corners {
                        top_left: tl,
                        top_right: tr,
                        bottom_right: br,
                        bottom_left: bl,
                    };
                    let name = format!("media-{tile_key}");
                    return this.child(self.media_tile_cornered(&name, image, look, corners));
                }
                this.child(
                    img(image)
                        .w(px(width))
                        .h(px(height))
                        .rounded_tl(tl)
                        .rounded_tr(tr)
                        .rounded_br(br)
                        .rounded_bl(bl)
                        .object_fit(if cover {
                            gpui::ObjectFit::Cover
                        } else {
                            gpui::ObjectFit::Contain
                        }),
                )
            })
            .when(video && !obscured, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(44.))
                                .rounded_full()
                                .bg(gpui::rgba(0x0000_0099))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon("clips_play", 20., "--white")),
                        ),
                )
            })
            .children(alt)
            .into_any_element()
    }

    /// The media gallery, laid out as module 394839 does inside a V2 message (max width 600, the column's width when
    /// that is less): 1 = the picture's own shape within the width by 350, never enlarged; 2 = two tiles of (W-4)/2;
    /// 3 = a large 2/3 tile and two stacked; 4 = a 2 x 2 grid of (W-4)/2 by 173; more = a single or a pair for the
    /// remainder of the count by 3, then rows of three (W-8)/3 squares. Gaps are 4, outer corners 8, inner 2 (dump).
    fn gallery(
        &self,
        message: &Message,
        id: &str,
        items: &[GalleryItem],
        inside_container: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = gallery_max_width(inside_container, self.effective_content_width());
        let count = items.len();
        // One grid row: (index, width, height, cover) per tile.
        let mut rows: Vec<Vec<(usize, f32, f32, bool)>> = Vec::new();
        let half = ((width - 4.) / 2.).round();
        let mut next = 0;
        let decoded_dims = |index: usize| {
            let media = &items[index].media;
            (media.width == 0 || media.height == 0)
                .then(|| {
                    let key = media_key(message.id, id, index);
                    self.images
                        .get(&key)
                        .and_then(|image| encoded_image_dimensions(image.bytes()))
                })
                .flatten()
        };
        let single = |index: usize| {
            let media = &items[index].media;
            let (w, h) = single_gallery_size(media.width, media.height, decoded_dims(index), width);
            (index, w, h, false)
        };
        match count {
            0 => {}
            1 => rows.push(vec![single(0)]),
            2 => rows.push(vec![(0, half, half, true), (1, half, half, true)]),
            3 => {}
            4 => {
                rows.push(vec![(0, half, 173., true), (1, half, 173., true)]);
                rows.push(vec![(2, half, 173., true), (3, half, 173., true)]);
            }
            _ => {
                match count % 3 {
                    1 => {
                        let media = &items[0].media;
                        let (w, h) =
                            mosaic_full_row_size(media.width, media.height, decoded_dims(0), width);
                        rows.push(vec![(0, w, h, true)]);
                        next = 1;
                    }
                    2 => {
                        rows.push(vec![(0, half, half, true), (1, half, half, true)]);
                        next = 2;
                    }
                    _ => {}
                }
                let third = ((width - 8.) / 3.).round();
                for chunk in (next..count).collect::<Vec<_>>().chunks(3) {
                    rows.push(
                        chunk
                            .iter()
                            .map(|&index| (index, third, third, true))
                            .collect(),
                    );
                }
            }
        }
        let corner = |row: usize, col: usize, cols: usize, total: usize| -> [f32; 4] {
            let (top, bottom) = (row == 0, row + 1 == total);
            let (left, right) = (col == 0, col + 1 == cols);
            let pick = |outer: bool| if outer { 8. } else { 2. };
            [
                pick(top && left),
                pick(top && right),
                pick(bottom && right),
                pick(bottom && left),
            ]
        };
        let body = if count == 3 {
            // Dump (v2-container-p0): 326.67 square beside two 163.33 x 161.33, no rounding.
            let large = 2. * (width - 4.) / 3.;
            let small = (large - 4.) / 2.;
            div()
                .flex()
                .gap(px(4.))
                .child(self.gallery_tile(
                    message,
                    id,
                    items,
                    (0, large, large, true),
                    [8., 2., 2., 8.],
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(self.gallery_tile(
                            message,
                            id,
                            items,
                            (1, width - 4. - large, small, true),
                            [2., 8., 2., 2.],
                            cx,
                        ))
                        .child(self.gallery_tile(
                            message,
                            id,
                            items,
                            (2, width - 4. - large, small, true),
                            [2., 2., 8., 2.],
                            cx,
                        )),
                )
        } else {
            let total = rows.len();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(rows.iter().enumerate().map(|(row, cells)| {
                    div()
                        .flex()
                        .gap(px(4.))
                        .children(cells.iter().enumerate().map(|(col, &(index, w, h, cover))| {
                            let corners = if cells.len() == 1 && total == 1 {
                                [8.; 4]
                            } else {
                                corner(row, col, cells.len(), total)
                            };
                            self.gallery_tile(
                                message,
                                id,
                                items,
                                (index, w, h, cover),
                                corners,
                                cx,
                            )
                        }))
                }))
        };
        // Dump: a single picture's wrapper is 259 high around its 256 square (3 below it); the other layouts have none.
        // `.oneByOneGrid_idVBIj` (`267387.css`) is `width: fit-content`, not `width: 100%`.
        div()
            .flex()
            .flex_col()
            .when(count != 1, |this| this.w_full())
            .child(body)
            .when(count == 1, |this| this.pb(px(3.)))
            .into_any_element()
    }

    /// One tile of a gallery. A spoiler item is covered as an attachment of the mosaic is (module 96782 wraps it in
    /// the attachment ObscureWrapper whenever `getObscureReason`, 294520 `tt`, names SPOILER), one item at a time.
    fn gallery_tile(
        &self,
        message: &Message,
        id: &str,
        items: &[GalleryItem],
        (index, w, h, cover): (usize, f32, f32, bool),
        corners: [f32; 4],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = &items[index];
        let key = spoiler_key(id, Some(index));
        let hidden = item.spoiler && self.component_spoiler_hidden(message.id, &key);
        let video = is_video_media(&item.media);
        let tile = self.picture_with_kind(
            message,
            id,
            (index, &item.media),
            (w, h, cover),
            corners,
            item.description.as_deref(),
            video,
            hidden,
            PictureMenu::MessageMedia { video },
            cx,
        );
        if !hidden {
            return tile;
        }
        let [tl, tr, br, bl] = corners.map(px);
        let reveal = (message.id, key.clone());
        div()
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded_tl(tl)
            .rounded_tr(tr)
            .rounded_br(br)
            .rounded_bl(bl)
            .overflow_hidden()
            .bg(color("--spoiler-hidden-background"))
            .child(tile)
            .child(
                super::media_image::spoiler_cover(
                    &format!("comp-spoiler-{}-{key}", message.id),
                    true,
                )
                .rounded_tl(tl)
                .rounded_tr(tr)
                .rounded_br(br)
                .rounded_bl(bl)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.components.revealed.insert(reveal.clone());
                    cx.stop_propagation();
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// The File component: the plaintext card's frame (`container_BOOBu-`), a link-colored name and the size under it.
    fn file_component(
        &self,
        message: &Message,
        file: &Media,
        name: Option<&str>,
        size: Option<u64>,
        hidden: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = name
            .map(str::to_owned)
            .unwrap_or_else(|| file.url.rsplit('/').next().unwrap_or("file").to_owned());
        let url = file.url.clone();
        let label = title.clone();
        let kind = super::uploads::file_kind(&title, None);
        let icon = self
            .images
            .get(&super::uploads::kind_icon_key(kind))
            .cloned();
        // Dump (file_-9z-XO): 432 x 74, padding 16, border 1 --border-subtle, radius 8, icon 30 x 40 with 8 after it,
        // name 16/20 link colour, size 12/16 muted.
        div()
            .id(SharedString::from(format!(
                "comp-file-{}-{}",
                message.id, title
            )))
            .w(px(432.))
            .max_w_full()
            .p(px(16.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color(crate::ui::settings::client_theme::card_fill()))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .w(px(30.))
                    .h(px(40.))
                    .when_some(icon, |this, image| {
                        this.child(img(image).w(px(30.)).h(px(40.)))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-link"))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title),
                    )
                    .when_some(size, |this, size| {
                        this.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color("--text-muted"))
                                .child(humanize_filesize(size)),
                        )
                    }),
            )
            .when(hidden, |this| this.invisible())
            .when(!hidden && !self.components.inert.get(), |this| {
                self.middle_click_link(this, url.as_str(), label.as_str(), cx)
                    .on_click(
                        self.on_row(cx, move |this, _, _, cx| this.follow_link(&url, &label, cx)),
                    )
            })
            .into_any_element()
    }

    /// An emoji of a button or an option: 20px, from the images the message asked for. An animated one plays on screen in
    /// a focused window.
    fn component_emoji(&self, emoji: &ComponentEmoji, size: f32) -> Option<AnyElement> {
        let animate = self.pref_on("animate_emojis", true);
        let key = match (&emoji.id, &emoji.name) {
            (None, Some(name)) => format!("emoji:{name}"),
            _ => emoji_picture(emoji, animate)?.0,
        };
        let side = (size * self.ui_scale.get().max(1.)).round().max(1.) as u32;
        let shown = self.images.get(&key).cloned().map(|image| {
            if animate
                && !crate::ui::motion::reduced()
                && crate::ui::gif_tiles::animated(image.bytes())
            {
                self.media_tile_weak(
                    &format!("component-emoji-{side}-{key}"),
                    image,
                    crate::ui::gif_tiles::TileLook {
                        pixels: (side, side),
                        radius: 0.,
                        cover: false,
                        post: None,
                        wanted: true,
                    },
                )
            } else {
                img(image).size(px(size)).into_any_element()
            }
        });
        Some(
            div()
                .relative()
                .flex_none()
                .size(px(size))
                .children(shown)
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        message: &Message,
        component: &Component,
        id: &str,
        custom_id: Option<&str>,
        style: ButtonStyle,
        label: Option<&str>,
        emoji: Option<&ComponentEmoji>,
        url: Option<&str>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visual = self.visual(message, component);
        let colors = look(style);
        let link = style == ButtonStyle::Link;
        // `V` of module 232430: a Premium button with a SKU names the SKU and its price itself, with the shop icon
        // before it; it loads until the SKU is known and opens the store's details modal instead of interacting.
        let premium = match component {
            Component::Button {
                sku_id: Some(sku), ..
            } if style == ButtonStyle::Premium => Some(self.premium_button_state(*sku)),
            _ => None,
        };
        let premium_label = match &premium {
            Some(super::app_storefront::PremiumButton::Buy { label, .. }) => Some(label.clone()),
            Some(super::app_storefront::PremiumButton::Unavailable) => {
                Some(dc_intl::t("CHa0vN").to_owned())
            }
            _ => None,
        };
        let label = if premium.is_some() {
            premium_label.as_deref()
        } else {
            label
        };
        let disabled = disabled
            || matches!(
                premium,
                Some(super::app_storefront::PremiumButton::Unavailable)
            );
        let premium_loading =
            matches!(premium, Some(super::app_storefront::PremiumButton::Loading));
        let inert = disabled
            || visual != Visual::Normal && !link
            || (link && url.is_none())
            || premium_loading
            || self.components.inert.get();
        let key = format!("comp-{}-{id}", message.id);
        let handle = self.stop(&key, cx);
        let (message_id, component_id) = (message.id, id.to_owned());
        let target = url.map(str::to_owned);
        let text = label.unwrap_or_default().to_owned();
        let _ = custom_id;
        let loading = visual == Visual::Loading || premium_loading;
        let content = div()
            .flex()
            .items_center()
            .justify_center()
            .m_auto()
            .min_w(px(32.))
            .when(loading, |this| this.invisible())
            // `shopIcon_ZMR-xe`: ShopIcon `xs` (16) in white, 4 before what follows.
            .when(premium.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .mr(px(4.))
                        .child(icon("shop", 16., "--white")),
                )
            })
            .when_some(
                emoji.and_then(|emoji| self.component_emoji(emoji, 20.)),
                |this, shown| {
                    this.child(
                        div()
                            .when(label.is_some(), |this| this.mr(px(4.)))
                            .child(shown),
                    )
                },
            )
            .when(label.is_some(), |this| {
                this.child(
                    div()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(text.clone()),
                )
            })
            .when(link, |this| {
                this.child(
                    div()
                        .ml(px(8.))
                        .child(icon("access_launch", 16., colors.text)),
                )
            });
        let element = div()
            .id(SharedString::from(key))
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h(px(32.))
            .min_w(px(60.))
            .px(px(11.))
            .py(px(3.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_1()
            .border_color(color(colors.border))
            .bg(color(colors.background))
            .text_color(color(colors.text))
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(500.))
            .rule(motion::Rule::Button)
            .child(content)
            .when(loading, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dots(&format!("btn-{}-{id}", message.id), colors.text)),
                )
            });
        let element = if inert {
            element
                .when(disabled || visual == Visual::Disabled, |this| {
                    this.opacity(0.5)
                })
                .cursor_not_allowed()
        } else {
            let hover = colors.hover;
            let active = colors.active;
            element
                .cursor_pointer()
                .hover(move |style| style.bg(color(hover)))
                .active(move |style| style.bg(color(active)))
                .on_click(self.on_row(cx, move |this, _, _, cx| {
                    if let Some(premium) = &premium {
                        this.open_premium_button(premium.clone(), cx);
                    } else if link {
                        if let Some(url) = &target {
                            this.follow_link(url, "", cx);
                        }
                    } else {
                        this.press_button(message_id, &component_id, cx);
                    }
                }))
        };
        focusable(
            element,
            &handle,
            !inert && self.modal_open() == 0,
            self.keyboard_mode(),
        )
        .into_any_element()
    }

    /// What a select shows as its value: what was chosen, else what the payload preselected.
    pub(super) fn select_values(&self, container: &str, select: &Select) -> Vec<(String, String)> {
        match self.stores.interactions.value(container, &select.id) {
            Some(Chosen::Strings(values)) => values
                .iter()
                .map(|value| (value.clone(), option_label(select, value)))
                .collect(),
            Some(Chosen::Entities(values)) => values.clone(),
            Some(Chosen::Text(_)) => Vec::new(),
            None => self.preselected(select),
        }
    }

    /// The values and labels the payload preselects.
    pub(super) fn preselected(&self, select: &Select) -> Vec<(String, String)> {
        if select.kind == model::STRING_SELECT {
            select
                .options
                .iter()
                .filter(|option| option.default)
                .map(|option| (option.value.clone(), option.label.clone()))
                .collect()
        } else {
            select
                .default_values
                .iter()
                .map(|known| {
                    let value = known.id.to_string();
                    let label = self.entity_label(known.kind, known.id);
                    (value, label)
                })
                .collect()
        }
    }

    fn component_select(
        &self,
        message: &Message,
        component: &Component,
        select: &Select,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visual = self.visual(message, component);
        let container = message.id.to_string();
        let shown = self.select_values(&container, select);
        let open = self
            .components
            .open
            .as_ref()
            .filter(|open| open.message == message.id && open.component == select.id);
        let list_open = open.is_some();
        let multi = select.max_values > 1;
        let shown = match open {
            Some(open) if multi => open.draft.clone(),
            _ => shown,
        };
        let inert = select.disabled || visual != Visual::Normal || self.components.inert.get();
        let key = format!("comp-{}-{}", message.id, select.id);
        let handle = self.stop(&key, cx);
        let (message_id, component_id) = (message.id, select.id.clone());
        let placeholder = select
            .placeholder
            .clone()
            .unwrap_or_else(|| dc_intl::tr("Make a selection").to_owned());
        let value: AnyElement = if shown.is_empty() {
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(color("--text-subtle"))
                .child(placeholder)
                .into_any_element()
        } else if multi {
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .children(shown.iter().map(|(_, label)| {
                    div()
                        .flex()
                        .items_center()
                        .h(px(20.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(crate::ui::theme_radius(3.)))
                        .max_w(px(230.))
                        .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
                        .text_color(color("--interactive-text-active"))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(label.clone())
                }))
                .into_any_element()
        } else {
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(shown[0].1.clone())
                .into_any_element()
        };
        let anchor_key = format!("comp-select-anchor-{message_id}-{component_id}");
        let control = div()
            .id(SharedString::from(key))
            .relative()
            .child(self.anchor_probe(&anchor_key))
            .flex()
            .items_center()
            .min_h(px(40.))
            .w_full()
            .py(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(8.))
            .rounded(px(crate::ui::theme_radius(8.)))
            .border_1()
            .border_color(if list_open {
                color("--text-brand")
            } else {
                color("--input-border-default")
            })
            .bg(color("--input-background-default"))
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--text-default"))
            .when(select.disabled, |this| this.opacity(0.6))
            .child(div().flex_1().min_w(px(0.)).child(value))
            .child(icon("settings_select_chevron", 20., "--text-default").when(
                list_open,
                |this| {
                    this.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))
                },
            ));
        let control = if inert {
            control.cursor_not_allowed()
        } else {
            control
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_select(message_id, &component_id, window, cx);
                }))
        };
        let control = focusable(
            control,
            &handle,
            !inert && self.modal_open() == 0,
            self.keyboard_mode(),
        );
        let held = [component];
        div()
            .flex()
            .flex_col()
            .w(px(400.))
            .max_w_full()
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(control)
                    .when_some(open, |this, open| {
                        this.child(self.select_list(message, select, open, cx))
                    }),
            )
            .children(self.failed_under(message, &held))
            .into_any_element()
    }

    /// The list under an open select (`popout_uFkqU2`): five options in view, the rest scrolls.
    fn select_list(
        &self,
        message: &Message,
        select: &Select,
        open: &OpenSelect,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let multi = select.max_values > 1;
        let query = open
            .search
            .as_ref()
            .map(|search| search.read(cx).text().to_lowercase())
            .unwrap_or_default();
        let chosen: Vec<&str> = if multi {
            open.draft.iter().map(|(value, _)| value.as_str()).collect()
        } else {
            self.stores
                .interactions
                .value(&message.id.to_string(), &select.id)
                .map(|held| match held {
                    Chosen::Strings(values) => values.iter().map(String::as_str).collect(),
                    Chosen::Entities(values) => {
                        values.iter().map(|(value, _)| value.as_str()).collect()
                    }
                    Chosen::Text(_) => Vec::new(),
                })
                .unwrap_or_default()
        };
        // (value, label, description, emoji, avatar)
        struct Row {
            value: String,
            label: String,
            description: Option<String>,
            emoji: Option<ComponentEmoji>,
            avatar: Option<String>,
        }
        let rows: Vec<Row> = if select.kind == model::STRING_SELECT {
            select
                .options
                .iter()
                .map(|option| Row {
                    value: option.value.clone(),
                    label: option.label.clone(),
                    description: option.description.clone(),
                    emoji: option.emoji.clone(),
                    avatar: None,
                })
                .collect()
        } else {
            self.entity_options(message.channel_id, select, &query)
                .into_iter()
                .map(|entity| Row {
                    value: entity.value,
                    label: entity.label,
                    description: None,
                    emoji: None,
                    avatar: entity.avatar.map(|(key, _)| key),
                })
                .collect()
        };
        let (message_id, component_id) = (message.id, select.id.clone());
        let items: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let picked = chosen.contains(&row.value.as_str());
                let (value, label) = (row.value.clone(), row.label.clone());
                let component = component_id.clone();
                div()
                    .id(SharedString::from(format!(
                        "comp-opt-{message_id}-{component_id}-{index}"
                    )))
                    .flex_none()
                    .flex()
                    .items_center()
                    .p(px(8.))
                    .text_size(px(16.))
                    .cursor_pointer()
                    .rule(motion::Rule::ListBoxItem)
                    .when(picked, |this| {
                        this.bg(color("--interactive-background-selected"))
                    })
                    .hover(|style| {
                        style
                            .bg(color("--interactive-background-hover"))
                            .text_color(color("--interactive-text-hover"))
                    })
                    .when(multi, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .mr(px(8.))
                                .size(px(20.))
                                .rounded(px(crate::ui::theme_radius(6.)))
                                .border_1()
                                .border_color(color("--interactive-text-default"))
                                .when(picked, |this| {
                                    this.bg(color("--brand-500")).child(icon(
                                        "checkbox_check",
                                        18.,
                                        "--white",
                                    ))
                                }),
                        )
                    })
                    .when_some(
                        row.emoji
                            .as_ref()
                            .and_then(|emoji| self.component_emoji(emoji, 16.)),
                        |this, shown| this.child(div().mr(px(8.)).child(shown)),
                    )
                    .when_some(
                        row.avatar
                            .as_ref()
                            .and_then(|key| self.images.get(key).cloned()),
                        |this, image| {
                            this.child(
                                div()
                                    .mr(px(8.))
                                    .flex_none()
                                    .size(px(24.))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .child(img(image).size(px(24.)).rounded_full()),
                            )
                        },
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .child(
                                div()
                                    .mb(px(4.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(color(if picked {
                                        "--interactive-text-active"
                                    } else {
                                        "--text-strong"
                                    }))
                                    .child(row.label.clone()),
                            )
                            .when_some(row.description.clone(), |this, description| {
                                this.child(
                                    div()
                                        .text_color(color("--interactive-text-default"))
                                        .child(description),
                                )
                            }),
                    )
                    .when(picked && !multi, |this| {
                        this.child(icon("select_check", 20., "--brand-500"))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_option(message_id, &component, &value, &label, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let searchable = open.search.is_some();
        let anchor_key = format!("comp-select-anchor-{message_id}-{component_id}");
        let est_h = (items.len().min(5) as f32 * 38. + if searchable { 56. } else { 8. }).max(96.);
        let flip_up = self
            .tip_anchors
            .borrow()
            .get(anchor_key.as_str())
            .copied()
            .is_some_and(|b| {
                let below = self.viewport.1 - f32::from(b.bottom()) - 12.;
                below < est_h && f32::from(b.top()) - 12. > below
            });
        deferred(
            outside(
                div().id(SharedString::from(format!(
                    "comp-list-{message_id}-{component_id}"
                ))),
                Layer::ComponentSelect,
                cx,
            )
            .occlude()
            .absolute()
            .when(!flip_up, |d| {
                d.top(px(48.)).rounded_b(px(crate::ui::theme_radius(4.)))
            })
            .when(flip_up, |d| {
                d.bottom(px(48.)).rounded_t(px(crate::ui::theme_radius(4.)))
            })
            .left_0()
            .right_0()
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-higher"))
            .shadow(vec![super::shadow_high()])
            .when_some(
                open.search.clone().filter(|_| searchable),
                |this, search| {
                    this.child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .border_b_1()
                            .border_color(color("--border-subtle"))
                            .child(div().w_full().min_w(px(0.)).overflow_hidden().child(search)),
                    )
                },
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "comp-scroll-{message_id}-{component_id}"
                    )))
                    .max_h(px(5. * 38.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(items.is_empty(), |this| {
                        this.child(
                            div()
                                .p(px(12.))
                                .text_size(px(14.))
                                .text_color(color("--text-muted"))
                                .child(dc_intl::tr("No results")),
                        )
                    })
                    .children(items),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }

    /// The name an id of an entity select is drawn with.
    pub(super) fn entity_label(&self, kind: EntityKind, id: Id) -> String {
        match kind {
            EntityKind::User => self
                .stores
                .users
                .get(&id)
                .map(|user| user.display_name().to_owned())
                .unwrap_or_else(|| id.to_string()),
            EntityKind::Role => self
                .guild
                .and_then(|guild| self.stores.guilds.iter().find(|known| known.id == guild))
                .and_then(|guild| guild.roles.get(&id))
                .map(|name| format!("@{name}"))
                .unwrap_or_else(|| id.to_string()),
            EntityKind::Channel => self
                .stores
                .guilds
                .iter()
                .flat_map(|guild| &guild.channels)
                .find(|channel| channel.id == id)
                .map(|channel| format!("# {}", channel.name))
                .unwrap_or_else(|| id.to_string()),
        }
    }

    /// What an entity select lists: at most fifteen, filtered by what was typed.
    pub(super) fn entity_options(&self, channel: Id, select: &Select, query: &str) -> Vec<Entity_> {
        let guild = self.stores.guilds.iter().find(|known| {
            Some(known.id) == self.guild || known.channels.iter().any(|c| c.id == channel)
        });
        let mut out: Vec<Entity_> = Vec::new();
        let wants_users = matches!(select.kind, model::USER_SELECT | model::MENTIONABLE_SELECT);
        let wants_roles = matches!(select.kind, model::ROLE_SELECT | model::MENTIONABLE_SELECT);
        if wants_users {
            if let Some(guild) = guild {
                for member in self.stores.members.of(guild.id) {
                    out.push(self.user_entity(&member.user, member.shown_nick()));
                }
            }
            if out.is_empty() {
                let mut seen = std::collections::HashSet::new();
                for known in self.stores.messages.get(&channel).into_iter().flatten() {
                    if seen.insert(known.author.id) {
                        out.push(self.user_entity(&known.author, None));
                    }
                }
            }
        }
        if wants_roles && let Some(guild) = guild {
            let mut roles: Vec<(&Id, &String)> = guild
                .roles
                .iter()
                .filter(|(id, _)| **id != guild.id)
                .collect();
            roles.sort_by(|a, b| a.1.cmp(b.1));
            for (id, name) in roles {
                out.push(Entity_ {
                    value: id.to_string(),
                    label: format!("@{name}"),
                    avatar: None,
                });
            }
        }
        if select.kind == model::CHANNEL_SELECT
            && let Some(guild) = guild
        {
            for channel in &guild.channels {
                let raw = match channel.kind {
                    dc_state::ChannelKind::Text => 0,
                    dc_state::ChannelKind::Voice => 2,
                    dc_state::ChannelKind::Category => 4,
                    dc_state::ChannelKind::Other(other) => other,
                };
                if select.channel_types.is_empty() || select.channel_types.contains(&raw) {
                    out.push(Entity_ {
                        value: channel.id.to_string(),
                        label: format!("# {}", channel.name),
                        avatar: None,
                    });
                }
            }
        }
        let query = query.trim().trim_start_matches(['@', '#']).trim();
        out.retain(|entity| {
            query.is_empty()
                || entity
                    .label
                    .trim_start_matches(['@', '#', ' '])
                    .to_lowercase()
                    .contains(query)
        });
        out.truncate(15);
        out
    }

    fn user_entity(&self, user: &dc_state::User, nick: Option<&str>) -> Entity_ {
        let (key, url) = super::avatar_source(user);
        Entity_ {
            value: user.id.to_string(),
            label: nick.unwrap_or_else(|| user.display_name()).to_owned(),
            avatar: Some((key, url)),
        }
    }
}

/// `humanize.filesize` of module 796873 (the File component, 905394): base 1024, no decimals below 1 KB and two above,
/// "bytes", "KB", "MB", ..., a comma between thousands, "0 bytes" for nothing.
pub(super) fn humanize_filesize(bytes: u64) -> String {
    if bytes == 0 {
        return dc_intl::tr("0 bytes").to_owned();
    }
    let units = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    let value = bytes as f64;
    let mut index = units.len() - 1;
    for position in 0..units.len() {
        if value < 1024f64.powi(position as i32 + 1) {
            index = position;
            break;
        }
    }
    let scaled = value / 1024f64.powi(index as i32);
    let decimals = if bytes < 1024 { 0 } else { 2 };
    let text = format!("{scaled:.decimals$}");
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut grouped = String::new();
    for (place, digit) in whole.chars().enumerate() {
        if place > 0 && (whole.len() - place) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if fraction.is_empty() {
        format!("{grouped} {}", units[index])
    } else {
        format!("{grouped}.{fraction} {}", units[index])
    }
}

/// The label of a string select's value.
fn option_label(select: &Select, value: &str) -> String {
    select
        .options
        .iter()
        .find(|option| option.value == value)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{
        gallery_max_width, gallery_media_url, humanize_filesize, media_key, mosaic_tile_size,
        single_gallery_size, spoiler_hidden, spoiler_key, wanted,
    };
    use dc_state::Message;
    use dc_state::components::Media;
    use serde_json::json;
    use std::collections::HashSet;

    fn proxy_media(width: u32, height: u32) -> Media {
        Media {
            url: "https://cdn.example.invalid/banner.jpg".to_owned(),
            proxy_url: Some(
                "https://images-ext-1.discordapp.net/external/abc/https/cdn.example.invalid/banner.jpg"
                    .to_owned(),
            ),
            width,
            height,
            content_type: Some("image/jpeg".to_owned()),
            flags: 0,
            placeholder: None,
        }
    }

    /// Module 619517: a moving picture in a gallery is asked for as it moves, not as a still WebP.
    #[test]
    fn a_gallery_asks_for_a_gif_as_it_moves() {
        let still = gallery_media_url(1, 0, &proxy_media(440, 205), true);
        assert!(still.contains("format=webp"), "got {still}");
        assert!(!still.contains("animated"), "got {still}");

        let mut gif = proxy_media(440, 205);
        gif.url = "https://cdn.example.invalid/hug.gif".to_owned();
        gif.proxy_url = Some(
            "https://images-ext-1.discordapp.net/external/abc/https/cdn.example.invalid/hug.gif".to_owned(),
        );
        for count in [1, 3] {
            let url = gallery_media_url(count, 0, &gif, true);
            assert!(!url.contains("format="), "got {url}");
        }

        // An address without a file type, or a WebP: only the flag tells.
        let mut flagged = proxy_media(440, 205);
        flagged.flags = 1;
        let address = "https://images-ext-1.discordapp.net/external/abc/https/api.example.invalid/hug";
        flagged.proxy_url = Some(address.to_owned());
        let url = gallery_media_url(1, 0, &flagged, true);
        assert!(url.contains("animated=true") && url.contains("format=webp"), "got {url}");
        flagged.proxy_url = Some(format!("{address}.webp"));
        let url = gallery_media_url(1, 0, &flagged, true);
        assert!(url.contains("animated=true") && !url.contains("format="), "got {url}");
    }

    /// Module 713235: a button's and an option's animated emoji is the moving file, unless "Play animated emoji" is off.
    #[test]
    fn animated_emoji_of_buttons_and_options_ask_for_the_moving_file() {
        let message = Message::from_value(&json!({
            "id": "1", "channel_id": "2", "timestamp": "2026-12-01T12:00:00Z",
            "author": {"id": "3", "username": "fixture"}, "content": "",
            "components": [
                {"type": 1, "id": 1, "components": [
                    {"type": 2, "id": 2, "style": 1, "custom_id": "a", "label": "Spin",
                     "emoji": {"id": "11", "name": "spin", "animated": true}},
                    {"type": 2, "id": 3, "style": 1, "custom_id": "b", "label": "Still",
                     "emoji": {"id": "12", "name": "still"}}
                ]},
                {"type": 1, "id": 4, "components": [
                    {"type": 3, "id": 5, "custom_id": "c", "options": [
                        {"label": "One", "value": "1",
                         "emoji": {"id": "13", "name": "turn", "animated": true}}
                    ]}
                ]}
            ]
        }))
        .unwrap();
        let keys = |animate| {
            wanted(&message, animate, false)
                .into_iter()
                .map(|(key, url)| (key, url.contains("animated=true")))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(true),
            [
                ("custom-animated:11".to_owned(), true),
                ("custom:12".to_owned(), false),
                ("custom-animated:13".to_owned(), true),
            ]
        );
        assert_eq!(
            keys(false),
            [
                ("custom:11".to_owned(), false),
                ("custom:12".to_owned(), false),
                ("custom:13".to_owned(), false),
            ]
        );
    }

    #[test]
    fn a_spoiler_stays_covered_until_its_own_item_is_clicked() {
        let mut revealed = HashSet::new();
        let (thumbnail, second, third) = (
            spoiler_key("0,1", None),
            spoiler_key("2", Some(1)),
            spoiler_key("2", Some(2)),
        );
        assert_eq!(thumbnail, "0,1");
        assert_eq!(second, "2#1");
        assert!(spoiler_hidden(&revealed, 7, &thumbnail, false));
        assert!(spoiler_hidden(&revealed, 7, &second, false));
        // A click opens that item only: the next gallery item and the same id of another message stay covered.
        revealed.insert((7, second.clone()));
        assert!(!spoiler_hidden(&revealed, 7, &second, false));
        assert!(spoiler_hidden(&revealed, 7, &third, false));
        assert!(spoiler_hidden(&revealed, 8, &second, false));
        assert!(spoiler_hidden(&revealed, 7, &thumbnail, false));
        // "Show spoiler content" (863439 `A`) opens every one.
        assert!(!spoiler_hidden(&revealed, 7, &third, true));
    }

    #[test]
    fn filesize_follows_the_humanize_helper() {
        assert_eq!(humanize_filesize(0), "0 bytes");
        assert_eq!(humanize_filesize(35), "35 bytes");
        assert_eq!(humanize_filesize(1023), "1,023 bytes");
        assert_eq!(humanize_filesize(1024), "1.00 KB");
        assert_eq!(humanize_filesize(1_572_864), "1.50 MB");
    }

    #[test]
    fn single_gallery_sizes_wide_tall_small_and_missing_dimensions() {
        let inside_wide = gallery_max_width(true, 900.);
        assert_eq!(inside_wide, 566.);
        assert_eq!(gallery_max_width(true, 528.), 494.);
        assert_eq!(gallery_max_width(false, 900.), 516.);

        // Wide image scales down to container max width while preserving aspect ratio.
        assert_eq!(single_gallery_size(1200, 600, None, inside_wide), (566., 283.));
        // Tall image scales down to the 350px height cap while preserving aspect ratio.
        assert_eq!(single_gallery_size(600, 1200, None, inside_wide), (175., 350.));
        // Small images keep their natural pixel size and are never enlarged.
        assert_eq!(single_gallery_size(440, 205, None, inside_wide), (440., 205.));
        assert_eq!(single_gallery_size(100, 60, None, inside_wide), (100., 60.));
        // Narrow viewport shrinks the 440x205 card image proportionally.
        let narrow = gallery_max_width(true, 400.);
        assert_eq!(narrow, 366.);
        assert_eq!(single_gallery_size(440, 205, None, narrow), (366., 171.));
        // Missing payload dimensions fall back to decoded image headers, then to a 256px square cap.
        assert_eq!(single_gallery_size(0, 0, Some((440, 205)), inside_wide), (440., 205.));
        assert_eq!(single_gallery_size(0, 0, None, inside_wide), (256., 256.));
        assert_eq!(single_gallery_size(0, 0, None, 200.), (200., 200.));
    }

    #[test]
    fn gallery_wanted_urls_preserve_single_aspect_and_crop_mosaic_tiles() {
        let small = proxy_media(440, 205);
        let url = gallery_media_url(1, 0, &small, true);
        assert!(url.contains("width=440"), "got {url}");
        assert!(url.contains("height=205"), "got {url}");
        assert!(!url.contains("660"), "single image must not request 660x660: {url}");

        let wide = proxy_media(1200, 600);
        let wide_url = gallery_media_url(1, 0, &wide, true);
        assert!(wide_url.contains("width=566"), "got {wide_url}");
        assert!(wide_url.contains("height=283"), "got {wide_url}");

        let tall = proxy_media(600, 1200);
        let tall_url = gallery_media_url(1, 0, &tall, true);
        assert!(tall_url.contains("width=175"), "got {tall_url}");
        assert!(tall_url.contains("height=350"), "got {tall_url}");

        // Missing dimensions omit width/height so Discord's media proxy does not crop to a square.
        let missing = proxy_media(0, 0);
        let missing_url = gallery_media_url(1, 0, &missing, true);
        assert!(!missing_url.contains("width="), "got {missing_url}");
        assert!(!missing_url.contains("height="), "got {missing_url}");

        // Multi-item mosaic tiles use their cell proportions.
        assert_eq!(mosaic_tile_size(2, 0, &wide, 566.), (281., 281.));
        assert_eq!(mosaic_tile_size(4, 1, &wide, 566.), (281., 173.));
        let lead = mosaic_tile_size(7, 0, &wide, 566.);
        assert_eq!(lead.0, 566.);
        assert!(lead.1 <= 280.);

        // Container with Section + Thumbnail + single MediaGallery requests exact proportional gallery dims.
        let message = Message::from_value(&json!({
            "id": "9001",
            "channel_id": "10",
            "content": "",
            "timestamp": "2026-12-18T00:00:00+00:00",
            "type": 0,
            "flags": 32768,
            "author": {"id": "7", "username": "dealbot", "bot": true},
            "components": [{
                "type": 17,
                "components": [
                    {
                        "type": 9,
                        "components": [{
                            "type": 10,
                            "content": "### Promo Sample\n[Otwórz w przeglądarce ↗](https://example.invalid/web)"
                        }],
                        "accessory": {
                            "type": 11,
                            "media": {
                                "url": "https://cdn.example.invalid/icon.png",
                                "proxy_url": "https://images-ext-1.discordapp.net/external/t/https/cdn.example.invalid/icon.png",
                                "width": 256,
                                "height": 256
                            }
                        }
                    },
                    {
                        "type": 12,
                        "items": [{
                            "media": {
                                "url": "https://cdn.example.invalid/banner.jpg",
                                "proxy_url": "https://images-ext-1.discordapp.net/external/b/https/cdn.example.invalid/banner.jpg",
                                "width": 440,
                                "height": 205
                            }
                        }]
                    }
                ]
            }]
        }))
        .unwrap();
        let requested = wanted(&message, false, true);
        let thumb = requested
            .iter()
            .find(|(key, _)| key == &media_key(9001, "0,0,1", 0))
            .map(|(_, url)| url.as_str())
            .expect("thumbnail wanted");
        assert!(thumb.contains("width=85") && thumb.contains("height=85"), "{thumb}");
        let gallery = requested
            .iter()
            .find(|(key, _)| key == &media_key(9001, "0,1", 0))
            .map(|(_, url)| url.as_str())
            .expect("gallery wanted");
        assert!(gallery.contains("width=440") && gallery.contains("height=205"), "{gallery}");
    }

    #[test]
    fn the_pictures_of_a_component_link_embed_are_asked_for() {
        let message = |kind: &str| {
            Message::from_value(&json!({
                "id": "9002", "channel_id": "7", "content": "https://example.com/someone",
                "timestamp": "2026-12-24T00:00:00+00:00", "type": 0,
                "author": {"id": "1", "username": "a"},
                "embeds": [{"type": kind, "url": "https://example.com/someone", "components": [
                    {"type": 17, "components": [{"type": 12, "items": [{"media": {
                        "url": "https://example.com/banner.jpg",
                        "proxy_url": "https://images-ext-1.discordapp.net/external/b/https/example.com/banner.jpg",
                        "width": 1200, "height": 630}}]}]}]}],
            }))
            .unwrap()
        };
        let key = media_key(9002, "1000,0,0", 0);
        let asked = |kind| wanted(&message(kind), true, true).iter().any(|(wanted, _)| *wanted == key);
        assert!(asked("components"));
        assert!(!asked("link"), "only a component embed is drawn from components");
    }
}

#[cfg(all(test, feature = "capture"))]
mod capture_tests {
    use super::media_key;
    use crate::net::request_channel;
    use crate::ui::Root;
    use crate::ui::lightbox::source_key;
    use gpui::{Image, ImageFormat, TestAppContext, VisualTestContext, px, size};
    use image::{DynamicImage, Rgba, RgbaImage};
    use serde_json::json;
    use std::io::Cursor;
    use std::sync::Arc;

    fn run_on_big_stack(test: fn(&mut TestAppContext)) {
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

    fn striped_png(width: u32, height: u32) -> Vec<u8> {
        let pixels = RgbaImage::from_fn(width, height, |x, y| {
            if x < 24 {
                Rgba([220, 40, 40, 255])
            } else if x + 24 >= width {
                Rgba([40, 200, 70, 255])
            } else if y < 20 {
                Rgba([40, 110, 220, 255])
            } else if y + 20 >= height {
                Rgba([230, 190, 40, 255])
            } else {
                Rgba([45, 55, 72, 255])
            }
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(pixels)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn v2_single_gallery_and_rich_embed_fit_without_crop_and_keep_text_arrow() {
        run_on_big_stack(|cx| {
            crate::ui::motion::reset_for_tests();
            crate::ui::motion::set_window_active(true);
            crate::ui::motion::freeze(Some(1000.));
            crate::ui::motion::begin_frame(true);

            let (requests, _rx) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let window = cx.open_window(size(px(1280.), px(1200.)), |_, cx| {
                Root::new(requests, updates, cx)
            });
            let root = window.entity(cx).unwrap();
            let mut vcx = VisualTestContext::from_window(window.into(), cx);
            let cx = &mut vcx;

            let v2_msg = json!({
                "id": "1440000000000000001",
                "channel_id": "50001",
                "content": "",
                "timestamp": "2026-12-18T00:00:00+00:00",
                "type": 0,
                "flags": 32768,
                "author": {"id": "700", "username": "DealNotifier", "bot": true},
                "components": [{
                    "type": 17,
                    "components": [
                        {
                            "type": 9,
                            "components": [{
                                "type": 10,
                                "content": "### Promo Sample\n~~$19.99~~ **Gratis**\n\n[Web ↗](https://example.invalid/web) • [App ↗](https://example.invalid/app)"
                            }],
                            "accessory": {
                                "type": 11,
                                "media": {
                                    "url": "https://cdn.example.invalid/store.png",
                                    "proxy_url": "https://images-ext-1.discordapp.net/external/s/https/cdn.example.invalid/store.png",
                                    "width": 85,
                                    "height": 85
                                }
                            }
                        },
                        {
                            "type": 12,
                            "items": [{
                                "media": {
                                    "url": "https://cdn.example.invalid/banner.png",
                                    "proxy_url": "https://images-ext-1.discordapp.net/external/b/https/cdn.example.invalid/banner.png",
                                    "width": 440,
                                    "height": 205
                                }
                            }]
                        },
                        {
                            "type": 10,
                            "content": "-# Promo footer sample"
                        }
                    ]
                }]
            });

            let missing_dims_msg = json!({
                "id": "1440000000000000002",
                "channel_id": "50001",
                "content": "",
                "timestamp": "2026-12-18T00:01:00+00:00",
                "type": 0,
                "flags": 32768,
                "author": {"id": "700", "username": "DealNotifier", "bot": true},
                "components": [{
                    "type": 17,
                    "components": [{
                        "type": 12,
                        "items": [{
                            "media": {
                                "url": "https://cdn.example.invalid/missing.png",
                                "proxy_url": "https://images-ext-1.discordapp.net/external/m/https/cdn.example.invalid/missing.png"
                            }
                        }]
                    }]
                }]
            });

            let rich_embed_msg = json!({
                "id": "1440000000000000003",
                "channel_id": "50001",
                "content": "",
                "timestamp": "2026-12-18T00:02:00+00:00",
                "type": 0,
                "flags": 0,
                "author": {"id": "700", "username": "DealNotifier", "bot": true},
                "embeds": [{
                    "type": "rich",
                    "title": "Rich Promo Sample",
                    "description": "[Otwórz w przeglądarce ↗](https://example.invalid/web)",
                    "thumbnail": {
                        "url": "https://cdn.example.invalid/thumb.png",
                        "proxy_url": "https://images-ext-1.discordapp.net/external/th/https/cdn.example.invalid/thumb.png",
                        "width": 80,
                        "height": 80
                    },
                    "image": {
                        "url": "https://cdn.example.invalid/rich.png",
                        "proxy_url": "https://images-ext-1.discordapp.net/external/ri/https/cdn.example.invalid/rich.png",
                        "width": 440,
                        "height": 205
                    }
                }]
            });

            let banner = Arc::new(Image::from_bytes(ImageFormat::Png, striped_png(440, 205)));
            let thumb85 = Arc::new(Image::from_bytes(ImageFormat::Png, striped_png(85, 85)));
            let thumb80 = Arc::new(Image::from_bytes(ImageFormat::Png, striped_png(80, 80)));

            let v2_thumb_key = media_key(1_440_000_000_000_000_001, "0,0,1", 0);
            let v2_banner_key = media_key(1_440_000_000_000_000_001, "0,1", 0);
            let missing_banner_key = media_key(1_440_000_000_000_000_002, "0,0", 0);
            let rich_thumb_key = "embed:1440000000000000003:0:thumbnail".to_owned();
            let rich_banner_key = "embed:1440000000000000003:0:image".to_owned();

            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "viewer"},
                        "guilds": [{
                            "id": "40001",
                            "properties": {"id": "40001", "name": "PromoGuild"},
                            "roles": [{"id": "40001", "name": "@everyone", "permissions": "1024", "position": 0}],
                            "channels": [{
                                "id": "50001",
                                "type": 0,
                                "name": "deals",
                                "position": 0,
                                "last_message_id": "1440000000000000003"
                            }]
                        }],
                        "private_channels": []
                    }),
                );
                root.guild = Some(40001);
                root.channel = Some(50001);
                root.stores.load_messages(
                    50001,
                    &json!([rich_embed_msg.clone(), missing_dims_msg.clone(), v2_msg.clone()]),
                );
                root.rebuild_rows();
                root.images.insert(v2_thumb_key.clone(), thumb85);
                root.images.insert(v2_banner_key.clone(), banner.clone());
                root.images.insert(missing_banner_key.clone(), banner.clone());
                root.images.insert(rich_thumb_key.clone(), thumb80);
                root.images.insert(rich_banner_key.clone(), banner);
                // Bare U+2197 in masked links must never enqueue an emoji asset.
                let parsed_v2 = dc_state::Message::from_value(&v2_msg).unwrap();
                let parsed_rich = dc_state::Message::from_value(&rich_embed_msg).unwrap();
                for msg in [&parsed_v2, &parsed_rich] {
                    let wanted = crate::ui::media_image::wanted(msg, false, false, false);
                    assert!(
                        !wanted.iter().any(|(key, _)| key.starts_with("emoji:")),
                        "bare text arrow must not request emoji assets: {wanted:?}"
                    );
                }
                cx.notify();
            });

            // Two passes so the timeline computes `content_width` on frame 1 and lays out the cards on frame 2.
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();

            root.read_with(cx, |root, _| {
                let anchors = root.tip_anchors.borrow();
                let v2_thumb = anchors
                    .get(source_key(&v2_thumb_key).as_str())
                    .copied()
                    .expect("V2 thumbnail bounds");
                let v2_banner = anchors
                    .get(source_key(&v2_banner_key).as_str())
                    .copied()
                    .expect("V2 single gallery banner bounds");
                let missing_banner = anchors
                    .get(source_key(&missing_banner_key).as_str())
                    .copied()
                    .expect("missing-dimensions single gallery banner bounds");
                let rich_thumb = anchors
                    .get(source_key(&rich_thumb_key).as_str())
                    .copied()
                    .expect("rich embed thumbnail bounds");
                let rich_banner = anchors
                    .get(source_key(&rich_banner_key).as_str())
                    .copied()
                    .expect("rich embed image bounds");

                assert!((f32::from(v2_thumb.size.width) - 85.).abs() < 0.5, "{v2_thumb:?}");
                assert!((f32::from(v2_thumb.size.height) - 85.).abs() < 0.5, "{v2_thumb:?}");
                assert!((f32::from(v2_banner.size.width) - 440.).abs() < 0.5, "{v2_banner:?}");
                assert!((f32::from(v2_banner.size.height) - 205.).abs() < 0.5, "{v2_banner:?}");
                assert!(
                    (f32::from(missing_banner.size.width) - 440.).abs() < 0.5,
                    "{missing_banner:?}"
                );
                assert!(
                    (f32::from(missing_banner.size.height) - 205.).abs() < 0.5,
                    "{missing_banner:?}"
                );
                // The V2 container hugs its content (`fit-content`, `243794.css`) instead of stretching to 600px.
                let inner_span = f32::from(v2_thumb.right() - v2_banner.left());
                assert!(
                    (inner_span - 440.).abs() < 1.,
                    "V2 container should fit 440px content instead of stretching to 566px: inner_span={inner_span}, thumb={v2_thumb:?}, banner={v2_banner:?}"
                );
                assert!((f32::from(rich_thumb.size.width) - 80.).abs() < 0.5, "{rich_thumb:?}");
                assert!((f32::from(rich_thumb.size.height) - 80.).abs() < 0.5, "{rich_thumb:?}");
                // Rich embed card is 432px wide (`embed_layout::fixed_width`), minus 5px borders and 28px padding
                // = 399px inner width, so 400x186 shrinks proportionally to 399x185.5.
                assert!((f32::from(rich_banner.size.width) - 399.).abs() < 1., "{rich_banner:?}");
                assert!(
                    (f32::from(rich_banner.size.height) - 185.5).abs() < 1.,
                    "{rich_banner:?}"
                );
            });
        });
    }

    /// A text display heading with an application's emoji, which no server of the viewer knows, draws it from the
    /// CDN; a standard `:bee:` in its body is the bee picture, not the shortcode.
    #[test]
    fn a_text_display_heading_draws_an_application_emoji_and_its_body_a_shortcode() {
        run_on_big_stack(|cx| {
            let (requests, _rx) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let window = cx.open_window(size(px(800.), px(600.)), |_, cx| {
                Root::new(requests, updates, cx)
            });
            let root = window.entity(cx).unwrap();
            let mut vcx = VisualTestContext::from_window(window.into(), cx);
            let cx = &mut vcx;
            let message = dc_state::Message::from_value(&json!({
                "id": "1440000000000000009",
                "channel_id": "50001",
                "type": 0,
                "content": "",
                "timestamp": "2026-12-18T00:00:00+00:00",
                "flags": 32768,
                "author": {"id": "700", "username": "Lumii", "bot": true},
            }))
            .unwrap();
            root.update(cx, |root, _| {
                let _ = root.text_display(
                    &message,
                    "0,0",
                    "## <:wale_question:1578730367077326978> Tebak-Tebakan\nBody :bee:",
                    true,
                );
                let wants = root.images.take_wants();
                assert!(
                    wants.iter().any(|(key, url)| key == "custom:1578730367077326978"
                        && url
                            == "https://cdn.discordapp.com/emojis/1578730367077326978.webp?size=96&quality=lossless"),
                    "{wants:?}"
                );
                let bee = dc_tokens::emoji_by_name("bee").unwrap().surrogates;
                assert!(
                    wants.iter().any(|(key, _)| *key == format!("emoji:{bee}")),
                    "{wants:?}"
                );
            });
        });
    }
}
