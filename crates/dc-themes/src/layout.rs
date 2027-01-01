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
    /// `.chat_z_gUBg`: the chat column and member list together (module 264141).
    Chat,
    /// `.subtitleContainer_z_gUBg`: the chat's title bar.
    ChatHeader,
    /// `.container_ybUK7Z.themed_ybUK7Z`: a header bar, the chat's or a page's such as Friends (436803).
    HeaderBar,
    /// `.themed_ybUK7Z` or `.container_ybUK7Z` with nothing but `html` or `body` in front: weaker than official's
    /// `.theme-dark .themed_ybUK7Z` fill (436803), so it reaches the header bar only with `!important`.
    HeaderBarWeak,
    /// `.chatContent_z_gUBg`: the messages and the composer.
    ChatContent,
    /// `.chatContent_z_gUBg::before`: an inset rounded chat card painted behind messages (264141).
    ChatCard,
    /// `.name_TNyK-N`: a channel's name in the channel list, as strong as official's `--channels-default` rule
    /// (f4b2f93f).
    ChannelName,
    /// `.modeSelected_TNyK-N .name_TNyK-N`: the selected channel's name.
    ChannelNameSelected,
    /// `.wrapper_TNyK-N:hover .name_TNyK-N`: a hovered channel's name, selected or not.
    ChannelNameHover,
    /// `.cozy_2i8Bfm .timestamp_2i8Bfm`: a message's header timestamp, from a rule at least as specific as official's
    /// two-class `--chat-text-muted` one (738015).
    Timestamp,
    /// A timestamp rule less specific than official's: it reaches the header timestamp only with `!important`.
    TimestampWeak,
    /// `.cozy_2i8Bfm .timestamp_2i8Bfm.alt_2i8Bfm`: the time a grouped message shows on hover, from a rule at least
    /// as specific as official's three-class `--text-muted` one (738015).
    TimestampAlt,
    /// A timestamp rule less specific than official's hover one: it reaches the hover time only with `!important`.
    TimestampAltWeak,
    /// `.compact_2i8Bfm .timestamp_2i8Bfm`: the time of a compact message.
    TimestampCompact,
    /// A timestamp rule less specific than official's compact one: it reaches the time only with `!important`.
    TimestampCompactWeak,
    /// A timestamp of the message under the pointer (`li[id^="chat-messages-"]:hover .timestamp_2i8Bfm`).
    TimestampHovered,
    /// `.mention.interactive` in a message: the chip of a user, role or channel.
    MentionChip,
    /// `.messagesWrapper_8AE1Qq`: the message list when the input is a separate panel.
    Messages,
    /// `.container_86es0b`: the member list.
    Members,
    /// `.channelTextArea_z_gUBg` / `.channelTextArea_2x8-Qn`, both on one element (264141, 962953): the message
    /// composer's box.
    Composer,
    /// `.channelTextArea_z_gUBg::before` / `.channelTextArea_2x8-Qn::before`: glass/pill backdrop behind the composer.
    ComposerBackdrop,
    /// `.scrollableContainer_2x8-Qn` (962953): the text area box inside the composer.
    ComposerInner,
    /// `.searchBar_i16Ad0` (599618): the chat header's search bar.
    SearchBar,
    /// `.guildSeparator_3WHVfy` (504129) or a custom Home-tile divider `::after` in `guildsnav`.
    RailDivider,
    /// `.panels_pog62O .buttons_g6VwXp` (993382): the mic/deafen/settings controls group in the user panel.
    UserButtons,
    /// `.accountPopoutButtonWrapper_g6VwXp` (993382): the avatar/username button in the user panel.
    AccountButton,
    /// `.accountPopoutButtonWrapper_g6VwXp .panelSubtextContainer_*` (993382): the status subtext under the username.
    AccountSubtext,
    /// `.messageContent_2i8Bfm` (738015): a message's text.
    MessageContent,
    /// `.container_zrUwGA > .container_ybUK7Z`: the Friends page header (module 415017).
    FriendsHeader,
    /// `.peopleColumn_zrUwGA`: the Friends page list column (module 415017).
    FriendsList,
    /// `.nowPlayingColumn_zrUwGA`: the Friends page Active Now column (module 415017).
    FriendsActivity,
    /// `.sidebar_cR4ic2`: the User Settings sidebar (module 639876).
    SettingsSidebar,
    /// `.fixedContent_cR4ic2 .wrapper_UcGqzv`: the User Settings search input (module 639876).
    SettingsSearch,
    /// `.item_xyJHva`: User Settings sidebar navigation item (module 686380).
    SettingsItem,
    /// `.item_xyJHva.active_xyJHva`: selected User Settings sidebar navigation item (module 686380).
    SettingsItemActive,
    /// `.interactive_zln_tS`: DM / Home sidebar list item (module 763097).
    DmItem,
    /// `.interactive_zln_tS.interactiveSelected_zln_tS`: selected DM / Home sidebar list item (module 763097). Its
    /// single classes `.interactiveSelected_zln_tS` (834050) and `.selected_nl_k3a` (884848) are as strong as
    /// official's own rules for it.
    DmItemSelected,
    /// The selected DM / Home item's `::before`, which some themes paint the selection on instead (ClearVision).
    DmItemSelectedBefore,
    /// `.scroller_5dqHTG`: the server list inner scroller.
    GuildScroller,
    /// The unread and selection mark beside a server's icon.
    RailPill,
    /// `.svg_hqZPsU > mask`: the server icon rounded mask.
    GuildIconMask,
    /// `.wrapper_XpIUHy` / `.avatar_2i8Bfm` / `.replyAvatar_2i8Bfm`: user avatar boxes.
    Avatar,
    /// `.svg_XpIUHy > rect` / `circle` / `g`: Discord's native round status indicator inside the avatar SVG.
    AvatarStatusHide,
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
    /// `.bar_*`, the row at the top of the window.
    TitleBar,
    /// `.channelTextArea_2x8-Qn::after` of a composer without a reply bar or attachments: the backdrop some themes
    /// draw behind the buttons alone, next to one behind the text.
    ComposerButtonsPill,
    /// `.container_ejC3ZL`: the composer's gift button.
    ComposerGift,
    /// `.app-launcher-entrypoint`: the composer's apps button.
    ComposerApps,
    /// `.avatarDecoration_XpIUHy`: the decoration round an avatar (479464).
    AvatarDecorationHide,
    /// `.avatarDecoration_2i8Bfm`: the decoration round a message's avatar.
    MessageDecorationHide,
    /// `.name_yOdhm_`: a category's name in the channel list.
    CategoryLabel,
    /// `.membersGroup_86es0b`: a group's heading in the member list.
    MemberGroupLabel,
    /// `.members_86es0b`: the rows of the member list, in `.container_86es0b`.
    MembersInner,
    /// `.containerDefault_yOdhm_`: a category's row in the channel list.
    CategoryRow,
    /// `.content_4TfzT5`: the date on the line between two days (560338).
    DateLabel,
    /// `.isUnread_4TfzT5 .content_4TfzT5`: the date the unread messages start under.
    DateLabelUnread,
    /// `.wrapper_TNyK-N`: a channel's row in the channel list (f4b2f93f).
    ChannelRow(RowState),
    /// `.link_TNyK-N`: the box in that row official fills when it is hovered or selected.
    ChannelLink(RowState),
    /// The selected channel's `.link_TNyK-N::before`, which some themes paint the selection on.
    ChannelLinkMark,
    /// The `::after` of the chat header while the member list is open: a title over the list's column.
    MembersTitle,
    /// `.mentioned_SY_P2T::before` and `::after`, where a theme fills the row with one and marks its edge with the
    /// other.
    MentionFill,
    MentionFillHover,
    MentionMark,
    /// `.svg_SZ8p4i > foreignObject` (867873): the box module 573435 cuts a mask into: a party's overlapping avatars.
    MaskedArt,
    /// `.callContainer_hbKzX7`: a voice channel's call (880162).
    CallContainer,
    /// `.container_FrbQJp > .container_ybUK7Z`: the header of the chat beside a page: a thread, a call's chat.
    SideChatHeader,
    /// `.content_oDjP9R`: the loading screen's content (module 805955).
    LoaderContent,
    /// `.content_oDjP9R::before`.
    LoaderArt,
    /// `.spinner_oDjP9R`: the loading screen's clip.
    LoaderSpinner,
    /// `.text_oDjP9R`: the tip under the clip.
    LoaderText,
    /// The `svg` or the `path` of an icon inside one of the boxes of [`IconBox`].
    Icon(IconBox, IconPart),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RowState {
    Rest,
    Hover,
    Selected,
}

