//! ShowTimeoutDuration (Vencord `src/plugins/showTimeoutDuration`, GPL-3.0-or-later):
//! renders remaining timeout countdown inline beside the timeout icon and/or in its tooltip.

use chrono::{DateTime, Utc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayStyle {
    Tooltip,
    Inline,
}

impl DisplayStyle {
    pub(crate) fn from_setting(raw: &str) -> Self {
        if raw == "tooltip" {
            Self::Tooltip
        } else {
            Self::Inline
        }
    }
}

/// Formats `remaining_secs` as compact Discord-style units (`Xd Xh Xm Xs` or `0s`).
pub(crate) fn format_countdown(remaining_secs: i64) -> String {
    let mut secs = remaining_secs.max(0) as u64;
    if secs == 0 {
        return dc_intl::format("pyvjRp", &[("seconds", dc_intl::Arg::Num(0.))]);
    }
    let days = secs / 86_400;
    secs %= 86_400;
    let hours = secs / 3_600;
    secs %= 3_600;
    let minutes = secs / 60;
    secs %= 60;

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(dc_intl::format("GBLpQ8", &[("days", dc_intl::Arg::Num(days as f64))]));
    }
    if hours > 0 {
        parts.push(dc_intl::format("rhY1Rs", &[("hours", dc_intl::Arg::Num(hours as f64))]));
    }
    if minutes > 0 {
        parts.push(dc_intl::format("XIGt+W", &[("minutes", dc_intl::Arg::Num(minutes as f64))]));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(dc_intl::format("pyvjRp", &[("seconds", dc_intl::Arg::Num(secs as f64))]));
    }
    parts.join(" ")
}

/// Returns `(countdown_text, tooltip_text)` when `until > now`, else `None`.
pub(crate) fn remaining_display(
    until: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<(String, String)> {
    let secs = until.signed_duration_since(now).num_seconds();
    if secs <= 0 {
        return None;
    }
    let countdown = format_countdown(secs);
    let tooltip = dc_intl::msg!("plugin.show-timeout-duration.this-user-will-be-able-to", countdown = countdown);
    Some((countdown, tooltip))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn formats_countdown_and_tooltip() {
        let now = Utc::now();
        let until = now + Duration::seconds(90_061);
        let (countdown, tooltip) = remaining_display(until, now).unwrap();
        assert_eq!(countdown, "1d 1h 1m 1s");
        assert_eq!(
            tooltip,
            "This user will be able to communicate again in 1d 1h 1m 1s."
        );
        assert_eq!(DisplayStyle::from_setting("tooltip"), DisplayStyle::Tooltip);
        assert_eq!(
            DisplayStyle::from_setting("ssalggnikool"),
            DisplayStyle::Inline
        );
    }
}
