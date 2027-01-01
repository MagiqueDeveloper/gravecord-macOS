//! Message types in the list: the thread starter (`n$` in module 891522), the system lines of the table `ls` in module
//! 117096 (the shell `T.A` of module 888675: the icon in the 72px gutter, the text, the time), and the "used /command"
//! bar of a command reply (`nV`). What each type draws is decided in `dc_state::message_kinds`.

use super::{Root, color, header_time, icon};
use dc_state::Message;
use dc_state::message_kinds::{self, Line, LineAction, LineContext, LineIcon, Part};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, div, img, prelude::*, px, rgb,
};

/// Module 125858: the trophy after the winner's name.
const WINNER: (&str, &str) = (
    "system:leaderboard-winner",
    "https://cdn.discordapp.com/assets/content/8f5f221111fa3615d69d879043b508468a28555a8f79f1d8c2c72c02d341f6cd.png",
);

/// The hover group of a system message's row, for a theme that shows its time only under the pointer.
fn system_row_group(id: dc_state::Id) -> SharedString {
    SharedString::from(format!("system-row-{id}"))
}

/// The image behind an icon that the official draws as a CSS background (the `n(...)` asset modules), as the cache
/// key and the address.
fn icon_image(icon: LineIcon) -> Option<(&'static str, &'static str)> {
    Some(match icon {
        // Module 617184, also the join line's arrow.
        LineIcon::ArrowIn => ("inbox:join", super::dm::JOIN_ARROW),
        // Module 884797.
        LineIcon::ArrowOut => (
            "system:arrow-out",
            "https://discordapp.com/assets/53e42368b1409f1a.svg",
        ),
        // Module 290388.
        LineIcon::Warning => (
            "system:warning",
            "https://discordapp.com/assets/49dd33256719a93e.svg",
        ),
        // Module 222548.
        LineIcon::Discovery => (
            "system:discovery",
            "https://discordapp.com/assets/5c56b22c17556059.svg",
        ),
        _ => return None,
    })
}

/// Every image the system lines of these messages need, as (key, address).
pub(super) fn wanted(messages: &[Message]) -> Vec<(String, String)> {
    let mut images = Vec::new();
    for message in messages {
        // Both AutoMod card types share the official header and hover avatar.
        if let Some(embed) = message_kinds::automod_embed(message) {
            if embed.kind == "auto_moderation_message" {
                images.push(super::avatar_source(&message.author));
            }
            images
                .extend(super::automod_alert::AVATARS.map(|url| (url.to_owned(), url.to_owned())));
            continue;
        }
        if message_kinds::presentation(message) != message_kinds::Presentation::System {
            continue;
        }
        if let Some(line) = message_kinds::system_line(message, &LineContext::default()) {
            let winner = line.parts.contains(&Part::Winner).then_some(WINNER);
            images.extend(
                icon_image(line.icon)
                    .into_iter()
                    .chain(winner)
                    .map(|(key, url)| (key.to_owned(), url.to_owned())),
            );
        }
    }
    images
}

impl Root {
    /// Search results can be in a different thread or DM from the one in view.
    fn line_context(&self, channel: dc_state::Id) -> LineContext {
        let guild = self.stores.guild_of_channel(channel);
        let thread = guild.and_then(|guild| guild.threads.iter().find(|t| t.id == channel));
        let in_forum_post = thread.is_some_and(|thread| {
            guild.is_some_and(|guild| {
                guild
                    .channels
                    .iter()
                    .any(|c| c.id == thread.parent_id && c.is_forum())
            })
        });
        LineContext {
            guild_name: guild.map(|guild| guild.name.clone()),
            in_thread: thread.is_some(),
            in_group_dm: guild.is_none()
                && self
                    .stores
                    .private_channels
                    .iter()
                    .any(|dm| dm.id == channel && dm.kind == 3),
            in_forum_post,
            me: self.stores.current_user.as_ref().map_or(0, |user| user.id),
            hub_users: Vec::new(),
        }
    }

    /// The people a Server Hub message names, as far as they are known.
    pub(super) fn hub_message_users(&self, message: &Message) -> Vec<dc_state::User> {
        let data = message.extra.guild_space.as_ref();
        data.map(|data| data.users())
            .into_iter()
            .flatten()
            .filter_map(|id| self.stores.users.get(&id).cloned())
            .collect()
    }

    /// The message a thread starter stands for: the one it references, as the server embedded it, else one already
    /// loaded in the parent channel.
    pub(super) fn starter_target(&self, starter: &Message) -> Option<Message> {
        if let Some(referenced) = &starter.referenced {
            return Some((**referenced).clone());
        }
        let (channel, id) = (starter.reference_channel_id?, starter.reference_id?);
        self.stores
            .messages
            .get(&channel)?
            .iter()
            .find(|known| known.id == id)
            .cloned()
    }

