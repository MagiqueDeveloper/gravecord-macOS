//! Capture only: `youtube <verb>` drives the YouTube cards and says what their player reports. `demo <video id>
//! [title]` puts a message with the video into the open channel (memory only); `width <px>` gives the chat's cards
//! that much room; `info` prints the card that plays, `log` what was sent to its player and what it answered since the
//! last `log`, `where` the middle of every control in the window; `still` asks the player for a picture of its page and
//! draws it in the box, as the page itself is a window of its own that no picture of the app has, and `live` ends that.
//! `menu` prints the open menu as it reads: `>` opens a submenu, `[x]` counts or is on. A part `@words` is the row of the
//! menu that starts with these words, `_` standing for a space.
//! The harness itself runs `until <what> <seconds>`, `click <part> [at]`, `hover <part> [at]` and `drag <part> <from>
//! <to>` (or `hold` and, later, `drop`) with [`spot`], through the window as a mouse does. The player of a capture build is never heard.

use super::session::Clock;
use super::Cards;
use super::menu::{Entry, Kind, contents, row_key};
use crate::net::Update;
use crate::ui::provider_player::ANCHOR;
use crate::ui::Root;
use dc_webhost::youtube_player::{Command, Report};
use gpui::{Context, Pixels, Point, point, px};
use serde_json::json;
use std::time::Instant;

const MAX_LOG: usize = 400;

/// Where the part of the card drawn last is, by its tag without `youtube-`: `at` is the share of its width.
pub(crate) fn spot(part: &str, at: Option<f32>) -> Option<Point<Pixels>> {
    let tag = format!("youtube-{part}");
    let (_, [x, y, width, height]) = crate::parity::snapshot()
        .into_iter()
        .find(|(id, _)| *id == tag)?;
    Some(point(
        px(x + width * at.unwrap_or(0.5)),
        px(y + height / 2.),
    ))
}

impl Cards {
    pub(super) fn write(&mut self, line: String) {
        if self.log.len() < MAX_LOG {
            let at = chrono::Utc::now().format("%S%.3f");
            self.log.push(format!("{at} {line}"));
        }
    }

    pub(super) fn note(&mut self, report: &Report) {
        let line = match report {
            // The time alone is told twice a second: `info` has it.
            Report::Info(info) if info.state.is_none() && info.rates.is_none() => {
                if info.volume.is_none() && info.muted.is_none() {
                    return;
                }
                format!("volume {:?} muted {:?}", info.volume, info.muted)
            }
            Report::Info(info) => format!(
                "info state {:?} at {:?} rate {:?} volume {:?} muted {:?} live {:?}",
                info.state, info.position, info.rate, info.volume, info.muted, info.live
            ),
            Report::Captions(tracks) => format!("captions {}", tracks.len()),
            Report::Details(details) => format!(
                "details {:?} {} of {} wished {:?}, {:?}, audio {:?} of {}, languages {}, text {:?}, stable {:?}, \
                 loop {:?}, stats {:?}, board {}, chapters {}",
                details.video,
                details.quality.as_deref().unwrap_or("-"),
                details.qualities.len(),
                details.wish,
                details.size,
                details.audio.iter().find(|track| track.chosen).map(|track| &track.name),
                details.audio.len(),
                details.languages.len(),
                details.text,
                details.stable,
                details.looped,
                details.stats,
                details.board.is_some(),
                details.chapters.len()
            ),
            other => format!("{other:?}"),
        };
        self.write(format!("< {line}"));
    }

    /// The player's view was shown, or hidden for a layer over it.
    pub(in crate::ui) fn note_view(&mut self, visible: bool) {
        self.write(format!("view {}", if visible { "shows" } else { "is away" }));
    }

    /// What the player's page draws for the pointer on the line.
    pub(super) fn peeked(&mut self, told: &str) {
        let read = serde_json::from_str::<serde_json::Value>(told).unwrap_or_default();
        self.write(format!(
            "= peek {} {} at {} layers {}",
            read["time"],
            read["name"],
            read["left"],
            read["layers"].as_array().map_or(0, Vec::len)
        ));
    }

    pub(super) fn sent(&mut self, command: &Command) {
        if !matches!(command, Command::Listen | Command::Subscribe(_)) {
            self.write(format!("> {command:?}"));
        }
    }
}

