//! The avatar and banner image upload of the profile editor. The official client opens the select image modal
//! (module 468450 `XD` lazy-loads module 685663), takes the file into the cropper (module 142630, `ui/image_crop.rs`),
//! then stores the cropped image as the pending change with its data URI. The limits are the official ones: a file
//! over `maxFileSizeBytes` (module 478644, 10 MiB), before or after cropping, is refused with the "Your files are too
//! powerful" error, and the avatar's description is the file name without its extension.
//! GAP: `Rh` of module 101058 writes the description as "{name}, added {dateTime}" (`DYil93`); the bare name is kept.

use super::save::Picked;
use crate::ui::Root;
use gpui::Context;
use std::sync::Arc;

/// `maxFileSizeBytes` of the upload modal (module 478644).
pub(super) const MAX_BYTES: usize = 0xa0_0000;

/// What is being uploaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Avatar,
    Banner,
}

/// A picture ready to be the pending change: the data URI the API takes and the decoded picture for the preview.
pub(super) struct Prepared {
    pub picked: Picked,
    pub image: Arc<gpui::Image>,
}

/// `maxSize` in the error text (`Hb` of module 453771 prints whole megabytes without decimals).
fn size_text(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        let megabytes = bytes as f64 / (1024. * 1024.);
        if (megabytes - megabytes.round()).abs() < 0.005 {
            dc_intl::msg!("cS889N", size = megabytes.round() as u64)
        } else {
            dc_intl::msg!("size.megabytes", size = dc_intl::fixed(megabytes, 2))
        }
    } else {
        dc_intl::msg!("size.kilobytes", size = dc_intl::fixed(bytes as f64 / 1024., 2))
    }
}

/// The `q0rsrZ` error text with its sizes filled in, headed by the `/tGlcj` title.
pub(super) fn too_big(bytes: usize) -> String {
    format!(
        "{}. {}",
        dc_intl::tr("Your files are too powerful"),
        dc_intl::msg!(
            "q0rsrZ",
            fileSize = size_text(bytes),
            maxSize = size_text(MAX_BYTES)
        )
    )
}

/// The pending description: the file name without its extension; a banner without one is "Banner image" (`yiRnNO`).
fn description(stem: &str, target: Target) -> String {
    match target {
        Target::Banner if stem.is_empty() => dc_intl::t("yiRnNO").to_owned(),
        _ => stem.to_owned(),
    }
}

impl Root {
    /// `XD` of module 468450: the select image modal (module 685663) for the avatar or banner; its Upload Image tile
    /// takes a file and the cropper (module 142630) hands back the pending change (`profile_editor_cropped`).
    pub(super) fn profile_editor_pick_image(&mut self, target: Target, cx: &mut Context<Self>) {
        let purpose = match target {
            Target::Avatar => crate::ui::image_crop::Purpose::ProfileAvatar,
            Target::Banner => crate::ui::image_crop::Purpose::ProfileBanner,
        };
        self.open_image_select(purpose, cx);
    }

    /// The file input's `maxFileSizeBytes` (10 MiB): a bigger file is refused with the "too powerful" error.
    pub(in crate::ui) fn profile_editor_too_big(
        &mut self,
        size: usize,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if size <= MAX_BYTES {
            return None;
        }
        let message = too_big(size);
        if let Some(open) = self.profile_editor.as_mut() {
            open.error = Some(message.clone());
        }
        cx.notify();
        Some(message)
    }

    /// `onComplete` of module 468450: the cropped picture becomes the pending change unless it is over 10 MiB after
    /// cropping (`q0rsrZ`, measured on the data URI's bytes by `EW`).
    pub(in crate::ui) fn profile_editor_cropped(
        &mut self,
        banner: bool,
        image_uri: String,
        image: Arc<gpui::Image>,
        stem: &str,
        avatar_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let target = if banner {
            Target::Banner
        } else {
            Target::Avatar
        };
        let bytes = image.bytes().len();
        let result = if bytes > MAX_BYTES {
            Err(too_big(bytes))
        } else {
            Ok(Prepared {
                picked: Picked {
                    image_uri,
                    description: Some(description(stem, target)),
                    avatar_id: (!banner).then_some(avatar_id).flatten(),
                },
                image,
            })
        };
        self.profile_editor_set_image(target, result, cx);
    }

