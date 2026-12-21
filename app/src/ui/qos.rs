//! The session's QoS state, `SessionHeartbeatScheduler` of module 903063: `K()` names `foregrounded` while the
//! window has focus and `rtc_connected` while the call's RTC connection is up, and `z()` hands every change to the
//! gateway (`handleActiveStateChange`), which reports it in its heartbeats.

use super::Root;
use crate::net::Request;
use dc_proto::qos::Qos;

#[derive(Default)]
pub(super) struct State {
    /// The window's activation, from the first one `bind_focus` sees on; nothing is reported before it.
    foregrounded: Option<bool>,
    /// The state the gateway was last told.
    sent: Option<Qos>,
}

impl Root {
    /// `WINDOW_FOCUS` and `APP_STATE_UPDATE` (`Z` and `et` of module 903063).
    pub(super) fn qos_window_active(&mut self, active: bool) {
        self.qos.foregrounded = Some(active);
        self.sync_qos();
    }

    /// `z()`: the state goes to the gateway when it changed. Called again whenever the call's RTC state may have
    /// changed (`J`, the RTC connection store's listener).
    pub(super) fn sync_qos(&mut self) {
        let Some(foregrounded) = self.qos.foregrounded else {
            return;
        };
        let qos = Qos {
            foregrounded,
            rtc_connected: self.rtc_connected(),
        };
        if self.qos.sent == Some(qos) {
            return;
        }
        self.qos.sent = Some(qos);
        crate::net::note_qos_foregrounded(foregrounded);
        let _ = self.requests.send(Request::Qos(qos));
    }

    /// The call's RTC connection is `RTC_CONNECTED`, as the voice panel reads it.
    fn rtc_connected(&self) -> bool {
        self.call.as_ref().is_some_and(|call| {
            call.connected || call.rtc_state == dc_voice::RtcState::RtcConnected
        })
    }
}
