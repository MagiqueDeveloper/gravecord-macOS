//! A bot's (an app's) profile surfaces. Module 589022 and `iN` of module 148540 route a profile in the same order:
//! a restricted profile, then a bot that is not a user (`isNonUserBot`: the system account or a `0000` bot, which
//! keep the user popout's non-user-bot branches), then any other bot to these:
//!
//! - The bot popout (module 476897): the profile theme around the 300px card, only the bot overflow menu (module
//!   630891) on the banner, the names with the app tag (465829), the mutuals (791556), the app's buttons (`buttons_
//!   0VkShF`: Add App of module 570314, the Store of module 571077), the clamped bio (442228), the activity cards
//!   (646986), the popular commands (612770), the roles under a "Roles" heading for a member (900179 + 403369) and the
//!   message field when the account may write to it (848674 with 570287). No profile effect, frame, private notice,
//!   wishlist notice or widgets.
//! - The full profile (module 957383) is everyone's two-column modal (`full_profile.rs`) with an app's parts: the
//!   buttons (`ns`: Add App, Store, Message, More), the Links under the bio (`tz`), and the tabs Commands (`s3`),
//!   Activity while the app shows one, Mutual Servers and Data Access (`at`). A bot that is not a user has no tabs and
//!   no note, but a picture in their place (`r5`).

use super::Root;
use super::dm_profile::Palette;
use super::full_profile::Tab;
use super::profile_menu::Which;
use super::tooltip::{Side, Tip};
use crate::parity::Parity;
use dc_state::{Channel, Id, Stores, User};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, Window, deferred, div, img,
    prelude::*, px, rgba,
};
use serde_json::Value;

/// The tabs of an app's full profile (957383 `e2`): Commands when it names popular ones and `commands` may be used in
/// the open channel, Activity when it is `active`, Mutual Servers and Data Access. A bot that is not a user has none.
pub(super) fn bot_tabs(user: &User, body: Option<&Value>, commands: bool, active: bool) -> Vec<Tab> {
    if user.non_user_bot() {
        return Vec::new();
    }
    let popular = profile_app(body).is_some_and(|app| {
        app["popular_application_command_ids"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty())
    });
    let mut tabs = Vec::with_capacity(4);
    if popular && commands {
        tabs.push(Tab::Commands);
    }
    if active {
        tabs.push(Tab::Activity);
    }
    tabs.push(Tab::Servers);
    tabs.push(Tab::DataAccess);
    tabs
}

/// How Add App is drawn: `variant`, `hideIcon` and `fullWidth` of module 570314.
#[derive(Clone, Copy, Debug, Default)]
struct AddAppLook {
    primary: bool,
    hide_icon: bool,
    full_width: bool,
}

/// The app's channel in a server (533391 `m`): the open channel when it is one, else the first of the visible
/// `GUILD_APP` channels that hold the application.
fn app_channel(stores: &Stores, guild: Id, app: Id, open: Option<Id>) -> Option<Id> {
    let guild = stores.guild(guild)?;
    let me = stores.me();
    let shown = |channel: &&Channel| {
        channel.kind.is_guild_app()
            && channel.application_id == Some(app)
            && !channel.is_obfuscated()
            && (guild.role_permissions.is_empty()
                || me.is_none_or(|me| {
                    dc_state::permissions::can_in_channel(
                        guild,
                        channel,
                        me,
                        dc_state::permissions::VIEW_CHANNEL,
                    )
                }))
    };
    guild
        .channels
        .iter()
        .filter(shown)
        .min_by_key(|channel| (Some(channel.id) != open, channel.position))
        .map(|channel| channel.id)
}

/// `A.bot` past `isNonUserBot()`: the bot popout of module 533391 and the app's full profile of module 957383.
pub(super) fn app_bot(user: &User) -> bool {
    user.bot && !user.non_user_bot()
}

/// `oauth2_install_params` of any integration type of the application (`Ie` / `Z` of modules 204776 and 692848).
fn integration_install(app: &Value) -> bool {
    app["integration_types_config"]
        .as_object()
        .is_some_and(|types| {
            types
                .values()
                .any(|kind| !kind["oauth2_install_params"].is_null())
        })
}

/// `Ie` of module 204776: the application can be installed (a custom install URL, install params, or install params
/// in an integration type).
pub(super) fn installable(app: &Value) -> bool {
    !app["custom_install_url"].is_null()
        || !app["install_params"].is_null()
        || integration_install(app)
}

/// `V` of module 342384: the custom install URL, else the authorize page with the client id and, without
/// integration-type install params, the install params' permissions and scopes.
pub(super) fn add_app_url(app: &Value) -> String {
    if let Some(url) = app["custom_install_url"].as_str() {
        return url.to_owned();
    }
    let mut query = format!("client_id={}", app["id"].as_str().unwrap_or_default());
    let params = &app["install_params"];
    if params.is_object() && !integration_install(app) {
        if let Some(permissions) = params["permissions"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| params["permissions"].as_u64().map(|bits| bits.to_string()))
        {
            query.push_str(&format!("&permissions={permissions}"));
        }
        if let Some(scopes) = params["scopes"].as_array() {
            let joined: Vec<&str> = scopes.iter().filter_map(Value::as_str).collect();
            // `URLSearchParams` writes a space as `+`.
            query.push_str(&format!("&scope={}", joined.join("+")));
        }
    }
    format!("https://discord.com/oauth2/authorize?{query}")
}

/// `isDiscordUrl` of module 998218: the host is discord.com, discordapp.com or discordmerch.com or under them.
fn discord_url(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ["discordapp.com", "discord.com", "discordmerch.com"]
        .iter()
        .any(|base| host == *base || host.ends_with(&format!(".{base}")))
}

/// Module 570314's icon: a plus without a custom install URL (or one on Discord), else the external link.
pub(super) fn install_glyph(app: &Value) -> &'static str {
    match app["custom_install_url"].as_str() {
        Some(url) if !discord_url(url) => "link_external_small",
        _ => "bot_plus_small",
    }
}

/// Copy Link of module 630891 (`X`): an application with an embedded activity on the main surface (878014 `W(app,
/// MAIN)`) links to its activity page with the account as referrer, any other to its install URL.
pub(super) fn copy_link_url(app: &Value, me: Option<Id>) -> String {
    let main = app["embedded_surfaces"]
        .as_array()
        .is_some_and(|surfaces| surfaces.iter().any(|surface| surface.as_u64() == Some(0)));
    if main {
        let id = app["id"].as_str().unwrap_or_default();
        return match me {
            Some(me) => format!("https://discord.com/activities/{id}?referrer_id={me}"),
            None => format!("https://discord.com/activities/{id}"),
        };
    }
    add_app_url(app)
}

