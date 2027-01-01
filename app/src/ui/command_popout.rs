//! The popout opened by clicking an executed slash command's name above a bot's message: module 267508 (`Y` and
//! `commandHook`), fetched on demand by module 706727 `S7` (`GET /channels/{channel}/messages/{message}/interaction-data`),
//! styled by stylesheet 96922 / module 894625 (`container_0qTdvW`, `tooltip_0qTdvW`, `tooltipPointer_0qTdvW`,
//! `mention_0qTdvW`, `spinner_0qTdvW`).

use super::motion::{PopKind, PopSide, Popout as _};
use super::{Root, SELECTION, Theme, color, font, hsla, hsla_from, kerning, shadow_border, theme, ui_font};
use crate::inline::{BoxStyle, COMMAND_POPOUT_BLOCK_OFFSET, Piece, inline};
use crate::net::{Request, is_fetch_failure};
use dc_state::message_kinds::{
    ApplicationCommandOptionSpec, CHAT_INPUT_COMMAND, COMMAND_TYPE_PRIMARY_ENTRY_POINT,
    INTERACTION_PREMIUM_UPSELL, InteractionData, InteractionOption, OPTION_ATTACHMENT,
    OPTION_CHANNEL, OPTION_MENTIONABLE, OPTION_ROLE, OPTION_SUB_COMMAND, OPTION_SUB_COMMAND_GROUP,
    OPTION_USER,
};
use dc_state::{Id, Message};
use gpui::{
    AnyElement, Bounds, Context, Font, FontWeight, IntoElement, MouseButton, Pixels, SharedString,
    anchored, canvas, deferred, div, point, prelude::*, px,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

/// `Request::Fetch` key prefix for `GET /channels/{channel}/messages/{message}/interaction-data`.
pub(super) const FETCH_PREFIX: &str = "interaction-data:";

/// `.container_0qTdvW { max-width: 350px }`.
const MAX_WIDTH: f32 = 350.;
/// `.tooltip_0qTdvW { padding: 8px 12px }`.
const PAD_X: f32 = 12.;
const PAD_Y: f32 = 8.;
/// `Popout` default spacing (module 265872 `spacing = 8`).
const GAP: f32 = 8.;
/// `.tooltipPointer_0qTdvW { border: 5px solid transparent; border-top: 5px solid ... }`.
const POINTER_W: f32 = 10.;
const POINTER_H: f32 = 5.;
/// `.spinner_0qTdvW { width: 16px; height: 16px }`.
const SPINNER_SIZE: f32 = 16.;
/// Minimum clearance above the trigger before `autoInvert` flips the popout below.
const MIN_TOP_ROOM: f32 = 64.;

pub(super) struct CommandPopout {
    pub channel: Id,
    pub message: Id,
    pub anchor: Bounds<Pixels>,
    pub failed: bool,
}

/// Which bar treatment `commandHook` (module 267508) gives an executed command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandTriggerKind {
    /// `CHAT_INPUT_COMMAND` (20) or `INTERACTION_PREMIUM_UPSELL` (26): clickable pill that opens `Y`.
    DataPopout,
    /// `PRIMARY_ENTRY_POINT` (module 597929 `V`): clickable pill formatted by `735991.kF`, opens App Launcher.
    PrimaryEntryPoint,
    /// Context-menu commands (`CONTEXT_MENU_COMMAND` = 23, type 2 User / type 3 Message) and any other non-chat type:
    /// plain `.commandName_2i8Bfm`, not clickable.
    Plain,
}

pub(super) fn trigger_kind(message: &Message) -> CommandTriggerKind {
    if message.kind == CHAT_INPUT_COMMAND || message.kind == INTERACTION_PREMIUM_UPSELL {
        CommandTriggerKind::DataPopout
    } else if message.extra.interaction_command_type == Some(COMMAND_TYPE_PRIMARY_ENTRY_POINT) {
        CommandTriggerKind::PrimaryEntryPoint
    } else {
        CommandTriggerKind::Plain
    }
}

/// Module 735991 `kF`: capitalises the first character and replaces `_` with spaces.
pub(super) fn format_entry_point_name(name: &str) -> String {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(name.len());
    for ch in first.to_uppercase() {
        out.push(ch);
    }
    for ch in chars {
        out.push(if ch == '_' { ' ' } else { ch });
    }
    out
}

/// Visual style of a formatted run inside `Y` (module 267508).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PartStyle {
    /// `K`: `body-md/normal`, `--text-default` (command name, subcommand/group names, option labels).
    Default,
    /// `X`: `body-md/normal`, `--text-strong` (option values, `[attachment]`, unresolved IDs).
    Strong,
    /// `H.A` with `W` (`mention`, `mention_0qTdvW`): `--mention-foreground`, medium weight, no pill background.
    /// `user_id` is `Some` for resolved user mentions (`USER` or `MENTIONABLE` user), which open the profile modal.
    Mention { user_id: Option<Id>, pill: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CommandPart {
    pub text: String,
    pub style: PartStyle,
}

/// Resolves entity IDs referenced by slash-command options against the client's stores (module 267508 `Y`).
pub(super) trait OptionResolver {
    fn user_name(&self, id: Id) -> Option<String>;
    fn channel_name(&self, id: Id) -> Option<String>;
    fn role_name(&self, id: Id) -> Option<String>;
}

struct RootResolver<'a> {
    root: &'a Root,
    guild_id: Option<Id>,
    data: &'a InteractionData,
}

