//! The `SET_ACTIVITY` request schema (module 596339, `Rt[SET_ACTIVITY].request`), checked the way Joi checks it
//! with `convert: false` and the default `abortEarly`: the first failure wins, and its message is Joi's.
//! Objects of the schema accept unknown keys (`O3` is `required().unknown(true)`).

use serde_json::{Map, Value};
use url::Url;

/// `ActivityGamePlatforms` (module 570138).
pub const PLATFORMS: &[&str] = &[
    "xbox",
    "desktop",
    "samsung",
    "ios",
    "android",
    "ps4",
    "ps5",
    "embedded",
    "meta_quest",
];
/// `ActivityType` values the schema accepts: PLAYING, LISTENING, WATCHING, COMPETING (module 350835).
pub const TYPES: &[i64] = &[0, 2, 3, 5];
/// `StatusDisplayType`: NAME, STATE, DETAILS (module 599026).
pub const STATUS_DISPLAY_TYPES: &[i64] = &[0, 1, 2];

type Check = Result<(), String>;

fn join(path: &str, key: &str) -> String {
    format!("{path}.{key}")
}

/// Joi counts string length in UTF-16 code units.
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("\"{label}\" must be of type object"))
}

struct Text {
    min: usize,
    max: usize,
    uri: bool,
}

fn text(value: &Value, label: &str, rules: Text) -> Check {
    let Some(string) = value.as_str() else {
        return Err(format!("\"{label}\" must be a string"));
    };
    if string.is_empty() {
        return Err(format!("\"{label}\" is not allowed to be empty"));
    }
    // Rules run in the order the schema declares them: `uri`, then `min`, then `max`.
    if rules.uri && !is_uri(string) {
        return Err(format!("\"{label}\" must be a valid uri"));
    }
    if length(string) < rules.min {
        return Err(format!(
            "\"{label}\" length must be at least {} characters long",
            rules.min
        ));
    }
    if length(string) > rules.max {
        return Err(format!(
            "\"{label}\" length must be less than or equal to {} characters long",
            rules.max
        ));
    }
    Ok(())
}

/// Joi's `uri()` wants an absolute URI with a scheme (RFC 3986).
fn is_uri(value: &str) -> bool {
    let scheme_ok = value.find(':').is_some_and(|end| {
        let scheme = &value[..end];
        scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    scheme_ok
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
        && (Url::parse(value).is_ok() || !value.contains("//"))
}

fn number(value: &Value, label: &str, min: Option<f64>) -> Result<f64, String> {
    let Some(found) = value.as_f64().filter(|_| value.is_number()) else {
        return Err(format!("\"{label}\" must be a number"));
    };
    if let Some(min) = min.filter(|min| found < *min) {
        return Err(format!(
            "\"{label}\" must be greater than or equal to {min}"
        ));
    }
    Ok(found)
}

fn one_of_numbers(value: &Value, label: &str, allowed: &[i64]) -> Check {
    let found = number(value, label, None)?;
    if allowed.iter().any(|allowed| *allowed as f64 == found) {
        return Ok(());
    }
    let list: Vec<String> = allowed.iter().map(i64::to_string).collect();
    Err(format!("\"{label}\" must be one of [{}]", list.join(", ")))
}

fn array<'a>(
    value: &'a Value,
    label: &str,
    min: usize,
    max: usize,
) -> Result<&'a Vec<Value>, String> {
    let Some(items) = value.as_array() else {
        return Err(format!("\"{label}\" must be an array"));
    };
    if items.len() < min {
        return Err(format!("\"{label}\" must contain at least {min} items"));
    }
    if items.len() > max {
        return Err(format!(
            "\"{label}\" must contain less than or equal to {max} items"
        ));
    }
    Ok(items)
}

/// Validates the `args` of a `SET_ACTIVITY` request. `None` is an absent `args`.
pub fn set_activity(args: Option<&Value>) -> Check {
    let Some(args) = args else {
        return Err("\"value\" is required".into());
    };
    let args = object(args, "value")?;
    if let Some(pid) = args.get("pid") {
        number(pid, "pid", Some(0.0))?;
    }
    match args.get("activity") {
        None | Some(Value::Null) => Ok(()),
        Some(activity) => activity_object(activity),
    }
}

