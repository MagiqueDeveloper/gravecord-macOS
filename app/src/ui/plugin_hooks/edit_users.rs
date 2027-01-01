//! EditUsers (Vencord `src/plugins/editUsers`, GPL-3.0-or-later): "Edit User" in a person's menu and in the menu of
//! their profile opens a dialog that changes how they look in this client alone: name, name colour, avatar, banner and
//! its colour, pronouns and message tag, with the switches that say what a server's own nickname, avatar and banner do
//! beside it. `crate::plugins::edit_users` keeps the edits and tells what is shown. What was chosen here for one person
//! goes before what UserPFP, USRBG, IrcColors and CustomUserColors would show for them, and none of their data is
//! touched; a friend nickname stays the name in DMs, as in the original. Not part of the pinned client.
//!
//! The original has no tag with a text of one's own ("Custom").
//!
//! GAP: the cosmetics of the Profile tab (decoration, effect, nameplate and frame, taken from the shop or from another
//! person); an import keeps them, unread. The image backup of the plugin's card.

use super::super::message_header::AppTag;
use super::super::modal::{self, Tone};
use super::super::{Root, color, create_channel::switch, editor_style};
use super::{action_chip, custom_user_colors::SWATCHES};
use crate::editor::{Editor, EditorEvent};
use crate::parity::Parity as _;
use crate::plugins::custom_user_colors::{normalize_hex, parse_rgb};
use crate::plugins::edit_users::{self as edits, Avatar, Edit, Refused};
use dc_state::{Id, User};
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, ObjectFit, PathPromptOptions,
    SharedString, Subscription, Window, div, img, prelude::*, px, rgb,
};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Tab {
    Name,
    Avatar,
    Banner,
    Profile,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Name, "edit-user-tab-name"),
    (Tab::Avatar, "edit-user-tab-avatar"),
    (Tab::Banner, "edit-user-tab-banner"),
    (Tab::Profile, "edit-user-tab-profile"),
];

/// `tagOptions`, and Custom.
const TAGS: [(&str, &str); 7] = [
    ("edit-user-tag-default", ""),
    ("edit-user-tag-bot", "BOT"),
    ("edit-user-tag-official", "OFFICIAL"),
    ("edit-user-tag-server", "SERVER"),
    ("edit-user-tag-poster", "ORIGINAL_POSTER"),
    ("edit-user-tag-none", "NONE"),
    ("edit-user-tag-custom", edits::CUSTOM_TAG),
];

fn tab_label(tab: Tab) -> &'static str {
    dc_intl::tr(match tab {
        Tab::Name => "Display Name",
        Tab::Avatar => "Avatar",
        Tab::Banner => "Banner",
        Tab::Profile => "Profile",
    })
}

fn tag_label(tag: &str) -> &'static str {
    dc_intl::tr(match tag {
        "BOT" => "App",
        "OFFICIAL" => "Official",
        "SERVER" => "Server",
        "ORIGINAL_POSTER" => "Original Poster",
        "NONE" => return dc_intl::t("plugin.edit-users.tag-none"),
        edits::CUSTOM_TAG => "Custom",
        _ => "Default",
    })
}

