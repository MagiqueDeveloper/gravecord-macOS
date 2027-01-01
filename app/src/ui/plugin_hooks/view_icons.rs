//! ViewIcons (Vencord `src/plugins/viewIcons`, GPL-3.0-or-later): pictures opened full size in the picture viewer.
//! The user menu gains a group before its last one with View Avatar, View Server Avatar (a server avatar) and View
//! Avatar Decoration (an equipped decoration); the server menu View Icon and View Banner; a group DM's menu View
//! Icon. Every row carries ImageIcon. `openImage`: a picture asked for as animated stays `.webp`, a client asset
//! (`/assets/…`, here the default avatars) stays `.png`, anything else takes `format`; the viewer shows it at
//! `imgSize` and Open in Browser and Save use `size=4096`. Avatars open at 512 by 512, banners 1024 wide.
//!
//! The clicks: a profile's banner picture (module 714719) opens at its own proportions; the full profile's avatar
//! (718019) opens in the plugin's format and size; so do the 20px avatar of a DM's header (849205), the 80px one its
//! chat starts with (730276) and a group DM's icon in both places (598104, which draws a group without an icon and with
//! two or more others as a facepile the click is not on). In the original the pencil that covers the group's 80px icon
//! under the pointer (`editableGdmIconIndicator_5yEg41`) takes that click; it is not drawn here, so the icon opens.
//! Not part of the pinned client.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row, Target};
use crate::plugins::State;
use dc_state::{Id, PrivateChannel, User};
use gpui::{AnyElement, Context, InteractiveElement, MouseButton, div, prelude::*};
use serde_json::Value;
use std::cell::Cell;

const ID: &str = "ViewIcons";
const CDN: &str = "https://cdn.discordapp.com";

/// `format` and `imgSize` while the plugin is on.
fn read(state: &State) -> Option<(String, String)> {
    if !state.is_on(ID) {
        return None;
    }
    let format = match state.value(ID, "format") {
        Value::String(format) if ["webp", "png", "jpg"].contains(&format.as_str()) => format,
        _ => "webp".to_owned(),
    };
    let size = match state.value(ID, "imgSize") {
        Value::String(size)
            if ["128", "256", "512", "1024", "2048", "4096"].contains(&size.as_str()) =>
        {
            size
        }
        _ => "1024".to_owned(),
    };
    Some((format, size))
}

fn settings() -> Option<(String, String)> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read)
}

/// Whether pictures open on a click.
pub(in crate::ui) fn view_icons_on() -> bool {
    settings().is_some()
}

/// Whether a group DM's picture opens on a click: its icon or default picture, not a facepile (module 598104).
pub(in crate::ui) fn view_icons_group(channel: &PrivateChannel) -> bool {
    view_icons_on() && (channel.icon.is_some() || channel.recipients.len() < 2)
}

/// `openAvatar`: 512 by 512.
const AVATAR_BOX: (u32, u32) = (512, 512);
/// `openBanner`: 1024 wide, as tall as the picture's proportions make it.
const BANNER_WIDTH: u32 = 1024;
/// The proportions a banner is cropped to on upload (module 142630), until its picture has arrived.
const BANNER_CROP: (f32, f32) = (2400., 848.);

/// `openImage` for the address a picture is drawn from: the address the viewer shows and the one Open in Browser and
/// Save use. `None` for a picture that has no address of its own (a data URI).
fn addresses_of(url: &str, format: &str, size: &str) -> Option<(String, String)> {
    let mut url = url::Url::parse(url)
        .ok()
        .filter(|url| !url.cannot_be_a_base())?;
    let asset = url.path().starts_with("/assets/") || url.path().starts_with("/embed/avatars/");
    let animated = url
        .query_pairs()
        .find(|(key, _)| key == "animated")
        .is_some_and(|(_, value)| value == "true");
    let extension = match (asset, animated) {
        (true, _) => "png",
        (false, true) => "webp",
        (false, false) => format,
    };
    let bare = [".png", ".jpg", ".jpeg", ".webp"]
        .iter()
        .find_map(|known| url.path().strip_suffix(known))
        .map(str::to_owned);
    if let Some(bare) = bare {
        url.set_path(&format!("{bare}.{extension}"));
    }
    let at = |size: &str| {
        let mut url = url.clone();
        let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
        match pairs.iter_mut().find(|(key, _)| key == "size") {
            Some((_, value)) => *value = size.to_owned(),
            None => pairs.push(("size".to_owned(), size.to_owned())),
        }
        url.query_pairs_mut().clear().extend_pairs(pairs);
        String::from(url)
    };
    Some((at(size), at("4096")))
}

