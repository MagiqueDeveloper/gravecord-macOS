//! Unread state on screen, measured in `design/dom/channel/unread-darker-cozy.json`: the 4 by 8 pill beside an
//! unread channel, the red NEW divider before the first unread message (`---new-messages-bar`), and the blue bar
//! `N new messages since T` with Mark As Read (`newMessagesBar_j9Vvzj`). Reading a channel acks it (`last_viewed`
//! in days since 2015); Mark Unread acks the message before (`manual: true`) and leaves the channel unread.

use super::{Root, color};
use crate::net::Request;
use dc_state::Id;
use dc_state::message_window;
use dc_state::read_state::days_since_epoch;
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px, svg};

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

impl Root {
    pub(super) fn has_unread_or_mentions(&self, channel: Id) -> bool {
        self.stores.is_unread(channel) || self.stores.read_states.mentions(channel) > 0
    }

    pub(super) fn ack_target_id(&self, channel: Id) -> Id {
        self.stores
            .read_states
            .latest
            .get(&channel)
            .copied()
            .filter(|id| *id > 0)
            .or_else(|| {
                self.stores
                    .read_states
                    .states
                    .get(&channel)
                    .map(|state| state.acked)
                    .filter(|id| *id > 0)
            })
            .unwrap_or_else(|| dc_state::read_state::snowflake_at(now_ms()))
    }

    pub(super) fn send_channel_ack(&mut self, channel: Id, message: Id) {
        self.stores.read_states.ack_local(channel, message, false);
        super::plugin_hooks::unread_count_badge::on_local_ack(channel, message);
        self.data_revision += 1;
        let _ = self.requests.send(Request::Ack {
            channel,
            message,
            manual: false,
            mention_count: 0,
            last_viewed: days_since_epoch(now_ms()),
        });
        // Module 218461 `ack`: a forum post read with every other post opened or older than the forum's ack
        // (`ACK_FORUM_CHANNEL_NO_UNREAD_POSTS`) reads the forum at its newest post too.
        if let Some(forum) = self.stores.forum_to_ack_after(channel)
            && self.has_unread_or_mentions(forum)
        {
            let latest = self.ack_target_id(forum);
            self.send_channel_ack(forum, latest);
        }
    }

    /// Module 435470 `V3`: the forum's list on screen acks the forum at the current moment (334738 `hS`) once after
    /// each channel selection, and again when one of its posts becomes unread past the forum's ack.
    pub(super) fn ack_shown_forum(&mut self, forum: Id) {
        let Some(guild) = self.guild else {
            return;
        };
        let wanted = self.forum_can_ack(forum)
            || self
                .stores
                .forum_unread_post_count(guild, forum, chrono::Utc::now())
                > 0;
        if !self.forum_ack_turned_on(forum, wanted) {
            return;
        }
        self.forum_acked(forum);
        self.send_channel_ack(forum, dc_state::read_state::snowflake_at(now_ms()));
    }

    /// The count module 616740 `sg` shows beside a forum's row, with its colour: "N New" (`GkAbqY`, `text-brand`)
    /// for posts by others not seen yet when the row is not muted and its unreads count every message, else the
    /// forum's unread posts (`text-muted`). `None` for any other channel, or when both are zero.
    pub(super) fn forum_row_count(
        &self,
        channel: &dc_state::Channel,
        muted: bool,
    ) -> Option<(String, &'static str)> {
        let guild = self.guild?;
        if muted || !channel.is_forum() {
            return None;
        }
        let text =
            |count: u64| super::channel_browser::customize::number_badge_text(count as usize);
        if self.stores.channel_counts_all_unreads(guild, channel.id) {
            let new = self
                .stores
                .new_thread_count(guild, channel.id, self.channel, now_ms());
            if new > 0 {
                let label =
                    dc_intl::format("GkAbqY", &[("count", dc_intl::Arg::Str(text(new).into()))]);
                return Some((dc_intl::uppercase(&label), "--text-brand"));
            }
        }
        let unread = self
            .stores
            .forum_unread_post_count(guild, channel.id, chrono::Utc::now());
        (unread > 0).then(|| (text(unread), "--text-muted"))
    }

    /// `CHANNEL_SELECT` keeps the selected channel's ack (`ackMessageIdAtChannelSelect`, module 218461).
    pub(super) fn note_channel_selected(&mut self, guild: Id, channel: Id) {
        let joined = self
            .stores
            .guild(guild)
            .map_or(0, dc_state::Guild::joined_snowflake);
        self.stores.read_states.channel_selected(channel, joined);
    }