impl OptionResolver for RootResolver<'_> {
    fn user_name(&self, id: Id) -> Option<String> {
        let user = self
            .root
            .stores
            .users
            .get(&id)
            .or_else(|| {
                self.root
                    .stores
                    .current_user
                    .as_ref()
                    .filter(|me| me.id == id)
            })
            .or_else(|| {
                self.guild_id
                    .and_then(|gid| self.root.stores.members.get(gid, id))
                    .map(|member| &member.user)
            });
        if let Some(user) = user {
            return Some(self.root.guild_display_name_in(self.guild_id, user));
        }
        self.data
            .resolved
            .as_deref()
            .and_then(|resolved| resolved.users.get(&id))
            .cloned()
    }

    fn channel_name(&self, id: Id) -> Option<String> {
        for guild in &self.root.stores.guilds {
            if let Some(channel) = guild.channels.iter().find(|c| c.id == id) {
                return Some(channel.name.clone());
            }
            if let Some(thread) = guild.threads.iter().find(|t| t.id == id) {
                return Some(thread.name.clone());
            }
        }
        if let Some(dm) = self
            .root
            .stores
            .private_channels
            .iter()
            .find(|dm| dm.id == id)
        {
            if let Some(name) = &dm.name
                && !name.is_empty()
            {
                return Some(name.clone());
            }
            if !dm.recipients.is_empty() {
                let names: Vec<String> = dm
                    .recipients
                    .iter()
                    .filter_map(|uid| self.root.stores.users.get(uid))
                    .map(|user| self.root.dm_display_name(user))
                    .collect();
                if !names.is_empty() {
                    return Some(names.join(", "));
                }
            }
        }
        self.data
            .resolved
            .as_deref()
            .and_then(|resolved| resolved.channels.get(&id))
            .cloned()
    }

    fn role_name(&self, id: Id) -> Option<String> {
        if let Some(name) = self
            .guild_id
            .and_then(|gid| self.root.stores.guild(gid))
            .and_then(|guild| guild.roles.get(&id))
        {
            return Some(name.clone());
        }
        self.data
            .resolved
            .as_deref()
            .and_then(|resolved| resolved.roles.get(&id))
            .cloned()
    }
}

/// Formats `InteractionData` into styled runs in the exact recursive order of `Y` (module 267508).
pub(super) fn format_command_parts(
    data: &InteractionData,
    resolver: &dyn OptionResolver,
    attachment_label: &str,
) -> Vec<CommandPart> {
    let mut parts = vec![CommandPart {
        text: format!("/{}", data.display_name()),
        style: PartStyle::Default,
    }];
    let specs: HashMap<&str, &ApplicationCommandOptionSpec> = data
        .application_command
        .as_ref()
        .map(|cmd| {
            cmd.options
                .iter()
                .map(|opt| (opt.name.as_str(), opt))
                .collect()
        })
        .unwrap_or_default();
    for option in &data.options {
        let spec = specs.get(option.name.as_str()).copied();
        push_option_parts(&mut parts, option, spec, resolver, attachment_label);
    }
    parts
}

