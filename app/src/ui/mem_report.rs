//! The main view's part of the memory report (`crate::mem_report`): what each cache and store holds, as counts and
//! bytes, with nothing that names an account, a person or a message.

use super::Root;
use crate::mem_report::{Accuracy, Row};
use crate::mem_size::Size;
use gpui::{App, Entity};
use std::mem::size_of;
use std::time::Duration;

/// Starts writing the report when it was asked for (`--mem-report`): once when the main view is built, after 5 and
/// 20 seconds, then every [`crate::mem_report::PERIOD`], for as long as the view exists.
pub(crate) fn start(root: &Entity<Root>, cx: &mut App) {
    let Some(path) = crate::mem_report::requested_path() else {
        return;
    };
    let root = root.downgrade();
    cx.spawn(async move |cx| {
        let stages = [
            (Duration::ZERO, "main view built"),
            (Duration::from_secs(5), "5 s later"),
            (Duration::from_secs(15), "20 s later"),
        ];
        let periodic = std::iter::repeat((crate::mem_report::PERIOD, "periodic"));
        for (wait, stage) in stages.into_iter().chain(periodic) {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            let Ok(rows) = root.update(cx, |root, cx| root.mem_report_rows(cx)) else {
                break;
            };
            let unfocused = cx.update(|cx| super::voice_video::client_unfocused(cx));
            crate::mem_report::write(&path, &rows, unfocused, stage);
        }
    })
    .detach();
}

fn row(name: &'static str, size: Size, accuracy: Accuracy) -> Row {
    Row {
        name,
        size,
        accuracy,
        detail: false,
    }
}

fn detail_row(name: &'static str, size: Size, accuracy: Accuracy) -> Row {
    Row {
        name,
        size,
        accuracy,
        detail: true,
    }
}

/// `count` elements of `T`, counted at their own size only (what they point to is not followed).
fn shallow<T>(count: usize) -> Size {
    Size {
        items: count,
        bytes: count * size_of::<T>(),
    }
}

impl Root {
    /// What the report file of Report a Bug says of the main view.
    pub(crate) fn held_memory(&self, cx: &App) -> crate::bug_report::memory::Held {
        let began = std::time::Instant::now();
        let rows = self.mem_report_rows(cx);
        let themes = crate::themes::in_use();
        let (plugins, held_off) = crate::plugins::with(|state| (state.on_ids().len(), !state.master));
        let [(logged_messages, _), _] =
            super::plugin_hooks::message_logger_enhanced::message_logger_enhanced_size();
        crate::bug_report::memory::Held {
            rows,
            unfocused: super::voice_video::client_unfocused(cx),
            counts: crate::bug_report::memory::Counts {
                plugins,
                plugins_held_off: held_off,
                themes: themes.themes,
                quick_css: themes.quick_css,
                wallpaper: themes.wallpaper,
                logged_messages,
                servers: self.stores.guilds.len(),
                channels: self.stores.messages.len(),
            },
            took: began.elapsed(),
        }
    }

