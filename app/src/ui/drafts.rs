//! The composer's per-channel draft (`DraftStore`, `dc_state::draft`). Module 699344's `handleTextareaChange`
//! dispatches `DRAFT_CHANGE` on every change of the open channel's text; module 84046 saves it with `DRAFT_SAVE`
//! through `throttle(saveCurrentText, 500)` while the text changes, and at once (cancelling the throttle) when the box
//! goes away or the window unloads. Opening a channel reads its draft back (`getDraft` in the form's initial state).
//! Sending clears the box, and the save of the empty text deletes the draft (`clearValue` of module 84046).

use super::Root;
use dc_state::draft::{DraftType, PERSIST_KEY};
use dc_state::{Id, Message};
use gpui::{Context, Task};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// `throttle(this.saveCurrentText, 500)`.
pub(super) const SAVE_THROTTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct ComposerDraft {
    replies: PendingReplies,
    /// The channel and user the composer's text belongs to, once synced.
    synced: Option<(Option<Id>, Option<Id>)>,
    /// The text the store last heard of, so caret moves do not count as changes.
    last_text: String,
    /// When the throttled save last ran.
    last_save: Option<Instant>,
    /// The throttle's trailing call.
    pending: Option<Task<()>>,
    /// The channel and user the composer's staged files and sticker belong to, once synced.
    attachments_synced: Option<(Option<Id>, Option<Id>)>,
    /// Staged upload cards saved for channels that are not currently open.
    pending_files_by_channel: HashMap<Id, Vec<super::uploads::Pending>>,
    /// Staged stickers saved for channels that are not currently open.
    staged_stickers_by_channel: HashMap<Id, Id>,
}

/// PendingReplyStore (853145). Only the open channel's reply belongs to the
/// composer. Move the message off the active path while away, including the
/// mention choice. This survives history eviction without cloning messages.
#[derive(Default)]
struct PendingReplies {
    user: Option<Id>,
    parked: HashMap<Id, (Box<Message>, bool)>,
}

impl PendingReplies {
    fn select(
        &mut self,
        active: &mut Option<Message>,
        ping: &mut bool,
        channel: Option<Id>,
        user: Option<Id>,
    ) {
        if self.user.is_some() && self.user != user {
            *active = None;
            *ping = true;
            self.parked.clear();
        }
        self.user = user;
        if active
            .as_ref()
            .is_some_and(|message| Some(message.channel_id) == channel)
        {
            return;
        }
        if let Some(outgoing) = active.take() {
            self.parked
                .insert(outgoing.channel_id, (Box::new(outgoing), *ping));
        }
        *ping = true;
        if let Some((message, mention)) = channel.and_then(|id| self.parked.remove(&id)) {
            *active = Some(*message);
            *ping = mention;
        }
    }

    fn forget(
        &mut self,
        active: &mut Option<Message>,
        ping: &mut bool,
        channel: Id,
        matches: impl Fn(Id) -> bool,
    ) {
        if active
            .as_ref()
            .is_some_and(|m| m.channel_id == channel && matches(m.id))
        {
            *active = None;
            *ping = true;
        }
        if self
            .parked
            .get(&channel)
            .is_some_and(|(m, _)| matches(m.id))
        {
            self.parked.remove(&channel);
        }
    }
}

