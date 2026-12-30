//! The files a form asks for (`eY` in module 713235): a box that takes them from the file dialog or a drop, the files
//! it holds, and what they say in the submit.
//!
//! The files of every field of the form go up together, in the order they were given; a field answers with the places
//! of its own among them (`FILE_UPLOAD` in module 969508).

use super::super::upload_error::UploadError;
use super::super::{plugin_hooks, tooltip, uploads};
use super::*;
use dc_state::components::FileUpload;
use gpui::{ExternalPaths, ObjectFit, PathPromptOptions, img};
use std::path::PathBuf;

/// How long the files may take to go up (`2 * MINUTE` in module 750128).
pub(super) const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// A file of a field. `serial` counts the files given to the form.
pub(in crate::ui) struct FormFile {
    pub serial: u64,
    pub file: uploads::Pending,
}

/// The files a field holds; `None` for another kind of field, and before the first file.
fn held(field: &Field) -> Option<&Vec<FormFile>> {
    match &field.input {
        Input::Files { files, .. } => files.as_ref(),
        _ => None,
    }
}

/// Every file of the form, in the order they were given.
fn in_order(fields: &[Field]) -> Vec<&FormFile> {
    let mut files: Vec<&FormFile> = fields.iter().filter_map(held).flatten().collect();
    files.sort_by_key(|file| file.serial);
    files
}

/// What the form uploads.
pub(super) fn form_uploads(fields: &[Field]) -> Vec<crate::net::Upload> {
    in_order(fields)
        .into_iter()
        .map(|file| file.file.to_upload())
        .collect()
}

/// The answer of a file field: the places of its files among the form's, `null` when it never held one.
pub(super) fn places(fields: &[Field], field: &Field) -> Value {
    let order: Vec<u64> = in_order(fields).iter().map(|file| file.serial).collect();
    json!(held(field).map(|files| {
        files
            .iter()
            .filter_map(|file| order.iter().position(|serial| *serial == file.serial))
            .collect::<Vec<_>>()
    }))
}

/// Why this many files do not validate (`eJEUvD`, `pmAt62`, `dy6viJ`; module 911408).
pub(super) fn files_error(count: u64, required: bool, upload: &FileUpload) -> Option<String> {
    if count == 0 {
        return required.then(|| REQUIRED.to_owned());
    }
    if let Some(min) = upload.min_values.filter(|min| count < *min) {
        return Some(dc_intl::t!("pmAt62", minValues = min));
    }
    upload
        .max_values
        .filter(|max| count > *max)
        .map(|max| dc_intl::t!("dy6viJ", maxValues = max))
}

/// The line under "Drop file(s) here or browse" (`fw` in module 257249).
fn hint(upload: &FileUpload, max_size: String) -> String {
    let min = upload.min_values.unwrap_or(0);
    let max = upload.max_values.unwrap_or(0);
    match uploads::file_types_text(&upload.file_types) {
        Some(types) if min <= 1 => {
            dc_intl::t!(
                "QLrHJG",
                maxValues = max,
                types = types,
                maxSize = max_size
            )
        }
        Some(types) if min == max => {
            dc_intl::t!(
                "Xp4xMV",
                minValues = min,
                types = types,
                maxSize = max_size
            )
        }
        Some(types) => dc_intl::t!(
            "05AyNA",
            minValues = min,
            maxValues = max,
            types = types,
            maxSize = max_size
        ),
        None if min > 1 && min == max => {
            dc_intl::t!("SAr31z", minValues = min, maxSize = max_size)
        }
        None if min > 1 => {
            dc_intl::t!(
                "ZG+3Ck",
                minValues = min,
                maxValues = max,
                maxSize = max_size
            )
        }
        None => dc_intl::t!("tyxwW1", maxValues = max, maxSize = max_size),
    }
}

impl Root {
    /// The previews of the form's files, for the pictures that are read after a file is there.
    pub(in crate::ui) fn form_files_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut uploads::Pending> {
        self.interaction_ui
            .form
            .iter_mut()
            .flat_map(|form| &mut form.fields)
            .filter_map(|field| match &mut field.input {
                Input::Files { files, .. } => files.as_mut(),
                _ => None,
            })
            .flatten()
            .map(|file| &mut file.file)
    }

