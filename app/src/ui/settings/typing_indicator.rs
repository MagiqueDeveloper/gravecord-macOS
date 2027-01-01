//! Appearance > Typing Indicator: the account's own typing indicator, three emoji, how they move and the text after the
//! name, over a preview of it.
//!
//! Not in the pinned client. Follows modules 841915 (`sg`) and 983391 and the stylesheets `_tDIt7X`, `_0RN3aF` and
//! `_bIPr0b` of build 700817. Without Nitro every control works on the preview and nothing is saved.

#[cfg(feature = "capture")]
use super::model::Choice;
use super::model::Node;
use super::{custom_theme, mask_icon, render};
use crate::net::Request;
use crate::ui::custom_typing::{RowSize, kind_of, text_name};
use crate::ui::tooltip::{Body, Side, Tip};
use crate::ui::{Root, color, picker, reaction_tip};
use dc_state::premium::PremiumType;
use dc_state::typing_style::{EMOJIS, TypingAnimation, TypingEmoji, TypingStyle};
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px};
#[cfg(feature = "capture")]
use gpui::Window;
use serde_json::{Value, json};
use std::cell::Cell;
use std::time::Duration;

const CATEGORY_KEY: &str = "appearance_typing_indicator_category";
const KEY: &str = "appearance_typing_indicator";
const ANIMATION: &str = "typing_indicator_animation";
const ANIMATION_OPEN: &str = "typing_indicator_animation/open";
const TEXT: &str = "typing_indicator_text";
const TEXT_OPEN: &str = "typing_indicator_text/open";
pub(in crate::ui) const SAVE_KEY: &str = "typing-indicator-save";
/// How long after the last change it is saved.
const SAVE_AFTER: Duration = Duration::from_secs(2);

/// The category, between Chat Box and Search.
static CATEGORY: Node = Node::Category {
    key: CATEGORY_KEY,
    title: Some("Typing Indicator"),
    group: None,
    legend: None,
    split: false,
    gap: 8.0,
    description: &[
        (
            "When you're typing, others will see this instead of the default typing indicator. ",
            false,
        ),
        ("Learn More", true),
        (".", false),
    ],
    children: &[Node::Custom {
        key: KEY,
        height: 0.0,
    }],
};

/// The strings the settings search finds the category by, besides its title.
const TERMS: &[&str] = &["Emojis", "Animation", "Typing text"];

/// The nodes of a page: Appearance has the category where the account may set an indicator (`listed`), and Emoji Style.
pub(super) fn nodes(page: super::Page, listed: bool) -> Vec<&'static Node> {
    let mut nodes: Vec<&'static Node> = super::pages::nodes(page).iter().collect();
    if listed
        && page == super::Page::Appearance
        && let Some(search) = nodes
            .iter()
            .position(|node| node.key() == "appearance_search_category")
    {
        nodes.splice(search..search, [&CATEGORY, &Node::Divider]);
    }
    super::emoji_style::insert(&mut nodes, page);
    nodes
}

/// Whether the settings search keeps `page` for the category.
pub(super) fn matches(page: super::Page, query: &str) -> bool {
    page == super::Page::Appearance && super::search::node_matches(&CATEGORY, query)
}

pub(super) fn search_terms(key: &str) -> Option<&'static [&'static str]> {
    (key == KEY).then_some(TERMS)
}

pub(super) fn has_beta_badge(key: &str) -> bool {
    key == CATEGORY_KEY
}

/// The icons an empty slot may show (`se`).
const PLACEHOLDERS: [&str; 22] = [
    "typing_slot_angry_horns",
    "typing_slot_cold",
    "typing_slot_cowboy",
    "typing_slot_crying",
    "typing_slot_disguised",
    "typing_slot_vomiting",
    "typing_slot_monocle",
    "typing_slot_spiral",
    "typing_slot_melting",
    "typing_slot_money",
    "typing_slot_nerd",
    "typing_slot_party",
    "typing_slot_salute",
    "typing_slot_skull",
    "typing_slot_smile_horns",
    "typing_slot_sunglasses",
    "typing_slot_squint_tongue",
    "typing_slot_upside_down",
    "typing_slot_woozy",
    "typing_slot_zany",
    "typing_slot_rofl",
    "typing_slot_hearts",
];

