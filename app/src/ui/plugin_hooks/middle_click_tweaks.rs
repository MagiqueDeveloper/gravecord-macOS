//! MiddleClickTweaks (Equicord `src/equicordplugins/middleClickTweaks`, GPL-3.0-or-later; LimitMiddleClickPaste before):
//! a middle click on a link or a picture of a message opens nothing, as `openScope` says. Its settings for pasting have
//! nothing to do here: a middle click never pastes.

use crate::plugins::State;

const ID: &str = "LimitMiddleClickPaste";

/// What a middle click lands on: an anchor (`isLink`), or the anchor over a picture (`isMedia`, `data-role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Anchor {
    Link,
    Media,
}

fn stops(state: &State, anchor: Anchor) -> bool {
    state.is_on(ID)
        && match state.value(ID, "openScope").as_str() {
            Some("both") => true,
            Some("links") => anchor == Anchor::Link,
            Some("media") => anchor == Anchor::Media,
            _ => false,
        }
}

/// Whether a middle click on `anchor` opens it.
pub(in crate::ui) fn middle_click_opens(anchor: Anchor) -> bool {
    crate::plugins::bypassed() || !crate::plugins::with(|state| stops(state, anchor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_middle_click_opens_what_the_scope_leaves() {
        let stopped =
            |state: &State| [Anchor::Link, Anchor::Media].map(|anchor| stops(state, anchor));
        let mut state = State::default();
        state.set_value(ID, "openScope", &json!("both"));
        assert_eq!(stopped(&state), [false, false], "off");
        state.set_enabled(ID, true);
        for (scope, want) in [
            ("links", [true, false]),
            ("media", [false, true]),
            ("both", [true, true]),
            ("none", [false, false]),
        ] {
            state.set_value(ID, "openScope", &json!(scope));
            assert_eq!(stopped(&state), want, "{scope}");
        }
        let mut fresh = State::default();
        fresh.set_enabled(ID, true);
        assert_eq!(stopped(&fresh), [false, false], "the default");
    }
}