    /// The channel's server, whose features raise the size a file may have.
    fn form_guild(&self) -> Option<Id> {
        let modal = self.stores.interactions.modal.as_ref()?;
        self.guild_of_channel(modal.channel_id)
    }

    /// Files given to a field: all of them join it, or none (too many, too large or of another type, in this order).
    pub(in crate::ui) fn add_form_files(
        &mut self,
        id: &str,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.refuse_dropped_folder(&paths, cx) {
            return;
        }
        let known = self.interaction_ui.form.as_ref().and_then(|form| {
            let field = form.fields.iter().find(|field| field.id == id)?;
            match &field.input {
                Input::Files { upload, files } => {
                    Some((upload.clone(), files.as_ref().map_or(0, Vec::len)))
                }
                _ => None,
            }
        });
        let Some((upload, count)) = known else {
            return;
        };
        cx.notify();
        // Not in the pinned client: AutoZipper packs listed extensions and dropped folders.
        let paths = plugin_hooks::auto_zipper::prepare_paths(paths);
        if let Some(max) = upload
            .max_values
            .filter(|max| (count + paths.len()) as u64 > *max)
        {
            self.upload_error = Some(UploadError::Plain {
                title: dc_intl::t("wOr6hB"),
                help: dc_intl::t!("dy6viJ", maxValues = max),
            });
            return;
        }
        // An empty file is not refused here: it fails when it goes up.
        let mut sizes = uploads::file_sizes(&paths);
        sizes.retain(|size| *size > 0);
        if self.refuse_upload_for(&sizes, 0, self.form_guild()) {
            return;
        }
        let allowed = |path: &PathBuf| {
            path.file_name().is_some_and(|name| {
                uploads::file_type_allowed(&upload.file_types, &name.to_string_lossy())
            })
        };
        if !paths.iter().all(allowed) {
            self.upload_error = Some(UploadError::Plain {
                title: dc_intl::t("azO1Pe"),
                help: dc_intl::t!(
                    "5U9LSo",
                    types = uploads::file_types_text(&upload.file_types).unwrap_or_default()
                ),
            });
            return;
        }
        let (built, unfinished) = self.build_pending_batch(paths);
        let Some(form) = self.interaction_ui.form.as_mut() else {
            return;
        };
        let first = form.given_files;
        form.given_files += built.len() as u64;
        self.modal_answer(
            id,
            |input| {
                if let Input::Files { files, .. } = input {
                    files
                        .get_or_insert_default()
                        .extend((first..).zip(built).map(|(serial, file)| FormFile {
                            serial,
                            file,
                        }));
                }
            },
            cx,
        );
        self.spawn_previews(unfinished, self.channel, cx);
    }

    fn remove_form_file(&mut self, id: &str, serial: u64, cx: &mut Context<Self>) {
        self.modal_answer(
            id,
            |input| {
                if let Input::Files {
                    files: Some(files), ..
                } = input
                {
                    files.retain(|file| file.serial != serial);
                }
            },
            cx,
        );
    }

