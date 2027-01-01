//! OpenInMpv (Equicord `src/equicordplugins/openInMpv`, GPL-3.0-or-later): "Open in mpv" in the menu of a video and
//! among the buttons over it starts the mpv of this computer with the video's address, and with the plugin's switch on
//! the first click on a video does so too, unless a modifier key is held. Only `https` addresses of Discord's own media
//! hosts are given to mpv, after `--`, so that no address can be an option or a script. Not part of the pinned client.

use super::super::menu::Hit;
use super::super::tooltip::{Side, Tip};
use super::super::{Root, color, icon};
use crate::parity::Parity as _;
use gpui::{AnyElement, ClickEvent, Context, SharedString, div, prelude::*, px};
use serde_json::Value;

const ID: &str = "OpenInMpv";

/// `ALLOWED_HOSTS`.
const HOSTS: [&str; 4] = [
    "cdn.discordapp.com",
    "media.discordapp.net",
    "images-ext-1.discordapp.net",
    "images-ext-2.discordapp.net",
];
/// `VIDEO_EXTENSION`.
const VIDEOS: [&str; 7] = ["mp4", "m4v", "webm", "mov", "mkv", "ogv", "avi"];

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(|state| state.is_on(ID))
}

/// Whether the first click on a video opens it in mpv (`openOnClick`).
pub(in crate::ui) fn on_click() -> bool {
    on() && crate::plugins::with(|state| state.value(ID, "openOnClick") == Value::Bool(true))
}

/// `getDiscordMediaUrl`.
fn media_url(url: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(url).ok()?;
    let plain = parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none();
    (plain && HOSTS.contains(&parsed.host_str()?)).then_some(parsed)
}

/// `isVideoUrl`.
fn is_video(url: &url::Url) -> bool {
    let name = url.path().rsplit('/').next().unwrap_or_default();
    name.rsplit_once('.').is_some_and(|(_, ending)| {
        VIDEOS
            .iter()
            .any(|video| ending.eq_ignore_ascii_case(video))
    })
}

/// What the program is started with.
fn arguments(url: &url::Url) -> [&str; 7] {
    [
        "--force-window=immediate",
        "--loop-file=inf",
        "--keep-open=yes",
        "--ytdl=no",
        "--access-references=no",
        "--",
        url.as_str(),
    ]
}

/// Starts mpv and leaves it to itself. A test or a capture starts nothing.
fn start(url: &url::Url) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let arguments = arguments(url);
    if cfg!(any(test, feature = "capture")) {
        crate::inert::note(&format!("mpv {}", arguments.join(" ")));
        return Ok(());
    }
    let mut started = Command::new("mpv")
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Its end is waited for, so that a closed mpv does not stay in the process list.
    std::thread::spawn(move || started.wait());
    Ok(())
}

/// The video of what a message's menu was opened on, as mpv gets it.
pub(in crate::ui) fn of_hit(hit: Option<&Hit>) -> Option<String> {
    if !on() {
        return None;
    }
    match hit? {
        // A player says itself that it is one, whatever its address looks like.
        Hit::Video { url, src } => media_url(url).or_else(|| media_url(src)),
        Hit::Link { url, .. } | Hit::Media { url, .. } => media_url(url).filter(is_video),
        Hit::Sticker { .. } | Hit::Emoji { .. } => None,
    }
    .map(String::from)
}

/// Whether the menu of the large picture gets the row, for the picture's `url`.
pub(in crate::ui) fn for_picture(url: &str) -> bool {
    on() && media_url(url).as_ref().is_some_and(is_video)
}

impl Root {
    pub(in crate::ui) fn open_in_mpv(&mut self, url: &str, cx: &mut Context<Self>) {
        let Some(url) = media_url(url) else {
            return;
        };
        crate::plugins::note(ID);
        if let Err(error) = start(&url) {
            let text = if error.kind() == std::io::ErrorKind::NotFound {
                dc_intl::t("plugin.open-in-mpv.missing").to_owned()
            } else {
                dc_intl::t!("plugin.open-in-mpv.failed", error = error.to_string())
            };
            self.put_app_toast(text, false, cx);
        }
    }

    /// `handleVideoClick`: whether a click on a video that has not played yet went to mpv.
    pub(in crate::ui) fn open_in_mpv_clicked(
        &mut self,
        url: &str,
        event: &ClickEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let held = event.modifiers();
        if held.alt || held.shift || held.control || held.platform || media_url(url).is_none() {
            return false;
        }
        self.open_in_mpv(url, cx);
        true
    }

    /// The button over a video, before the others.
    pub(in crate::ui) fn open_in_mpv_button(
        &self,
        id: dc_state::Id,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() || media_url(url).is_none() {
            return None;
        }
        let url = url.to_owned();
        let button = div()
            .id(("vp-mpv", id))
            .parity("open-in-mpv")
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(color("--interactive-text-default"))
            .hover(|s| {
                s.bg(color("--interactive-background-hover"))
                    .text_color(color("--interactive-text-hover"))
            })
            .child(icon(
                "plugin_play_external",
                20.,
                "--interactive-text-default",
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_in_mpv(&url, cx);
                cx.stop_propagation();
            }));
        let tip = Tip::text(dc_intl::t("plugin.open-in-mpv.open"), Side::Top);
        let key = SharedString::from(format!("vp-mpv-{id}"));
        Some(self.with_tip(key, tip, button, cx).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpv_gets_only_media_of_discord() {
        let video = "https://cdn.discordapp.com/attachments/1/2/clip.MP4?ex=1&is=2";
        let url = media_url(video).unwrap();
        assert!(is_video(&url));
        assert_eq!(arguments(&url)[5..], ["--", video]);
        for host in HOSTS {
            assert!(media_url(&format!("https://{host}/a")).is_some());
        }
        for other in [
            "http://cdn.discordapp.com/a.mp4",
            "https://cdn.discordapp.com.example.org/a.mp4",
            "https://cdn.discordapp.com:8443/a.mp4",
            "https://me@cdn.discordapp.com/a.mp4",
            "https://me:key@cdn.discordapp.com/a.mp4",
            "https://example.org/a.mp4",
            "file:///C:/a.mp4",
            "--script=a.lua",
        ] {
            assert_eq!(media_url(other), None, "{other}");
        }
    }

    #[test]
    fn a_video_is_told_by_the_ending_of_its_name() {
        let video = |path: &str| {
            is_video(&media_url(&format!("https://media.discordapp.net/{path}")).unwrap())
        };
        assert!(video("a/b.webm") && video("external/x/https/example.org/b.mov?width=1"));
        for other in ["a/b.png", "a.mp4/b", "a/mp4", "a/b.png?name=a.mp4", ""] {
            assert!(!video(other), "{other}");
        }
    }
}
