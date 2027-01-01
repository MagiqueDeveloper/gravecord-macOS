//! Notification dispatch, title/body formatting and window focus.
use super::Root;
use crate::notifications::Notice;
use dc_state::{
    Id,
    notifications::{DeviceSettings, message_decision, overlay_text_notifies},
};
use gpui::Context;
use serde_json::Value;
use std::time::Instant;

/// The image key of a notification's icon while it is fetched.
pub(super) const ICON_PREFIX: &str = "notify-icon:";
/// How long a notification waits for its icon before it is shown without one.
const ICON_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Module 119622: the avatar drawn into a square canvas of its shorter side and clipped to the inscribed circle.
pub(super) fn circle_icon(image: &image::RgbaImage) -> image::RgbaImage {
    let side = image.width().min(image.height());
    let radius = side as f32 / 2.;
    image::RgbaImage::from_fn(side, side, |x, y| {
        let mut pixel = *image.get_pixel(x, y);
        let (dx, dy) = (x as f32 + 0.5 - radius, y as f32 + 0.5 - radius);
        // The canvas clip is antialiased: a pixel on the edge keeps the part of it inside the circle.
        let coverage = (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0., 1.);
        pixel[3] = (pixel[3] as f32 * coverage).round() as u8;
        pixel
    })
}

/// Decodes the avatar, cuts it and writes it where the toast can read it.
fn write_circle_icon(bytes: &[u8], name: &str) -> Option<std::path::PathBuf> {
    let image = crate::pictures::load(bytes)?.into_rgba8();
    let dir = std::env::temp_dir().join("gravecord-notifications");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(name);
    circle_icon(&image).save(&path).ok()?;
    Some(path)
}

/// `Q` of module 411238: `name (#channel, parent)`, each part isolated.
fn message_title(name: &str, channel: &str, parent: Option<&str>) -> String {
    let parent = parent
        .map(|parent| format!(", \u{2068}{parent}\u{2069}"))
        .unwrap_or_default();
    format!("\u{2068}{name}\u{2069} (\u{2068}#{channel}\u{2069}{parent})")
}

/// The channel and parent names of a channel line: a channel with its category; a thread or forum post with the
/// channel it hangs under. A thread's starter message names the parent and the parent's own parent instead.
fn channel_title_parts(
    guild: &dc_state::Guild,
    channel: Id,
    starter: bool,
) -> Option<(String, Option<String>)> {
    let named = |id: Id| guild.channels.iter().find(|known| known.id == id);
    if let Some(target) = named(channel) {
        let parent = target.parent_id.and_then(named).map(|p| p.name.clone());
        return Some((target.name.clone(), parent));
    }
    let thread = guild.threads.iter().find(|thread| thread.id == channel)?;
    let parent = named(thread.parent_id);
    if starter && let Some(parent) = parent {
        let above = parent.parent_id.and_then(named).map(|p| p.name.clone());
        return Some((parent.name.clone(), above));
    }
    Some((thread.name.clone(), parent.map(|p| p.name.clone())))
}

/// Module 534765 `THREAD_CREATE`: title `2IGVl5` names the server and the forum, body `jPhTvT` the post and its poster
/// (`tY`, 763754 `FT`: the server nickname, else the account's name). A click opens the post.
fn forum_post_notice(stores: &dc_state::Stores, thread: &Value) -> Option<Notice> {
    use dc_intl::Arg;
    let id_of = |key: &str| thread[key].as_str().and_then(|id| id.parse::<Id>().ok());
    let (id, parent, owner) = (id_of("id")?, id_of("parent_id")?, id_of("owner_id")?);
    let guild = stores.guild_of_channel(parent)?;
    let forum = guild.channels.iter().find(|known| known.id == parent)?;
    let user = stores.users.get(&owner)?;
    let name = stores
        .members
        .get(guild.id, owner)
        .and_then(|member| member.shown_nick().map(str::to_owned))
        .unwrap_or_else(|| user.display_name().to_owned());
    let title = dc_intl::format(
        "2IGVl5",
        &[
            ("channelName", Arg::Str(forum.name.as_str().into())),
            ("guildName", Arg::Str(guild.name.as_str().into())),
        ],
    );
    let body = dc_intl::format(
        "jPhTvT",
        &[
            (
                "channelName",
                Arg::Str(thread["name"].as_str().unwrap_or_default().into()),
            ),
            ("userUsername", Arg::Str(name.into())),
        ],
    );
    Some(Notice {
        account: None,
        account_line: None,
        channel: id,
        message: id,
        title,
        body,
    })
}

#[cfg(test)]
fn fallback_body(message: &Value) -> String {
    fallback_body_with(message, &|span| span.source().to_owned())
}

