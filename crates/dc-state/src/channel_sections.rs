//! The two sections a server with opt-in channels adds to its channel list (module 791513): "Suggested"
//! (`recentsCategory`, class `ed`) above the uncategorized channels, and the voice channels nobody opted in to
//! (`voiceChannelsCategory`, class `ec`) below the last category. Both hold only channels the account does not
//! follow; a followed or pinned one keeps its place in the list.

use crate::read_state::snowflake_ms;
use crate::{Channel, ChannelKind, Guild, Id, Stores, permissions, thread_list, unread};
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};

const DAY_MS: u64 = 86_400_000;
/// `take(5)` of `ed.getShownChannelIds`.
const SUGGESTED_SHOWN: usize = 5;
/// `eN`: a new channel is suggested while it is one of the two newest.
const NEWEST_SUGGESTED: usize = 2;
/// `eS`: with no more new channels than this, each is always shown.
const NEW_ALWAYS_SHOWN: usize = 2;
/// `IS_GUILD_RESOURCE_CHANNEL` (module 746080).
const RESOURCE_CHANNEL: u64 = 128;

/// What the sections depend on besides the stores.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// The open channel or thread (`SelectedChannelStore.getChannelId`).
    pub selected: Option<Id>,
    /// The voice channel this client is in (`getVoiceChannelId`).
    pub call: Option<Id>,
    /// `ChannelListVoiceCategoryStore.isVoiceCategoryCollapsed` (module 551851).
    pub voice_collapsed: bool,
    /// `hideResourceChannels` (module 473529): the server guide lists the resource channels.
    pub hide_resources: bool,
    /// `isFullServerPreview`: the server is viewed as a new member, who has no recents.
    pub new_member_preview: bool,
    pub now: DateTime<Utc>,
}

/// The rows of both sections, in the order they show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sections {
    pub suggested: Vec<Id>,
    /// Voice and Stage channels, each run of them after the category it belongs to.
    pub voice: Vec<Id>,
    /// Collapsing the voice section keeps some of its channels out (`getHiddenChannelIds`).
    pub voice_hidden: bool,
}

impl Sections {
    /// Whether the voice section is there at all: its button shows with rows, or with only hidden ones.
    pub fn has_voice(&self) -> bool {
        !self.voice.is_empty() || self.voice_hidden
    }

    pub fn is_empty(&self) -> bool {
        self.suggested.is_empty() && !self.has_voice()
    }
}

/// `isGuildVocal`: a voice or a Stage channel.
fn vocal(channel: &Channel) -> bool {
    matches!(channel.kind, ChannelKind::Voice | ChannelKind::Other(13))
}

/// `hasRecentlyVisitedAndRead` (module 218461): the last message read there is less than three days old, and newer
/// than the last time the server's recents were cleared.
pub(crate) fn recently_visited(stores: &Stores, channel: Id, dismissed_ms: u64, now_ms: u64) -> bool {
    stores
        .read_states
        .latest
        .get(&channel)
        .is_some_and(|latest| *latest != 0)
        && stores
            .read_states
            .tracked_ack(channel)
            .map(snowflake_ms)
            .is_some_and(|acked| {
                acked > now_ms.saturating_sub(3 * DAY_MS) && acked > dismissed_ms
            })
}

/// `getMentionCount` under `canHaveMentions` (module 218461): with opt-in on, a channel silent for seven days has no
/// mentions.
fn mentioned(stores: &Stores, channel: Id, now_ms: u64) -> bool {
    stores.read_states.mentions(channel) > 0
        && stores
            .read_states
            .latest
            .get(&channel)
            .is_some_and(|latest| snowflake_ms(*latest) >= now_ms.saturating_sub(7 * DAY_MS))
}

/// What the joined threads of one channel say about it.
#[derive(Clone, Copy, Default)]
struct ThreadFacts {
    mentioned: bool,
    /// One is mentioned, unread, or read lately.
    active: bool,
}

