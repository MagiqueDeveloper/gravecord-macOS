//! The form an application asks for (`INTERACTION_MODAL_CREATE`; module 121338 for the dialog, 911408 and 750128 for
//! the values and the submit state).
//!
//! The dialog shows an error callout when the submit failed, the warning that the form goes to the application, the
//! fields, and Cancel and Submit. Submit validates (required, length, how many picked), posts type 5 to
//! `/interactions`, and waits: success closes the dialog, a failure or ten seconds of silence shows "Something went
//! wrong. Try again."

use super::modal::{self, Spec, Tone};
use super::{Root, color, icon, keyboard, motion};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_state::Id;
use dc_state::components::{
    self as model, CheckboxGroup, Component, FileUpload, RadioGroup, Select,
};
use dc_state::interactions::{Kind as InteractionKind, ModalState};
use gpui::{
    AnyElement, ClickEvent, Context, Entity, FontWeight, IntoElement, KeyDownEvent, KeyboardButton,
    SharedString, Stateful, Subscription, Window, deferred, div, prelude::*, px,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

mod files;

/// `Z.IN_FLIGHT` waits ten seconds (module 750128).
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(10);

/// `Jmwzdx`, `LDvfRP`, `eJEUvD`, `ONSqYd`, `uJgdEu` and `dSTy/w`.
const REQUIRED: &str = "This field is required.";
const SOMETHING_WENT_WRONG: &str = "Something went wrong. Try again.";

/// What a field holds.
pub(super) enum Input {
    Text {
        editor: Entity<Editor>,
        min: u64,
        max: u64,
        paragraph: bool,
    },
    Choose {
        select: Select,
        chosen: Vec<(String, String)>,
        open: bool,
    },
    Radio {
        group: RadioGroup,
        chosen: Option<String>,
    },
    /// The ticked values in the order they were ticked, or `None` while no box was touched or preselected.
    Checkboxes {
        group: CheckboxGroup,
        ticked: Option<Vec<String>>,
    },
    /// One checkbox. It shows the label and the description of its field itself.
    Checkbox(bool),
    /// The files given to the field, or `None` before the first one.
    Files {
        upload: FileUpload,
        files: Option<Vec<files::FormFile>>,
    },
    Display(String),
}

pub(super) struct Field {
    pub id: String,
    pub label: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub input: Input,
}

pub(super) struct Form {
    pub fields: Vec<Field>,
    pub errors: HashMap<String, String>,
    /// The nonce of the submit in flight or last sent.
    pub nonce: Option<String>,
    /// The first text field takes the keyboard when the dialog is first drawn.
    pub focus_first: bool,
    /// Enter in a short field submits the form (`enter_submits`).
    pub enter_submits: bool,
    /// How many files the form was given so far.
    given_files: u64,
    pub _events: Vec<Subscription>,
}

/// Whether Enter in a short field submits the form. The dialog (module 121338) is a `<form onSubmit>` whose Cancel and
/// Submit are `type="button"` (module 657718), and no field handles Enter itself, so Enter is the browser's implicit
/// submission: with no submit button it submits only when the form has exactly one field that blocks implicit
/// submission (HTML, "Implicit submission"). Those are the short inputs (module 95477, an `<input type="text">`) and the
/// search input of a user, role, mentionable or channel select (module 444550). A paragraph is a `<textarea>`
/// (module 103557), where Enter starts a new line; a string select (module 843282) has no input.
pub(super) fn enter_submits(components: &[Component]) -> bool {
    fn count(component: &Component) -> usize {
        match component {
            Component::TextInput(input) => usize::from(!input.paragraph),
            Component::Select(select) => usize::from(select.kind != model::STRING_SELECT),
            Component::ActionRow { components, .. } => components.iter().map(count).sum(),
            Component::Label { component, .. } => count(component),
            _ => 0,
        }
    }
    components.iter().map(count).sum::<usize>() == 1
}

/// What a checkbox row draws: box `index` of the field `id`, which `value` names in its group.
struct Tick<'a> {
    id: &'a str,
    index: usize,
    value: &'a str,
    label: &'a str,
    description: Option<&'a str>,
    checked: bool,
    disabled: bool,
}

/// The keyboard stop of the whole form.
const FORM_FOCUS: &str = "interaction-modal";

/// Each field's value by field id, and why a field does not validate (module 911408).
pub(super) fn form_values(
    fields: &[Field],
    cx: &gpui::App,
) -> (HashMap<String, Value>, HashMap<String, String>) {
    let mut values = HashMap::new();
    let mut errors = HashMap::new();
    for field in fields {
        match &field.input {
            Input::Text {
                editor, min, max, ..
            } => {
                let text = editor.read(cx).text().to_owned();
                if let Some(error) = text_error(&text, field.required, *min, *max) {
                    errors.insert(field.id.clone(), error);
                }
                values.insert(field.id.clone(), json!(text));
            }
            Input::Choose { select, chosen, .. } => {
                if let Some(error) = picks_error(
                    chosen.len() as u64,
                    field.required,
                    select.min_values,
                    select.max_values,
                ) {
                    errors.insert(field.id.clone(), error);
                }
                let picked: Vec<&String> = chosen.iter().map(|(value, _)| value).collect();
                values.insert(field.id.clone(), json!(picked));
            }
            Input::Radio { chosen, .. } => {
                errors.extend(choice_error(field).map(|error| (field.id.clone(), error)));
                values.insert(field.id.clone(), json!(chosen));
            }
            Input::Checkboxes { ticked, .. } => {
                errors.extend(choice_error(field).map(|error| (field.id.clone(), error)));
                values.insert(field.id.clone(), json!(ticked));
            }
            Input::Checkbox(checked) => {
                values.insert(field.id.clone(), json!(checked));
            }
            Input::Files { .. } => {
                errors.extend(choice_error(field).map(|error| (field.id.clone(), error)));
                values.insert(field.id.clone(), files::places(fields, field));
            }
            Input::Display(_) => {}
        }
    }
    (values, errors)
}

/// Why a radio group, a checkbox group or a field for files does not validate (`eJEUvD`, `Jmwzdx`, `LDvfRP`; module
/// 911408). One checkbox always does.
fn choice_error(field: &Field) -> Option<String> {
    match &field.input {
        Input::Radio { chosen, .. } => {
            (field.required && chosen.is_none()).then(|| dc_intl::tr(REQUIRED).to_owned())
        }
        Input::Checkboxes { group, ticked } => picks_error(
            ticked.as_ref().map_or(0, Vec::len) as u64,
            field.required,
            group.min_values.unwrap_or(0),
            group.max_values.unwrap_or(u64::MAX),
        ),
        Input::Files { upload, files } => files::files_error(
            files.as_ref().map_or(0, Vec::len) as u64,
            field.required,
            upload,
        ),
        _ => None,
    }
}

/// The radio button an arrow key moves to from `at` in a group of `count`: Right and Down go to the next, Left and Up to
/// the previous, around the ends (module 189367).
fn radio_step(key: &str, at: usize, count: usize) -> Option<usize> {
    match key {
        "right" | "down" => Some((at + 1) % count),
        "left" | "up" => Some((at + count - 1) % count),
        _ => None,
    }
}

fn field_of(
    component: &Component,
    label: Option<String>,
    description: Option<String>,
    fields: &mut Vec<Field>,
    make_editor: &mut dyn FnMut(&model::TextInput) -> Entity<Editor>,
) {
    match component {
        Component::TextInput(input) => fields.push(Field {
            id: input.id.clone(),
            label: label.or_else(|| input.label.clone()),
            description,
            required: input.required,
            input: Input::Text {
                editor: make_editor(input),
                min: input.min_length.unwrap_or(0),
                max: input.max_length.unwrap_or(4000),
                paragraph: input.paragraph,
            },
        }),
        Component::Select(select) => {
            let chosen = select
                .options
                .iter()
                .filter(|option| option.default)
                .map(|option| (option.value.clone(), option.label.clone()))
                .collect();
            fields.push(Field {
                id: select.id.clone(),
                label,
                description,
                required: select.required,
                input: Input::Choose {
                    select: select.clone(),
                    chosen,
                    open: false,
                },
            });
        }
        Component::RadioGroup(group) => fields.push(Field {
            id: group.id.clone(),
            label,
            description,
            required: group.required,
            input: Input::Radio {
                group: group.clone(),
                chosen: group
                    .options
                    .iter()
                    .find(|option| option.default)
                    .map(|option| option.value.clone()),
            },
        }),
        Component::CheckboxGroup(group) => {
            let ticked: Vec<String> = group
                .options
                .iter()
                .filter(|option| option.default)
                .map(|option| option.value.clone())
                .collect();
            fields.push(Field {
                id: group.id.clone(),
                label,
                description,
                required: group.required,
                input: Input::Checkboxes {
                    group: group.clone(),
                    ticked: (!ticked.is_empty()).then_some(ticked),
                },
            });
        }
        Component::Checkbox(checkbox) => fields.push(Field {
            id: checkbox.id.clone(),
            label,
            description,
            required: false,
            input: Input::Checkbox(checkbox.default),
        }),
        Component::FileUpload(upload) => fields.push(Field {
            id: upload.id.clone(),
            label,
            description,
            required: upload.required,
            input: Input::Files {
                upload: upload.clone(),
                files: None,
            },
        }),
        Component::TextDisplay { id, content } => fields.push(Field {
            id: id.clone(),
            label: None,
            description: None,
            required: false,
            input: Input::Display(content.clone()),
        }),
        Component::ActionRow { components, .. } => {
            for inner in components {
                field_of(inner, None, None, fields, make_editor);
            }
        }
        Component::Label {
            label,
            description,
            component,
            ..
        } => field_of(
            component,
            label.clone(),
            description.clone(),
            fields,
            make_editor,
        ),
        _ => {}
    }
}