struct Dialog {
    user: Id,
    saved: Edit,
    /// The switches, the tag and the pictures of this computer; the texts are in the fields.
    edit: Edit,
    tab: Tab,
    name: Entity<Editor>,
    name_color: Entity<Editor>,
    avatar: Entity<Editor>,
    banner: Entity<Editor>,
    banner_color: Entity<Editor>,
    pronouns: Entity<Editor>,
    tag_text: Entity<Editor>,
    error: Option<(Tab, &'static str)>,
    /// The field takes the focus at the next frame.
    focus: bool,
    _subs: Vec<Subscription>,
}

thread_local! {
    static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
}

fn change(with: impl FnOnce(&mut Dialog)) {
    DIALOG.with_borrow_mut(|dialog| {
        if let Some(dialog) = dialog {
            with(dialog);
        }
    });
}

pub(in crate::ui) fn is_open() -> bool {
    DIALOG.with_borrow(Option::is_some)
}

/// Closes the dialog; pictures that were chosen in it and not saved are removed.
pub(in crate::ui) fn close() -> bool {
    let Some(dialog) = DIALOG.take() else {
        return false;
    };
    let saved = [
        dialog.saved.avatar_url.as_str(),
        dialog.saved.banner_url.as_str(),
    ];
    if [&dialog.edit.avatar_url, &dialog.edit.banner_url]
        .iter()
        .any(|url| !url.is_empty() && !saved.contains(&url.as_str()))
    {
        edits::forget_pictures(dialog.user, &saved);
    }
    true
}

fn default_avatar(user: &User) -> (String, String) {
    super::super::own_avatar_source(&User {
        avatar: None,
        ..user.clone()
    })
}

/// The picture shown in place of an account's avatar, as a cache key and an address: the one chosen here for the
/// person, else UserPFP's.
pub(in crate::ui) fn custom_avatar(user: &User, animated: bool) -> Option<(String, String)> {
    let url = match edits::avatar(user.id) {
        Some(Avatar::Default) => return Some(default_avatar(user)),
        Some(Avatar::At(url)) => url,
        None => super::userpfp_avatar(user, animated)?,
    };
    Some((format!("userpfp:{url}"), url))
}

/// The playing file of [`custom_avatar`], as `userpfp_live_avatar` gives it.
pub(in crate::ui) fn custom_live_avatar(user: &User) -> Option<Option<(String, String)>> {
    match edits::avatar(user.id) {
        Some(Avatar::Default) => Some(None),
        Some(Avatar::At(url)) => {
            Some(edits::moves(&url).then(|| (format!("userpfp-live:{url}"), url)))
        }
        None => super::userpfp_live_avatar(user),
    }
}

/// The tag after a message author's name (`getTag`), where theirs is `own`.
pub(in crate::ui) fn message_tag(author: Id, own: Option<AppTag>) -> Option<AppTag> {
    match edits::tag(author).as_deref() {
        Some("BOT") => Some(AppTag::App { verified: false }),
        Some("OFFICIAL") => Some(AppTag::Official),
        Some("SERVER") => Some(AppTag::Server),
        Some("ORIGINAL_POSTER") => Some(AppTag::OriginalPoster),
        Some("NONE") => None,
        Some(edits::CUSTOM_TAG) => {
            edits::custom_tag(author).map(|text| AppTag::Custom(text.into()))
        }
        _ => own,
    }
}

fn refusal(refused: Refused) -> &'static str {
    match refused {
        Refused::Type => dc_intl::t("plugin.edit-users.bad-type"),
        Refused::Size => dc_intl::t("plugin.edit-users.bad-size"),
        Refused::Damaged => dc_intl::t("plugin.edit-users.bad-file"),
    }
}

/// What the fields hold, or the tab with the field that cannot be kept and why.
fn read(dialog: &Dialog, cx: &gpui::App) -> Result<Edit, (Tab, &'static str)> {
    let text = |field: &Entity<Editor>| field.read(cx).text().trim().to_owned();
    let mut edit = dialog.edit.clone();
    edit.username = text(&dialog.name);
    edit.pronouns = text(&dialog.pronouns);
    edit.custom_tag = if edit.tag == edits::CUSTOM_TAG {
        edits::tag_text(&text(&dialog.tag_text))
    } else {
        String::new()
    };
    for (tab, field, slot, saved) in [
        (
            Tab::Avatar,
            &dialog.avatar,
            &mut edit.avatar_url,
            &dialog.saved.avatar_url,
        ),
        (
            Tab::Banner,
            &dialog.banner,
            &mut edit.banner_url,
            &dialog.saved.banner_url,
        ),
    ] {
        // A picture of this computer has no address in the field.
        if !slot.is_empty() {
            continue;
        }
        *slot = text(field);
        if !slot.is_empty() && slot != saved && !edits::is_web(slot) {
            return Err((tab, dc_intl::t("plugin.edit-users.bad-url")));
        }
    }
    for (tab, field, slot) in [
        (Tab::Name, &dialog.name_color, &mut edit.username_color),
        (Tab::Banner, &dialog.banner_color, &mut edit.banner_color),
    ] {
        let typed = text(field);
        *slot = match normalize_hex(&typed) {
            Some(hex) => hex,
            None if typed.is_empty() => String::new(),
            None => return Err((tab, dc_intl::t("plugin.edit-users.bad-color"))),
        };
    }
    Ok(edit)
}

fn heading(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight(600.))
        .text_color(color("--text-strong"))
        .child(text)
}