/// A press of Add App (570314 `F`): the app launcher on the app inside a DM with a bot, else `o` of module 692848.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AddAppPress {
    OpenApp,
    /// The custom install URL opens in the browser.
    Link(String),
    /// The OAuth2 modal with these args (`openOAuth2Modal`).
    Authorize(Value),
    Nothing,
}

pub(super) fn add_app_press(app: &Value, in_bot_dm: bool) -> AddAppPress {
    if in_bot_dm {
        return AddAppPress::OpenApp;
    }
    let id = app["id"].as_str().unwrap_or_default().to_owned();
    if let Some(url) = app["custom_install_url"].as_str() {
        return AddAppPress::Link(url.to_owned());
    }
    if integration_install(app) {
        // `openOAuth2Modal({clientId})`: the modal reads the install params of the integration type; the guild install
        // is taken when the application has one, else the user install.
        let config = &app["integration_types_config"];
        let (kind, params) = ["0", "1"]
            .into_iter()
            .find_map(|kind| {
                let params = &config[kind]["oauth2_install_params"];
                params.is_object().then_some((kind, params))
            })
            .unwrap_or(("0", &Value::Null));
        return AddAppPress::Authorize(serde_json::json!({
            "client_id": id,
            "scopes": params["scopes"],
            "permissions": params["permissions"],
            "integration_type": kind,
        }));
    }
    let params = &app["install_params"];
    if params.is_object() {
        return AddAppPress::Authorize(serde_json::json!({
            "client_id": id,
            "scopes": params["scopes"],
            "permissions": params["permissions"],
        }));
    }
    AddAppPress::Nothing
}

/// The application of a bot's profile answer (`UserProfileStore` `application`).
fn profile_app(body: Option<&Value>) -> Option<&Value> {
    body.map(|body| &body["application"])
        .filter(|app| app.is_object() && app["id"].is_string())
}

/// The pictures beside a bot that is not a user (`r7` for the system account, `r8` for the others; 957383 `r5` draws
/// one of its two), with their heights at 288px wide.
const SYSTEM_ART: [(&str, f32); 2] = [
    (
        "https://cdn.discordapp.com/assets/content/7bf2418851510895d3d8fa567e4973945fe1d266164347fbef9fc8d0098cd252.svg",
        162.,
    ),
    (
        "https://cdn.discordapp.com/assets/content/5b083923d43714765afd5f4303bee3c0289b35cab964751bb0c3dac38fa940f8.svg",
        192.,
    ),
];
const WEBHOOK_ART: [(&str, f32); 2] = [
    (
        "https://cdn.discordapp.com/assets/content/3398aacb3a4ca0c289936c55d1365947043212923ee4bd09aad18311f14ea93c.svg",
        162.,
    ),
    (
        "https://cdn.discordapp.com/assets/content/302e864f51ac83a1bb26d77d44b2de9c48a0f3705f7766d121a2a64380e79519.svg",
        162.,
    ),
];
/// The Help Center article of the Data Access tab (`b6nqk0`'s `helpCenterUrl`).
const DATA_ACCESS_HELP: &str = "https://support.discord.com/hc/articles/7933951485975";

impl Root {
    /// Whether the selected channel is a DM with exactly one bot (module 177640).
    fn in_bot_dm(&self) -> bool {
        self.current_dm()
            .filter(|dm| dm.kind == 1 && dm.recipients.len() == 1)
            .and_then(|dm| self.stores.users.get(&dm.recipients[0]))
            .is_some_and(|known| known.bot)
    }

    /// Module 570287: the message field shows when the account is neither the user nor lurking the server, and is
    /// their friend or shares a server whose direct messages it allows, or has a game friend in them with game DMs.
    pub(super) fn bot_can_message(&self, user: Id) -> bool {
        let me = self.stores.current_user.as_ref().map(|known| known.id);
        if me == Some(user)
            || self
                .guild
                .is_some_and(|guild| self.stores.lurking_guilds.contains(&guild))
        {
            return false;
        }
        if self.stores.relationships.get(&user) == Some(&super::friends::RELATIONSHIP_FRIEND) {
            return true;
        }
        let restricted = self
            .stores
            .proto_ids(&dc_proto::settings::DM_RESTRICTED_GUILDS);
        self.stores.guilds.iter().any(|guild| {
            !restricted.contains(&guild.id) && self.stores.members.get(guild.id, user).is_some()
        })
    }

    /// A `sm` button of module 821609 on the profile's tokens (as `profile_small_button`), with a 16px icon before
    /// the text, 4px apart.
    fn bot_button(
        &self,
        id: impl Into<SharedString>,
        label: SharedString,
        glyph: Option<&'static str>,
        primary: bool,
        full_width: bool,
        palette: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        let family = if primary { "primary" } else { "secondary" };
        let token = |part: &str| palette.token(&format!("--control-{family}-{part}"));
        let text = if primary {
            palette.token("--white")
        } else {
            token("text-default")
        };
        div()
            .id(id.into())
            .flex_none()
            .when(full_width, |this| this.flex_1().w_full())
            .h(px(32.))
            .min_w(px(60.))
            .px(px(11.))
            .rounded(px(8.))
            .border_1()
            .border_color(token("border-default"))
            .bg(token("background-default"))
            .hover(|style| style.bg(token("background-hover")))
            .active(|style| style.bg(token("background-active")))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .cursor_pointer()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(FontWeight(500.))
            .text_color(text)
            .when_some(glyph, |this, glyph| {
                this.child(
                    gpui::svg()
                        .path(format!("icons/{glyph}.svg"))
                        .size(px(16.))
                        .flex_none()
                        .text_color(text),
                )
            })
            .child(label)
    }

