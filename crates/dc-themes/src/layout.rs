//! Panel geometry a theme gives the official client's layout boxes, reduced to the few numbers gravecord's shell
//! can honour: the spacing between floating panels, their corner radius and their border.
//!
//! Themes such as Midnight restyle the boxes of the main window by their class names: the server list
//! (`guilds_pog62O`), the channel list (`sidebarList_pog62O`), the user panel (`panels_pog62O`), the chat
//! (`chatContent_z_gUBg`), the chat's title bar (`subtitleContainer_z_gUBg`) and the member list
//! (`container_86es0b`), plus the two boxes holding them (`sidebar_pog62O`, `page_pog62O`). Only a rule whose
//! selector ends in exactly one of those classes, with nothing but root scopes in front of it, is read; everything
//! else stays selector territory the engine does not match.

use crate::color::{eval_numeric, parse_color, split_top_level};
use std::collections::HashMap;

/// A layout box of the main window, by its class in the pinned build: stylesheet 795186 for the `_pog62O` sidebar
/// group, 264141 for the chat's `_z_gUBg`, 831130 for the member list's `_86es0b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Panel {
    /// `.sidebar_pog62O`: server list, channel list and user panel together.
    Sidebar,
    /// `.guilds_pog62O`: the server list.
    Guilds,
    /// `.sidebarList_pog62O`: the channel list, or the direct message list.
    SidebarList,
    /// `.panels_pog62O`: the user panel.
    Panels,
    /// `.page_pog62O`: everything right of the sidebar.
    Page,
    /// `.subtitleContainer_z_gUBg`: the chat's title bar.
    ChatHeader,
    /// `.chatContent_z_gUBg`: the messages and the composer.
    ChatContent,
    /// `.messagesWrapper_8AE1Qq`: the message list when the input is a separate panel.
    Messages,
    /// `.container_86es0b`: the member list.
    Members,
    /// The two colored message markers in stylesheet 524434.
    MentionEdge,
    ReplyEdge,
    ChannelHover,
    MemberHover,
    DirectHover,
    SettingsHover,
    UnreadDot,
    UnreadDotHover,
    ThreadDot,
    ThreadDotHover,
    PluginSwitchOff,
    PluginSwitchOn,
    PluginThumbOff,
    PluginThumbOn,
    Embed,
    Menu,
    Tooltip,
    Picker,
    Autocomplete,
    Inbox,
    Toolbar,
    Suggestions,
}

pub(crate) fn panel_of_class(class: &str) -> Option<Panel> {
    Some(match class {
        "sidebar_pog62O" => Panel::Sidebar,
        "container_J1Adu_:hover" => Panel::MemberHover,
        "channel_zln_tS:hover" => Panel::DirectHover,
        "unread_TNyK-N" => Panel::UnreadDot,
        "vc-switch-container" => Panel::PluginSwitchOff,
        "vc-switch-container.vc-switch-checked" => Panel::PluginSwitchOn,
        "embedFull_XyW1ZT" => Panel::Embed,
        "menu_M3qk4j" => Panel::Menu,
        "tooltip_3_v8qp" => Panel::Tooltip,
        "contentWrapper_58b0l2" => Panel::Picker,
        "autocomplete_rg6La1" => Panel::Autocomplete,
        "messagesPopoutWrap_6bgemo" => Panel::Inbox,
        "popover_DpHsW6.popover_DpHsW6" => Panel::Toolbar,
        "container_cbVzxY" => Panel::Suggestions,
        "guilds_pog62O" => Panel::Guilds,
        "sidebarList_pog62O" => Panel::SidebarList,
        "panels_pog62O" => Panel::Panels,
        "page_pog62O" => Panel::Page,
        "subtitleContainer_z_gUBg" => Panel::ChatHeader,
        "chatContent_z_gUBg" => Panel::ChatContent,
        "messagesWrapper_8AE1Qq" => Panel::Messages,
        "container_86es0b" => Panel::Members,
        "mentioned_SY_P2T:before" | "mentioned_SY_P2T::before" => Panel::MentionEdge,
        "replying_SY_P2T:before" | "replying_SY_P2T::before" => Panel::ReplyEdge,
        _ => return None,
    })
}