impl ComposerDraft {
    /// Synchronizes active composer attachments and staged sticker when the open channel or account changes.
    /// Returns `true` when the active channel's attachment state was swapped or reset.
    pub(super) fn sync_attachments(
        &mut self,
        active_files: &mut Vec<super::uploads::Pending>,
        active_sticker: &mut Option<Id>,
        next_channel: Option<Id>,
        next_user: Option<Id>,
    ) -> bool {
        let key = (next_channel, next_user);
        let previous = self.attachments_synced;
        if previous == Some(key) {
            return false;
        }
        self.attachments_synced = Some(key);
        if previous.is_some_and(|(_, was_user)| was_user.is_some() && was_user != next_user) {
            active_files.clear();
            *active_sticker = None;
            self.pending_files_by_channel.clear();
            self.staged_stickers_by_channel.clear();
            return true;
        }
        let changed = if let Some((prev_channel, _)) = previous {
            if prev_channel == next_channel {
                // Account became known on READY after a cached start: keep the composer's staged items.
                return false;
            }
            let outgoing_files = std::mem::take(active_files);
            let outgoing_sticker = active_sticker.take();
            if let Some(prev) = prev_channel {
                if outgoing_files.is_empty() {
                    self.pending_files_by_channel.remove(&prev);
                } else {
                    self.pending_files_by_channel.insert(prev, outgoing_files);
                }
                if let Some(sticker) = outgoing_sticker {
                    self.staged_stickers_by_channel.insert(prev, sticker);
                } else {
                    self.staged_stickers_by_channel.remove(&prev);
                }
            }
            true
        } else {
            false
        };
        if let Some(ch) = next_channel {
            if active_files.is_empty()
                && let Some(saved) = self.pending_files_by_channel.remove(&ch)
            {
                *active_files = saved;
            }
            if active_sticker.is_none()
                && let Some(saved) = self.staged_stickers_by_channel.remove(&ch)
            {
                *active_sticker = Some(saved);
            }
        }
        changed
    }