/// A text field's line: `line-height: normal` of gg sans at 16px.
const FIELD_LINE_HEIGHT: f32 = 21.;

/// How a text field's box (`wrapper_UcGqzv`) is outlined.
#[derive(Debug, PartialEq)]
struct FieldBorder {
    /// The 1px border's colour token.
    border: &'static str,
    /// Under the pointer the border takes `--input-border-hover`.
    hover: bool,
    /// A 2px `--input-border-active` outline over it.
    ring: bool,
}

/// `wrapper_UcGqzv`: `--input-border-default`, `--input-border-hover` under the pointer, and, with the field focused,
/// `--input-border-active` with a 2px outline inside. A field with an error keeps its red border.
fn field_border(error: bool, focused: bool) -> FieldBorder {
    if error {
        FieldBorder {
            border: "--text-feedback-critical",
            hover: false,
            ring: false,
        }
    } else if focused {
        FieldBorder {
            border: "--input-border-active",
            hover: false,
            ring: true,
        }
    } else {
        FieldBorder {
            border: "--input-border-default",
            hover: true,
            ring: false,
        }
    }
}

/// The editor of a text input (module 232430), in `style`.
fn field_editor(
    input: &model::TextInput,
    mut style: crate::editor::EditorStyle,
    cx: &mut gpui::Context<Editor>,
) -> Editor {
    // Both styles keep `line-height: normal`, 21px for gg sans at 16px: the PARAGRAPH style of module 232430 is
    // module 103557 (`.textArea_uI0xjn`), the SMALL one a text input, whose line is centred in its box.
    style.line_height = FIELD_LINE_HEIGHT;
    let mut editor = Editor::new(style, cx);
    if input.paragraph {
        editor.set_enter_inserts_newline(true);
    } else {
        editor.set_scrolling_single_line();
    }
    // Enter submits the form, not the field: what was typed stays in the field and is read from it by the submit.
    editor.set_keeps_text(true);
    if let Some(placeholder) = &input.placeholder {
        editor.set_placeholder(placeholder.clone());
    }
    if let Some(value) = &input.value {
        editor.set_text(value);
    }
    if let Some(max) = input.max_length {
        editor.set_max_utf16(max as usize * 2);
    }
    // Each field is a tab stop, as a form's `<input>` and `<textarea>` are: Tab moves to the next.
    editor.set_tab_stop(true, cx);
    editor
}

/// Why a text of this length does not fit (`ONSqYd`), or why it is missing (`eJEUvD`). The length is the field's
/// `value.length`, in UTF-16 code units.
pub(super) fn text_error(text: &str, required: bool, min: u64, max: u64) -> Option<String> {
    let length = text.encode_utf16().count() as u64;
    if length == 0 && required {
        return Some(dc_intl::tr(REQUIRED).to_owned());
    }
    if length == 0 {
        return None;
    }
    (length < min || length > max).then(|| dc_intl::msg!("ONSqYd", min = min, max = max))
}

/// How many picks a select needs (`Jmwzdx`, `LDvfRP`, `eJEUvD`).
pub(super) fn picks_error(count: u64, required: bool, min: u64, max: u64) -> Option<String> {
    if count == 0 && required {
        return Some(dc_intl::tr(REQUIRED).to_owned());
    }
    if count < min && (count > 0 || required) {
        return Some(dc_intl::t!("Jmwzdx", count = min));
    }
    (count > max).then(|| dc_intl::t!("LDvfRP", count = max))
}

/// The kinds of [`notice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    Critical,
    Warning,
    Info,
}

/// An inline notice (`container_0v8Ae1`): radius 8, padding 12, the icon and 14/18 text 8 apart.
pub(super) fn notice(text: String, kind: Notice) -> gpui::Div {
    let (background, border, glyph, tint) = match kind {
        Notice::Critical => (
            "--background-feedback-mod-critical",
            "--inlinenotice-border-critical",
            "login_error",
            "--icon-feedback-critical",
        ),
        Notice::Warning => (
            "--background-feedback-mod-warning",
            "--inlinenotice-border-warning",
            "warning_triangle",
            "--icon-feedback-warning",
        ),
        Notice::Info => (
            "--background-feedback-mod-info",
            "--inlinenotice-border-info",
            "circle_info",
            "--icon-feedback-info",
        ),
    };
    div()
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(color(border))
        .bg(color(background))
        .flex()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .h(px(18.))
                .flex()
                .items_center()
                .child(icon(glyph, 16., tint)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-strong"))
                .child(text),
        )
}

