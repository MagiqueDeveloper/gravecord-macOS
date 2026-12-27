//! The readers of [`fields!`] against the ones that looked every field up by its name: the same values from random,
//! cut and wrongly typed objects.

use super::*;
use crate::member_list::{MemberList, Row};
use crate::members::{GuildMembers, Member};

fn user(value: &Value) -> Option<User> {
    Some(User {
        id: id(&value["id"])?,
        username: text(&value["username"])?,
        global_name: text(&value["global_name"]),
        avatar: text(&value["avatar"]),
        discriminator: text(&value["discriminator"]).unwrap_or_else(|| "0".to_owned()),
        tag: ServerTag::from_value(&value["primary_guild"])
            .or_else(|| ServerTag::from_value(&value["clan"]))
            .map(std::sync::Arc::new),
        bot: value["bot"].as_bool().unwrap_or(false),
        system: value["system"].as_bool().unwrap_or(false),
        nameplate: collectibles::Nameplate::from_value(&value["collectibles"]["nameplate"])
            .map(std::sync::Arc::new),
        avatar_decoration: collectibles::AvatarDecoration::from_value(
            &value["avatar_decoration_data"],
        )
        .map(Box::new),
        flags: value["flags"].as_u64().unwrap_or(0),
        public_flags: value["public_flags"].as_u64().unwrap_or(0),
        display_name_styles: display_name_styles::DisplayNameStyles::from_value(
            &value["display_name_styles"],
        )
        .map(Box::new),
    })
}

fn channel(value: &Value) -> Option<Channel> {
    (value["type"] != GUILD_SPACE_CHANNEL_TYPE)
        .then(|| any_channel(value))
        .flatten()
}

fn hub_channel(value: &Value) -> Option<Box<Channel>> {
    (value["type"] == GUILD_SPACE_CHANNEL_TYPE)
        .then(|| any_channel(value).map(Box::new))
        .flatten()
}

fn any_channel(value: &Value) -> Option<Channel> {
    let kind = value["type"].as_u64()?;
    Some(Channel {
        id: id(&value["id"])?,
        name: text(&value["name"]).unwrap_or_default(),
        kind: ChannelKind::from_u64(kind),
        position: value["position"].as_i64().unwrap_or(0),
        parent_id: id(&value["parent_id"]),
        last_message_id: id(&value["last_message_id"]),
        overwrites: overwrites(&value["permission_overwrites"]),
        user_limit: value["user_limit"].as_u64().unwrap_or(0),
        bitrate: value["bitrate"].as_u64().unwrap_or(64_000),
        video_quality_mode: value["video_quality_mode"].as_u64().unwrap_or(1),
        topic: text(&value["topic"]),
        rate_limit_per_user: value["rate_limit_per_user"].as_u64().unwrap_or(0),
        flags: value["flags"].as_u64().unwrap_or(0),
        default_auto_archive_duration: value["default_auto_archive_duration"].as_u64(),
        nsfw: value["nsfw"].as_bool().unwrap_or(false),
        application_id: id(&value["application_id"]),
        extras: ChannelExtras {
            rtc_region: text(&value["rtc_region"]),
            available_tags: ForumTag::list(&value["available_tags"]),
            default_sort_order: value["default_sort_order"].as_u64(),
            default_forum_layout: value["default_forum_layout"].as_u64().unwrap_or(0),
            default_reaction_emoji: DefaultReactionEmoji::from_value(
                &value["default_reaction_emoji"],
            ),
            linked_lobby_application_id: id(&value["linked_lobby"]["application_id"]),
            member_list_id: text(&value["member_list_id"]),
        }
        .into(),
    })
}