    /// Add App / Open App (module 570314) when the application can be installed; on the desktop client (`h.p5`) its
    /// right-click menu `user-bot-profile-add-app` holds Copy Add App URL.
    fn add_app_button(
        &self,
        user: Id,
        probe: &'static str,
        look: AddAppLook,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = profile_app(self.fetched.get(&format!("profile:{user}")))?;
        if !installable(app) {
            return None;
        }
        let open = self.in_bot_dm();
        let label = if open {
            dc_intl::t("Cia+A8")
        } else {
            dc_intl::t("NgXl3C")
        };
        let glyph = (!open && !look.hide_icon).then(|| install_glyph(app));
        let press = add_app_press(app, open);
        let app_id = app["id"].as_str().unwrap_or_default().to_owned();
        Some(
            div()
                .relative()
                .when(look.full_width, |this| this.flex_1().w_full())
                .flex()
                .child(self.anchor_probe(probe))
                .child(
                    self.bot_button(
                        SharedString::from(format!("{probe}-button")),
                        label.into(),
                        glyph,
                        look.primary,
                        look.full_width,
                        palette,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.press_add_app(&press, &app_id, window, cx);
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_profile_menu_at(user, Which::AddApp, probe, true, cx);
                        }),
                    ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn press_add_app(
        &mut self,
        press: &AddAppPress,
        app: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match press {
            // `hg(app)` (OPEN_APP_LAUNCHER) and the popout closes.
            AddAppPress::OpenApp => {
                self.profile = None;
                self.full_profile = None;
                if self.slash.launcher.is_none() {
                    self.open_launcher(window, cx);
                }
                self.open_launcher_app(app.to_owned(), cx);
            }
            AddAppPress::Link(url) => self.follow_link(url, url, cx),
            AddAppPress::Authorize(args) => {
                let nonce = format!("profile-add-{app}");
                self.oauth_begin(nonce, args, cx);
            }
            AddAppPress::Nothing => {}
        }
        cx.notify();
    }

    /// Store of module 571077 (`PRESS_APP_STOREFRONT`, the primary button with the shop icon) for an application
    /// with `storefront_available`: the application storefront modal (module 719847).
    fn store_button(
        &self,
        user: Id,
        id: &'static str,
        full_width: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = profile_app(self.fetched.get(&format!("profile:{user}")))?;
        if !super::app_storefront::storefront_available(app) {
            return None;
        }
        let app_id = app["id"].as_str().unwrap_or_default().to_owned();
        let guild = self.guild;
        Some(
            self.bot_button(
                id,
                dc_intl::t("V7j5aZ").into(),
                Some("home_shop"),
                true,
                full_width,
                palette,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_app_storefront(app_id.clone(), guild, cx);
            }))
            .into_any_element(),
        )
    }

