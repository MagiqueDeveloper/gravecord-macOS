//! Announcement channels (type 5): the Follow button in the header and in place of the composer, the Follow modal
//! (module 464035), and Publish on an own message with its confirm (modules 891522 and 10502).
//!
//! Nothing here has been seen in the official client yet (no second Community server to capture): every layout value
//! is read from the modules and stylesheets named at each place, and the rest is marked as assumed. The harness never
//! sends a follow or a publish.

use super::tooltip::{Body, Side, Tip};
use super::{Root, color, icon, modal};
use crate::net::Request;
use crate::parity::Parity;
use dc_state::{Channel, ChannelKind, Id, Message, User, permissions};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, Rgba, SharedString, Window, deferred, div, img,
    prelude::*, px, rgba, svg,
};
use serde_json::json;
use std::collections::HashMap;

/// The keys the answers come back under (`Update::Fetched`).
pub(super) const FOLLOW_KEY: &str = "channel-follow";
pub(super) const CROSSPOST_KEY: &str = "channel-crosspost";
pub(super) const STATS_KEY: &str = "follower-stats:";

/// `ChannelKind::Other(5)`: `GUILD_ANNOUNCEMENT`.
const ANNOUNCEMENT: ChannelKind = ChannelKind::Other(5);
/// `TOO_MANY_WEBHOOKS` (module 652215): 30007.
const TOO_MANY_WEBHOOKS: u64 = 30007;

/// Which select of the Follow modal is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Select {
    Guild,
    Channel,
}

/// Module 505859's pictures: `u` for the dark themes (`M` of module 462887), `h` for light.
const FOLLOW_ART_DARK: [&str; 3] = [
    "https://discord.com/assets/6dadee9234160dc1.svg",
    "https://discord.com/assets/62d886a31822c89a.svg",
    "https://discord.com/assets/377cb29b8f197452.svg",
];
const FOLLOW_ART_LIGHT: [&str; 3] = [
    "https://discord.com/assets/36668e0a5832822f.svg",
    "https://discord.com/assets/3a31d989497ba4f1.svg",
    "https://discord.com/assets/f959ee6e6a8d2d0b.svg",
];
/// Module 505859's lines ("What a nice addition to your server. Lookin' real ... in here.").
const FOLLOW_LINES: [&str; 10] = [
    "w2o/60", "FiAvKg", "vKUFek", "veQl5T", "Pxb7BR", "W03w++", "95HTb5", "+XFelz", "hedHel",
    "jgC65t",
];

/// The picture for the current theme.
fn follow_art(index: usize) -> &'static str {
    if matches!(super::theme(), super::Theme::Light) {
        FOLLOW_ART_LIGHT[index]
    } else {
        FOLLOW_ART_DARK[index]
    }
}

/// The Follow modal's state (`B` of module 464035): the announcement channel, the chosen server and channel.
pub(super) struct FollowModal {
    pub(super) channel: Id,
    guild: Option<Id>,
    destination: Option<Id>,
    pub(super) open: Option<Select>,
    error: Option<String>,
    busy: bool,
}

/// `getFollowerStatsForChannel`: what the confirm of a publish says.
#[derive(Clone, Copy, Default)]
pub(super) struct FollowerStats {
    pub guilds_following: Option<u64>,
    pub users_seen: Option<u64>,
}

/// One server the account may follow into: the channels in it with Manage Webhooks.
struct Target {
    guild: Id,
    name: String,
    channels: Vec<(Id, String)>,
}

pub(super) type StatsMap = HashMap<Id, FollowerStats>;

/// `--radius-sm` of the design system (module 952007): 8px.
const RADIUS_SM: f32 = 8.;
/// `em.TpD` (module 652215): default role colour `#99aab5`.
const DEFAULT_ROLE_COLOR: u32 = 0x99aab5;
/// `p.yC` (module 488926): permissions that grant access to Server Settings (`canAccessGuildSettings`).
const GUILD_SETTINGS_ACCESS: u64 = permissions::MANAGE_GUILD
    | permissions::MANAGE_ROLES
    | permissions::ADMINISTRATOR
    | permissions::BAN_MEMBERS
    | permissions::MANAGE_NICKNAMES
    | permissions::CREATE_GUILD_EXPRESSIONS
    | permissions::MANAGE_GUILD_EXPRESSIONS
    | permissions::MANAGE_WEBHOOKS
    | permissions::VIEW_AUDIT_LOG
    | permissions::VIEW_GUILD_ANALYTICS;
/// `C.M` (module 402655): permissions that grant access to the Members safety page (`canAccessMemberSafetyPage`).
const MEMBER_SAFETY_ACCESS: u64 = permissions::ADMINISTRATOR
    | permissions::MANAGE_GUILD
    | permissions::BAN_MEMBERS
    | permissions::KICK_MEMBERS
    | permissions::MODERATE_MEMBERS
    | permissions::MANAGE_ROLES
    | permissions::MANAGE_NICKNAMES;
/// Anchor key for the `+N` access-row overflow button (`342952.js`).
const ACCESS_OVERFLOW_ANCHOR: &str = "private-access-overflow";

/// `A` in module 891522 `sD`: whether the role chips in the private channel welcome row are clickable buttons
/// opening Server Settings > Members filtered on that role.
fn can_open_role_members(guild_perms: u64) -> bool {
    guild_perms & GUILD_SETTINGS_ACCESS != 0 && guild_perms & MEMBER_SAFETY_ACCESS != 0
}

/// CSS `color-mix(in oklch, c1 w1, c2 (1 - w1))` for `.role_p3g15p`, `.roleColor_p3g15p` and `.role_ZsHRs7:hover`.
fn color_mix_oklch(c1: Rgba, w1: f32, c2: Rgba) -> Rgba {
    fn srgb_to_linear(v: f64) -> f64 {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    fn linear_to_srgb(v: f64) -> f64 {
        let v = v.clamp(0., 1.);
        if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    }
    fn to_oklch(c: Rgba) -> (f64, f64, Option<f64>) {
        let r = srgb_to_linear(f64::from(c.r));
        let g = srgb_to_linear(f64::from(c.g));
        let b = srgb_to_linear(f64::from(c.b));
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let big_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
        let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
        let b_ch = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
        let chroma = a.hypot(b_ch);
        let hue = (chroma > 1e-6).then(|| b_ch.atan2(a));
        (big_l, chroma, hue)
    }

    let w1 = f64::from(w1.clamp(0., 1.));
    let w2 = 1. - w1;
    let a1 = f64::from(c1.a) * w1;
    let a2 = f64::from(c2.a) * w2;
    let out_a = a1 + a2;
    if out_a <= 1e-6 {
        return Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };
    }
    let (l1, ch1, h1) = to_oklch(c1);
    let (l2, ch2, h2) = to_oklch(c2);
    let big_l = (l1 * a1 + l2 * a2) / out_a;
    let chroma = (ch1 * a1 + ch2 * a2) / out_a;
    let hue = match (h1, h2) {
        (Some(h1), Some(h2)) => {
            let mut d = h2 - h1;
            if d > std::f64::consts::PI {
                d -= std::f64::consts::TAU;
            } else if d < -std::f64::consts::PI {
                d += std::f64::consts::TAU;
            }
            h1 + w2 * d
        }
        (Some(h), None) | (None, Some(h)) => h,
        (None, None) => 0.,
    };
    let a_ch = chroma * hue.cos();
    let b_ch = chroma * hue.sin();
    let l = (big_l + 0.3963377774 * a_ch + 0.2158037573 * b_ch).powi(3);
    let m = (big_l - 0.1055613458 * a_ch - 0.0638541728 * b_ch).powi(3);
    let s = (big_l - 0.0894841775 * a_ch - 1.2914855480 * b_ch).powi(3);
    let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    Rgba {
        r: linear_to_srgb(r) as f32,
        g: linear_to_srgb(g) as f32,
        b: linear_to_srgb(b) as f32,
        a: out_a.clamp(0., 1.) as f32,
    }
}

