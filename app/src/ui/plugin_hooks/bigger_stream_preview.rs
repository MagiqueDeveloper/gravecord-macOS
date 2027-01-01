//! BiggerStreamPreview (Vencord `src/plugins/biggerStreamPreview`, GPL-3.0-or-later): the user menu of someone who
//! is streaming, and the menu of a stream's tile (`stream-context`), end with a separator and "View Stream Preview"
//! (with `ScreenshareIcon`); it opens the stream's preview picture (`ApplicationStreamPreviewStore.getPreviewURL`) at
//! 1280 by 720 in the picture viewer. A preview not fetched yet is asked for (`GET /streams/<key>/preview`) and opens
//! when it arrives. Not part of the pinned client.

use super::super::Root;
use super::super::context_menu::{Act, Entry, Row, Target};
use dc_state::Id;
use gpui::Context;
use std::cell::RefCell;

const ID: &str = "BiggerStreamPreview";

fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::on(ID)
}

thread_local! {
    /// The stream whose preview was asked for from the menu and is still on its way.
    static WAITING: RefCell<Option<String>> = const { RefCell::new(None) };
}

impl Root {
    /// `getAnyStreamForUser`: the (guild, channel) where `user` is streaming (0 for a call).
    fn stream_of(&self, user: Id) -> Option<(Id, Id)> {
        self.stores.voice_states.iter().find_map(|(guild, states)| {
            states
                .iter()
                .find(|state| state.user_id == user && state.self_stream)
                .map(|state| (*guild, state.channel_id))
        })
    }

    /// Whether a menu of `user` or their stream has the row.
    pub(in crate::ui) fn stream_preview_offered(&self, user: Id) -> bool {
        on() && self.stream_of(user).is_some()
    }

    /// The user menu with the plugin's row at its end; as it is with the plugin off or nobody streaming.
    pub(in crate::ui) fn with_stream_preview_row(
        &self,
        mut items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        let Target::User { user, .. } = target else {
            return items;
        };
        if !self.stream_preview_offered(user) {
            return items;
        }
        items.push(Entry::Separator);
        items.push(Entry::Row(
            Row::new(Act::PluginViewStreamPreview, dc_intl::tr("View Stream Preview"))
                .icon("plugin_screenshare")
                .trailing("plugin_screenshare"),
        ));
        items
    }

    /// The row ran: the preview in the viewer now, or once it is fetched.
    pub(in crate::ui) fn stream_preview_view(&mut self, user: Id, cx: &mut Context<Self>) {
        let Some((guild, channel)) = self.stream_of(user) else {
            return;
        };
        let key = super::super::stream_previews::key_of(guild, channel, user);
        let name = key.to_string();
        if let Some(url) = self.stream_previews.url(&name).map(str::to_owned) {
            self.open_plain_picture(url.clone(), url, (1280, 720), cx);
            return;
        }
        WAITING.with(|waiting| *waiting.borrow_mut() = Some(name));
        self.stream_preview_want(key);
    }

    /// A preview arrived: the one the menu asked for opens.
    pub(in crate::ui) fn stream_preview_arrived(&mut self, key: &str, cx: &mut Context<Self>) {
        let waited = WAITING.with(|waiting| {
            let mut waiting = waiting.borrow_mut();
            (waiting.as_deref() == Some(key)).then(|| waiting.take())
        });
        if waited.is_none() || !on() {
            return;
        }
        if let Some(url) = self.stream_previews.url(key).map(str::to_owned) {
            self.open_plain_picture(url.clone(), url, (1280, 720), cx);
        }
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::super::test_root;
    use super::*;
    use crate::ui::call_menus::Item;
    use serde_json::json;

    /// The menu of a stream's tile ends with the row, as the user menu does.
    #[test]
    fn a_stream_tile_offers_its_preview() {
        test_root::run(ID, |root, _| {
            assert!(root.stream_preview_items(20).is_empty());
            root.stores.dispatch(
                "VOICE_STATE_UPDATE",
                &json!({"guild_id": "40", "channel_id": "42", "user_id": "20", "session_id": "v",
                    "self_stream": true}),
            );
            let items = root.stream_preview_items(20);
            assert!(matches!(
                items.as_slice(),
                [Item::Separator, Item::Line(line)] if line.label == "View Stream Preview"
            ));
            crate::plugins::update_on_this_thread(|state| {
                state.set_enabled(ID, false);
            });
            assert!(root.stream_preview_items(20).is_empty());
        });
    }
}
