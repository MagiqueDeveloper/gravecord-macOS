//! Custom typing indicators: someone's three emoji in place of the typing dots, how they move and the text after the
//! name, in the chat's typing row, and the popout a click on them opens.
//!
//! Not in the pinned client. Follows build 700817: the row of modules 654006 and 623888, the popout of modules 654006
//! (`ei`) and 151634, the texts and the permission rule of module 983391 and the experiment of module 546942. The
//! settings are in `settings/typing_indicator.rs`, the data in `dc_state::typing_style`.

use super::{Root, color, emoji_popout, icon, motion, slowmode, typing_avatar};
use dc_state::Id;
use dc_state::premium::PremiumType;
use dc_state::typing_style::{TypingAnimation, TypingEmoji, TypingStyle};
use gpui::{
    AnyElement, Bounds, Context, DispatchPhase, FontWeight, IntoElement, Pixels, ScrollEvent,
    SharedString, canvas, deferred, div, point, prelude::*, px,
};
use std::sync::Arc;

/// Variation 1 shows other people's indicators and sets one's own, 2 only shows them, 0 does neither.
const EXPERIMENT: &str = "2026-12-custom-typing-indicator-desktop";
/// Variation 1 offers the last five texts too.
const PRESETS_EXPERIMENT: &str = "2026-11-cti-new-presets";

/// `TypingSuggestion` by number: its name in the settings' list and its sentence, with `{name}`.
const TEXTS: [(&str, &str); 13] = [
    ("6Cdy4a", "kh4K4F"),
    ("E5VRaj", "m9AeqG"),
    ("xmxdPC", "SZ0/Qu"),
    ("qGaH/9", "N8cWE8"),
    ("M282uk", "L5aWEN"),
    ("myNZDT", "AoBaEw"),
    ("F7RLTP", "3hOLod"),
    ("EfxyQI", "0Z9/o9"),
    ("PXYYXj", "oK1MLW"),
    ("mnCAqf", "JPVvqj"),
    ("123+VB", "JfieQ4"),
    ("/wXIQV", "kz3mf0"),
    ("khnYc8", "HyvucT"),
];
/// The texts offered without [`PRESETS_EXPERIMENT`].
const FIRST_TEXTS: usize = 8;

/// The name of a text in the settings' list. A number this client does not know reads as the first one.
pub(super) fn text_name(text: u8) -> &'static str {
    dc_intl::t(TEXTS.get(usize::from(text)).unwrap_or(&TEXTS[0]).0)
}

/// "{name} is meowing...", the name in a bold run.
pub(super) fn sentence(text: u8, name: &str) -> Vec<(String, Option<Box<str>>)> {
    let (_, key) = TEXTS.get(usize::from(text)).unwrap_or(&TEXTS[0]);
    dc_intl::format_runs(key, &[("name", name.into())])
}

/// The emoji's picture, as the emoji popout names it. A custom one comes without its name.
pub(super) fn kind_of(emoji: &TypingEmoji) -> emoji_popout::Kind {
    match emoji {
        TypingEmoji::Custom { id, .. } => emoji_popout::Kind::Custom {
            id: *id,
            name: String::new(),
        },
        TypingEmoji::Unicode(glyph) => emoji_popout::Kind::Standard(glyph.clone()),
    }
}

/// The sizes of the indicator outside the chat row (module 151634).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowSize {
    /// The settings' preview.
    Small,
    /// The popout.
    Medium,
}

/// The popout of someone's indicator. While it is open the row keeps showing them.
pub(super) struct Viewer {
    channel: Id,
    user: Id,
    name: String,
    style: Arc<TypingStyle>,
    anchor: Bounds<Pixels>,
}

impl Root {
    /// Whether other people's indicators are drawn: unless the experiment assigns the account a variation without
    /// them.
    fn typing_styles_shown(&self) -> bool {
        self.stores.experiments.variant(EXPERIMENT) != Some(0)
    }

    /// `GZ`: the settings are there and the row opens the popout.
    pub(super) fn typing_style_settable(&self) -> bool {
        self.stores.experiments.variant(EXPERIMENT) == Some(1)
    }

    /// `Y7`: the texts to choose from.
    pub(super) fn typing_texts(&self) -> std::ops::Range<u8> {
        let all = self.stores.experiments.variant(PRESETS_EXPERIMENT) == Some(1);
        let count = if all { TEXTS.len() } else { FIRST_TEXTS };
        0..count as u8
    }

    /// Who the popout keeps in the row of `channel`, and their indicator.
    pub(super) fn typing_viewed(&self, channel: Id) -> Option<(Id, Arc<TypingStyle>)> {
        self.typing_viewer
            .as_ref()
            .filter(|open| open.channel == channel)
            .map(|open| (open.user, open.style.clone()))
    }

    /// The indicator the row draws for the people in it: only one person's own.
    pub(super) fn typing_row_style(&self, channel: Id, users: &[Id]) -> Option<Arc<TypingStyle>> {
        let [user] = users else {
            return None;
        };
        self.typing_styles_shown()
            .then(|| self.stores.typing_style(channel, *user))
            .flatten()
    }