/// The box properties read from panel rules, shorthands already split into their sides.
pub(crate) const PANEL_PROPS: &[&str] = &[
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "margin-inline-start",
    "margin-inline-end",
    "padding",
    "padding-right",
    "padding-bottom",
    "border",
    "border-width",
    "border-color",
    "border-radius",
    "background-color",
    "fill",
    "background",
];

/// Splits a box shorthand (`margin`, `padding`) into its four longhands; longhands pass through, the logical
/// `-inline-start` / `-inline-end` sides as `-left` / `-right` (gravecord lays out left to right here).
pub(crate) fn expand_box_shorthand(name: &str, value: &str) -> Vec<(String, String)> {
    match name {
        "margin" | "padding" => {
            let parts: Vec<&str> = split_top_level(value.trim(), ' ')
                .into_iter()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            let (t, r, b, l) = match parts.as_slice() {
                [a] => (*a, *a, *a, *a),
                [a, b] => (*a, *b, *a, *b),
                [a, b, c] => (*a, *b, *c, *b),
                [a, b, c, d, ..] => (*a, *b, *c, *d),
                [] => return Vec::new(),
            };
            ["top", "right", "bottom", "left"]
                .into_iter()
                .zip([t, r, b, l])
                .map(|(side, v)| (format!("{name}-{side}"), v.to_owned()))
                .collect()
        }
        "margin-inline-start" => vec![("margin-left".to_owned(), value.to_owned())],
        "margin-inline-end" => vec![("margin-right".to_owned(), value.to_owned())],
        _ => vec![(name.to_owned(), value.to_owned())],
    }
}

/// CSS transitions used by a floating theme. Keep the timing independent
/// of the renderer so theme parsing can also be tested without a window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeTransition {
    pub ms: f32,
    pub curve: [f32; 4],
}

impl ThemeTransition {
    fn parse(input: &str) -> Option<Self> {
        let mut words = input.split_ascii_whitespace();
        let time = words.next()?;
        let ms = if let Some(ms) = time.strip_suffix("ms") {
            ms.parse::<f32>().ok()?
        } else {
            time.strip_suffix('s')?.parse::<f32>().ok()? * 1000.
        };
        if !ms.is_finite() || ms < 0. {
            return None;
        }
        let curve = match words.next().unwrap_or("ease") {
            "ease" => [0.25, 0.1, 0.25, 1.],
            "linear" => [0., 0., 1., 1.],
            "ease-in" => [0.42, 0., 1., 1.],
            "ease-out" => [0., 0., 0.58, 1.],
            "ease-in-out" => [0.42, 0., 0.58, 1.],
            _ => return None,
        };
        words.next().is_none().then_some(Self { ms, curve })
    }
}

/// Margins are the absolute CSS targets. The app subtracts each row's
/// existing margin so the right edge and its buttons stay put.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeHover {
    pub transition: ThemeTransition,
    pub channel: Option<f32>,
    pub member: Option<f32>,
    pub dm: Option<f32>,
    pub setting: Option<f32>,
    pub unread: Option<[f32; 2]>,
    pub thread_unread: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PluginSwitch {
    pub track: [u32; 2],
    pub thumb: [u32; 2],
}

/// Backdrop effects only apply to popovers matched by the enabled rules.
/// An opaque theme color still paints normally, without a blur pass.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PopupSurfaces {
    pub blur_px: f32,
    pub menu: Option<u32>,
    pub tooltip: Option<u32>,
    pub picker: Option<u32>,
    pub autocomplete: Option<u32>,
    pub inbox: Option<u32>,
    pub toolbar: Option<u32>,
    pub suggestions: Option<u32>,
}

