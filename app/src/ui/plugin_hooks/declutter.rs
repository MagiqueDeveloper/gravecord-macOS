//! Declutter (Equicord `src/equicordplugins/declutter`, GPL-3.0-or-later):
//! removes optional cosmetic and non-essential UI chrome when enabled.

use crate::parity::Parity;
use crate::plugins::State;
use dc_state::User;
use gpui::{AnyElement, div, prelude::*, px, relative};
use serde_json::Value;

const ID: &str = "Declutter";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) struct Settings {
    pub remove_avatar_decoration: bool,
    pub remove_nameplate: bool,
    pub remove_profile_effect: bool,
    pub remove_profile_frame: bool,
    pub remove_clan_tag: bool,
    pub remove_display_name_styles: bool,
    pub always_show_username: bool,
    // Not Equicord's: the username and the status together.
    pub username_with_status: bool,
    pub remove_shop_above_dms: bool,
    pub remove_quests_above_dms: bool,
    pub remove_library_above_dms: bool,
    pub remove_family_center_above_dms: bool,
    pub remove_server_boost_info: bool,
    pub remove_billing_settings: bool,
    pub remove_gift_button: bool,
    // Not Equicord's: the text area's other buttons.
    pub remove_gif_button: bool,
    pub remove_sticker_button: bool,
    pub remove_emoji_button: bool,
    pub remove_apps_button: bool,
    // Not Equicord's: the marks of calls, streams and events on the server list.
    pub remove_server_call_icons: bool,
    pub remove_unavailable_emoji_picker: bool,
    pub remove_audio_menus: bool,
    pub remove_button_tooltips: bool,
    pub remove_account_popout_badges: bool,
    pub remove_account_popout_orbs: bool,
    pub remove_invisible_warning: bool,
}

pub(in crate::ui) fn read_in(state: &State) -> Option<Settings> {
    if crate::plugins::bypassed() || !state.is_on(ID) {
        return None;
    }
    Some(Settings {
        remove_avatar_decoration: state.value(ID, "removeAvatarDecoration") == Value::Bool(true),
        remove_nameplate: state.value(ID, "removeNameplate") == Value::Bool(true),
        remove_profile_effect: state.value(ID, "removeProfileEffect") == Value::Bool(true),
        remove_profile_frame: state.value(ID, "removeProfileFrame") == Value::Bool(true),
        remove_clan_tag: state.value(ID, "removeClanTag") == Value::Bool(true),
        remove_display_name_styles: state.value(ID, "removeDisplayNameStyles") == Value::Bool(true),
        always_show_username: state.value(ID, "alwaysShowUsername") == Value::Bool(true),
        username_with_status: state.value(ID, "usernameWithStatus") == Value::Bool(true),
        remove_shop_above_dms: state.value(ID, "removeShopAboveDms") == Value::Bool(true),
        remove_quests_above_dms: state.value(ID, "removeQuestsAboveDms") == Value::Bool(true),
        remove_library_above_dms: state.value(ID, "removeLibraryAboveDms") == Value::Bool(true),
        remove_family_center_above_dms: state.value(ID, "removeFamilyCenterAboveDms")
            == Value::Bool(true),
        remove_server_boost_info: state.value(ID, "removeServerBoostInfo") == Value::Bool(true),
        remove_billing_settings: state.value(ID, "removeBillingSettings") == Value::Bool(true),
        remove_gift_button: state.value(ID, "removeGiftButton") == Value::Bool(true),
        remove_gif_button: state.value(ID, "removeGifButton") == Value::Bool(true),
        remove_sticker_button: state.value(ID, "removeStickerButton") == Value::Bool(true),
        remove_emoji_button: state.value(ID, "removeEmojiButton") == Value::Bool(true),
        remove_apps_button: state.value(ID, "removeAppsButton") == Value::Bool(true),
        remove_server_call_icons: state.value(ID, "removeServerCallIcons") == Value::Bool(true),
        remove_unavailable_emoji_picker: state.value(ID, "removeUnavailableEmojiPicker")
            == Value::Bool(true),
        remove_audio_menus: state.value(ID, "removeAudioMenus") == Value::Bool(true),
        remove_button_tooltips: state.value(ID, "removeButtonTooltips") == Value::Bool(true),
        remove_account_popout_badges: state.value(ID, "removeAccountPopoutBadges")
            == Value::Bool(true),
        remove_account_popout_orbs: state.value(ID, "removeAccountPopoutOrbs") == Value::Bool(true),
        remove_invisible_warning: state.value(ID, "removeInvisibleWarning") == Value::Bool(true),
    })
}

fn check(pred: impl FnOnce(Settings) -> bool) -> bool {
    let active = crate::plugins::kept(read_in).is_some_and(pred);
    if active {
        crate::plugins::note(ID);
    }
    active
}

pub(in crate::ui) fn hides_avatar_decoration() -> bool {
    check(|s| s.remove_avatar_decoration)
}

