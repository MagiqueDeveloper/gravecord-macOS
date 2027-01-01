//! GuildPickerDumper (`src/equicordplugins/guildPickerDumper/index.tsx`, GPL-3.0-or-later):
//! exports a server's emojis and stickers as `.zip` archives into Downloads via `Request::DownloadAll`, each file named
//! `<name>_<id>` and asked for in its largest size.

use super::super::Root;
use crate::net::Request;
use dc_state::Id;
use gpui::Context;
use serde_json::Value;

const ID: &str = "GuildPickerDumper";
const KEY_PREFIX: &str = "plugin-guild-dumper:";

fn sanitize_filename(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ if c.is_control() => '_',
            _ => c,
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        "item".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn read_in(state: &crate::plugins::State) -> bool {
    state.is_on(ID)
}

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(read_in)
}

/// An emoji's sources and its name in the archive.
fn emoji_file(id: Id, name: &str, animated: bool) -> (Vec<String>, String) {
    let ext = if animated { "gif" } else { "png" };
    (
        vec![format!(
            "https://cdn.discordapp.com/emojis/{id}.{ext}?size=512&quality=lossless"
        )],
        format!("{}_{id}.{ext}", sanitize_filename(name)),
    )
}

/// A sticker's sources and its name in the archive: an APNG is a `.png` on the server, or a GIF where that fails.
fn sticker_file(id: Id, name: &str, format_type: u64) -> (Vec<String>, String) {
    let picture = |ext: &str| {
        format!("https://media.discordapp.net/stickers/{id}.{ext}?size=4096&lossless=true")
    };
    let (urls, ext) = match format_type {
        2 => (vec![picture("png"), picture("gif")], "apng"),
        3 => (
            vec![format!("https://discord.com/stickers/{id}.json")],
            "json",
        ),
        4 => (vec![picture("gif")], "gif"),
        _ => (vec![picture("png")], "png"),
    };
    (urls, format!("{}_{id}.{ext}", sanitize_filename(name)))
}

impl Root {
    pub(in crate::ui) fn guild_dump_emojis(&mut self, guild_id: Id, cx: &mut Context<Self>) {
        let Some(guild) = self.stores.guild(guild_id) else {
            return;
        };
        if guild.emojis.is_empty() {
            self.put_app_toast(dc_intl::tr("This server has no custom emojis.").to_owned(), false, cx);
            return;
        }
        let files: Vec<(Vec<String>, String)> = guild
            .emojis
            .iter()
            .map(|emoji| emoji_file(emoji.id, &emoji.name, emoji.animated))
            .collect();
        let archive = format!("{}-emojis.zip", sanitize_filename(&guild.name));
        self.put_app_toast(
            dc_intl::msg!("plugin.guild-picker-dumper.downloading-emojis-into-downloads", files = files.len(), archive = archive),
            true,
            cx,
        );
        let _ = self.requests.send(Request::DownloadAll {
            files,
            archive,
            key: format!("{KEY_PREFIX}emojis:{guild_id}"),
        });
    }

    pub(in crate::ui) fn guild_dump_stickers(&mut self, guild_id: Id, cx: &mut Context<Self>) {
        let Some(guild) = self.stores.guild(guild_id) else {
            return;
        };
        let stickers = self.stores.stickers.guild_stickers(guild_id);
        if stickers.is_empty() {
            self.put_app_toast(dc_intl::tr("This server has no custom stickers.").to_owned(), false, cx);
            return;
        }
        let files: Vec<(Vec<String>, String)> = stickers
            .iter()
            .map(|sticker| sticker_file(sticker.id, &sticker.name, sticker.format_type))
            .collect();
        let archive = format!("{}-stickers.zip", sanitize_filename(&guild.name));
        self.put_app_toast(
            dc_intl::msg!("plugin.guild-picker-dumper.downloading-stickers-into-downloads", files = files.len(), archive = archive),
            true,
            cx,
        );
        let _ = self.requests.send(Request::DownloadAll {
            files,
            archive,
            key: format!("{KEY_PREFIX}stickers:{guild_id}"),
        });
    }

    pub(in crate::ui) fn guild_picker_dumper_answered(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if !key.starts_with(KEY_PREFIX) {
            return false;
        }
        let saved = body["saved"].as_u64().unwrap_or(0);
        let total = body["total"].as_u64().unwrap_or(0);
        if saved > 0 {
            self.put_app_toast(
                dc_intl::msg!("plugin.guild-picker-dumper.saved-of-assets-to-downloads", saved = saved, total = total),
                true,
                cx,
            );
        } else {
            self.put_app_toast(dc_intl::tr("Failed to download server assets.").to_owned(), false, cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::State;

    #[test]
    fn off_state_and_file_names_and_sizes_follow_the_original() {
        let mut state = State::default();
        assert!(!state.is_on(ID));
        state.set_enabled(ID, true);
        assert!(state.is_on(ID));
        assert_eq!(emoji_file(7, "a:b", true).1, "a_b_7.gif");
        let (urls, name) = sticker_file(42, "wave", 2);
        assert_eq!(name, "wave_42.apng");
        assert_eq!(
            urls,
            [
                "https://media.discordapp.net/stickers/42.png?size=4096&lossless=true",
                "https://media.discordapp.net/stickers/42.gif?size=4096&lossless=true",
            ]
        );
        assert_eq!(sticker_file(42, "wave", 1).1, "wave_42.png");
        assert_eq!(sticker_file(42, "wave", 3).1, "wave_42.json");
        assert_eq!(sticker_file(42, "wave", 4).1, "wave_42.gif");
    }
}
