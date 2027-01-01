//! Notifications from the accounts signed in on this device that are not the open one. Each has a gateway session of
//! its own that only listens (`dc_gateway::spawn_watching`), kept in proportion by `dc_state::watch`; what it hears
//! goes to the main view as [`News`]. The shell holds the sessions, the main view says for which accounts
//! (`RootEvent::WatchAccounts`). With the switch off or no second account there is no task, timer or socket here.
//!
//! Nothing is marked read for such an account. Its session says `invisible` and `afk`, so that it adds nobody to those
//! who are online and holds no phone notification back.

use crate::net::{Shutdown, Update};
use chrono::{DateTime, Utc};
use dc_auth::credentials::{Store, account_entry};
use dc_gateway::{Command, Config, Event, SystemEvent};
use dc_proto::identity::{IdentifyState, Identity};
use dc_proto::secrets::Token;
use dc_state::Id;
use dc_state::watch::{self, Watch};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

const STORAGE_KEY: &str = "AccountNotifications";
/// The time between the connections of two accounts: a READY each is not read at once.
const APART: Duration = Duration::from_secs(1);

/// The switches: all off until the first is turned on, then an account notifies unless its own is off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Switches {
    pub enabled: bool,
    off: Vec<Id>,
}

impl Switches {
    pub fn load() -> Self {
        Self::from_json(&crate::storage::get(STORAGE_KEY).unwrap_or(Value::Null))
    }

    pub fn save(&self) {
        crate::storage::set(STORAGE_KEY, self.to_json());
    }

    fn from_json(value: &Value) -> Self {
        let off = value["off"].as_array().into_iter().flatten();
        Self {
            enabled: value["enabled"].as_bool().unwrap_or(false),
            off: off.filter_map(|id| id.as_str()?.parse().ok()).collect(),
        }
    }

    fn to_json(&self) -> Value {
        let off: Vec<String> = self.off.iter().map(Id::to_string).collect();
        json!({"enabled": self.enabled, "off": off})
    }

    pub fn account(&self, id: Id) -> bool {
        !self.off.contains(&id)
    }

    /// Whether the open account `id` notifies about nothing: its switch counts while the list of accounts shows it.
    pub fn silences(&self, id: Id) -> bool {
        self.enabled && !self.account(id)
    }

    pub fn set_account(&mut self, id: Id, on: bool) {
        self.off.retain(|known| *known != id);
        if !on {
            self.off.push(id);
        }
    }

    /// The accounts to listen for: none before the open one is known, and none whose login was refused.
    pub fn wanted(&self, accounts: impl IntoIterator<Item = (Id, bool)>, open: Option<Id>) -> Vec<Id> {
        let Some(open) = open.filter(|_| self.enabled) else {
            return Vec::new();
        };
        accounts
            .into_iter()
            .filter(|(id, signed_in)| *signed_in && *id != open && self.account(*id))
            .map(|(id, _)| id)
            .collect()
    }
}

/// A message that notifies, as its notification shows it.
#[derive(Debug, PartialEq)]
pub struct Heard {
    pub channel: Id,
    pub message: Id,
    pub author: Id,
    pub title: String,
    pub body: String,
    /// The address of the author's picture.
    pub icon: String,
}

/// What another account's session tells the main view.
#[derive(Debug, PartialEq)]
pub enum News {
    Message(Box<Heard>),
    /// The account read this channel somewhere: its notifications go.
    Read(Id),
    /// The mentions that wait there.
    Mentions(u64),
    /// Discord no longer takes the account's login.
    Refused,
}

/// The session of one account; it ends when this is dropped.
pub struct Session {
    task: JoinHandle<()>,
    system: UnboundedSender<SystemEvent>,
}