    /// One row per cache and store. Caches count the pixels or bytes they hold; stores count their elements at their
    /// own size, which leaves out the strings and lists those point to.
    pub(crate) fn mem_report_rows(&self, cx: &App) -> Vec<Row> {
        let _ = cx;
        let mut rows = Vec::new();
        // Decoded pictures holding their pixels; those only the sprite atlas holds count their number.
        let decoded = super::image_cache::pixels_size();
        rows.push(row("images.decoded", decoded, Accuracy::Exact));
        rows.push(row(
            "images.in_atlas_only",
            Size {
                items: super::image_cache::size()
                    .items
                    .saturating_sub(decoded.items),
                bytes: 0,
            },
            Accuracy::Count,
        ));
        let refills = super::image_cache::refills();
        for (name, items) in [
            ("images.stand_ins", gpui::image_stand_ins() as usize),
            ("images.refills_asked", refills.asked),
            ("images.refills_untracked", refills.untracked),
            ("images.refills_done", refills.done),
            ("images.draw_misses", super::image_retry::draw_misses() as usize),
        ] {
            rows.push(row(name, Size { items, bytes: 0 }, Accuracy::Count));
        }
        rows.push(row(
            "images.encoded",
            Size {
                items: self.images.values().count(),
                bytes: self.images.encoded_bytes(),
            },
            Accuracy::Exact,
        ));
        // The encoded pictures split: the emoji sheet's cells, pictures the sprite atlas holds (drawn lately), the rest.
        let tracked = super::image_cache::tracked_ids();
        let (mut cells, mut drawn, mut other) = (Size::default(), Size::default(), Size::default());
        let mut thin = Size::default();
        for (key, image) in self.images.iter() {
            let part = if image.bytes().is_empty() {
                &mut thin
            } else if super::picker::is_emoji_cell_key(key) || key.starts_with("button-sprite:") {
                &mut cells
            } else if tracked.contains(&image.id) {
                &mut drawn
            } else {
                &mut other
            };
            part.add(1, image.bytes().len());
        }
        rows.push(detail_row("images.encoded.cells", cells, Accuracy::Exact));
        rows.push(detail_row("images.encoded.drawn", drawn, Accuracy::Exact));
        rows.push(detail_row(
            "images.encoded.not_drawn",
            other,
            Accuracy::Exact,
        ));
        rows.push(row("images.without_bytes", thin, Accuracy::Count));
        let (items, bytes) = super::emoji_sets::size();
        let wallpaper = crate::themes::in_use().wallpaper;
        rows.push(row(
            "images.wallpaper",
            Size {
                items: usize::from(wallpaper.is_some()),
                bytes: wallpaper.unwrap_or(0),
            },
            Accuracy::Exact,
        ));
        rows.push(row("emoji_sets", Size { items, bytes }, Accuracy::Exact));
        let (items, bytes) = super::emoji_names::size_held();
        rows.push(row("emoji_names", Size { items, bytes }, Accuracy::Exact));
        let mut generated = Size::default();
        for image in self.generated_images.borrow().values() {
            generated.add(1, image.bytes.len());
        }
        rows.push(row("images.generated", generated, Accuracy::Exact));
        let mut thumbnails = Size::default();
        for picture in self.clips.engine.ui.pictures.borrow().values().flatten() {
            thumbnails.add(1, crate::mem_size::render_bytes(picture));
        }
        rows.push(row("clips.thumbnails", thumbnails, Accuracy::Exact));
        let mut embedded = Size::default();
        for clip in self.clips.engine.clips.values() {
            embedded.add(1, clip.meta.thumbnail.capacity());
        }
        rows.push(row("clips.embedded_thumbnails", embedded, Accuracy::Exact));
        let mut sounds = crate::sounds::held();
        let soundboard = self.soundboard.decoded.lock();
        for size in [
            soundboard
                .map(|held| crate::sounds::decoded_size(held.values()))
                .unwrap_or_default(),
            super::soundmoji::decoded_held(),
        ] {
            sounds.add(size.items, size.bytes);
        }
        rows.push(row("sounds.decoded", sounds, Accuracy::Exact));
        let (bytes, application, voice) = dc_clips::recorder().held();
        rows.push(row(
            "clips.video_in_memory",
            Size {
                items: usize::from(bytes != 0),
                bytes,
            },
            Accuracy::Exact,
        ));
        rows.push(row(
            "clips.audio_packets",
            Size {
                items: application + voice,
                bytes: 0,
            },
            Accuracy::Count,
        ));
        rows.push(row(
            "animated.gif_tiles",
            Size {
                items: 0,
                bytes: self.gif_tiles.borrow().decoded_used(),
            },
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.avatars_decorations",
            self.member_avatars.borrow().perf_size(),
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.nameplates",
            self.nameplates.borrow().perf_size(),
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.profile_effects",
            self.profile_effects.borrow().perf_size(),
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.stickers",
            self.sticker_ui.player.borrow().perf_size(),
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.inline_video",
            self.inline_videos.borrow().perf_size(),
            Accuracy::Exact,
        ));
        rows.push(row(
            "animated.name_styles",
            super::name_styles::perf_size(),
            Accuracy::Exact,
        ));
        // On Windows, DirectWrite maps cached font files via `CreateFontFileReference` instead of
        // copying them onto the process heap; mark as a detail row so the count and byte size stay
        // visible without subtracting file-backed mappings from `heap allocated`.
        #[cfg(target_os = "windows")]
        rows.push(detail_row(
            "fonts.loaded",
            crate::fonts::loaded_size(),
            Accuracy::Exact,
        ));
        #[cfg(not(target_os = "windows"))]
        rows.push(row(
            "fonts.loaded",
            crate::fonts::loaded_size(),
            Accuracy::Exact,
        ));
        let mut fetched = Size::default();
        for body in self.fetched.values() {
            fetched.add(1, crate::mem_size::json_len(body));
        }
        rows.push(row("http.fetched_json", fetched, Accuracy::Estimate));
        // Not in the pinned client: MessageLoggerEnhanced's log and the messages it has seen
        // (`plugin_hooks/message_logger_enhanced.rs`).
        let [log, seen] = super::plugin_hooks::message_logger_enhanced::message_logger_enhanced_size();
        for (name, (items, bytes)) in [("plugins.message_log", log), ("plugins.messages_seen", seen)] {
            rows.push(row(name, Size { items, bytes }, Accuracy::Estimate));
        }
        // Not in the pinned client: the people IRememberYou saved, and MusicControls' lyrics.
        let people = super::plugin_hooks::i_remember_you::i_remember_you_counts();
        let people = Size {
            items: people.users,
            bytes: people.bytes,
        };
        rows.push(row("plugins.remembered_people", people, Accuracy::Estimate));
        let (items, bytes) = crate::plugins::music_controls::lyrics_size();
        rows.push(row("plugins.lyrics", Size { items, bytes }, Accuracy::Estimate));

        let stores = &self.stores;
        rows.push(row(
            "store.users",
            shallow::<dc_state::User>(stores.users.len()),
            Accuracy::Shallow,
        ));
        rows.push(row(
            "store.guilds",
            shallow::<dc_state::Guild>(stores.guilds.len()),
            Accuracy::Shallow,
        ));
        let channels: usize = stores.guilds.iter().map(|guild| guild.channels.len()).sum();
        rows.push(row(
            "store.guild_channels",
            shallow::<dc_state::Channel>(channels),
            Accuracy::Shallow,
        ));
        let threads: usize = stores.guilds.iter().map(|guild| guild.threads.len()).sum();
        rows.push(row(
            "store.threads",
            shallow::<dc_state::Thread>(threads),
            Accuracy::Shallow,
        ));
        let emojis: usize = stores.guilds.iter().map(|guild| guild.emojis.len()).sum();
        rows.push(row(
            "store.guild_emojis",
            shallow::<dc_state::GuildEmoji>(emojis),
            Accuracy::Shallow,
        ));
        let roles: usize = stores
            .guilds
            .iter()
            .map(|guild| guild.role_info.len())
            .sum();
        rows.push(row(
            "store.roles",
            shallow::<dc_state::RoleInfo>(roles),
            Accuracy::Shallow,
        ));
        rows.push(row(
            "store.private_channels",
            shallow::<dc_state::PrivateChannel>(stores.private_channels.len()),
            Accuracy::Shallow,
        ));
        let messages: usize = stores.messages.values().map(Vec::len).sum();
        rows.push(row(
            "store.messages",
            shallow::<dc_state::Message>(messages),
            Accuracy::Shallow,
        ));
        let details = stores
            .messages
            .values()
            .flatten()
            .filter_map(|message| message.extra.allocated_fields())
            .map(std::ptr::from_ref)
            .collect::<std::collections::HashSet<_>>();
        rows.push(row(
            "store.message_fields",
            shallow::<dc_state::message_kinds::MessageFields>(details.len()),
            Accuracy::Shallow,
        ));
        rows.push(row(
            "store.message_previews",
            shallow::<dc_state::Message>(stores.previews.len()),
            Accuracy::Shallow,
        ));
        rows.push(row(
            "store.members",
            shallow::<dc_state::members::Member>(stores.members.total_len()),
            Accuracy::Shallow,
        ));
        rows.push(row(
            "store.member_spare_slots",
            shallow::<dc_state::members::Member>(
                stores
                    .members
                    .total_capacity()
                    .saturating_sub(stores.members.total_len()),
            ),
            Accuracy::Shallow,
        ));
        let members: usize = stores
            .member_lists
            .values()
            .map(|list| list.rows.len())
            .sum();
        rows.push(row(
            "store.member_list_rows",
            Size {
                items: members,
                bytes: 0,
            },
            Accuracy::Count,
        ));
        rows.push(row(
            "store.presences",
            Size {
                items: stores.presences.len(),
                bytes: 0,
            },
            Accuracy::Count,
        ));
        // The flat map counts each person once. A guild's game line is
        // held in a separate record for every (guild, person) pair.
        rows.push(row(
            "store.presence.scoped",
            Size {
                items: stores.presence.len(),
                bytes: 0,
            },
            Accuracy::Count,
        ));
        let (items, bytes) = stores.presence.saved_activity_usage();
        rows.push(row(
            "store.presence.activity_bytes",
            Size { items, bytes },
            Accuracy::Exact,
        ));
        rows.push(row(
            "store.relationships",
            Size {
                items: stores.relationships.len(),
                bytes: 0,
            },
            Accuracy::Count,
        ));
        let voice: usize = stores.voice_states.values().map(Vec::len).sum();
        rows.push(row(
            "store.voice_states",
            Size {
                items: voice,
                bytes: 0,
            },
            Accuracy::Count,
        ));
        rows
    }
}