/// Module 63104 + 7250 `d.j`: picks `--white` or `--primary-630` for the linked-role link glyph by WCAG contrast.
fn linked_role_icon_color(background: Rgba) -> Rgba {
    fn luminance(c: Rgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }
    fn contrast(a: f32, b: f32) -> f32 {
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
    let white = color("--white");
    let dark = color("--primary-630");
    let bg = luminance(background);
    if contrast(bg, luminance(white)) > contrast(bg, luminance(dark)) {
        white
    } else {
        dark
    }
}

/// `sv.aH({ forceRoles: { [role]: role }, context: channel })` (module 488926): channel permissions granted to a
/// synthetic member holding only `@everyone` and `role`.
fn forced_role_channel_permissions(
    guild: &dc_state::Guild,
    overwrites: &[permissions::Overwrite],
    role: Id,
) -> u64 {
    let everyone = guild.role_permissions.get(&guild.id).copied().unwrap_or(0);
    let own = guild.role_permissions.get(&role).copied().unwrap_or(0);
    let mut total = everyone | own;
    if total & permissions::ADMINISTRATOR != 0 {
        return permissions::ALL;
    }
    if let Some(entry) = overwrites
        .iter()
        .find(|entry| entry.kind == 0 && entry.id == guild.id)
    {
        total = (total & !entry.deny) | entry.allow;
    }
    if let Some(entry) = overwrites
        .iter()
        .find(|entry| entry.kind == 0 && entry.id == role)
    {
        total = (total & !entry.deny) | entry.allow;
    }
    total
}

/// Module 891522 `sD` (`m`): every non-`@everyone` role in the server (including managed bot roles) whose
/// `forceRoles` channel permissions carry `ADMINISTRATOR` or `VIEW_CHANNEL`, in `getSortedRoles` order
/// (module 7864: highest position first, lowest id first).
fn private_role_ids(guild: &dc_state::Guild, overwrites: &[permissions::Overwrite]) -> Vec<Id> {
    let mask = permissions::ADMINISTRATOR | permissions::VIEW_CHANNEL;
    let mut roles: Vec<Id> = guild
        .roles
        .keys()
        .copied()
        .filter(|&id| id != guild.id)
        .filter(|&id| forced_role_channel_permissions(guild, overwrites, id) & mask != 0)
        .collect();
    roles.sort_unstable_by_key(|id| {
        (
            std::cmp::Reverse(guild.role_info.get(id).map_or(0, |role| role.position)),
            *id,
        )
    });
    roles
}

/// Candidate user ids that module 891522 `sD` considers for the private channel access row: the server owner first,
/// then every member overwrite (`type === 1`) in overwrite order, deduplicated.
pub(super) fn private_access_candidate_ids(
    guild: &dc_state::Guild,
    overwrites: &[permissions::Overwrite],
) -> Vec<Id> {
    let mut ids = Vec::new();
    if let Some(owner) = guild.owner_id {
        ids.push(owner);
    }
    for entry in overwrites {
        if entry.kind == 1 && !ids.contains(&entry.id) {
            ids.push(entry.id);
        }
    }
    ids
}

/// `sv.$3({ permission: ADMINISTRATOR, user, context: channel })` (module 488926) for a guild user: the owner
/// holds Administrator (unless View Server As Role is active for the current account), otherwise any role with
/// Administrator grants it unless the member is pending screening.
fn user_is_admin_in_guild(
    guild: &dc_state::Guild,
    user_id: Id,
    member_roles: Option<&[Id]>,
    member_pending: bool,
    me: Option<permissions::Me>,
) -> bool {
    let is_me = me.is_some_and(|me| me.id == user_id);
    let mfa_strips = is_me && guild.mfa_level == 1 && me.is_some_and(|me| !me.mfa_enabled);
    if mfa_strips {
        return false;
    }
    let viewing_roles = is_me && guild.viewing_roles.is_some();
    if !viewing_roles && guild.owner_id == Some(user_id) {
        return true;
    }
    if member_pending {
        return false;
    }
    let mut perms = guild.role_permissions.get(&guild.id).copied().unwrap_or(0);
    let roles = if viewing_roles {
        guild.viewing_roles.as_deref()
    } else {
        member_roles
    };
    for &role in roles.into_iter().flatten() {
        perms |= guild.role_permissions.get(&role).copied().unwrap_or(0);
    }
    perms & permissions::ADMINISTRATOR != 0
}

/// Module 891522 `sD` (`g`): loaded candidate users who either hold `ADMINISTRATOR` in the server or have
/// `VIEW_CHANNEL` allowed in their member overwrite.
fn private_access_people(
    guild: &dc_state::Guild,
    overwrites: &[permissions::Overwrite],
    stores: &dc_state::Stores,
) -> Vec<User> {
    let me = stores.me();
    let mut out = Vec::new();
    for id in private_access_candidate_ids(guild, overwrites) {
        let member = stores.members.get(guild.id, id);
        let user = stores
            .users
            .get(&id)
            .or_else(|| stores.current_user.as_ref().filter(|u| u.id == id))
            .or_else(|| member.map(|member| &member.user));
        let Some(user) = user else {
            continue;
        };
        let member_roles = member.map(|m| m.roles.as_slice()).or_else(|| {
            me.filter(|me| me.id == id)
                .map(|_| guild.my_roles.as_slice())
        });
        let member_pending = me.is_some_and(|me| me.id == id && guild.my_pending);
        let is_admin = user_is_admin_in_guild(guild, id, member_roles, member_pending, me);
        let has_view = overwrites
            .iter()
            .any(|entry| entry.kind == 1 && entry.id == id && entry.allow & permissions::VIEW_CHANNEL != 0);
        if is_admin || has_view {
            out.push(user.clone());
        }
    }
    out
}

/// Module 342952 `A` + `891522` `sD`: how the avatars block renders for `people_count` users and whether roles exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccessAvatarLayout {
    Empty,
    SingleWithNotice,
    Stack {
        visible: usize,
        overflow: Option<usize>,
    },
}

fn access_avatar_layout(people_count: usize, roles_empty: bool) -> AccessAvatarLayout {
    const MAX_USERS: usize = 5;
    if people_count == 0 {
        AccessAvatarLayout::Empty
    } else if people_count == 1 && roles_empty {
        AccessAvatarLayout::SingleWithNotice
    } else if people_count > MAX_USERS {
        AccessAvatarLayout::Stack {
            visible: MAX_USERS - 1,
            overflow: Some(people_count - MAX_USERS + 1),
        }
    } else {
        AccessAvatarLayout::Stack {
            visible: people_count,
            overflow: None,
        }
    }
}

/// Module 342952 `N`: `>99` past 99, otherwise `+{count}`.
fn overflow_count_label(count: usize) -> String {
    if count > 99 {
        ">99".to_owned()
    } else {
        format!("+{count}")
    }
}

impl Root {
    /// Avatars for loaded private-channel access people (`owner_id` and member overwrites).
    pub(super) fn request_private_access_avatars(&mut self) {
        let Some(users) = self.current_guild().and_then(|guild| {
            let channel = self.current_channel()?;
            if !self.channel_icon_facts(channel, false).private {
                return None;
            }
            Some(private_access_people(
                guild,
                &channel.overwrites,
                &self.stores,
            ))
        }) else {
            return;
        };
        for user in users {
            let (gkey, gurl) = self.guild_avatar_source(&user);
            self.request_image(gkey, gurl);
            let (key, url) = super::avatar_source(&user);
            self.request_image(key, url);
        }
    }

    fn access_avatar_24(&self, user: &User) -> gpui::Div {
        let picture = self
            .images
            .get(&self.guild_avatar_source(user).0)
            .or_else(|| self.images.get(&super::avatar_source(user).0))
            .cloned();
        let face = div()
            .flex_none()
            .size(px(24.))
            .rounded_full()
            .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(color("--text-strong"));
        match picture {
            Some(image) => face.child(img(image).size(px(24.)).rounded_full()),
            None => face.child(user.display_name().chars().take(1).collect::<String>()),
        }
    }