impl Root {
    /// The store holds a new modal: the form for it is made.
    pub(super) fn open_interaction_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.stores.interactions.modal.clone() else {
            return;
        };
        let mut events = Vec::new();
        let mut make = |input: &model::TextInput| -> Entity<Editor> {
            let editor = cx.new(|cx| field_editor(input, super::editor_style(), cx));
            let id = input.id.clone();
            events.push(
                cx.subscribe(&editor, move |this, _, event: &EditorEvent, cx| {
                    match event {
                        EditorEvent::Edited => {
                            if let Some(form) = this.interaction_ui.form.as_mut() {
                                form.errors.remove(&id);
                            }
                        }
                        EditorEvent::Submit(_) => {
                            if this
                                .interaction_ui
                                .form
                                .as_ref()
                                .is_some_and(|form| form.enter_submits)
                            {
                                this.submit_interaction_modal(cx);
                            }
                        }
                        EditorEvent::Cancel => this.close_interaction_modal(),
                    }
                    cx.notify();
                }),
            );
            editor
        };
        let mut fields = Vec::new();
        for component in &modal.components {
            field_of(component, None, None, &mut fields, &mut make);
        }
        for field in &mut fields {
            if let Input::Choose { select, chosen, .. } = &mut field.input {
                *chosen = self.preselected(select);
            }
        }
        // A group the payload ticks is validated at once, one it leaves alone on submit (module 911408).
        let errors = fields
            .iter()
            .filter(|field| {
                matches!(
                    field.input,
                    Input::Checkboxes {
                        ticked: Some(_),
                        ..
                    }
                )
            })
            .filter_map(|field| Some((field.id.clone(), choice_error(field)?)))
            .collect();
        self.interaction_ui.form = Some(Form {
            fields,
            errors,
            nonce: None,
            focus_first: true,
            enter_submits: enter_submits(&modal.components),
            given_files: 0,
            _events: events,
        });
        cx.notify();
    }

    /// The dialog closes (Cancel, the close button, the scrim, Escape): what was typed is forgotten.
    pub(super) fn close_interaction_modal(&mut self) {
        self.interaction_ui.form = None;
        self.stores.interactions.close_modal();
    }

    /// The `onKeyDown` of the form (module 121338): Ctrl+Enter submits from any of its controls. The key is not used
    /// up, as `CALL_ACCEPT` of module 774603 has it too.
    pub(super) fn interaction_modal_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        let ctrl = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        if ctrl
            && event.keystroke.key == "enter"
            && !event.is_held
            && self.interaction_ui.form.is_some()
            && self.stop(FORM_FOCUS, cx).contains_focused(window, cx)
        {
            self.submit_interaction_modal(cx);
        }
    }

    /// Called for every frame, before the tree is built: the first text field takes the keyboard once, or the form itself
    /// when it has none.
    pub(super) fn interaction_modal_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.interaction_ui.form.as_mut() else {
            return;
        };
        if !form.focus_first {
            return;
        }
        form.focus_first = false;
        use gpui::Focusable as _;
        let first = form.fields.iter().find_map(|field| match &field.input {
            Input::Text { editor, .. } => Some(editor.clone()),
            _ => None,
        });
        let handle = match first {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => self.stop(FORM_FOCUS, cx),
        };
        window.focus(&handle, cx);
    }

    /// Escape: an open list closes first, then the dialog (or active iframe modal). True when it closed something.
    pub(super) fn interaction_modal_escape(&mut self) -> bool {
        if self.stores.interactions.close_iframe_modal() {
            return true;
        }
        let Some(form) = self.interaction_ui.form.as_mut() else {
            return false;
        };
        for field in &mut form.fields {
            if let Input::Choose { open, .. } = &mut field.input
                && *open
            {
                *open = false;
                return true;
            }
        }
        self.close_interaction_modal();
        true
    }

    /// Module 949548 (`InteractionIframeModal`, CSS `589478`/`319060`):
    /// renders the embedded application iframe modal from `INTERACTION_IFRAME_MODAL_CREATE`.
    pub(super) fn interaction_iframe_modal(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.stores.interactions.iframe_modal.as_ref()?;
        let vp = window.viewport_size();
        let modal_w = iframe_modal_width(f32::from(vp.width), f32::from(vp.height));
        let frame_h = (modal_w * 9.0 / 16.0).round();
        let guild_id = self.guild_of_channel(modal.channel_id);
        let url = iframe_modal_url(modal, guild_id);
        let app_name = modal.application.display_name().to_owned();
        let title = modal.title.clone();
        let verified = modal.bot_verified;
        let open_url = url.clone();
        let initial = app_name
            .chars()
            .next()
            .unwrap_or('A')
            .to_ascii_uppercase()
            .to_string();

        Some(
            deferred(
                div()
                    .id("interaction-iframe-modal-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x000000b8))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.stores.interactions.close_iframe_modal();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .id("interaction-iframe-modal")
                            .w(px(modal_w))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-high"))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            // `.modalHeader_sKUDgo`: 52px header (`padding: 12px 16px`, bottom subtle border)
                            .child(
                                div()
                                    .min_h(px(52.))
                                    .px(px(16.))
                                    .py(px(10.))
                                    .border_b_1()
                                    .border_color(color("--border-subtle"))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .size(px(32.))
                                                    .flex_none()
                                                    .rounded(px(8.))
                                                    .bg(color("--control-primary-background-default"))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_size(px(14.))
                                                    .font_weight(FontWeight(700.))
                                                    .text_color(color("--control-primary-text-default"))
                                                    .child(initial),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(4.))
                                                            .child(
                                                                div()
                                                                    .min_w_0()
                                                                    .text_size(px(14.))
                                                                    .line_height(px(18.))
                                                                    .font_weight(FontWeight(600.))
                                                                    .text_color(color("--text-strong"))
                                                                    .child(app_name),
                                                            )
                                                            .child(
                                                                div()
                                                                    .px(px(5.))
                                                                    .h(px(16.))
                                                                    .rounded(px(4.))
                                                                    .bg(color("--control-primary-background-default"))
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(2.))
                                                                    .when(verified, |b| {
                                                                        b.child(icon("select_check", 10., "--control-primary-text-default"))
                                                                    })
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(10.))
                                                                            .font_weight(FontWeight(700.))
                                                                            .text_color(color("--control-primary-text-default"))
                                                                            .child(dc_intl::tr("APP")),
                                                                    ),
                                                            ),
                                                    )
                                                    .when(!title.is_empty(), |col| {
                                                        col.child(
                                                            div()
                                                                .text_size(px(12.))
                                                                .line_height(px(16.))
                                                                .font_weight(FontWeight(500.))
                                                                .text_color(color("--text-muted"))
                                                                .child(title),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("interaction-iframe-modal-close")
                                            .size(px(28.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-subtle")))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .aria_label(SharedString::from(dc_intl::t("WAI6xu")))
                                            .child(icon("modal_close", 18., "--interactive-text-default"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.stores.interactions.close_iframe_modal();
                                                cx.notify();
                                            })),
                                    ),
                            )
                            // 16:9 embedded app iframe surface (`.outer_spl_hF` / `.iframe_sKUDgo`)
                            .child(
                                div()
                                    .w_full()
                                    .h(px(frame_h))
                                    .bg(color("--background-base-lowest"))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(12.))
                                    .p(px(24.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .line_height(px(18.))
                                            .text_color(color("--text-muted"))
                                            .child(url),
                                    )
                                    .child(
                                        div()
                                            .id("interaction-iframe-open-external")
                                            .h(px(34.))
                                            .px(px(14.))
                                            .rounded(px(8.))
                                            .bg(color("--control-primary-background-default"))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(icon("link_external_small", 14., "--control-primary-text-default"))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight(600.))
                                                    .text_color(color("--control-primary-text-default"))
                                                    .child(dc_intl::t("wuRE8M")),
                                            )
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.open_url(&open_url);
                                            })),
                                    ),
                            ),
                    ),
            )
            .with_priority(3)
            .stacked()
            .into_any_element(),
        )
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_iframe_modal(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        if arg.trim() == "close" {
            self.stores.interactions.close_iframe_modal();
            cx.notify();
            return "iframe modal closed".to_owned();
        }
        self.stores.interactions.iframe_modal = Some(dc_state::interactions::IframeModal {
            interaction_id: 949548,
            channel_id: self.channel.unwrap_or(1),
            custom_id: "board_picker".to_owned(),
            title: "Configure Match Settings".to_owned(),
            iframe_path: "/embed/configure".to_owned(),
            application: dc_state::interactions::Application {
                id: 99123456,
                name: "Arena Activity".to_owned(),
                icon: None,
                bot_name: Some("ArenaBot".to_owned()),
                bot_id: Some(99123457),
            },
            bot_verified: true,
        });
        cx.notify();
        "iframe modal opened".to_owned()
    }

    /// The submit state moved: a success closes the dialog.
    pub(super) fn interaction_modal_synced(&mut self) {
        let done = self
            .interaction_ui
            .form
            .as_ref()
            .and_then(|form| form.nonce.as_deref())
            .and_then(|nonce| self.stores.interactions.modal_state(nonce))
            == Some(ModalState::Succeeded);
        if done {
            self.close_interaction_modal();
        }
    }

    fn submit_state(&self) -> Option<ModalState> {
        let nonce = self.interaction_ui.form.as_ref()?.nonce.as_deref()?;
        self.stores.interactions.modal_state(nonce)
    }

    /// Validates, then posts the form.
    pub(super) fn submit_interaction_modal(&mut self, cx: &mut Context<Self>) {
        if self.submit_state() == Some(ModalState::InFlight) {
            return;
        }
        let Some(modal) = self.stores.interactions.modal.clone() else {
            return;
        };
        let Some(form) = self.interaction_ui.form.as_mut() else {
            return;
        };
        // Each attempt starts without the last one's error callout (`f(null)`, `N(null)` in module 969508). The
        // fields keep their text either way.
        form.nonce = None;
        let (values, errors) = form_values(&form.fields, cx);
        form.errors = errors;
        if !form.errors.is_empty() {
            cx.notify();
            return;
        }
        let nonce = crate::net::nonce();
        form.nonce = Some(nonce.clone());
        self.stores.interactions.queue(
            &nonce,
            InteractionKind::ModalSubmit,
            modal.channel_id,
            None,
            Some(modal.application.id),
        );
        self.stores.interactions.begin_modal_submit(&nonce);
        let session = self.stores.session_id.clone().unwrap_or_default();
        let body = modal_body(&nonce, self.guild, &modal, &session, &values);
        let uploads = files::form_uploads(&form.fields);
        let timeout = if uploads.is_empty() {
            SUBMIT_TIMEOUT
        } else {
            files::UPLOAD_TIMEOUT
        };
        if self.interaction_ui.hold_posts {
            self.interaction_ui.held.insert(nonce.clone());
        } else if !uploads.is_empty() {
            let _ = self.requests.send(Request::CommandWithFiles {
                key: format!("interaction:{nonce}"),
                channel: modal.channel_id,
                body,
                files: uploads,
            });
        } else {
            let _ = self.requests.send(Request::Rest {
                key: Some(format!("interaction:{nonce}")),
                method: reqwest::Method::POST,
                route: "/interactions".to_owned(),
                body: Some(body),
            });
        }
        self.expire_submit(nonce, timeout, cx);
        cx.notify();
    }

    /// The post of a submit was taken: a form whose files went up first has ten seconds from here (module 750128).
    pub(super) fn interaction_modal_posted(&self, nonce: &str, cx: &mut Context<Self>) {
        let uploaded = self.interaction_ui.form.as_ref().is_some_and(|form| {
            form.nonce.as_deref() == Some(nonce) && !files::form_uploads(&form.fields).is_empty()
        });
        if uploaded {
            self.expire_submit(nonce.to_owned(), SUBMIT_TIMEOUT, cx);
        }
    }

    /// A submit that is still in flight `after` this long has failed.
    fn expire_submit(&self, nonce: String, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                if this.interaction_ui.held.contains(&nonce) {
                    return;
                }
                if this.stores.interactions.modal_state(&nonce) == Some(ModalState::InFlight) {
                    this.stores.interactions.fail(&nonce, None, None, None);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A picked option of a select field.
    fn modal_pick(&mut self, field: &str, value: &str, label: &str, cx: &mut Context<Self>) {
        if let Some(form) = self.interaction_ui.form.as_mut() {
            form.errors.remove(field);
            for known in &mut form.fields {
                if known.id != field {
                    continue;
                }
                if let Input::Choose {
                    select,
                    chosen,
                    open,
                } = &mut known.input
                {
                    match chosen.iter().position(|(held, _)| held == value) {
                        Some(at) => {
                            chosen.remove(at);
                        }
                        None if select.max_values <= 1 => {
                            chosen.clear();
                            chosen.push((value.to_owned(), label.to_owned()));
                            *open = false;
                        }
                        None => {
                            if (chosen.len() as u64) < select.max_values {
                                chosen.push((value.to_owned(), label.to_owned()));
                            }
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    /// The answer of a field that is not text changes, and the field is validated again (module 911408).
    fn modal_answer(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut Input),
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.interaction_ui.form.as_mut() else {
            return;
        };
        let Some(field) = form.fields.iter_mut().find(|field| field.id == id) else {
            return;
        };
        change(&mut field.input);
        match choice_error(field) {
            Some(error) => form.errors.insert(field.id.clone(), error),
            None => form.errors.remove(&field.id),
        };
        cx.notify();
    }

    fn modal_radio(&mut self, id: &str, value: Option<&str>, cx: &mut Context<Self>) {
        self.modal_answer(
            id,
            |input| {
                if let Input::Radio { chosen, .. } = input {
                    *chosen = value.map(str::to_owned);
                }
            },
            cx,
        );
    }

    fn modal_tick(&mut self, id: &str, value: &str, cx: &mut Context<Self>) {
        self.modal_answer(
            id,
            |input| match input {
                Input::Checkbox(checked) => *checked = !*checked,
                Input::Checkboxes { ticked, .. } => {
                    let ticked = ticked.get_or_insert_default();
                    match ticked.iter().position(|held| held == value) {
                        Some(at) => {
                            ticked.remove(at);
                        }
                        None => ticked.push(value.to_owned()),
                    }
                }
                _ => {}
            },
            cx,
        );
    }

    /// The options of a radio group, and the button that takes the choice back unless one is required (modules 771871
    /// and 713235).
    fn modal_radio_group(
        &self,
        id: &str,
        group: &RadioGroup,
        chosen: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handles: std::rc::Rc<[gpui::FocusHandle]> = (0..group.options.len())
            .map(|index| self.stop(&format!("modal-choice-{id}-{index}"), cx))
            .collect();
        let focused = handles.iter().position(|handle| handle.is_focused(window));
        let held = group
            .options
            .iter()
            .position(|option| Some(option.value.as_str()) == chosen);
        let values: std::rc::Rc<[String]> = group
            .options
            .iter()
            .map(|option| option.value.clone())
            .collect();
        // One Tab stop: the chosen radio button. With none chosen Tab enters at the first and Shift+Tab at the last,
        // and the one that has focus is then the only one.
        let stop = held.or(focused);
        let rows: Vec<AnyElement> = group
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let key = format!("modal-choice-{id}-{index}");
                let selected = held == Some(index);
                let (clicked, value) = (id.to_owned(), option.value.clone());
                let (moved, handles, values) = (id.to_owned(), handles.clone(), values.clone());
                choice_row(
                    &key,
                    super::settings::row_radio_dot(selected, key.clone().into()).into_any_element(),
                    &option.label,
                    "--text-default",
                    option.description.as_deref(),
                )
                .cursor_pointer()
                .map(|row| {
                    let current = stop.is_none_or(|stop| stop == index);
                    choice_stop(row, &handles[index], current, self.keyboard_mode(), window)
                })
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if let Some(to) = radio_step(&event.keystroke.key, index, values.len()) {
                        window.focus(&handles[to], cx);
                        this.modal_radio(&moved, Some(&values[to]), cx);
                        cx.stop_propagation();
                    }
                }))
                .on_click(cx.listener(move |this, event, _, cx| {
                    if !by_enter(event) {
                        this.modal_radio(&clicked, Some(&value), cx);
                    }
                }))
                .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .child(choice_group().children(rows))
            .when(!group.required, |this| {
                // `clearButtonContainer__6hu9E`: shut while nothing is chosen. The button stays, and keeps the focus.
                let shown = motion::value(
                    motion::key(&("modal-radio-clear", id)),
                    if held.is_some() { 1. } else { 0. },
                    motion::css(200., motion::Ease::EaseInOut),
                );
                let cleared = id.to_owned();
                let mut button = modal::button(
                    "modal-radio-clear",
                    dc_intl::t("5uAtZN"),
                    Tone::Secondary,
                    move |this, _, cx| this.modal_radio(&cleared, None, cx),
                );
                button.focus = Some(self.stop(&format!("modal-radio-clear-{id}"), cx));
                this.child(
                    div()
                        .id(SharedString::from(format!("modal-radio-clear-{id}")))
                        .debug_selector(|| format!("modal-radio-clear-{id}"))
                        .flex()
                        .justify_end()
                        .mt(px(4. * shown))
                        .max_h(px(100. * shown))
                        .opacity(shown)
                        .when(shown < 1., |this| this.overflow_hidden())
                        .child(modal::small_footer_button(button, cx)),
                )
            })
            .into_any_element()
    }

    /// A checkbox row (module 568385).
    fn modal_checkbox(
        &self,
        tick: Tick,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Tick {
            id,
            index,
            value,
            label,
            description,
            checked,
            disabled,
        } = tick;
        let key = format!("modal-choice-{id}-{index}");
        let group = SharedString::from(key.clone());
        // The row fades when it is disabled, and the box with it.
        let indicator = super::server_onboarding::checkbox(checked, false).when(!disabled, |this| {
            this.group_hover(group, |style| {
                style
                    .bg(color(if checked {
                        "--checkbox-background-selected-hover"
                    } else {
                        "--checkbox-background-hover"
                    }))
                    .border_color(color(if checked {
                        "--checkbox-border-selected-hover"
                    } else {
                        "--checkbox-border-hover"
                    }))
            })
        });
        let row = choice_row(
            &key,
            indicator.into_any_element(),
            label,
            "--text-strong",
            description,
        );
        if disabled {
            return row.opacity(0.5).cursor_not_allowed().into_any_element();
        }
        let (field, value) = (id.to_owned(), value.to_owned());
        let handle = self.stop(&key, cx);
        choice_stop(
            row.cursor_pointer(),
            &handle,
            true,
            self.keyboard_mode(),
            window,
        )
        .on_click(cx.listener(move |this, event, _, cx| {
            if !by_enter(event) {
                this.modal_tick(&field, &value, cx);
            }
        }))
        .into_any_element()
    }

    fn modal_field(&self, field: &Field, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let error = self
            .interaction_ui
            .form
            .as_ref()
            .and_then(|form| form.errors.get(&field.id))
            .cloned();
        let id = field.id.clone();
        // A checkbox shows its field's label and description itself (module 713235, `lI`).
        let heading = (!matches!(field.input, Input::Checkbox(_))
            && (field.label.is_some() || error.is_some()))
        .then(|| field_heading(field, error.as_deref()));
        let input: AnyElement = match &field.input {
            Input::Radio { group, chosen } => {
                self.modal_radio_group(&id, group, chosen.as_deref(), window, cx)
            }
            Input::Checkboxes { group, ticked } => {
                let ticked = ticked.as_deref().unwrap_or_default();
                let full = group
                    .max_values
                    .is_some_and(|max| ticked.len() as u64 >= max);
                let rows: Vec<AnyElement> = group
                    .options
                    .iter()
                    .enumerate()
                    .map(|(index, option)| {
                        let checked = ticked.contains(&option.value);
                        let tick = Tick {
                            id: &id,
                            index,
                            value: &option.value,
                            label: &option.label,
                            description: option.description.as_deref(),
                            checked,
                            disabled: full && !checked,
                        };
                        self.modal_checkbox(tick, window, cx)
                    })
                    .collect();
                choice_group().children(rows).into_any_element()
            }
            Input::Checkbox(checked) => {
                let tick = Tick {
                    id: &id,
                    index: 0,
                    value: "",
                    label: field.label.as_deref().unwrap_or_default(),
                    description: field.description.as_deref(),
                    checked: *checked,
                    disabled: false,
                };
                self.modal_checkbox(tick, window, cx)
            }
            Input::Files { upload, files } => {
                let files = files.as_deref().unwrap_or_default();
                self.modal_files(&id, upload, files, error.is_some(), window, cx)
            }
            Input::Display(content) => div()
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-default"))
                .child(content.clone())
                .into_any_element(),
            Input::Text {
                editor, paragraph, ..
            } => {
                let paragraph = *paragraph;
                use gpui::Focusable as _;
                let focused = editor.read(cx).focus_handle(cx).is_focused(window);
                let FieldBorder {
                    border,
                    hover,
                    ring,
                } = field_border(error.is_some(), focused);
                // PARAGRAPH is module 103557 (`autosize`, `rows` 3, no counter): `.textArea_uI0xjn`
                // (`padding: var(--space-12) 10px`) in `.wrapper_UcGqzv`'s 1px border; autosize adds one pixel
                // (module 643135): 3 * 21 + 1 + 24 + 2. The SMALL style is a text input and keeps its 40px box.
                div()
                    .w_full()
                    .when(paragraph, |this| this.min_h(px(3. * 21. + 1. + 24. + 2.)))
                    .when(!paragraph, |this| this.h(px(40.)).flex().items_center())
                    .px(px(if paragraph { 10. } else { 12. }))
                    .when(paragraph, |this| this.py(px(12.)))
                    .rounded(px(8.))
                    .relative()
                    .border_1()
                    .border_color(color(border))
                    .bg(color("--input-background-default"))
                    .when(hover, |this| {
                        this.hover(|style| style.border_color(color("--input-border-hover")))
                    })
                    .when(ring, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top(px(-1.))
                                .left(px(-1.))
                                .right(px(-1.))
                                .bottom(px(-1.))
                                .rounded(px(8.))
                                .border_2()
                                .border_color(color("--input-border-active")),
                        )
                    })
                    .child(if paragraph {
                        editor.clone().into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .child(editor.clone())
                            .into_any_element()
                    })
                    .into_any_element()
            }
            Input::Choose {
                select,
                chosen,
                open,
            } => {
                let toggled = id.clone();
                let shown = chosen
                    .iter()
                    .map(|(_, label)| label.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                let placeholder = select
                    .placeholder
                    .clone()
                    .unwrap_or_else(|| dc_intl::tr("Make a selection").to_owned());
                let options: Vec<(String, String)> = if select.kind == model::STRING_SELECT {
                    select
                        .options
                        .iter()
                        .map(|option| (option.value.clone(), option.label.clone()))
                        .collect()
                } else {
                    let channel = self
                        .stores
                        .interactions
                        .modal
                        .as_ref()
                        .map_or(0, |modal| modal.channel_id);
                    self.entity_options(channel, select, "")
                        .into_iter()
                        .map(|entity| (entity.value, entity.label))
                        .collect()
                };
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(SharedString::from(format!("modal-select-{id}")))
                            .relative()
                            .child(self.anchor_probe(&format!("modal-select-{id}")))
                            .flex()
                            .items_center()
                            .min_h(px(40.))
                            .w_full()
                            .py(px(8.))
                            .pl(px(12.))
                            .pr(px(8.))
                            .gap(px(8.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color(if *open {
                                "--text-brand"
                            } else {
                                "--input-border-default"
                            }))
                            .bg(color("--input-background-default"))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(color(if shown.is_empty() {
                                        "--text-subtle"
                                    } else {
                                        "--text-default"
                                    }))
                                    .child(if shown.is_empty() { placeholder } else { shown }),
                            )
                            .child(icon("settings_select_chevron", 20., "--text-default"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(form) = this.interaction_ui.form.as_mut() {
                                    for field in &mut form.fields {
                                        if field.id == toggled
                                            && let Input::Choose { open, .. } = &mut field.input
                                        {
                                            *open = !*open;
                                        }
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .when(*open, |this| {
                        // A popout layer (deferred, absolute under the trigger like the select of a bot message): drawn
                        // above the dialog and outside the fields' scroll area, so the scroll area does not clip it and
                        // the dialog does not change height.
                        let anchor_key = format!("modal-select-{id}");
                        let flip_up = self
                            .tip_anchors
                            .borrow()
                            .get(anchor_key.as_str())
                            .copied()
                            .is_some_and(|b| {
                                let est_h = (options.len().min(5) as f32 * 38. + 8.).max(80.);
                                let below = self.viewport.1 - f32::from(b.bottom()) - 12.;
                                below < est_h && f32::from(b.top()) - 12. > below
                            });
                        let list = super::keyboard::outside(
                            div()
                                .id(SharedString::from(format!("modal-list-{id}")))
                                .occlude()
                                .absolute()
                                .when(!flip_up, |d| d.top(px(48.)).rounded_b(px(4.)))
                                .when(flip_up, |d| d.bottom(px(48.)).rounded_t(px(4.)))
                                .left_0()
                                .right_0()
                                .border_1()
                                .border_color(color("--border-subtle"))
                                .bg(color("--background-surface-higher"))
                                .shadow(vec![super::shadow_high()])
                                .max_h(px(5. * 38.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col(),
                            super::keyboard::Layer::InteractionSelect,
                            cx,
                        );
                        // Priority 2: above the dialog's own deferred layer (priority 1).
                        this.child(
                            deferred(list.children(options.into_iter().enumerate().map(
                                |(index, (value, label))| {
                                    let picked = chosen.iter().any(|(held, _)| *held == value);
                                    let (field, pick_value, pick_label) =
                                        (id.clone(), value.clone(), label.clone());
                                    div()
                                        .id(SharedString::from(format!(
                                            "modal-option-{id}-{index}"
                                        )))
                                        .p(px(8.))
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .cursor_pointer()
                                        .text_color(color(if picked {
                                            "--interactive-text-active"
                                        } else {
                                            "--text-strong"
                                        }))
                                        .when(picked, |this| {
                                            this.bg(color("--interactive-background-selected"))
                                        })
                                        .hover(|style| {
                                            style.bg(color("--interactive-background-hover"))
                                        })
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.modal_pick(&field, &pick_value, &pick_label, cx);
                                        }))
                                },
                            )))
                            .with_priority(2),
                        )
                    })
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .children(heading)
            .child(input)
            .into_any_element()
    }

    /// A notice at the top of the form.
    fn modal_callout(&self, text: String, critical: bool) -> AnyElement {
        let kind = if critical {
            Notice::Critical
        } else {
            Notice::Warning
        };
        notice(text, kind).mb(px(16.)).into_any_element()
    }

    /// Capture only (`interaction fill`): puts "Ada" into every text field of the open form.
    #[cfg(feature = "capture")]
    pub(super) fn fill_interaction_modal(&mut self, cx: &mut Context<Self>) -> String {
        let Some(form) = self.interaction_ui.form.as_ref() else {
            return "interaction: no form open".to_owned();
        };
        let mut filled = 0;
        for field in &form.fields {
            if let Input::Text { editor, .. } = &field.input {
                editor.update(cx, |editor, _| editor.set_text("Ada"));
                filled += 1;
            }
        }
        cx.notify();
        format!("interaction: filled {filled} text fields")
    }

    /// A select field's list is open (the layer a press outside or Escape closes).
    pub(super) fn interaction_select_is_open(&self) -> bool {
        self.interaction_ui.form.as_ref().is_some_and(|form| {
            form.fields
                .iter()
                .any(|field| matches!(field.input, Input::Choose { open: true, .. }))
        })
    }

    pub(super) fn close_interaction_selects(&mut self) {
        if let Some(form) = self.interaction_ui.form.as_mut() {
            for field in &mut form.fields {
                if let Input::Choose { open, .. } = &mut field.input {
                    *open = false;
                }
            }
        }
    }

    /// The dialog, or nothing when no form is open.
    pub(super) fn interaction_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let form = self.interaction_ui.form.as_ref()?;
        let modal = self.stores.interactions.modal.as_ref()?;
        let state = form
            .nonce
            .as_deref()
            .and_then(|nonce| self.stores.interactions.modal_state(nonce));
        let application = modal.application.display_name().to_owned();
        let mut body = div().flex().flex_col();
        if state == Some(ModalState::Errored) {
            body = body.child(self.modal_callout(dc_intl::tr(SOMETHING_WENT_WRONG).to_owned(), true));
        }
        body = body.child(self.modal_callout(
            dc_intl::msg!("dSTy/w", applicationName = application),
            false,
        ));
        let fields: Vec<AnyElement> = form
            .fields
            .iter()
            .map(|field| self.modal_field(field, window, cx))
            .collect();
        body = body.child(
            div()
                .id("interaction-modal-fields")
                // Room for what stands out of a control: its focus ring, and Remove at the corner of a file.
                .m(px(-12.))
                .p(px(12.))
                .max_h(px(404.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(24.))
                .children(fields),
        );
        let submit_tone = if state == Some(ModalState::InFlight) {
            Tone::PrimaryLoading
        } else {
            Tone::Primary
        };
        let dialog = modal::render(
            Spec {
                id: "interaction-modal",
                title: modal.title.clone().into(),
                subtitle: None,
                body: Some(body.into_any_element()),
                buttons: vec![
                    modal::button(
                        "interaction-modal-cancel",
                        dc_intl::t("ETE/oC"),
                        Tone::Secondary,
                        |this, _, _| {
                            this.close_interaction_modal();
                        },
                    ),
                    modal::button(
                        "interaction-modal-submit",
                        dc_intl::tr("Submit"),
                        submit_tone,
                        |this, _, cx| {
                            this.submit_interaction_modal(cx);
                        },
                    ),
                ],
                close: Box::new(|this, _, _| this.close_interaction_modal()),
            },
            cx,
        );
        Some(
            div()
                .absolute()
                .inset_0()
                .track_focus(&self.stop(FORM_FOCUS, cx))
                .child(dialog)
                .into_any_element(),
        )
    }
}

/// `group_oJuRbG`, and the same box around a group of checkboxes (module 390019).
fn choice_group() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .pt(px(8.))
        .pb(px(4.))
}

/// The row of a radio button or a checkbox, which is the hover group `key`: the 20px `indicator`, the label 12px after
/// it and the description under the label (`radioGroupOption_oJuRbG`, `labeled_vTUVyc`).
fn choice_row(
    key: &str,
    indicator: AnyElement,
    label: &str,
    label_color: &str,
    description: Option<&str>,
) -> Stateful<gpui::Div> {
    let selector = key.to_owned();
    div()
        .id(SharedString::from(key.to_owned()))
        .debug_selector(move || selector)
        .group(SharedString::from(key.to_owned()))
        .relative()
        .min_h(px(20.))
        .rounded(px(8.))
        .flex()
        .items_start()
        .gap(px(12.))
        .child(indicator)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color(label_color))
                        .child(label.to_owned()),
                )
                .children(description.map(|text| {
                    div()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-subtle"))
                        .child(text.to_owned())
                })),
        )
}

/// Makes a choice row take the focus, with the ring around the whole row (`ringTarget`, module 559106).
fn choice_stop(
    row: Stateful<gpui::Div>,
    handle: &gpui::FocusHandle,
    current: bool,
    keyboard_mode: bool,
    window: &Window,
) -> Stateful<gpui::Div> {
    keyboard::tab_stop(row, handle, current)
        .when(keyboard_mode && handle.is_focused(window), |row| {
            row.child(keyboard::hollow_ring(8.))
        })
}

/// A click made with Enter. A radio button and a checkbox take only Space and the mouse.
fn by_enter(event: &ClickEvent) -> bool {
    matches!(event, ClickEvent::Keyboard(click) if click.button == KeyboardButton::Enter)
}

/// The title and the description over a field (modules 742158 and 405388). The error stands in the title, which turns
/// red and loses its star (`error_csPsk2`, `errorSeparator_csPsk2`, `errorMessage_csPsk2`).
fn field_heading(field: &Field, error: Option<&str>) -> gpui::Div {
    let title = color(if error.is_some() {
        "--text-feedback-critical"
    } else {
        "--text-strong"
    });
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(8.))
                .flex()
                .flex_wrap()
                .items_baseline()
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(500.))
                .text_color(title)
                .children(
                    field
                        .label
                        .clone()
                        .map(|label| div().min_w(px(0.)).child(label)),
                )
                .when(field.required && error.is_none(), |this| {
                    this.child(
                        div()
                            .pl(px(4.))
                            .text_color(color("--text-feedback-critical"))
                            .child("*"),
                    )
                })
                .children(error.map(|error| {
                    div()
                        .min_w(px(0.))
                        .flex()
                        .text_size(px(12.))
                        .italic()
                        .when(field.label.is_some(), |this| {
                            this.child(div().flex_none().px(px(4.)).child("-"))
                        })
                        .child(div().min_w(px(0.)).child(dc_intl::tr(error).to_owned()))
                })),
        )
        .children(field.description.clone().map(|text| {
            div()
                .mb(px(8.))
                .text_size(px(14.))
                .line_height(px(20.))
                .font_weight(FontWeight(400.))
                .text_color(color("--text-default"))
                .child(text)
        }))
}