fn thread(value: &Value) -> Option<Thread> {
    let kind = value["type"].as_u64()?;
    if !matches!(kind, 10..=12) {
        return None;
    }
    let mut thread = Thread {
        id: id(&value["id"])?,
        parent_id: id(&value["parent_id"])?,
        name: text(&value["name"]).unwrap_or_default(),
        kind,
        owner_id: id(&value["owner_id"]),
        message_count: value["message_count"].as_u64().unwrap_or(0),
        last_message_id: id(&value["last_message_id"]),
        archived: value["thread_metadata"]["archived"]
            .as_bool()
            .unwrap_or(false),
        joined: value["member"].is_object(),
        applied_tags: value["applied_tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(id)
            .collect(),
        flags: value["flags"].as_u64().unwrap_or(0),
        total_message_sent: value["total_message_sent"].as_u64().unwrap_or(0),
        locked: value["thread_metadata"]["locked"]
            .as_bool()
            .unwrap_or(false),
        invitable: value["thread_metadata"]["invitable"]
            .as_bool()
            .unwrap_or(true),
        auto_archive_duration: value["thread_metadata"]["auto_archive_duration"]
            .as_u64()
            .unwrap_or(0),
        archive_timestamp_ms: thread_list::time_ms(
            &value["thread_metadata"]["archive_timestamp"],
        ),
        last_non_message_activity_ms: thread_list::time_ms(
            &value["last_non_message_activity_timestamp"],
        ),
        rate_limit_per_user: value["rate_limit_per_user"].as_u64().unwrap_or(0),
        ..Thread::default()
    };
    if value["member"].is_object() {
        thread.apply_member(&value["member"]);
    }
    Some(thread)
}

fn emojis(value: &Value) -> Vec<GuildEmoji> {
    exact(value.as_array().into_iter().flatten().filter_map(|emoji| {
        Some(GuildEmoji {
            id: id(&emoji["id"])?,
            name: text(&emoji["name"])?,
            animated: emoji["animated"].as_bool().unwrap_or(false),
            available: emoji["available"].as_bool().unwrap_or(true),
        })
    }))
}

fn role_icon(role: &Value) -> Option<RoleIcon> {
    let icon = text(&role["icon"]).filter(|hash| !hash.is_empty());
    let unicode_emoji = text(&role["unicode_emoji"]).filter(|emoji| !emoji.is_empty());
    (icon.is_some() || unicode_emoji.is_some()).then_some(RoleIcon {
        icon,
        unicode_emoji,
        subscription: role["tags"].get("subscription_listing_id").is_some(),
    })
}

fn role_icons(roles: &Value) -> HashMap<Id, RoleIcon> {
    roles
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| Some((id(&role["id"])?, role_icon(role)?)))
        .collect()
}

fn role_info(role: &Value) -> RoleInfo {
    let colors = &role["colors"];
    RoleInfo {
        position: role["position"].as_i64().unwrap_or(0),
        color: role["color"].as_u64().unwrap_or(0) as u32,
        mentionable: role["mentionable"].as_bool().unwrap_or(false),
        hoist: role["hoist"].as_bool().unwrap_or(false),
        guild_connection: role["tags"].get("guild_connections").is_some(),
        managed: role["managed"].as_bool().unwrap_or(false),
        secondary_color: colors["secondary_color"].as_u64().map(|c| c as u32),
        tertiary_color: colors["tertiary_color"].as_u64().map(|c| c as u32),
        has_subscription_listing: role["tags"]
            .get("subscription_listing_id")
            .is_some_and(|v| !v.is_null()),
    }
}

fn role_infos(roles: &Value) -> HashMap<Id, RoleInfo> {
    roles
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|role| Some((id(&role["id"])?, role_info(role))))
        .collect()
}

