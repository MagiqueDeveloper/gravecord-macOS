//! Log Out: the confirmation of the settings sidebar's last entry. Confirming hands the decision to the shell, which
//! owns the login: it clears the stored token, closes the connections and shows the login screen again.

use super::Root;
use gpui::{AnyElement, Context, EventEmitter, IntoElement, div, prelude::*};

/// What the main view asks of the shell.
pub enum RootEvent {
    LogOut,
    /// A user is signed in on this device: the shell keeps the session's token under that account.
    AccountSeen(u64),
    /// An account left the list: its stored token is forgotten.
    AccountRemoved(u64),
    /// The account list asked to reconnect with this account's token.
    SwitchAccount(u64),
    /// The accounts to hear notifications from beside the open one, all of them; the ones not connected yet connect
    /// after `delay`.
    WatchAccounts {
        accounts: Vec<u64>,
        delay: std::time::Duration,
    },
    /// A notification of another account was clicked: the shell switches to it, and the channel opens there.
    OpenInAccount {
        account: u64,
        channel: u64,
    },
    /// The Add Account dialog opened: the shell makes its login screen (`Root::set_add_account_login`).
    AddAccount,
}

impl EventEmitter<RootEvent> for Root {}

impl Root {
    /// Leaves a call before the session ends under it (a dead token).
    pub fn leave_for_logout(&mut self, cx: &mut Context<Self>) {
        self.clips_end_session();
        self.leave_voice(cx);
    }

    /// The account session ends under this view (Log Out, Switch Accounts, Add Account, a refused login), as `LOGOUT`
    /// does in the official client (module 830215, `isSwitchingAccount` for a switch): the gateway closes, and its
    /// `CONNECTION_CLOSED` empties `CallStore` (module 470710), which stops the outgoing ring of module 413528 and the
    /// incoming one of module 596339, and destroys the RTC connection (module 495867). Neither a stop-ringing request
    /// nor a voice state is sent from here. Every sound of the session stops with it; after this the view rings no
    /// more, whatever reaches it.
    pub fn end_account_session(&mut self, cx: &mut Context<Self>) {
        self.clear_channel_replies();
        self.pending_dms.clear();
        self.keys.pending_live_read = None;
        self.keys.read_waits_at = None;
        self.recent_dm_cycle = None;
        self.emoji_studio = None;
        self.emoji_originals = Default::default();
        self.ring_audio.end();
        self.stores.calls.connection_closed();
        self.end_game_time();
        self.sidebar_chat_session_ended(cx);
        self.save_categories();
        self.clips_end_session();
        if self.call.is_some() {
            self.end_voice_for_session_end(cx);
        }
        self.soundboard_stop();
        self.dmc.incoming = false;
        self.dmc.outgoing = false;
        if let Some(state) = self.checkpoint_2026.as_mut() {
            state.stop_audio();
        }
        self.checkpoint_2026 = None;
        self.checkpoint_fetching = false;
        self.checkpoint_pending_open = None;
        self.checkpoint_sidekick_pending = None;
        self.checkpoint_share_batch = None;
        self.checkpoint_relaunch_coachmark = false;
        self.release_checkpoint_apng(cx);
        crate::sounds::evict_external_cache_prefix("cp26-");
        crate::storage::remove(super::checkpoint::STORE_KEY);
        super::soundmoji::stop_playing();
        crate::sounds::stop_preview();
        cx.notify();
    }