/// The body of `POST /interactions` for a submitted form (type 5): the form's `custom_id` and each field's value,
/// laid out as the form was (rows and labels around the inputs, texts between them; module 969508). The files of the
/// form join it as its `attachments` once they are up.
pub(super) fn modal_body(
    nonce: &str,
    guild: Option<Id>,
    modal: &dc_state::interactions::Modal,
    session: &str,
    values: &HashMap<String, Value>,
) -> Value {
    fn answer(component: &Component, values: &HashMap<String, Value>) -> Option<Value> {
        match component {
            Component::TextInput(input) => Some(json!({
                "type": 4,
                "custom_id": input.custom_id,
                "value": values.get(&input.id).cloned().unwrap_or(json!("")),
            })),
            Component::Select(select) => Some(json!({
                "type": select.kind,
                "custom_id": select.custom_id,
                "values": values.get(&select.id).cloned().unwrap_or(json!([])),
            })),
            Component::RadioGroup(group) => Some(json!({
                "type": model::RADIO_GROUP,
                "custom_id": group.custom_id,
                "value": values.get(&group.id),
            })),
            Component::CheckboxGroup(group) => Some(json!({
                "type": model::CHECKBOX_GROUP,
                "custom_id": group.custom_id,
                "values": values.get(&group.id),
            })),
            Component::Checkbox(checkbox) => Some(json!({
                "type": model::CHECKBOX,
                "custom_id": checkbox.custom_id,
                "value": values.get(&checkbox.id).cloned().unwrap_or(json!(false)),
            })),
            Component::FileUpload(upload) => Some(json!({
                "type": model::FILE_UPLOAD,
                "custom_id": upload.custom_id,
                "values": values.get(&upload.id),
            })),
            Component::ActionRow { components, .. } => Some(json!({
                "type": 1,
                "components": components.iter().filter_map(|inner| answer(inner, values)).collect::<Vec<_>>(),
            })),
            Component::Label { component, .. } => Some(json!({
                "type": 18,
                "component": answer(component, values),
            })),
            // Text between the fields is answered too: a form that comes back without it is refused.
            Component::TextDisplay { .. } => Some(json!({"type": 10})),
            _ => None,
        }
    }
    let mut body = json!({
        "type": 5,
        "nonce": nonce,
        "channel_id": modal.channel_id.to_string(),
        "application_id": modal.application.id.to_string(),
        "session_id": session,
        "data": {
            "id": modal.interaction_id.to_string(),
            "custom_id": modal.custom_id,
            "components": modal.components.iter().filter_map(|component| answer(component, values)).collect::<Vec<_>>(),
        },
    });
    if let Some(guild) = guild {
        body["guild_id"] = json!(guild.to_string());
    }
    body
}