fn push_option_parts(
    out: &mut Vec<CommandPart>,
    option: &InteractionOption,
    spec: Option<&ApplicationCommandOptionSpec>,
    resolver: &dyn OptionResolver,
    attachment_label: &str,
) {
    let display_name = spec.map_or(option.name.as_str(), ApplicationCommandOptionSpec::display_name);
    if option.kind == OPTION_SUB_COMMAND || option.kind == OPTION_SUB_COMMAND_GROUP {
        out.push(CommandPart {
            text: format!(" {display_name}"),
            style: PartStyle::Default,
        });
        let child_specs: HashMap<&str, &ApplicationCommandOptionSpec> = spec
            .map(|s| {
                s.options
                    .iter()
                    .map(|child| (child.name.as_str(), child))
                    .collect()
            })
            .unwrap_or_default();
        for child in &option.options {
            let child_spec = child_specs.get(child.name.as_str()).copied();
            push_option_parts(out, child, child_spec, resolver, attachment_label);
        }
        return;
    }

    out.push(CommandPart {
        text: format!(" {display_name}: "),
        style: PartStyle::Default,
    });

    let Some(value) = option.value.as_ref() else {
        return;
    };

    match option.kind {
        OPTION_USER => {
            if let Some(uid) = value.as_id()
                && let Some(nick) = resolver.user_name(uid)
            {
                out.push(CommandPart {
                    text: format!("@{nick}"),
                    style: PartStyle::Mention {
                        user_id: Some(uid),
                        pill: false,
                    },
                });
                return;
            }
            out.push(CommandPart {
                text: value.to_display_string(),
                style: PartStyle::Strong,
            });
        }
        OPTION_CHANNEL => {
            if let Some(cid) = value.as_id()
                && let Some(name) = resolver.channel_name(cid)
            {
                out.push(CommandPart {
                    text: format!("#{name}"),
                    style: PartStyle::Mention {
                        user_id: None,
                        pill: false,
                    },
                });
                return;
            }
            out.push(CommandPart {
                text: value.to_display_string(),
                style: PartStyle::Strong,
            });
        }
        OPTION_ROLE => {
            if let Some(rid) = value.as_id()
                && let Some(name) = resolver.role_name(rid)
            {
                out.push(CommandPart {
                    text: format!("@{name}"),
                    style: PartStyle::Mention {
                        user_id: None,
                        pill: false,
                    },
                });
                return;
            }
            out.push(CommandPart {
                text: value.to_display_string(),
                style: PartStyle::Strong,
            });
        }
        OPTION_MENTIONABLE => {
            if let Some(id) = value.as_id() {
                if let Some(role) = resolver.role_name(id) {
                    // Module 267508 omits `...W` (`mention_0qTdvW`) on a MENTIONABLE role, keeping `wrapper_NDaLCQ`'s pill.
                    out.push(CommandPart {
                        text: format!("@{role}"),
                        style: PartStyle::Mention {
                            user_id: None,
                            pill: true,
                        },
                    });
                    return;
                }
                if let Some(nick) = resolver.user_name(id) {
                    out.push(CommandPart {
                        text: format!("@{nick}"),
                        style: PartStyle::Mention {
                            user_id: Some(id),
                            pill: false,
                        },
                    });
                    return;
                }
            }
            out.push(CommandPart {
                text: value.to_display_string(),
                style: PartStyle::Strong,
            });
        }
        OPTION_ATTACHMENT => {
            out.push(CommandPart {
                text: attachment_label.to_owned(),
                style: PartStyle::Strong,
            });
        }
        _ => {
            let text = spec
                .and_then(|s| s.choices.iter().find(|c| c.value.matches_choice(value)))
                .map(|choice| choice.display_name().to_owned())
                .unwrap_or_else(|| value.to_display_string());
            out.push(CommandPart {
                text,
                style: PartStyle::Strong,
            });
        }
    }
}

/// Plain text copied from the popout (`n.current?.textContent?.trim() ?? ""` in module 267508 `onCopy`).
pub(super) fn plain_text(parts: &[CommandPart]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str(&part.text);
    }
    out.trim().to_owned()
}

pub(super) fn fetch_key(channel: Id, message: Id) -> String {
    format!("{FETCH_PREFIX}{channel}:{message}")
}

/// `Rsh.MESSAGE_INTERACTION_DATA(channelId, messageId)` (module 652215 / 706727 `S7`).
pub(super) fn fetch_route(channel: Id, message: Id) -> String {
    format!("/channels/{channel}/messages/{message}/interaction-data")
}

pub(super) fn shadow_high() -> gpui::BoxShadow {
    let light = theme() == Theme::Light;
    gpui::BoxShadow {
        color: gpui::hsla(0., 0., 0., if light { 0.12 } else { 0.24 }),
        offset: point(px(0.), px(12.)),
        blur_radius: px(if light { 36. } else { 24. }),
        spread_radius: px(0.),
        inset: false,
    }
}

/// `Spinner` type `SPINNING_CIRCLE` (module 289873) `size` wide: three staggered arcs rotating over 2s. The popout's
/// `.spinner_0qTdvW` is 16x16, the default `inner_3H5mjG` 32x32; the arcs scale with it.
pub(super) fn spinning_circle(size: f32) -> impl IntoElement {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    let reduced = super::motion::reduced();
    let light = theme() == Theme::Light;
    let c1 = color("--brand-500");
    let c2 = color("--text-brand");
    let c3 = color("--text-brand");
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let elapsed = if reduced {
                0.35_f32
            } else {
                START.elapsed().as_secs_f32()
            };
            let cx = bounds.origin.x + bounds.size.width * 0.5;
            let cy = bounds.origin.y + bounds.size.height * 0.5;
            let radius = 6.2_f32 * size / 16.;
            let base_rot = (elapsed / 2.0) * std::f32::consts::TAU + 280_f32.to_radians();
            // Back to front: path3 (0.23s delay), path2 (0.15s delay, opacity 0.6), path (0s delay).
            let rings = [
                (0.23_f32, c3, if light { 0.3_f32 } else { 1.0_f32 }),
                (0.15_f32, c2, 0.6_f32),
                (0.0_f32, c1, 1.0_f32),
            ];
            for (delay, mut rgba, alpha) in rings {
                rgba.a *= alpha;
                let phase = ((elapsed - delay).rem_euclid(2.0)) / 2.0;
                // Approximates `spinner-spinning-circle-dash_3H5mjG` grow/shrink over the 2s loop.
                let sweep = if phase < 0.5 {
                    let t = phase * 2.0;
                    (0.12 + 0.58 * t) * std::f32::consts::TAU
                } else {
                    let t = (phase - 0.5) * 2.0;
                    (0.70 - 0.58 * t) * std::f32::consts::TAU
                };
                let start = base_rot + phase * std::f32::consts::TAU * 0.65;
                let segments = 24;
                let mut path = gpui::PathBuilder::stroke(px(1.9 * size / 16.));
                for step in 0..=segments {
                    let angle = start + sweep * (step as f32 / segments as f32);
                    let (sin, cos) = angle.sin_cos();
                    let at = point(cx + px(radius * cos), cy + px(radius * sin));
                    if step == 0 {
                        path.move_to(at);
                    } else {
                        path.line_to(at);
                    }
                }
                if let Ok(built) = path.build() {
                    window.paint_path(built, rgba);
                }
            }
            if !reduced {
                window.request_animation_frame();
            }
        },
    )
    .size(px(size))
    .flex_none()
}

