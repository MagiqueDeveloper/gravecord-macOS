//! Names people have in this client alone (the EditUsers plugin): [`crate::User::display_name`] answers with them, and
//! [`crate::members::Member::shown_nick`] leaves out a nickname they stand in for.

use crate::Id;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Alias {
    pub name: Option<&'static str>,
    /// The nicknames of their servers are not shown.
    pub hides_nick: bool,
}

/// Off while nobody has an alias: then a name costs this one look.
static ANY: AtomicBool = AtomicBool::new(false);
static ALL: LazyLock<RwLock<HashMap<Id, Alias>>> = LazyLock::new(RwLock::default);

/// `name` for as long as the app runs, so that a name can be handed out without a lock. Each text is kept once.
fn kept(name: &str) -> &'static str {
    static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Mutex::default);
    let mut names = NAMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = names.get(name).copied() {
        return known;
    }
    let name: &'static str = Box::leak(name.into());
    names.insert(name);
    name
}

/// Gives `user` a name (`None`: their own) and says whether it stands in for their nicknames.
pub fn set(user: Id, name: Option<&str>, hides_nick: bool) {
    let name = name.filter(|name| !name.is_empty()).map(kept);
    let mut all = ALL
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if name.is_some() || hides_nick {
        all.insert(user, Alias { name, hides_nick });
    } else {
        all.remove(&user);
    }
    ANY.store(!all.is_empty(), Ordering::Release);
}

/// Everyone has their own name again.
pub fn clear() {
    let mut all = ALL
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    all.clear();
    ANY.store(false, Ordering::Release);
}

fn of(user: Id) -> Option<Alias> {
    if !ANY.load(Ordering::Acquire) {
        return None;
    }
    ALL.read().ok()?.get(&user).copied()
}

pub fn name_of(user: Id) -> Option<&'static str> {
    of(user)?.name
}

pub(crate) fn hides_nick(user: Id) -> bool {
    of(user).is_some_and(|alias| alias.hides_nick)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::User;
    use crate::members::Member;
    use serde_json::json;

    #[test]
    fn an_alias_stands_in_for_the_name_and_the_nickname() {
        const PERSON: Id = 77_001;
        let user = json!({"id": PERSON.to_string(), "username": "ann", "global_name": "Ann"});
        let member = Member::from_value(&json!({"user": user, "nick": "Annie"}), None).unwrap();
        let shown = || (member.user.display_name(), member.shown_nick());
        assert_eq!(shown(), ("Ann", Some("Annie")));

        set(PERSON, Some("Boss"), true);
        assert_eq!(shown(), ("Boss", None));
        assert_eq!(member.user.own_display_name(), "Ann");
        set(PERSON, Some("Boss"), false);
        assert_eq!(shown(), ("Boss", Some("Annie")));
        set(PERSON, None, true);
        assert_eq!(shown(), ("Ann", None));
        set(PERSON, Some(""), false);
        assert_eq!(shown(), ("Ann", Some("Annie")));
        assert_eq!(User::default().display_name(), "");
    }
}