    /// Acks the newest message of the open channel, unless Mark Unread holds it, and keeps where the unread
    /// messages started so the NEW divider stays while the channel is open.
    pub(super) fn read_current_channel(&mut self) {
        // The acks of a start drawn from the cache are the last run's.
        if !self.notification_focused || self.hydrated_from_cache {
            return;
        }
        let Some(channel) = self.channel else {
            return;
        };
        // `shouldAutomaticallyAck` (module 218461 `eP`) is false while idle; the read waits for activity, the next
        // trigger and the bottom (`finish_pending_live_read`).
        if self.idle_for_reads() {
            // Module 218461 sets the line when the page loads (`rebuildChannelState`); idle only stops the ack.
            if self.hold_unread_until_bottom(channel) {
                self.remember_unread_start(channel);
                self.read_waits_for_a_trigger(channel);
            }
            return;
        }
        // "Fullscreen video": a call view whose chat is closed does not read that chat. The line is set all the same
        // (module 218461 `rebuildChannelState`).
        if self.chat_hidden_by_call() {
            if self.hold_unread_until_bottom(channel) {
                self.remember_unread_start(channel);
            }
            return;
        }
        if !self.read_wherever_shown(channel)
            && (self.jump_pending_for(channel)
                || (self
                    .keys
                    .pending_live_read
                    .is_some_and(|(_, open)| open == channel)
                    && !self.is_at_bottom()))
        {
            self.hold_unread_until_bottom(channel);
            return;
        }
        self.keys.pending_live_read = None;
        self.keys.read_waits_at = None;
        self.clear_channel_notifications(channel);
        self.view_new_channel(channel);
        // `shouldAutomaticallyAck` (module 218461 `eM`): a forum post this account never opened is acked when shown,
        // read or not, so it stops counting as new.
        let unopened_post = self.unopened_forum_post(channel);
        // A window that stops short of the newest message is not the end of the channel: nothing is read there.
        if self.window_detached() || !(self.has_unread_or_mentions(channel) || unopened_post) {
            return;
        }
        let state = self.stores.read_states.states.get(&channel).copied();
        if state.is_some_and(|state| state.manual) {
            return;
        }
        let latest = self.ack_target_id(channel);
        self.remember_unread_start(channel);
        self.send_channel_ack(channel, latest);
    }

    /// Module 218461 `eP`: a forum post this account never opened (`i && !e._persisted`, "unpersisted forum post"),
    /// which is acked even with nothing unread.
    pub(super) fn unopened_forum_post(&self, channel: Id) -> bool {
        self.stores.is_forum_post(channel) && !self.stores.read_states.has_opened(channel)
    }

    /// Module 218461 `eP` acks wherever the view is a forum post never opened, or one the account has not joined
    /// (`!(i && !e._isJoinedThread) && !isAtBottom`): the bottom test is skipped for it.
    pub(super) fn read_wherever_shown(&self, channel: Id) -> bool {
        self.stores.is_forum_post(channel)
            && (!self.stores.read_states.has_opened(channel)
                || !self.stores.thread_members.has_joined(channel))
    }

    /// Whether the open channel's view counts as at its bottom for a read: it is, or the channel is read wherever
    /// it is shown, as long as the window reaches the newest message.
    pub(super) fn at_bottom_for_reads(&self, channel: Id) -> bool {
        self.is_at_bottom() || (!self.window_detached() && self.read_wherever_shown(channel))
    }

    /// Module 218461 `eP`, "Fullscreen video": the open voice or Stage channel shows its call with the chat closed
    /// (`getChatOpen`), so its chat is not read.
    pub(super) fn chat_hidden_by_call(&self) -> bool {
        (self.voice_view_open() || self.stage_view_open()) && !self.voice_chat_docked()
    }

    /// Module 218461 `eq` on `VOICE_CHANNEL_SELECT`: joining a voice channel reads its chat and takes its NEW line
    /// away, unless something there mentions the account.
    pub(super) fn voice_channel_selected(&mut self, channel: Id) {
        if self.stores.read_states.mentions(channel) != 0 {
            return;
        }
        if self.channel == Some(channel) {
            self.unread_from = None;
            self.unread_stale = false;
        }
        if self.stores.is_unread(channel) {
            let latest = self.ack_target_id(channel);
            self.send_channel_ack(channel, latest);
        }
    }

    /// A read refused while idle waits for the next trigger as well as for activity: module 218461 has no `IDLE`
    /// handler, so the end of idle reads nothing until the list moves (`UPDATE_CHANNEL_DIMENSIONS`), a message
    /// arrives or the window focus changes.
    pub(super) fn read_waits_for_a_trigger(&mut self, channel: Id) {
        self.keys.read_waits_at = Some((channel, self.scroll_anchor()));
    }

    /// Module 218461 `oldestUnreadMessageId`: the NEW line goes before the first unread message when there is none
    /// yet, or when the one there went stale with the window's blur (`oldestUnreadMessageIdStale`).
    pub(super) fn remember_unread_start(&mut self, channel: Id) {
        if self.stores.is_unread(channel)
            && (self.unread_stale || self.unread_from.is_none_or(|(open, _)| open != channel))
        {
            let joined = self
                .current_guild()
                .map_or(0, dc_state::Guild::joined_snowflake);
            self.unread_from = Some((channel, self.stores.read_states.acked(channel, joined)));
            self.unread_stale = false;
        }
    }

    /// Leaves the open channel unread for now and lets `finish_pending_live_read` read it once the view may.
    pub(super) fn hold_unread_until_bottom(&mut self, channel: Id) -> bool {
        if self.has_unread_or_mentions(channel)
            && let Some(user) = self.stores.current_user.as_ref()
            && !self
                .stores
                .read_states
                .states
                .get(&channel)
                .is_some_and(|state| state.manual)
        {
            self.keys.pending_live_read = Some((user.id, channel));
            return true;
        }
        false
    }

