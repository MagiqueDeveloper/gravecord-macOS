//! The form of a new forum or media post (module 745431; styles `_owUmX8`, `_YeZ5Kj`, `_AJc0X5`, `_F1QRau`): title,
//! message, the post's files, its tags and the row with the emoji, guidelines and Post buttons. The files belong to
//! the form (`DraftType.FirstThreadMessage` of the forum), never to a channel's composer.

use super::{NewPost, create_failure_text, first_chip_row, forum_tag_emoji, measure_label};
use crate::editor::{Editor, EditorEvent};
use crate::parity::Parity;
use crate::ui::context_menu::{MAX_POST_TAGS, usable_tags};
use crate::ui::motion::{self, Drive, SpringConfig};
use crate::ui::tooltip::{Body, Side, Tip};
use crate::ui::uploads::{self, Pending, toggle_spoiler};
use crate::ui::{Root, Theme, color, editor_style, icon, native_dialog, theme};
use dc_state::permissions::{ATTACH_FILES, MANAGE_THREADS, SEND_MESSAGES};
use dc_state::slowmode::Kind;
use dc_state::{Channel, ForumTag, Id};
use gpui::{
    AnyElement, BoxShadow, ClipboardItem, Context, Entity, ExternalPaths, Focusable, FontWeight,
    IntoElement, ObjectFit, PathPromptOptions, ScrollHandle, SharedString, Window, div, hsla, img,
    point, prelude::*, px,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// `Forum::menu` while the form's tag list is open.
pub(super) const TAG_MENU: &str = "post-tags";

/// `REQUIRE_TAG` of the channel flags.
const REQUIRE_TAG: u64 = 16;

/// `--custom-forum-composer-attachments-attachment-size`.
const TILE: f32 = 78.;

/// A small card with its 1px border (`attachmentItemSmall_sBdlOA`).
const CARD: f32 = TILE + 2.;

/// The keys of the boxes the popouts hang off.
const TILE_ANCHOR: &str = "post-media-tile";
const TAGS_ANCHOR: &str = "post-tags-button";
const BODY_ANCHOR: &str = "post-body";

const EMOJI_BUTTON: &str = "forum-post-emoji";

/// `lH` of module 745431.
const THUMBNAIL_FILTERS: &[native_dialog::FileFilter] = &[native_dialog::FileFilter {
    name: "Media Post Thumbnail",
    spec: "*.jpg;*.jpeg;*.png;*.gif;*.webp",
}];

/// What the form's files show besides the files themselves.
#[derive(Default)]
pub(super) struct MediaState {
    /// The row of cards over the tile is open.
    pub(super) open: bool,
    /// The file dialog is open, which keeps the row open.
    picking: bool,
    scroll: ScrollHandle,
    /// The card, and the card whose action bar, the pointer is over.
    card_over: Option<usize>,
    bar_over: Option<usize>,
}

/// `formGuidelinesStorageKey` (module 774812): the forums the account has posted in.
const GUIDELINES_SEEN: &str = "formGuidelinesStorageKey";

pub(super) fn guidelines_seen(forum: Id) -> bool {
    let forum = forum.to_string();
    crate::storage::read(GUIDELINES_SEEN, |seen| {
        seen.as_array()
            .is_some_and(|seen| seen.iter().any(|id| id.as_str() == Some(&forum)))
    })
}

pub(super) fn mark_guidelines_seen(forum: Id) {
    if guidelines_seen(forum) {
        return;
    }
    let mut seen = crate::storage::get(GUIDELINES_SEEN)
        .and_then(|seen| seen.as_array().cloned())
        .unwrap_or_default();
    seen.push(json!(forum.to_string()));
    crate::storage::set(GUIDELINES_SEEN, Value::Array(seen));
}

/// Whether the forum asks for a tag and the post has none.
pub(super) fn tag_missing(channel: &Channel, tags: &BTreeSet<Id>) -> bool {
    channel.flags & REQUIRE_TAG != 0 && tags.is_empty()
}

/// `iS` of module 745431: a post needs a title, a text or a file, and a tag where the forum asks for one.
pub(super) fn ready(name: &str, content: &str, files: usize, tag_missing: bool) -> bool {
    !name.trim().is_empty() && (!content.trim().is_empty() || files > 0) && !tag_missing
}

/// The uploads of the form's files, the thumbnail first, and whether there is one.
pub(super) fn uploads_of(files: &[Pending]) -> (Vec<crate::net::Upload>, bool) {
    let (thumbnail, others): (Vec<_>, Vec<_>) = files.iter().partition(|file| file.thumbnail);
    let marked = !thumbnail.is_empty();
    let uploads = thumbnail
        .into_iter()
        .chain(others)
        .map(Pending::to_upload)
        .collect();
    (uploads, marked)
}

/// `lP` of module 745431: where up to four pictures lie in the thumbnail box, 4px apart (left, top, width, height).
fn thumbnail_cells(count: usize, width: f32, height: f32) -> Vec<(f32, f32, f32, f32)> {
    let (w, h) = (((width - 4.) / 2.).ceil(), ((height - 4.) / 2.).ceil());
    match count {
        0 => Vec::new(),
        1 => vec![(0., 0., width, height)],
        2 => vec![(0., 0., w, height), (w + 4., 0., w, height)],
        3 => vec![
            (0., 0., w, height),
            (w + 4., 0., w, h),
            (w + 4., h + 4., w, h),
        ],
        _ => vec![
            (0., 0., w, h),
            (w + 4., 0., w, h),
            (0., h + 4., w, h),
            (w + 4., h + 4., w, h),
        ],
    }
}

fn text_tip(text: &'static str) -> Tip {
    Tip::body(Body::Text(text.into()), Side::Top)
}

/// The design system's small button (`size: "sm"`): 32px tall, 8px corners, a 1px border.
pub(super) fn small_button(
    id: &'static str,
    family: &'static str,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let background = move |state: &str| color(&format!("--control-{family}-background-{state}"));
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_none()
        .h(px(32.))
        .rounded(px(8.))
        .border_1()
        .border_color(color(if family == "secondary" {
            "--border-muted"
        } else {
            "--control-primary-border-default"
        }))
        .bg(background("default"))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .text_size(px(14.))
        .line_height(px(18.))
        .font_weight(FontWeight(500.))
        .text_color(color(&format!("--control-{family}-text-default")))
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(move |style| style.bg(background("hover")))
                .active(move |style| style.bg(background("active")))
        })
}