thread_local! {
    /// Whether the button came up over something that lies on a banner (`over_banner`).
    static COVERED: Cell<bool> = const { Cell::new(false) };
}

/// The avatar, the status bubble and the buttons lie on a profile's banner, and gpui gives a click to every element
/// under the pointer: with the plugin on, a click on `element` is not one on the banner under it.
pub(in crate::ui) fn over_banner<E: InteractiveElement>(element: E) -> E {
    if !view_icons_on() {
        return element;
    }
    element.on_mouse_up(MouseButton::Left, |_, _, _| COVERED.set(true))
}

/// What a picture is: its address without extension or query, whether it was asked for animated, and whether it
/// is a client asset that stays PNG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Picture {
    pub(super) path: String,
    pub(super) animated: bool,
    pub(super) asset: bool,
    /// The rest of the query the address keeps (`passthrough=true` of a decoration).
    pub(super) keep: &'static str,
}

/// `openImage`: the address the viewer shows and the one Open in Browser and Save use.
pub(super) fn addresses(picture: &Picture, format: &str, size: &str) -> (String, String) {
    let extension = if picture.asset {
        "png"
    } else if picture.animated {
        "webp"
    } else {
        format
    };
    let animated = if picture.animated {
        "&animated=true"
    } else {
        ""
    };
    let at = |size: &str| {
        format!(
            "{}.{extension}?size={size}{animated}{}",
            picture.path, picture.keep
        )
    };
    (at(size), at("4096"))
}

fn hash_picture(path: String, hash: &str) -> Picture {
    Picture {
        path: format!("{path}/{hash}"),
        animated: hash.starts_with("a_"),
        asset: false,
        keep: "",
    }
}

/// A row of the plugin: its act and label.
const AVATAR: (Act, &str) = (Act::PluginViewAvatar, "View Avatar");
const SERVER_AVATAR: (Act, &str) = (Act::PluginViewServerAvatar, "View Server Avatar");
const DECORATION: (Act, &str) = (Act::PluginViewDecoration, "View Avatar Decoration");
const ICON: (Act, &str) = (Act::PluginViewIcon, "View Icon");
const BANNER: (Act, &str) = (Act::PluginViewBanner, "View Banner");

/// `children.splice(-1, 0, <MenuGroup>…)`: the rows as their own group before the menu's last group.
pub(super) fn insert_group(mut items: Vec<Entry>, rows: &[(Act, &str)]) -> Vec<Entry> {
    if rows.is_empty() {
        return items;
    }
    let mut group: Vec<Entry> = rows
        .iter()
        .map(|(act, label)| Entry::Row(Row::new(*act, dc_intl::tr(label)).icon("settings_image")))
        .collect();
    match items
        .iter()
        .rposition(|entry| matches!(entry, Entry::Separator))
    {
        Some(last) => {
            group.push(Entry::Separator);
            items.splice(last + 1..last + 1, group);
        }
        None if items.is_empty() => items = group,
        None => {
            group.push(Entry::Separator);
            items.splice(0..0, group);
        }
    }
    items
}

impl Root {
    /// The menu with the plugin's group, for a user, a server or a group DM; the menu as it is otherwise.
    pub(in crate::ui) fn with_view_icons_rows(
        &self,
        items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        if settings().is_none() {
            return items;
        }
        let rows = self.view_icons_rows(target);
        insert_group(items, &rows)
    }

    fn view_icons_rows(&self, target: Target) -> Vec<(Act, &'static str)> {
        match target {
            Target::User { user, guild } => {
                let Some(known) = self.view_icons_user(user) else {
                    return Vec::new();
                };
                let mut rows = vec![AVATAR];
                if guild
                    .and_then(|guild| self.stores.members.get(guild, user))
                    .is_some_and(|member| member.avatar.is_some())
                {
                    rows.push(SERVER_AVATAR);
                }
                if known.avatar_decoration.is_some() {
                    rows.push(DECORATION);
                }
                rows
            }
            Target::Guild(guild) => {
                let Some(known) = self.stores.guilds.iter().find(|known| known.id == guild) else {
                    return Vec::new();
                };
                let mut rows = Vec::new();
                if known.icon.is_some() {
                    rows.push(ICON);
                }
                if known.banner.is_some() {
                    rows.push(BANNER);
                }
                rows
            }
            // `gdm-context`: a group DM.
            Target::Dm(channel)
                if self
                    .stores
                    .private_channels
                    .iter()
                    .any(|dm| dm.id == channel && dm.kind == 3) =>
            {
                vec![ICON]
            }
            _ => Vec::new(),
        }
    }

