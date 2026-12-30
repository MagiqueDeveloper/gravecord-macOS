//! SuperReactionTweaks (Vencord `src/plugins/superReactionTweaks`, GPL-3.0-or-later): with `superReactByDefault` the
//! emoji picker opened to react starts with Super Reactions on (`isBurstReaction` initial state, intention REACTION),
//! for an account whose own Nitro is real (`premiumTypeActual`, not a plugin's override).
//!
//! `unlimitedSuperReactionPlaying` and `superReactionPlayingLimit` replace the five effects of a kind that play at once
//! (`shouldPlayBurstReaction` in `BURST_REACTION_EFFECT_PLAY`, `burst_effects.rs`). Not part of the pinned client.

use super::super::Root;
use crate::plugins::State;
use serde_json::Value;

const ID: &str = "SuperReactionTweaks";

fn by_default(state: &State) -> bool {
    state.is_on(ID) && state.value(ID, "superReactByDefault") != Value::Bool(false)
}

fn playing_limit(state: &State) -> Option<usize> {
    if !state.is_on(ID) {
        return None;
    }
    if state.value(ID, "unlimitedSuperReactionPlaying") == Value::Bool(true) {
        return Some(usize::MAX);
    }
    Some(
        state
            .value(ID, "superReactionPlayingLimit")
            .as_f64()
            .map_or(20, |limit| limit.max(0.) as usize),
    )
}

/// How many super reaction effects of one kind play in a channel, `None` for the client's own number.
pub(in crate::ui) fn super_reaction_limit() -> Option<usize> {
    if crate::plugins::bypassed() {
        return None;
    }
    crate::plugins::with(playing_limit)
}

impl Root {
    /// The reaction picker's Super Reactions toggle starts on.
    pub(in crate::ui) fn super_react_by_default(&self) -> bool {
        !crate::plugins::bypassed()
            && crate::plugins::with(by_default)
            && self.stores.account.premium_type.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn super_reactions_start_on_only_with_the_switch() {
        let mut state = State::default();
        assert!(!by_default(&state));
        state.set_enabled(ID, true);
        assert!(by_default(&state), "superReactByDefault defaults on");
        state.set_value(ID, "superReactByDefault", &json!(false));
        assert!(!by_default(&state));
    }

    #[test]
    fn the_playing_limit_is_the_plugins_only_while_it_is_on() {
        let mut state = State::default();
        assert_eq!(playing_limit(&state), None);
        state.set_enabled(ID, true);
        assert_eq!(playing_limit(&state), Some(20));
        state.set_value(ID, "superReactionPlayingLimit", &json!(0));
        assert_eq!(playing_limit(&state), Some(0));
        state.set_value(ID, "unlimitedSuperReactionPlaying", &json!(true));
        assert_eq!(playing_limit(&state), Some(usize::MAX));
    }
}
