//! The dialogs of the plugins, from the lowest to the topmost. Drawing them, Escape and what keeps typing from the
//! message box all read this one list, so a dialog in it has all three.

use super::super::Root;
use super::{
    better_image_editor, better_sessions, clip_upload, command_palette, custom_folder_icons,
    custom_user_colors, decode_base64, decor, draft_navigator, duplicate_category, edit_users,
    expression_manager, friendship_ranks, ghosted, gif_collections, gif_maker, hide_servers,
    in_role, invisible_chat, keyboard_navigation, login_with_qr, message_logger,
    message_logger_enhanced, message_tags, new_plugins_manager, passcode_lock, permissions_viewer,
    profile_sets, quoter, remix_revived, review_db, scheduled_messages, screen_recorder,
    sekai_stickers, send_timestamps, server_info, song_spotlight, timezones, translate, userpfp,
    view_raw, voice_channel_log, voice_message_transcriber, voice_messages, zip_preview,
};
use gpui::{AnyElement, Context, Window};

struct Dialog {
    /// The plugin it belongs to.
    id: &'static str,
    open: fn(&Root) -> bool,
    /// Closes what the dialog shows on top: a question or a page of its own first, then the dialog.
    close: fn(&mut Root, &mut Window, &mut Context<Root>),
    draw: fn(&mut Root, &mut Window, &mut Context<Root>) -> Vec<AnyElement>,
}

