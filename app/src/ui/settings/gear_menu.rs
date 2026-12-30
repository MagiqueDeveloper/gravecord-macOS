//! The menu of a right click on the User Settings button (`settings-menu`, module 230016): the settings sidebar's
//! groups and pages with their icons. A click opens the page (Log Out asks first). Appearance, Accessibility and Voice &
//! Video also have a submenu of their quick settings (`useMenu`: module 565133 with 269880, module 471245, module
//! 922795).
//!
//! What differs, and why: the themes stay enabled under forced colours, which this client does not read; the HDR rows
//! of module 471245 (experiment 406360) are not here, as this client has no HDR setting.

use super::super::context_menu::{Act, Entry, Row, label_width};
use super::super::go_live;
use super::super::menu_slider::{MenuSliderConfig, ThemePalette, percent_format};
use super::{Choice, Page, Root, color, sections};
use crate::ui::audio_menu::Side;
use dc_tokens::Theme;
use gpui::{AnyElement, Bounds, Context, IntoElement, Pixels, SharedString, Window, prelude::*};

/// `groupLabel_M3qk4j`.
pub(in crate::ui) const LABEL_HEIGHT: f32 = 36.;

/// The page's icon in the sidebar, which its row in the menu shows too.
pub(in crate::ui) fn page_icon(page: Page) -> Option<SharedString> {
    sections()
        .flat_map(|(_, entries)| entries.iter())
        .find(|entry| entry.page == page)
        .map(super::Entry::icon_path)
}

/// The value a radio of a submenu picks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick {
    /// A default theme (the palettes behind Light, Ash, Dark and Onyx), or the device's.
    Theme(Option<Theme>),
    /// One option of a preference, by its place on the page, and the preference's default.
    Option(&'static str, usize, usize),
    PushToTalk(bool),
}