fn optional<T>(
    map: &Map<String, Value>,
    key: &str,
    check: impl FnOnce(&Value) -> Result<T, String>,
) -> Check {
    match map.get(key) {
        Some(value) => check(value).map(|_| ()),
        None => Ok(()),
    }
}

fn secret(inner: &Map<String, Value>, label: &str, key: &str) -> Check {
    optional(inner, key, |v| {
        text(
            v,
            &join(label, key),
            Text {
                min: 2,
                max: 128,
                uri: false,
            },
        )
    })
}

fn activity_object(activity: &Value) -> Check {
    let p = "activity";
    let map = object(activity, p)?;
    let string = |key: &str, min, max, uri| {
        optional(map, key, |value| {
            text(value, &join(p, key), Text { min, max, uri })
        })
    };
    string("name", 1, 128, false)?;
    string("state", 2, 128, false)?;
    string("state_url", 1, 256, true)?;
    string("details", 2, 128, false)?;
    string("details_url", 1, 256, true)?;
    optional(map, "timestamps", |value| {
        let label = join(p, "timestamps");
        let inner = object(value, &label)?;
        for key in ["start", "end"] {
            optional(inner, key, |v| number(v, &join(&label, key), Some(1.0)))?;
        }
        Ok(())
    })?;
    optional(map, "assets", |value| {
        let label = join(p, "assets");
        let inner = object(value, &label)?;
        let rules = [
            ("large_image", 1, 300, false),
            ("large_text", 2, 128, false),
            ("large_url", 1, 256, true),
            ("small_image", 1, 300, false),
            ("small_text", 2, 128, false),
            ("small_url", 1, 256, true),
            ("invite_cover_image", 1, 300, false),
        ];
        for (key, min, max, uri) in rules {
            optional(inner, key, |v| {
                text(v, &join(&label, key), Text { min, max, uri })
            })?;
        }
        Ok(())
    })?;
    optional(map, "party", |value| {
        let label = join(p, "party");
        let inner = object(value, &label)?;
        secret(inner, &label, "id")?;
        optional(inner, "size", |v| {
            let size_label = join(&label, "size");
            let items = v
                .as_array()
                .ok_or_else(|| format!("\"{size_label}\" must be an array"))?;
            for (index, item) in items.iter().enumerate() {
                number(item, &format!("{size_label}[{index}]"), Some(0.0))?;
            }
            if items.len() != 2 {
                return Err(format!("\"{size_label}\" must contain 2 items"));
            }
            Ok(())
        })?;
        optional(inner, "privacy", |v| {
            one_of_numbers(v, &join(&label, "privacy"), &[0, 1])
        })
    })?;
    optional(map, "secrets", |value| {
        let label = join(p, "secrets");
        let inner = object(value, &label)?;
        for key in ["match", "join", "spectate"] {
            secret(inner, &label, key)?;
        }
        Ok(())
    })?;
    optional(map, "buttons", |value| {
        let label = join(p, "buttons");
        let items = array(value, &label, 1, 2)?;
        for (index, item) in items.iter().enumerate() {
            let item_label = format!("{label}[{index}]");
            let inner = object(item, &item_label)?;
            for (key, max, uri) in [("label", 32, false), ("url", 512, true)] {
                let Some(found) = inner.get(key) else {
                    return Err(format!("\"{item_label}.{key}\" is required"));
                };
                text(found, &join(&item_label, key), Text { min: 1, max, uri })?;
            }
        }
        Ok(())
    })?;
    optional(map, "instance", |value| {
        if value.is_boolean() {
            Ok(())
        } else {
            Err(format!("\"{}\" must be a boolean", join(p, "instance")))
        }
    })?;
    optional(map, "supported_platforms", |value| {
        let label = join(p, "supported_platforms");
        let items = array(value, &label, 1, 10)?;
        for (index, item) in items.iter().enumerate() {
            let item_label = format!("{label}[{index}]");
            if !item.is_string() {
                return Err(format!("\"{item_label}\" must be a string"));
            }
            if !item.as_str().is_some_and(|name| PLATFORMS.contains(&name)) {
                return Err(format!(
                    "\"{item_label}\" must be one of [{}]",
                    PLATFORMS.join(", ")
                ));
            }
        }
        Ok(())
    })?;
    optional(map, "type", |value| {
        one_of_numbers(value, &join(p, "type"), TYPES)
    })?;
    optional(map, "status_display_type", |value| {
        one_of_numbers(value, &join(p, "status_display_type"), STATUS_DISPLAY_TYPES)
    })
}

