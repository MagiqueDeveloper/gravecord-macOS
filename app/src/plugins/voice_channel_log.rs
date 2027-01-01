//! VoiceChannelLog (`src/equicordplugins/voiceChannelLog`, GPL-3.0-or-later): what is written down of the call this
//! account is in, and the texts of the list. Kept until the app closes.

/// A channel's list drops its oldest entries past this many.
pub(crate) const MAX_ENTRIES: usize = 500;
/// The others' voice states that arrive with this account's own join are not joins.
const OWN_JOIN_MS: i64 = 5000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    Join,
    Leave,
    /// Moved out of the channel of the entry.
    MovedAway,
    /// Moved into it.
    MovedHere,
    ServerMute(bool),
    ServerDeafen(bool),
    Video(bool),
    Stream(bool),
    Activity(bool),
    Soundboard,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VoiceStateSnapshot {
    pub user_id: u64,
    pub channel_id: Option<u64>,
    pub server_mute: bool,
    pub server_deaf: bool,
    pub self_video: bool,
    pub self_stream: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogEntry {
    pub timestamp_ms: i64,
    pub user_id: u64,
    pub kind: EventKind,
    /// The application of an activity.
    pub app: Option<String>,
    pub sound: Option<String>,
    /// The soundboard sound's emoji: its id when it is a server's, and its name or characters.
    pub emoji: Option<(Option<u64>, String)>,
}

impl LogEntry {
    pub(crate) fn new(timestamp_ms: i64, user_id: u64, kind: EventKind) -> Self {
        Self {
            timestamp_ms,
            user_id,
            kind,
            app: None,
            sound: None,
            emoji: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LogFilters {
    pub join_leave: bool,
    pub soundboard: bool,
    pub mute_deafen: bool,
    pub video: bool,
    pub stream: bool,
    pub activity: bool,
    pub ignore_blocked: bool,
}

impl LogFilters {
    pub(crate) fn allows(self, kind: EventKind) -> bool {
        match kind {
            EventKind::Join | EventKind::Leave | EventKind::MovedAway | EventKind::MovedHere => {
                self.join_leave
            }
            EventKind::Soundboard => self.soundboard,
            EventKind::ServerMute(_) | EventKind::ServerDeafen(_) => self.mute_deafen,
            EventKind::Video(_) => self.video,
            EventKind::Stream(_) => self.stream,
            EventKind::Activity(_) => self.activity,
        }
    }
}

/// The call this account is in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mine {
    pub channel: Option<u64>,
    /// When the call began (`callStartTime`).
    pub since_ms: Option<i64>,
    /// Who was written down as being in which application's activity (`loggedActivities`).
    activities: Vec<(u64, String)>,
}

impl Mine {
    /// `VOICE_CHANNEL_SELECT`: this account is in `channel` now. The channel and the event to write down; a change of
    /// channel within a call writes nothing.
    pub(crate) fn select(&mut self, channel: Option<u64>, now_ms: i64) -> Option<(u64, EventKind)> {
        let before = std::mem::replace(&mut self.channel, channel);
        match (before, channel) {
            (None, Some(channel)) => {
                self.since_ms = Some(now_ms);
                Some((channel, EventKind::Join))
            }
            (Some(before), None) => {
                *self = Self::default();
                Some((before, EventKind::Leave))
            }
            _ => None,
        }
    }

    /// `VOICE_STATE_UPDATES` of somebody else: the channel and the event of each entry.
    pub(crate) fn voice_state(
        &self,
        before: Option<&VoiceStateSnapshot>,
        after: &VoiceStateSnapshot,
        now_ms: i64,
    ) -> Vec<(u64, EventKind)> {
        let Some(mine) = self.channel else {
            return Vec::new();
        };
        let old = before.and_then(|before| before.channel_id);
        let new = after.channel_id;
        let mut out = Vec::new();
        match (old, new) {
            (None, Some(channel)) if channel == mine => {
                let with_me = self
                    .since_ms
                    .is_some_and(|since| now_ms - since < OWN_JOIN_MS);
                if !with_me {
                    out.push((channel, EventKind::Join));
                }
            }
            (Some(channel), None) if channel == mine => out.push((channel, EventKind::Leave)),
            (Some(from), Some(to)) if from != to => {
                if from == mine {
                    out.push((from, EventKind::MovedAway));
                }
                if to == mine {
                    out.push((to, EventKind::MovedHere));
                }
            }
            _ => {}
        }
        let (Some(before), Some(channel)) = (before.filter(|_| old.is_some()), new) else {
            return out;
        };
        if channel != mine && old != Some(mine) {
            return out;
        }
        for (was, is, kind) in [
            (
                before.server_mute,
                after.server_mute,
                EventKind::ServerMute(after.server_mute),
            ),
            (
                before.server_deaf,
                after.server_deaf,
                EventKind::ServerDeafen(after.server_deaf),
            ),
            (
                before.self_video,
                after.self_video,
                EventKind::Video(after.self_video),
            ),
            (
                before.self_stream,
                after.self_stream,
                EventKind::Stream(after.self_stream),
            ),
        ] {
            if was != is {
                out.push((channel, kind));
            }
        }
        out
    }

    /// `EMBEDDED_ACTIVITY_UPDATE_V2`: who began and who stopped `app` in `channel`, where `people` are in it now.
    /// Whoever `skip` names is not written down.
    pub(crate) fn activity(
        &mut self,
        channel: u64,
        app: &str,
        people: &[u64],
        skip: impl Fn(u64) -> bool,
    ) -> Vec<(u64, EventKind)> {
        if self.channel != Some(channel) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for user in people {
            let known = self
                .activities
                .iter()
                .any(|(id, known)| id == user && known == app);
            if !known && !skip(*user) {
                self.activities.push((*user, app.to_owned()));
                out.push((*user, EventKind::Activity(true)));
            }
        }
        self.activities.retain(|(user, known)| {
            let stopped = known == app && !people.contains(user);
            if stopped {
                out.push((*user, EventKind::Activity(false)));
            }
            !stopped
        });
        out
    }
}

/// Oldest first, as the list is read.
pub(crate) fn append(history: &mut Vec<LogEntry>, entry: LogEntry) {
    if history.len() >= MAX_ENTRIES {
        history.drain(..=history.len() - MAX_ENTRIES);
    }
    history.push(entry);
}

/// `getEventDescription`; `app` is the activity's name.
pub(crate) fn describe(kind: EventKind, app: &str) -> String {
    match kind {
        EventKind::Join => dc_intl::tr("Joined the channel"),
        EventKind::Leave => dc_intl::tr("Left the channel"),
        EventKind::MovedAway => dc_intl::tr("Moved to another channel"),
        EventKind::MovedHere => dc_intl::tr("Moved from another channel"),
        EventKind::ServerMute(true) => dc_intl::tr("Server muted"),
        EventKind::ServerMute(false) => dc_intl::tr("Server unmuted"),
        EventKind::ServerDeafen(true) => dc_intl::tr("Server deafened"),
        EventKind::ServerDeafen(false) => dc_intl::tr("Server undeafened"),
        EventKind::Video(true) => dc_intl::tr("Turned on camera"),
        EventKind::Video(false) => dc_intl::tr("Turned off camera"),
        EventKind::Stream(true) => dc_intl::tr("Started screensharing"),
        EventKind::Stream(false) => dc_intl::tr("Stopped screensharing"),
        EventKind::Soundboard => dc_intl::tr("Played a soundboard sound"),
        EventKind::Activity(true) => return dc_intl::msg!("plugin.voice-channel-log.started", app = app),
        EventKind::Activity(false) => return dc_intl::msg!("plugin.voice-channel-log.stopped", app = app),
    }
    .to_owned()
}

/// `formatElapsedTime`.
pub(crate) fn elapsed(since_ms: Option<i64>, event_ms: i64) -> Option<String> {
    let minutes = event_ms
        .checked_sub(since_ms?)
        .filter(|elapsed| *elapsed >= 0)?
        / 60_000;
    Some(match (minutes / 60, minutes % 60) {
        (0, 0) => dc_intl::tr("start of call").to_owned(),
        (0, minutes) => dc_intl::msg!("plugin.voice-channel-log.m-into-the-call", minutes = minutes),
        (hours, minutes) => dc_intl::msg!("plugin.voice-channel-log.h-m-into-the-call", hours = hours, minutes = minutes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(channel: Option<u64>) -> VoiceStateSnapshot {
        VoiceStateSnapshot {
            user_id: 1,
            channel_id: channel,
            ..VoiceStateSnapshot::default()
        }
    }

    #[test]
    fn only_the_call_this_account_is_in_is_written_down() {
        let mut mine = Mine::default();
        let (here, there) = (state(Some(10)), state(Some(20)));
        assert_eq!(mine.voice_state(None, &here, 0), vec![]);
        assert_eq!(mine.select(Some(10), 1000), Some((10, EventKind::Join)));
        assert_eq!(mine.select(Some(10), 1001), None);
        // The states that arrive with this account's own join are not joins.
        assert_eq!(mine.voice_state(None, &here, 2000), vec![]);
        assert_eq!(
            mine.voice_state(None, &here, 6000),
            vec![(10, EventKind::Join)]
        );
        assert_eq!(mine.voice_state(None, &there, 6000), vec![]);
        assert_eq!(
            mine.voice_state(Some(&here), &state(None), 6000),
            vec![(10, EventKind::Leave)]
        );
        assert_eq!(
            mine.voice_state(Some(&here), &there, 6000),
            vec![(10, EventKind::MovedAway)]
        );
        assert_eq!(
            mine.voice_state(Some(&there), &here, 6000),
            vec![(10, EventKind::MovedHere)]
        );
        // Another channel within the call: nothing, and the call goes on.
        assert_eq!(mine.select(Some(20), 7000), None);
        assert_eq!(mine.since_ms, Some(1000));
        assert_eq!(mine.select(None, 8000), Some((20, EventKind::Leave)));
        assert_eq!(mine, Mine::default());
    }

    #[test]
    fn server_mutes_cameras_and_streams_are_written_down() {
        let mut mine = Mine::default();
        mine.select(Some(10), 0);
        let before = state(Some(10));
        let after = VoiceStateSnapshot {
            server_mute: true,
            server_deaf: true,
            self_video: true,
            self_stream: true,
            ..before.clone()
        };
        let kinds = |from: &VoiceStateSnapshot, to: &VoiceStateSnapshot| -> Vec<String> {
            mine.voice_state(Some(from), to, 9000)
                .into_iter()
                .map(|(_, kind)| describe(kind, ""))
                .collect()
        };
        assert_eq!(
            kinds(&before, &after),
            [
                "Server muted",
                "Server deafened",
                "Turned on camera",
                "Started screensharing"
            ]
        );
        assert_eq!(kinds(&after, &before).len(), 4);
        assert!(kinds(&before, &before).is_empty());
        let filters = LogFilters {
            stream: true,
            ..LogFilters::default()
        };
        assert!(filters.allows(EventKind::Stream(true)));
        assert!(!filters.allows(EventKind::Join));
    }

    #[test]
    fn an_activity_is_written_down_once_for_each_person() {
        let mut mine = Mine::default();
        assert_eq!(mine.activity(10, "7", &[1], |_| false), vec![]);
        mine.select(Some(10), 0);
        assert_eq!(
            mine.activity(10, "7", &[1, 2, 3], |user| user == 3),
            vec![
                (1, EventKind::Activity(true)),
                (2, EventKind::Activity(true))
            ]
        );
        assert_eq!(
            mine.activity(10, "7", &[2], |_| false),
            vec![(1, EventKind::Activity(false))]
        );
        assert_eq!(mine.activity(20, "7", &[], |_| false), vec![]);
        assert_eq!(describe(EventKind::Activity(true), "Chess"), "Started Chess");
    }

    #[test]
    fn the_list_is_oldest_first_and_bounded() {
        let mut list = Vec::new();
        for n in 0..MAX_ENTRIES as i64 + 3 {
            append(&mut list, LogEntry::new(n, 1, EventKind::Join));
        }
        assert_eq!(list.len(), MAX_ENTRIES);
        assert_eq!(list[0].timestamp_ms, 3);
        assert_eq!(elapsed(Some(0), 59_999).as_deref(), Some("start of call"));
        assert_eq!(elapsed(Some(0), 120_000).as_deref(), Some("2m into the call"));
        assert_eq!(
            elapsed(Some(0), 3_900_000).as_deref(),
            Some("1h 5m into the call")
        );
        assert_eq!(elapsed(Some(5), 0), None);
        assert_eq!(elapsed(None, 0), None);
    }
}
