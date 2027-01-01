//! HideUserPresence: a local list of user IDs. Only the display changes.
use super::super::{
    Root,
    context_menu::{Act, Entry, Row, Target},
};
use crate::plugins::{self, State};
use dc_state::Id;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashSet, sync::Arc};

const ID: &str = "HideUserPresence";

fn user_id(row: &Value) -> Option<Id> {
    let text = row.get("userId")?.as_str()?.trim();
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<Id>().ok().filter(|id| *id != 0)
}

pub(in crate::ui) fn id_error(row: &Value) -> Option<String> {
    let text = row.get("userId")?.as_str()?.trim();
    (!text.is_empty() && user_id(row).is_none())
        .then(|| dc_intl::tr("Enter a numeric Discord user ID.").to_owned())
}

fn selected_in(state: &State) -> HashSet<Id> {
    if !state.is_on(ID) {
        return HashSet::new();
    }
    let rows = state.value(ID, "hiddenUsers");
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(user_id)
        .collect()
}

// Parsing the setting is proportional to the list length. Share one set per settings revision.
thread_local! {
    static CACHE: RefCell<Option<(u64, Arc<HashSet<Id>>)>> = const { RefCell::new(None) };
}

pub(in crate::ui) fn selection() -> Arc<HashSet<Id>> {
    let rev = plugins::revision();
    CACHE.with(|cell| {
        if let Some((old, users)) = cell.borrow().as_ref()
            && *old == rev
        {
            return users.clone();
        }
        let users = if plugins::bypassed() {
            HashSet::new()
        } else {
            plugins::with(selected_in)
        };
        let users = Arc::new(users);
        cell.replace(Some((rev, users.clone())));
        users
    })
}

fn toggle_in(state: &mut State, user: Id) {
    if user == 0 || !state.is_on(ID) {
        return;
    }
    let mut rows = state.value(ID, "hiddenUsers");
    let Some(list) = rows.as_array_mut() else {
        return;
    };
    let before = list.len();
    list.retain(|row| user_id(row) != Some(user));
    if list.len() == before {
        list.push(json!({"userId":user.to_string()}));
    }
    state.set_value(ID, "hiddenUsers", &rows);
}

