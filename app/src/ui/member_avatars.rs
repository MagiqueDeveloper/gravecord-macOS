//! Avatar artwork with the source's transparent SVG masks and size table (97808/778712).
use super::{Root, color, gif_tiles};
use crate::parity::Parity;
use dc_state::{Id, User, collectibles::AvatarDecoration};
use gpui::{AnyElement, Context, Corners, Image, RenderImage, Window, canvas, div, prelude::*, px};
use image::{Rgba, RgbaImage, imageops::FilterType};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Size {
    Small24,
    Member,
    Chat,
    PanelTile,
    Profile,
    ModalCompact,
    Modal,
}

impl Size {
    fn geometry(self) -> Geometry {
        // Module 778712 size table (`SIZE_24`, `SIZE_32`, `SIZE_40`, `SIZE_72`, `SIZE_80`, `SIZE_96`, `SIZE_120`).
        let (base, status, stroke, offset) = match self {
            Self::Small24 => (24., 8., 3., 0.),
            Self::Member => (32., 10., 3., 0.),
            Self::Chat => (40., 12., 4., 0.),
            Self::PanelTile => (72., 16., 6., 4.),
            Self::Profile => (80., 16., 6., 4.),
            Self::ModalCompact => (96., 20., 8., 6.),
            Self::Modal => (120., 24., 8., 8.),
        };
        Geometry {
            base,
            art: base * 1.2,
            inset: base / 10.,
            status,
            offset,
            center: base - offset - status / 2.,
            hole: status / 2. + stroke,
        }
    }
}

struct Geometry {
    base: f32,
    art: f32,
    inset: f32,
    status: f32,
    offset: f32,
    center: f32,
    hole: f32,
}

/// Module 960076: a `STREAMING` activity whose url is a Twitch channel or a YouTube video (487887 `yz`).
fn is_stream(activity: &serde_json::Value) -> bool {
    super::platform_presence::stream_url(activity).is_some()
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Online,
    Mobile,
    Idle,
    Dnd,
    Offline,
    /// Typing pill cutout in DM rows (transparent hole; animated pill & dots drawn as overlay).
    Typing,
    /// No status at all (`HIDDEN_STATUS`): a non-user bot's profile avatar (`isNonUserBot`, module 718019).
    Hidden,
    /// `STREAMING` (module 935154): a Twitch or YouTube stream among the activities (960076), purple with a play mark.
    Streaming,
}

/// The status a caller passes to draw an avatar with no status and no cut-out.
pub(super) const HIDDEN_STATUS: &str = "hidden";

impl Status {
    fn parse(value: &str, mobile: bool) -> Self {
        match value {
            HIDDEN_STATUS => Self::Hidden,
            "online" if mobile => Self::Mobile,
            "idle" => Self::Idle,
            "dnd" => Self::Dnd,
            "offline" | "invisible" => Self::Offline,
            _ => Self::Online,
        }
    }
    /// Module 935154 `A`: the raw colours `GREEN_NEW_38`, `YELLOW_NEW_30`, `RED_NEW_46` and `NEUTRAL_34`, the same in
    /// every theme (the dumps' status rects are `#45a366`, `#ffc04e`, `#da3e44` and `#84858d`), not the themed
    /// `--icon-status-*` tokens, which are lighter.
    fn token(self) -> &'static str {
        match self {
            Self::Online | Self::Mobile | Self::Typing => "--green-new-38",
            Self::Idle => "--yellow-new-30",
            Self::Dnd => "--red-new-46",
            Self::Offline | Self::Hidden => "--neutral-34",
            // `PLATFORM_TWITCH` of module 935154 `A`.
            Self::Streaming => "--platform-twitch",
        }
    }
    fn cutout_tag(self) -> &'static str {
        match self {
            Self::Hidden => "none",
            Self::Mobile => "mobile",
            Self::Typing => "typing",
            _ => "round",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct SpeakingRing {
    pub color: [u8; 4],
    pub backing: [u8; 4],
}

#[derive(Clone, Copy, PartialEq)]
struct Spec {
    size: Size,
    pixels: u32,
    status: Status,
    tint: [u8; 4],
    ring: Option<SpeakingRing>,
}

/// Rows painted in the last `IDLE_AFTER` stay cached, and so do the `KEEP_RECENT` most recently painted ones, so
/// scrolling back over a screenful of rows does not rebuild them.
pub(super) const KEEP_RECENT: usize = 64;
pub(super) const IDLE_AFTER: Duration = Duration::from_secs(30);

/// The keys to evict: those not painted for `IDLE_AFTER` that are not among the `KEEP_RECENT` newest.
pub(super) fn idle_keys<K: Clone + Eq + std::hash::Hash>(
    touched: &HashMap<K, Instant>,
    now: Instant,
) -> Vec<K> {
    let mut by_age: Vec<(&K, Instant)> = touched.iter().map(|(key, at)| (key, *at)).collect();
    by_age.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    by_age
        .into_iter()
        .skip(KEEP_RECENT)
        .filter(|(_, at)| now.duration_since(*at) >= IDLE_AFTER)
        .map(|(key, _)| key.clone())
        .collect()
}

struct CachedFrame {
    avatar: u64,
    decoration: Option<u64>,
    spec: Spec,
    image: Arc<RenderImage>,
}

type PaintedFrame = (Arc<RenderImage>, Option<Arc<RenderImage>>);

#[derive(Default)]
pub(super) struct Cache {
    decoded: HashMap<u64, Option<Arc<RgbaImage>>>,
    frames: HashMap<(Id, Size, bool), CachedFrame>,
    /// When each cached frame was last painted.
    touched: HashMap<(Id, Size, bool), Instant>,
    expiry: Option<f64>,
    generation: u64,
}

impl Cache {
    pub(super) fn active_image_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.frames
            .values()
            .flat_map(|frame| [Some(frame.avatar), frame.decoration].into_iter().flatten())
    }

    fn decode(&mut self, source: &Image) -> Option<Arc<RgbaImage>> {
        self.decoded
            .entry(source.id())
            .or_insert_with(|| {
                image::load_from_memory(source.bytes())
                    .ok()
                    .map(|image| Arc::new(image.to_rgba8()))
            })
            .clone()
    }

    fn retain(&mut self, users: &HashSet<(Id, Size)>) -> Vec<Arc<RenderImage>> {
        self.retain_at(users, Instant::now())
    }

    fn retain_at(&mut self, users: &HashSet<(Id, Size)>, now: Instant) -> Vec<Arc<RenderImage>> {
        let mut retired = Vec::new();
        let idle: HashSet<_> = idle_keys(&self.touched, now).into_iter().collect();
        self.frames.retain(|key @ (user, size, _), frame| {
            if users.contains(&(*user, *size)) && !idle.contains(key) {
                true
            } else {
                retired.push(frame.image.clone());
                false
            }
        });
        self.touched
            .retain(|key, _| self.frames.contains_key(key));
        let images: HashSet<_> = self
            .frames
            .values()
            .flat_map(|frame| std::iter::once(frame.avatar).chain(frame.decoration))
            .collect();
        self.decoded.retain(|id, _| images.contains(id));
        retired
    }

    fn frame(
        &mut self,
        user: Id,
        avatar: &Image,
        decoration: Option<&Image>,
        spec: Spec,
    ) -> Option<PaintedFrame> {
        let decoration_id = decoration.map(Image::id);
        let key = (user, spec.size, spec.status != Status::Hidden);
        self.touched.insert(key, Instant::now());
        if let Some(frame) = self.frames.get(&key)
            && frame.avatar == avatar.id()
            && frame.decoration == decoration_id
            && frame.spec == spec
        {
            return Some((frame.image.clone(), None));
        }
        let base = self.decode(avatar)?;
        let artwork = decoration.and_then(|source| self.decode(source));
        let mut buffer = compose(&base, artwork.as_deref(), spec);
        for pixel in buffer.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        let retired = self
            .frames
            .insert(
                key,
                CachedFrame {
                    avatar: avatar.id(),
                    decoration: decoration_id,
                    spec,
                    image: image.clone(),
                },
            )
            .map(|old| old.image);
        Some((image, retired))
    }
}