    /// `buttons` of the bot popout (533391): the app's channel in the server has Open App (which goes there) and Add App
    /// side by side; without one Add App is alone. The Store (module 571077) is under them. All are full width.
    pub(super) fn bot_popout_buttons(
        &self,
        user: Id,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = profile_app(self.fetched.get(&format!("profile:{user}")))
            .and_then(|app| app["id"].as_str()?.parse::<Id>().ok());
        let place = self.guild.zip(app).and_then(|(guild, app)| {
            Some((guild, app_channel(&self.stores, guild, app, self.channel)?))
        });
        let add = self.add_app_button(
            user,
            "bot-popout-add-app",
            AddAppLook {
                hide_icon: place.is_some(),
                full_width: true,
                ..AddAppLook::default()
            },
            palette,
            cx,
        );
        let store = self.store_button(user, "bot-popout-store", true, palette, cx);
        if place.is_none() && add.is_none() && store.is_none() {
            return None;
        }
        let open = place.map(|(guild, channel)| {
            self.bot_button(
                "bot-popout-open-app",
                dc_intl::t("Cia+A8").into(),
                None,
                true,
                true,
                palette,
            )
            .debug_selector(|| "bot-popout-open-app".into())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.profile = None;
                this.select(guild, Some(channel));
                cx.notify();
            }))
        });
        Some(
            div()
                .parity("bot-popout-buttons")
                .flex()
                .flex_col()
                .gap(px(8.))
                .when(open.is_some() || add.is_some(), |this| {
                    this.child(
                        div()
                            .w_full()
                            .flex()
                            .gap(px(8.))
                            .children(open)
                            .children(add),
                    )
                })
                .children(store.map(|store| div().w_full().flex().child(store)))
                .into_any_element(),
        )
    }

    /// The buttons under the names of a bot's full profile (957383 `ns`): Add App, the Store, Message (named while it
    /// is the only one of them) and More. A bot that is not a user has only More (603131), which is there when its
    /// menu has a row.
    pub(super) fn bot_modal_buttons(
        &self,
        user: &User,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let id = user.id;
        let non_user = user.non_user_bot();
        let row = div()
            .parity("full-profile-buttons")
            .flex()
            .flex_wrap()
            .gap(px(8.));
        let more = |this: &Self, cx: &mut Context<Self>| {
            let which = if non_user { Which::Overflow } else { Which::Bot };
            let button = this
                .bot_icon_button("full-profile-more", "more_horizontal", palette)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_profile_menu_at(id, which, "full-profile-more", true, cx);
                }));
            let target = div()
                .relative()
                .child(this.anchor_probe("full-profile-more"))
                .child(button);
            this.with_tip(
                "full-profile-more-tip",
                Tip::text(dc_intl::t!("UKOtz+"), Side::Top),
                target,
                cx,
            )
        };
        if non_user {
            let shown = self.developer_mode() || self.view_profile_offered(id);
            return shown.then(|| row.child(more(self, cx)));
        }
        let store = self.store_button(id, "bot-modal-store", false, palette, cx);
        let add = self.add_app_button(
            id,
            "bot-modal-add-app",
            AddAppLook {
                primary: store.is_none(),
                ..AddAppLook::default()
            },
            palette,
            cx,
        );
        let known = profile_app(self.fetched.get(&format!("profile:{id}"))).is_some();
        let message: AnyElement = if known && store.is_none() && add.is_none() {
            self.bot_button(
                "bot-modal-message",
                dc_intl::t("zROXEV").into(),
                Some("chat_bubble"),
                false,
                false,
                palette,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.full_profile = None;
                this.open_dm_with(id, cx);
            }))
            .into_any_element()
        } else {
            let target = self
                .bot_icon_button("bot-modal-message-icon", "chat_bubble", palette)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.full_profile = None;
                    this.open_dm_with(id, cx);
                }));
            self.with_tip(
                "bot-modal-message-tip",
                Tip::text(dc_intl::t!("zROXEV"), Side::Top),
                target,
                cx,
            )
            .into_any_element()
        };
        Some(
            row.children(add)
                .children(store)
                .child(message)
                .child(more(self, cx)),
        )
    }

    /// A 32px square secondary button holding one icon.
    fn bot_icon_button(
        &self,
        id: &'static str,
        glyph: &'static str,
        palette: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        let token = |part: &str| palette.token(&format!("--control-secondary-{part}"));
        div()
            .id(id)
            .size(px(32.))
            .flex_none()
            .rounded(px(super::theme_radii().sm_or(8.)))
            .border_1()
            .border_color(token("border-default"))
            .bg(token("background-default"))
            .hover(|style| style.bg(token("background-hover")))
            .active(|style| style.bg(token("background-active")))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(
                gpui::svg()
                    .path(format!("icons/{glyph}.svg"))
                    .size(px(16.))
                    .text_color(token("text-default")),
            )
    }

    /// The bot popout's roles: module 403369 under the "Roles" heading of 900179, for a member of the server.
    pub(super) fn bot_roles_section(
        &self,
        user: Id,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let guild = self.guild?;
        self.stores.members.get(guild, user)?;
        let roles = self.profile_role_chips(user, palette.text, cx)?;
        Some(
            section(dc_intl::t("LPJmL/"), palette)
                .child(roles)
                .into_any_element(),
        )
    }

    /// The bot overflow button (module 630891: `PRESS_OPTIONS`, More), opening `user-bot-profile-overflow-menu`.
    pub(super) fn bot_more_button(
        &self,
        user: Id,
        probe: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.profile_palette(user, self.guild, false);
        let light = palette
            .theme
            .as_ref()
            .is_some_and(super::profile_theme::ProfileTheme::light);
        let target = div()
            .id(probe)
            .relative()
            .cursor_pointer()
            .child(self.anchor_probe(probe))
            .child(super::dm_profile::round_button_themed(
                "more_horizontal",
                palette.themed,
                light,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_profile_menu_at(user, Which::Bot, probe, false, cx)
            }));
        self.with_tip(
            format!("{probe}-tip"),
            Tip::text(dc_intl::t!("UKOtz+"), Side::Top),
            target,
            cx,
        )
        .into_any_element()
    }

    /// Module 630891's groups: [View Full Profile (the popout's), Share Profile], [Ignore, Block, Report App], [Copy
    /// Link, Copy App ID (developer mode)].
    pub(super) fn bot_menu_groups(
        &self,
        user: Id,
        from_popout: bool,
        cx: &mut Context<Self>,
    ) -> Vec<Vec<AnyElement>> {
        let blocked = self.is_blocked(user);
        let ignored = self.stores.is_ignored(user);
        let app = profile_app(self.fetched.get(&format!("profile:{user}"))).cloned();
        let mut first = Vec::new();
        if from_popout {
            first.push(
                self.profile_row(
                    "bot-view-profile",
                    dc_intl::t("+Xp3hq").into(),
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.profile_menu = None;
                    this.open_full_profile(user, window, cx);
                }))
                .into_any_element(),
            );
        }
        first.extend(self.view_profile_item(user, cx));
        first.push(
            self.profile_row(
                "bot-share-profile",
                dc_intl::t("sFN1/M").into(),
                false,
                false,
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.profile_menu = None;
                if let Some(known) = this.stores.users.get(&user).cloned() {
                    this.open_share_profile(known, window, cx);
                }
                cx.notify();
            }))
            .into_any_element(),
        );
        let mut second = Vec::new();
        if !blocked {
            second.push(
                self.profile_row(
                    "bot-ignore",
                    super::remediation::ignore_label(ignored),
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.profile_menu = None;
                    if ignored {
                        this.unignore_user(user, cx);
                    } else {
                        this.remediation = Some((user, super::remediation::Remedy::Ignore));
                    }
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        second.push(
            self.profile_row(
                "bot-block",
                if blocked { "Unblock" } else { "Block" }.into(),
                !blocked,
                false,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.profile_menu = None;
                if blocked {
                    this.unblock_user(user, cx);
                } else {
                    this.remediation = Some((user, super::remediation::Remedy::Block));
                }
                cx.notify();
            }))
            .into_any_element(),
        );
        let mut third = Vec::new();
        if let Some(app) = app {
            let app_id: Id = app["id"]
                .as_str()
                .and_then(|id| id.parse().ok())
                .unwrap_or(0);
            second.push(
                self.profile_row(
                    "bot-report-app",
                    dc_intl::t("NgA5vp").into(),
                    true,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.profile_menu = None;
                    this.chat_extra.alert =
                        Some(super::chat_notices::report_app_alert(user, app_id));
                    cx.notify();
                }))
                .into_any_element(),
            );
            let link = copy_link_url(&app, self.stores.current_user.as_ref().map(|me| me.id));
            third.push(
                self.profile_row(
                    "bot-copy-link",
                    dc_intl::t("WqhZss").into(),
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.profile_menu = None;
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.clone()));
                    cx.notify();
                }))
                .into_any_element(),
            );
            if self.developer_mode() {
                third.push(
                    self.profile_row(
                        "bot-copy-app-id",
                        dc_intl::t("+NP/b2").into(),
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.profile_menu = None;
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(app_id.to_string()));
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        }
        vec![first, second, third]
    }

    /// `user-bot-profile-add-app`: Copy Add App URL (`XWDihq`, module 342384 `V`).
    pub(super) fn add_app_menu_rows(&self, user: Id, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(app) = profile_app(self.fetched.get(&format!("profile:{user}"))) else {
            return Vec::new();
        };
        let url = add_app_url(app);
        vec![
            self.profile_row(
                "bot-copy-add-app-url",
                dc_intl::t("XWDihq").into(),
                false,
                false,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.profile_menu = None;
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                cx.notify();
            }))
            .into_any_element(),
        ]
    }

    /// The Links of an app's full profile (`tH` of module 957383): its Terms of Service and Privacy Policy, 20px icons
    /// beside `body-sm/medium`, 8px apart. `None` without either.
    pub(super) fn bot_links(
        &self,
        user: Id,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = profile_app(self.fetched.get(&format!("profile:{user}")))?;
        let links: Vec<(&'static str, &'static str, String)> = [
            ("bot_file", "s7STcY", &app["terms_of_service_url"]),
            ("access_lock", "kH3JR5", &app["privacy_policy_url"]),
        ]
        .into_iter()
        .filter_map(|(glyph, key, url)| Some((glyph, key, url.as_str()?.to_owned())))
        .collect();
        if links.is_empty() {
            return None;
        }
        let tint = palette.token("--text-link");
        let text = palette.token("--text-default");
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(links.into_iter().map(|(glyph, key, url)| {
                    let label = dc_intl::t(key);
                    div()
                        .id(SharedString::from(format!("bot-modal-link-{key}")))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .child(
                            gpui::svg()
                                .path(format!("icons/{glyph}.svg"))
                                .size(px(20.))
                                .flex_none()
                                .text_color(tint),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(text)
                                .child(label),
                        )
                        // `trusted: false`: the link goes through the leaving-Discord check.
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.follow_link(&url, label, cx);
                        }))
                }))
                .into_any_element(),
        )
    }

    /// The picture in place of the tabs of a bot that is not a user (957383 `r5`), centred in the right column. The
    /// official client draws one of two at random; here the id picks it, so a reopening keeps it.
    pub(super) fn non_user_bot_art(&self, user: &User, cx: &mut Context<Self>) -> AnyElement {
        let set = if user.system { &SYSTEM_ART } else { &WEBHOOK_ART };
        let (art, height) = set[(user.id % 2) as usize];
        let picture = self.images.get(art).cloned();
        if picture.is_none() {
            self.want_image(art.to_owned(), art.to_owned(), cx);
        }
        div()
            .parity("full-profile-non-user-bot")
            .debug_selector(|| "full-profile-non-user-bot".into())
            .flex_1()
            .min_w(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(288.))
                    .h(px(height))
                    .children(picture.map(|picture| img(picture).size_full())),
            )
            .into_any_element()
    }
}