impl Panel {
    pub(crate) fn is_loader(self) -> bool {
        matches!(self, Self::LoaderContent | Self::LoaderArt | Self::LoaderSpinner | Self::LoaderText)
    }
}

/// A box whose icons a theme colours with `<box> svg { color }` or `<box> path { color | fill }`. Official icons draw
/// their paths with `fill="currentColor"`, so `color` on the `svg` or the `path`, or `fill` on the `path`, reaches
/// them; `fill` on the `svg` loses to the path's own attribute. Some boxes also pass down a `color` a theme gives the
/// box itself (`IconTints::box_color`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconBox {
    /// `.iconWrapper_ybUK7Z`: a header bar icon, the channel's or the page's own and each toolbar button's (436803).
    HeaderBar,
    /// `.clickable_fErCLM`: a title bar button (inbox, help) (687828).
    TitleBarButton,
    /// `.linkButtonIcon_zln_tS`: the icon of a Home link (Friends, Nitro, Shop) (834050).
    HomeLink,
    /// `.actionButton_5GqXgh`: a Friends row action (message, more).
    FriendsAction,
    /// `.buttonWrapper_hfM7yP`: a composer button (attach, gift, GIF, sticker, emoji). Official fills the attach "+"
    /// with `currentColor !important` (446860), so a theme's `fill` on `.attachButtonPlus_7TM4SO` does not reach it.
    ComposerButton,
    /// `button.button_Y-8oZW .lottieIcon_69Onuk`: an account panel button (mute, deafen, settings) (484555).
    AccountButton,
    /// `.button_Z0MHyc`: a message hover toolbar button.
    MessageToolbar,
    /// `.actionIcon_Wx6SnQ`: a channel row action (invite, settings) (338965).
    ChannelAction,
}

/// Which element of an icon a rule styles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconPart {
    Svg,
    Path,
    /// The box itself.
    Box,
}

pub(crate) fn icon_box_of_class(class: &str) -> Option<IconBox> {
    Some(match class {
        "iconWrapper_ybUK7Z" => IconBox::HeaderBar,
        "clickable_fErCLM" => IconBox::TitleBarButton,
        "linkButtonIcon_zln_tS" => IconBox::HomeLink,
        "actionButton_5GqXgh" => IconBox::FriendsAction,
        "buttonWrapper_hfM7yP" => IconBox::ComposerButton,
        "button_Z0MHyc" => IconBox::MessageToolbar,
        "actionIcon_Wx6SnQ" => IconBox::ChannelAction,
        _ => return None,
    })
}

/// The colour a theme gives the icons of each [`IconBox`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IconTints {
    pub header_bar: Option<u32>,
    pub title_bar_button: Option<u32>,
    pub home_link: Option<u32>,
    pub friends_action: Option<u32>,
    pub composer_button: Option<u32>,
    pub account_button: Option<u32>,
    pub message_toolbar: Option<u32>,
    pub channel_action: Option<u32>,
    /// `.iconWrapper_ybUK7Z { color }` at rest (436803).
    pub header_bar_box: Option<u32>,
    /// `.clickable_fErCLM { color }`, which official's own rule for the box (687828) lets through.
    pub title_bar_button_box: Option<u32>,
    /// `.button_hfM7yP { color }` (799357).
    pub composer_button_box: Option<u32>,
    /// `button.button_Y-8oZW { color }`, as strong as official's `button.button_Y-8oZW, span.button_Y-8oZW` (718878).
    pub account_button_box: Option<u32>,
}

impl IconTints {
    pub fn get(&self, icon_box: IconBox) -> Option<u32> {
        match icon_box {
            IconBox::HeaderBar => self.header_bar,
            IconBox::TitleBarButton => self.title_bar_button,
            IconBox::HomeLink => self.home_link,
            IconBox::FriendsAction => self.friends_action,
            IconBox::ComposerButton => self.composer_button,
            IconBox::AccountButton => self.account_button,
            IconBox::MessageToolbar => self.message_toolbar,
            IconBox::ChannelAction => self.channel_action,
        }
    }

    /// The colour a theme gives the box itself. Its icons take it at rest: official's hover, active and selected
    /// rules for the box are stronger, and an `svg` or `path` colour (`get`) wins over what the box passes down.
    pub fn box_color(&self, icon_box: IconBox) -> Option<u32> {
        match icon_box {
            IconBox::HeaderBar => self.header_bar_box,
            IconBox::TitleBarButton => self.title_bar_button_box,
            IconBox::ComposerButton => self.composer_button_box,
            IconBox::AccountButton => self.account_button_box,
            _ => None,
        }
    }
}

/// A path's own `fill`, else its own `color`, else the `color` it inherits from the `svg`. `fill: currentColor` names
/// no colour of its own and falls through to `color`.
pub(crate) fn derive_icon_tints(props: &HashMap<(Panel, String), String>) -> IconTints {
    let get = |icon_box: IconBox, part: IconPart, prop: &str| {
        props
            .get(&(Panel::Icon(icon_box, part), prop.to_owned()))
            .and_then(|value| parse_color(value))
    };
    let tint = |icon_box: IconBox| {
        get(icon_box, IconPart::Path, "fill")
            .or_else(|| get(icon_box, IconPart::Path, "color"))
            .or_else(|| get(icon_box, IconPart::Svg, "color"))
    };
    IconTints {
        header_bar: tint(IconBox::HeaderBar),
        title_bar_button: tint(IconBox::TitleBarButton),
        home_link: tint(IconBox::HomeLink),
        friends_action: tint(IconBox::FriendsAction),
        composer_button: tint(IconBox::ComposerButton),
        account_button: tint(IconBox::AccountButton),
        message_toolbar: tint(IconBox::MessageToolbar),
        channel_action: tint(IconBox::ChannelAction),
        header_bar_box: get(IconBox::HeaderBar, IconPart::Box, "color"),
        title_bar_button_box: get(IconBox::TitleBarButton, IconPart::Box, "color"),
        composer_button_box: get(IconBox::ComposerButton, IconPart::Box, "color"),
        account_button_box: get(IconBox::AccountButton, IconPart::Box, "color"),
    }
}