fn circle(x: f32, y: f32, center_x: f32, center_y: f32, radius: f32, feather: f32) -> f32 {
    ((radius - (x - center_x).hypot(y - center_y)) / feather + 0.5).clamp(0., 1.)
}

/// Coverage of a triangle given clockwise or counterclockwise: the smallest signed distance to its edges.
fn triangle(x: f32, y: f32, points: [(f32, f32); 3], feather: f32) -> f32 {
    let area = (points[1].0 - points[0].0) * (points[2].1 - points[0].1)
        - (points[1].1 - points[0].1) * (points[2].0 - points[0].0);
    let sign = area.signum();
    let mut inside = f32::MAX;
    for edge in 0..3 {
        let (ax, ay) = points[edge];
        let (bx, by) = points[(edge + 1) % 3];
        let length = (bx - ax).hypot(by - ay);
        let distance = sign * ((bx - ax) * (y - ay) - (by - ay) * (x - ax)) / length;
        inside = inside.min(distance);
    }
    (inside / feather + 0.5).clamp(0., 1.)
}

fn rounded_rect(
    x: f32,
    y: f32,
    [left, top, width, height]: [f32; 4],
    radius: f32,
    feather: f32,
) -> f32 {
    let dx = (x - left - width / 2.).abs() - (width / 2. - radius);
    let dy = (y - top - height / 2.).abs() - (height / 2. - radius);
    let distance = dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - radius;
    (0.5 - distance / feather).clamp(0., 1.)
}

fn status_cutout(x: f32, y: f32, spec: Spec, decoration: bool, feather: f32) -> f32 {
    let g = spec.size.geometry();
    if spec.status == Status::Hidden {
        return 0.;
    }
    if spec.status == Status::Typing {
        // Module 573435 `k` / `F` (`svg-mask-avatar-status-typing-*` / `svg-mask-avatar-decoration-status-typing-*`).
        let stroke = g.hole - g.status / 2.;
        let expand = (2.5 * g.status - g.status + 2. * stroke) / 2.;
        let left = g.base - g.status - expand - g.offset;
        let top = g.base - g.status - stroke - g.offset;
        let width = 2.5 * g.status + 2. * stroke;
        let height = g.status + 2. * stroke;
        return rounded_rect(x, y, [left, top, width, height], height / 2., feather);
    }
    if spec.status != Status::Mobile {
        return circle(x, y, g.center, g.center, g.hole, feather);
    }
    // Module 573435 `B` / `V`: avatar and decoration masks share the physical box but decoration scales rx/ry by 1.2
    // inside its 1.2x viewBox.
    let stroke = g.hole - g.status / 2.;
    let radius = (1.5 * g.status + 2. * stroke) * 0.2 * if decoration { 1.2 } else { 1. };
    rounded_rect(
        x,
        y,
        [
            g.center - g.hole,
            g.center - g.status - stroke,
            g.status + 2. * stroke,
            g.status * 1.5 + 2. * stroke,
        ],
        radius,
        feather,
    )
}

fn status_mask(x: f32, y: f32, status: Status, feather: f32) -> f32 {
    // The mobile glyph is 10x15; the remaining masks use a 10x10 box.
    if status == Status::Mobile {
        let shell = rounded_rect(x, y, [0., 0., 10., 15.], 1.875, feather);
        let screen = rounded_rect(x, y, [1.25, 2.5, 7.5, 7.5], 0., feather);
        let button = circle(x, y, 5., 12.5, 1.25, feather);
        return shell * (1. - screen) * (1. - button);
    }
    if matches!(status, Status::Hidden | Status::Typing) {
        return 0.;
    }
    let disk = circle(x, y, 5., 5., 5., feather);
    let hole = match status {
        Status::Online | Status::Mobile | Status::Typing | Status::Hidden => 0.,
        // `svg-mask-status-streaming`: the disk without the play triangle (0.35,0.25 0.783,0.5 0.35,0.75).
        Status::Streaming => triangle(x, y, [(3.5, 2.5), (7.830_127_5, 5.), (3.5, 7.5)], feather),
        Status::Offline => circle(x, y, 5., 5., 2.5, feather),
        Status::Idle => circle(x, y, 2.5, 2.5, 3.75, feather),
        Status::Dnd => {
            let closest_x = x.clamp(2.5, 7.5);
            circle(x, y, closest_x, 5., 1.25, feather)
        }
    };
    disk * (1. - hole)
}

fn over(base: &mut [f32; 4], pixel: Rgba<u8>, coverage: f32) {
    let alpha = pixel[3] as f32 / 255. * coverage;
    for channel in 0..3 {
        base[channel] = pixel[channel] as f32 / 255. * alpha + base[channel] * (1. - alpha);
    }
    base[3] = alpha + base[3] * (1. - alpha);
}

fn compose(avatar: &RgbaImage, decoration: Option<&RgbaImage>, spec: Spec) -> RgbaImage {
    let geometry = spec.size.geometry();
    let feather = geometry.art / spec.pixels as f32;
    // The file is scaled to the pixels the avatar covers first, with a sharp filter, so the composition samples it
    // one to one: bilinear sampling straight from an 80px file into 64 pixels blurred it, and into fewer skipped
    // its pixels.
    let side = (geometry.base / feather).round().max(1.) as u32;
    let scaled;
    let avatar = if avatar.dimensions() == (side, side) {
        avatar
    } else {
        scaled =
            image::imageops::resize(avatar, side, side, image::imageops::FilterType::CatmullRom);
        &scaled
    };
    let deco_scaled;
    let decoration = match decoration {
        Some(art) if art.dimensions() != (spec.pixels, spec.pixels) => {
            deco_scaled = image::imageops::resize(
                art,
                spec.pixels,
                spec.pixels,
                FilterType::CatmullRom,
            );
            Some(&deco_scaled)
        }
        other => other,
    };
    RgbaImage::from_fn(spec.pixels, spec.pixels, |x, y| {
        let x = (x as f32 + 0.5) * feather;
        let y = (y as f32 + 0.5) * feather;
        let ax = x - geometry.inset;
        let ay = y - geometry.inset;
        let cutout = 1. - status_cutout(ax, ay, spec, false, feather);
        let mut output = [0.; 4];
        if let Some(pixel) =
            image::imageops::sample_bilinear(avatar, ax / geometry.base, ay / geometry.base)
        {
            over(
                &mut output,
                pixel,
                circle(
                    ax,
                    ay,
                    geometry.base / 2.,
                    geometry.base / 2.,
                    geometry.base / 2.,
                    feather,
                ) * cutout,
            );
        }
        if let Some(ring) = spec.ring {
            let half = geometry.base / 2.;
            let outer = circle(ax, ay, half, half, half, feather);
            let backing_inner = circle(ax, ay, half, half, (half - 3.).max(0.), feather);
            let ring_inner = circle(ax, ay, half, half, (half - 2.).max(0.), feather);
            over(
                &mut output,
                Rgba(ring.backing),
                (outer - backing_inner).clamp(0., 1.) * cutout,
            );
            over(
                &mut output,
                Rgba(ring.color),
                (outer - ring_inner).clamp(0., 1.) * cutout,
            );
        }
        if let Some(pixel) = decoration.and_then(|art| {
            image::imageops::sample_bilinear(art, x / geometry.art, y / geometry.art)
        }) {
            over(
                &mut output,
                pixel,
                1. - status_cutout(ax, ay, spec, true, feather),
            );
        }
        let origin = geometry.center - geometry.status / 2.;
        let origin_y = if spec.status == Status::Mobile {
            geometry.center - geometry.status
        } else {
            origin
        };
        let to_mask = 10. / geometry.status;
        over(
            &mut output,
            Rgba(spec.tint),
            status_mask(
                (ax - origin) * to_mask,
                (ay - origin_y) * to_mask,
                spec.status,
                feather * to_mask,
            ),
        );
        let alpha = output[3];
        if alpha > 0. {
            for channel in &mut output[..3] {
                *channel /= alpha;
            }
        }
        Rgba(output.map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8))
    })
}