    /// The confirm dialog (string `SUnWBB`, "Are you sure you want to logout?"); the way back is Cancel.
    pub(super) fn logout_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.logout_confirm {
            return None;
        }
        let spec = super::modal::Spec {
            id: "log-out",
            title: dc_intl::tr("Log Out").into(),
            subtitle: Some(
                div()
                    .child(dc_intl::tr("Are you sure you want to logout?"))
                    .into_any_element(),
            ),
            body: None,
            buttons: vec![
                super::modal::button(
                    "logout-cancel",
                    dc_intl::t("ETE/oC"),
                    super::modal::Tone::Secondary,
                    |this, _, _| this.logout_confirm = false,
                ),
                super::modal::button(
                    "logout-confirm",
                    dc_intl::tr("Log Out"),
                    super::modal::Tone::Critical,
                    |this, _, cx| {
                        this.logout_confirm = false;
                        // Not in the pinned client: BetterFolders (`plugin_hooks/better_folders.rs`).
                        this.better_folders_logout(cx);
                        this.soundboard_logout();
                        // A call is left first, so the voice server sees the disconnect, not a dropped socket.
                        this.clips_end_session();
                        this.leave_voice(cx);
                        cx.emit(RootEvent::LogOut);
                    },
                ),
            ],
            close: Box::new(|this, _, _| this.logout_confirm = false),
        };
        Some(super::modal::render(spec, cx))
    }
}

#[cfg(all(test, feature = "capture"))]
mod session_end_tests {
    use super::Root;
    use crate::net::{Request, RequestQueue, request_channel};
    use gpui::{AppContext, Entity, VisualTestContext};
    use serde_json::json;

    const ME: u64 = 1;
    const OTHER: u64 = 14;
    const DM: u64 = 501;

    fn root(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update_in(cx, |root, _, _| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "me"},
                    "private_channels": [{
                        "id": DM.to_string(),
                        "type": 1,
                        "recipients": [{"id": OTHER.to_string(), "username": "other"}],
                    }],
                }),
            );
            root.dmc.shown_online = true;
        });
        (root, queue, cx)
    }

    /// `ongoing_rings` maps the person rung to the one ringing.
    fn call_create(ringing: u64, by: u64) -> serde_json::Value {
        json!({
            "channel_id": DM.to_string(),
            "message_id": "901",
            "region": "us-east",
            "ongoing_rings": {ringing.to_string(): by.to_string()},
            "voice_states": [],
        })
    }

    fn sent_anything_for_the_call(queue: &mut RequestQueue) -> Vec<String> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::VoiceState { channel, .. } => Some(format!("voice state {channel:?}")),
                Request::Rest { route, .. } if route.contains("/call") => Some(route),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn switching_accounts_while_calling_someone_silences_the_ring(cx: &mut gpui::TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update_in(cx, |root, _, cx| {
            root.fake_dm_call(DM, cx);
            root.stores.dispatch("CALL_CREATE", &call_create(OTHER, ME));
            root.ring_reconcile(cx);
            assert_eq!(root.ring_audio.playing(), Some("call_calling"));
        });
        let _ = sent_anything_for_the_call(&mut queue);
        root.update_in(cx, |root, _, cx| {
            root.end_account_session(cx);
            assert_eq!(root.ring_audio.playing(), None, "the ring stops");
            assert!(root.call.is_none(), "the call ends with the session");
            assert!(root.stores.calls.get_call(DM).is_none());
            // The old gateway's last dispatches still reach the ended view: it stays silent.
            root.fake_dm_call(DM, cx);
            root.stores.dispatch("CALL_CREATE", &call_create(OTHER, ME));
            root.ring_reconcile(cx);
            assert_eq!(root.ring_audio.playing(), None);
        });
        assert_eq!(
            sent_anything_for_the_call(&mut queue),
            Vec::<String>::new(),
            "LOGOUT sends neither a stop-ringing request nor a voice state; the gateway leaves as it closes"
        );
    }

    #[gpui::test]
    fn switching_accounts_while_being_called_silences_the_ring(cx: &mut gpui::TestAppContext) {
        let (root, _queue, cx) = root(cx);
        root.update_in(cx, |root, _, cx| {
            root.stores.dispatch("CALL_CREATE", &call_create(ME, OTHER));
            root.ring_reconcile(cx);
            assert_eq!(root.ring_audio.playing(), Some("call_ringing"));
            root.end_account_session(cx);
            assert_eq!(root.ring_audio.playing(), None);
            assert!(root.stores.calls.get_incoming_calls(false).is_empty());
            root.stores.dispatch("CALL_CREATE", &call_create(ME, OTHER));
            root.ring_reconcile(cx);
            assert_eq!(root.ring_audio.playing(), None);
        });
    }
}