    /// A loaded last page can still be scrolled up. Keep its unread marker
    /// until the message list actually reaches the bottom. Messages already
    /// in view are read without adding a NEW divider.
    pub(super) fn read_current_channel_live(&mut self) {
        let Some(channel) = self.channel else {
            return;
        };
        if self.window_detached() {
            return;
        }
        let at_bottom = self.at_bottom_for_reads(channel);
        let idle = self.idle_for_reads();
        let hidden = self.chat_hidden_by_call();
        if !self.notification_focused || !at_bottom || idle || hidden {
            // Module 218461 `MESSAGE_CREATE` not read at once: the NEW line goes before the message when there is
            // none or the one there is stale. An unfocused flag left by a foreground sample of a window that never
            // lost focus (`sample_message_focus`) is not a blur, and adds no line.
            if self.hold_unread_until_bottom(channel)
                && (!at_bottom || idle || hidden || self.window_blurred)
            {
                self.remember_unread_start(channel);
                if idle {
                    self.read_waits_for_a_trigger(channel);
                }
            }
            return;
        }
        self.keys.pending_live_read = None;
        self.keys.read_waits_at = None;
        self.clear_channel_notifications(channel);
        self.view_new_channel(channel);
        if !self.has_unread_or_mentions(channel) {
            return;
        }
        let state = self.stores.read_states.states.get(&channel).copied();
        if state.is_some_and(|state| state.manual) {
            return;
        }
        let latest = self.ack_target_id(channel);
        self.send_channel_ack(channel, latest);
    }

    /// Mark Unread: ack the message before `message` by hand, so `message` and those after it read as new.
    pub(super) fn mark_unread(&mut self, channel: Id, message: Id) {
        let before = self
            .stores
            .messages
            .get(&channel)
            .and_then(|list| list.iter().rev().find(|known| known.id < message))
            .map_or(message.saturating_sub(1), |known| known.id);
        self.keys.pending_live_read = self
            .keys
            .pending_live_read
            .filter(|(_, open)| *open != channel);
        // Module 439147 counts the loaded messages after the ack that ping the account, or every one in an unmuted
        // private channel, and sends that as the mention count.
        let mention_count =
            dc_state::unread::mark_unread_mentions(&self.stores, channel, before, chrono::Utc::now());
        self.stores.read_states.ack_local(channel, before, true);
        if let Some(state) = self.stores.read_states.states.get_mut(&channel) {
            state.mention_count = mention_count;
        }
        self.data_revision += 1;
        self.unread_from = Some((channel, before));
        self.unread_stale = false;
        let _ = self.requests.send(Request::Ack {
            channel,
            message: before,
            manual: true,
            mention_count,
            last_viewed: 0,
        });
        let anchor = self.scroll_anchor();
        self.rebuild_rows();
        self.restore_scroll_anchor(anchor);
    }

    pub(super) fn mark_current_read(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.channel else {
            return;
        };
        let was_manual = self
            .stores
            .read_states
            .states
            .get(&channel)
            .is_some_and(|state| state.manual);
        if let Some(state) = self.stores.read_states.states.get_mut(&channel) {
            state.manual = false;
        }
        // Module 383055's Mark As Read acks with `CHANNEL_ACK` in the `QCW` context, which is not local: the bar
        // goes and the NEW line stays where the unread messages started. Escape clears it (`clear_new_line`).
        if !was_manual {
            self.remember_unread_start(channel);
        }
        if was_manual || self.has_unread_or_mentions(channel) {
            let latest = self.ack_target_id(channel);
            self.send_channel_ack(channel, latest);
        }
        let anchor = self.scroll_anchor();
        self.rebuild_rows();
        self.restore_scroll_anchor(anchor);
        cx.notify();
    }

    /// `CHANNEL_LOCAL_ACK` (module 334738 `fb`, which Escape's last stage sends whether or not anything is unread):
    /// the open channel's NEW line goes.
    pub(super) fn clear_new_line(&mut self) {
        // Module 92960 `b(c)` sends it for the thread beside the chat too.
        if let Some(thread) = self.thread_side.as_ref().map(|side| side.channel) {
            self.set_side_unread_line(thread, None);
        }
        if self.divider_after().is_none() {
            return;
        }
        self.unread_from = None;
        self.unread_stale = false;
        let anchor = self.scroll_anchor();
        self.rebuild_rows();
        self.restore_scroll_anchor(anchor);
    }

    /// Module 218461 `MESSAGE_CREATE` of the account's own message, the optimistic one of a send without files
    /// included: a local ack, which takes `channel`'s NEW line away and ends a wait for the bottom. Returns whether
    /// the line went.
    pub(super) fn own_message_sent(&mut self, channel: Id) -> bool {
        if self
            .keys
            .pending_live_read
            .is_some_and(|(_, open)| open == channel)
        {
            self.keys.pending_live_read = None;
            self.keys.read_waits_at = None;
        }
        self.set_side_unread_line(channel, None);
        if self.unread_from.is_some_and(|(open, _)| open == channel) {
            self.unread_from = None;
            self.unread_stale = false;
            return true;
        }
        false
    }

    /// Module 218461 `rebuildChannelState` (on `MESSAGE_DELETE`, `MESSAGE_DELETE_BULK` and a loaded page that holds
    /// the newest message): it starts by dropping `oldestUnreadMessageId` and sets it again only while the channel is
    /// unread, from the ack it has now. So a read channel's lingering NEW line goes, and one set at an older ack moves
    /// to the first message unread today. Returns whether it changed.
    pub(super) fn drop_read_line(&mut self, channel: Id) -> bool {
        let Some(line) = self.divider_after() else {
            return false;
        };
        if self.channel != Some(channel)
            || self
                .stores
                .read_states
                .states
                .get(&channel)
                .is_some_and(|state| state.manual)
        {
            return false;
        }
        let unread = self.stores.is_unread(channel);
        self.unread_from = None;
        self.remember_unread_start(channel);
        if !unread {
            self.unread_stale = false;
        }
        self.divider_after() != Some(line)
    }