/// Applies the official `573435.js` status cutout mask to one decoded animated decoration frame.
fn mask_decoration_frame(mut frame: RgbaImage, spec: Spec) -> RgbaImage {
    if spec.status == Status::Hidden {
        return frame;
    }
    let (w, h) = frame.dimensions();
    if w == 0 || h == 0 {
        return frame;
    }
    let g = spec.size.geometry();
    let sx = g.art / w as f32;
    let sy = g.art / h as f32;
    let feather = sx.max(sy);
    for (px_x, px_y, pixel) in frame.enumerate_pixels_mut() {
        if pixel[3] == 0 {
            continue;
        }
        let ax = (px_x as f32 + 0.5) * sx - g.inset;
        let ay = (px_y as f32 + 0.5) * sy - g.inset;
        let keep = 1. - status_cutout(ax, ay, spec, true, feather);
        if keep < 1. {
            pixel[3] = (pixel[3] as f32 * keep).round().clamp(0., 255.) as u8;
        }
    }
    frame
}

/// Official Discord decoration animation rule (module 338932 `T`) plus `AlwaysAnimate::Icons`.
/// With `AlwaysAnimate::Icons` enabled, decorations keep animating while the window is visible (pausing only when hidden).
pub(super) fn should_animate_decoration(
    focused: bool,
    visible: bool,
    hovered: bool,
    reduced_motion: bool,
    only_animate_on_hover: bool,
    always_animate: bool,
) -> bool {
    super::motion::effective_focus(focused, visible, always_animate)
        && (hovered || always_animate || (!reduced_motion && !only_animate_on_hover))
}

pub(super) fn decoration_static_key(decoration: &AvatarDecoration) -> String {
    if decoration.sku_id != 0 {
        format!("avatar-decoration:{}", decoration.sku_id)
    } else if let Some(asset) = &decoration.asset {
        format!("avatar-decoration:asset:{asset}")
    } else {
        "avatar-decoration:0".to_owned()
    }
}

pub(super) fn decoration_animated_key(decoration: &AvatarDecoration) -> String {
    if decoration.sku_id != 0 {
        format!("avatar-decoration-anim:{}", decoration.sku_id)
    } else if let Some(asset) = &decoration.asset {
        format!("avatar-decoration-anim:asset:{asset}")
    } else {
        "avatar-decoration-anim:0".to_owned()
    }
}

impl Root {
    #[cfg(feature = "capture")]
    pub(crate) fn capture_member_profile_target(
        &self,
        user: Id,
        viewport: gpui::Size<gpui::Pixels>,
    ) -> Option<gpui::Point<gpui::Pixels>> {
        if !self.show_members
            || self.settings.is_some()
            || self.profile.is_some()
            || self.modal_open() != 0
        {
            return None;
        }
        let guild = self.guild?;
        let known = self.stores.members.get(guild, user).is_some()
            || self.stores.member_lists.get(&guild).is_some_and(|list| list.rows.iter().any(|row| {
                matches!(row, dc_state::member_list::Row::Member { user: member, .. } if member.id == user)
            }));
        if !known {
            return None;
        }
        let key = gpui::SharedString::from(format!("member-{user}"));
        let anchors = self.tip_anchors.borrow();
        let bounds = anchors.get(&key)?;
        (bounds.origin.y >= px(82.)
            && bounds.bottom() <= viewport.height
            && bounds.origin.x >= px(0.)
            && bounds.right() <= viewport.width)
            .then(|| bounds.center())
    }

