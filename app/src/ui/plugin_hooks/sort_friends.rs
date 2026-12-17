//! SortFriends (`src/plugins/sortFriendRequests`, GPL-3.0-or-later):
//! sorts pending friend requests by descending timestamp and optionally displays dates.

use crate::plugins::State;
use crate::plugins::sort_friends::{format_request_date, sort_pending};
use dc_state::User;
use serde_json::Value;
use std::collections::HashMap;

const ID: &str = "SortFriends";

pub(super) fn read_in(state: &State) -> Option<bool> {
    state
        .is_on(ID)
        .then(|| state.value(ID, "showDates") == Value::Bool(true))
}

pub(in crate::ui) fn maybe_sort_pending(
    list: &mut [(&User, u64)],
    since_by_user: &HashMap<dc_state::Id, String>,
    incoming_kind: u64,
) {
    if !crate::plugins::bypassed() && crate::plugins::with(read_in).is_some() {
        sort_sections(list, since_by_user, incoming_kind);
    }
}

fn sort_sections(
    list: &mut [(&User, u64)],
    since_by_user: &HashMap<dc_state::Id, String>,
    incoming_kind: u64,
) {
    // The list already groups incoming requests before outgoing.
    // Keep the two headings truthful when newer requests are sent.
    let received = list.partition_point(|(_, kind)| *kind == incoming_kind);
    let (incoming, outgoing) = list.split_at_mut(received);
    sort_pending(incoming, since_by_user, incoming_kind);
    sort_pending(outgoing, since_by_user, incoming_kind);
}

pub(in crate::ui) fn date_suffix(since: Option<&str>) -> Option<String> {
    if crate::plugins::bypassed() || crate::plugins::with(read_in) != Some(true) {
        return None;
    }
    format_request_date(since?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_sent_requests_do_not_jump_under_the_received_heading() {
        let users = [1, 2, 3, 4].map(|id| User {
            id,
            ..Default::default()
        });
        let mut rows = [
            (&users[0], 3),
            (&users[1], 3),
            (&users[2], 4),
            (&users[3], 4),
        ];
        let dates = HashMap::from([
            (1, "2026-02-01T00:00:00Z".to_string()),
            (2, "2026-02-03T00:00:00Z".to_string()),
            (3, "2026-02-02T00:00:00Z".to_string()),
            (4, "2026-02-04T00:00:00Z".to_string()),
        ]);
        sort_sections(&mut rows, &dates, 3);
        assert_eq!(
            rows.map(|(user, kind)| (user.id, kind)),
            [(2, 3), (1, 3), (4, 4), (3, 4)]
        );
    }

    #[test]
    fn off_state_keeps_stock_sorting_and_subtitles() {
        assert_eq!(read_in(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert_eq!(read_in(&state), Some(false));
        state.set_value(ID, "showDates", &Value::Bool(true));
        assert_eq!(read_in(&state), Some(true));
    }
}