pub(crate) fn panel_of_class(class: &str) -> Option<Panel> {
    Some(match class {
        "sidebar_pog62O" => Panel::Sidebar,
        "callContainer_hbKzX7" => Panel::CallContainer,
        "content_oDjP9R" => Panel::LoaderContent,
        "content_oDjP9R::before" | "content_oDjP9R:before" => Panel::LoaderArt,
        "spinner_oDjP9R" => Panel::LoaderSpinner,
        "text_oDjP9R" => Panel::LoaderText,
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
        "chat_z_gUBg" => Panel::Chat,
        "subtitleContainer_z_gUBg" => Panel::ChatHeader,
        "container_ybUK7Z.themed_ybUK7Z" | "themed_ybUK7Z.container_ybUK7Z" => Panel::HeaderBar,
        "chatContent_z_gUBg" => Panel::ChatContent,
        "guildSeparator_3WHVfy" => Panel::RailDivider,
        "searchBar_i16Ad0" => Panel::SearchBar,
        "accountPopoutButtonWrapper_g6VwXp" => Panel::AccountButton,
        "name_TNyK-N" => Panel::ChannelName,
        "name_yOdhm_" => Panel::CategoryLabel,
        "membersGroup_86es0b" => Panel::MemberGroupLabel,
        "members_86es0b" => Panel::MembersInner,
        "containerDefault_yOdhm_" => Panel::CategoryRow,
        "content_4TfzT5" => Panel::DateLabel,
        "container_ejC3ZL" => Panel::ComposerGift,
        "app-launcher-entrypoint" => Panel::ComposerApps,
        "avatarDecoration_XpIUHy" => Panel::AvatarDecorationHide,
        "avatarDecoration_2i8Bfm" => Panel::MessageDecorationHide,
        "messagesWrapper_8AE1Qq" => Panel::Messages,
        "container_86es0b" | "membersWrap_86es0b" => Panel::Members,
        "channelTextArea_z_gUBg"
        | "channelTextArea_2x8-Qn"
        | "channelTextArea_z_gUBg.channelTextArea_2x8-Qn"
        | "channelTextArea_2x8-Qn.channelTextArea_z_gUBg" => Panel::Composer,
        "scrollableContainer_2x8-Qn" | "themedBackground_2x8-Qn" | "scrollableContainer_2x8-Qn.themedBackground_2x8-Qn" => {
            Panel::ComposerInner
        }
        "messageContent_2i8Bfm" => Panel::MessageContent,
        "peopleColumn_zrUwGA" => Panel::FriendsList,
        "nowPlayingColumn_zrUwGA" => Panel::FriendsActivity,
        "sidebar_cR4ic2" => Panel::SettingsSidebar,
        "item_xyJHva" => Panel::SettingsItem,
        "item_xyJHva.active_xyJHva" => Panel::SettingsItemActive,
        "interactive_zln_tS" => Panel::DmItem,
        "interactive_zln_tS.interactiveSelected_zln_tS"
        | "interactiveSelected_zln_tS.interactive_zln_tS"
        | "interactiveSelected_zln_tS"
        | "selected_nl_k3a"
        | "interactive_nl_k3a.selected_nl_k3a" => Panel::DmItemSelected,
        "interactive_zln_tS.interactiveSelected_zln_tS::before"
        | "interactive_zln_tS.interactiveSelected_zln_tS:before"
        | "interactiveSelected_zln_tS::before"
        | "interactiveSelected_zln_tS:before" => Panel::DmItemSelectedBefore,
        "scroller_5dqHTG" => Panel::GuildScroller,
        "item__o8_Xq" => Panel::RailPill,
        "wrapper_XpIUHy" | "avatar_2i8Bfm" | "replyAvatar_2i8Bfm" => Panel::Avatar,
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
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border",
    "border-top",
    "border-bottom",
    "border-width",
    "border-color",
    "border-radius",
    "border-top-left-radius",
    "border-start-start-radius",
    "box-shadow",
    "position",
    "top",
    "right",
    "bottom",
    "left",
    "width",
    "height",
    "max-width",
    "transform",
    "content",
    "color",
    "background-color",
    "fill",
    "background",
    "display",
    "mask",
    "-webkit-mask",
    "font-size",
    "font-weight",
    "text-transform",
    "width",
    "opacity",
];

/// What the loading screen's boxes are read for besides [`PANEL_PROPS`].
pub(crate) const LOADER_PROPS: &[&str] = &[
    "gap",
    "font-family",
    "line-height",
    "white-space",
    "background-image",
    "background-clip",
    "-webkit-background-clip",
    "-webkit-text-fill-color",
    "background-size",
    "background-position",
    "animation",
];

/// Overridden corner radii from CSS `--radius-*` tokens, universal `border-radius`,
/// and avatar/server-icon mask rules. `None` keeps Discord's default corner radius.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeRadii {
    pub xs: Option<f32>,
    pub sm: Option<f32>,
    pub md: Option<f32>,
    pub lg: Option<f32>,
    pub xl: Option<f32>,
    pub xxl: Option<f32>,
    pub round: Option<f32>,
    /// Explicit corner radius for user avatars (e.g. `0.0` when `.avatar_*` / `.wrapper_*` is unrounded).
    pub avatar: Option<f32>,
    /// Explicit corner radius for server rail icons (e.g. `0.0` when `.svg_hqZPsU > mask { display: none }`).
    pub rail_icon: Option<f32>,
    /// Whether avatar status indicators should render as small squares instead of round masks.
    pub square_status: bool,
    /// The corner an `!important` rule on `*` gives every box but the ones it excludes.
    pub universal: Option<f32>,
    /// Whether a party's overlapping avatars are drawn whole (`.svg_SZ8p4i > foreignObject { mask: none }`).
    pub uncut_party_avatars: bool,
}

impl ThemeRadii {
    pub fn is_active(self) -> bool {
        self.xs.is_some()
            || self.sm.is_some()
            || self.md.is_some()
            || self.lg.is_some()
            || self.xl.is_some()
            || self.xxl.is_some()
            || self.round.is_some()
            || self.avatar.is_some()
            || self.rail_icon.is_some()
            || self.square_status
            || self.universal.is_some()
            || self.uncut_party_avatars
    }

    /// The corner of a box whose official radius is `stock`: an important universal rule's, else the theme's value of
    /// the `--radius-*` token that length belongs to (`9999.` is `--radius-round`), else `stock`.
    pub fn corner(self, stock: f32) -> f32 {
        let token = match stock {
            4. => self.xs,
            8. => self.sm,
            12. => self.md,
            16. => self.lg,
            24. => self.xl,
            32. => self.xxl,
            n if n >= 999. => self.round,
            _ => None,
        };
        self.universal.or(token).unwrap_or(stock)
    }

    pub fn xs_or(self, default: f32) -> f32 {
        self.xs.unwrap_or(default)
    }

    pub fn sm_or(self, default: f32) -> f32 {
        self.sm.unwrap_or(default)
    }

    pub fn md_or(self, default: f32) -> f32 {
        self.md.unwrap_or(default)
    }

    pub fn lg_or(self, default: f32) -> f32 {
        self.lg.unwrap_or(default)
    }

    pub fn round_or(self, default: f32) -> f32 {
        self.round.unwrap_or(default)
    }

    pub fn avatar_or(self, default: f32) -> f32 {
        self.avatar.unwrap_or(default)
    }

    pub fn rail_icon_or(self, default: f32) -> f32 {
        self.rail_icon.or(self.md).unwrap_or(default)
    }
}

/// Which main-window panel carries a CSS `::before`/`::after` border label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelLabelSlot {
    Guilds,
    SidebarList,
    Panels,
    ChatHeader,
    Messages,
    Composer,
    Members,
    FriendsHeader,
    FriendsList,
    FriendsActivity,
    Call,
    SideChatHeader,
}

impl PanelLabelSlot {
    pub(crate) fn from_panel(panel: Panel) -> Option<Self> {
        Some(match panel {
            Panel::Guilds => Self::Guilds,
            Panel::SidebarList => Self::SidebarList,
            Panel::Panels => Self::Panels,
            Panel::ChatHeader => Self::ChatHeader,
            Panel::Messages | Panel::ChatContent => Self::Messages,
            Panel::Composer => Self::Composer,
            Panel::Members => Self::Members,
            Panel::FriendsHeader => Self::FriendsHeader,
            Panel::FriendsList => Self::FriendsList,
            Panel::FriendsActivity => Self::FriendsActivity,
            Panel::CallContainer => Self::Call,
            Panel::SideChatHeader => Self::SideChatHeader,
            _ => return None,
        })
    }
}

/// A small text label drawn on a panel's border from CSS `::before` / `::after { content: "..." }`.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelLabel {
    pub text: String,
    pub color: Option<u32>,
    pub hover_color: Option<u32>,
    pub background: Option<u32>,
    pub font_size: f32,
    pub font_weight: Option<u16>,
    pub top: f32,
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub padding_x: f32,
}

