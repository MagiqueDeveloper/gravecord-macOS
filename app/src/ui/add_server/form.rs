//! The form of a new server: its picture (module 356343 around the image input of 946274), its name and what is wrong
//! with them. The rail's dialog and a Student Hub's show module 424912's, a server template's shows 584265's.

use super::super::{Root, color, editor_style, icon, native_dialog, upload_error::UploadError};
use super::create::FormError;
use crate::editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, Context, Entity, Focusable as _, FontWeight, HighlightStyle, InteractiveText,
    IntoElement, SharedString, StyledText, Subscription, Window, div, img, prelude::*, px,
};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

const GUIDELINES: &str = "https://discord.com/guidelines";

pub(crate) struct GuildForm {
    /// Its number. The rail's dialog makes a new form each time it comes to its last step.
    pub id: u64,
    pub name: Entity<Editor>,
    /// The picked picture: its data URL (`icon` of the request) and what is drawn.
    pub icon: Option<(String, Arc<gpui::Image>)>,
    /// The file dialog is open or its file is being read.
    picking: bool,
    /// "Staff Only", which only a staff account sees.
    pub staff_only: bool,
    pub error: Option<FormError>,
    _events: Subscription,
}

/// `gA` of module 946274: the file types the image input takes.
const ICON_EXTENSIONS: [&str; 7] = ["jpg", "jpeg", "jfif", "png", "gif", "webp", "avif"];

/// `readAsDataURL` of the picked file (`p` of module 946274), with the type its extension names.
fn icon_data_url(extension: &str, bytes: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let mime = match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        _ => return None,
    };
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// The picked file's data URL and picture, once it decodes. What the file holds decides how it is drawn, not its
/// name. An avif has no decoder here, so it ends as a file that does not load.
fn read_icon(extension: &str, bytes: Vec<u8>) -> Option<(String, Arc<gpui::Image>)> {
    let format = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Jpeg => gpui::ImageFormat::Jpeg,
        image::ImageFormat::Png => gpui::ImageFormat::Png,
        image::ImageFormat::Gif => gpui::ImageFormat::Gif,
        image::ImageFormat::WebP => gpui::ImageFormat::Webp,
        _ => return None,
    };
    image::load_from_memory(&bytes).ok()?;
    let uri = icon_data_url(extension, &bytes)?;
    Some((uri, Arc::new(gpui::Image::from_bytes(format, bytes))))
}

/// A sentence with one link in it, laid out as one text so that it breaks between words in every language. The link is
/// the part under `tag`.
pub(super) fn sentence(
    id: &'static str,
    key: &str,
    values: &dc_intl::Args<'_>,
    tag: &str,
    weight: f32,
    cx: &Context<Root>,
    follow: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
) -> AnyElement {
    let mut text = String::new();
    let mut links: Vec<Range<usize>> = Vec::new();
    for (part, around) in dc_intl::format_runs(key, values) {
        let start = text.len();
        // The Turkish guidelines line puts literal `**` around its link.
        text.push_str(&part.replace("**", ""));
        if around.as_deref() == Some(tag) {
            links.push(start..text.len());
        }
    }
    let look = HighlightStyle {
        color: Some(color("--text-link").into()),
        font_weight: Some(FontWeight(weight)),
        ..HighlightStyle::default()
    };
    let styled =
        StyledText::new(text).with_highlights(links.iter().cloned().map(|range| (range, look)));
    let root = cx.weak_entity();
    InteractiveText::new(id, styled)
        .on_click(links, move |_, window, cx| {
            let _ = root.update(cx, |this, cx| follow(this, window, cx));
        })
        .into_any_element()
}