    fn view_icons_user(&self, user: Id) -> Option<dc_state::User> {
        self.stores
            .users
            .get(&user)
            .cloned()
            .or_else(|| self.stores.current_user.clone().filter(|me| me.id == user))
    }

    /// The picture a row opens.
    fn view_icons_picture(&self, act: Act, target: Target) -> Option<(Picture, (u32, u32))> {
        match (act, target) {
            (Act::PluginViewAvatar, Target::User { user, .. }) => {
                let known = self.view_icons_user(user)?;
                Some((
                    match &known.avatar {
                        Some(hash) => hash_picture(format!("{CDN}/avatars/{user}"), hash),
                        // `getUserAvatarURL` without an avatar is a client asset.
                        None => Picture {
                            path: format!("{CDN}/embed/avatars/{}", known.default_avatar_index()),
                            animated: false,
                            asset: true,
                            keep: "",
                        },
                    },
                    AVATAR_BOX,
                ))
            }
            (Act::PluginViewServerAvatar, Target::User { user, guild }) => {
                let guild = guild?;
                let hash = self.stores.members.get(guild, user)?.avatar.clone()?;
                Some((
                    hash_picture(format!("{CDN}/guilds/{guild}/users/{user}/avatars"), &hash),
                    AVATAR_BOX,
                ))
            }
            (Act::PluginViewDecoration, Target::User { user, .. }) => {
                let asset = self
                    .view_icons_user(user)?
                    .avatar_decoration?
                    .asset
                    .clone()?;
                // `getAvatarDecorationURL({size: 1024, canAnimate: true})`: `passthrough=true` keeps the animation.
                Some((
                    Picture {
                        path: format!("{CDN}/avatar-decoration-presets/{asset}"),
                        animated: false,
                        asset: false,
                        keep: "&passthrough=true",
                    },
                    AVATAR_BOX,
                ))
            }
            (Act::PluginViewIcon, Target::Guild(guild)) => {
                let known = self.stores.guilds.iter().find(|known| known.id == guild)?;
                Some((
                    hash_picture(format!("{CDN}/icons/{guild}"), known.icon.as_deref()?),
                    AVATAR_BOX,
                ))
            }
            (Act::PluginViewBanner, Target::Guild(guild)) => {
                let known = self.stores.guilds.iter().find(|known| known.id == guild)?;
                // A server banner is 16:9.
                Some((
                    hash_picture(format!("{CDN}/banners/{guild}"), known.banner.as_deref()?),
                    (1024, 576),
                ))
            }
            (Act::PluginViewIcon, Target::Dm(channel)) => {
                let dm = self
                    .stores
                    .private_channels
                    .iter()
                    .find(|dm| dm.id == channel)?;
                // `getChannelIconURL`: the group's icon, or its default group picture (a client asset).
                let url = super::super::unread_dms::group_icon(dm).1;
                let bare = url.split('?').next().unwrap_or(&url);
                let path = bare
                    .rsplit_once('.')
                    .map_or(bare, |(path, _)| path)
                    .to_owned();
                Some((
                    Picture {
                        asset: path.contains("/assets/"),
                        path,
                        animated: false,
                        keep: "",
                    },
                    AVATAR_BOX,
                ))
            }
            _ => None,
        }
    }

    /// A row ran: its picture in the viewer.
    pub(in crate::ui) fn view_icons_open(
        &mut self,
        act: Act,
        target: Target,
        cx: &mut Context<Self>,
    ) {
        let Some((format, size)) = settings() else {
            return;
        };
        let Some((picture, frame)) = self.view_icons_picture(act, target) else {
            return;
        };
        let (shown, original) = addresses(&picture, &format, &size);
        self.open_plain_picture(shown, original, frame, cx);
    }