/// Border labels extracted for the main window's panels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelLabels {
    pub guilds: Option<PanelLabel>,
    pub sidebar_list: Option<PanelLabel>,
    pub panels: Option<PanelLabel>,
    pub chat_header: Option<PanelLabel>,
    pub messages: Option<PanelLabel>,
    pub composer: Option<PanelLabel>,
    pub members: Option<PanelLabel>,
    pub friends_header: Option<PanelLabel>,
    pub friends_list: Option<PanelLabel>,
    pub friends_activity: Option<PanelLabel>,
    pub call: Option<PanelLabel>,
    pub side_chat_header: Option<PanelLabel>,
}

impl PanelLabels {
    pub fn is_empty(&self) -> bool {
        self.guilds.is_none()
            && self.sidebar_list.is_none()
            && self.panels.is_none()
            && self.chat_header.is_none()
            && self.messages.is_none()
            && self.composer.is_none()
            && self.members.is_none()
            && self.friends_header.is_none()
            && self.friends_list.is_none()
            && self.friends_activity.is_none()
            && self.call.is_none()
            && self.side_chat_header.is_none()
    }

    pub fn get(&self, slot: PanelLabelSlot) -> Option<&PanelLabel> {
        match slot {
            PanelLabelSlot::Guilds => self.guilds.as_ref(),
            PanelLabelSlot::SidebarList => self.sidebar_list.as_ref(),
            PanelLabelSlot::Panels => self.panels.as_ref(),
            PanelLabelSlot::ChatHeader => self.chat_header.as_ref(),
            PanelLabelSlot::Messages => self.messages.as_ref(),
            PanelLabelSlot::Composer => self.composer.as_ref(),
            PanelLabelSlot::Members => self.members.as_ref(),
            PanelLabelSlot::FriendsHeader => self.friends_header.as_ref(),
            PanelLabelSlot::FriendsList => self.friends_list.as_ref(),
            PanelLabelSlot::FriendsActivity => self.friends_activity.as_ref(),
            PanelLabelSlot::Call => self.call.as_ref(),
            PanelLabelSlot::SideChatHeader => self.side_chat_header.as_ref(),
        }
    }

    pub(crate) fn set(&mut self, slot: PanelLabelSlot, label: PanelLabel) {
        match slot {
            PanelLabelSlot::Guilds => self.guilds = Some(label),
            PanelLabelSlot::SidebarList => self.sidebar_list = Some(label),
            PanelLabelSlot::Panels => self.panels = Some(label),
            PanelLabelSlot::ChatHeader => self.chat_header = Some(label),
            PanelLabelSlot::Messages => self.messages = Some(label),
            PanelLabelSlot::Composer => self.composer = Some(label),
            PanelLabelSlot::Members => self.members = Some(label),
            PanelLabelSlot::FriendsHeader => self.friends_header = Some(label),
            PanelLabelSlot::FriendsList => self.friends_list = Some(label),
            PanelLabelSlot::FriendsActivity => self.friends_activity = Some(label),
            PanelLabelSlot::Call => self.call = Some(label),
            PanelLabelSlot::SideChatHeader => self.side_chat_header = Some(label),
        }
    }
}

/// Component-level surface and text colour overrides extracted from class rules
/// (e.g. `.sidebar_cR4ic2`, `.fixedContent_cR4ic2 .wrapper_UcGqzv`, `.item_xyJHva`, `.interactive_zln_tS`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeSurfaces {
    pub settings_sidebar_bg: Option<u32>,
    pub settings_search_bg: Option<u32>,
    pub settings_item_color: Option<u32>,
    pub settings_item_active_color: Option<u32>,
    pub dm_item_color: Option<u32>,
    pub dm_item_selected_color: Option<u32>,
    /// The fill of the selected DM / Home item, unless the theme paints the selection on its `::before`.
    pub dm_item_selected_bg: Option<u32>,
    /// The fill of a header bar (`.container_ybUK7Z.themed_ybUK7Z`, 436803).
    pub header_bar_bg: Option<u32>,
    /// Whether the chat header bar explicitly removes its bottom border (`border: 0` / `border-bottom: 0`).
    pub chat_header_border_none: bool,
    /// The fill of the outer chat column (`.chat_z_gUBg`, 264141).
    pub chat_bg: Option<u32>,
    /// The fill of the chat's messages and composer (`.chatContent_z_gUBg`, 264141).
    pub chat_content_bg: Option<u32>,
    /// The fill of the member list (`.container_86es0b`, 831130).
    pub members_bg: Option<u32>,
    /// Whether the member list explicitly removes its border (`border: 0` / `border: none`).
    pub members_border_none: bool,
    /// The colour of a channel's name in the channel list at rest, selected and hovered (f4b2f93f).
    pub channel_name_color: Option<u32>,
    pub channel_name_selected_color: Option<u32>,
    pub channel_name_hover_color: Option<u32>,
    /// The fill of the composer's box (`.channelTextArea_z_gUBg`, 264141) and of the text area box inside it
    /// (`.scrollableContainer_2x8-Qn`, 962953).
    pub composer_bg: Option<u32>,
    pub composer_inner_bg: Option<u32>,
    /// Corner radius and border colour of the composer box or its `::before` backdrop.
    pub composer_radius: Option<f32>,
    pub composer_border_color: Option<u32>,
    /// Corner radius of the chat header search bar (`.searchBar_i16Ad0`, 599618).
    pub search_bar_radius: Option<f32>,
    /// Explicit colour of the server rail separator (`.guildSeparator_3WHVfy`, 504129, or a Home-tile `::after`).
    pub rail_divider_color: Option<u32>,
    /// Whether the server rail separator is explicitly hidden (`display: none`).
    pub rail_divider_hidden: bool,
    /// The colour of a message's header timestamp and of the time a grouped message shows on hover (738015).
    pub timestamp_color: Option<u32>,
    pub timestamp_alt_color: Option<u32>,
    /// The colour of a compact message's time. A timestamp a theme hides (`display: none`) is transparent in all three.
    pub timestamp_compact_color: Option<u32>,
    /// Whether the header's and a compact message's time are drawn only while the pointer is on the message.
    pub timestamps_on_hover: bool,
    /// The corner radius of a mention's chip.
    pub mention_radius: Option<f32>,
    /// The fill of the title bar, where a theme that lays the server list over it puts both.
    pub title_bar_bg: Option<u32>,
    /// The backdrops of a composer drawn as three shapes: the attach button, the text and the other buttons.
    pub composer_bubbles: Option<ComposerBubbles>,
    /// Whether the composer's gift and apps buttons are hidden (`display: none`).
    pub composer_gift_hidden: bool,
    pub composer_apps_hidden: bool,
    /// Whether the decorations round avatars, and round the avatars of messages, are hidden (`display: none`).
    pub avatar_decorations_hidden: bool,
    pub message_decorations_hidden: bool,
    /// The lettering of a category's name and of a member group's heading.
    pub category_label: LabelStyle,
    pub member_group_label: LabelStyle,
    /// The size and weight of the title over the member list, whose text is `ResolvedTheme::members_title`.
    pub members_title: LabelStyle,
    /// How a theme draws a message that mentions the user.
    pub mention: Option<MentionLook>,
    /// The fills of a channel's row (`.wrapper_TNyK-N`) and of the link in it (`.link_TNyK-N`), whose stock ones show
    /// where a theme names none (f4b2f93f).
    pub channel_row: RowFills,
    pub channel_link: RowFills,
    /// The boxes a theme fills behind a member group's heading, a category's name and a date between messages.
    pub member_group_box: Option<LabelBox>,
    pub category_box: Option<LabelBox>,
    pub date_box: Option<LabelBox>,
    pub date_box_unread: Option<LabelBox>,
}

/// The fills a theme gives a row at rest, hovered and selected.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RowFills {
    pub rest: Option<u32>,
    pub hover: Option<u32>,
    pub selected: Option<u32>,
}

/// A filled box behind a small heading. `None` keeps the stock value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LabelBox {
    pub background: u32,
    pub color: Option<u32>,
    pub radius: Option<f32>,
    /// With the padding.
    pub height: Option<f32>,
    /// `[top, right, left]`.
    pub margin: [f32; 3],
    /// `[top, left]`.
    pub padding: [Option<f32>; 2],
}

