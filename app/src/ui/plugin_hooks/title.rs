//! Title (`src/equicordplugins/title`, GPL-3.0-or-later):
//! replaces the application's name in the window title with a custom string. Also the titles themselves: the open
//! channel before the name, as the pinned client has them (module 726249).

use super::super::Root;
use crate::plugins::State;
use dc_state::{ChannelKind, Guild, Id};
use gpui::Window;

const ID: &str = "Title";

pub(super) fn read_title_in(state: &State) -> Option<String> {
    if !state.is_on(ID) {
        return None;
    }
    let title = state
        .value(ID, "title")
        .as_str()
        .unwrap_or("Equicord")
        .trim()
        .to_owned();
    (!title.is_empty()).then_some(title)
}

pub(crate) fn window_base_title(default_title: &str) -> String {
    if crate::plugins::bypassed() {
        return default_title.to_owned();
    }
    crate::plugins::with(read_title_in).unwrap_or_else(|| default_title.to_owned())
}

/// `subsection | location - name` of module 726249, with what is known of them.
fn page_title(channel: Option<String>, server: Option<&str>, name: &str) -> String {
    match (channel, server) {
        (Some(channel), Some(server)) => format!("{channel} | {server} - {name}"),
        (Some(channel), None) => format!("{channel} - {name}"),
        (None, Some(server)) => format!("{server} - {name}"),
        (None, None) => name.to_owned(),
    }
}

impl Root {
    /// The open channel's name in the main window's title: `#` before a text channel, `@` before a person.
    fn title_channel(&self, server: Option<&Guild>, id: Id) -> Option<String> {
        if let Some(server) = server {
            if let Some(channel) = server.channels.iter().find(|channel| channel.id == id) {
                let name = self.clean_channel_display_name(channel);
                return Some(match channel.kind {
                    ChannelKind::Text => format!("#{name}"),
                    _ => name,
                });
            }
            let thread = server.threads.iter().find(|thread| thread.id == id)?;
            return Some(thread.name.clone());
        }
        let private = self.stores.private_channels.iter().find(|dm| dm.id == id)?;
        let name = self.private_channel_name(private);
        Some(if private.kind == 1 {
            format!("@{name}")
        } else {
            name
        })
    }

    /// The popped-out call window's title: its channel's name (`computeChannelName`), nothing of it while locked.
    pub(in crate::ui) fn call_popout_title(&self) -> String {
        let name = self
            .call
            .as_ref()
            .filter(|_| !super::passcode_lock::locked())
            .and_then(|call| {
                if let Some(server) = self.stores.guild(call.guild) {
                    let channel = server.channels.iter().find(|channel| channel.id == call.channel)?;
                    return Some(self.clean_channel_display_name(channel));
                }
                let private = &self.stores.private_channels;
                let private = private.iter().find(|dm| dm.id == call.channel)?;
                Some(self.private_channel_name(private))
            });
        name.unwrap_or_else(|| window_base_title("gravecord"))
    }

    pub(in crate::ui) fn sync_window_title(&mut self, window: &mut Window) {
        if self.activities.oauth_title_active {
            return;
        }
        let name = window_base_title(crate::branding::PRODUCT_NAME);
        let wanted = if super::passcode_lock::locked() {
            name
        } else {
            let server = self.guild.and_then(|id| self.stores.guild(id));
            let channel = self.channel.and_then(|id| self.title_channel(server, id));
            page_title(channel, server.map(|server| server.name.as_str()), &name)
        };
        if self.plugin_window_title.as_deref() != Some(wanted.as_str()) {
            self.plugin_window_title = Some(wanted.clone());
            window.set_window_title(&wanted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_title_names_the_channel_and_its_server() {
        let title = |channel: Option<&str>, server| {
            page_title(channel.map(str::to_owned), server, "gravecord")
        };
        assert_eq!(title(Some("#general"), Some("Guild")), "#general | Guild - gravecord");
        assert_eq!(title(Some("@Alice"), None), "@Alice - gravecord");
        assert_eq!(title(None, Some("Guild")), "Guild - gravecord");
        assert_eq!(title(None, None), "gravecord");
    }

    #[test]
    fn off_state_and_custom_title_follow_title_plugin() {
        assert_eq!(read_title_in(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert_eq!(read_title_in(&state).as_deref(), Some("Equicord"));
        state.set_value(ID, "title", &json!("My Client"));
        assert_eq!(read_title_in(&state).as_deref(), Some("My Client"));
        state.set_value(ID, "title", &json!("   "));
        assert_eq!(read_title_in(&state), None);
    }
}
