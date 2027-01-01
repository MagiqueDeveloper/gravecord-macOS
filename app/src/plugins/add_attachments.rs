//! AddAttachments (`src/plugins/addAttachments/index.tsx`, GPL-3.0-or-later):
//! pure eligibility and attachment payload helpers for appending files to sent messages.

use dc_state::{Attachment, Id, VOICE_MESSAGE_FLAG, message_kinds};
use serde_json::{Value, json};

pub(crate) const MAX_ATTACHMENTS: usize = 10;

/// Matches upstream `canAddAttachments`: own DEFAULT or REPLY non-voice message with fewer than 10 attachments.
pub(crate) fn can_add_attachments(
    me: Id,
    author: Id,
    kind: u64,
    flags: u64,
    existing_count: usize,
    can_send: bool,
) -> bool {
    can_send
        && me == author
        && matches!(kind, message_kinds::DEFAULT | message_kinds::REPLY)
        && (flags & VOICE_MESSAGE_FLAG == 0)
        && existing_count < MAX_ATTACHMENTS
}

/// What is said instead of adding `more` files to a message with `existing` ones, when they are too many.
pub(crate) fn refusal(existing: usize, more: usize) -> Option<String> {
    if existing + more <= MAX_ATTACHMENTS {
        return None;
    }
    Some(match MAX_ATTACHMENTS.saturating_sub(existing) {
        0 => dc_intl::tr("You cannot add more attachments to this message.").to_owned(),
        1 => dc_intl::tr("You can only add 1 more attachment to this message.").to_owned(),
        left => dc_intl::msg!("plugin.add-attachments.you-can-only-add-more-attachments", left = left),
    })
}

/// Builds minimal `attachments` entries preserving existing files when patching a message.
pub(crate) fn existing_entries(attachments: &[Attachment]) -> Vec<Value> {
    attachments
        .iter()
        .map(|att| {
            let mut obj = json!({
                "id": att.id.to_string(),
                "filename": att.filename,
            });
            if let Some(desc) = att.description.as_deref().filter(|s| !s.trim().is_empty()) {
                obj["description"] = json!(desc);
            }
            obj
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_matches_upstream_rules() {
        assert!(can_add_attachments(10, 10, 0, 0, 0, true));
        assert!(can_add_attachments(10, 10, 19, 0, 9, true));
        assert!(!can_add_attachments(10, 11, 0, 0, 0, true));
        assert!(!can_add_attachments(10, 10, 0, 0, 10, true));
        assert!(!can_add_attachments(10, 10, 0, VOICE_MESSAGE_FLAG, 0, true));
        assert!(!can_add_attachments(10, 10, 7, 0, 0, true));
        assert!(!can_add_attachments(10, 10, 0, 0, 0, false));
        assert_eq!(refusal(7, 3), None);
        assert_eq!(
            refusal(9, 2).as_deref(),
            Some("You can only add 1 more attachment to this message.")
        );
        assert_eq!(
            refusal(12, 1).as_deref(),
            Some("You cannot add more attachments to this message.")
        );
    }

    #[test]
    fn existing_entries_keep_id_filename_and_description() {
        let items = vec![Attachment {
            id: 42,
            filename: "note.png".to_owned(),
            description: Some("alt text".to_owned()),
            ..Attachment::default()
        }];
        let out = existing_entries(&items);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], "42");
        assert_eq!(out[0]["filename"], "note.png");
        assert_eq!(out[0]["description"], "alt text");
    }
}