/// The dialogs drawn among those of the app.
static PAGE: &[Dialog] = &[
    Dialog {
        id: "SendTimestamps",
        open: |_| send_timestamps::is_open(),
        close: |_, _, _| send_timestamps::close(),
        draw: |root, _, cx| Vec::from_iter(root.send_timestamps_modal(cx)),
    },
    Dialog {
        id: "ServerInfo",
        open: |_| server_info::is_open(),
        close: |root, _, cx| root.server_info_close(cx),
        draw: |root, _, cx| Vec::from_iter(root.server_info_layer(cx)),
    },
    Dialog {
        id: "MessageTags",
        open: |_| message_tags::is_open(),
        close: |root, _, cx| root.close_tag_dialog(cx),
        draw: |root, window, cx| Vec::from_iter(root.message_tags_dialog(window, cx)),
    },
    Dialog {
        id: "VoiceMessages",
        open: |_| voice_messages::is_open(),
        close: |root, _, cx| root.voice_messages_close(cx),
        draw: |root, _, cx| Vec::from_iter(root.voice_messages_dialog(cx)),
    },
    Dialog {
        id: "ClipUpload",
        open: |_| clip_upload::is_open(),
        close: |root, _, cx| root.clip_upload_close(cx),
        draw: |root, _, cx| Vec::from_iter(root.clip_upload_dialog(cx)),
    },
    Dialog {
        id: "ScreenRecorder",
        open: |_| screen_recorder::is_open(),
        close: |_, _, _| screen_recorder::close(),
        draw: |root, _, cx| Vec::from_iter(root.screen_recorder_dialog(cx)),
    },
    Dialog {
        id: "HideServers",
        open: |_| hide_servers::is_open(),
        close: |_, _, _| hide_servers::close(),
        draw: |root, _, cx| Vec::from_iter(root.hidden_servers_dialog(cx)),
    },
    Dialog {
        id: "DraftNavigator",
        open: |_| draft_navigator::is_open(),
        close: |_, _, _| draft_navigator::close(),
        draw: |root, _, cx| Vec::from_iter(root.draft_navigator_layer(cx)),
    },
    Dialog {
        id: "ScheduledMessages",
        open: |_| scheduled_messages::is_open(),
        close: |_, _, _| scheduled_messages::close_modals(),
        draw: |root, _, cx| Vec::from_iter(root.scheduled_messages_layer(cx)),
    },
    Dialog {
        id: "CommandPalette",
        open: |_| command_palette::is_open(),
        close: |_, _, _| command_palette::close_modal(),
        draw: |root, _, cx| Vec::from_iter(root.command_palette_layer(cx)),
    },
    Dialog {
        id: "KeyboardNavigation",
        open: |_| keyboard_navigation::is_open(),
        close: |_, _, _| {
            keyboard_navigation::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.keyboard_navigation_layer(cx)),
    },
    Dialog {
        id: "GifCollections",
        open: |_| gif_collections::is_open(),
        close: |_, _, _| {
            gif_collections::close_modal();
        },
        draw: |root, window, cx| Vec::from_iter(root.gif_collections_dialog(window, cx)),
    },
    Dialog {
        id: "DecodeBase64",
        open: |_| decode_base64::is_open(),
        close: |_, _, _| {
            decode_base64::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.decode_base64_dialog(cx)),
    },
    Dialog {
        id: "ViewRaw",
        open: |_| view_raw::is_open(),
        close: |_, _, _| {
            view_raw::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.view_raw_dialog(cx)),
    },
    Dialog {
        id: "InRole",
        open: |_| in_role::is_open(),
        close: |_, _, _| {
            in_role::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.in_role_modal(cx)),
    },
    Dialog {
        id: "Ghosted",
        open: |_| ghosted::is_open(),
        close: |_, _, _| {
            ghosted::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.ghosted_dialog(cx)),
    },
    Dialog {
        id: "VoiceChannelLog",
        open: |_| voice_channel_log::is_open(),
        close: |_, _, _| {
            voice_channel_log::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.voice_channel_log_dialog(cx)),
    },
    Dialog {
        id: "CustomUserColors",
        open: |_| custom_user_colors::is_open(),
        close: |_, _, _| {
            custom_user_colors::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.custom_user_colors_dialog(cx)),
    },
    Dialog {
        id: "DuplicateCategory",
        open: |_| duplicate_category::is_open(),
        close: |_, _, _| {
            duplicate_category::close();
        },
        draw: |root, _, cx| Vec::from_iter(root.duplicate_category_dialog(cx)),
    },
    Dialog {
        id: "EditUsers",
        open: |_| edit_users::is_open(),
        close: |_, _, _| {
            edit_users::close();
        },
        draw: |root, window, cx| Vec::from_iter(root.edit_user_dialog(window, cx)),
    },
    Dialog {
        id: "Quoter",
        open: |_| quoter::is_open(),
        close: |_, _, cx| Root::quoter_close(cx),
        draw: |root, window, cx| Vec::from_iter(root.quoter_dialog(window, cx)),
    },
    Dialog {
        id: "GifMaker",
        open: |_| gif_maker::is_open(),
        close: |_, _, cx| Root::gif_maker_close(cx),
        draw: |root, window, cx| Vec::from_iter(root.gif_maker_dialog(window, cx)),
    },
    Dialog {
        id: "UserPFP",
        open: |_| userpfp::is_open(),
        close: |root, _, cx| root.userpfp_close(cx),
        draw: |root, window, cx| Vec::from_iter(root.userpfp_dialog(window, cx)),
    },
    Dialog {
        id: "Decor",
        open: |_| decor::is_open(),
        close: |root, _, cx| root.decor_close(cx),
        draw: |root, window, cx| Vec::from_iter(root.decor_dialog(window, cx)),
    },
    Dialog {
        id: "VoiceMessageTranscriber",
        open: |_| voice_message_transcriber::is_open(),
        close: |_, _, _| voice_message_transcriber::close(),
        draw: |root, window, cx| Vec::from_iter(root.transcriber_layer(window, cx)),
    },
    Dialog {
        id: "ZipPreview",
        open: |_| zip_preview::is_open(),
        close: |_, _, _| zip_preview::close(),
        draw: |root, window, cx| Vec::from_iter(root.zip_preview_dialog(window, cx)),
    },
    Dialog {
        id: "PermissionsViewer",
        open: |_| permissions_viewer::is_open(),
        close: |root, _, cx| root.permissions_viewer_close(cx),
        draw: |root, window, cx| Vec::from_iter(root.permissions_viewer_dialog(window, cx)),
    },
    Dialog {
        id: "MessageLogger",
        open: |_| message_logger::is_open(),
        close: |_, _, _| message_logger::close(),
        draw: |root, _, cx| Vec::from_iter(root.message_logger_dialog(cx)),
    },
    Dialog {
        id: "MessageLoggerEnhanced",
        open: |_| message_logger_enhanced::is_open(),
        close: |_, _, _| message_logger_enhanced::close(),
        draw: |root, _, cx| root.message_logger_enhanced_dialog(cx),
    },
    Dialog {
        id: "ExpressionCloner",
        open: |_| expression_manager::is_open(),
        close: |_, _, _| expression_manager::close(),
        draw: |root, _, cx| Vec::from_iter(root.expression_manager_dialogs(cx)),
    },
    Dialog {
        id: "LoginWithQR",
        open: |_| login_with_qr::is_open(),
        close: |root, _, cx| root.close_qr_modal(cx),
        draw: |root, window, cx| Vec::from_iter(root.login_with_qr_dialog(window, cx)),
    },
    Dialog {
        id: "SekaiStickers",
        open: |_| sekai_stickers::is_open(),
        close: |_, _, _| sekai_stickers::close(),
        draw: |root, window, cx| Vec::from_iter(root.sekai_stickers_dialog(window, cx)),
    },
    Dialog {
        id: "SongSpotlight",
        open: |_| song_spotlight::is_open(),
        close: |_, _, _| song_spotlight::close(),
        draw: |root, window, cx| Vec::from_iter(root.song_spotlight_dialog(window, cx)),
    },
    Dialog {
        id: "BetterImageEditor",
        open: |_| better_image_editor::is_open(),
        close: |_, _, _| better_image_editor::close(),
        draw: |root, window, cx| Vec::from_iter(root.better_image_editor_dialog(window, cx)),
    },
    Dialog {
        id: "RemixRevived",
        open: |_| remix_revived::is_open(),
        close: |_, _, _| remix_revived::close(),
        draw: |root, window, cx| Vec::from_iter(root.remix_revived_dialog(window, cx)),
    },
];

