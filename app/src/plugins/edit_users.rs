//! EditUsers (Vencord `src/plugins/editUsers`, GPL-3.0-or-later): how a person looks in this client alone. What was
//! chosen for each is kept in the original's shape (`users`, by id) in a place of its own, and everything is told from
//! here: which name, colour, pictures, pronouns and tag stand in for a person's own. While the plugin is off nobody has
//! an edit, and asking costs one look at a flag.

use super::custom_user_colors::parse_rgb;
use dc_state::Id;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

pub(crate) const ID: &str = "EditUsers";
const STORAGE: &str = "plugin-edit-users";
/// Where the pictures chosen on this computer are kept, and how their addresses start.
const PICTURES: &str = "edit-users";
const PICTURE_URL: &str = "file:edit-users/";
/// `maxImageSize`.
pub(crate) const MAX_PICTURE: u64 = 10 * 1024 * 1024;
/// An import takes no more people than this.
const MAX_IMPORTED: usize = 10_000;

/// Not in the original: the [`Edit::tag`] of someone whose tag is [`Edit::custom_tag`]. A version that does not know it
/// shows the person's own tag and keeps the text with what else it does not know.
pub(crate) const CUSTOM_TAG: &str = "CUSTOM";
/// The most characters such a tag has.
pub(crate) const MAX_TAG: usize = 20;

/// `OverrideFlags`.
pub(crate) const PREFER_SERVER_NICKS: u64 = 1 << 0;
pub(crate) const DISABLE_NICKS: u64 = 1 << 1;
pub(crate) const KEEP_SERVER_AVATAR: u64 = 1 << 2;
pub(crate) const DISABLE_SERVER_AVATARS: u64 = 1 << 3;
pub(crate) const KEEP_SERVER_BANNER: u64 = 1 << 4;
pub(crate) const DISABLE_SERVER_BANNERS: u64 = 1 << 5;
pub(crate) const OVERRIDE_ROLE_COLOR: u64 = 1 << 6;
pub(crate) const USE_DEFAULT_AVATAR: u64 = 1 << 7;

/// `UserOverride`. An empty text leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Edit {
    pub username: String,
    /// Six hex digits, without `#`.
    pub username_color: String,
    pub avatar_url: String,
    pub banner_url: String,
    pub banner_color: String,
    pub pronouns: String,
    /// `UserTag`.
    pub tag: String,
    /// The text of a [`CUSTOM_TAG`].
    pub custom_tag: String,
    pub flags: u64,
    /// What this client does not draw (`decoration`, `profileEffect`, `nameplate`, `profileFrame`), as it was given.
    pub rest: Map<String, Value>,
}

impl Edit {
    fn from_value(value: &Value) -> Self {
        let mut edit = Self::default();
        for (key, value) in value.as_object().into_iter().flatten() {
            let slot = match key.as_str() {
                "username" => &mut edit.username,
                "usernameColor" => &mut edit.username_color,
                "avatarUrl" => &mut edit.avatar_url,
                "bannerUrl" => &mut edit.banner_url,
                "bannerColor" => &mut edit.banner_color,
                "pronouns" => &mut edit.pronouns,
                "tag" => &mut edit.tag,
                "customTag" => &mut edit.custom_tag,
                "flags" => {
                    edit.flags = value.as_u64().unwrap_or_default();
                    continue;
                }
                _ => {
                    edit.rest.insert(key.clone(), value.clone());
                    continue;
                }
            };
            value.as_str().unwrap_or_default().clone_into(slot);
        }
        edit.custom_tag = tag_text(&edit.custom_tag);
        edit
    }

