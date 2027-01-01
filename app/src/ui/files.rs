//! Attachments that are not pictures. Kinds from `i` in module 949244; the plaintext preview card from
//! `container_BOOBu-` and `newMosaicStyle_BOOBu-`; sizes from `up` in module 255438. Measured in
//! `design/dom/channel/after-upload.json`.

use super::plaintext_extensions::PLAINTEXT;
use super::tooltip::{Body, Side, Tip};
use super::{Root, color, icon};
use crate::parity::Parity;
use dc_state::{Attachment, Message};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, SharedString, div, img, prelude::*,
    px,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Image,
    Video,
    Audio,
    Plaintext,
    Other,
}

/// `i` in module 949244, for attachments without a picture size: audio by name, then the plaintext list by the last
/// dot-separated part of the name, exactly as written.
pub(super) fn kind(attachment: &Attachment) -> Kind {
    if attachment.is_image() {
        return Kind::Image;
    }
    if attachment.is_video() {
        return Kind::Video;
    }
    let name = &attachment.filename;
    let lower = name.to_lowercase();
    if [".mp3", ".m4a", ".ogg", ".opus", ".wav", ".flac"]
        .iter()
        .any(|extension| lower.ends_with(extension))
    {
        return Kind::Audio;
    }
    let last = name.rsplit('.').next().unwrap_or_default();
    if name.contains('.') && PLAINTEXT.contains(&last)
        || !name.contains('.') && PLAINTEXT.contains(&name.as_str())
    {
        Kind::Plaintext
    } else {
        Kind::Other
    }
}

/// `up` with the default options: decimal units, "N KB" rounded up below a megabyte, "N MB" rounded up below a
/// gigabyte, and gigabytes to one decimal.
pub(super) fn format_size(bytes: u64) -> String {
    let kilobytes = bytes as f64 / 1000.;
    if kilobytes / 1000. < 1. {
        return dc_intl::msg!("bTzRR6", size = kilobytes.ceil() as u64);
    }
    let megabytes = (kilobytes / 1000.).ceil();
    if megabytes < 1000. {
        return dc_intl::msg!("cS889N", size = megabytes as u64);
    }
    let gigabytes = (megabytes / 1000. * 10.).round() / 10.;
    dc_intl::msg!("yhEXX7", size = gigabytes)
}

pub(super) fn text_key(attachment: &Attachment) -> String {
    format!("text:{}", attachment.id)
}

/// What to fetch for the previews of a message's attachments.
pub(super) fn wanted(message: &Message) -> Vec<(String, String)> {
    message
        .attachments
        .iter()
        .filter_map(|attachment| match kind(attachment) {
            Kind::Plaintext => Some((text_key(attachment), attachment.url.clone())),
            Kind::Other | Kind::Image | Kind::Video => {
                let kind = super::uploads::file_kind(&attachment.display_name(), None);
                Some((
                    super::uploads::kind_icon_key(kind),
                    super::uploads::kind_icon_url(kind),
                ))
            }
            Kind::Audio => None,
        })
        .collect()
}

/// `--custom-plaintext-preview-collapsed-lines` is not reached by short files: they take their own lines.
const COLLAPSED_LINES: usize = 6;
/// The lines an opened card shows (`E=i?100:6` of module 383055).
const OPENED_LINES: usize = 100;
/// `max-height: 500px` of `.textContainer_BOOBu-`, which scrolls past it.
const OPENED_HEIGHT: f32 = 500.;

/// `em` of module 383055: the languages a text file is drawn as Markdown in.
const MARKDOWN_LANGUAGES: [&str; 4] = ["markdown", "md", "mkd", "mkdown"];

/// The language a text file is read in: the one chosen, else the last part of its name (`n.split(".").slice(-1)`).
pub(super) fn file_language(chosen: Option<&str>, filename: &str) -> String {
    chosen.map_or_else(
        || filename.rsplit('.').next().unwrap_or_default().to_owned(),
        str::to_owned,
    )
}

/// Whether the file is drawn as Markdown: its language is one of `em` and Render Markdown is on (`j=h&&em.has(c)`).
pub(super) fn renders_markdown(language: &str, on: bool) -> bool {
    on && MARKDOWN_LANGUAGES.contains(&language)
}

