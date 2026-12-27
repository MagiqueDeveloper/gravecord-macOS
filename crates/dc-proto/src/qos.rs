//! `discord_protos.qos_token.v1.QosToken`, hand-encoded: two length-delimited fields.
//! `derived` is READY's `qos_token`, kept verbatim between sessions.
//! [`Qos`] is the `qos` of an op 40 heartbeat.

use crate::pin;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

/// The session's QoS state, `K()` of module 903063: active while the window is in the foreground or a call's
/// connection is up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Qos {
    /// `"foregrounded"`: the window has focus (`WINDOW_FOCUS`, `APP_STATE_UPDATE` to active).
    pub foregrounded: bool,
    /// `"rtc_connected"`: the call's RTC connection is `RTC_CONNECTED`.
    pub rtc_connected: bool,
}

impl Qos {
    pub fn active(self) -> bool {
        self.foregrounded || self.rtc_connected
    }

    /// `handleActiveStateChange` (module 890662) folding an active state into the current payload: the union of
    /// the reasons.
    pub fn merged(self, other: Self) -> Self {
        Self {
            foregrounded: self.foregrounded || other.foregrounded,
            rtc_connected: self.rtc_connected || other.rtc_connected,
        }
    }

    /// `{active, ver, reasons}`, the reasons in the sorted order the merge leaves them in.
    pub fn payload(self) -> Value {
        let reasons: Vec<&str> = [
            (self.foregrounded, "foregrounded"),
            (self.rtc_connected, "rtc_connected"),
        ]
        .into_iter()
        .filter_map(|(on, reason)| on.then_some(reason))
        .collect();
        json!({"active": self.active(), "ver": pin::QOS_HEARTBEAT_VERSION, "reasons": reasons})
    }
}

fn varint(mut value: usize, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// IDENTIFY's `qos_token`. Field 1 is always written, empty when the user is inactive, as the original does.
pub fn encode_token(is_active: bool, derived_base64: Option<&str>) -> String {
    let mut out = vec![0x0a];
    if is_active {
        out.extend_from_slice(&[2, 0x08, 1]);
    } else {
        out.push(0);
    }
    if let Some(derived) = derived_base64.and_then(|text| STANDARD.decode(text).ok()) {
        out.push(0x12);
        varint(derived.len(), &mut out);
        out.extend_from_slice(&derived);
    }
    STANDARD.encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_connect_token_has_only_the_empty_client_field() {
        assert_eq!(encode_token(false, None), "CgA=");
    }

    #[test]
    fn active_flag_is_field_one_of_the_client_message() {
        assert_eq!(
            STANDARD.decode(encode_token(true, None)).unwrap(),
            [0x0a, 2, 8, 1]
        );
    }

    #[test]
    fn a_heartbeat_names_its_reasons_in_sorted_order() {
        assert_eq!(
            Qos::default().payload(),
            json!({"active": false, "ver": 32, "reasons": []})
        );
        let both = Qos {
            foregrounded: true,
            rtc_connected: true,
        };
        assert_eq!(
            both.payload(),
            json!({"active": true, "ver": 32, "reasons": ["foregrounded", "rtc_connected"]})
        );
        let call = Qos {
            rtc_connected: true,
            ..Qos::default()
        };
        assert_eq!(call.payload()["reasons"], json!(["rtc_connected"]));
        let window = Qos {
            foregrounded: true,
            ..Qos::default()
        };
        assert_eq!(window.merged(call), both);
    }

    #[test]
    fn keeps_the_recorded_prefix_when_derived_data_exists() {
        let derived = STANDARD.encode([7u8; 99]);
        let token = STANDARD
            .decode(encode_token(false, Some(&derived)))
            .unwrap();
        assert_eq!(&token[..4], [0x0a, 0, 0x12, 99]);
        assert_eq!(token.len(), 4 + 99);
    }
}
