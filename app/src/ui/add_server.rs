//! The rail's Add a Server dialog, measured in `design/dom/modals/add-server*.json` and `join-server*.json`: Create Your
//! Server (Create My Own and the templates), Tell Us More About Your Server, Customize Your Server and Join a Server
//! (module 130565 with the slides 209322, 632656 and 424912), and a server template's own dialog (module 584265).
//! The request that makes the server is in `create.rs`, its form in `form.rs`, the templates in `templates.rs`;
//! joining posts `POST /invites/{code}` as the invite card does.

pub(super) mod create;
pub(super) mod form;
pub(super) mod templates;
#[cfg(all(test, feature = "capture"))]
mod window_tests;

use super::{Root, color, editor_style, icon};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::parity::Parity;
use crate::ui::motion::Posed as _;
use create::Origin;
use form::{GuildForm, sentence};
use gpui::Focusable as _;
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ScrollHandle, SharedString, Subscription,
    Window, deferred, div, img, prelude::*, px, rgba,
};
use serde_json::{Value, json};
use std::sync::Arc;
use templates::{CATEGORY, TEMPLATES, VOICE, create_body};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// `AGE_GATE` of module 109766: the birthday step an account without a date of birth starts with
    /// (`nsfwAllowed == null`), drawn by `birthday.rs`. Only the harness opens it (see `open_add_server`).
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    AgeGate,
    Pick,
    Purpose,
    Customize,
    Join,
    /// `CHANNEL_PROMPT` slide of module 362311 ("Start a conversation", inside 109766 NUF).
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    ChannelPrompt,
}

pub(crate) struct AddServer {
    /// The dialog's number: a server made from it closes this dialog and no later one.
    pub dialog: u64,
    pub step: Step,
    pub template: usize,
    pub form: GuildForm,
    pub invite: Entity<Editor>,
    pub topic: Entity<Editor>,
    pub created_guild_id: Option<dc_state::Id>,
    /// What the Join a Server step says under its field.
    pub error: Option<String>,
    scroll: ScrollHandle,
    _events: Vec<Subscription>,
}

/// `.5>Math.random()` of module 632656: which of the two purposes is first, one throw for the whole run.
fn friends_first() -> bool {
    static FIRST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FIRST.get_or_init(|| crate::storage::is_capture_run() || rand::random())
}

/// The invite code of what was typed: a bare code, `discord.gg/code` or an invite URL.
pub(crate) fn invite_code(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(key) = super::invite_embed::invite_codes(text).into_iter().next() {
        let code = dc_state::coded_links::split_invite_key(&key).base_code;
        return Some(code);
    }
    let stripped = text
        .split_once("://")
        .filter(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        })
        .map(|(_, rest)| rest)
        .unwrap_or(text);
    let stripped = stripped
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    let stripped = if stripped
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        &stripped[4..]
    } else {
        stripped
    };
    let candidate = if let Some((host, rest)) = stripped.split_once('/') {
        if host.eq_ignore_ascii_case("discord.gg") {
            rest
        } else if matches!(
            host.to_ascii_lowercase().as_str(),
            "discord.com"
                | "discordapp.com"
                | "canary.discord.com"
                | "ptb.discord.com"
                | "canary.discordapp.com"
                | "ptb.discordapp.com"
        ) && rest
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("invite/"))
        {
            &rest[7..]
        } else {
            text
        }
    } else {
        text
    };
    (!candidate.is_empty()
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then(|| candidate.to_owned())
}

fn picture(bytes: &'static [u8]) -> Arc<gpui::Image> {
    Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Svg,
        bytes.to_vec(),
    ))
}

/// The picture of a row: a template's by its id, or one of the dialog's own.
fn row_icon(name: &str) -> Arc<gpui::Image> {
    picture(match name {
        "CREATE" => include_bytes!("../../assets/icons/add_server_create_own.svg"),
        "GAMING" => include_bytes!("../../assets/icons/add_server_gaming.svg"),
        "FRIENDS" => include_bytes!("../../assets/icons/add_server_friends.svg"),
        "STUDY" => include_bytes!("../../assets/icons/add_server_study.svg"),
        "SCHOOL_CLUB" => include_bytes!("../../assets/icons/add_server_school.svg"),
        "LOCAL_COMMUNITY" => include_bytes!("../../assets/icons/add_server_local.svg"),
        "CREATORS" => include_bytes!("../../assets/icons/add_server_artists.svg"),
        "add_server_friends_group" => {
            include_bytes!("../../assets/icons/add_server_friends_group.svg")
        }
        "add_server_community" => include_bytes!("../../assets/icons/add_server_community.svg"),
        "add_server_discover" => include_bytes!("../../assets/icons/add_server_discover.svg"),
        "add_server_upload" => include_bytes!("../../assets/icons/add_server_upload.svg"),
        _ => include_bytes!("../../assets/icons/add_server_arrow.svg"),
    })
}

fn muted_card() -> u32 {
    0x97979f14
}

fn field_editor(
    placeholder: &str,
    text: &str,
    style: crate::editor::EditorStyle,
    cx: &mut Context<Editor>,
) -> Editor {
    let mut editor = Editor::new(style, cx);
    editor.set_scrolling_single_line();
    editor.set_keeps_text(true);
    editor.set_placeholder(placeholder.to_owned());
    editor.set_text(text);
    editor
}