impl Root {
    /// Module 456262 in the card (`markup_ku1OHH markdownView_KFT5TX`: 8px by 16px, the message markup's styles),
    /// then the notice of what is not shown (`markdownEllipsis_KFT5TX`, body-sm in `--text-subtle`, 16px in, 8px
    /// under). The text is read by the message parser, not markdown-it: tables, soft line breaks and link
    /// references are not drawn as the official preview draws them.
    pub(super) fn markdown_preview(
        &self,
        attachment: &Attachment,
        text: &str,
        notice: Option<String>,
    ) -> AnyElement {
        let body = Message::from_value(&serde_json::json!({
            "id": attachment.id.to_string(), "channel_id": "0", "content": text,
            "timestamp": "1970-01-01T00:00:00+00:00", "author": {"id": "0", "username": ""},
        }));
        div()
            .flex()
            .flex_col()
            .children(body.map(|body| {
                div()
                    .px(px(16.))
                    .py(px(8.))
                    .child(self.content_tinted(&body, "--text-default"))
            }))
            .children(notice.map(|notice| {
                div()
                    .px(px(16.))
                    .pb(px(8.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(color("--text-subtle"))
                    .child(notice)
            }))
            .into_any_element()
    }

    /// A text file drawn without its text is asked for as a picture is: now if nothing asked yet, and after its rest
    /// if its download failed.
    pub(super) fn want_text(&self, key: &str, url: &str) {
        if self.images.retries.is_tracked(key) {
            let _ = self.images.get(key);
        } else {
            self.images.want(key.to_owned(), url.to_owned());
        }
    }

    /// `ep` of module 383055 (`expandCollapseSection_BOOBu-`, 8px before the name): an `md` `secondary` icon button,
    /// 40px with a 20px chevron, that opens the file in its card and closes it again.
    fn open_file_button(
        &self,
        id: dc_state::Id,
        opened: bool,
        lines: usize,
        whole: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = dc_intl::t(if opened { "iTcuma" } else { "dcl9MQ" });
        let lines = lines as f64;
        let amount = if whole {
            dc_intl::t!("Go5Vvs", lines = lines)
        } else {
            dc_intl::t!("yJcYan", lines = lines)
        };
        let button = div()
            .id(SharedString::from(format!("file-open-{id}")))
            .flex_none()
            .size(px(40.))
            .rounded(px(super::theme_radii().sm_or(8.)))
            .border_1()
            .border_color(color("--control-secondary-border-default"))
            .bg(color("--control-secondary-background-default"))
            .hover(|style| {
                style
                    .border_color(color("--control-secondary-border-hover"))
                    .bg(color("--control-secondary-background-hover"))
            })
            .active(|style| {
                style
                    .border_color(color("--control-secondary-border-active"))
                    .bg(color("--control-secondary-background-active"))
            })
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if this.file_opened.remove(&id).is_none() {
                    this.file_opened.insert(id, gpui::ScrollHandle::new());
                }
                cx.notify();
            }))
            .child(icon(
                if opened {
                    "clips_chevron_up"
                } else {
                    "clips_chevron_down"
                },
                20.,
                "--control-secondary-text-default",
            ));
        self.with_tip(
            format!("file-open-{id}"),
            Tip::body(Body::Text(format!("{label} ({amount})").into()), Side::Top),
            button,
            cx,
        )
        .flex_none()
        .mr(px(8.))
        .into_any_element()
    }

    fn plaintext_card(&self, attachment: &Attachment, cx: &mut Context<Self>) -> AnyElement {
        let key = text_key(attachment);
        let text = self.texts.get(&key).map_or_else(
            || {
                self.want_text(&key, &attachment.url);
                ""
            },
            String::as_str,
        );
        let opened = self.file_opened.get(&attachment.id).cloned();
        let count = text.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let limit = if opened.is_some() {
            OPENED_LINES
        } else {
            COLLAPSED_LINES
        };
        let shown = match text.match_indices('\n').nth(limit - 1) {
            Some((end, _)) => &text[..end],
            None => text,
        };
        let language = self.file_language.get(&attachment.id).cloned();
        let resolved_lang = file_language(language.as_deref(), &attachment.filename);
        let wrap = !self.file_unwrapped.contains(&attachment.id);
        let markdown = renders_markdown(
            &resolved_lang,
            !self.file_markdown_off.contains(&attachment.id),
        );
        // `eE` collapsed: the whole file says nothing past its lines (the box clips them); a file read in part ends
        // in "..." and how much of it is left (`1+gGcK`), right after the text.
        let bytes_left = self.text_bytes_left.get(&key).copied().unwrap_or(0);
        let notice = super::file_text::bytes_left_notice(bytes_left);
        // An opened whole file of more lines ends in a line of its own with how many are left (`DQnFp2`).
        let lines_left = (opened.is_some() && bytes_left == 0 && count > limit)
            .then(|| format!("... {}", dc_intl::t!("DQnFp2", lines = (count - limit) as f64)));
        let (for_language, for_expand, for_more) =
            (attachment.clone(), attachment.clone(), attachment.clone());
        // `.collapsedTextContainer_BOOBu-`: `max(lines * 16px, 100px) + 26px`.
        let height = (COLLAPSED_LINES as f32 * 16.).max(100.) + 26.;
        let body = if markdown {
            self.markdown_preview(attachment, shown, notice.or(lines_left))
        } else {
            let language = (!resolved_lang.is_empty()).then_some(resolved_lang.as_str());
            let lines = super::file_lines::card_lines(
                &super::file_lines::CardText {
                    id: attachment.id,
                    language,
                    text: shown,
                    tail: notice.as_deref(),
                    below: lines_left.as_deref(),
                    room: opened
                        .is_none()
                        .then(|| (height / super::file_text::LINE_HEIGHT).ceil() as usize),
                },
                super::file_text::LineStyle::new(language, wrap),
                self.selection.clone(),
            );
            div()
                .mt(px(8.))
                .mx(px(8.))
                .p(px(8.))
                .overflow_hidden()
                .child(lines)
                .into_any_element()
        };
        // `v=i||E<x`: a file that fits in the collapsed lines has nothing to open.
        let toggle = (opened.is_some() || count > COLLAPSED_LINES)
            .then(|| self.open_file_button(attachment.id, opened.is_some(), count, bytes_left == 0, cx));
        div()
            .flex()
            .flex_col()
            .min_w(px(302.))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    // The Markdown view is not clamped to the collapsed lines (`KQ` only without it).
                    .when(!markdown && opened.is_none(), |code| code.h(px(height)))
                    .when_some(opened.clone(), |code, scroll| {
                        code.min_h(px(118.))
                            .max_h(px(OPENED_HEIGHT))
                            .child(super::scrollbar::keep_wheel(attachment.id, scroll))
                    })
                    .overflow_hidden()
                    .rounded_t(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                    .map(|card| match opened {
                        None => card.child(body),
                        Some(scroll) => card
                            .child(
                                div()
                                    .id(SharedString::from(format!("file-text-{}", attachment.id)))
                                    // Its own limit, inside the card's borders: without one it is as tall as the text
                                    // and has nothing to scroll.
                                    .max_h(px(OPENED_HEIGHT - 2.))
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .child(body),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .bottom_0()
                                    .w(px(super::scrollbar::THIN.gutter))
                                    .child(super::scrollbar::vertical(
                                        scroll,
                                        super::scrollbar::THIN,
                                        false,
                                        None,
                                    )),
                            ),
                    }),
            )
            .child(
                div()
                    .min_h(px(59.))
                    .p(px(12.))
                    .rounded_b(px(crate::ui::theme_radius(8.)))
                    .border_1()
                    .border_t_0()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-high"))
                    .flex()
                    .items_center()
                    .children(toggle)
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .text_color(color("--text-default"))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(attachment.filename.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-subtle"))
                                    .child(format_size(attachment.size)),
                            ),
                    )
                    .child(div().flex_1().min_w(px(16.)))
                    .children(self.copy_file_contents_button(attachment, "file-card", cx))
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "file-language-{}",
                                attachment.id
                            )))
                            .cursor_pointer()
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, window, cx| {
                                    this.open_file_menu(
                                        for_language.clone(),
                                        super::file_actions::FileMenuKind::Language,
                                        event.position(),
                                        window,
                                        cx,
                                    );
                                },
                            ))
                            .child(icon("file_language", 18., "--text-default")),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "file-expand-{}",
                                attachment.id
                            )))
                            .ml(px(16.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.file_expanded = Some(for_expand.clone());
                                cx.notify();
                            }))
                            .child(icon("file_expand", 18., "--text-default")),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "file-more-{}",
                                attachment.id
                            )))
                            .ml(px(16.))
                            .mr(px(4.))
                            .cursor_pointer()
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, window, cx| {
                                    this.open_file_menu(
                                        for_more.clone(),
                                        super::file_actions::FileMenuKind::More,
                                        event.position(),
                                        window,
                                        cx,
                                    );
                                },
                            ))
                            .child(icon("file_more", 18., "--text-default")),
                    ),
            )
            .into_any_element()
    }

    /// Generic file card for kinds without a preview.
    fn file_card(
        &self,
        message: &Message,
        attachment: &Attachment,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = attachment.display_name();
        let group = SharedString::from(format!("generic-file-{}-{}", message.id, attachment.id));
        let name_click = attachment.clone();
        let hit_url = attachment.url.clone();
        let hit_label = name.clone();
        let kind = super::uploads::file_kind(&name, None);
        let art = self
            .images
            .get(&super::uploads::kind_icon_key(kind))
            .cloned();
        let own = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == message.author.id);
        let removable = own && (message.attachments.len() > 1 || !message.content.is_empty());
        let card = div()
            .parity_with_border("attachment-file-card", 1.)
            .w_full()
            .p(px(16.))
            .rounded(px(super::theme_radii().sm_or(8.)))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color(super::settings::client_theme::card_fill()))
            // CSS keeps a box's shadow out of the box; here it is painted under it too, and would darken the
            // see-through fill of a colour theme.
            .when(super::settings::client_theme::active().is_none(), |card| {
                card.shadow(vec![super::hover_bar::popover_shadow(0.)])
            })
            .flex()
            .items_center()
            .child(
                div()
                    .parity("attachment-file-icon")
                    .w(px(30.))
                    .h(px(40.))
                    .flex_none()
                    .mr(px(8.))
                    .when_some(art, |this, art| this.child(img(art).size_full())),
            )
            .child(
                div()
                    .parity("attachment-file-inner")
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        self.middle_click_link(
                            div().id(SharedString::from(format!(
                                "file-card-name-{}",
                                attachment.id
                            ))),
                            attachment.url.as_str(),
                            name.as_str(),
                            cx,
                        )
                            .parity("attachment-file-name")
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(color("--text-link"))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.download_attachment(&name_click, cx);
                            }))
                            .on_mouse_up(
                                MouseButton::Right,
                                cx.listener(move |this, event: &gpui::MouseUpEvent, _, _| {
                                    this.menu_hit = Some((
                                        event.position,
                                        super::menu::Hit::Link {
                                            url: hit_url.clone(),
                                            label: hit_label.clone(),
                                        },
                                    ));
                                }),
                            )
                            .child(name),
                    )
                    .child(
                        div()
                            .parity("attachment-file-size")
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(color("--text-muted"))
                            .child(super::components::humanize_filesize(attachment.size)),
                    ),
            );
        // Not in the pinned client: ZipPreview's row under a `.zip` file (`flex-wrap`, a full-width row after the name;
        // `plugin_hooks/zip_preview.rs`).
        let card = match self.zip_preview_inline(message.id, attachment, cx) {
            Some(row) => card.flex_wrap().child(row),
            None => card,
        };
        let button = |id: &'static str, glyph: &'static str| {
            div()
                .id((id, attachment.id))
                .flex()
                .p(px(6.))
                .cursor_pointer()
                .text_color(color("--interactive-text-default"))
                .hover(|style| {
                    style
                        .bg(color("--interactive-background-hover"))
                        .text_color(color("--interactive-text-hover"))
                })
                .active(|style| {
                    style
                        .bg(color("--interactive-background-active"))
                        .text_color(color("--interactive-text-active"))
                })
                .child(
                    gpui::svg()
                        .path(format!("icons/{glyph}.svg"))
                        .size(px(20.))
                        .flex_none(),
                )
        };
        let mut buttons = div()
            .id(("file-buttons", attachment.id))
            .parity("attachment-file-buttons")
            .absolute()
            .top(px(-8.))
            .right(px(-8.))
            .rounded(px(crate::ui::theme_radius(5.)))
            .overflow_hidden()
            .flex()
            .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
            .shadow(vec![gpui::BoxShadow {
                color: color("--background-base-lower").into(),
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(1.),
                inset: false,
            }])
            .opacity(
                if super::plugin_hooks::equi_tweaks::restore_file_download_button() {
                    1.
                } else {
                    0.
                },
            )
            .group_hover(group.clone(), |style| style.opacity(1.))
            .hover(|style| style.opacity(1.));
        if own {
            let (message, edit_attachment) = (message.clone(), attachment.clone());
            let target =
                button("file-edit", "clips_pencil").on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_modify_sent(&message, &edit_attachment, cx);
                }));
            buttons = buttons.child(self.with_tip(
                format!("file-edit-tip-{}", attachment.id),
                Tip::text(dc_intl::tr("Modify Attachment"), Side::Top),
                target,
                cx,
            ));
        }
        if removable {
            let (message, remove_attachment) = (message.clone(), attachment.clone());
            let target = button("file-remove", "clips_trash").on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_remove_sent(&message, &remove_attachment, cx);
                },
            ));
            buttons = buttons.child(self.with_tip(
                format!("file-remove-tip-{}", attachment.id),
                Tip::text(dc_intl::tr("Remove Message Attachment"), Side::Top),
                target,
                cx,
            ));
        }
        let download = attachment.clone();
        let target = button("file-download", "lb_download")
            .parity("attachment-file-download")
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.download_attachment(&download, cx);
            }));
        buttons = buttons.child(self.with_tip(
            format!("file-download-tip-{}", attachment.id),
            Tip::text(dc_intl::tr("Download"), Side::Top),
            target,
            cx,
        ));
        div()
            .id(group.clone())
            .group(group.clone())
            .relative()
            .w(px(432.))
            .max_w_full()
            .child(card)
            .children(self.favorite_anything_star(
                format!("file-fav-any-{}", attachment.id),
                group,
                attachment,
                cx,
            ))
            .child(buttons)
            .into_any_element()
    }

    /// `nonVisualMediaItemContainer_idVBIj`: 8px under the pictures, each item as wide as it needs.
    pub(super) fn files(&self, message: &Message, cx: &mut Context<Self>) -> Option<AnyElement> {
        // A message still uploading (or failed) shows the cards of its uploads.
        if let Some(placeholder) = self.upload_placeholder(message, cx) {
            return Some(placeholder);
        }
        let cards: Vec<AnyElement> = message
            .attachments
            .iter()
            // FakeNitro's `filterAttachments`: a GIF named after a known sticker is drawn as that sticker.
            .filter(|attachment| {
                !super::plugin_hooks::fake_nitro::hides_attachment(attachment, &self.stores)
            })
            .filter_map(|attachment| match kind(attachment) {
                // A voice message draws its player in place of a card (`renderAudioComponent`, module 679636).
                Kind::Audio if message.is_voice_message() => {
                    Some(self.voice_pill(message, attachment, cx))
                }
                Kind::Image | Kind::Video if self.pref_on("chat_inline_media_uploads", true) => {
                    None
                }
                Kind::Image | Kind::Video => Some(self.file_card(message, attachment, cx)),
                Kind::Plaintext => Some(self.plaintext_card(attachment, cx)),
                Kind::Audio => Some(self.audio_card(message, attachment, cx)),
                Kind::Other => Some(self.file_card(message, attachment, cx)),
            })
            .map(|card| div().flex().child(card).into_any_element())
            .collect();
        (!cards.is_empty()).then(|| {
            div()
                .mt(px(8.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(cards)
                .into_any_element()
        })
    }
}

#[cfg(feature = "capture")]
impl Root {
    pub(crate) fn script_file_card(&mut self, variant: &str, cx: &mut Context<Self>) -> String {
        if !crate::inert::on() {
            return "file-card requires inert capture".into();
        }
        self.capture_upload_card = None;
        if variant == "off" {
            self.capture_file_card = None;
        } else {
            let (filename, title) = match variant {
                "archive" => ("reference-package.zip", None),
                "unknown" => ("reference-package.apk", None),
                "title" => ("reference-package.tar.gz", Some("Renamed package")),
                _ => return "unknown file-card fixture".into(),
            };
            self.capture_file_card = Message::from_value(&serde_json::json!({
                "id": "100000000000000011", "channel_id": "1568692565136375900",
                "type": 0, "content": "", "timestamp": "2026-11-15T12:00:00Z",
                "author": {"id": "100000000000000001", "username": "Reference"},
                "attachments": [{"id": "100000000000000010", "filename": filename,
                    "title": title, "size": 75497472,
                    "url": "https://example.invalid/reference-package.zip"}],
            }));
            if let Some(message) = &self.capture_file_card {
                for (key, url) in wanted(message) {
                    self.request_image(key, url);
                }
            }
        }
        cx.notify();
        format!("{variant}; local fixture only")
    }

    pub(super) fn capture_file_card_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.capture_file_card.as_ref()?;
        let attachment = message.attachments.first()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(color("--background-scrim"))
                .child(
                    div()
                        .absolute()
                        .left(px(400.))
                        .top(px(240.))
                        .child(self.file_card(message, attachment, cx)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, file_language, format_size, kind, renders_markdown, wanted};

    #[test]
    fn markdown_files_render_until_turned_off() {
        assert_eq!(file_language(None, "notes.md"), "md");
        assert_eq!(file_language(Some("rust"), "notes.md"), "rust");
        assert!(renders_markdown("md", true));
        assert!(renders_markdown("markdown", true));
        assert!(!renders_markdown("md", false));
        assert!(!renders_markdown("txt", true));
    }
    use dc_state::Attachment;

    fn named(name: &str) -> Attachment {
        Attachment {
            id: 1,
            filename: name.to_owned(),
            title: None,
            url: String::new(),
            proxy_url: String::new(),
            content_type: None,
            width: None,
            height: None,
            size: 25,
            flags: 0,
            description: None,
            duration_secs: None,
            waveform: None,
            ..Attachment::default()
        }
    }

    #[test]
    fn kinds_follow_the_classifier() {
        assert_eq!(kind(&named("notes.txt")), Kind::Plaintext);
        assert_eq!(kind(&named("main.rs")), Kind::Plaintext);
        assert_eq!(kind(&named("song.MP3")), Kind::Audio);
        assert_eq!(kind(&named("pack.zip")), Kind::Other);

        let mut clip = named("clip.mp4");
        assert_eq!(kind(&clip), Kind::Other);
        clip.proxy_url = "https://cdn.example/clip.mp4".to_owned();
        clip.width = Some(1280);
        clip.height = Some(720);
        assert_eq!(kind(&clip), Kind::Video);
    }

    #[test]
    fn sizes_round_up_in_decimal_units() {
        assert_eq!(format_size(25), "1 KB");
        assert_eq!(format_size(999_999), "1,000 KB");
        assert_eq!(format_size(1_500_000), "2 MB");
        assert_eq!(format_size(2_340_000_000), "2.3 GB");
    }

    #[test]
    fn file_art_is_requested_through_the_shared_message_asset_path() {
        let mut message = dc_state::Message::from_value(&serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "",
            "timestamp": "2026-11-15T12:00:00Z",
            "author": {"id": "3", "username": "Reference"},
        }))
        .expect("message");
        message.attachments = vec![
            named("archive.zip"),
            named("installer.apk"),
            named("notes.txt"),
        ];
        let assets = wanted(&message);
        assert_eq!(
            assets[0],
            (
                "filekind:archive".to_owned(),
                format!(
                    "{}/assets/f89b66e97ea52ba7.svg",
                    dc_proto::pin::WEBAPP_ORIGIN
                ),
            )
        );
        assert_eq!(assets[1].0, "filekind:unknown");
        assert_eq!(assets[2].0, "text:1");
        message.attachments[0].title = Some("Renamed archive".into());
        assert_eq!(wanted(&message)[0], assets[0]);
    }
}