#[cfg(feature = "capture")]
impl Root {
    /// Capture only: `profile-popout <user> [x y width height]` opens the popout as a press on a name at those bounds
    /// (400,80 40x20 by default) would.
    pub fn script_profile_popout(
        &mut self,
        user: Id,
        anchor: Option<(f32, f32, f32, f32)>,
        cx: &mut Context<Self>,
    ) -> String {
        if !self.stores.users.contains_key(&user) {
            return format!("profile popout: {user} unknown");
        }
        let (x, y, width, height) = anchor.unwrap_or((400., 80., 40., 20.));
        let anchor =
            gpui::Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(width), px(height)));
        self.open_profile(user, anchor, false, cx);
        format!("profile popout: {user} open")
    }
}

/// A section of module 900179: the `body-xs/semibold` heading in `text-default` over its content, 8px apart.
fn section(heading: &str, palette: &Palette) -> gpui::Div {
    div().flex().flex_col().gap(px(8.)).child(
        div()
            .h(px(16.))
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight(600.))
            .text_color(palette.token("--text-default"))
            .child(heading.to_owned()),
    )
}

/// Data Access (`at` of module 957383, `scroller_SZQ7pF`, 24px apart): a row per intent the application asks for
/// (152249 `Z`, the limited flags too), then the baseline line with its Help Center link.
pub(super) fn bot_data_access_tab(
    body: Option<&Value>,
    palette: &Palette,
    cx: &mut Context<Root>,
) -> AnyElement {
    let intents = profile_app(body)
        .map(super::discover::app_data::intents)
        .unwrap_or_default();
    let strong = palette.token("--text-strong");
    let default = palette.token("--text-default");
    let row = |glyph: &'static str, title: &'static str, description: &'static str| {
        // `row_SZQ7pF` (20px apart) with `rowIcon_SZQ7pF` (40px circle, `--background-mod-muted`, the 20px icon in
        // `--icon-default`) and `rowText_SZQ7pF` (4px apart).
        div()
            .flex()
            .items_center()
            .gap(px(20.))
            .child(
                div()
                    .size(px(40.))
                    .flex_none()
                    .rounded_full()
                    .bg(palette.token("--background-mod-muted"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .path(format!("icons/{glyph}.svg"))
                            .size(px(20.))
                            .text_color(palette.token("--icon-default")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(600.))
                            .text_color(strong)
                            .child(dc_intl::t(title)),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(default)
                            .child(dc_intl::t(description)),
                    ),
            )
    };
    let link = palette.token("--text-link");
    div()
        .parity("bot-modal-data-access")
        .pt(px(20.))
        .flex()
        .flex_col()
        .gap(px(24.))
        .when(intents.message_content, |this| {
            this.child(row("discover_intent_chat", "7Tmhfu", "eu5x7z"))
        })
        .when(intents.presences, |this| {
            this.child(row("bot_game_controller", "awYSsM", "TpsXoC"))
        })
        .when(intents.members, |this| {
            this.child(row("discover_intent_members", "WuKeSJ", "wOBmtV"))
        })
        .child(
            // `b6nqk0` in `body-xs/normal`: "All apps can access a set of baseline data. Please visit the Help
            // Center to learn more."
            div()
                .flex()
                .flex_wrap()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(default)
                .child("All apps can access a set of baseline data. Please visit the\u{a0}")
                .child(
                    div()
                        .id("bot-modal-help-center")
                        .cursor_pointer()
                        .text_color(link)
                        .hover(|style| style.underline())
                        .child("Help Center")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.follow_link(DATA_ACCESS_HELP, "Help Center", cx);
                        })),
                )
                .child("\u{a0}to learn more."),
        )
        .into_any_element()
}

impl Root {
    /// `ip` of module 148540 (`RestrictedUserProfileModalV2`): confirmation dialog before viewing a blocked or
    /// ignored user's profile (`b33pLD` "Show Profile?", `T7QiLn`/`MnEowy`, `kcuWva`, `QxrDY1`/`W6fjkS`,
    /// `783123` `UJKH/l` "Yes, show profile", `254828` `QbcRCJ` "Don't show this again").
    pub(super) fn restricted_profile_modal(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.full_profile.as_ref()?;
        let user_id = open.user;
        let guild = open.guild;
        let blocked = self.is_blocked(user_id);
        let name = self
            .stores
            .users
            .get(&user_id)
            .map(|u| u.display_name().to_owned())
            .unwrap_or_else(|| user_id.to_string());
        let subtitle = dc_intl::format(
            if blocked { "T7QiLn" } else { "MnEowy" },
            &[(
                "username",
                dc_intl::Arg::Str(std::borrow::Cow::Borrowed(&name)),
            )],
        );
        let aria = dc_intl::format(
            "KRe1Fk",
            &[("name", dc_intl::Arg::Str(std::borrow::Cow::Borrowed(&name)))],
        );
        let bullet1 = dc_intl::t("kcuWva");
        let bullet2 = dc_intl::t(if blocked { "QxrDY1" } else { "W6fjkS" });
        let avatar_img = self.stores.users.get(&user_id).and_then(|u| {
            let (key, _) = self.guild_avatar_source_in(u, guild);
            self.images.get(&key).cloned()
        });
        let no_avatar = avatar_img.is_none();

        let bullet_row = |text_str: &'static str| {
            div()
                .w_full()
                .px(px(12.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(super::color("--background-surface-high"))
                .border_1()
                .border_color(super::color("--border-subtle"))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(super::icon("circle_check", 18., "--text-default"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .text_color(super::color("--text-default"))
                        .child(text_str),
                )
        };

        let card = div()
            .id("restricted-profile-modal")
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .relative()
            .w(px(440.))
            .rounded(px(12.))
            .border_1()
            .border_color(super::color("--border-subtle"))
            .bg(super::color("--background-base-low"))
            .p(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.))
            .when(false, |el| el.child(aria))
            // Close button
            .child(
                div()
                    .id("restricted-profile-close")
                    .absolute()
                    .top(px(14.))
                    .right(px(14.))
                    .size(px(28.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(super::color("--background-mod-subtle")))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.full_profile = None;
                        cx.notify();
                    }))
                    .child(super::icon("close", 16., "--interactive-text-default")),
            )
            // Avatar
            .child(
                div()
                    .mt(px(8.))
                    .size(px(80.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(super::color("--background-surface-high"))
                    .border_2()
                    .border_color(super::color("--border-subtle"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(avatar_img.map(|im| {
                        img(im)
                            .size_full()
                            .rounded_full()
                            .object_fit(gpui::ObjectFit::Cover)
                    }))
                    .when(no_avatar, |el| {
                        el.child(super::icon(
                            "safety_warning",
                            32.,
                            "--text-feedback-warning",
                        ))
                    }),
            )
            // Heading + subtitle
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight(600.))
                            .text_color(super::color("--text-strong"))
                            .child(dc_intl::t("b33pLD")),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(super::color("--text-default"))
                            .child(subtitle),
                    ),
            )
            // Two reassurance bullets
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(bullet_row(bullet1))
                    .child(bullet_row(bullet2)),
            )
            // Action buttons (`783123` + `254828`)
            .child(
                div()
                    .w_full()
                    .mt(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("restricted-profile-show")
                            .w_full()
                            .h(px(38.))
                            .rounded(px(8.))
                            .bg(super::color("--control-secondary-background-default"))
                            .hover(|s| s.bg(super::color("--control-secondary-background-hover")))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(open) = this.full_profile.as_mut() {
                                    open.restricted_revealed = true;
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(super::color("--control-secondary-text-default"))
                                    .child(dc_intl::t("UJKH/l")),
                            ),
                    )
                    .when(!blocked, |col| {
                        col.child(
                            div()
                                .id("restricted-profile-dont-show-again")
                                .w_full()
                                .h(px(34.))
                                .rounded(px(8.))
                                .hover(|s| s.bg(super::color("--background-mod-subtle")))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.restricted_profile_bypass.insert(user_id);
                                    if let Some(open) = this.full_profile.as_mut() {
                                        open.restricted_revealed = true;
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(super::color("--text-link"))
                                        .child(dc_intl::t("QbcRCJ")),
                                ),
                        )
                    }),
            );

