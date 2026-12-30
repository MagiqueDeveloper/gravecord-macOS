//! The files of a command's `ATTACHMENT` options: which option gets a file, how it leaves again, and what the
//! interaction says about it.
//!
//! * `102077`: a card per file option. An empty one takes one file, from the file dialog or a drop, and checks its
//!   type; a filled one only offers Remove Attachment. Opening a command clears the message's own files.
//! * `738876`: the window takes no drop while a command is open.
//! * `84046`: a paste gives its first file to the active file option, else to the first one without a file, with no
//!   check of the type; anything else pasted with it is dropped.
//! * `545152`: a file option's value is its place in the interaction's attachments.
//! * `861382`: opening another channel ends the command.

use super::super::Root;
use super::super::upload_error::UploadError;
use super::super::uploads;
use super::{
    ATTACHMENT, Builtin, Filled, Opt, Pending, active_options, current_option, leaf_filled,
    missing_required,
};
use gpui::{Context, ExternalPaths, PathPromptOptions};
use serde_json::{Value, json};
use std::path::PathBuf;

/// `JZJQL2` of module 300541: what a required option without a value says when the command is sent.
const REQUIRED: &str = "JZJQL2";

/// Whether an option, or one of a sub-command's, takes a file.
fn takes_files(options: &[Opt]) -> bool {
    options
        .iter()
        .any(|option| option.kind == ATTACHMENT || takes_files(&option.options))
}

impl Pending {
    /// Where the options after the chosen sub-command start among the filled ones.
    fn leaf_start(&self) -> usize {
        self.filled.len() - leaf_filled(&self.filled).len()
    }

    /// How many of the filled options come before `option` in the command's own order.
    fn filled_before(&self, option: Option<&str>) -> usize {
        let options = active_options(&self.cmd, &self.filled);
        let order = |name: &str| options.iter().position(|known| known.name == name);
        let at = option.and_then(order).unwrap_or(options.len());
        leaf_filled(&self.filled)
            .iter()
            .take_while(|step| order(&step.opt.name).is_some_and(|known| known < at))
            .count()
    }

    /// Adds a filled option in the command's own order: a file can be given to a later option first.
    pub(super) fn place(&mut self, step: Filled) {
        let index = self.leaf_start() + self.filled_before(Some(&step.opt.name));
        self.filled.insert(index, step);
    }

    fn pass(&mut self, opt: Opt) {
        self.clear_filled(&opt.name);
        self.place(Filled {
            opt,
            value: Value::Null,
            shown: String::new(),
        });
    }

    /// Goes past the file options to the first one that text can fill (module 870748 never puts the text after a
    /// command's name in a file option). False when there is none.
    pub(super) fn pass_to_text_option(&mut self) -> bool {
        while let Some(opt) = current_option(&self.cmd, &self.filled) {
            if opt.kind != ATTACHMENT {
                return true;
            }
            self.pass(opt);
        }
        self.filled.clear();
        false
    }

    /// Keep the editable pill in sync when a file card moves the command forward.
    pub(super) fn focus_next_option(&mut self) {
        self.focused = current_option(&self.cmd, &self.filled)
            .filter(|_| !self.choosing_subcommand())
            .map(|opt| opt.name);
        if let Some(name) = self.focused.clone() {
            self.ensure_in_order(&name);
        }
    }

    pub(in crate::ui) fn file(&self, option: &str) -> Option<&uploads::Pending> {
        self.files
            .iter()
            .find(|(name, _)| name == option)
            .map(|(_, file)| file)
    }

    /// Not in the pinned client: a plugin's command reads the message's files instead.
    pub(in crate::ui) fn is_plugin(&self) -> bool {
        matches!(self.cmd.built_in, Some(Builtin::Plugin(_)))
    }

    /// The file options with a card. The official shows those in the editor: the required ones from the start, the
    /// others once asked for.
    pub(in crate::ui) fn file_cards(&self) -> Vec<&Opt> {
        if self.is_plugin() {
            return Vec::new();
        }
        let current = current_option(&self.cmd, &self.filled).map(|opt| opt.name);
        active_options(&self.cmd, &self.filled)
            .iter()
            .filter(|opt| {
                opt.kind == ATTACHMENT
                    && (opt.required
                        || self.focused.as_ref() == Some(&opt.name)
                        || current.as_ref() == Some(&opt.name)
                        || self.opened_files.contains(&opt.name))
            })
            .collect()
    }

    fn file_option(&self, name: &str) -> Option<&Opt> {
        active_options(&self.cmd, &self.filled)
            .iter()
            .find(|opt| opt.kind == ATTACHMENT && opt.name == name)
    }