/// What the controls hold.
#[derive(Clone, Debug, Default, PartialEq)]
struct Draft {
    slots: [Option<TypingEmoji>; EMOJIS],
    animation: TypingAnimation,
    text: u8,
}

impl Draft {
    fn of(style: Option<&TypingStyle>) -> Self {
        style.map_or_else(Self::default, |style| Self {
            slots: style
                .glyphs()
                .map(|glyphs| glyphs.clone().map(Some))
                .unwrap_or_default(),
            animation: style.animation,
            text: style.text,
        })
    }

    fn filled(&self) -> bool {
        self.slots.iter().all(Option::is_some)
    }

    /// The emoji count once all three are chosen.
    fn style(&self) -> TypingStyle {
        TypingStyle {
            emojis: if self.filled() {
                self.slots.iter().flatten().cloned().collect()
            } else {
                Vec::new()
            },
            animation: self.animation,
            text: self.text,
        }
    }

    /// `changeEmojiSlot`: the emoji goes into its slot and into every slot that is still empty.
    fn set_slot(&mut self, index: usize, emoji: &TypingEmoji) {
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if at == index || slot.is_none() {
                *slot = Some(emoji.clone());
            }
        }
    }

    fn reset_emojis(&mut self) {
        self.slots = Default::default();
        self.animation = TypingAnimation::None;
    }

    /// `surpriseMe`: three different emoji, one of the texts offered and an animation other than none. `random` gives
    /// a number below its argument.
    fn surprise(
        emojis: &[TypingEmoji],
        texts: std::ops::Range<u8>,
        mut random: impl FnMut(usize) -> usize,
    ) -> Self {
        let mut slots: [Option<TypingEmoji>; EMOJIS] = Default::default();
        for (slot, index) in slots.iter_mut().zip(distinct(emojis.len(), &mut random)) {
            *slot = emojis.get(index).cloned();
        }
        Self {
            slots,
            animation: TypingAnimation::ALL[1 + random(TypingAnimation::ALL.len() - 1)],
            text: texts.start + random(texts.len()) as u8,
        }
    }
}

/// Three different numbers below `count`, or all of them when there are fewer.
fn distinct(count: usize, random: &mut impl FnMut(usize) -> usize) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    while out.len() < count.min(EMOJIS) {
        let next = random(count);
        if !out.contains(&next) {
            out.push(next);
        }
    }
    out
}

fn random(below: usize) -> usize {
    ((custom_theme::random_unit() * below as f32) as usize).min(below.saturating_sub(1))
}

#[derive(Default)]
pub(in crate::ui) struct State {
    /// What was changed and is not the account's yet; without it the controls show the account's own indicator.
    draft: Option<Draft>,
    /// Counts the changes: only the last one's timer saves.
    change: u64,
    /// What the request on its way sets.
    saving: Option<TypingStyle>,
    /// The draft is to be saved once that request is back.
    again: bool,
    /// The icons of the empty slots, drawn once.
    placeholders: Cell<Option<[usize; EMOJIS]>>,
}

/// The request that sets the account's indicator.
fn save_request(style: &TypingStyle) -> Request {
    Request::Rest {
        key: Some(SAVE_KEY.to_owned()),
        method: reqwest::Method::PATCH,
        route: "/users/@me".to_owned(),
        body: Some(json!({ "typing_indicator_style": style.to_value() })),
    }
}

