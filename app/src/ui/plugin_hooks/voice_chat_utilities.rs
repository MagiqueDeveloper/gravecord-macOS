//! VoiceChatUtilities (`src/equicordplugins/voiceChatUtils`, GPL-3.0-or-later):
//! adds Voice Tools to guild voice/stage channel menus to mention, mute, deafen, disconnect, or move all users. The
//! row stands before the last group of the menu, and its "Move all" opens the list of the other channels.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row, SubRow, Target};
use crate::net::Request;
use crate::plugins::State;
use dc_state::permissions::VIEW_CHANNEL;
use dc_state::{Channel, ChannelKind, Id};
use gpui::Context;
use serde_json::{Value, json};
use std::time::Duration;

const ID: &str = "VoiceChatUtilities";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) struct Pacing {
    pub wait_after: usize,
    pub wait_ms: u64,
}

pub(super) fn read_in(state: &State) -> Option<Pacing> {
    if !state.is_on(ID) {
        return None;
    }
    let wait_after = state
        .value(ID, "waitAfter")
        .as_f64()
        .map_or(5, |v| (v.round() as usize).max(1));
    let wait_ms = state
        .value(ID, "waitSeconds")
        .as_f64()
        .map_or(2000, |v| ((v.max(0.1) * 1000.0).round()) as u64);
    Some(Pacing {
        wait_after,
        wait_ms,
    })
}