    #[cfg(feature = "capture")]
    pub(crate) fn capture_member_profile_selected(&self, user: Id) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|profile| profile.user == user)
    }

    #[cfg(feature = "capture")]
    pub(crate) fn mobile_member_target(
        &self,
        viewport: gpui::Size<gpui::Pixels>,
    ) -> Option<(gpui::Point<gpui::Pixels>, String)> {
        if !self.show_members || self.settings.is_some() || self.profile.is_some() {
            return None;
        }
        let guild = self.guild?;
        let anchors = self.tip_anchors.borrow();
        self.stores
            .member_lists
            .get(&guild)?
            .rows
            .iter()
            .find_map(|row| {
                let dc_state::member_list::Row::Member { user, .. } = row else {
                    return None;
                };
                let presence = self.stores.presence.get(user.id, Some(guild))?;
                if presence.status != "online" || !self.stores.presence.is_mobile_online(user.id) {
                    return None;
                }
                let key = gpui::SharedString::from(format!("member-{}", user.id));
                let bounds = anchors.get(&key)?;
                // The text-channel list starts below the captured 32px titlebar and 50px header.
                (bounds.origin.y >= px(82.)
                    && bounds.bottom() <= viewport.height
                    && bounds.origin.x >= px(0.)
                    && bounds.right() <= viewport.width)
                    .then(|| (bounds.center(), user.display_name().to_owned()))
            })
    }

    pub(super) fn equipped_decoration<'a>(
        &'a self,
        user: &'a User,
    ) -> Option<&'a AvatarDecoration> {
        self.equipped_decoration_in(user, self.guild)
    }

    pub(super) fn equipped_decoration_in<'a>(
        &'a self,
        user: &'a User,
        guild: Option<Id>,
    ) -> Option<&'a AvatarDecoration> {
        if super::plugin_hooks::declutter::hides_avatar_decoration() {
            return None;
        }
        let member = guild.and_then(|guild| self.stores.members.get(guild, user.id));
        AvatarDecoration::equipped(
            user.avatar_decoration.as_deref(),
            member.and_then(|member| member.avatar_decoration.as_ref()),
            chrono::Utc::now().timestamp_millis() as f64,
        )
    }

    pub(super) fn guild_avatar_source_in(
        &self,
        user: &User,
        guild: Option<Id>,
    ) -> (String, String) {
        // Not in the pinned client: UserPFP's `overrideServerAvatars` (`plugin_hooks/userpfp.rs`).
        let server = guild
            .and_then(|guild| self.stores.members.get(guild, user.id))
            .is_some_and(|member| member.avatar.is_some());
        if let Some(source) = super::plugin_hooks::userpfp_server_avatar(user, server) {
            return source;
        }
        guild
            .and_then(|guild| self.stores.members.get(guild, user.id)?.avatar_url(guild))
            .map(|url| (url.clone(), url))
            .unwrap_or_else(|| super::avatar_source(user))
    }

    /// `guild_avatar_source_in` for a picture whose file side is `side`: the server avatar, else the account's, at
    /// that side once it is above the rows' file (128 for a server avatar, 80 for an account's).
    pub(super) fn guild_avatar_source_at(
        &self,
        user: &User,
        guild: Option<Id>,
        side: u32,
    ) -> (String, String) {
        let member_hash = guild.and_then(|guild| {
            let hash = self.stores.members.get(guild, user.id)?.avatar.clone()?;
            Some((guild, hash))
        });
        match member_hash {
            Some((guild, hash)) if side > super::MEMBER_ROW_SIDE => {
                let url = super::cdn::member_avatar(guild, user.id, &hash, side, false);
                (url.clone(), url)
            }
            Some(_) => self.guild_avatar_source_in(user, guild),
            None => super::avatar_source_at(user, side),
        }
    }

    fn live_image_in(
        &self,
        user: &User,
        guild: Option<Id>,
        drawn: f32,
        hovered: bool,
        cx: &mut Context<Self>,
    ) -> Option<(String, Arc<Image>)> {
        let side = super::avatar_play::file_side(drawn, self.ui_scale.get());
        // Not in the pinned client: UserPFP's moving avatar, or none over a custom one (`plugin_hooks/userpfp.rs`).
        let (key, url) = match super::plugin_hooks::userpfp_live_avatar(user) {
            Some(Some(source)) => source,
            Some(None) => return None,
            None => {
                let guild_hash = guild.and_then(|guild| {
                    self.stores
                        .members
                        .get(guild, user.id)?
                        .avatar
                        .clone()
                        .map(|hash| (guild, hash))
                });
                let (base, hash) = match guild_hash {
                    Some((guild, hash)) => (
                        format!(
                            "https://cdn.discordapp.com/guilds/{guild}/users/{}/avatars/{hash}",
                            user.id
                        ),
                        hash,
                    ),
                    None => {
                        let hash = user.avatar.clone()?;
                        (
                            format!("https://cdn.discordapp.com/avatars/{}/{hash}", user.id),
                            hash,
                        )
                    }
                };
                if !super::avatar_play::is_animated(&hash) {
                    return None;
                }
                let key = format!("avatar-live:{base}:{side}");
                let url = super::avatar_play::animated_url(&base, side);
                (key, url)
            }
        };
        // Not in the pinned client: AlwaysAnimate's `icons` (`plugin_hooks/always_animate.rs`).
        let always = super::plugin_hooks::always_animate(super::plugin_hooks::AnimatePart::Icons);
        let focused = super::motion::effective_focus(
            super::motion::window_active(),
            super::motion::window_visible(),
            always && !super::voice_video::is_fake_unfocused(),
        );
        if !super::avatar_play::should_animate(
            focused,
            hovered || always,
            super::motion::reduced(),
            true,
            self.pref_on("animate_gifs", true),
        ) {
            return None;
        }
        let Some(image) = self.images.get(&key).cloned() else {
            self.want_image(key, url, cx);
            return None;
        };
        Some((key, image))
    }

    pub(super) fn decoration_static_image(
        &self,
        decoration: &AvatarDecoration,
        side: u32,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Image>> {
        let key = decoration_static_key(decoration);
        if let Some(image) = self.images.get(&key) {
            return Some(image.clone());
        }
        let url = decoration.asset_url(false, side);
        if let Some(image) = self.images.get(&format!("shop:img:{url}")) {
            return Some(image.clone());
        }
        self.want_image(key, url, cx);
        None
    }

    pub(super) fn decoration_animated_image(
        &self,
        decoration: &AvatarDecoration,
        side: u32,
        request: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Image>> {
        let key = decoration_animated_key(decoration);
        if let Some(image) = self.images.get(&key) {
            return gif_tiles::animated(image.bytes()).then(|| image.clone());
        }
        let url = decoration.asset_url(true, side);
        if let Some(image) = self.images.get(&format!("shop:img:{url}")) {
            return gif_tiles::animated(image.bytes()).then(|| image.clone());
        }
        if request {
            self.want_image(key, url, cx);
        }
        None
    }

    pub(super) fn decoration_static_image_sync(
        &mut self,
        decoration: &AvatarDecoration,
        side: u32,
    ) -> Option<Arc<Image>> {
        let key = decoration_static_key(decoration);
        if let Some(image) = self.images.get(&key) {
            return Some(image.clone());
        }
        let url = decoration.asset_url(false, side);
        if let Some(image) = self.images.get(&format!("shop:img:{url}")) {
            return Some(image.clone());
        }
        self.request_image(key, url);
        None
    }

    pub(super) fn decoration_animated_image_sync(
        &mut self,
        decoration: &AvatarDecoration,
        side: u32,
        request: bool,
    ) -> Option<Arc<Image>> {
        let key = decoration_animated_key(decoration);
        if let Some(image) = self.images.get(&key) {
            return gif_tiles::animated(image.bytes()).then(|| image.clone());
        }
        let url = decoration.asset_url(true, side);
        if let Some(image) = self.images.get(&format!("shop:img:{url}")) {
            return gif_tiles::animated(image.bytes()).then(|| image.clone());
        }
        if request {
            self.request_image(key, url);
        }
        None
    }

    pub(super) fn prepare_member_avatars(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut members: Vec<_> = self
            .guild
            .and_then(|guild| self.stores.member_lists.get(&guild))
            .into_iter()
            .flat_map(|list| list.rows.iter())
            .filter_map(|row| match row {
                dc_state::member_list::Row::Member { user, .. } => {
                    Some((user.id, self.equipped_decoration(user).cloned()))
                }
                _ => None,
            })
            .collect();
        if self.active_now_visible() || self.active_now.menu.is_some() {
            members.extend(self.active_now.avatars.iter().filter_map(|id| {
                let user = self.stores.users.get(id)?;
                Some((*id, self.equipped_decoration(user).cloned()))
            }));
        }
        let mut users: HashSet<_> = members
            .iter()
            .map(|(user, _)| (*user, Size::Member))
            .collect();
        if self.active_now_visible() || self.active_now.menu.is_some() {
            for &id in &self.active_now.avatars {
                users.insert((id, Size::Small24));
            }
        }
        if let Some(me) = self.stores.current_user.as_ref() {
            users.insert((me.id, Size::Member));
            members.push((me.id, self.equipped_decoration_in(me, None).cloned()));
            if self.status_popout.is_some() {
                users.insert((me.id, Size::Profile));
            }
            if let Some(open) = self.profile_editor.as_ref() {
                for size in [
                    Size::Modal,
                    Size::ModalCompact,
                    Size::PanelTile,
                    Size::Chat,
                    Size::Member,
                ] {
                    users.insert((me.id, size));
                }
                let edited = self.profile_editor_user();
                members.push((
                    me.id,
                    self.equipped_decoration_in(&edited, open.guild).cloned(),
                ));
            }
        }
        if self.guild.is_none() {
            for channel in &self.stores.private_channels {
                if let Some(recipient) = self.stores.dm_recipient(channel) {
                    users.insert((recipient.id, Size::Member));
                    if self.channel == Some(channel.id) {
                        users.insert((recipient.id, Size::Profile));
                    }
                    members.push((recipient.id, self.equipped_decoration_in(recipient, None).cloned()));
                }
            }
            for &id in self.stores.relationships.keys() {
                users.insert((id, Size::Member));
                if let Some(user) = self.stores.users.get(&id) {
                    members.push((id, self.equipped_decoration_in(user, None).cloned()));
                }
            }
        }
        if let Some(profile) = &self.profile {
            users.insert((profile.user, Size::Profile));
            if let Some(user) = self.stores.users.get(&profile.user) {
                members.push((user.id, self.equipped_decoration(user).cloned()));
            }
        }
        if let Some(open) = &self.full_profile {
            users.insert((open.user, Size::Modal));
            if let Some(user) = self.stores.users.get(&open.user) {
                members.push((
                    user.id,
                    self.equipped_decoration_in(user, open.guild).cloned(),
                ));
            }
        }
        for image in self.member_avatars.borrow_mut().retain(&users) {
            cx.drop_image(image, Some(window));
        }
        let expiry = members
            .iter()
            .filter_map(|(_, decoration)| decoration.as_ref()?.expires_at)
            .min_by(f64::total_cmp);
        // Not in the pinned client: Decor asks who wears which of its decorations (`plugin_hooks/decor.rs`).
        self.decor_prepare(members.iter().map(|(user, _)| *user), cx);
        let generation = {
            let mut cache = self.member_avatars.borrow_mut();
            if cache.expiry == expiry {
                return;
            }
            cache.expiry = expiry;
            cache.generation += 1;
            cache.generation
        };
        if let Some(expiry) = expiry {
            // 652215.mnr caps the source timer; +1 respects the strict expiry comparison.
            let delay = (expiry * 1000. - chrono::Utc::now().timestamp_millis() as f64 + 1.)
                .clamp(1., 2_147_483_647.) as u64;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(delay))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let mut cache = this.member_avatars.borrow_mut();
                    if cache.generation == generation {
                        cache.expiry = None;
                        drop(cache);
                        // The decoration that ran out is read again on the next pass.
                        this.data_revision += 1;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn release_member_avatars(&mut self, cx: &mut gpui::App) {
        let images = self.member_avatars.borrow_mut().retain(&HashSet::new());
        cx.defer(move |cx| {
            for image in images {
                cx.drop_image(image, None);
            }
        });
    }

    pub(super) fn member_avatar(
        &self,
        user: &User,
        status: &str,
        probe: bool,
        hovered: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.decorated_avatar_custom(
            user,
            AvatarOptions {
                guild: self.guild,
                status,
                size: Size::Member,
                probe,
                hovered,
                only_animate_decoration_on_hover: true,
                typing: false,
                avatar_override: None,
                decoration_override: None,
                speaking_ring: None,
                tile_scope: "member",
            },
            cx,
        )
    }

    pub(super) fn member_avatar_small(
        &self,
        user: &User,
        status: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.decorated_avatar_custom(
            user,
            AvatarOptions {
                guild: self.guild,
                status,
                size: Size::Small24,
                probe: false,
                hovered: false,
                only_animate_decoration_on_hover: true,
                typing: false,
                avatar_override: None,
                decoration_override: Some(None),
                speaking_ring: None,
                tile_scope: "member-small",
            },
            cx,
        )
    }

    /// The profile popout's avatar plays whenever it is shown (module 891522 draws it as hovered).
    pub(super) fn profile_avatar(
        &self,
        user: &User,
        status: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.profile_avatar_in(user, self.guild, status, cx)
    }

    pub(super) fn profile_avatar_in(
        &self,
        user: &User,
        guild: Option<Id>,
        status: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.decorated_avatar_custom(
            user,
            AvatarOptions {
                guild,
                status,
                size: Size::Profile,
                probe: false,
                hovered: true,
                only_animate_decoration_on_hover: false,
                typing: false,
                avatar_override: None,
                decoration_override: None,
                speaking_ring: None,
                tile_scope: "profile",
            },
            cx,
        )
        .parity("profile-avatar")
    }

    /// The full profile modal's 120px avatar (`SIZE_120`, 144px decoration art, 24px status with 8px stroke/offset).
    pub(super) fn modal_avatar(
        &self,
        user: &User,
        guild: Option<Id>,
        status: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        self.decorated_avatar_custom(
            user,
            AvatarOptions {
                guild,
                status,
                size: Size::Modal,
                probe: false,
                hovered: true,
                only_animate_decoration_on_hover: false,
                typing: false,
                avatar_override: None,
                decoration_override: None,
                speaking_ring: None,
                tile_scope: "modal",
            },
            cx,
        )
        .parity("full-profile-avatar")
    }

    /// Cozy chat avatar decoration overlay (`48px` centered over a `40px` avatar, module 549587 `eX`), playing while
    /// the message group is hovered or `AlwaysAnimate::Icons` is enabled.
    pub(super) fn chat_avatar_decoration(
        &self,
        user: &User,
        playing: bool,
        tile_key: String,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let decor = super::plugin_hooks::decor_decoration(user.id);
        let equipped = decor.is_none().then(|| self.equipped_decoration(user)).flatten();
        if decor.is_none() && equipped.is_none() {
            return None;
        }
        let scale = self.ui_scale.get();
        let art = Size::Chat.geometry().art;
        let cdn_side = super::cdn::side_for(art, scale);
        let static_deco = match &decor {
            Some((key, url)) => {
                let cached = self.images.get(key).cloned();
                if cached.is_none() {
                    self.want_image(key.clone(), url.clone(), cx);
                }
                cached
            }
            None => equipped.and_then(|deco| self.decoration_static_image(deco, cdn_side, cx)),
        };
        let visible =
            super::motion::window_visible() && !super::voice_video::is_fake_unfocused();
        let want_anim = should_animate_decoration(
            super::motion::window_active(),
            visible,
            playing,
            super::motion::reduced(),
            true,
            super::plugin_hooks::always_animate(super::plugin_hooks::AnimatePart::Icons),
        );
        let anim_deco = if !want_anim {
            None
        } else if decor.is_some() {
            static_deco
                .clone()
                .filter(|image| gif_tiles::animated(image.bytes()))
        } else {
            equipped.and_then(|deco| self.decoration_animated_image(deco, cdn_side, true, cx))
        };
        let pixels = (art * scale).ceil() as u32;
        let anim_ready = anim_deco.as_ref().is_some_and(|img| {
            self.gif_tiles
                .borrow()
                .has_frame_for(&tile_key, img, (pixels, pixels), true)
        });
        let anim_layer = if want_anim
            && let Some(anim_img) = anim_deco
        {
            Some(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(if anim_ready { 1. } else { 0.004 })
                    .child(self.media_tile_weak(
                        &tile_key,
                        anim_img,
                        gif_tiles::TileLook {
                            pixels: (pixels, pixels),
                            radius: 0.,
                            cover: true,
                            post: None,
                            wanted: true,
                        },
                    )),
            )
        } else {
            None
        };
        let static_layer = (!anim_ready).then_some(static_deco).flatten().map(|image| {
            gpui::img(image)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
        });
        if static_layer.is_none() && anim_layer.is_none() {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(px(-4.))
                .top(px(-4.))
                .size(px(art))
                .children(static_layer)
                .children(anim_layer)
                .into_any_element(),
        )
    }

    pub(super) fn decorated_avatar_custom(
        &self,
        user: &User,
        opts: AvatarOptions<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let geometry = opts.size.geometry();
        let guild = opts.guild;
        let hovered = opts.hovered;
        let live = if opts.avatar_override.is_some() {
            None
        } else if guild == self.guild {
            self.live_image(user, geometry.base, hovered, cx)
        } else {
            self.live_image_in(user, guild, geometry.base, hovered, cx)
        };
        let side = super::cdn::side_for(geometry.base, self.ui_scale.get());
        let avatar = match opts.avatar_override {
            Some(avatar) => Some(avatar),
            None => {
                let (avatar_key, avatar_url) = self.guild_avatar_source_at(user, guild, side);
                match self.images.get(&avatar_key).cloned() {
                    Some(avatar) => Some(avatar),
                    None => {
                        self.want_image(avatar_key.clone(), avatar_url, cx);
                        let (row_key, row_url) = self.guild_avatar_source_in(user, guild);
                        if row_key == avatar_key {
                            None
                        } else {
                            let row = self.images.get(&row_key).cloned();
                            if row.is_none() {
                                self.want_image(row_key, row_url, cx);
                            }
                            row
                        }
                    }
                }
            }
        };
        let decor = if opts.decoration_override.is_some() {
            None
        } else {
            super::plugin_hooks::decor_decoration(user.id)
        };
        let equipped = match opts.decoration_override {
            Some(override_deco) => override_deco,
            None if decor.is_none() => self.equipped_decoration_in(user, guild),
            None => None,
        };
        let deco_sku = equipped.as_ref().map_or(0, |d| d.sku_id);
        let deco_sku = decor
            .as_ref()
            .map_or(deco_sku, |(key, _)| super::plugin_hooks::decor_tag(key));
        let scale = self.ui_scale.get();
        let cdn_side = super::cdn::side_for(geometry.art, scale);
        let static_deco = match &decor {
            Some((key, url)) => {
                let cached = self.images.get(key).cloned();
                if cached.is_none() {
                    self.want_image(key.clone(), url.clone(), cx);
                }
                cached
            }
            None => equipped.and_then(|deco| self.decoration_static_image(deco, cdn_side, cx)),
        };
        let visible =
            super::motion::window_visible() && !super::voice_video::is_fake_unfocused();
        let want_anim_deco = should_animate_decoration(
            super::motion::window_active(),
            visible,
            hovered,
            super::motion::reduced(),
            opts.only_animate_decoration_on_hover,
            super::plugin_hooks::always_animate(super::plugin_hooks::AnimatePart::Icons),
        );
        let anim_deco = if !want_anim_deco {
            None
        } else if decor.is_some() {
            static_deco
                .clone()
                .filter(|image| gif_tiles::animated(image.bytes()))
        } else {
            equipped.and_then(|deco| self.decoration_animated_image(deco, cdn_side, true, cx))
        };
        let cache = self.member_avatars.clone();
        let user_id = user.id;
        let mut status = Status::parse(opts.status, self.stores.presence.is_mobile_online(user_id));
        if status != Status::Offline
            && status != Status::Hidden
            && self
                .stores
                .presence
                .get(user_id, guild)
                .is_some_and(|presence| presence.activities.iter().any(is_stream))
        {
            status = Status::Streaming;
        }
        let tint = color(status.token());
        let tint = [tint.r, tint.g, tint.b, tint.a].map(|value| (value * 255.).round() as u8);
        // Not in the pinned client: PlatformIndicators' `colorMobileIndicator` draws the phone, in the status's colour,
        // for anyone on mobile (`plugin_hooks/platform_indicators.rs`).
        let status = if status != Status::Mobile
            && status != Status::Offline
            && status != Status::Hidden
            && super::plugin_hooks::mobile_status(&self.stores, user_id, false)
        {
            Status::Mobile
        } else {
            status
        };
        // Not in the pinned client: ColorSighted keeps the colour and draws every status as the plain disk
        // (`plugin_hooks.rs`); the phone of a mobile user stays.
        let status = match status {
            Status::Idle | Status::Dnd | Status::Offline
                if super::plugin_hooks::color_sighted() =>
            {
                Status::Online
            }
            status => status,
        };
        let status = if opts.typing { Status::Typing } else { status };
        let pixels = (geometry.art * scale).ceil() as u32;
        let deco_tile_key = format!(
            "deco-live:{}:{}:{}:{}:{}:{deco_sku}",
            opts.tile_scope,
            user_id,
            geometry.base as u32,
            status.cutout_tag(),
            pixels
        );
        let deco_anim_ready = anim_deco.as_ref().is_some_and(|img| {
            self.gif_tiles
                .borrow()
                .has_frame_for(&deco_tile_key, img, (pixels, pixels), true)
        });
        let base_decoration = if deco_anim_ready {
            None
        } else {
            static_deco.clone()
        };
        let speaking_ring = opts.speaking_ring;
        let ring_tag = speaking_ring.map_or(0_u64, |ring| {
            ((u32::from_be_bytes(ring.color) as u64) << 32)
                | u32::from_be_bytes(ring.backing) as u64
        });
        let spec_for_deco = Spec {
            size: opts.size,
            pixels,
            status,
            tint,
            ring: None,
        };
        let deco_animation_layer = if want_anim_deco
            && let Some(anim_img) = anim_deco
        {
            let post: Option<gif_tiles::Post> = (status != Status::Hidden).then(|| {
                Arc::new(move |frame| mask_decoration_frame(frame, spec_for_deco))
                    as gif_tiles::Post
            });
            Some(
                div()
                    .absolute()
                    .inset_0()
                    // Keep alpha > 0 before frame 0 arrives so GPUI canvas visibility probing runs at once.
                    .opacity(if deco_anim_ready { 1. } else { 0.004 })
                    .child(self.media_tile_weak(
                        &deco_tile_key,
                        anim_img,
                        gif_tiles::TileLook {
                            pixels: (pixels, pixels),
                            radius: 0.,
                            cover: true,
                            post,
                            wanted: true,
                        },
                    )),
            )
        } else {
            None
        };
        let baked_sku = if deco_anim_ready { 0 } else { deco_sku };
        let has_any_deco = static_deco.is_some() || deco_animation_layer.is_some();
        // Playing: every frame of the animated file goes through the same composition as the still one (status
        // ring, decoration) before it is drawn.
        let animation = live.map(|(key, image)| {
            let spec = Spec {
                size: opts.size,
                pixels,
                status,
                tint,
                ring: speaking_ring,
            };
            let post_decoration = base_decoration.clone();
            let decoded: Arc<std::sync::OnceLock<Option<RgbaImage>>> = Arc::default();
            let post: gif_tiles::Post = Arc::new(move |frame| {
                let art = decoded.get_or_init(|| {
                    post_decoration
                        .as_ref()
                        .and_then(|art| image::load_from_memory(art.bytes()).ok())
                        .map(|art| art.to_rgba8())
                });
                compose(&frame, art.as_ref(), spec)
            });
            let side = (geometry.base * scale).round() as u32;
            let key = format!(
                "{key}:{}:{}:{}:{baked_sku}:{}:{ring_tag}",
                geometry.base as u32,
                status.cutout_tag(),
                base_decoration.is_some(),
                u32::from_be_bytes(tint)
            );
            self.gif_art_pixels(&key, image, (side, side), 0., Some(post), cx)
        });
        let size = opts.size;
        div().relative().size(px(geometry.base)).flex_none().child(
            div()
                .when(opts.probe && has_any_deco, |this| {
                    this.parity("member-avatar-decoration")
                })
                .absolute()
                .left(px(-geometry.inset))
                .top(px(-geometry.inset))
                .size(px(geometry.art))
                .child(
                    canvas(
                        |bounds, _, _| bounds,
                        move |bounds, _, window, cx| {
                            let visible = bounds.intersect(&window.content_mask().bounds);
                            if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                                return;
                            }
                            let Some(avatar) = &avatar else {
                                return;
                            };
                            let spec = Spec {
                                size,
                                pixels: (geometry.art * window.scale_factor()).ceil() as u32,
                                status,
                                tint,
                                ring: speaking_ring,
                            };
                            if let Some((image, retired)) = cache.borrow_mut().frame(
                                user_id,
                                avatar,
                                base_decoration.as_deref(),
                                spec,
                            ) {
                                if let Some(retired) = retired {
                                    cx.drop_image(retired, Some(window));
                                }
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    Corners::all(px(0.)),
                                    image,
                                    0,
                                    false,
                                );
                            }
                        },
                    )
                    .size_full(),
                )
                .children(animation)
                .children(deco_animation_layer),
        )
    }
}

pub(super) struct AvatarOptions<'a> {
    pub guild: Option<Id>,
    pub status: &'a str,
    pub size: Size,
    pub probe: bool,
    pub hovered: bool,
    pub only_animate_decoration_on_hover: bool,
    pub typing: bool,
    pub avatar_override: Option<Arc<Image>>,
    pub decoration_override: Option<Option<&'a AvatarDecoration>>,
    pub speaking_ring: Option<SpeakingRing>,
    pub tile_scope: &'a str,
}