/// The dialogs drawn over everything of the app.
static TOP: &[Dialog] = &[
    Dialog {
        id: "FriendshipRanks",
        open: friendship_ranks::is_open,
        close: |root, _, _| root.plugin_friendship_rank_modal = None,
        draw: |root, _, cx| Vec::from_iter(root.friendship_rank_modal_layer(cx)),
    },
    Dialog {
        id: "BetterSessions",
        open: |_| better_sessions::is_open(),
        close: |_, _, _| {
            better_sessions::close_rename();
        },
        draw: |root, _, cx| Vec::from_iter(root.better_sessions_modal(cx)),
    },
    Dialog {
        id: "PasscodeLock",
        open: passcode_lock::is_open,
        close: |root, window, cx| {
            root.passcode_escape(window, cx);
        },
        draw: |root, _, cx| Vec::from_iter(root.passcode_dialog(cx)),
    },
    Dialog {
        id: "CustomFolderIcons",
        open: |_| custom_folder_icons::is_open(),
        close: |_, _, _| {
            custom_folder_icons::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.custom_folder_icon_modal(cx)),
    },
    Dialog {
        id: "NewPluginsManager",
        open: |_| new_plugins_manager::is_open(),
        close: |_, _, _| {
            new_plugins_manager::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.new_plugins_modal(cx)),
    },
    Dialog {
        id: "ProfileSets",
        open: |_| profile_sets::is_open(),
        close: |_, _, _| {
            profile_sets::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.profile_sets_modal(cx)),
    },
    Dialog {
        id: "InvisibleChat",
        open: |_| invisible_chat::is_open(),
        close: |_, _, _| {
            invisible_chat::close_modals();
        },
        draw: |root, _, cx| Vec::from_iter(root.invisible_chat_modals(cx)),
    },
    Dialog {
        id: "Timezones",
        open: |_| timezones::is_open(),
        close: |_, _, _| {
            timezones::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.timezones_modal(cx)),
    },
    Dialog {
        id: "Translate",
        open: |_| translate::is_open(),
        close: |_, _, _| {
            translate::close_modal();
        },
        draw: |root, _, cx| Vec::from_iter(root.translate_modal(cx)),
    },
    Dialog {
        id: "ReviewDB",
        open: |_| review_db::is_open(),
        close: |_, _, _| {
            review_db::close();
        },
        draw: |root, window, cx| Vec::from_iter(root.review_db_modal(window, cx)),
    },
];