/// Overrides for native controls in floating-panel themes. A missing variable
/// leaves the corresponding control in its standard layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeShell {
    /// Move the trailing window buttons into a chat header where it fits.
    pub chat_header_bar: bool,
    pub top_gap: Option<f32>,
    pub title_position: TitlePosition,
    pub subtle_title: bool,
    /// Only floating panels that explicitly specify a width restyle the
    /// unread divider, mention bars and jump highlights.
    pub divider_thickness: Option<f32>,
    pub mention_edge: Option<u32>,
    pub reply_edge: Option<u32>,
    pub control_size: Option<f32>,
    pub control_colors: [Option<u32>; 3],
    pub home_icon: HomeIcon,
    pub home_size: Option<f32>,
    pub home_color: Option<u32>,
    pub home_selected: Option<u32>,
    pub input_height: Option<f32>,
    pub separate_input: bool,
    pub border_hover: Option<u32>,
    pub border_transition: ThemeTransition,
    pub list_hover: Option<ThemeHover>,
    pub plugin_switch: Option<PluginSwitch>,
    pub popups: Option<PopupSurfaces>,
    pub embed_radius: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TitlePosition {
    #[default]
    Center,
    Left,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HomeIcon {
    #[default]
    Standard,
    Hidden,
    /// Keep the standard icon until the theme image can replace it.
    ImageOnly,
    Moon,
}

impl ThemeShell {
    pub(crate) fn from_vars(vars: &HashMap<String, String>) -> Self {
        let get = |key: &str| vars.get(key).map_or("", |s| s.trim());
        let length =
            |key: &str, min: f32, max: f32| eval_length(get(key)).map(|n| n.clamp(min, max));
        let moon = get("--dms-icon-svg-url")
            .strip_prefix("url(")
            .and_then(|url| url.strip_suffix(')'))
            .map(|url| url.trim().trim_matches(['\'', '"']))
            .is_some_and(|url| url.rsplit('/').next() == Some("Font_Awesome_5_solid_moon.svg"));
        // No CSS file can make the rail fetch an arbitrary external SVG. The
        // default crescent has a bundled icon. Unknown masks retain Home.
        let home_icon = match get("--custom-dms-icon") {
            "custom" if moon => HomeIcon::Moon,
            "hide" if get("--custom-dms-background") == "image" => HomeIcon::ImageOnly,
            "hide" => HomeIcon::Hidden,
            _ => HomeIcon::Standard,
        };
        let tint_home = home_icon == HomeIcon::Moon || get("--custom-dms-icon") == "off";
        let home_size = get("--dms-icon-svg-size")
            .strip_suffix('%')
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|size| size.is_finite())
            .map(|size| (26. * size / 100.).clamp(8., 36.))
            .or_else(|| length("--dms-icon-svg-size", 8., 36.));
        let controls = get("--custom-window-controls") == "on";
        Self {
            chat_header_bar: get("--top-bar-button-position") == "titlebar",
            top_gap: length("--top-bar-height", 8., 48.),
            title_position: match get("--top-bar-title-position") {
                "left" => TitlePosition::Left,
                "hide" => TitlePosition::Hidden,
                _ => TitlePosition::Center,
            },
            subtle_title: get("--subtle-top-bar-title") == "on",
            divider_thickness: length("--divider-thickness", 1., 8.),
            mention_edge: None,
            reply_edge: None,
            control_size: controls
                .then(|| length("--window-control-size", 10., 20.).unwrap_or(14.)),
            control_colors: ["--idle", "--online", "--dnd"].map(|key| parse_color(get(key))),
            home_icon,
            home_size,
            home_color: tint_home
                .then(|| parse_color(get("--dms-icon-color-before")))
                .flatten(),
            home_selected: tint_home
                .then(|| parse_color(get("--dms-icon-color-after")))
                .flatten(),
            input_height: length("--chatbar-height", 36., 80.),
            separate_input: get("--custom-chatbar") == "separated",
            border_hover: parse_color(get("--border-hover")),
            border_transition: ThemeTransition::parse(get("--border-hover-transition"))
                .unwrap_or_default(),
            list_hover: (get("--animations") != "off").then_some(ThemeHover {
                transition: ThemeTransition::parse(get("--list-item-transition"))
                    .unwrap_or_default(),
                ..ThemeHover::default()
            }),
            plugin_switch: None,
            popups: (get("--panel-blur") == "on").then(|| PopupSurfaces {
                blur_px: length("--blur-amount", 0., 64.).unwrap_or(0.),
                ..PopupSurfaces::default()
            }),
            embed_radius: None,
        }
    }
}