        Some(
            deferred(
                div()
                    .id("restricted-profile-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.full_profile = None;
                            cx.notify();
                        }),
                    )
                    .child(card),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_restricted_profile(
        &mut self,
        mode: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let uid: Id = 903_573_240_566_399_026;
        self.restricted_profile_bypass.remove(&uid);
        match mode.trim() {
            "ignored" => {
                self.stores.relationships.remove(&uid);
                self.stores.ignored.insert(uid);
            }
            _ => {
                self.stores.ignored.remove(&uid);
                self.stores
                    .relationships
                    .insert(uid, super::blocked::RELATIONSHIP_BLOCKED);
            }
        }
        self.open_full_profile(uid, window, cx);
        format!("restricted-profile: mode={}", mode.trim())
    }
}

/// Parsed Conjure metadata from `profile["application"]` (`827656.js` / `316980.js` inside `476897`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConjureInfo {
    pub project_id: String,
    pub creator_id: Option<Id>,
    pub can_edit: bool,
    pub can_remix: bool,
}

pub(crate) fn parse_conjure_info(
    app: &serde_json::Value,
    me: Option<Id>,
    guild: Option<Id>,
) -> Option<ConjureInfo> {
    let project_id = app["conjure_project_id"]
        .as_str()
        .filter(|s| !s.is_empty())?
        .to_owned();
    let creator_id = app["conjure_creator_id"]
        .as_str()
        .or_else(|| app["owner"]["id"].as_str())
        .or_else(|| app["team"]["owner_user_id"].as_str())
        .and_then(|s| s.parse::<Id>().ok());
    let can_edit = app["conjure_can_edit"]
        .as_bool()
        .unwrap_or_else(|| creator_id.is_some() && creator_id == me);
    let can_remix = app["conjure_can_remix"].as_bool().unwrap_or(false) && guild.is_some();
    Some(ConjureInfo {
        project_id,
        creator_id,
        can_edit,
        can_remix,
    })
}