    /// The option a pasted file goes to.
    fn paste_target(&self) -> Option<String> {
        self.active_option()
            .filter(|opt| opt.kind == ATTACHMENT)
            .map(|opt| opt.name)
            .or_else(|| {
                active_options(&self.cmd, &self.filled)
                    .iter()
                    .find(|opt| opt.kind == ATTACHMENT && self.file(&opt.name).is_none())
                    .map(|opt| opt.name.clone())
            })
    }

    /// Gives `option` the file, in place of the one it had.
    fn bind_file(&mut self, option: &str, file: uploads::Pending) {
        let Some(opt) = self.file_option(option).cloned() else {
            return;
        };
        self.filled
            .retain(|step| step.opt.kind != ATTACHMENT || step.opt.name != option);
        self.files.retain(|(name, _)| name != option);
        if !self.opened_files.iter().any(|name| name == option) {
            self.opened_files.push(option.to_owned());
        }
        self.place(Filled {
            opt,
            value: json!(file.name),
            shown: file.name.clone(),
        });
        self.ensure_in_order(option);
        self.invalid.remove(option);
        self.drafts.remove(option);
        self.files.push((option.to_owned(), file));
    }

    /// Takes the file of `option` away. What is being typed stays with its own option, so the emptied one counts as
    /// passed.
    fn unbind_file(&mut self, option: &str) {
        self.files.retain(|(name, _)| name != option);
        if let Some(step) = self
            .filled
            .iter_mut()
            .find(|step| step.opt.kind == ATTACHMENT && step.opt.name == option)
        {
            step.value = Value::Null;
            step.shown.clear();
        }
    }

    /// The options that have a value, and the files to upload: a file option's value is the place of its file among
    /// them (module 545152).
    pub(super) fn values_and_files(&self) -> (Vec<Filled>, Vec<crate::net::Upload>) {
        let mut files = Vec::new();
        let mut filled = Vec::new();
        for step in self.filled.iter().filter(|step| !step.value.is_null()) {
            let mut step = step.clone();
            if step.opt.kind == ATTACHMENT {
                let Some(file) = self.file(&step.opt.name) else {
                    continue;
                };
                step.value = json!(files.len());
                files.push(file.to_upload());
            }
            filled.push(step);
        }
        (filled, files)
    }
}

impl Root {
    /// Whether files given to the composer are for the open command.
    pub(in crate::ui) fn command_takes_files(&self) -> bool {
        self.slash
            .pending
            .as_ref()
            .is_some_and(|pending| !pending.is_plugin())
    }

    /// A command was opened: the files waiting for a message go (`clearAll` of module 102077 on
    /// `APPLICATION_COMMAND_SET_ACTIVE_COMMAND`).
    pub(super) fn command_files_opened(&mut self) {
        if !self.command_takes_files() {
            return;
        }
        self.sync_channel_attachments();
        self.pending_files.clear();
        if self
            .slash
            .pending
            .as_ref()
            .is_some_and(|pending| takes_files(&pending.cmd.options))
        {
            self.request_image(uploads::OPTION_ART.0.to_owned(), uploads::option_art_url());
        }
    }

    /// Ends a command whose channel is no longer the open one (`CHANNEL_SELECT` in module 861382).
    pub(in crate::ui) fn end_command_of_other_channel(&mut self) {
        if self
            .slash
            .pending
            .as_ref()
            .is_some_and(|pending| pending.channel != self.channel)
        {
            self.slash.pending = None;
            self.slash.notice = None;
            self.clear_slash_autocomplete();
        }
    }

    /// Tab and Enter on an empty file option. Tab goes on to the next option; Enter leaves an optional one empty and
    /// says what is missing on a required one.
    pub(super) fn leave_file_option(&mut self, opt: Opt, run: bool, cx: &mut Context<Self>) {
        cx.notify();
        if run && opt.required {
            self.slash.notice = Some(dc_intl::t(REQUIRED).to_owned());
            return;
        }
        if let Some(pending) = self.slash.pending.as_mut() {
            pending.pass(opt);
            pending.focus_next_option();
            pending.selected = 0;
            pending.navigated = false;
        }
        self.slash.notice = None;
        // The pill of a file option takes no text.
        self.composer
            .update(cx, |composer, _| composer.set_text(""));
        if run {
            self.finish_if_ready(cx);
        } else {
            self.request_slash_autocomplete(cx);
        }
    }

    /// Goes back to the first required option when it is a file option that was passed; `error` says that it is
    /// missing (the first failing option is selected and nothing is sent, module 317681).
    pub(super) fn ask_passed_file(&mut self, error: bool, cx: &mut Context<Self>) {
        let typing = !self.composer.read(cx).text().is_empty();
        let Some(pending) = self.slash.pending.as_mut() else {
            return;
        };
        let Some(missing) = missing_required(&pending.cmd, &pending.filled) else {
            return;
        };
        if missing.kind != ATTACHMENT || typing {
            return;
        }
        pending.clear_filled(&missing.name);
        pending.ensure_in_order(&missing.name);
        pending.focused = Some(missing.name);
        pending.selected = 0;
        pending.navigated = false;
        self.slash.notice = error.then(|| dc_intl::t(REQUIRED).to_owned());
        cx.notify();
    }