/// A row of a submenu; the texts are message keys.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Separator,
    Label(&'static str),
    Radio(&'static str, Pick),
    /// A checkbox of a switch of the pages, with the switch's default.
    Check(&'static str, &'static str, bool),
    Saturation,
    RoleColors,
    Volume(&'static str, Side),
}

impl Item {
    fn height(self) -> f32 {
        match self {
            Self::Separator => 17.,
            Self::Saturation | Self::Volume(..) => super::super::menu_slider::ROW_HEIGHT,
            _ => 36.,
        }
    }
}

const STREAMER_MODE: &str = "streaming_enable_streamer_mode";
const ROLE_STYLE: &str = "role_style";
const UI_DENSITY: &str = "appearance_ui_density";
const CHAT_DISPLAY: &str = "appearance_message_display_mode";

/// `useMenu` of the sidebar item; empty for a page without one.
fn submenu(page: Page) -> &'static [Item] {
    match page {
        Page::Appearance => &[
            Item::Radio("K2sFfo", Pick::Theme(Some(Theme::Light))),
            Item::Radio("SMPT1k", Pick::Theme(Some(Theme::Dark))),
            Item::Radio("b8Cei3", Pick::Theme(Some(Theme::Darker))),
            Item::Radio("Do4ZJx", Pick::Theme(Some(Theme::Midnight))),
            Item::Radio("7rOU6j", Pick::Theme(None)),
            Item::Separator,
            Item::Label("Ob7VMB"),
            Item::Check("sHJ9wZ", "chat_text_box_previews", true),
            Item::Separator,
            Item::Check("p9ZAJZ", STREAMER_MODE, false),
        ],
        Page::Accessibility => &[
            Item::Check("b3XBzg", "reduced_motion", false),
            Item::Separator,
            Item::Check("aZlePv", "high_contrast_mode", false),
            Item::Separator,
            Item::Saturation,
            Item::Separator,
            Item::Label("C/5V0A"),
            Item::Radio("7iegX4", Pick::Option(UI_DENSITY, 0, 1)),
            Item::Radio("bBvAEH", Pick::Option(UI_DENSITY, 1, 1)),
            Item::Radio("4cuYHx", Pick::Option(UI_DENSITY, 2, 1)),
            Item::Separator,
            Item::Label("nKRoPv"),
            Item::Radio("Jqj4cZ", Pick::Option(CHAT_DISPLAY, 0, 0)),
            Item::Radio("1JNcPS", Pick::Option(CHAT_DISPLAY, 1, 0)),
            Item::Separator,
            Item::RoleColors,
            Item::Separator,
            Item::Check("2gFUEw", "display_name_styles", true),
            Item::Separator,
            Item::Check("S3z+pV", "enable_switch_icons", false),
        ],
        Page::VoiceVideo => &[
            Item::Radio("cHCEOJ", Pick::PushToTalk(false)),
            Item::Radio("Q8gkVL", Pick::PushToTalk(true)),
            Item::Separator,
            Item::Volume("OX2Bnr", Side::Input),
            Item::Volume("eATD2B", Side::Output),
        ],
        _ => &[],
    }
}

/// The nested Role Colors menu of module 471245 (`R`), in the order of the page's select.
const ROLE_COLORS: [&str; 3] = ["YEOEi6", "mQaro3", "Ji2EVJ"];

impl Root {
    /// The sidebar's groups: a label where the group has one, and a separator between two.
    pub(in crate::ui) fn settings_gear_items(&self) -> Vec<Entry> {
        let mut items = Vec::new();
        for (title, entries) in sections() {
            if !items.is_empty() {
                items.push(Entry::Separator);
            }
            items.extend(title.map(|title| Entry::Heading(dc_intl::tr(title))));
            items.extend(
                entries
                    .iter()
                    .filter(|entry| entry.page != Page::Clips || self.clips_listed())
                    .map(|entry| {
                        let row = Row::new(Act::SettingsPage(entry.page), dc_intl::tr(entry.label))
                            .icon(entry.icon);
                        Entry::Row(match entry.page {
                            Page::LogOut => row.danger(),
                            page if submenu(page).is_empty() => row,
                            _ => row.caret(),
                        })
                    }),
            );
        }
        items
    }

    /// A page's row was clicked: `onClick`, or `openUserSettings`.
    pub(in crate::ui) fn settings_gear_picked(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::LogOut {
            self.logout_confirm = true;
            cx.notify();
            return;
        }
        self.open_page_from_menu(page, cx);
    }

    /// A setting changed from the menu takes the way its row on the page takes.
    fn settings_gear_set(&mut self, key: &'static str, choice: Choice, cx: &mut Context<Self>) {
        self.setting_choices.insert(key, choice);
        self.voice_setting_changed(key);
        cx.refresh_windows();
        cx.notify();
    }

    fn settings_gear_on(&self, key: &'static str, default: bool) -> bool {
        if key == STREAMER_MODE {
            return self.streamer_mode_enabled();
        }
        self.pref_on(key, default)
    }

    fn settings_gear_chosen(&self, pick: Pick) -> bool {
        match pick {
            Pick::Theme(theme) => {
                self.theme_menu_chosen(theme.map(super::theme_state::proto_of))
            }
            Pick::Option(key, index, default) => self.pref_index(key, default) == index,
            Pick::PushToTalk(on) => self.voice_activity_mode() != on,
        }
    }

    fn settings_gear_choose(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::Theme(Some(theme)) => self.choose_theme(theme),
            Pick::Theme(None) => self.theme_choose_system(),
            Pick::Option(key, index, _) => {
                self.settings_gear_set(key, Choice::Index(index), cx);
            }
            Pick::PushToTalk(on) => self.set_push_to_talk(on),
        }
        cx.refresh_windows();
        cx.notify();
    }

    /// The pointer on a row of the submenu: the nested menu is open on Role Colors only.
    fn settings_gear_nested(&mut self, row: Option<Bounds<Pixels>>, cx: &mut Context<Self>) {
        if let Some(open) = self.context.open.as_mut() {
            open.nested = row.map(|row| (0, row));
        }
        cx.notify();
    }

    pub(in crate::ui) fn settings_gear_submenu(
        &self,
        page: Page,
        row: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut widest: f32 = 0.;
        let mut rows = Vec::new();
        for (index, item) in submenu(page).iter().copied().enumerate() {
            let id = SharedString::from(format!("settings-gear-{index}"));
            let mut text = |key: &str, beside: f32| {
                let label = dc_intl::t(key);
                widest = widest.max(label_width(window, label) + beside);
                label
            };
            let leave = cx.listener(|this: &mut Self, inside: &bool, _, cx| {
                if *inside {
                    this.settings_gear_nested(None, cx);
                }
            });
            // The 20px radio, box or arrow, 8px after the label.
            let element = match item {
                Item::Separator => go_live::separator(color),
                Item::Label(key) => go_live::group_label(text(key, 0.), color),
                Item::Radio(key, pick) => go_live::radio_row(
                    id.clone(),
                    text(key, 28.).into_any_element(),
                    None,
                    self.settings_gear_chosen(pick),
                    color,
                    cx,
                    move |this, cx| this.settings_gear_choose(pick, cx),
                )
                .child(self.anchor_probe(id))
                .on_hover(leave)
                .into_any_element(),
                Item::Check(key, setting, default) => {
                    let on = self.settings_gear_on(setting, default);
                    go_live::check_row(
                        id.clone(),
                        text(key, 28.),
                        on,
                        color,
                        cx,
                        move |this, cx| {
                            this.settings_gear_set(setting, Choice::On(!on), cx);
                        },
                    )
                    .child(self.anchor_probe(id))
                    .on_hover(leave)
                    .into_any_element()
                }
                Item::RoleColors => {
                    let anchor = id.clone();
                    let open = self.context.open.as_ref();
                    go_live::caret_row(
                        id.clone(),
                        text("uSOPWm", 28.),
                        open.is_some_and(|open| open.nested.is_some()),
                        color,
                        cx,
                        move |this, open, cx| {
                            let row = this.tip_anchors.borrow().get(&anchor).copied();
                            this.settings_gear_nested(row.filter(|_| open), cx);
                        },
                    )
                    .child(self.anchor_probe(id))
                    .into_any_element()
                }
                Item::Saturation => self.menu_slider_row(
                    MenuSliderConfig {
                        id: "settings-gear-saturation".into(),
                        label: text("5PWWCY", 0.).to_owned(),
                        min: 0,
                        max: 100,
                        value: (self.saturation_factor() * 100.).round() as u32,
                        palette: ThemePalette::Default,
                        format: percent_format(),
                        on_change: std::rc::Rc::new(|this, percent, cx| {
                            this.slider_committed(
                                super::controls::SATURATION,
                                percent as f32 / 100.,
                            );
                            cx.refresh_windows();
                            cx.notify();
                        }),
                    },
                    cx,
                ),
                Item::Volume(key, side) => {
                    let act = match side {
                        Side::Input => Act::InputVolume,
                        Side::Output => Act::OutputVolume,
                    };
                    self.rtc_volume_row(&Row::new(act, text(key, 0.)), side, cx)
                }
            };
            rows.push((element, item.height()));
        }
        // 8px of padding and the border around the menu, 8px in the row.
        let width = (widest + 34.).ceil().clamp(188., 320.);
        self.submenu_frame_wide(rows, row, window, width)
    }

    pub(in crate::ui) fn settings_gear_role_colors(
        &self,
        row: Bounds<Pixels>,
        priority: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut widest: f32 = 0.;
        let rows: Vec<AnyElement> = ROLE_COLORS
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let label = dc_intl::t(key);
                widest = widest.max(label_width(window, label));
                let pick = Pick::Option(ROLE_STYLE, index, 0);
                go_live::radio_row(
                    SharedString::from(format!("settings-gear-role-{index}")),
                    label.into_any_element(),
                    None,
                    self.settings_gear_chosen(pick),
                    color,
                    cx,
                    move |this, cx| this.settings_gear_choose(pick, cx),
                )
                .into_any_element()
            })
            .collect();
        let width = (widest + 28. + 34.).ceil().clamp(188., 320.);
        let height = 18. + 36. * rows.len() as f32;
        self.nested_menu_frame(rows, row, (width, height), priority, window)
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use crate::ui::activity_host::call_tests::{root, with_stack};
    use crate::ui::context_menu::Target;
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};

    fn settle(root: &Entity<Root>, cx: &mut VisualTestContext) {
        for _ in 0..2 {
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }

    fn bounds(root: &Entity<Root>, cx: &VisualTestContext, key: &str) -> Bounds<Pixels> {
        root.read_with(cx, |root, _| root.tip_anchors.borrow().get(key).copied())
            .unwrap_or_else(|| panic!("{key} is not drawn"))
    }

    fn open_menu(root: &Entity<Root>, cx: &mut VisualTestContext) {
        let gear = bounds(root, cx, "user-settings").center();
        cx.simulate_mouse_move(gear, None, Modifiers::none());
        cx.simulate_mouse_down(gear, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(gear, MouseButton::Right, Modifiers::none());
        settle(root, cx);
    }

    /// Opens the submenu of `page` and gives the middle of its row `index`.
    fn gear_submenu_row(
        root: &Entity<Root>,
        cx: &mut VisualTestContext,
        page: Page,
        index: usize,
    ) -> gpui::Point<Pixels> {
        root.update(cx, |root, cx| {
            let row = Bounds::new(point(px(20.), px(40.)), gpui::size(px(200.), px(36.)));
            let open = root.context.open.as_mut().expect("the menu is open");
            open.sub = Some((Act::SettingsPage(page), row));
            cx.notify();
        });
        settle(root, cx);
        bounds(root, cx, &format!("settings-gear-{index}")).center()
    }

    #[test]
    fn the_settings_button_opens_the_sidebar_as_a_menu() {
        with_stack(|| {
            crate::ui::motion::force_reduced(Some(true));
            let mut app = TestAppContext::single();
            let (root, cx) = root(&mut app);
            cx.simulate_resize(gpui::size(px(1280.), px(900.)));
            settle(&root, cx);
            open_menu(&root, cx);
            root.read_with(cx, |root, _| {
                let open = root.context.open.as_ref().expect("the menu is open");
                assert_eq!(open.target, Target::SettingsGear);
                let texts: Vec<String> = open
                    .items
                    .iter()
                    .map(|item| match item {
                        Entry::Separator => "-".to_owned(),
                        Entry::Heading(text) => format!("# {text}"),
                        Entry::Row(row) if row.caret => format!("{} >", row.label),
                        Entry::Row(row) => row.label.clone(),
                    })
                    .collect();
                assert_eq!(
                    texts[..8],
                    [
                        "Account",
                        "Data & Privacy",
                        "Messaging Permissions",
                        "Notifications",
                        "-",
                        "# Billing",
                        "Nitro",
                        "Server Boost"
                    ]
                );
                for submenu in ["Voice & Video >", "Appearance >", "Accessibility >"] {
                    assert!(texts.iter().any(|text| text == submenu), "{texts:?}");
                }
                assert_eq!(texts.iter().filter(|text| text.ends_with('>')).count(), 3);
                let Some(Entry::Row(last)) = open.items.last() else {
                    panic!("no last row");
                };
                assert_eq!(last.act, Act::SettingsPage(Page::LogOut));
                assert!(last.danger);
            });

            // Log Out asks first; a page opens in Settings.
            root.update(cx, |root, cx| {
                root.settings_gear_picked(Page::LogOut, cx);
                assert!(root.logout_confirm && root.settings.is_none());
                root.logout_confirm = false;
                root.close_context_menu(cx);
                root.settings_gear_picked(Page::Notifications, cx);
                let page = root.settings.as_ref().map(|open| open.page);
                assert_eq!(page, Some(Page::Notifications));
            });
        });
    }

    #[test]
    fn the_submenus_change_their_settings_and_stay_open() {
        with_stack(|| {
            crate::ui::motion::force_reduced(Some(true));
            let mut app = TestAppContext::single();
            let (root, cx) = root(&mut app);
            // The account's settings change only once they are here.
            root.update(cx, |root, _| {
                root.stores.dispatch(
                    "READY",
                    &serde_json::json!({
                        "session_id": "s1",
                        "user": {"id": "1", "username": "me"},
                        "users": [],
                        "private_channels": [],
                        "guilds": [],
                        "user_settings_proto": "",
                    }),
                );
            });
            cx.simulate_resize(gpui::size(px(1280.), px(900.)));
            settle(&root, cx);
            open_menu(&root, cx);

            // Compact, the second radio of Chat Message Display.
            let compact = gear_submenu_row(&root, cx, Page::Accessibility, 13);
            cx.simulate_click(compact, Modifiers::none());
            settle(&root, cx);
            root.read_with(cx, |root, _| {
                assert_eq!(root.pref_index(CHAT_DISPLAY, 0), 1);
                assert!(root.context.open.is_some(), "a radio leaves the menu open");
            });

            // Role Colors opens its nested menu, another row closes it.
            let colors = gear_submenu_row(&root, cx, Page::Accessibility, 15);
            cx.simulate_mouse_move(colors, None, Modifiers::none());
            settle(&root, cx);
            bounds(&root, cx, "submenu2");
            let styles = bounds(&root, cx, "settings-gear-17").center();
            cx.simulate_mouse_move(styles, None, Modifiers::none());
            settle(&root, cx);
            root.read_with(cx, |root, _| {
                let open = root.context.open.as_ref().expect("the menu is open");
                assert!(open.nested.is_none() && open.sub.is_some());
            });

            // Preview Markdown, on until it is clicked.
            let preview = gear_submenu_row(&root, cx, Page::Appearance, 7);
            cx.simulate_click(preview, Modifiers::none());
            settle(&root, cx);
            root.read_with(cx, |root, _| {
                assert!(!root.settings_gear_on("chat_text_box_previews", true));
                assert!(root.context.open.is_some());
            });
        });
    }

    #[test]
    fn every_submenu_row_has_its_text() {
        for page in [Page::Appearance, Page::Accessibility, Page::VoiceVideo] {
            for item in submenu(page) {
                let (Item::Label(key)
                | Item::Radio(key, _)
                | Item::Check(key, ..)
                | Item::Volume(key, _)) = item
                else {
                    continue;
                };
                assert!(!dc_intl::t(key).is_empty() && dc_intl::t(key) != *key, "{key}");
            }
        }
        for key in ROLE_COLORS {
            assert_ne!(dc_intl::t(key), key);
        }
    }
}