    fn to_value(&self) -> Value {
        let mut value = self.rest.clone();
        for (key, text) in [
            ("username", &self.username),
            ("usernameColor", &self.username_color),
            ("avatarUrl", &self.avatar_url),
            ("bannerUrl", &self.banner_url),
            ("bannerColor", &self.banner_color),
            ("pronouns", &self.pronouns),
            ("tag", &self.tag),
            ("customTag", &self.custom_tag),
        ] {
            if !text.is_empty() {
                value.insert(key.to_owned(), json!(text));
            }
        }
        if self.flags != 0 {
            value.insert("flags".to_owned(), json!(self.flags));
        }
        Value::Object(value)
    }

    /// `Object.values(override).some(Boolean)`: nothing is left to keep.
    fn is_empty(&self) -> bool {
        let set = |value: &Value| !matches!(value.as_str(), Some("")) && !value.is_null();
        *self
            == Self {
                rest: self.rest.clone(),
                ..Self::default()
            }
            && !self.rest.values().any(set)
    }

    pub(crate) fn has(&self, flag: u64) -> bool {
        self.flags & flag != 0
    }

    pub(crate) fn set_flag(&mut self, flag: u64, on: bool) {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    /// `getName` with a nickname: whether another name (the edit's or the person's own) is shown in its place.
    fn hides_nick(&self) -> bool {
        self.has(DISABLE_NICKS) || (!self.username.is_empty() && !self.has(PREFER_SERVER_NICKS))
    }

    /// `getNameColor`: a role's colour stays unless the edit goes over it.
    fn name_color(&self, role_color: bool) -> Option<u32> {
        (!role_color || self.has(OVERRIDE_ROLE_COLOR))
            .then(|| parse_rgb(&self.username_color))
            .flatten()
    }

    /// `shouldUseGuildAvatar`, `None` where the edit says nothing about it.
    fn keeps_server_avatar(&self) -> Option<bool> {
        if self.has(DISABLE_SERVER_AVATARS | USE_DEFAULT_AVATAR) {
            Some(false)
        } else if self.has(KEEP_SERVER_AVATAR) {
            Some(true)
        } else {
            (!self.avatar_url.is_empty()).then_some(false)
        }
    }
}

/// `text` as a tag has it: one short line.
pub(crate) fn tag_text(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let short: String = line.trim().chars().take(MAX_TAG).collect();
    short.trim_end().to_owned()
}

/// The edits while the plugin is on.
static ALL: LazyLock<RwLock<HashMap<Id, Arc<Edit>>>> = LazyLock::new(RwLock::default);
/// Whether anyone is in [`ALL`].
static ANY: AtomicBool = AtomicBool::new(false);
static LOADED: AtomicBool = AtomicBool::new(false);

fn fill(edits: impl Iterator<Item = (Id, Edit)>) {
    let mut all = ALL.write().unwrap_or_else(PoisonError::into_inner);
    for (user, edit) in edits {
        dc_state::aliases::set(user, Some(&edit.username), edit.hides_nick());
        if edit.is_empty() {
            all.remove(&user);
        } else {
            all.insert(user, Arc::new(edit));
        }
    }
    ANY.store(!all.is_empty(), Ordering::Release);
}

fn read(users: &Value) -> impl Iterator<Item = (Id, Edit)> {
    users
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, edit)| Some((id.parse().ok()?, Edit::from_value(edit))))
}

/// The plugin was turned on or off, or the app starts with it on.
pub(super) fn sync(on: bool) {
    // A test gives people edits itself, and nothing here may take them away under it.
    if cfg!(test) || LOADED.swap(on, Ordering::AcqRel) == on {
        return;
    }
    if on {
        fill(read(&crate::storage::get(STORAGE).unwrap_or_default()));
    } else {
        ALL.write().unwrap_or_else(PoisonError::into_inner).clear();
        ANY.store(false, Ordering::Release);
        dc_state::aliases::clear();
    }
}

fn of(user: Id) -> Option<Arc<Edit>> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    let found = ALL.read().ok()?.get(&user).cloned();
    if found.is_some() {
        super::note(ID);
    }
    found
}

/// What was chosen for `user`, for the dialog.
pub(crate) fn edit_of(user: Id) -> Edit {
    of(user).map_or_else(Edit::default, |edit| (*edit).clone())
}