impl Root {
    /// Module `476897` -> `827656` / `316980` (`ConjureBotProfileFooter`, `_djJpbL`):
    /// rendered at the bottom of a bot popout when the application carries `conjure_project_id`.
    pub(super) fn bot_conjure_footer(
        &self,
        user: Id,
        guild: Option<Id>,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = profile_app(self.fetched.get(&format!("profile:{user}")))?;
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let info = parse_conjure_info(app, me, guild)?;
        let creator_user = info.creator_id.and_then(|cid| self.stores.users.get(&cid));
        let creator_name = creator_user
            .map(|u| u.display_name().to_owned())
            .or_else(|| {
                app["owner"]["global_name"]
                    .as_str()
                    .or_else(|| app["owner"]["username"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "Discord".to_owned());
        let creator_pic =
            creator_user.and_then(|u| self.images.get(&super::avatar_source(u).0).cloned());
        let strong: gpui::Hsla = palette.token("--text-strong").into();
        let muted: gpui::Hsla = palette.token("--text-muted").into();
        let runs = dc_intl::format_runs("6/x9LD", &[("name", creator_name.as_str().into())]);
        let mut text = String::new();
        let mut hl = Vec::new();
        for (chunk, hook) in runs {
            let start = text.len();
            text.push_str(&chunk);
            if hook.as_deref() == Some("$b") && start < text.len() {
                hl.push((
                    start..text.len(),
                    gpui::HighlightStyle {
                        font_weight: Some(FontWeight(600.)),
                        color: Some(strong),
                        ..gpui::HighlightStyle::default()
                    },
                ));
            }
        }
        let creator_id = info.creator_id;
        let sec_bg = palette.token("--control-secondary-background-default");
        let sec_hover = palette.token("--control-secondary-background-hover");
        let sec_border = palette.token("--control-secondary-border-default");
        let sec_fg = palette.token("--control-secondary-text-default");
        let action_btn = |id: &'static str, label: &'static str, glyph: Option<&'static str>| {
            div()
                .id(id)
                .h(px(28.))
                .px(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(sec_border)
                .bg(sec_bg)
                .hover(move |s| s.bg(sec_hover))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight(500.))
                .text_color(sec_fg)
                .when_some(glyph, |el, g| {
                    el.child(
                        gpui::svg()
                            .path(format!("icons/{g}.svg"))
                            .size(px(16.))
                            .text_color(sec_fg),
                    )
                })
                .child(label)
        };
        let creator_row = div()
            .id("bot-conjure-creator")
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(6.))
            .when_some(creator_id, |el, cid| {
                el.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.profile = None;
                        this.open_full_profile(cid, window, cx);
                    }))
            })
            .child(
                div()
                    .flex_none()
                    .size(px(20.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(palette.token("--background-mod-subtle"))
                    .when_some(creator_pic, |el, pic| {
                        el.child(gpui::img(pic).size(px(20.)).rounded_full())
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(muted)
                    .child(gpui::StyledText::new(text).with_highlights(hl)),
            );
        Some(
            div()
                .id("bot-conjure-footer")
                .relative()
                .flex_none()
                .overflow_hidden()
                .mb(px(-4.))
                .pt(px(8.))
                .pb(px(8.))
                .pl(px(16.))
                .pr(px(8.))
                .border_t_1()
                .border_color(palette.token("--border-subtle"))
                .child(
                    // `.footerGlow_djJpbL`
                    div().absolute().inset_0().bg(gpui::linear_gradient(
                        90.,
                        gpui::linear_color_stop(gpui::rgba(0x5865f226), 0.),
                        gpui::linear_color_stop(gpui::rgba(0xeb459e1a), 1.),
                    )),
                )
                .child(
                    div()
                        .relative()
                        .min_h(px(32.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(creator_row)
                        .when(info.can_edit || info.can_remix, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .when(info.can_edit, |btns| {
                                        btns.child(action_btn(
                                            "bot-conjure-edit",
                                            dc_intl::t("bt75uw"),
                                            Some("magic_wand"),
                                        ))
                                    })
                                    .when(info.can_remix, |btns| {
                                        btns.child(action_btn(
                                            "bot-conjure-remix",
                                            dc_intl::t("276ll6"),
                                            None,
                                        ))
                                    }),
                            )
                        }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_bot_that_is_a_user_gets_the_bot_surfaces() {
        let bot = User {
            bot: true,
            discriminator: "4821".into(),
            ..User::default()
        };
        assert!(app_bot(&bot));
        let webhook = User {
            bot: true,
            discriminator: "0000".into(),
            ..User::default()
        };
        assert!(!app_bot(&webhook));
        let system = User {
            bot: true,
            system: true,
            discriminator: "4821".into(),
            ..User::default()
        };
        assert!(!app_bot(&system));
        assert!(!app_bot(&User::default()));
    }

    #[test]
    fn an_apps_tabs_follow_what_it_has() {
        let bot = User {
            bot: true,
            discriminator: "4821".into(),
            ..User::default()
        };
        let popular =
            json!({"application": {"id": "9", "popular_application_command_ids": ["1"]}});
        let plain = json!({"application": {"id": "9", "popular_application_command_ids": []}});
        assert_eq!(
            bot_tabs(&bot, Some(&popular), true, true),
            [Tab::Commands, Tab::Activity, Tab::Servers, Tab::DataAccess]
        );
        // The open channel takes no messages.
        assert_eq!(
            bot_tabs(&bot, Some(&popular), false, false),
            [Tab::Servers, Tab::DataAccess]
        );
        assert_eq!(
            bot_tabs(&bot, Some(&plain), true, false),
            [Tab::Servers, Tab::DataAccess]
        );
        assert_eq!(bot_tabs(&bot, None, true, false), [Tab::Servers, Tab::DataAccess]);
        let webhook = User {
            bot: true,
            discriminator: "0000".into(),
            ..User::default()
        };
        assert!(bot_tabs(&webhook, Some(&popular), true, true).is_empty());
    }

    #[test]
    fn open_app_goes_to_the_open_channel_or_the_first_visible_one_of_the_app() {
        let mut stores = Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "1", "username": "me"},
                "private_channels": [],
                "guilds": [{
                    "id": "50",
                    "properties": {"id": "50", "name": "g", "owner_id": "99"},
                    "roles": [{"id": "50", "name": "@everyone", "permissions": "1024", "position": 0}],
                    "members": [{"user": {"id": "1", "username": "me"}, "roles": []}],
                    "channels": [
                        {"id": "60", "type": 0, "name": "general", "position": 0},
                        {"id": "61", "type": 21, "name": "hidden", "position": 1, "application_id": "9",
                         "permission_overwrites": [{"id": "50", "type": 0, "allow": "0", "deny": "1024"}]},
                        {"id": "62", "type": 21, "name": "second", "position": 3, "application_id": "9"},
                        {"id": "63", "type": 21, "name": "first", "position": 2, "application_id": "9"},
                        {"id": "64", "type": 21, "name": "another app", "position": 0, "application_id": "8"},
                    ],
                }],
            }),
        );
        assert_eq!(app_channel(&stores, 50, 9, None), Some(63));
        assert_eq!(app_channel(&stores, 50, 9, Some(60)), Some(63));
        assert_eq!(app_channel(&stores, 50, 9, Some(62)), Some(62));
        assert_eq!(app_channel(&stores, 50, 7, None), None);
        assert_eq!(app_channel(&stores, 51, 9, None), None);
    }

    #[test]
    fn add_app_follows_the_install_kind() {
        let custom = json!({"id": "9", "custom_install_url": "https://example.com/add"});
        assert!(installable(&custom));
        assert_eq!(add_app_url(&custom), "https://example.com/add");
        assert_eq!(install_glyph(&custom), "link_external_small");
        assert_eq!(
            add_app_press(&custom, false),
            AddAppPress::Link("https://example.com/add".into())
        );
        let on_discord = json!({"id": "9", "custom_install_url": "https://discord.com/oauth2/authorize?client_id=9"});
        assert_eq!(install_glyph(&on_discord), "bot_plus_small");
        let params = json!({"id": "9", "install_params": {"scopes": ["bot", "applications.commands"], "permissions": "8"}});
        assert_eq!(
            add_app_url(&params),
            "https://discord.com/oauth2/authorize?client_id=9&permissions=8&scope=bot+applications.commands"
        );
        assert_eq!(
            add_app_press(&params, false),
            AddAppPress::Authorize(
                json!({"client_id": "9", "scopes": ["bot", "applications.commands"], "permissions": "8"})
            )
        );
        let types = json!({"id": "9", "install_params": {"scopes": ["bot"]}, "integration_types_config": {"1": {"oauth2_install_params": {"scopes": ["applications.commands"]}}}});
        assert_eq!(
            add_app_url(&types),
            "https://discord.com/oauth2/authorize?client_id=9"
        );
        assert_eq!(
            add_app_press(&types, false),
            AddAppPress::Authorize(json!({
                "client_id": "9",
                "scopes": ["applications.commands"],
                "permissions": null,
                "integration_type": "1",
            }))
        );
        // In a DM with a bot it is Open App.
        assert_eq!(add_app_press(&params, true), AddAppPress::OpenApp);
        let none = json!({"id": "9", "integration_types_config": {"0": {}}});
        assert!(!installable(&none));
    }

    #[test]
    fn copy_link_points_at_the_activity_for_embedded_apps() {
        let activity =
            json!({"id": "9", "embedded_surfaces": [0], "install_params": {"scopes": ["bot"]}});
        assert_eq!(
            copy_link_url(&activity, Some(5)),
            "https://discord.com/activities/9?referrer_id=5"
        );
        let plain = json!({"id": "9"});
        assert_eq!(
            copy_link_url(&plain, Some(5)),
            "https://discord.com/oauth2/authorize?client_id=9"
        );
    }

    #[test]
    fn conjure_footer_parses_project_creator_and_actions() {
        let plain = json!({"id": "9"});
        assert_eq!(parse_conjure_info(&plain, Some(1), Some(2)), None);
        let app = json!({
            "id": "9",
            "conjure_project_id": "proj_1",
            "owner": { "id": "42" },
            "conjure_can_remix": true
        });
        let info = parse_conjure_info(&app, Some(42), Some(100)).unwrap();
        assert_eq!(info.project_id, "proj_1");
        assert_eq!(info.creator_id, Some(42));
        assert!(info.can_edit);
        assert!(info.can_remix);
        // Remix requires a guild context.
        let dm_info = parse_conjure_info(&app, Some(99), None).unwrap();
        assert!(!dm_info.can_edit);
        assert!(!dm_info.can_remix);
        assert!(!dc_intl::t("bt75uw").is_empty());
        assert!(!dc_intl::t("276ll6").is_empty());
    }
}

#[cfg(all(test, feature = "capture"))]
mod view_tests {
    use super::super::full_profile::Tab;
    use super::Root;
    use crate::net::{RequestQueue, request_channel};
    use gpui::{Entity, Modifiers, VisualTestContext};
    use serde_json::{Value, json};

    const ME: u64 = 1;
    const BOT: u64 = 9;
    const WEBHOOK: u64 = 8;
    const GUILD: u64 = 50;

    fn run_on_big_stack(test: impl FnOnce(&mut gpui::TestAppContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || test(&mut gpui::TestAppContext::single()))
            .unwrap()
            .join()
            .unwrap();
    }

    /// A server with the bot's own channel, seen from its text channel, and the bot's profile answer with `commands`.
    fn window(
        cx: &mut gpui::TestAppContext,
        channels: Value,
        commands: Value,
    ) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        super::super::motion::force_reduced(Some(true));
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        let bot = json!({"id": BOT.to_string(), "username": "helper", "discriminator": "4821", "bot": true});
        let webhook = json!({"id": WEBHOOK.to_string(), "username": "hook", "discriminator": "0000", "bot": true});
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "me"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"id": GUILD.to_string(), "name": "g", "owner_id": ME.to_string()},
                        "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072", "position": 0}],
                        "members": [
                            {"user": {"id": ME.to_string(), "username": "me"}, "roles": []},
                            {"user": bot, "roles": [], "joined_at": "2024-03-01T00:00:00Z"},
                        ],
                        "channels": channels,
                    }],
                    "private_channels": [
                        {"id": "500", "type": 1, "recipients": [bot]},
                        {"id": "501", "type": 1, "recipients": [webhook]},
                    ],
                }),
            );
            root.guild = Some(GUILD);
            root.channel = Some(60);
            root.fetched.insert(
                format!("profile:{BOT}"),
                json!({
                    "user": bot,
                    "user_profile": {"bio": "Helps"},
                    "application": {
                        "id": BOT.to_string(),
                        "popular_application_command_ids": commands,
                        "install_params": {"scopes": ["bot"], "permissions": "0"},
                        "terms_of_service_url": "https://example.com/terms",
                    },
                }),
            );
            root.fetched.insert(
                format!("command-index:guild:{GUILD}"),
                json!({
                    "applications": [{"id": BOT.to_string(), "bot_id": BOT.to_string()}],
                    "application_commands": [
                        {"id": "71", "application_id": BOT.to_string(), "name": "play", "description": "Plays"},
                    ],
                }),
            );
            cx.notify();
        });
        cx.run_until_parked();
        (root, queue, cx)
    }

    fn text_channel() -> Value {
        json!([{"id": "60", "type": 0, "name": "general", "position": 0}])
    }

    #[test]
    fn a_bots_full_profile_is_the_two_column_one_with_its_own_tabs() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = window(cx, text_channel(), json!(["71"]));
            root.update(cx, |root, cx| root.open_full_profile_modal(BOT, cx));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.full_profile.as_ref().map(|open| open.tab), Some(Tab::Commands));
            });
            let commands = cx.debug_bounds("full-profile-tab-Commands").unwrap();
            let servers = cx.debug_bounds("full-profile-tab-Servers").unwrap();
            let access = cx.debug_bounds("full-profile-tab-DataAccess").unwrap();
            assert!(commands.right() <= servers.left() && servers.right() <= access.left());
            assert!(cx.debug_bounds("full-profile-tab-Activity").is_none());
            assert!(cx.debug_bounds("full-profile-tab-Board").is_none());
            assert!(cx.debug_bounds("full-profile-command-71").is_some());
            cx.simulate_click(access.center(), Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.full_profile.as_ref().map(|open| open.tab), Some(Tab::DataAccess));
            });
            assert!(cx.debug_bounds("full-profile-command-71").is_none());
        });
    }

    #[test]
    fn a_bot_without_popular_commands_opens_on_its_mutual_servers() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = window(cx, text_channel(), json!([]));
            root.update(cx, |root, cx| root.open_full_profile_modal(BOT, cx));
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.full_profile.as_ref().map(|open| open.tab), Some(Tab::Servers));
            });
            assert!(cx.debug_bounds("full-profile-tab-Commands").is_none());
        });
    }

    #[test]
    fn a_bot_that_is_not_a_user_has_a_picture_and_no_tabs() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = window(cx, text_channel(), json!([]));
            root.update(cx, |root, cx| root.open_full_profile_modal(WEBHOOK, cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("full-profile-non-user-bot").is_some());
            for tab in [
                "full-profile-tab-Commands",
                "full-profile-tab-Activity",
                "full-profile-tab-Servers",
                "full-profile-tab-DataAccess",
            ] {
                assert!(cx.debug_bounds(tab).is_none(), "{tab}");
            }
        });
    }

    fn open_popout(root: &Entity<Root>, cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            let anchor = gpui::Bounds::new(
                gpui::point(gpui::px(900.), gpui::px(200.)),
                gpui::size(gpui::px(40.), gpui::px(40.)),
            );
            root.open_profile(BOT, anchor, false, cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn open_app_in_the_popout_goes_to_the_apps_channel() {
        run_on_big_stack(|cx| {
            let channels = json!([
                {"id": "60", "type": 0, "name": "general", "position": 0},
                {"id": "61", "type": 21, "name": "helper", "position": 1, "application_id": BOT.to_string()},
            ]);
            let (root, _queue, cx) = window(cx, channels, json!([]));
            open_popout(&root, cx);
            let button = cx.debug_bounds("bot-popout-open-app").expect("Open App");
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!((root.guild, root.channel), (Some(GUILD), Some(61)));
                assert!(root.profile.is_none());
            });
        });
    }

    #[test]
    fn the_popout_has_no_open_app_without_an_app_channel() {
        run_on_big_stack(|cx| {
            let (root, _queue, cx) = window(cx, text_channel(), json!([]));
            open_popout(&root, cx);
            root.read_with(cx, |root, _| assert!(root.profile.is_some()));
            assert!(cx.debug_bounds("bot-popout-open-app").is_none());
        });
    }
}