/// [`fallback_body`], with each span of the content read by `text`: the window resolves mentions to names there.
fn fallback_body_with(message: &Value, text: &dyn Fn(&dc_markdown::Span) -> String) -> String {
    if let Some(sticker) = message["sticker_items"]
        .as_array()
        .and_then(|items| items.first())
    {
        return dc_intl::msg!("zY4v1B", stickerName = sticker["name"].as_str().unwrap_or_default());
    }
    // `slFYgi` (module 119173): a voice message has no text, so the preview says what it is.
    if message["flags"].as_u64().unwrap_or(0) & dc_state::VOICE_MESSAGE_FLAG != 0 {
        return dc_intl::tr("Sent a voice message").to_owned();
    }
    if let Some(question) = message["poll"]["question"]["text"].as_str() {
        return dc_intl::msg!("ImizdM", question = question);
    }
    if let Some(content) = message["content"].as_str().filter(|text| !text.is_empty()) {
        use dc_markdown::Block;
        return dc_markdown::parse(content)
            .iter()
            .map(|block| match block {
                Block::Paragraph(spans)
                | Block::Quote(spans)
                | Block::Subtext(spans)
                | Block::Heading { spans, .. }
                | Block::ListItem { spans, .. } => spans.iter().map(text).collect(),
                Block::Code { text, .. } => text.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(embed) = message["embeds"]
        .as_array()
        .and_then(|embeds| embeds.first())
    {
        let title = embed["title"].as_str().unwrap_or_default();
        if let Some(description) = embed["description"].as_str() {
            return if title.is_empty() {
                description.to_owned()
            } else {
                format!("{title} {description}")
            };
        }
        if !title.is_empty() {
            return title.to_owned();
        }
        if let Some(field) = embed["fields"].as_array().and_then(|fields| fields.first()) {
            return format!(
                "{} {}",
                field["name"].as_str().unwrap_or_default(),
                field["value"].as_str().unwrap_or_default()
            );
        }
    }
    if message["flags"].as_u64().unwrap_or(0) & (1 << 13) != 0 {
        return dc_intl::tr("Sent a voice message").to_owned();
    }
    message["attachments"]
        .as_array()
        .and_then(|files| files.first())
        .and_then(|file| file["filename"].as_str())
        .map(|name| dc_intl::msg!("51OkwL", filename = name))
        .unwrap_or_default()
}

/// A system message's own line as a notification's body; `None` for a message with a content of its own.
fn system_body(
    stores: &dc_state::Stores,
    message: &Value,
    hub_users: &dyn Fn(&dc_state::Message) -> Vec<dc_state::User>,
    name: &dyn Fn(&dc_state::User) -> String,
) -> Option<String> {
    use dc_state::message_kinds::{LineContext, Part, is_system, system_line};
    if !is_system(message["type"].as_u64().unwrap_or(0)) {
        return None;
    }
    let parsed = dc_state::Message::from_value(message)?;
    let line = system_line(
        &parsed,
        &LineContext {
            in_group_dm: stores
                .private_channels
                .iter()
                .any(|known| known.id == parsed.channel_id && known.kind == 3),
            me: stores.current_user.as_ref()?.id,
            hub_users: hub_users(&parsed),
            ..LineContext::default()
        },
    )?;
    let text = line.parts.iter().map(|part| match part {
        Part::User(user) => name(user),
        Part::Text(text) | Part::Name(text) | Part::Bold(text) | Part::Link(text) => text.clone(),
        Part::Winner => String::new(),
    });
    Some(text.collect())
}

/// What a mention or an emoji of a notification's text reads as; `None` for a span that stays as written. `name` is
/// the name of a known user where the message is.
fn span_text(
    stores: &dc_state::Stores,
    guild: Option<Id>,
    message: &Value,
    span: &dc_markdown::Span,
    name: &dyn Fn(&dc_state::User) -> String,
) -> Option<String> {
    use dc_markdown::Kind;
    match &span.kind {
        Kind::User(id) => {
            // The message names the users it mentions, with their server nickname: they need not be in the
            // client's stores.
            let mentioned = message["mentions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|user| user["id"].as_str() == Some(id.to_string().as_str()));
            let nick = guild
                .and_then(|guild| stores.members.get(guild, *id))
                .and_then(|member| member.shown_nick().map(str::to_owned))
                .or_else(|| {
                    mentioned
                        .and_then(|user| user["member"]["nick"].as_str())
                        .map(str::to_owned)
                });
            nick.or_else(|| stores.users.get(id).map(name))
            .or_else(|| {
                mentioned.and_then(|user| {
                    user["global_name"]
                        .as_str()
                        .or_else(|| user["username"].as_str())
                        .map(str::to_owned)
                })
            })
            .map(|name| format!("@{name}"))
        }
        Kind::Role(id) => guild
            .and_then(|guild| stores.guild(guild))
            .and_then(|guild| guild.roles.get(id))
            .map(|role| format!("@{role}")),
        Kind::Channel(id) => stores
            .guilds
            .iter()
            .find_map(|guild| {
                guild
                    .channels
                    .iter()
                    .find(|channel| channel.id == *id)
                    .map(|channel| channel.name.clone())
                    .or_else(|| {
                        guild
                            .threads
                            .iter()
                            .find(|thread| thread.id == *id)
                            .map(|thread| thread.name.clone())
                    })
            })
            .map(|name| format!("#{name}")),
        Kind::Emoji { name, .. } => Some(format!(":{name}:")),
        _ => None,
    }
}

/// The notification of a message an account beside the open one heard (`other_accounts`), from the little that is
/// kept of it: the author's names come with the message.
pub(crate) fn heard_message(
    stores: &dc_state::Stores,
    message: &Value,
) -> Option<crate::other_accounts::Heard> {
    let id_of = |key: &str| message[key].as_str().and_then(|id| id.parse::<Id>().ok());
    let (channel, id) = (id_of("channel_id")?, id_of("id")?);
    let author = dc_state::User::from_value(&message["author"])?;
    let private_name = |user: &dc_state::User| {
        let nickname = stores.relationship_nicknames.get(&user.id);
        nickname.cloned().unwrap_or_else(|| user.display_name().to_owned())
    };
    let guild = stores.guild_of_channel(channel);
    let starter = message["type"].as_u64() == Some(21);
    let title = if let Some(guild) = guild {
        let (channel, parent) = channel_title_parts(guild, channel, starter)?;
        let nick = message["member"]["nick"].as_str();
        message_title(nick.unwrap_or(author.display_name()), &channel, parent.as_deref())
    } else {
        let name = private_name(&author);
        let private = stores.private_channels.iter().find(|known| known.id == channel);
        match private.filter(|known| known.kind == 3) {
            Some(group) => {
                let group_name = group.name.clone().unwrap_or_else(|| {
                    let people = group.recipients.iter().filter_map(|id| stores.users.get(id));
                    people.map(|user| user.display_name()).collect::<Vec<_>>().join(", ")
                });
                format!("\u{2068}{name}\u{2069} (\u{2068}{group_name}\u{2069})")
            }
            None => name,
        }
    };
    let body = system_body(stores, message, &|_| Vec::new(), &private_name).unwrap_or_else(|| {
        let guild = guild.map(|guild| guild.id);
        fallback_body_with(message, &|span| {
            span_text(stores, guild, message, span, &private_name).unwrap_or_else(|| match span.kind {
                // Only the names of the account's own roles are kept.
                dc_markdown::Kind::Role(_) => format!("@{}", dc_intl::t("YV4F/n")),
                _ => span.source().to_owned(),
            })
        })
    });
    Some(crate::other_accounts::Heard {
        channel,
        message: id,
        author: author.id,
        title,
        body,
        icon: match &author.avatar {
            Some(hash) => super::cdn::user_avatar(author.id, hash, 128, false),
            None => format!(
                "https://cdn.discordapp.com/embed/avatars/{}.png",
                author.default_avatar_index()
            ),
        },
    })
}

/// Whether the gateway event `name` leaves every unread and mention count as it was, so the badge on the taskbar
/// and the tray icon need no new look: someone's presence, someone typing, a page of a member list, a reaction.
pub(super) fn event_keeps_counts(name: &str) -> bool {
    dc_state::Stores::keeps_counts(name)
}

impl Root {
    /// `refresh_notification_badge` at most every `BADGE_EVERY`. It walks every channel of every server, and the client
    /// runs it for each update it gets (a picture, a presence, a typing notice); a refresh asked for inside the interval
    /// waits for the end of it, so the badge is never more than that late.
    pub(super) fn refresh_notification_badge_soon(&mut self, cx: &mut Context<Self>) {
        const BADGE_EVERY: std::time::Duration = std::time::Duration::from_millis(250);
        #[allow(unused_mut)]
        let mut due = self
            .prepared
            .badge_at
            .is_none_or(|at| at.elapsed() >= BADGE_EVERY);
        #[cfg(feature = "capture")]
        if crate::perf::legacy("badge") {
            due = true;
        }
        if due {
            self.prepared.badge_at = Some(Instant::now());
            self.refresh_notification_badge();
        } else if !self.prepared.badge_waiting {
            self.prepared.badge_waiting = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BADGE_EVERY).await;
                let _ = this.update(cx, |this, _| {
                    this.prepared.badge_waiting = false;
                    this.prepared.badge_at = Some(Instant::now());
                    this.refresh_notification_badge();
                });
            })
            .detach();
        }
    }

    pub(super) fn refresh_notification_badge(&mut self) {
        let counts = dc_state::unread::total_counts(&self.stores, chrono::Utc::now());
        let user = self.stores.current_user.as_ref().map(|user| user.id);
        let disabled = !crate::notifications::switch_value("enable_unread_message_badge", user)
            .unwrap_or(true);
        let requests = if super::plugin_hooks::hide_friend_request_count() {
            0
        } else {
            dc_state::unread::desktop_requests(&self.stores)
        };
        let count =
            dc_state::unread::badge_count(counts.high_mentions, requests, counts.unread, disabled);
        // Not in the pinned client: NoSystemBadge makes `setBadge` do nothing; clear any existing badge if toggled on.
        if crate::plugin_on!("NoSystemBadge") {
            self.notification_runtime.clear_badge_if_shown();
        } else {
            self.notification_runtime.badge(count);
        }
        self.refresh_tray(dc_state::unread::tray_unread(
            counts.high_mentions,
            requests,
            counts.unread,
            disabled,
        ));
    }
    #[cfg(feature = "capture")]
    pub(crate) fn script_notification(&mut self, action: &str, cx: &mut Context<Self>) {
        if action == "badge-art" {
            #[cfg(windows)]
            crate::notifications::capture_badge_art();
        } else if action == "badge-preview" {
            self.notification_runtime.badge(3);
            self.notification_runtime.badge(-1);
            self.notification_runtime.badge(0);
            self.notification_runtime.flash(true);
            self.notification_runtime.flash(false);
        } else if action == "preview" {
            self.notification_runtime.show(Notice {
                account: None,
                account_line: None,
                channel: 1568692565136375900,
                message: 1,
                title: "Notification preview".to_owned(),
                body: "Capture delivery check".to_owned(),
            });
            crate::sounds::play_with("message1", 0.4, dc_voice::sound::Output::Default);
        } else if action == "open-fixture" {
            self.open_notification_channel(1568692565136375900, cx);
        }
    }
    pub(super) fn notification_device(&self) -> DeviceSettings {
        let user = self.stores.current_user.as_ref().map(|user| user.id);
        let on = |key| crate::notifications::switch_value(key, user).unwrap_or(false);
        let streamer = on("streaming_enable_streamer_mode");
        DeviceSettings {
            desktop: on("desktop_notifications"),
            message_sound: !crate::sounds::is_sound_disabled("message1"),
            selected_channel_sound: crate::sounds::switch_value(crate::sounds::SELECTED_CHANNEL)
                .unwrap_or(false),
            taskbar_flash: on("task_bar_flashing"),
            streamer_notifications: streamer && on("streamer_mode_disable_notifications"),
            streamer_sounds: streamer && on("streamer_mode_disable_sounds"),
            quiet_mode: self.stores.notification_quiet_mode(),
            voice_channel: self.call.as_ref().map(|call| call.channel),
            ..DeviceSettings::default()
        }
    }

    /// 411238 `J`: a system message's body is its own line as text ("X started a call."); anything else reads its
    /// content, sticker, poll, embed or file.
    pub(super) fn notification_body(&self, message: &Value) -> String {
        let system = system_body(
            &self.stores,
            message,
            &|message| self.hub_message_users(message),
            &|user| self.dm_display_name(user),
        );
        if let Some(line) = system {
            return line;
        }
        let guild = message["guild_id"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
            .or_else(|| {
                let channel = message["channel_id"].as_str()?.parse::<Id>().ok()?;
                self.stores
                    .guilds
                    .iter()
                    .find(|guild| {
                        guild.channels.iter().any(|known| known.id == channel)
                            || guild.threads.iter().any(|thread| thread.id == channel)
                    })
                    .map(|guild| guild.id)
            });
        fallback_body_with(message, &|span| {
            self.notification_span_text(guild, message, span)
        })
    }

    /// The overlay text toast's body when the message has content (`body: e.content.length > 0 ? ei : o` of module
    /// 847181): the content as markup, inline (`formatInline`), without interaction (`noStyleAndInteraction`) and
    /// without masked links (no `allowLinks`). Without content the toast keeps [`Self::notification_body`].
    pub(super) fn notification_toast_markdown(
        &self,
        channel: Id,
        message: &Value,
    ) -> Option<super::overlay::ToastMarkdown> {
        let content = message["content"].as_str()?;
        if content.is_empty() {
            return None;
        }
        let guild = message["guild_id"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
            .or_else(|| {
                self.stores
                    .guilds
                    .iter()
                    .find(|guild| {
                        guild.channels.iter().any(|known| known.id == channel)
                            || guild.threads.iter().any(|thread| thread.id == channel)
                    })
                    .map(|guild| guild.id)
            });
        let mut text = String::new();
        let mut spans = Vec::new();
        for span in dc_markdown::inline_reply_nowrap(content, false) {
            let start = text.len();
            let piece = self.notification_span_text(guild, message, &span);
            text.push_str(&piece);
            let end = text.len();
            if end == start {
                continue;
            }
            let style = super::overlay::ToastSpanStyle {
                bold: span.style.bold,
                italic: span.style.italic,
                underline: span.style.underline,
                strike: span.style.strike,
                code: span.style.code,
                spoiler: span.style.spoiler,
                mention: matches!(
                    span.kind,
                    dc_markdown::Kind::User(_)
                        | dc_markdown::Kind::Role(_)
                        | dc_markdown::Kind::Channel(_)
                        | dc_markdown::Kind::Everyone
                        | dc_markdown::Kind::Game(_)
                ),
                link: matches!(
                    span.kind,
                    dc_markdown::Kind::Link(_) | dc_markdown::Kind::AttachmentLink(_)
                ),
            };
            if style.any() {
                spans.push((start..end, style));
            }
        }
        (!text.is_empty()).then_some(super::overlay::ToastMarkdown { text, spans })
    }

    /// A span of a notification's text as the message shows it: a user mention is `@` and the name the server shows
    /// (a nickname first), a role mention `@` and the role, a channel mention `#` and the channel, a custom emoji its
    /// `:name:`. Anything the client does not know stays as written, as in a message.
    fn notification_span_text(
        &self,
        guild: Option<Id>,
        message: &Value,
        span: &dc_markdown::Span,
    ) -> String {
        span_text(&self.stores, guild, message, span, &|user| {
            self.guild_display_name_in(guild, user)
        })
        .unwrap_or_else(|| span.source().to_owned())
    }

    /// Returns whether the message was announced: a notification, a sound, a flash or an activity toast.
    pub(super) fn notify_message(&mut self, message: &Value, cx: &mut Context<Self>) -> bool {
        self.speak_incoming(message, cx);
        // Keep the message, unread tracking and accessibility independent of
        // the notification. A quiet account also silences plugin toasts and
        // automatic navigation triggered by a notification.
        let device = self.own_notification_device();
        if device.quiet_mode {
            return false;
        }
        let now = chrono::Utc::now();
        let decision = message_decision(
            &self.stores,
            message,
            self.channel,
            self.notification_focused,
            device,
            now,
        );
        // Not in the pinned client: OnePingPerDM's one sound per unread DM (`plugin_hooks.rs`).
        let decision = super::plugin_hooks::one_ping_per_dm(&self.stores, message, decision);
        let announced = decision.desktop
            || decision.sound.is_some()
            || decision.flash
            || dc_overlay::nudge::activity_kind(message).is_some();
        let overlay_handles = self.overlay_handles_text_notifications();
        let msg_id = message["id"].as_str().and_then(|id| id.parse::<Id>().ok());
        let (deliver_desktop, deliver_flash) = Self::should_deliver_desktop(
            decision.desktop,
            decision.flash,
            self.notification_focused,
            overlay_handles,
        );
        // Not in the pinned client: PingNotifications (`plugin_hooks/ping_notifications.rs`).
        self.ping_notifications_dispatch(message, decision.desktop, cx);
        self.toast_notifications_on_message(message, cx);
        if let Some(sound) = decision.sound {
            self.notification_sound_for_message(msg_id, sound, cx);
        }
        if deliver_flash {
            self.notification_runtime.flash(true);
        }
        // Equicord listens for RPC_NOTIFICATION_CREATE, not the raw gateway event.
        // Module 534765 excludes in-game notices and runs before the desktop toast preference.
        if decision.notification
            && !overlay_handles
            && crate::plugin_on!("AutoJumpToMessage")
            && let Some(channel) = message["channel_id"]
                .as_str()
                .and_then(|id| id.parse::<Id>().ok())
            && let Some(author) = message["author"]["id"]
                .as_str()
                .and_then(|id| id.parse::<Id>().ok())
        {
            self.auto_jump_on_notification(channel, author, cx);
        }
        // Module 348639 `MESSAGE_CREATE`: a Join, Ask to Join or Request to Stream message is the overlay's activity toast
        // (`lx` whatever the status) and then no text toast.
        let activity_toast = dc_overlay::nudge::activity_kind(message).is_some()
            && dc_state::notifications::activity_should_notify(
                &self.stores,
                message,
                chrono::Utc::now(),
            )
            && self.overlay_activity_notice(message, cx);
        let show_in_game = overlay_handles
            && !activity_toast
            && (decision.desktop || overlay_text_notifies(&self.stores, message, device, now));
        if !decision.desktop && !show_in_game {
            return announced;
        }
        let announced = announced || show_in_game;
        let Some(channel) = message["channel_id"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
        else {
            return announced;
        };
        let Some(id) = message["id"].as_str().and_then(|id| id.parse::<Id>().ok()) else {
            return announced;
        };
        let Some(author) = dc_state::User::from_value(&message["author"]) else {
            return announced;
        };
        // 411238 `J`: the author's name by channel kind (a server's nickname, a DM's friend nickname), then the
        // channel line of `Q`.
        let starter = message["type"].as_u64() == Some(21);
        let guild_title = self.stores.guilds.iter().find_map(|guild| {
            let (channel_name, parent_name) = channel_title_parts(guild, channel, starter)?;
            let nick = self
                .stores
                .members
                .get(guild.id, author.id)
                .and_then(|member| member.shown_nick().map(str::to_owned));
            Some(message_title(
                nick.as_deref().unwrap_or(author.display_name()),
                &channel_name,
                parent_name.as_deref(),
            ))
        });
        let name = self.dm_display_name(&author);
        // Not in the pinned client: NotificationTitle's `makeTitle` (`plugin_hooks/notification_title.rs`).
        let title = if let Some(title) = self.notification_title(message, channel, &author) {
            title
        } else if let Some(title) = guild_title {
            title
        } else if let Some(group) = self
            .stores
            .private_channels
            .iter()
            .find(|known| known.id == channel && known.kind == 3)
        {
            let group_name = group.name.clone().unwrap_or_else(|| {
                group
                    .recipients
                    .iter()
                    .filter_map(|id| self.stores.users.get(id))
                    .map(|user| user.display_name())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            format!("\u{2068}{name}\u{2069} (\u{2068}{group_name}\u{2069})")
        } else {
            name
        };
        let body = self.notification_body(message);
        // The game overlay's text toast (module 348639 `MESSAGE_CREATE`), when the overlay is up.
        if show_in_game {
            let markdown = self.notification_toast_markdown(channel, message);
            self.overlay_text_notice(
                (channel, Some(id)),
                &author,
                title.clone(),
                body.clone(),
                markdown,
                cx,
            );
        }
        if !decision.desktop {
            return announced;
        }
        // Not in the pinned client: XSOverlay VR notifications (`plugin_hooks/xs_overlay.rs`).
        self.xs_overlay_on_message(message, channel, &author, &title, &body, cx);
        // Not in the pinned client: OrbolayBridge (`plugin_hooks/orbolay_bridge.rs`).
        self.orbolay_on_message(message, &author, &title, &body);
        if !deliver_desktop {
            return announced;
        }
        // Module 534765 passes the author's avatar with `isUserAvatar`, and module 119622 waits for it before it shows
        // the notification: the server avatar first, then the account's, then the default one.
        let guild = self
            .stores
            .guilds
            .iter()
            .find(|guild| {
                guild.channels.iter().any(|known| known.id == channel)
                    || guild.threads.iter().any(|thread| thread.id == channel)
            })
            .map(|guild| guild.id);
        let url = guild
            .and_then(|guild| {
                self.stores
                    .members
                    .get(guild, author.id)
                    .and_then(|member| member.avatar_url(guild))
            })
            .unwrap_or_else(|| match &author.avatar {
                Some(hash) => super::cdn::user_avatar(author.id, hash, 128, false),
                None => format!(
                    "https://cdn.discordapp.com/embed/avatars/{}.png",
                    author.default_avatar_index()
                ),
            });
        self.show_with_icon(
            Notice {
                account: None,
                account_line: None,
                channel,
                message: id,
                title,
                body,
            },
            url,
            cx,
        );
        announced
    }

    /// Module 534765 `THREAD_CREATE`: a post just created in a forum or media channel whose "New Posts Created" is on
    /// raises "Server (#forum)" / "Post - Posted by Name" with the poster's avatar, and no sound.
    pub(super) fn notify_forum_post(&mut self, thread: &Value, cx: &mut Context<Self>) {
        // A post open beside its forum's list is the thread view route of the forum, so the forum is the selected
        // channel; a post open in full is selected itself.
        let selected = if self.forum_post_in_split_viewport() {
            self.open_post_forum()
        } else {
            self.channel
        };
        let device = self.own_notification_device();
        if !dc_state::notifications::forum_post_notifies(
            &self.stores,
            thread,
            selected,
            self.notification_focused,
            device,
            chrono::Utc::now(),
        ) {
            return;
        }
        let Some(notice) = forum_post_notice(&self.stores, thread) else {
            return;
        };
        let Some(user) = thread["owner_id"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
            .and_then(|owner| self.stores.users.get(&owner))
        else {
            return;
        };
        // `getAvatarURL(void 0, 128)`: the account's avatar, not a server one.
        let url = match &user.avatar {
            Some(hash) => super::cdn::user_avatar(user.id, hash, 128, false),
            None => format!(
                "https://cdn.discordapp.com/embed/avatars/{}.png",
                user.default_avatar_index()
            ),
        };
        // Module 119622 `showNotification` flashes the taskbar button with every notification it shows.
        if device.taskbar_flash && !self.notification_focused {
            self.notification_runtime.flash(true);
        }
        self.show_with_icon(notice, url, cx);
    }

    /// Shows `notice` once its icon is fetched and cut to a circle, or without one after `ICON_WAIT` or a failed fetch.
    pub(super) fn show_with_icon(&mut self, notice: Notice, url: String, cx: &mut Context<Self>) {
        // Two accounts can hear the same message.
        let key = match notice.account {
            Some(account) => format!("{ICON_PREFIX}{}:{account}", notice.message),
            None => format!("{ICON_PREFIX}{}", notice.message),
        };
        // One file per avatar: every notification of the same author reuses it.
        let name = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            url.hash(&mut hasher);
            format!("{:016x}.png", hasher.finish())
        };
        self.notify_icons.insert(key.clone(), (notice, name));
        let _ = self.requests.send(crate::net::Request::Image {
            key: key.clone(),
            url,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ICON_WAIT).await;
            let _ = this.update(cx, |this, _| {
                this.finish_notification(&key, None);
            });
        })
        .detach();
    }

    /// The icon of a waiting notification arrived (`Some`) or failed (`None`).
    pub(super) fn notification_icon(
        &mut self,
        key: &str,
        bytes: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        let Some(bytes) = bytes else {
            self.finish_notification(key, None);
            return;
        };
        let Some((_, name)) = self.notify_icons.get(key) else {
            return;
        };
        // Leave the entry in the map during decoding. Reading the channel,
        // activating Focus Mode or the three-second timeout can still win.
        let key = key.to_owned();
        let name = name.clone();
        cx.spawn(async move |this, cx| {
            let icon = cx
                .background_executor()
                .spawn(async move { write_circle_icon(&bytes, &name) })
                .await;
            let _ = this.update(cx, |this, _| {
                this.finish_notification(&key, icon);
            });
        })
        .detach();
    }

    fn finish_notification(&mut self, key: &str, icon: Option<std::path::PathBuf>) {
        if let Some((notice, _)) = self.notify_icons.remove(key)
            && !self.stores.notification_quiet_mode()
        {
            self.notification_runtime.show_with_icon(notice, icon);
        }
    }

    pub(super) fn clear_channel_notifications(&mut self, channel: Id) {
        self.clear_place_notifications((None, channel));
    }

    pub(super) fn clear_place_notifications(&mut self, place: crate::notifications::Place) {
        self.notify_icons
            .retain(|_, (notice, _)| notice.place() != place);
        self.notification_runtime.clear_place(place);
    }

    pub(super) fn cancel_pending_notifications(&mut self) {
        self.notify_icons.clear();
        self.notification_sounds.cancel_pending();
        self.notification_runtime.flash(false);
    }

    fn should_deliver_desktop(
        decision_desktop: bool,
        decision_flash: bool,
        window_focused: bool,
        overlay_handles: bool,
    ) -> (bool, bool) {
        (
            decision_desktop && !overlay_handles,
            decision_flash && !window_focused && !overlay_handles,
        )
    }

    pub(in crate::ui) fn overlay_handles_text_notifications(&self) -> bool {
        self.overlay.shown.is_some()
            && !self.overlay_notification_disabled(dc_overlay::store::TEXT_CHAT)
    }

    pub(in crate::ui) fn notification_sound_for_message(
        &mut self,
        message_id: Option<Id>,
        sound: &'static str,
        cx: &mut Context<Self>,
    ) {
        if message_id.is_some() && self.last_sound_message_id == message_id {
            return;
        }
        if let Some(id) = message_id {
            self.last_sound_message_id = Some(id);
        }
        self.notification_sound(sound, cx);
    }

    fn notification_sound(&mut self, sound: &'static str, cx: &mut Context<Self>) {
        let delay = match self.notification_sounds.request(sound, Instant::now()) {
            crate::notifications::SoundAction::Play => {
                crate::sounds::play_with(sound, 0.4, dc_voice::sound::Output::Default);
                return;
            }
            crate::notifications::SoundAction::Pending => return,
            crate::notifications::SoundAction::Schedule(delay) => delay,
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, _| {
                if let Some(sound) = this.notification_sounds.finish(Instant::now()) {
                    crate::sounds::play_with(sound, 0.4, dc_voice::sound::Output::Default);
                }
            });
        })
        .detach();
    }

    pub(super) fn resume_foreground_updates(&mut self, cx: &mut Context<Self>) {
        // A local stream holds its preview while the main window is in the background.
        self.video_convert(cx);
        self.notification_runtime.flash(false);
    }

    pub(super) fn notification_focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        let locked = crate::plugins::passcode_lock::locked();
        if focused && locked {
            self.notification_runtime.flash(false);
        }
        // What PasscodeLock's screen covers is not read.
        let focused = focused && !locked;
        self.notification_focused = focused;
        self.window_blurred = !focused;
        if focused {
            self.resume_foreground_updates(cx);
            // Module 885576 `O` dispatches `IDLE` after `WINDOW_FOCUS`, so the read state store handles the focus
            // with the account still idle, if it was.
            self.read_current_channel();
        }
        // `WINDOW_FOCUS` is activity to `IdleStore` (module 885576 `O`), either way.
        self.note_activity();
        if !focused
            && let Some((channel, _)) = self.unread_from
            && Some(channel) == self.channel
            && !self.has_unread_or_mentions(channel)
            && !self
                .stores
                .read_states
                .states
                .get(&channel)
                .is_some_and(|state| state.manual)
        {
            // Module 218461 `WINDOW_FOCUS` on blur of a read channel only marks its NEW line stale: it stays, and
            // moves to the next message that is not read at once (`oldestUnreadMessageIdStale`).
            self.unread_stale = true;
        }
        cx.notify();
    }

    pub(super) fn open_notification_channel(&mut self, channel: Id, cx: &mut Context<Self>) {
        if let Some(guild) = self
            .stores
            .guilds
            .iter()
            .find(|guild| guild.channels.iter().any(|known| known.id == channel))
            .map(|guild| guild.id)
        {
            self.select(guild, Some(channel));
        } else if let Some((guild, forum_post)) = self.stores.guilds.iter().find_map(|guild| {
            let thread = guild.threads.iter().find(|known| known.id == channel)?;
            let forum_post = guild
                .channels
                .iter()
                .any(|known| known.id == thread.parent_id && known.kind.is_forum_like());
            Some((guild.id, forum_post))
        }) {
            // A post opens as module 747926 `JA` does: beside its forum's list with "Open threads in split view" on,
            // in full otherwise. Any other thread opens as its channel (`iN`).
            if !forum_post {
                self.select(guild, Some(channel));
            } else if self.threads_split_view() {
                self.open_thread_in_split_view(channel, cx);
            } else {
                self.open_thread_full_view(channel, cx);
            }
        } else if self
            .stores
            .private_channels
            .iter()
            .any(|known| known.id == channel)
        {
            self.select_home(Some(channel));
        } else {
            return;
        }
        self.clear_channel_notifications(channel);
        self.request_images();
        cx.notify();
    }

    /// Opens a notification's channel and jumps to `message` when known (`BVt.CHANNEL(guild, channel, messageId)`).
    pub(super) fn open_notification_message(
        &mut self,
        channel: Id,
        message: Option<Id>,
        cx: &mut Context<Self>,
    ) {
        if let Some(message) = message {
            self.jump.route = Some((channel, message));
        }
        self.open_notification_channel(channel, cx);
        self.jump.route = None;
        if let Some(message) = message {
            self.jump_to_message_id(channel, message, true, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "capture")]
    #[test]
    fn reading_a_dm_cancels_only_its_loading_toasts_and_focus_mode_cancels_the_rest() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": { "id": "1", "username": "local" },
                            "user_settings_proto": "",
                            "private_channels": [
                                {"id":"41", "type":1, "recipients":[{"id":"4", "username":"a"}]},
                                {"id":"42", "type":1, "recipients":[{"id":"5", "username":"b"}]}
                            ]
                        }),
                    );
                    root.select_home(Some(41));
                    root.notification_focused = false;
                    let notice = |channel, message| Notice {
                        account: None,
                        account_line: None,
                        channel,
                        message,
                        title: "test".to_owned(),
                        body: String::new(),
                    };
                    for (channel, message) in [(41, 400), (41, 401), (42, 402)] {
                        root.show_with_icon(notice(channel, message), String::new(), cx);
                    }
                    assert_eq!(root.notify_icons.len(), 3);
                    // One icon is decoding, another has not arrived.
                    let decoding = format!("{ICON_PREFIX}400");
                    root.notification_icon(&decoding, Some(Vec::new()), cx);
                    assert!(root.notify_icons.contains_key(&decoding));
                    root.read_current_channel();
                    assert_eq!(root.notify_icons.len(), 3);
                    root.notification_focus_changed(true, cx);
                    assert_eq!(root.notify_icons.len(), 1);
                    assert!(root.notify_icons.contains_key(&format!("{ICON_PREFIX}402")));
                    root.notification_icon(&format!("{ICON_PREFIX}401"), None, cx);
                    root.finish_notification(&decoding, None);
                    assert_eq!(root.notify_icons.len(), 1);
                    root.toggle_focus_mode(cx);
                    assert!(root.notify_icons.is_empty());
                    root.notification_icon(&format!("{ICON_PREFIX}402"), None, cx);
                    assert_eq!(root.channel, Some(41));
                    assert_eq!(root.stores.read_states.acked(42, 0), 0);
                });
                cx.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn a_presence_or_a_typing_notice_leaves_the_badge_alone() {
        assert!(event_keeps_counts("PRESENCE_UPDATE"));
        assert!(event_keeps_counts("TYPING_START"));
        assert!(event_keeps_counts("GUILD_MEMBER_LIST_UPDATE"));
        // Anything that can change what is unread, mentioned or asked of the account counts again.
        for name in [
            "MESSAGE_CREATE",
            "MESSAGE_ACK",
            "RELATIONSHIP_ADD",
            "GUILD_DELETE",
            "READY",
        ] {
            assert!(!event_keeps_counts(name), "{name}");
        }
    }
    use serde_json::json;
    #[test]
    fn threads_and_posts_are_titled_with_their_parent() {
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user":{"id":"1","username":"fixture"},
                "guilds":[{"id":"100","name":"g","channels":[
                    {"id":"1","type":4,"name":"Text"},
                    {"id":"2","type":15,"name":"forum","parent_id":"1"},
                    {"id":"3","type":0,"name":"chat"}
                ],"threads":[{"id":"20","type":11,"parent_id":"2","name":"Bug report"}]}]
            }),
        );
        let guild = &stores.guilds[0];
        assert_eq!(
            channel_title_parts(guild, 3, false),
            Some(("chat".into(), None))
        );
        assert_eq!(
            channel_title_parts(guild, 20, false),
            Some(("Bug report".into(), Some("forum".into())))
        );
        // A thread's starter message names the parent and its category.
        assert_eq!(
            channel_title_parts(guild, 20, true),
            Some(("forum".into(), Some("Text".into())))
        );
        assert_eq!(channel_title_parts(guild, 99, false), None);
        assert_eq!(
            message_title("Ann", "Bug report", Some("forum")),
            "\u{2068}Ann\u{2069} (\u{2068}#Bug report\u{2069}, \u{2068}forum\u{2069})"
        );
        assert_eq!(
            message_title("Ann", "chat", None),
            "\u{2068}Ann\u{2069} (\u{2068}#chat\u{2069})"
        );
    }
    #[test]
    fn a_message_heard_by_another_account_is_titled_from_what_comes_with_it() {
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user":{"id":"1","username":"me"},
                "users":[{"id":"6","username":"bob"},{"id":"7","username":"cy","global_name":"Cy"}],
                "guilds":[{"id":"100","name":"g","channels":[
                    {"id":"1","type":4,"name":"Text"},
                    {"id":"3","type":0,"name":"chat","parent_id":"1"}
                ],"roles":[{"id":"50","name":"crew"}]}],
                "relationships":[{"id":"5","type":1,"nickname":"Addie"}],
                "private_channels":[
                    {"id":"40","type":1,"recipient_ids":["5"]},
                    {"id":"41","type":3,"recipient_ids":["6","7"]}
                ]
            }),
        );
        let message = |channel: &str, content: &str| {
            json!({"id":"900","channel_id":channel,"type":0,"content":content,
                "author":{"id":"5","username":"ada","global_name":"Ada","avatar":"abc"},
                "mentions":[{"id":"8","username":"dee"}]})
        };
        let mut in_server = message("3", "<@8> <@&50> <@&51> <#3>");
        in_server["member"] = json!({"nick":"Captain","roles":[]});
        let heard = heard_message(&stores, &in_server).unwrap();
        assert_eq!(heard.title, message_title("Captain", "chat", Some("Text")));
        assert_eq!(heard.body, "@dee @crew @unknown-role #chat");
        assert!(heard.icon.contains("/avatars/5/abc"), "{}", heard.icon);
        assert_eq!((heard.channel, heard.message, heard.author), (3, 900, 5));
        assert_eq!(heard_message(&stores, &message("40", "hi")).unwrap().title, "Addie");
        assert_eq!(
            heard_message(&stores, &message("41", "hi")).unwrap().title,
            "\u{2068}Addie\u{2069} (\u{2068}bob, Cy\u{2069})"
        );
    }
    #[test]
    fn a_forum_post_notice_names_the_server_forum_post_and_poster() {
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({
                "user":{"id":"1","username":"fixture"},
                "users":[{"id":"7","username":"alt","global_name":"Alt Account"}],
                "guilds":[{"id":"100","name":"Test Server","channels":[
                    {"id":"2","type":15,"name":"ideas"}
                ]}]
            }),
        );
        let post = json!({"id":"61","guild_id":"100","parent_id":"2","type":11,"name":"New idea",
            "owner_id":"7","newly_created":true});
        let notice = forum_post_notice(&stores, &post).expect("a notice");
        assert_eq!(notice.channel, 61);
        assert_eq!(notice.message, 61);
        assert_eq!(notice.title, "Test Server (#ideas)");
        // The account's name without a server nickname, the nickname with one.
        assert_eq!(notice.body, "New idea - Posted by Alt Account");
        stores.dispatch(
            "GUILD_MEMBER_UPDATE",
            &json!({"guild_id":"100","user":{"id":"7","username":"alt"},"nick":"Nick","roles":[]}),
        );
        let notice = forum_post_notice(&stores, &post).expect("a notice");
        assert_eq!(notice.body, "New idea - Posted by Nick");
        // A poster the client does not know has no notice (`tY` finds no user).
        let mut stranger = post.clone();
        stranger["owner_id"] = json!("8");
        assert!(forum_post_notice(&stores, &stranger).is_none());
    }
    #[test]
    fn notification_fallbacks_use_the_pinned_strings() {
        assert_eq!(
            fallback_body(&json!({"sticker_items":[{"name":"wave"}]})),
            "Sent a sticker: wave"
        );
        assert_eq!(
            fallback_body(&json!({"poll":{"question":{"text":"When?"}}})),
            "[poll] When?"
        );
        assert_eq!(
            fallback_body(&json!({"attachments":[{"filename":"picture.png"}]})),
            "Uploaded picture.png"
        );
        assert_eq!(
            fallback_body(&json!({"flags":8192})),
            "Sent a voice message"
        );
        assert_eq!(fallback_body(&json!({"content":"**hello**"})), "hello");
        // The window reads each span: a mention comes out as its name, the rest as written.
        let named = fallback_body_with(&json!({"content":"hi <@5>, see <#9>"}), &|span| match span
            .kind
        {
            dc_markdown::Kind::User(5) => "@five".to_owned(),
            dc_markdown::Kind::Channel(9) => "#nine".to_owned(),
            _ => span.source().to_owned(),
        });
        assert_eq!(named, "hi @five, see #nine");
    }

    #[test]
    fn the_icon_is_the_inscribed_circle_of_the_shorter_side() {
        let wide = image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        let icon = circle_icon(&wide);
        assert_eq!(icon.dimensions(), (20, 20));
        assert_eq!(icon.get_pixel(10, 10)[3], 255);
        assert_eq!(icon.get_pixel(0, 0)[3], 0);
        assert_eq!(icon.get_pixel(10, 10)[0], 10);
    }

    #[test]
    fn overlay_suppresses_duplicate_desktop_toast_and_flash() {
        assert_eq!(Root::should_deliver_desktop(true, true, false, false), (true, true));
        assert_eq!(Root::should_deliver_desktop(true, true, true, false), (true, false));
        assert_eq!(Root::should_deliver_desktop(true, true, false, true), (false, false));
        assert_eq!(Root::should_deliver_desktop(false, true, false, false), (false, true));
        assert_eq!(Root::should_deliver_desktop(false, true, false, true), (false, false));
    }
}