/// `saveUserOverride`.
pub(crate) fn save(user: Id, edit: Edit) {
    fill(std::iter::once((user, edit)));
    if !cfg!(test) {
        keep();
    }
    // What was drawn with the person's look before is drawn again.
    super::update(|_| {});
}

fn keep() {
    let all = ALL.read().unwrap_or_else(PoisonError::into_inner);
    let users: Map<String, Value> = all
        .iter()
        .map(|(user, edit)| (user.to_string(), edit.to_value()))
        .collect();
    drop(all);
    crate::storage::set(STORAGE, Value::Object(users));
}

/// Keeps those of a backup ([`checked`]) who have no edit here yet.
pub(crate) fn import(users: &Value) {
    let kept = crate::storage::get(STORAGE).unwrap_or_default();
    let mut together = kept.as_object().cloned().unwrap_or_default();
    for (id, edit) in users.as_object().into_iter().flatten() {
        if !together.contains_key(id) {
            together.insert(id.clone(), edit.clone());
        }
    }
    crate::storage::set(STORAGE, Value::Object(together));
    if LOADED.swap(false, Ordering::AcqRel) {
        sync(true);
        super::update(|_| {});
    }
}

/// The edits of a backup: pictures only from the web, never a file of this computer.
pub(super) fn checked(users: &Value) -> Option<Value> {
    let edits = read(users).take(MAX_IMPORTED).filter_map(|(id, mut edit)| {
        for url in [&mut edit.avatar_url, &mut edit.banner_url] {
            if !is_web(url) {
                url.clear();
            }
        }
        (id != 0 && !edit.is_empty()).then(|| (id.to_string(), edit.to_value()))
    });
    let edits: Map<String, Value> = edits.collect();
    (!edits.is_empty()).then_some(Value::Object(edits))
}

/// `/^https?:\/\//i`.
pub(crate) fn is_web(url: &str) -> bool {
    let start = |text: &str| {
        url.get(..text.len())
            .is_some_and(|url| url.eq_ignore_ascii_case(text))
    };
    start("https://") || start("http://")
}

pub(crate) fn name_color(user: Id, role_color: bool) -> Option<u32> {
    of(user)?.name_color(role_color)
}

pub(crate) fn banner_color(user: Id) -> Option<u32> {
    parse_rgb(&of(user)?.banner_color)
}

pub(crate) fn pronouns(user: Id) -> Option<String> {
    Some(of(user)?.pronouns.clone()).filter(|pronouns| !pronouns.is_empty())
}

pub(crate) fn tag(user: Id) -> Option<String> {
    Some(of(user)?.tag.clone()).filter(|tag| !tag.is_empty())
}

/// The text of a [`CUSTOM_TAG`], `None` when it is empty.
pub(crate) fn custom_tag(user: Id) -> Option<String> {
    Some(of(user)?.custom_tag.clone()).filter(|text| !text.is_empty())
}

/// `getAvatarUrl`: the picture in place of the account's own, `Avatar::Default` for Discord's default one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Avatar {
    Default,
    At(String),
}

pub(crate) fn avatar(user: Id) -> Option<Avatar> {
    let edit = of(user)?;
    if edit.has(USE_DEFAULT_AVATAR) {
        Some(Avatar::Default)
    } else {
        (!edit.avatar_url.is_empty()).then(|| Avatar::At(edit.avatar_url.clone()))
    }
}

/// Whether a server's own avatar of `user` is shown, `None` where no edit says so.
pub(crate) fn keeps_server_avatar(user: Id) -> Option<bool> {
    of(user)?.keeps_server_avatar()
}

/// Whether a server's own banner of `user` is left out.
pub(crate) fn hides_server_banner(user: Id) -> bool {
    of(user).is_some_and(|edit| edit.has(DISABLE_SERVER_BANNERS))
}