/// Capture only: the sample form `interaction modal choices` opens.
#[cfg(feature = "capture")]
fn sample_choices() -> Value {
    json!([
        {"type": 18, "label": "Size", "description": "Pick the size of the shirt.", "component": {"type": 21, "custom_id": "size", "required": true, "options": [
            {"label": "Small", "value": "s"},
            {"label": "Medium", "value": "m", "description": "Fits most people", "default": true}
        ]}},
        {"type": 18, "label": "Colour", "component": {"type": 21, "custom_id": "colour", "required": false, "options": [
            {"label": "Black", "value": "black", "default": true},
            {"label": "White", "value": "white"}
        ]}},
        {"type": 18, "label": "Days", "component": {"type": 22, "custom_id": "days", "required": true, "min_values": 2, "max_values": 2, "options": [
            {"label": "Monday", "value": "mon"},
            {"label": "Wednesday", "value": "wed", "description": "In the afternoon"},
            {"label": "Friday", "value": "fri"}
        ]}},
        {"type": 18, "label": "Send me a reminder", "description": "One message on the day before.", "component": {"type": 23, "custom_id": "remind", "default": true}}
    ])
}

/// Capture only: the sample form `interaction modal files` opens.
#[cfg(feature = "capture")]
fn sample_files() -> Value {
    json!([
        {"type": 18, "label": "Receipt", "description": "A photo or a PDF of the receipt.", "component": {"type": 19, "custom_id": "receipt", "required": true, "min_values": 1, "max_values": 1, "file_types": ["image", ".pdf"]}},
        {"type": 18, "label": "Pictures", "component": {"type": 19, "custom_id": "pictures", "required": false, "min_values": 2, "max_values": 3}}
    ])
}

