//! Rail and friend request number badges: 396655, 596339, 812993 and BlobMask 862328.
use super::{Root, color};
use crate::parity::Parity;
use dc_state::{Guild, unread::Counts};
use gpui::{Div, FontWeight, div, prelude::*, px};

fn number_width(count: u64) -> f32 {
    if count < 10 {
        16.
    } else if count < 100 {
        22.
    } else {
        30.
    }
}

pub(super) fn number(count: u64, background: &'static str, probe: Option<&'static str>) -> Div {
    let text = if count < 1000 {
        count.to_string()
    } else {
        format!("{}K+", (count / 1000).min(9))
    };
    div()
        .when_some(probe, |badge, id| badge.parity(id))
        .w(px(number_width(count)))
        .h(px(16.))
        .flex_none()
        .rounded(px(super::theme_radii().round_or(8.)))
        .bg(color(background))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight(600.))
        .text_color(color("--white"))
        .text_center()
        .child(text)
}

pub(super) fn rail_number(count: u64, low_importance: bool, probe: Option<&'static str>) -> Div {
    div()
        .absolute()
        .right(px(if super::horizontal_rail().is_some() {
            -2.
        } else {
            super::current_density().rail_padding() - 2.
        }))
        .bottom(px(-2.))
        .w(px(number_width(count) + 4.))
        .h(px(20.))
        .rounded(px(super::theme_radii().round_or(10.)))
        .bg(color("--background-base-lowest"))
        .child(
            number(
                count,
                if low_importance {
                    "--background-mod-strong"
                } else {
                    "--background-feedback-notification"
                },
                probe,
            )
            .absolute()
            .left(px(2.))
            .top(px(2.)),
        )
}

fn apply_badge_pose(badge: Div, frame: super::motion::badges::BadgeFrame) -> Div {
    let badge = if frame.opacity < 0.999 {
        badge.opacity(frame.opacity)
    } else {
        badge
    };
    if (frame.scale - 1.).abs() > 1e-4 {
        badge.paint_scale(frame.scale, gpui::point(0.5, 0.5))
    } else {
        badge
    }
}

/// Animated number badge driven by Phoenix's presence/bump springs (`motion/badges.rs`).
pub(super) fn animated_number(
    badge_key: u64,
    count: u64,
    background: &'static str,
    probe: Option<&'static str>,
) -> Option<Div> {
    let frame = super::motion::badges::frame(badge_key, count)?;
    Some(apply_badge_pose(
        number(frame.count, background, probe),
        frame,
    ))
}

/// Animated rail number badge with its background cutout (`motion/badges.rs`).
pub(super) fn animated_rail_number(
    badge_key: u64,
    count: u64,
    low_importance: bool,
    probe: Option<&'static str>,
) -> Option<Div> {
    let frame = super::motion::badges::frame_with_tone(badge_key, count, low_importance)?;
    Some(apply_badge_pose(
        rail_number(frame.count, frame.low_importance, probe),
        frame,
    ))
}

/// The Home button's badge (module 396655 `nO`): `E = n + o + u`, the pending friend and game requests (module 912309
/// `kX`), the unacknowledged Nitro offers (`432458` / `105390`) and the message requests (module 411976).
pub(super) fn home_badge(requests: u64, offers: u64, message_requests: u64) -> u64 {
    requests + offers + message_requests
}

impl Root {
    /// Unacknowledged Nitro trial/discount offer count `o` (`396655` `nO`, 0 when subscribed or fractional active).
    pub(super) fn unacknowledged_nitro_offer_count(&self) -> u64 {
        if super::plugin_hooks::hide_premium_offers_count() {
            return 0;
        }
        let Some(offer) = self.fetched.get("user-offer") else {
            return 0;
        };
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let is_subscribed = self.premium() != dc_state::premium::PremiumType::None;
        let fractional = offer["fractional_premium_active"] == true;
        dc_state::premium::unacknowledged_offer_count(offer, now_secs, is_subscribed, fractional)
    }

    /// What the Home button counts (`home_badge`).
    pub(super) fn home_badge_count(&self) -> u64 {
        let message_requests = if super::plugin_hooks::hide_message_request_count() {
            0
        } else {
            self.stores.message_requests_count() as u64
        };
        let game = if super::plugin_hooks::hide_friend_request_count() {
            0
        } else {
            self.stores.game_relationships.pending_incoming_count()
        };
        home_badge(
            self.friend_request_count() + game,
            self.unacknowledged_nitro_offer_count(),
            message_requests,
        )
    }