impl Cache {
    pub(super) fn tracked_bytes(&self) -> usize {
        let decoded: usize = self
            .decoded
            .values()
            .flatten()
            .map(|image| image.as_raw().len())
            .sum();
        let frames: usize = self
            .frames
            .values()
            .map(|frame| super::image_cache::render_bytes(&frame.image))
            .sum();
        decoded + frames
    }
}

/// The decoded pictures and painted frames this cache holds, for the memory report and the perf harness.
impl Cache {
    pub(super) fn perf_size(&self) -> crate::mem_size::Size {
        let mut size = crate::mem_size::Size::default();
        for image in self.decoded.values().flatten() {
            size.add(1, image.as_raw().len());
        }
        for frame in self.frames.values() {
            size.add(1, crate::mem_size::render_bytes(&frame.image));
        }
        size
    }
}

#[cfg(test)]
impl Cache {
    pub(super) fn paint_for_test(
        &mut self,
        user: Id,
        avatar: &Image,
        decoration: Option<&Image>,
        size: Size,
        now: Instant,
    ) -> bool {
        let key = (user, size, true);
        let spec = Spec {
            size,
            pixels: 8,
            status: Status::Online,
            tint: [69, 163, 102, 255],
            ring: None,
        };
        let decoration_id = decoration.map(Image::id);
        self.touched.insert(key, now);
        if let Some(frame) = self.frames.get(&key)
            && frame.avatar == avatar.id()
            && frame.decoration == decoration_id
            && frame.spec == spec
        {
            return true;
        }
        let Some(base) = self.decode(avatar) else {
            return false;
        };
        let artwork = decoration.and_then(|source| self.decode(source));
        let mut buffer = compose(&base, artwork.as_deref(), spec);
        for pixel in buffer.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        self.frames.insert(
            key,
            CachedFrame {
                avatar: avatar.id(),
                decoration: decoration_id,
                spec,
                image,
            },
        );
        true
    }