/// Capture only: the sample form `interaction modal` opens, with the fields of `kind`.
#[cfg(feature = "capture")]
pub(super) fn sample_modal(channel: Id, kind: &str) -> Value {
    let mut modal = sample_text_modal(channel);
    if kind == "choices" {
        modal["title"] = json!("Order a shirt");
        modal["components"] = sample_choices();
    } else if kind == "files" {
        modal["title"] = json!("Return an item");
        modal["components"] = sample_files();
    }
    modal
}

#[cfg(feature = "capture")]
fn sample_text_modal(channel: Id) -> Value {
    json!({
        "id": "5550001",
        "nonce": "sample-modal-nonce",
        "channel_id": channel.to_string(),
        "custom_id": "feedback_form",
        "title": "Send feedback",
        "application": {"id": "902", "name": "Helper", "bot": {"id": "902", "username": "Helper"}},
        "components": [
            {"type": 18, "label": "Your name", "component": {"type": 4, "custom_id": "name", "style": 1, "required": true, "min_length": 2, "max_length": 40, "placeholder": "Ada"}},
            {"type": 18, "label": "What happened", "description": "A few words are enough.", "component": {"type": 4, "custom_id": "what", "style": 2, "required": false, "max_length": 400}},
            {"type": 18, "label": "How bad", "component": {"type": 3, "custom_id": "how", "required": true, "placeholder": "Choose one", "options": [
                {"label": "Small", "value": "s"}, {"label": "Large", "value": "l"}
            ]}}
        ],
    })
}

/// Module 949548 (`319060` constants): responsive 16:9 width clamp
/// `max(320, min(viewportW - 160, min((viewportH - 52 - 160) * 16 / 9, 1280)))`.
pub(super) fn iframe_modal_width(viewport_w: f32, viewport_h: f32) -> f32 {
    const MIN_W: f32 = 320.0;
    const MAX_W: f32 = 1280.0;
    const MARGIN: f32 = 80.0;
    const HEADER_H: f32 = 52.0;
    let by_w = (viewport_w - MARGIN * 2.0).max(MIN_W);
    let by_h = ((viewport_h - HEADER_H - MARGIN * 2.0).max(180.0) * 16.0 / 9.0).min(MAX_W);
    by_w.min(by_h).clamp(MIN_W, MAX_W).round()
}

/// Module 949548 (`358415.oI`): constructs the embedded app iframe URL with `instance_id`,
/// `custom_id`, `channel_id`, and optional `guild_id` (omitted in DMs).
pub(super) fn iframe_modal_url(
    modal: &dc_state::interactions::IframeModal,
    guild_id: Option<Id>,
) -> String {
    let app_id = modal.application.id;
    let path = if modal.iframe_path.starts_with('/') {
        modal.iframe_path.as_str()
    } else {
        "/"
    };
    let mut url = format!(
        "https://{app_id}.discordsays.com{path}?instance_id={}:{}:{}&custom_id={}&channel_id={}",
        modal.channel_id, app_id, modal.custom_id, modal.custom_id, modal.channel_id
    );
    if let Some(gid) = guild_id {
        url.push_str(&format!("&guild_id={gid}"));
    }
    url
}