/// Floating-panel geometry for the main window, present when a theme puts space between the panels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeLayout {
    /// Space between the panels and around them (Midnight's `--gap`), in logical pixels.
    pub gap: f32,
    /// Corner radius of each panel.
    pub radius: f32,
    /// Border width of each panel (Midnight's `--border-thickness`).
    pub border_width: f32,
    /// Border colour (`0xRRGGBBAA`); `None` keeps the default panel border token.
    pub border_color: Option<u32>,
    /// Fill of each panel (`0xRRGGBBAA`); `None` keeps the default panel surface token.
    pub background: Option<u32>,
    /// The server list runs the full height and the user panel sits under the channel list only (Midnight's
    /// `--small-user-panel: on`, which drops the server list's bottom margin to 0).
    pub rail_full_height: bool,
    pub shell: ThemeShell,
}

/// One length (`12px`, `0`, `calc(0 + 12px)`), already free of `var()`. Percentages and unknown units are `None`.
pub(crate) fn eval_length(value: &str) -> Option<f32> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    match eval_numeric(v) {
        Some((n, false)) if n.is_finite() => Some(n),
        _ => None,
    }
}

/// Reads the layout out of each panel's cascaded, `var()`-expanded properties.
pub(crate) fn derive_layout(
    props: &HashMap<(Panel, String), String>,
    shell: ThemeShell,
) -> Option<ThemeLayout> {
    let get = |panel: Panel, prop: &str| props.get(&(panel, prop.to_owned())).map(String::as_str);
    let len = |panel: Panel, prop: &str| get(panel, prop).and_then(eval_length);

    let gap = [
        len(Panel::Guilds, "margin-right"),
        len(Panel::Sidebar, "margin-left"),
        len(Panel::Members, "margin-left"),
        len(Panel::Page, "padding-right"),
    ]
    .into_iter()
    .flatten()
    .find(|g| *g > 0.)?;

    // In separated mode the outer chat box deliberately resets its border
    // and radius to zero. The message list now carries the panel style.
    let bordered = [
        if shell.separate_input {
            Panel::Messages
        } else {
            Panel::ChatContent
        },
        Panel::SidebarList,
        Panel::Guilds,
        Panel::Members,
    ];
    let radius = bordered
        .iter()
        .find_map(|p| {
            get(*p, "border-radius")
                .and_then(|v| split_top_level(v.trim(), ' ').first().copied())
                .and_then(eval_length)
        })
        .unwrap_or(0.)
        .max(0.);

    let mut border_width = None;
    let mut border_color = None;
    for panel in bordered {
        if let Some(border) = get(panel, "border") {
            let (w, c) = parse_border_shorthand(border);
            border_width = border_width.or(w);
            border_color = border_color.or(c);
        }
        border_width = border_width.or_else(|| len(panel, "border-width"));
        border_color = border_color.or_else(|| get(panel, "border-color").and_then(parse_color));
        if border_width.is_some() {
            break;
        }
    }

    let background = bordered
        .iter()
        .find_map(|p| get(*p, "background-color").and_then(parse_color));

    // Use only the matched, active selectors. A custom variable with no
    // corresponding rule must not make a row start moving.
    let margin = |panel| len(panel, "margin-left").map(|n| n.clamp(-24., 32.));
    let list_hover = shell.list_hover.map(|timing| ThemeHover {
        channel: margin(Panel::ChannelHover),
        dm: margin(Panel::DirectHover),
        member: margin(Panel::MemberHover),
        setting: margin(Panel::SettingsHover),
        unread: margin(Panel::UnreadDot)
            .zip(margin(Panel::UnreadDotHover))
            .map(|(a, b)| [a, b]),
        thread_unread: margin(Panel::ThreadDot)
            .zip(margin(Panel::ThreadDotHover))
            .map(|(a, b)| [a, b]),
        ..timing
    });
    let plugin_switch = (|| {
        Some(PluginSwitch {
            track: [
                parse_color(get(Panel::PluginSwitchOff, "background-color")?)?,
                parse_color(get(Panel::PluginSwitchOn, "background-color")?)?,
            ],
            thumb: [
                parse_color(get(Panel::PluginThumbOff, "fill")?)?,
                parse_color(get(Panel::PluginThumbOn, "fill")?)?,
            ],
        })
    })();
    let surface = |panel| get(panel, "background-color").and_then(parse_color);
    let popups = shell.popups.map(|timing| PopupSurfaces {
        menu: surface(Panel::Menu),
        tooltip: surface(Panel::Tooltip),
        picker: surface(Panel::Picker),
        autocomplete: surface(Panel::Autocomplete),
        inbox: surface(Panel::Inbox),
        toolbar: surface(Panel::Toolbar),
        suggestions: surface(Panel::Suggestions),
        ..timing
    });
    Some(ThemeLayout {
        gap,
        radius,
        border_width: border_width.unwrap_or(0.).max(0.),
        border_color,
        background,
        rail_full_height: len(Panel::Guilds, "margin-bottom") == Some(0.),
        shell: ThemeShell {
            list_hover,
            plugin_switch,
            popups,
            embed_radius: len(Panel::Embed, "border-radius").map(|n| n.clamp(0., 32.)),
            mention_edge: get(Panel::MentionEdge, "background-color").and_then(parse_color),
            reply_edge: get(Panel::ReplyEdge, "background-color").and_then(parse_color),
            ..shell
        },
    })
}