    /// `n$` without a loaded message: the thread icon with "Sorry, we couldn't load the first message in this thread",
    /// or "Original message was deleted" when the server said the message is gone.
    pub(super) fn starter_missing_line(&self, starter: &Message) -> AnyElement {
        // `mE3KJN` when the reference is deleted, else `OCs36J`.
        let text = if starter.extra.reference_deleted {
            dc_intl::t!("mE3KJN")
        } else {
            dc_intl::t!("OCs36J")
        };
        div()
            .relative()
            .py(px(2.))
            .flex()
            .items_start()
            .line_height(px(22.))
            .text_color(color("--channels-default"))
            .child(
                div()
                    .absolute()
                    .left(px(-72.))
                    .top(px(2.))
                    .w(px(72.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("system_thread", 18., "--channels-default")),
            )
            .child(div().min_w_0().child(text))
            .into_any_element()
    }

    /// The gutter icon of a system line.
    fn line_icon(&self, line_icon: LineIcon) -> AnyElement {
        // Modules 175476/130158 use distinct SVGs with these fixed fills; CSS scales both from 18 to 16px.
        match line_icon {
            LineIcon::Call => {
                return svg_in("system_call", 16., rgb(0x3ba55c));
            }
            LineIcon::CallMissed => {
                return svg_in("system_call_missed", 16., rgb(0x99aab5));
            }
            _ => {}
        }
        if let Some((key, _)) = icon_image(line_icon) {
            return div()
                .size(px(16.))
                .flex_none()
                .children(
                    self.images
                        .get(key)
                        .cloned()
                        .map(|image| img(image).size(px(16.))),
                )
                .into_any_element();
        }
        match line_icon {
            LineIcon::Pencil => icon("system_pencil", 16., "--channels-default").into_any_element(),
            LineIcon::Pin => icon("system_pinned", 18., "--channels-default").into_any_element(),
            LineIcon::Thread => icon("system_thread", 18., "--channels-default").into_any_element(),
            // `StageIcon` md; a started stage is `GREEN_360`.
            LineIcon::StageStart => svg_in("system_stage", 24., rgb(0x23a55a)),
            LineIcon::Stage => icon("system_stage", 24., "--text-muted").into_any_element(),
            LineIcon::Hand => icon("system_hand", 24., "--text-muted").into_any_element(),
            LineIcon::SpeakerArrow => {
                icon("system_mic_arrow", 24., "--text-muted").into_any_element()
            }
            LineIcon::Ticket => icon("system_ticket", 16., "--channels-default").into_any_element(),
            LineIcon::Refresh => {
                icon("system_refresh", 18., "--status-positive").into_any_element()
            }
            LineIcon::Voice => icon("system_voice", 24., "--status-positive").into_any_element(),
            LineIcon::GameController => {
                icon("system_game_controller", 18., "--channels-default").into_any_element()
            }
            LineIcon::Polls => icon("system_polls", 16., "--channels-default").into_any_element(),
            LineIcon::Trophy => icon("inventory_trophy", 18., "--icon-muted").into_any_element(),
            LineIcon::Music => icon("activity_music", 16., "--interactive-icon-default").into_any_element(),
            LineIcon::Paintbrush => {
                icon("system_paintbrush", 16., "--interactive-icon-default").into_any_element()
            }
            // `BoostGemIcon` in `GUILD_BOOSTING_PINK`, 16px.
            LineIcon::Boost => svg_in("system_boost_gem", 16., rgb(0xff73fa)),
            _ => div().into_any_element(),
        }
    }

    /// A system line from the table, or `None` when the official handler draws nothing for this message.
    pub(super) fn kind_line(
        &self,
        message: &Message,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let content_or = |fallback: String| -> String {
            let trimmed = message.content.trim();
            if trimmed.is_empty() {
                fallback
            } else {
                message.content.clone()
            }
        };
        let card = match message.kind {
            message_kinds::NITRO_NOTIFICATION => Some(self.premium_dm_card(
                format!("nitro-notification-{}", message.id),
                "bell",
                message.content.clone(),
                "nitro_wheel",
                dc_intl::t!("Y2WKTl"),
                |this, _, cx| this.open_purchase(false, cx),
                cx,
            )),
            message_kinds::PREMIUM_REFERRAL => Some(self.premium_dm_card(
                format!("premium-referral-{}", message.id),
                "gift",
                content_or(dc_intl::msg!("nitro.trial-from", name = self.guild_display_name(&message.author))),
                "gift",
                dc_intl::tr("Redeem Trial"),
                |this, _, cx| this.open_nitro(cx),
                cx,
            )),
            message_kinds::GIFTING_PROMPT => Some(self.premium_dm_card(
                format!("gifting-prompt-{}", message.id),
                "gift",
                content_or(dc_intl::tr("Celebrate with a Nitro gift!").to_owned()),
                "gift",
                dc_intl::tr("Send Gift"),
                |this, _, cx| this.open_purchase(true, cx),
                cx,
            )),
            message_kinds::PREMIUM_GROUP_INVITE => Some(self.premium_dm_card(
                format!("premium-group-invite-{}", message.id),
                "nitro_wheel",
                content_or(dc_intl::msg!("nitro.family-from", name = self.guild_display_name(&message.author))),
                "nitro_wheel",
                dc_intl::tr("View Plan"),
                |this, _, cx| this.open_nitro(cx),
                cx,
            )),
            _ => None,
        };
        if let Some(card) = card {
            return Some(card);
        }
        let context = LineContext {
            hub_users: self.hub_message_users(message),
            ..self.line_context(message.channel_id)
        };
        let line = message_kinds::system_line(message, &context)?;
        // `.mentioned` (524434): the warning tint with a 2px warning bar, as on an ordinary message that mentions
        // this account (the poll-result line names its author).
        let mentioned = self.mentions_me(message);
        Some(
            div()
                .child(
                    div()
                        .relative()
                        .group(system_row_group(message.id))
                        .when(mentioned, |this| match super::theme_mention_look() {
                            Some(look) => this
                                .rounded_r(px(4.))
                                .bg(gpui::rgba(look.background))
                                .children(super::theme_mention_mark(look)),
                            None => this
                                .bg(super::message_background(
                                    "--message-mentioned-background-default",
                                ))
                                .child(super::message_marker("--icon-feedback-warning", false)),
                        })
                        .pl(px(72.))
                        .pr(px(24.))
                        .py(px(2.))
                        .child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(4.))
                                .w(px(72.))
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(self.line_icon(line.icon)),
                        )
                        .child(self.line_text(message, &line, cx))
                        .children(if message.kind == message_kinds::POLL_RESULT {
                            self.poll_result_card(message, cx)
                        } else {
                            None
                        }),
                )
                .into_any_element(),
        )
    }

    /// NITRO_NOTIFICATION (48), PREMIUM_REFERRAL (35), GIFTING_PROMPT (50), and PREMIUM_GROUP_INVITE (64):
    /// bell/gift/nitro icon in the gutter and a DM card (`--background-mod-normal`, 8px corners, 16px inside) with
    /// the Nitro badge line and action button on the right.
    #[allow(clippy::too_many_arguments)]
    fn premium_dm_card(
        &self,
        id: String,
        gutter_icon: &'static str,
        headline: String,
        button_icon: &'static str,
        button_label: impl Into<SharedString>,
        on_click: impl Fn(&mut Self, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pink = "--premium-nitro-pink-light";
        let button_label: SharedString = button_label.into();
        let button = div()
            .id(SharedString::from(id))
            .flex_none()
            .h(px(32.))
            .px(px(16.))
            .rounded(px(8.))
            .bg(gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(color("--expressive-gradient-nitro-pink-start"), 0.),
                gpui::linear_color_stop(color("--expressive-gradient-nitro-pink-end"), 1.),
            ))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(14.))
            .line_height(px(16.))
            .font_weight(FontWeight(500.))
            .text_color(color("--white"))
            .child(icon(button_icon, 16., "--white"))
            .child(div().min_w_0().truncate().child(button_label))
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        let card = div()
            .flex_grow(1.)
            .flex()
            .items_center()
            .p(px(16.))
            .rounded(px(8.))
            .bg(color("--background-mod-normal"))
            .text_color(color("--text-strong"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .child(headline),
                    )
                    .child(
                        div()
                            .mt(px(2.))
                            .flex()
                            .items_center()
                            .child(icon("nitro_wheel", 12., pink))
                            .child(
                                div()
                                    .ml(px(4.))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color(pink))
                                    .child(dc_intl::t!("BMw+7I")),
                            ),
                    ),
            )
            .child(div().ml(px(24.)).pt(px(2.)).child(button));
        div()
            .relative()
            .pl(px(72.))
            .pr(px(24.))
            .py(px(2.))
            .child(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(4.))
                    .w(px(72.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(gutter_icon, 16., pink)),
            )
            .child(div().pt(px(12.)).child(card))
            .into_any_element()
    }

    /// The text of a line: words that wrap, names that open the profile, then the time (`T.A`'s timestamp) and the
    /// trailing action.
    fn line_text(&self, message: &Message, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let times = super::theme_timestamps();
        let mut pieces: Vec<AnyElement> = Vec::new();
        let words = |text: &str, strong: bool| -> Vec<AnyElement> {
            text.split_inclusive(' ')
                .map(|word| {
                    super::dm::line_word(word.to_owned())
                        .when(strong, |this| {
                            this.font_weight(FontWeight(500.))
                                .text_color(color("--interactive-text-active"))
                        })
                        .into_any_element()
                })
                .collect()
        };
        for (index, part) in line.parts.iter().enumerate() {
            match part {
                Part::Text(text) => pieces.extend(words(text, false)),
                Part::Bold(text) | Part::Name(text) => pieces.extend(words(text, true)),
                Part::Link(text) => {
                    let link_text = text.clone();
                    let channel = message.channel_id;
                    let is_voice_session = message.kind == message_kinds::VOICE_SESSION;
                    pieces.push(
                        div()
                            .id(SharedString::from(format!(
                                "system-link-{}-{index}",
                                message.id
                            )))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-link"))
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .child(text.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if link_text.eq_ignore_ascii_case("help center") {
                                    this.follow_link(
                                        "https://support.discord.com",
                                        &link_text,
                                        cx,
                                    );
                                } else if let Some(guild) = this.guild_of_channel(channel) {
                                    if is_voice_session {
                                        this.join_voice(guild, channel, cx);
                                    } else {
                                        this.select(guild, Some(channel));
                                        cx.notify();
                                    }
                                } else {
                                    this.select_home(Some(channel));
                                    cx.notify();
                                }
                            }))
                            .into_any_element(),
                    );
                }
                Part::Winner => pieces.push(
                    div()
                        .ml(px(4.))
                        .mt(px(4.))
                        .size(px(16.))
                        .flex_none()
                        .children(
                            self.images
                                .get(WINNER.0)
                                .cloned()
                                .map(|image| img(image).size(px(16.))),
                        )
                        .into_any_element(),
                ),
                Part::User(user) => pieces.push(self.system_username(
                    format!("system-{}-{index}", message.id),
                    user,
                    cx,
                )),
            }
        }
        // 4wLp25, geP3rU, AI1ZZr: the group's name and icon lines end with an inline "Edit Group" link (`$link`) that
        // opens the group's edit modal; it follows the sentence's full stop and a space.
        if line.action == Some(LineAction::EditGroup) {
            let channel = message.channel_id;
            pieces.push(
                div()
                    .id(SharedString::from(format!(
                        "system-edit-group-{}",
                        message.id
                    )))
                    .ml(px(4.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-link"))
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(dc_intl::t!("5Q9+/L"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_group_edit(channel, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        div()
            .py(px(2.))
            .flex()
            .flex_wrap()
            .items_start()
            .line_height(px(22.))
            .text_color(color("--channels-default"))
            .children(pieces)
            // Module 888675 renders `[children, timestamp]` and the action is one of the children: the link comes
            // before the time. Module 117096: a call line is joinable while its call is active and this account is
            // not in it.
            .children(
                line.action
                    .filter(|action| *action == LineAction::JoinCall)
                    .filter(|_| {
                        self.stores
                            .calls
                            .is_call_active(message.channel_id, Some(message.id))
                            && !self.dm_call_in(Some(message.channel_id))
                    })
                    .map(|_| {
                        let channel = message.channel_id;
                        // `T.A.Action`: an em dash and the link (`oa9mvZ`), 3px in.
                        div().ml(px(3.)).flex().child("\u{2014}").child(
                            div()
                                .id(SharedString::from(format!("system-action-{}", message.id)))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .cursor_pointer()
                                .hover(|style| style.underline())
                                .child(dc_intl::t!("oa9mvZ"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.join_dm_call(channel, false, cx);
                                })),
                        )
                    }),
            )
            .children(match line.action {
                Some(LineAction::ServerHub(text)) => {
                    let channel = message.channel_id;
                    Some(
                        div().ml(px(3.)).flex().child("\u{2014}").child(
                            div()
                                .id(SharedString::from(format!("system-hub-{}", message.id)))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .cursor_pointer()
                                .hover(|style| style.underline())
                                .child(text)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(guild) = this.guild_of_channel(channel) {
                                        this.open_server_hub(guild, cx);
                                    }
                                })),
                        ),
                    )
                }
                _ => None,
            })
            .child(
                div()
                    .ml(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight(500.))
                    .when_some(times.timestamp_color, |this, tint| this.text_color(gpui::rgba(tint)))
                    .when(times.timestamps_on_hover, |this| {
                        this.opacity(0.)
                            .group_hover(system_row_group(message.id), |style| style.opacity(1.))
                    })
                    .child(header_time(message.local_time(), dc_state::local_time::local_now())),
            )
            .into_any_element()
    }

    /// `nV`: the bar above a command's reply, the avatar (or slash badge in compact/blocked/ignored) and
    /// "{user} used {command}" (`rg7U+C`, `et`, `commandHook` of module 267508).
    pub(super) fn interaction_bar(
        &self,
        message: &Message,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (name, user) = message.extra.interaction.as_ref()?;
        if name.is_empty() {
            return None;
        }
        let avatar = self.images.get(&self.guild_avatar_source(user).0).cloned();
        let (margin_left, spine_left, spine_width) = self.reply_spine_geometry(compact);
        let lead: AnyElement = if self.interaction_avatar_hidden(message, user.id, compact) {
            command_slash_badge()
        } else {
            self.profile_trigger(
                format!("interaction-avatar-{}", message.id),
                user.id,
                div()
                    .size(px(16.))
                    .flex_none()
                    .children(avatar.map(|image| img(image).size(px(16.)).rounded_full())),
                cx,
            )
        };
        Some(
            div()
                .relative()
                .ml(px(margin_left))
                .mb(px(4.))
                .h(px(18.))
                .flex()
                .items_center()
                .text_size(px(14.))
                .line_height(px(18.))
                .child(
                    div()
                        .absolute()
                        .left(px(spine_left))
                        .top(px(8.))
                        .w(px(spine_width))
                        .h(px(12.))
                        .border_l_2()
                        .border_t_2()
                        .rounded_tl(px(6.))
                        .border_color(color("--spine-default")),
                )
                .child(lead)
                .children(self.interaction_words(message, name, user, cx))
                .into_any_element(),
        )
    }
}

/// `et` in module 267508: `replyBadge_2i8Bfm` (16px `--background-base-lowest` disc) holding `ee`
/// (`commandIcon_2i8Bfm`: 5x9 slash path in `--text-default`), drawn in compact mode or for a blocked/ignored user.
fn command_slash_badge() -> AnyElement {
    let tint = color("--text-default");
    div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    // `viewBox="0 0 6 10"` path `M4.61241 0L6 0.845294L1.38759 10L0 9.15471L4.61241 0Z"`.
                    let sx = f32::from(bounds.size.width) / 6.;
                    let sy = f32::from(bounds.size.height) / 10.;
                    let pt = |x: f32, y: f32| {
                        gpui::point(bounds.origin.x + px(x * sx), bounds.origin.y + px(y * sy))
                    };
                    let mut path = gpui::PathBuilder::fill();
                    path.move_to(pt(4.61241, 0.));
                    path.line_to(pt(6., 0.845294));
                    path.line_to(pt(1.38759, 10.));
                    path.line_to(pt(0., 9.15471));
                    path.close();
                    if let Ok(built) = path.build() {
                        window.paint_path(built, tint);
                    }
                },
            )
            .w(px(5.))
            .h(px(9.)),
        )
        .into_any_element()
}

