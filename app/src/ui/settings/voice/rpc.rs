//! `GET_VOICE_SETTINGS` and `SET_VOICE_SETTINGS` of the local RPC server over the page's stored choices (`BB` of module
//! 90924, `l6` of 546983 and the handler in 596339).

use super::{
    Context, KEYBOARD_KEY, KEYBOARD_MODIFIER_KEY, Root, Side, Stored, WINDOWS, audio_menu,
    windows_key_name,
};
use dc_rpc::payload::{AudioSide, VoiceSettings};
use dc_voice::devices::DeviceList;
use serde_json::Value;

/// The id of the entry that follows the system's default device. The others go by their names.
const DEFAULT: &str = "default";
/// Keys of a push to talk shortcut a program may set.
const MAX_KEYS: usize = 32;

/// A number with at most two decimals: a gain of 0.1 is a volume of 10.
fn rounded(value: f32) -> f64 {
    (f64::from(value) * 100.).round() / 100.
}

fn side(devices: &[String], chosen: Option<String>, gain: f32) -> AudioSide {
    let default = (DEFAULT.to_owned(), audio_menu::default_device_label());
    AudioSide {
        devices: std::iter::once(default)
            .chain(devices.iter().map(|name| (name.clone(), name.clone())))
            .collect(),
        device: chosen.unwrap_or_else(|| DEFAULT.to_owned()),
        volume: rounded(gain * 100.),
    }
}

/// The name of a shortcut's key (`Qd` of module 350535).
fn key_name([kind, code, _]: [u32; 3]) -> String {
    [KEYBOARD_KEY, KEYBOARD_MODIFIER_KEY]
        .contains(&kind)
        .then(|| windows_key_name(code))
        .flatten()
        .unwrap_or("unknown")
        .to_owned()
}

/// The mode, gain control, echo and noise choices of a `SET_VOICE_SETTINGS`; false when it has none of them.
fn apply(stored: &mut Stored, args: &Value) -> bool {
    let before = stored.clone();
    if let Some(mode) = args["mode"].as_object() {
        let on = mode
            .get("type")
            .map_or(stored.effective().push_to_talk, |kind| {
                kind == "PUSH_TO_TALK"
            });
        let number = |key: &str| {
            mode.get(key)
                .and_then(Value::as_f64)
                .map(|value| value as f32)
        };
        stored.set_mode(on, |stored| {
            if let Some(auto) = mode.get("auto_threshold").and_then(Value::as_bool) {
                stored.auto_threshold = auto;
            }
            if let Some(threshold) = number("threshold") {
                stored.threshold = threshold;
            }
            if let Some(keys) = mode.get("shortcut").and_then(Value::as_array) {
                let part = |key: &Value, name: &str| key[name].as_f64().unwrap_or(0.) as u32;
                stored.shortcut = keys
                    .iter()
                    .take(MAX_KEYS)
                    .map(|key| [part(key, "type"), part(key, "code"), WINDOWS])
                    .collect();
            }
            if let Some(delay) = number("delay") {
                stored.delay = delay;
            }
        });
    }
    if let Some(on) = args["automatic_gain_control"].as_bool() {
        stored.agc = on;
    }
    if let Some(on) = args["echo_cancellation"].as_bool() {
        stored.echo = on;
    }
    // `noiseSuppression` is the standard suppressor. Noise Cancellation is a setting of its own in the official
    // client and one choice of the same list here, so it stays when it is the choice.
    match (args["noise_suppression"].as_bool(), stored.suppression) {
        (Some(true), 2) => stored.suppression = 1,
        (Some(false), 1) => stored.suppression = 2,
        _ => {}
    }
    *stored != before
}

impl Root {
    pub(in crate::ui) fn rpc_voice_settings(&self) -> VoiceSettings {
        // A harness run lists no devices of the computer it runs on.
        let devices = if crate::storage::is_capture_run() {
            DeviceList::default()
        } else {
            dc_voice::devices::watch().latest()
        };
        let prefs = dc_voice::prefs();
        let effective = self.voice.stored.effective();
        VoiceSettings {
            input: side(&devices.inputs, prefs.input_device(), prefs.input_gain()),
            output: side(&devices.outputs, prefs.output_device(), prefs.output_gain()),
            push_to_talk: effective.push_to_talk,
            auto_threshold: effective.auto_threshold,
            threshold: rounded(effective.threshold),
            shortcut: self
                .voice
                .stored
                .shortcut
                .iter()
                .map(|key| (key[0], key[1], key_name(*key)))
                .collect(),
            delay: rounded(effective.delay),
            automatic_gain_control: effective.agc,
            echo_cancellation: effective.echo,
            noise_suppression: effective.suppression == 1,
            // Neither is a setting here: both are at the official default.
            qos: false,
            silence_warning: true,
            deaf: self.self_deaf,
            mute: self.self_mute,
        }
    }

    /// Everything of a `SET_VOICE_SETTINGS` but mute and deafen, in the handler's order.
    pub(in crate::ui) fn rpc_set_voice_settings(&mut self, args: &Value, cx: &mut Context<Self>) {
        for (key, side) in [("input", Side::Input), ("output", Side::Output)] {
            if let Some(device) = args[key]["device_id"].as_str() {
                let device = (device != DEFAULT).then(|| device.to_owned());
                self.set_device(side, device, cx);
            }
            if let Some(volume) = args[key]["volume"].as_f64() {
                audio_menu::store_gain(side, (volume / 100.) as f32);
            }
        }
        if apply(&mut self.voice.stored, args) {
            self.voice_commit();
            self.sync_vad_permission();
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_program_changes_only_the_choices_it_names() {
        let mut stored = Stored::default();
        assert!(!apply(
            &mut stored,
            &json!({"mute": true, "input": {"volume": 10}})
        ));
        assert_eq!(stored, Stored::default());
        let args = json!({"mode": {"type": "PUSH_TO_TALK", "delay": 200,
            "shortcut": [{"type": 0, "code": 65}]}, "echo_cancellation": false});
        assert!(apply(&mut stored, &args));
        let expected = Stored {
            push_to_talk: true,
            delay: 200.,
            shortcut: vec![[0, 65, WINDOWS]],
            echo: false,
            ..Stored::default()
        };
        assert_eq!(stored, expected);
        // A mode without a type keeps the one in use.
        assert!(apply(&mut stored, &json!({"mode": {"threshold": -40}})));
        assert!(stored.push_to_talk);
        assert_eq!(stored.threshold, -40.);
    }

    #[test]
    fn noise_suppression_is_the_standard_one_and_leaves_noise_cancellation() {
        let after = |from: usize, on: bool| {
            let mut stored = Stored {
                suppression: from,
                ..Stored::default()
            };
            apply(&mut stored, &json!({ "noise_suppression": on }));
            stored.suppression
        };
        assert_eq!([after(0, true), after(0, false)], [0, 0]);
        assert_eq!([after(1, true), after(1, false)], [1, 2]);
        assert_eq!([after(2, true), after(2, false)], [1, 2]);
    }

    #[test]
    fn a_shortcut_and_a_device_have_the_official_names() {
        assert_eq!(key_name([KEYBOARD_KEY, 65, WINDOWS]), "a");
        assert_eq!(key_name([1, 4, WINDOWS]), "unknown");
        let side = side(&["Mic".to_owned()], None, 0.1);
        assert_eq!(side.device, "default");
        assert_eq!(side.volume, 10.);
        assert_eq!(side.devices[1], ("Mic".to_owned(), "Mic".to_owned()));
    }
}