/// The banner in place of theirs; `server` when the one shown would be a server's own.
pub(crate) fn banner(user: Id, server: bool) -> Option<String> {
    let edit = of(user)?;
    (!edit.banner_url.is_empty() && !(server && edit.has(KEEP_SERVER_BANNER)))
        .then(|| edit.banner_url.clone())
}

/// Whether a picture moves, told by its address as far as it can be.
pub(crate) fn moves(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.to_ascii_lowercase().ends_with(".gif")
}

fn pictures() -> Option<PathBuf> {
    Some(crate::storage::data_dir()?.join(PICTURES))
}

/// The file name in the address of a picture of this computer: a plain name in the plugin's own folder.
fn picture_name(url: &str) -> Option<&str> {
    let name = url.strip_prefix(PICTURE_URL)?;
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.');
    (name.chars().all(plain) && !name.starts_with('.') && !name.contains("..")).then_some(name)
}

/// The bytes of a picture that was chosen on this computer; `None` for any other address.
pub(crate) fn picture_bytes(url: &str) -> Option<Vec<u8>> {
    let name = picture_name(url)?;
    std::fs::read(pictures()?.join(name)).ok()
}

/// Why a file cannot be a picture here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Type,
    Size,
    Damaged,
}

/// `validateImage`: the file ending of a picture this client can draw.
fn ending(bytes: &[u8]) -> Result<&'static str, Refused> {
    if bytes.len() as u64 > MAX_PICTURE {
        return Err(Refused::Size);
    }
    let ending = match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::Gif) => "gif",
        Ok(image::ImageFormat::WebP) => "webp",
        _ => return Err(Refused::Type),
    };
    if crate::pictures::load(bytes).is_none() {
        return Err(Refused::Damaged);
    }
    Ok(ending)
}

/// Copies a chosen picture into the plugin's folder and gives its address. `kind` is `avatar` or `banner`.
pub(crate) fn take_picture(user: Id, kind: &str, bytes: &[u8]) -> Result<String, Refused> {
    use std::hash::{Hash as _, Hasher as _};
    let ending = ending(bytes)?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hash);
    let name = format!("{user}-{kind}-{:016x}.{ending}", hash.finish());
    let folder = pictures().ok_or(Refused::Damaged)?;
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(folder.join(&name), bytes))
        .map_err(|_| Refused::Damaged)?;
    Ok(format!("{PICTURE_URL}{name}"))
}

