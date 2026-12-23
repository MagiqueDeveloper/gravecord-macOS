//! FixSpotifyEmbeds UI hook (`Vencord/src/plugins/fixSpotifyEmbeds.desktop`): the volume of the Spotify card's
//! previews (`voice_message.rs` applies it).

use crate::plugins::State;
use crate::plugins::fix_spotify_embeds::normalized_volume;

pub(crate) const ID: &str = "FixSpotifyEmbeds";

/// The share of the players' volume a Spotify preview plays at: all of it without the plugin.
pub(in crate::ui) fn share() -> f32 {
    if crate::plugins::bypassed() {
        return 1.;
    }
    crate::plugins::with(share_of)
}

fn share_of(state: &State) -> f32 {
    if !state.is_on(ID) {
        return 1.;
    }
    normalized_volume(state.value(ID, "volume").as_f64().unwrap_or(10.)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_plugin_lowers_a_spotify_preview() {
        let mut state = State::default();
        assert_eq!(share_of(&state), 1.);
        state.set_enabled(ID, true);
        assert_eq!(share_of(&state), 0.1, "the plugin's default");
        state.set_value(ID, "volume", &serde_json::json!(40));
        assert_eq!(share_of(&state), 0.4);
    }
}