    /// Files given to the composer while a command is open (`84046`): the first one goes to a file option.
    pub(in crate::ui) fn give_command_file(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let target = self.slash.pending.as_ref().and_then(Pending::paste_target);
        if let (Some(option), Some(path)) = (target, paths.into_iter().next()) {
            self.set_command_file(&option, path, false, cx);
        }
    }

    /// `setFile` of module 102077, after the check of the type when the file was picked or dropped.
    fn set_command_file(
        &mut self,
        option: &str,
        path: PathBuf,
        check_type: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(types) = self
            .slash
            .pending
            .as_ref()
            .and_then(|pending| pending.file_option(option))
            .map(|opt| opt.file_types.clone())
        else {
            return;
        };
        // Not in the pinned client: AutoZipper packs listed extensions and dropped folders.
        let paths = super::super::plugin_hooks::auto_zipper::prepare_paths(vec![path]);
        if check_type
            && !paths.iter().all(|path| {
                path.file_name()
                    .is_some_and(|name| uploads::file_type_allowed(&types, &name.to_string_lossy()))
            })
        {
            self.upload_error = Some(UploadError::Plain {
                title: dc_intl::t("azO1Pe"),
                help: dc_intl::t!(
                    "5U9LSo",
                    types = uploads::file_types_text(&types).unwrap_or_default()
                ),
            });
            cx.notify();
            return;
        }
        let (built, unfinished) = self.build_pending_batch(paths);
        let (Some(file), Some(pending)) = (built.into_iter().next(), self.slash.pending.as_mut())
        else {
            return;
        };
        let asked = pending.focused.as_deref() == Some(option);
        pending.bind_file(option, file);
        self.slash.notice = None;
        if asked {
            pending.focus_next_option();
            pending.selected = 0;
            pending.navigated = false;
            self.composer
                .update(cx, |composer, _| composer.set_text(""));
            self.request_slash_autocomplete(cx);
        }
        self.spawn_previews(unfinished, self.channel, cx);
        cx.notify();
    }

    pub(in crate::ui) fn remove_command_file(&mut self, option: &str, cx: &mut Context<Self>) {
        if let Some(pending) = self.slash.pending.as_mut() {
            pending.unbind_file(option);
        }
        cx.notify();
    }

    /// A drop on an empty card takes the first file.
    pub(in crate::ui) fn drop_on_command_option(
        &mut self,
        option: &str,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = paths.paths().first() else {
            return;
        };
        if !self.refuse_dropped_folder(std::slice::from_ref(first), cx) {
            self.set_command_file(option, first.clone(), true, cx);
        }
    }

    /// The file dialog of an empty card: one file. An answer for a command that is gone is dropped.
    pub(in crate::ui) fn pick_command_file_with(
        &mut self,
        option: &str,
        open: impl FnOnce(
            PathPromptOptions,
            Vec<(String, String)>,
            &gpui::App,
        )
            -> tokio::sync::oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.slash.pending.as_ref() else {
            return;
        };
        let Some(opt) = pending.file_option(option) else {
            return;
        };
        let serial = pending.serial;
        let option = option.to_owned();
        let picked = open(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            uploads::file_type_filters(&opt.file_types),
            cx,
        );
        let view = self.view();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.in_view(view, |this| {
                        this.end_command_of_other_channel();
                        let open = this.slash.pending.as_ref().map(|pending| pending.serial);
                        if open == Some(serial) {
                            this.set_command_file(&option, path, true, cx);
                        }
                    });
                });
            }
        })
        .detach();
    }
}

#[cfg(feature = "capture")]
impl Root {
    /// Capture only: `interaction command-files` opens a command with a required file, a required picture or .pdf,
    /// and a text.
    pub(in crate::ui) fn open_file_command(&mut self, cx: &mut Context<Self>) {
        let command = super::cmd_from_index_entry(
            &json!({
                "id": "801", "application_id": "701", "version": "1", "type": 1, "name": "merge",
                "description": "Merges files", "options": [
                    {"type": 11, "name": "file", "description": "The file", "required": true},
                    {"type": 11, "name": "cover", "description": "Its cover", "required": true,
                     "file_types": ["image", ".pdf"]},
                    {"type": 3, "name": "title", "description": "Its title", "required": true},
                ],
            }),
            None,
            None,
        );
        self.begin_command(command, "", cx);
    }
}

#[cfg(all(test, feature = "capture"))]
#[path = "file_tests.rs"]
mod file_tests;