#[cfg(all(test, feature = "capture"))]
mod choice_tests;

#[cfg(all(test, feature = "capture"))]
mod file_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_fields_line_sits_where_the_official_caret_does() {
        // Measured on the official client: a 40px box, the caret 21px tall and 9px (9.5 laid out) from its top.
        // The line is centred in the box inside its 1px border.
        assert_eq!(FIELD_LINE_HEIGHT, 21.);
        assert_eq!(1. + (40. - 2. - FIELD_LINE_HEIGHT) / 2., 9.5);
    }

    #[test]
    fn a_focused_field_is_outlined_and_an_error_stays_red() {
        assert_eq!(
            field_border(false, false),
            FieldBorder {
                border: "--input-border-default",
                hover: true,
                ring: false,
            }
        );
        assert_eq!(
            field_border(false, true),
            FieldBorder {
                border: "--input-border-active",
                hover: false,
                ring: true,
            }
        );
        for focused in [false, true] {
            assert_eq!(
                field_border(true, focused),
                FieldBorder {
                    border: "--text-feedback-critical",
                    hover: false,
                    ring: false,
                }
            );
        }
    }

    #[test]
    fn a_missing_required_text_and_one_of_the_wrong_length_are_told_apart() {
        assert_eq!(text_error("", true, 0, 10).as_deref(), Some(REQUIRED));
        assert_eq!(text_error("", false, 0, 10), None);
        assert_eq!(
            text_error("a", true, 2, 40).as_deref(),
            Some("Must be between 2 and 40 in length.")
        );
        assert_eq!(text_error("ab", true, 2, 40), None);
        assert!(text_error(&"x".repeat(41), false, 0, 40).is_some());
    }

    #[test]
    fn a_select_needs_its_minimum_and_stops_at_its_maximum() {
        assert_eq!(picks_error(0, true, 1, 1).as_deref(), Some(REQUIRED));
        assert_eq!(picks_error(0, false, 1, 3), None);
        assert_eq!(
            picks_error(1, false, 2, 3).as_deref(),
            Some("Select at least 2")
        );
        assert_eq!(
            picks_error(4, false, 1, 3).as_deref(),
            Some("Select at most 3")
        );
        assert_eq!(picks_error(2, true, 1, 3), None);
    }

    #[test]
    fn the_submit_body_keeps_the_form_layout_and_names_the_application() {
        let modal = dc_state::interactions::Modal {
            interaction_id: 7,
            nonce: None,
            channel_id: 3,
            custom_id: "form".to_owned(),
            application: dc_state::interactions::Application {
                id: 9,
                name: "App".to_owned(),
                icon: None,
                bot_name: None,
                bot_id: None,
            },
            title: "T".to_owned(),
            components: dc_state::components::parse(&json!([
                {"type": 18, "component": {"type": 4, "custom_id": "name", "style": 1}},
                {"type": 1, "components": [{"type": 4, "custom_id": "more", "style": 2}]},
                {"type": 10, "content": "a note"},
                {"type": 18, "label": "Who", "component": {"type": 7, "custom_id": "who"}}
            ])),
        };
        let mut values = HashMap::new();
        values.insert("3,0".to_owned(), json!(["12"]));
        values.insert("0".to_owned(), json!("Ada"));
        values.insert("1,0".to_owned(), json!("hi"));
        let body = modal_body("n1", Some(5), &modal, "sess", &values);
        assert_eq!(body["type"], 5);
        assert_eq!(body["application_id"], "9");
        assert_eq!(body["guild_id"], "5");
        assert_eq!(body["data"]["id"], "7");
        assert_eq!(body["data"]["custom_id"], "form");
        assert_eq!(body["data"]["components"][0]["type"], 18);
        assert_eq!(
            body["data"]["components"][0]["component"]["custom_id"],
            "name"
        );
        assert_eq!(
            body["data"]["components"][1]["components"][0]["value"],
            "hi"
        );
        assert_eq!(body["data"]["components"][2], json!({"type": 10}));
        assert_eq!(
            body["data"]["components"][3],
            json!({"type": 18, "component": {"type": 7, "custom_id": "who", "values": ["12"]}})
        );
    }

    #[test]
    fn a_component_body_for_a_message_names_the_press() {
        let message = dc_state::Message::from_value(&json!({
            "id": "10", "channel_id": "3", "type": 0, "content": "", "flags": 0,
            "timestamp": "2026-11-11T10:00:00.000000+00:00",
            "author": {"id": "9", "username": "bot", "bot": true},
            "application_id": "8",
            "components": [{"type": 1, "components": [
                {"type": 2, "style": 1, "label": "Go", "custom_id": "go"},
                {"type": 3, "custom_id": "pick", "options": [{"label": "A", "value": "a"}]}
            ]}]
        }))
        .unwrap();
        let button = &message.extra.components[0];
        let Component::ActionRow { components, .. } = button else {
            panic!("row");
        };
        let body = super::super::interaction_flow::component_body(
            "n",
            Some(1),
            &message,
            &components[0],
            "s",
            None,
        );
        assert_eq!(body["type"], 3);
        assert_eq!(body["application_id"], "8");
        assert_eq!(body["message_id"], "10");
        assert_eq!(body["data"]["component_type"], 2);
        assert_eq!(body["data"]["custom_id"], "go");
        let values = ["a".to_owned()];
        let select = super::super::interaction_flow::component_body(
            "n",
            None,
            &message,
            &components[1],
            "s",
            Some(&values),
        );
        assert_eq!(select["data"]["values"][0], "a");
        assert_eq!(select["data"]["type"], 3);
        assert!(select["guild_id"].is_null());
    }

    #[test]
    fn iframe_modal_949548_width_clamp_and_url() {
        assert!(!dc_intl::t("WAI6xu").is_empty());
        assert_eq!(iframe_modal_width(1280., 720.), 903.);
        assert_eq!(iframe_modal_width(400., 300.), 320.);
        assert_eq!(iframe_modal_width(3000., 2000.), 1280.);
        let modal = dc_state::interactions::IframeModal {
            interaction_id: 1,
            channel_id: 22,
            custom_id: "pick".into(),
            title: "Pick".into(),
            iframe_path: "/embed/a".into(),
            application: dc_state::interactions::Application {
                id: 99,
                name: "Game".into(),
                icon: None,
                bot_name: None,
                bot_id: None,
            },
            bot_verified: false,
        };
        let dm_url = iframe_modal_url(&modal, None);
        assert!(dm_url.contains("instance_id=22:99:pick"));
        assert!(!dm_url.contains("guild_id="));
        let guild_url = iframe_modal_url(&modal, Some(777));
        assert!(guild_url.ends_with("&guild_id=777"));
    }

    #[test]
    fn enter_submits_a_form_with_one_short_field_only() {
        let rule = |components: Value| enter_submits(&dc_state::components::parse(&components));
        let short = |id: &str| json!({"type": 18, "label": id, "component": {"type": 4, "custom_id": id, "style": 1}});
        let paragraph = |id: &str| json!({"type": 18, "label": id, "component": {"type": 4, "custom_id": id, "style": 2}});
        let strings = json!({"type": 18, "label": "s", "component": {"type": 3, "custom_id": "s", "options": [{"label": "A", "value": "a"}]}});
        let users = json!({"type": 18, "label": "u", "component": {"type": 5, "custom_id": "u"}});
        // One short field, alone or with paragraphs and a string select (no input of its own).
        assert!(rule(json!([short("a")])));
        assert!(rule(json!([short("a"), paragraph("b"), strings])));
        assert!(rule(
            json!([{"type": 1, "components": [{"type": 4, "custom_id": "a", "style": 1}]}])
        ));
        // Two fields that block implicit submission: Enter does nothing.
        assert!(!rule(json!([short("a"), short("b")])));
        assert!(!rule(json!([short("a"), users])));
        // Only paragraphs: Enter starts new lines.
        assert!(!rule(json!([paragraph("a"), paragraph("b")])));
    }

    #[test]
    fn a_texts_length_is_counted_in_utf16_units() {
        // One emoji is two UTF-16 code units, as `value.length` counts it.
        assert_eq!(text_error("😀", true, 2, 4), None);
        assert!(text_error("😀😀😀", true, 0, 4).is_some());
    }

    #[test]
    fn optional_text_input_with_min_length_accepts_empty() {
        assert_eq!(text_error("", false, 5, 50), None);
        assert!(text_error("abc", false, 5, 50).is_some());
        assert_eq!(text_error("abcde", false, 5, 50), None);
        assert!(text_error("", true, 5, 50).is_some());
    }
}

// gpui's test context comes with the capture feature's `test-support`.
#[cfg(all(test, feature = "capture"))]
mod focus_tests {
    use super::*;
    use gpui::{Focusable as _, Render, size};

    fn input(id: &str, paragraph: bool) -> model::TextInput {
        model::TextInput {
            id: id.to_owned(),
            custom_id: None,
            paragraph,
            label: None,
            value: None,
            placeholder: None,
            disabled: false,
            required: true,
            min_length: None,
            max_length: None,
        }
    }