fn field(editor: &Entity<Editor>, cx: &gpui::App) -> gpui::Div {
    let focus = editor.read(cx).focus_handle(cx);
    div()
        .flex_1()
        .min_w_0()
        .min_h(px(40.))
        .rounded(px(8.))
        .border_1()
        .border_color(color("--input-border-default"))
        .bg(gpui::rgba(0x0000001f))
        .px(px(12.))
        .py(px(10.))
        .cursor_text()
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
        })
        .child(editor.clone())
}

fn section(children: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    div().flex().flex_col().gap(px(8.)).children(children)
}

impl Root {
    /// "Edit User" at the end of a person's menu.
    pub(in crate::ui) fn with_edit_user_row(
        &self,
        mut items: Vec<super::super::context_menu::Entry>,
        target: super::super::context_menu::Target,
    ) -> Vec<super::super::context_menu::Entry> {
        use super::super::context_menu::{Act, Entry, Row, Target};
        if !matches!(target, Target::User { .. }) || !crate::plugin_on!("EditUsers") {
            return items;
        }
        items.push(Entry::Separator);
        items.push(Entry::Row(
            Row::new(Act::PluginEditUser, dc_intl::t("plugin.edit-users.menu"))
                .icon("clips_pencil"),
        ));
        items
    }

    /// The same row in the menu of a profile.
    pub(in crate::ui) fn edit_user_profile_row(
        &self,
        user: Id,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !crate::plugin_on!("EditUsers") {
            return None;
        }
        let label = dc_intl::t("plugin.edit-users.menu").into();
        Some(
            self.profile_row("edit-user", label, false, false, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.profile_menu = None;
                    this.edit_user_open(user, cx);
                }))
                .into_any_element(),
        )
    }

    /// `openUserEditModal`.
    pub(in crate::ui) fn edit_user_open(&mut self, user: Id, cx: &mut Context<Self>) {
        let saved = edits::edit_of(user);
        let mut edit = saved.clone();
        // An address goes into its field; what is left in `edit` is a picture of this computer.
        let address = |url: &mut String| {
            if edits::is_web(url) {
                std::mem::take(url)
            } else {
                String::new()
            }
        };
        let (avatar, banner) = (address(&mut edit.avatar_url), address(&mut edit.banner_url));
        let hex = |text: &str| {
            normalize_hex(text).map_or_else(String::new, |hex| format!("#{}", hex.to_uppercase()))
        };
        let own_name = self
            .edited_person(user)
            .map(|known| known.own_display_name().to_owned())
            .unwrap_or_default();
        let mut subs = Vec::new();
        let mut field = |text: &str, placeholder: &str, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| {
                let mut editor = Editor::new(editor_style(), cx);
                editor.set_keeps_text(true);
                editor.set_scrolling_single_line();
                editor.set_placeholder(placeholder.to_owned());
                editor.set_text(text);
                editor
            });
            subs.push(cx.subscribe(&editor, |this, _, event: &EditorEvent, cx| {
                match event {
                    EditorEvent::Submit(_) => this.edit_user_save(cx),
                    EditorEvent::Cancel => {
                        close();
                    }
                    EditorEvent::Edited => change(|dialog| dialog.error = None),
                }
                cx.notify();
            }));
            editor
        };
        let name = field(&saved.username, &own_name, cx);
        let name_color = field(&hex(&saved.username_color), "#RRGGBB", cx);
        let avatar = field(&avatar, dc_intl::t("plugin.edit-users.avatar-url"), cx);
        let banner = field(&banner, dc_intl::t("plugin.edit-users.banner-url"), cx);
        let banner_color = field(&hex(&saved.banner_color), "#RRGGBB", cx);
        let pronouns = field(&saved.pronouns, dc_intl::tr("Add your pronouns"), cx);
        let tag_text = field(&saved.custom_tag, dc_intl::t("plugin.edit-users.tag-text"), cx);
        tag_text.update(cx, |editor, _| editor.set_max_utf16(edits::MAX_TAG));
        close();
        DIALOG.set(Some(Dialog {
            user,
            saved,
            edit,
            tab: Tab::Name,
            name,
            name_color,
            avatar,
            banner,
            banner_color,
            pronouns,
            tag_text,
            error: None,
            focus: true,
            _subs: subs,
        }));
        cx.notify();
    }

    fn edited_person(&self, user: Id) -> Option<&User> {
        self.stores
            .users
            .get(&user)
            .or_else(|| self.stores.current_user.as_ref().filter(|me| me.id == user))
    }

    /// `save`.
    pub(in crate::ui) fn edit_user_save(&mut self, cx: &mut Context<Self>) {
        let read = DIALOG.with_borrow(|dialog| {
            let dialog = dialog.as_ref()?;
            Some((dialog.user, read(dialog, cx)))
        });
        let (user, edit) = match read {
            Some((user, Ok(edit))) => (user, edit),
            Some((_, Err((tab, message)))) => {
                change(|dialog| (dialog.tab, dialog.error) = (tab, Some((tab, message))));
                cx.notify();
                return;
            }
            None => return,
        };
        DIALOG.set(None);
        edits::save(user, edit.clone());
        edits::forget_pictures(user, &[&edit.avatar_url, &edit.banner_url]);
        for (kind, url) in [
            ("userpfp", edit.avatar_url),
            ("profile-banner", edit.banner_url),
        ] {
            if !url.is_empty() {
                self.request_image(format!("{kind}:{url}"), url);
            }
        }
        self.put_app_toast(dc_intl::t("plugin.edit-users.saved").to_owned(), true, cx);
        cx.notify();
    }

    /// Reset All: everything is the person's own again once it is saved.
    pub(in crate::ui) fn edit_user_reset(&mut self, cx: &mut Context<Self>) {
        let fields = DIALOG.with_borrow_mut(|dialog| {
            let dialog = dialog.as_mut()?;
            dialog.edit = Edit::default();
            dialog.error = None;
            Some([
                dialog.name.clone(),
                dialog.name_color.clone(),
                dialog.avatar.clone(),
                dialog.banner.clone(),
                dialog.banner_color.clone(),
                dialog.pronouns.clone(),
                dialog.tag_text.clone(),
            ])
        });
        for field in fields.into_iter().flatten() {
            field.update(cx, |field, _| field.set_text(""));
        }
        cx.notify();
    }

    /// Choose Image: the picture is copied into the plugin's folder (`selectImage`).
    fn edit_user_choose(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let Some(user) = DIALOG.with_borrow(|dialog| Some(dialog.as_ref()?.user)) else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let kind = if tab == Tab::Avatar {
                "avatar"
            } else {
                "banner"
            };
            let taken = cx
                .background_executor()
                .spawn(async move {
                    let size = std::fs::metadata(&path).map_err(|_| Refused::Damaged)?;
                    if size.len() > edits::MAX_PICTURE {
                        return Err(Refused::Size);
                    }
                    let bytes = std::fs::read(&path).map_err(|_| Refused::Damaged)?;
                    edits::take_picture(user, kind, &bytes)
                })
                .await;
            let _ = this.update(cx, |_, cx| {
                let mut field = None;
                change(|dialog| {
                    if dialog.user != user {
                        return;
                    }
                    match taken {
                        Ok(url) => {
                            let (slot, editor) = if tab == Tab::Avatar {
                                (&mut dialog.edit.avatar_url, &dialog.avatar)
                            } else {
                                (&mut dialog.edit.banner_url, &dialog.banner)
                            };
                            *slot = url;
                            field = Some(editor.clone());
                            dialog.error = None;
                        }
                        Err(refused) => dialog.error = Some((tab, refusal(refused))),
                    }
                });
                if let Some(field) = field {
                    field.update(cx, |field, _| field.set_text(""));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A switch with its title and note (`FormSwitch`).
    fn edit_user_switch(
        &self,
        id: &'static str,
        title: &'static str,
        note: Option<&'static str>,
        (flag, on, disabled): (u64, bool, bool),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .parity(id)
            .flex()
            .items_center()
            .gap(px(12.))
            .when(disabled, |this| this.opacity(0.5))
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        change(|dialog| dialog.edit.set_flag(flag, !on));
                        cx.notify();
                    }))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(title),
                    )
                    .children(note.map(|note| {
                        div()
                            .mt(px(2.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-muted"))
                            .child(note)
                    })),
            )
            .child(switch(on))
            .into_any_element()
    }

    /// `ColorField`: the colour as text beside its patch, and patches to take one from.
    fn edit_user_color(
        &self,
        ids: [&'static str; 2],
        label: &'static str,
        editor: &Entity<Editor>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = parse_rgb(editor.read(cx).text());
        let empty = editor.read(cx).text().is_empty();
        let [reset, patches] = ids;
        let clear = editor.clone();
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(40.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-strong"))
                    .when_some(shown, |this, shown| this.bg(rgb(shown))),
            )
            .child(field(editor, cx))
            .child(
                action_chip(reset, dc_intl::tr("Reset"), false, empty).when(!empty, |this| {
                    this.on_click(cx.listener(move |_, _, _, cx| {
                        clear.update(cx, |editor, _| editor.set_text(""));
                        change(|dialog| dialog.error = None);
                        cx.notify();
                    }))
                }),
            );
        let palette = SWATCHES.map(|hex| {
            let editor = editor.clone();
            div()
                .id(SharedString::from(format!("{patches}-{hex}")))
                .size(px(24.))
                .rounded(px(6.))
                .border_1()
                .border_color(color("--border-strong"))
                .when_some(parse_rgb(hex), |this, patch| this.bg(rgb(patch)))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| {
                    editor.update(cx, |editor, _| editor.set_text(&hex.to_uppercase()));
                    change(|dialog| dialog.error = None);
                    cx.notify();
                }))
        });
        section([
            heading(label).into_any_element(),
            row.into_any_element(),
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(palette)
                .into_any_element(),
        ])
        .into_any_element()
    }

    fn edit_user_picture(
        &self,
        (key, url): (String, String),
        cx: &mut Context<Self>,
    ) -> Option<std::sync::Arc<gpui::Image>> {
        let image = self.images.get(&key).cloned();
        if image.is_none() {
            self.want_image(key, url, cx);
        }
        image
    }

    /// `ImageEditor`: the picture as it will be, Choose Image and Reset, and the field for an address.
    fn edit_user_image(
        &self,
        user: Id,
        tab: Tab,
        chosen: &str,
        editor: &Entity<Editor>,
        fill: Option<u32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let avatar = tab == Tab::Avatar;
        let typed = editor.read(cx).text().trim().to_owned();
        let url = if chosen.is_empty() {
            typed.clone()
        } else {
            chosen.to_owned()
        };
        let source = if !url.is_empty() {
            // An address that is still being typed is not asked for.
            (!chosen.is_empty() || edits::is_web(&url))
                .then(|| (format!("userpfp-preview:{url}"), url.clone()))
        } else if avatar {
            self.edited_person(user)
                .map(super::super::own_avatar_source)
        } else {
            None
        };
        let image = source.and_then(|source| self.edit_user_picture(source, cx));
        let preview = div()
            .flex_none()
            .overflow_hidden()
            .bg(fill.map_or_else(|| color("--background-mod-normal"), rgb))
            .map(|this| {
                if avatar {
                    this.size(px(80.)).rounded_full()
                } else {
                    this.w(px(300.)).h(px(106.)).rounded(px(8.))
                }
            })
            .children(image.map(|image| {
                img(image)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .when(avatar, |this| this.rounded_full())
            }));
        let empty = url.is_empty();
        let clear = editor.clone();
        let (choose, reset, address) = if avatar {
            (
                "edit-user-avatar-choose",
                "edit-user-avatar-reset",
                "edit-user-avatar-url",
            )
        } else {
            (
                "edit-user-banner-choose",
                "edit-user-banner-reset",
                "edit-user-banner-url",
            )
        };
        let buttons = div()
            .flex()
            .gap(px(8.))
            .child(
                action_chip(choose, dc_intl::tr("Choose Image"), false, false)
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_user_choose(tab, cx))),
            )
            .child(
                action_chip(reset, dc_intl::tr("Reset"), false, empty).when(!empty, |this| {
                    this.on_click(cx.listener(move |_, _, _, cx| {
                        change(|dialog| {
                            if avatar {
                                dialog.edit.avatar_url.clear();
                            } else {
                                dialog.edit.banner_url.clear();
                            }
                            dialog.error = None;
                        });
                        clear.update(cx, |editor, _| editor.set_text(""));
                        cx.notify();
                    }))
                }),
            );
        section([
            heading(if avatar {
                dc_intl::tr("Avatar image")
            } else {
                dc_intl::tr("Banner image")
            })
            .into_any_element(),
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .child(preview)
                .child(buttons)
                .into_any_element(),
            if chosen.is_empty() {
                div()
                    .flex()
                    .parity(address)
                    .child(field(editor, cx))
                    .into_any_element()
            } else {
                div()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::t("plugin.edit-users.picture-here"))
                    .into_any_element()
            },
        ])
        .into_any_element()
    }

    /// The two switches under a tab: hide a server's own, or put it before the edit.
    fn edit_user_server_switches(
        &self,
        tab: Tab,
        edit: &Edit,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (hide, prefer, hide_title, prefer_title) = match tab {
            Tab::Name => (
                edits::DISABLE_NICKS,
                edits::PREFER_SERVER_NICKS,
                dc_intl::t("plugin.edit-users.hide-nicks"),
                dc_intl::t("plugin.edit-users.prefer-nicks"),
            ),
            Tab::Avatar => (
                edits::DISABLE_SERVER_AVATARS,
                edits::KEEP_SERVER_AVATAR,
                dc_intl::t("plugin.edit-users.hide-avatars"),
                dc_intl::t("plugin.edit-users.prefer-avatars"),
            ),
            Tab::Banner => (
                edits::DISABLE_SERVER_BANNERS,
                edits::KEEP_SERVER_BANNER,
                dc_intl::t("plugin.edit-users.hide-banners"),
                dc_intl::t("plugin.edit-users.prefer-banners"),
            ),
            Tab::Profile => return Vec::new(),
        };
        let off = tab == Tab::Avatar && edit.has(edits::USE_DEFAULT_AVATAR);
        let hidden = edit.has(hide);
        vec![
            div()
                .h(px(1.))
                .bg(color("--border-subtle"))
                .into_any_element(),
            self.edit_user_switch("edit-user-hide", hide_title, None, (hide, hidden, off), cx),
            self.edit_user_switch(
                "edit-user-prefer",
                prefer_title,
                None,
                (prefer, edit.has(prefer), off || hidden),
                cx,
            ),
        ]
    }

    /// `EditModal`, while open.
    pub(in crate::ui) fn edit_user_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (user, edit, tab, fields, error, focus) = DIALOG.with_borrow_mut(|dialog| {
            let dialog = dialog.as_mut()?;
            Some((
                dialog.user,
                dialog.edit.clone(),
                dialog.tab,
                [
                    dialog.name.clone(),
                    dialog.name_color.clone(),
                    dialog.avatar.clone(),
                    dialog.banner.clone(),
                    dialog.banner_color.clone(),
                    dialog.pronouns.clone(),
                    dialog.tag_text.clone(),
                ],
                dialog.error,
                std::mem::take(&mut dialog.focus),
            ))
        })?;
        if !crate::plugin_on!("EditUsers") {
            close();
            return None;
        }
        let [name, name_color, avatar, banner, banner_color, pronouns, tag_text] = fields;
        if focus {
            let handle = name.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        let tabs = TABS.map(|(known, id)| {
            let selected = known == tab;
            div()
                .id(id)
                .parity(id)
                .pb(px(8.))
                .border_b_2()
                .border_color(if selected {
                    color("--text-brand")
                } else {
                    gpui::rgba(0)
                })
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(color(if selected {
                    "--text-strong"
                } else {
                    "--text-muted"
                }))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| {
                    change(|dialog| dialog.tab = known);
                    cx.notify();
                }))
                .child(tab_label(known))
        });
        let mut rows = match tab {
            Tab::Name => {
                let colorless = name_color.read(cx).text().is_empty();
                vec![
                    section([
                        heading(dc_intl::tr("Display Name")).into_any_element(),
                        div()
                            .flex()
                            .parity("edit-user-name")
                            .child(field(&name, cx))
                            .into_any_element(),
                    ])
                    .into_any_element(),
                    self.edit_user_color(
                        ["edit-user-color-reset", "edit-user-color"],
                        dc_intl::tr("Username Color"),
                        &name_color,
                        cx,
                    ),
                    self.edit_user_switch(
                        "edit-user-over-role",
                        dc_intl::t("plugin.edit-users.over-role"),
                        Some(dc_intl::t("plugin.edit-users.over-role-note")),
                        (
                            edits::OVERRIDE_ROLE_COLOR,
                            edit.has(edits::OVERRIDE_ROLE_COLOR),
                            colorless,
                        ),
                        cx,
                    ),
                ]
            }
            Tab::Avatar => {
                let default = edit.has(edits::USE_DEFAULT_AVATAR);
                let mut rows = Vec::new();
                if !default {
                    rows.push(self.edit_user_image(user, tab, &edit.avatar_url, &avatar, None, cx));
                }
                rows.push(self.edit_user_switch(
                    "edit-user-default-avatar",
                    dc_intl::t("plugin.edit-users.default-avatar"),
                    Some(dc_intl::t("plugin.edit-users.default-avatar-note")),
                    (edits::USE_DEFAULT_AVATAR, default, false),
                    cx,
                ));
                rows
            }
            Tab::Banner => {
                let fill = parse_rgb(banner_color.read(cx).text());
                vec![
                    self.edit_user_image(user, tab, &edit.banner_url, &banner, fill, cx),
                    self.edit_user_color(
                        ["edit-user-banner-color-reset", "edit-user-banner-color"],
                        dc_intl::tr("Banner Color"),
                        &banner_color,
                        cx,
                    ),
                ]
            }
            Tab::Profile => {
                let tags = TAGS.map(|(id, tag)| {
                    let text = (tag == edits::CUSTOM_TAG).then(|| tag_text.clone());
                    action_chip(id, tag_label(tag), edit.tag == tag, false)
                        .parity(id)
                        .on_click(cx.listener(move |_, _, window, cx| {
                            change(|dialog| tag.clone_into(&mut dialog.edit.tag));
                            if let Some(text) = &text {
                                let focus = text.read(cx).focus_handle(cx);
                                window.focus(&focus, cx);
                            }
                            cx.notify();
                        }))
                });
                let custom = (edit.tag == edits::CUSTOM_TAG).then(|| {
                    div()
                        .flex()
                        .parity("edit-user-tag-text")
                        .child(field(&tag_text, cx))
                        .into_any_element()
                });
                vec![
                    section([
                        heading(dc_intl::tr("Pronouns")).into_any_element(),
                        div().flex().child(field(&pronouns, cx)).into_any_element(),
                    ])
                    .into_any_element(),
                    section([
                        heading(dc_intl::t("plugin.edit-users.tag")).into_any_element(),
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(tags)
                            .into_any_element(),
                    ])
                    .children(custom)
                    .into_any_element(),
                ]
            }
        };
        rows.extend(self.edit_user_server_switches(tab, &edit, cx));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .gap(px(24.))
                    .border_b_1()
                    .border_color(color("--border-subtle"))
                    .children(tabs),
            )
            .children(error.filter(|(at, _)| *at == tab).map(|(_, message)| {
                div()
                    .parity("edit-user-error")
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(color("--background-feedback-critical"))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-feedback-critical"))
                    .child(message)
            }))
            .children(rows);
        let username = self
            .edited_person(user)
            .map(|known| known.username.clone())
            .unwrap_or_default();
        Some(modal::render_large_over_layers(
            modal::Spec {
                id: "edit-user-modal",
                title: dc_intl::t!("plugin.edit-users.title", name = username).into(),
                subtitle: None,
                body: Some(body.into_any_element()),
                buttons: vec![
                    modal::button(
                        "edit-user-reset-all",
                        dc_intl::tr("Reset All"),
                        Tone::CriticalSecondary,
                        |this, _, cx| this.edit_user_reset(cx),
                    ),
                    modal::button(
                        "edit-user-save",
                        dc_intl::tr("Save"),
                        Tone::Primary,
                        |this, _, cx| this.edit_user_save(cx),
                    ),
                ],
                close: Box::new(|_, _, cx| {
                    close();
                    cx.notify();
                }),
            },
            cx,
        ))
    }
}

