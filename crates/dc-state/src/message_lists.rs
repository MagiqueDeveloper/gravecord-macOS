//! The loaded messages of every channel, and what the memory trim asks of them. The trim runs every few seconds over
//! every kept channel, and a channel nobody looks at has nothing new to tell it: the answers are kept until the
//! channel's messages change, so its messages may lie on the disk meanwhile.

use crate::{Id, MESSAGE_FLAG_EPHEMERAL, Message, MessageState};
use std::collections::hash_map::{Entry, Iter};
use std::collections::{HashMap, HashSet};

/// Channel to its loaded messages, oldest first. Reads like the map it is; every way to change a channel's messages
/// forgets what was noted of them.
#[derive(Default)]
pub struct MessageLists {
    lists: HashMap<Id, Vec<Message>>,
    notes: HashMap<Id, Note>,
}

struct Note {
    /// Everyone the messages name: authors, mentions, and the authors of the messages they answer.
    people: Box<[Id]>,
    messages: Box<[Id]>,
    /// The server has every one of the messages: none is unsent, failed or ephemeral.
    server_has_all: bool,
}

impl Note {
    fn of(list: &[Message]) -> Self {
        let mut people = HashSet::new();
        for message in list {
            people.insert(message.author.id);
            people.extend(message.mention_user_ids.iter().copied());
            people.extend(
                message
                    .referenced
                    .as_ref()
                    .map(|answered| answered.author.id),
            );
        }
        Self {
            people: people.into_iter().collect(),
            messages: list.iter().map(|message| message.id).collect(),
            server_has_all: list.iter().all(|message| {
                message.state == MessageState::Sent && message.flags & MESSAGE_FLAG_EPHEMERAL == 0
            }),
        }
    }
}

impl std::ops::Deref for MessageLists {
    type Target = HashMap<Id, Vec<Message>>;
    fn deref(&self) -> &Self::Target {
        &self.lists
    }
}

impl<'a> IntoIterator for &'a MessageLists {
    type Item = (&'a Id, &'a Vec<Message>);
    type IntoIter = Iter<'a, Id, Vec<Message>>;
    fn into_iter(self) -> Self::IntoIter {
        self.lists.iter()
    }
}

impl MessageLists {
    pub fn get_mut(&mut self, channel: &Id) -> Option<&mut Vec<Message>> {
        self.notes.remove(channel);
        self.lists.get_mut(channel)
    }

    pub fn entry(&mut self, channel: Id) -> Entry<'_, Id, Vec<Message>> {
        self.notes.remove(&channel);
        self.lists.entry(channel)
    }

    pub fn insert(&mut self, channel: Id, list: Vec<Message>) -> Option<Vec<Message>> {
        self.notes.remove(&channel);
        self.lists.insert(channel, list)
    }

    pub fn remove(&mut self, channel: &Id) -> Option<Vec<Message>> {
        self.notes.remove(channel);
        self.lists.remove(channel)
    }

    /// Reads the channels that changed since they were last noted. Returns how many it read.
    pub(crate) fn note(&mut self) -> usize {
        let mut read = 0;
        for (&channel, list) in &self.lists {
            self.notes.entry(channel).or_insert_with(|| {
                read += 1;
                Note::of(list)
            });
        }
        read
    }

    /// Everyone a channel's messages name, as of the last [`Self::note`]: nobody when they changed since.
    pub(crate) fn people(&self, channel: Id) -> &[Id] {
        self.notes.get(&channel).map_or(&[], |note| &note.people)
    }

    /// Whether the server can give back every message of a channel ([`crate::is_server_recoverable_message`]).
    pub(crate) fn recoverable(&self, channel: Id, logged: &HashSet<Id>) -> bool {
        match self.notes.get(&channel) {
            Some(note) => {
                note.server_has_all
                    && (logged.is_empty() || !note.messages.iter().any(|id| logged.contains(id)))
            }
            None => self.lists.get(&channel).is_none_or(|list| {
                list.iter()
                    .all(|message| crate::is_server_recoverable_message(message, logged))
            }),
        }
    }

    pub(crate) fn shrink_if_sparse(&mut self) {
        crate::shrink_map_if_sparse(&mut self.lists);
        crate::shrink_map_if_sparse(&mut self.notes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(id: Id, author: Id) -> Message {
        Message::from_value(&json!({
            "id": id.to_string(), "channel_id": "10", "content": "",
            "timestamp": "2026-12-01T00:00:00.000000+00:00",
            "author": {"id": author.to_string(), "username": "u"}
        }))
        .expect("message")
    }

    #[test]
    fn only_a_channel_that_changed_is_read_again() {
        let mut lists = MessageLists::default();
        for channel in 1..=50 {
            lists.insert(channel, vec![message(channel * 100, channel)]);
        }
        assert_eq!(lists.note(), 50);
        assert_eq!(lists.note(), 0);
        // Reading them changes nothing.
        assert_eq!(lists.values().map(Vec::len).sum::<usize>(), 50);
        assert_eq!(lists.note(), 0);

        lists.get_mut(&3).unwrap().push(message(301, 77));
        lists.entry(4).or_default().push(message(401, 78));
        lists.insert(5, vec![message(501, 79)]);
        lists.remove(&6);
        assert_eq!(lists.note(), 3);
        let people = |channel| {
            let mut people = lists.people(channel).to_vec();
            people.sort_unstable();
            people
        };
        assert_eq!(people(3), [3, 77]);
        assert_eq!(people(4), [4, 78]);
        assert_eq!(people(5), [79]);
        assert!(people(6).is_empty());
        assert_eq!(people(7), [7]);
    }

    #[test]
    fn a_note_says_the_same_as_the_messages() {
        let mut lists = MessageLists::default();
        let mut ephemeral = message(2, 8);
        ephemeral.flags = MESSAGE_FLAG_EPHEMERAL;
        let mut unsent = message(3, 8);
        unsent.state = MessageState::Sending;
        lists.insert(1, vec![message(1, 8)]);
        lists.insert(2, vec![message(1, 8), ephemeral]);
        lists.insert(3, vec![message(1, 8), unsent]);
        lists.insert(4, vec![message(4, 8)]);
        let logged = HashSet::from([4]);
        let answers =
            |lists: &MessageLists| [1, 2, 3, 4].map(|channel| lists.recoverable(channel, &logged));
        assert_eq!(answers(&lists), [true, false, false, false]);
        lists.note();
        assert_eq!(answers(&lists), [true, false, false, false]);
        assert!(lists.recoverable(4, &HashSet::new()));
    }
}