    pub(super) fn retain_at_for_test(&mut self, users: &HashSet<(Id, Size)>, now: Instant) -> usize {
        self.retain_at(users, now).len()
    }

    pub(super) fn frame_count_for_test(&self) -> usize {
        self.frames.len()
    }

    pub(super) fn decoded_count_for_test(&self) -> usize {
        self.decoded.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_out_of_view_for_a_while_are_evicted_but_a_recent_set_stays() {
        let start = Instant::now();
        let mut touched = HashMap::new();
        // 100 rows painted one second apart; at t=200s the newest KEEP_RECENT survive however old they are.
        for row in 0..100u64 {
            touched.insert((row, Size::Member, true), start + Duration::from_secs(row));
        }
        let now = start + Duration::from_secs(200);
        let gone: HashSet<_> = idle_keys(&touched, now).into_iter().collect();
        assert_eq!(gone.len(), 100 - KEEP_RECENT);
        assert!(gone.contains(&(0, Size::Member, true)));
        assert!(!gone.contains(&(99, Size::Member, true)));
        // Just painted rows are never idle, even past the keep count.
        let recent: HashMap<_, _> = (0..100u64)
            .map(|row| ((row, Size::Member, true), start))
            .collect();
        assert!(idle_keys(&recent, start + Duration::from_secs(1)).is_empty());
        // The cache hands the evicted textures back for release and keeps the rest.
        let mut cache = Cache::default();
        let image = || {
            Arc::new(RenderImage::new(vec![image::Frame::new(RgbaImage::new(
                1, 1,
            ))]))
        };
        let spec = Spec {
            size: Size::Member,
            pixels: 1,
            status: Status::Online,
            tint: [0; 4],
            ring: None,
        };
        for row in 0..100u64 {
            cache.frames.insert(
                (row, Size::Member, true),
                CachedFrame {
                    avatar: row,
                    decoration: None,
                    spec,
                    image: image(),
                },
            );
        }
        cache.touched = touched.clone();
        let users: HashSet<_> = (0..100u64).map(|row| (row, Size::Member)).collect();
        let retired = cache.retain_at(&users, now);
        assert_eq!(retired.len(), 100 - KEEP_RECENT);
        assert_eq!(cache.frames.len(), KEEP_RECENT);
        assert_eq!(cache.touched.len(), KEEP_RECENT);
    }

    #[test]
    fn animation_gate_matches_official_rule_and_always_animate_plugin() {
        // Hidden: never animate, even with AlwaysAnimate.
        assert!(!should_animate_decoration(
            false, false, true, false, false, true
        ));
        // Visible & unfocused: plays only when AlwaysAnimate::Icons is enabled.
        assert!(should_animate_decoration(
            false, true, false, true, true, true
        ));
        assert!(!should_animate_decoration(
            false, true, true, false, false, false
        ));
        // Focused: official Discord rule plus AlwaysAnimate::Icons.
        assert!(should_animate_decoration(
            true, true, true, true, true, false
        ));
        assert!(should_animate_decoration(
            true, true, false, false, false, false
        ));
        assert!(!should_animate_decoration(
            true, true, false, false, true, false
        ));
        assert!(!should_animate_decoration(
            true, true, false, true, false, false
        ));
        assert!(should_animate_decoration(
            true, true, false, true, true, true
        ));
    }

    #[test]
    fn size_table_matches_778712_geometry() {
        let chat = Size::Chat.geometry();
        assert_eq!(
            (chat.base, chat.art, chat.inset, chat.status, chat.offset, chat.center, chat.hole),
            (40., 48., 4., 12., 0., 34., 10.)
        );
        let tile = Size::PanelTile.geometry();
        assert_eq!(
            (tile.base, tile.art, tile.inset, tile.status, tile.offset, tile.center, tile.hole),
            (72., 86.4, 72. / 10., 16., 4., 60., 14.)
        );
        assert!((tile.inset - 7.2).abs() < 1e-5);
        let compact = Size::ModalCompact.geometry();
        assert_eq!(
            (
                compact.base,
                compact.art,
                compact.inset,
                compact.status,
                compact.offset,
                compact.center,
                compact.hole,
            ),
            (96., 96. * 1.2, 96. / 10., 20., 6., 80., 18.)
        );
        assert!((compact.art - 115.2).abs() < 1e-4);
        assert!((compact.inset - 9.6).abs() < 1e-5);
    }

    #[test]
    fn mask_decoration_frame_cuts_status_holes_cleanly_for_animated_frames() {
        for (size, status, px_side, check_zero) in [
            (Size::Modal, Status::Dnd, 144, (112, 112)),
            (Size::ModalCompact, Status::Dnd, 115, (89, 89)),
            (Size::Chat, Status::Mobile, 48, (38, 34)),
            (Size::Member, Status::Typing, 384, (240, 290)),
        ] {
            let src = RgbaImage::from_pixel(px_side, px_side, Rgba([120, 200, 255, 255]));
            let masked = mask_decoration_frame(
                src,
                Spec {
                    size,
                    pixels: px_side,
                    status,
                    tint: [255, 0, 0, 255],
                    ring: None,
                },
            );
            assert_eq!(masked.get_pixel(check_zero.0, check_zero.1)[3], 0, "{size:?}");
            assert_eq!(masked.get_pixel(1, 1)[3], 255, "{size:?}");
        }
        let hidden = RgbaImage::from_pixel(48, 48, Rgba([10, 20, 30, 255]));
        let kept = mask_decoration_frame(
            hidden.clone(),
            Spec {
                size: Size::Chat,
                pixels: 48,
                status: Status::Hidden,
                tint: [0; 4],
                ring: None,
            },
        );
        assert_eq!(kept, hidden);
    }

    #[test]
    fn cache_keeps_hidden_and_status_variants_without_thrashing() {
        let pixels = RgbaImage::from_pixel(32, 32, Rgba([255, 255, 255, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let source = Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
        let mut cache = Cache::default();
        let (no_status, r1) = cache
            .frame(
                7,
                &source,
                None,
                Spec {
                    size: Size::Chat,
                    pixels: 48,
                    status: Status::Hidden,
                    tint: [0; 4],
                    ring: None,
                },
            )
            .unwrap();
        let (with_status, r2) = cache
            .frame(
                7,
                &source,
                None,
                Spec {
                    size: Size::Chat,
                    pixels: 48,
                    status: Status::Dnd,
                    tint: [255, 0, 0, 255],
                    ring: None,
                },
            )
            .unwrap();
        assert!(r1.is_none());
        assert!(r2.is_none());
        assert!(!Arc::ptr_eq(&no_status, &with_status));
        assert_eq!(cache.frames.len(), 2);
        let retired = cache.retain(&HashSet::new());
        assert_eq!(retired.len(), 2);
    }

    #[test]
    fn high_res_decoration_prescaling_keeps_small_member_edge_and_status_cutout() {
        let avatar = RgbaImage::from_pixel(128, 128, Rgba([255, 0, 0, 255]));
        let decoration = RgbaImage::from_pixel(256, 256, Rgba([10, 200, 150, 255]));
        let rendered = compose(
            &avatar,
            Some(&decoration),
            Spec {
                size: Size::Member,
                pixels: 39,
                status: Status::Dnd,
                tint: [220, 40, 40, 255],
                ring: None,
            },
        );
        assert_eq!(rendered.get_pixel(2, 2).0, [10, 200, 150, 255]);
        assert_eq!(rendered.get_pixel(30, 30)[3], 0);
    }

    #[test]
    fn mobile_masks_preserve_screen_button_and_the_taller_transparent_ring() {
        let avatar = RgbaImage::from_pixel(32, 32, Rgba([255, 0, 0, 255]));
        let decoration = RgbaImage::from_pixel(32, 32, Rgba([0, 255, 0, 255]));
        assert!(Status::parse("online", true) == Status::Mobile);
        assert!(Status::parse("dnd", true) == Status::Dnd);
        assert!(is_stream(
            &serde_json::json!({"type": 1, "url": "https://www.twitch.tv/a"})
        ));
        assert!(is_stream(
            &serde_json::json!({"type": 1, "url": "https://youtube.com/watch?v=x"})
        ));
        assert!(!is_stream(
            &serde_json::json!({"type": 1, "url": "https://twitch.tv/"})
        ));
        assert!(!is_stream(
            &serde_json::json!({"type": 0, "url": "https://twitch.tv/a"})
        ));
        // The play mark is cut out of the disk; the disk's edge stays.
        assert!(status_mask(5.0, 5.0, Status::Streaming, 0.1) < 0.01);
        assert!(status_mask(1.5, 5.0, Status::Streaming, 0.1) > 0.99);
        for size in [Size::Member, Size::Profile, Size::Modal] {
            let g = size.geometry();
            let spec = Spec {
                size,
                pixels: (g.art * 10.).round() as u32,
                status: Status::Mobile,
                tint: [0, 0, 255, 255],
                ring: None,
            };
            let rendered = compose(&avatar, Some(&decoration), spec);
            let at = |x: f32, y: f32| {
                rendered.get_pixel(((x + g.inset) * 10.) as u32, ((y + g.inset) * 10.) as u32)
            };
            let left = g.center - g.status / 2.;
            let top = g.center - g.status;
            assert_eq!(at(left + g.status / 2., top + g.status * 0.6)[3], 0);
            assert_eq!(at(left + g.status / 2., top + g.status * 1.25)[3], 0);
            assert_eq!(
                at(left + g.status / 2., top + g.status * 0.125).0,
                [0, 0, 255, 255]
            );
            assert_eq!(at(left - 1., top + g.status / 2.)[3], 0);
        }
        let spec = Spec {
            size: Size::Member,
            pixels: 384,
            status: Status::Mobile,
            tint: [0, 0, 255, 255],
            ring: None,
        };
        assert_eq!(status_cutout(20.4, 15.4, spec, false, 0.01), 1.);
        assert_eq!(status_cutout(20.4, 15.4, spec, true, 0.01), 0.);
    }

    #[test]
    fn avatar_and_decoration_leave_a_transparent_status_ring_and_glyph_holes() {
        let avatar = RgbaImage::from_pixel(32, 32, Rgba([255, 0, 0, 255]));
        let decoration = RgbaImage::from_pixel(32, 32, Rgba([0, 255, 0, 255]));
        let spec = Spec {
            size: Size::Member,
            pixels: 384,
            status: Status::Dnd,
            tint: [0, 0, 255, 255],
            ring: None,
        };
        let rendered = compose(&avatar, Some(&decoration), spec);
        assert_eq!(rendered.get_pixel(302, 302)[3], 0); // DND bar.
        assert_eq!(rendered.get_pixel(302, 242)[3], 0); // Clear ring over the underlying row.
        assert_eq!(rendered.get_pixel(302, 262).0, [0, 0, 255, 255]);
        assert_eq!(rendered.get_pixel(1, 1).0, [0, 255, 0, 255]);
        let undecorated = compose(
            &avatar,
            None,
            Spec {
                status: Status::Online,
                ..spec
            },
        );
        assert_eq!(undecorated.get_pixel(1, 1)[3], 0);
        assert_eq!(undecorated.get_pixel(192, 192).0, [255, 0, 0, 255]);
        assert_eq!(status_mask(5., 5., Status::Offline, 0.1), 0.);
        assert_eq!(status_mask(5., 5., Status::Hidden, 0.1), 0.);
        assert!(Status::parse(HIDDEN_STATUS, true) == Status::Hidden);
        assert_eq!(status_mask(2.5, 2.5, Status::Idle, 0.1), 0.);
    }

    #[test]
    fn status_dots_take_the_raw_status_colours_in_every_theme() {
        // The fills of the `svg-mask-status-*` rects in the pinned DOM dumps.
        let expected = [
            (Status::Online, 0x45a366ff),
            (Status::Mobile, 0x45a366ff),
            (Status::Idle, 0xffc04eff),
            (Status::Dnd, 0xda3e44ff),
            (Status::Offline, 0x84858dff),
        ];
        for theme in [
            dc_tokens::Theme::Dark,
            dc_tokens::Theme::Darker,
            dc_tokens::Theme::Midnight,
            dc_tokens::Theme::Light,
        ] {
            for (status, rgba) in expected {
                assert_eq!(theme.get(status.token()), Some(rgba), "{theme:?}");
            }
        }
        // The composed dot is the tint itself, unblended: (27, 24) of the 32px avatar, above the dnd bar.
        let avatar = RgbaImage::from_pixel(32, 32, Rgba([20, 20, 20, 255]));
        let rendered = compose(
            &avatar,
            None,
            Spec {
                size: Size::Member,
                pixels: 384,
                status: Status::Dnd,
                tint: [0xda, 0x3e, 0x44, 0xff],
                ring: None,
            },
        );
        assert_eq!(rendered.get_pixel(301, 271).0, [0xda, 0x3e, 0x44, 0xff]);
    }

    #[test]
    fn changed_status_and_departed_members_return_their_gpu_textures() {
        let pixels = RgbaImage::from_pixel(32, 32, Rgba([255, 255, 255, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let source = Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner());
        let mut cache = Cache::default();
        let spec = Spec {
            size: Size::Member,
            pixels: 77,
            status: Status::Online,
            tint: [1, 2, 3, 255],
            ring: None,
        };
        let (first, retired) = cache.frame(1, &source, None, spec).unwrap();
        assert!(retired.is_none());
        assert!(Arc::ptr_eq(
            &first,
            &cache.frame(1, &source, None, spec).unwrap().0
        ));
        let (next, retired) = cache
            .frame(
                1,
                &source,
                None,
                Spec {
                    status: Status::Dnd,
                    ..spec
                },
            )
            .unwrap();
        assert!(Arc::ptr_eq(&first, &retired.unwrap()));
        let (large, retired) = cache
            .frame(
                1,
                &source,
                None,
                Spec {
                    size: Size::Profile,
                    pixels: 192,
                    ..spec
                },
            )
            .unwrap();
        assert!(retired.is_none());
        assert!(!Arc::ptr_eq(&next, &large));
        let retired = cache.retain(&HashSet::from([(1, Size::Member)]));
        assert_eq!(retired.len(), 1);
        assert!(Arc::ptr_eq(&large, &retired[0]));
        let retired = cache.retain(&HashSet::new());
        assert_eq!(retired.len(), 1);
        assert!(Arc::ptr_eq(&next, &retired[0]));
        assert!(cache.frames.is_empty() && cache.decoded.is_empty());
    }

    #[test]
    fn profile_mask_uses_the_source_28px_hole_in_96px_artwork() {
        let source = RgbaImage::from_pixel(32, 32, Rgba([255, 255, 255, 255]));
        let image = compose(
            &source,
            Some(&source),
            Spec {
                size: Size::Profile,
                pixels: 960,
                status: Status::Online,
                tint: [0, 255, 0, 255],
                ring: None,
            },
        );
        assert_eq!(image.get_pixel(760, 630)[3], 0); // 13px from center, inside the 14px cutout.
        assert_eq!(image.get_pixel(760, 760).0, [0, 255, 0, 255]);
        assert_eq!(image.get_pixel(760, 610).0, [255, 255, 255, 255]);
    }

    #[test]
    fn modal_mask_uses_the_source_40px_hole_in_144px_artwork() {
        let g = Size::Modal.geometry();
        assert_eq!(
            (g.base, g.art, g.inset, g.status, g.center, g.hole),
            (120., 144., 12., 24., 100., 20.)
        );
        let source = RgbaImage::from_pixel(32, 32, Rgba([255, 255, 255, 255]));
        let image = compose(
            &source,
            Some(&source),
            Spec {
                size: Size::Modal,
                pixels: 1440,
                status: Status::Online,
                tint: [0, 255, 0, 255],
                ring: None,
            },
        );
        // Center in artwork coordinates is 12 + 100 = 112px -> 1120 at 10x; 19px above center (930) is inside the 20px hole.
        assert_eq!(image.get_pixel(1120, 930)[3], 0);
        assert_eq!(image.get_pixel(1120, 1120).0, [0, 255, 0, 255]);
        assert_eq!(image.get_pixel(1120, 900).0, [255, 255, 255, 255]);
    }

    #[test]
    fn speaking_ring_is_masked_under_status_cutout() {
        let avatar = RgbaImage::from_pixel(32, 32, Rgba([40, 80, 200, 255]));
        let rendered = compose(
            &avatar,
            None,
            Spec {
                size: Size::Member,
                pixels: 384,
                status: Status::Dnd,
                tint: [240, 50, 50, 255],
                ring: Some(SpeakingRing {
                    color: [35, 165, 90, 255],
                    backing: [20, 22, 26, 255],
                }),
            },
        );
        // Top rim (ax=16, ay=1 -> x=19.2, y=4.2): green speaking ring.
        let top = rendered.get_pixel(192, 42).0;
        assert!(top[1] > top[0] && top[1] > 150 && top[3] > 240, "{top:?}");
        // Ring path inside the status cutout gap (ax=30, ay=21.8 -> x=33.2, y=25): transparent cutout.
        assert_eq!(rendered.get_pixel(332, 250)[3], 0);
        // DND dot upper half (ax=27, ay=24.5 -> x=30.2, y=27.7): solid red badge with no green ring over it.
        assert_eq!(rendered.get_pixel(302, 277).0, [240, 50, 50, 255]);
        // DND center bar (ax=27, ay=27 -> x=30.2, y=30.2): transparent bar hole, not painted over by the ring.
        assert_eq!(rendered.get_pixel(302, 302)[3], 0);
    }
}