/// The preview of a text file someone sends into the open chat.
#[cfg(all(test, feature = "capture"))]
mod preview_tests {
    use super::super::Root;
    use super::super::image_retry::{Failure, MAX_RETRIES, now_ms};
    use crate::net::{Request, RequestQueue, Update, request_channel};
    use gpui::{Entity, VisualTestContext, px, size};
    use serde_json::json;

    const KEY: &str = "text:77";

    /// The open DM with a JSON file of the account's own just sent into it, and what was asked for.
    fn with_file(test: impl FnOnce(&Entity<Root>, &mut RequestQueue, &mut VisualTestContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                cx.simulate_resize(size(px(1280.), px(720.)));
                root.update(cx, |root, cx| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "1", "username": "me"},
                            "guilds": [],
                            "private_channels": [
                                {"id": "41", "type": 1, "recipients": [{"id": "4", "username": "a"}]}
                            ]
                        }),
                    );
                    root.ready = true;
                    root.select_home(Some(41));
                    root.update(Update::Messages { channel: 41, page: json!([]), started_ms: 0 }, cx);
                    root.update(
                        Update::Dispatch {
                            name: "MESSAGE_CREATE".into(),
                            data: json!({
                                "id": "1400000000000000000", "channel_id": "41", "type": 0, "content": "",
                                "author": {"id": "1", "username": "me"},
                                "timestamp": "2026-12-22T12:48:00Z",
                                "attachments": [{
                                    "id": "77", "filename": "plugins.json", "size": 47_800,
                                    "content_type": "application/json; charset=utf-8",
                                    "url": "https://cdn.discordapp.com/attachments/41/77/plugins.json?ex=1&is=2&hm=3",
                                }],
                            }),
                        },
                        cx,
                    );
                });
                cx.run_until_parked();
                test(&root, &mut queue, cx);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn asked(queue: &mut RequestQueue) -> usize {
        std::iter::from_fn(|| queue.try_recv())
            .filter(|request| matches!(request, Request::Image { key, .. } if key == KEY))
            .count()
    }

    #[test]
    fn a_sent_text_file_is_asked_for_once_and_kept() {
        with_file(|root, queue, cx| {
            assert_eq!(asked(queue), 1);
            root.update(cx, |root, cx| {
                let bytes = b"{\n  \"plugins\": {}\n}".to_vec();
                root.update(Update::Image { key: KEY.into(), bytes, source: None }, cx);
                root.request_images();
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(asked(queue), 0);
            root.read_with(cx, |root, _| {
                assert!(root.texts[KEY].starts_with("{\n"));
                let first_line = (77, crate::inline::FILE_PREVIEW_BLOCK_OFFSET);
                assert!(root.selection.borrow().drawn_bounds(first_line).is_some(), "the card shows it");
            });
        });
    }

    /// The chevron opens a longer file in its card, up to 100 lines, and closes it again.
    #[test]
    fn a_text_file_opens_in_its_card() {
        with_file(|root, _, cx| {
            let line = |index: u32| (77, crate::inline::FILE_PREVIEW_BLOCK_OFFSET + index);
            let load = |root: &gpui::Entity<Root>, lines: usize, cx: &mut gpui::VisualTestContext| {
                let text: Vec<String> = (0..lines).map(|line| format!("line {line}")).collect();
                root.update(cx, |root, cx| {
                    root.update(Update::Image { key: KEY.into(), bytes: text.join("\n").into_bytes(), source: None }, cx);
                    cx.notify();
                });
                cx.run_until_parked();
            };
            let button = |root: &gpui::Entity<Root>, cx: &mut gpui::VisualTestContext| {
                root.read_with(cx, |root, _| root.tip_anchors.borrow().get("file-open-77").copied())
            };
            load(root, 6, cx);
            assert!(button(root, cx).is_none(), "six lines fit");
            load(root, 120, cx);
            let at = button(root, cx).expect("a longer file has the chevron").center();
            root.read_with(cx, |root, _| {
                assert!(root.selection.borrow().drawn_bounds(line(6)).is_none());
            });
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.file_opened.contains_key(&77));
                let selection = root.selection.borrow();
                assert!(selection.drawn_bounds(line(6)).is_some());
                assert!(selection.drawn_bounds(line(60)).is_none(), "only what is in view is drawn");
            });
            let scroll = root.read_with(cx, |root, _| root.file_opened[&77].clone());
            assert_eq!(scroll.bounds().size.height, px(super::OPENED_HEIGHT - 2.));
            // A hundred lines, one with how many are left, and 8 above and below; the margin above does not count.
            let height = 101. * super::super::file_text::LINE_HEIGHT + 16.;
            assert_eq!(scroll.max_offset().y, px(height) - scroll.bounds().size.height);
            let go = |y: gpui::Pixels, cx: &mut gpui::VisualTestContext| {
                scroll.set_offset(gpui::point(px(0.), y));
                // What the frame before last drew is forgotten.
                for _ in 0..2 {
                    root.update(cx, |_, cx| cx.notify());
                    cx.run_until_parked();
                }
            };
            go(-scroll.max_offset().y, cx);
            root.read_with(cx, |root, _| {
                let selection = root.selection.borrow();
                assert_eq!(selection.drawn_lines(line(99)).unwrap(), ["line 99"]);
                assert!(selection.drawn_bounds(line(100)).is_some());
                assert!(selection.drawn_bounds(line(101)).is_none());
                assert!(selection.drawn_bounds(line(6)).is_none());
            });
            go(px(0.), cx);
            // The wheel over the open text moves the text.
            cx.simulate_event(gpui::ScrollEvent {
                position: scroll.bounds().center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-100.))),
                ..Default::default()
            });
            cx.run_until_parked();
            assert!(scroll.offset().y < px(0.), "{:?}", scroll.offset());
            // And only the text: back up, where the chat has something above it to show too.
            let chat = root.read_with(cx, |root, _| root.list.clone());
            assert!(chat.max_offset_for_scrollbar().y > px(100.));
            let place = chat.scroll_px_offset_for_scrollbar();
            assert!(place.y < px(-60.), "{place:?}");
            let turn = |by: f32, cx: &mut gpui::VisualTestContext| {
                cx.simulate_event(gpui::ScrollEvent {
                    position: scroll.bounds().center(),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(by))),
                    ..Default::default()
                });
                cx.run_until_parked();
            };
            turn(60., cx);
            assert_eq!(scroll.offset().y, px(-40.));
            assert_eq!(chat.scroll_px_offset_for_scrollbar(), place);
            // The rest of a turn that brought it to its start stays with it.
            turn(60., cx);
            turn(60., cx);
            assert_eq!(scroll.offset().y, px(0.));
            assert_eq!(chat.scroll_px_offset_for_scrollbar(), place);
            std::thread::sleep(std::time::Duration::from_millis(550));
            turn(60., cx);
            assert_ne!(chat.scroll_px_offset_for_scrollbar(), place, "a new turn moves the chat");
            let at = button(root, cx).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| assert!(root.file_opened.is_empty()));
        });
    }

    /// The chevron counts lines alone (`v=i||E<x`), also when the preview leaves part of the file out.
    #[test]
    fn a_long_file_of_few_lines_has_no_chevron() {
        with_file(|root, _, cx| {
            let bytes = [b"one\ntwo\n".to_vec(), vec![b'a'; 60_000]].concat();
            root.update(cx, |root, cx| {
                root.update(Update::Image { key: KEY.into(), bytes, source: None }, cx);
                cx.notify();
            });
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.text_bytes_left[KEY] > 0);
                assert!(root.tip_anchors.borrow().get("file-open-77").is_none());
            });
        });
    }

    /// The wheel stays with what it began on, the file or the chat, until it rests or turns again elsewhere.
    #[test]
    fn a_wheel_turn_stays_where_it_began() {
        with_file(|root, _, cx| {
            root.update(cx, |root, cx| {
                let bytes = "a line\n".repeat(120).into_bytes();
                root.update(Update::Image { key: KEY.into(), bytes, source: None }, cx);
                root.file_opened.insert(77, gpui::ScrollHandle::new());
                cx.notify();
            });
            cx.run_until_parked();
            let (file, chat) =
                root.read_with(cx, |root, _| (root.file_opened[&77].clone(), root.list.clone()));
            let on = file.bounds().center();
            // Beside the file, under the avatar.
            let off = gpui::point(file.bounds().left() - px(20.), on.y);
            assert!(chat.viewport_bounds().contains(&off) && !file.bounds().contains(&off));
            let turn = |at, by: f32, cx: &mut VisualTestContext| {
                let before = (file.offset().y, chat.scroll_px_offset_for_scrollbar().y);
                cx.simulate_event(gpui::ScrollEvent {
                    position: at,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(by))),
                    ..Default::default()
                });
                cx.run_until_parked();
                let after = (file.offset().y, chat.scroll_px_offset_for_scrollbar().y);
                (after.0 - before.0, after.1 - before.1)
            };
            let still = px(0.);
            let above = chat.scroll_px_offset_for_scrollbar().y;
            assert!(above < px(-60.), "the chat has room to scroll up: {above:?}");
            assert_eq!(turn(on, -100., cx), (px(-100.), still));
            assert_eq!(turn(off, -60., cx), (px(-60.), still), "the pointer has left the file");
            assert_eq!(turn(off, 200., cx), (px(160.), still), "to its start and no further");
            // Another notch, a small one, away from where the turn began.
            cx.simulate_event(gpui::ScrollEvent {
                position: off,
                delta: gpui::ScrollDelta::Lines(gpui::point(0., 0.3)),
                ..Default::default()
            });
            let (of_file, of_chat) = turn(off, 40., cx);
            assert!(of_file == still && of_chat > still, "{of_chat:?} from {above:?}");
            // That turn is the chat's, also when the file comes under the pointer.
            let (of_file, of_chat) = turn(on, -20., cx);
            assert!(of_file == still && of_chat < still, "{of_chat:?}");
            std::thread::sleep(std::time::Duration::from_millis(550));
            assert_eq!(turn(on, -30., cx), (px(-30.), still));
        });
    }

    /// A download that gave up rests; the empty card asks again once the network works, with nobody touching the chat.
    #[test]
    fn a_text_file_that_failed_to_load_is_asked_for_again() {
        with_file(|root, queue, cx| {
            assert_eq!(asked(queue), 1);
            root.update(cx, |root, cx| {
                let retries = &mut root.images.retries;
                for _ in 0..MAX_RETRIES {
                    retries.failed(KEY, Failure::Transient, now_ms(), 0.);
                    retries.resend(KEY).unwrap();
                }
                let failure = Failure::Transient;
                root.update(Update::ImageFailed { key: KEY.into(), failure, source: None }, cx);
                assert!(root.image_has_failed(KEY));
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(asked(queue), 0, "it rests");
            root.update(cx, |root, cx| {
                root.images.retries.online(now_ms() + 1);
                cx.notify();
            });
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(asked(queue), 1);
        });
    }
}
