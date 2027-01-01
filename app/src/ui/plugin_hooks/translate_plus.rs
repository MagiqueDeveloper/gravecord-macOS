//! Translate+ (Equicord `src/equicordplugins/translatePlus`, GPL-3.0-or-later): "Translate" in a message's menu
//! (after Copy Text) and in its hover bar, for a message with text. The translation (`plugins::translate_plus`, asked
//! of `net.rs`) is drawn under the message, after its other accessories (`renderMessageAccessory`): the plugin's icon,
//! the text read as markdown, then " (translated from <language> - Dismiss)", in muted italic 8px below the rest
//! (`.eq-trans-accessory`). Dismiss takes it away; leaving the channel does too, as the original's accessory state
//! goes with the message's row. Not part of the pinned client.
//!
//! GAP: a code block inside the translation is drawn as plain text in the line, where the original's markdown parser
//! draws a code block.

use super::super::Root;
use dc_state::{Id, Message};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

const ID: &str = "Translate+";
const KEY: &str = "plugin-translate-plus:";

#[derive(Clone)]
struct Shown {
    channel: Option<Id>,
    src: String,
    text: String,
}

/// What [`Root::translation_under`] draws, for Translate+ and for Translate (`plugin_hooks/translate.rs`).
pub(super) struct Translation<'a> {
    pub text: &'a str,
    /// The name of the language it was translated from.
    pub language: &'a str,
    /// The original breaks the line before "(translated from" (Translate).
    pub note_below: bool,
    /// The line height.
    pub line: f32,
    /// Forgets the translation of a message.
    pub dismiss: fn(Id),
}

thread_local! {
    /// The translations shown, by message: the channel, language found, and translated text.
    static SHOWN: RefCell<HashMap<Id, Shown>> = RefCell::new(HashMap::new());
    /// In-flight message translations, mapped to the channel they came from.
    static PENDING: RefCell<HashMap<Id, Id>> = RefCell::new(HashMap::new());
}

/// Whether "Translate" is offered for a message with this text.
pub(in crate::ui) fn translate_plus(content: &str) -> bool {
    !content.trim().is_empty() && !crate::plugins::bypassed() && crate::plugin_on!("Translate+")
}

impl Root {
    /// `handleTranslate`: the message's text goes out to be translated.
    pub(in crate::ui) fn translate_plus_start(
        &mut self,
        channel: Id,
        message: Id,
        content: String,
    ) {
        if !translate_plus(&content) {
            return;
        }
        PENDING.with(|pending| {
            pending.borrow_mut().insert(message, channel);
        });
        let ask = crate::plugins::with(|state| {
            let flag = |name: &str| state.value(ID, name) == Value::Bool(true);
            let target = state.value(ID, "target");
            crate::net::Request::PluginTranslate {
                key: format!("{KEY}{message}"),
                text: content,
                target: target.as_str().unwrap_or("en").to_owned(),
                toki: flag("toki"),
                sitelen: flag("sitelen"),
                shavian: flag("shavian"),
            }
        });
        let _ = self.requests.send(ask);
    }