/// `border: <width> <style> <color>` in any order: `none` as a style means no border.
fn parse_border_shorthand(value: &str) -> (Option<f32>, Option<u32>) {
    let mut width = None;
    let mut color = None;
    for part in split_top_level(value.trim(), ' ') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.eq_ignore_ascii_case("none") || part.eq_ignore_ascii_case("hidden") {
            return (Some(0.), None);
        }
        if let Some(w) = eval_length(part) {
            width = Some(w);
        } else if let Some(c) = parse_color(part) {
            color = Some(c);
        }
    }
    (width, color)
}

/// The official client's length variables a theme's `calc()` may lean on, at their `:root` values: spacing, sizes and
/// radii from stylesheet 952007 (the default density), the server list's from 419070.
pub(crate) fn discord_length_default(name: &str) -> Option<&'static str> {
    Some(match name {
        "--space-0" | "--size-0" | "--radius-none" => "0px",
        "--space-4" | "--size-4" | "--space-xxs" | "--size-xxs" | "--radius-xs" => "4px",
        "--space-6" => "6px",
        "--space-8" | "--size-8" | "--space-xs" | "--size-xs" | "--radius-sm" => "8px",
        "--space-10" => "10px",
        "--space-12" | "--size-12" | "--space-sm" | "--size-sm" | "--radius-md" => "12px",
        "--space-16"
        | "--size-16"
        | "--space-md"
        | "--size-md"
        | "--radius-lg"
        | "--custom-guild-list-padding" => "16px",
        "--space-20" | "--size-20" | "--space-lg" | "--size-lg" => "20px",
        "--space-24" | "--size-24" | "--space-xl" | "--size-xl" | "--radius-xl" => "24px",
        "--space-26" => "26px",
        "--space-30" => "30px",
        "--space-32" | "--size-32" | "--space-xxl" | "--size-xxl" | "--radius-xxl" => "32px",
        "--space-40" | "--guildbar-avatar-size" => "40px",
        "--space-48" | "--size-48" => "48px",
        "--space-64" | "--size-64" => "64px",
        "--custom-guild-list-width" => "72px",
        "--space-80" | "--size-80" => "80px",
        "--space-96" | "--size-96" => "96px",
        "--space-128" | "--size-128" => "128px",
        "--space-160" | "--size-160" => "160px",
        "--space-192" | "--size-192" => "192px",
        _ => return None,
    })
}

/// HorizontalServerList lays out the same server tiles on a horizontal axis.
/// This is independent of the floating panel styles (e.g. Midnight).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalServerList {
    pub bottom: bool,
    pub reversed: bool,
    pub alignment: RailAlignment,
    pub padding: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailAlignment {
    Start,
    Center,
    End,
}

