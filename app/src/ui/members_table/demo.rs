//! Capture only: `members-demo <view|settings|fill|select|list>` shows the members table with made-up members and
//! roles, in memory.
use super::super::Root;
use super::super::server_members::{BULK_ACTIONS, MEMBERS_PREFIX};
use dc_state::Id;
use gpui::{Context, Window};
use serde_json::{Value, json};

/// Display name, username, roles, server tag, join source, days here, signals.
type Row = (
    &'static str,
    &'static str,
    &'static [Id],
    &'static str,
    (u64, &'static str),
    i64,
    u64,
);

const ROLES: [(Id, &str, u32); 5] = [
    (9001, "Newcomer", 0),
    (9002, "Gardener", 0x2e_cc_71),
    (9003, "Night Shift", 0x34_98_db),
    (9004, "Lamplighter", 0xe9_1e_63),
    (9005, "Captain", 0xf1_c4_0f),
];

const PEOPLE: [Row; 10] = [
    (
        "Juniper",
        "juniper",
        &[9001, 9002, 9005],
        "LEAF",
        (5, "gardEN1"),
        0,
        0,
    ),
    ("Moss", "moss_and_stone", &[9002], "", (3, ""), 1, 0),
    (
        "A Person With A Really Rather Long Name",
        "longname",
        &[9001, 9002, 9003, 9004],
        "TIDE",
        (6, "garden"),
        3,
        1,
    ),
    ("fern", "fern", &[], "", (0, ""), 9, 0),
    ("Rowan", "rowan.w", &[9003, 9001], "", (7, ""), 26, 6),
    ("Aster", "aster", &[9001], "LEAF", (1, ""), 44, 0),
    ("sorrel", "sorrel", &[], "", (5, "gardEN1"), 80, 0),
    ("Bryony", "bryony_", &[9005, 9003], "", (8, ""), 200, 8),
    ("Tansy", "tansy", &[9002, 9001], "TIDE", (5, "k3x"), 420, 0),
    ("Yarrow", "yarrow", &[9004], "", (4, ""), 900, 0),
];

fn person(at: usize, row: &Row, now: chrono::DateTime<chrono::Utc>) -> Value {
    let (name, username, roles, tag, (kind, code), days, signals) = *row;
    let on = |bit: u64| signals & bit != 0;
    let soon = (now + chrono::Duration::hours(3)).to_rfc3339();
    let joined = now - chrono::Duration::days(days) - chrono::Duration::hours(2);
    // An account twice as old as the membership and half a year more.
    let created =
        (now.timestamp_millis() - 1_420_070_400_000) as u64 - (days as u64 + 90) * 86_400_000 * 2;
    let id = (created << 22) | at as u64;
    json!({
        "member": {
            "user": {
                "id": id.to_string(), "username": username, "global_name": name, "discriminator": "0",
                "public_flags": if on(4) { 1 << 20 } else { 0 },
                "primary_guild": (!tag.is_empty()).then(|| json!({
                    "identity_guild_id": "555", "identity_enabled": true, "tag": tag, "badge": null
                })),
            },
            "roles": roles.iter().map(Id::to_string).collect::<Vec<_>>(),
            "joined_at": joined.to_rfc3339(),
            "communication_disabled_until": on(2).then(|| soon.clone()),
            "flags": if on(8) { 1 << 7 } else { 0 },
        },
        "unusual_dm_activity_until": on(1).then_some(soon),
        "join_source_type": kind,
        "source_invite_code": (!code.is_empty()).then_some(code),
    })
}

impl Root {
    pub(crate) fn script_members_demo(
        &mut self,
        what: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let Some(guild) = self.guild else {
            return "members-demo: no server is open".to_owned();
        };
        match what {
            "view" => self.open_member_view(guild, cx),
            "settings" => return self.script_server_settings("members", cx),
            "fill" => self.fill_members_demo(guild),
            "select" => {
                let ids: Vec<Id> = self
                    .listed_members(guild)
                    .iter()
                    .filter_map(|entry| entry["member"]["user"]["id"].as_str()?.parse().ok())
                    .take(3)
                    .collect();
                if let Some(state) = self.members_state_mut() {
                    state.selected_user_ids.extend(ids);
                }
            }
            "list" => self.open_members_list(window, cx),
            _ => return "usage: members-demo <view|settings|fill|select|list>".to_owned(),
        }
        cx.notify();
        format!("members-demo: {what}")
    }

    fn fill_members_demo(&mut self, guild: Id) {
        self.stores.guild_experiments.force(BULK_ACTIONS, guild, 1);
        let me = self.stores.me().map(|me| me.id);
        if let Some(known) = self
            .stores
            .guilds
            .iter_mut()
            .find(|known| known.id == guild)
        {
            known.owner_id = me;
        }
        for (position, (id, name, color)) in ROLES.into_iter().enumerate() {
            self.stores.dispatch(
                "GUILD_ROLE_CREATE",
                &json!({"guild_id": guild.to_string(), "role": {
                    "id": id.to_string(), "name": name, "color": color,
                    "position": 500 + position, "permissions": "0"
                }}),
            );
        }
        let now = chrono::Utc::now();
        let members: Vec<Value> = PEOPLE
            .iter()
            .enumerate()
            .map(|(at, row)| person(at, row, now))
            .collect();
        self.fetched.insert(
            format!("{MEMBERS_PREFIX}{guild}"),
            json!({"ok": true, "status": 200, "body": {
                "members": members, "total_result_count": members.len()
            }}),
        );
        if let Some(state) = self.members_state_mut() {
            state.loading = false;
        }
    }
}