impl Root {
    pub(crate) fn script_youtube(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["info"] => self.youtube_info(),
            ["log"] => {
                let lines = std::mem::take(&mut self.youtube_cards.borrow_mut().log);
                format!("youtube: log\n  {}", lines.join("\n  "))
            }
            ["where"] => self.youtube_where(),
            ["menu"] => {
                let lines: Vec<String> = self
                    .youtube_menu_rows()
                    .into_iter()
                    .map(|(key, entry)| {
                        let mark = match entry.kind {
                            Kind::Separator => "---".to_owned(),
                            Kind::Opens(_) => format!("> {}", entry.note),
                            Kind::Picks(on, _) | Kind::Turns(on, _) => {
                                if on { "[x]" } else { "[ ]" }.to_owned()
                            }
                            Kind::Does(_) => String::new(),
                        };
                        format!("{key} {} {mark}", entry.label)
                    })
                    .collect();
                format!("youtube: menu\n  {}", lines.join("\n  "))
            }
            ["width", width] => {
                self.media_width_override.set(width.parse().ok());
                cx.notify();
                format!("youtube: width {width}")
            }
            ["still"] => {
                self.web_frames.stills.pin(ANCHOR, true);
                self.provider_player_picture();
                cx.notify();
                "youtube: still".to_owned()
            }
            ["live"] => {
                self.web_frames.stills.pin(ANCHOR, false);
                cx.notify();
                "youtube: live".to_owned()
            }
            ["demo", id, title @ ..] => self.youtube_demo(id, &title.join(" "), cx),
            _ => "youtube: wants demo, width, info, log, where, menu, still or live".to_owned(),
        }
    }

    /// The rows of the open panels, with the keys they are drawn under.
    fn youtube_menu_rows(&self) -> Vec<(String, Entry)> {
        let cards = self.youtube_cards.borrow();
        let (Some(menu), Some(playing)) = (&cards.menu, &cards.playing) else {
            return Vec::new();
        };
        let panels = menu.panels.iter().enumerate();
        panels
            .flat_map(|(depth, panel)| {
                let rows = contents(panel.page, &playing.session, Instant::now());
                let rows = rows.into_iter().enumerate();
                rows.map(move |(at, row)| (row_key(depth, at), row))
            })
            .collect()
    }

    /// The middle of the last open panel's row that starts with `words`.
    pub(crate) fn youtube_menu_spot(&self, words: &str) -> Option<Point<Pixels>> {
        let words = words.replace('_', " ");
        let rows = self.youtube_menu_rows();
        let (key, _) = rows
            .iter()
            .rev()
            .find(|(_, row)| row.label.starts_with(&words))?;
        let anchors = self.tip_anchors.borrow();
        Some(anchors.get(key.as_str())?.center())
    }

    fn youtube_demo(&mut self, id: &str, title: &str, cx: &mut Context<Self>) -> String {
        let Some(channel) = self.channel else {
            return "youtube: no channel is open".to_owned();
        };
        let now = chrono::Utc::now();
        let message = ((now.timestamp_millis() - 1_420_070_400_000) as u64) << 22;
        let page = format!("https://www.youtube.com/watch?v={id}");
        let poster = format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg");
        let title = if title.is_empty() { "A video on YouTube" } else { title };
        let data = json!({
            "id": message.to_string(), "channel_id": channel.to_string(), "type": 0, "flags": 0,
            "content": page, "author": {"id": "900", "username": "ada"},
            "timestamp": now.to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
            "attachments": [], "mentions": [], "mention_roles": [],
            "embeds": [{
                "type": "video", "url": page, "color": 16_711_680, "title": title,
                "description": "The description of a video, which only a plugin shows under its card.",
                "provider": {"name": "YouTube", "url": "https://www.youtube.com"},
                "author": {"name": "A Channel", "url": "https://www.youtube.com/@channel"},
                "thumbnail": {"url": poster, "proxy_url": poster, "width": 1280, "height": 720},
                "video": {"url": format!("https://www.youtube.com/embed/{id}"), "width": 1280, "height": 720}
            }]
        });
        let name = "MESSAGE_CREATE".to_owned();
        self.update(Update::Dispatch { name, data }, cx);
        cx.notify();
        format!("youtube: message {message}")
    }

    fn youtube_info(&self) -> String {
        let cards = self.youtube_cards.borrow();
        let kept = format!(
            "over {} refused {} lengths {:?}",
            cards.over.len(),
            cards.refused.len(),
            cards.lengths
        );
        let Some(playing) = &cards.playing else {
            return format!("youtube: nothing plays; {kept}");
        };
        let now = Instant::now();
        let session = &playing.session;
        format!(
            "youtube: {} on {:?}, at {:.2}, heard {:?}, stored {:?}, full {}, menu {:?}, {:?}; {kept}",
            playing.video.id,
            session.site(),
            session.position(now),
            session.heard(),
            crate::ui::voice_message::stored_volume(),
            cards.full.is_some(),
            cards
                .menu
                .as_ref()
                .map(|menu| menu.panels.iter().map(|panel| panel.page).collect::<Vec<_>>()),
            session.look(now)
        )
    }

    /// Whether the card that plays, or the one that did, came to `what`: `video`, `ad`, `live`, `captions`, `over` or
    /// `refused`.
    pub(crate) fn youtube_came_to(&self, what: &str) -> bool {
        let cards = self.youtube_cards.borrow();
        match what {
            "over" => return !cards.over.is_empty(),
            "refused" => return !cards.refused.is_empty(),
            _ => {}
        }
        let Some(playing) = &cards.playing else {
            return false;
        };
        let look = playing.session.look(Instant::now());
        match what {
            "video" => look.playing && matches!(look.clock, Clock::Time { at: 1.., .. }),
            "ad" => matches!(look.clock, Clock::Ad { .. }),
            "live" => matches!(look.clock, Clock::Live),
            "captions" => look.captions.is_some(),
            _ => false,
        }
    }

    fn youtube_where(&self) -> String {
        let anchors = self.tip_anchors.borrow();
        let mut lines: Vec<String> = anchors
            .iter()
            .filter(|(key, _)| key.starts_with("youtube-"))
            .map(|(key, bounds)| {
                let middle = bounds.center();
                format!("{key} {:.0} {:.0}", f32::from(middle.x), f32::from(middle.y))
            })
            .collect();
        lines.sort();
        let line = self.youtube_cards.borrow().line;
        format!("youtube: where\n  {}\n  line {line:?}", lines.join("\n  "))
    }
}