/// A mention's fill over the whole row, in place of the stock tint, and the mark on its left edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MentionLook {
    pub background: u32,
    pub hover: u32,
    pub mark: Option<u32>,
    pub mark_width: f32,
}

/// The fill and hairline of the round shapes behind a composer's buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ComposerBubbles {
    pub background: u32,
    pub border_color: Option<u32>,
}

/// What a theme changes about a small heading. `None` keeps the stock size and weight.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LabelStyle {
    pub uppercase: bool,
    pub size: Option<f32>,
    pub weight: Option<u16>,
}

/// Whether a rule still holds while a colour theme is on. Official then paints the window's own surfaces with rules
/// for `.custom-theme-background` (419070), stronger than a class: a theme's fill or colour needs `!important` to win.
/// Pseudo-elements and everything that is not paint are left alone by those rules.
pub(crate) fn holds_under_colour_theme(panel: Panel, prop: &str, important: bool) -> bool {
    important
        || !matches!(prop, "background-color" | "color" | "fill" | "border-color" | "border" | "border-top")
        || matches!(
            panel,
            Panel::ChatCard
                | Panel::ComposerBackdrop
                | Panel::ComposerButtonsPill
                | Panel::MembersTitle
                | Panel::MentionFill
                | Panel::MentionFillHover
                | Panel::MentionMark
                | Panel::RailDivider
        )
}

fn border_is_none(props: &HashMap<(Panel, String), String>, panel: Panel, side_prop: Option<&str>) -> bool {
    let check = |prop: &str| {
        props.get(&(panel, prop.to_owned())).is_some_and(|v| {
            let (w, _) = parse_border_shorthand(v);
            w == Some(0.)
        })
    };
    check("border")
        || props
            .get(&(panel, "border-width".to_owned()))
            .and_then(|v| eval_length(v))
            == Some(0.)
        || side_prop.is_some_and(check)
}

fn parse_inset_border_shadow(value: &str) -> Option<u32> {
    for layer in split_top_level(value, ',') {
        let tokens = crate::color::split_ws_top_level(layer.trim());
        if !tokens.iter().any(|tok| tok.eq_ignore_ascii_case("inset")) {
            continue;
        }
        let lengths: Vec<f32> = tokens
            .iter()
            .filter_map(|tok| eval_length(tok))
            .collect();
        // `inset 0 0 0 1px <color>`: an inset spread-only border ring.
        if lengths.len() >= 4
            && lengths[0].abs() < 0.5
            && lengths[1].abs() < 0.5
            && lengths[2].abs() < 0.5
            && lengths[3] > 0.
            && let Some(color) = tokens.iter().rev().find_map(|tok| parse_color(tok))
        {
            return Some(color);
        }
    }
    None
}

pub(crate) fn derive_surfaces(props: &HashMap<(Panel, String), String>) -> ThemeSurfaces {
    let get = |panel: Panel, prop: &str| props.get(&(panel, prop.to_owned())).map(String::as_str);
    let color = |panel: Panel, prop: &str| get(panel, prop).and_then(parse_color);
    let first_length = |panel: Panel, prop: &str| {
        get(panel, prop)
            .and_then(|v| split_top_level(v.trim(), ' ').first().copied())
            .and_then(eval_length)
    };
    // A `background` shorthand without a colour (`0 0`, `none`), like a value that resolves to nothing, leaves the
    // box transparent.
    let fill = |panel: Panel| get(panel, "background-color").map(crate::parser::shorthand_fill);
    let backdrop_bg = fill(Panel::ComposerBackdrop).filter(|c| c & 0xff != 0);
    let composer_bg = match fill(Panel::Composer) {
        Some(c) if c & 0xff != 0 => Some(c),
        _ if backdrop_bg.is_some() => backdrop_bg,
        other => other,
    };
    let composer_radius = first_length(Panel::ComposerBackdrop, "border-radius")
        .or_else(|| first_length(Panel::Composer, "border-radius"))
        .map(|r| r.clamp(0., 32.));
    let composer_border_color = get(Panel::ComposerBackdrop, "box-shadow")
        .and_then(parse_inset_border_shadow)
        .or_else(|| {
            get(Panel::Composer, "border")
                .map(parse_border_shorthand)
                .and_then(|(_, c)| c)
        })
        .or_else(|| color(Panel::Composer, "border-color"));
    let rail_divider_hidden = get(Panel::RailDivider, "display")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
    let rail_divider_color = (!rail_divider_hidden)
        .then(|| fill(Panel::RailDivider).filter(|c| c & 0xff != 0))
        .flatten();
    let clear = |panel: Panel| {
        get(panel, "opacity").and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v <= 0.)
    };
    let timestamps_on_hover =
        clear(Panel::Timestamp) == Some(true) && clear(Panel::TimestampHovered) == Some(false);
    let timestamp = |panel: Panel| {
        let hidden = get(panel, "display").is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
            || (clear(panel) == Some(true) && clear(Panel::TimestampHovered) != Some(false));
        if hidden { Some(0) } else { color(panel, "color") }
    };
    let hidden = |panel: Panel| {
        get(panel, "display").is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    };
    let label = |panel: Panel| LabelStyle {
        uppercase: get(panel, "text-transform")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("uppercase")),
        size: first_length(panel, "font-size")
            .filter(|size| *size > 0.)
            .map(|size| size.clamp(8., 18.)),
        weight: get(panel, "font-weight").and_then(parse_font_weight),
    };
    let composer_bubbles = fill(Panel::ComposerButtonsPill)
        .filter(|c| c & 0xff != 0 && backdrop_bg.is_some())
        .filter(|_| {
            get(Panel::ComposerButtonsPill, "content")
                .is_some_and(|content| matches!(content.trim(), "\"\"" | "''"))
        })
        .map(|background| ComposerBubbles {
            background,
            border_color: get(Panel::ComposerButtonsPill, "box-shadow")
                .and_then(parse_inset_border_shadow),
        });
    // Official's `::before` is a 2px bar: only one that spans the row is a fill.
    let mention = get(Panel::MentionFill, "width")
        .filter(|width| matches!(width.trim(), "auto" | "100%"))
        .and_then(|_| fill(Panel::MentionFill))
        .map(|background| MentionLook {
            background,
            hover: fill(Panel::MentionFillHover).unwrap_or(background),
            mark: fill(Panel::MentionMark).filter(|c| c & 0xff != 0),
            mark_width: first_length(Panel::MentionMark, "width").unwrap_or(2.).clamp(1., 8.),
        });
    // A row's gradient or picture is not drawn, so it keeps the stock fill rather than none.
    let drawn = |value: &str| {
        let value = value.to_ascii_lowercase();
        !value.contains("gradient(") && !value.contains("url(")
    };
    let plain = |panel: Panel| {
        get(panel, "background-color").filter(|value| drawn(value)).map(crate::parser::shorthand_fill)
    };
    let link_mark = get(Panel::ChannelLinkMark, "background-color");
    let label_box = |panel: Panel| {
        let length = |prop: &str| first_length(panel, prop).map(|length| length.clamp(0., 24.));
        Some(LabelBox {
            background: plain(panel).filter(|c| c & 0xff != 0)?,
            color: color(panel, "color"),
            radius: length("border-radius"),
            height: first_length(panel, "height").filter(|height| *height > 0.).map(|height| {
                height + length("padding-top").unwrap_or(0.) + length("padding-bottom").unwrap_or(0.)
            }),
            margin: ["margin-top", "margin-right", "margin-left"].map(|side| length(side).unwrap_or(0.)),
            padding: ["padding-top", "padding-left"].map(length),
        })
    };
    ThemeSurfaces {
        settings_sidebar_bg: color(Panel::SettingsSidebar, "background-color"),
        settings_search_bg: color(Panel::SettingsSearch, "background-color"),
        settings_item_color: color(Panel::SettingsItem, "color"),
        settings_item_active_color: color(Panel::SettingsItemActive, "color"),
        dm_item_color: color(Panel::DmItem, "color"),
        dm_item_selected_color: color(Panel::DmItemSelected, "color"),
        // The `::before` layer is not drawn, so a selection painted there keeps the stock fill rather than none.
        dm_item_selected_bg: fill(Panel::DmItemSelected)
            .filter(|_| !props.contains_key(&(Panel::DmItemSelectedBefore, "background-color".to_owned()))),
        header_bar_bg: fill(Panel::HeaderBar),
        chat_header_border_none: border_is_none(props, Panel::ChatHeader, Some("border-bottom")),
        chat_bg: fill(Panel::Chat).filter(|c| c & 0xff != 0),
        chat_content_bg: fill(Panel::ChatContent),
        members_bg: fill(Panel::Members).filter(|c| c & 0xff != 0),
        members_border_none: border_is_none(props, Panel::Members, None),
        channel_name_color: color(Panel::ChannelName, "color"),
        channel_name_selected_color: color(Panel::ChannelNameSelected, "color"),
        channel_name_hover_color: color(Panel::ChannelNameHover, "color"),
        composer_bg,
        composer_inner_bg: fill(Panel::ComposerInner),
        composer_radius,
        composer_border_color,
        search_bar_radius: first_length(Panel::SearchBar, "border-radius").map(|r| r.clamp(0., 32.)),
        rail_divider_color,
        rail_divider_hidden,
        timestamp_color: timestamp(Panel::Timestamp),
        timestamp_alt_color: timestamp(Panel::TimestampAlt),
        timestamp_compact_color: timestamp(Panel::TimestampCompact),
        timestamps_on_hover,
        mention_radius: first_length(Panel::MentionChip, "border-radius").map(|r| r.clamp(0., 11.)),
        title_bar_bg: fill(Panel::TitleBar).filter(|c| c & 0xff != 0),
        composer_bubbles,
        composer_gift_hidden: hidden(Panel::ComposerGift),
        composer_apps_hidden: hidden(Panel::ComposerApps),
        avatar_decorations_hidden: hidden(Panel::AvatarDecorationHide),
        message_decorations_hidden: hidden(Panel::MessageDecorationHide),
        category_label: label(Panel::CategoryLabel),
        member_group_label: label(Panel::MemberGroupLabel),
        members_title: label(Panel::MembersTitle),
        mention,
        channel_row: RowFills {
            rest: plain(Panel::ChannelRow(RowState::Rest)),
            hover: plain(Panel::ChannelRow(RowState::Hover)),
            selected: plain(Panel::ChannelRow(RowState::Selected)),
        },
        channel_link: RowFills {
            rest: plain(Panel::ChannelLink(RowState::Rest)),
            hover: plain(Panel::ChannelLink(RowState::Hover)),
            // The `::before` is not drawn either: a selection painted there keeps the stock fill.
            selected: plain(Panel::ChannelLink(RowState::Selected))
                .filter(|c| link_mark.is_none_or(|mark| c & 0xff != 0 && drawn(mark))),
        },
        member_group_box: label_box(Panel::MemberGroupLabel),
        category_box: label_box(Panel::CategoryRow),
        date_box: label_box(Panel::DateLabel),
        date_box_unread: label_box(Panel::DateLabelUnread),
    }
}