impl Root {
    /// Clickable username in a system message: role-coloured (else `--interactive-text-active`), medium weight,
    /// hover underline, left-click profile popout, and right-click user context menu.
    pub(super) fn system_username(
        &self,
        key: String,
        user: &dc_state::User,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.system_username_in(key, self.guild, user, cx)
    }

    pub(super) fn system_username_in(
        &self,
        key: String,
        guild_id: Option<dc_state::Id>,
        user: &dc_state::User,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = self.guild_display_name_in(guild_id, user);
        self.profile_trigger(
            key.clone(),
            user.id,
            div()
                .id(SharedString::from(format!("system-user-{key}")))
                .font_weight(FontWeight(500.))
                .text_color(self.guild_author_color_for(
                    guild_id,
                    user.id,
                    "--interactive-text-active",
                ))
                .hover(|style| style.underline())
                .child(self.role_named_in(guild_id, user, name)),
            cx,
        )
    }

    /// `et`: whether the bar has the slash badge in place of the picture of `user`. A launched activity's line keeps the
    /// picture in the compact view.
    pub(super) fn interaction_avatar_hidden(
        &self,
        message: &Message,
        user: dc_state::Id,
        compact: bool,
    ) -> bool {
        (compact && !message.extra.activity_instance)
            || self.is_blocked(user)
            || self.stores.is_ignored(user)
    }

