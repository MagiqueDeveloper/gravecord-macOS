//! FlattenCopyServerInfo (Equicord `src/equicordplugins/flattenCopyServerInfo`, GPL-3.0-or-later): the items of the
//! official Copy Server Info submenu (module 810263) stand in the server menu itself. Copy Server ID is there anyway;
//! the plugin adds the links of the server's icon and banner after it. Not part of the pinned client.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row, Target};
use dc_state::Guild;

/// The picture `hash` at `path`, moving when it is an animated one (`getGuildIconURL`, `getGuildBannerURL` of module
/// 486020).
fn link(path: String, hash: &str, size: u32) -> String {
    let moving = if hash.starts_with("a_") {
        "&animated=true"
    } else {
        ""
    };
    format!("https://cdn.discordapp.com/{path}/{hash}.webp?size={size}{moving}")
}

fn icon_link(guild: &Guild) -> Option<String> {
    Some(link(
        format!("icons/{}", guild.id),
        guild.icon.as_deref()?,
        1024,
    ))
}

fn banner_link(guild: &Guild) -> Option<String> {
    Some(link(
        format!("banners/{}", guild.id),
        guild.banner.as_deref()?,
        480,
    ))
}

/// The rows after Copy Server ID, which the menu has in developer mode.
fn with_links(mut items: Vec<Entry>, guild: &Guild) -> Vec<Entry> {
    let Some(at) = items
        .iter()
        .position(|entry| matches!(entry, Entry::Row(row) if row.act == Act::CopyId))
    else {
        return items;
    };
    let rows = [
        (
            Act::PluginCopyServerIcon,
            icon_link(guild),
            dc_intl::t("7H30wR"),
        ),
        (
            Act::PluginCopyServerBanner,
            banner_link(guild),
            dc_intl::t("2FoUnk"),
        ),
    ];
    let links = rows
        .into_iter()
        .filter(|(_, link, _)| link.is_some())
        .map(|(act, _, label)| Entry::Row(Row::new(act, label).icon("menu_copy_message_link")));
    items.splice(at + 1..at + 1, links);
    items
}

impl Root {
    pub(in crate::ui) fn with_server_links(&self, items: Vec<Entry>, target: Target) -> Vec<Entry> {
        let Target::Guild(guild) = target else {
            return items;
        };
        if !crate::plugin_on!("FlattenCopyServerInfo") {
            return items;
        }
        match self.stores.guild(guild) {
            Some(guild) => with_links(items, guild),
            None => items,
        }
    }

    /// What a row of the plugin copies.
    pub(in crate::ui) fn server_link(&self, act: Act, guild: dc_state::Id) -> Option<String> {
        let guild = self.stores.guild(guild)?;
        match act {
            Act::PluginCopyServerIcon => icon_link(guild),
            Act::PluginCopyServerBanner => banner_link(guild),
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::super::test_root;
    use super::*;
    use dc_state::Id;

    fn acts(items: Vec<Entry>) -> Vec<Act> {
        items
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Row(row) => Some(row.act),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_links_follow_copy_server_id() {
        const GUILD: Id = 40;
        test_root::run("FlattenCopyServerInfo", |root, _| {
            let target = Target::Guild(GUILD);
            let menu = || {
                vec![
                    Entry::Row(Row::new(Act::LeaveGuild, "Leave Server")),
                    Entry::Row(Row::new(Act::CopyId, "Copy Server ID")),
                ]
            };
            let plain = vec![Act::LeaveGuild, Act::CopyId];
            assert_eq!(
                acts(root.with_server_links(menu(), target)),
                plain,
                "no pictures"
            );

            let guild = root
                .stores
                .guilds
                .iter_mut()
                .find(|known| known.id == GUILD)
                .unwrap();
            guild.icon = Some("a_1f".into());
            guild.banner = Some("2e".into());
            assert_eq!(
                acts(root.with_server_links(menu(), target)),
                [
                    Act::LeaveGuild,
                    Act::CopyId,
                    Act::PluginCopyServerIcon,
                    Act::PluginCopyServerBanner
                ]
            );
            assert_eq!(
                root.server_link(Act::PluginCopyServerIcon, GUILD)
                    .as_deref(),
                Some("https://cdn.discordapp.com/icons/40/a_1f.webp?size=1024&animated=true")
            );
            assert_eq!(
                root.server_link(Act::PluginCopyServerBanner, GUILD)
                    .as_deref(),
                Some("https://cdn.discordapp.com/banners/40/2e.webp?size=480")
            );

            // Without developer mode the menu copies nothing.
            let short = vec![Entry::Row(Row::new(Act::LeaveGuild, "Leave Server"))];
            assert_eq!(
                acts(root.with_server_links(short, target)),
                [Act::LeaveGuild]
            );
            crate::plugins::update_on_this_thread(|state| {
                state.set_enabled("FlattenCopyServerInfo", false);
            });
            assert_eq!(acts(root.with_server_links(menu(), target)), plain, "off");
        });
    }
}