    /// A translation arrived. True when the key was ours.
    pub(in crate::ui) fn translate_plus_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(message) = key.strip_prefix(KEY) else {
            return false;
        };
        let parsed_id = message.parse::<Id>().ok();
        let channel = parsed_id
            .and_then(|id| PENDING.with(|pending| pending.borrow_mut().remove(&id)))
            .or(self.channel);
        if body["ok"].as_bool() != Some(false)
            && let (Some(message), Some(src), Some(text)) =
                (parsed_id, body["src"].as_str(), body["text"].as_str())
            && !text.trim().is_empty()
        {
            super::translate::note_provider_outcome(
                &serde_json::json!({
                    "ok": true,
                    "provider": body["provider"].as_str().unwrap_or("google"),
                    "text": text,
                }),
                crate::plugins::translate_ext::TranslateProvider::Google,
            );
            SHOWN.with(|shown| {
                shown.borrow_mut().insert(
                    message,
                    Shown {
                        channel,
                        src: src.to_owned(),
                        text: text.to_owned(),
                    },
                )
            });
            self.invalidate_message_row_height(message);
        } else {
            super::translate::note_provider_outcome(
                body,
                crate::plugins::translate_ext::TranslateProvider::Google,
            );
            self.put_critical_toast(
                crate::plugins::translate_ext::failure_toast_text(body).to_owned(),
                cx,
            );
        }
        cx.notify();
        true
    }

    /// The translation under `message`, while the plugin is on.
    pub(in crate::ui) fn translate_plus_accessory(
        &self,
        message: &Message,
        cx: &mut gpui::Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let on = !crate::plugins::bypassed() && crate::plugin_on!("Translate+");
        if !on {
            SHOWN.with(|shown| shown.borrow_mut().clear());
            PENDING.with(|pending| pending.borrow_mut().clear());
            return None;
        }
        if let Some(active) = self.active_translation_channels() {
            SHOWN.with(|shown| {
                shown
                    .borrow_mut()
                    .retain(|_, entry| entry.channel.is_some_and(|ch| active.contains(&Some(ch))));
            });
        }
        let Shown { src, text, .. } = SHOWN.with(|shown| shown.borrow().get(&message.id).cloned())?;
        let size = self.chat_font_size();
        let translation = Translation {
            text: &text,
            language: dc_intl::tr(crate::plugins::translate_plus::language_name(&src)),
            note_below: false,
            line: (size * 1.375).round(),
            dismiss: |id| {
                SHOWN.with(|shown| shown.borrow_mut().remove(&id));
            },
        };
        Some(self.translation_under(message.id, &translation, cx))
    }

    /// A translation under message `id`, after its other accessories: the plugin's icon, the text read as markdown,
    /// then where it was translated from and Dismiss, in muted italic at the chat's text size.
    pub(super) fn translation_under(
        &self,
        id: Id,
        translation: &Translation,
        cx: &gpui::Context<Self>,
    ) -> gpui::AnyElement {
        use crate::inline::{BoxStyle, Piece};
        use gpui::{IntoElement, ParentElement, Styled, div, px};
        let size = self.chat_font_size();
        let line = translation.line;
        let emoji = (22. * size / 16.).round();
        let muted: gpui::Hsla = super::super::color("--text-muted").into();
        let plain = |text: String| dc_markdown::Span {
            text,
            style: dc_markdown::Style {
                italic: true,
                ..dc_markdown::Style::default()
            },
            kind: dc_markdown::Kind::Text,
        };
        let mut spans: Vec<dc_markdown::Span> = Vec::new();
        for (index, block) in dc_markdown::parse(translation.text).iter().enumerate() {
            if index > 0 {
                spans.push(plain("\n".to_owned()));
            }
            match block {
                dc_markdown::Block::Code { text, .. } => spans.push(plain(text.clone())),
                other => spans.extend(super::super::block_spans(other).iter().cloned().map(
                    |mut span| {
                        span.style.italic = true;
                        span
                    },
                )),
            }
        }
        let links = super::super::link_runs(&spans);
        let mut pieces: Vec<Piece> = Vec::with_capacity(spans.len() + 4);
        // `<Icon height={16} width={16} />` with `margin-right: .25em`, on the text's baseline.
        let mut icon = self.piece(&plain(String::new()), muted, size, 400., emoji);
        icon.boxed = Some(BoxStyle {
            picture: None,
            icon: Some((
                "icons/plugin_translate.svg".into(),
                px(16.),
                px(16. + size / 4.),
            )),
            padding_x: px(0.),
            height: px(16.),
            top: px((line - 16.) / 2. - 1.),
            background: gpui::Hsla::transparent_black(),
            border: gpui::Hsla::transparent_black(),
            radius: px(0.),
            text_line_height: px(line),
            text_top: px(0.),
            ..BoxStyle::default()
        });
        pieces.push(icon);
        let key = (id, crate::inline::TRANSLATION_BLOCK);
        let (translated, covered) = self.spoiler_pieces(&spans, key, muted, (size, 400., emoji));
        pieces.extend(translated);
        if translation.note_below {
            pieces.push(self.piece(&plain("\n".to_owned()), muted, size, 400., emoji));
        }
        let gap = if translation.note_below { "" } else { " " };
        if !gap.is_empty() {
            pieces.push(self.piece(&plain(gap.to_owned()), muted, size, 400., emoji));
        }
        let mut dismiss_at = usize::MAX;
        for (text, tag) in dc_intl::format_runs(
            "plugin.translate-plus.translated",
            &[("name", translation.language.into())],
        ) {
            if tag.is_none() {
                pieces.push(self.piece(&plain(text), muted, size, 400., emoji));
                continue;
            }
            dismiss_at = pieces.len();
            // `.eq-trans-dismiss`: the link colour, underlined on hover and focus.
            let mut dismiss = self.piece(
                &plain(text),
                super::super::color("--text-link").into(),
                size,
                400.,
                emoji,
            );
            dismiss.hover_underline = true;
            pieces.push(dismiss);
        }
        let dismiss = translation.dismiss;
        let root = cx.weak_entity();
        // The icon is the first piece.
        let anchors: Vec<Option<(String, String)>> = std::iter::once(None)
            .chain(
                links
                    .iter()
                    .zip(&covered)
                    .map(|(link, spoiler)| link.clone().filter(|_| spoiler.is_none())),
            )
            .collect();
        let marks = anchors.iter().map(Option::is_some).collect();
        let middle = root.clone();
        div()
            .mt(px(size / 2.))
            .child(
                crate::inline::inline(pieces, px(line))
                    .direction(crate::inline::Direction::AutoLeft)
                    .on_link_aux_click(marks, move |piece, _, cx| {
                        if let Some(Some((url, label))) = anchors.get(piece).cloned() {
                            let _ = middle
                                .update(cx, |this, cx| this.middle_follow_link(&url, &label, cx));
                        }
                    })
                    .on_piece_click(
                        move |piece, _, cx| {
                            if piece == dismiss_at {
                                dismiss(id);
                                let _ = root.update(cx, |this, cx| {
                                    this.invalidate_message_row_height(id);
                                    cx.notify();
                                });
                            } else if let Some(spoiler) =
                                piece.checked_sub(1).and_then(|at| covered.get(at)).copied().flatten()
                            {
                                let _ = root.update(cx, |this, cx| this.reveal_spoiler(spoiler, cx));
                            } else if let Some(Some((url, label))) =
                                piece.checked_sub(1).and_then(|at| links.get(at)).cloned()
                            {
                                let _ = root.update(cx, |this, cx| this.follow_link(&url, &label, cx));
                            }
                        },
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_offered_while_off() {
        // Off (the unit tests' state): no menu row, no button, no request.
        assert!(!translate_plus("hola"));
        assert!(!translate_plus(""));
    }
}