impl Root {
    pub(in crate::ui) fn hidden_presence_title(&self, entry: &Value, empty: bool) -> String {
        if empty {
            return dc_intl::tr("Add a user").to_owned();
        }
        let Some(id) = user_id(entry) else {
            return dc_intl::tr("User ID").to_owned();
        };
        if self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == id)
        {
            return dc_intl::tr("Your own presence stays visible").to_owned();
        }
        self.stores.users.get(&id).map_or_else(
            || dc_intl::msg!("cards.user", id = id),
            |u| {
                if u.display_name() == u.username {
                    format!("@{}", u.username)
                } else {
                    format!("{} (@{})", u.display_name(), u.username)
                }
            },
        )
    }

    fn presence_action(&self, target: Target) -> Option<(Id, &'static str)> {
        if !crate::plugin_on!("HideUserPresence") {
            return None;
        }
        let user = match target {
            Target::User { user, .. } | Target::OverlayUser { user, .. } => user,
            Target::Dm(channel) => *self
                .stores
                .private_channels
                .iter()
                .find(|dm| dm.id == channel && dm.kind == 1)?
                .recipients
                .first()?,
            _ => return None,
        };
        if user == 0 || self.stores.current_user.as_ref()?.id == user {
            return None;
        }
        if !selection().contains(&user) {
            return Some((user, dc_intl::tr("Hide Presence")));
        }
        plugins::with(|state| state.value(ID, "showPresenceButton") == Value::Bool(true))
            .then_some((user, dc_intl::tr("Show Presence")))
    }

    pub(in crate::ui) fn with_hide_user_presence_row(
        &self,
        mut items: Vec<Entry>,
        target: Target,
    ) -> Vec<Entry> {
        let Some((_, label)) = self.presence_action(target) else {
            return items;
        };
        let insert_at = items
            .iter()
            .position(|entry| {
                matches!(entry, Entry::Row(r) if matches!(r.act, Act::Block | Act::CloseDm))
            })
            .unwrap_or(items.len());
        items.insert(
            insert_at,
            Entry::Row(Row::new(Act::PluginHideUserPresence, label)),
        );
        items
    }

    pub(in crate::ui) fn toggle_hidden_presence(
        &mut self,
        target: Target,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some((user, _)) = self.presence_action(target) else {
            return;
        };
        plugins::update(|state| toggle_in(state, user));
        self.sync_presence_plugin();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_defaults_to_empty_and_survives_export_and_both_switches() {
        let mut state = State::default();
        assert!(selected_in(&state).is_empty());
        state.set_enabled(ID, true);
        assert!(selected_in(&state).is_empty());
        toggle_in(&mut state, 1234567890123456789);
        toggle_in(&mut state, 456);
        let mut loaded = State::from_value(&plugins::export(&state));
        assert_eq!(
            selected_in(&loaded),
            HashSet::from([1234567890123456789, 456])
        );
        loaded.master = false;
        assert!(selected_in(&loaded).is_empty());
        loaded.master = true;
        toggle_in(&mut loaded, 456);
        assert_eq!(selected_in(&loaded), HashSet::from([1234567890123456789]));
        loaded.set_enabled(ID, false);
        assert!(selected_in(&loaded).is_empty());
        loaded.set_enabled(ID, true);
        assert_eq!(selected_in(&loaded).len(), 1);
    }

    #[test]
    fn show_presence_button_defaults_to_visible_and_saves_separately_from_the_list() {
        let mut state = State::default();
        state.set_enabled(ID, true);
        toggle_in(&mut state, 20);
        let mut loaded = State::from_value(&state.to_value());
        assert_eq!(loaded.value(ID, "showPresenceButton"), Value::Bool(true));
        assert!(loaded.set_value(ID, "showPresenceButton", &Value::Bool(false)));
        let mut saved = State::from_value(&plugins::export(&loaded));
        assert_eq!(saved.value(ID, "showPresenceButton"), Value::Bool(false));
        assert_eq!(selected_in(&saved), HashSet::from([20]));
        assert!(saved.set_value(ID, "hiddenUsers", &json!([])));
        assert!(selected_in(&saved).is_empty());
        assert_eq!(saved.value(ID, "showPresenceButton"), Value::Bool(false));
    }

    #[test]
    fn duplicate_and_invalid_rows_never_match_other_users() {
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert!(state.set_value(
            ID,
            "hiddenUsers",
            &json!([
                {"userId":" 44 "}, {"userId":"44"}, {"userId":"0"},
                {"userId":"999999999999999999999999999"}, {"userId":"a5"}
            ])
        ));
        assert_eq!(selected_in(&state), HashSet::from([44]));
        assert!(id_error(&json!({"userId":"a5"})).is_some());
        toggle_in(&mut state, 44);
        assert!(selected_in(&state).is_empty());
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;
    use crate::ui::{friends::FriendsTab, member_avatars};
    use gpui::{AppContext as _, TestAppContext};

    #[test]
    fn user_and_dm_menus_toggle_the_same_id_without_affecting_friends_or_self() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = TestAppContext::single();
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let root = app.new(|cx| Root::new(requests, updates, cx));
                root.update(&mut app, |root, cx| {
                    let saved = plugins::snapshot();
                    root.stores.dispatch(
                        "READY",
                        &json!({
                            "user": {"id": "10", "username": "me", "discriminator": "0"},
                            "guilds": [],
                            "users": [
                                {"id": "20", "username": "ivy", "global_name": "Ivy", "discriminator": "0"},
                                {"id": "21", "username": "ben", "discriminator": "0"}
                            ],
                            "relationships": [{"id": "20", "type": 1}, {"id": "21", "type": 1}],
                            "private_channels": [
                                {"id": "30", "type": 1, "recipient_ids": ["20"]},
                                {"id": "31", "type": 3, "recipient_ids": ["20", "21"]}
                            ]
                        }),
                    );
                    root.stores.presence.set_own("dnd", vec![]);
                    let remote = |id: &str, status: &str| {
                        json!({
                            "user": {"id": id},
                            "status": status,
                            "activities": [{"type": 4, "state": "custom"}],
                            "client_status": {"mobile": "online"}
                        })
                    };
                    root.stores
                        .dispatch("PRESENCE_UPDATE", &remote("20", "online"));
                    root.stores
                        .dispatch("PRESENCE_UPDATE", &remote("21", "online"));
                    root.friends_tab = FriendsTab::Online;
                    let target = Target::User {
                        user: 20,
                        guild: Some(9),
                    };
                    let menu = |root: &Root, target| {
                        root.with_hide_user_presence_row(vec![], target)
                            .into_iter()
                            .find_map(|entry| match entry {
                                Entry::Row(r) if r.act == Act::PluginHideUserPresence => {
                                    Some(r.label)
                                }
                                _ => None,
                            })
                    };
                    assert!(menu(root, target).is_none());
                    assert_eq!(root.script_plugin(&["on", ID], cx), "HideUserPresence on");
                    root.sync_presence_plugin();
                    assert_eq!(root.stores.status(20), "online");
                    assert!(
                        menu(
                            root,
                            Target::User {
                                user: 10,
                                guild: None
                            }
                        )
                        .is_none()
                    );
                    assert!(menu(root, Target::Dm(31)).is_none());
                    assert_eq!(menu(root, target).as_deref(), Some("Hide Presence"));
                    root.toggle_hidden_presence(target, cx);
                    assert_eq!(root.stores.status(20), "offline");
                    assert!(member_avatars::member_row_dimmed(
                        root.stores.status(20),
                        false
                    ));
                    assert_eq!(
                        member_avatars::member_row_avatar_status(root.stores.status(20)),
                        member_avatars::HIDDEN_STATUS
                    );
                    assert!(root.resolve_custom_status(20).is_none());
                    assert_eq!(root.stores.status(21), "online");
                    assert_eq!(root.stores.status(10), "dnd");
                    assert_eq!(root.friends_tab, FriendsTab::Online);
                    assert_eq!(root.stores.online_friends().len(), 1);
                    assert_eq!(
                        root.plugin_list_row_title(ID, "hiddenUsers", &json!({"userId":"20"}), false)
                            .as_deref(),
                        Some("Ivy (@ivy)")
                    );
                    assert_eq!(menu(root, Target::Dm(30)).as_deref(), Some("Show Presence"));
                    root.script_plugin(&["set", ID, "showPresenceButton", "false"], cx);
                    assert!(menu(root, target).is_none());
                    assert!(menu(root, Target::Dm(30)).is_none());
                    let other = Target::User {
                        user: 21,
                        guild: Some(9),
                    };
                    assert_eq!(menu(root, other).as_deref(), Some("Hide Presence"));
                    // A stale action from an open menu cannot unhide the user either.
                    root.toggle_hidden_presence(target, cx);
                    assert_eq!(root.stores.status(20), "offline");
                    assert_eq!(root.stores.status(21), "online");
                    root.script_plugin(&["set", ID, "showPresenceButton", "true"], cx);
                    assert_eq!(menu(root, target).as_deref(), Some("Show Presence"));
                    assert_eq!(menu(root, Target::Dm(30)).as_deref(), Some("Show Presence"));
                    root.stores
                        .dispatch("PRESENCE_UPDATE", &remote("20", "idle"));
                    root.script_plugin(&["master", "off"], cx);
                    root.sync_presence_plugin();
                    assert_eq!(root.stores.status(20), "idle");
                    root.script_plugin(&["master", "on"], cx);
                    root.sync_presence_plugin();
                    assert_eq!(root.stores.status(20), "offline");
                    root.toggle_hidden_presence(Target::Dm(30), cx);
                    assert_eq!(root.stores.status(20), "idle");
                    assert_eq!(root.stores.online_friends().len(), 2);
                    root.toggle_hidden_presence(target, cx);
                    root.toggle_hidden_presence(other, cx);
                    assert!(!root.stores.has_online_friends());
                    assert_eq!(root.friends_tab, FriendsTab::Online);
                    root.script_plugin(&["off", ID], cx);
                    root.sync_presence_plugin();
                    assert_eq!(root.stores.online_friends().len(), 2);
                    assert!(menu(root, target).is_none());
                    root.script_plugin(&["on", ID], cx);
                    root.script_plugin(&["set", ID, "hiddenUsers", "[]"], cx);
                    root.sync_presence_plugin();
                    assert_eq!(root.stores.status(20), "idle");
                    assert_eq!(menu(root, target).as_deref(), Some("Hide Presence"));
                    plugins::update(|state| *state = saved);
                });
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
