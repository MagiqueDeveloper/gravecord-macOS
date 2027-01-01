//! "Multi-Factor Authentication" (modules 397404 and 522238): the dialog a request opens when the server wants the
//! password or a second factor first. The request waits in `dc_http` ([`dc_http::MfaAsk`]); this holds what the person
//! sees and sends the answer. Closing the dialog drops its channel, and the request ends with the refusal it had.
//!
//! Sizes from `design/dom/login/mfa-*.json`, the same component on the login page, in the frame of the 400px modal.

use super::modal::{self, Tone};
use super::{Root, color, icon};
use crate::editor::{Editor, EditorEvent};
use dc_http::{MfaAnswer, MfaAsk, MfaKind, MfaMethod, MfaReply};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, FontWeight, IntoElement, SharedString,
    Subscription, Task, Window, deferred, div, prelude::*, px,
};
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use zeroize::Zeroizing;

/// Seconds before a backup code can be used (`useState(10)` of the warning).
const BACKUP_WAIT: u8 = 10;
/// Shown when the server gave no message, and for every failure of a passkey.
const GENERIC_ERROR: &str = "xSCvBf";
/// Not a Discord string: shown when the account can only answer with what this app does not have.
const UNSUPPORTED: &str = "This account can only confirm it's you in a way this app doesn't support here. Do this in the official Discord client instead.";

/// The slides of module 397404, and the note for an account none of them fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slide {
    Select,
    WebAuthn,
    Totp,
    Sms,
    Password,
    BackupWarning,
    Backup,
    Unsupported,
}

impl Slide {
    /// Where picking a method leads: a backup code has its warning first.
    fn of(kind: MfaKind) -> Self {
        match kind {
            MfaKind::WebAuthn => Self::WebAuthn,
            MfaKind::Totp => Self::Totp,
            MfaKind::Sms => Self::Sms,
            MfaKind::Password => Self::Password,
            MfaKind::Backup => Self::BackupWarning,
        }
    }

    fn typed(self) -> Option<Typed> {
        match self {
            Self::Totp => Some(Typed::code(MfaKind::Totp, 6)),
            Self::Sms => Some(Typed::code(MfaKind::Sms, 10)),
            Self::Password => Some(Typed {
                kind: MfaKind::Password,
                label: "CIGa+7",
                placeholder: None,
                max: usize::MAX,
            }),
            Self::Backup => Some(Typed {
                kind: MfaKind::Backup,
                label: "C/ZAw/",
                placeholder: Some("fZSi1D"),
                max: 11,
            }),
            Self::Select | Self::WebAuthn | Self::BackupWarning | Self::Unsupported => None,
        }
    }
}

/// The field of a slide with one.
struct Typed {
    kind: MfaKind,
    label: &'static str,
    placeholder: Option<&'static str>,
    /// `maxLength`.
    max: usize,
}

impl Typed {
    fn code(kind: MfaKind, max: usize) -> Self {
        Self {
            kind,
            label: "HZPBOd",
            placeholder: Some("tARzgo"),
            max,
        }
    }

    /// Whether Confirm takes the text.
    fn complete(&self, text: &str) -> bool {
        let length = text.chars().count();
        match self.kind {
            MfaKind::Backup => length >= 8,
            MfaKind::Password => length > 0,
            _ => length == 6,
        }
    }

    /// `data` of the answer: a backup code goes without its dashes.
    fn data(&self, text: &str) -> Zeroizing<String> {
        Zeroizing::new(match self.kind {
            MfaKind::Backup => text.replace('-', ""),
            _ => text.to_owned(),
        })
    }
}

/// The label of a method in the list (module 611248).
fn method_label(kind: MfaKind) -> &'static str {
    dc_intl::t(match kind {
        MfaKind::WebAuthn => "gTH4Dp",
        MfaKind::Totp => "nXKmyf",
        MfaKind::Sms => "ZbVwZW",
        MfaKind::Password => "8F6hKS",
        MfaKind::Backup => "vhSRKf",
    })
}

/// The methods this build can answer with: a passkey needs the system's prompt.
fn usable(mut methods: Vec<MfaMethod>, passkeys: bool) -> Vec<MfaMethod> {
    methods.retain(|method| passkeys || method.kind() != MfaKind::WebAuthn);
    methods
}

fn passkeys_available() -> bool {
    !crate::webauthn::real_calls() || dc_webauthn::is_available()
}