    /// `openImage` for a picture drawn from `url`.
    fn view_icons_open_url(&mut self, url: &str, frame: (u32, u32), cx: &mut Context<Self>) {
        if let Some((format, size)) = settings()
            && let Some((shown, original)) = addresses_of(url, &format, &size)
        {
            self.open_plain_picture(shown, original, frame, cx);
        }
    }

    /// The address of the banner a profile draws, playing or still.
    fn view_icons_banner_url(&self, user: Id, guild: Option<Id>) -> Option<String> {
        use super::super::profile_art::{banner_source, live_banner_source};
        let body = self.fetched.get(&format!("profile:{user}"))?;
        live_banner_source(user, guild, body, BANNER_WIDTH)
            .or_else(|| banner_source(user, guild, body))
            .map(|(_, url)| url)
    }

    /// The part of a banner's box that takes the click: laid over its picture, under what lies on the banner. Nothing
    /// with the plugin off or for a banner that is only a colour.
    pub(in crate::ui) fn view_icons_banner(
        &self,
        id: &'static str,
        user: Id,
        guild: Option<Id>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !view_icons_on() {
            return None;
        }
        self.view_icons_banner_url(user, guild)?;
        Some(
            div()
                .id(id)
                .absolute()
                .inset_0()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, _| COVERED.set(false))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !COVERED.take() {
                        cx.stop_propagation();
                        this.view_icons_open_banner(user, guild, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    fn view_icons_open_banner(&mut self, user: Id, guild: Option<Id>, cx: &mut Context<Self>) {
        let Some(url) = self.view_icons_banner_url(user, guild) else {
            return;
        };
        let (width, height) = self
            .profile_banner_image_in(user, guild)
            .and_then(|image| super::super::profile_frames::natural_size(&image))
            .filter(|(width, height)| *width > 0. && *height > 0.)
            .unwrap_or(BANNER_CROP);
        let height = (BANNER_WIDTH as f32 * height / width).round().max(1.) as u32;
        self.view_icons_open_url(&url, (BANNER_WIDTH, height), cx);
    }

    /// `getAvatarURL` of an account's avatar, playing when `animate` and it can.
    fn view_icons_avatar_url(user: &User, animate: bool) -> String {
        if let Some((_, url)) = super::edit_users::custom_avatar(user, animate) {
            return url;
        }
        match user.avatar.as_deref() {
            Some(hash) if animate && hash.starts_with("a_") => {
                super::super::cdn::user_avatar(user.id, hash, 1024, true)
            }
            _ => super::super::avatar_source(user).1,
        }
    }

    /// `openAvatar` for someone's account avatar. A DM's header draws it still, its chat's start plays it under the
    /// pointer.
    pub(in crate::ui) fn view_icons_open_avatar(
        &mut self,
        user: Id,
        plays: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(known) = self.view_icons_user(user) else {
            return;
        };
        let animate = plays && !super::super::motion::reduced();
        let url = Self::view_icons_avatar_url(&known, animate);
        self.view_icons_open_url(&url, AVATAR_BOX, cx);
    }

    /// `openAvatar` for the full profile's avatar: the server's own when the member has one.
    pub(in crate::ui) fn view_icons_open_modal_avatar(
        &mut self,
        user: Id,
        guild: Option<Id>,
        cx: &mut Context<Self>,
    ) {
        let member = guild.and_then(|guild| {
            let hash = self.stores.members.get(guild, user)?.avatar.clone()?;
            let animate = !super::super::motion::reduced();
            Some(super::super::cdn::member_avatar(
                guild, user, &hash, 1024, animate,
            ))
        });
        match member {
            Some(url) => self.view_icons_open_url(&url, AVATAR_BOX, cx),
            None => self.view_icons_open_avatar(user, true, cx),
        }
    }

    /// `openAvatar` for a group DM's picture.
    pub(in crate::ui) fn view_icons_open_group(&mut self, channel: Id, cx: &mut Context<Self>) {
        self.view_icons_open(Act::PluginViewIcon, Target::Dm(channel), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn addresses_follow_open_image() {
        let still = hash_picture("https://cdn.discordapp.com/avatars/1".to_owned(), "abc");
        assert_eq!(
            addresses(&still, "png", "1024"),
            (
                "https://cdn.discordapp.com/avatars/1/abc.png?size=1024".to_owned(),
                "https://cdn.discordapp.com/avatars/1/abc.png?size=4096".to_owned()
            )
        );
        let animated = hash_picture("https://cdn.discordapp.com/avatars/1".to_owned(), "a_abc");
        assert_eq!(
            addresses(&animated, "jpg", "512").0,
            "https://cdn.discordapp.com/avatars/1/a_abc.webp?size=512&animated=true"
        );
        let asset = Picture {
            path: "https://cdn.discordapp.com/embed/avatars/3".to_owned(),
            animated: false,
            asset: true,
            keep: "",
        };
        assert_eq!(
            addresses(&asset, "webp", "1024").0,
            "https://cdn.discordapp.com/embed/avatars/3.png?size=1024"
        );
        let decoration = Picture {
            path: "https://cdn.discordapp.com/avatar-decoration-presets/x".to_owned(),
            animated: false,
            asset: false,
            keep: "&passthrough=true",
        };
        assert_eq!(
            addresses(&decoration, "webp", "1024").1,
            "https://cdn.discordapp.com/avatar-decoration-presets/x.webp?size=4096&passthrough=true"
        );
    }

    #[test]
    fn a_drawn_pictures_address_follows_open_image() {
        let of = |url: &str| addresses_of(url, "png", "2048").expect("an address");
        // A server banner and a playing one, as profiles ask for them.
        assert_eq!(
            of("https://cdn.discordapp.com/guilds/9/users/3/banners/abc.webp?size=600"),
            (
                "https://cdn.discordapp.com/guilds/9/users/3/banners/abc.png?size=2048".to_owned(),
                "https://cdn.discordapp.com/guilds/9/users/3/banners/abc.png?size=4096".to_owned()
            )
        );
        assert_eq!(
            of("https://cdn.discordapp.com/banners/3/a_abc.webp?size=1024&animated=true").0,
            "https://cdn.discordapp.com/banners/3/a_abc.webp?size=2048&animated=true"
        );
        // USRBG's file has no extension, only its version.
        assert_eq!(
            of("https://usrbg.is-hardly.online/usrbg/v2/3?0a1b").0,
            "https://usrbg.is-hardly.online/usrbg/v2/3?0a1b=&size=2048"
        );
        // Client assets stay PNG.
        assert_eq!(
            addresses_of("https://cdn.discordapp.com/embed/avatars/2.png", "jpg", "512")
                .unwrap()
                .0,
            "https://cdn.discordapp.com/embed/avatars/2.png?size=512"
        );
        assert_eq!(addresses_of("data:image/png;base64,AA", "png", "512"), None);
    }

    #[test]
    fn settings_default_to_webp_at_1024() {
        let mut state = State::default();
        assert_eq!(read(&state), None);
        state.set_enabled(ID, true);
        assert_eq!(read(&state), Some(("webp".to_owned(), "1024".to_owned())));
        state.set_value(ID, "imgSize", &json!("4096"));
        state.set_value(ID, "format", &json!("png"));
        assert_eq!(read(&state), Some(("png".to_owned(), "4096".to_owned())));
    }

    #[test]
    fn the_group_goes_before_the_last_one() {
        let menu = vec![
            Entry::Row(Row::new(Act::MarkRead, "a")),
            Entry::Separator,
            Entry::Row(Row::new(Act::CopyId, "id")),
        ];
        let out = insert_group(menu, &[AVATAR]);
        let labels: Vec<String> = out
            .iter()
            .map(|entry| match entry {
                Entry::Row(row) => row.label.clone(),
                Entry::Separator => "-".to_owned(),
                Entry::Heading(text) => format!("# {text}"),
            })
            .collect();
        assert_eq!(labels, ["a", "-", "View Avatar", "-", "id"]);
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use gpui::{Bounds, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
    use serde_json::json;
    use std::sync::Arc;

    const USER: Id = 910_020;
    const GROUP: Id = 910_021;

    #[test]
    fn the_pictures_of_a_profile_open_only_with_the_plugin() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                clicks(&mut TestAppContext::single());
                crate::plugins::update(|state| state.set_enabled(ID, false));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn popout(root: &Entity<Root>, cx: &mut VisualTestContext) -> [f32; 4] {
        root.update(cx, |root, cx| {
            root.lightbox = None;
            root.full_profile = None;
            let anchor = Bounds::new(point(px(300.), px(200.)), size(px(40.), px(40.)));
            root.open_profile(USER, anchor, false, cx);
            cx.notify();
        });
        cx.run_until_parked();
        crate::parity::snapshot()
            .into_iter()
            .find(|(id, _)| id == "profile-banner")
            .expect("the banner was drawn")
            .1
    }

    fn click(at: (f32, f32), cx: &mut VisualTestContext) {
        cx.simulate_click(point(px(at.0), px(at.1)), Modifiers::none());
        cx.run_until_parked();
    }

    /// The picture in the viewer: its address and size.
    fn shown(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<(String, u32, u32)> {
        root.read_with(cx, |root, _| root.lightbox_plain())
    }

    fn banner(root: &Entity<Root>, hash: Value, cx: &mut VisualTestContext) {
        root.update(cx, |root, _| {
            root.fetched.get_mut(&format!("profile:{USER}")).unwrap()["user_profile"]["banner"] = hash;
        });
    }

    fn clicks(cx: &mut TestAppContext) {
        super::super::super::motion::force_reduced(Some(true));
        let (requests, _queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, _| {
            let someone = json!({"id": USER.to_string(), "username": "someone", "avatar": "a_face"});
            let group = json!({"id": GROUP.to_string(), "type": 3, "icon": "pic", "recipients": [someone]});
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [],
                    "private_channels": [
                        {"id": "500", "type": 1, "recipients": [someone]},
                        group,
                    ],
                }),
            );
            root.fetched.insert(
                format!("profile:{USER}"),
                json!({"user": someone, "user_profile": {"bio": "", "banner": "abc"}}),
            );
        });

        // Off: a click on the banner does nothing.
        crate::plugins::update(|state| state.set_enabled(ID, false));
        let [x, y, width, _] = popout(&root, cx);
        let on_banner = (x + width - 40., y + 70.);
        let on_avatar = (x + 54., y + 85.);
        click(on_banner, cx);
        assert_eq!(shown(&root, cx), None);

        // On: the picture, at its own proportions once it is there, else at those a banner is cropped to.
        crate::plugins::update(|state| state.set_enabled(ID, true));
        popout(&root, cx);
        click(on_banner, cx);
        let url = "https://cdn.discordapp.com/banners/910020/abc.webp?size=1024".to_owned();
        assert_eq!(shown(&root, cx), Some((url.clone(), 1024, 362)));
        root.update(cx, |root, _| {
            let body = root.fetched.get(&format!("profile:{USER}")).unwrap();
            let (key, _) = super::super::super::profile_art::banner_source(USER, None, body).unwrap();
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(20, 8)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            root.images.insert(
                key,
                Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.into_inner())),
            );
        });
        popout(&root, cx);
        click(on_banner, cx);
        assert_eq!(shown(&root, cx), Some((url, 1024, 410)));

        // The avatar lies over the banner: its click is its own.
        popout(&root, cx);
        click(on_avatar, cx);
        assert_eq!(shown(&root, cx), None);
        root.read_with(cx, |root, _| assert!(root.full_profile.is_some()));

        // A playing banner, and one that is only a colour.
        banner(&root, json!("a_abc"), cx);
        popout(&root, cx);
        click(on_banner, cx);
        assert_eq!(
            shown(&root, cx).unwrap().0,
            "https://cdn.discordapp.com/banners/910020/a_abc.webp?size=1024&animated=true"
        );
        banner(&root, Value::Null, cx);
        popout(&root, cx);
        click(on_banner, cx);
        assert_eq!(shown(&root, cx), None);

        // The avatar of a DM's header is still, a group's icon is its own.
        let avatar = root.update(cx, |root, cx| {
            root.view_icons_open_avatar(USER, false, cx);
            root.lightbox_plain()
        });
        assert_eq!(
            avatar,
            Some((
                "https://cdn.discordapp.com/avatars/910020/a_face.webp?size=1024".to_owned(),
                512,
                512
            ))
        );
        let group = root.update(cx, |root, cx| {
            root.view_icons_open_group(GROUP, cx);
            root.lightbox_plain()
        });
        assert_eq!(
            group.unwrap().0,
            "https://cdn.discordapp.com/channel-icons/910021/pic.webp?size=1024"
        );
    }
}
