//! FolderNotificationSettings (Equicord `src/equicordplugins/folderNotificationSettings`, GPL-3.0-or-later): a folder's
//! menu mutes and unmutes its servers, and has a Notification Settings submenu with the level and the suppressions of
//! all of them. A choice goes to the servers that differ from it, in one request (the original sends one for each),
//! and a toast counts them. Not part of the pinned client.

use super::super::context_menu::menu_check_box;
use super::super::create_channel::radio;
use super::super::rail_folder_menu::{
    FolderMenu, empty_row, menu_row, menu_separator, submenu_bounds,
};
use super::super::{Root, color};
use crate::parity::Parity as _;
use dc_state::guild_settings::{GuildSettings, INHERIT};
use dc_state::{Id, Stores};
use gpui::{AnyElement, Context, FontWeight, IntoElement, anchored, div, prelude::*, px};
use serde_json::{Map, Value, json};

/// The levels, `UserNotificationSetting`.
const LEVELS: [(&str, u64); 3] = [
    ("folder-notifications-all", 0),
    ("folder-notifications-mentions", 1),
    ("folder-notifications-nothing", 2),
];

fn level_label(level: u64) -> &'static str {
    dc_intl::tr(match level {
        0 => "All Messages",
        1 => "Only @mentions",
        _ => "Nothing",
    })
}

/// What the servers of a folder have in common.
#[derive(Debug, PartialEq)]
struct Shared {
    muted: bool,
    unmuted: bool,
    /// `None` while they differ.
    level: Option<u64>,
    /// Off while they differ.
    everyone: bool,
    roles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Mute(bool),
    Level(u64),
    Everyone(bool),
    Roles(bool),
}

/// The folder's servers the account is in.
fn servers(stores: &Stores, folder: u64) -> Vec<Id> {
    stores
        .folders
        .folder(folder)
        .map_or_else(Vec::new, |folder| {
            let known = |id: &Id| stores.guild(*id).is_some();
            folder.guilds.iter().copied().filter(known).collect()
        })
}

fn is_muted(stores: &Stores, guild: Id) -> bool {
    stores
        .guild_settings
        .is_guild_muted(guild, chrono::Utc::now())
}

fn settings(stores: &Stores, guild: Id) -> Option<&GuildSettings> {
    stores.guild_settings.guilds.get(&guild)
}

/// `getMessageNotifications`: the account's level, else the server's own.
fn level_of(stores: &Stores, guild: Id) -> u64 {
    settings(stores, guild)
        .map(|settings| settings.message_notifications)
        .filter(|level| *level != INHERIT)
        .or_else(|| Some(stores.guild(guild)?.default_message_notifications))
        .unwrap_or_default()
}

fn everyone_of(stores: &Stores, guild: Id) -> bool {
    settings(stores, guild).is_some_and(|settings| settings.suppress_everyone)
}

fn roles_of(stores: &Stores, guild: Id) -> bool {
    settings(stores, guild).is_some_and(|settings| settings.suppress_roles)
}

/// `None` for a folder without a server.
fn shared(stores: &Stores, folder: u64) -> Option<Shared> {
    let guilds = servers(stores, folder);
    let first = *guilds.first()?;
    let level = level_of(stores, first);
    Some(Shared {
        muted: guilds.iter().any(|guild| is_muted(stores, *guild)),
        unmuted: guilds.iter().any(|guild| !is_muted(stores, *guild)),
        level: guilds
            .iter()
            .all(|guild| level_of(stores, *guild) == level)
            .then_some(level),
        everyone: guilds.iter().all(|guild| everyone_of(stores, *guild)),
        roles: guilds.iter().all(|guild| roles_of(stores, *guild)),
    })
}

impl Change {
    fn is_set(self, stores: &Stores, guild: Id) -> bool {
        match self {
            Self::Mute(on) => is_muted(stores, guild) == on,
            Self::Level(level) => level_of(stores, guild) == level,
            Self::Everyone(on) => everyone_of(stores, guild) == on,
            Self::Roles(on) => roles_of(stores, guild) == on,
        }
    }