    /// Module 623888: the three emoji, `size` each and 4px apart. `place` keeps their motion apart from that of other
    /// places; `still` holds them.
    pub(super) fn typing_emojis(
        &self,
        style: &TypingStyle,
        size: f32,
        place: u64,
        still: bool,
    ) -> Option<AnyElement> {
        let emojis = style.glyphs()?;
        let animation = if still {
            TypingAnimation::None
        } else {
            style.animation
        };
        let shown = motion::key(&(emojis, animation));
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .children(emojis.iter().enumerate().map(|(index, emoji)| {
                    let at = motion::typing::emoji_move(place, shown, animation, index);
                    div()
                        .relative()
                        .left(px(at.x * size))
                        .top(px(at.y * size))
                        .size(px(size))
                        .flex_none()
                        .paint_scale(at.scale, point(0.5, 0.5))
                        .child(self.emoji_picture_at(
                            &kind_of(emoji),
                            matches!(emoji, TypingEmoji::Custom { animated: true, .. }),
                            size,
                            &format!("typing-{place}-{index}"),
                        ))
                }))
                .into_any_element(),
        )
    }

    /// The emoji of the chat row, in a box as wide as the avatars above it. A window without focus holds them still.
    pub(super) fn typing_row_emojis(&self, channel: Id, style: &TypingStyle) -> Option<AnyElement> {
        // Not in the pinned client: NoTypingAnimation holds the emoji as it holds the dots.
        let still = !motion::window_active() || crate::plugin_on!("NoTypingAnimation");
        let place = motion::typing::row_place(channel);
        // The row lies in the form, which the main view draws: no region reads this motion.
        let emojis = motion::over_regions(|| self.typing_emojis(style, 12., place, still))?;
        Some(
            div()
                .debug_selector(|| "typing-emojis".into())
                .w(px(40.))
                .flex_none()
                .flex()
                .justify_center()
                .child(emojis)
                .into_any_element(),
        )
    }

    /// Module 151634: the indicator as the settings and the popout show it, with the dots when it has no emoji.
    pub(super) fn typing_style_row(
        &self,
        style: &TypingStyle,
        name: &str,
        size: RowSize,
    ) -> gpui::Div {
        let (emoji, gap, font, line, weight, ink, place) = match size {
            RowSize::Small => (20., 24., 12., 16., 400., "--text-subtle", "settings"),
            RowSize::Medium => (18., 8., 14., 18., 500., "--text-muted", "popout"),
        };
        let place = motion::key(&("typing-emoji", place));
        div()
            .flex()
            .items_center()
            .w_full()
            .min_w(px(0.))
            .gap(px(gap))
            .child(
                self.typing_emojis(style, emoji, place, false)
                    .unwrap_or_else(|| typing_avatar::three_dots(3.5)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(font))
                    .line_height(px(line))
                    .font_weight(FontWeight(weight))
                    .text_color(color(ink))
                    .child(slowmode::typing_text(sentence(style.text, name))),
            )
    }

    /// The part of the chat row that opens the popout, when the account may set an indicator of its own.
    pub(super) fn typing_viewer_opener(
        &self,
        channel: Id,
        users: &[Id],
        name: &str,
        style: &Arc<TypingStyle>,
        part: gpui::Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let [user] = users else {
            return part.into_any_element();
        };
        if !self.typing_style_settable() {
            return part.into_any_element();
        }
        let (user, name, style) = (*user, name.to_owned(), style.clone());
        let label: String = sentence(style.text, &name)
            .into_iter()
            .map(|(run, _)| run)
            .collect();
        part.id("typing-indicator")
            .relative()
            .cursor_pointer()
            .aria_label(label)
            .child(self.anchor_probe("typing-indicator"))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.typing_viewer.take().is_none()
                    && let Some(anchor) = this
                        .tip_anchors
                        .borrow()
                        .get(&SharedString::from("typing-indicator"))
                        .copied()
                {
                    this.typing_viewer = Some(Viewer {
                        channel,
                        user,
                        name: name.clone(),
                        style: style.clone(),
                        anchor,
                    });
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn close_typing_viewer(&mut self, cx: &mut Context<Self>) {
        if self.typing_viewer.take().is_some() {
            cx.notify();
        }
    }

    /// `ei`: the indicator, whose it is, and the button that leads to one's own.
    pub(super) fn typing_viewer_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.typing_viewer.as_ref()?;
        let perk = self.premium() == PremiumType::Nitro;
        let title = dc_intl::format("sGIFh1", &[("username", open.name.as_str().into())]);
        let button = if perk {
            super::sticker_popout::small_button("typing-viewer-own", dc_intl::t("vuKNKu"), false)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_typing_viewer(cx);
                    this.open_settings_category("Appearance", "Typing Indicator", cx);
                }))
        } else {
            super::settings::get_nitro_button("typing-viewer-nitro")
                .w_full()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_typing_viewer(cx);
                    this.open_purchase(false, cx);
                }))
        };
        // Both ends of the first line's 16px, however many lines the title takes.
        let first_line = || div().flex_none().self_start().h(px(16.)).flex().items_center();
        let weak = cx.entity().downgrade();
        let card = div()
            .id("typing-viewer")
            .debug_selector(|| "typing-viewer".into())
            .occlude()
            .relative()
            .w(px(300.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(20.))
            .bg(color("--background-surface-high"))
            .border_1()
            .border_color(color("--border-subtle"))
            .rounded(px(super::theme_radii().sm_or(8.)))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.24),
                offset: point(px(0.), px(12.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            // `scrollBehavior: "close"`: a wheel turn outside closes it.
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, bounds, window, _| {
                        window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture && !bounds.contains(&event.position)
                            {
                                let _ = weak.update(cx, |this, cx| this.close_typing_viewer(cx));
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                self.typing_style_row(&open.style, &open.name, RowSize::Medium)
                    .py(px(8.)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(div().h(px(1.)).bg(color("--border-subtle")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(first_line().child(icon("nitro_wheel", 16., "--icon-default")))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-default"))
                                    .child(title),
                            )
                            .child(first_line().child(super::settings::beta_badge())),
                    )
                    .child(button),
            );
        Some(
            deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::BottomLeft)
                    .position(point(open.anchor.left(), open.anchor.top() - px(8.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(super::keyboard::outside(
                        card,
                        super::keyboard::Layer::TypingViewer,
                        cx,
                    )),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Capture only: `typing-style show <channel> <user> <name> <style JSON>` puts a made-up person into the row,
    /// `variant <n>|off` and `presets <n>|off` set the experiments, `premium <n>`, `name <name>` and `own <JSON>` the
    /// account, `open` and `close` the popout. All of it in memory.
    #[cfg(feature = "capture")]
    pub(crate) fn script_typing_style(
        &mut self,
        words: &[&str],
        cx: &mut Context<Self>,
    ) -> String {
        let style = |words: &[&str]| {
            serde_json::from_str::<serde_json::Value>(&words.join(" ")).unwrap_or_default()
        };
        let line = match words {
            ["show", channel, user, name, rest @ ..] => {
                self.stores.dispatch(
                    "TYPING_START",
                    &serde_json::json!({
                        "channel_id": channel, "user_id": user,
                        "member": {"user": {"id": user, "username": name, "global_name": name}},
                        "typing_indicator_style": style(rest),
                    }),
                );
                "shown".to_owned()
            }
            [kind @ ("variant" | "presets"), number] => {
                let name = if *kind == "variant" {
                    EXPERIMENT
                } else {
                    PRESETS_EXPERIMENT
                };
                self.stores
                    .experiments
                    .set_override(name, number.parse().ok());
                format!("{kind} {number}")
            }
            ["premium", number] => {
                self.stores.account.premium_type = number.parse().ok().filter(|kind| *kind > 0);
                format!("premium {number}")
            }
            ["name", name] => {
                if let Some(me) = self.stores.current_user.as_mut() {
                    me.global_name = Some((*name).into());
                }
                format!("name {name}")
            }
            ["own", rest @ ..] => {
                self.stores.account.typing_style = TypingStyle::from_value(&style(rest));
                format!("own {:?}", self.stores.account.typing_style)
            }
            ["open"] => {
                let channel = self.channel.unwrap_or_default();
                let users = self
                    .stores
                    .typing_users(channel, std::time::Instant::now());
                let anchor = self
                    .tip_anchors
                    .borrow()
                    .get(&SharedString::from("typing-indicator"))
                    .copied();
                match (self.typing_row_style(channel, &users), anchor) {
                    (Some(style), Some(anchor)) => {
                        let user = users[0];
                        let name = self
                            .stores
                            .users
                            .get(&user)
                            .map(|user| user.display_name().to_owned())
                            .unwrap_or_default();
                        self.typing_viewer = Some(Viewer {
                            channel,
                            user,
                            name,
                            style,
                            anchor,
                        });
                        "open".to_owned()
                    }
                    _ => "nothing to open".to_owned(),
                }
            }
            ["close"] => {
                self.typing_viewer = None;
                "close".to_owned()
            }
            _ => "usage: typing-style show|variant|presets|premium|name|own|open|close".to_owned(),
        };
        cx.notify();
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_has_its_sentence_with_the_name_in_bold() {
        let read = |text: u8| -> String {
            sentence(text, "Ann")
                .into_iter()
                .map(|(run, _)| run)
                .collect()
        };
        assert_eq!(read(0), "Ann is typing...");
        assert_eq!(read(7), "Ann is meowing...");
        assert_eq!(read(200), "Ann is typing...");
        for text in 0..TEXTS.len() as u8 {
            let bold: Vec<String> = sentence(text, "Ann")
                .into_iter()
                .filter(|(_, tag)| tag.as_deref() == Some("$b"))
                .map(|(run, _)| run)
                .collect();
            assert_eq!(bold, ["Ann"], "{text}");
            assert!(!text_name(text).is_empty(), "{text}");
        }
        assert_ne!(text_name(8), text_name(0));
    }
}