fn guild(value: &Value) -> Option<Guild> {
    let properties = if value["properties"].is_object() {
        &value["properties"]
    } else {
        value
    };
    let channels = value["channels"].as_array()?;
    let (tag, tag_badge) = guild_tag_pair(properties);
    Some(Guild {
        id: id(&value["id"])?,
        name: text(&properties["name"])?,
        icon: text(&properties["icon"]),
        banner: text(&properties["banner"]),
        splash: text(&properties["splash"]),
        discovery_splash: text(&properties["discovery_splash"]),
        description: text(&properties["description"]),
        preferred_locale: text(&properties["preferred_locale"]),
        verification_level: properties["verification_level"].as_u64(),
        verification_role_id: id(&properties["verification_role_id"]),
        owner_id: id(&properties["owner_id"]),
        home_header: text(&properties["home_header"]),
        rules_channel_id: id(&properties["rules_channel_id"]),
        default_message_notifications: properties["default_message_notifications"]
            .as_u64()
            .unwrap_or(0),
        nsfw_level: properties["nsfw_level"].as_u64().unwrap_or(0),
        joined_at: text(&value["joined_at"]).unwrap_or_default(),
        channels: exact(channels.iter().filter_map(channel)),
        guild_space_channel: channels.iter().find_map(hub_channel),
        roles: value["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|role| Some((id(&role["id"])?, text(&role["name"])?)))
            .collect(),
        role_permissions: value["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|role| {
                Some((id(&role["id"])?, permissions::bits(&role["permissions"])))
            })
            .collect(),
        role_info: role_infos(&value["roles"]),
        role_icons: role_icons(&value["roles"]),
        my_roles: Vec::new(),
        my_pending: false,
        my_flags: 0,
        my_timeout_until: None,
        viewing_roles: None,
        viewing_roles_timestamp: None,
        mfa_level: properties["mfa_level"].as_u64().unwrap_or(0),
        vanity_url_code: text(&properties["vanity_url_code"]),
        features: properties["features"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(text)
            .collect(),
        threads: value["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(thread)
            .collect(),
        invites_disabled_until: text(&properties["incidents_data"]["invites_disabled_until"]),
        dms_disabled_until: text(&properties["incidents_data"]["dms_disabled_until"]),
        lockdown_duration_hours: properties["incidents_data"]["lockdown_duration_hours"]
            .as_u64(),
        raid_detected_at: text(&properties["incidents_data"]["raid_detected_at"]),
        dm_spam_detected_at: text(&properties["incidents_data"]["dm_spam_detected_at"]),
        alerts_channel: id(&properties["safety_alerts_channel_id"])
            .or_else(|| id(&properties["public_updates_channel_id"])),
        premium_tier: properties["premium_tier"].as_u64().unwrap_or(0),
        additional_sound_slots: properties["premium_features"]["additional_sound_slots"]
            .as_u64()
            .unwrap_or(0),
        premium_subscription_count: value["premium_subscription_count"]
            .as_u64()
            .or(properties["premium_subscription_count"].as_u64())
            .unwrap_or(0),
        max_stage_video_channel_users: value["max_stage_video_channel_users"]
            .as_u64()
            .or(properties["max_stage_video_channel_users"].as_u64())
            .unwrap_or(0),
        max_video_channel_users: value["max_video_channel_users"]
            .as_u64()
            .or(properties["max_video_channel_users"].as_u64())
            .unwrap_or(0),
        max_members: value["max_members"]
            .as_u64()
            .or(properties["max_members"].as_u64()),
        premium_progress_bar_enabled: value["premium_progress_bar_enabled"]
            .as_bool()
            .or(properties["premium_progress_bar_enabled"].as_bool())
            .unwrap_or(false),
        system_channel_flags: value["system_channel_flags"]
            .as_u64()
            .or(properties["system_channel_flags"].as_u64())
            .unwrap_or(0),
        emojis: emojis(&value["emojis"]),
        tag,
        tag_badge,
        guild_space_settings: guild_space::GuildSpaceSettings::from_value(
            &properties["guild_space_settings"],
        )
        .or_else(|| {
            guild_space::GuildSpaceSettings::from_value(&value["guild_space_settings"])
        }),
    })
}

fn overwrites(value: &Value) -> Vec<permissions::Overwrite> {
    crate::exact(value.as_array().into_iter().flatten().filter_map(|entry| {
        Some(permissions::Overwrite {
            id: crate::id(&entry["id"])?,
            kind: entry["type"].as_u64().unwrap_or(0),
            allow: permissions::bits(&entry["allow"]),
            deny: permissions::bits(&entry["deny"]),
        })
    }))
}

fn sticker(value: &Value) -> Option<stickers::Sticker> {
    Some(stickers::Sticker {
        id: id(&value["id"])?,
        name: text(&value["name"])?,
        description: text(&value["description"]),
        tags: text(&value["tags"]),
        kind: value["type"].as_u64().unwrap_or(0),
        format_type: value["format_type"].as_u64()?,
        guild_id: id(&value["guild_id"]),
        pack_id: id(&value["pack_id"]),
        available: value["available"].as_bool().unwrap_or(true),
        user_id: id(&value["user_id"]).or_else(|| id(&value["user"]["id"])),
    })
}

fn member(member: &Value, user: User) -> Member {
    Member {
        user,
        nick: text(&member["nick"]),
        avatar: text(&member["avatar"]),
        avatar_decoration: crate::collectibles::AvatarDecoration::from_value(
            &member["avatar_decoration_data"],
        ),
        roles: member["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(id)
            .collect(),
        joined_at: text(&member["joined_at"]),
        pending: member["pending"].as_bool().unwrap_or(false),
        display_name_styles: crate::display_name_styles::DisplayNameStyles::from_value(
            &member["display_name_styles"],
        ),
        timeout_until: text(&member["communication_disabled_until"]),
        unusual_dm_activity_until: text(&member["unusual_dm_activity_until"]),
        flags: member["flags"].as_u64().unwrap_or(0),
        premium_since: text(&member["premium_since"]),
    }
}

fn merge_value(user: &mut User, value: &Value) {
    if let Some(username) = text(&value["username"]).filter(|name| !name.is_empty()) {
        user.username = username;
    }
    if let Some(field) = value.get("global_name") {
        user.global_name = text(field);
    }
    if let Some(field) = value.get("avatar") {
        user.avatar = text(field);
    }
    if let Some(discriminator) = text(&value["discriminator"]).filter(|disc| !disc.is_empty()) {
        user.discriminator = discriminator;
    }
    if value.get("primary_guild").is_some() || value.get("clan").is_some() {
        user.tag = ServerTag::from_value(&value["primary_guild"])
            .or_else(|| ServerTag::from_value(&value["clan"]))
            .map(std::sync::Arc::new);
    }
    if let Some(bot) = value["bot"].as_bool() {
        user.bot = bot;
    }
    if let Some(collectibles) = value.get("collectibles") {
        user.nameplate = collectibles::Nameplate::from_value(&collectibles["nameplate"])
            .map(std::sync::Arc::new);
    }
    if let Some(decoration) = value.get("avatar_decoration_data") {
        user.avatar_decoration =
            collectibles::AvatarDecoration::from_value(decoration).map(Box::new);
    }
    if let Some(flags) = value["flags"].as_u64() {
        user.flags = flags;
    }
    if let Some(public_flags) = value["public_flags"].as_u64() {
        user.public_flags = public_flags;
    }
    if let Some(styles) = value.get("display_name_styles") {
        user.display_name_styles =
            display_name_styles::DisplayNameStyles::from_value(styles).map(Box::new);
    }
}

fn enrich(user: &mut User, value: &Value) {
    if user.username.is_empty()
        && let Some(username) = text(&value["username"]).filter(|name| !name.is_empty())
    {
        user.username = username;
    }
    if user.global_name.is_none() {
        user.global_name = text(&value["global_name"]);
    }
    if user.avatar.is_none() {
        user.avatar = text(&value["avatar"]);
    }
    if user.discriminator == "0"
        && let Some(discriminator) =
            text(&value["discriminator"]).filter(|disc| !disc.is_empty() && disc != "0")
    {
        user.discriminator = discriminator;
    }
    if user.tag.is_none() {
        user.tag = ServerTag::from_value(&value["primary_guild"])
            .or_else(|| ServerTag::from_value(&value["clan"]))
            .map(std::sync::Arc::new);
    }
    if !user.bot && value["bot"].as_bool() == Some(true) {
        user.bot = true;
    }
    if user.nameplate.is_none() {
        user.nameplate =
            collectibles::Nameplate::from_value(&value["collectibles"]["nameplate"])
                .map(std::sync::Arc::new);
    }
    if user.flags == 0
        && let Some(flags) = value["flags"].as_u64()
    {
        user.flags = flags;
    }
    if user.public_flags == 0
        && let Some(public_flags) = value["public_flags"].as_u64()
    {
        user.public_flags = public_flags;
    }
    if user.display_name_styles.is_none() {
        user.display_name_styles =
            display_name_styles::DisplayNameStyles::from_value(&value["display_name_styles"])
                .map(Box::new);
    }
}

fn row(item: &Value, groups: &[(String, u64)]) -> Row {
    if let Some(group) = item.get("group") {
        let id = group["id"].as_str().unwrap_or_default().to_owned();
        let count = groups
            .iter()
            .find(|(known, _)| *known == id)
            .map_or(0, |(_, count)| *count);
        return Row::Group { id, count };
    }
    let member = &item["member"];
    let user = &member["user"];
    let Some(id) = id(&user["id"]) else {
        return Row::Unknown;
    };
    Row::Member {
        user: Box::new(User {
            id,
            username: user["username"].as_str().unwrap_or_default().to_owned(),
            global_name: user["global_name"].as_str().map(str::to_owned),
            avatar: user["avatar"].as_str().map(str::to_owned),
            discriminator: user["discriminator"].as_str().unwrap_or("0").to_owned(),
            tag: crate::ServerTag::from_value(&user["primary_guild"]).map(std::sync::Arc::new),
            bot: user["bot"].as_bool().unwrap_or(false),
            system: user["system"].as_bool().unwrap_or(false),
            nameplate: crate::collectibles::Nameplate::from_value(
                &user["collectibles"]["nameplate"],
            )
            .map(std::sync::Arc::new),
            avatar_decoration: crate::collectibles::AvatarDecoration::from_value(
                &user["avatar_decoration_data"],
            )
            .map(Box::new),
            flags: user["flags"].as_u64().unwrap_or(0),
            public_flags: user["public_flags"].as_u64().unwrap_or(0),
            // 609425: the member's own style wins over the user's.
            display_name_styles: crate::display_name_styles::DisplayNameStyles::from_value(
                &member["display_name_styles"],
            )
            .or_else(|| {
                crate::display_name_styles::DisplayNameStyles::from_value(
                    &user["display_name_styles"],
                )
            })
            .map(Box::new),
        }),
        nick: member["nick"].as_str().map(str::to_owned),
        roles: member["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|role| role.as_str()?.parse().ok())
            .collect(),
        status: member["presence"]["status"]
            .as_str()
            .unwrap_or("offline")
            .to_owned(),
        premium_since: member["premium_since"].as_str().map(Box::from),
    }
}

fn merge_member(
    known: Option<&Member>,
    value: &Value,
    mut member: Member,
    user_value: Option<&Value>,
) -> Member {
    if value.get("joined_at").is_none() {
        member.joined_at = known.and_then(|known| known.joined_at.clone());
    }
    // An object without a `roles` key says nothing about roles (it is not "no roles"): keep the known ones.
    if value.get("roles").is_none()
        && let Some(known) = known
    {
        member.roles = known.roles.clone();
    }
    if value.get("avatar").is_none() {
        member.avatar = known.and_then(|known| known.avatar.clone());
    }
    if value.get("avatar_decoration_data").is_none() {
        member.avatar_decoration = known.and_then(|known| known.avatar_decoration.clone());
    }
    if value.get("premium_since").is_none() {
        member.premium_since = known.and_then(|known| known.premium_since.clone());
    }
    if value.get("nick").is_none() {
        member.nick = known.and_then(|known| known.nick.clone());
    }
    if value.get("display_name_styles").is_none() {
        member.display_name_styles = known.and_then(|known| known.display_name_styles.clone());
    }
    if value.get("flags").is_none()
        && let Some(known) = known
    {
        member.flags = known.flags;
    }
    if value.get("communication_disabled_until").is_none() {
        member.timeout_until = known.and_then(|known| known.timeout_until.clone());
    }
    if let Some(known) = known {
        if let Some(user_value) = user_value {
            if user_value.get("display_name_styles").is_none() {
                member.user.display_name_styles = known.user.display_name_styles.clone();
            }
            if user_value.get("collectibles").is_none() {
                member.user.nameplate = known.user.nameplate.clone();
            }
            if user_value.get("avatar_decoration_data").is_none() {
                member.user.avatar_decoration = known.user.avatar_decoration.clone();
            }
            if user_value.get("primary_guild").is_none() && user_value.get("clan").is_none() {
                member.user.tag = known.user.tag.clone();
            }
        } else {
            if member.user.display_name_styles.is_none() {
                member.user.display_name_styles = known.user.display_name_styles.clone();
            }
            if member.user.nameplate.is_none() {
                member.user.nameplate = known.user.nameplate.clone();
            }
            if member.user.tag.is_none() {
                member.user.tag = known.user.tag.clone();
            }
        }
    }
    member
}

const NAMES: &[&str] = &[
    "additional_sound_slots",
    "allow",
    "animated",
    "application_id",
    "applied_tags",
    "archive_timestamp",
    "archived",
    "auto_archive_duration",
    "available",
    "available_tags",
    "avatar",
    "avatar_decoration_data",
    "banner",
    "bitrate",
    "bot",
    "channels",
    "clan",
    "collectibles",
    "color",
    "colors",
    "communication_disabled_until",
    "default_auto_archive_duration",
    "default_forum_layout",
    "default_message_notifications",
    "default_reaction_emoji",
    "default_sort_order",
    "deny",
    "description",
    "discovery_splash",
    "discriminator",
    "display_name_styles",
    "dm_spam_detected_at",
    "dms_disabled_until",
    "emojis",
    "features",
    "flags",
    "format_type",
    "global_name",
    "guild_connections",
    "guild_id",
    "guild_space_settings",
    "hoist",
    "home_header",
    "icon",
    "id",
    "incidents_data",
    "invitable",
    "invites_disabled_until",
    "joined_at",
    "last_message_id",
    "last_non_message_activity_timestamp",
    "linked_lobby",
    "lockdown_duration_hours",
    "locked",
    "managed",
    "max_members",
    "max_stage_video_channel_users",
    "max_video_channel_users",
    "member",
    "member_list_id",
    "mentionable",
    "message_count",
    "mfa_level",
    "name",
    "nameplate",
    "nick",
    "nsfw",
    "nsfw_level",
    "owner_id",
    "pack_id",
    "parent_id",
    "pending",
    "permission_overwrites",
    "permissions",
    "position",
    "preferred_locale",
    "premium_features",
    "premium_progress_bar_enabled",
    "premium_since",
    "premium_subscription_count",
    "premium_tier",
    "presence",
    "primary_guild",
    "properties",
    "public_flags",
    "public_updates_channel_id",
    "raid_detected_at",
    "rate_limit_per_user",
    "roles",
    "rtc_region",
    "rules_channel_id",
    "safety_alerts_channel_id",
    "secondary_color",
    "splash",
    "status",
    "subscription_listing_id",
    "system",
    "system_channel_flags",
    "tags",
    "tertiary_color",
    "thread_metadata",
    "threads",
    "topic",
    "total_message_sent",
    "type",
    "unicode_emoji",
    "unusual_dm_activity_until",
    "user",
    "user_id",
    "user_limit",
    "username",
    "vanity_url_code",
    "verification_level",
    "verification_role_id",
    "video_quality_mode",
];

struct Random(u64);

impl Random {
    fn below(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % count
    }

    fn scalar(&mut self) -> Value {
        match self.below(15) {
            0 => Value::Null,
            1 | 2 => json!(true),
            3 => json!(false),
            4..=6 => json!(self.below(30)),
            7 => json!(self.0),
            8 => json!(-(self.below(9) as i64)),
            9 => json!(1.5),
            10 => json!(""),
            11 => json!("2026-01-02T03:04:05.678000+00:00"),
            12 => json!("a \u{1f600} name"),
            _ => json!((self.0 >> 20).to_string()),
        }
    }

    fn value(&mut self, depth: usize) -> Value {
        match self.below(8) {
            0 if depth > 0 => {
                let count = self.below(4);
                (0..count).map(|_| self.value(depth - 1)).collect()
            }
            1 if depth > 0 => self.object(depth - 1),
            _ => self.scalar(),
        }
    }

    /// An object with about half of the names, and mostly those without which the readers take nothing.
    fn object(&mut self, depth: usize) -> Value {
        let mut object = Map::new();
        let start = self.below(NAMES.len());
        for index in 0..NAMES.len() {
            let name = NAMES[(start + index) % NAMES.len()];
            let missing = match name {
                "id" | "parent_id" | "name" | "type" | "channels" => self.below(8) == 0,
                _ => self.below(2) == 0,
            };
            if missing {
                continue;
            }
            let value = match name {
                "id" | "parent_id" if self.below(8) > 0 => json!((self.0 >> 40).to_string()),
                "name" | "username" if self.below(8) > 0 => json!("name"),
                "type" if self.below(4) == 0 => json!(10 + self.below(3)),
                "type" if self.below(4) > 0 => json!(self.below(17)),
                "channels" | "roles" | "threads" | "emojis" | "permission_overwrites"
                    if depth > 0 =>
                {
                    let count = self.below(5);
                    (0..count).map(|_| self.object(depth - 1)).collect()
                }
                "properties" | "thread_metadata" if depth > 0 => self.object(depth - 1),
                _ => self.value(depth),
            };
            object.insert(name.to_owned(), value);
        }
        Value::Object(object)
    }
}

/// `READERS_SEED` and `READERS_ROUNDS` run other and more objects.
#[test]
fn the_walk_reads_what_the_lookups_read() {
    let setting = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let mut random = Random(setting("READERS_SEED").unwrap_or(0x9e37_79b9_7f4a_7c15) | 1);
    let mut read = [0_u32; 4];
    for _ in 0..setting("READERS_ROUNDS").unwrap_or(600) {
        let depth = random.below(3);
        let value = match random.below(20) {
            0 => random.value(1),
            _ => random.object(depth),
        };
        assert_eq!(User::from_value(&value), user(&value), "{value}");
        assert_eq!(Channel::from_value(&value), channel(&value), "{value}");
        assert_eq!(Channel::guild_space(&value), hub_channel(&value), "{value}");
        assert_eq!(Thread::from_value(&value), thread(&value), "{value}");
        assert_eq!(GuildEmoji::list(&value["emojis"]), emojis(&value["emojis"]));
        assert_eq!(stickers::Sticker::from_value(&value), sticker(&value));
        assert_eq!(Guild::from_value(&value), guild(&value), "{value}");
        let found = [
            user(&value).is_some(),
            channel(&value).is_some(),
            thread(&value).is_some(),
            guild(&value).is_some_and(|guild| !guild.channels.is_empty()),
        ];
        for (count, found) in read.iter_mut().zip(found) {
            *count += u32::from(found);
        }
    }
    assert!(read.iter().all(|count| *count > 50), "{read:?}");
}

/// Every kind of update of a few users, members and list rows, one after the other: the same values as when each was
/// read anew and compared, and the same count of changes.
#[test]
fn updates_in_place_leave_what_reading_anew_left() {
    let setting = |name: &str| std::env::var(name).ok().and_then(|text| text.parse().ok());
    let mut random = Random(setting("READERS_SEED").unwrap_or(0x9e37_79b9_7f4a_7c15) | 1);
    let mut store = GuildMembers::default();
    store.of(1);
    let mut members: HashMap<Id, Member> = HashMap::new();
    let mut changes = 0;
    let mut account = User::default();
    let mut list = MemberList::default();
    let groups = json!([{"id": "online", "count": 9}]);
    list.apply(&json!({"groups": groups}));
    let mut last = Value::Null;
    for _ in 0..setting("READERS_ROUNDS").unwrap_or(3000) {
        let mut value = random.object(1);
        if random.below(8) > 0 {
            value["user"] = random.object(1);
            value["user"]["id"] = json!(random.below(4).to_string());
        }
        // An object is often sent again, whole or with one field changed.
        match random.below(4) {
            0 => value.clone_from(&last),
            1 if last.is_object() => {
                let name = NAMES[random.below(NAMES.len())];
                let changed = random.value(1);
                last[name] = changed;
                value.clone_from(&last);
            }
            _ => {}
        }
        let before = account.clone();
        let mut judge = account.clone();
        let changed = if random.below(2) == 0 {
            merge_value(&mut judge, &value["user"]);
            account.merge_value(&value["user"])
        } else {
            enrich(&mut judge, &value["user"]);
            account.enrich_from_value(&value["user"])
        };
        assert_eq!(account, judge, "{value}");
        assert_eq!(changed, judge != before, "{value}");

        let apart = random.below(3) == 0;
        if let Some(owner) = user(&value["user"]) {
            let known = members.get(&owner.id);
            let id = owner.id;
            let judge = merge_member(
                known,
                &value,
                member(&value, owner.clone()),
                (!apart).then_some(&value["user"]),
            );
            changes += u64::from(known != Some(&judge));
            members.insert(id, judge);
            if apart {
                store.apply_member_with_user(1, &value, owner);
            } else {
                store.apply_member(1, &value, None);
            }
        } else if !apart {
            store.apply_member(1, &value, None);
        }
        assert_eq!(store.revision(), changes, "{value}");
        assert_eq!(store.total_len(), members.len());
        for member in store.of(1) {
            assert_eq!(Some(member), members.get(&member.user.id), "{value}");
        }

        let item = json!({"member": value});
        let index = random.below(9) + 1;
        let judge = row(&item, &[]);
        let held = list.rows[index].clone();
        let sync = random.below(2) == 0;
        let op = if sync {
            json!({"op": "SYNC", "range": [index, index], "items": [item]})
        } else {
            json!({"op": "UPDATE", "index": index, "item": item})
        };
        list.apply(&json!({"ops": [op], "groups": groups}));
        let expected = if !sync && judge == Row::Unknown { held } else { judge };
        assert_eq!(list.rows[index], expected, "{value}");
        last = value;
    }
    assert!(changes > 100, "{changes}");
}
