//! RPCEditor (`src/equicordplugins/rpcEditor/index.tsx`, GPL-3.0-or-later):
//! rewrites outgoing Rich Presence / game activities according to `replacedAppIds` rules.

use crate::plugins::State;
use crate::plugins::rpc_editor::{ReplaceRule, parse_rules, transform_activities};
use serde_json::{Value, json};

const ID: &str = "RPCEditor";

fn read_rules(state: &State) -> Vec<ReplaceRule> {
    if !state.is_on(ID) {
        return Vec::new();
    }
    let raw = state.value(ID, "replacedAppIds");
    parse_rules(&raw)
}

pub(in crate::ui) fn transform(activities: Vec<Value>) -> Vec<Value> {
    if crate::plugins::bypassed() {
        return activities;
    }
    let rules = crate::plugins::with(read_rules);
    transform_activities(activities, &rules)
}

/// Whether the plugin leaves `game` on your status as the game it is: a rule that names it otherwise, or makes it
/// something else than a game, hides what is played.
pub(in crate::ui) fn keeps_game(game: &dc_state::running_games::Game) -> bool {
    crate::plugins::bypassed() || same_game(game, &crate::plugins::with(read_rules))
}

fn same_game(game: &dc_state::running_games::Game, rules: &[ReplaceRule]) -> bool {
    let mut activity = json!({"type": 0, "name": game.name});
    if let Some(id) = &game.id {
        activity["application_id"] = json!(id);
    }
    transform_activities(vec![activity.clone()], rules)
        .first()
        .is_some_and(|out| out["type"] == activity["type"] && out["name"] == activity["name"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_and_rule_loading_follow_rpc_editor() {
        let mut state = State::default();
        assert!(read_rules(&state).is_empty());
        state.set_enabled(ID, true);
        state.set_value(
            ID,
            "replacedAppIds",
            &json!([{"appId": "111", "enabled": true, "newName": "Renamed"}]),
        );
        let rules = read_rules(&state);
        assert_eq!(rules.len(), 1);
        let out = transform_activities(
            vec![json!({"application_id": "111", "name": "Orig"})],
            &rules,
        );
        assert_eq!(out[0]["name"], "Renamed");
    }

    #[test]
    fn a_rule_that_renames_a_game_or_changes_its_type_hides_it() {
        let game = dc_state::running_games::Game {
            id: Some("111".into()),
            name: Some("Orig".into()),
            ..Default::default()
        };
        let with = |rule: Value| same_game(&game, &parse_rules(&json!([rule])));
        assert!(same_game(&game, &[]));
        assert!(with(json!({"appId": "111", "newDetails": "In a match"})));
        assert!(with(json!({"appId": "222", "newName": "Renamed"})));
        assert!(!with(json!({"appId": "111", "newName": "Renamed"})));
        assert!(!with(json!({"appId": "Orig", "newActivityType": 2})));
    }
}