impl Session {
    pub fn start(
        handle: &tokio::runtime::Handle,
        account: Id,
        store: Store,
        updates: UnboundedSender<Update>,
        delay: Duration,
    ) -> Self {
        let (system, events) = unbounded_channel();
        let task = handle.spawn(listen(account, store, updates, events, delay));
        Self { task, system }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The sessions beside the open one.
#[derive(Default)]
pub struct Sessions(HashMap<Id, Session>);

impl Sessions {
    /// Ends the session of every account that is not in `wanted` and starts the missing ones, `delay` from now and
    /// one after the other.
    pub fn keep(&mut self, wanted: &[Id], delay: Duration, start: impl Fn(Id, Duration) -> Session) {
        self.0.retain(|id, _| wanted.contains(id));
        let mut at = delay;
        for id in wanted {
            self.0.entry(*id).or_insert_with(|| {
                let session = start(*id, at);
                at += APART;
                session
            });
        }
    }

    pub fn end(&mut self) {
        self.0.clear();
    }

    /// The network came or went, or the PC woke: every socket hears it.
    pub fn system(&self, event: SystemEvent) {
        for session in self.0.values() {
            let _ = session.system.send(event);
        }
    }
}

async fn listen(
    account: Id,
    store: Store,
    updates: UnboundedSender<Update>,
    mut system: UnboundedReceiver<SystemEvent>,
    delay: Duration,
) {
    tokio::time::sleep(delay).await;
    let entry = account_entry(&account.to_string());
    let login = {
        let (store, entry) = (store.clone(), entry.clone());
        tokio::task::spawn_blocking(move || store.load(&entry)).await
    };
    let Ok(Ok(Some(token))) = login else {
        warn!("an account has no stored login, its notifications stay off");
        return;
    };
    let (commands, mut events) = dc_gateway::spawn_watching(config(token), watch::reads);
    let _closes = Shutdown(commands.clone());
    let mut watch = Watch::default();
    watch.silence(Some(crate::ui::silenced_author));
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            Some(event) = system.recv() => {
                let _ = commands.send(Command::System(event));
                continue;
            }
        };
        match event {
            Some(Event::Dispatch { name, mut data }) => {
                if let Some(token) = Watch::renewed_token(&name, &data) {
                    let (store, entry, saved) = (store.clone(), entry.clone(), token.clone());
                    let _ = commands.send(Command::SetToken(token));
                    tokio::task::spawn_blocking(move || {
                        if let Err(error) = store.save(&entry, &saved) {
                            warn!("an account's renewed login could not be stored: {error:?}");
                        }
                    });
                }
                for news in hear(&mut watch, &name, &mut data, Utc::now()) {
                    if updates.send(Update::OtherAccount(account, news)).is_err() {
                        return;
                    }
                }
            }
            Some(Event::AuthenticationFailed) => {
                debug!("an account's login is refused, its notifications end");
                let _ = updates.send(Update::OtherAccount(account, News::Refused));
                return;
            }
            Some(_) => {}
            None => return,
        }
    }
}

fn config(token: Token) -> Config {
    Config {
        token,
        identity: Identity::new(),
        state: IdentifyState {
            status: "invisible".to_owned(),
            afk: true,
            installation_id: dc_http::installation_id(),
            ..IdentifyState::default()
        },
    }
}

