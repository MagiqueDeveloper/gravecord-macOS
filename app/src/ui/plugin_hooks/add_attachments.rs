//! AddAttachments (`src/plugins/addAttachments/index.tsx`, GPL-3.0-or-later):
//! adds an upload button to the inline message edit box, hover bar, and message context menu, and takes files pasted
//! while a message is being edited.

use super::super::Root;
use crate::net::Request;
use crate::plugins::add_attachments::{can_add_attachments, existing_entries, refusal};
use dc_state::{Id, Message};
use gpui::Context;
use serde_json::Value;

const ID: &str = "AddAttachments";
const KEY: &str = "plugin-add-attachments:";

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugin_on!("AddAttachments")
}

impl Root {
    pub(in crate::ui) fn can_add_attachments_to(&self, message: &Message) -> bool {
        if !on() {
            return false;
        }
        let Some(me) = self.stores.current_user.as_ref().map(|u| u.id) else {
            return false;
        };
        let can_send = if let Some(ch) = self.current_channel() {
            self.can_in_channel(
                ch,
                dc_state::permissions::SEND_MESSAGES | dc_state::permissions::ATTACH_FILES,
            )
        } else {
            self.current_dm().is_some()
        };
        can_add_attachments(
            me,
            message.author.id,
            message.kind,
            message.flags,
            message.attachments.len(),
            can_send,
        )
    }

    /// `chooseAttachments`: the file dialog, then [`Self::add_attachments_send`].
    pub(in crate::ui) fn add_attachments_pick_for(
        &mut self,
        channel: Id,
        message_id: Id,
        cx: &mut Context<Self>,
    ) {
        if !on() {
            return;
        }
        crate::plugins::note(ID);
        let picked = super::super::native_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(dc_intl::tr("Add Attachments").into()),
            },
            super::super::native_dialog::ALL_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |root, cx| {
                root.add_attachments_send(channel, message_id, paths, cx);
            });
        })
        .detach();
    }

    /// `handlePaste`: files pasted while a message is being edited are added to that message. True when they were
    /// taken.
    pub(in crate::ui) fn add_attachments_paste(
        &mut self,
        item: &gpui::ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        if !on() {
            return false;
        }
        let Some(message) = self.editing.as_ref().map(|(message, _)| *message) else {
            return false;
        };
        let Some(channel) = self.message_channel(message) else {
            return false;
        };
        let files = super::super::paste::clipboard_files(item);
        if files.is_empty() {
            return false;
        }
        self.add_attachments_send(channel, message, files, cx);
        true
    }

    /// `addAttachments`: too many files for the message send nothing.
    fn add_attachments_send(
        &mut self,
        channel: Id,
        message: Id,
        paths: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(existing) = self
            .stores
            .messages
            .get(&channel)
            .and_then(|list| list.iter().find(|known| known.id == message))
            .map(|known| known.attachments.clone())
        else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        if let Some(refusal) = refusal(existing.len(), paths.len()) {
            self.put_critical_toast(refusal, cx);
            return;
        }
        self.put_icon_toast(
            dc_intl::tr("Uploading, this can take a while...").to_owned(),
            ("icons/plugin_clock.svg", "--text-default"),
            cx,
        );
        let _ = self.requests.send(Request::PluginAddAttachments {
            key: format!("{KEY}{channel}:{message}:{}", paths.len()),
            channel,
            message,
            existing: existing_entries(&existing),
            paths,
        });
    }

    pub(in crate::ui) fn add_attachments_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(rest) = key.strip_prefix(KEY) else {
            return false;
        };
        if body["ok"].as_bool() == Some(true) {
            if let Some((ch_str, _)) = rest.split_once(':')
                && let Ok(ch_id) = ch_str.parse::<Id>()
                && let Some(parsed) = dc_state::Message::from_value(&body["body"])
                && let Some(msgs) = self.stores.messages.get_mut(&ch_id)
                && let Some(slot) = msgs.iter_mut().find(|m| m.id == parsed.id)
            {
                *slot = parsed;
            }
            let one = rest.rsplit(':').next() == Some("1");
            self.show_success_toast(
                dc_intl::tr(if one {
                    "Attachment added successfully!"
                } else {
                    "Attachments added successfully!"
                })
                .to_owned(),
                cx,
            );
            cx.notify();
        } else {
            let msg = body["message"]
                .as_str()
                .unwrap_or(dc_intl::tr("Failed to add attachments."))
                .to_owned();
            self.put_critical_toast(msg, cx);
        }
        true
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::super::test_root::{ME, run};
    use super::*;
    use gpui::AppContext as _;
    use serde_json::json;

    #[test]
    fn files_pasted_into_an_edit_go_to_the_message() {
        run(ID, |root, cx| {
            let me = json!({"id": ME.to_string(), "username": "me", "discriminator": "0"});
            root.stores.messages.insert(
                41,
                vec![
                    Message::from_value(&json!({
                        "id": "900", "channel_id": "41", "author": me, "content": "a", "type": 0,
                        "timestamp": "2026-01-01T00:00:00.000Z", "attachments": []
                    }))
                    .unwrap(),
                ],
            );
            root.guild = Some(40);
            root.channel = Some(41);
            let copied = |count: usize| gpui::ClipboardItem {
                entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                    (0..count)
                        .map(|index| std::path::PathBuf::from(format!("{index}.txt")))
                        .collect(),
                ))],
            };
            // Without an edit the paste is the composer's.
            assert!(!root.add_attachments_paste(&copied(1), cx));
            let editor =
                cx.new(|cx| crate::editor::Editor::new(super::super::super::editor_style(), cx));
            root.editing = Some((900, editor));
            assert!(root.add_attachments_paste(&copied(1), cx));
            let said = |root: &Root| root.app_toast.as_ref().map(|toast| toast.message.clone());
            assert_eq!(
                said(root).as_deref(),
                Some("Uploading, this can take a while...")
            );
            // More than ten in all sends nothing and says so.
            assert!(root.add_attachments_paste(&copied(11), cx));
            assert_eq!(
                said(root).as_deref(),
                Some("You can only add 10 more attachments to this message.")
            );
        });
    }
}