impl Root {
    /// An empty form with this name in it.
    pub(in crate::ui) fn guild_form(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> GuildForm {
        let id = self.next_guild_form();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(editor_style(), cx);
            editor.set_scrolling_single_line();
            // Enter sends the form, which reads the name from here.
            editor.set_keeps_text(true);
            editor.set_max_utf16(100);
            editor.set_text(name);
            editor
        });
        let events = cx.subscribe_in(
            &editor,
            window,
            move |this, _, event: &EditorEvent, window, cx| {
                match event {
                    EditorEvent::Submit(_) => this.guild_form_submit(id, window, cx),
                    EditorEvent::Cancel => this.close_guild_form(id),
                    EditorEvent::Edited => {}
                }
                cx.notify();
            },
        );
        GuildForm {
            id,
            name: editor,
            icon: None,
            picking: false,
            staff_only: self.staff_account(),
            error: None,
            _events: events,
        }
    }

    pub(super) fn staff_account(&self) -> bool {
        self.stores
            .current_user
            .as_ref()
            .is_some_and(|user| user.has_flag(dc_state::USER_FLAG_STAFF))
    }

    /// `getGuildNameSuggestion` (module 695184): "{name}'s server" in the app's language.
    pub(in crate::ui) fn guild_name_suggestion(&self) -> String {
        let name = self
            .stores
            .current_user
            .as_ref()
            .map(|user| self.concealed_display_name(user).0)
            .unwrap_or_default();
        if name.is_empty() {
            return name;
        }
        dc_intl::format("Y6Qfju", &[("username", name.as_str().into())])
    }

    fn guild_forms(&mut self) -> impl Iterator<Item = &mut GuildForm> {
        self.add_server
            .iter_mut()
            .map(|add| &mut add.form)
            .chain(self.template_accept.iter_mut().map(|modal| &mut modal.form))
            .chain(
                self.hub_add_server_modal
                    .iter_mut()
                    .map(|modal| &mut modal.form),
            )
    }

    /// The form with this number, while its dialog is open.
    pub(in crate::ui) fn guild_form_mut(&mut self, id: u64) -> Option<&mut GuildForm> {
        self.guild_forms().find(|form| form.id == id)
    }

    /// Enter in the name field.
    fn guild_form_submit(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .add_server
            .as_ref()
            .is_some_and(|add| add.form.id == id)
        {
            self.add_server_submit(window, cx);
        } else if self
            .template_accept
            .as_ref()
            .is_some_and(|modal| modal.form.id == id)
        {
            self.submit_template_accept(cx);
        } else {
            self.hub_new_guild_next(cx);
        }
    }

    fn close_guild_form(&mut self, id: u64) {
        self.add_server.take_if(|add| add.form.id == id);
        self.template_accept.take_if(|modal| modal.form.id == id);
        self.hub_add_server_modal
            .take_if(|modal| modal.form.id == id);
    }

    /// Whether the picture's file dialog may open for this form: not while one is open or its file is being read.
    pub(super) fn guild_icon_pick_starts(&mut self, form: u64) -> bool {
        self.guild_form_mut(form)
            .is_some_and(|form| !std::mem::replace(&mut form.picking, true))
    }

    /// The file dialog of the image input; the file is read and decoded off the UI thread.
    fn pick_guild_icon(&mut self, form: u64, cx: &mut Context<Self>) {
        if crate::storage::is_capture_run() {
            // A capture run never opens the dialog: `add-server-icon <path>` hands the file in.
            return;
        }
        if !self.guild_icon_pick_starts(form) {
            return;
        }
        let types: Vec<String> = ICON_EXTENSIONS
            .iter()
            .map(|extension| format!("*.{extension}"))
            .collect();
        let picked = native_dialog::open_paths_with(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            vec![(dc_intl::t("Sp2NF+").to_owned(), types.join(";"))],
            cx,
        );
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let _ = this.update(cx, |this, cx| match path {
                Some(path) => this.guild_icon_file(form, path, cx),
                None => {
                    if let Some(form) = this.guild_form_mut(form) {
                        form.picking = false;
                    }
                }
            });
        })
        .detach();
    }

    /// Reads the picked file in the background and shows it. One that does not load leaves the picture there was and
    /// says so. A form that was closed or left meanwhile gets nothing.
    pub(super) fn guild_icon_file(&mut self, form: u64, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let extension = path.extension()?.to_str()?.to_ascii_lowercase();
            if !ICON_EXTENSIONS.contains(&extension.as_str()) {
                return None;
            }
            read_icon(&extension, std::fs::read(&path).ok()?)
        });
        cx.spawn(async move |this, cx| {
            let picked = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(form) = this.guild_form_mut(form) else {
                    return;
                };
                form.picking = false;
                match picked {
                    Some(picked) => form.icon = Some(picked),
                    // `handleFileError`: "Oops, something went wrong...", "Unable to process image".
                    None => {
                        this.upload_error = Some(UploadError::Plain {
                            title: dc_intl::t("0egKg3"),
                            help: dc_intl::t("7PnXqu").to_owned(),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Capture harness: the file the open form's picture input would get.
    #[cfg(feature = "capture")]
    pub(crate) fn add_server_icon_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let open = self.guild_forms().next().map(|form| form.id);
        if let Some(form) = open {
            self.guild_icon_file(form, path, cx);
        }
    }

    /// Module 356343 (`iconContainer_YUKqn_`, 80px): the picked picture in an 80px circle on `--background-mod-normal`
    /// (`filledIcon_YUKqn_`), else the dashed ring with its camera and "+" badge and "Upload" (`uploadLabel_YUKqn_`:
    /// 44px from the top, centred, `body-xs/semibold`, the ring's own colour).
    fn guild_icon_control(&self, form: &GuildForm, cx: &mut Context<Self>) -> AnyElement {
        let id = form.id;
        div()
            .id("add-server-icon")
            .debug_selector(|| "add-server-icon".to_owned())
            .relative()
            .flex_none()
            .size(px(80.))
            .cursor_pointer()
            .map(|control| match &form.icon {
                Some((_, picture)) => control.child(
                    div()
                        .size(px(80.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(color("--background-mod-normal"))
                        // The `img` is sized to 80 by 80 with no `object-fit`: it fills the circle.
                        .child(
                            img(picture.clone())
                                .size(px(80.))
                                .rounded_full()
                                .object_fit(gpui::ObjectFit::Fill),
                        ),
                ),
                None => control
                    .child(img(super::row_icon("add_server_upload")).size(px(80.)))
                    .child(
                        div()
                            .absolute()
                            .top(px(44.))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(600.))
                            // The ring's `currentColor` (`--text-muted` in the measured frame).
                            .text_color(color("--text-muted"))
                            .child(dc_intl::t("3UB9ad")),
                    ),
            })
            .on_click(cx.listener(move |this, _, _, cx| this.pick_guild_icon(id, cx)))
            .into_any_element()
    }

    /// The form's parts from top to bottom, 16px apart. `label` names the field.
    pub(in crate::ui) fn guild_form_fields(
        &self,
        form: &GuildForm,
        label: &'static str,
        staff_switch: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, staff_only) = (form.id, form.staff_only);
        let name_error = form.error.as_ref().and_then(|error| error.name.clone());
        let message = form.error.as_ref().and_then(|error| error.message.clone());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_center()
                    .child(self.guild_icon_control(form, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(div().min_w_0().child(label))
                            .child(
                                div()
                                    .ml(px(4.))
                                    .text_color(color("--text-feedback-critical"))
                                    .child("*"),
                            ),
                    )
                    .child(self.field(form.name.clone(), name_error.is_some(), window, cx))
                    .children(name_error.map(|error| {
                        div()
                            .id("add-server-name-error")
                            .debug_selector(|| "add-server-name-error".to_owned())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("shop_circle_error", 16., "--text-feedback-critical"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-feedback-critical"))
                                    .child(error),
                            )
                    })),
            )
            .when(staff_switch && self.staff_account(), |fields| {
                fields.child(
                    div()
                        .id("add-server-staff-only")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_size(px(16.))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-strong"))
                                        .child(dc_intl::t("+gHUHA")),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .text_color(color("--text-subtle"))
                                        .child(dc_intl::t("edQ5va")),
                                ),
                        )
                        .child(super::super::create_channel::switch(staff_only))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = this.guild_form_mut(id) {
                                form.staff_only = !form.staff_only;
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .pb(px(4.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(color("--text-muted"))
                    .child(sentence(
                        "add-server-guidelines",
                        "2bprXx",
                        &[("guidelinesURL", GUIDELINES.into())],
                        "$link",
                        600.,
                        cx,
                        |this, _, cx| {
                            let label = dc_intl::format_runs(
                                "2bprXx",
                                &[("guidelinesURL", GUIDELINES.into())],
                            )
                            .into_iter()
                            .find(|(_, tag)| tag.as_deref() == Some("$link"))
                            .map(|(text, _)| text)
                            .unwrap_or_default();
                            this.follow_link(GUIDELINES, &label, cx);
                        },
                    )),
            )
            .children(message.map(|message| {
                div()
                    .id("add-server-error")
                    .debug_selector(|| "add-server-error".to_owned())
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(color("--text-feedback-critical"))
                    .child(message)
            }))
            .into_any_element()
    }

    /// The text field of these dialogs.
    pub(super) fn field(
        &self,
        editor: Entity<Editor>,
        has_error: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let focused = editor.read(cx).focus_handle(cx).is_focused(window);
        let bg = color(if has_error {
            "--input-background-error-default"
        } else {
            "--input-background-default"
        });
        let border = color(if has_error {
            "--input-border-error-default"
        } else if focused {
            "--input-border-active"
        } else {
            "--input-border-default"
        });
        div()
            .h(px(40.))
            .rounded(px(8.))
            .bg(bg)
            .when(focused, |box_| box_.border_2().px(px(11.)))
            .when(!focused, |box_| box_.border_1().px(px(12.)))
            .border_color(border)
            .when(!focused && !has_error, |box_| {
                box_.hover(|style| style.border_color(color("--input-border-hover")))
            })
            .flex()
            .items_center()
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(editor))
            .into_any_element()
    }

    /// The button that sends the form (module 657718): dimmed while it cannot be sent, three dots over its text and no
    /// clicks while `loading`.
    pub(in crate::ui) fn create_guild_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        enabled: bool,
        loading: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
    ) -> AnyElement {
        let ready = enabled && !loading;
        let label: SharedString = label.into();
        div()
            .id(id)
            .debug_selector(|| id.to_owned())
            .relative()
            .flex_none()
            .min_w(px(100.))
            .px(px(15.))
            .h(px(40.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::rgba(0xffffff14))
            .bg(color("--control-primary-background-default"))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--control-primary-text-default"))
            .when(!enabled && !loading, |button| button.opacity(0.5))
            .child(
                div()
                    .when(loading, |label| label.opacity(0.))
                    .child(label),
            )
            .when(loading, |button| {
                button.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(super::super::components::dots(
                            id,
                            "--control-primary-text-default",
                        )),
                )
            })
            .when(ready, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--control-primary-background-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 3)
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn a_file_becomes_the_data_url_of_its_extension() {
        assert_eq!(
            icon_data_url("PNG", &[1, 2, 3]).unwrap(),
            "data:image/png;base64,AQID"
        );
        assert_eq!(
            icon_data_url("jfif", &[0]).unwrap(),
            "data:image/jpeg;base64,AA=="
        );
        assert_eq!(
            icon_data_url("avif", &[0]).unwrap(),
            "data:image/avif;base64,AA=="
        );
        assert!(icon_data_url("bmp", &[0]).is_none());
        assert_eq!(dc_intl::t("3UB9ad"), "Upload");
        for key in ["Sp2NF+", "0egKg3", "7PnXqu", "2bprXx", "edQ5va", "aTVNes"] {
            assert!(dc_intl::has_key(key), "{key}");
        }
    }

    /// A png named .jpg is drawn as the png it is; its data URL keeps the type of the name, as the official one does.
    #[test]
    fn a_picture_is_drawn_by_what_it_holds() {
        let png = picture(image::ImageFormat::Png);
        let (uri, drawn) = read_icon("jpg", png.clone()).unwrap();
        assert!(uri.starts_with("data:image/jpeg;base64,iVBOR"), "{uri}");
        assert_eq!(drawn.format(), gpui::ImageFormat::Png);
        let (uri, drawn) = read_icon("jfif", picture(image::ImageFormat::Jpeg)).unwrap();
        assert!(uri.starts_with("data:image/jpeg;base64,/9j/"), "{uri}");
        assert_eq!(drawn.format(), gpui::ImageFormat::Jpeg);
        assert!(read_icon("gif", picture(image::ImageFormat::Gif)).is_some());
        assert!(read_icon("webp", picture(image::ImageFormat::WebP)).is_some());
        assert!(read_icon("png", b"not a picture".to_vec()).is_none());
        assert!(read_icon("png", png[..40].to_vec()).is_none(), "cut short");
    }
}