/// Removes the pictures that were chosen for `user` and are in none of `used`.
pub(crate) fn forget_pictures(user: Id, used: &[&str]) {
    let Some(files) = pictures().and_then(|folder| std::fs::read_dir(folder).ok()) else {
        return;
    };
    let mine = format!("{user}-");
    for file in files.flatten() {
        let name = file.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with(&mine)) else {
            continue;
        };
        if !used.iter().any(|url| picture_name(url) == Some(name)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_and_its_colour_follow_the_switches() {
        let mut edit = Edit {
            username: "Boss".to_owned(),
            username_color: "00ff00".to_owned(),
            ..Edit::default()
        };
        assert!(edit.hides_nick());
        assert_eq!(
            (edit.name_color(false), edit.name_color(true)),
            (Some(0xff00), None)
        );
        edit.set_flag(PREFER_SERVER_NICKS | OVERRIDE_ROLE_COLOR, true);
        assert!(!edit.hides_nick());
        assert_eq!(edit.name_color(true), Some(0xff00));
        edit.set_flag(DISABLE_NICKS, true);
        assert!(
            edit.hides_nick(),
            "hidden nicknames win over preferred ones"
        );
        assert!(!Edit::default().hides_nick());
    }

    #[test]
    fn a_server_avatar_gives_way_to_a_chosen_one_unless_it_is_kept() {
        let mut edit = Edit::default();
        assert_eq!(edit.keeps_server_avatar(), None);
        edit.avatar_url = "https://example.org/a.png".to_owned();
        assert_eq!(edit.keeps_server_avatar(), Some(false));
        edit.set_flag(KEEP_SERVER_AVATAR, true);
        assert_eq!(edit.keeps_server_avatar(), Some(true));
        edit.set_flag(USE_DEFAULT_AVATAR, true);
        assert_eq!(edit.keeps_server_avatar(), Some(false));
    }

    #[test]
    fn an_edit_is_kept_in_the_shape_of_the_original() {
        let given = json!({
            "username": "Boss", "usernameColor": "00ff00", "flags": 64, "tag": "NONE",
            "decoration": {"skuId": "1", "asset": "a"},
        });
        let edit = Edit::from_value(&given);
        assert_eq!(edit.to_value(), given);
        assert!(!edit.is_empty());
        // An edit saved from the original has every field, most of them empty.
        let empty =
            json!({"username": "", "decoration": "", "nameplate": "", "tag": "", "flags": 0});
        assert!(Edit::from_value(&empty).is_empty());
    }

    #[test]
    fn a_tag_of_ones_own_is_one_short_line() {
        let given = json!({"tag": "CUSTOM", "customTag": "Cat person"});
        let edit = Edit::from_value(&given);
        assert_eq!(edit.custom_tag, "Cat person");
        assert_eq!(edit.to_value(), given);
        let long = json!({"tag": "CUSTOM", "customTag": format!(" a\n{}", "\u{e9}".repeat(40))});
        let text = Edit::from_value(&long).custom_tag;
        assert_eq!(text, format!("a {}", "\u{e9}".repeat(MAX_TAG - 2)));
        // Without a text it is still a choice: the person has no tag.
        let bare = Edit::from_value(&json!({"tag": "CUSTOM", "customTag": "  "}));
        assert_eq!(bare.custom_tag, "");
        assert!(!bare.is_empty());
    }

    #[test]
    fn a_backup_brings_no_files_of_this_computer() {
        let users = json!({
            "7": {"avatarUrl": "file:edit-users/7-avatar-0.png", "username": "Boss"},
            "8": {"avatarUrl": "C:\\a.png"},
            "9": {"bannerUrl": "HTTPS://example.org/b.gif"},
            "me": {"username": "x"},
        });
        let brought = json!({
            "7": {"username": "Boss"}, "9": {"bannerUrl": "HTTPS://example.org/b.gif"},
        });
        assert_eq!(checked(&users), Some(brought));
        assert_eq!(checked(&json!({"8": {"avatarUrl": "C:\\a.png"}})), None);
    }

    #[test]
    fn only_a_plain_name_of_the_folder_is_a_picture() {
        assert_eq!(
            picture_name("file:edit-users/7-avatar-0f.png"),
            Some("7-avatar-0f.png")
        );
        for url in [
            "file:edit-users/../secrets.txt",
            "file:edit-users/a/b.png",
            "file:edit-users/C:a.png",
            "file:edit-users/.png",
            "file:///C:/a.png",
            "https://example.org/a.png",
        ] {
            assert_eq!(picture_name(url), None, "{url}");
        }
        assert!(
            moves("https://example.org/A.GIF?x=1") && !moves("https://example.org/a.png?b=.gif")
        );
    }

    #[test]
    fn a_chosen_picture_is_kept_until_it_is_replaced() {
        const PERSON: Id = 77_102;
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let url = take_picture(PERSON, "avatar", &png).unwrap();
        assert_eq!(picture_bytes(&url), Some(png.clone()));
        forget_pictures(PERSON, &[&url]);
        assert!(picture_bytes(&url).is_some());
        forget_pictures(PERSON, &[]);
        assert_eq!(picture_bytes(&url), None);

        assert_eq!(ending(b"text"), Err(Refused::Type));
        assert_eq!(ending(&png[..20]), Err(Refused::Damaged));
        assert_eq!(ending(&vec![0; 10 * 1024 * 1024 + 1]), Err(Refused::Size));
    }
}