    /// Applies a prepared picture, or shows why it was refused.
    pub(super) fn profile_editor_set_image(
        &mut self,
        target: Target,
        result: Result<Prepared, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.profile_editor.as_mut() else {
            return;
        };
        let mut pending_note: Option<(&'static str, String, String)> = None;
        let guild_key = open.guild.map(|id| id.to_string()).unwrap_or_default();
        match result {
            Ok(prepared) => {
                open.error = None;
                let uri_copy = prepared.picked.image_uri.clone();
                match target {
                    Target::Avatar => {
                        open.pending.avatar = Some(Some(prepared.picked));
                        open.avatar_image = Some(prepared.image);
                        pending_note = Some(("AVATAR", guild_key, uri_copy));
                    }
                    Target::Banner => {
                        open.pending.banner = Some(Some(prepared.picked));
                        open.banner_image = Some(prepared.image);
                        pending_note = Some(("BANNER", guild_key, uri_copy));
                    }
                }
            }
            Err(message) => open.error = Some(message),
        }
        if let Some((kind_str, guild_key, uri)) = pending_note {
            self.better_image_editor_note_pending(kind_str, &guild_key, Some(&uri));
        }
        cx.notify();
    }

    /// The avatar the editor draws: the pending picture, else the account's own.
    pub(super) fn profile_editor_avatar_image(
        &self,
        user: &dc_state::User,
    ) -> Option<Arc<gpui::Image>> {
        if let Some(image) = self
            .profile_editor
            .as_ref()
            .and_then(|open| open.avatar_image.clone())
        {
            return Some(image);
        }
        self.images
            .get(&self.profile_editor_avatar_source(user).0)
            .cloned()
    }

    /// The avatar's key and address once the pending change is applied: a removed avatar is the default one, or the
    /// main profile's for a server profile (`rM(null, ...)` of module 468450).
    pub(super) fn profile_editor_avatar_source(&self, user: &dc_state::User) -> (String, String) {
        let removed = self
            .profile_editor
            .as_ref()
            .is_some_and(|open| matches!(open.pending.avatar, Some(None)));
        let guild = self.profile_editor.as_ref().and_then(|open| open.guild);
        if removed {
            if guild.is_some() {
                return crate::ui::avatar_source(user);
            }
            let mut plain = user.clone();
            plain.avatar = None;
            return crate::ui::avatar_source(&plain);
        }
        if let Some(guild) = guild {
            return self.guild_avatar_source_in(user, Some(guild));
        }
        crate::ui::avatar_source(user)
    }

    /// The avatar tile's delete button (module 487233 `C`): shown while there is an avatar to drop (`z5` of module
    /// 919395: the pending one once changed, else the current one); `Some(true)` is Reset (a server profile whose
    /// main profile has an avatar), `Some(false)` is Remove.
    pub(super) fn profile_editor_avatar_affordance(&self) -> Option<bool> {
        let open = self.profile_editor.as_ref()?;
        let me = self.stores.current_user.as_ref()?;
        let current = match open.guild {
            Some(guild) => self
                .stores
                .members
                .get(guild, me.id)
                .and_then(|member| member.avatar.clone()),
            None => me.avatar.clone(),
        };
        let shown = avatar_affordance_shown(
            open.pending.avatar.as_ref().map(Option::is_some),
            current.is_some(),
        );
        shown.then_some(open.guild.is_some() && me.avatar.is_some())
    }

    /// The delete button's click: cancels an unsaved upload if this profile had no saved avatar,
    /// else sets pending avatar to `None` (`rM(null, current, ...)` of module 468450).
    pub(super) fn profile_editor_drop_avatar(&mut self, cx: &mut Context<Self>) {
        let has_saved = self
            .profile_editor
            .as_ref()
            .zip(self.stores.current_user.as_ref())
            .is_some_and(|(open, me)| match open.guild {
                Some(guild) => self
                    .stores
                    .members
                    .get(guild, me.id)
                    .and_then(|member| member.avatar.as_ref())
                    .is_some(),
                None => me.avatar.is_some(),
            });
        let mut drop_guild_key = None;
        if let Some(open) = self.profile_editor.as_mut() {
            open.pending.avatar = has_saved.then_some(None);
            open.avatar_image = None;
            drop_guild_key = Some(open.guild.map(|id| id.to_string()).unwrap_or_default());
        }
        if let Some(guild_key) = drop_guild_key {
            self.better_image_editor_note_pending("AVATAR", &guild_key, None);
        }
        let user = self.profile_editor_user();
        let (key, url) = self.profile_editor_avatar_source(&user);
        self.request_image(key, url);
        cx.notify();
    }

    /// Whether the open profile currently has its own saved avatar decoration (not inherited from main).
    pub(super) fn profile_editor_has_own_saved_decoration(&self) -> bool {
        let Some((open, me)) = self
            .profile_editor
            .as_ref()
            .zip(self.stores.current_user.as_ref())
        else {
            return false;
        };
        match open.guild {
            Some(guild_id) => self
                .stores
                .members
                .get(guild_id, me.id)
                .and_then(|member| member.avatar_decoration.as_ref())
                .is_some(),
            None => me.avatar_decoration.is_some(),
        }
    }

    /// The avatar decoration tile's delete/reset button (module 999618 on 930349):
    /// `Some(true)` = Reset to Default (`pJsnPf`, `wgIPss`, per-server profile with its own override
    /// whose main profile has a decoration); `Some(false)` = Remove (`2U4Bga`, `N86XcP`);
    /// `None` = empty or only inheriting main profile's decoration.
    pub(super) fn profile_editor_decoration_affordance(&self) -> Option<bool> {
        let open = self.profile_editor.as_ref()?;
        let me = self.stores.current_user.as_ref()?;
        let has_own_saved = self.profile_editor_has_own_saved_decoration();
        decoration_affordance(
            open.pending.avatar_decoration.map(|choice| choice.is_some()),
            has_own_saved,
            open.guild.is_some(),
            me.avatar_decoration.is_some(),
        )
    }

    /// Removes or resets the avatar decoration on the open profile (module 999618).
    pub(super) fn profile_editor_drop_decoration(&mut self, cx: &mut Context<Self>) {
        let has_own_saved = self.profile_editor_has_own_saved_decoration();
        if let Some(open) = self.profile_editor.as_mut() {
            open.pending.avatar_decoration = has_own_saved.then_some(None);
        }
        cx.notify();
    }
}

/// `M` and `T` of module 999618: only show Reset/Remove when THIS profile has its own decoration
/// (never when merely inheriting from the main profile).
pub(super) fn decoration_affordance(
    pending: Option<bool>,
    has_own_saved: bool,
    is_guild: bool,
    has_main_decoration: bool,
) -> Option<bool> {
    let has_own = pending.unwrap_or(has_own_saved);
    has_own.then_some(is_guild && has_main_decoration)
}

/// `z5` of module 919395: with no pending change the current avatar decides, else the pending one.
pub(super) fn avatar_affordance_shown(pending: Option<bool>, current: bool) -> bool {
    pending.unwrap_or(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_avatar_delete_button_follows_the_pending_avatar_first() {
        assert!(avatar_affordance_shown(None, true));
        assert!(!avatar_affordance_shown(None, false));
        assert!(avatar_affordance_shown(Some(true), false));
        assert!(!avatar_affordance_shown(Some(false), true));
    }

    #[test]
    fn decoration_affordance_hides_reset_when_inheriting_from_main() {
        // Server profile inheriting main decoration: no own override -> no Reset button.
        assert_eq!(decoration_affordance(None, false, true, true), None);
        // Server profile with own saved decoration + main decoration -> Reset (Some(true)).
        assert_eq!(decoration_affordance(None, true, true, true), Some(true));
        // Server profile with own saved decoration + no main decoration -> Remove (Some(false)).
        assert_eq!(decoration_affordance(None, true, true, false), Some(false));
        // Server profile after resetting own decoration -> hidden.
        assert_eq!(decoration_affordance(Some(false), true, true, true), None);
        // Server profile with pending new decoration + main decoration -> Reset (Some(true)).
        assert_eq!(decoration_affordance(Some(true), false, true, true), Some(true));
        // Main profile with saved decoration -> Remove (Some(false)).
        assert_eq!(decoration_affordance(None, true, false, true), Some(false));
        assert_eq!(decoration_affordance(None, false, false, false), None);
    }

    #[test]
    fn the_description_is_the_file_name_and_a_nameless_banner_is_banner_image() {
        assert_eq!(description("my face", Target::Avatar), "my face");
        assert_eq!(description("", Target::Avatar), "");
        assert_eq!(description("", Target::Banner), "Banner image");
    }

    #[test]
    fn a_file_over_ten_megabytes_is_refused_with_the_official_text() {
        let message = too_big(MAX_BYTES + 1);
        assert!(message.starts_with("Your files are too powerful."));
        assert!(message.ends_with("The max file size is 10 MB."));
        assert_eq!(size_text(1536), "1.50 KB");
    }
}