    /// The fields of a server's settings it sets, as the server's own menu sends them.
    fn fields(self) -> Vec<(&'static str, Value)> {
        match self {
            Self::Mute(true) => vec![
                ("muted", json!(true)),
                (
                    "mute_config",
                    json!({"selected_time_window": -1, "end_time": null}),
                ),
            ],
            Self::Mute(false) => vec![
                ("muted", json!(false)),
                (
                    "mute_config",
                    json!({"selected_time_window": null, "end_time": null}),
                ),
            ],
            Self::Level(level) => vec![("message_notifications", json!(level))],
            Self::Everyone(on) => vec![("suppress_everyone", json!(on))],
            Self::Roles(on) => vec![("suppress_roles", json!(on))],
        }
    }

    fn toast(self, count: usize, folder: &str) -> String {
        match self {
            Self::Mute(true) => dc_intl::t!(
                "plugin.folder-notification-settings.folder-muted",
                count = count,
                folder = folder
            ),
            Self::Mute(false) => {
                dc_intl::t!(
                    "plugin.folder-notification-settings.folder-unmuted",
                    count = count,
                    folder = folder
                )
            }
            Self::Level(_) => dc_intl::t!(
                "plugin.folder-notification-settings.folder-level",
                count = count,
                folder = folder
            ),
            Self::Everyone(_) | Self::Roles(_) => {
                dc_intl::t!(
                    "plugin.folder-notification-settings.folder-suppression",
                    count = count,
                    folder = folder
                )
            }
        }
    }
}

/// Makes the change in the servers that differ from it. Gives what `PATCH /users/@me/guilds/settings` takes for each.
fn make(stores: &mut Stores, folder: u64, change: Change) -> Map<String, Value> {
    let mut guilds = servers(stores, folder);
    guilds.retain(|guild| !change.is_set(stores, *guild));
    let fields = change.fields();
    let mut sent = Map::new();
    for guild in guilds {
        let known = stores.guild_settings.guilds.entry(guild);
        let settings = known.or_insert_with(|| GuildSettings::from_value(&json!({})));
        for (field, value) in &fields {
            settings.apply(field, value);
        }
        if matches!(change, Change::Mute(_)) {
            settings.mute_end = None;
        }
        let body = fields
            .iter()
            .map(|(field, value)| ((*field).to_owned(), value.clone()));
        sent.insert(guild.to_string(), body.collect::<Map<_, _>>().into());
    }
    sent
}

impl Root {
    fn change_folder_notifications(&mut self, folder: u64, change: Change, cx: &mut Context<Self>) {
        let sent = make(&mut self.stores, folder, change);
        let count = sent.len();
        if count > 0 {
            let _ = self.requests.send(crate::net::Request::GuildSettings {
                body: json!({"guilds": sent}),
            });
        }
        let name = self
            .stores
            .folders
            .folder(folder)
            .and_then(|folder| folder.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| dc_intl::tr("Server Folder").to_owned());
        self.put_app_toast(change.toast(count, &name), count > 0, cx);
        cx.notify();
    }