impl HorizontalServerList {
    /// Only parsed imports and cascaded settings count. The upstream file
    /// ships the bottom add-on as a commented-out example.
    pub fn resolve<'a>(
        vars: &HashMap<String, String>,
        sources: impl IntoIterator<Item = &'a str>,
    ) -> Option<Self> {
        let mut enabled = vars.contains_key("--HSL-server-direction")
            || vars.contains_key("--HSL-server-alignment");
        let mut bottom = false;
        for url in sources {
            let path = url.trim().split(['?', '#']).next().unwrap_or_default();
            match path.strip_prefix("https://discordstyles.github.io/HorizontalServerList/") {
                Some("HorizontalServerList.css" | "HorizontalServerList.theme.css") => {
                    enabled = true
                }
                Some("bottomhsl.css") => bottom = true,
                _ => {}
            }
        }
        if !enabled {
            return None;
        }
        let get = |key: &str| vars.get(key).map_or("", |v| v.trim());
        Some(Self {
            bottom,
            reversed: get("--HSL-server-direction") == "column-reverse",
            alignment: match get("--HSL-server-alignment") {
                "center" => RailAlignment::Center,
                "flex-end" => RailAlignment::End,
                _ => RailAlignment::Start,
            },
            padding: eval_length(get("--HSL-top-padding"))
                .unwrap_or(8.)
                .clamp(0., 64.),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_server_list_uses_imports_and_the_cascade_without_creating_panels() {
        let parse = |css: &[&str]| {
            let resolved = crate::compile_stylesheets(css, dc_tokens::Theme::Darker);
            assert!(resolved.layout.is_none());
            super::HorizontalServerList::resolve(
                &resolved.vars,
                resolved.diagnostics.import_urls.iter().map(String::as_str),
            )
        };
        let normal = r#"@import url('https://discordstyles.github.io/HorizontalServerList/HorizontalServerList.css?v=3');
            /* @import url("https://discordstyles.github.io/HorizontalServerList/bottomhsl.css"); */
            :root { --HSL-server-direction:column; --HSL-server-alignment:flex-start; }"#;
        let default = parse(&[normal]).unwrap();
        assert!(!default.bottom && !default.reversed);
        assert_eq!(default.alignment, super::RailAlignment::Start);
        assert_eq!(default.padding, 8.);
        let overrides = r#"@import url('https://discordstyles.github.io/HorizontalServerList/bottomhsl.css');
            :root { --HSL-server-direction:column-reverse; --HSL-server-alignment:center; --HSL-top-padding:14px; }"#;
        let changed = parse(&[normal, overrides]).unwrap();
        assert!(changed.bottom && changed.reversed);
        assert_eq!(changed.alignment, super::RailAlignment::Center);
        assert_eq!(changed.padding, 14.);
        assert!(parse(&["/* --HSL-server-direction: column; */ :root {--gap:0px;}"]).is_none());
        assert!(
            parse(&[
                "@import url('https://example.org/HorizontalServerList/HorizontalServerList.css');"
            ])
            .is_none()
        );
        assert!(parse(&["@import url('https://discordstyles.github.io/HorizontalServerList/HorizontalServerList.css');"]).is_some());
        let end =
            parse(&[":root { --HSL-server-alignment:flex-end; --HSL-top-padding:-4px; }"]).unwrap();
        assert_eq!(end.alignment, super::RailAlignment::End);
        assert_eq!(end.padding, 0.);
    }

    fn props(entries: &[(Panel, &str, &str)]) -> HashMap<(Panel, String), String> {
        entries
            .iter()
            .map(|(p, k, v)| ((*p, (*k).to_owned()), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn box_shorthand_expands_like_css() {
        let sides = |name: &str, value: &str| -> Vec<String> {
            expand_box_shorthand(name, value)
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect()
        };
        assert_eq!(
            sides("margin", "4px"),
            [
                "margin-top=4px",
                "margin-right=4px",
                "margin-bottom=4px",
                "margin-left=4px"
            ]
        );
        assert_eq!(
            sides("padding", "1px 2px"),
            [
                "padding-top=1px",
                "padding-right=2px",
                "padding-bottom=1px",
                "padding-left=2px"
            ]
        );
        assert_eq!(
            sides("margin", "1px 2px 3px"),
            [
                "margin-top=1px",
                "margin-right=2px",
                "margin-bottom=3px",
                "margin-left=2px"
            ]
        );
        assert_eq!(
            sides("margin", "0 calc(8px + 4px) 3px 4px"),
            [
                "margin-top=0",
                "margin-right=calc(8px + 4px)",
                "margin-bottom=3px",
                "margin-left=4px"
            ]
        );
        assert_eq!(sides("margin-inline-start", "8px"), ["margin-left=8px"]);
        assert_eq!(sides("margin-inline-end", "8px"), ["margin-right=8px"]);
        assert_eq!(sides("border-radius", "10px"), ["border-radius=10px"]);
        assert!(sides("margin", "  ").is_empty());
    }

    #[test]
    fn lengths_reject_percentages() {
        assert_eq!(eval_length("12px"), Some(12.));
        assert_eq!(eval_length("0"), Some(0.));
        assert_eq!(eval_length("calc(4px + 8px)"), Some(12.));
        assert_eq!(eval_length("50%"), None);
        assert_eq!(eval_length("calc(50% - 4px)"), None);
        assert_eq!(eval_length(""), None);
        assert_eq!(eval_length("auto"), None);
    }

    #[test]
    fn border_none_means_no_border() {
        assert_eq!(parse_border_shorthand("none"), (Some(0.), None));
        assert_eq!(parse_border_shorthand("1px hidden #fff"), (Some(0.), None));
        assert_eq!(
            parse_border_shorthand("2px solid #ff0000"),
            (Some(2.), Some(0xff0000ff))
        );
        assert_eq!(
            parse_border_shorthand("#00ff00 solid 1px"),
            (Some(1.), Some(0x00ff00ff))
        );
    }

    #[test]
    fn no_gap_means_no_layout() {
        assert_eq!(derive_layout(&HashMap::new(), ThemeShell::default()), None);
        assert_eq!(
            derive_layout(
                &props(&[
                    (Panel::Guilds, "margin-right", "0"),
                    (Panel::ChatContent, "border-radius", "8px"),
                ]),
                ThemeShell::default()
            ),
            None
        );
        assert_eq!(
            derive_layout(
                &props(&[(Panel::Guilds, "margin-right", "10%")]),
                ThemeShell::default()
            ),
            None
        );
    }

    #[test]
    fn theme_timing_supports_seconds_milliseconds_and_standard_easing() {
        let normal = ThemeTransition::parse("0.2s ease").unwrap();
        assert_eq!(normal.ms, 200.);
        assert_eq!(normal, ThemeTransition::parse("200ms").unwrap());
        assert_eq!(
            ThemeTransition::parse("100ms ease-in-out").unwrap().curve,
            [0.42, 0., 0.58, 1.]
        );
        assert_eq!(ThemeTransition::parse("0s linear").unwrap().ms, 0.);
        for invalid in [
            "",
            "-1s",
            "infs",
            "NaNs",
            "10px",
            "100ms custom",
            "2s ease extra",
        ] {
            assert!(ThemeTransition::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn floating_panels_are_read_from_panel_rules() {
        let layout = derive_layout(
            &props(&[
                (Panel::Guilds, "margin-right", "8px"),
                (Panel::Guilds, "margin-bottom", "0"),
                (Panel::ChatContent, "border-radius", "10px 10px 0 0"),
                (Panel::SidebarList, "border", "1px solid #ffffff"),
                (Panel::Members, "background-color", "#000000"),
            ]),
            ThemeShell::default(),
        )
        .expect("a gap makes a layout");
        assert_eq!(
            layout,
            ThemeLayout {
                gap: 8.,
                radius: 10.,
                border_width: 1.,
                border_color: Some(0xffffffff),
                background: Some(0x000000ff),
                rail_full_height: true,
                shell: ThemeShell::default(),
            }
        );

        let none = derive_layout(
            &props(&[
                (Panel::Page, "padding-right", "6px"),
                (Panel::ChatContent, "border", "none"),
            ]),
            ThemeShell::default(),
        )
        .expect("a gap makes a layout");
        assert_eq!(none.gap, 6.);
        assert_eq!(none.border_width, 0.);
        assert_eq!(none.border_color, None);
        assert!(!none.rail_full_height);
    }
}