    /// "browse": the file dialog. An answer for a form that is gone is dropped.
    pub(super) fn pick_form_files_with(
        &mut self,
        id: &str,
        open: impl FnOnce(
            PathPromptOptions,
            Vec<(String, String)>,
            &gpui::App,
        )
            -> tokio::sync::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>,
        cx: &mut Context<Self>,
    ) {
        let asked = |this: &Self| {
            let modal = this.stores.interactions.modal.as_ref();
            modal.map(|modal| modal.interaction_id)
        };
        let form = asked(self);
        let upload = self.interaction_ui.form.as_ref().and_then(|form| {
            let field = form.fields.iter().find(|field| field.id == id)?;
            match &field.input {
                Input::Files { upload, .. } => Some(upload),
                _ => None,
            }
        });
        let Some(upload) = upload else {
            return;
        };
        let picked = open(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: upload.max_values.is_some_and(|max| max > 1),
                prompt: None,
            },
            uploads::file_type_filters(&upload.file_types),
            cx,
        );
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| {
                    if asked(this) == form {
                        this.add_form_files(&id, paths, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The box of a file field (`container_Q_Lllm`), or the one file of a field that takes one.
    pub(super) fn modal_files(
        &self,
        id: &str,
        upload: &FileUpload,
        files: &[FormFile],
        error: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let ([file], Some(1)) = (files, upload.max_values) {
            return self
                .modal_file(id, file, true, window, cx)
                .into_any_element();
        }
        let density = self.ui_density();
        let (space_xs, space_sm) = (density.space_xs(), density.space_sm());
        let selector = format!("modal-files-{id}");
        let group = SharedString::from(selector.clone());
        let dropped = id.to_owned();
        let full = upload
            .max_values
            .is_some_and(|max| files.len() as u64 >= max);
        let mut rows: Vec<AnyElement> = Vec::new();
        for pair in files.chunks(2) {
            let mut row = div().flex().gap(px(space_xs));
            for file in pair {
                row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .child(self.modal_file(id, file, false, window, cx)),
                );
            }
            rows.push(
                row.when(pair.len() == 1, |row| row.child(div().flex_1()))
                    .into_any_element(),
            );
        }
        div()
            .id(group.clone())
            .debug_selector(move || selector)
            .group(group.clone())
            .rounded(px(8.))
            .border_1()
            .border_color(color(if error {
                "--border-feedback-critical"
            } else {
                "--input-border-default"
            }))
            .bg(color("--input-background-default"))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.bg(color("--background-surface-highest"))
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.add_form_files(&dropped, paths.paths().to_vec(), cx);
            }))
            .child(
                div()
                    .my(px(density.space_xl()))
                    .mx(px(space_sm))
                    .relative()
                    .map(|this| {
                        if full {
                            return this.child(
                                files_line(space_xs)
                                    .child(icon("circle_check", 20., "--icon-strong"))
                                    .child(line(16., 20., "--text-strong").child(dc_intl::t("0PhgpK")))
                                    .child(line(12., 16., "--text-muted").child(dc_intl::t("HYg2Hn"))),
                            );
                        }
                        this.child(
                            files_line(space_xs)
                                .group_drag_over::<ExternalPaths>(group.clone(), |style| {
                                    style.invisible()
                                })
                                .child(icon("inbox_upload", 20., "--icon-strong"))
                                .child(self.browse_line(id, upload, window, cx))
                                .child(line(12., 16., "--text-muted").child(hint(
                                    upload,
                                    super::super::upload_error::file_size(
                                        self.upload_limit_for_guild(self.form_guild()),
                                    ),
                                ))),
                        )
                        .child(
                            files_line(space_xs)
                                .absolute()
                                .inset_0()
                                .invisible()
                                .group_drag_over::<ExternalPaths>(group, |style| style.visible())
                                .child(icon("inbox_upload", 20., "--icon-strong"))
                                .child(line(16., 20., "--text-strong").child(dc_intl::t("8OJlsH"))),
                        )
                    }),
            )
            .when(!rows.is_empty(), |this| {
                this.child(
                    div()
                        .m(px(space_sm))
                        .flex()
                        .flex_col()
                        .gap(px(space_xs))
                        .children(rows),
                )
            })
            .into_any_element()
    }

    /// "Drop file(s) here or browse" (`y68I8P`), of which "browse" opens the file dialog.
    fn browse_line(
        &self,
        id: &str,
        upload: &FileUpload,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let max = upload.max_values.unwrap_or(0);
        let mut text = line(16., 20., "--text-muted")
            .flex()
            .flex_wrap()
            .justify_center();
        for (run, tag) in dc_intl::format_runs("y68I8P", &[("maxValues", max.into())]) {
            if tag.is_none() {
                text = text.child(run);
                continue;
            }
            let key = format!("modal-browse-{id}");
            let (selector, picked) = (key.clone(), id.to_owned());
            let handle = self.stop(&key, cx);
            text = text.child(
                choice_stop(
                    div()
                        .id(SharedString::from(key))
                        .debug_selector(move || selector)
                        .relative()
                        .cursor_pointer()
                        .text_color(color("--text-link"))
                        .hover(|style| style.underline()),
                    &handle,
                    true,
                    self.keyboard_mode(),
                    window,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = super::super::native_dialog::open_paths_with;
                    this.pick_form_files_with(&picked, open, cx);
                }))
                .child(run),
            );
        }
        text
    }

    /// A file of a field (`file_Q_Lllm`): its picture or the art of its kind, its name, and Remove in the corner.
    /// `single` is the larger one of a field that takes one file.
    fn modal_file(
        &self,
        id: &str,
        held: &FormFile,
        single: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let density = self.ui_density();
        let FormFile { serial, file } = held;
        let serial = *serial;
        let key = format!("modal-file-{id}-{serial}");
        let group = SharedString::from(key.clone());
        let size = if single { 48. } else { 32. };
        let (text, height) = if single { (16., 20.) } else { (12., 16.) };
        let name = if file.name.is_empty() {
            dc_intl::t("ZMirp0").to_owned()
        } else {
            file.name.clone()
        };
        let thumbnail = match file.tile_picture() {
            Some((picture, natural)) => {
                let (shown, title) = (picture.clone(), name.clone());
                let picture_key = key.clone();
                img(picture)
                    .id("thumbnail")
                    .size(px(size))
                    .flex_none()
                    .rounded(px(4.))
                    .object_fit(ObjectFit::Cover)
                    // A click on a picture shows it (module 914905); a video has no such view.
                    .when(file.kind == "image", |this| {
                        this.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_local_picture(
                                    picture_key.clone(),
                                    shown.clone(),
                                    title.clone(),
                                    natural,
                                    cx,
                                );
                            }))
                    })
                    .into_any_element()
            }
            None => {
                let art = self.images.get(&uploads::kind_icon_key(file.kind)).cloned();
                // The art is 72 by 96.
                div()
                    .size(px(size))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .children(art.map(|art| img(art).w(px(size * 0.75)).h(px(size))))
                    .into_any_element()
            }
        };
        let remove_key = format!("modal-file-remove-{id}-{serial}");
        let remove_group = SharedString::from(remove_key.clone());
        let handle = self.stop(&remove_key, cx);
        let shown = handle.is_focused(window);
        let (removed, selector) = (id.to_owned(), remove_key.clone());
        let remove = choice_stop(
            div()
                .id(remove_group.clone())
                .debug_selector(move || selector)
                .group(remove_group.clone())
                .relative()
                .rounded(px(7.))
                .p(px(6.))
                .cursor_pointer()
                .aria_label(SharedString::from(dc_intl::t("N86XcP")))
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .active(|style| {
                    style
                        .pt(px(7.))
                        .pb(px(5.))
                        .bg(color("--interactive-background-active"))
                }),
            &handle,
            true,
            self.keyboard_mode(),
            window,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.remove_form_file(&removed, serial, cx)))
        .child(
            icon(
                "upload_remove",
                16.,
                "--control-critical-secondary-text-default",
            )
            .id("icon")
            .group_hover(remove_group.clone(), |style| {
                style.text_color(color("--control-critical-secondary-text-hover"))
            })
            .group_active(remove_group, |style| {
                style.text_color(color("--control-critical-secondary-text-active"))
            }),
        );
        div()
            .id(group.clone())
            .group(group.clone())
            .relative()
            .flex()
            .items_center()
            .gap(px(density.space_sm()))
            .p(px(density.space_xs()))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color(if single {
                "--background-surface-highest"
            } else {
                "--background-surface-higher"
            }))
            .child(thumbnail)
            .child(
                line(text, height, "--text-default")
                    .flex_1()
                    .min_w(px(0.))
                    .font_weight(FontWeight(500.))
                    .line_clamp(2)
                    .child(name),
            )
            // `miniPopover_Q_Lllm`: there while the pointer is on the file or the focus is in it.
            .child(
                div()
                    .id("remove")
                    .absolute()
                    .top(px(-7.))
                    .right(px(-7.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(color("--background-surface-high"))
                    .opacity(if shown { 1. } else { 0. })
                    .group_hover(group, |style| style.opacity(1.))
                    .hover(|style| style.opacity(1.))
                    .child(self.with_tip(
                        remove_key,
                        tooltip::Tip::text(dc_intl::t("N86XcP"), tooltip::Side::Top),
                        remove,
                        cx,
                    )),
            )
    }
}

/// `mainBody_Q_Lllm`: an icon over lines of text, centred.
fn files_line(gap: f32) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(gap))
}

fn line(size: f32, height: f32, token: &str) -> gpui::Div {
    div()
        .text_size(px(size))
        .line_height(px(height))
        .font_weight(FontWeight(400.))
        .text_color(color(token))
}