/// The fill of a member list with a wallpaper behind the window, where a theme clears `.container_86es0b`: what
/// `.members_86es0b` in it has, which official fills as well (428197).
pub(crate) fn members_over_wallpaper(props: &HashMap<(Panel, String), String>) -> Option<u32> {
    let fill = |panel: Panel| {
        props.get(&(panel, "background-color".to_owned())).map(|value| crate::parser::shorthand_fill(value))
    };
    Some(crate::color::over(fill(Panel::MembersInner)?, fill(Panel::Members)?))
}

/// An inset rounded chat panel drawn behind messages by a `chatContent_*::before` backdrop rule.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChatCard {
    pub background: u32,
    /// Corner radii: `[top_left, top_right, bottom_right, bottom_left]`.
    pub radii: [f32; 4],
    pub inset_left: f32,
    pub inset_right: f32,
    pub inset_bottom: f32,
    pub has_shadow: bool,
}

fn parse_four_radii(raw: &str) -> Option<[f32; 4]> {
    let parts: Vec<f32> = split_top_level(raw.trim(), ' ')
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter_map(eval_length)
        .map(|n| n.clamp(0., 64.))
        .collect();
    Some(match parts.as_slice() {
        [a] => [*a, *a, *a, *a],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d, ..] => [*a, *b, *c, *d],
        [] => return None,
    })
}

pub(crate) fn derive_chat_card(props: &HashMap<(Panel, String), String>) -> Option<ChatCard> {
    let get = |prop: &str| props.get(&(Panel::ChatCard, prop.to_owned())).map(String::as_str);
    // Only an empty decorative backdrop (`content: ""`), never a text border label.
    let content = get("content")?.trim();
    if content != "\"\"" && content != "''" {
        return None;
    }
    let background = get("background-color")
        .map(crate::parser::shorthand_fill)
        .filter(|fill| fill & 0xff != 0)?;
    let radii = get("border-radius").and_then(parse_four_radii)?;
    if !radii.iter().any(|r| *r > 0.) {
        return None;
    }
    let side = |name: &str| get(name).and_then(eval_length).unwrap_or(0.).clamp(0., 64.);
    let has_shadow = get("box-shadow")
        .map(str::trim)
        .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"));
    Some(ChatCard {
        background,
        radii,
        inset_left: side("left"),
        inset_right: side("right"),
        inset_bottom: side("bottom"),
        has_shadow,
    })
}

/// Floating user-controls dock: `.panels_*` made transparent and borderless while its `.buttons_*`
/// controls group is styled as a floating pill, optionally with `.accountPopoutButtonWrapper_*`
/// fixed into the top bar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UserDock {
    pub bottom: f32,
    pub pill_bg: u32,
    pub pill_radius: f32,
    pub pill_border_color: Option<u32>,
    pub pill_height: f32,
    pub pill_has_shadow: bool,
    pub account_in_top_bar: bool,
    pub account_pill_bg: Option<u32>,
    pub account_pill_border: Option<u32>,
    pub account_pill_radius: f32,
    pub account_pill_height: f32,
    pub account_hide_status: bool,
}

