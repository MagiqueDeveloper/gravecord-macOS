//! Translate (`src/plugins/translate/index.tsx`, GPL-3.0-or-later):
//! multi-provider message translation (Google, DeepL, Kagi), language selector modal,
//! and composer auto-translate before sending.

use super::super::Root;
use super::super::tooltip::{Body, Side, Tip};
use super::super::{color, icon};
use super::{action_chip, plugin_modal};
use crate::net::Request;
use crate::plugins::translate_ext::{
    LANGUAGES, TranslateProvider, TranslateService, failure_toast_text, retry_after_from_body,
};
use crate::plugins::{self, State};
use dc_state::{Id, Message};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

const ID: &str = "Translate";
const RX_PREFIX: &str = "plugin-vctrans-rx:";
const TX_PREFIX: &str = "plugin-vctrans-tx:";

#[derive(Clone, Debug)]
struct Cfg {
    received_input: String,
    received_output: String,
    sent_input: String,
    sent_output: String,
    service: TranslateService,
    deepl_key: String,
    kagi_session: String,
    auto_translate: bool,
    show_tooltip: bool,
}

#[derive(Clone)]
struct ShownRx {
    channel: Option<Id>,
    src: String,
    text: String,
}

struct PendingTranslation {
    channel: Id,
    account: Option<Id>,
    original: String,
}

#[derive(Default)]
struct TransState {
    next_tx: u64,
    pending_tx: HashMap<u64, PendingTranslation>,
    pending_rx: HashMap<Id, Id>,
    shown_rx: HashMap<Id, ShownRx>,
    modal_open: bool,
    picking_field: Option<&'static str>,
    auto_notice: Option<String>,
}

thread_local! {
    static STATE: RefCell<TransState> = RefCell::new(TransState::default());
    static COOLDOWNS: RefCell<HashMap<TranslateProvider, std::time::Instant>> =
        RefCell::new(HashMap::new());
}

pub(super) fn note_provider_outcome(body: &Value, fallback: TranslateProvider) {
    let provider = body["provider"]
        .as_str()
        .and_then(TranslateProvider::parse)
        .unwrap_or(fallback);
    let succeeded = body["ok"].as_bool() == Some(true)
        && body["text"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty());
    if succeeded {
        COOLDOWNS.with(|c| {
            c.borrow_mut().remove(&provider);
        });
        return;
    }
    if let Some(secs) = retry_after_from_body(body) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        COOLDOWNS.with(|c| {
            c.borrow_mut().insert(provider, deadline);
        });
    }
}

pub(super) fn provider_cooldown_deadline(provider: TranslateProvider) -> Option<std::time::Instant> {
    let now = std::time::Instant::now();
    COOLDOWNS.with(|c| {
        let mut map = c.borrow_mut();
        let deadline = *map.get(&provider)?;
        if deadline > now {
            Some(deadline)
        } else {
            map.remove(&provider);
            None
        }
    })
}

pub(super) fn provider_cooldown_active(provider: TranslateProvider) -> bool {
    provider_cooldown_deadline(provider).is_some()
}

#[cfg(all(test, feature = "capture"))]
pub(super) fn clear_provider_cooldowns() {
    COOLDOWNS.with(|c| c.borrow_mut().clear());
}

fn read_in(state: &State) -> Option<Cfg> {
    if !state.is_on(ID) {
        return None;
    }
    let flag = |k: &str| state.value(ID, k) == Value::Bool(true);
    let received_input = state
        .value(ID, "receivedInput")
        .as_str()
        .unwrap_or("auto")
        .to_owned();
    let received_output = state
        .value(ID, "receivedOutput")
        .as_str()
        .unwrap_or("en")
        .to_owned();
    let sent_input = state
        .value(ID, "sentInput")
        .as_str()
        .unwrap_or("auto")
        .to_owned();
    let sent_output = state
        .value(ID, "sentOutput")
        .as_str()
        .unwrap_or("en")
        .to_owned();
    let svc = state
        .value(ID, "service")
        .as_str()
        .unwrap_or("google")
        .to_owned();
    let deepl_key = state
        .value(ID, "deeplApiKey")
        .as_str()
        .unwrap_or("")
        .to_owned();
    let kagi_session = state
        .value(ID, "kagiSession")
        .as_str()
        .unwrap_or("")
        .to_owned();
    Some(Cfg {
        received_input,
        received_output,
        sent_input,
        sent_output,
        service: TranslateService::parse(&svc),
        deepl_key,
        kagi_session,
        auto_translate: flag("autoTranslate"),
        show_tooltip: flag("showAutoTranslateTooltip"),
    })
}