/// `.tooltipPointer_0qTdvW`: 10x5 triangle filled with `--background-surface-high`.
fn pointer(up: bool) -> impl IntoElement {
    let fill = color("--background-surface-high");
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let x = bounds.origin.x;
            let y = bounds.origin.y;
            let w = bounds.size.width;
            let h = bounds.size.height;
            let mut path = gpui::PathBuilder::fill();
            if up {
                path.move_to(point(x + w * 0.5, y));
                path.line_to(point(x + w, y + h));
                path.line_to(point(x, y + h));
            } else {
                path.move_to(point(x, y));
                path.line_to(point(x + w, y));
                path.line_to(point(x + w * 0.5, y + h));
            }
            path.close();
            if let Ok(built) = path.build() {
                window.paint_path(built, fill);
            }
        },
    )
    .w(px(POINTER_W))
    .h(px(POINTER_H))
    .flex_none()
}

fn opens_below(anchor: Bounds<Pixels>, viewport_h: f32) -> bool {
    let top = f32::from(anchor.top());
    let bottom = f32::from(anchor.bottom());
    top < MIN_TOP_ROOM && (viewport_h - bottom) > top
}

impl Root {
    fn channel_guild_id(&self, channel: Id) -> Option<Id> {
        for guild in &self.stores.guilds {
            if guild.channels.iter().any(|c| c.id == channel)
                || guild.threads.iter().any(|t| t.id == channel)
            {
                return Some(guild.id);
            }
        }
        self.guild
    }

    fn message_interaction_data(&self, channel: Id, message: Id) -> Option<&InteractionData> {
        self.stores
            .messages
            .get(&channel)?
            .iter()
            .find(|known| known.id == message)?
            .extra
            .interaction_data
            .as_deref()
    }

    fn request_interaction_data(&mut self, channel: Id, message: Id) {
        let needs_fetch = match self.message_interaction_data(channel, message) {
            None => true,
            Some(data) => data.needs_application_command(),
        };
        if !needs_fetch {
            return;
        }
        let key = fetch_key(channel, message);
        if self.requested.insert(key.clone()) {
            let _ = self.requests.send(Request::Fetch {
                key,
                route: fetch_route(channel, message),
            });
        }
    }

    /// Toggles the command data popout for `(channel, message)` (module 21299 `K`, module 267508 `es`).
    pub(super) fn open_command_popout(
        &mut self,
        channel: Id,
        message: Id,
        anchor: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self
            .command_popout
            .as_ref()
            .is_some_and(|open| open.channel == channel && open.message == message)
        {
            self.close_command_popout(cx);
            return;
        }
        self.tip = None;
        self.tip_pending = None;
        self.command_popout = Some(CommandPopout {
            channel,
            message,
            anchor,
            failed: false,
        });
        self.request_interaction_data(channel, message);
        self.link_popout(super::keyboard::Layer::CommandPopout);
        cx.notify();
    }

    pub(super) fn close_command_popout(&mut self, cx: &mut Context<Self>) {
        if self.command_popout.take().is_some() {
            self.drop_popout_links(super::keyboard::Layer::CommandPopout);
            cx.notify();
        }
    }

    pub(super) fn command_popout_anchor(&self) -> Option<Bounds<Pixels>> {
        self.command_popout.as_ref().map(|open| open.anchor)
    }