pub(crate) fn derive_user_dock(props: &HashMap<(Panel, String), String>) -> Option<UserDock> {
    let get = |panel: Panel, prop: &str| props.get(&(panel, prop.to_owned())).map(String::as_str);
    let panels_transparent = get(Panel::Panels, "background-color")
        .map(crate::parser::shorthand_fill)
        .is_some_and(|c| c & 0xff == 0);
    if !panels_transparent || !border_is_none(props, Panel::Panels, None) {
        return None;
    }
    let pill_bg = get(Panel::UserButtons, "background-color")
        .map(crate::parser::shorthand_fill)
        .filter(|c| c & 0xff != 0)?;
    let pill_radius = get(Panel::UserButtons, "border-radius")
        .and_then(|v| split_top_level(v.trim(), ' ').first().copied())
        .and_then(eval_length)
        .filter(|r| *r > 0.)?
        .clamp(0., 32.);
    let (_, pill_border_shorthand) = get(Panel::UserButtons, "border")
        .map_or((None, None), parse_border_shorthand);
    let pill_border_color = pill_border_shorthand
        .or_else(|| get(Panel::UserButtons, "border-color").and_then(parse_color))
        .or_else(|| get(Panel::UserButtons, "box-shadow").and_then(parse_inset_border_shadow));
    let pill_height = get(Panel::UserButtons, "height")
        .and_then(eval_length)
        .unwrap_or(44.)
        .clamp(36., 56.);
    let pill_has_shadow = get(Panel::UserButtons, "box-shadow")
        .map(str::trim)
        .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"));
    let bottom = get(Panel::Panels, "bottom")
        .and_then(eval_length)
        .unwrap_or(8.)
        .clamp(0., 32.);

    let account_in_top_bar = get(Panel::AccountButton, "position")
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("fixed"))
        && get(Panel::AccountButton, "top")
            .is_some_and(|t| !t.trim().eq_ignore_ascii_case("auto"));
    let account_pill_bg = get(Panel::AccountButton, "background-color")
        .map(crate::parser::shorthand_fill)
        .filter(|c| c & 0xff != 0);
    let (_, acc_border_shorthand) = get(Panel::AccountButton, "border")
        .map_or((None, None), parse_border_shorthand);
    let account_pill_border = acc_border_shorthand
        .or_else(|| get(Panel::AccountButton, "border-color").and_then(parse_color));
    let account_pill_height = get(Panel::AccountButton, "height")
        .and_then(eval_length)
        .unwrap_or(38.)
        .clamp(28., 48.);
    let account_pill_radius = get(Panel::AccountButton, "border-radius")
        .and_then(|v| split_top_level(v.trim(), ' ').first().copied())
        .and_then(eval_length)
        .unwrap_or(account_pill_height / 2.)
        .clamp(0., 32.);
    let account_hide_status = get(Panel::AccountSubtext, "display")
        .is_some_and(|d| d.trim().eq_ignore_ascii_case("none"));

    Some(UserDock {
        bottom,
        pill_bg,
        pill_radius,
        pill_border_color,
        pill_height,
        pill_has_shadow,
        account_in_top_bar,
        account_pill_bg,
        account_pill_border,
        account_pill_radius,
        account_pill_height,
        account_hide_status,
    })
}

/// Whether `.guilds_*` is rotated into a horizontal top bar (`transform: rotate(-90deg)`).
pub(crate) fn guilds_rotated_horizontal(props: &HashMap<(Panel, String), String>) -> bool {
    props
        .get(&(Panel::Guilds, "transform".to_owned()))
        .is_some_and(|v| {
            let lower = v.to_ascii_lowercase();
            lower.contains("rotate(-90deg)") || lower.contains("rotate(270deg)")
        })
}

/// Whether `.guilds_*` is both rotated horizontal and `position: fixed`, meaning a theme's
/// `--custom-app-top-bar-height` reserves space for the overlaid rail inside the top bar.
pub(crate) fn guilds_overlay_top_bar(props: &HashMap<(Panel, String), String>) -> bool {
    guilds_rotated_horizontal(props)
        && props
            .get(&(Panel::Guilds, "position".to_owned()))
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("fixed"))
}

/// Fill, top-start corner and border a theme gives one box of the main window's frame through its class rule.
/// `None` keeps what the box draws without a theme.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameBox {
    pub background: Option<u32>,
    /// `border-top-left-radius` (or `border-start-start-radius`), else the first `border-radius` value; a box drawn
    /// rounded all round takes it for every corner.
    pub radius: Option<f32>,
    pub border_width: Option<f32>,
    pub border_color: Option<u32>,
}

/// The frame boxes of module 795186 a theme restyles without floating them: `.guilds_pog62O` (the server list),
/// `.sidebarList_pog62O` (the channel or direct message list) and `.panels_pog62O` (the account panel).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ThemeFrame {
    pub guilds: FrameBox,
    pub sidebar_list: FrameBox,
    pub panels: FrameBox,
}

pub(crate) fn derive_frame(props: &HashMap<(Panel, String), String>) -> ThemeFrame {
    let get = |panel: Panel, prop: &str| props.get(&(panel, prop.to_owned())).map(String::as_str);
    let first_length = |value: &str| {
        split_top_level(value.trim(), ' ')
            .first()
            .copied()
            .and_then(eval_length)
    };
    let frame_box = |panel: Panel| {
        // The shorthand first, then its longhands, as `derive_layout` reads a floating panel's border.
        let (width, color) = get(panel, "border").map_or((None, None), parse_border_shorthand);
        let (top_width, _) = get(panel, "border-top").map_or((None, None), parse_border_shorthand);
        let border_width = width
            .or_else(|| get(panel, "border-width").and_then(first_length))
            .or(top_width);
        let border_color = color.or_else(|| get(panel, "border-color").and_then(parse_color));
        let radius = get(panel, "border-top-left-radius")
            .or_else(|| get(panel, "border-start-start-radius"))
            .or_else(|| get(panel, "border-radius"))
            .and_then(first_length);
        FrameBox {
            // A `background` shorthand without a colour (`0 0`, `none`) leaves the box transparent.
            background: get(panel, "background-color").map(crate::parser::shorthand_fill),
            radius: radius.map(|n| n.clamp(0., 64.)),
            border_width: border_width.map(|n| n.clamp(0., 16.)),
            border_color,
        }
    };
    ThemeFrame {
        guilds: frame_box(Panel::Guilds),
        sidebar_list: frame_box(Panel::SidebarList),
        panels: frame_box(Panel::Panels),
    }
}

/// The card a theme draws a message's text on through `.messageContent_2i8Bfm` (738015), as Dark+ does: its fill,
/// corners, padding and widest size. Official gives the text no box of its own, so only a fill makes one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MessageCard {
    pub background: u32,
    pub radius: f32,
    /// Top, right, bottom and left.
    pub padding: [f32; 4],
    pub max_width: Option<f32>,
}

pub(crate) fn derive_message_card(props: &HashMap<(Panel, String), String>) -> Option<MessageCard> {
    let get = |prop: &str| props.get(&(Panel::MessageContent, prop.to_owned())).map(String::as_str);
    let first_length = |value: &str| {
        split_top_level(value.trim(), ' ')
            .first()
            .copied()
            .and_then(eval_length)
    };
    // A `background` shorthand without a colour leaves the text without a card, as a transparent fill does.
    let background = get("background-color")
        .map(crate::parser::shorthand_fill)
        .filter(|fill| fill & 0xff != 0)?;
    let radius = get("border-top-left-radius")
        .or_else(|| get("border-start-start-radius"))
        .or_else(|| get("border-radius"))
        .and_then(first_length);
    let side = |name: &str| get(name).and_then(first_length).unwrap_or(0.).clamp(0., 32.);
    Some(MessageCard {
        background,
        radius: radius.unwrap_or(0.).clamp(0., 64.),
        padding: [side("padding-top"), side("padding-right"), side("padding-bottom"), side("padding-left")],
        max_width: get("max-width").and_then(first_length).filter(|width| *width > 0.),
    })
}

/// Properties read from panel `::before`/`::after` rules for border labels.
pub(crate) const LABEL_PROPS: &[&str] = &[
    "content",
    "color",
    "background-color",
    "background",
    "font-size",
    "font-weight",
    "top",
    "left",
    "right",
    "padding",
    "padding-left",
    "padding-right",
    "display",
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
    /// Side of the standard minimize, maximize and close buttons while they sit in a page header.
    pub button_size: Option<f32>,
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
    /// Server list column width (`--custom-guild-list-width`), when explicitly set by the theme.
    pub rail_width: Option<f32>,
    /// Server list inner scroller top/bottom padding (`.scroller_5dqHTG`).
    pub rail_padding_top: Option<f32>,
    pub rail_padding_bottom: Option<f32>,
    /// The mark at the server list's edge (`.item__o8_Xq`), when the theme moves it off the edge.
    pub rail_pill: Option<RailPill>,
}