/// `getActiveJoinedRelevantThreadsForGuild` (module 863005), folded to what `eN` and `eS` ask of each parent.
fn thread_facts(
    stores: &Stores,
    guild: &Guild,
    view: &View,
    dismissed_ms: u64,
    now_ms: u64,
) -> HashMap<Id, ThreadFacts> {
    let mut parents: HashMap<Id, ThreadFacts> = HashMap::new();
    let joined = guild.joined_snowflake();
    for thread in guild.threads.iter().filter(|t| t.joined && !t.archived) {
        let mentioned = mentioned(stores, thread.id, now_ms);
        let has_unread = stores.read_states.is_unread(thread.id, joined);
        let standing = thread_list::Standing {
            has_unread,
            mentions: u64::from(mentioned),
            in_voice: view.call == Some(thread.id),
        };
        if !thread.is_relevant(standing, view.now) {
            continue;
        }
        let facts = parents.entry(thread.parent_id).or_default();
        facts.mentioned |= mentioned;
        facts.active |= mentioned
            || has_unread
            || recently_visited(stores, thread.id, dismissed_ms, now_ms);
    }
    parents
}

impl Stores {
    /// When the recents of `guild` were last cleared, in Unix milliseconds; 0 for never.
    pub fn guild_recents_dismissed_at(&self, guild: Id) -> u64 {
        dc_proto::settings::guild_recents_dismissed_at(&self.settings_raw, guild)
    }

    /// `DD` of module 406997 with its `BULK_CLEAR_RECENTS`: the recents of `guild` are cleared as of `now_ms`, and
    /// `channels` are no longer new. The patch for the settings, empty until they have arrived.
    pub fn dismiss_guild_recents(&mut self, guild: Id, channels: &[Id], now_ms: u64) -> String {
        let new = self
            .new_channels
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(known) = new.get_mut(&guild) {
            known.retain(|id| !channels.contains(id));
            if known.is_empty() {
                new.remove(&guild);
            }
        }
        if !self.settings_loaded {
            return String::new();
        }
        let (patch, updated) =
            dc_proto::settings::dismiss_guild_recents(&self.settings_raw, guild, now_ms);
        self.settings_raw = updated;
        patch
    }

    /// `CHANNEL_CREATE` of `NewChannelsStore`: a channel made while this client runs is new, unless it is vocal.
    pub(crate) fn note_new_channel(&mut self, guild: Id, channel: &Channel) {
        if !vocal(channel) {
            self.new_channels
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(guild)
                .or_default()
                .insert(channel.id);
        }
    }

    /// `getNewChannelIds` (module 454058), newest first: the channels made in the last week, since the account joined
    /// and since the recents were cleared, that it never read. Worked out when first asked for and kept for the
    /// session, so a channel opened meanwhile stays; following one takes it out.
    pub fn new_channels(&self, guild: &Guild, now_ms: u64) -> Vec<Id> {
        if !guild.has_feature("COMMUNITY") {
            return Vec::new();
        }
        let mut known = self
            .new_channels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let new = known.entry(guild.id).or_insert_with(|| {
            let since = now_ms
                .saturating_sub(7 * DAY_MS)
                .max(self.guild_recents_dismissed_at(guild.id))
                .max(snowflake_ms(guild.joined_snowflake()));
            guild
                .channels
                .iter()
                .filter(|channel| !vocal(channel) && channel.kind != ChannelKind::Category)
                .filter(|channel| {
                    snowflake_ms(channel.id) > since
                        && self.read_states.tracked_ack(channel.id).is_none()
                })
                .map(|channel| channel.id)
                .collect::<HashSet<Id>>()
        });
        if new.is_empty() {
            return Vec::new();
        }
        new.retain(|id| {
            guild
                .channels
                .iter()
                .find(|channel| channel.id == *id)
                .is_some_and(|channel| !unread::opted_in(self, guild, channel))
        });
        let mut ids: Vec<Id> = guild
            .channels
            .iter()
            .filter(|channel| new.contains(&channel.id) && unread::allowed_age(self, guild, channel))
            .map(|channel| channel.id)
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids
    }