/// What an event of the session means for the main view.
fn hear(watch: &mut Watch, name: &str, data: &mut Value, now: DateTime<Utc>) -> Vec<News> {
    let heard = watch.dispatch(name, data, now);
    let mut news = Vec::new();
    if heard.notify {
        let message = crate::ui::heard_message(watch.stores(), data);
        news.extend(message.map(|message| News::Message(Box::new(message))));
    }
    news.extend(heard.read.map(News::Read));
    news.extend(heard.mentions.map(News::Mentions));
    news
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_listened_for_until_the_switch_is_on() {
        let accounts = [(1, true), (2, true), (3, true), (4, false)];
        let mut switches = Switches::default();
        assert!(switches.wanted(accounts, Some(1)).is_empty());
        switches.enabled = true;
        // Not the open account, and not one whose login was refused.
        assert_eq!(switches.wanted(accounts, Some(1)), [2, 3]);
        assert_eq!(switches.wanted(accounts, Some(3)), [1, 2]);
        assert!(switches.wanted(accounts, None).is_empty(), "before the open account is known");
        assert!(switches.wanted([(1, true)], Some(1)).is_empty(), "the only account");
        switches.set_account(2, false);
        assert_eq!(switches.wanted(accounts, Some(1)), [3]);
        switches.set_account(2, true);
        assert_eq!(switches.wanted(accounts, Some(1)), [2, 3]);
    }

    #[test]
    fn the_switches_round_trip_and_start_off() {
        assert_eq!(Switches::from_json(&Value::Null), Switches::default());
        assert!(!Switches::default().enabled);
        let mut switches = Switches { enabled: true, ..Switches::default() };
        switches.set_account(1_100_000_000_000_000_001, false);
        switches.set_account(1_100_000_000_000_000_001, false);
        assert_eq!(switches.to_json(), json!({"enabled": true, "off": ["1100000000000000001"]}));
        assert_eq!(Switches::from_json(&switches.to_json()), switches);
        assert!(!switches.account(1_100_000_000_000_000_001));
        assert!(switches.account(2));
    }

    #[test]
    fn a_session_lives_while_its_account_is_wanted() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let started = std::cell::RefCell::new(Vec::new());
        let (lives, mut ended) = unbounded_channel::<()>();
        let start = |id: Id, delay: Duration| {
            started.borrow_mut().push((id, delay));
            let (system, mut events) = unbounded_channel();
            let life = lives.clone();
            let task = runtime.spawn(async move {
                let _life = life;
                while events.recv().await.is_some() {}
            });
            Session { task, system }
        };
        let mut sessions = Sessions::default();
        sessions.keep(&[2, 3], Duration::from_secs(5), start);
        assert_eq!(started.take(), [(2, Duration::from_secs(5)), (3, Duration::from_secs(6))]);
        // The one that runs is left alone, the one no longer wanted ends.
        sessions.keep(&[3, 4], Duration::ZERO, start);
        assert_eq!(started.take(), [(4, Duration::ZERO)]);
        let mut ids: Vec<Id> = sessions.0.keys().copied().collect();
        ids.sort_unstable();
        assert_eq!(ids, [3, 4]);
        sessions.end();
        drop(lives);
        // Every task is gone with what it held.
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), ended.recv()).await.expect("the tasks end");
        });
    }

    #[test]
    fn an_account_that_only_listens_shows_nobody_online() {
        let identify = Identity::new().identify(&Token::new("t"), &config(Token::new("t")).state);
        assert_eq!(identify["presence"]["status"], "invisible");
        assert_eq!(identify["presence"]["afk"], true);
        assert_eq!(identify["presence"]["activities"], json!([]));
    }

    #[test]
    fn a_message_a_read_channel_and_the_count_are_told() {
        let mut watch = Watch::default();
        let mut tell = |name: &str, mut data: Value| hear(&mut watch, name, &mut data, Utc::now());
        assert!(tell(
            "READY",
            json!({"user": {"id": "1", "username": "me"}, "users": [{"id": "2", "username": "ada"}],
                "private_channels": [{"id": "40", "type": 1, "recipient_ids": ["2"]}]}),
        )
        .is_empty());
        let message = json!({"id": "900", "channel_id": "40", "type": 0, "content": "hello **you**", "mentions": [],
            "author": {"id": "2", "username": "ada", "global_name": "Ada", "avatar": null}});
        let news = tell("MESSAGE_CREATE", message);
        let [News::Message(heard), News::Mentions(1)] = &news[..] else {
            panic!("{news:?}");
        };
        assert_eq!((heard.channel, heard.message, heard.author), (40, 900, 2));
        assert_eq!((heard.title.as_str(), heard.body.as_str()), ("Ada", "hello you"));
        assert!(heard.icon.starts_with("https://cdn.discordapp.com/embed/avatars/"));
        let news = tell("MESSAGE_ACK", json!({"channel_id": "40", "message_id": "900"}));
        assert_eq!(news, [News::Read(40), News::Mentions(0)]);
        assert!(tell("TYPING_START", json!({"channel_id": "40", "user_id": "2"})).is_empty());
    }
}