/// The `args` object of a request (`required().unknown(true)`).
fn request(args: Option<&Value>) -> Result<&Map<String, Value>, String> {
    object(args.ok_or("\"value\" is required")?, "value")
}

fn required<'a>(map: &'a Map<String, Value>, key: &str, label: &str) -> Result<&'a Value, String> {
    map.get(key).ok_or_else(|| format!("\"{label}\" is required"))
}

/// `string()`: not empty.
fn word(value: &Value, label: &str) -> Check {
    text(
        value,
        label,
        Text {
            min: 1,
            max: usize::MAX,
            uri: false,
        },
    )
}

/// `string().allow(null)`.
fn word_or_null(value: &Value, label: &str) -> Check {
    if value.is_null() {
        Ok(())
    } else {
        word(value, label)
    }
}

/// `string().allow("")`.
fn any_text(value: &Value, label: &str) -> Check {
    if value.is_string() {
        Ok(())
    } else {
        Err(format!("\"{label}\" must be a string"))
    }
}

fn flag(value: &Value, label: &str) -> Check {
    if value.is_boolean() {
        Ok(())
    } else {
        Err(format!("\"{label}\" must be a boolean"))
    }
}

/// `number().min(min).max(max)`.
fn within(value: &Value, label: &str, min: f64, max: f64) -> Check {
    if number(value, label, Some(min))? > max {
        return Err(format!("\"{label}\" must be less than or equal to {max}"));
    }
    Ok(())
}

/// `alternatives().try(string().allow(""), array().items(string().allow("")))`.
fn scopes(value: &Value, label: &str) -> Check {
    match value {
        Value::String(_) => Ok(()),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(index, item)| any_text(item, &format!("{label}[{index}]"))),
        _ => Err(format!("\"{label}\" must be one of [string, array]")),
    }
}

/// `string().valid(...)`: the list is checked before the type.
fn one_of(value: &Value, label: &str, allowed: &[String]) -> Check {
    if value.as_str().is_some_and(|text| allowed.iter().any(|one| one == text)) {
        Ok(())
    } else {
        Err(format!("\"{label}\" must be one of [{}]", allowed.join(", ")))
    }
}

/// `InputModes` (`TBI` of module 652215), in its order.
const INPUT_MODES: [&str; 2] = ["PUSH_TO_TALK", "VOICE_ACTIVITY"];
/// The longest wait a request can ask for, in seconds.
const MAX_TIMEOUT: f64 = 60.;