pub(in crate::ui) fn hides_nameplate() -> bool {
    check(|s| s.remove_nameplate)
}

pub(in crate::ui) fn hides_profile_effect() -> bool {
    check(|s| s.remove_profile_effect)
}

pub(in crate::ui) fn hides_profile_frame() -> bool {
    check(|s| s.remove_profile_frame)
}

pub(in crate::ui) fn hides_clan_tag() -> bool {
    check(|s| s.remove_clan_tag)
}

pub(in crate::ui) fn hides_display_name_styles() -> bool {
    check(|s| s.remove_display_name_styles)
}

pub(in crate::ui) fn always_shows_username() -> bool {
    check(|s| s.always_show_username)
}

/// The account panel shows the username and the status together, and nothing changes under the pointer. It goes before
/// [`always_shows_username`].
pub(in crate::ui) fn shows_username_with_status() -> bool {
    check(|s| s.username_with_status)
}

/// The most of the line the username takes: a longer one is cut, so a part of the status is always there.
const USERNAME_SHARE: f32 = 0.65;

/// Whether the username says what the name above it says already; usernames have no capitals.
fn same_name(name: &str, username: &str) -> bool {
    name.trim().to_lowercase() == username.to_lowercase()
}

/// `username · status` on one line, which the account panel has under the name. Only the status where the username is
/// the name.
pub(in crate::ui) fn username_with_status(user: &User, status: AnyElement) -> gpui::Div {
    let status = div()
        .parity("panel-status")
        .flex_1()
        .min_w_0()
        .truncate()
        .child(status);
    let line = div().min_w_0().flex().items_center();
    if same_name(user.display_name(), &user.username) {
        return line.child(status);
    }
    line.child(
        div()
            .parity("panel-username")
            .flex_none()
            .max_w(relative(USERNAME_SHARE))
            .truncate()
            .child(user.username.clone()),
    )
    .child(div().flex_none().mx(px(4.)).child("·"))
    .child(status)
}

pub(in crate::ui) fn hides_home_link(link_id: &str) -> bool {
    check(|s| match link_id {
        "shop" => s.remove_shop_above_dms,
        "quests" => s.remove_quests_above_dms,
        "library" => s.remove_library_above_dms,
        "family-center" => s.remove_family_center_above_dms,
        _ => false,
    })
}

pub(in crate::ui) fn hides_server_boost_info() -> bool {
    check(|s| s.remove_server_boost_info)
}

pub(in crate::ui) fn hides_billing_settings() -> bool {
    check(|s| s.remove_billing_settings)
}

pub(in crate::ui) fn hides_gift_button() -> bool {
    check(|s| s.remove_gift_button)
}

pub(in crate::ui) fn hides_gif_button() -> bool {
    check(|s| s.remove_gif_button)
}

pub(in crate::ui) fn hides_sticker_button() -> bool {
    check(|s| s.remove_sticker_button)
}

pub(in crate::ui) fn hides_emoji_button() -> bool {
    check(|s| s.remove_emoji_button)
}

pub(in crate::ui) fn hides_apps_button() -> bool {
    check(|s| s.remove_apps_button)
}

pub(in crate::ui) fn hides_server_call_icons() -> bool {
    check(|s| s.remove_server_call_icons)
}

pub(in crate::ui) fn hides_unavailable_emoji_picker() -> bool {
    check(|s| s.remove_unavailable_emoji_picker)
}

pub(in crate::ui) fn hides_audio_menus() -> bool {
    check(|s| s.remove_audio_menus)
}

pub(in crate::ui) fn hides_button_tooltips() -> bool {
    check(|s| s.remove_button_tooltips)
}

pub(in crate::ui) fn hides_account_badges() -> bool {
    check(|s| s.remove_account_popout_badges)
}

pub(in crate::ui) fn hides_account_orbs() -> bool {
    check(|s| s.remove_account_popout_orbs)
}

pub(in crate::ui) fn hides_invisible_warning() -> bool {
    check(|s| s.remove_invisible_warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_keeps_all_ui_elements_visible() {
        assert!(read_in(&State::default()).is_none());
        let mut st = State::default();
        st.set_enabled(ID, true);
        let settings = read_in(&st).expect("enabled");
        assert!(settings.remove_nameplate);
        assert!(settings.remove_gift_button);
        // The buttons Equicord's plugin leaves alone go only when asked to.
        assert!(!settings.remove_gif_button && !settings.remove_sticker_button);
        assert!(!settings.remove_emoji_button && !settings.remove_apps_button);
        assert!(!settings.remove_server_call_icons);
        assert!(!settings.remove_avatar_decoration);
        assert!(!settings.remove_button_tooltips);
        assert!(!settings.username_with_status);
    }

    #[test]
    fn a_name_that_is_the_username_is_not_said_twice() {
        assert!(same_name("river", "river"));
        assert!(same_name("River", "river"));
        assert!(!same_name("River Song", "river"));
        assert!(!same_name("River", "river.song"));
    }
}
