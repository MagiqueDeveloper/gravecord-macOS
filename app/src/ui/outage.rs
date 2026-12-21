//! A server in an outage (`GUILD_UNAVAILABLE`, GuildAvailabilityStore 919638): module 408593's "Unavailable" screen
//! takes the place of the chat (`uV`, stylesheet 888904) and module 846930's placeholder that of the channel list
//! (stylesheet 196318). The rail's badge is [`super::unread_dms::render_rail_unavailable_badge`].

use super::{Root, color, icon, settings, theme_layout};
use dc_state::Id;
use gpui::{Animation, AnimationExt as _, AnyElement, FontWeight, div, prelude::*, px};
use std::time::Duration;

/// `pulse_SeV6PM`: opacity .7 to 1 over 5s, `ease-in-out`, alternating.
const PULSE: Duration = Duration::from_secs(10);

enum Row {
    Category,
    /// A channel, its name this wide.
    Channel(f32),
    Spacer,
}

/// The rows of module 846930 in order.
const ROWS: [Row; 15] = [
    Row::Category,
    Row::Channel(100.),
    Row::Channel(74.),
    Row::Channel(100.),
    Row::Channel(70.),
    Row::Channel(112.),
    Row::Channel(175.),
    Row::Spacer,
    Row::Category,
    Row::Channel(100.),
    Row::Channel(74.),
    Row::Channel(100.),
    Row::Channel(70.),
    Row::Channel(112.),
    Row::Channel(56.),
];

impl Root {
    pub(super) fn guild_unavailable(&self, guild: Option<Id>) -> bool {
        guild.is_some_and(|guild| self.stores.unavailable_guilds.contains(&guild))
    }

    /// Module 408593 `uV`: the header bar with the text channel icon and "Unavailable" (`8LKchl`) over "Looks like
    /// we're having trouble connecting…" (`m9gRVN`, heading-lg/medium, `--text-strong`, 8px under) and "But no
    /// worries! Check back later to see if things smooth out." (`wC3j56`, body-md/normal), both 580 wide and centred on
    /// `--background-base-low`.
    pub(super) fn guild_unavailable_view(&self) -> AnyElement {
        div()
            .debug_selector(|| "guild-unavailable".to_owned())
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(49.))
                    .when(theme_layout().is_none(), |this| {
                        this.border_b_1()
                            .border_color(color("--border-subtle"))
                            .bg(settings::client_theme::header_bar_background())
                    })
                    .pl(px(15.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .child(icon("header_hash", 20., "--channels-default").flex_none())
                    .child(
                        div()
                            .ml(px(9.))
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::t("8LKchl")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .bg(color("--background-base-low"))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(580.))
                            .mb(px(8.))
                            .text_center()
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .child(dc_intl::t("m9gRVN")),
                    )
                    .child(
                        div()
                            .w(px(580.))
                            .text_center()
                            .text_size(px(16.))
                            .line_height(px(20.))
                            .text_color(color("--text-default"))
                            .child(dc_intl::t("wC3j56")),
                    ),
            )
            .into_any_element()
    }
}

/// Module 846930: `--background-mod-strong` bars in the shape of a channel list (a 77 by 16 category, 4px round; a 16px
/// round icon 8px in and a 16px tall name, 8px round; 18px under each), 16px from the top (104px under a banner) and 8px
/// from the sides, pulsing.
pub(super) fn channel_list_placeholder(banner: bool) -> AnyElement {
    let bar = || div().flex_none().h(px(16.)).bg(color("--background-mod-strong"));
    div()
        .debug_selector(|| "guild-unavailable-channels".to_owned())
        .flex_1()
        .min_h(px(0.))
        .overflow_hidden()
        .pt(px(if banner { 104. } else { 16. }))
        .pb(px(16.))
        .px(px(8.))
        .flex()
        .flex_col()
        .children(ROWS.iter().map(|row| match row {
            Row::Category => bar().w(px(77.)).rounded(px(4.)).mb(px(18.)),
            Row::Channel(width) => div()
                .flex_none()
                .flex()
                .items_center()
                .mb(px(18.))
                .child(bar().w(px(16.)).rounded(px(16.)).mx(px(8.)))
                .child(bar().w(px(*width)).rounded(px(8.))),
            Row::Spacer => div().flex_none().w(px(100.)).h(px(1.)).my(px(16.)),
        }))
        .with_animation(
            "guild-unavailable-pulse",
            Animation::new(PULSE).repeat(),
            |list, delta| {
                // There and back in one cycle, eased at both ends.
                let t = 1. - (2. * delta - 1.).abs();
                list.opacity(0.7 + 0.3 * t * t * (3. - 2. * t))
            },
        )
        .into_any_element()
}