/// The ids `SET_VOICE_SETTINGS` accepts as devices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Devices {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// Validates the `args` of a command of this server, except `SET_ACTIVITY` and `SET_VOICE_SETTINGS`. A command
/// without a schema takes anything.
pub(crate) fn command(name: &str, args: Option<&Value>) -> Check {
    match name {
        "AUTHORIZE" => {
            let map = request(args)?;
            optional(map, "client_id", |v| any_text(v, "client_id"))?;
            optional(map, "scope", |v| scopes(v, "scope"))?;
            optional(map, "scopes", |v| scopes(v, "scopes"))?;
            for key in [
                "response_type",
                "code_challenge",
                "code_challenge_method",
                "state",
                "prompt",
                "nonce",
            ] {
                optional(map, key, |v| any_text(v, key))?;
            }
            Ok(())
        }
        "AUTHENTICATE" => optional(request(args)?, "access_token", |v| {
            word_or_null(v, "access_token")
        }),
        "GET_CHANNEL" => word(required(request(args)?, "channel_id", "channel_id")?, "channel_id"),
        "GET_CHANNELS" => optional(request(args)?, "guild_id", |v| {
            if v.is_null() { Ok(()) } else { any_text(v, "guild_id") }
        }),
        "SELECT_VOICE_CHANNEL" => {
            let map = request(args)?;
            optional(map, "channel_id", |v| word_or_null(v, "channel_id"))?;
            optional(map, "expected_channel_id", |v| word(v, "expected_channel_id"))?;
            optional(map, "timeout", |v| within(v, "timeout", 0., MAX_TIMEOUT))?;
            optional(map, "force", |v| flag(v, "force"))?;
            optional(map, "navigate", |v| flag(v, "navigate"))
        }
        "SELECT_TEXT_CHANNEL" => {
            let map = request(args)?;
            optional(map, "channel_id", |v| word_or_null(v, "channel_id"))?;
            optional(map, "timeout", |v| within(v, "timeout", 0., MAX_TIMEOUT))
        }
        "GET_GUILD" => {
            let map = request(args)?;
            word(required(map, "guild_id", "guild_id")?, "guild_id")?;
            optional(map, "timeout", |v| within(v, "timeout", 0., MAX_TIMEOUT))
        }
        "SET_USER_VOICE_SETTINGS" => {
            let map = request(args)?;
            word(required(map, "user_id", "user_id")?, "user_id")?;
            optional(map, "pan", |v| {
                let pan = object(v, "pan")?;
                for side in ["left", "right"] {
                    let label = join("pan", side);
                    within(required(pan, side, &label)?, &label, 0., 1.)?;
                }
                Ok(())
            })?;
            optional(map, "volume", |v| within(v, "volume", 0., 200.))?;
            optional(map, "mute", |v| flag(v, "mute"))
        }
        "PLAY_SOUNDBOARD_SOUND" => {
            let map = request(args)?;
            optional(map, "guild_id", |v| word(v, "guild_id"))?;
            optional(map, "sound_id", |v| word(v, "sound_id"))
        }
        "TOGGLE_SCREENSHARE" => match args {
            Some(args) => optional(object(args, "value")?, "pid", |v| {
                number(v, "pid", Some(0.)).map(|_| ())
            }),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// Validates the `args` of `SET_VOICE_SETTINGS`.
pub(crate) fn voice_settings(args: Option<&Value>, devices: &Devices) -> Check {
    let map = request(args)?;
    for (side, ids, top) in [("input", &devices.inputs, 100.), ("output", &devices.outputs, 200.)] {
        optional(map, side, |v| {
            let inner = object(v, side)?;
            optional(inner, "device_id", |v| one_of(v, &join(side, "device_id"), ids))?;
            optional(inner, "volume", |v| within(v, &join(side, "volume"), 0., top))
        })?;
    }
    optional(map, "mode", |v| {
        let mode = object(v, "mode")?;
        optional(mode, "type", |v| {
            one_of(v, "mode.type", &INPUT_MODES.map(str::to_owned))
        })?;
        optional(mode, "auto_threshold", |v| flag(v, "mode.auto_threshold"))?;
        optional(mode, "threshold", |v| within(v, "mode.threshold", -100., 0.))?;
        optional(mode, "shortcut", |v| {
            for (index, key) in array(v, "mode.shortcut", 0, usize::MAX)?.iter().enumerate() {
                let label = format!("mode.shortcut[{index}]");
                let key = object(key, &label)?;
                let (kind, code) = (join(&label, "type"), join(&label, "code"));
                within(required(key, "type", &kind)?, &kind, 0., 3.)?;
                number(required(key, "code", &code)?, &code, None)?;
                optional(key, "name", |v| word(v, &join(&label, "name")))?;
            }
            Ok(())
        })?;
        optional(mode, "delay", |v| within(v, "mode.delay", 0., 2000.))
    })?;
    for key in [
        "automatic_gain_control",
        "echo_cancellation",
        "noise_suppression",
        "qos",
        "silence_warning",
        "deaf",
        "mute",
    ] {
        optional(map, key, |v| flag(v, key))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(activity: Value) -> Check {
        set_activity(Some(&json!({"pid": 4, "activity": activity})))
    }

    #[test]
    fn the_example_activity_of_a_real_game_is_valid() {
        assert_eq!(
            check(json!({
                "details": "In the menus",
                "state": "New Game+ 4/4",
                "timestamps": {"start": 1794312327},
                "assets": {"large_image": "pt", "large_text": "P.T. PC Port"},
            })),
            Ok(())
        );
    }

    #[test]
    fn a_missing_object_a_wrong_type_and_a_negative_pid_are_refused() {
        assert_eq!(set_activity(None), Err("\"value\" is required".into()));
        assert_eq!(
            set_activity(Some(&json!(3))),
            Err("\"value\" must be of type object".into())
        );
        assert_eq!(
            set_activity(Some(&json!({"pid": "4"}))),
            Err("\"pid\" must be a number".into())
        );
        assert_eq!(
            set_activity(Some(&json!({"pid": -1}))),
            Err("\"pid\" must be greater than or equal to 0".into())
        );
        assert_eq!(set_activity(Some(&json!({"activity": null}))), Ok(()));
        assert_eq!(set_activity(Some(&json!({"pid": 0}))), Ok(()));
    }

    #[test]
    fn string_limits_are_the_official_ones() {
        assert_eq!(
            check(json!({"state": "a"})),
            Err("\"activity.state\" length must be at least 2 characters long".into())
        );
        assert_eq!(
            check(json!({"details": "x".repeat(129)})),
            Err(
                "\"activity.details\" length must be less than or equal to 128 characters long"
                    .into()
            )
        );
        assert_eq!(
            check(json!({"name": ""})),
            Err("\"activity.name\" is not allowed to be empty".into())
        );
        assert_eq!(check(json!({"name": "x".repeat(128)})), Ok(()));
        assert_eq!(
            check(json!({"assets": {"large_image": "x".repeat(301)}})),
            Err("\"activity.assets.large_image\" length must be less than or equal to 300 characters long".into())
        );
        assert_eq!(
            check(json!({"state": 5})),
            Err("\"activity.state\" must be a string".into())
        );
    }

    #[test]
    fn two_utf16_units_satisfy_the_two_character_minimum() {
        assert_eq!(check(json!({"state": "😀"})), Ok(()));
    }

    #[test]
    fn urls_need_a_scheme() {
        assert_eq!(
            check(json!({"state_url": "not a url"})),
            Err("\"activity.state_url\" must be a valid uri".into())
        );
        assert_eq!(
            check(json!({"details_url": "https://example.com/x"})),
            Ok(())
        );
    }

    #[test]
    fn timestamps_party_and_buttons_follow_their_limits() {
        assert_eq!(
            check(json!({"timestamps": {"start": 0}})),
            Err("\"activity.timestamps.start\" must be greater than or equal to 1".into())
        );
        assert_eq!(
            check(json!({"party": {"id": "ab", "size": [1]}})),
            Err("\"activity.party.size\" must contain 2 items".into())
        );
        assert_eq!(
            check(json!({"party": {"id": "ab", "size": [1, 4], "privacy": 1}})),
            Ok(())
        );
        assert_eq!(
            check(json!({"party": {"privacy": 2}})),
            Err("\"activity.party.privacy\" must be one of [0, 1]".into())
        );
        assert_eq!(
            check(json!({"buttons": []})),
            Err("\"activity.buttons\" must contain at least 1 items".into())
        );
        let button = json!({"label": "a", "url": "https://a.b"});
        assert_eq!(
            check(json!({"buttons": [button, button, button]})),
            Err("\"activity.buttons\" must contain less than or equal to 2 items".into())
        );
        assert_eq!(
            check(json!({"buttons": [{"label": "a"}]})),
            Err("\"activity.buttons[0].url\" is required".into())
        );
        assert_eq!(check(json!({"buttons": [button]})), Ok(()));
    }

    #[test]
    fn type_and_platforms_take_only_listed_values() {
        assert_eq!(
            check(json!({"type": 1})),
            Err("\"activity.type\" must be one of [0, 2, 3, 5]".into())
        );
        assert_eq!(check(json!({"type": 2})), Ok(()));
        assert_eq!(
            check(json!({"supported_platforms": ["toaster"]})),
            Err("\"activity.supported_platforms[0]\" must be one of [xbox, desktop, samsung, ios, android, ps4, ps5, embedded, meta_quest]".into())
        );
        assert_eq!(
            check(json!({"status_display_type": 3})),
            Err("\"activity.status_display_type\" must be one of [0, 1, 2]".into())
        );
    }

    #[test]
    fn unknown_keys_are_allowed_inside_objects() {
        assert_eq!(
            set_activity(Some(&json!({"extra": 1, "activity": {"x": 1}}))),
            Ok(())
        );
    }

    #[test]
    fn command_arguments_are_refused_with_joi_messages() {
        let refused = |name: &str, args: Value, message: &str| {
            assert_eq!(command(name, Some(&args)), Err(message.to_owned()), "{name} {args}");
        };
        refused("GET_CHANNEL", json!({}), "\"channel_id\" is required");
        refused("GET_CHANNEL", json!({"channel_id": 5}), "\"channel_id\" must be a string");
        refused("GET_GUILD", json!({"guild_id": ""}), "\"guild_id\" is not allowed to be empty");
        refused(
            "GET_GUILD",
            json!({"guild_id": "1", "timeout": 61}),
            "\"timeout\" must be less than or equal to 60",
        );
        refused("SELECT_VOICE_CHANNEL", json!({"force": 1}), "\"force\" must be a boolean");
        refused("AUTHORIZE", json!({"scopes": 4}), "\"scopes\" must be one of [string, array]");
        refused("AUTHORIZE", json!({"scopes": ["rpc", 4]}), "\"scopes[1]\" must be a string");
        refused("AUTHENTICATE", json!({"access_token": 1}), "\"access_token\" must be a string");
        refused("SET_USER_VOICE_SETTINGS", json!({"volume": 10}), "\"user_id\" is required");
        refused(
            "SET_USER_VOICE_SETTINGS",
            json!({"user_id": "1", "pan": {"left": 1}}),
            "\"pan.right\" is required",
        );
        refused("TOGGLE_SCREENSHARE", json!({"pid": -1}), "\"pid\" must be greater than or equal to 0");
        assert_eq!(command("GET_CHANNEL", None), Err("\"value\" is required".into()));
        assert_eq!(command("TOGGLE_SCREENSHARE", None), Ok(()));
        assert_eq!(command("GET_GUILDS", None), Ok(()));
        assert_eq!(command("GET_CHANNELS", Some(&json!({"guild_id": null}))), Ok(()));
        assert_eq!(command("SELECT_VOICE_CHANNEL", Some(&json!({"channel_id": null}))), Ok(()));
    }

    #[test]
    fn voice_settings_take_known_devices_and_official_ranges() {
        let devices = Devices {
            inputs: vec!["default".into(), "mic".into()],
            outputs: vec!["default".into()],
        };
        let check = |args: Value| voice_settings(Some(&args), &devices);
        assert_eq!(
            check(json!({
                "input": {"device_id": "mic", "volume": 100}, "output": {"volume": 200},
                "mode": {"type": "PUSH_TO_TALK", "auto_threshold": true, "threshold": -60, "delay": 20,
                    "shortcut": [{"type": 0, "code": 65, "name": "a"}]},
                "mute": true, "other": 1
            })),
            Ok(())
        );
        for (args, message) in [
            (json!({"input": {"device_id": "x"}}), "\"input.device_id\" must be one of [default, mic]"),
            (json!({"input": {"volume": 101}}), "\"input.volume\" must be less than or equal to 100"),
            (json!({"output": {"volume": -1}}), "\"output.volume\" must be greater than or equal to 0"),
            (json!({"mode": {"type": "x"}}), "\"mode.type\" must be one of [PUSH_TO_TALK, VOICE_ACTIVITY]"),
            (json!({"mode": {"threshold": 1}}), "\"mode.threshold\" must be less than or equal to 0"),
            (json!({"mode": {"shortcut": [{"type": 0}]}}), "\"mode.shortcut[0].code\" is required"),
            (json!({"deaf": null}), "\"deaf\" must be a boolean"),
        ] {
            assert_eq!(check(args), Err(message.to_owned()));
        }
        assert_eq!(voice_settings(None, &devices), Err("\"value\" is required".into()));
    }
}