    fn private_channel_access(
        &self,
        guild: &dc_state::Guild,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let roles = private_role_ids(guild, &channel.overwrites);
        let people = private_access_people(guild, &channel.overwrites, &self.stores);
        let guild_perms = self
            .stores
            .me()
            .map_or(0, |me| permissions::guild_permissions(guild, me));
        let can_open_members = can_open_role_members(guild_perms);
        let guild_id = guild.id;
        let channel_id = channel.id;

        // `.members_88IrSD`: flex wrap, margin-top 16px; children carry their own margins.
        let mut access = div().flex().flex_wrap().mt(px(16.));
        match access_avatar_layout(people.len(), roles.is_empty()) {
            AccessAvatarLayout::Empty => {}
            AccessAvatarLayout::SingleWithNotice => {
                // Module 891522 `sD`: single user with no roles shows 24px avatar, `singleUserName_88IrSD`
                // (`margin-inline-start: 8px`, `iw.Ay.getName`), `\xa0`, and muted `rt0ERW` for anybody.
                let user = &people[0];
                let name = user.display_name().to_owned();
                let face = self.access_avatar_24(user);
                let entry =
                    self.profile_trigger(format!("access-user-{channel_id}-{}", user.id), user.id, face, cx);
                access = access.child(
                    div()
                        .flex()
                        .items_center()
                        .mr(px(12.))
                        .mb(px(6.))
                        .child(entry)
                        .child(
                            div()
                                .min_w_0()
                                .ml(px(8.))
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .text_color(color("--text-default"))
                                .child(crate::emoji_font::name(name)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .text_color(color("--text-muted"))
                                .child(format!("\u{00a0}{}", dc_intl::t("rt0ERW"))),
                        ),
                );
            }
            AccessAvatarLayout::Stack { visible, overflow } => {
                // Module 342952 `A` + `.avatars_88IrSD` (`mr 12px`, `mb 6px`) + `.avatar_NbMTpy.size24_NbMTpy`
                // (`mr -6px`, `isLast_NbMTpy` has `mr 0`).
                let mut avatars = div().flex().items_center().mr(px(12.)).mb(px(6.));
                for (index, user) in people.iter().take(visible).enumerate() {
                    let is_last = index + 1 == visible && overflow.is_none();
                    let tip_name = self.guild_display_name(user);
                    let face = self.access_avatar_24(user);
                    let entry = self.profile_trigger(
                        format!("access-user-{channel_id}-{}", user.id),
                        user.id,
                        face,
                        cx,
                    );
                    let entry = self.with_tip(
                        format!("access-user-tip-{channel_id}-{}", user.id),
                        Tip::body(Body::Text(tip_name.into()), Side::Top),
                        entry,
                        cx,
                    );
                    avatars = avatars.child(
                        div()
                            .when(!is_last, |el| el.mr(px(-6.)))
                            .child(entry),
                    );
                }
                if let Some(extra) = overflow {
                    avatars = avatars.child(
                        div()
                            .id(ACCESS_OVERFLOW_ANCHOR)
                            .relative()
                            .h(px(24.))
                            .min_w(px(24.))
                            .px(px(8.))
                            .rounded(px(16.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--interactive-text-default"))
                            .hover(|s| s.text_color(color("--interactive-text-hover")))
                            .child(self.anchor_probe(ACCESS_OVERFLOW_ANCHOR))
                            .child(overflow_count_label(extra))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if this.access_overflow == Some(channel_id) {
                                    this.access_overflow = None;
                                } else {
                                    this.access_overflow = Some(channel_id);
                                    this.request_private_access_avatars();
                                }
                                cx.notify();
                            })),
                    );
                }
                access = access.child(avatars);
            }
        }

        let bg_base_low = color("--background-base-low");
        let border_subtle = color("--border-subtle");
        let border_muted = color("--border-muted");
        let last_role = roles.len().saturating_sub(1);
        for (index, id) in roles.into_iter().enumerate() {
            let info = guild.role_info.get(&id).copied().unwrap_or_default();
            let tint = if info.color != 0 {
                info.color
            } else {
                DEFAULT_ROLE_COLOR
            };
            let role_rgba = rgba((tint << 8) | 0xff);
            let chip_bg = color_mix_oklch(role_rgba, 0.10, bg_base_low);
            let chip_hover_bg = color_mix_oklch(role_rgba, 0.30, bg_base_low);
            let chip_border = color_mix_oklch(role_rgba, 0.20, border_subtle);
            let dot_border = color_mix_oklch(role_rgba, 0.20, border_muted);
            let leading: AnyElement = if info.guild_connection {
                // Module 63104 `sx.A` at `size = 12`: 12px role-coloured disc with a 9px contrast-picked LinkIcon.
                div()
                    .size(px(12.))
                    .rounded_full()
                    .flex_none()
                    .mr(px(4.))
                    .bg(role_rgba)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path("icons/share_link.svg")
                            .size(px(9.))
                            .text_color(linked_role_icon_color(role_rgba)),
                    )
                    .into_any_element()
            } else {
                // `.roleColor_p3g15p`: 8px circle with 1px border (20% over `--border-muted`) and 4px trailing margin.
                div()
                    .size(px(8.))
                    .rounded_full()
                    .flex_none()
                    .mr(px(4.))
                    .bg(role_rgba)
                    .border_1()
                    .border_color(dot_border)
                    .into_any_element()
            };
            let is_last = index == last_role;
            let margin_right = if is_last { 12. } else { 6. };
            // `.role_p3g15p`: 4px 8px padding inside 1px border, `--radius-sm`, `--interactive-text-active`, 12/16.
            let chip = div()
                .max_w_full()
                .flex()
                .items_center()
                .py(px(4.))
                .px(px(8.))
                .rounded(px(RADIUS_SM))
                .border_1()
                .border_color(chip_border)
                .bg(chip_bg)
                .child(leading)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(color("--interactive-text-active"))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .child(guild.roles[&id].clone()),
                );
            if can_open_members {
                // Module 891522 `sN` + `.button_ZsHRs7` / `.role_ZsHRs7:hover`.
                access = access.child(
                    chip.id(SharedString::from(format!("access-role-{channel_id}-{id}")))
                        .mr(px(margin_right))
                        .mb(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(chip_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_server_settings_members_role(guild_id, id, cx);
                        })),
                );
            } else {
                access = access.child(chip.mr(px(margin_right)).mb(px(6.)));
            }
        }
        access.into_any_element()
    }

    /// Module 342952 `A` overflow popout (`.popoutWrapper_NbMTpy` / `.scroller_NbMTpy`, rows from module 538451):
    /// lists every person who can access the private channel when the `+N` button is clicked.
    pub(super) fn private_access_overflow_popout(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open_channel = self.access_overflow?;
        let channel = self.current_channel().filter(|c| c.id == open_channel)?;
        let guild = self.current_guild()?;
        let people = private_access_people(guild, &channel.overwrites, &self.stores);
        if people.is_empty() {
            return None;
        }
        let anchor = self
            .tip_anchors
            .borrow()
            .get(&SharedString::from(ACCESS_OVERFLOW_ANCHOR))
            .copied();
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let max_h = (vh * 0.4).clamp(120., 400.);
        let width = 200.;
        let (left, top) = match anchor {
            Some(bounds) => {
                let x = (f32::from(bounds.origin.x) - 30.).clamp(8., (vw - width - 8.).max(8.));
                let below = f32::from(bounds.origin.y + bounds.size.height) + 4.;
                let y = if below + max_h > vh - 8. {
                    (f32::from(bounds.origin.y) - max_h - 4.).max(8.)
                } else {
                    below
                };
                (x, y)
            }
            None => (16., 120.),
        };
        let list = div()
            .id("private-access-overflow-list")
            .occlude()
            .w(px(width))
            .max_h(px(max_h))
            .overflow_y_scroll()
            .rounded(px(4.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .shadow(vec![super::shadow_high()])
            .px(px(16.))
            .py(px(8.))
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .children(people.into_iter().enumerate().map(|(index, user)| {
                let uid = user.id;
                let name = self.guild_display_name(&user);
                let face = self.access_avatar_24(&user);
                let row = div()
                    .mx(px(-8.))
                    .my(px(2.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(color("--background-mod-subtle")))
                    .child(face)
                    .child(
                        div()
                            .ml(px(8.))
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-default"))
                            .child(crate::emoji_font::name(name)),
                    );
                self.profile_trigger(
                    format!("access-overflow-user-{open_channel}-{uid}-{index}"),
                    uid,
                    row,
                    cx,
                )
            }));
        Some(
            deferred(
                div()
                    .id("private-access-overflow-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.access_overflow = None;
                        cx.notify();
                    }))
                    .child(div().absolute().left(px(left)).top(px(top)).child(list)),
            )
            .with_priority(2)
            .stacked()
            .into_any_element(),
        )
    }
}