/// The dialogs that are open: the first asked is shown, the others wait behind it.
#[derive(Default)]
pub(super) struct MfaSteps {
    open: VecDeque<Step>,
    next: u64,
    /// The other ends of the dialogs a script opened, which no request waits for.
    #[cfg(feature = "capture")]
    staged: Vec<(
        tokio::sync::mpsc::UnboundedReceiver<MfaAnswer>,
        UnboundedSender<MfaReply>,
    )>,
}

impl MfaSteps {
    pub(super) fn is_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// The field that is shown, for a capture that reads the text of every open one.
    #[cfg(feature = "capture")]
    pub(super) fn editor(&self) -> Option<Entity<Editor>> {
        let step = self.open.front()?;
        step.slide.typed()?;
        Some(step.code.clone())
    }

    fn step(&mut self, id: u64) -> Option<&mut Step> {
        self.open.iter_mut().find(|step| step.id == id)
    }
}

struct Step {
    id: u64,
    methods: Vec<MfaMethod>,
    answers: UnboundedSender<MfaAnswer>,
    slide: Slide,
    /// Whether it has been shown: a code is texted only then.
    entered: bool,
    /// Counts the slides shown, so the reply to one that was left is not drawn on the next.
    turn: u32,
    /// The turn of every answer sent and not replied to yet, oldest first.
    sent: VecDeque<u32>,
    code: Entity<Editor>,
    /// The dialog itself, which has focus on a slide without a field: keys must not reach what is under it.
    frame: FocusHandle,
    _events: Subscription,
    error: Option<SharedString>,
    /// The answer is being checked, or the passkey prompt is open.
    busy: bool,
    texting: bool,
    /// The masked number the code went to.
    phone: Option<String>,
    countdown: u8,
    /// The password is shown as text.
    revealed: bool,
    wants_focus: Cell<bool>,
    _replies: Task<()>,
    /// The countdown or the passkey prompt of the current slide.
    waiting: Option<Task<()>>,
}

impl Step {
    fn send(&mut self, answer: MfaAnswer) {
        if self.answers.send(answer).is_ok() {
            self.sent.push_back(self.turn);
        }
    }

    fn text_a_code(&mut self) {
        self.texting = true;
        self.send(MfaAnswer::SendSms);
    }
}

impl Root {
    /// `openMFAModal`: a request waits for the person.
    pub(super) fn open_mfa_step(&mut self, ask: MfaAsk, cx: &mut Context<Self>) {
        let MfaAsk {
            methods,
            answers,
            mut replies,
        } = ask;
        let id = self.mfa_steps.next;
        self.mfa_steps.next += 1;
        let methods = usable(methods, passkeys_available());
        let code = cx.new(|cx| {
            let mut editor = Editor::new(super::editor_style(), cx);
            editor.set_scrolling_single_line();
            editor.set_keeps_text(true);
            editor.set_tab_stop(true, cx);
            editor
        });
        let events = cx.subscribe(&code, move |this, _, event: &EditorEvent, cx| match event {
            EditorEvent::Submit(_) => this.submit_mfa_step(id, cx),
            EditorEvent::Edited => this.mfa_step_edited(id, cx),
            EditorEvent::Cancel => this.close_mfa_step(id, cx),
        });
        let heard = cx.spawn(async move |this, cx| {
            while let Some(reply) = replies.recv().await {
                let told = this.update(cx, |this, cx| this.mfa_step_replied(id, reply, cx));
                if told.is_err() {
                    return;
                }
            }
            // The request went on with its token, or ended.
            this.update(cx, |this, cx| this.close_mfa_step(id, cx)).ok();
        });
        self.mfa_steps.open.push_back(Step {
            id,
            slide: match methods.first() {
                Some(first) => Slide::of(first.kind()),
                None => Slide::Unsupported,
            },
            methods,
            answers,
            entered: false,
            turn: 0,
            sent: VecDeque::new(),
            code,
            frame: cx.focus_handle(),
            _events: events,
            error: None,
            busy: false,
            texting: false,
            phone: None,
            countdown: 0,
            revealed: false,
            wants_focus: Cell::new(false),
            _replies: heard,
            waiting: None,
        });
        self.enter_front_mfa_step(cx);
    }

    fn enter_front_mfa_step(&mut self, cx: &mut Context<Self>) {
        if let Some(step) = self.mfa_steps.open.front()
            && !step.entered
        {
            let (id, slide) = (step.id, step.slide);
            self.mfa_step_to(id, slide, cx);
        }
        cx.notify();
    }