    /// The sections of `guild`, or `None` where channels are not opt-in (module 395504).
    pub fn channel_sections(&self, guild: &Guild, view: &View) -> Option<Sections> {
        if !unread::opt_in_enabled(self, guild) {
            return None;
        }
        let now_ms = view.now.timestamp_millis().max(0) as u64;
        let dismissed_ms = self.guild_recents_dismissed_at(guild.id);
        let new = self.new_channels(guild, now_ms);
        let threads = thread_facts(self, guild, view, dismissed_ms, now_ms);
        let occupied: HashSet<Id> = self
            .voice_states
            .get(&guild.id)
            .into_iter()
            .flatten()
            .map(|state| state.channel_id)
            .chain(view.call)
            .collect();
        let selected_parent = view.selected.and_then(|selected| {
            guild
                .threads
                .iter()
                .find(|thread| thread.id == selected)
                .map(|thread| thread.parent_id)
        });
        let settings = self.guild_settings.guilds.get(&guild.id);
        let muted = |id: Id| {
            settings.and_then(|s| s.channels.get(&id)).is_some_and(|s| {
                crate::guild_settings::mute_active(s.muted, s.mute_end, view.now)
            })
        };
        let rights = self.me().map(|me| permissions::Rights::of(guild, me));
        let viewable = |channel: &Channel| {
            !channel.is_obfuscated()
                && rights
                    .as_ref()
                    .is_none_or(|rights| rights.can(channel, permissions::VIEW_CHANNEL))
        };

        // Always shown (`eS`), and the channel.
        let mut suggested: Vec<(bool, &Channel)> = Vec::new();
        let mut voice: Vec<&Channel> = Vec::new();
        let mut parents: HashSet<Id> = HashSet::new();
        for channel in &guild.channels {
            // Categories, server directories (14) and guild spaces are no rows of either section.
            if matches!(channel.kind, ChannelKind::Category | ChannelKind::Other(14))
                || unread::opted_in(self, guild, channel)
                || unread::pinned(self, guild.id, channel.id)
                || !viewable(channel)
            {
                continue;
            }
            let selected =
                view.selected == Some(channel.id) || selected_parent == Some(channel.id);
            let resource = view.hide_resources && channel.flags & RESOURCE_CHANNEL != 0;
            let facts = threads.get(&channel.id).copied().unwrap_or_default();
            let mentioned = mentioned(self, channel.id, now_ms);
            // `eN`.
            let candidate = !resource
                && (!vocal(channel) || (view.voice_collapsed && !occupied.contains(&channel.id)))
                && (selected
                    || mentioned
                    || facts.active
                    || (!muted(channel.id)
                        && !channel.parent_id.is_some_and(muted)
                        && (new.iter().take(NEWEST_SUGGESTED).any(|id| *id == channel.id)
                            || recently_visited(self, channel.id, dismissed_ms, now_ms))));
            if candidate {
                if !view.new_member_preview {
                    let always = selected
                        || mentioned
                        || facts.mentioned
                        || (new.len() <= NEW_ALWAYS_SHOWN && new.contains(&channel.id));
                    suggested.push((always, channel));
                }
            } else if vocal(channel) && !(resource && view.selected == Some(channel.id)) {
                voice.push(channel);
                parents.extend(channel.parent_id);
            }
        }

        suggested.sort_by_key(|(_, channel)| (channel.position, channel.id));
        let suggested = suggested
            .into_iter()
            .enumerate()
            .filter(|(place, (always, _))| *always || *place < SUGGESTED_SHOWN)
            .map(|(_, (_, channel))| channel.id)
            .collect();

        let total = voice.len();
        voice.retain(|channel| !view.voice_collapsed || occupied.contains(&channel.id));
        let voice_hidden = voice.len() < total;
        let mut rows: Vec<(i64, i64, &Channel)> = Vec::new();
        if !voice.is_empty() {
            let categories: HashMap<Id, &Channel> = guild
                .channels
                .iter()
                .filter(|channel| {
                    channel.kind == ChannelKind::Category && parents.contains(&channel.id)
                })
                .map(|channel| (channel.id, channel))
                .collect();
            rows.extend(voice.into_iter().map(|channel| {
                let category = channel.parent_id.and_then(|parent| categories.get(&parent));
                let place = category.map_or(-1, |category| category.position);
                (place, channel.position, channel)
            }));
            if !view.voice_collapsed {
                rows.extend(
                    categories
                        .into_values()
                        .filter(|category| viewable(category))
                        .filter(|category| !unread::opted_in(self, guild, category))
                        .map(|category| (category.position, -1, category)),
                );
            }
        }
        rows.sort_by_key(|(category, position, channel)| {
            (*category, *position, channel.id)
        });
        // A category with no row of its own after it is left out.
        let is_category = |row: Option<&(i64, i64, &Channel)>| {
            row.is_none_or(|(_, _, channel)| channel.kind == ChannelKind::Category)
        };
        let voice = (0..rows.len())
            .filter(|at| !is_category(rows.get(*at)) || !is_category(rows.get(at + 1)))
            .map(|at| rows[at].2.id)
            .collect();
        Some(Sections {
            suggested,
            voice,
            voice_hidden,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guild_settings::Override;
    use crate::read_state::snowflake_at;
    use chrono::TimeZone;
    use serde_json::{Value, json};

    const GUILD: Id = 100;
    const MINUTE: u64 = 60_000;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap()
    }

    fn now_ms() -> u64 {
        now().timestamp_millis() as u64
    }

    fn ago(ms: u64) -> Id {
        snowflake_at(now_ms() - ms)
    }

    fn view() -> View {
        View {
            selected: None,
            call: None,
            voice_collapsed: true,
            hide_resources: false,
            new_member_preview: false,
            now: now(),
        }
    }

    fn channel(id: Id, kind: u64, parent: Option<Id>, position: i64) -> Value {
        json!({"id": id.to_string(), "type": kind, "name": format!("c{id}"), "position": position,
            "parent_id": parent.map(|id| id.to_string())})
    }

    /// A community joined a year ago with opt-in on: categories 10 (followed) and 20, 30 (not), text channels 21 to
    /// 28 and voice channels 31 to 33 nobody follows, and a followed text and voice channel in category 10.
    fn stores() -> Stores {
        let mut channels = vec![
            channel(10, 4, None, 0),
            channel(20, 4, None, 1),
            channel(30, 4, None, 2),
            channel(11, 0, Some(10), 0),
            channel(12, 2, Some(10), 1),
            channel(31, 2, Some(30), 1),
            channel(32, 2, Some(30), 0),
            channel(33, 13, Some(20), 0),
            channel(34, 2, None, 0),
        ];
        channels.extend((21..=28).map(|id| channel(id, 0, Some(20), id as i64)));
        let mut stores = Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user": {"id": "1", "username": "me"},
                "guilds": [{
                    "id": GUILD.to_string(), "joined_at": "2025-12-20T00:00:00Z",
                    "properties": {"name": "community", "owner_id": "2", "features": ["COMMUNITY"]},
                    "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "1024"}],
                    "channels": channels,
                }],
            }),
        );
        let settings = stores.guild_settings.guilds.entry(GUILD).or_default();
        settings.flags |= 16384;
        settings.channels.insert(
            10,
            Override {
                flags: 4096,
                ..Default::default()
            },
        );
        stores
    }

    fn sections(stores: &Stores, view: &View) -> Sections {
        stores
            .channel_sections(&stores.guilds[0], view)
            .expect("opt-in is on")
    }

    /// `channel` was read `ms` ago, up to its newest message.
    fn read(stores: &mut Stores, channel: Id, ms: u64) {
        stores.read_states.latest.insert(channel, ago(ms));
        stores.read_states.ack_local(channel, ago(ms), false);
    }

    fn mention(stores: &mut Stores, channel: Id, ms: u64) {
        stores.read_states.latest.insert(channel, ago(ms));
        stores
            .read_states
            .states
            .entry(channel)
            .or_default()
            .mention_count = 1;
    }

    fn occupy(stores: &mut Stores, channel: Id) {
        stores.dispatch(
            "VOICE_STATE_UPDATE",
            &json!({"guild_id": GUILD.to_string(), "channel_id": channel.to_string(), "user_id": "7",
                "session_id": "s"}),
        );
    }

    #[test]
    fn a_server_without_opt_in_has_no_sections() {
        let mut stores = stores();
        read(&mut stores, 21, MINUTE);
        stores
            .guild_settings
            .guilds
            .get_mut(&GUILD)
            .unwrap()
            .flags = 0;
        assert_eq!(stores.channel_sections(&stores.guilds[0], &view()), None);
    }

    #[test]
    fn with_every_channel_followed_both_sections_are_empty() {
        let mut stores = stores();
        read(&mut stores, 21, MINUTE);
        mention(&mut stores, 22, MINUTE);
        let settings = stores.guild_settings.guilds.get_mut(&GUILD).unwrap();
        for id in [20, 30, 34] {
            settings.channels.insert(
                id,
                Override {
                    flags: 4096,
                    ..Default::default()
                },
            );
        }
        assert!(sections(&stores, &view()).is_empty());
    }

    #[test]
    fn suggested_takes_open_mentioned_and_lately_read_channels_in_order_of_position() {
        let mut stores = stores();
        assert_eq!(sections(&stores, &view()).suggested, Vec::<Id>::new());
        mention(&mut stores, 25, MINUTE);
        read(&mut stores, 23, MINUTE);
        // Read up to a message of four days ago, and a mention eight days old: neither.
        read(&mut stores, 21, 4 * DAY_MS);
        mention(&mut stores, 22, 8 * DAY_MS);
        // A followed channel stays in its category.
        read(&mut stores, 11, MINUTE);
        let open = View {
            selected: Some(24),
            ..view()
        };
        assert_eq!(sections(&stores, &open).suggested, [23, 24, 25]);
        assert_eq!(sections(&stores, &view()).suggested, [23, 25]);
    }

    #[test]
    fn five_are_shown_and_more_only_when_open_or_mentioned() {
        let mut stores = stores();
        for id in 21..=28 {
            read(&mut stores, id, MINUTE);
        }
        assert_eq!(sections(&stores, &view()).suggested, [21, 22, 23, 24, 25]);
        mention(&mut stores, 28, MINUTE);
        assert_eq!(
            sections(&stores, &view()).suggested,
            [21, 22, 23, 24, 25, 28]
        );
    }

    #[test]
    fn a_suggested_channel_leaves_when_followed_pinned_muted_cleared_or_three_days_old() {
        let mut stores = stores();
        read(&mut stores, 23, MINUTE);
        assert_eq!(sections(&stores, &view()).suggested, [23]);
        let later = View {
            now: now() + chrono::Duration::days(3),
            ..view()
        };
        assert!(sections(&stores, &later).suggested.is_empty());
        for (id, flags, muted) in [
            (23, 4096, false),
            (20, 4096, false),
            (23, 2048, false),
            (23, 0, true),
            (20, 0, true),
        ] {
            let settings = stores.guild_settings.guilds.get_mut(&GUILD).unwrap();
            settings.channels.insert(
                id,
                Override {
                    flags,
                    muted,
                    ..Default::default()
                },
            );
            assert!(sections(&stores, &view()).suggested.is_empty(), "{id} {flags}");
            stores
                .guild_settings
                .guilds
                .get_mut(&GUILD)
                .unwrap()
                .channels
                .remove(&id);
        }
        assert_eq!(sections(&stores, &view()).suggested, [23]);
        stores.settings_loaded = true;
        assert!(!stores.dismiss_guild_recents(GUILD, &[23], now_ms()).is_empty());
        assert_eq!(stores.guild_recents_dismissed_at(GUILD), now_ms());
        assert!(sections(&stores, &view()).suggested.is_empty());
    }

    #[test]
    fn a_channel_with_an_active_thread_is_suggested() {
        let mut stores = stores();
        stores.dispatch(
            "THREAD_CREATE",
            &json!({"id": ago(2 * MINUTE).to_string(), "guild_id": GUILD.to_string(), "parent_id": "24",
                "type": 11, "name": "talk", "owner_id": "2", "last_message_id": ago(MINUTE).to_string(),
                "thread_metadata": {"archived": false, "locked": false, "auto_archive_duration": 1440},
                "member": {"id": ago(2 * MINUTE).to_string(), "user_id": "1", "flags": 0,
                    "join_timestamp": "2026-12-20T10:00:00Z"}}),
        );
        assert_eq!(sections(&stores, &view()).suggested, [24]);
        let thread = stores.guilds[0].threads[0].id;
        let open = View {
            selected: Some(thread),
            ..view()
        };
        assert_eq!(sections(&stores, &open).suggested, [24]);
    }

    #[test]
    fn the_two_newest_channels_never_read_are_suggested_until_the_recents_are_cleared() {
        let mut stores = stores();
        let made = [5, 4, 3, 2].map(|hours| ago(hours * 60 * MINUTE));
        let old = ago(8 * DAY_MS);
        for id in made.into_iter().chain([old]) {
            let row = Channel::from_value(&channel(id, 0, Some(20), 50)).unwrap();
            stores.guilds[0].channels.push(row);
        }
        assert_eq!(
            stores.new_channels(&stores.guilds[0], now_ms()),
            [made[3], made[2], made[1], made[0]]
        );
        assert_eq!(sections(&stores, &view()).suggested, [made[2], made[3]]);
        // Opening one leaves it where it is, and brings no third one in.
        stores.read_states.ack_local(made[3], made[3] - 1, false);
        assert_eq!(sections(&stores, &view()).suggested, [made[2], made[3]]);
        stores.settings_loaded = true;
        stores.dismiss_guild_recents(GUILD, &made, now_ms());
        assert!(sections(&stores, &view()).suggested.is_empty());
        // One made later is new again.
        let newest = snowflake_at(now_ms() + MINUTE);
        let mut data = channel(newest, 0, Some(20), 60);
        data["guild_id"] = json!(GUILD.to_string());
        stores.dispatch("CHANNEL_CREATE", &data);
        assert_eq!(sections(&stores, &view()).suggested, [newest]);
    }

    #[test]
    fn the_collapsed_voice_section_keeps_the_channels_with_someone_in_them() {
        let mut stores = stores();
        let empty = sections(&stores, &view());
        assert!(empty.voice.is_empty() && empty.voice_hidden && empty.has_voice());
        occupy(&mut stores, 31);
        let one = sections(&stores, &view());
        assert_eq!(one.voice, [31]);
        assert!(one.voice_hidden);
        // Its own call counts before the voice state arrives.
        let call = View {
            call: Some(33),
            ..view()
        };
        assert_eq!(sections(&stores, &call).voice, [33, 31]);
    }

    #[test]
    fn the_open_voice_section_lists_uncategorized_channels_then_each_category_with_its_own() {
        let stores = stores();
        let open = View {
            voice_collapsed: false,
            ..view()
        };
        let shown = sections(&stores, &open);
        assert_eq!(shown.voice, [34, 20, 33, 30, 32, 31]);
        assert!(!shown.voice_hidden);
    }

    #[test]
    fn a_voice_channel_is_in_one_section_only() {
        let mut stores = stores();
        read(&mut stores, 31, MINUTE);
        // Empty and read lately: suggested while the voice section is collapsed.
        let collapsed = sections(&stores, &view());
        assert_eq!(collapsed.suggested, [31]);
        assert!(!collapsed.voice.contains(&31));
        let open = View {
            voice_collapsed: false,
            ..view()
        };
        let shown = sections(&stores, &open);
        assert!(shown.suggested.is_empty() && shown.voice.contains(&31));
        occupy(&mut stores, 31);
        let joined = sections(&stores, &view());
        assert!(joined.suggested.is_empty() && joined.voice.contains(&31));
    }

    #[test]
    fn channels_the_account_cannot_see_are_in_neither_section() {
        let mut stores = stores();
        mention(&mut stores, 25, MINUTE);
        for channel in &mut stores.guilds[0].channels {
            if matches!(channel.id, 25 | 33) {
                channel.overwrites = vec![permissions::Overwrite {
                    id: GUILD,
                    kind: 0,
                    allow: 0,
                    deny: permissions::VIEW_CHANNEL,
                }];
            }
        }
        let open = View {
            voice_collapsed: false,
            ..view()
        };
        let shown = sections(&stores, &open);
        assert!(shown.suggested.is_empty());
        // The category of the hidden channel has nothing left in the section.
        assert_eq!(shown.voice, [34, 30, 32, 31]);
    }

    #[test]
    fn an_unfollowed_channel_reads_unread_only_while_it_can_be_unread() {
        let mut stores = stores();
        let unread = |stores: &Stores, id: Id| {
            let guild = &stores.guilds[0];
            let row = guild.channels.iter().find(|row| row.id == id).unwrap();
            unread::row_unread(stores, guild, row, now())
        };
        for id in [11, 23] {
            stores.read_states.latest.insert(id, ago(MINUTE));
        }
        assert!(unread(&stores, 11));
        assert!(!unread(&stores, 23));
        stores.read_states.ack_local(23, ago(2 * MINUTE), false);
        assert!(unread(&stores, 23));
        stores.settings_loaded = true;
        stores.dismiss_guild_recents(GUILD, &[23], now_ms());
        assert!(!unread(&stores, 23));
    }
}
