//! Tooltips on the pieces of a message's text, which are not elements and so cannot use `with_tip`: the "(edited)"
//! mark (module 861986 wraps it in the time component of module 776579, so it has the time's tooltip and its 750 ms
//! delay: the long date of `editedTimestamp`) and a timestamp markdown (`<t:...>`, module 678473: a tooltip whose text
//! is the node's full date).

use dc_state::local_time::ToLocal as _;
use super::Root;
use super::timestamps;
use super::tooltip::{Active, Body, Side, Tip};
use chrono::{DateTime, Local, TimeZone, Utc};
use gpui::{Bounds, Context, Pixels, SharedString};

/// The tooltip of the "(edited)" mark.
pub(super) fn edited_tip(at: DateTime<Utc>) -> Option<Tip> {
    Some(
        Tip::body(
            Body::Text(timestamps::full_time(at.to_local()).into()),
            Side::Top,
        )
        .after(timestamps::DELAY_MS),
    )
}

/// The tooltip of a timestamp markdown: its full date.
pub(super) fn stamp_tip(unix: i64) -> Option<Tip> {
    let at = Local.timestamp_opt(unix, 0).single()?;
    Some(Tip::body(
        Body::Text(timestamps::full_time(at).into()),
        Side::Top,
    ))
}

/// The tooltip of an emoji (module 930101, `{delay: 300, position: "top"}` of module 188645).
pub(super) fn emoji_tip(kind: super::emoji_popout::Kind) -> Tip {
    Tip::body(Body::MessageEmoji(kind), Side::Top).after(300)
}

impl Root {
    /// The pointer moved onto a piece that has a tooltip (`Some`), or off every piece of the block `base` (`None`).
    /// Opens after the tip's delay, closes on leave, as `with_tip` does for elements. The same report can come again
    /// after a repaint, and a second copy of the message (search results beside the chat) reports `None` while the
    /// pointer (`at`) is on the first, so neither may disturb the tip that is open or waiting.
    pub(super) fn message_tip(
        &mut self,
        base: String,
        window: gpui::WindowId,
        over: Option<(usize, Tip, Bounds<Pixels>)>,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mine = |key: &str| {
            key.strip_prefix(&base)
                .is_some_and(|rest| rest.starts_with('-'))
        };
        let Some((piece, tip, anchor)) = over else {
            if self.tip_pending.as_ref().is_some_and(|pending| {
                pending.window == window
                    && mine(&pending.key)
                    && !pending.anchor.is_some_and(|anchor| anchor.contains(&at))
            }) {
                self.tip_pending = None;
            }
            if self.tip.as_ref().is_some_and(|tip| {
                tip.window == Some(window) && mine(tip.key()) && !tip.anchor.contains(&at)
            }) {
                self.tip = None;
                self.wake_tips(cx);
            }
            return;
        };
        // Module 930101 `shouldShow: !f`: no tooltip while an emoji's popout is open.
        let covered = matches!(tip.body, Body::MessageEmoji(_)) && self.emoji_popout.is_some();
        if covered || self.selection.borrow().is_dragging() {
            return;
        }
        let key = SharedString::from(format!("{base}-{piece}"));
        let waiting = self.tip_pending.as_ref().is_some_and(|pending| {
            pending.window == window && pending.key == key && pending.anchor == Some(anchor)
        });
        let open = self.tip.as_ref().is_some_and(|tip| {
            tip.window == Some(window) && tip.key() == key.as_ref() && tip.anchor == anchor
        });
        if waiting || open {
            return;
        }
        if tip.delay == 0 {
            self.tip_pending = None;
            self.tip = Some(Active::new(key, tip, anchor).in_window(window));
            self.wake_tips(cx);
        } else {
            self.delay_tip(key, tip, window, Some(anchor), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_names_itself_with_colons_after_300ms() {
        use crate::ui::emoji_popout::Kind;
        let custom = Kind::Custom {
            id: 9,
            name: "wave".into(),
        };
        assert_eq!(custom.label(), ":wave:");
        assert_eq!(Kind::Standard("\u{1f602}".into()).label(), ":joy:");
        let tip = emoji_tip(custom);
        assert_eq!(tip.delay, 300);
        assert!(matches!(tip.body, Body::MessageEmoji(_)));
    }

    #[test]
    fn the_edited_mark_names_the_edit_time_after_the_times_own_delay() {
        let at = Utc.with_ymd_and_hms(2026, 11, 8, 1, 18, 0).unwrap();
        let tip = edited_tip(at).unwrap();
        assert_eq!(tip.delay, timestamps::DELAY_MS);
        match tip.body {
            Body::Text(text) => assert!(text.contains("2026"), "{text}"),
            _ => panic!("the edit time is plain text"),
        }
    }

    #[test]
    fn a_timestamp_markdown_has_a_tooltip_without_delay() {
        let tip = stamp_tip(1_794_000_000).unwrap();
        assert_eq!(tip.delay, 0);
        assert_eq!(tip.side, Side::Top);
    }
}