    pub(super) fn pending_files_for(&self, channel: Id) -> &[super::uploads::Pending] {
        self.pending_files_by_channel
            .get(&channel)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(super) fn pending_files_for_mut(
        &mut self,
        channel: Id,
    ) -> Option<&mut Vec<super::uploads::Pending>> {
        self.pending_files_by_channel.get_mut(&channel)
    }

    pub(super) fn pending_files_entry(
        &mut self,
        channel: Id,
    ) -> &mut Vec<super::uploads::Pending> {
        self.pending_files_by_channel.entry(channel).or_default()
    }

    /// Gives what waits here for `channel` (its reply, files and sticker) to the composer `to` keeps, as the channel's
    /// chat moves between the main one and a view beside it: the stores (853145, 102077's uploads) know channels only.
    pub(super) fn hand_over(&mut self, channel: Id, to: &mut Self) {
        if let Some(reply) = self.replies.parked.remove(&channel) {
            to.replies.user = to.replies.user.or(self.replies.user);
            to.replies.parked.insert(channel, reply);
        }
        let files = self.pending_files_by_channel.remove(&channel);
        let sticker = self.staged_stickers_by_channel.remove(&channel);
        if files.is_none() && sticker.is_none() {
            return;
        }
        if let Some(files) = files {
            to.pending_files_by_channel.insert(channel, files);
        }
        if let Some(sticker) = sticker {
            to.staged_stickers_by_channel.insert(channel, sticker);
        }
        // A composer already on the channel looks again.
        if to
            .attachments_synced
            .is_some_and(|(open, _)| open == Some(channel))
        {
            to.attachments_synced = None;
        }
    }

    #[cfg(feature = "capture")]
    pub(super) fn clear_attachments(&mut self) {
        self.replies = PendingReplies::default();
        self.pending_files_by_channel.clear();
        self.staged_stickers_by_channel.clear();
        self.attachments_synced = None;
    }
}

/// lodash `throttle` with its default leading and trailing edges: `None` saves now, `Some(wait)` waits that long for
/// the trailing save.
pub(super) fn throttle_wait(last_save: Option<Instant>, now: Instant) -> Option<Duration> {
    let elapsed = now.duration_since(last_save?);
    (elapsed < SAVE_THROTTLE).then(|| SAVE_THROTTLE - elapsed)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Root {
    /// Writes the store when it emitted a change.
    pub(super) fn persist_drafts(&mut self) {
        if self.stores.drafts.take_dirty() {
            crate::storage::set(PERSIST_KEY, self.stores.drafts.persisted());
        }
    }

    fn draft_owner(&self) -> Option<Id> {
        match self.composer_draft.synced {
            Some((Some(channel), Some(_))) => Some(channel),
            _ => None,
        }
    }

    /// `saveCurrentText`: `DRAFT_SAVE` of the box's text for the channel it belongs to.
    fn save_current_draft(&mut self, cx: &gpui::App) {
        self.composer_draft.pending = None;
        self.composer_draft.last_save = Some(Instant::now());
        let Some(channel) = self.draft_owner() else {
            return;
        };
        let text = self.composer.read(cx).text().to_owned();
        self.stores
            .drafts
            .save(channel, &text, DraftType::ChannelMessage, None, now_ms());
        self.persist_drafts();
    }

    pub(super) fn sync_channel_reply(&mut self) {
        self.composer_draft.replies.select(
            &mut self.replying,
            &mut self.reply_ping,
            self.channel,
            self.stores.current_user.as_ref().map(|user| user.id),
        );
    }

    pub(super) fn clear_channel_replies(&mut self) {
        self.composer_draft.replies = PendingReplies::default();
        self.replying = None;
        self.reply_ping = true;
    }

    pub(super) fn forget_deleted_reply(&mut self, event: &str, data: &serde_json::Value) {
        let id = |v: &serde_json::Value| v.as_str().and_then(|s| s.parse::<Id>().ok());
        let channel = match event {
            "CHANNEL_DELETE" | "THREAD_DELETE" => id(&data["id"]),
            "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK" => id(&data["channel_id"]),
            _ => return,
        };
        if let Some(channel) = channel {
            let deleted = |target| match event {
                "MESSAGE_DELETE" => id(&data["id"]) == Some(target),
                "MESSAGE_DELETE_BULK" => data["ids"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|value| id(value) == Some(target))),
                _ => true,
            };
            self.composer_draft.replies.forget(
                &mut self.replying,
                &mut self.reply_ping,
                channel,
                deleted,
            );
            // PendingReplyStore (module 853145) is keyed by channel: a view beside the chat has a reply of its own.
            for side in self.side_views_mut() {
                if side.channel == channel
                    && side
                        .draft
                        .replying
                        .as_ref()
                        .is_some_and(|reply| deleted(reply.id))
                {
                    side.draft.replying = None;
                    side.draft.reply_ping = true;
                }
            }
        }
    }

    /// Keep the reply, staged files and sticker with the open channel and account,
    /// including a submit before the first frame after navigation.
    pub(super) fn sync_channel_attachments(&mut self) {
        self.sync_channel_reply();
        let user = self.stores.current_user.as_ref().map(|user| user.id);
        let mut staged = self.sticker_ui.take_staged();
        let changed = self.composer_draft.sync_attachments(
            &mut self.pending_files,
            &mut staged,
            self.channel,
            user,
        );
        self.sticker_ui.set_staged(staged);
        if changed {
            self.modify_attachment = None;
            self.upload_scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        }
    }

    /// Each frame: when the open channel (or the account) changed, the text so far is saved for the channel it was
    /// typed in, and the box shows the new channel's draft.
    pub(super) fn drafts_frame(&mut self, cx: &mut Context<Self>) {
        self.sync_channel_attachments();
        self.end_command_of_other_channel();
        // The text area follows the open channel's permissions as channel, role and member updates change them.
        let disabled = self.composer_disabled();
        if self.composer.read(cx).is_disabled() != disabled {
            self.composer
                .update(cx, |composer, _| composer.set_disabled(disabled));
        }
        let user = self.stores.current_user.as_ref().map(|user| user.id);
        let key = (self.channel, user);
        let previous = self.composer_draft.synced;
        if previous == Some(key) {
            // A change the editor did not report: the send button submits without notifying the editor.
            self.draft_edited(cx);
            return;
        }
        if previous.is_some_and(|(_, was)| was == user) {
            // The box went away for this channel: save at once, cancelling the throttle.
            self.save_current_draft(cx);
        }
        self.composer_draft.synced = Some(key);
        let current = self.composer.read(cx).text().to_owned();
        let same_channel = previous.is_some_and(|(channel, _)| channel == self.channel);
        let text = if same_channel && !current.is_empty() {
            // Only the account became known (READY after a cached start): what was typed stays.
            current
        } else {
            match key {
                (Some(channel), Some(_)) => self
                    .stores
                    .drafts
                    .get_draft(channel, DraftType::ChannelMessage)
                    .to_owned(),
                _ => String::new(),
            }
        };
        self.composer_draft.last_text = text.clone();
        // Another channel's box starts with no history, even when both are empty: module 699344 keys the chat by
        // channel, so its text area mounts a new editor (module 68059), and undo never brings back what was written
        // in the channel left. Only the account becoming known keeps the box as it is.
        let account_became_known = same_channel && previous.is_some_and(|(_, was)| was.is_none());
        if !account_became_known || self.composer.read(cx).text() != text {
            self.composer.update(cx, |editor, cx| {
                editor.set_text(&text);
                cx.notify();
            });
        }
    }

    /// The composer changed: `DRAFT_CHANGE`, then the throttled save.
    pub(super) fn draft_edited(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.draft_owner() else {
            return;
        };
        // Module 699344: a normal box only reports for the selected channel.
        if self.channel != Some(channel) {
            return;
        }
        let text = self.composer.read(cx).text();
        if text == self.composer_draft.last_text {
            return;
        }
        let text = text.to_owned();
        self.stores
            .drafts
            .change(channel, &text, DraftType::ChannelMessage, None, now_ms());
        self.composer_draft.last_text = text;
        match throttle_wait(self.composer_draft.last_save, Instant::now()) {
            None => self.save_current_draft(cx),
            Some(_) if self.composer_draft.pending.is_some() => {}
            Some(wait) => {
                let view = self.view();
                self.composer_draft.pending = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        this.in_view(view, |this| this.save_current_draft(cx));
                    });
                }));
            }
        }
    }

    /// `beforeunload` and unmount: the text is saved at once.
    pub(super) fn flush_draft(&mut self, cx: &gpui::App) {
        if self.draft_owner().is_some() {
            self.save_current_draft(cx);
        }
    }

    /// The box goes away with its chat (`componentWillUnmount` of module 84046): its text is saved at once, and its
    /// reply, files and sticker wait for the channel.
    pub(super) fn leave_draft(&mut self) {
        if let Some(channel) = self.draft_owner() {
            let text = std::mem::take(&mut self.composer_draft.last_text);
            self.composer_draft.synced = None;
            self.composer_draft.pending = None;
            self.stores
                .drafts
                .save(channel, &text, DraftType::ChannelMessage, None, now_ms());
            self.persist_drafts();
        }
        let channel = self.channel.take();
        self.sync_channel_attachments();
        self.channel = channel;
    }

    /// Channels with a draft, newest first (`getRecentlyEditedDrafts`).
    pub(super) fn draft_channels(&self) -> Vec<Id> {
        self.stores
            .drafts
            .get_recently_edited_drafts(DraftType::ChannelMessage)
            .into_iter()
            .filter(|draft| !draft.draft.trim().is_empty())
            .map(|draft| draft.channel)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample_pending(name: &str) -> super::super::uploads::Pending {
        super::super::uploads::Pending::new(PathBuf::from(name)).expect("pending sample")
    }

    fn reply(channel: Id, id: Id) -> Message {
        Message::from_value(&serde_json::json!({
            "id": id.to_string(),
            "channel_id": channel.to_string(),
            "author": { "id": "3", "username": "someone" },
            "timestamp": "2026-12-11T00:00:00.000Z",
            "content": "hi",
            "embeds": []
        }))
        .unwrap()
    }

    #[test]
    fn replies_and_mentions_return_only_to_their_channel() {
        let mut drafts = PendingReplies::default();
        let (mut active, mut ping) = (Some(reply(10, 41)), false);
        drafts.select(&mut active, &mut ping, Some(20), Some(1));
        assert!(active.is_none() && ping);
        active = Some(reply(20, 42));
        drafts.select(&mut active, &mut ping, None, Some(1));
        assert!(active.is_none());
        drafts.select(&mut active, &mut ping, Some(10), Some(1));
        assert_eq!(active.take().unwrap().id, 41);
        assert!(!ping);
        drafts.select(&mut active, &mut ping, Some(20), Some(1));
        assert_eq!(active.as_ref().unwrap().id, 42);
        assert!(ping);
        drafts.select(&mut active, &mut ping, Some(10), Some(1));
        assert!(
            active.is_none(),
            "a sent or cancelled reply must stay cleared"
        );
        drafts.select(&mut active, &mut ping, Some(20), Some(2));
        assert!(active.is_none() && drafts.parked.is_empty());
    }

    #[test]
    fn delete_only_discards_the_matching_active_or_parked_reply() {
        let mut drafts = PendingReplies::default();
        let (mut active, mut ping) = (Some(reply(10, 41)), false);
        drafts.select(&mut active, &mut ping, Some(10), None);
        drafts.select(&mut active, &mut ping, Some(10), Some(1));
        assert!(!ping);
        drafts.select(&mut active, &mut ping, Some(20), Some(1));
        active = Some(reply(20, 42));
        ping = false;
        drafts.forget(&mut active, &mut ping, 10, |id| id == 42);
        assert_eq!(drafts.parked.len(), 1);
        drafts.forget(&mut active, &mut ping, 10, |id| id == 41);
        assert!(active.is_some() && !ping && drafts.parked.is_empty());
        drafts.forget(&mut active, &mut ping, 20, |_| true);
        assert!(active.is_none() && ping);
    }

    #[test]
    fn the_save_throttle_has_a_leading_and_a_trailing_edge() {
        let start = Instant::now();
        assert_eq!(throttle_wait(None, start), None);
        assert_eq!(
            throttle_wait(Some(start), start + Duration::from_millis(200)),
            Some(Duration::from_millis(300))
        );
        assert_eq!(
            throttle_wait(Some(start), start + Duration::from_millis(500)),
            None
        );
    }

    #[test]
    fn attachments_and_stickers_stay_isolated_per_channel() {
        let mut draft = ComposerDraft::default();
        let mut files = Vec::new();
        let mut sticker = None;
        let me = Some(1);
        let dm_a: Id = 10;
        let dm_b: Id = 20;

        assert!(!draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me));
        files.push(sample_pending("clip_a.mp4"));
        sticker = Some(101);

        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), me));
        assert!(files.is_empty());
        assert_eq!(sticker, None);
        assert_eq!(draft.pending_files_for(dm_a).len(), 1);
        assert_eq!(draft.pending_files_for(dm_a)[0].name, "clip_a.mp4");

        files.push(sample_pending("doc_b.pdf"));
        sticker = Some(202);

        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "clip_a.mp4");
        assert_eq!(sticker, Some(101));

        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), me));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "doc_b.pdf");
        assert_eq!(sticker, Some(202));
    }

    #[test]
    fn switching_to_home_hides_and_returning_restores_attachments() {
        let mut draft = ComposerDraft::default();
        let mut files = Vec::new();
        let mut sticker = None;
        let me = Some(1);
        let dm_a: Id = 10;

        draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me);
        files.push(sample_pending("clip_a.mp4"));
        sticker = Some(101);

        assert!(draft.sync_attachments(&mut files, &mut sticker, None, me));
        assert!(files.is_empty());
        assert_eq!(sticker, None);

        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "clip_a.mp4");
        assert_eq!(sticker, Some(101));
    }

    #[test]
    fn account_becoming_known_on_same_channel_keeps_attachments() {
        let mut draft = ComposerDraft::default();
        let mut files = vec![sample_pending("clip_a.mp4")];
        let mut sticker = Some(101);
        let dm_a: Id = 10;

        assert!(!draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), None));
        assert!(!draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), Some(1)));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "clip_a.mp4");
        assert_eq!(sticker, Some(101));
    }

    #[test]
    fn account_switch_and_logout_clear_active_and_stored_attachments() {
        let mut draft = ComposerDraft::default();
        let mut files = Vec::new();
        let mut sticker = None;
        let u1 = Some(1);
        let u2 = Some(2);
        let dm_a: Id = 10;
        let dm_b: Id = 20;

        draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), u1);
        files.push(sample_pending("clip_a.mp4"));
        sticker = Some(101);
        draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), u1);
        files.push(sample_pending("doc_b.pdf"));
        sticker = Some(202);

        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), u2));
        assert!(files.is_empty());
        assert_eq!(sticker, None);
        assert!(draft.pending_files_for(dm_a).is_empty());
        assert!(draft.pending_files_for(dm_b).is_empty());

        files.push(sample_pending("u2_file.mp4"));
        sticker = Some(303);
        assert!(draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), None));
        assert!(files.is_empty());
        assert_eq!(sticker, None);
    }

    #[test]
    fn emptying_channel_attachments_removes_stored_entry() {
        let mut draft = ComposerDraft::default();
        let mut files = Vec::new();
        let mut sticker = None;
        let me = Some(1);
        let dm_a: Id = 10;
        let dm_b: Id = 20;

        draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me);
        files.push(sample_pending("clip_a.mp4"));
        draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), me);
        assert!(draft.pending_files_for_mut(dm_a).is_some());

        draft.sync_attachments(&mut files, &mut sticker, Some(dm_a), me);
        files.clear();
        draft.sync_attachments(&mut files, &mut sticker, Some(dm_b), me);
        assert!(draft.pending_files_for(dm_a).is_empty());
        assert!(draft.pending_files_for_mut(dm_a).is_none());
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::Root;
    use crate::net::request_channel;
    use dc_state::Id;
    use gpui::{Entity, Focusable as _, VisualTestContext};
    use serde_json::json;

    const ME: Id = 1;
    const ALICE_DM: Id = 501;
    const BOB_DM: Id = 502;

    /// Presses `keys` in the composer: its text and caret after them.
    fn press(
        root: &Entity<Root>,
        cx: &mut VisualTestContext,
        keys: &str,
    ) -> (String, Option<usize>) {
        let composer = root.read_with(cx, |root, _| root.composer.clone());
        cx.update(|window, cx| window.focus(&composer.read(cx).focus_handle(cx), cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        composer.read_with(cx, |editor, _| {
            (editor.text().to_owned(), editor.collapsed_caret())
        })
    }

    fn open(root: &Entity<Root>, cx: &mut VisualTestContext, dm: Id) {
        root.update(cx, |root, cx| {
            root.select_home(Some(dm));
            root.drafts_frame(cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn undo_brings_a_send_back_but_never_another_channels_text() {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, _| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": ME.to_string(), "username": "me"},
                            "guilds": [],
                            "private_channels": [
                                {"id": ALICE_DM.to_string(), "type": 1,
                                    "recipients": [{"id": "14", "username": "alice"}]},
                                {"id": BOB_DM.to_string(), "type": 1,
                                    "recipients": [{"id": "15", "username": "bob"}]},
                            ],
                        }),
                    );
                });
                open(&root, cx, ALICE_DM);
                root.update(cx, |root, cx| {
                    root.composer.update(cx, |editor, cx| {
                        editor.insert("hello", cx);
                        editor.submit(cx);
                    });
                });
                cx.run_until_parked();
                root.read_with(cx, |root, cx| assert_eq!(root.composer.read(cx).text(), ""));
                // The sent text comes back with its caret, and redo shows it again with the caret at its start.
                assert_eq!(press(&root, cx, "ctrl-z"), ("hello".to_owned(), Some(5)));
                assert_eq!(press(&root, cx, "ctrl-y"), ("hello".to_owned(), Some(0)));
                assert_eq!(press(&root, cx, "ctrl-a backspace").0, "");
                // Both boxes are empty, yet the next channel's box starts with no history.
                open(&root, cx, BOB_DM);
                assert_eq!(press(&root, cx, "ctrl-z").0, "");
                open(&root, cx, ALICE_DM);
                assert_eq!(press(&root, cx, "ctrl-z").0, "");
                // A switch right after a send leaves the sent text behind too: what is typed next is undone to empty.
                root.update(cx, |root, cx| {
                    root.composer.update(cx, |editor, cx| {
                        editor.insert("hey", cx);
                        editor.submit(cx);
                    });
                });
                cx.run_until_parked();
                open(&root, cx, BOB_DM);
                assert_eq!(press(&root, cx, "x ctrl-z").0, "");
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