impl Root {
    pub(super) fn open_add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.guild_form("", window, cx);
        let mut events = Vec::new();
        let mut field = |placeholder: &str, cx: &mut Context<Self>| {
            let editor = cx.new(|cx| field_editor(placeholder, "", editor_style(), cx));
            events.push(cx.subscribe_in(
                &editor,
                window,
                |this, _, event: &EditorEvent, window, cx| {
                    match event {
                        EditorEvent::Submit(_) => this.add_server_submit(window, cx),
                        EditorEvent::Cancel => this.add_server = None,
                        EditorEvent::Edited => {
                            if let Some(add) = this.add_server.as_mut() {
                                add.error = None;
                            }
                        }
                    }
                    cx.notify();
                },
            ));
            editor
        };
        let invite = field("https://discord.gg/hTKzmak", cx);
        let topic = field(dc_intl::t("xGOYA8"), cx);
        // GAP: module 109766's flow (`ea`) starts at the birthday step for an account without a date of birth, but
        // module 596339 opens that NUF modal only for an account with no servers outside the desktop app
        // (`!isPlatformEmbedded`), so the desktop rail never reaches it; only the harness (`birthday nuf`) shows it.
        self.add_server = Some(AddServer {
            dialog: self.next_guild_form(),
            step: Step::Pick,
            template: 0,
            form,
            invite,
            topic,
            created_guild_id: None,
            error: None,
            scroll: ScrollHandle::new(),
            _events: events,
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn add_server_step(
        &mut self,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Module 430690 builds a step anew each time it comes up, so Customize Your Server starts with the suggested
        // name and no picture. A server already on its way is not the step's (`create.rs`).
        let form = (step == Step::Customize && self.add_server.is_some()).then(|| {
            let name = self.guild_name_suggestion();
            self.guild_form(&name, window, cx)
        });
        if let Some(add) = self.add_server.as_mut() {
            add.step = step;
            add.error = None;
            if let Some(form) = form {
                add.form = form;
            }
            let target = match step {
                Step::Customize => Some(add.form.name.clone()),
                Step::Join => Some(add.invite.clone()),
                Step::ChannelPrompt => Some(add.topic.clone()),
                _ => None,
            };
            match target {
                Some(editor) => window.focus(&editor.read(cx).focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
        }
        cx.notify();
    }

    /// `onComplete` of 109766's birthday step: on to Create Your Server.
    /// GAP: an unclaimed account that came from an invite (`INVITE_UNCLAIMED`) closes the flow instead.
    pub(super) fn add_server_age_gate_done(&mut self) {
        if let Some(add) = self.add_server.as_mut()
            && add.step == Step::AgeGate
        {
            add.step = Step::Pick;
            add.error = None;
        }
    }

    fn add_server_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(add) = self.add_server.as_ref() else {
            return;
        };
        match add.step {
            Step::Customize => {
                // Sent as typed, spaces and all: the server trims it or says what is wrong.
                let name = add.form.name.read(cx).text().to_owned();
                if name.is_empty() {
                    return;
                }
                let icon = add.form.icon.as_ref().map(|(uri, _)| uri.as_str());
                let body = create_body(&TEMPLATES[add.template], &name, icon, add.form.staff_only);
                let (form, origin) = (add.form.id, Origin::Rail { dialog: add.dialog });
                self.create_guild(form, origin, "/guilds".to_owned(), body, cx);
            }
            Step::Join => {
                let text = add.invite.read(cx).text().to_owned();
                match invite_code(&text) {
                    Some(code) => {
                        self.add_server = None;
                        self.open_invite_accept(code, super::guild_join::location::JOIN_GUILD, cx);
                    }
                    None => {
                        if let Some(add) = self.add_server.as_mut() {
                            add.error = Some(dc_intl::t("IRq5ah").to_owned());
                        }
                    }
                }
            }
            Step::ChannelPrompt => {
                let topic_raw = add.topic.read(cx).text().trim().to_owned();
                if topic_raw.is_empty() {
                    return;
                }
                let gid = add
                    .created_guild_id
                    .or(self.guild)
                    .or_else(|| self.stores.guilds.first().map(|g| g.id))
                    .unwrap_or(1);
                let formatted_topic = dc_intl::format(
                    "V4lepJ",
                    &[(
                        "topic",
                        dc_intl::Arg::Str(std::borrow::Cow::Borrowed(&topic_raw)),
                    )],
                );
                let _ = self.requests.send(Request::Rest {
                    key: None,
                    method: reqwest::Method::POST,
                    route: format!("/guilds/{gid}/channels"),
                    body: Some(json!({
                        "type": 0,
                        "name": topic_raw,
                        "permission_overwrites": [],
                        "topic": formatted_topic,
                    })),
                });
                self.add_server = None;
            }
            _ => {}
        }
        let _ = window;
        cx.notify();
    }

    fn choice(
        &self,
        id: SharedString,
        label: &'static str,
        symbol: &str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .flex_none()
            .w(px(402.))
            .min_h(px(54.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(0x97979f1f))
            .bg(rgba(muted_card()))
            .cursor_pointer()
            .hover(|style| style.bg(rgba(0x97979f1f)))
            .flex()
            .items_center()
            .child(
                img(row_icon(symbol))
                    .flex_none()
                    .size(px(20.))
                    .mx(px(16.)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(label),
            )
            .child(
                img(row_icon("add_server_arrow"))
                    .flex_none()
                    .size(px(20.))
                    .mr(px(16.)),
            )
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
            .into_any_element()
    }

    fn add_header(
        title: &'static str,
        subtitle: AnyElement,
        gap_below: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .flex_none()
            .pt(px(24.))
            .pb(px(gap_below))
            .px(px(16.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .text_center()
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--text-strong"))
                    .child(title),
            )
            .child(div().mt(px(8.)).w_full().child(subtitle))
            .child(
                div()
                    .id("add-server-close")
                    .absolute()
                    .top(px(12.))
                    .right(px(12.))
                    .size(px(32.))
                    .rounded(px(3.))
                    .opacity(0.5)
                    .hover(|style| {
                        style
                            .opacity(1.0)
                            .text_color(color("--interactive-text-hover"))
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("modal_close", 24., "--icon-strong"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_server = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn subtitle(text: impl Into<SharedString>, size: f32, line: f32) -> AnyElement {
        let text: SharedString = text.into();
        div()
            .w_full()
            .text_center()
            .text_size(px(size))
            .line_height(px(line))
            .text_color(color("--text-default"))
            .child(text)
            .into_any_element()
    }

    fn add_text_button(
        id: &'static str,
        label: &'static str,
        size: f32,
        tint: &'static str,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .cursor_pointer()
            .hover(|style| style.underline())
            .debug_selector(|| id.to_owned())
            .letter_spacing(px(0.))
            .text_size(px(size))
            .line_height(px(size + 4.))
            .font_weight(FontWeight(500.))
            .text_color(color(tint))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
            .into_any_element()
    }

    fn add_primary(
        id: &'static str,
        label: &'static str,
        min_width: f32,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .min_w(px(min_width))
            .px(px(15.))
            .h(px(40.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(0xffffff14))
            .bg(color("--control-primary-background-default"))
            .hover(|style| style.bg(color("--control-primary-background-hover")))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--control-primary-text-default"))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx)))
            .into_any_element()
    }

    pub(super) fn add_server_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let add = self.add_server.as_ref()?;
        let (invite, topic) = (add.invite.clone(), add.topic.clone());
        let name_ready = !add.form.name.read(cx).text().is_empty();
        let topic_nonempty = !topic.read(cx).text().trim().is_empty();
        let error = add.error.clone();
        let step = add.step;
        if step == Step::AgeGate {
            return Some(self.add_server_age_gate_layer(cx));
        }
        let body: AnyElement = match step {
            // `AgeGate` returned above.
            Step::Pick | Step::AgeGate => {
                let mut rows: Vec<AnyElement> = Vec::new();
                for (index, template) in TEMPLATES.iter().enumerate() {
                    if index == 1 {
                        rows.push(
                            div()
                                .mt(px(8.))
                                .min_h(px(19.))
                                .text_size(px(14.))
                                .line_height(px(18.67))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-default"))
                                .child(dc_intl::t("JGDkfg"))
                                .into_any_element(),
                        );
                    }
                    rows.push(self.choice(
                        SharedString::from(format!("add-server-{}", template.id)),
                        dc_intl::t(template.label),
                        template.id,
                        cx,
                        move |this, window, cx| {
                            if let Some(add) = this.add_server.as_mut() {
                                add.template = index;
                            }
                            this.add_server_step(Step::Purpose, window, cx);
                        },
                    ));
                }
                let scroll = add.scroll.clone();
                div()
                    .flex_none()
                    .relative()
                    .w_full()
                    .h(px(330.))
                    .child(
                        div()
                            .id("add-server-list")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .pl(px(24.))
                            .py(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children(rows),
                    )
                    .child(super::settings::auto_scrollbar(scroll))
                    .into_any_element()
            }
            Step::Purpose => {
                let mut purposes = [
                    ("add-server-friends-purpose", "uE7zcu", "add_server_friends_group"),
                    ("add-server-community-purpose", "h9Q1lG", "add_server_community"),
                ];
                if !friends_first() {
                    purposes.reverse();
                }
                div()
                    .w_full()
                    .px(px(16.))
                    .pb(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(purposes.map(|(id, label, symbol)| {
                        self.choice(id.into(), dc_intl::t(label), symbol, cx, |this, window, cx| {
                            this.add_server_step(Step::Customize, window, cx)
                        })
                    }))
                    .child(
                        div()
                            .debug_selector(|| "add-server-skip".to_owned())
                            .mt(px(10.))
                            .text_center()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-default"))
                            .child(sentence(
                                "add-server-skip",
                                "SMc+Gz",
                                &[],
                                "$link",
                                400.,
                                cx,
                                |this, window, cx| {
                                    this.add_server_step(Step::Customize, window, cx)
                                },
                            )),
                    )
                    .into_any_element()
            }
            Step::Customize => div()
                .w_full()
                .px(px(24.))
                .pt(px(8.))
                .pb(px(16.))
                .child(self.guild_form_fields(
                    &add.form,
                    dc_intl::t("dBih7e"),
                    true,
                    window,
                    cx,
                ))
                .into_any_element(),
            Step::Join => {
                let sample = |index: usize, text: &'static str, cx: &mut Context<Self>| {
                    div()
                        .id(SharedString::from(format!("add-server-sample-{index}")))
                        .h(px(28.))
                        .p(px(4.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(color("--border-muted"))
                        .bg(color("--background-mod-muted"))
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-strong"))
                        .child(div().min_w_0().truncate().child(text))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(add) = this.add_server.as_mut() {
                                add.error = None;
                                let editor = add.invite.clone();
                                editor.update(cx, |editor, _| editor.set_text(text));
                                window.focus(&editor.read(cx).focus_handle(cx), cx);
                            }
                            cx.notify();
                        }))
                };
                div()
                    .w_full()
                    .px(px(24.))
                    .pt(px(8.))
                    .pb(px(16.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(20.))
                            .flex()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::t("qreV25"))
                            .child(
                                div()
                                    .ml(px(4.))
                                    .text_color(color("--text-feedback-critical"))
                                    .child("*"),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(8.))
                            .child(self.field(invite, error.is_some(), window, cx)),
                    )
                    .children(error.clone().map(|message| {
                        div().mt(px(4.)).child(super::motion::messages::status_message(
                            "add-server-join-error",
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(icon("shop_circle_error", 12., "--text-feedback-critical"))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(color("--text-feedback-critical"))
                                        .child(message),
                                ),
                        ))
                    }))
                    .child(
                        div()
                            .mt(px(16.))
                            .h(px(18.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-subtle"))
                            .child(dc_intl::t("Bnq46H")),
                    )
                    .child(
                        div()
                            .py(px(12.))
                            .px(px(4.))
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(sample(0, "hTKzmak", cx))
                            .child(sample(1, "https://discord.gg/hTKzmak", cx))
                            .child(sample(2, "https://discord.gg/wumpus-friends", cx)),
                    )
                    .child(
                        div()
                            .id("add-server-discover")
                            .min_h(px(76.))
                            .rounded(px(8.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                            .hover(|style| style.bg(color("--interactive-background-hover")))
                            .active(|style| style.bg(color("--interactive-background-active")))
                            .px(px(12.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .child(
                                img(row_icon("add_server_discover"))
                                    .flex_none()
                                    .size(px(40.))
                                    .mr(px(12.)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .h(px(20.))
                                            .text_size(px(16.))
                                            .line_height(px(20.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-strong"))
                                            .child(dc_intl::t("DwDxDU")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .text_color(color("--text-default"))
                                            .child(dc_intl::t("5RL4CD")),
                                    ),
                            )
                            .child(
                                img(row_icon("add_server_arrow"))
                                    .flex_none()
                                    .size(px(20.))
                                    .ml_auto()
                                    .mr(px(16.)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.add_server = None;
                                this.open_discover(super::discover::Place::Servers, cx);
                            })),
                    )
                    .into_any_element()
            }
            Step::ChannelPrompt => div()
                .flex_none()
                .px(px(24.))
                .pt(px(8.))
                .pb(px(20.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight(700.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::uppercase(dc_intl::t("bY20tU"))),
                )
                .child(
                    div()
                        .h(px(40.))
                        .px(px(12.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--input-border-default"))
                        .bg(color("--input-background-default"))
                        .flex()
                        .items_center()
                        .child(div().min_w_0().truncate().child(topic)),
                )
                .children(error.clone().map(|err| {
                    div()
                        .text_size(px(12.))
                        .text_color(color("--text-feedback-critical"))
                        .child(err)
                }))
                .into_any_element(),
        };
        let header = match step {
            Step::Pick | Step::AgeGate => Self::add_header(
                dc_intl::t("5HZu07"),
                // The line break of the text is a space on the page.
                Self::subtitle(dc_intl::t("wti/H4").replace('\n', " "), 16., 20.),
                24.,
                cx,
            ),
            Step::Purpose => Self::add_header(
                dc_intl::t("f3MvGS"),
                Self::subtitle(dc_intl::t("nOzc7w"), 16., 20.),
                24.,
                cx,
            ),
            Step::Customize => Self::add_header(
                dc_intl::t("2H6Nij"),
                Self::subtitle(dc_intl::t("AAfVqR"), 16., 20.),
                16.,
                cx,
            ),
            Step::Join => Self::add_header(
                dc_intl::t("riOUtB"),
                Self::subtitle(dc_intl::t("7jub2t"), 14., 18.),
                0.,
                cx,
            ),
            Step::ChannelPrompt => Self::add_header(
                dc_intl::t("8VRa7d"),
                Self::subtitle(dc_intl::t("+855Pm"), 15., 20.),
                16.,
                cx,
            ),
        };
        let footer = match step {
            Step::Pick | Step::AgeGate => div()
                .flex_none()
                .px(px(24.))
                .py(px(16.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_center()
                        .text_size(px(20.))
                        .line_height(px(24.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(dc_intl::t("N+Mi/U")),
                )
                .child(
                    div()
                        .id("add-server-join")
                        .mt(px(8.))
                        .h(px(40.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--control-secondary-background-default"))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--control-secondary-text-default"))
                        .child(dc_intl::t("riOUtB"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_server_step(Step::Join, window, cx)
                        })),
                )
                .into_any_element(),
            Step::Purpose => div()
                .flex_none()
                .px(px(24.))
                .py(px(16.))
                .min_h(px(70.))
                .flex()
                .items_center()
                .child(Self::add_text_button(
                    "add-server-back",
                    dc_intl::t("13/7kX"),
                    14.,
                    "--text-strong",
                    cx,
                    |this, window, cx| this.add_server_step(Step::Pick, window, cx),
                ))
                .into_any_element(),
            Step::Customize => div()
                .flex_none()
                .px(px(24.))
                .py(px(16.))
                .min_h(px(72.))
                .flex()
                .items_center()
                .justify_between()
                .child(Self::add_text_button(
                    "add-server-back",
                    dc_intl::t("13/7kX"),
                    16.,
                    "--text-strong",
                    cx,
                    |this, window, cx| this.add_server_step(Step::Purpose, window, cx),
                ))
                .child(self.create_guild_button(
                    "add-server-create",
                    dc_intl::t("CumH4u"),
                    name_ready,
                    self.creating_guild(),
                    cx,
                    |this, window, cx| this.add_server_submit(window, cx),
                ))
                .into_any_element(),
            Step::Join => div()
                .flex_none()
                .px(px(24.))
                .py(px(16.))
                .min_h(px(72.))
                .bg(super::settings::client_theme::solid(
                    "--modal-footer-background",
                ))
                .flex()
                .items_center()
                .justify_between()
                .child(Self::add_text_button(
                    "add-server-back",
                    dc_intl::t("13/7kX"),
                    14.,
                    "--text-brand",
                    cx,
                    |this, window, cx| this.add_server_step(Step::Pick, window, cx),
                ))
                .child(Self::add_primary(
                    "add-server-join-go",
                    dc_intl::t("Ts/9Ac"),
                    100.,
                    cx,
                    |this, window, cx| this.add_server_submit(window, cx),
                ))
                .into_any_element(),
            Step::ChannelPrompt => div()
                .flex_none()
                .px(px(24.))
                .py(px(16.))
                .border_t_1()
                .border_color(color("--border-subtle"))
                .bg(color("--background-base-lower"))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("nuf-channel-prompt-skip")
                        .cursor_pointer()
                        .text_size(px(14.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .child(dc_intl::t("5Wxrcd"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add_server = None;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("nuf-channel-prompt-done")
                        .when(topic_nonempty, |b| b.cursor_pointer())
                        .when(!topic_nonempty, |b| b.opacity(0.5))
                        .px(px(20.))
                        .h(px(38.))
                        .rounded(px(8.))
                        .bg(color("--control-primary-background-default"))
                        .flex()
                        .items_center()
                        .text_size(px(14.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--control-primary-text-default"))
                        .child(dc_intl::t("i4jeWR"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if topic_nonempty {
                                this.add_server_submit(window, cx);
                            }
                        })),
                )
                .into_any_element(),
        };
        let modal = div()
            .parity_with_border("add-server", 1.)
            .id("add-server")
            .occlude()
            .w(px(444.))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-normal"))
            .bg(super::settings::client_theme::solid("--modal-background"))
            .shadow(vec![super::shadow_high()])
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body)
            .child(footer);
        // The legacy modal root (`root__KoJTP` in the capture, `EO` in module 935462).
        let pose = crate::ui::motion::legacy_modal_pose("add-server", "add-server-layer", false);
        Some(
            deferred(
                div()
                    .id("add-server-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(pose.dim(color("--background-scrim")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.add_server = None;
                        cx.notify();
                    }))
                    .child(modal.posed(pose)),
            )
            .with_priority(1)
            .stacked()
            .into_any_element(),
        )
    }

    /// The 680x464 NUF modal shell of module 109766 (`modal_3h-1-Q`: 240x464 blue-gradient
    /// sidebar illustration `sidebar_MOgwqs` + 440x464 right slide `container_3h-1-Q`).
    fn add_server_age_gate_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let sidebar = div()
            .flex_none()
            .w(px(240.))
            .h(px(464.))
            .bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(rgba(0x7796f7ff), 0.),
                gpui::linear_color_stop(rgba(0x3461dfff), 1.),
            ))
            .p(px(20.))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(700.))
                            .text_color(color("--white"))
                            .child(dc_intl::t("n7i7sv")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(rgba(0xffffffd9))
                            .child(dc_intl::t("xv5g7B")),
                    ),
            )
            .child(
                div()
                    .rounded(px(10.))
                    .bg(rgba(0xffffff1a))
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--white"))
                            .child(dc_intl::t("N+Mi/U")),
                    )
                    .child(
                        div()
                            .id("nuf-sidebar-join-link")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--white"))
                            .child(dc_intl::t("yRjK4p"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(s) = this.add_server.as_mut() {
                                    s.step = Step::Join;
                                }
                                let _ = window;
                                cx.notify();
                            })),
                    ),
            );
        let modal = div()
            .parity_with_border("add-server-age-gate", 1.)
            .id("add-server-age-gate")
            .occlude()
            .w(px(680.))
            .h(px(464.))
            .rounded(px(12.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
            .overflow_hidden()
            .flex()
            .flex_row()
            .child(sidebar)
            .child(self.birthday_nuf_content(cx));
        let pose = crate::ui::motion::legacy_modal_pose("add-server", "add-server-layer", false);
        deferred(
            div()
                .id("add-server-layer")
                .occlude()
                .absolute()
                .inset_0()
                .bg(pose.dim(color("--background-scrim")))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.add_server = None;
                    cx.notify();
                }))
                .child(modal.posed(pose)),
        )
        .with_priority(1)
        .stacked()
        .into_any_element()
    }

    /// NUF server-ready celebration slide (`$` of module 109766: `Deps41`, `xv5g7B`, `6X9YKG`,
    /// purple gradient `#4e1bf5 -> #6668eb`, 680x464).
    pub(super) fn nuf_complete_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let guild_name = self.nuf_complete_guild.as_ref()?;
        Some(
            deferred(
                div()
                    .id("nuf-complete-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(color("--background-scrim"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nuf_complete_guild = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("nuf-complete-modal")
                            .w(px(680.))
                            .h(px(464.))
                            .rounded(px(12.))
                            .overflow_hidden()
                            .bg(gpui::linear_gradient(
                                135.,
                                gpui::linear_color_stop(rgba(0x4e1bf5ff), 0.),
                                gpui::linear_color_stop(rgba(0x6668ebff), 1.),
                            ))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(14.))
                            .p(px(32.))
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(icon("circle_check", 48., "--white"))
                            .child(
                                div()
                                    .text_size(px(28.))
                                    .line_height(px(34.))
                                    .font_weight(FontWeight(800.))
                                    .text_color(color("--white"))
                                    .child(dc_intl::t("Deps41")),
                            )
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(22.))
                                    .text_color(rgba(0xffffffe6))
                                    .child(crate::emoji_font::name(format!("{} — {}", dc_intl::t("xv5g7B"), guild_name))),
                            )
                            .child(
                                div()
                                    .id("nuf-complete-take-me")
                                    .mt(px(8.))
                                    .cursor_pointer()
                                    .px(px(24.))
                                    .h(px(44.))
                                    .rounded(px(8.))
                                    .bg(color("--white"))
                                    .flex()
                                    .items_center()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(rgba(0x4e1bf5ff))
                                    .child(dc_intl::t("6X9YKG"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.nuf_complete_guild = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .with_priority(96)
            .stacked()
            .into_any_element(),
        )
    }

    /// Capture harness: `nuf-complete [open|close]` (module 109766 completion celebration).
    #[cfg(feature = "capture")]
    pub(crate) fn script_nuf_complete(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        match arg.trim() {
            "close" => {
                self.nuf_complete_guild = None;
                cx.notify();
                "nuf-complete: closed".to_owned()
            }
            _ => {
                self.nuf_complete_guild = Some("Gravecord HQ".to_owned());
                cx.notify();
                "nuf-complete: open".to_owned()
            }
        }
    }

    /// Capture harness: `nuf-channel-prompt [open|filled|close]` (module 362311).
    #[cfg(feature = "capture")]
    pub(crate) fn script_nuf_channel_prompt(
        &mut self,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        match arg.trim() {
            "close" => {
                self.add_server = None;
                cx.notify();
                "nuf-channel-prompt: closed".to_owned()
            }
            mode => {
                self.open_add_server(window, cx);
                if let Some(add) = self.add_server.as_mut() {
                    add.step = Step::ChannelPrompt;
                    add.created_guild_id = self
                        .guild
                        .or_else(|| self.stores.guilds.first().map(|g| g.id));
                    if mode == "filled" {
                        add.topic.update(cx, |ed, _| ed.set_text("gaming-nights"));
                    }
                }
                cx.notify();
                format!("nuf-channel-prompt: {mode}")
            }
        }
    }

    /// Module 584265 — Guild Template Accept Form & Preview (`GET` / `POST /guilds/templates/{code}`).
    pub(super) fn open_template_accept_modal(
        &mut self,
        code: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code = code.trim().to_owned();
        // `defaultName` of module 651539, with the account's username.
        let default_name = self
            .stores
            .current_user
            .as_ref()
            .map(|user| {
                dc_intl::format(
                    template_form_keys(&code).1,
                    &[("username", user.username.as_str().into())],
                )
            })
            .unwrap_or_default();
        let form = self.guild_form(&default_name, window, cx);
        let _ = self.requests.send(Request::Fetch {
            key: format!("{TEMPLATE_FETCH_PREFIX}{code}"),
            route: format!("/guilds/templates/{code}"),
        });
        self.template_accept = Some(TemplateAcceptModal {
            code,
            loading: true,
            error: None,
            preview: None,
            form,
            scroll: ScrollHandle::new(),
        });
        if let Some(modal) = self.template_accept.as_ref() {
            let name = modal.form.name.read(cx).focus_handle(cx);
            window.focus(&name, cx);
        }
        cx.notify();
    }

    pub(super) fn template_accept_fetched(&mut self, key: &str, body: &Value) {
        let Some(code) = key.strip_prefix(TEMPLATE_FETCH_PREFIX) else {
            return;
        };
        let Some(modal) = self.template_accept.as_mut() else {
            return;
        };
        if modal.code != code {
            return;
        }
        modal.loading = false;
        if let Some(preview) = GuildTemplatePreview::from_json(body) {
            modal.preview = Some(preview);
            modal.error = None;
        } else if modal.preview.is_none() {
            modal.error = Some(
                body["message"]
                    .as_str()
                    .unwrap_or(dc_intl::tr("Unable to load server template."))
                    .to_owned(),
            );
        }
    }

    fn submit_template_accept(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.template_accept.as_ref() else {
            return;
        };
        let name = modal.form.name.read(cx).text().to_owned();
        if name.is_empty() {
            return;
        }
        let body = json!({
            "name": name,
            "icon": modal.form.icon.as_ref().map(|(uri, _)| uri),
        });
        let route = format!("/guilds/templates/{}", modal.code);
        let form = modal.form.id;
        self.create_guild(form, Origin::Template, route, body, cx);
    }

    /// Module 584265 modal overlay renderer.
    pub(super) fn template_accept_modal_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.template_accept.as_ref()?;
        let pose = crate::ui::motion::modal_pose("template-accept-modal");
        let preview = modal.preview.as_ref();
        let (header_copy, verified_author) = builtin_template_meta(&modal.code);
        let template_name = preview
            .map(|p| p.name.clone())
            .unwrap_or_else(|| modal.code.clone());
        let usage_copy = preview
            .map(|p| p.usage_copy_with_author(verified_author))
            .unwrap_or_default();
        let name_ready = !modal.form.name.read(cx).text().is_empty();

        // Module 833397 (`GuildTemplateHeader` + `GuildTemplateUsagePill` + `CreatorBadge`):
        // 1) Error state -> `mDFGFj` ("Whoops...") + error subtitle
        // 2) Resolving state -> centered spinner
        // 3) Resolved state -> `651539` header + `h+vyO6` ("based on") + template name + optional description + `usagePill_I_rpEd`
        let header_833397 = if let Some(err) = modal.error.as_deref().filter(|_| preview.is_none())
        {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(
                    div()
                        .mt(px(2.))
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(dc_intl::t("mDFGFj")),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color("--text-default"))
                        .child(err.to_owned()),
                )
                .into_any_element()
        } else if modal.loading && preview.is_none() {
            div()
                .py(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(28.))
                        .rounded_full()
                        .border_2()
                        .border_color(color("--control-primary-background-default")),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .mt(px(2.))
                        .text_center()
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(header_copy),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::t("h+vyO6")),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .text_center()
                        .text_size(px(24.))
                        .line_height(px(30.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-strong"))
                        .child(template_name),
                )
                .when_some(
                    preview
                        .and_then(|p| p.description.as_ref())
                        .filter(|d| !d.is_empty()),
                    |col, desc| {
                        col.child(
                            div()
                                .mt(px(8.))
                                .text_center()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .text_color(color("--text-default"))
                                .child(desc.clone()),
                        )
                    },
                )
                .when(!usage_copy.is_empty(), |col| {
                    col.child(
                        // `.usagePill_I_rpEd` (rounded 16px, 8px 16px padding, mt 16px, --background-base-lower)
                        // with optional verified FlowerStar + white check (`verifiedIcon_I_rpEd`).
                        div()
                            .max_w_full()
                            .mt(px(16.))
                            .px(px(16.))
                            .py(px(8.))
                            .rounded(px(16.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .when(verified_author.is_some(), |pill| {
                                pill.child(
                                    div()
                                        .flex_none()
                                        .size(px(16.))
                                        .rounded_full()
                                        .bg(color("--status-positive"))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon("select_check", 10., "--white")),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .text_color(color("--text-default"))
                                    .child(usage_copy),
                            ),
                    )
                })
                .into_any_element()
        };

        let left_form = div()
            .flex_1()
            .min_w(px(0.))
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(header_833397)
            .child(self.guild_form_fields(
                &modal.form,
                dc_intl::t(template_form_keys(&modal.code).0),
                false,
                window,
                cx,
            ));

        let right_preview = div()
            .size_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .id("template-accept-preview-scroll")
            .track_scroll(&modal.scroll)
            .overflow_y_scroll()
            .when(modal.loading && preview.is_none(), |col| {
                col.child(
                    div()
                        .text_size(px(13.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::tr("Loading template...")),
                )
            })
            .when_some(preview, |col, p| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight(700.))
                                .text_color(color("--text-muted"))
                                .child(dc_intl::uppercase(dc_intl::t("Zxk1OF"))),
                        )
                        .children(p.channels.iter().map(|ch| {
                            let is_cat = ch.kind == CATEGORY;
                            let glyph = if ch.kind == VOICE {
                                "voice_channel"
                            } else {
                                "text_channel"
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(!is_cat, |row| row.pl(px(12.)))
                                .when(!is_cat, |row| row.child(icon(glyph, 14., "--icon-muted")))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(if is_cat { 11. } else { 13. }))
                                        .font_weight(FontWeight(if is_cat { 700. } else { 500. }))
                                        .text_color(color(if is_cat {
                                            "--text-muted"
                                        } else {
                                            "--text-default"
                                        }))
                                        .child(if is_cat {
                                            dc_intl::uppercase(&ch.name)
                                        } else {
                                            ch.name.clone()
                                        }),
                                )
                        })),
                )
                .when(!p.roles.is_empty(), |col| {
                    col.child(div().h(px(1.)).bg(color("--border-subtle")))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight(700.))
                                        .text_color(color("--text-muted"))
                                        .child(dc_intl::uppercase(dc_intl::t("RJ1e/r"))),
                                )
                                .child(div().flex().flex_wrap().gap(px(6.)).children(
                                    p.roles.iter().map(|role| {
                                        let dot = if role.color != 0 {
                                            gpui::rgb(role.color)
                                        } else {
                                            color("--text-muted")
                                        };
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(10.))
                                            .border_1()
                                            .border_color(color("--border-subtle"))
                                            .bg(color("--background-surface-high"))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .size(px(8.))
                                                    .rounded_full()
                                                    .bg(dot),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(px(12.))
                                                    .text_color(color("--text-default"))
                                                    .child(crate::emoji_font::name(role.name.clone())),
                                            )
                                    }),
                                )),
                        )
                })
                .child(
                    div()
                        .pt(px(4.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::t("de7DpI")),
                )
            });

        let layer = div()
            .id("template-accept-modal-layer")
            .occlude()
            .absolute()
            .inset_0()
            .bg(pose.dim(color("--background-scrim")))
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.template_accept = None;
                cx.notify();
            }))
            .child(
                div()
                    .posed(pose)
                    .parity_with_border("template-accept-modal", 1.)
                    .id("template-accept-modal")
                    .occlude()
                    .relative()
                    .w(px(640.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(color("--border-subtle"))
                    .bg(super::settings::client_theme::solid(
                        "--background-surface-high",
                    ))
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.28),
                        offset: gpui::point(px(0.), px(12.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .child(left_form.debug_selector(|| "template-accept-form".to_owned()))
                            // As high as the form beside it; a longer preview scrolls.
                            .child(
                                div()
                                    .debug_selector(|| "template-accept-preview".to_owned())
                                    .relative()
                                    .w(px(280.))
                                    .flex_none()
                                    .border_l_1()
                                    .border_color(color("--border-subtle"))
                                    .bg(color("--background-base-lower"))
                                    .child(div().absolute().inset_0().child(right_preview)),
                            ),
                    )
                    .child(
                        div()
                            .id("template-accept-close")
                            .absolute()
                            .top(px(12.))
                            .right(px(12.))
                            .size(px(32.))
                            .rounded(px(8.))
                            .hover(|s| s.bg(color("--background-mod-subtle")))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("close", 20., "--interactive-icon-default"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.template_accept = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .px(px(24.))
                            .py(px(14.))
                            .border_t_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-base-lower"))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("template-accept-cancel")
                                    .px(px(12.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .cursor_pointer()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(dc_intl::t("ETE/oC"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.template_accept = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                self.create_guild_button(
                                    "template-accept-create",
                                    dc_intl::t("CumH4u"),
                                    name_ready,
                                    self.creating_guild(),
                                    cx,
                                    |this, _, cx| this.submit_template_accept(cx),
                                ),
                            ),
                    ),
            );
        Some(deferred(layer).with_priority(3).stacked_as("template-accept").into_any_element())
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_template_accept(
        &mut self,
        arg: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        if arg.trim() == "close" {
            self.template_accept = None;
            cx.notify();
            return "template-accept: closed".to_owned();
        }
        let code = match arg.trim() {
            "builtin" => "64UDvRNCC52Y",
            "github" => "UqzZCTj2zfwy",
            _ => "hvtBQMfw6uSJ",
        };
        self.open_template_accept_modal(code, window, cx);
        if arg.trim() == "error" {
            self.template_accept_fetched(
                &format!("guild-template:{code}"),
                &json!({"message": "Unknown Guild Template"}),
            );
            cx.notify();
            return "template-accept: error".to_owned();
        }
        let sample = json!({
            "code": code,
            "name": if arg.trim() == "builtin" {
                "Local Community"
            } else if arg.trim() == "github" {
                "GitHub Hackathon"
            } else {
                "Gaming Squad HQ"
            },
            "description": "Pre-built channels and roles for competitive squads and nightly customs.",
            "usage_count": 482,
            "creator": { "username": "Lorean" },
            "serialized_source_guild": {
                "channels": [
                    {"id": 1, "parent_id": null, "name": "Information", "type": 4},
                    {"id": 2, "parent_id": 1, "name": "welcome-and-rules", "type": 0},
                    {"id": 3, "parent_id": 1, "name": "announcements", "type": 0},
                    {"id": 4, "parent_id": null, "name": "Squad Chat", "type": 4},
                    {"id": 5, "parent_id": 4, "name": "general", "type": 0},
                    {"id": 6, "parent_id": 4, "name": "clips-and-highlights", "type": 0},
                    {"id": 7, "parent_id": null, "name": "Voice Comms", "type": 4},
                    {"id": 8, "parent_id": 7, "name": "Lobby", "type": 2},
                    {"id": 9, "parent_id": 7, "name": "Ranked Stack", "type": 2}
                ],
                "roles": [
                    {"id": 0, "name": "@everyone", "color": 0},
                    {"id": 1, "name": "Member", "color": 0x57f287},
                    {"id": 2, "name": "Moderator", "color": 0x5865f2},
                    {"id": 3, "name": "Captain", "color": 0xfee75c}
                ]
            }
        });
        self.template_accept_fetched(&format!("guild-template:{code}"), &sample);
        cx.notify();
        format!("template-accept: {code}")
    }
}

pub(crate) const TEMPLATE_FETCH_PREFIX: &str = "guild-template:";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TemplatePreviewChannel {
    pub id: u64,
    pub parent_id: Option<u64>,
    pub name: String,
    pub kind: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TemplatePreviewRole {
    pub name: String,
    pub color: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct GuildTemplatePreview {
    #[allow(dead_code)]
    pub code: String,
    pub name: String,
    pub description: Option<String>,
    pub usage_count: u64,
    pub creator_name: Option<String>,
    pub channels: Vec<TemplatePreviewChannel>,
    pub roles: Vec<TemplatePreviewRole>,
}

impl GuildTemplatePreview {
    /// Parses `GET /guilds/templates/{code}` payload per module 584265:
    /// - Channels sorted by `parent_id.is_none() ? 10_000 * id : 10_000 * parent_id + id`
    /// - Roles filter out `@everyone` (`id == 0` or `name == "@everyone"`) and reverse order.
    pub(crate) fn from_json(body: &Value) -> Option<Self> {
        let code = body["code"].as_str()?.to_owned();
        let name = body["name"].as_str().unwrap_or(&code).to_owned();
        let description = body["description"].as_str().map(str::to_owned);
        let usage_count = body["usage_count"].as_u64().unwrap_or(0);
        let creator_name = body["creator"]["username"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let source = &body["serialized_source_guild"];
        let mut channels: Vec<TemplatePreviewChannel> = source["channels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let id = c["id"]
                    .as_u64()
                    .or_else(|| c["id"].as_str()?.parse().ok())?;
                let parent_id = c["parent_id"]
                    .as_u64()
                    .or_else(|| c["parent_id"].as_str().and_then(|s| s.parse().ok()));
                let name = c["name"].as_str()?.to_owned();
                let kind = c["type"].as_u64().unwrap_or(0) as u8;
                Some(TemplatePreviewChannel {
                    id,
                    parent_id,
                    name,
                    kind,
                })
            })
            .collect();
        channels.sort_by_key(|c| template_channel_sort_key(c.id, c.parent_id));

        let mut roles: Vec<TemplatePreviewRole> = source["roles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let id = r["id"]
                    .as_u64()
                    .or_else(|| r["id"].as_str().and_then(|s| s.parse().ok()));
                let name = r["name"].as_str()?;
                if id == Some(0) || name == "@everyone" {
                    return None;
                }
                let color = r["color"].as_u64().unwrap_or(0) as u32;
                Some(TemplatePreviewRole {
                    name: name.to_owned(),
                    color,
                })
            })
            .collect();
        roles.reverse();

        Some(Self {
            code,
            name,
            description,
            usage_count,
            creator_name,
            channels,
            roles,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn usage_copy(&self) -> String {
        self.usage_copy_with_author(builtin_template_meta(&self.code).1)
    }

    /// Module 833397 (`GuildTemplateUsagePill`): formats `TTcKAw` when verified author or creator
    /// exists, else `cGXXHL`.
    pub(crate) fn usage_copy_with_author(&self, verified_author: Option<&str>) -> String {
        if let Some(creator) = verified_author.or(self.creator_name.as_deref()) {
            dc_intl::format(
                "TTcKAw",
                &[
                    ("usageCount", (self.usage_count as f64).into()),
                    ("creator", creator.into()),
                ],
            )
        } else {
            dc_intl::format(
                "cGXXHL",
                &[("usageCount", (self.usage_count as f64).into())],
            )
        }
    }
}

/// Module 833397 / 651539 / 401755 (`IZ`): official built-in template header text & verified author.
pub(crate) fn builtin_template_meta(code: &str) -> (&'static str, Option<&'static str>) {
    match code {
        "fVfBazbqjhXg" => (dc_intl::t("x7+QD9"), Some("Discord")),
        "64UDvRNCC52Y" => (dc_intl::t("AhPF5a"), Some("Discord")),
        "6exdzMgjZgah" => (dc_intl::t("Wx7UUY"), Some("Discord")),
        "4sgbPdCjzAYU" => (dc_intl::t("sn5Z8t"), Some("Discord")),
        "hgM48av5Q69A" => (dc_intl::t("QmGwQ6"), Some("Discord")),
        "FbwUwRp4j8Es" => (dc_intl::t("sJDGZT"), Some("Discord")),
        "WYAQmEzjw3Pj" => (dc_intl::t("M/gqdd"), Some("Discord")),
        "Ctg7PUHcQmZu" => (dc_intl::t("v6JIt3"), Some("Discord")),
        "PJ6VvgEJYg45" => (dc_intl::t("zHGbB/"), Some("Discord")),
        "UqzZCTj2zfwy" => (dc_intl::t("Gde9Ve"), Some("GitHub Education")),
        _ => (dc_intl::t("xr59t7"), None),
    }
}

/// Module 651539: the name field's label and the suggested name of a built-in template's dialog, as keys.
fn template_form_keys(code: &str) -> (&'static str, &'static str) {
    match code {
        "fVfBazbqjhXg" => ("dqIIT8", "23nK4J"),
        "64UDvRNCC52Y" => ("h92KNA", "m0gjgY"),
        "6exdzMgjZgah" => ("qRmhxu", "odrS6x"),
        "4sgbPdCjzAYU" => ("ywzcXf", "T1ocgk"),
        "hgM48av5Q69A" => ("AERuYh", "MPaut5"),
        "FbwUwRp4j8Es" => ("aEHEag", "jvVOeZ"),
        "WYAQmEzjw3Pj" => ("k80WHf", "xhgNd0"),
        "Ctg7PUHcQmZu" => ("dBih7e", "VlEPTN"),
        _ => ("dBih7e", "Y6Qfju"),
    }
}

/// Module 584265 exact channel sort key: `parent_id == null ? 1e4 * id : 1e4 * parent_id + id`.
pub(crate) fn template_channel_sort_key(id: u64, parent_id: Option<u64>) -> u64 {
    match parent_id {
        None => id.saturating_mul(10_000),
        Some(parent) => parent.saturating_mul(10_000).saturating_add(id),
    }
}

pub(crate) struct TemplateAcceptModal {
    pub code: String,
    pub loading: bool,
    /// The template could not be read.
    pub error: Option<String>,
    pub preview: Option<GuildTemplatePreview>,
    pub form: GuildForm,
    scroll: ScrollHandle,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_are_read_from_codes_and_links() {
        assert_eq!(invite_code("hTKzmak").as_deref(), Some("hTKzmak"));
        assert_eq!(
            invite_code("my_server_code").as_deref(),
            Some("my_server_code")
        );
        assert_eq!(
            invite_code(" https://discord.gg/hTKzmak ").as_deref(),
            Some("hTKzmak")
        );
        assert_eq!(
            invite_code("https://discord.gg/wumpus-friends").as_deref(),
            Some("wumpus-friends")
        );
        assert_eq!(
            invite_code("https://discord.gg/wumpus_friends").as_deref(),
            Some("wumpus_friends")
        );
        assert_eq!(
            invite_code("discord.com/invite/abc123").as_deref(),
            Some("abc123")
        );
        assert_eq!(invite_code(""), None);
        assert_eq!(invite_code("not an invite!"), None);
        for k in [
            "riOUtB", "7jub2t", "qreV25", "Bnq46H", "DwDxDU", "5RL4CD", "Ts/9Ac", "13/7kX",
            "IRq5ah", "GEYI+Z", "dDZRdy",
        ] {
            assert!(dc_intl::has_key(k), "missing join-server key {k}");
        }
    }

    #[test]
    fn template_accept_584265_sorting_roles_and_intl() {
        for k in [
            "h+vyO6", "TTcKAw", "cGXXHL", "dBih7e", "Y6Qfju", "2bprXx", "Zxk1OF", "RJ1e/r",
            "de7DpI",
        ] {
            assert!(dc_intl::has_key(k), "missing 584265 key {k}");
        }
        let body = json!({
            "code": "abc123",
            "name": "Study Hub",
            "usage_count": 5,
            "creator": {"username": "Lorean"},
            "serialized_source_guild": {
                "channels": [
                    {"id": 2, "parent_id": 1, "name": "general", "type": 0},
                    {"id": 1, "parent_id": null, "name": "Text", "type": 4},
                    {"id": 4, "parent_id": 3, "name": "Voice", "type": 2},
                    {"id": 3, "parent_id": null, "name": "Voice Cat", "type": 4}
                ],
                "roles": [
                    {"id": 0, "name": "@everyone", "color": 0},
                    {"id": 1, "name": "Student", "color": 0x123456},
                    {"id": 2, "name": "Tutor", "color": 0x654321}
                ]
            }
        });
        let p = GuildTemplatePreview::from_json(&body).unwrap();
        let ch_names: Vec<&str> = p.channels.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(ch_names, ["Text", "general", "Voice Cat", "Voice"]);
        let role_names: Vec<&str> = p.roles.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(role_names, ["Tutor", "Student"]);
        assert!(p.usage_copy().contains("5"));
    }

    #[test]
    fn guild_template_header_833397_builtins_and_intl() {
        for k in [
            "mDFGFj", "h+vyO6", "TTcKAw", "cGXXHL", "xr59t7", "x7+QD9", "AhPF5a", "Wx7UUY",
            "sn5Z8t", "QmGwQ6", "sJDGZT", "M/gqdd", "v6JIt3", "zHGbB/", "Gde9Ve",
        ] {
            assert!(dc_intl::has_key(k), "missing 833397/651539 key {k}");
        }
        assert_eq!(builtin_template_meta("64UDvRNCC52Y").1, Some("Discord"));
        assert_eq!(
            builtin_template_meta("UqzZCTj2zfwy").1,
            Some("GitHub Education")
        );
        assert_eq!(builtin_template_meta("customCode").1, None);
        assert_eq!(builtin_template_meta("customCode").0, dc_intl::t("xr59t7"));
        for code in [
            "fVfBazbqjhXg", "64UDvRNCC52Y", "6exdzMgjZgah", "4sgbPdCjzAYU", "hgM48av5Q69A",
            "FbwUwRp4j8Es", "WYAQmEzjw3Pj", "Ctg7PUHcQmZu", "customCode",
        ] {
            let (label, name) = template_form_keys(code);
            assert!(dc_intl::has_key(label), "{code}: {label}");
            let name = dc_intl::format(name, &[("username", "wumpus".into())]);
            assert!(name.contains("wumpus"), "{code}: {name}");
        }
    }

    #[test]
    fn unwraps_rest_envelopes_for_template_and_guild_creation() {
        let created = json!({
            "ok": true,
            "status": 201,
            "body": { "id": "9876543210", "name": "My New Server" }
        });
        let (ok, payload) = super::super::accept_invite::unwrap_rest_envelope(&created);
        assert!(ok);
        assert_eq!(payload["id"].as_str(), Some("9876543210"));

        let err = json!({
            "ok": false,
            "status": 400,
            "body": { "code": 30001, "message": "Maximum number of guilds reached (100)" }
        });
        let (ok, payload) = super::super::accept_invite::unwrap_rest_envelope(&err);
        assert!(!ok);
        assert_eq!(
            payload["message"].as_str(),
            Some("Maximum number of guilds reached (100)")
        );
    }
}

// gpui's test context comes with the capture feature's `test-support`.
#[cfg(all(test, feature = "capture"))]
mod editor_tests {
    use super::{Editor, EditorEvent, field_editor, invite_code};
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Subscription,
        Window, div,
    };

    #[gpui::test]
    fn join_server_enter_keeps_invite_text_for_submit(cx: &mut gpui::TestAppContext) {
        struct Host {
            invite: Entity<Editor>,
            submitted: Option<Option<String>>,
            _sub: Subscription,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(self.invite.clone())
            }
        }
        let style = crate::editor::EditorStyle {
            font: gpui::font("Arial"),
            size: 16.,
            line_height: 22.,
            text: gpui::white().into(),
            placeholder: gpui::white().into(),
            placeholder_italic: false,
            selection: gpui::black().into(),
            caret: gpui::white().into(),
        };
        let window = cx.add_window(|window, cx| {
            let invite = cx.new(|cx| field_editor("https://discord.gg/hTKzmak", "", style, cx));
            let _sub = cx.subscribe_in(
                &invite,
                window,
                |this: &mut Host, _, event: &EditorEvent, _, cx| {
                    if matches!(event, EditorEvent::Submit(_)) {
                        let text = this.invite.read(cx).text().to_owned();
                        this.submitted = Some(invite_code(&text));
                    }
                },
            );
            Host {
                invite,
                submitted: None,
                _sub,
            }
        });
        window
            .update(cx, |host, _, cx| {
                host.invite.update(cx, |editor, cx| {
                    editor.set_text("https://discord.gg/hTKzmak");
                    editor.submit(cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |host, _, cx| {
                assert_eq!(host.invite.read(cx).text(), "https://discord.gg/hTKzmak");
                assert_eq!(host.submitted, Some(Some("hTKzmak".to_owned())));
            })
            .unwrap();
    }
}