impl Root {
    /// `canCreatePost`: `canChatInGuild` (false while membership screening is pending) and the permission.
    pub(in crate::ui) fn can_write_post(&self, channel: &Channel) -> bool {
        !self.screening_pending() && self.can_in_channel(channel, SEND_MESSAGES)
    }

    /// Whether a post written here may carry files; the form has no file tile otherwise.
    fn can_attach_to_post(&self, channel: &Channel) -> bool {
        self.can_write_post(channel) && self.can_in_channel(channel, ATTACH_FILES)
    }

    /// Whether the account has to wait before it may write another post here (`SlowmodeType.CreateThread`).
    pub(super) fn post_slowed(&self, channel: &Channel) -> bool {
        self.slowmode_channel(channel.id)
            .is_some_and(|(rate, bypass)| {
                self.slowmode
                    .is_channel_on_cooldown(channel.id, Kind::CreateThread, rate, bypass)
            })
    }

    fn post_form(&self, forum: Id) -> Option<&NewPost> {
        self.forums.get(&forum)?.new_post.as_ref()
    }

    fn post_form_mut(&mut self, forum: Id) -> Option<&mut NewPost> {
        self.forums.get_mut(&forum)?.new_post.as_mut()
    }

    /// Drops the form with everything written in it.
    pub(super) fn close_post_form(&mut self, forum: Id) {
        if let Some(view) = self.forums.get_mut(&forum) {
            view.new_post = None;
            view.menu = view.menu.filter(|menu| *menu != TAG_MENU);
        }
    }

    pub(in crate::ui) fn post_files(&self, forum: Id) -> &[Pending] {
        self.post_form(forum).map_or(&[], |form| &form.files)
    }

    pub(in crate::ui) fn post_file_mut(&mut self, forum: Id, index: usize) -> Option<&mut Pending> {
        self.post_form_mut(forum)?.files.get_mut(index)
    }

    /// The files of every open form.
    pub(in crate::ui) fn post_files_mut(&mut self) -> impl Iterator<Item = &mut Vec<Pending>> {
        self.forums
            .values_mut()
            .filter_map(|view| view.new_post.as_mut())
            .map(|form| &mut form.files)
    }

    /// Adds files to the open form of `forum`, or puts up the dialog that says why not (module 518960): the batch is
    /// taken whole or not at all.
    fn attach_files_to_post(
        &mut self,
        forum: Id,
        paths: Vec<PathBuf>,
        thumbnail: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((guild, channel)) = self.stores.guild_channel(forum) else {
            return false;
        };
        let guild = guild.id;
        if !self.can_attach_to_post(channel) {
            return false;
        }
        let Some(existing) = self
            .post_form(forum)
            .filter(|form| !form.sending)
            .map(|form| form.files.len())
        else {
            return false;
        };
        let paths = crate::ui::plugin_hooks::auto_zipper::prepare_paths(paths);
        let sizes = uploads::file_sizes(&paths);
        if self.refuse_upload_for(&sizes, existing, Some(guild)) {
            cx.notify();
            return false;
        }
        let (mut built, unfinished) = self.build_pending_batch(paths);
        for file in &mut built {
            file.thumbnail = thumbnail;
        }
        if let Some(form) = self.post_form_mut(forum) {
            form.files.extend(built);
        }
        self.spawn_previews(unfinished, Some(forum), cx);
        cx.notify();
        true
    }

    fn remove_post_file(&mut self, forum: Id, index: usize, cx: &mut Context<Self>) {
        let Some(form) = self
            .post_form_mut(forum)
            .filter(|form| index < form.files.len())
        else {
            return;
        };
        form.files.remove(index);
        form.media.card_over = None;
        form.media.bar_over = None;
        form.media.open &= !form.files.is_empty();
        self.tip = None;
        self.on_modify_file_removed(Some(forum), index);
        cx.notify();
    }