    /// Shows a slide afresh, as the official one mounts it.
    fn mfa_step_to(&mut self, id: u64, slide: Slide, cx: &mut Context<Self>) {
        let Some(step) = self.mfa_steps.step(id) else {
            return;
        };
        step.entered = true;
        step.slide = slide;
        step.turn += 1;
        step.error = None;
        step.busy = false;
        step.texting = false;
        step.phone = None;
        step.revealed = false;
        step.waiting = None;
        step.wants_focus.set(true);
        let placeholder = slide
            .typed()
            .and_then(|typed| typed.placeholder)
            .map(|key| dc_intl::t(key).to_owned())
            .unwrap_or_default();
        step.code.update(cx, |editor, _| {
            editor.set_text("");
            editor.set_disabled(false);
            editor.set_masked(slide == Slide::Password);
            editor.set_placeholder(placeholder);
        });
        match slide {
            Slide::Sms => step.text_a_code(),
            Slide::BackupWarning => {
                step.countdown = BACKUP_WAIT;
                step.waiting = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let left = this.update(cx, |this, cx| {
                            let step = this.mfa_steps.step(id)?;
                            step.countdown = step.countdown.saturating_sub(1);
                            cx.notify();
                            Some(step.countdown)
                        });
                        if !matches!(left, Ok(Some(1..))) {
                            return;
                        }
                    }
                }));
            }
            _ => {}
        }
        cx.notify();
    }

    fn mfa_step_edited(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(step) = self.mfa_steps.step(id) else {
            return;
        };
        let Some(typed) = step.slide.typed() else {
            return;
        };
        // Only the backup code's `onChange` clears the message.
        if typed.kind == MfaKind::Backup {
            step.error = None;
        }
        step.code.update(cx, |editor, _| {
            if let Some((end, _)) = editor.text().char_indices().nth(typed.max) {
                let cut = Zeroizing::new(editor.text()[..end].to_owned());
                editor.set_text(&cut);
            }
        });
        cx.notify();
    }

    fn submit_mfa_step(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(step) = self.mfa_steps.step(id) else {
            return;
        };
        let Some(typed) = step.slide.typed() else {
            return;
        };
        let text = Zeroizing::new(step.code.read(cx).text().to_owned());
        if step.busy || !typed.complete(&text) {
            return;
        }
        step.busy = true;
        // Only the app code's slide clears the message before the answer.
        if typed.kind == MfaKind::Totp {
            step.error = None;
        }
        step.code.update(cx, |editor, _| editor.set_disabled(true));
        step.send(MfaAnswer::Finish {
            kind: typed.kind,
            data: typed.data(&text),
        });
        cx.notify();
    }

    fn mfa_step_replied(&mut self, id: u64, reply: MfaReply, cx: &mut Context<Self>) {
        let Some(step) = self.mfa_steps.step(id) else {
            return;
        };
        // The slide that asked is gone, and with it the place for its answer.
        if step.sent.pop_front() != Some(step.turn) {
            return;
        }
        let shown = |message: Option<String>| -> SharedString {
            message.map_or_else(|| dc_intl::t(GENERIC_ERROR).into(), Into::into)
        };
        match reply {
            MfaReply::SmsSent(phone) => {
                step.texting = false;
                step.phone = Some(phone);
            }
            MfaReply::SmsFailed(message) => {
                step.texting = false;
                step.error = Some(shown(message));
            }
            MfaReply::Refused(message) => {
                step.busy = false;
                step.error = Some(if step.slide == Slide::WebAuthn {
                    dc_intl::t(GENERIC_ERROR).into()
                } else {
                    shown(message)
                });
                step.code.update(cx, |editor, _| editor.set_disabled(false));
                step.wants_focus.set(true);
            }
        }
        cx.notify();
    }

    /// Asks the system for the passkey or security key, and sends the credential.
    fn mfa_step_passkey(&mut self, id: u64, window: isize, cx: &mut Context<Self>) {
        let Some(step) = self.mfa_steps.step(id) else {
            return;
        };
        let challenge = step.methods.iter().find_map(|method| match method {
            MfaMethod::WebAuthn(challenge) => Some(challenge.clone()),
            _ => None,
        });
        let Some(challenge) = challenge.filter(|_| !step.busy) else {
            return;
        };
        step.busy = true;
        step.error = None;
        let answer = crate::webauthn::start(crate::webauthn::Kind::Get, window, challenge);
        step.waiting = Some(cx.spawn(async move |this, cx| {
            let answer = answer
                .await
                .unwrap_or(Err(dc_webauthn::Error::Cancelled));
            this.update(cx, |this, cx| {
                let Some(step) = this.mfa_steps.step(id) else {
                    return;
                };
                match answer {
                    Ok(credential) => step.send(MfaAnswer::Finish {
                        kind: MfaKind::WebAuthn,
                        data: Zeroizing::new(credential),
                    }),
                    Err(_) => {
                        step.busy = false;
                        step.error = Some(dc_intl::t(GENERIC_ERROR).into());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The dialog goes; a request that still waits for it is cancelled by that.
    fn close_mfa_step(&mut self, id: u64, cx: &mut Context<Self>) {
        self.mfa_steps.open.retain(|step| step.id != id);
        self.enter_front_mfa_step(cx);
    }

    /// Escape: closes the dialog that is shown. `false` when none is.
    pub(super) fn mfa_step_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.mfa_steps.open.front().map(|step| step.id) else {
            return false;
        };
        self.close_mfa_step(id, cx);
        true
    }

    pub(super) fn mfa_step_modal(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const MODAL: &str = "mfa-step-modal";
        let step = self.mfa_steps.open.front()?;
        let id = step.id;
        let typed = step.slide.typed();
        let field = step.code.focus_handle(cx);
        if step.wants_focus.take() {
            window.focus(if typed.is_some() { &field } else { &step.frame }, cx);
        }
        let focused = typed.is_some() && field.is_focused(window);

        let subtitle: Option<SharedString> = match step.slide {
            Slide::Select => Some(dc_intl::t("XQaT+8").into()),
            Slide::Sms => Some(match &step.phone {
                Some(phone) => {
                    dc_intl::format("8r6h7+", &[("phoneNumber", phone.as_str().into())]).into()
                }
                None => dc_intl::t("LQdCQE").into(),
            }),
            Slide::BackupWarning => Some(dc_intl::t("c5J7O0").into()),
            _ => None,
        };
        let error = step.error.clone().map(|message| {
            div()
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-feedback-critical"))
                .child(message)
        });
        let content: Option<AnyElement> = match (step.slide, &typed) {
            (Slide::Select, _) => Some(
                div()
                    .flex()
                    .flex_col()
                    .children(
                        step.methods
                            .iter()
                            .map(|method| Self::mfa_method_row(id, method.kind(), cx)),
                    )
                    .into_any_element(),
            ),
            (Slide::BackupWarning, _) => Some(backup_warning(step.countdown)),
            (Slide::Unsupported, _) => Some(paragraph(dc_intl::tr(UNSUPPORTED).into()).into_any_element()),
            (_, Some(typed)) => Some(
                div()
                    .flex()
                    .flex_col()
                    .child(Self::mfa_field(step, typed, focused, cx))
                    .children(error.map(|error| error.mt(px(8.))))
                    .into_any_element(),
            ),
            (_, None) => error.map(IntoElement::into_any_element),
        };
        let has_content = content.is_some();

        let mut buttons = Vec::new();
        if step.methods.len() > 1 && step.slide != Slide::Select {
            buttons.push(modal::button(
                "mfa-step-else",
                dc_intl::t("Tot4EC"),
                Tone::Secondary,
                move |this, _, cx| this.mfa_step_to(id, Slide::Select, cx),
            ));
        }
        let loading = |on: bool| {
            if on {
                Tone::PrimaryLoading
            } else {
                Tone::Primary
            }
        };
        match step.slide {
            Slide::Select => {}
            Slide::WebAuthn => buttons.push(modal::button(
                "mfa-step-passkey",
                dc_intl::t("Xr3Eks"),
                loading(step.busy),
                move |this, window, cx| {
                    let parent = crate::webauthn::parent(window);
                    this.mfa_step_passkey(id, parent, cx);
                },
            )),
            Slide::BackupWarning => buttons.push(modal::button(
                "mfa-step-sure",
                dc_intl::t("oyjspn"),
                loading(step.countdown > 0),
                move |this, _, cx| this.mfa_step_to(id, Slide::Backup, cx),
            )),
            Slide::Unsupported => buttons.push(modal::button(
                "mfa-step-close-note",
                dc_intl::tr("Close"),
                Tone::Primary,
                move |this, _, cx| this.close_mfa_step(id, cx),
            )),
            Slide::Totp | Slide::Sms | Slide::Password | Slide::Backup => {
                let complete = typed
                    .as_ref()
                    .is_some_and(|typed| typed.complete(step.code.read(cx).text()));
                buttons.push(modal::button(
                    "mfa-step-confirm",
                    dc_intl::t("cY+Oob"),
                    if step.busy || complete {
                        loading(step.busy)
                    } else {
                        Tone::PrimaryDisabled
                    },
                    move |this, _, cx| this.submit_mfa_step(id, cx),
                ));
            }
        }
        let buttons: Vec<AnyElement> = buttons
            .into_iter()
            .map(|button| {
                div()
                    .w_full()
                    .flex()
                    .child(modal::footer_button(button, cx))
                    .into_any_element()
            })
            .collect();

        let heading = |text: SharedString, size: f32, line: f32| {
            div()
                .text_size(px(size))
                .line_height(px(line))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-strong"))
                .child(text)
        };
        let close = super::keyboard::inset_ring_when_focused(div().id("mfa-step-close"))
            .focusable()
            .tab_index(0)
            .absolute()
            .top(px(12.))
            .right(px(12.))
            .size(px(40.))
            .rounded(px(8.))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(
                "modal_close",
                20.,
                "--control-icon-only-icon-default",
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.close_mfa_step(id, cx)));
        let pose = super::motion::modal_pose(MODAL);
        let card = div()
            .id(MODAL)
            .debug_selector(|| MODAL.into())
            .track_focus(&step.frame)
            .occlude()
            .relative()
            .opacity(pose.opacity)
            .paint_scale(pose.scale, gpui::point(0.5, 0.5))
            .w_full()
            .max_w(px(400.))
            .max_h_full()
            .pt(px(8.))
            .pb(px(16.))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(super::settings::client_theme::solid(
                "--background-surface-high",
            ))
            .shadow(vec![super::shadow_high()])
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(24.))
                    .pt(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    // The title keeps clear of the close button.
                    .child(heading(dc_intl::t("saHocI").into(), 24., 32.).pr(px(28.)))
                    .children(subtitle.map(|text| heading(text, 20., 24.))),
            )
            .children(content.map(|content| {
                div()
                    .id("mfa-step-body")
                    .flex_shrink_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p(px(24.))
                    .child(content)
            }))
            .when(!buttons.is_empty(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .when(!has_content, |this| this.pt(px(24.)))
                        .px(px(24.))
                        .pb(px(24.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(buttons),
                )
            })
            .child(close);
        Some(
            deferred(
                div()
                    .id("mfa-step-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(pose.dim(color("--background-scrim")))
                    .px(px(24.))
                    .py(px(56.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| this.close_mfa_step(id, cx)))
                    .child(card),
            ).stacked()
            // Over every dialog whose button may have sent the request.
            .with_priority(122)
            .into_any_element(),
        )
    }

    fn mfa_method_row(id: u64, kind: MfaKind, cx: &mut Context<Self>) -> AnyElement {
        super::keyboard::inset_ring_when_focused(
            div().id(SharedString::from(format!("mfa-step-pick-{}", kind.name()))),
        )
        .focusable()
        .tab_index(0)
        .mb(px(8.))
        .pl(px(8.))
        .h(px(52.))
        .rounded(px(8.))
        .border_1()
        .border_color(color("--border-subtle"))
        .bg(super::settings::client_theme::solid(
            "--background-base-low",
        ))
        .hover(|style| style.bg(color("--interactive-background-hover")))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .m(px(8.))
                .text_size(px(16.))
                .line_height(px(20.))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-default"))
                .child(method_label(kind)),
        )
        .child(
            div()
                .flex_none()
                .mr(px(16.))
                .child(icon("login_arrow", 20., "--interactive-text-default")),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.mfa_step_to(id, Slide::of(kind), cx)))
        .into_any_element()
    }

    /// The labelled field; the text message's has its resend button beside it, the password's its eye.
    fn mfa_field(step: &Step, typed: &Typed, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = step.id;
        let eye = (typed.kind == MfaKind::Password).then(|| {
            div()
                .id("mfa-step-eye")
                .flex_none()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(icon(
                    if step.revealed {
                        "eye_slash"
                    } else {
                        "login_eye"
                    },
                    20.,
                    "--icon-strong",
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(step) = this.mfa_steps.step(id) {
                        step.revealed = !step.revealed;
                        let masked = !step.revealed;
                        step.code
                            .update(cx, |editor, _| editor.set_masked(masked));
                    }
                    cx.notify();
                }))
        });
        let resend = (typed.kind == MfaKind::Sms).then(|| {
            modal::content_button(
                modal::button(
                    "mfa-step-resend",
                    dc_intl::t("ZF29L6"),
                    if step.texting {
                        Tone::SecondaryLoading
                    } else {
                        Tone::Secondary
                    },
                    move |this, _, cx| {
                        if let Some(step) = this.mfa_steps.step(id) {
                            step.text_a_code();
                        }
                        cx.notify();
                    },
                ),
                cx,
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::t(typed.label)),
            )
            .child(field_row(
                div()
                    .relative()
                    .h(px(40.))
                    .px(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color(if focused {
                        "--input-border-active"
                    } else {
                        "--input-border-default"
                    }))
                    .bg(color("--input-background-default"))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(focused, |this| {
                        this.child(super::settings::account_dialogs::focus_ring())
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .child(step.code.clone()),
                    )
                    .children(eye),
                resend,
            ))
            .into_any_element()
    }
}

/// The field with the button beside it, 8px apart (module 532446). A button that leaves no room for a six-digit code
/// goes below the field.
fn field_row(field: gpui::Div, button: Option<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .gap(px(8.))
        .child(field.flex_1().min_w(px(120.)))
        .children(button.map(|button| div().flex_none().child(button)))
}

fn paragraph(text: SharedString) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .text_color(color("--text-default"))
        .child(text)
}

/// `S`: what a backup code is for, and the seconds until the button takes a click.
fn backup_warning(countdown: u8) -> AnyElement {
    let about = dc_intl::paragraph_runs("Nixbli", &[]);
    let about = about.into_iter().enumerate().map(|(index, runs)| {
        let text: String = runs.into_iter().map(|(text, _)| text).collect();
        paragraph(text.into()).when(index > 0, |this| this.mt(px(14.)))
    });
    let last = if countdown > 0 {
        dc_intl::format("tsWkAE", &[("countdown", dc_intl::Arg::Num(f64::from(countdown)))])
    } else {
        dc_intl::t("GK/Qfd").to_owned()
    };
    div()
        .flex()
        .flex_col()
        .children(about)
        .child(paragraph(last.into()))
        .into_any_element()
}

#[cfg(feature = "capture")]
impl Root {
    /// `mfa-step <state>`: the dialog on a made-up list of methods, with nothing behind it. `webauthn-unavailable` and
    /// `unsupported` are what a system without the passkey prompt shows.
    pub(crate) fn script_mfa_step(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        self.mfa_steps.open.clear();
        self.mfa_steps.staged.clear();
        let [state] = words else {
            cx.notify();
            return "closed".to_owned();
        };
        let key = || MfaMethod::WebAuthn("{\"publicKey\":{}}".to_owned());
        let methods = match *state {
            "select" => vec![
                key(),
                MfaMethod::Totp,
                MfaMethod::Sms,
                MfaMethod::Backup,
            ],
            "totp-only" => vec![MfaMethod::Totp],
            "password" | "password-shown" | "password-error" => vec![MfaMethod::Password],
            "webauthn" | "webauthn-busy" | "webauthn-error" => {
                vec![key(), MfaMethod::Totp, MfaMethod::Backup]
            }
            "webauthn-only" => vec![key()],
            "unsupported" => Vec::new(),
            "webauthn-unavailable" => {
                usable(vec![key(), MfaMethod::Totp, MfaMethod::Backup], false)
            }
            name if name.starts_with("sms") => vec![MfaMethod::Sms, MfaMethod::Backup],
            name if name.starts_with("backup") => vec![MfaMethod::Backup, MfaMethod::Totp],
            name if name.starts_with("totp") => vec![MfaMethod::Totp, MfaMethod::Backup],
            "off" => {
                cx.notify();
                return "closed".to_owned();
            }
            _ => return format!("unknown state {state}"),
        };
        let (answers, heard) = tokio::sync::mpsc::unbounded_channel();
        let (replies, replied) = tokio::sync::mpsc::unbounded_channel();
        self.mfa_steps.staged.push((heard, replies));
        self.open_mfa_step(
            MfaAsk {
                methods,
                answers,
                replies: replied,
            },
            cx,
        );
        let Some(id) = self.mfa_steps.open.front().map(|step| step.id) else {
            return "not open".to_owned();
        };
        match *state {
            "select" => self.mfa_step_to(id, Slide::Select, cx),
            "backup" | "backup-error" => self.mfa_step_to(id, Slide::Backup, cx),
            _ => {}
        }
        let Some(step) = self.mfa_steps.step(id) else {
            return "not open".to_owned();
        };
        // The countdown stands still.
        step.waiting = None;
        let text = match *state {
            "totp-ready" | "totp-busy" | "totp-error" => "123456",
            "backup-error" => "abcd-1234",
            "password-shown" | "password-error" => "not a password",
            _ => "",
        };
        step.code.update(cx, |editor, _| {
            editor.set_text(text);
            editor.set_masked(state.starts_with("password") && *state != "password-shown");
        });
        step.revealed = *state == "password-shown";
        step.busy = matches!(*state, "totp-busy" | "webauthn-busy");
        match *state {
            "totp-error" | "backup-error" => step.error = Some(dc_intl::tr("Invalid two-factor code").into()),
            "password-error" => step.error = Some("Password does not match.".into()),
            "webauthn-error" => step.error = Some(dc_intl::t(GENERIC_ERROR).into()),
            "sms-sent" => {
                step.texting = false;
                step.phone = Some("+*********00".to_owned());
            }
            "sms-error" => {
                step.texting = false;
                step.error = Some(dc_intl::tr("You are being rate limited.").into());
            }
            "backup-ready" => step.countdown = 0,
            _ => {}
        }
        cx.notify();
        format!("open on {state}")
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use crate::net::{Update, request_channel};
    use gpui::{TestAppContext, VisualTestContext};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    type Heard = UnboundedReceiver<MfaAnswer>;

    /// A window, and what opens a dialog in it as a request does.
    fn run(test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                let (requests, _queue) = request_channel();
                let (updates, _) = unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                test(&root, cx);
                cx.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn ask(
        root: &Entity<Root>,
        methods: Vec<MfaMethod>,
        cx: &mut VisualTestContext,
    ) -> (Heard, UnboundedSender<MfaReply>) {
        let (answers, heard) = unbounded_channel();
        let (replies, replied) = unbounded_channel();
        let ask = MfaAsk {
            methods,
            answers,
            replies: replied,
        };
        root.update(cx, |root, cx| root.update(Update::MfaStep(ask), cx));
        cx.run_until_parked();
        (heard, replies)
    }

    fn fill(root: &Entity<Root>, text: &str, cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            let code = root.mfa_steps.open[0].code.clone();
            code.update(cx, |code, _| code.set_text(text));
        });
    }

    fn shown<T>(
        root: &Entity<Root>,
        cx: &mut VisualTestContext,
        of: impl FnOnce(&Step) -> T,
    ) -> Option<T> {
        root.read_with(cx, |root, _| root.mfa_steps.open.front().map(of))
    }

    fn error(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<String> {
        shown(root, cx, |step| step.error.as_ref().map(ToString::to_string)).flatten()
    }

    fn go(root: &Entity<Root>, slide: Slide, cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            let id = root.mfa_steps.open[0].id;
            root.mfa_step_to(id, slide, cx);
        });
        cx.run_until_parked();
    }

    fn finished(heard: &mut Heard) -> Option<(MfaKind, String)> {
        match heard.try_recv().ok()? {
            MfaAnswer::Finish { kind, data } => Some((kind, data.to_string())),
            MfaAnswer::SendSms => panic!("asked for a text message"),
        }
    }

    #[gpui::test]
    fn a_long_resend_button_leaves_room_for_the_code(cx: &mut TestAppContext) {
        for (button, field, below) in [(126., 216., false), (200., 142., false), (289., 350., true)]
        {
            let (out, cx) = crate::harness::overflow::sticking_out(cx, move || {
                div()
                    .w(px(350.))
                    .child(field_row(
                        div()
                            .h(px(40.))
                            .debug_selector(|| "field".into())
                            .child("1"),
                        Some(
                            div()
                                .w(px(button))
                                .h(px(40.))
                                .debug_selector(|| "button".into())
                                .into_any_element(),
                        ),
                    ))
                    .into_any_element()
            });
            assert!(out.is_empty(), "{button}: {out:?}");
            let code = cx.debug_bounds("field").expect("the field");
            let resend = cx.debug_bounds("button").expect("the button");
            assert_eq!(code.size.width, px(field), "{button}");
            assert_eq!(resend.top() > code.top(), below, "{button}");
        }
    }

    #[test]
    fn enter_sends_a_whole_code_and_a_refusal_stays_in_the_dialog() {
        run(|root, cx| {
            let (mut heard, replies) = ask(root, vec![MfaMethod::Totp, MfaMethod::Backup], cx);
            fill(root, "12345", cx);
            cx.simulate_keystrokes("enter");
            assert_eq!(finished(&mut heard), None);
            fill(root, "123456", cx);
            cx.simulate_keystrokes("enter");
            cx.simulate_keystrokes("enter");
            assert_eq!(
                finished(&mut heard),
                Some((MfaKind::Totp, "123456".to_owned()))
            );
            // Once, while the answer is out.
            assert_eq!(finished(&mut heard), None);
            replies
                .send(MfaReply::Refused(Some("the code is wrong".to_owned())))
                .unwrap();
            cx.run_until_parked();
            assert_eq!(error(root, cx).as_deref(), Some("the code is wrong"));
            assert_eq!(shown(root, cx, |step| step.busy), Some(false));
            // The request went on: the dialog goes.
            drop(replies);
            cx.run_until_parked();
            assert_eq!(shown(root, cx, |_| ()), None);
        });
    }

    #[test]
    fn escape_cancels_the_request() {
        run(|root, cx| {
            let (mut heard, _replies) = ask(root, vec![MfaMethod::Password], cx);
            cx.simulate_keystrokes("escape");
            assert_eq!(shown(root, cx, |_| ()), None);
            assert!(matches!(
                heard.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
            ));
        });
    }

    #[test]
    fn a_second_request_waits_behind_the_first() {
        run(|root, cx| {
            let (_first, first) = ask(root, vec![MfaMethod::Totp], cx);
            let (mut second, _replies) = ask(root, vec![MfaMethod::Sms], cx);
            assert_eq!(shown(root, cx, |step| step.slide), Some(Slide::Totp));
            // No code is texted before its dialog shows.
            assert!(second.try_recv().is_err());
            drop(first);
            cx.run_until_parked();
            assert_eq!(shown(root, cx, |step| step.slide), Some(Slide::Sms));
            assert!(matches!(second.try_recv(), Ok(MfaAnswer::SendSms)));
        });
    }

    #[test]
    fn a_backup_code_waits_ten_seconds_and_goes_without_dashes() {
        run(|root, cx| {
            let (mut heard, _replies) = ask(root, vec![MfaMethod::Backup], cx);
            assert_eq!(shown(root, cx, |step| step.countdown), Some(BACKUP_WAIT));
            for _ in 0..BACKUP_WAIT {
                cx.executor().advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
            }
            assert_eq!(shown(root, cx, |step| step.countdown), Some(0));
            go(root, Slide::Backup, cx);
            fill(root, "abcd-1234", cx);
            cx.simulate_keystrokes("enter");
            assert_eq!(
                finished(&mut heard),
                Some((MfaKind::Backup, "abcd1234".to_owned()))
            );
        });
    }

    #[test]
    fn a_reply_to_a_slide_that_was_left_is_not_shown() {
        run(|root, cx| {
            let (_heard, replies) = ask(root, vec![MfaMethod::Totp, MfaMethod::Password], cx);
            fill(root, "123456", cx);
            cx.simulate_keystrokes("enter");
            go(root, Slide::Select, cx);
            go(root, Slide::Password, cx);
            replies
                .send(MfaReply::Refused(Some("the code is wrong".to_owned())))
                .unwrap();
            cx.run_until_parked();
            assert_eq!(error(root, cx), None);
        });
    }

    #[test]
    fn the_text_message_says_where_it_went() {
        run(|root, cx| {
            let (mut heard, replies) = ask(root, vec![MfaMethod::Sms], cx);
            assert!(matches!(heard.try_recv(), Ok(MfaAnswer::SendSms)));
            assert_eq!(shown(root, cx, |step| step.texting), Some(true));
            replies.send(MfaReply::SmsSent("+*00".to_owned())).unwrap();
            cx.run_until_parked();
            assert_eq!(shown(root, cx, |step| step.texting), Some(false));
            assert_eq!(
                shown(root, cx, |step| step.phone.clone()).flatten().as_deref(),
                Some("+*00")
            );
        });
    }

    #[test]
    fn typing_stops_at_the_length_of_the_code() {
        run(|root, cx| {
            let (_heard, _replies) = ask(root, vec![MfaMethod::Totp], cx);
            cx.run_until_parked();
            cx.simulate_input("12345678");
            let text = root.read_with(cx, |root, cx| {
                root.mfa_steps.open[0].code.read(cx).text().to_owned()
            });
            assert_eq!(text, "123456");
        });
    }

    #[test]
    fn a_passkey_is_left_out_where_the_system_has_no_prompt() {
        let all = || vec![MfaMethod::WebAuthn(String::new()), MfaMethod::Totp];
        assert_eq!(usable(all(), true).len(), 2);
        assert!(usable(all(), false) == vec![MfaMethod::Totp]);
        run(|root, cx| {
            let (_heard, _replies) = ask(root, Vec::new(), cx);
            assert_eq!(shown(root, cx, |step| step.slide), Some(Slide::Unsupported));
        });
    }
}