    /// Module 218461 `MESSAGE_ACK` (`eZ`) for the open channel or a thread beside it from another session: a manual ack puts the NEW line
    /// after it (`rebuildChannelState`), any other one takes it away (a local `ack`). `acked_before` is the channel's
    /// ack before the event; the echo of this session's own ack leaves it as it was and changes nothing.
    pub(super) fn open_channel_acked(&mut self, channel: Id, acked_before: Option<Id>) {
        let Some(state) = self.stores.read_states.states.get(&channel).copied() else {
            return;
        };
        if acked_before == Some(state.acked) {
            return;
        }
        self.set_side_unread_line(channel, state.manual.then_some(state.acked));
        if self.channel != Some(channel) {
            return;
        }
        self.unread_from = state.manual.then_some((channel, state.acked));
        self.unread_stale = false;
    }

    /// The ack the NEW divider follows in the open channel.
    pub(super) fn divider_after(&self) -> Option<Id> {
        let (channel, acked) = self.unread_from?;
        (Some(channel) == self.channel).then_some(acked)
    }

    /// `---new-messages-bar`: a 1px line in `--background-feedback-notification`, 16px in from the left and 30px
    /// from the right (`margin-inline: 1rem .875rem` inside the scroller's content, which leaves out its 16px
    /// scrollbar), with the NEW pill at its end. Before a group it takes no room and sits 8px into the gap above the
    /// group (`.beforeGroup_SY_P2T`); inside a group it is a row of its own with the group spacing's margins.
    pub(super) fn new_divider(&self, mid_group: bool) -> AnyElement {
        let red = self.new_line_color();
        let width = super::theme_layout()
            .and_then(|layout| layout.shell.divider_thickness)
            .unwrap_or(1.);
        // Keep the centre of the 13px NEW pill at the original row position.
        let center = (width - 1.) * 0.5;
        let (height, top) = if mid_group {
            let spacing = self.message_group_spacing();
            (
                mid_group_divider_height(spacing),
                mid_group_divider_margins(spacing).0,
            )
        } else {
            (0., before_group_divider_top(self.message_group_spacing()))
        };
        div()
            .relative()
            .h(px(height))
            .child(
                div()
                    .absolute()
                    .top(px(top - center))
                    .left(px(16.))
                    .right(px(30.))
                    .h(px(width))
                    .when(width > 1., |line| line.rounded(px(width)))
                    .bg(red)
                    .child(Self::new_pill(center, red)),
            )
            .into_any_element()
    }

    /// `--divider-color` of an unread divider (`.divider_4TfzT5`): `--background-feedback-notification`, or `--red-430`
    /// under `.low-saturation` (saturation at most 40%).
    pub(super) fn new_line_color(&self) -> gpui::Rgba {
        color(new_line_token(self.saturation_factor()))
    }