pub(in crate::ui) fn on() -> bool {
    !plugins::bypassed() && plugins::with(read_in).is_some()
}

pub(in crate::ui) fn offers_translate(content: &str) -> bool {
    !content.trim().is_empty() && on()
}

pub(in crate::ui) fn close_modal() -> bool {
    STATE.with(|c| {
        let mut st = c.borrow_mut();
        st.picking_field = None;
        if st.modal_open {
            st.modal_open = false;
            true
        } else {
            false
        }
    })
}

fn secret_for(cfg: &Cfg) -> String {
    match cfg.service {
        TranslateService::DeeplFree | TranslateService::DeeplPro => cfg.deepl_key.clone(),
        TranslateService::Kagi => cfg.kagi_session.clone(),
        TranslateService::Google => String::new(),
    }
}

fn lang_name(code: &str) -> &str {
    LANGUAGES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map_or(code, |(_, name)| *name)
}

impl Root {
    pub(in crate::ui) fn translate_start_message(
        &mut self,
        channel: Id,
        message: Id,
        content: String,
    ) {
        if plugins::bypassed() {
            return;
        }
        let Some(cfg) = plugins::with(read_in) else {
            return;
        };
        if content.trim().is_empty() {
            return;
        }
        STATE.with(|c| {
            c.borrow_mut().pending_rx.insert(message, channel);
        });
        let _ = self.requests.send(Request::PluginTranslateExt {
            key: format!("{RX_PREFIX}{message}"),
            service: cfg.service,
            secret: secret_for(&cfg),
            source: cfg.received_input,
            target: cfg.received_output,
            text: content,
            automatic: false,
        });
    }