/// The dialog's fields, for the script that types into them.
#[cfg(feature = "capture")]
pub(super) fn editors() -> Vec<Entity<Editor>> {
    DIALOG.with_borrow(|dialog| {
        dialog.as_ref().map_or_else(Vec::new, |dialog| {
            vec![
                dialog.name.clone(),
                dialog.name_color.clone(),
                dialog.avatar.clone(),
                dialog.banner.clone(),
                dialog.banner_color.clone(),
                dialog.pronouns.clone(),
                dialog.tag_text.clone(),
            ]
        })
    })
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::super::{super::profile_art, test_root::run};
    use super::*;
    use serde_json::json;

    // People no other test has, for the edits are the whole process's.
    const ANN: Id = 910_078;
    const BEN: Id = 910_079;
    const GUILD: Id = 40;

    #[test]
    fn a_chosen_avatar_is_shown_at_every_size_and_beside_a_server_avatar_as_told() {
        run("EditUsers", |root, _| {
            root.stores.dispatch(
                "GUILD_MEMBER_ADD",
                &json!({"guild_id": GUILD.to_string(), "roles": [], "avatar": "server",
                    "user": {"id": ANN.to_string(), "username": "ann", "avatar": "own"}}),
            );
            let user = root.stores.users.get(&ANN).unwrap().clone();
            let shown = |root: &Root| {
                [32, 80, 300].map(|side| root.guild_avatar_source_at(&user, Some(GUILD), side).1)
            };
            assert!(
                shown(root)
                    .iter()
                    .all(|url| url.contains("/avatars/server"))
            );

            let url = "https://example.org/a.png".to_owned();
            let mut edit = Edit {
                avatar_url: url.clone(),
                ..Edit::default()
            };
            edits::save(ANN, edit.clone());
            assert_eq!(shown(root), [url.clone(), url.clone(), url.clone()]);
            assert_eq!(super::super::super::avatar_source(&user).1, url);
            assert_eq!(super::super::super::avatar_source_at(&user, 300).1, url);

            edit.set_flag(edits::KEEP_SERVER_AVATAR, true);
            edits::save(ANN, edit.clone());
            assert!(
                shown(root)
                    .iter()
                    .all(|url| url.contains("/avatars/server"))
            );
            assert_eq!(super::super::super::avatar_source_at(&user, 300).1, url);

            edit.set_flag(edits::USE_DEFAULT_AVATAR, true);
            edits::save(ANN, edit);
            assert!(
                shown(root)
                    .iter()
                    .all(|shown| !shown.contains("server") && *shown != url)
            );
            edits::save(ANN, Edit::default());
            assert!(
                shown(root)
                    .iter()
                    .all(|url| url.contains("/avatars/server"))
            );
        });
    }

    #[test]
    fn a_chosen_banner_and_tag_stand_in_for_theirs() {
        let body = json!({
            "user_profile": {"banner": "own"},
            "user": {"banner": "own"},
            "guild_member_profile": {"guild_id": GUILD.to_string(), "banner": "server"},
        });
        let shown = |guild| {
            profile_art::banner_source_at(BEN, guild, &body, 480)
                .unwrap()
                .1
        };
        assert!(shown(Some(GUILD)).contains("/banners/server"));
        let app = Some(AppTag::App { verified: true });
        assert_eq!(message_tag(BEN, app.clone()), app);

        let url = "https://example.org/b.gif".to_owned();
        let mut edit = Edit {
            banner_url: url.clone(),
            tag: "NONE".to_owned(),
            ..Edit::default()
        };
        edits::save(BEN, edit.clone());
        assert_eq!(
            (shown(None), shown(Some(GUILD))),
            (url.clone(), url.clone())
        );
        assert_eq!(message_tag(BEN, app), None);
        let live = profile_art::live_banner_source(BEN, None, &body, 480);
        assert_eq!(live.map(|live| live.1), Some(url.clone()));

        edit.set_flag(edits::KEEP_SERVER_BANNER, true);
        edit.tag = "SERVER".to_owned();
        edits::save(BEN, edit.clone());
        assert_eq!(shown(None), url);
        assert!(shown(Some(GUILD)).contains("/banners/server"));
        assert_eq!(message_tag(BEN, None), Some(AppTag::Server));

        edit.tag = edits::CUSTOM_TAG.to_owned();
        edits::save(BEN, edit.clone());
        assert_eq!(message_tag(BEN, Some(AppTag::Official)), None);
        edit.custom_tag = "Cat person".to_owned();
        edits::save(BEN, edit.clone());
        let custom = Some(AppTag::Custom("Cat person".into()));
        assert_eq!(message_tag(BEN, None), custom);

        edit.set_flag(edits::DISABLE_SERVER_BANNERS, true);
        edits::save(BEN, edit);
        assert_eq!(shown(Some(GUILD)), url);
        edits::save(BEN, Edit::default());
        assert!(shown(Some(GUILD)).contains("/banners/server"));
    }
}