/// What the last frame showed of the dialogs, each by its place in [`all`].
#[derive(Default)]
pub(in crate::ui) struct Shown {
    /// Open, but nothing of it was drawn (its plugin is off, its message is gone): a bit for each. Such a dialog takes
    /// no keys.
    empty: u64,
    /// The dialogs on screen, each with the number of other layers that were open under it.
    under: Vec<(usize, usize)>,
}

const _: () = assert!(PAGE.len() + TOP.len() <= u64::BITS as usize);

fn all() -> impl Iterator<Item = (usize, &'static Dialog)> {
    PAGE.iter().chain(TOP).enumerate()
}

impl Root {
    fn open_plugin_dialogs(&self) -> impl Iterator<Item = (usize, &'static Dialog)> {
        all().filter(move |(index, dialog)| {
            self.plugin_dialogs.empty & (1u64 << index) == 0 && (dialog.open)(self)
        })
    }

    pub(in crate::ui) fn plugin_dialog_count(&self) -> usize {
        self.open_plugin_dialogs().count()
    }

    pub(in crate::ui) fn plugin_dialog_names(&self) -> impl Iterator<Item = &'static str> {
        self.open_plugin_dialogs().map(|(_, dialog)| dialog.id)
    }

    pub(in crate::ui) fn page_plugin_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.draw_plugin_dialogs(PAGE, 0, window, cx)
    }

    pub(in crate::ui) fn top_plugin_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.draw_plugin_dialogs(TOP, PAGE.len(), window, cx)
    }

    fn draw_plugin_dialogs(
        &mut self,
        dialogs: &'static [Dialog],
        first: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut drawn = Vec::new();
        let others = self.layers_beside_plugin_dialogs();
        let empty_before = self.plugin_dialogs.empty;
        for (index, dialog) in (first..).zip(dialogs) {
            // Closed ones too: some do work of their own here on every frame.
            let parts = (dialog.draw)(self, window, cx);
            let open = (dialog.open)(self);
            let shown = &mut self.plugin_dialogs;
            if open && parts.is_empty() {
                shown.empty |= 1u64 << index;
            } else {
                shown.empty &= !(1u64 << index);
            }
            let known = shown.under.iter().position(|(at, _)| *at == index);
            match (known, open && !parts.is_empty()) {
                (Some(known), true) => shown.under[known].1 = shown.under[known].1.min(others),
                (Some(known), false) => {
                    shown.under.remove(known);
                }
                (None, true) => shown.under.push((index, others)),
                (None, false) => {}
            }
            drawn.extend(parts);
        }
        if self.plugin_dialogs.empty != empty_before {
            // The focus was settled before this frame knew it.
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
        drawn
    }

    fn layers_beside_plugin_dialogs(&self) -> usize {
        (self.layer_count() + self.open_layers().len()).saturating_sub(self.plugin_dialog_count())
    }

    /// Escape closes the topmost dialog, unless a menu or popout has opened over it.
    pub(in crate::ui) fn plugin_dialog_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, dialog)) = self.open_plugin_dialogs().last() else {
            return false;
        };
        let under = self
            .plugin_dialogs
            .under
            .iter()
            .find(|(at, _)| *at == index);
        if under.is_some_and(|(_, under)| self.layers_beside_plugin_dialogs() > *under) {
            return false;
        }
        (dialog.close)(self, window, cx);
        cx.notify();
        true
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use crate::ui::context_menu::Target;
    use crate::ui::menu_and_tab_tests::{GENERAL, GUILD, SERVER, run_with_plugins};
    use gpui::{Entity, VisualTestContext, point, px};
    use serde_json::json;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::channel;

    const PERSON: u64 = 3;

    /// Opens the dialog of `plugin` the way its button or menu row does.
    fn open(plugin: &str, root: &mut Root, window: &mut Window, cx: &mut Context<Root>) {
        let message = root.stores.messages[&GENERAL][0].clone();
        match plugin {
            "SendTimestamps" => root.send_timestamps_open(cx),
            "ServerInfo" => root.server_info_open(GUILD, cx),
            "MessageTags" => root.open_tag_dialog(None, cx),
            "VoiceMessages" => root.voice_messages_open(cx),
            "ClipUpload" => root.clip_upload_open(cx),
            "ScreenRecorder" => root.screen_recorder_plus_clicked(cx),
            "HideServers" => hide_servers::show(),
            "DraftNavigator" => root.open_draft_navigator(window, cx),
            "ScheduledMessages" => root.open_scheduled_messages_list(window, cx),
            "CommandPalette" => root.open_command_palette(window, cx),
            "KeyboardNavigation" => root.keyboard_navigation_open(window, cx),
            "GifCollections" => {
                let url = "https://example.org/a.gif".to_owned();
                root.gif_collections_open_create(url.clone(), url, 10, 10, cx);
            }
            "DecodeBase64" => root.open_decode_base64(&message, cx),
            "ViewRaw" => {
                let guild = root.stores.guild(GUILD).expect("a server").clone();
                root.open_view_raw_guild(&guild, cx);
            }
            "InRole" => root.open_in_role_modal(GUILD, GUILD, cx),
            "Ghosted" => root.ghosted_open(cx),
            "VoiceChannelLog" => root.open_voice_channel_log(GENERAL, cx),
            "CustomUserColors" => {
                root.open_set_custom_color(PERSON, "other".to_owned(), window, cx);
            }
            "DuplicateCategory" => root.open_duplicate_category(GENERAL, window, cx),
            "EditUsers" => root.edit_user_open(PERSON, cx),
            "Quoter" => root.quoter_open(&message, cx),
            "GifMaker" => root.gif_maker_open_message(&message, cx),
            "UserPFP" => root.userpfp_open(PERSON, cx),
            "Decor" => root.decor_open_change(cx),
            "VoiceMessageTranscriber" => {
                let url = "https://example.org/voice.ogg".to_owned();
                root.transcriber_open_options("1".to_owned(), url, cx);
            }
            "ZipPreview" => zip_preview::show(),
            "PermissionsViewer" => root.permissions_viewer_open_guild(GUILD, cx),
            "MessageLogger" => root.message_logger_open_history(message.id),
            "MessageLoggerEnhanced" => root.message_logger_enhanced_open(None, cx),
            "ExpressionCloner" => root.em_open_clone(7, 1, cx),
            "LoginWithQR" => root.open_login_with_qr_modal(cx),
            "SekaiStickers" => root.open_sekai_stickers_modal(cx),
            "SongSpotlight" => root.open_song_spotlight_manager(None, cx),
            "BetterImageEditor" => better_image_editor::show(),
            "RemixRevived" => root.open_remix_from_url("https://example.org/a.png".to_owned(), cx),
            "FriendshipRanks" => {
                root.plugin_friendship_rank_modal = Some(friendship_ranks::RankModal {
                    title: "Sprout",
                    description: "",
                    days: 1,
                    since: None,
                    rgb: [0; 3],
                    badge_text: "",
                    friend_name: "other".to_owned(),
                });
            }
            "BetterSessions" => {
                root.open_better_session_rename("a".to_owned(), "Linux", "Firefox", cx);
            }
            "PasscodeLock" => root.passcode_set_pin(cx),
            "CustomFolderIcons" => root.open_custom_folder_icon_modal(1, cx),
            "NewPluginsManager" => new_plugins_manager::show(),
            "ProfileSets" => root.open_profile_sets_save_modal(None, cx),
            "InvisibleChat" => root.open_invisible_encrypt_modal(cx),
            "Timezones" => root.open_timezone_modal(PERSON, "other".to_owned(), cx),
            "Translate" => translate::show(),
            "ReviewDB" => root.open_review_db_modal(PERSON, "other".to_owned(), cx),
            _ => panic!("nothing here opens the dialog of {plugin}"),
        }
        cx.notify();
    }

    /// The message box has the focus, then the dialog of `plugin` opens.
    fn open_over_the_message_box(
        plugin: &'static str,
        root: &Entity<Root>,
        cx: &mut VisualTestContext,
    ) {
        root.update_in(cx, |root, window, cx| {
            let page = json!([{
                "id": "1000", "channel_id": GENERAL.to_string(), "type": 0,
                "content": "aGVsbG8gd29ybGQ= https://example.org/a.gif",
                "timestamp": "2026-01-01T00:00:00Z",
                "author": {"id": PERSON.to_string(), "username": "other"},
            }]);
            root.stores.load_messages(GENERAL, &page);
            root.rebuild_rows();
            root.focus_composer(window, cx);
            cx.notify();
        });
        cx.run_until_parked();
        root.update_in(cx, |root, window, cx| open(plugin, root, window, cx));
        cx.run_until_parked();
    }

    fn shown(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<&'static str> {
        root.read_with(cx, |root, _| root.plugin_dialog_names().collect())
    }

    /// What the message box holds after `text` is typed. It is empty again afterwards.
    fn typed(text: &str, root: &Entity<Root>, cx: &mut VisualTestContext) -> String {
        cx.simulate_input(text);
        cx.run_until_parked();
        let held = root.update(cx, |root, cx| {
            root.composer.update(cx, |composer, cx| {
                let held = composer.text().to_owned();
                composer.set_text("");
                cx.notify();
                held
            })
        });
        cx.run_until_parked();
        held
    }

    fn escape(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }

    /// Runs `check` for each of `plugins` in an app of its own; what it finds wrong fails the test, all of it at once.
    fn each(
        plugins: impl IntoIterator<Item = &'static str>,
        check: fn(&'static str, &Entity<Root>, &mut VisualTestContext) -> Vec<&'static str>,
    ) {
        let mut wrong = Vec::new();
        for plugin in plugins {
            let (found, finds) = channel();
            let only: &'static [&'static str] = Box::leak(Box::new([plugin]));
            let run = catch_unwind(AssertUnwindSafe(|| {
                run_with_plugins(only, move |root, cx, _| {
                    open_over_the_message_box(plugin, root, cx);
                    let _ = found.send(check(plugin, root, cx));
                });
            }));
            match run {
                Ok(()) => wrong.extend(
                    finds
                        .iter()
                        .flatten()
                        .map(|what| format!("{plugin}: {what}")),
                ),
                Err(_) => wrong.push(format!("{plugin}: panicked")),
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn what_is_typed_over_a_dialog_stays_out_of_the_message_box() {
        each(all().map(|(_, dialog)| dialog.id), |plugin, root, cx| {
            if shown(root, cx) != [plugin] {
                return vec!["its dialog is not on screen"];
            }
            let mut wrong = Vec::new();
            // A press on a part of the dialog that takes no focus leaves it to the window.
            root.update_in(cx, |root, window, cx| {
                window.focus(&root.focus, cx);
                cx.notify();
            });
            cx.run_until_parked();
            if !typed("x", root, cx).is_empty() {
                wrong.push("a letter lands in the message box");
            }
            escape(cx);
            if !shown(root, cx).is_empty() {
                wrong.push("Escape leaves it open");
            }
            if typed("y", root, cx) != "y" {
                wrong.push("typing does not come back to the message box");
            }
            wrong
        });
    }

    #[test]
    fn a_dialog_keeps_the_focus_in_its_own_field() {
        let with_a_field = [
            "MessageTags",
            "DraftNavigator",
            "CommandPalette",
            "KeyboardNavigation",
            "CustomUserColors",
            "DuplicateCategory",
            "EditUsers",
            "UserPFP",
        ];
        each(with_a_field, |_, root, cx| {
            let in_a_field = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    window
                        .focused(cx)
                        .is_some_and(|focused| crate::editor::is_field(&focused))
                })
            };
            let mut wrong = Vec::new();
            if !in_a_field(cx) {
                wrong.push("its field has no focus once it is open");
            }
            if !typed("7", root, cx).is_empty() {
                wrong.push("a letter lands in the message box");
            }
            if !in_a_field(cx) {
                wrong.push("its field loses the focus while typing");
            }
            wrong
        });
    }

    #[test]
    fn escape_closes_what_is_on_top_first() {
        run_with_plugins(&["ServerInfo", "MessageTags"], |root, cx, _| {
            open_over_the_message_box("ServerInfo", root, cx);
            root.update_in(cx, |root, window, cx| open("MessageTags", root, window, cx));
            cx.run_until_parked();
            assert_eq!(shown(root, cx), ["ServerInfo", "MessageTags"]);
            escape(cx);
            assert_eq!(shown(root, cx), ["ServerInfo"]);

            let menu = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.context.open.is_some())
            };
            root.update(cx, |root, cx| {
                root.open_context_menu(Target::Guild(SERVER), point(px(300.), px(100.)), cx);
                cx.notify();
            });
            cx.run_until_parked();
            assert!(menu(cx));
            escape(cx);
            assert!(!menu(cx));
            assert_eq!(shown(root, cx), ["ServerInfo"]);
            escape(cx);
            assert!(shown(root, cx).is_empty());
        });
    }

    #[test]
    fn a_dialog_that_draws_nothing_takes_no_keys() {
        run_with_plugins(&["MessageLogger"], |root, cx, _| {
            open_over_the_message_box("MessageLogger", root, cx);
            assert_eq!(shown(root, cx), ["MessageLogger"]);
            // The message is not in the other channel.
            root.update(cx, |root, cx| {
                root.select(GUILD, Some(GENERAL + 1));
                cx.notify();
            });
            cx.run_until_parked();
            assert!(message_logger::is_open());
            assert!(shown(root, cx).is_empty());
            assert_eq!(typed("y", root, cx), "y");
        });
    }

    #[test]
    fn every_dialog_of_a_plugin_is_in_the_list() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/plugin_hooks");
        let list = include_str!("dialogs.rs");
        let (mut found, mut missing) = (0, Vec::new());
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let module = path.file_stem().unwrap().to_string_lossy().into_owned();
            let source = std::fs::read_to_string(&path).unwrap();
            let is_dialog = [
                "modal::render",
                "modal::backdrop(",
                "\"--background-scrim\"",
            ]
            .iter()
            .any(|part| source.contains(part));
            if module == "dialogs" || !is_dialog {
                continue;
            }
            found += 1;
            if !list.contains(&format!(" {module}::is_open")) {
                missing.push(module);
            }
        }
        assert!(found > 40, "{found}");
        assert!(missing.is_empty(), "{missing:?}");
    }
}