    pub(in crate::ui) fn translate_intercept_outgoing(
        &mut self,
        content: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if plugins::bypassed() {
            return false;
        }
        let Some(cfg) = plugins::with(read_in) else {
            return false;
        };
        if !cfg.auto_translate || content.trim().is_empty() {
            return false;
        }
        if provider_cooldown_active(TranslateProvider::from_service(cfg.service)) {
            self.put_critical_toast(dc_intl::t("Whhv4w").to_owned(), cx);
            cx.notify();
            return false;
        }
        let Some(channel) = self.channel else {
            return false;
        };
        let pending = PendingTranslation {
            channel,
            account: self.stores.current_user.as_ref().map(|user| user.id),
            original: content.to_owned(),
        };
        let seq = STATE.with(|c| {
            let mut st = c.borrow_mut();
            st.next_tx += 1;
            let seq = st.next_tx;
            st.pending_tx.insert(seq, pending);
            seq
        });
        let _ = self.requests.send(Request::PluginTranslateExt {
            key: format!("{TX_PREFIX}{seq}"),
            service: cfg.service,
            secret: secret_for(&cfg),
            source: cfg.sent_input,
            target: cfg.sent_output,
            text: content.to_owned(),
            automatic: true,
        });
        if cfg.show_tooltip {
            STATE.with(|c| {
                c.borrow_mut().auto_notice = Some("Auto-translating outgoing message...".into());
            });
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn translate_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let fallback_provider = plugins::with(read_in).map_or(TranslateProvider::Google, |cfg| {
            TranslateProvider::from_service(cfg.service)
        });
        if let Some(msg_str) = key.strip_prefix(RX_PREFIX) {
            let parsed_id = msg_str.parse::<Id>().ok();
            let channel = parsed_id
                .and_then(|id| STATE.with(|c| c.borrow_mut().pending_rx.remove(&id)))
                .or(self.channel);
            note_provider_outcome(body, fallback_provider);
            if let (Some(id), Some(true), Some(text)) =
                (parsed_id, body["ok"].as_bool(), body["text"].as_str())
                && !text.trim().is_empty()
            {
                let src = body["src"].as_str().unwrap_or("auto").to_owned();
                STATE.with(|c| {
                    c.borrow_mut().shown_rx.insert(
                        id,
                        ShownRx {
                            channel,
                            src,
                            text: text.to_owned(),
                        },
                    );
                });
                self.invalidate_message_row_height(id);
            } else {
                self.put_critical_toast(failure_toast_text(body).to_owned(), cx);
            }
            cx.notify();
            return true;
        }
        if let Some(seq_str) = key.strip_prefix(TX_PREFIX) {
            let seq = seq_str.parse::<u64>().unwrap_or(0);
            let Some(pending) = STATE.with(|c| c.borrow_mut().pending_tx.remove(&seq)) else {
                return true;
            };
            STATE.with(|c| c.borrow_mut().auto_notice = None);
            if pending.account != self.stores.current_user.as_ref().map(|user| user.id) {
                return true;
            }
            // A queued translation can outlive the channel where Send was pressed.
            // Never send into the newly active conversation or consume its attachments.
            if self.channel != Some(pending.channel) {
                let kind = dc_state::draft::DraftType::ChannelMessage;
                let previous = self.stores.drafts.get_draft(pending.channel, kind);
                let mut draft = pending.original;
                if !previous.is_empty() && previous != draft {
                    draft.push('\n');
                    draft.push_str(previous);
                }
                self.stores.drafts.save(
                    pending.channel,
                    &draft,
                    kind,
                    None,
                    chrono::Utc::now().timestamp_millis(),
                );
                self.persist_drafts();
                self.put_critical_toast(dc_intl::t("fEptJP").to_owned(), cx);
                cx.notify();
                return true;
            }
            let fallback = Some(pending.original);
            note_provider_outcome(body, fallback_provider);
            let translated = (body["ok"].as_bool() == Some(true))
                .then(|| body["text"].as_str())
                .flatten()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned);
            let out = match translated {
                Some(text) => Some(text),
                None => {
                    self.put_critical_toast(failure_toast_text(body).to_owned(), cx);
                    fallback
                }
            };
            if let Some(text) = out {
                self.send_bypass_warning(text);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(in crate::ui) fn translate_accessory(
        &self,
        message: &Message,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() {
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                st.shown_rx.clear();
                st.pending_rx.clear();
            });
            return None;
        }
        if let Some(active) = self.active_translation_channels() {
            STATE.with(|c| {
                c.borrow_mut()
                    .shown_rx
                    .retain(|_, entry| entry.channel.is_some_and(|ch| active.contains(&Some(ch))));
            });
        }
        let ShownRx { src, text, .. } =
            STATE.with(|c| c.borrow().shown_rx.get(&message.id).cloned())?;
        let id = message.id;
        Some(
            div()
                .id(SharedString::from(format!("vc-trans-acc-{id}")))
                .mt(px(4.))
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(6.))
                .child(icon("plugin_translate", 14., "--text-muted"))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(color("--text-muted"))
                        .child(text),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(color("--text-muted"))
                        .child(format!("(translated from {} — ", lang_name(&src))),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("vc-trans-dismiss-{id}")))
                        .text_size(px(11.))
                        .text_color(color("--text-link"))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child("Dismiss")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            STATE.with(|c| {
                                c.borrow_mut().shown_rx.remove(&id);
                            });
                            this.invalidate_message_row_height(id);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(color("--text-muted"))
                        .child(")"),
                )
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn translate_composer_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let cfg = (!plugins::bypassed())
            .then(|| plugins::with(read_in))
            .flatten()?;
        let tip = STATE
            .with(|c| c.borrow().auto_notice.clone())
            .unwrap_or_else(|| {
                if cfg.auto_translate {
                    "Translate (Auto-Translate ON — Shift+Click or Right-Click to toggle)".into()
                } else {
                    "Translate Settings (Shift+Click or Right-Click to toggle Auto-Translate)"
                        .into()
                }
            });
        let btn = div()
            .id("vc-translate-composer-btn")
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(color("--background-mod-subtle")))
            .child(icon(
                "plugin_translate",
                18.,
                if cfg.auto_translate {
                    "--text-brand"
                } else {
                    "--interactive-icon-default"
                },
            ))
            .on_mouse_up(
                gpui::MouseButton::Right,
                cx.listener(|_, _, _, cx| {
                    plugins::update(|s| {
                        let cur = s.value(ID, "autoTranslate") == Value::Bool(true);
                        s.set_value(ID, "autoTranslate", &Value::Bool(!cur));
                    });
                    cx.notify();
                }),
            )
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                this.tip = None;
                if ev.modifiers().shift {
                    plugins::update(|s| {
                        let cur = s.value(ID, "autoTranslate") == Value::Bool(true);
                        s.set_value(ID, "autoTranslate", &Value::Bool(!cur));
                    });
                } else {
                    STATE.with(|c| c.borrow_mut().modal_open = true);
                }
                cx.notify();
            }));
        Some(
            self.with_tip(
                "vc-translate-composer-tip",
                Tip::body(Body::Text(tip.into()), Side::Top),
                btn,
                cx,
            )
            .into_any_element(),
        )
    }

    pub(in crate::ui) fn translate_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cfg = (!plugins::bypassed())
            .then(|| plugins::with(read_in))
            .flatten()?;
        let (open, picking) = STATE.with(|c| {
            let st = c.borrow();
            (st.modal_open, st.picking_field)
        });
        if !open {
            return None;
        }
        let rows: [(&'static str, &'static str, &str); 4] = [
            (
                "receivedInput",
                "Incoming Source Language",
                &cfg.received_input,
            ),
            (
                "receivedOutput",
                "Incoming Target Language",
                &cfg.received_output,
            ),
            ("sentInput", "Outgoing Source Language", &cfg.sent_input),
            ("sentOutput", "Outgoing Target Language", &cfg.sent_output),
        ];
        let mut body = div().px(px(20.)).pb(px(16.)).flex().flex_col().gap(px(10.));
        if let Some(field_key) = picking {
            let allow_auto = field_key.ends_with("Input");
            body = body
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-muted"))
                        .child(format!("Choose language for {field_key}:")),
                )
                .child(
                    div()
                        .id("vc-trans-lang-list")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(
                            LANGUAGES
                                .iter()
                                .filter(|(code, _)| allow_auto || *code != "auto")
                                .map(|(code, label)| {
                                    let code_str = *code;
                                    div()
                                        .id(SharedString::from(format!("tr-lang-{code_str}")))
                                        .h(px(28.))
                                        .px(px(10.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .hover(|s| s.bg(color("--interactive-background-hover")))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            plugins::update(|s| {
                                                s.set_value(ID, field_key, &Value::from(code_str));
                                            });
                                            STATE.with(|c| c.borrow_mut().picking_field = None);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .text_color(color("--text-strong"))
                                                .child(*label),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(color("--text-muted"))
                                                .child(*code),
                                        )
                                }),
                        ),
                );
        } else {
            for (k, label, cur) in rows {
                body = body.child(
                    div()
                        .id(SharedString::from(format!("tr-row-{k}")))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(color("--background-surface-higher"))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            STATE.with(|c| c.borrow_mut().picking_field = Some(k));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(color("--text-strong"))
                                .child(label),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-link"))
                                .child(format!("{} ({cur})", lang_name(cur))),
                        ),
                );
            }
            body = body.child(
                div()
                    .id("tr-auto-toggle")
                    .mt(px(4.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(color("--background-surface-higher"))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(|_, _, _, cx| {
                        plugins::update(|s| {
                            let cur = s.value(ID, "autoTranslate") == Value::Bool(true);
                            s.set_value(ID, "autoTranslate", &Value::Bool(!cur));
                        });
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(color("--text-strong"))
                            .child("Auto-Translate Outgoing Messages"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight(700.))
                            .text_color(color(if cfg.auto_translate {
                                "--text-feedback-positive"
                            } else {
                                "--text-muted"
                            }))
                            .child(if cfg.auto_translate { "ON" } else { "OFF" }),
                    ),
            );
        }
        let card = plugin_modal::shell("translate-modal", 400.)
            .child(plugin_modal::header(
                "Translate",
                Some("Configure translation languages & auto-translate".into()),
                cx.listener(|_, _, _, cx| {
                    close_modal();
                    cx.notify();
                }),
            ))
            .child(body)
            .child(plugin_modal::footer(vec![plugin_modal::primary_button(
                "tr-done",
                if picking.is_some() { "Back" } else { "Done" },
                cx.listener(move |_, _, _, cx| {
                    if picking.is_some() {
                        STATE.with(|c| c.borrow_mut().picking_field = None);
                    } else {
                        close_modal();
                    }
                    cx.notify();
                }),
            )]));
        Some(plugin_modal::backdrop(
            "tr-modal-backdrop",
            card,
            cx.listener(|_, _, _, cx| {
                close_modal();
                cx.notify();
            }),
        ))
    }

    pub(in crate::ui) fn translate_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .child(
                action_chip(
                    "tr-open-modal",
                    "Customize Languages & Auto-Translate",
                    true,
                    false,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    STATE.with(|c| c.borrow_mut().modal_open = true);
                    cx.notify();
                })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_reads_all_settings() {
        let mut state = State::default();
        assert!(read_in(&state).is_none());
        state.set_enabled(ID, true);
        let cfg = read_in(&state).expect("enabled");
        assert_eq!(cfg.received_input, "auto");
        assert_eq!(cfg.received_output, "en");
        assert_eq!(cfg.sent_input, "auto");
        assert_eq!(cfg.sent_output, "en");
        assert_eq!(cfg.service, TranslateService::Google);
        assert!(cfg.deepl_key.is_empty());
        assert!(cfg.kagi_session.is_empty());
        assert!(!cfg.auto_translate);
        assert!(cfg.show_tooltip);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;
    use crate::net::Request;
    use dc_state::Message;
    use serde_json::json;

    struct RestorePlugins {
        translate_on: bool,
        translate_auto: Value,
        msg_translate_on: bool,
    }

    impl RestorePlugins {
        fn capture() -> Self {
            plugins::with(|state| Self {
                translate_on: state.enabled(ID),
                translate_auto: state.value(ID, "autoTranslate"),
                msg_translate_on: state.enabled("MessageTranslate"),
            })
        }
    }

    impl Drop for RestorePlugins {
        fn drop(&mut self) {
            let translate_on = self.translate_on;
            let translate_auto = self.translate_auto.clone();
            let msg_translate_on = self.msg_translate_on;
            plugins::update(|state| {
                state.set_enabled(ID, translate_on);
                state.set_value(ID, "autoTranslate", &translate_auto);
                state.set_enabled("MessageTranslate", msg_translate_on);
            });
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                st.pending_tx.clear();
                st.pending_rx.clear();
                st.shown_rx.clear();
                st.auto_notice = None;
            });
            clear_provider_cooldowns();
            super::super::message_translate::clear_cache();
        }
    }

    fn test_message(channel_id: Id, id: Id, content: &str) -> Message {
        Message::from_value(&json!({
            "id": id.to_string(),
            "channel_id": channel_id.to_string(),
            "content": content,
            "timestamp": "2026-01-01T00:00:00.000000+00:00",
            "author": {"id": "777", "username": "alice"}
        }))
        .expect("fixture message")
    }

    #[test]
    fn translate_success_errors_side_view_and_key_isolation() {
        let _restore = RestorePlugins::capture();
        plugins::update(|state| {
            state.set_enabled(ID, true);
            state.set_value(ID, "autoTranslate", &Value::Bool(true));
            state.set_enabled("MessageTranslate", true);
        });

        assert!(offers_translate("hola"));
        assert!(!offers_translate("   \n\t  "));

        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) =
                    app.add_window_view(|_, cx| Root::new(requests, updates, cx));

                root.update_in(cx, |root, window, cx| {
                    while queue.try_recv().is_some() {}
                    let main_ch: Id = 100;
                    let side_ch: Id = 200;
                    let other_ch: Id = 300;
                    let msg_main = test_message(main_ch, 1001, "Hola mundo");
                    let msg_blank = test_message(main_ch, 1002, "   \n\t  ");
                    let msg_side = test_message(side_ch, 2002, "Bonjour");

                    root.channel = Some(main_ch);
                    root.stores
                        .messages
                        .insert(main_ch, vec![msg_main.clone(), msg_blank.clone()]);
                    root.stores
                        .messages
                        .insert(side_ch, vec![msg_side.clone()]);

                    // 1. Hover bar and message menu offer Translate only for non-blank content,
                    //    and running Action::PluginTranslate queues Request::PluginTranslateExt.
                    assert!(root.bar_caps(&msg_main, false).translate);
                    assert!(!root.bar_caps(&msg_blank, false).translate);
                    assert!(root.saved_flags(msg_main.id).translate);
                    assert!(!root.saved_flags(msg_blank.id).translate);
                    root.run_action(
                        crate::ui::menu::Action::PluginTranslate,
                        msg_main.id,
                        window,
                        cx,
                    );
                    let Some(Request::PluginTranslateExt {
                        key,
                        service,
                        text,
                        automatic,
                        ..
                    }) = queue.try_recv()
                    else {
                        panic!("expected PluginTranslateExt request");
                    };
                    assert_eq!(key, format!("{RX_PREFIX}{}", msg_main.id));
                    assert_eq!(service, TranslateService::Google);
                    assert_eq!(text, "Hola mundo");
                    assert!(!automatic);

                    // 2. Key isolation: Translate+ and MessageTranslate do not claim Vencord Translate keys.
                    let ok_body = json!({"ok": true, "src": "es", "text": "Hello world", "confidence": 0.99});
                    assert!(!root.translate_plus_fetched(&key, &ok_body, cx));
                    assert!(!root.message_translate_fetched(&key, &ok_body, cx));
                    assert!(root.translate_fetched(&key, &ok_body, cx));
                    assert!(root.app_toast.is_none());

                    // 3. First render keeps the translation even before any prior accessory render.
                    assert!(root.translate_accessory(&msg_main, cx).is_some());

                    // 4. Temporary side-view channel swap must NOT wipe main chat's translation.
                    let prev_side = root.side_view_rendering.replace(true);
                    let prev_ch = root.channel.replace(side_ch);
                    assert!(root.translate_accessory(&msg_side, cx).is_none());
                    root.channel = prev_ch;
                    root.side_view_rendering.set(prev_side);
                    assert!(
                        root.translate_accessory(&msg_main, cx).is_some(),
                        "side-view render swap must not clear main channel translations"
                    );

                    // 5. Navigating to another channel prunes the departed channel's translation.
                    root.channel = Some(other_ch);
                    assert!(root.translate_accessory(&msg_main, cx).is_none());
                    root.channel = Some(main_ch);
                    assert!(root.translate_accessory(&msg_main, cx).is_none());

                    // 6. Provider failures show categorized localized critical error toasts.
                    for (failure_body, expected_key) in [
                        (Value::Null, "fEptJP"),
                        (
                            json!({"ok": false, "provider": "google", "status": 429, "reason": "rate_limited", "retry_after_secs": 45}),
                            "Whhv4w",
                        ),
                        (
                            json!({"ok": false, "provider": "deepl", "status": 401, "reason": "missing_credentials"}),
                            "pzCe7h",
                        ),
                        (
                            json!({"ok": false, "provider": "deepl-pro", "status": 403, "reason": "auth"}),
                            "hsLIsW",
                        ),
                        (
                            json!({"ok": false, "provider": "google", "status": 0, "reason": "network"}),
                            "fb3n+4",
                        ),
                        (
                            json!({"ok": false, "provider": "google", "status": 200, "reason": "invalid_response"}),
                            "dpFK4M",
                        ),
                        (json!({"ok": true, "src": "es", "text": "   "}), "dpFK4M"),
                        (
                            json!({"ok": false, "provider": "kagi", "status": 502, "reason": "http"}),
                            "Bm7DFg",
                        ),
                    ] {
                        clear_provider_cooldowns();
                        root.app_toast = None;
                        root.translate_start_message(main_ch, msg_main.id, msg_main.content.clone());
                        let _ = queue.try_recv();
                        assert!(root.translate_fetched(&key, &failure_body, cx));
                        let toast = root
                            .app_toast
                            .as_ref()
                            .expect("failure must display critical toast");
                        assert!(toast.critical, "error toast must be critical");
                        assert!(!toast.success, "error toast must not be styled as success");
                        assert_eq!(toast.message, dc_intl::t(expected_key));
                    }

                    // A late response must not post in a different conversation.
                    root.stores.drafts = dc_state::draft::DraftStore::initialize(None, Some(42));
                    clear_provider_cooldowns();
                    while queue.try_recv().is_some() {}
                    assert!(root.translate_intercept_outgoing("from main", cx));
                    let Some(Request::PluginTranslateExt { key, .. }) = queue.try_recv() else {
                        panic!("expected outgoing translation");
                    };
                    root.channel = Some(other_ch);
                    let response = json!({"ok": true, "text": "late translation"});
                    assert!(root.translate_fetched(&key, &response, cx));
                    assert!(root.translate_fetched(&key, &response, cx));
                    assert!(queue.try_recv().is_none());
                    assert_eq!(
                        root.stores.drafts.get_draft(main_ch, dc_state::draft::DraftType::ChannelMessage),
                        "from main"
                    );
                    root.channel = Some(main_ch);

                    // 7. Outgoing auto-translate failure shows categorized critical toast and falls back cleanly.
                    clear_provider_cooldowns();
                    root.app_toast = None;
                    while queue.try_recv().is_some() {}
                    assert!(root.translate_intercept_outgoing("secret draft", cx));
                    let Some(Request::PluginTranslateExt {
                        key: tx_key,
                        automatic: tx_auto,
                        ..
                    }) = queue.try_recv()
                    else {
                        panic!("expected outgoing PluginTranslateExt request");
                    };
                    assert!(tx_key.starts_with(TX_PREFIX));
                    assert!(tx_auto);
                    assert!(root.translate_fetched(
                        &tx_key,
                        &json!({"ok": false, "provider": "google", "status": 0, "reason": "network"}),
                        cx,
                    ));
                    let tx_toast = root
                        .app_toast
                        .as_ref()
                        .expect("outgoing failure must show critical toast");
                    assert!(tx_toast.critical && !tx_toast.success);
                    assert_eq!(tx_toast.message, dc_intl::t("fb3n+4"));
                    assert!(!tx_toast.message.contains("secret draft"));

                    // 8. Translate+ failures (null, 429, invalid_response) show categorized localized critical toasts.
                    for (tp_body, expected_key) in [
                        (Value::Null, "fEptJP"),
                        (
                            json!({"ok": false, "provider": "google", "status": 429, "reason": "rate_limited", "retry_after_secs": 30}),
                            "Whhv4w",
                        ),
                        (
                            json!({"ok": false, "provider": "google", "status": 200, "reason": "invalid_response"}),
                            "dpFK4M",
                        ),
                    ] {
                        clear_provider_cooldowns();
                        root.app_toast = None;
                        assert!(root.translate_plus_fetched("plugin-translate-plus:555", &tp_body, cx));
                        let tp_toast = root
                            .app_toast
                            .as_ref()
                            .expect("Translate+ failure must show critical toast");
                        assert!(tp_toast.critical && !tp_toast.success);
                        assert_eq!(tp_toast.message, dc_intl::t(expected_key));
                    }

                    // 9. MessageTranslate non-429 failure caches failed message so subsequent renders do not loop.
                    clear_provider_cooldowns();
                    super::super::message_translate::clear_cache();
                    let msg_auto = test_message(main_ch, 3003, "Bonjour tout le monde");
                    while queue.try_recv().is_some() {}
                    assert!(root.message_translate_override(&msg_auto).is_none());
                    let Some(Request::PluginTranslateExt {
                        key: mt_key,
                        automatic: mt_auto,
                        ..
                    }) = queue.try_recv()
                    else {
                        panic!("expected MessageTranslate request");
                    };
                    assert!(mt_key.starts_with("plugin-msgtrans:"));
                    assert!(mt_auto);
                    assert!(!root.translate_fetched(&mt_key, &Value::Null, cx));
                    assert!(root.message_translate_fetched(&mt_key, &Value::Null, cx));
                    assert!(root.message_translate_override(&msg_auto).is_none());
                    assert!(
                        queue.try_recv().is_none(),
                        "failed MessageTranslate must not spam repeat requests on next render"
                    );

                    // 10. MessageTranslate 429 pauses automatic requests across ALL messages and outgoing auto-translate,
                    //     while preserving manual retries and recovering once manual retry succeeds.
                    clear_provider_cooldowns();
                    super::super::message_translate::clear_cache();
                    root.app_toast = None;
                    let msg_rl_1 = test_message(main_ch, 4001, "Bonjour un");
                    let msg_rl_2 = test_message(main_ch, 4002, "Bonjour deux");
                    while queue.try_recv().is_some() {}
                    assert!(root.message_translate_override(&msg_rl_1).is_none());
                    let Some(Request::PluginTranslateExt { key: mt_rl_key, .. }) = queue.try_recv()
                    else {
                        panic!("expected MessageTranslate request for msg_rl_1");
                    };
                    assert!(root.message_translate_fetched(
                        &mt_rl_key,
                        &json!({"ok": false, "provider": "google", "status": 429, "reason": "rate_limited", "retry_after_secs": 60}),
                        cx,
                    ));
                    assert_eq!(
                        root.app_toast.as_ref().map(|t| t.message.as_str()),
                        Some(dc_intl::t("Whhv4w"))
                    );
                    // Neither msg_rl_1 nor a brand new message msg_rl_2 may enqueue automatic requests during cooldown.
                    assert!(root.message_translate_override(&msg_rl_1).is_none());
                    assert!(root.message_translate_override(&msg_rl_2).is_none());
                    assert!(
                        queue.try_recv().is_none(),
                        "429 cooldown must suppress automatic MessageTranslate across messages"
                    );
                    // Outgoing auto-translate also skips queuing during active Google cooldown.
                    assert!(!root.translate_intercept_outgoing("draft during cooldown", cx));
                    assert!(queue.try_recv().is_none());

                    // Manual retry via Translate is preserved during cooldown.
                    root.translate_start_message(main_ch, msg_rl_2.id, msg_rl_2.content.clone());
                    let Some(Request::PluginTranslateExt {
                        key: manual_key,
                        automatic: manual_auto,
                        ..
                    }) = queue.try_recv()
                    else {
                        panic!("manual retry must still be queued during automatic cooldown");
                    };
                    assert!(!manual_auto);
                    assert!(root.translate_fetched(
                        &manual_key,
                        &json!({"ok": true, "provider": "google", "src": "fr", "text": "Hello two", "confidence": 0.99}),
                        cx,
                    ));
                    // Successful manual retry clears the cooldown so automatic MessageTranslate can resume.
                    assert!(root.message_translate_override(&msg_rl_2).is_none());
                    assert!(
                        matches!(
                            queue.try_recv(),
                            Some(Request::PluginTranslateExt { automatic: true, .. })
                        ),
                        "automatic MessageTranslate should resume after manual retry succeeds"
                    );
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
