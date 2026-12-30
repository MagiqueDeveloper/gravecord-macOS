//! FastDeleteChannels (`src/equicordplugins/fastDeleteChannels/index.tsx`, GPL-3.0-or-later):
//! a trash icon on the rows of the channels and threads you may manage, which deletes at once. Every press and release of
//! a key decides anew whether it shows (`handleKeys` on `keydown` and `keyup`): it comes with the key and its modifiers
//! and stays until another key moves, so it can be clicked with the key let go and the modifiers held.

use super::super::Root;
use crate::net::Request;
use crate::plugins::State;
use crate::plugins::fast_delete_channels::{HeldKeyState, HotkeyRule, hotkey_active};
use dc_state::permissions::MANAGE_CHANNELS;
use dc_state::{Channel, Id};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, Keystroke, Modifiers, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px, rgb, svg,
};
use std::cell::RefCell;

const ID: &str = "FastDeleteChannels";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Config {
    key_bind: String,
    req_ctrl: bool,
    req_shift: bool,
    req_alt: bool,
}

/// The last key event: its key, and the modifiers held with it.
#[derive(Default)]
struct HeldKey {
    key: Option<String>,
    ctrl: bool,
    shift: bool,
    alt: bool,
    platform: bool,
}

impl HeldKey {
    /// A key was pressed or let go; whether anything is new.
    fn key(&mut self, key: &str, held: Modifiers) -> bool {
        let same = self.key.as_deref() == Some(key)
            && self.ctrl == held.control
            && self.shift == held.shift
            && self.alt == held.alt
            && self.platform == held.platform;
        if !same {
            self.key = Some(key.to_owned());
            self.ctrl = held.control;
            self.shift = held.shift;
            self.alt = held.alt;
            self.platform = held.platform;
        }
        !same
    }

    /// A modifier was pressed or let go: it is the key of the event.
    fn modifiers(&mut self, held: Modifiers) -> bool {
        let key = if self.ctrl != held.control {
            "control"
        } else if self.shift != held.shift {
            "shift"
        } else if self.alt != held.alt {
            "alt"
        } else if self.platform != held.platform {
            "platform"
        } else {
            return false;
        };
        self.key(key, held)
    }
}

thread_local! {
    static HELD: RefCell<HeldKey> = RefCell::new(HeldKey::default());
}

fn read_in(state: &State) -> Option<Config> {
    if !state.is_on(ID) {
        return None;
    }
    Some(Config {
        key_bind: state
            .value(ID, "keyBind")
            .as_str()
            .unwrap_or("KeyZ")
            .to_owned(),
        req_ctrl: state.value(ID, "reqCtrl").as_bool().unwrap_or(true),
        req_shift: state.value(ID, "reqShift").as_bool().unwrap_or(true),
        req_alt: state.value(ID, "reqAlt").as_bool().unwrap_or(false),
    })
}

pub(in crate::ui) fn trash_mode_active() -> bool {
    if crate::plugins::bypassed() {
        return false;
    }
    let Some(cfg) = crate::plugins::with(read_in) else {
        return false;
    };
    HELD.with(|c| {
        let h = c.borrow();
        hotkey_active(
            HeldKeyState {
                key: h.key.as_deref(),
                ctrl: h.ctrl,
                shift: h.shift,
                alt: h.alt,
            },
            HotkeyRule {
                bind: &cfg.key_bind,
                req_ctrl: cfg.req_ctrl,
                req_shift: cfg.req_shift,
                req_alt: cfg.req_alt,
            },
        )
    })
}

impl Root {
    pub(in crate::ui) fn fast_delete_key(&self, ks: &Keystroke, cx: &mut Context<Self>) {
        if crate::plugins::bypassed() || crate::plugins::with(read_in).is_none() {
            return;
        }
        if HELD.with(|held| held.borrow_mut().key(&ks.key, ks.modifiers)) {
            cx.notify();
        }
    }

    pub(in crate::ui) fn fast_delete_modifiers(&self, m: Modifiers, cx: &mut Context<Self>) {
        if crate::plugins::bypassed() || crate::plugins::with(read_in).is_none() {
            return;
        }
        if HELD.with(|held| held.borrow_mut().modifiers(m)) {
            cx.notify();
        }
    }

    /// The icon of a channel or thread `id`; a thread is managed with its channel's rights.
    pub(in crate::ui) fn fast_delete_channel_button(
        &self,
        id: Id,
        rights: Option<&Channel>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !trash_mode_active()
            || !rights.is_some_and(|channel| self.can_in_channel(channel, MANAGE_CHANNELS))
        {
            return None;
        }
        Some(
            div()
                .id(SharedString::from(format!("fast-del-chan-{id}")))
                .flex_none()
                .cursor_pointer()
                .child(
                    svg()
                        .path("icons/clips_trash.svg")
                        .size(px(16.))
                        .flex_none()
                        .text_color(rgb(0xed4245)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let _ = this.requests.send(Request::Rest {
                        key: Some(format!("fast-delete-channel:{id}")),
                        method: reqwest::Method::DELETE,
                        route: format!("/channels/{id}"),
                        body: None,
                    });
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_all_settings() {
        let mut state = State::default();
        assert!(read_in(&state).is_none());
        state.set_enabled(ID, true);
        let cfg = read_in(&state).unwrap();
        assert_eq!(cfg.key_bind, "KeyZ");
        assert!(cfg.req_ctrl);
        assert!(cfg.req_shift);
        assert!(!cfg.req_alt);
    }
    #[test]
    fn the_icon_stays_after_the_key_until_another_key_moves() {
        let shown = |held: &HeldKey| {
            hotkey_active(
                HeldKeyState {
                    key: held.key.as_deref(),
                    ctrl: held.ctrl,
                    shift: held.shift,
                    alt: held.alt,
                },
                HotkeyRule {
                    bind: "KeyZ",
                    req_ctrl: true,
                    req_shift: true,
                    req_alt: false,
                },
            )
        };
        let both = Modifiers {
            control: true,
            shift: true,
            ..Modifiers::default()
        };
        let mut held = HeldKey::default();
        held.modifiers(both);
        assert!(!shown(&held));
        assert!(held.key("z", both));
        assert!(shown(&held));
        // Z let go with the modifiers still held.
        assert!(!held.key("z", both));
        assert!(shown(&held));
        assert!(held.modifiers(Modifiers {
            shift: false,
            ..both
        }));
        assert!(!shown(&held));
    }
}