/// An `sm` icon button, 32 square: `icon-only`, or `secondary` in the Nitro box.
fn icon_button(id: &'static str, icon: &'static str, secondary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(32.))
        .rounded(px(crate::ui::theme_radii().sm_or(8.)))
        .when(secondary, |this| {
            this.border_1()
                .border_color(color("--control-secondary-border-default"))
                .bg(color("--control-secondary-background-default"))
        })
        .cursor_pointer()
        .hover(|style| {
            style.bg(color(if secondary {
                "--control-secondary-background-hover"
            } else {
                "--control-icon-only-background-hover"
            }))
        })
        .flex()
        .items_center()
        .justify_center()
        .child(mask_icon(
            icon,
            16.,
            if secondary {
                "--control-secondary-text-default"
            } else {
                "--control-icon-only-icon-default"
            },
        ))
}

impl Root {
    fn typing_draft(&self) -> Draft {
        self.settings_extra
            .typing
            .draft
            .clone()
            .unwrap_or_else(|| Draft::of(self.stores.account.typing_style.as_ref()))
    }

    fn typing_changed(&mut self, change: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        let mut draft = self.typing_draft();
        change(&mut draft);
        let state = &mut self.settings_extra.typing;
        state.draft = Some(draft);
        state.change += 1;
        let this_change = state.change;
        cx.notify();
        if self.account_premium() != PremiumType::Nitro {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, _| {
                if this.settings_extra.typing.change == this_change {
                    this.save_typing_style();
                }
            });
        })
        .detach();
    }

    /// Saves the draft if the account may have it and does not already. One request at a time.
    fn save_typing_style(&mut self) {
        let Some(style) = self.settings_extra.typing.draft.as_ref().map(Draft::style) else {
            return;
        };
        if self.account_premium() != PremiumType::Nitro {
            return;
        }
        let known = self.stores.account.typing_style.clone().unwrap_or_default();
        let state = &mut self.settings_extra.typing;
        if state.saving.is_some() {
            state.again = true;
        } else if style == known {
            state.draft = None;
        } else {
            let _ = self.requests.send(save_request(&style));
            state.saving = Some(style);
        }
    }

    pub(in crate::ui) fn typing_style_saved(&mut self, body: &Value, cx: &mut Context<Self>) {
        let (ok, _) = crate::ui::unwrap_rest_response(body);
        let state = &mut self.settings_extra.typing;
        let Some(sent) = state.saving.take() else {
            return;
        };
        // A change made since stays, and is saved in its turn.
        if state.draft.as_ref().map(Draft::style).as_ref() == Some(&sent) {
            state.draft = None;
        }
        let again = std::mem::take(&mut state.again);
        if ok {
            self.stores.account.typing_style = (sent != TypingStyle::default()).then_some(sent);
        } else {
            self.put_app_toast(dc_intl::t("84MExs").to_owned(), false, cx);
        }
        if again {
            self.save_typing_style();
        }
        cx.notify();
    }

    /// The page is left: what waits for its two seconds is saved now, and a preview that cannot be saved goes.
    pub(in crate::ui) fn typing_settings_left(&mut self) {
        self.settings_extra.typing.change += 1;
        self.save_typing_style();
        let state = &mut self.settings_extra.typing;
        state.placeholders.take();
        if state.saving.is_none() {
            state.draft = None;
        }
    }

    pub(in crate::ui) fn set_typing_emoji(
        &mut self,
        slot: usize,
        emoji: TypingEmoji,
        cx: &mut Context<Self>,
    ) {
        self.typing_changed(|draft| draft.set_slot(slot, &emoji), cx);
    }

    /// The texts the list offers: the one in use too, when it is none of them.
    fn typing_texts_listed(&self, current: u8) -> Vec<u8> {
        let mut texts: Vec<u8> = self.typing_texts().collect();
        if !texts.contains(&current) {
            texts.push(current);
        }
        texts
    }

    /// An option of one of the two selects was picked. False for any other select.
    pub(super) fn typing_select_changed(
        &mut self,
        key: &'static str,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            ANIMATION => {
                let animation = TypingAnimation::ALL[index.min(TypingAnimation::ALL.len() - 1)];
                self.typing_changed(|draft| draft.animation = animation, cx);
            }
            TEXT => {
                let texts = self.typing_texts_listed(self.typing_draft().text);
                let text = texts.get(index).copied().unwrap_or(0);
                self.typing_changed(|draft| draft.text = text, cx);
            }
            _ => return false,
        }
        // The draft holds the choice: the list reads it from there.
        self.setting_choices.remove(key);
        true
    }

    /// Out of every standard emoji, without the skin tones, and the servers' own that can be used.
    fn typing_surprise(&mut self, cx: &mut Context<Self>) {
        let standard = dc_tokens::emoji_data::EMOJIS
            .iter()
            .filter(|emoji| emoji.diversity.is_empty())
            .map(|emoji| TypingEmoji::Unicode(emoji.surrogates.to_owned()));
        let custom = self
            .stores
            .guilds
            .iter()
            .flat_map(|guild| guild.emojis.iter())
            .filter(|emoji| emoji.available)
            .map(|emoji| TypingEmoji::Custom {
                id: emoji.id,
                animated: emoji.animated,
            });
        let emojis: Vec<TypingEmoji> = standard.chain(custom).collect();
        let drawn = Draft::surprise(&emojis, self.typing_texts(), random);
        self.typing_changed(|draft| *draft = drawn, cx);
    }

    pub(super) fn typing_custom(&self, key: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        if key != KEY {
            return None;
        }
        let me = self.stores.current_user.as_ref()?;
        let name = me.display_name().to_owned();
        let draft = self.typing_draft();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(32.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .child(dc_intl::t("SKNnqq")),
                        )
                        .child(self.typing_preview(&draft.style(), &name, cx)),
                )
                .child(self.typing_control(
                    dc_intl::t("l8CZ7+"),
                    dc_intl::t("DZ5my8"),
                    draft.filled(),
                    self.typing_slots(&draft, cx),
                    cx,
                ))
                .child(self.typing_control(
                    dc_intl::t("iVKTbA"),
                    dc_intl::t("SpKoKG"),
                    false,
                    self.typing_animation_select(&draft, cx),
                    cx,
                ))
                .child(self.typing_control(
                    dc_intl::t("yFm1cC"),
                    dc_intl::t("aNEBmV"),
                    false,
                    self.typing_text_select(&draft, cx),
                    cx,
                ))
                .into_any_element(),
        )
    }

    /// `sr`: the indicator over a chat box that takes no input. With the perk the box ends in Reset and Surprise Me,
    /// without it the Nitro box stands under it.
    fn typing_preview(
        &self,
        style: &TypingStyle,
        name: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let perk = self.premium() == PremiumType::Nitro;
        let radius = px(crate::ui::theme_radii().sm_or(8.));
        let to = format!("@{name}");
        let placeholder = dc_intl::format("4c+CAx", &[("channel", to.as_str().into())]);
        let chat_box = div()
            .flex()
            .items_center()
            .gap(px(16.))
            .min_h(px(56.))
            .px(px(12.))
            .rounded(radius)
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(super::client_theme::solid("--background-base-lowest"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(24.))
                    .pl(px(6.))
                    .child(mask_icon("plus_large", 20., "--icon-muted"))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-muted"))
                            .child(placeholder),
                    ),
            )
            .when(perk, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .child(self.typing_reset_button(cx))
                        .child(self.typing_surprise_button(false, cx)),
                )
            });
        let chat = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .min_w(px(0.))
            .child(
                self.typing_style_row(style, name, RowSize::Small)
                    .min_h(px(24.))
                    .px(px(16.)),
            )
            .child(chat_box);
        let nitro = (!perk).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .p(px(12.))
                .rounded(radius)
                .border_1()
                .border_color(color("--border-subtle"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .child(dc_intl::t("2Fj3+5")),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .child(self.typing_surprise_button(true, cx))
                        .child(
                            super::get_nitro_button("typing-indicator-nitro")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_purchase(false, cx)
                                })),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .p(px(24.))
            .rounded(radius)
            .border_1()
            .border_color(color("--border-subtle"))
            .child(chat)
            .children(nitro)
            .into_any_element()
    }

    fn typing_reset_button(&self, cx: &mut Context<Self>) -> AnyElement {
        self.with_tip(
            "typing-indicator-reset",
            Tip::body(Body::Text(dc_intl::t("UnIf+S").into()), Side::Top),
            icon_button("typing-indicator-reset-all", "clips_retry", false)
                .aria_label(dc_intl::t("UnIf+S"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.typing_changed(|draft| *draft = Draft::default(), cx)
                })),
            cx,
        )
        .into_any_element()
    }

    fn typing_surprise_button(&self, secondary: bool, cx: &mut Context<Self>) -> AnyElement {
        self.with_tip(
            "typing-indicator-surprise",
            Tip::body(Body::Text(dc_intl::t("q4045h").into()), Side::Top),
            icon_button(
                "typing-indicator-surprise-me",
                "theme_editor_dice",
                secondary,
            )
            .aria_label(dc_intl::t("q4045h"))
            .on_click(cx.listener(|this, _, _, cx| this.typing_surprise(cx))),
            cx,
        )
        .into_any_element()
    }

    /// `su`: a title with the Nitro wheel over its description, and the control in 240px at the right. `reset` puts
    /// the Reset link of the emoji after the description.
    fn typing_control(
        &self,
        title: &'static str,
        description: &'static str,
        reset: bool,
        control: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let link = reset.then(|| {
            div()
                .id("typing-indicator-reset-emojis")
                .aria_label(dc_intl::t("2TomgB"))
                .cursor_pointer()
                .text_color(color("--text-link"))
                .hover(|style| style.underline())
                .child(dc_intl::t("UnIf+S"))
                .on_click(
                    cx.listener(|this, _, _, cx| this.typing_changed(Draft::reset_emojis, cx)),
                )
        });
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(div().min_w_0().child(title))
                            .child(mask_icon("nitro_wheel", 16., "--icon-strong")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(4.))
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-subtle"))
                            .child(description)
                            .children(link),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(240.))
                    .flex()
                    .justify_end()
                    .child(control),
            )
            .into_any_element()
    }

    /// `sn`: the three slots, each a button that opens the emoji picker.
    fn typing_slots(&self, draft: &Draft, cx: &mut Context<Self>) -> AnyElement {
        let cell = &self.settings_extra.typing.placeholders;
        let placeholders = cell.get().unwrap_or_else(|| {
            let drawn = distinct(PLACEHOLDERS.len(), &mut random);
            let drawn = [drawn[0], drawn[1], drawn[2]];
            cell.set(Some(drawn));
            drawn
        });
        let mut slots = div().flex().gap(px(8.));
        for (index, emoji) in draft.slots.iter().enumerate() {
            slots = slots.child(self.typing_slot(
                index,
                emoji.as_ref(),
                PLACEHOLDERS[placeholders[index]],
                cx,
            ));
        }
        slots.into_any_element()
    }

    fn typing_slot(
        &self,
        index: usize,
        emoji: Option<&TypingEmoji>,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = picker::Target::TypingEmoji(index as u8);
        let active = self
            .picker
            .as_ref()
            .is_some_and(|open| open.target == target);
        let slot = ("slot", dc_intl::Arg::from(index as u64 + 1));
        let total = ("total", dc_intl::Arg::from(EMOJIS as u64));
        let label = match emoji {
            None => dc_intl::format("O0Pe85", &[slot, total]),
            Some(emoji) => {
                let name = self.typing_emoji_name(emoji);
                dc_intl::format("lEsZ+N", &[slot, total, ("emojiName", name.as_str().into())])
            }
        };
        let group = SharedString::from(format!("typing-slot-{index}"));
        let picture = match emoji {
            Some(emoji) => self.emoji_picture_at(
                &kind_of(emoji),
                matches!(emoji, TypingEmoji::Custom { animated: true, .. }),
                24.,
                &group,
            ),
            None => mask_icon(placeholder, 20., "--icon-muted")
                .group_hover(group.clone(), |style| {
                    style.text_color(color("--icon-default"))
                })
                .into_any_element(),
        };
        div()
            .id(group.clone())
            .group(group.clone())
            .aria_label(label)
            .relative()
            .child(self.anchor_probe(group.clone()))
            .size(px(40.))
            .flex_none()
            .rounded(px(crate::ui::theme_radii().sm_or(8.)))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(color("--background-mod-muted"))
            .hover(|style| style.bg(color("--background-mod-subtle")))
            .when(active, |this| {
                this.bg(color("--background-mod-subtle"))
                    .border_color(color("--background-brand"))
            })
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .child(picture)
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    let slot = this.tip_anchors.borrow().get(&group).copied();
                    let at = slot.map_or(event.position(), |slot| slot.bottom_right());
                    this.open_picker(target, at, window, cx);
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    fn typing_emoji_name(&self, emoji: &TypingEmoji) -> String {
        match emoji {
            TypingEmoji::Unicode(glyph) => reaction_tip::emoji_label(glyph, false),
            TypingEmoji::Custom { id, .. } => self
                .stores
                .guilds
                .iter()
                .flat_map(|guild| guild.emojis.iter())
                .find(|known| known.id == *id)
                .map_or_else(
                    || dc_intl::t("sMOuuS").to_owned(),
                    |known| known.name.clone(),
                ),
        }
    }

    /// The Animation select, off until all three emoji are chosen.
    fn typing_animation_select(&self, draft: &Draft, cx: &mut Context<Self>) -> AnyElement {
        let names: Vec<SharedString> = ["PoWNfe", "gyL/ce", "EgekTm", "8t5EiI"]
            .into_iter()
            .map(|key| dc_intl::t(key).into())
            .collect();
        let current = draft.animation as usize;
        if !draft.filled() {
            return render::select_field_open(names[current].clone(), Some(240.), false)
                .opacity(0.5)
                .into_any_element();
        }
        self.select_with_list(
            ANIMATION,
            ANIMATION_OPEN,
            &names,
            current,
            "",
            Some(240.),
            cx,
        )
    }

    fn typing_text_select(&self, draft: &Draft, cx: &mut Context<Self>) -> AnyElement {
        let texts = self.typing_texts_listed(draft.text);
        let names: Vec<SharedString> = texts.iter().map(|text| text_name(*text).into()).collect();
        let current = texts
            .iter()
            .position(|text| *text == draft.text)
            .unwrap_or(0);
        self.select_with_list(TEXT, TEXT_OPEN, &names, current, "", Some(240.), cx)
    }

    /// Capture only: `typing-settings open` goes to the category, `slot <n>` opens a slot's picker,
    /// `list animation|text open|close` a list.
    #[cfg(feature = "capture")]
    pub(crate) fn script_typing_settings(
        &mut self,
        words: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        match words {
            ["open"] => self.open_settings_category("Appearance", "Typing Indicator", cx),
            ["slot", index] => {
                let index = index.parse().unwrap_or(0);
                let slot = self
                    .tip_anchors
                    .borrow()
                    .get(&SharedString::from(format!("typing-slot-{index}")))
                    .copied()
                    .unwrap_or_default();
                let target = picker::Target::TypingEmoji(index);
                self.open_picker(target, slot.bottom_right(), window, cx);
            }
            ["list", list @ ("animation" | "text"), open] => {
                let key = if *list == "text" {
                    TEXT_OPEN
                } else {
                    ANIMATION_OPEN
                };
                self.setting_choices.insert(key, Choice::On(*open == "open"));
            }
            _ => return "usage: typing-settings open|slot <n>|list animation|text open|close".into(),
        }
        cx.notify();
        words.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::super::Page;
    use super::*;

    fn glyph(glyph: &str) -> TypingEmoji {
        TypingEmoji::Unicode(glyph.to_owned())
    }

    #[test]
    fn the_first_emoji_fills_every_slot_and_a_later_one_only_its_own() {
        let mut draft = Draft {
            text: 3,
            ..Draft::default()
        };
        draft.set_slot(1, &glyph("🐱"));
        assert!(draft.filled());
        draft.set_slot(2, &glyph("🐶"));
        assert_eq!(
            draft.style().emojis,
            [glyph("🐱"), glyph("🐱"), glyph("🐶")]
        );
        draft.animation = TypingAnimation::Ring;
        draft.reset_emojis();
        assert_eq!(
            draft.style(),
            TypingStyle {
                text: 3,
                ..TypingStyle::default()
            }
        );
        // Two emoji are none yet.
        draft.slots[0] = Some(glyph("🐱"));
        draft.slots[1] = Some(glyph("🐱"));
        assert!(draft.style().emojis.is_empty());
    }

    #[test]
    fn a_draft_starts_from_the_accounts_indicator() {
        let style = TypingStyle {
            emojis: vec![glyph("🐱"), glyph("🐶"), glyph("🐭")],
            animation: TypingAnimation::Wave,
            text: 7,
        };
        assert_eq!(Draft::of(Some(&style)).style(), style);
        assert_eq!(Draft::of(None).style(), TypingStyle::default());
    }

    #[test]
    fn a_surprise_has_three_different_emoji_a_text_and_an_animation() {
        let emojis: Vec<TypingEmoji> = ["🐱", "🐶", "🐭", "🐹"].map(glyph).into();
        // The second number repeats the first: it is drawn again.
        let mut numbers = [2, 2, 0, 3, 1, 5].into_iter();
        let draft = Draft::surprise(&emojis, 0..8, |below| {
            let next = numbers.next().expect("a number");
            assert!(next < below);
            next
        });
        assert_eq!(
            draft.style(),
            TypingStyle {
                emojis: vec![glyph("🐭"), glyph("🐱"), glyph("🐹")],
                animation: TypingAnimation::Ring,
                text: 5,
            }
        );
        for _ in 0..200 {
            assert_eq!(distinct(EMOJIS, &mut random).len(), EMOJIS);
        }
    }

    #[test]
    fn the_indicator_is_saved_as_the_accounts_field() {
        let sent = |style: &TypingStyle| match save_request(style) {
            Request::Rest {
                method,
                route,
                body,
                ..
            } => (method, route, body),
            _ => panic!("a REST request"),
        };
        let text_only = TypingStyle {
            text: 7,
            ..TypingStyle::default()
        };
        for (style, value) in [
            (
                text_only,
                json!({"emojis": [], "animation": 0, "typing_suggestion": 7}),
            ),
            (TypingStyle::default(), Value::Null),
        ] {
            assert_eq!(
                sent(&style),
                (
                    reqwest::Method::PATCH,
                    "/users/@me".to_owned(),
                    Some(json!({ "typing_indicator_style": value }))
                )
            );
        }
    }

    #[test]
    fn the_settings_search_finds_appearance_by_the_category() {
        for query in ["typing indicator", "typing text", "emojis"] {
            assert!(matches(Page::Appearance, query), "{query}");
            assert!(!matches(Page::Accessibility, query), "{query}");
        }
        assert!(!matches(Page::Appearance, "zzzz"));
    }

    #[test]
    fn the_category_stands_before_search_for_those_who_may_set_an_indicator() {
        let keys = |page: Page, listed: bool| -> Vec<&str> {
            nodes(page, listed).into_iter().map(Node::key).collect()
        };
        let with = keys(Page::Appearance, true);
        let at = with.iter().position(|key| *key == CATEGORY_KEY).unwrap();
        assert_eq!(with[at - 2], "appearance_chat_box_category");
        assert_eq!(with[at + 2], "appearance_search_category");
        let without = keys(Page::Appearance, false);
        assert!(!without.contains(&CATEGORY_KEY));
        assert_eq!(without.len() + 2, with.len());
        assert_eq!(
            keys(Page::Accessibility, true),
            keys(Page::Accessibility, false)
        );
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::request_channel;
    use gpui::{Entity, VisualTestContext};

    /// A signed-in account with `premium` that may set an indicator, and the requests it sends.
    fn signed_in(
        premium: u64,
        test: impl FnOnce(&Entity<Root>, &mut VisualTestContext, &mut dyn FnMut() -> Vec<Value>)
        + Send
        + 'static,
    ) {
        let run = move || {
            let mut app = gpui::TestAppContext::single();
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, _| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "me", "premium_type": premium},
                        "guilds": [],
                    }),
                );
            });
            let mut saved = move || {
                let mut out = Vec::new();
                while let Some(request) = queue.try_recv() {
                    if let Request::Rest {
                        key: Some(key),
                        body: Some(body),
                        ..
                    } = request
                        && key == SAVE_KEY
                    {
                        out.push(body["typing_indicator_style"].clone());
                    }
                }
                out
            };
            test(&root, cx, &mut saved);
        };
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(run)
            .unwrap()
            .join()
            .unwrap();
    }

    fn choose_text(root: &Entity<Root>, cx: &mut VisualTestContext, text: usize) {
        root.update(cx, |root, cx| {
            assert!(root.typing_select_changed(TEXT, text, cx));
        });
    }

    fn wait(cx: &mut VisualTestContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    fn suggestions(styles: Vec<Value>) -> Vec<u64> {
        styles
            .iter()
            .map(|style| style["typing_suggestion"].as_u64().unwrap_or(0))
            .collect()
    }

    #[test]
    fn a_change_is_saved_two_seconds_after_the_last_one() {
        signed_in(2, |root, cx, saved| {
            choose_text(root, cx, 3);
            wait(cx, 1500);
            choose_text(root, cx, 7);
            wait(cx, 1500);
            assert!(saved().is_empty());
            wait(cx, 600);
            assert_eq!(suggestions(saved()), [7]);
            // One at a time: the next one waits for the answer.
            choose_text(root, cx, 5);
            wait(cx, 2100);
            assert!(saved().is_empty());
            let ok = json!({"ok": true, "status": 200, "body": {}});
            root.update(cx, |root, cx| root.typing_style_saved(&ok, cx));
            assert_eq!(suggestions(saved()), [5]);
            root.update(cx, |root, cx| {
                root.typing_style_saved(&ok, cx);
                assert_eq!(
                    root.stores.account.typing_style.as_ref().map(|own| own.text),
                    Some(5)
                );
                assert_eq!(root.settings_extra.typing.draft, None);
            });
            // What the account has already is not sent.
            choose_text(root, cx, 5);
            wait(cx, 2100);
            assert!(saved().is_empty());
        });
    }

    #[test]
    fn leaving_the_page_saves_at_once_and_a_refusal_puts_the_old_indicator_back() {
        signed_in(2, |root, cx, saved| {
            choose_text(root, cx, 3);
            root.update(cx, |root, cx| root.close_settings(cx));
            assert_eq!(suggestions(saved()), [3]);
            root.update(cx, |root, cx| {
                assert_eq!(root.typing_draft().text, 3);
                root.typing_style_saved(&json!({"ok": false, "status": 400}), cx);
                assert_eq!(root.typing_draft().text, 0);
                assert_eq!(root.stores.account.typing_style, None);
            });
            wait(cx, 2100);
            assert!(saved().is_empty());
        });
    }

    #[test]
    fn without_nitro_the_preview_changes_and_nothing_is_saved() {
        for premium in [0, 3] {
            signed_in(premium, |root, cx, saved| {
                choose_text(root, cx, 3);
                root.read_with(cx, |root, _| assert_eq!(root.typing_draft().text, 3));
                wait(cx, 2100);
                root.update(cx, |root, cx| root.close_settings(cx));
                assert!(saved().is_empty());
                root.read_with(cx, |root, _| assert_eq!(root.typing_draft().text, 0));
            });
        }
    }
}