    fn pick_post_files_with(
        &mut self,
        forum: Id,
        thumbnail: bool,
        open: impl FnOnce(
            PathPromptOptions,
            &'static [native_dialog::FileFilter],
            &gpui::App,
        )
            -> tokio::sync::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.forum_channel(forum).cloned() else {
            return;
        };
        if !self.can_attach_to_post(&channel) {
            return;
        }
        let Some(form) = self
            .post_form_mut(forum)
            .filter(|form| !form.sending && !form.media.picking)
        else {
            return;
        };
        form.media.picking = true;
        let user = self.stores.current_user.as_ref().map(|user| user.id);
        let picked = open(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: channel.rate_limit_per_user == 0 && !thumbnail,
                prompt: None,
            },
            if thumbnail {
                THUMBNAIL_FILTERS
            } else {
                native_dialog::ALL_FILTERS
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let paths = picked.await.ok().and_then(Result::ok).flatten();
            let _ = this.update(cx, |this, cx| {
                if this.stores.current_user.as_ref().map(|user| user.id) != user {
                    return;
                }
                if let Some(form) = this.post_form_mut(forum) {
                    form.media.picking = false;
                }
                let Some(paths) = paths else {
                    return;
                };
                if thumbnail
                    && let Some(old) = this
                        .post_files(forum)
                        .iter()
                        .position(|file| file.thumbnail)
                {
                    this.remove_post_file(forum, old, cx);
                }
                if this.attach_files_to_post(forum, paths, thumbnail, cx)
                    && let Some(form) = this.post_form_mut(forum)
                {
                    form.media.open = !channel.is_media();
                    form.media.scroll.scroll_to_item(form.files.len());
                }
            });
        })
        .detach();
    }

    /// The form field that has the keyboard, when the page shows a form.
    pub(in crate::ui) fn focused_post_field(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Entity<Editor>> {
        let form = self.post_form(self.forum_id()?)?;
        [&form.title, &form.body]
            .into_iter()
            .find(|field| field.read(cx).focus_handle(cx).is_focused(window))
            .cloned()
    }

    /// Adds the pictures and files of a clipboard item pasted into a field of the form to the post. The message takes
    /// every file, the title a single picture (module 745431). `false` leaves the paste to the field.
    pub(in crate::ui) fn paste_into_post(
        &mut self,
        field: &Entity<Editor>,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(forum) = self.forum_id() else {
            return false;
        };
        let Some(form) = self
            .post_form(forum)
            .filter(|form| form.title == *field || form.body == *field)
        else {
            return false;
        };
        let title = form.title == *field;
        if !self
            .forum_channel(forum)
            .is_some_and(|channel| self.can_attach_to_post(channel))
        {
            return false;
        }
        let mut files = crate::ui::paste::clipboard_files(item);
        if title {
            files.truncate(1);
            files.retain(|path| uploads::is_picture(path));
        }
        if files.is_empty() {
            return false;
        }
        self.attach_files_to_post(forum, files, false, cx);
        true
    }

    /// A scripted paste: into the message of the form on the page, else into the composer.
    #[cfg(feature = "capture")]
    pub(crate) fn script_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let body = self
            .forum_id()
            .and_then(|forum| self.post_form(forum))
            .map(|form| form.body.clone());
        match body {
            Some(body) => self.paste_into_post(&body, item, cx),
            None => self.paste_clipboard_item(item, cx),
        }
    }

    /// The forum whose page is at `x`: the page itself, or the list beside an open post.
    fn forum_page_at(&self, x: f32) -> Option<Id> {
        let forum = self.forum_id()?;
        if self.channel == Some(forum) {
            return Some(forum);
        }
        let split = self.forum_post_layout(self.viewport.0)?;
        (x < self.viewport.0 - split.panel).then_some(forum)
    }

    /// The forum whose new post takes files dropped at `x`.
    pub(in crate::ui) fn post_drop_target(&self, x: f32) -> Option<Id> {
        self.forum_page_at(x).filter(|forum| {
            self.forum_channel(*forum)
                .is_some_and(|channel| self.can_attach_to_post(channel))
        })
    }

    /// Files dropped on a forum's page join its new post; the form opens for them. True when the drop was on such a
    /// page, whether or not the account may post there.
    pub(in crate::ui) fn drop_files_on_post(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let x = f32::from(window.mouse_position().x);
        if self.forum_page_at(x).is_none() {
            return false;
        }
        let Some(forum) = self
            .post_drop_target(x)
            .filter(|_| self.upload_area_allowed())
        else {
            return true;
        };
        if self.refuse_dropped_folder(paths.paths(), cx) {
            return true;
        }
        if self.post_form(forum).is_none() {
            self.open_forum_post(forum, window, cx);
        }
        self.attach_files_to_post(forum, paths.paths().to_vec(), false, cx);
        true
    }

    /// A post that was not made: the form stays as it was. A refused upload gets the dialog of module 458914; the
    /// thread request shows it for the two codes of module 37411 only.
    pub(super) fn post_failed(&mut self, forum: Id, report: &Value, cx: &mut Context<Self>) {
        let guild = self.stores.guild_channel(forum).map(|(guild, _)| guild.id);
        let Some(form) = self.post_form_mut(forum) else {
            return;
        };
        form.sending = false;
        let code = report["body"]["code"].as_u64();
        let limit = self.upload_limit_for_guild(guild);
        let refused = code
            .filter(|code| {
                report["upload"].as_bool() == Some(true) || matches!(code, 30015 | 40005)
            })
            .and_then(|code| crate::ui::upload_error::refused_by_server(code, limit));
        if refused.is_some() {
            self.upload_error = refused;
            return;
        }
        // SLOWMODE_RATE_LIMITED: the Post button waits for the rest of the cooldown.
        if code == Some(20016)
            && let Some(seconds) = report["body"]["retry_after"].as_f64()
            && seconds > 0.
        {
            let millis = (seconds * 1000.) as u64;
            self.set_slowmode(forum, Kind::CreateThread, Some(millis), cx);
        }
        if let Some(form) = self.post_form_mut(forum) {
            form.error = Some(create_failure_text(report));
        }
    }

    /// The tags the account may put on a post (`OT` of module 745431).
    fn form_tags<'a>(&self, channel: &'a Channel) -> Vec<&'a ForumTag> {
        usable_tags(
            &channel.available_tags,
            self.can_in_channel(channel, MANAGE_THREADS),
        )
    }

    fn toggle_post_tag(&mut self, forum: Id, tag: Id) {
        if let Some(form) = self.post_form_mut(forum)
            && !form.tags.remove(&tag)
            && form.tags.len() < MAX_POST_TAGS
        {
            form.tags.insert(tag);
        }
    }

    /// Where the emoji picker of the form goes: over the message, its right edge at the message's, or under it where
    /// the window has no room above (`position: "top"`, `align: "right"`, `autoInvert`; module 989161).
    pub(in crate::ui) fn post_picker_place(
        &self,
        width: f32,
        height: f32,
        window_height: f32,
    ) -> Option<(f32, f32)> {
        let form = self.post_form(self.forum_id()?)?;
        if self.picker_field.as_ref() != Some(&form.body) {
            return None;
        }
        let body = self.tip_anchors.borrow().get(BODY_ANCHOR).copied()?;
        let above = f32::from(body.top()) - 8. - height;
        let top = if above >= 0. {
            above
        } else {
            (f32::from(body.bottom()) + 8.).min(window_height - height - 8.)
        };
        Some((f32::from(body.right()) - width, top))
    }

    /// The form in place of the search field; `width` is its outer width.
    pub(super) fn forum_form(
        &self,
        channel: &Channel,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = channel.id;
        let form = self.post_form(id)?;
        let title = form.title.read(cx).text().trim().to_owned();
        let written = !form.body.read(cx).text().trim().is_empty() || !form.files.is_empty();
        let no_tag = tag_missing(channel, &form.tags);
        let enabled = !form.sending
            && ready(&title, form.body.read(cx).text(), form.files.len(), no_tag)
            && self.can_write_post(channel)
            && !self.post_slowed(channel);
        let sending = form.sending;
        // `nameError` and `messageError` (`l2`, `l3` of module 745431): each goes as soon as its field has something.
        let missing = |empty: bool, key: &'static str, name: &'static str| {
            (form.incomplete && empty).then(|| {
                div()
                    .debug_selector(move || name.to_owned())
                    .pb(px(4.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-feedback-critical"))
                    .child(dc_intl::t(key))
            })
        };
        let no_title = missing(title.is_empty(), "71wuR0", "forum-post-no-title");
        let no_message = missing(!written, "w/BT3G", "forum-post-no-message");
        let attach = self.can_attach_to_post(channel);
        let media = channel.is_media();
        let top = div()
            .pl(px(12.))
            .pr(px(8.))
            .flex()
            .items_start()
            .child(
                div()
                    .id("forum-close-post")
                    .debug_selector(|| "forum-close-post".into())
                    .flex_none()
                    .w(px(26.))
                    .h(px(32.))
                    .mr(px(8.))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("x_small", 26., "--interactive-text-default"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_post_form(id);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .min_h(px(32.))
                            .pt(px(4.))
                            .pr(px(12.))
                            .child(form.title.clone()),
                    )
                    .children(no_title)
                    .child(
                        div()
                            .relative()
                            .min_h(px(80.))
                            .pr(px(12.))
                            .child(form.body.clone())
                            .child(self.anchor_probe(BODY_ANCHOR)),
                    )
                    .children(no_message),
            )
            .when(attach && !media, |row| row.child(self.post_tile(id, cx)))
            .when(attach && media, |row| {
                row.child(self.post_thumbnail(id, cx))
            });
        Some(
            div()
                .parity("forum-new-post")
                .debug_selector(|| "forum-new-post".into())
                .border_1()
                .border_color(color("--border-subtle"))
                .rounded(px(12.))
                .bg(color("--input-background-default"))
                .py(px(8.))
                .child(top)
                .when(attach && media, |body| body.child(self.post_strip(id, cx)))
                // The row is 8px inside the form's 1px border on both sides.
                .children(self.post_tags_row(channel, width - 18., window, cx))
                .children(form.error.clone().map(|error| {
                    div()
                        .debug_selector(|| "forum-post-error".into())
                        .px(px(12.))
                        .pb(px(12.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-feedback-critical"))
                        .child(error)
                }))
                .child(div().h(px(1.)).w_full().bg(color("--border-subtle")))
                .child(
                    div()
                        .mt(px(12.))
                        .h(px(40.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.post_emoji_button(form.body.clone(), cx))
                        .child(div().flex_1())
                        .children(self.post_guidelines_button("forum-post-guidelines", channel, cx))
                        .child(
                            small_button("forum-submit-post", "primary", enabled)
                                .min_w(px(60.))
                                .px(px(11.))
                                .when(!enabled && !sending, |button| button.opacity(0.5))
                                .map(|button| {
                                    if sending {
                                        button.child(crate::ui::components::dots(
                                            "forum-post-sending",
                                            "--white",
                                        ))
                                    } else {
                                        button
                                            .child(icon(
                                                "forum_new_post",
                                                16.,
                                                "--control-primary-text-default",
                                            ))
                                            .child(dc_intl::t("pIuQI6"))
                                    }
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if enabled {
                                        this.submit_forum_post(id, cx);
                                    }
                                })),
                        ),
                )
                .when(no_tag && written && !title.is_empty(), |body| {
                    body.child(
                        div()
                            .debug_selector(|| "forum-post-needs-tag".into())
                            .px(px(8.))
                            .pt(px(8.))
                            .flex()
                            .justify_end()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-feedback-critical"))
                            .child(dc_intl::t("xPfNQi")),
                    )
                })
                .into_any_element(),
        )
    }

    /// The composer's emoji button (module 375499), which writes into the message.
    fn post_emoji_button(&self, field: Entity<Editor>, cx: &mut Context<Self>) -> impl IntoElement {
        let (colored, scale, cell) = motion::composer::emoji_button_at(
            EMOJI_BUTTON,
            self.picker.is_some() && self.picker_field.as_ref() == Some(&field),
        );
        let sprite = colored
            .then(|| self.images.get(&format!("button-sprite:{cell}")).cloned())
            .flatten()
            .or_else(|| self.images.get("emoji_button").cloned());
        div()
            .id(EMOJI_BUTTON)
            .debug_selector(|| EMOJI_BUTTON.into())
            .relative()
            .flex_none()
            .size(px(32.))
            .rounded(px(8.))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(color("--interactive-background-selected")))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    this.picker_field = Some(field.clone());
                    this.open_picker(
                        crate::ui::picker::Target::Field,
                        event.position(),
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .size(px(18.))
                    .paint_scale(scale, point(0.5, 0.5))
                    .children(sprite.map(|sprite| img(sprite).size(px(18.)))),
            )
            .child(motion::hover_probe(motion::composer::hover_key_at(
                EMOJI_BUTTON,
            )))
    }

    /// `iv` of module 745431: opens and closes the Post Guidelines; only a forum that has some shows the button.
    pub(super) fn post_guidelines_button(
        &self,
        id: &'static str,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let forum = channel.id;
        channel.topic.as_ref().filter(|topic| !topic.is_empty())?;
        let label = dc_intl::t("4d4T4l");
        Some(
            self.with_tip(
                format!("{id}-tip"),
                text_tip(label),
                small_button(id, "secondary", true)
                    .w(px(32.))
                    .aria_label(label)
                    .child(icon(
                        "forum_guidelines_btn",
                        16.,
                        "--control-secondary-text-default",
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(view) = this.forums.get_mut(&forum) {
                            view.guidelines = !view.guidelines;
                        }
                        cx.notify();
                    })),
                cx,
            ),
        )
    }

    /// "Add Media" (`uploadInput_YeZ5Kj`).
    fn add_media_tile(
        &self,
        id: &'static str,
        forum: Id,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .flex_none()
            .size(px(TILE))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-mod-normal"))
            .text_color(color("--interactive-text-default"))
            .hover(|style| {
                style
                    .bg(color("--background-mod-strong"))
                    .text_color(color("--interactive-text-hover"))
            })
            .active(|style| style.text_color(color("--interactive-text-active")))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .aria_label(dc_intl::t("nzoF5p"))
            .child(
                gpui::svg()
                    .path("icons/ob_image_plus.svg")
                    .size(px(28.))
                    .flex_none(),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_post_files_with(forum, false, native_dialog::open_paths, cx);
            }))
    }

    /// The picture of a file in the 78px of a small card; `fill` stretches it over all of them.
    fn small_picture(&self, file: &Pending, fill: bool) -> AnyElement {
        match file.tile_picture() {
            Some((picture, (width, height))) => {
                let wide = (TILE * width as f32 / height.max(1) as f32).min(TILE);
                let wide = if fill { TILE } else { wide };
                img(picture)
                    .w(px(wide))
                    .h(px(TILE))
                    // Of the box: the picture's own ratio would set the height again.
                    .aspect_ratio(wide / TILE)
                    .rounded(px(12.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            }
            None => div()
                .size(px(TILE))
                .children(
                    self.images
                        .get(&uploads::kind_icon_key(file.kind))
                        .cloned()
                        .map(|art| {
                            img(art)
                                .size(px(TILE))
                                .aspect_ratio(1.)
                                .object_fit(ObjectFit::Contain)
                        }),
                )
                .into_any_element(),
        }
    }

    /// `lA` of module 745431: "Add Media" while the post has no file, else the first file with their number, which
    /// opens the row of all of them.
    fn post_tile(&self, forum: Id, cx: &mut Context<Self>) -> AnyElement {
        let files = self.post_files(forum);
        let Some(first) = files.first() else {
            return self
                .add_media_tile("forum-add-media", forum, cx)
                .into_any_element();
        };
        let open = self.post_form(forum).is_some_and(|form| form.media.open);
        div()
            .relative()
            .flex_none()
            .size(px(TILE))
            .child(self.anchor_probe(TILE_ANCHOR))
            .when(!open, |tile| {
                tile.child(
                    div()
                        .id("forum-media-tile")
                        .debug_selector(|| "forum-media-tile".into())
                        .size_full()
                        .relative()
                        .cursor_pointer()
                        .aria_label(dc_intl::t("nzoF5p"))
                        .child(self.small_picture(first, true))
                        .child(
                            div()
                                .absolute()
                                .top(px(-4.))
                                .right(px(-4.))
                                .h(px(20.))
                                .min_w(px(20.))
                                .px(px(4.))
                                .rounded(px(16.))
                                .border_2()
                                .border_color(color("--background-base-low"))
                                .bg(color("--brand-500"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--white"))
                                .child(files.len().to_string()),
                        )
                        .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                            if *inside {
                                this.show_post_media(forum, cx);
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_post_media(forum, cx);
                        })),
                )
            })
            .into_any_element()
    }

    fn show_post_media(&mut self, forum: Id, cx: &mut Context<Self>) {
        if let Some(form) = self.post_form_mut(forum)
            && !form.media.open
            && !form.sending
        {
            form.media.open = true;
            form.media.card_over = None;
            form.media.bar_over = None;
            cx.notify();
        }
    }

    fn hide_post_media(&mut self, forum: Id, cx: &mut Context<Self>) {
        if let Some(form) = self.post_form_mut(forum)
            && form.media.open
            && !form.media.picking
        {
            form.media.open = false;
            cx.notify();
        }
    }

    /// `lb` of module 745431: the row of the post's files over the tile, open until the pointer leaves it.
    pub(in crate::ui) fn post_media_popout(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let forum = self.forum_id()?;
        let form = self.post_form(forum)?;
        if !form.media.open || form.files.is_empty() {
            return None;
        }
        let tile = self.tip_anchors.borrow().get(TILE_ANCHOR).copied()?;
        let shown = motion::enter(
            motion::key(&("post-media-popout", forum)),
            Drive::Spring(SpringConfig::new(2400., 52.)),
        );
        let mut row = div()
            .id("forum-media-row")
            .debug_selector(|| "forum-media-row".into())
            .relative()
            .h(px(TILE + 20.))
            .max_w(px(479.))
            .p(px(8.))
            .rounded(px(16.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-high"))
            .shadow(vec![BoxShadow {
                color: hsla(0., 0., 0., 0.16),
                offset: point(px(0.), px(4.)),
                blur_radius: px(4.),
                spread_radius: px(0.),
                inset: false,
            }])
            .flex()
            .items_start()
            .gap(px(8.))
            .overflow_x_scroll()
            .track_scroll(&form.media.scroll);
        row = row.children(self.post_cards(forum, "--background-surface-high", (8., 8.), cx));
        let root = cx.weak_entity();
        let popout = div()
            .id("forum-media-popout")
            .absolute()
            // `popoutContainer_YeZ5Kj`: 24px over the tile's top and right edges, 16px of them padding.
            .top(tile.top() - px(24.))
            .right(px(self.viewport.0) - tile.right() - px(24.))
            .p(px(16.))
            .occlude()
            .opacity(shown.clamp(0., 1.))
            .paint_scale(0.95 + 0.05 * shown, point(0.5, 0.5))
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                this.hide_post_media(forum, cx);
            }))
            .child(row)
            // `onMouseLeave`, which also closes the row when the pointer was gone before it was first drawn.
            .child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase.bubble() && !bounds.contains(&event.position) {
                                let _ = root.update(cx, |this, cx| this.hide_post_media(forum, cx));
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        Some(gpui::deferred(popout).into_any_element())
    }

    /// The small cards of a row, "Add Media" after them, and over all of them the action bar of the card under the
    /// pointer. `surface` is the colour behind the cards and `(left, top)` the padding of the row.
    fn post_cards(
        &self,
        forum: Id,
        surface: &'static str,
        (left, top): (f32, f32),
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(form) = self.post_form(forum) else {
            return Vec::new();
        };
        let shown: Vec<_> = form
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| !file.thumbnail)
            .collect();
        let mut children: Vec<_> = shown
            .iter()
            .map(|(index, file)| self.post_card(forum, *index, file, surface, cx))
            .collect();
        children.push(
            self.add_media_tile("forum-add-more-media", forum, cx)
                .into_any_element(),
        );
        let over = form.media.bar_over.or(form.media.card_over);
        if let Some(place) = shown.iter().position(|(index, _)| Some(*index) == over) {
            let (index, file) = shown[place];
            children.push(
                // `actionBar_JyxBSo`: at the card's top right corner, pushed out by a quarter of its size.
                div()
                    .absolute()
                    .left(px(left + place as f32 * (CARD + 8.) + 19.))
                    .top(px(top - 5.))
                    .child(self.post_card_bar(forum, index, file, cx))
                    .into_any_element(),
            );
        }
        children
    }

    fn post_card(
        &self,
        forum: Id,
        index: usize,
        file: &Pending,
        surface: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let covered = file.is_spoiler() && file.tile_picture().is_some();
        let described = file
            .description
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty());
        let picture = file.preview.clone().zip(file.picture);
        let name = file.name.clone();
        div()
            .id(SharedString::from(format!("forum-media-{index}")))
            .debug_selector(move || format!("forum-media-{index}"))
            .relative()
            .flex_none()
            .size(px(CARD))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-normal"))
            .bg(color(surface))
            .shadow(vec![crate::ui::hover_bar::popover_shadow(0.)])
            .flex()
            .items_center()
            .justify_center()
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.hover_post_card(forum, index, false, *inside, cx);
            }))
            .child(self.small_picture(file, false))
            .when(covered, |card| {
                card.child(
                    div()
                        .absolute()
                        .inset_0()
                        // The word is wider than a small card and ends at its edge.
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .px(px(12.))
                                .py(px(8.))
                                .rounded(px(20.))
                                .bg(hsla(0., 0., 0., 0.6))
                                .text_size(px(15.))
                                .line_height(px(15.))
                                .font_weight(FontWeight(600.))
                                .text_color(gpui::rgb(0xe4e4e6))
                                .child(dc_intl::uppercase(dc_intl::t("F+x38C"))),
                        ),
                )
            })
            .when(described, |card| {
                card.child(
                    div()
                        .absolute()
                        .bottom(px(6.))
                        .left(px(3.))
                        .p(px(3.))
                        .rounded(px(3.))
                        .bg(color("--text-default"))
                        .text_size(px(10.))
                        .line_height(px(10.))
                        .font_weight(FontWeight(600.))
                        .text_color(if matches!(theme(), Theme::Light) {
                            gpui::white()
                        } else {
                            gpui::black()
                        })
                        .child(dc_intl::uppercase(dc_intl::t("QEW81z"))),
                )
            })
            .when_some(picture, |card, (picture, size)| {
                card.cursor_pointer()
                    .aria_label(uploads::media_label(
                        &file.name,
                        file.description.as_deref(),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_local_picture(
                            format!("post-{index}-{name}"),
                            picture.clone(),
                            name.clone(),
                            size,
                            cx,
                        );
                    }))
            })
            .into_any_element()
    }

    fn hover_post_card(
        &mut self,
        forum: Id,
        index: usize,
        bar: bool,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.post_form_mut(forum) else {
            return;
        };
        let over = if bar {
            &mut form.media.bar_over
        } else {
            &mut form.media.card_over
        };
        if inside {
            *over = Some(index);
        } else if *over == Some(index) {
            *over = None;
        }
        cx.notify();
    }

    /// The actions of a card: Spoiler, Modify and Remove; a thumbnail has no Spoiler (`disableSpoiler`).
    fn post_card_bar(
        &self,
        forum: Id,
        index: usize,
        file: &Pending,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let action = |name: &'static str, art: &'static str, tint: &'static str| {
            div()
                .id(SharedString::from(format!("forum-media-{name}-{index}")))
                .debug_selector(move || format!("forum-media-{name}-{index}"))
                .w(px(26.))
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(icon(art, 16., tint))
        };
        let spoiler = action(
            "spoiler",
            if file.is_spoiler() {
                "eye_slash"
            } else {
                "upload_spoiler"
            },
            "--interactive-text-default",
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(file) = this.post_file_mut(forum, index) {
                file.name = toggle_spoiler(&file.name);
            }
            cx.notify();
        }));
        let modify = action("modify", "upload_modify", "--interactive-text-default").on_click(
            cx.listener(move |this, _, window, cx| {
                this.open_modify_file(Some(forum), index, window, cx);
            }),
        );
        let remove = action(
            "remove",
            "upload_remove",
            "--control-critical-secondary-text-default",
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.remove_post_file(forum, index, cx);
        }));
        div()
            .id(SharedString::from(format!("forum-media-bar-{index}")))
            .occlude()
            .h(px(24.))
            .rounded(px(4.))
            .bg(color("--background-surface-highest"))
            .overflow_hidden()
            .flex()
            .items_center()
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                this.hover_post_card(forum, index, true, *inside, cx);
            }))
            .when(!file.thumbnail, |bar| {
                bar.child(self.with_tip(
                    format!("forum-media-spoiler-tip-{index}"),
                    text_tip(dc_intl::t("cuurzA")),
                    spoiler,
                    cx,
                ))
            })
            .child(self.with_tip(
                format!("forum-media-modify-tip-{index}"),
                text_tip(dc_intl::t("Y8ujqr")),
                modify,
                cx,
            ))
            .child(self.with_tip(
                format!("forum-media-remove-tip-{index}"),
                text_tip(dc_intl::t("vN7REz")),
                remove,
                cx,
            ))
            .into_any_element()
    }

    /// `lW` of module 745431: the thumbnail of a media channel's post, which is its own file or, without one, up to
    /// four pictures and videos of the post.
    fn post_thumbnail(&self, forum: Id, cx: &mut Context<Self>) -> AnyElement {
        let files = self.post_files(forum);
        let chosen = files.iter().position(|file| file.thumbnail);
        let shown: Vec<&Pending> = match chosen {
            Some(index) => vec![&files[index]],
            None => files
                .iter()
                .filter(|file| file.kind == "video" || uploads::is_picture(&file.path))
                .take(4)
                .collect(),
        };
        let scale = if shown.len() > 1 { 1.15 } else { 1. };
        let (width, height) = (153. * scale, 86. * scale);
        let label = dc_intl::t(if shown.is_empty() { "Cbiofa" } else { "MxJI3f" });
        let face = div()
            .id("forum-thumbnail")
            .debug_selector(|| "forum-thumbnail".into())
            .group("forum-thumbnail")
            .relative()
            .size_full()
            .rounded(px(8.))
            .cursor_pointer()
            .aria_label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.pick_post_files_with(forum, true, native_dialog::open_paths, cx);
            }));
        let face = if shown.is_empty() {
            face.flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(icon("ob_image_plus", 39., "--interactive-text-default").mb(px(8.)))
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-muted"))
                        .child(label),
                )
        } else {
            let cells = thumbnail_cells(shown.len(), width, height);
            face.children(shown.iter().zip(cells).map(|(file, (x, y, w, h))| {
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .children(file.preview.clone().map(|picture| {
                        img(picture)
                            .size_full()
                            .aspect_ratio(w / h)
                            .rounded(px(8.))
                            .object_fit(ObjectFit::Cover)
                    }))
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(8.))
                    .bg(color("--opacity-black-80"))
                    .invisible()
                    .group_hover("forum-thumbnail", |style| style.visible())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-default"))
                    .child(label)
                    .when(chosen.is_none(), |row| {
                        row.child(
                            icon("upload_modify", 16., "--interactive-text-default").ml(px(4.)),
                        )
                    }),
            )
        };
        div()
            .id("forum-thumbnail-box")
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .rounded(px(8.))
            .bg(super::super::settings::client_theme::solid("--background-base-lower"))
            .child(face)
            .when_some(chosen, |tile, index| {
                let form = self.post_form(forum);
                let over = form.and_then(|form| form.media.bar_over.or(form.media.card_over));
                tile.on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    this.hover_post_card(forum, index, false, *inside, cx);
                }))
                .when(over == Some(index), |tile| {
                    tile.child(
                        div()
                            .absolute()
                            .top(px(-6.))
                            .right(px(-13.))
                            .child(self.post_card_bar(forum, index, &files[index], cx)),
                    )
                })
            })
            .into_any_element()
    }

    /// `ly` of module 745431: the files of a media channel's post, all in view.
    fn post_strip(&self, forum: Id, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = self.post_form(forum) else {
            return div().into_any_element();
        };
        div()
            .pt(px(24.))
            .px(px(48.))
            .pb(px(16.))
            .bg(super::super::settings::client_theme::solid("--background-base-lower"))
            .text_color(color("--text-muted"))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(600.))
                    .child(dc_intl::t("omKGKu")),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .child(dc_intl::t("zUjLl+")),
            )
            .child(
                div()
                    .id("forum-media-strip")
                    .relative()
                    .w_full()
                    .pt(px(16.))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .overflow_x_scroll()
                    .track_scroll(&form.media.scroll)
                    .children(self.post_cards(forum, "--background-base-lower", (0., 16.), cx)),
            )
            .into_any_element()
    }

    /// `iT` of module 745431: the first line of the tags, and "See more tags" when the others do not fit on it.
    fn post_tags_row(
        &self,
        channel: &Channel,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = channel.id;
        let form = self.post_form(id)?;
        let tags = self.form_tags(channel);
        if tags.is_empty() {
            return None;
        }
        let more = dc_intl::t("w6T0Yc");
        // 11px and the border on both sides, the label, 4px and the 16px chevron.
        let button = (measure_label(window, more, 14., 500.).ceil() + 44.).max(60.);
        // The 16px icon, and the room the button takes whether it shows or not, are 8px from the list.
        let limit = (width - 16. - 8. - 8. - 8. - button).max(0.);
        let widths: Vec<f32> = tags
            .iter()
            .map(|tag| {
                let emoji = if forum_tag_emoji(tag).is_some() {
                    18.
                } else {
                    0.
                };
                18. + emoji + measure_label(window, &tag.name, 12., 600.).ceil()
            })
            .collect();
        let (shown, end) = first_chip_row(&widths, 4., limit);
        let full = form.tags.len() >= MAX_POST_TAGS;
        Some(
            div()
                .debug_selector(|| "forum-post-tags".into())
                .mt(px(16.))
                .mb(px(12.))
                .px(px(8.))
                .h(px(32.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon("shop_tag", 16., "--interactive-text-default"))
                .child(div().flex_none().w(px(end)).flex().gap(px(4.)).children(
                    tags.iter().zip(&widths).take(shown).map(|(tag, width)| {
                        let selected = form.tags.contains(&tag.id);
                        self.post_tag_chip(id, tag, width.min(end), selected, full, cx)
                    }),
                ))
                .when(shown < tags.len(), |row| {
                    row.child(
                        div()
                            .relative()
                            .flex_none()
                            .child(
                                small_button("forum-more-tags", "secondary", true)
                                    .w(px(button))
                                    .child(more)
                                    .child(icon(
                                        "chevron_down",
                                        16.,
                                        "--control-secondary-text-default",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_post_tag_list(id, cx);
                                    })),
                            )
                            .child(self.anchor_probe(TAGS_ANCHOR)),
                    )
                })
                .into_any_element(),
        )
    }

    /// A small tag (`Sizes.SMALL` of module 376310).
    fn post_tag_chip(
        &self,
        forum: Id,
        tag: &ForumTag,
        width: f32,
        selected: bool,
        full: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tag_id = tag.id;
        let light = matches!(theme(), Theme::Light);
        let inert = full && !selected;
        let background: gpui::Hsla = match (selected, light) {
            (false, _) => color("--control-secondary-background-default").into(),
            (true, true) => color("--brand-160").into(),
            (true, false) => gpui::Hsla::from(color("--brand-500")).opacity(0.15),
        };
        div()
            .id(SharedString::from(format!("forum-create-tag-{tag_id}")))
            .debug_selector(move || format!("forum-create-tag-{tag_id}"))
            .aria_label(dc_intl::format(
                "FSZVIR",
                &[("tagName", tag.name.as_str().into())],
            ))
            .flex_none()
            .w(px(width))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(20.))
            .border_1()
            .border_color(color(if selected {
                "--brand-500"
            } else {
                "--border-subtle"
            }))
            .bg(background)
            .overflow_hidden()
            .flex()
            .items_center()
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight(600.))
            .text_color(color(if selected {
                "--reaction-text-reacted-default"
            } else {
                "--control-secondary-text-default"
            }))
            .children(self.post_tag_emoji(tag, 12.).map(|emoji| emoji.mr(px(6.))))
            .child(
                div()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(crate::emoji_font::name(tag.name.clone())),
            )
            .when(inert, |chip| chip.opacity(0.5))
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                    let _ = this.open_forum_tag_menu(tag_id, event.position, cx);
                }),
            )
            .when(!inert, |chip| {
                chip.cursor_pointer()
                    .hover(move |style| {
                        style.bg(color(if selected {
                            "--opacity-blurple-32"
                        } else {
                            "--control-secondary-background-hover"
                        }))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_post_tag(forum, tag_id);
                        cx.notify();
                    }))
            })
            .into_any_element()
    }

    /// The box of a tag's emoji, empty until its picture is there; `None` for a tag without one.
    fn post_tag_emoji(&self, tag: &ForumTag, size: f32) -> Option<gpui::Div> {
        let (key, url) = forum_tag_emoji(tag)?;
        let picture = self.images.get(&key).cloned();
        if picture.is_none() {
            self.images.want(key, url);
        }
        Some(
            div()
                .flex_none()
                .size(px(size))
                .children(picture.map(|picture| img(picture).size(px(size)))),
        )
    }

    fn open_post_tag_list(&mut self, forum: Id, cx: &mut Context<Self>) {
        let search = cx.new(|cx| {
            let mut style = editor_style();
            style.size = 14.;
            style.line_height = 18.;
            let mut editor = Editor::new(style, cx);
            editor.set_scrolling_single_line();
            editor.set_keeps_text(true);
            editor.set_placeholder_key("MbhGm7");
            editor
        });
        let events = cx.subscribe(&search, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Cancel) {
                this.close_forum_menu();
            }
            cx.notify();
        });
        if let Some(view) = self.forums.get_mut(&forum)
            && let Some(form) = view.new_post.as_mut()
        {
            form.tag_search = Some((search, events));
            view.menu = Some(TAG_MENU);
            cx.notify();
        }
    }

    /// The list under "See more tags" (modules 914427 and 190199): a search field over the tags; a pick closes it.
    pub(super) fn post_tag_list(
        &self,
        channel: &Channel,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = channel.id;
        let form = self.post_form(id)?;
        let (search, _) = form.tag_search.as_ref()?;
        let button = self.tip_anchors.borrow().get(TAGS_ANCHOR).copied()?;
        let query = search.read(cx).text().trim().to_lowercase();
        let found: Vec<_> = self
            .form_tags(channel)
            .into_iter()
            .filter(|tag| crate::ui::settings::search::fuzzy(&query, &tag.name.to_lowercase()))
            .collect();
        let full = form.tags.len() >= MAX_POST_TAGS;
        let empty = found.is_empty();
        let rows = found.into_iter().map(|tag| {
            let tag_id = tag.id;
            let selected = form.tags.contains(&tag_id);
            let art = match self.post_tag_emoji(tag, 16.) {
                Some(emoji) => emoji.into_any_element(),
                None => icon("shop_tag", 16., "--interactive-text-default").into_any_element(),
            };
            div()
                .id(SharedString::from(format!("forum-tag-row-{tag_id}")))
                .debug_selector(move || format!("forum-tag-row-{tag_id}"))
                .flex_none()
                .h(px(40.))
                .mb(px(4.))
                .px(px(8.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .when(selected, |row| {
                    row.bg(color("--interactive-background-selected"))
                })
                .when(!selected, |row| {
                    row.hover(|style| style.bg(color("--interactive-background-hover")))
                })
                .child(art)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(crate::emoji_font::name(tag.name.clone())),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if selected || !full {
                        this.toggle_post_tag(id, tag_id);
                    }
                    this.close_forum_menu();
                    cx.notify();
                }))
        });
        let list = div()
            .id("forum-tag-list-rows")
            .ml(px(8.))
            .mb(px(8.))
            .py(px(8.))
            .h(px(230.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(600.))
            .text_color(color("--text-default"))
            .children(rows)
            .when(empty, |list| {
                list.child(
                    div()
                        .p(px(20.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_center()
                        .child(dc_intl::t("4o4z3e"))
                        .child(
                            div()
                                .font_weight(FontWeight(400.))
                                .text_color(color("--text-muted"))
                                .child(dc_intl::t("QwSXv8")),
                        ),
                )
            });
        let left = f32::from(button.center().x) - 125.;
        let card = div()
            .id("forum-post-tag-list")
            .debug_selector(|| "forum-post-tag-list".into())
            .absolute()
            .left(px(left.clamp(8., (self.viewport.0 - 258.).max(8.))))
            .top(button.bottom() + px(8.))
            .w(px(250.))
            .p(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--modal-background"))
            .occlude()
            .child(
                div().p(px(8.)).child(
                    div()
                        .h(px(32.))
                        .px(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--input-border-default"))
                        .hover(|style| style.border_color(color("--input-border-hover")))
                        .bg(color("--input-background-default"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .size(px(22.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon("search", 16., "--input-icon-default")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .h(px(18.))
                                .overflow_hidden()
                                .child(search.clone()),
                        ),
                ),
            )
            .child(list);
        Some(
            gpui::deferred(crate::ui::keyboard::outside(
                card,
                crate::ui::keyboard::Layer::ForumMenu,
                cx,
            ))
            .into_any_element(),
        )
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_needs_a_title_and_a_text_or_a_file_and_the_tag_the_forum_asks_for() {
        assert!(ready("Title", "text", 0, false));
        assert!(ready("Title", "", 1, false));
        assert!(!ready("Title", " \n", 0, false));
        assert!(!ready("  ", "text", 1, false));
        assert!(!ready("Title", "text", 1, true));
    }

    #[test]
    fn the_guidelines_of_a_forum_are_seen_once_it_is_marked() {
        assert!(!guidelines_seen(9_001));
        mark_guidelines_seen(9_001);
        mark_guidelines_seen(9_001);
        assert!(guidelines_seen(9_001) && !guidelines_seen(9_002));
        let kept = crate::storage::get(GUIDELINES_SEEN).unwrap();
        let count = kept.as_array().unwrap().iter().filter(|id| **id == "9001");
        assert_eq!(count.count(), 1);
    }

    #[test]
    fn the_thumbnail_box_is_shared_by_up_to_four_pictures() {
        assert_eq!(thumbnail_cells(1, 153., 86.), [(0., 0., 153., 86.)]);
        assert_eq!(
            thumbnail_cells(3, 100., 60.),
            [
                (0., 0., 48., 60.),
                (52., 0., 48., 28.),
                (52., 32., 48., 28.)
            ]
        );
        assert_eq!(thumbnail_cells(4, 100., 60.)[2], (0., 32., 48., 28.));
    }
}
