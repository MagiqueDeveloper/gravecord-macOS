//! Appearance > Emoji Style: which pictures standard emoji have on this computer (`emoji_sets`).
//!
//! Not in the pinned client. The category follows its Appearance page: the rows are its radio options.

use super::model::Node;
use super::render;
use crate::ui::emoji_sets::{self, Style};
use crate::ui::{Root, color};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, Window, div, img, prelude::*, px,
};

const CATEGORY_KEY: &str = "appearance_emoji_style_category";
const KEY: &str = "appearance_emoji_style";
/// Where the rows are, for the pictures to be asked for once they are in view.
const PLACE: &str = "emoji-style-rows";

/// The category, between Messages and Chat Box.
static CATEGORY: Node = Node::Category {
    key: CATEGORY_KEY,
    title: Some("Emoji Style"),
    group: None,
    legend: None,
    split: false,
    gap: 8.0,
    description: &[(
        "Changes how emoji look on this computer only. Your messages still send the plain emoji, so other people see their own style. Every style but the default also changes the emoji in names, such as channel names.",
        false,
    )],
    children: &[Node::Custom {
        key: KEY,
        height: 0.0,
    }],
};

/// The strings the settings search finds the category by, besides its title.
const TERMS: &[&str] = &[
    "Emojis",
    "Apple",
    "Google",
    "Microsoft",
    "Samsung",
    "Facebook",
    "OpenMoji",
];

/// Shown beside each name.
const SAMPLES: [&str; 5] = [
    "\u{1f600}",
    "\u{1f602}",
    "\u{2764}\u{fe0f}",
    "\u{1f44d}",
    "\u{1f389}",
];

/// Puts the category into the nodes of Appearance.
pub(super) fn insert(nodes: &mut Vec<&'static Node>, page: super::Page) {
    if page == super::Page::Appearance
        && let Some(chat_box) = nodes
            .iter()
            .position(|node| node.key() == "appearance_chat_box_category")
    {
        nodes.splice(chat_box..chat_box, [&CATEGORY, &Node::Divider]);
    }
}

/// Whether the settings search keeps `page` for the category.
pub(super) fn matches(page: super::Page, query: &str) -> bool {
    page == super::Page::Appearance && super::search::node_matches(&CATEGORY, query)
}

pub(super) fn search_terms(key: &str) -> Option<&'static [&'static str]> {
    (key == KEY).then_some(TERMS)
}

impl Root {
    pub(super) fn emoji_style_custom(
        &self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if key != KEY {
            return None;
        }
        let in_view = self.tip_anchors.borrow().get(PLACE).is_some_and(|rows| {
            rows.top() < window.viewport_size().height && rows.bottom() > px(0.)
        });
        Some(
            div()
                .relative()
                .child(self.anchor_probe(PLACE))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(Style::all().map(|style| self.emoji_style_row(style, in_view, cx)))
                .when(emoji_sets::theme_has_emoji(), |this| {
                    this.child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .text_color(color("--text-subtle"))
                            .child(dc_intl::tr(
                                "Your theme brings its own emoji. They are shown in place of the style chosen here.",
                            )),
                    )
                })
                .into_any_element(),
        )
    }

    fn emoji_style_row(
        &self,
        style: Style,
        in_view: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("emoji-style-{}", style.id()));
        let selected = emoji_sets::chosen() == style;
        let name = match style {
            Style::Discord => "Discord",
            Style::DiscordInNames => dc_intl::tr("Discord, in names too"),
            Style::Set(set) => set.name,
        };
        let mut samples = Vec::with_capacity(SAMPLES.len());
        for text in SAMPLES {
            let picture = emoji_sets::sample(style.set(), text).and_then(|(key, url)| {
                let picture = self.images.get(&key).cloned();
                if picture.is_none() && in_view {
                    self.want_image(key, url, cx);
                }
                picture
            });
            let sample = div().size(px(22.));
            samples.push(sample.children(picture.map(|picture| img(picture).size(px(22.)))));
        }
        div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .group(id.clone())
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(32.))
            .cursor_pointer()
            .on_click(cx.listener(move |_, _, _, cx| {
                emoji_sets::choose(style);
                cx.notify();
            }))
            .child(render::row_radio_dot(selected, id))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(name)
                    .when(style == Style::Discord, |this| {
                        this.child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(400.))
                                .text_color(color("--text-subtle"))
                                .child(dc_intl::tr("Default")),
                        )
                    }),
            )
            .child(div().flex().flex_none().gap(px(6.)).children(samples))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::settings::Page;

    #[test]
    fn the_category_stands_before_the_chat_box() {
        let keys: Vec<&str> = super::super::typing_indicator::nodes(Page::Appearance, false)
            .iter()
            .map(|node| node.key())
            .collect();
        let at = keys.iter().position(|key| *key == CATEGORY_KEY).unwrap();
        assert_eq!(keys[at + 2], "appearance_chat_box_category");
        assert!(matches(Page::Appearance, "emoji style"));
        assert!(matches(Page::Appearance, "openmoji"));
        assert!(!matches(Page::VoiceVideo, "emoji style"));
    }

    #[test]
    fn every_set_has_its_samples() {
        for style in Style::all() {
            for text in SAMPLES {
                let (key, url) = emoji_sets::sample(style.set(), text).unwrap();
                assert!(
                    key.ends_with(text) && url.starts_with("https://"),
                    "{key} {url}"
                );
            }
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::{Request, request_channel};
    use crate::ui::emoji_sets::tests::{Shown, discord, theme};
    use gpui::Image;
    use std::sync::Arc;

    const FIRE: &str = "\u{1f525}";
    const HEART: &str = "\u{2764}\u{fe0f}";

    /// Another set asks at once for the emoji that are drawn, and for no other: each keeps its picture until then.
    #[test]
    fn a_change_asks_for_the_emoji_that_are_drawn() {
        let run = || {
            let mut app = gpui::TestAppContext::single();
            let (requests, mut queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            let picture = crate::clipboard_image::png(&image::RgbaImage::new(8, 8)).unwrap();
            root.update(cx, |root, _| {
                for text in [FIRE, HEART] {
                    root.request_emoji_image(text);
                    let image = Image::from_bytes(gpui::ImageFormat::Png, picture.clone());
                    root.images.insert(format!("emoji:{text}"), Arc::new(image));
                }
            });
            let mut asked = move || {
                let mut out = Vec::new();
                while let Some(request) = queue.try_recv() {
                    if let Request::Image { key, url } = request
                        && key.starts_with("emoji:")
                    {
                        out.push((key, url));
                    }
                }
                out
            };
            cx.run_until_parked();
            asked();
            let mut draw = |cx: &mut gpui::VisualTestContext| {
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                root.update(cx, |root, cx| {
                    assert!(root.images.get(&format!("emoji:{FIRE}")).is_some());
                    root.flush_image_demands(cx);
                });
                asked()
            };
            assert!(draw(cx).is_empty());
            let fire = [(format!("emoji:{FIRE}"), discord(FIRE))];
            let _shown = Shown::new("apple");
            assert_eq!(draw(cx), fire);
            assert!(draw(cx).is_empty());
            // A theme's emoji come the same way, and its going brings the set's back.
            emoji_sets::set_theme(&theme(FIRE, "https://pictures.test/fire.png"));
            assert_eq!(draw(cx), fire);
            emoji_sets::set_theme(&Arc::default());
            assert_eq!(draw(cx), fire);
        };
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(run)
            .unwrap()
            .join()
            .unwrap();
    }
}