    /// A form in a window, wired as `open_interaction_modal` wires it: Enter in a field submits through
    /// `enter_submits`, `form_values` and `modal_body`.
    struct Harness {
        modal: dc_state::interactions::Modal,
        fields: Vec<Field>,
        posted: Vec<Value>,
        errors: HashMap<String, String>,
        _events: Vec<Subscription>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .w(px(300.))
                .children(self.fields.iter().filter_map(|field| match &field.input {
                    Input::Text { editor, .. } => Some(div().w_full().child(editor.clone())),
                    _ => None,
                }))
        }
    }

    fn style() -> crate::editor::EditorStyle {
        crate::editor::EditorStyle {
            font: gpui::font("Arial"),
            size: 16.,
            line_height: 22.,
            text: gpui::white().into(),
            placeholder: gpui::white().into(),
            placeholder_italic: false,
            selection: gpui::black().into(),
            caret: gpui::white().into(),
        }
    }

    fn open(
        cx: &mut gpui::TestAppContext,
        components: Value,
    ) -> (Entity<Harness>, &mut gpui::VisualTestContext) {
        let (harness, cx) = cx.add_window_view(|_, cx| {
            let modal = dc_state::interactions::Modal {
                interaction_id: 7,
                nonce: None,
                channel_id: 3,
                custom_id: "feedback_form".to_owned(),
                application: dc_state::interactions::Application {
                    id: 9,
                    name: "Helper".to_owned(),
                    icon: None,
                    bot_name: None,
                    bot_id: None,
                },
                title: "Send feedback".to_owned(),
                components: dc_state::components::parse(&components),
            };
            let submits = enter_submits(&modal.components);
            let mut events = Vec::new();
            let mut make = |input: &model::TextInput| -> Entity<Editor> {
                let editor = cx.new(|cx| field_editor(input, style(), cx));
                events.push(cx.subscribe(
                    &editor,
                    move |this: &mut Harness, _, event: &EditorEvent, cx| {
                        if matches!(event, EditorEvent::Submit(_)) && submits {
                            let (values, errors) = form_values(&this.fields, cx);
                            if errors.is_empty() {
                                this.posted
                                    .push(modal_body("n1", None, &this.modal, "s", &values));
                            }
                            this.errors = errors;
                        }
                    },
                ));
                editor
            };
            let mut fields = Vec::new();
            for component in &modal.components {
                field_of(component, None, None, &mut fields, &mut make);
            }
            Harness {
                modal,
                fields,
                posted: Vec::new(),
                errors: HashMap::new(),
                _events: events,
            }
        });
        cx.run_until_parked();
        (harness, cx)
    }

    fn editor(
        harness: &Entity<Harness>,
        index: usize,
        cx: &gpui::VisualTestContext,
    ) -> Entity<Editor> {
        harness.read_with(cx, |harness, _| {
            let texts: Vec<Entity<Editor>> = harness
                .fields
                .iter()
                .filter_map(|field| match &field.input {
                    Input::Text { editor, .. } => Some(editor.clone()),
                    _ => None,
                })
                .collect();
            texts[index].clone()
        })
    }

    fn focus(editor: &Entity<Editor>, cx: &mut gpui::VisualTestContext) {
        let editor = editor.clone();
        cx.update(|window, cx| window.focus(&editor.read(cx).focus_handle(cx), cx));
        cx.run_until_parked();
    }

    fn text(editor: &Entity<Editor>, cx: &gpui::VisualTestContext) -> String {
        editor.read_with(cx, |editor, _| editor.text().to_owned())
    }

    #[test]
    fn people_and_roles_a_form_preselects_are_chosen_when_it_opens() {
        super::super::jump::first_page_tests::with_window(|cx| {
            let (root, _queue, cx) = super::super::jump::first_page_tests::root(cx);
            root.update(cx, |root, cx| {
                root.stores.interactions.modal = Some(dc_state::interactions::Modal {
                    interaction_id: 7,
                    nonce: None,
                    channel_id: 3,
                    custom_id: "allowed".to_owned(),
                    application: dc_state::interactions::Application {
                        id: 9,
                        name: "Helper".to_owned(),
                        icon: None,
                        bot_name: None,
                        bot_id: None,
                    },
                    title: "Allowed".to_owned(),
                    components: dc_state::components::parse(&json!([
                        {"type": 18, "label": "Who", "component": {"type": 7, "custom_id": "who", "max_values": 5,
                            "default_values": [{"id": "77", "type": "user"}, {"id": "88", "type": "role"}]}}
                    ])),
                });
                root.open_interaction_modal(cx);
                let fields = &root.interaction_ui.form.as_ref().unwrap().fields;
                let (values, errors) = form_values(fields, cx);
                assert!(errors.is_empty());
                assert_eq!(values["0,0"], json!(["77", "88"]));
            });
        });
    }

    /// The form of issue #224: one short field and a paragraph. Typing and Enter submit the typed value under the
    /// form's and the field's custom ids, and the field keeps its text.
    #[gpui::test]
    fn enter_in_the_only_short_field_submits_what_was_typed(cx: &mut gpui::TestAppContext) {
        let (harness, cx) = open(
            cx,
            json!([
                {"type": 18, "label": "Your name", "component": {"type": 4, "custom_id": "name", "style": 1, "required": true, "min_length": 2, "max_length": 40}},
                {"type": 18, "label": "What happened", "component": {"type": 4, "custom_id": "what", "style": 2, "required": false}}
            ]),
        );
        let name = editor(&harness, 0, cx);
        focus(&name, cx);
        cx.simulate_input("Ada");
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&name, cx), "Ada");
        harness.read_with(cx, |harness, _| {
            assert!(harness.errors.is_empty(), "{:?}", harness.errors);
            assert_eq!(harness.posted.len(), 1);
            let body = &harness.posted[0];
            assert_eq!(body["type"], 5);
            assert_eq!(body["data"]["custom_id"], "feedback_form");
            let name = &body["data"]["components"][0]["component"];
            assert_eq!(name["custom_id"], "name");
            assert_eq!(name["value"], "Ada");
            assert_eq!(
                body["data"]["components"][1]["component"]["custom_id"],
                "what"
            );
        });
        // A second Enter (after a failed submit, say) sends the same text again.
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&name, cx), "Ada");
        harness.read_with(cx, |harness, _| {
            assert_eq!(harness.posted.len(), 2);
            assert_eq!(
                harness.posted[1]["data"]["components"][0]["component"]["value"],
                "Ada"
            );
        });
    }

    /// With two short fields Enter does nothing: no submit, and both keep their text.
    #[gpui::test]
    fn enter_with_two_short_fields_keeps_the_text_and_does_not_submit(
        cx: &mut gpui::TestAppContext,
    ) {
        let (harness, cx) = open(
            cx,
            json!([
                {"type": 18, "label": "First", "component": {"type": 4, "custom_id": "first", "style": 1}},
                {"type": 18, "label": "Last", "component": {"type": 4, "custom_id": "last", "style": 1}}
            ]),
        );
        let first = editor(&harness, 0, cx);
        focus(&first, cx);
        cx.simulate_input("Ada");
        cx.simulate_keystrokes("enter");
        assert_eq!(text(&first, cx), "Ada");
        harness.read_with(cx, |harness, _| assert!(harness.posted.is_empty()));
    }

    /// A paragraph is a text area: Enter and Shift+Enter start a new line and never submit.
    #[gpui::test]
    fn enter_and_shift_enter_in_a_paragraph_start_a_new_line(cx: &mut gpui::TestAppContext) {
        let (harness, cx) = open(
            cx,
            json!([
                {"type": 18, "label": "Your name", "component": {"type": 4, "custom_id": "name", "style": 1}},
                {"type": 18, "label": "What happened", "component": {"type": 4, "custom_id": "what", "style": 2}}
            ]),
        );
        let what = editor(&harness, 1, cx);
        focus(&what, cx);
        cx.simulate_input("a");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("b");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("c");
        assert_eq!(text(&what, cx), "a\nb\nc");
        harness.read_with(cx, |harness, _| assert!(harness.posted.is_empty()));
    }

    /// Tab and Shift+Tab move between a bot form's fields, short and paragraph alike.
    #[gpui::test]
    fn tab_moves_between_the_fields_of_a_form(cx: &mut gpui::TestAppContext) {
        struct Form([Entity<Editor>; 2]);
        impl Render for Form {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().children(self.0.iter().cloned())
            }
        }
        let style = || crate::editor::EditorStyle {
            font: gpui::font("Arial"),
            size: 16.,
            line_height: 22.,
            text: gpui::white().into(),
            placeholder: gpui::white().into(),
            placeholder_italic: false,
            selection: gpui::black().into(),
            caret: gpui::white().into(),
        };
        let window = cx.open_window(size(px(240.), px(200.)), |_, cx| {
            Form([
                cx.new(|cx| field_editor(&input("name", false), style(), cx)),
                cx.new(|cx| field_editor(&input("about", true), style(), cx)),
            ])
        });
        cx.run_until_parked();
        window
            .update(cx, |form, window, cx| {
                let first = form.0[0].read(cx).focus_handle(cx);
                let second = form.0[1].read(cx).focus_handle(cx);
                window.focus(&first, cx);
                window.focus_next(cx);
                assert!(second.is_focused(window));
                window.focus_prev(cx);
                assert!(first.is_focused(window));
            })
            .unwrap();
    }
}
