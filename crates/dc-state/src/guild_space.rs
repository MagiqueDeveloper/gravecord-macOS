//! The Server Hub's place on a guild: `guild_space_settings` of the guild record (module 537975) and who sees the
//! hub's row (module 313627 `Uq`).

use crate::{Id, Stores, permissions};
use serde_json::Value;

/// The experiment of module 256497 (`fX`): a guild has a Server Hub in its treatment 1.
pub const GUILD_SPACE_EXPERIMENT: &str = "2026-09-guild-spaces";

/// `PublishStatus.PUBLISHED` (module 593673; `DRAFT` is 0).
pub const PUBLISHED: u64 = 1;

/// `guild_space_settings`: whether the hub is on, and whether members see it yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuildSpaceSettings {
    pub enabled: Option<bool>,
    pub publish_status: u64,
}

impl GuildSpaceSettings {
    pub fn from_value(value: &Value) -> Option<Self> {
        value.is_object().then(|| Self {
            enabled: value["enabled"].as_bool(),
            publish_status: value["publish_status"].as_u64().unwrap_or(0),
        })
    }

    pub fn published(&self) -> bool {
        self.enabled == Some(true) && self.publish_status == PUBLISHED
    }
}

/// `Uq` of module 313627: nobody sees a hub that was turned off; else whoever manages the server always does, and
/// members once it is on and published.
pub fn hub_visible(settings: Option<GuildSpaceSettings>, can_manage: bool) -> bool {
    settings.and_then(|settings| settings.enabled) != Some(false)
        && (can_manage || settings.is_some_and(|settings| settings.published()))
}

impl Stores {
    /// Whether the experiment gives this guild a Server Hub at all.
    pub fn guild_space_eligible(&self, guild: Id) -> bool {
        self.guild(guild).is_some()
            && self
                .experiments
                .guild_apex_variant(GUILD_SPACE_EXPERIMENT, guild)
                == Some(1)
    }

    /// Whether the current user may manage the guild's hub (`MANAGE_GUILD`).
    pub fn can_manage_guild_space(&self, guild: Id) -> bool {
        match (self.guild(guild), self.me()) {
            (Some(guild), Some(me)) => {
                permissions::can_in_guild(guild, me, permissions::MANAGE_GUILD)
            }
            _ => false,
        }
    }

    /// Whether the guild's channel list has the Server Hub row (`useGuildActionRows`, module 616740).
    pub fn has_guild_space(&self, guild: Id) -> bool {
        self.guild_space_eligible(guild)
            && hub_visible(
                self.guild(guild)
                    .and_then(|guild| guild.guild_space_settings),
                self.can_manage_guild_space(guild),
            )
    }

    /// The answer of `PATCH /guilds/{guild}/space/settings` (module 317634): the settings as they are now.
    pub fn set_guild_space_settings(&mut self, guild: Id, value: &Value) -> bool {
        let Some(settings) = GuildSpaceSettings::from_value(value) else {
            return false;
        };
        let Some(guild) = self.guilds.iter_mut().find(|known| known.id == guild) else {
            return false;
        };
        guild.guild_space_settings = Some(settings);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(enabled: bool, publish_status: u64) -> Option<GuildSpaceSettings> {
        Some(GuildSpaceSettings {
            enabled: Some(enabled),
            publish_status,
        })
    }

    #[test]
    fn members_see_only_a_published_hub_and_managers_any_that_is_not_off() {
        // No settings yet: a manager is offered the hub, a member has nothing to see.
        assert!(hub_visible(None, true));
        assert!(!hub_visible(None, false));
        assert!(hub_visible(settings(true, 0), true));
        assert!(!hub_visible(settings(true, 0), false));
        assert!(hub_visible(settings(true, 1), true));
        assert!(hub_visible(settings(true, 1), false));
        // Turned off hides it from everyone.
        assert!(!hub_visible(settings(false, 1), true));
        assert!(!hub_visible(settings(false, 1), false));
    }

    #[test]
    fn a_guild_carries_its_hub_settings_and_updates_change_them() {
        let mut stores = Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "10", "username": "me", "discriminator": "0"},
                "guilds": [{
                    "id": "1", "joined_at": "2026-01-01T00:00:00+00:00", "channels": [],
                    "properties": {"name": "Hub", "owner_id": "11",
                        "guild_space_settings": {"enabled": true, "publish_status": 1}},
                    "roles": [{"id": "1", "name": "@everyone", "permissions": "0"}],
                }],
            }),
        );
        assert_eq!(
            stores.guild(1).unwrap().guild_space_settings,
            settings(true, 1)
        );
        // The experiment decides whether there is a hub at all.
        assert!(!stores.has_guild_space(1));
        stores
            .experiments
            .set_override(GUILD_SPACE_EXPERIMENT, Some(1));
        assert!(stores.has_guild_space(1));
        assert!(!stores.can_manage_guild_space(1));
        // An update without the field keeps it, one with it replaces it.
        stores.dispatch("GUILD_UPDATE", &json!({"id": "1", "name": "Hub 2"}));
        assert!(stores.has_guild_space(1));
        stores.dispatch(
            "GUILD_UPDATE",
            &json!({"id": "1", "guild_space_settings": {"enabled": true, "publish_status": 0}}),
        );
        assert!(!stores.has_guild_space(1));
        assert!(stores.set_guild_space_settings(1, &json!({"enabled": true, "publish_status": 1})));
        assert!(stores.has_guild_space(1));
        assert!(!stores.set_guild_space_settings(1, &Value::Null));
        stores.dispatch(
            "GUILD_UPDATE",
            &json!({"id": "1", "guild_space_settings": null}),
        );
        assert_eq!(stores.guild(1).unwrap().guild_space_settings, None);
        assert!(!stores.has_guild_space(1));
    }
}