impl Root {
    /// `type === GUILD_ANNOUNCEMENT && guild.features.has(NEWS)`: the channel others can follow.
    pub(super) fn followable_channel(&self, channel: &Channel) -> bool {
        channel.kind == ANNOUNCEMENT
            && self
                .current_guild()
                .is_some_and(|guild| guild.features.iter().any(|feature| feature == "NEWS"))
    }

    /// Module 678655 `eh`: a followable channel this account may not post in shows the Follow bar.
    pub(super) fn follow_blocker_applies(&self) -> bool {
        self.current_channel().is_some_and(|channel| {
            self.followable_channel(channel)
                && (self.follow_blocker_forced
                    || !self.can_in_channel(channel, permissions::SEND_MESSAGES))
        })
    }

    /// The first row of a server text or announcement channel (strings `Szye2K` and `jRNiwM` of module 818418): the
    /// 68px circle with the channel's glyph at 42px, "Welcome to #name!", "This is the start of the #name channel."
    /// and, with Manage Channels, the Edit Channel button. Measured in capture stage-ann/ann-view: icon at (391, 350),
    /// title box 40 high 8px under it, sentence 8px under that, button 12px under that.
    pub(super) fn channel_welcome(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.current_channel()?;
        let guild = self.guild?;
        let name = format!("#{}", channel.name);
        let target = channel.id;
        let facts = self.channel_icon_facts(channel, false);
        let glyph = super::channel_icon::name(&facts);
        let private = facts.private;
        let known = self.stores.guild(guild)?;
        let can_edit = self.my_permission(guild, Some(channel), permissions::MANAGE_CHANNELS)
            || (private && self.my_permission(guild, Some(channel), permissions::MANAGE_ROLES));
        let mut description = dc_intl::format(
            if private { "QuwqjG" } else { "pYMVRT" },
            &[("channelName", name.as_str().into())],
        );
        description.truncate(description.trim_end().len());
        if let Some(topic) = channel
            .topic
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            description.push(' ');
            description.push_str(topic);
        }
        let button = |id: &'static str, glyph: &'static str, key: &'static str| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(11.))
                .rounded(px(8.))
                .bg(rgba(0x97979f1f))
                .hover(|s| s.bg(color("--background-mod-strong")))
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(500.))
                .text_color(color("--text-strong"))
                .child(icon(glyph, 16., "--text-strong"))
                .child(dc_intl::t(key))
        };
        Some(
            div()
                .pt(px(12.))
                .child(
                    div()
                        .ml(px(16.))
                        .mr(px(32.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .size(px(68.))
                                .rounded_full()
                                .bg(rgba(0x97979f14))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(glyph, 42., "--text-strong")),
                        )
                        .child(
                            div()
                                .mt(px(8.))
                                .text_size(px(32.))
                                .line_height(px(40.))
                                .font_weight(FontWeight(700.))
                                .text_color(color("--text-strong"))
                                .child(dc_intl::format(
                                    "I3R7Vn",
                                    &[("channelName", name.as_str().into())],
                                )),
                        )
                        .child(
                            div()
                                .mt(px(8.))
                                .text_size(px(16.))
                                .line_height(px(22.))
                                .text_color(color("--text-default"))
                                .child(description),
                        )
                        .when(can_edit, |column| {
                            column.child(
                                div()
                                    .mt(px(12.))
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .when(private, |buttons| {
                                        buttons.child(
                                            button("channel-welcome-grant", "members", "dMJ3Y6")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_grant_channel_access(
                                                        guild, target, false, cx,
                                                    );
                                                })),
                                        )
                                    })
                                    .child(
                                        button(
                                            "channel-welcome-edit",
                                            "settings_edit_pencil",
                                            "3gUsJb",
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.open_channel_settings(target, window, cx)
                                            }),
                                        ),
                                    ),
                            )
                        })
                        .when(private, |column| {
                            column.child(self.private_channel_access(known, channel, cx))
                        }),
                )
                .into_any_element(),
        )
    }

    /// `renderFollowButton` (module 289287): `followButton_z_gUBg` is 4px 8px padded with 8px after it; the button is
    /// secondary, small. Assumed: 32 high with 11px sides, as the composer bar's button (`size="sm"`).
    pub(super) fn follow_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.current_channel()?;
        if !self.followable_channel(channel) {
            return None;
        }
        let target = channel.id;
        Some(
            div()
                .flex_none()
                // The wrapper starts 8px after the title wrapper (capture ann-view: 528.89 to 536.89), padded 8px.
                .ml(px(8.))
                .mr(px(8.))
                .px(px(8.))
                .py(px(4.))
                .child(
                    div()
                        .id("header-follow")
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
                        .text_color(color("--control-secondary-text-default"))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_follow(target, cx)))
                        .child(dc_intl::tr("Follow")),
                )
                .into_any_element(),
        )
    }

    /// `ea.A` (module 786051) with `Hl0Mqh` and "Follow" (module 678655 `render`): in place of the composer.
    pub(super) fn follow_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let channel = self.channel.unwrap_or_default();
        let seen = self
            .follower_stats
            .get(&channel)
            .and_then(|stats| stats.users_seen)
            .filter(|seen| *seen >= 1000);
        div()
            .relative()
            .flex_none()
            .mt(px(-16.))
            .px(px(8.))
            .pb(px(8.))
            .child(
                div()
                    .parity_with_border("follow-composer", 1.)
                    .h(px(58.))
                    .py(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .ml(px(16.))
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .child(
                                div()
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(
                                        dc_intl::tr("Follow to get this channel's updates in your own server."),
                                    ),
                            )
                            // `C5bgrC`, from a thousand people seen on, rounded down to the thousand.
                            .children(seen.map(|seen| {
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-muted"))
                                    .child(dc_intl::msg!("C5bgrC", count = super::role_popout::group_digits(seen / 1000 * 1000)))
                            })),
                    )
                    .child(
                        div()
                            .id("composer-follow")
                            .flex_none()
                            .ml(px(12.))
                            .mr(px(12.))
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
                            .text_color(color("--control-secondary-text-default"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_follow(channel, cx)),
                            )
                            .child(dc_intl::tr("Follow")),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn open_follow(&mut self, channel: Id, cx: &mut Context<Self>) {
        self.follow = Some(FollowModal {
            channel,
            guild: None,
            destination: None,
            open: None,
            error: None,
            busy: false,
        });
        cx.notify();
    }

    /// `getGuildsArray()` with the channels of the types in `N.XD` (text and announcement) where the account has
    /// Manage Webhooks.
    fn follow_targets(&self) -> Vec<Target> {
        let Some(me) = self.stores.me() else {
            return Vec::new();
        };
        self.stores
            .guilds
            .iter()
            .filter_map(|guild| {
                let channels: Vec<(Id, String)> = guild
                    .channels
                    .iter()
                    .filter(|channel| matches!(channel.kind, ChannelKind::Text | ANNOUNCEMENT))
                    .filter(|channel| {
                        permissions::can_in_channel(
                            guild,
                            channel,
                            me,
                            permissions::MANAGE_WEBHOOKS,
                        )
                    })
                    .map(|channel| (channel.id, channel.name.clone()))
                    .collect();
                (!channels.is_empty()).then(|| Target {
                    guild: guild.id,
                    name: guild.name.clone(),
                    channels,
                })
            })
            .collect()
    }

    /// `handleFollow`: `POST /channels/<source>/followers {webhook_channel_id}`. The harness never sends it.
    fn submit_follow(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.follow.as_mut() else {
            return;
        };
        let (Some(destination), false) = (open.destination, open.busy) else {
            return;
        };
        // Under `GRAVECORD_INERT=1` the request is refused and logged as `inert: refused Rest ...`.
        {
            open.busy = true;
            open.error = None;
            let _ = self.requests.send(Request::Rest {
                key: Some(FOLLOW_KEY.to_owned()),
                method: reqwest::Method::POST,
                route: format!("/channels/{}/followers", open.channel),
                body: Some(json!({"webhook_channel_id": destination})),
            });
        }
        cx.notify();
    }

    /// The answer of the follow request: `CHANNEL_FOLLOWER_CREATED` closes the modal; a failure says why.
    pub(super) fn follow_answered(&mut self, body: &serde_json::Value, cx: &mut Context<Self>) {
        let Some(open) = self.follow.as_mut() else {
            return;
        };
        open.busy = false;
        if body["ok"].as_bool().unwrap_or(false) {
            self.follow = None;
            self.open_follow_success();
        } else {
            open.error = Some(
                if body["body"]["code"].as_u64() == Some(TOO_MANY_WEBHOOKS) {
                    dc_intl::tr("The selected channel has too many webhooks. Please remove a webhook or select another channel.")
                } else {
                    dc_intl::tr("Failed to follow the channel, please try again.")
                }
                .to_owned(),
            );
        }
        cx.notify();
    }

    /// Module 505859 after a follow: one of its three pictures for the theme and one of its ten lines, each picked at
    /// random when it opens (`sample`).
    pub(super) fn open_follow_success(&mut self) {
        let nanos = chrono::Utc::now().timestamp_subsec_nanos() as usize;
        let art = nanos % FOLLOW_ART_DARK.len();
        let line = (nanos / 7) % FOLLOW_LINES.len();
        let url = follow_art(art);
        self.request_image(url.to_owned(), url.to_owned());
        self.follow_success = Some((art, line));
    }

    /// Module 505859 (`FollowSuccessModal`) on the design system modal (`EO`, `root_wRhEA_`): the picture 280 wide
    /// lifted 96px over the top (`image_wRhEA_`), then `modal_wRhEA_` (400 wide, 32px padding, centred): the line
    /// (`heading-xl/semibold` with `followSuccessHeader_wRhEA_`'s bold weight), the body (`body-md/medium`,
    /// `text-muted`, 16px above and 32px under it) and Got it! (`primary`).
    pub(super) fn follow_success_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (art, line) = self.follow_success?;
        let pose =
            super::motion::legacy_modal_pose("follow-success-modal", "follow-success-layer", false);
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.follow_success = None;
            cx.notify();
        };
        let picture = self.images.get(follow_art(art)).cloned();
        let panel = div()
            .id("follow-success-modal")
            .opacity(pose.opacity)
            .paint_scale(pose.scale, gpui::point(0.5, 0.5))
            .occlude()
            .w(px(400.))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .flex()
            .flex_col()
            .items_center()
            // The picture is lifted only once it has loaded (an `img` without its file has no height).
            .children(picture.map(|picture| {
                div()
                    .w(px(280.))
                    .mt(px(-96.))
                    .child(img(picture).w(px(280.)))
            }))
            .child(
                div()
                    .w(px(400.))
                    .p(px(32.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .text_size(px(24.))
                            .line_height(px(30.))
                            .font_weight(FontWeight(700.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::t(FOLLOW_LINES[line])),
                    )
                    .child(
                        div()
                            .mt(px(16.))
                            .mb(px(32.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-muted"))
                            .child(dc_intl::t("2QbSea")),
                    )
                    .child(modal::footer_button(
                        modal::button(
                            "follow-success-ok",
                            dc_intl::t("+IrDzN"),
                            modal::Tone::Primary,
                            |this, _, _| this.follow_success = None,
                        ),
                        cx,
                    )),
            );
        Some(
            deferred(
                div()
                    .id("follow-success-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(Rgba {
                        a: f32::from(0xb8u8) / 255. * pose.scrim,
                        ..rgba(0x000000ff)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                    .child(panel),
            )
            .with_priority(1)
            .stacked()
            .into_any_element(),
        )
    }

    /// Module 464035 on the design system modal (`EO`): the header (`header_MXlLC1`) with the server's icon beside
    /// the channel, a centred title and subtitle, two selects, and Follow beside Cancel.
    pub(super) fn follow_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.follow.as_ref()?;
        let source = self
            .stores
            .guilds
            .iter()
            .find(|guild| guild.channels.iter().any(|known| known.id == open.channel))?;
        let name = source
            .channels
            .iter()
            .find(|known| known.id == open.channel)
            .map(|known| known.name.clone())
            .unwrap_or_default();
        let nsfw = source
            .channels
            .iter()
            .any(|known| known.id == open.channel && known.nsfw);
        let targets = self.follow_targets();
        let none = targets.is_empty();
        let guild_value = open
            .guild
            .and_then(|id| targets.iter().find(|target| target.guild == id))
            .map(|target| target.name.clone());
        let channel_options: Vec<(Id, String)> = open
            .guild
            .and_then(|id| targets.iter().find(|target| target.guild == id))
            .map(|target| target.channels.clone())
            .unwrap_or_default();
        let channel_value = open
            .destination
            .and_then(|id| channel_options.iter().find(|(known, _)| *known == id))
            .map(|(_, name)| name.clone());
        // The legacy modal root (`root__KoJTP` in the capture, `EO` in module 935462).
        let pose = super::motion::legacy_modal_pose("follow-modal", "follow-modal-layer", false);
        let picture = self.images.get(&format!("guild:{}", source.id)).cloned();
        // `header_MXlLC1`: `--background-base-lowest`, the server's icon and `channelContainer_MXlLC1` (16px in, 320
        // at most, `--background-base-lower`, 4px radius) holding the selected-looking channel row. Assumed: 40px
        // icon and a 112px header (the `d.rQ` header's own height is not in the modules read).
        // Measured in stage-ann/ann-follow-modal: the header is 66 high with the 50px icon 16px from its top and the
        // channel box (36 high) 16px right of the icon, both centred together.
        let header = div()
            .flex_none()
            .h(px(66.))
            .pt(px(16.))
            .rounded_t(px(4.))
            .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
            .flex()
            .items_center()
            .justify_center()
            .child(match picture {
                Some(picture) => img(picture).size(px(50.)).rounded_full().into_any_element(),
                None => div()
                    .size(px(50.))
                    .rounded_full()
                    .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(color("--text-default"))
                    .child(
                        source
                            .name
                            .split_whitespace()
                            .filter_map(|word| word.chars().next())
                            .collect::<String>(),
                    )
                    .into_any_element(),
            })
            .child(
                div()
                    .ml(px(16.))
                    .max_w(px(320.))
                    .overflow_hidden()
                    .rounded(px(4.))
                    .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                    .child(
                        div()
                            .p(px(8.))
                            .flex()
                            .items_center()
                            .bg(color("--interactive-background-selected"))
                            .child(div().ml(px(6.)).mr(px(8.)).child(icon(
                                "announcement_channel",
                                16.,
                                "--text-muted",
                            )))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-default"))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(name),
                            ),
                    ),
            );
        let select = |id: &'static str,
                      label: &str,
                      value: Option<String>,
                      shown: Select,
                      disabled: bool,
                      cx: &mut Context<Self>| {
            let focused = !disabled
                && (open.open == Some(shown)
                    || (open.open.is_none() && shown == Select::Guild && open.guild.is_none()));
            div()
                .relative()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        // `label_VhFsFg`: body-md/medium, muted while the select is disabled.
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color(if disabled && value.is_none() {
                            "--text-muted"
                        } else {
                            "--text-strong"
                        }))
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .id(id)
                        .h(px(40.))
                        .pl(px(11.))
                        .pr(px(9.))
                        .rounded(px(8.))
                        .border_2()
                        // `selectField_vWC4bk`: black at .12; the focused one (the first select when the dialog
                        // opens, or the one open) carries a 2px brand ring.
                        .border_color(if focused {
                            color("--brand-500")
                        } else {
                            Rgba { a: 0., ..rgba(0) }
                        })
                        .bg(Rgba {
                            a: 0.12,
                            ..rgba(0x000000ff)
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .when(disabled, |this| this.opacity(0.5))
                        .when(!disabled, |this| this.cursor_pointer())
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color(if value.is_some() {
                            "--text-default"
                        } else {
                            "--text-muted"
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if disabled {
                                return;
                            }
                            if let Some(open) = this.follow.as_mut() {
                                open.open = if open.open == Some(shown) {
                                    None
                                } else {
                                    Some(shown)
                                };
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(value.unwrap_or_else(|| dc_intl::tr("Select...").to_owned())),
                        )
                        .child(icon(
                            if open.open == Some(shown) {
                                "discover_select_chevron_up"
                            } else {
                                "chevron_down"
                            },
                            20.,
                            "--interactive-text-default",
                        )),
                )
        };
        // The open list, drawn after both selects so it paints over the one below; `top` is where its select sits in
        // the column (label 16 + gap 8 + field 40, and the 16 gap between the two selects).
        let popup = |top: f32,
                     shown: Select,
                     disabled: bool,
                     options: Vec<(Id, String)>,
                     cx: &mut Context<Self>| {
            (open.open == Some(shown) && !disabled).then(|| {
                deferred(
                    div()
                        .id(SharedString::from(format!("follow-select-list-{shown:?}")))
                        .absolute()
                        .top(px(top + 72.))
                        .left(px(0.))
                        .right(px(0.))
                        .max_h(px(208.))
                        .overflow_y_scroll()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-higher"))
                        .shadow(vec![super::shadow_high()])
                        .py(px(4.))
                        .occlude()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if let Some(open) = this.follow.as_mut() {
                                open.open = None;
                                cx.notify();
                            }
                        }))
                        .children(options.into_iter().enumerate().map(
                            |(index, (picked, label))| {
                                div()
                                    .id(SharedString::from(format!("follow-option-{index}")))
                                    .flex_none()
                                    .h(px(40.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-default"))
                                    .hover(|style| {
                                        style.bg(color("--interactive-background-hover"))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.follow_pick(shown, picked);
                                        cx.notify();
                                    }))
                                    // A server's row carries its 16px icon, the acronym when it has no picture
                                    // (stage-ann/ann-follow-select-open: icon at 456, name at 484).
                                    .when(shown == Select::Guild, |row| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .mr(px(12.))
                                                .size(px(16.))
                                                .rounded_full()
                                                .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(7.))
                                                .line_height(px(8.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--text-default"))
                                                .child(
                                                    label
                                                        .split_whitespace()
                                                        .filter_map(|word| word.chars().next())
                                                        .collect::<String>(),
                                                ),
                                        )
                                    })
                                    .child(div().min_w_0().truncate().child(label))
                            },
                        )),
                )
                .with_priority(2)
            })
        };
        let guild_options: Vec<(Id, String)> = targets
            .iter()
            .map(|target| (target.guild, target.name.clone()))
            .collect();
        let note = open.error.clone().unwrap_or_else(|| {
            if none {
                dc_intl::tr("Uh oh, you don't have webhook permissions in any server you're in. Ask your server admin to give you the permission or ask them to come follow themselves!").to_owned()
            } else {
                dc_intl::tr("Only servers and channels you have webhook permissions in are shown.").to_owned()
            }
        });
        let body = div()
            .flex_none()
            .pl(px(24.))
            // `content__KoJTP`: 16px end padding beside the `thin` scroller's stable 8px gutter.
            .pr(px(24.))
            .pt(px(32.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .text_size(px(20.))
                    .line_height(px(24.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .text_center()
                    .child(dc_intl::tr("Add this channel's updates to your server!")),
            )
            .child(
                div()
                    .mt(px(8.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-muted"))
                    .text_center()
                    .child(dc_intl::tr("Select where you want these updates to go. You can remove this at any time in Server Settings > Integrations > Channels Followed.")),
            )
            .children(nsfw.then(|| {
                div()
                    .mt(px(8.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-feedback-critical"))
                    .child(dc_intl::tr("Note: This is an age-restricted channel."))
            }))
            .child(
                div()
                    .mt(px(24.))
                    .w_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .text_left()
                    .child(select(
                        "follow-guild",
                        dc_intl::tr("Send to"),
                        guild_value,
                        Select::Guild,
                        none,
                        cx,
                    ))
                    .child(select(
                        "follow-channel",
                        dc_intl::tr("Select channel"),
                        channel_value,
                        Select::Channel,
                        channel_options.is_empty(),
                        cx,
                    ))
                    .children(popup(0., Select::Guild, none, guild_options, cx))
                    .children(popup(
                        80.,
                        Select::Channel,
                        channel_options.is_empty(),
                        channel_options.clone(),
                        cx,
                    ))
                    .child(
                        div()
                            .mb(px(16.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color(if none || open.error.is_some() {
                                "--text-feedback-critical"
                            } else {
                                "--text-muted"
                            }))
                            .child(note),
                    ),
            );
        let ready = open.guild.is_some() && open.destination.is_some();
        // Cancel and Follow are 100 wide, 8 apart, 24px from the right edge (stage-ann/ann-follow-modal).
        let footer = div()
            .flex_none()
            .px(px(24.))
            .pt(px(16.))
            .pb(px(16.))
            .flex()
            .flex_row_reverse()
            .gap(px(8.))
            .child(div().w(px(100.)).flex().child(modal::footer_button(
                modal::button(
                    "follow-submit",
                    dc_intl::tr("Follow"),
                    if !ready {
                        modal::Tone::PrimaryDisabled
                    } else if open.busy {
                        modal::Tone::PrimaryLoading
                    } else {
                        modal::Tone::Primary
                    },
                    |this, _, cx| this.submit_follow(cx),
                ),
                cx,
            )))
            .child(div().w(px(100.)).flex().child(modal::footer_button(
                modal::button(
                    "follow-cancel",
                    dc_intl::t("ETE/oC"),
                    modal::Tone::Secondary,
                    |this, _, _| {
                        this.follow = None;
                    },
                ),
                cx,
            )));
        let panel = div()
            .id("follow-modal")
            .opacity(pose.opacity)
            .paint_scale(pose.scale, gpui::point(0.5, 0.5))
            .occlude()
            .w(px(444.))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .child(footer);
        Some(
            deferred(
                div()
                    .id("follow-modal-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(Rgba {
                        a: f32::from(0xb8u8) / 255. * pose.scrim,
                        ..rgba(0x000000ff)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.follow = None;
                        cx.notify();
                    }))
                    .child(panel),
            )
            .with_priority(1)
            .stacked()
            .into_any_element(),
        )
    }

    /// `handleGuildSelect` and `handleChannelSelect`: choosing a server selects its `general` (else first) channel.
    fn follow_pick(&mut self, which: Select, picked: Id) {
        let targets = self.follow_targets();
        let Some(open) = self.follow.as_mut() else {
            return;
        };
        open.open = None;
        match which {
            Select::Guild => {
                if open.guild != Some(picked) {
                    open.guild = Some(picked);
                    open.destination = targets
                        .iter()
                        .find(|target| target.guild == picked)
                        .and_then(|target| {
                            target
                                .channels
                                .iter()
                                .find(|(_, name)| name == "general")
                                .or_else(|| target.channels.first())
                        })
                        .map(|(id, _)| *id);
                }
            }
            Select::Channel => open.destination = Some(picked),
        }
    }

    /// The hover bar's Publish (module 891522): an announcement channel of a NEWS server, on a plain message that is
    /// this account's own or one it may manage, `Published` and disabled once crossposted (flag 1).
    pub(super) fn can_publish(&self, message: &Message) -> bool {
        let Some(channel) = self.current_channel() else {
            return false;
        };
        let own = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == message.author.id);
        self.followable_channel(channel)
            && self.can_in_channel(channel, permissions::SEND_MESSAGES)
            && (own || self.can_in_channel(channel, permissions::MANAGE_MESSAGES))
            // `tJ.A`: a default message or a reply.
            && matches!(message.kind, 0 | 19)
    }

    /// `ni.qv` "publish": `AnnouncementsIcon` before the More button; disabled and labelled `1kWJAr` once published.
    pub(super) fn publish_button(
        &self,
        message: &Message,
        button: &dyn Fn(&str) -> gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use super::tooltip::{Side, Tip};
        if !self.can_publish(message) {
            return None;
        }
        let published = message.flags & 1 == 1;
        let (channel, id) = (message.channel_id, message.id);
        let element = self.with_tip(
            "toolbar-publish",
            Tip::text(if published { dc_intl::tr("Published") } else { dc_intl::tr("Publish") }, Side::Top),
            button("announcement_channel").when(published, |this| this.opacity(0.5)),
            cx,
        );
        Some(if published {
            element.into_any_element()
        } else {
            element
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tip = None;
                    this.open_publish(channel, id, cx);
                }))
                .into_any_element()
        })
    }

    /// `t_.Le`: opens the confirm and asks for the channel's follower numbers.
    fn open_publish(&mut self, channel: Id, message: Id, cx: &mut Context<Self>) {
        self.publish_confirm = Some((channel, message));
        if !self.follower_stats.contains_key(&channel) {
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("{STATS_KEY}{channel}")),
                method: reqwest::Method::GET,
                route: format!("/channels/{channel}/follower-stats"),
                body: None,
            });
        }
        cx.notify();
    }

    /// `CHANNEL_FOLLOWER_STATS_FETCH_SUCCESS` and `_FAILURE`.
    pub(super) fn follower_stats_answered(
        &mut self,
        channel: Id,
        body: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let stats = if body["ok"].as_bool().unwrap_or(false) {
            FollowerStats {
                guilds_following: body["body"]["guilds_following"].as_u64(),
                users_seen: body["body"]["users_seen_ever"].as_u64(),
            }
        } else {
            FollowerStats::default()
        };
        self.follower_stats.insert(channel, stats);
        cx.notify();
    }

    /// The confirm of module 10502 on the confirm dialog (`o.u`): "Are you sure?", the body by how many servers
    /// follow, Confirm beside Cancel. Confirming posts `/crosspost`; the harness never does.
    pub(super) fn publish_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (channel, message) = self.publish_confirm?;
        let following = self
            .follower_stats
            .get(&channel)
            .and_then(|stats| stats.guilds_following)
            .filter(|count| *count > 0);
        // `GCGrNP`, `IMhGZz`, `8FpqOs`; while the numbers load the body shows nothing (`r.y` spinner stands in).
        let loading = !self.follower_stats.contains_key(&channel);
        // The text is the dialog's body (`body-md/normal` 16/20 in `--text-default`, 20px of room under it:
        // stage-ann/ann-publish-confirm, body box 80 for 3 lines), not a subtitle.
        let body = div()
            .flex()
            .flex_col()
            .pb(px(20.))
            .text_size(px(16.))
            .line_height(px(20.))
            .text_color(color("--text-default"))
            .when(loading, |this| this.child(""))
            .when(!loading, |this| match following {
                Some(count) => this
                    .child(
                        div()
                            .mb(px(16.))
                            .child(dc_intl::msg!("GCGrNP", numGuildsFollowing = count)),
                    )
                    .child(dc_intl::t("IMhGZz")),
                None => this.child(
                    dc_intl::tr("This message will be sent to all servers following this channel. You can edit or delete this message later, and it will update correspondingly in each following server."),
                ),
            })
            .into_any_element();
        Some(modal::render(
            modal::Spec {
                id: "publish-modal",
                title: dc_intl::t("aIz1oV").into(),
                subtitle: None,
                body: Some(body),
                buttons: vec![
                    modal::button(
                        "publish-cancel",
                        dc_intl::t("ETE/oC"),
                        modal::Tone::Secondary,
                        |this, _, _| {
                            this.publish_confirm = None;
                        },
                    ),
                    modal::button(
                        "publish-confirm",
                        dc_intl::tr("Confirm"),
                        modal::Tone::Primary,
                        move |this, _, cx| {
                            this.publish_confirm = None;
                            this.publish_message(channel, message);
                            cx.notify();
                        },
                    ),
                ],
                close: Box::new(|this, _, _| this.publish_confirm = None),
            },
            cx,
        ))
    }

    /// `crosspostMessage`: `POST /channels/<c>/messages/<m>/crosspost`.
    fn publish_message(&mut self, channel: Id, message: Id) {
        // Under `GRAVECORD_INERT=1` the request is refused and logged as `inert: refused Rest ...`.
        let _ = self.requests.send(Request::Rest {
            key: Some(CROSSPOST_KEY.to_owned()),
            method: reqwest::Method::POST,
            route: format!("/channels/{channel}/messages/{message}/crosspost"),
            body: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_welcome_lists_channel_grants_and_admins_once_in_role_order() {
        use permissions::{ADMINISTRATOR, Overwrite, VIEW_CHANNEL};
        let mut guild = dc_state::Guild {
            id: 1,
            ..Default::default()
        };
        for id in 1..=5 {
            guild.roles.insert(id, id.to_string());
        }
        guild.role_permissions.insert(2, ADMINISTRATOR);
        guild.role_permissions.insert(3, VIEW_CHANNEL);
        guild.role_info.entry(4).or_default().position = 9;
        let grant = |id, kind| Overwrite {
            id,
            kind,
            allow: VIEW_CHANNEL,
            deny: 0,
        };
        let overwrites = [
            Overwrite {
                id: 1,
                kind: 0,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            grant(4, 0),
            grant(2, 0),
            grant(5, 1),
            grant(6, 0),
        ];
        assert_eq!(private_role_ids(&guild, &overwrites), [4, 2]);
        assert_eq!(private_role_ids(&guild, &overwrites[..1]), [2]);
    }

    #[test]
    fn private_roles_include_managed_and_follow_force_roles_overwrite_rules() {
        use permissions::{ADMINISTRATOR, Overwrite, VIEW_CHANNEL};
        let mut guild = dc_state::Guild {
            id: 10,
            ..Default::default()
        };
        for (id, name) in [
            (10, "@everyone"),
            (20, "AdminBot"),
            (21, "ServerViewOnly"),
            (22, "DeniedInChannel"),
            (23, "AllowedInChannel"),
        ] {
            guild.roles.insert(id, name.to_owned());
        }
        guild.role_permissions.insert(10, 0);
        guild.role_permissions.insert(20, ADMINISTRATOR);
        guild.role_info.entry(20).or_default().managed = true;
        guild.role_info.entry(20).or_default().position = 5;
        guild.role_permissions.insert(21, VIEW_CHANNEL);
        guild.role_info.entry(21).or_default().position = 4;
        guild.role_permissions.insert(22, VIEW_CHANNEL);
        guild.role_info.entry(22).or_default().position = 3;
        guild.role_info.entry(23).or_default().position = 2;

        // Private via @everyone channel deny: ServerViewOnly is excluded, managed AdminBot + AllowedInChannel stay.
        let with_everyone_deny = [
            Overwrite {
                id: 10,
                kind: 0,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            Overwrite {
                id: 22,
                kind: 0,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            Overwrite {
                id: 23,
                kind: 0,
                allow: VIEW_CHANNEL,
                deny: 0,
            },
        ];
        assert_eq!(private_role_ids(&guild, &with_everyone_deny), [20, 23]);

        // Private via @everyone lacking server-level VIEW_CHANNEL (no @everyone channel deny):
        // ServerViewOnly keeps its server-level VIEW_CHANNEL, while DeniedInChannel is explicitly denied.
        let without_everyone_deny = [
            Overwrite {
                id: 22,
                kind: 0,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            Overwrite {
                id: 23,
                kind: 0,
                allow: VIEW_CHANNEL,
                deny: 0,
            },
        ];
        assert_eq!(
            private_role_ids(&guild, &without_everyone_deny),
            [20, 21, 23]
        );
    }

    #[test]
    fn private_people_lists_owner_member_overwrites_and_admin_overwrites() {
        use permissions::{ADMINISTRATOR, Overwrite, VIEW_CHANNEL};
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "100", "username": "viewer"},
                "guilds": [{
                    "id": "1",
                    "properties": {
                        "id": "1",
                        "name": "srv",
                        "owner_id": "200"
                    },
                    "roles": [
                        {"id": "1", "name": "@everyone", "permissions": "0", "position": 0},
                        {"id": "2", "name": "Admin", "permissions": ADMINISTRATOR.to_string(), "position": 5}
                    ],
                    "channels": []
                }]
            }),
        );
        let overwrites = [
            Overwrite {
                id: 1,
                kind: 0,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            Overwrite {
                id: 201,
                kind: 1,
                allow: VIEW_CHANNEL,
                deny: 0,
            },
            Overwrite {
                id: 202,
                kind: 1,
                allow: 0,
                deny: VIEW_CHANNEL,
            },
            Overwrite {
                id: 203,
                kind: 1,
                allow: 0,
                deny: 0,
            },
        ];
        let guild = stores.guild(1).unwrap().clone();

        // Owner 200 and member overwrites 201..203 are all candidates so unloaded ones are requested.
        assert_eq!(
            private_access_candidate_ids(&guild, &overwrites),
            [200, 201, 202, 203]
        );
        // Before any user loads, none appear yet.
        assert!(private_access_people(&guild, &overwrites, &stores).is_empty());

        // Once GUILD_MEMBERS_CHUNK delivers them:
        // - 200 (owner) is included
        // - 201 (VIEW_CHANNEL allow) is included
        // - 202 (deny only, non-admin) is excluded
        // - 203 (allow 0, holds Admin role 2) is included
        stores.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({
                "guild_id": "1",
                "members": [
                    {"user": {"id": "200", "username": "owner"}, "roles": []},
                    {"user": {"id": "201", "username": "allowed"}, "roles": []},
                    {"user": {"id": "202", "username": "denied"}, "roles": []},
                    {"user": {"id": "203", "username": "admin_overwritten"}, "roles": ["2"]}
                ]
            }),
        );
        let ids: Vec<Id> = private_access_people(&guild, &overwrites, &stores)
            .into_iter()
            .map(|u| u.id)
            .collect();
        assert_eq!(ids, [200, 201, 203]);
    }

    #[test]
    fn access_avatar_layout_matches_342952_and_891522() {
        assert_eq!(access_avatar_layout(0, true), AccessAvatarLayout::Empty);
        // Single person with no roles shows name + rt0ERW for anybody.
        assert_eq!(
            access_avatar_layout(1, true),
            AccessAvatarLayout::SingleWithNotice
        );
        // With at least one role, a single person renders in the avatar stack instead.
        assert_eq!(
            access_avatar_layout(1, false),
            AccessAvatarLayout::Stack {
                visible: 1,
                overflow: None,
            }
        );
        assert_eq!(
            access_avatar_layout(5, true),
            AccessAvatarLayout::Stack {
                visible: 5,
                overflow: None,
            }
        );
        // More than 5 people: 4 avatars + "+N" where N = count - 5 + 1.
        assert_eq!(
            access_avatar_layout(6, true),
            AccessAvatarLayout::Stack {
                visible: 4,
                overflow: Some(2),
            }
        );
        assert_eq!(overflow_count_label(2), "+2");
        assert_eq!(overflow_count_label(99), "+99");
        assert_eq!(overflow_count_label(100), ">99");
    }

    #[test]
    fn role_chip_members_button_requires_both_guild_settings_and_member_safety_access() {
        assert!(can_open_role_members(permissions::ADMINISTRATOR));
        assert!(can_open_role_members(permissions::MANAGE_GUILD));
        assert!(can_open_role_members(permissions::MANAGE_ROLES));
        assert!(can_open_role_members(permissions::BAN_MEMBERS));
        assert!(can_open_role_members(permissions::MANAGE_NICKNAMES));
        // KICK_MEMBERS / MODERATE_MEMBERS grant Member Safety alone, not Guild Settings.
        assert!(!can_open_role_members(permissions::KICK_MEMBERS));
        assert!(!can_open_role_members(permissions::MODERATE_MEMBERS));
        // VIEW_AUDIT_LOG grants Guild Settings alone, not Member Safety.
        assert!(!can_open_role_members(permissions::VIEW_AUDIT_LOG));
        // Together they grant both.
        assert!(can_open_role_members(
            permissions::KICK_MEMBERS | permissions::VIEW_AUDIT_LOG
        ));
        assert!(!can_open_role_members(permissions::VIEW_CHANNEL));
    }

    #[test]
    fn oklch_mix_and_linked_role_contrast_behave_as_expected() {
        let base = rgba(0x1a1a1eff);
        let red = rgba(0xe74c3cff);
        let at_0 = color_mix_oklch(red, 0., base);
        assert!((at_0.r - base.r).abs() < 0.01 && (at_0.b - base.b).abs() < 0.01);
        let at_10 = color_mix_oklch(red, 0.10, base);
        let at_30 = color_mix_oklch(red, 0.30, base);
        assert!(at_10.r > base.r && at_30.r > at_10.r);

        // Dark background picks light link icon; white background picks dark link icon.
        let on_dark = linked_role_icon_color(rgba(0x111214ff));
        let on_light = linked_role_icon_color(rgba(0xffffffff));
        assert!(on_dark.r > 0.8 && on_light.r < 0.5);
    }

    #[test]
    fn rounded_full_avatar_holders_round_their_inner_img_elements() {
        // GPUI clips `overflow_hidden()` to a rectangle, so an `img(...)` filling a `.rounded_full()`
        // holder must carry `.rounded_full()` on the `img` itself (otherwise corners paint square).
        let mut unrounded = img("icons/share_link.svg").size(px(24.));
        assert!(unrounded.style().corner_radii.top_left.is_none());
        let mut rounded = img("icons/share_link.svg").size(px(24.)).rounded_full();
        assert!(rounded.style().corner_radii.top_left.is_some());

        // Regression guard over the audited `rounded_full()` avatar/icon sites.
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let checked_files = [
            "src/ui/announcements.rs",
            "src/ui/automod_alert.rs",
            "src/ui/stage.rs",
            "src/ui/voice_message.rs",
            "src/ui/server_onboarding.rs",
            "src/ui/server_safety_community.rs",
            "src/ui/components.rs",
            "src/ui/game_announcements.rs",
            "src/ui/active_now.rs",
            "src/ui/chat_notices.rs",
            "src/ui/friends_popout.rs",
            "src/ui/gift_ready.rs",
            "src/ui/nitro.rs",
            "src/ui/nitro_purchase.rs",
            "src/ui/voice_view.rs",
            "src/ui/settings/connection_card.rs",
            "src/ui/plugin_hooks/server_info.rs",
            "src/ui/plugin_hooks/userpfp.rs",
        ];
        for rel in checked_files {
            let text = std::fs::read_to_string(manifest_dir.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"));
            let lines: Vec<&str> = text
                .lines()
                .take_while(|line| line.trim() != "mod tests {")
                .collect();
            for (idx, line) in lines.iter().enumerate() {
                if !line.contains(".rounded_full()") {
                    continue;
                }
                // Only inspect holders that pair `.rounded_full()` with `.overflow_hidden()` in the next few lines.
                let window_end = (idx + 18).min(lines.len());
                let block = lines[idx..window_end].join("\n");
                if !block.contains(".overflow_hidden()") {
                    continue;
                }
                let Some(img_rel) = block.find("img(") else {
                    continue;
                };
                // Skip if the `img(` belongs to a later sibling block after the holder closes.
                let before_img = &block[..img_rel];
                if before_img.contains("disconnected_background")
                    || before_img.contains(".absolute()\n")
                        && !before_img.contains(".size_full()")
                        && block[img_rel..].contains("side * 1.2")
                {
                    continue;
                }
                fn img_chain(s: &str) -> &str {
                    let bytes = s.as_bytes();
                    let consume_parens = |i: &mut usize| -> bool {
                        if *i >= bytes.len() || bytes[*i] != b'(' {
                            return false;
                        }
                        let mut depth = 0usize;
                        while *i < bytes.len() {
                            match bytes[*i] {
                                b'(' => depth += 1,
                                b')' => {
                                    depth -= 1;
                                    *i += 1;
                                    if depth == 0 {
                                        return true;
                                    }
                                    continue;
                                }
                                _ => {}
                            }
                            *i += 1;
                        }
                        false
                    };
                    let mut i = 0;
                    while i < bytes.len() && bytes[i] != b'(' {
                        i += 1;
                    }
                    if !consume_parens(&mut i) {
                        return s;
                    }
                    loop {
                        let saved = i;
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        if i >= bytes.len() || bytes[i] != b'.' {
                            return &s[..saved];
                        }
                        i += 1;
                        while i < bytes.len()
                            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                        {
                            i += 1;
                        }
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        if !consume_parens(&mut i) {
                            return &s[..saved];
                        }
                    }
                }
                let img_expr = img_chain(&block[img_rel..]);
                assert!(
                    img_expr.contains(".rounded_full()"),
                    "{rel}:{}: `img(...)` inside `.rounded_full().overflow_hidden()` holder lacks `.rounded_full()`: {img_expr}",
                    idx + 1
                );
            }
        }
    }

    #[test]
    fn the_follow_success_lines_are_the_official_ones() {
        for key in FOLLOW_LINES {
            assert!(dc_intl::t(key).starts_with("What a nice addition to your server."));
        }
        assert!(dc_intl::t("2QbSea").starts_with("The most important updates"));
        assert_eq!(FOLLOW_ART_DARK.len(), FOLLOW_ART_LIGHT.len());
    }
}