    /// The words of the bar: "{user} used {command}". For an activity another command than the entry point launched,
    /// "{user} started an activity", whose last word opens the shelf in a channel this account can start one in.
    pub(super) fn interaction_message(&self, message: &Message) -> &'static str {
        let entry_point = Some(dc_state::message_kinds::COMMAND_TYPE_PRIMARY_ENTRY_POINT);
        if !message.extra.activity_instance || message.extra.interaction_command_type == entry_point
        {
            "rg7U+C"
        } else if self.activity_startable(message.channel_id) {
            "kfV8WM"
        } else {
            "6FeSyT"
        }
    }

    /// The runs of the bar's words: the name (`userHook`), the command (`commandHook`) or the word that opens the shelf
    /// (`activityHook`), and the text between them, each 4px after a space.
    fn interaction_words(
        &self,
        message: &Message,
        command: &str,
        user: &dc_state::User,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let message_id = message.id;
        let channel_id = message.channel_id;
        let runs = dc_intl::format_runs(
            self.interaction_message(message),
            &[
                ("userHook", dc_intl::Arg::from("user")),
                ("commandHook", dc_intl::Arg::from("command")),
                ("activityHook", dc_intl::Arg::from("activity")),
            ],
        );
        let mut gap = true;
        let mut out = Vec::new();
        for (text, tag) in runs {
            let piece = div().flex_none();
            match tag.as_deref() {
                Some("userHook") => out.push(
                    self.mention_trigger(
                        format!("interaction-user-{message_id}"),
                        user.id,
                        piece
                            .id(SharedString::from(format!(
                                "interaction-name-{message_id}"
                            )))
                            .when(gap, |this| this.ml(px(4.)))
                            .opacity(0.64)
                            .font_weight(FontWeight(500.))
                            .text_color(self.guild_author_color(user.id, "--text-strong"))
                            .hover(|style| style.underline())
                            .child(self.role_named(user, self.guild_display_name(user))),
                        false,
                        self.channel,
                        cx,
                    ),
                ),
                Some("activityHook") => out.push(
                    piece
                        .id(SharedString::from(format!("activity-shelf-{message_id}")))
                        .when(gap, |this| this.ml(px(4.)))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-link"))
                        .cursor_pointer()
                        .hover(|style| style.underline())
                        .child(dc_intl::t("YTgRvn"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_activity_shelf(window, cx);
                        }))
                        .into_any_element(),
                ),
                Some("commandHook") => match super::command_popout::trigger_kind(message) {
                    super::command_popout::CommandTriggerKind::DataPopout => {
                        let key = SharedString::from(format!("command-trigger-{message_id}"));
                        let group_name = SharedString::from(format!("command-pill-{message_id}"));
                        let anchors = self.tip_anchors.clone();
                        let stored = key.clone();
                        let lookup = key.clone();
                        out.push(
                            piece
                                .id(key)
                                .relative()
                                .group(group_name.clone())
                                .when(gap, |this| this.ml(px(4.)))
                                .flex()
                                .items_center()
                                .px(px(2.))
                                .rounded(px(3.))
                                .bg(color("--mention-background"))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .cursor_pointer()
                                .hover(|style| {
                                    style
                                        .bg(color("--brand-500"))
                                        .text_color(color("--white"))
                                })
                                .child(
                                    gpui::svg()
                                        .path("icons/menu_apps.svg")
                                        .size(px(10.))
                                        .mr(px(3.))
                                        .flex_none()
                                        .text_color(color("--text-link"))
                                        .group_hover(group_name, |style| {
                                            style.text_color(color("--white"))
                                        }),
                                )
                                .child(SharedString::from(command.to_owned()))
                                .child(
                                    gpui::canvas(
                                        move |bounds, _, _| {
                                            anchors.borrow_mut().insert(stored.clone(), bounds);
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let anchor = this.tip_anchors.borrow().get(&lookup).copied();
                                    if let Some(anchor) = anchor {
                                        this.open_command_popout(channel_id, message_id, anchor, cx);
                                    }
                                }))
                                .into_any_element(),
                        );
                    }
                    super::command_popout::CommandTriggerKind::PrimaryEntryPoint => {
                        let group_name = SharedString::from(format!("command-pill-{message_id}"));
                        let label = super::command_popout::format_entry_point_name(command);
                        out.push(
                            piece
                                .id(SharedString::from(format!("command-entry-{message_id}")))
                                .group(group_name.clone())
                                .when(gap, |this| this.ml(px(4.)))
                                .flex()
                                .items_center()
                                .px(px(2.))
                                .rounded(px(3.))
                                .bg(color("--mention-background"))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .cursor_pointer()
                                .hover(|style| {
                                    style
                                        .bg(color("--brand-500"))
                                        .text_color(color("--white"))
                                })
                                .child(
                                    gpui::svg()
                                        .path("icons/menu_apps.svg")
                                        .size(px(10.))
                                        .mr(px(3.))
                                        .flex_none()
                                        .text_color(color("--text-link"))
                                        .group_hover(group_name, |style| {
                                            style.text_color(color("--white"))
                                        }),
                                )
                                .child(SharedString::from(label))
                                .into_any_element(),
                        );
                    }
                    super::command_popout::CommandTriggerKind::Plain => {
                        // `.commandName_2i8Bfm` (module 267508 `!(0, j.V)(l)`): context-menu commands are not clickable.
                        out.push(
                            piece
                                .when(gap, |this| this.ml(px(4.)))
                                .opacity(0.64)
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-link"))
                                .child(SharedString::from(command.to_owned()))
                                .into_any_element(),
                        );
                    }
                },
                _ => {
                    let words = text.trim();
                    if !words.is_empty() {
                        out.push(
                            piece
                                .when(gap || text.starts_with(' '), |this| this.ml(px(4.)))
                                .text_color(color("--text-default"))
                                .child(words.to_owned())
                                .into_any_element(),
                        );
                    }
                    gap = text.ends_with(' ');
                    continue;
                }
            }
            gap = false;
        }
        out
    }
}