    pub(super) fn friend_request_count(&self) -> u64 {
        // Not in the pinned client: NoPendingCount (Vencord `src/plugins/noPendingCount`) makes `getPendingCount` 0.
        if super::plugin_hooks::hide_friend_request_count() {
            return 0;
        }
        #[cfg(feature = "capture")]
        if let Some(count) = self.capture_requests {
            return count;
        }
        dc_state::unread::incoming_requests(&self.stores)
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_request_badge(
        &mut self,
        value: &str,
        cx: &mut gpui::Context<Self>,
    ) -> String {
        if std::env::var("GRAVECORD_NO_SETTINGS_WRITE").as_deref() != Ok("1")
            || (self.guild != Some(1568692564637524109) && self.capture_requests.is_none())
        {
            return "request badge preview must start in fixture guild with settings-write guard"
                .into();
        }
        if value == "clear" {
            self.capture_requests = None;
        } else if let Ok(count) = value.parse::<u64>()
            && count <= 99999
        {
            self.capture_requests = Some(count);
        } else {
            return "usage: badge requests <0..99999> | clear".into();
        }
        cx.notify();
        format!(
            "request badge preview: {:?}; view only",
            self.capture_requests
        )
    }

    pub(super) fn guild_rail_counts(&self, guild: &Guild) -> Counts {
        self.guild_rail_counts_as(guild, true)
    }

    /// The counts of a server whose rail tile is or is not `drawn` (`dc_state::unread::guild_counts_unseen`). While
    /// the rail only moves, a drawn tile takes the counts its last frame read as well.
    pub(super) fn guild_rail_counts_as(&self, guild: &Guild, drawn: bool) -> Counts {
        #[cfg(feature = "capture")]
        if guild.id == 1568692564637524109
            && let Some((count, low)) = self.capture_badge
        {
            return Counts {
                mentions: count,
                high_mentions: if low { 0 } else { count },
                unread: count > 0,
            };
        }
        let now = chrono::Utc::now();
        #[cfg(feature = "capture")]
        let drawn = drawn || crate::perf::legacy("far_counts");
        if drawn && !super::regions::only_moves() {
            dc_state::unread::guild_counts(&self.stores, guild, now)
        } else {
            dc_state::unread::guild_counts_unseen(&self.stores, guild, now)
        }
    }

    #[cfg(feature = "capture")]
    pub(crate) fn script_badge(&mut self, words: &[&str], cx: &mut gpui::Context<Self>) -> String {
        if self.guild != Some(1568692564637524109)
            || std::env::var("GRAVECORD_NO_SETTINGS_WRITE").as_deref() != Ok("1")
        {
            return "badge preview requires fixture guild and settings-write guard".into();
        }
        if words == ["clear"] {
            self.capture_badge = None;
            cx.notify();
            return "badge preview cleared".into();
        }
        let Some(count) = words
            .first()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|count| *count <= 99999)
        else {
            return "usage: badge fixture <0..99999> [low] | clear".into();
        };
        let low = words.get(1) == Some(&"low");
        self.capture_badge = Some((count, low));
        cx.notify();
        format!("fixture badge preview: count={count} low={low}; view only")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_badge_adds_requests_offers_and_message_requests() {
        assert_eq!(home_badge(0, 0, 0), 0);
        assert_eq!(home_badge(2, 0, 3), 5);
        assert_eq!(home_badge(1, 1, 1), 3);
    }

    /// The rail redraws once per frame while a tile slides or it scrolls: those frames do not read every channel of
    /// every server again, a frame for a change does.
    #[cfg(feature = "capture")]
    #[test]
    fn a_rail_that_only_moves_keeps_the_counts_it_drew() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(&mut app, |root, _| {
                    root.stores.dispatch(
                        "READY",
                        &serde_json::json!({
                            "user": {"id": "1", "username": "me"},
                            "guilds": [{
                                "id": "10", "name": "Guild", "owner_id": "1",
                                "channels": [{"id": "20", "type": 0, "name": "chat"}],
                            }],
                            "private_channels": [],
                        }),
                    );
                    let mentions = |root: &Root| {
                        let guild = root.stores.guild(10).unwrap();
                        root.guild_rail_counts(guild).mentions
                    };
                    assert_eq!(mentions(root), 0);
                    // Changed in place: only a read of the channels sees it.
                    let channel = root.stores.read_states.states.entry(20).or_default();
                    channel.mention_count = 3;
                    assert_eq!(super::super::regions::as_only_moving(|| mentions(root)), 0);
                    assert_eq!(mentions(root), 3);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