pub(in crate::ui) fn pacing() -> Option<Pacing> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(read_in)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum BulkOp {
    Mention,
    Disconnect,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

pub(in crate::ui) fn bulk_actions_list() -> [(BulkOp, &'static str); 6] {
    [
        (BulkOp::Mention, dc_intl::tr("Mention all Users")),
        (BulkOp::Disconnect, dc_intl::tr("Disconnect all")),
        (BulkOp::Mute, dc_intl::tr("Mute all")),
        (BulkOp::Unmute, dc_intl::tr("Unmute all")),
        (BulkOp::Deafen, dc_intl::tr("Deafen all")),
        (BulkOp::Undeafen, dc_intl::tr("Undeafen all")),
    ]
}

impl Root {
    pub(in crate::ui) fn with_voice_chat_utilities_row(
        &self,
        mut items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        if pacing().is_none() {
            return items;
        }
        let Target::Channel(channel_id) = target else {
            return items;
        };
        let Some(guild_id) = self.guild_of_channel(channel_id) else {
            return items;
        };
        let Some(known) = self.stores.guild(guild_id) else {
            return items;
        };
        let Some(ch) = known.channels.iter().find(|c| c.id == channel_id) else {
            return items;
        };
        if !matches!(ch.kind, ChannelKind::Voice | ChannelKind::Other(13)) {
            return items;
        }
        if self.stores.voice_members(guild_id, channel_id).is_empty() {
            return items;
        }
        let row = Entry::Row(Row::new(Act::PluginVoiceTools, dc_intl::tr("Voice Tools")).caret());
        // `children.splice(-1, 0, item)`: before the last group, a separator between them.
        match items
            .iter()
            .rposition(|entry| matches!(entry, Entry::Separator))
        {
            Some(at) => {
                items.insert(at, row);
                items.insert(at, Entry::Separator);
            }
            None => {
                items.insert(0, Entry::Separator);
                items.insert(0, row);
            }
        }
        items
    }

    /// `GuildChannelStore.getChannels(guild).VOCAL` without this channel: the voice and stage channels you may see, in
    /// the order of the channel list.
    fn voice_tools_destinations(&self, channel: Id) -> Vec<&Channel> {
        let Some(guild) = self
            .guild_of_channel(channel)
            .and_then(|guild| self.stores.guild(guild))
        else {
            return Vec::new();
        };
        let mut found: Vec<&Channel> = guild
            .channels
            .iter()
            .filter(|other| {
                other.id != channel
                    && matches!(other.kind, ChannelKind::Voice | ChannelKind::Other(13))
                    && self.can_in_channel(other, VIEW_CHANNEL)
            })
            .collect();
        found.sort_by_key(|other| {
            let category = other
                .parent_id
                .and_then(|parent| guild.channels.iter().find(|channel| channel.id == parent))
                .map(|category| (category.position, category.id));
            (category, other.position, other.id)
        });
        found
    }

    /// The list "Move all" opens.
    pub(in crate::ui) fn voice_tools_move_rows(&self, target: Target) -> Vec<SubRow> {
        let Target::Channel(channel) = target else {
            return Vec::new();
        };
        self.voice_tools_destinations(channel)
            .into_iter()
            .map(|other| SubRow {
                label: other.name.clone(),
                id: other.id,
                ..SubRow::default()
            })
            .collect()
    }

    pub(in crate::ui) fn voice_tools_move(
        &mut self,
        target: Target,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let (Some(cfg), Target::Channel(channel)) = (pacing(), target) else {
            return;
        };
        let destination = self
            .voice_tools_destinations(channel)
            .get(index)
            .map(|other| other.id);
        if let (Some(destination), Some(guild)) = (destination, self.guild_of_channel(channel)) {
            self.dispatch_voice_patch(
                guild,
                channel,
                json!({ "channel_id": destination.to_string() }),
                true,
                cfg,
                cx,
            );
        }
    }

    pub(in crate::ui) fn voice_tools_sub_rows(&self, target: Target) -> Vec<SubRow> {
        if pacing().is_none() {
            return Vec::new();
        }
        let Target::Channel(channel_id) = target else {
            return Vec::new();
        };
        let mut rows: Vec<SubRow> = bulk_actions_list()
            .iter()
            .map(|(_, label)| SubRow {
                label: (*label).to_owned(),
                ..SubRow::default()
            })
            .collect();
        rows.push(SubRow {
            label: dc_intl::tr("Move all").to_owned(),
            caret: true,
            disabled: self.voice_tools_destinations(channel_id).is_empty(),
            ..SubRow::default()
        });
        rows
    }

    pub(in crate::ui) fn voice_tools_run(
        &mut self,
        target: Target,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(cfg) = pacing() else {
            return;
        };
        let Target::Channel(channel_id) = target else {
            return;
        };
        let Some(guild_id) = self.guild_of_channel(channel_id) else {
            return;
        };
        let ops = bulk_actions_list();
        if index < ops.len() {
            match ops[index].0 {
                BulkOp::Mention => {
                    let me = self.stores.current_user.as_ref().map(|u| u.id);
                    let mut mentions = Vec::new();
                    for st in self.stores.voice_members(guild_id, channel_id) {
                        if Some(st.user_id) != me {
                            let tag = format!("<@{}>", st.user_id);
                            if !mentions.contains(&tag) {
                                mentions.push(tag);
                            }
                        }
                    }
                    if !mentions.is_empty() {
                        let text = format!("{} ", mentions.join(" "));
                        self.composer
                            .update(cx, |editor, cx| editor.insert(&text, cx));
                        cx.notify();
                    }
                }
                BulkOp::Disconnect => {
                    self.dispatch_voice_patch(
                        guild_id,
                        channel_id,
                        json!({ "channel_id": null }),
                        false,
                        cfg,
                        cx,
                    );
                }
                BulkOp::Mute => {
                    self.dispatch_voice_patch(
                        guild_id,
                        channel_id,
                        json!({ "mute": true }),
                        false,
                        cfg,
                        cx,
                    );
                }
                BulkOp::Unmute => {
                    self.dispatch_voice_patch(
                        guild_id,
                        channel_id,
                        json!({ "mute": false }),
                        false,
                        cfg,
                        cx,
                    );
                }
                BulkOp::Deafen => {
                    self.dispatch_voice_patch(
                        guild_id,
                        channel_id,
                        json!({ "deaf": true }),
                        false,
                        cfg,
                        cx,
                    );
                }
                BulkOp::Undeafen => {
                    self.dispatch_voice_patch(
                        guild_id,
                        channel_id,
                        json!({ "deaf": false }),
                        false,
                        cfg,
                        cx,
                    );
                }
            }
        }
    }

    fn dispatch_voice_patch(
        &mut self,
        guild_id: Id,
        channel_id: Id,
        body: Value,
        include_self: bool,
        cfg: Pacing,
        cx: &mut Context<Self>,
    ) {
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let users: Vec<Id> = self
            .stores
            .voice_members(guild_id, channel_id)
            .into_iter()
            .filter(|st| include_self || Some(st.user_id) != me)
            .map(|st| st.user_id)
            .collect();
        if users.is_empty() {
            return;
        }
        let requests = self.requests.clone();
        cx.spawn(async move |_, cx| {
            for (i, uid) in users.into_iter().enumerate() {
                let _ = requests.send(Request::Rest {
                    key: None,
                    method: reqwest::Method::PATCH,
                    route: format!("/guilds/{guild_id}/members/{uid}"),
                    body: Some(body.clone()),
                });
                if (i + 1) % cfg.wait_after == 0 {
                    cx.background_executor()
                        .timer(Duration::from_millis(cfg.wait_ms))
                        .await;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn off_state_and_pacing_settings() {
        let mut state = State::default();
        assert_eq!(read_in(&state), None);
        state.set_enabled(ID, true);
        let cfg = read_in(&state).unwrap();
        assert_eq!(cfg.wait_after, 5);
        assert_eq!(cfg.wait_ms, 2000);

        state.set_value(ID, "waitAfter", &json!(10));
        state.set_value(ID, "waitSeconds", &json!(1.5));
        let updated = read_in(&state).unwrap();
        assert_eq!(updated.wait_after, 10);
        assert_eq!(updated.wait_ms, 1500);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::super::test_root;
    use super::*;
    use serde_json::json;

    /// The row stands before the last group, and the other channels are a list of their own under "Move all".
    #[test]
    fn move_all_opens_a_list_of_the_other_voice_channels() {
        test_root::run(ID, |root, _| {
            let target = Target::Channel(42);
            let menu = || {
                vec![
                    Entry::Row(Row::new(Act::MarkRead, "first")),
                    Entry::Separator,
                    Entry::Row(Row::new(Act::CopyId, "last")),
                ]
            };
            assert_eq!(root.with_voice_chat_utilities_row(menu(), target).len(), 3);
            root.stores.dispatch(
                "VOICE_STATE_UPDATE",
                &json!({"guild_id": "40", "channel_id": "42", "user_id": "20", "session_id": "v"}),
            );
            let labels: Vec<String> = root
                .with_voice_chat_utilities_row(menu(), target)
                .into_iter()
                .map(|entry| match entry {
                    Entry::Row(row) => row.label,
                    _ => "-".to_owned(),
                })
                .collect();
            assert_eq!(labels, ["first", "-", "Voice Tools", "-", "last"]);
            let rows = root.voice_tools_sub_rows(target);
            assert_eq!(rows.len(), 7);
            assert_eq!(rows[6].label, "Move all");
            assert!(rows[6].caret && !rows[6].disabled);
            let channels: Vec<String> = root
                .voice_tools_move_rows(target)
                .into_iter()
                .map(|row| row.label)
                .collect();
            assert_eq!(channels, ["music"]);
        });
    }
}