    /// `LOAD_MESSAGE_INTERACTION_DATA_SUCCESS` (module 596344) or error state for retry.
    pub(super) fn command_popout_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) {
        let Some(rest) = key.strip_prefix(FETCH_PREFIX) else {
            return;
        };
        let Some((channel_s, message_s)) = rest.split_once(':') else {
            return;
        };
        let (Ok(channel), Ok(message)) = (channel_s.parse::<Id>(), message_s.parse::<Id>()) else {
            return;
        };
        if is_fetch_failure(body) {
            // Allow retry both from the in-popout Retry action and by closing and reopening.
            self.requested.remove(key);
            if let Some(open) = self.command_popout.as_mut()
                && open.channel == channel
                && open.message == message
            {
                open.failed = true;
            }
            cx.notify();
            return;
        }
        let Some(data) = InteractionData::from_value(body) else {
            self.requested.remove(key);
            if let Some(open) = self.command_popout.as_mut()
                && open.channel == channel
                && open.message == message
            {
                open.failed = true;
            }
            cx.notify();
            return;
        };
        self.stores
            .set_message_interaction_data(channel, message, data);
        if let Some(open) = self.command_popout.as_mut()
            && open.channel == channel
            && open.message == message
        {
            open.failed = false;
        }
        cx.notify();
    }

    pub(super) fn retry_command_popout(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.command_popout.as_mut() else {
            return;
        };
        let (channel, message) = (open.channel, open.message);
        open.failed = false;
        self.requested.remove(&fetch_key(channel, message));
        self.request_interaction_data(channel, message);
        cx.notify();
    }

    /// Plain text of the open command popout for `Ctrl+C` when no narrower selection is active (`onCopy`, module 267508).
    pub(super) fn command_popout_copy_text(&self) -> Option<String> {
        let open = self.command_popout.as_ref()?;
        let data = self.message_interaction_data(open.channel, open.message)?;
        let guild_id = self.channel_guild_id(open.channel);
        let resolver = RootResolver {
            root: self,
            guild_id,
            data,
        };
        let parts = format_command_parts(data, &resolver, dc_intl::t("nONJVc"));
        let text = plain_text(&parts);
        (!text.is_empty()).then_some(text)
    }

    fn build_command_pieces(&self, channel: Id, data: &InteractionData) -> (Vec<Piece>, Vec<Option<Id>>) {
        let guild_id = self.channel_guild_id(channel);
        let resolver = RootResolver {
            root: self,
            guild_id,
            data,
        };
        let parts = format_command_parts(data, &resolver, dc_intl::t("nONJVc"));
        let mut pieces = Vec::with_capacity(parts.len());
        let mut click_users = Vec::with_capacity(parts.len());
        for part in parts {
            let mut run_font: Font = font(ui_font());
            run_font.features = kerning();
            run_font.letter_spacing = super::ui_letter_spacing();
            run_font.fallbacks = Some(crate::intl::font_fallbacks());
            let (piece_color, boxed, hover, user_click) = match part.style {
                PartStyle::Default => (hsla("--text-default"), None, None, None),
                PartStyle::Strong => (hsla("--text-strong"), None, None, None),
                PartStyle::Mention { user_id, pill } => {
                    run_font.weight = FontWeight(500.);
                    let boxed = pill.then(|| BoxStyle {
                        padding_x: px(2.),
                        height: px(19.),
                        top: px(0.5),
                        background: hsla("--mention-background"),
                        radius: px(3.),
                        text_line_height: px(20.),
                        text_top: px(0.),
                        name: true,
                        ..BoxStyle::default()
                    });
                    let hover = user_id.map(|_| (hsla("--brand-500"), hsla("--white")));
                    (hsla("--mention-foreground"), boxed, hover, user_id)
                }
            };
            pieces.push(Piece {
                text: part.text,
                font: run_font,
                size: px(16.),
                color: piece_color,
                underline: false,
                strike: false,
                boxed,
                image: None,
                hover,
                hover_underline: user_click.is_some(),
                gradient: None,
                wiggle: None,
                highlight: None,
            });
            click_users.push(user_click);
        }
        (pieces, click_users)
    }

    pub(super) fn command_popout_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.command_popout.as_ref()?;
        let data = self.message_interaction_data(open.channel, open.message);
        let content: AnyElement = if let Some(data) = data {
            let (pieces, click_users) = self.build_command_pieces(open.channel, data);
            let mut text_el = inline(pieces, px(20.))
                .selectable(
                    (open.message, COMMAND_POPOUT_BLOCK_OFFSET),
                    self.selection.clone(),
                    hsla_from(SELECTION),
                )
                .shrink_width();
            if click_users.iter().any(Option::is_some) {
                let root = self.weak.clone();
                text_el = text_el.on_piece_click(move |index, _, cx| {
                    if let Some(Some(user_id)) = click_users.get(index).copied() {
                        let _ = root.update(cx, |this, cx| {
                            this.close_command_popout(cx);
                            this.open_full_profile_modal(user_id, cx);
                        });
                    }
                });
            }
            div()
                .max_w(px(MAX_WIDTH - PAD_X * 2.))
                .child(text_el)
                .into_any_element()
        } else if open.failed {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(14.))
                .line_height(px(20.))
                .child(
                    div()
                        .min_w_0()
                        .text_color(color("--text-muted"))
                        .child(SharedString::from(dc_intl::t("O1iRT8"))),
                )
                .child(
                    div()
                        .id("command-popout-retry")
                        .cursor_pointer()
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-link"))
                        .hover(|style| style.underline())
                        .child(SharedString::from(dc_intl::t("5911Lb")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.retry_command_popout(cx);
                        })),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .justify_center()
                .child(spinning_circle(SPINNER_SIZE))
                .into_any_element()
        };

        let below = opens_below(open.anchor, self.viewport.1);
        let (corner, at, side) = if below {
            (
                gpui::Anchor::TopCenter,
                point(open.anchor.center().x, open.anchor.bottom() + px(GAP)),
                PopSide::Bottom,
            )
        } else {
            (
                gpui::Anchor::BottomCenter,
                point(open.anchor.center().x, open.anchor.top() - px(GAP)),
                PopSide::Top,
            )
        };

        let bubble = div()
            .id("command-popout-tooltip")
            .max_w(px(MAX_WIDTH))
            .px(px(PAD_X))
            .py(px(PAD_Y))
            .rounded(px(5.))
            .bg(color("--background-surface-high"))
            .shadow(vec![shadow_border(), shadow_high()])
            .text_size(px(16.))
            .line_height(px(20.))
            .text_color(color("--text-default"))
            .child(content);

        let container = div()
            .id("command-popout-card")
            .debug_selector(|| "command-popout-card".to_owned())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .occlude()
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .popout("command-popout", PopKind::Fade, side)
            .when(below, |card| card.child(pointer(true)))
            .child(bubble)
            .when(!below, |card| card.child(pointer(false)))
            .child(self.popout_card_probe(super::keyboard::Layer::CommandPopout));

        Some(
            deferred(
                anchored()
                    .anchor(corner)
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(super::keyboard::outside(
                        container,
                        super::keyboard::Layer::CommandPopout,
                        cx,
                    )),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeResolver {
        users: HashMap<Id, String>,
        channels: HashMap<Id, String>,
        roles: HashMap<Id, String>,
    }

    impl OptionResolver for FakeResolver {
        fn user_name(&self, id: Id) -> Option<String> {
            self.users.get(&id).cloned()
        }
        fn channel_name(&self, id: Id) -> Option<String> {
            self.channels.get(&id).cloned()
        }
        fn role_name(&self, id: Id) -> Option<String> {
            self.roles.get(&id).cloned()
        }
    }

    #[test]
    fn nested_subcommand_formats_resolved_values_choices_and_missing_fallbacks() {
        let data = InteractionData::from_value(&json!({
            "id": "10",
            "name": "efficiency",
            "type": 1,
            "options": [{
                "type": 2,
                "name": "stats",
                "options": [{
                    "type": 1,
                    "name": "report",
                    "options": [
                        {"type": 3, "name": "mode", "value": "fast"},
                        {"type": 6, "name": "user", "value": "101"},
                        {"type": 6, "name": "missing_user", "value": "999"},
                        {"type": 7, "name": "channel", "value": "201"},
                        {"type": 8, "name": "role", "value": "301"},
                        {"type": 9, "name": "target_role", "value": "301"},
                        {"type": 9, "name": "target_user", "value": "101"},
                        {"type": 9, "name": "target_missing", "value": "404"},
                        {"type": 4, "name": "days", "value": 7},
                        {"type": 5, "name": "detailed", "value": true},
                        {"type": 11, "name": "file", "value": "8888"}
                    ]
                }]
            }],
            "application_command": {
                "id": "10",
                "name": "efficiency",
                "name_localized": "efficiency-loc",
                "options": [{
                    "name": "stats",
                    "name_localized": "metrics",
                    "options": [{
                        "name": "report",
                        "options": [
                            {"name": "mode", "choices": [{"name": "Fast", "name_localized": "Fast Mode", "value": "fast"}]},
                            {"name": "user"},
                            {"name": "missing_user"},
                            {"name": "channel"},
                            {"name": "role"},
                            {"name": "target_role"},
                            {"name": "target_user"},
                            {"name": "target_missing"},
                            {"name": "days"},
                            {"name": "detailed"},
                            {"name": "file"}
                        ]
                    }]
                }]
            }
        }))
        .unwrap();

        let resolver = FakeResolver {
            users: HashMap::from([(101, "Grace".into())]),
            channels: HashMap::from([(201, "general".into())]),
            roles: HashMap::from([(301, "Mods".into())]),
        };

        let parts = format_command_parts(&data, &resolver, "[attachment]");
        assert_eq!(
            plain_text(&parts),
            "/efficiency-loc metrics report mode: Fast Mode user: @Grace missing_user: 999 channel: #general role: @Mods target_role: @Mods target_user: @Grace target_missing: 404 days: 7 detailed: true file: [attachment]"
        );
        // Resolved user mention opens profile modal; missing user falls back to Strong raw ID.
        assert!(parts.contains(&CommandPart {
            text: "@Grace".into(),
            style: PartStyle::Mention {
                user_id: Some(101),
                pill: false,
            },
        }));
        assert!(parts.contains(&CommandPart {
            text: "999".into(),
            style: PartStyle::Strong,
        }));
        // MENTIONABLE role keeps pill background (module 267508 omits `...W`).
        assert!(parts.contains(&CommandPart {
            text: "@Mods".into(),
            style: PartStyle::Mention {
                user_id: None,
                pill: true,
            },
        }));
        assert!(parts.contains(&CommandPart {
            text: "[attachment]".into(),
            style: PartStyle::Strong,
        }));
    }

    #[test]
    fn context_menu_commands_are_plain_and_chat_commands_open_data_popout() {
        let make = |kind: u64, cmd_type: Option<u64>| {
            let mut val = json!({
                "id": "1", "channel_id": "2", "type": kind, "content": "hi",
                "timestamp": "2026-12-16T00:00:00Z",
                "author": {"id": "3", "username": "bot", "bot": true},
                "interaction": {"id": "4", "type": 2, "name": "launch_game", "user": {"id": "5", "username": "u"}}
            });
            if let Some(ct) = cmd_type {
                val["interaction_metadata"] = json!({"type": 2, "command_type": ct});
            }
            Message::from_value(&val).unwrap()
        };
        assert_eq!(trigger_kind(&make(20, Some(1))), CommandTriggerKind::DataPopout);
        assert_eq!(trigger_kind(&make(26, Some(1))), CommandTriggerKind::DataPopout);
        assert_eq!(trigger_kind(&make(23, Some(2))), CommandTriggerKind::Plain);
        assert_eq!(trigger_kind(&make(23, Some(3))), CommandTriggerKind::Plain);
        assert_eq!(
            trigger_kind(&make(0, Some(4))),
            CommandTriggerKind::PrimaryEntryPoint
        );
        assert_eq!(format_entry_point_name("launch_game"), "Launch game");
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::{RequestQueue, Update, request_channel};
    use gpui::{Entity, Modifiers, MouseButton, VisualTestContext};
    use serde_json::json;

    const ME: u64 = 1;
    const GUILD: u64 = 100;
    const CHANNEL: u64 = 200;
    const BOT: u64 = 300;
    const CMD_MSG: u64 = 400;
    const CTX_MSG: u64 = 401;

    fn setup(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, rx) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "grace"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"id": GUILD.to_string(), "name": "Test"},
                        "roles": [
                            {"id": GUILD.to_string(), "name": "@everyone", "permissions": "0", "position": 0},
                            {"id": "910", "name": "Moderators", "permissions": "0", "position": 1}
                        ],
                        "channels": [{
                            "id": CHANNEL.to_string(),
                            "type": 0,
                            "name": "general",
                            "position": 0
                        }]
                    }],
                    "private_channels": []
                }),
            );
            root.guild = Some(GUILD);
            root.channel = Some(CHANNEL);
            root.stores.messages.insert(
                CHANNEL,
                vec![
                    Message::from_value(&json!({
                        "id": CMD_MSG.to_string(),
                        "channel_id": CHANNEL.to_string(),
                        "type": 20,
                        "content": "Efficiency result",
                        "timestamp": "2026-12-16T10:00:00.000000+00:00",
                        "author": {"id": BOT.to_string(), "username": "Helper", "bot": true},
                        "interaction": {
                            "id": "55",
                            "type": 2,
                            "name": "efficiency",
                            "user": {"id": ME.to_string(), "username": "grace"}
                        }
                    }))
                    .unwrap(),
                    Message::from_value(&json!({
                        "id": CTX_MSG.to_string(),
                        "channel_id": CHANNEL.to_string(),
                        "type": 23,
                        "content": "Translated",
                        "timestamp": "2026-12-16T10:00:05.000000+00:00",
                        "author": {"id": BOT.to_string(), "username": "Helper", "bot": true},
                        "interaction": {
                            "id": "56",
                            "type": 2,
                            "name": "Translate",
                            "user": {"id": ME.to_string(), "username": "grace"}
                        }
                    }))
                    .unwrap(),
                ],
            );
            root.rebuild_rows();
            cx.notify();
        });
        cx.run_until_parked();
        (root, rx, cx)
    }

    fn drain_interaction_fetches(rx: &mut RequestQueue) -> Vec<(String, String)> {
        let mut out = Vec::new();
        while let Some(req) = rx.try_recv() {
            if let Request::Fetch { key, route } = req
                && key.starts_with(FETCH_PREFIX)
            {
                out.push((key, route));
            }
        }
        out
    }

    fn run_on_big_stack(f: impl FnOnce(&mut gpui::TestAppContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || f(&mut gpui::TestAppContext::single()))
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn name_click_opens_popout_fetches_once_blocks_clicks_and_retries_after_error() {
        run_on_big_stack(|cx| {
            let (root, mut rx, cx) = setup(cx);

            // 1) No request before the popout opens.
            assert!(drain_interaction_fetches(&mut rx).is_empty());

            // 2) Clicking the command name opens the popout and sends one GET to /interaction-data.
            let trigger_center = root.read_with(cx, |root, _| {
                let key = SharedString::from(format!("command-trigger-{CMD_MSG}"));
                root.tip_anchors
                    .borrow()
                    .get(&key)
                    .copied()
                    .expect("command trigger laid out")
                    .center()
            });
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();

            assert!(root.read_with(cx, |root, _| root.command_popout.is_some()));
            let fetches = drain_interaction_fetches(&mut rx);
            assert_eq!(
                fetches,
                vec![(
                    fetch_key(CHANNEL, CMD_MSG),
                    format!("/channels/{CHANNEL}/messages/{CMD_MSG}/interaction-data"),
                )]
            );

            // 3) Clicking inside the popout (left or right) does not reach the message behind it.
            let popout_center = root.read_with(cx, |root, _| {
                root.keys
                    .links
                    .card(super::super::keyboard::Layer::CommandPopout)
                    .expect("popout card measured")
                    .center()
            });
            cx.simulate_mouse_down(popout_center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(popout_center, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_down(popout_center, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(popout_center, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| {
                root.command_popout.is_some() && root.context.open.is_none()
            }));

            // 4) Error response marks the popout failed and allows retry.
            root.update(cx, |root, cx| {
                root.update(
                    Update::Fetched {
                        key: fetch_key(CHANNEL, CMD_MSG),
                        body: json!({"ok": false, "fetch_failed": true, "status": 500, "body": {}}),
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| {
                root.command_popout.as_ref().is_some_and(|p| p.failed)
                    && root.message_interaction_data(CHANNEL, CMD_MSG).is_none()
            }));

            // 5) Closing and reopening after an error retries the request (official `useEffect` remount),
            //    and in-popout Retry also retries after another error.
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| root.command_popout.is_none()));
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();
            let reopen_fetches = drain_interaction_fetches(&mut rx);
            assert_eq!(reopen_fetches.len(), 1);
            assert_eq!(
                reopen_fetches[0].1,
                format!("/channels/{CHANNEL}/messages/{CMD_MSG}/interaction-data")
            );
            root.update(cx, |root, cx| {
                root.update(
                    Update::Fetched {
                        key: fetch_key(CHANNEL, CMD_MSG),
                        body: json!({"ok": false, "fetch_failed": true, "status": 503, "body": {}}),
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| {
                root.command_popout.as_ref().is_some_and(|p| p.failed)
            }));
            root.update(cx, |root, cx| root.retry_command_popout(cx));
            cx.run_until_parked();
            let retry_fetches = drain_interaction_fetches(&mut rx);
            assert_eq!(retry_fetches.len(), 1);
            assert_eq!(
                retry_fetches[0].1,
                format!("/channels/{CHANNEL}/messages/{CMD_MSG}/interaction-data")
            );

            // 6) Success populates interaction_data and formats resolved options + plain text copy.
            root.update(cx, |root, cx| {
                root.update(
                    Update::Fetched {
                        key: fetch_key(CHANNEL, CMD_MSG),
                        body: json!({
                            "id": "55",
                            "name": "efficiency",
                            "type": 1,
                            "options": [
                                {"type": 6, "name": "user", "value": ME.to_string()},
                                {"type": 7, "name": "channel", "value": CHANNEL.to_string()},
                                {"type": 8, "name": "role", "value": "910"}
                            ],
                            "application_command": {
                                "id": "55",
                                "name": "efficiency",
                                "options": [
                                    {"name": "user"},
                                    {"name": "channel"},
                                    {"name": "role"}
                                ]
                            }
                        }),
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            let copied = root.read_with(cx, |root, _| root.command_popout_copy_text());
            assert_eq!(
                copied.as_deref(),
                Some("/efficiency user: @grace channel: #general role: @Moderators")
            );

            // 7) Closing and reopening never re-fetches once loaded (one request per message).
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| root.command_popout.is_none()));
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();
            assert!(root.read_with(cx, |root, _| root.command_popout.is_some()));
            assert!(drain_interaction_fetches(&mut rx).is_empty());

            // 8) Context-menu command (type 23) has no clickable trigger anchor.
            assert!(root.read_with(cx, |root, _| {
                let key = SharedString::from(format!("command-trigger-{CTX_MSG}"));
                !root.tip_anchors.borrow().contains_key(&key)
            }));
        });
    }

    #[test]
    fn sending_command_carries_interaction_data_and_opens_without_fetching() {
        run_on_big_stack(|cx| {
            let (root, mut rx, cx) = setup(cx);
            let _ = drain_interaction_fetches(&mut rx);
            root.update(cx, |root, cx| {
                root.interaction_ui.hold_posts = true;
                root.start_command_interaction(
                    "deploy",
                    &BOT.to_string(),
                    "Helper",
                    json!({
                        "nonce": "n-sending-1",
                        "data": {
                            "id": "77",
                            "name": "deploy",
                            "type": 1,
                            "options": [{"type": 3, "name": "env", "value": "prod"}],
                            "application_command": {
                                "id": "77",
                                "name": "deploy",
                                "options": [{"name": "env"}]
                            }
                        }
                    }),
                    Vec::new(),
                    cx,
                );
            });
            cx.run_until_parked();

            let sending_id = root.read_with(cx, |root, _| {
                root.interaction_ui
                    .locals
                    .get("n-sending-1")
                    .expect("local sending command")
                    .message
            });
            let trigger_center = root.read_with(cx, |root, _| {
                let key = SharedString::from(format!("command-trigger-{sending_id}"));
                root.tip_anchors
                    .borrow()
                    .get(&key)
                    .copied()
                    .expect("sending command trigger laid out")
                    .center()
            });
            cx.simulate_click(trigger_center, Modifiers::none());
            cx.run_until_parked();
            assert!(drain_interaction_fetches(&mut rx).is_empty());
            assert_eq!(
                root.read_with(cx, |root, _| root.command_popout_copy_text())
                    .as_deref(),
                Some("/deploy env: prod")
            );
        });
    }
}