/// An icon in a fixed colour (the module passes `color` as a raw value).
fn svg_in(name: &str, size: f32, tint: gpui::Rgba) -> AnyElement {
    gpui::svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(tint)
        .into_any_element()
}

/// Capture harness: messages of kinds the fixture server has none of, put into the open channel in memory only (nothing
/// is sent anywhere).
#[cfg(feature = "capture")]
impl Root {
    pub(crate) fn script_messages(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        use serde_json::json;
        if words == ["update-history"] {
            let Some((channel, message)) = self.channel.and_then(|channel| {
                self.stores
                    .messages
                    .get(&channel)?
                    .iter()
                    .find(|message| message.content.starts_with("History fixture 20\n"))
                    .map(|message| (channel, message.id))
            }) else {
                return "messages: no history fixture".into();
            };
            self.update(crate::net::Update::Dispatch {
                name: "MESSAGE_UPDATE".into(),
                data: json!({"id": message.to_string(), "channel_id": channel.to_string(),
                    "embeds": [{"type": "rich", "title": "Delayed preview",
                        "image": {"url": "https://cdn.discordapp.com/embed/avatars/1.png", "width": 320, "height": 320}}]}),
            }, cx);
            return "messages: history preview updated locally".into();
        }
        // `messages unload`: the open channel back to its first load (no messages, a window that is not ready), as
        // it is between READY and the first page, so the loading placeholders show (`chat_skeleton.rs`).
        if words == ["unload"] {
            let Some(channel) = self.channel else {
                return "messages: no channel is open".to_owned();
            };
            self.stores.messages.remove(&channel);
            self.stores.windows.remove(&channel);
            self.rebuild_rows();
            cx.notify();
            return format!("messages: channel unloaded ({} rows)", self.rows.len());
        }
        // `messages spam-redaction`: the account in treatment 1 of `2021-12_inferno_spam_redaction`.
        if words == ["spam-redaction"] {
            self.stores
                .experiments
                .force_legacy(super::blocked::SPAM_REDACTION, 1);
            self.rebuild_rows();
            cx.notify();
            return "messages: spam redaction on".into();
        }
        if let ["command-popout", rest @ ..] = words
            && !rest.is_empty()
        {
            if rest == ["close"] {
                self.close_command_popout(cx);
                return "messages: command popout closed".into();
            }
            if let ["theme", name] = rest {
                let theme = match *name {
                    "light" => super::Theme::Light,
                    "dark" => super::Theme::Dark,
                    "midnight" => super::Theme::Midnight,
                    _ => super::Theme::Darker,
                };
                super::set_theme(theme);
                cx.notify();
                return format!("messages: theme set to {name}");
            }
            let target = rest.join(" ");
            let Some(channel) = self.channel else {
                return "messages: no channel is open".into();
            };
            let found = self
                .stores
                .messages
                .get(&channel)
                .and_then(|list| {
                    list.iter().rev().find(|message| {
                        message
                            .extra
                            .interaction
                            .as_ref()
                            .is_some_and(|(name, _)| name == &target)
                    })
                })
                .map(|message| message.id);
            let Some(message_id) = found else {
                return format!("messages: no command `{target}` in channel");
            };
            let key = SharedString::from(format!("command-trigger-{message_id}"));
            let Some(anchor) = self.tip_anchors.borrow().get(&key).copied() else {
                return format!("messages: trigger `{target}` not yet laid out");
            };
            self.open_command_popout(channel, message_id, anchor, cx);
            return format!("messages: opened command popout `{target}`");
        }
        let ["demo", set] = words else {
            return "messages: usage `messages demo <system|starter|command|content>`".to_owned();
        };
        let Some(channel) = self.channel else {
            return "messages: no channel is open".to_owned();
        };
        if *set == "typing" || *set == "typing-off" {
            // One or two people typing in the open channel: `typing` starts it (the notice runs out after ten
            // seconds, as it does on the wire), `typing-off` ends it.
            if *set == "typing-off" {
                self.stores.typing.remove(&channel);
            } else {
                for (id, name) in [(900_u64, "ada"), (901, "grace")] {
                    if let Some(user) =
                        dc_state::User::from_value(&json!({"id": id.to_string(), "username": name}))
                    {
                        self.stores.users.insert(user.id, user);
                    }
                    self.stores.dispatch(
                        "TYPING_START",
                        &json!({"channel_id": channel.to_string(), "user_id": id.to_string()}),
                    );
                }
            }
            cx.notify();
            return format!("messages: typing {set} in {channel}");
        }
        if *set == "unread" {
            // Every text channel but the open one gets a newer message than its ack, so its row reads unread.
            let newest = ((chrono::Utc::now().timestamp_millis() - 1_420_070_400_000) as u64) << 22;
            let others: Vec<dc_state::Id> = self
                .current_guild()
                .map(|guild| {
                    guild
                        .channels
                        .iter()
                        .filter(|one| one.kind == dc_state::ChannelKind::Text)
                        .map(|one| one.id)
                        .collect()
                })
                .unwrap_or_default();
            for one in &others {
                self.stores.read_states.ack_local(*one, 1, false);
                self.stores
                    .read_states
                    .message_created(*one, newest, None, false);
            }
            cx.notify();
            return format!("messages: {} channels read as unread", others.len());
        }
        let author = |id: u64, name: &str| json!({"id": id.to_string(), "username": name});
        let now = chrono::Utc::now();
        let base = ((now.timestamp_millis() - 1_420_070_400_000) as u64) << 22;
        let mut made: Vec<serde_json::Value> = Vec::new();
        let mut push = |kind: u64, content: &str, extra: serde_json::Value| {
            let n = made.len() as u64;
            let mut value = json!({
                "id": (base + n + 1).to_string(),
                "channel_id": channel.to_string(),
                "type": kind,
                "content": content,
                "timestamp": (now - chrono::Duration::seconds(300 - n as i64))
                    .to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
                "author": author(900, "ada"),
            });
            for (key, field) in extra.as_object().into_iter().flatten() {
                value[key] = field.clone();
            }
            made.push(value);
        };
        match *set {
            // Launched activities: ended, running, running with what it tells of, and this session's own. Of
            // `activities-refused` none can be joined: the channel is the server's AFK channel.
            "activities" | "activities-refused" => {
                let me = self.stores.current_user.as_ref().map_or(0, |user| user.id);
                let session = self.stores.session_id.clone().unwrap_or_default();
                let guild = self.guild;
                // Nothing is asked of the server: its refusal would end this session's own activity.
                let (nowhere, _) = crate::net::request_channel();
                let requests = std::mem::replace(&mut self.requests, nowhere);
                let mut launched = |app: u64, name: &str, users: &[u64], activity: serde_json::Value| {
                    push(
                        20,
                        "",
                        json!({
                            "author": {"id": (app + 1).to_string(), "username": name, "bot": true},
                            "application_id": app.to_string(),
                            "application": {"id": app.to_string(), "name": name},
                            "activity_instance": {"id": format!("i-{app}")},
                            "interaction": {
                                "id": "8", "type": 2, "name": "launch", "user": author(900, "ada")
                            },
                            "interaction_metadata": {"id": "8", "type": 2, "command_type": 4},
                        }),
                    );
                    self.activities.names.insert(app.to_string(), name.to_owned());
                    let people: Vec<_> = users
                        .iter()
                        .map(|user| json!({"user_id": user.to_string(), "session_id": session}))
                        .collect();
                    for user in users.iter().filter(|user| **user != me) {
                        let name = format!("player {}", user - 900);
                        if let Some(user) = dc_state::User::from_value(&author(*user, &name)) {
                            self.stores.users.insert(user.id, user);
                        }
                    }
                    if let Some(first) = users.first().filter(|_| activity.is_object()) {
                        self.stores.dispatch(
                            "PRESENCE_UPDATE",
                            &json!({
                                "user": {"id": first.to_string()}, "status": "online",
                                "guild_id": guild.map(|guild| guild.to_string()),
                                "activities": [activity],
                            }),
                        );
                    }
                    let event = json!({
                        "application_id": app.to_string(), "launch_id": format!("L-{app}"),
                        "location": {
                            "id": format!("loc-{app}"), "channel_id": channel.to_string(),
                            "guild_id": guild.map(|guild| guild.to_string()),
                        },
                        "participants": people,
                    });
                    self.activity_dispatched("EMBEDDED_ACTIVITY_UPDATE_V2", &event, cx);
                };
                let start = now.timestamp_millis() - 754_000;
                launched(8801, "Garden Chess", &[], json!(null));
                launched(8803, "Card Table", &[901, 902, 903], json!(null));
                launched(
                    8805,
                    "Paper Racers",
                    &[911, 912, 913, 914, 915, 916, 917, 918],
                    json!({
                        "type": 0, "name": "Paper Racers", "application_id": "8805",
                        "details": "Lap 3 of 5 on the long way round the harbour",
                        "timestamps": {"start": start},
                    }),
                );
                launched(8807, "Quiet Quiz", &[me], json!(null));
                self.requests = requests;
                self.activities.text_stage_minimized = true;
                if let Some(guild) = guild.filter(|_| *set == "activities-refused") {
                    self.stores.afk_channels.insert(guild, channel);
                }
            }
            "calls" => {
                let me = self.stores.current_user.as_ref().map_or(0, |user| user.id);
                let ended = (now - chrono::Duration::seconds(10)).to_rfc3339();
                push(
                    3,
                    "",
                    json!({"call": {"participants": [me.to_string(), "900"], "ended_timestamp": ended}}),
                );
                push(
                    3,
                    "",
                    json!({"call": {"participants": ["900"], "ended_timestamp": ended}}),
                );
                push(3, "", json!({"call": {"participants": ["900"]}}));
            }
            "history" => {
                for index in 0..80 {
                    push(
                        0,
                        &format!(
                            "History fixture {index}\nReading position marker\nAnother line of fixture content"
                        ),
                        json!({}),
                    );
                }
            }
            "system" => {
                push(4, "general-two", json!({}));
                push(8, "", json!({}));
                push(9, "", json!({}));
                push(10, "", json!({}));
                push(11, "", json!({}));
                push(
                    12,
                    "Release notes #news",
                    json!({"message_reference": {"guild_id": "1", "channel_id": "2"}}),
                );
                push(14, "", json!({}));
                push(15, "", json!({}));
                push(16, "", json!({}));
                push(17, "", json!({}));
                push(27, "Friday show", json!({}));
                push(28, "Friday show", json!({}));
                push(29, "", json!({}));
                push(30, "", json!({}));
                push(31, "Friday show: part two", json!({}));
                push(
                    32,
                    "",
                    json!({"application": {"id": "5", "name": "Helper"}}),
                );
                push(
                    33,
                    "",
                    json!({"application": {"id": "5", "name": "Helper"}}),
                );
                push(
                    34,
                    "",
                    json!({"application": {"id": "5", "name": "Helper"}}),
                );
            }
            "system2" => {
                push(36, "", json!({}));
                push(37, "", json!({}));
                push(38, "", json!({}));
                push(39, "", json!({}));
                push(
                    44,
                    "",
                    json!({"purchase_notification": {"type": 0, "guild_product_purchase": {"listing_id": "1", "product_name": "Sticker pack"}}}),
                );
                push(
                    25,
                    "",
                    json!({"role_subscription_data": {"role_subscription_listing_id": "1", "tier_name": "Gold", "total_months_subscribed": 3, "is_renewal": false}}),
                );
                push(
                    51,
                    "",
                    json!({"application": {"id": "5", "name": "Some Game"}}),
                );
                push(52, "", json!({}));
                push(53, "", json!({}));
                push(54, "", json!({}));
                push(65, "", json!({}));
                push(
                    46,
                    "",
                    json!({"embeds": [{"type": "poll_result", "fields": [{"name": "poll_question_text", "value": "Which day for the stream?"}, {"name": "victor_answer_text", "value": "Friday"}, {"name": "total_votes", "value": "7"}]}]}),
                );
                // Types the official table draws nothing for: these four add no row.
                push(22, "", json!({}));
                push(40, "", json!({}));
                push(55, "", json!({}));
                push(63, "", json!({}));
                push(
                    0,
                    "the line above these four rows ends the system lines",
                    json!({}),
                );
            }
            "starter" => {
                // A starter whose message the server could not send, and one it said was deleted.
                push(
                    21,
                    "",
                    json!({"message_reference": {"channel_id": "1", "message_id": "2"}}),
                );
                push(
                    21,
                    "",
                    json!({"message_reference": {"channel_id": "1", "message_id": "3"}, "referenced_message": null}),
                );
            }
            "command" => {
                push(
                    20,
                    "pong",
                    json!({"interaction": {"id": "1", "type": 2, "name": "ping", "user": author(901, "grace")}, "author": author(902, "Helper")}),
                );
                push(
                    23,
                    "Translated: hello",
                    json!({"interaction": {"id": "2", "type": 3, "name": "Translate", "user": author(901, "grace")}, "author": author(902, "Helper")}),
                );
            }
            "command-popout" => {
                let bot = json!({"id": "902", "username": "Helper", "bot": true});
                for (id, name) in [(901_u64, "grace"), (903_u64, "ada")] {
                    if let Some(user) =
                        dc_state::User::from_value(&json!({"id": id.to_string(), "username": name}))
                    {
                        self.stores.users.insert(user.id, user);
                    }
                }
                if let Some(guild_id) = self.guild
                    && let Some(guild) = self.stores.guilds.iter_mut().find(|g| g.id == guild_id)
                {
                    guild.roles.insert(910, "mod-team".to_owned());
                }
                // 1) Loading state: no interaction_data yet; pre-mark requested so inert capture holds the spinner.
                push(
                    20,
                    "Fetching latest metrics...",
                    json!({
                        "author": bot,
                        "interaction": {"id": "10", "type": 2, "name": "status", "user": author(901, "grace")}
                    }),
                );
                let loading_id = base + 1;
                self.requested
                    .insert(super::command_popout::fetch_key(channel, loading_id));
                // 2) Simple command with no options.
                push(
                    20,
                    "Pong! 42ms",
                    json!({
                        "author": bot,
                        "interaction": {"id": "11", "type": 2, "name": "ping", "user": author(901, "grace")},
                        "interaction_data": {
                            "id": "101",
                            "name": "ping",
                            "type": 1,
                            "options": [],
                            "application_command": {"id": "101", "name": "ping", "options": []}
                        }
                    }),
                );
                // 3) Nested subcommand group + subcommand with several resolved options.
                push(
                    20,
                    "Efficiency report generated: 98.4% uptime over the last 7 days.",
                    json!({
                        "author": bot,
                        "interaction": {"id": "12", "type": 2, "name": "efficiency stats report", "user": author(901, "grace")},
                        "interaction_data": {
                            "id": "102",
                            "name": "efficiency",
                            "type": 1,
                            "options": [{
                                "type": 2,
                                "name": "stats",
                                "options": [{
                                    "type": 1,
                                    "name": "report",
                                    "options": [
                                        {"type": 3, "name": "mode", "value": "fast"},
                                        {"type": 6, "name": "user", "value": "903"},
                                        {"type": 7, "name": "channel", "value": channel.to_string()},
                                        {"type": 8, "name": "role", "value": "910"},
                                        {"type": 4, "name": "days", "value": 7},
                                        {"type": 5, "name": "detailed", "value": true},
                                        {"type": 11, "name": "log", "value": "55501"}
                                    ]
                                }]
                            }],
                            "application_command": {
                                "id": "102",
                                "name": "efficiency",
                                "options": [{
                                    "type": 2,
                                    "name": "stats",
                                    "options": [{
                                        "type": 1,
                                        "name": "report",
                                        "options": [
                                            {"type": 3, "name": "mode", "choices": [{"name": "Fast Mode", "value": "fast"}]},
                                            {"type": 6, "name": "user"},
                                            {"type": 7, "name": "channel"},
                                            {"type": 8, "name": "role"},
                                            {"type": 4, "name": "days"},
                                            {"type": 5, "name": "detailed"},
                                            {"type": 11, "name": "log"}
                                        ]
                                    }]
                                }]
                            }
                        }
                    }),
                );
                // 4) Context-menu command (type 23): non-clickable plain command name.
                push(
                    23,
                    "Translated: hello world",
                    json!({
                        "author": bot,
                        "interaction": {"id": "13", "type": 2, "name": "Translate", "user": author(901, "grace")}
                    }),
                );
            }
            "reactions" => {
                // A message with three pills, and the reactors a fetch would have brought for each.
                let pills = [
                    ("\u{1f602}", 5, vec!["ada", "grace", "linus"]),
                    ("\u{2764}\u{fe0f}", 2, vec!["ada", "grace"]),
                    ("\u{1f44d}", 1, vec!["ada"]),
                ];
                let reactions: Vec<_> = pills
                    .iter()
                    .map(|(name, count, _)| json!({"emoji": {"id": null, "name": name}, "count": count, "me": false}))
                    .collect();
                push(0, "Reactions fixture", json!({"reactions": reactions}));
                let message = base + 1;
                for (name, _, who) in &pills {
                    let users: Vec<_> = who
                        .iter()
                        .enumerate()
                        .map(|(index, one)| author(700 + index as u64, one))
                        .collect();
                    let key = format!("reactors3:{message}:{name}");
                    self.requested.insert(key.clone());
                    self.fetched.insert(key, json!(users));
                }
            }
            "stickers" => {
                // Eight messages of one animated sticker each (the pack the sticker picker opens on), a screenful of
                // animation at once.
                let ids = [
                    796140620111544330u64,
                    796140638093443092,
                    796140656941989888,
                    796140687639838730,
                    796140711719469097,
                    796140731256799242,
                    796140753143201873,
                    796140775896776765,
                ];
                for (n, id) in ids.iter().enumerate() {
                    push(
                        0,
                        "",
                        json!({"sticker_items": [{"id": id.to_string(), "name": format!("sticker {n}"), "format_type": 3}]}),
                    );
                }
            }
            "emoji" => {
                // Animated custom emoji in text. The picture comes from the file named by
                // `GRAVECORD_DEMO_EMOJI_FILE` (an animated WebP) instead of the network.
                push(
                    0,
                    "an animated emoji <a:demo:999000000000000001> in a line",
                    json!({}),
                );
                if let Some(bytes) = std::env::var_os("GRAVECORD_DEMO_EMOJI_FILE")
                    .and_then(|path| std::fs::read(path).ok())
                {
                    self.images.insert(
                        "custom-animated:999000000000000001".to_owned(),
                        std::sync::Arc::new(gpui::Image::from_bytes(
                            gpui::ImageFormat::Webp,
                            bytes,
                        )),
                    );
                    self.requested
                        .insert("custom-animated:999000000000000001".to_owned());
                }
            }
            "alt" => {
                // A spoiler in a line, and a picture whose sender wrote a description (shown by "Show image
                // descriptions"). The picture comes from `GRAVECORD_DEMO_EMOJI_FILE` instead of the network.
                push(0, "a line with ||a hidden spoiler|| inside", json!({}));
                push(
                    0,
                    "",
                    json!({"attachments": [{"id": "777001", "filename": "cat.png", "size": 1000,
                        "url": "https://cdn.example.invalid/cat.png", "proxy_url": "https://cdn.example.invalid/cat.png",
                        "content_type": "image/png", "width": 320, "height": 200,
                        "description": "A grey cat asleep on a windowsill in the morning sun"}]}),
                );
                // An animated upload: "Play animated GIFs" decides whether it moves.
                push(
                    0,
                    "",
                    json!({"attachments": [{"id": "777002", "filename": "anim.gif", "size": 1000,
                        "url": "https://cdn.example.invalid/anim.gif", "proxy_url": "https://cdn.example.invalid/anim.gif",
                        "content_type": "image/gif", "width": 160, "height": 100}]}),
                );
                if let Some(bytes) = std::env::var_os("GRAVECORD_DEMO_EMOJI_FILE")
                    .and_then(|path| std::fs::read(path).ok())
                {
                    for key in ["attachment:777001", "attachment:777002"] {
                        self.images.insert(
                            key.to_owned(),
                            std::sync::Arc::new(gpui::Image::from_bytes(
                                gpui::ImageFormat::Webp,
                                bytes.clone(),
                            )),
                        );
                    }
                }
            }
            "avatar" => {
                // Two messages from a user whose avatar hash is animated (`a_`) and one from a user whose is not. The
                // picture of the first comes from the file named by `GRAVECORD_DEMO_AVATAR_FILE` (an animated WebP)
                // instead of the network, under the keys of the files drawn at 64 and 128 pixels.
                let animated = json!({"id": "777", "username": "mover", "avatar": "a_demo"});
                push(0, "my avatar plays on hover", json!({"author": animated}));
                push(0, "and again", json!({"author": animated}));
                if let Some(bytes) = std::env::var_os("GRAVECORD_DEMO_AVATAR_FILE")
                    .and_then(|path| std::fs::read(path).ok())
                {
                    let image = std::sync::Arc::new(gpui::Image::from_bytes(
                        gpui::ImageFormat::Webp,
                        bytes,
                    ));
                    self.images
                        .insert("avatar:777:a_demo".to_owned(), image.clone());
                    self.requested.insert("avatar:777:a_demo".to_owned());
                    for side in [64, 128] {
                        let key = format!(
                            "avatar-live:https://cdn.discordapp.com/avatars/777/a_demo:{side}"
                        );
                        self.images.insert(key.clone(), image.clone());
                        self.requested.insert(key);
                    }
                }
            }
            "command-feedback" => {
                // A deferred reply (the loading flag) and a private reply.
                let bot = json!({"id": "902", "username": "Helper", "bot": true});
                push(
                    20,
                    "",
                    json!({"author": bot, "flags": 128, "interaction": {"id": "1", "type": 2, "name": "ping", "user": author(901, "grace")}}),
                );
                push(
                    20,
                    "Only the person who ran it sees this",
                    json!({"author": bot, "flags": 64, "interaction": {"id": "2", "type": 2, "name": "secret", "user": author(901, "grace")}}),
                );
            }
            "components" => {
                // A bot's message under each control: every button style, the five selects, and a disabled row.
                let bot = json!({"id": "902", "username": "Helper", "bot": true});
                let button = |style: u64, label: &str, id: &str| json!({"type": 2, "style": style, "label": label, "custom_id": id});
                push(
                    0,
                    "Pick one of these",
                    json!({"author": bot, "application_id": "902", "components": [
                        {"type": 1, "components": [
                            button(1, "Primary", "p"),
                            button(2, "Secondary", "s"),
                            button(3, "Success", "g"),
                            button(4, "Danger", "d"),
                            {"type": 2, "style": 5, "label": "Open the docs", "url": "https://discord.com/developers/docs"},
                            {"type": 2, "style": 1, "label": "Disabled", "custom_id": "x", "disabled": true},
                            {"type": 2, "style": 2, "emoji": {"name": "\u{1f44d}"}, "custom_id": "e"}
                        ]}
                    ]}),
                );
                push(
                    0,
                    "A string select, a multi select",
                    json!({"author": bot, "application_id": "902", "components": [
                        {"type": 1, "components": [{"type": 3, "custom_id": "one", "placeholder": "Choose a color", "options": [
                            {"label": "Red", "value": "r", "description": "The warm one"},
                            {"label": "Green", "value": "g"},
                            {"label": "Blue", "value": "b", "default": true}
                        ]}]},
                        {"type": 1, "components": [{"type": 3, "custom_id": "many", "min_values": 1, "max_values": 3, "options": [
                            {"label": "Alpha", "value": "a", "default": true},
                            {"label": "Beta", "value": "b", "default": true},
                            {"label": "Gamma", "value": "c"}
                        ]}]}
                    ]}),
                );
                push(
                    0,
                    "Entity selects",
                    json!({"author": bot, "application_id": "902", "components": [
                        {"type": 1, "components": [{"type": 5, "custom_id": "u", "placeholder": "Select a user"}]},
                        {"type": 1, "components": [{"type": 6, "custom_id": "r", "placeholder": "Select a role"}]},
                        {"type": 1, "components": [{"type": 8, "custom_id": "c", "placeholder": "Select a channel", "channel_types": [0]}]},
                        {"type": 1, "components": [{"type": 7, "custom_id": "m", "disabled": true, "placeholder": "Disabled mentionable"}]}
                    ]}),
                );
            }
            "components-v2" => {
                // The newer layout: a container with an accent, a section with a thumbnail, text, a separator, a
                // gallery and a file, then loose buttons.
                let bot = json!({"id": "902", "username": "Helper", "bot": true});
                push(
                    0,
                    "",
                    json!({"author": bot, "application_id": "902", "flags": 32768, "components": [
                        {"type": 10, "content": "# Release notes\nWhat changed this week, with a [link](https://discord.com)."},
                        {"type": 17, "accent_color": 5793266, "components": [
                            {"type": 9, "components": [
                                {"type": 10, "content": "**Server status**"},
                                {"type": 10, "content": "All systems are running."}
                            ], "accessory": {"type": 11, "media": {"url": "https://cdn.discordapp.com/embed/avatars/1.png"}}},
                            {"type": 14, "divider": true, "spacing": 1},
                            {"type": 10, "content": "Reduced text inside a container."},
                            {"type": 12, "items": [
                                {"media": {"url": "https://cdn.discordapp.com/embed/avatars/2.png", "width": 128, "height": 128}},
                                {"media": {"url": "https://cdn.discordapp.com/embed/avatars/3.png", "width": 128, "height": 128}}
                            ]},
                            {"type": 13, "file": {"url": "attachment://report.txt"}, "name": "report.txt", "size": 1234},
                            {"type": 1, "components": [
                                {"type": 2, "style": 1, "label": "Approve", "custom_id": "ok"},
                                {"type": 2, "style": 2, "label": "Later", "custom_id": "later"}
                            ]}
                        ]},
                        {"type": 14, "divider": true, "spacing": 2},
                        {"type": 9, "components": [{"type": 10, "content": "A section with a button"}],
                         "accessory": {"type": 2, "style": 2, "label": "Open", "custom_id": "open"}}
                    ]}),
                );
            }
            other => return format!("messages: no demo set {other}"),
        }
        let list = self.stores.messages.entry(channel).or_default();
        list.extend(made.iter().filter_map(dc_state::Message::from_value));
        let added = made.len();
        self.request_images();
        self.rebuild_rows();
        cx.notify();
        format!("messages: added {added} demo messages to {channel}")
    }
}