/// Where a theme puts the server list's unread and selection mark inside its 8px wide box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RailPill {
    pub left: f32,
    pub width: f32,
    pub radius: Option<f32>,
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
            button_size: (get("--custom-window-controls") == "off"
                && get("--top-bar-button-position") == "titlebar")
                .then(|| length("--window-control-size", 10., 20.).map(|size| 2. * size))
                .flatten(),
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
            rail_width: length("--custom-guild-list-width", 48., 96.),
            rail_padding_top: None,
            rail_padding_bottom: None,
            rail_pill: None,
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
    universal_radius_important: Option<f32>,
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
    let radius = universal_radius_important
        .or_else(|| {
            bordered.iter().find_map(|p| {
                get(*p, "border-radius")
                    .and_then(|v| split_top_level(v.trim(), ' ').first().copied())
                    .and_then(eval_length)
            })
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
            embed_radius: universal_radius_important
                .or_else(|| len(Panel::Embed, "border-radius"))
                .map(|n| n.clamp(0., 32.)),
            mention_edge: get(Panel::MentionEdge, "background-color").and_then(parse_color),
            reply_edge: get(Panel::ReplyEdge, "background-color").and_then(parse_color),
            rail_padding_top: len(Panel::GuildScroller, "padding-top").map(|n| n.clamp(0., 32.)),
            rail_padding_bottom: len(Panel::GuildScroller, "padding-bottom")
                .map(|n| n.clamp(0., 32.)),
            // `.item__o8_Xq` (441674): 8px wide in a box of 8px that clips it, 4px of it left of the edge.
            rail_pill: len(Panel::RailPill, "margin-left")
                .filter(|left| (0. ..8.).contains(left))
                .map(|left| RailPill {
                    left,
                    width: len(Panel::RailPill, "width")
                        .unwrap_or(8.)
                        .clamp(0., 8. - left),
                    radius: universal_radius_important
                        .or_else(|| len(Panel::RailPill, "border-radius")),
                }),
            ..shell
        },
    })
}

/// Derives corner-radius overrides from `--radius-*` variables, universal `border-radius`,
/// and panel mask/border-radius rules.
pub(crate) fn derive_radii(
    vars: &HashMap<String, String>,
    props: &HashMap<(Panel, String), String>,
    universal_radius: Option<(f32, bool, bool)>,
) -> ThemeRadii {
    let var_len = |key: &str| {
        vars.get(key)
            .and_then(|v| eval_length(v))
            .map(|n| n.clamp(0., 9999.))
    };
    let prop_val = |panel: Panel, prop: &str| {
        props
            .get(&(panel, prop.to_owned()))
            .map(|s| s.trim())
    };
    let prop_len = |panel: Panel, prop: &str| {
        prop_val(panel, prop)
            .and_then(|v| split_top_level(v, ' ').first().copied())
            .and_then(eval_length)
            .map(|n| n.clamp(0., 9999.))
    };

    let (univ_val, univ_important, univ_excludes_avatars) = match universal_radius {
        Some((v, imp, excl)) => (Some(v.clamp(0., 9999.)), imp, excl),
        None => (None, false, false),
    };
    let pick = |token: &str| {
        let from_var = var_len(token);
        if univ_important {
            univ_val.or(from_var)
        } else {
            from_var.or(univ_val)
        }
    };

    let xs = pick("--radius-xs");
    let sm = pick("--radius-sm");
    let md = pick("--radius-md");
    let lg = pick("--radius-lg");
    let xl = pick("--radius-xl");
    let xxl = pick("--radius-xxl");
    let round = pick("--radius-round");

    let avatar_mask_none = prop_val(Panel::Avatar, "mask")
        .or_else(|| prop_val(Panel::Avatar, "-webkit-mask"))
        .is_some_and(|v| v.eq_ignore_ascii_case("none"));
    let avatar_radius_prop = prop_len(Panel::Avatar, "border-radius");
    let avatar = avatar_radius_prop
        .or_else(|| avatar_mask_none.then_some(0.))
        .or_else(|| (!univ_excludes_avatars).then_some(round).flatten());

    let rail_mask_hidden = prop_val(Panel::GuildIconMask, "display")
        .is_some_and(|v| v.eq_ignore_ascii_case("none"));
    let rail_icon = rail_mask_hidden.then_some(0.).or(md);

    let status_hidden = prop_val(Panel::AvatarStatusHide, "display")
        .is_some_and(|v| v.eq_ignore_ascii_case("none"));
    let uncut_party_avatars = prop_val(Panel::MaskedArt, "mask")
        .or_else(|| prop_val(Panel::MaskedArt, "-webkit-mask"))
        .is_some_and(|v| v.eq_ignore_ascii_case("none"));
    let square_status = status_hidden || avatar.is_some_and(|r| r <= 0.5);

    ThemeRadii {
        xs,
        sm,
        md,
        lg,
        xl,
        xxl,
        round,
        avatar,
        rail_icon,
        square_status,
        universal: univ_important.then_some(univ_val).flatten(),
        uncut_party_avatars,
    }
}

/// Parses a CSS `content` value into plain text; `none` / `normal` / `url(...)` / empty yields `None`.
pub(crate) fn parse_css_content(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("normal")
        || trimmed.to_ascii_lowercase().starts_with("url(")
    {
        return None;
    }
    let text = parse_css_string(trimmed)?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The text of the CSS string `raw` starts with, its escapes read: `\` and up to six hex digits is that character (a
/// space after them belongs to the escape), `\` and a line end is nothing, `\` and anything else is that character.
pub(crate) fn parse_css_string(raw: &str) -> Option<String> {
    let mut chars = raw.chars().peekable();
    let quote = chars.next().filter(|ch| matches!(ch, '\'' | '"'))?;
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return Some(out);
        }
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let mut code = 0u32;
        let mut digits = 0;
        while digits < 6
            && let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(16))
        {
            chars.next();
            code = code * 16 + digit;
            digits += 1;
        }
        if digits > 0 {
            chars.next_if(char::is_ascii_whitespace);
            out.push(char::from_u32(code).filter(|ch| *ch != '\0').unwrap_or('\u{fffd}'));
        } else if let Some(escaped) = chars.next()
            && escaped != '\n'
        {
            out.push(escaped);
        }
    }
    None
}

/// Parses CSS `font-weight` (`100`..`900`, `normal`, `bold`, `lighter`).
pub(crate) fn parse_font_weight(raw: &str) -> Option<u16> {
    let first = raw.split_whitespace().next()?;
    if first.eq_ignore_ascii_case("normal") {
        Some(400)
    } else if first.eq_ignore_ascii_case("bold") {
        Some(700)
    } else if first.eq_ignore_ascii_case("lighter") {
        Some(300)
    } else if let Ok(w) = first.parse::<f32>()
        && w.is_finite()
        && (100. ..=900.).contains(&w)
    {
        Some((w.round() as u16).clamp(100, 900))
    } else {
        None
    }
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
        "--custom-app-top-bar-height" => "32px",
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
    /// Only parsed imports, rotated `.guilds_*` rules and cascaded settings count. The upstream file
    /// ships the bottom add-on as a commented-out example.
    pub fn resolve<'a>(
        vars: &HashMap<String, String>,
        sources: impl IntoIterator<Item = &'a str>,
    ) -> Option<Self> {
        Self::resolve_with_rotated(vars, sources, false)
    }

    pub fn resolve_with_rotated<'a>(
        vars: &HashMap<String, String>,
        sources: impl IntoIterator<Item = &'a str>,
        rotated_guilds: bool,
    ) -> Option<Self> {
        let mut enabled = rotated_guilds
            || vars.get("--HSL-server-direction").is_some_and(|v| !v.trim().is_empty())
            || vars.get("--HSL-server-alignment").is_some_and(|v| !v.trim().is_empty());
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
        assert_eq!(
            derive_layout(&HashMap::new(), ThemeShell::default(), None),
            None
        );
        assert_eq!(
            derive_layout(
                &props(&[
                    (Panel::Guilds, "margin-right", "0"),
                    (Panel::ChatContent, "border-radius", "8px"),
                ]),
                ThemeShell::default(),
                None
            ),
            None
        );
        assert_eq!(
            derive_layout(
                &props(&[(Panel::Guilds, "margin-right", "10%")]),
                ThemeShell::default(),
                None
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
            None,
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
            None,
        )
        .expect("a gap makes a layout");
        assert_eq!(none.gap, 6.);
        assert_eq!(none.border_width, 0.);
        assert_eq!(none.border_color, None);
        assert!(!none.rail_full_height);
    }
}