    /// `.endCap_4TfzT5` with its `unreadPillCap`: the NEW pill at the end of a divider line, 13px tall and centred
    /// on the line.
    pub(super) fn new_pill(center: f32, red: gpui::Rgba) -> gpui::Div {
        div()
            .absolute()
            .right(px(0.))
            .top(px(-6. + center))
            .h(px(13.))
            .flex()
            .child(
                svg()
                    .path("icons/new_pill_cap.svg")
                    .w(px(8.))
                    .h(px(13.))
                    .flex_none()
                    .text_color(red),
            )
            .child(
                div()
                    .h(px(13.))
                    .pl(px(1.))
                    .pr(px(4.))
                    .rounded_r(px(4.))
                    .bg(red)
                    .text_size(px(10.))
                    .line_height(px(13.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--white"))
                    .child(dc_intl::tr("NEW")),
            )
    }

    /// The blue bar over the messages (`NewMessagesBar`, module 383055, built in module 891522 when
    /// `unreadCount > 0`): shown while the open channel has unread messages (the window was away, or the view is
    /// not at the newest message), and while Mark Unread holds one. Slides in and out on Phoenix's springs
    /// (`motion/new_messages.rs`).
    pub(super) fn new_messages_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(channel) = self.channel else {
            super::motion::new_messages::clear();
            return None;
        };
        let current = self.new_messages_bar_content(channel);
        let frame = super::motion::new_messages::frame(channel, current)?;
        let ack = frame.bar.ack;
        let label = frame.bar.label;
        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(8.))
                .right(px(16.))
                // The clip reaches past the bar by the shadow's 2px, which falls on the messages.
                .h(px(
                    super::motion::new_messages::BAR_HEIGHT + ELEVATION_LOW_REACH
                ))
                .overflow_hidden()
                .child(
                    div()
                        // Floats over the message list: stop clicks reaching messages while keeping wheel scroll.
                        .debug_selector(|| "new-messages-bar".to_owned())
                        .block_mouse_except_scroll()
                        .relative()
                        .top(px(frame.top_px))
                        .w_full()
                        .h(px(super::motion::new_messages::BAR_HEIGHT))
                        .pl(px(16.))
                        .pr(px(16.))
                        .rounded_b(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--brand-500"))
                        .shadow(elevation_low())
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id("new-messages-jump")
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.jump_past_ack(ack);
                                    cx.notify();
                                }))
                                .flex_1()
                                .h(px(32.))
                                .pl(px(4.))
                                .pr(px(12.))
                                .flex()
                                .items_center()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--white"))
                                // `.barButtonMain_j9Vvzj, .span_j9Vvzj`: one line, cut with an ellipsis.
                                .min_w(px(0.))
                                .overflow_hidden()
                                .child(div().min_w(px(0.)).truncate().child(label)),
                        )
                        .child(
                            div()
                                .id("mark-as-read")
                                .debug_selector(|| "mark-as-read".to_owned())
                                .h(px(26.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(super::theme_radii().sm_or(8.)))
                                .cursor_pointer()
                                .hover(|style| {
                                    style.bg(color("--control-secondary-background-hover"))
                                })
                                .flex()
                                .items_center()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--white"))
                                .on_click(cx.listener(|this, _, _, cx| this.mark_current_read(cx)))
                                .child(dc_intl::tr("Mark As Read"))
                                .child(
                                    svg()
                                        .path("icons/mark_as_read.svg")
                                        .size(px(16.))
                                        .ml(px(8.))
                                        // `.barButtonIcon_j9Vvzj{position: relative; top: -1px}`.
                                        .relative()
                                        .top(px(-1.))
                                        .text_color(color("--white")),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn new_messages_bar_content(&self, channel: Id) -> Option<super::motion::new_messages::Bar> {
        // `unreadCount > 0`: an ack sets the count to zero (`ack` of module 218461), so the bar goes the moment the
        // channel is read, while the NEW divider stays. Mark Unread holds the count.
        let manual = self
            .stores
            .read_states
            .states
            .get(&channel)
            .is_some_and(|state| state.manual);
        if !manual && !self.stores.is_unread(channel) {
            return None;
        }
        // Module 891522: the count is `getUnreadCount`, the messages after the current ack, and the time is
        // `getOldestUnreadTimestamp`, the message the NEW line stands before, which an ack leaves in place.
        // `ackMessageId`, guessed from the join date for a channel never read, as the line's is.
        let joined = self
            .stores
            .guild_of_channel(channel)
            .map_or(0, dc_state::Guild::joined_snowflake);
        let acked = self.stores.read_states.acked(channel, joined);
        let list = self.stores.messages.get(&channel)?;
        let ids: Vec<Id> = list.iter().map(|message| message.id).collect();
        let has_present = !self
            .stores
            .windows
            .get(&channel)
            .is_some_and(|window| window.has_more_after);
        let summary = unread_summary(&ids, acked, has_present)?;
        let since = self.divider_after().unwrap_or(acked).min(acked);
        let first = list.iter().find(|message| message.id > since)?;
        let local = first.local_time();
        // Module 5377 `ro`: at most a day apart and the same day of the month.
        let now = dc_state::local_time::local_now();
        let same_day = (now - local).num_milliseconds().abs() <= 86_400_000
            && chrono::Datelike::day(&now) == chrono::Datelike::day(&local);
        let label = bar_text(
            summary.count,
            summary.estimated,
            &super::timestamps::long("LT", &local),
            (!same_day).then(|| super::timestamps::long_date(local)),
        );
        Some(super::motion::new_messages::Bar {
            label,
            first_id: summary.first,
            ack: acked,
        })
    }
}

thread_local! {
    /// Channels whose loaded messages stop before the newest one (`messages.hasMoreAfter`).
    static DETACHED: std::cell::RefCell<std::collections::HashSet<Id>> = std::cell::RefCell::new(Default::default());
}

/// The harness's way to show the bar without a loaded window (`motion older on|off`). The message store's own window
/// (`ChannelWindow::has_more_after`) is what decides in normal use.
pub(super) fn set_window_detached(channel: Id, detached: bool) {
    DETACHED.with(|set| {
        if detached {
            set.borrow_mut().insert(channel);
        } else {
            set.borrow_mut().remove(&channel);
        }
    });
}

/// `messages.hasMoreAfter && ready`: the only state in which the official client draws the bar. Scrolling up inside
/// a window that holds the newest message does not.
pub(super) fn has_more_after(window_detached: bool, scrolled_up: bool) -> bool {
    let _ = scrolled_up;
    window_detached
}

impl Root {
    /// `jumpToPresentBar_j9Vvzj` (`tv` in module 383055, rendered by module 891522 while `hasMoreAfter` and the list
    /// is ready): "You're Viewing Older Messages" with a primary small "Jump To Present" button, 28px above the
    /// composer, centred, 44px tall at least and 284px wide at least. The bar is mounted and unmounted with the
    /// condition; its `.barBase` `transition: opacity .15s` has nothing to run from, so it appears and goes at once.
    pub(super) fn jump_to_present_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.channel?;
        // Module 891522 tests `o.error` first: the error bar takes the place of this one.
        if self.shows_messages_error_bar(channel) {
            return None;
        }
        let state = self.stores.window(channel);
        let forced = DETACHED.with(|set| set.borrow().contains(&channel));
        // Module 891522 `o.loadingMore && o.jumpedToPresent`: while the newest page loads the bar stays, with the
        // pulsing ellipsis in place of its button (module 383055 `tT` without `onClick`).
        let loading = state.has_more_after && state.loading_more && state.jumped_to_present;
        // `hasMoreAfter && ready`, or BetterBackreading's early Jump To Present while scrolled >= 5 messages up.
        let detached = forced || (state.has_more_after && state.ready) || loading;
        let sooner = !detached && self.better_backreading_show_jump_sooner(channel);
        if !has_more_after(detached, self.list.is_scrolled_to_end() == Some(false)) && !sooner {
            return None;
        }
        // A jump from a reply keeps the message the reply was on: the bar offers it (`ks.REPLY`, module 383055).
        let reply = state.jump_return_target_id.filter(|_| !loading);
        let (label, button) = match reply {
            Some(_) => (
                dc_intl::tr("You Are Viewing a Reply."),
                dc_intl::tr("Jump To Original Message"),
            ),
            None => (
                dc_intl::tr("You're Viewing Older Messages"),
                dc_intl::tr("Jump To Present"),
            ),
        };
        let action = if loading {
            div()
                .flex_none()
                .pr(px(12.))
                .child(pulsing_ellipsis(
                    "jump-to-present-spinner",
                    color("--white"),
                ))
        } else {
            div().flex_none().child(super::sticker_popout::small_button(
                "jump-to-present",
                button,
                true,
            ))
        };
        Some(
            div()
                .absolute()
                // `.jumpToPresentBar_j9Vvzj{bottom: 28px}` with `.bottomBar_j9Vvzj`'s 8px bottom margin.
                .bottom(px(36.))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("jump-to-present-bar")
                        .occlude()
                        .min_h(px(44.))
                        .min_w(px(284.))
                        .py(px(8.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .rounded(px(super::theme_radii().lg_or(16.)))
                        .border_1()
                        .border_color(color("--border-normal"))
                        .bg(color("--background-surface-highest"))
                        .shadow(vec![super::shadow_medium()])
                        .cursor_pointer()
                        .on_click(self.on_view(cx, move |this, _, _, cx| match reply {
                            _ if loading => {}
                            Some(message) => {
                                if let Some(channel) = this.channel {
                                    this.jump_to_message_id(channel, message, true, None);
                                }
                                cx.notify();
                            }
                            None if sooner => {
                                this.list.scroll_to_end();
                                cx.notify();
                            }
                            None => this.jump_to_present(cx),
                        }))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .pl(px(4.))
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-default"))
                                .child(label),
                        )
                        .child(action),
                )
                .into_any_element(),
        )
    }

    /// Whether the open channel's list shows `messagesErrorBar_j9Vvzj`: a page failed while messages are loaded.
    /// With nothing loaded the centred load error (`messages_load_error`) shows instead.
    fn shows_messages_error_bar(&self, channel: Id) -> bool {
        shows_error_bar(
            self.stores
                .windows
                .get(&channel)
                .is_some_and(|window| window.error),
            self.stores
                .messages
                .get(&channel)
                .is_some_and(|list| !list.is_empty()),
        )
    }

    /// `messagesErrorBar_j9Vvzj` (`Ez` in module 383055, rendered by module 891522 whenever `o.error`): "Messages
    /// Failed To Load" with a "Try Again" button, or the pulsing ellipsis while the reload runs (`loading:
    /// o.loadingMore`). A `.bottomBar` the error class does not move: `bottom: calc(56px + 28px)` and an 8px bottom
    /// margin above the list's bottom, 4px by 8px padding, critical notice colours.
    pub(super) fn messages_error_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let channel = self.channel?;
        if !self.shows_messages_error_bar(channel) {
            return None;
        }
        let loading = self
            .stores
            .windows
            .get(&channel)
            .is_some_and(|window| window.loading_more);
        let action = if loading {
            div()
                .flex_none()
                .pr(px(12.))
                .child(pulsing_ellipsis(
                    "messages-error-bar-spinner",
                    color("--notice-text-critical"),
                ))
                .into_any_element()
        } else {
            div()
                .flex_none()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(super::theme_radii().sm_or(8.)))
                .bg(color("--control-secondary-background-default"))
                .hover(|style| style.bg(color("--control-secondary-background-hover")))
                .text_size(px(14.))
                .line_height(px(18.))
                .font_weight(FontWeight(600.))
                .child(dc_intl::t("TdQXA8"))
                .into_any_element()
        };
        Some(
            div()
                .absolute()
                .bottom(px(ERROR_BAR_BOTTOM))
                .left(px(0.))
                .right(px(0.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("messages-error-bar")
                        .debug_selector(|| "messages-error-bar".to_owned())
                        .occlude()
                        .min_h(px(44.))
                        .min_w(px(284.))
                        .py(px(4.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(super::theme_radii().lg_or(16.)))
                        .border_1()
                        .border_color(color("--border-feedback-critical"))
                        .bg(color("--notice-background-critical"))
                        .text_color(color("--notice-text-critical"))
                        .shadow(vec![super::shadow_medium()])
                        .cursor_pointer()
                        .on_click(self.on_view(cx, move |this, _, _, cx| {
                            this.reload_failed_window(channel, cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .pl(px(4.))
                                .pr(px(12.))
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .truncate()
                                .child(dc_intl::t("1zUvlw")),
                        )
                        .child(action),
                )
                .into_any_element(),
        )
    }

    /// The error bar's click: `fetchMessages({channelId, limit: lX.h("renderStream.reload"), truncate: true})`. A
    /// window cut off from the newest message reloads through `jumpToPresent`, as a plain first page is not taken
    /// while `hasMoreAfter` (`should_ignore_initial_load`).
    pub(super) fn reload_failed_window(&mut self, channel: Id, cx: &mut Context<Self>) {
        if self.channel != Some(channel) {
            return;
        }
        let detached = self
            .stores
            .windows
            .get(&channel)
            .is_some_and(|window| window.has_more_after);
        if detached {
            self.jump_to_present(cx);
        } else {
            let limit = message_window::page_size(self.viewport.1, false, 16.);
            self.fetch_window_spec(message_window::FetchSpec {
                channel,
                limit,
                truncate: true,
                started_ms: now_ms(),
                ..message_window::FetchSpec::default()
            });
        }
        super::regions::wake_kinds(cx, &[super::regions::Kind::Messages]);
        cx.notify();
    }

    /// `jumpToPresent(channelId, lX.h("renderStream.jumpToPresent"))`: drops the window and loads the newest page,
    /// then the view scrolls to its end.
    pub(super) fn jump_to_present(&mut self, cx: &mut Context<Self>) {
        let page = message_window::page_size(self.viewport.1, false, 16.)
            .max(message_window::INITIAL_PAGE);
        self.jump_to_present_with(page);
        self.list.scroll_to_end();
        cx.notify();
    }
}

/// `.group-spacing-N .divider_SY_P2T`: the top and bottom margins of a divider inside a group, by group spacing.
pub(super) fn mid_group_divider_margins(spacing: f32) -> (f32, f32) {
    if spacing < 4. {
        (0., -1.)
    } else if spacing < 8. {
        (-1., 0.)
    } else if spacing < 16. {
        (2., 2.)
    } else {
        (4., 4.)
    }
}

/// `.group-spacing-N .divider_SY_P2T.beforeGroup_SY_P2T{top}`: how far into the gap above a group the line sits, half
/// the group spacing (`.75rem` at 24px down to `.125rem` at 4px; spacing 0 has no rule, so 0).
pub(super) fn before_group_divider_top(spacing: f32) -> f32 {
    (spacing / 2.).max(0.)
}

/// The room a divider inside a group takes: its margins and the 1px line.
pub(super) fn mid_group_divider_height(spacing: f32) -> f32 {
    let (top, bottom) = mid_group_divider_margins(spacing);
    (top + 1. + bottom).max(0.)
}

/// How far `--elevation-low` reaches under its box.
const ELEVATION_LOW_REACH: f32 = 2.;

/// `.bottomBar_j9Vvzj{bottom: calc(var(--custom-channel-textarea-text-area-height) + 28px); margin-block: 0 8px}`
/// with the text area height of `:root` (56px, stylesheet 419070), which `.messagesErrorBar_j9Vvzj` keeps.
const ERROR_BAR_BOTTOM: f32 = 56. + 28. + 8.;

/// Module 891522 `if(o.error) i = <Ez .../>`: the error bar shows whenever the window's last load failed, here only
/// with messages loaded, as an empty list shows the centred load error.
pub(super) fn shows_error_bar(error: bool, loaded: bool) -> bool {
    error && loaded
}

/// `Spinner` of type `PULSING_ELLIPSIS` (css 193433): a 28px box centring three 6px dots 2px apart, resting at
/// opacity .3 and pulsing opacity 1, .3, 1 with scale 1, .8, 1 in 1.4s ease-in-out, the dots .2s apart, in `tint`
/// (`.spinnerItem_j9Vvzj`).
pub(super) fn pulsing_ellipsis(key: &'static str, tint: gpui::Rgba) -> gpui::Div {
    use gpui::{Animation, AnimationExt as _};
    let dot = |index: usize| {
        div()
            .size(px(6.))
            .mr(px(2.))
            .flex()
            .items_center()
            .justify_center()
            .child(div().rounded(px(3.)).bg(tint).size(px(6.)).with_animation(
                gpui::SharedString::from(format!("{key}-dot-{index}")),
                Animation::new(std::time::Duration::from_millis(1400)).repeat(),
                move |element, delta| {
                    let wave = super::nitro_purchase::pulse_wave(delta - 0.2 / 1.4 * index as f32);
                    element
                        .size(px(6. * (1. - 0.2 * wave)))
                        .opacity(1. - 0.7 * wave)
                },
            ))
    };
    div()
        .w(px(28.))
        .flex()
        .justify_center()
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
}

/// The token of an unread divider's `--divider-color` at a saturation factor (`.low-saturation` at 40% or less).
fn new_line_token(saturation: f32) -> &'static str {
    if saturation <= 0.4 {
        "--red-430"
    } else {
        "--background-feedback-notification"
    }
}

/// `.newMessagesBar_j9Vvzj { box-shadow: var(--elevation-low) }` (stylesheet 996969), computed in the capture
/// channel/unread as `rgba(0,0,0,.2) 0 1px 0 0, rgba(0,0,0,.04) 0 1.5px 0 0, rgba(0,0,0,.04) 0 2px 0 0`.
pub(super) fn elevation_low() -> Vec<gpui::BoxShadow> {
    elevation_low_in(super::theme() == super::Theme::Light)
}

/// `--elevation-low` of a theme: its first layer is `--opacity-black-20` on dark themes and `--opacity-black-12`
/// (31/255) under `.theme-light`.
fn elevation_low_in(light: bool) -> Vec<gpui::BoxShadow> {
    let first = if light { 31. / 255. } else { 0.2 };
    [(first, 1.), (0.04, 1.5), (0.04, ELEVATION_LOW_REACH)]
        .into_iter()
        .map(|(alpha, y)| gpui::BoxShadow {
            color: gpui::Rgba {
                a: alpha,
                ..color("--black")
            }
            .into(),
            offset: gpui::point(px(0.), px(y)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: false,
        })
        .collect()
}

/// What the open channel's unread messages look like to the bar.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct UnreadSummary {
    pub count: usize,
    /// `ReadStateStore.isEstimated`: every loaded message is newer than the ack, so older unread ones may exist.
    pub estimated: bool,
    pub first: Id,
}

/// The loaded message ids (oldest first) after `acked`, or `None` when there is none (`unreadCount` is 0). Module
/// 218461 `rebuildChannelState`: the count is an estimate when the window lacks the newest message
/// (`!hasPresent()`), or when every loaded message is unread.
pub(super) fn unread_summary(ids: &[Id], acked: Id, has_present: bool) -> Option<UnreadSummary> {
    let unread: Vec<Id> = ids.iter().copied().filter(|id| *id > acked).collect();
    let first = *unread.first()?;
    Some(UnreadSummary {
        count: unread.len(),
        estimated: !has_present || unread.len() == ids.len(),
        first,
    })
}

/// The bar's words: `BctFH/` (`{count} new message(s) since {time}`), `3wXb9P` (the same plus `on {date}` when the
/// first unread message is from another day), and their estimated forms `wvtbbG` and `tHqbtg` (`{count}+ new
/// messages since ...`). The newline the strings hold collapses to a space in the nowrap bar.
pub(super) fn bar_text(count: usize, estimated: bool, time: &str, date: Option<String>) -> String {
    // Module 891522: `BctFH/` or `3wXb9P` (with the date), `wvtbbG` or `tHqbtg` when the count is estimated. The
    // line break before "on" is collapsed white space in the bar.
    let when = |date: &str| dc_intl::Arg::When {
        date: date.to_owned().into(),
        time: time.to_owned().into(),
    };
    let text = match (estimated, &date) {
        (true, None) => dc_intl::format(
            "wvtbbG",
            &[("count", count.into()), ("timestamp", when(""))],
        ),
        (true, Some(date)) => dc_intl::format(
            "tHqbtg",
            &[("count", count.into()), ("timestamp", when(date))],
        ),
        (false, None) => dc_intl::format(
            "BctFH/",
            &[("count", count.into()), ("timestamp", when(""))],
        ),
        (false, Some(date)) => dc_intl::format(
            "3wXb9P",
            &[("count", count.into()), ("timestamp", when(date))],
        ),
    };
    text.replace('\n', " ")
}

#[cfg(all(test, feature = "capture"))]
#[path = "unread/window_tests.rs"]
mod window_tests;

#[cfg(all(test, feature = "capture"))]
#[path = "unread/parity_tests.rs"]
mod parity_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_theme_bar_has_the_lighter_first_shadow_layer() {
        let alphas: Vec<f32> = elevation_low_in(true)
            .iter()
            .map(|layer| layer.color.a)
            .collect();
        assert_eq!(alphas, vec![31. / 255., 0.04, 0.04]);
    }

    #[test]
    fn low_saturation_draws_the_unread_line_in_red_430() {
        assert_eq!(new_line_token(0.4), "--red-430");
        assert_eq!(new_line_token(1.), "--background-feedback-notification");
    }

    #[test]
    fn a_divider_inside_a_group_takes_the_group_spacing_margins() {
        assert_eq!(mid_group_divider_margins(16.), (4., 4.));
        assert_eq!(mid_group_divider_height(16.), 9.);
        assert_eq!(mid_group_divider_height(8.), 5.);
        assert_eq!(mid_group_divider_height(4.), 0.);
        assert_eq!(mid_group_divider_height(0.), 0.);
    }

    #[test]
    fn the_bar_has_the_low_elevation_shadow() {
        let shadow = elevation_low_in(false);
        let layers: Vec<(f32, f32)> = shadow
            .iter()
            .map(|layer| (layer.color.a, f32::from(layer.offset.y)))
            .collect();
        assert_eq!(layers, vec![(0.2, 1.), (0.04, 1.5), (0.04, 2.)]);
        assert!(shadow.iter().all(|layer| layer.blur_radius == px(0.)));
        let reach = shadow
            .iter()
            .map(|layer| f32::from(layer.offset.y))
            .fold(0., f32::max);
        assert_eq!(reach, ELEVATION_LOW_REACH);
    }

    #[test]
    fn the_jump_bar_needs_a_window_detached_from_the_newest_message() {
        // Scrolled up with the newest message loaded: no bar.
        assert!(!has_more_after(false, true));
        // The loaded window detached from the newest message: bar, scrolled or not.
        assert!(has_more_after(true, false));
        assert!(has_more_after(true, true));
        set_window_detached(7, true);
        assert!(DETACHED.with(|set| set.borrow().contains(&7)));
        set_window_detached(7, false);
        assert!(!DETACHED.with(|set| set.borrow().contains(&7)));
    }

    #[test]
    fn counts_the_loaded_messages_after_the_ack() {
        assert_eq!(unread_summary(&[1, 2, 3], 3, true), None);
        let summary = unread_summary(&[1, 2, 3, 4], 2, true).unwrap();
        assert_eq!(
            (summary.count, summary.estimated, summary.first),
            (2, false, 3)
        );
    }

    #[test]
    fn all_loaded_messages_unread_is_an_estimate() {
        let summary = unread_summary(&[5, 6], 1, true).unwrap();
        assert!(summary.estimated);
    }

    #[test]
    fn a_window_without_the_newest_message_counts_an_estimate() {
        let summary = unread_summary(&[1, 2, 3, 4], 2, false).unwrap();
        assert_eq!((summary.count, summary.estimated), (2, true));
    }

    #[test]
    fn the_line_before_a_group_sits_half_the_group_spacing_into_the_gap() {
        let tops = [0., 4., 8., 16., 24.].map(before_group_divider_top);
        assert_eq!(tops, [0., 2., 4., 8., 12.]);
    }

    #[test]
    fn the_text_follows_the_official_strings() {
        assert_eq!(
            bar_text(1, false, "9:05 AM", None),
            "1 new message since 9:05 AM"
        );
        assert_eq!(
            bar_text(3, false, "9:05 AM", None),
            "3 new messages since 9:05 AM"
        );
        assert_eq!(
            bar_text(3, false, "9:05 AM", Some("November 5, 2026".into())),
            "3 new messages since 9:05 AM on November 5, 2026"
        );
        assert_eq!(
            bar_text(50, true, "9:05 AM", None),
            "50+ new messages since 9:05 AM"
        );
        assert_eq!(
            bar_text(50, true, "9:05 AM", Some("November 5, 2026".into())),
            "50+ new messages since 9:05 AM on November 5, 2026"
        );
    }
}