    /// The plugin's group at the end of a folder's menu.
    pub(in crate::ui) fn folder_notification_rows(
        &self,
        menu: FolderMenu,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if !crate::plugin_on!("FolderNotificationSettings") {
            return Vec::new();
        }
        let folder = menu.folder;
        let Some(shared) = shared(&self.stores, folder) else {
            return Vec::new();
        };
        let mute = |id, label, on, cx: &mut Context<Self>| {
            menu_row(id, label, false).on_click(cx.listener(move |this, _, _, cx| {
                this.rail_folders.menu = None;
                this.change_folder_notifications(folder, Change::Mute(on), cx);
            }))
        };
        let mut rows = vec![menu_separator().into_any_element()];
        if shared.unmuted {
            let label = dc_intl::t("plugin.folder-notification-settings.mute-folder");
            rows.push(mute("folder-menu-mute", label, true, cx).into_any_element());
        }
        if shared.muted {
            let label = dc_intl::t("plugin.folder-notification-settings.unmute-folder");
            rows.push(mute("folder-menu-unmute", label, false, cx).into_any_element());
        }
        rows.push(
            empty_row("folder-menu-notifications", false)
                .parity("folder-menu-notifications")
                .h_auto()
                .relative()
                .justify_between()
                .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                    if *inside && let Some(menu) = this.rail_folders.menu.as_mut() {
                        menu.notifications = true;
                        menu.sub = false;
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(dc_intl::tr("Notification Settings"))
                        .child(
                            div()
                                .mt(px(2.))
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(400.))
                                .text_color(color("--text-muted"))
                                .child(
                                    shared
                                        .level
                                        .map_or_else(|| dc_intl::tr("Mixed"), level_label),
                                ),
                        ),
                )
                .child(super::super::icon(
                    "menu_caret",
                    18.,
                    "--interactive-text-default",
                ))
                .when(menu.notifications, |this| {
                    this.child(self.folder_notification_menu(folder, &shared, cx))
                })
                .into_any_element(),
        );
        rows
    }

    /// The submenu beside its row, moved up where the window ends.
    fn folder_notification_menu(
        &self,
        folder: u64,
        shared: &Shared,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        // A choice leaves the menu open.
        let choice = |id, label, mark: gpui::Div, change, cx: &mut Context<Self>| {
            menu_row(id, label, false)
                .parity(id)
                .justify_between()
                .child(mark.ml(px(8.)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_folder_notifications(folder, change, cx);
                }))
        };
        let levels = LEVELS.map(|(id, level)| {
            let mark = radio(shared.level == Some(level));
            choice(id, level_label(level), mark, Change::Level(level), cx)
        });
        let everyone = choice(
            "folder-notifications-everyone",
            dc_intl::t("OWiWAp"),
            menu_check_box(shared.everyone),
            Change::Everyone(!shared.everyone),
            cx,
        );
        let roles = choice(
            "folder-notifications-roles",
            dc_intl::t("O/QdoD"),
            menu_check_box(shared.roles),
            Change::Roles(!shared.roles),
            cx,
        );
        div()
            .absolute()
            .left(gpui::relative(1.))
            .top(px(-9.))
            .ml(px(8.))
            .child(
                anchored().snap_to_window_with_margin(px(8.)).child(
                    div()
                        .id("folder-notifications-menu")
                        .occlude()
                        .child(submenu_bounds(self.rail_folders.submenu.clone()))
                        .rounded(px(8.))
                        .bg(color("--background-surface-higher"))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .shadow(vec![super::super::shadow_high()])
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .children(levels)
                        .child(menu_separator())
                        .child(everyone)
                        .child(roles),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three servers in a folder: one on its default (mentions only), one on All Messages, one muted for good.
    fn stores() -> (Stores, u64) {
        let mut stores = Stores::default();
        let guild = |id: Id, default: u64| json!({"id": id.to_string(), "name": "s", "channels": [], "default_message_notifications": default});
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "1", "username": "me"},
                "guilds": [guild(10, 1), guild(11, 1), guild(12, 1)],
                "user_guild_settings": {"entries": [
                    {"guild_id": "11", "message_notifications": 0, "suppress_everyone": true},
                    {"guild_id": "12", "message_notifications": 1, "muted": true, "suppress_everyone": true}
                ]}
            }),
        );
        let folder = stores
            .folders
            .create_folder(&[10, 11, 12], Some("Work"))
            .expect("a folder");
        (stores, folder)
    }

    #[test]
    fn a_choice_goes_to_the_servers_that_differ() {
        let (mut stores, folder) = stores();
        let before = shared(&stores, folder).expect("servers");
        assert_eq!(
            before,
            Shared {
                muted: true,
                unmuted: true,
                level: None,
                everyone: false,
                roles: false
            }
        );

        let sent = make(&mut stores, folder, Change::Level(1));
        assert_eq!(
            Value::from(sent),
            json!({"11": {"message_notifications": 1}})
        );
        assert_eq!(
            shared(&stores, folder).and_then(|shared| shared.level),
            Some(1)
        );

        let sent = make(&mut stores, folder, Change::Everyone(true));
        assert_eq!(
            Value::from(sent),
            json!({"10": {"suppress_everyone": true}})
        );
        assert!(shared(&stores, folder).is_some_and(|shared| shared.everyone && !shared.roles));

        let sent = make(&mut stores, folder, Change::Mute(true));
        assert_eq!(sent.keys().collect::<Vec<_>>(), ["10", "11"]);
        assert_eq!(sent["10"]["muted"], json!(true));
        assert!(make(&mut stores, folder, Change::Mute(true)).is_empty());
        assert!(shared(&stores, folder).is_some_and(|shared| shared.muted && !shared.unmuted));
        assert_eq!(make(&mut stores, folder, Change::Mute(false)).len(), 3);
    }

    #[test]
    fn a_folder_without_servers_has_no_rows() {
        let (stores, folder) = stores();
        assert_eq!(shared(&stores, folder + 1), None);
        assert_eq!(
            Change::Roles(true).fields(),
            [("suppress_roles", json!(true))]
        );
    }
}
