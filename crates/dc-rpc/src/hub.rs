//! What connects the server to the app: the questions it asks and their answers, and the subscriptions
//! (`subscriptions`, `dispatchToSubscriptions` and `updateSubscriptions` of module 223769).
//!
//! The app reads [`Hub::wants`], one relaxed load, before it builds anything for an event, so a server without
//! subscribers costs nothing.

use crate::scope::Topic;
use crate::{RpcError, close_codes};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, oneshot, watch};

/// Events queued for one client. One that lets them pile up past this is disconnected.
pub(crate) const MAX_QUEUED: usize = 512;
/// Subscriptions one client can hold.
pub(crate) const MAX_SUBSCRIPTIONS: usize = 256;

/// The answer to a question of the server: the data of the reply, or its error.
pub type Answer = Result<Value, RpcError>;

/// Why the server ends a connection from outside its loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    /// The client does not read what it subscribed to.
    Overrun,
    Close(i64, &'static str),
}

struct Client {
    queue: mpsc::Sender<Value>,
    ending: watch::Sender<Option<Ending>>,
    /// The access token it authenticated with, to find it when the token is revoked. Never printed.
    token: Option<String>,
}

struct Subscription {
    socket: u64,
    topic: Topic,
    args: Option<Value>,
    /// `prevState` of the official `update` functions.
    previous: Option<Value>,
}

impl Subscription {
    fn argument(&self, name: &str) -> Option<&str> {
        self.args.as_ref()?.get(name)?.as_str()
    }
}

#[derive(Default)]
struct State {
    next_ask: u64,
    asks: HashMap<u64, oneshot::Sender<Answer>>,
    clients: HashMap<u64, Client>,
    subscriptions: Vec<Subscription>,
}

#[derive(Default)]
pub struct Hub {
    counts: [AtomicU32; Topic::COUNT],
    state: Mutex<State>,
}

/// `dispatch(socket, null, DISPATCH, evt, data)`.
pub(crate) fn dispatch(evt: &str, data: Value) -> Value {
    json!({"cmd": "DISPATCH", "data": data, "evt": evt, "nonce": null})
}

fn send(clients: &HashMap<u64, Client>, socket: u64, topic: Topic, data: Value) {
    if let Some(client) = clients.get(&socket)
        && let Err(mpsc::error::TrySendError::Full(_)) =
            client.queue.try_send(dispatch(topic.name(), data))
    {
        client.ending.send_replace(Some(Ending::Overrun));
    }
}

impl Hub {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn recount(&self, state: &State) {
        let mut counts = [0; Topic::COUNT];
        for subscription in &state.subscriptions {
            counts[subscription.topic as usize] += 1;
        }
        for (count, now) in self.counts.iter().zip(counts) {
            count.store(now, Ordering::Relaxed);
        }
    }

    // ---- for the app ----

    /// Whether anybody listens to `topic`.
    pub fn wants(&self, topic: Topic) -> bool {
        self.counts[topic as usize].load(Ordering::Relaxed) > 0
    }

    /// Whether anybody follows a state the app has to compare.
    pub fn follows_state(&self) -> bool {
        Topic::ALL
            .into_iter()
            .any(|topic| topic.follows_state() && self.wants(topic))
    }

    /// The channels whose voice states somebody follows, each once.
    pub fn voice_channels(&self) -> Vec<String> {
        self.arguments("channel_id", |topic| {
            matches!(
                topic,
                Topic::VoiceStateCreate | Topic::VoiceStateUpdate | Topic::VoiceStateDelete
            )
        })
    }

    /// The servers whose status somebody follows, each once.
    pub fn guilds(&self) -> Vec<String> {
        self.arguments("guild_id", |topic| topic == Topic::GuildStatus)
    }

    fn arguments(&self, name: &str, of: impl Fn(Topic) -> bool) -> Vec<String> {
        let mut found: Vec<String> = self
            .state()
            .subscriptions
            .iter()
            .filter(|subscription| of(subscription.topic))
            .filter_map(|subscription| subscription.argument(name).map(str::to_owned))
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Answers the question `id`; one whose client is gone is dropped.
    pub fn answer(&self, id: u64, answer: Answer) {
        let ask = self.state().asks.remove(&id);
        if let Some(ask) = ask {
            let _ = ask.send(answer);
        }
    }

    /// `dispatchToSubscriptions(evt, {channel_id}, data)`: without a channel, everybody who listens gets it. With
    /// one, only those who named it; a subscription without a channel gets nothing, as officially.
    pub fn publish(&self, topic: Topic, channel: Option<&str>, data: &Value) {
        if !self.wants(topic) {
            return;
        }
        let state = self.state();
        for subscription in &state.subscriptions {
            if subscription.topic == topic
                && channel.is_none_or(|channel| subscription.argument("channel_id") == Some(channel))
            {
                send(&state.clients, subscription.socket, topic, data.clone());
            }
        }
    }

    /// The voice settings, or the voice connection, as they are now: sent to those who have not seen them.
    pub fn follow(&self, topic: Topic, now: &Value) {
        self.update(topic, None, Some(now), |previous, now| {
            if previous == Some(now) {
                Vec::new()
            } else {
                vec![now.clone()]
            }
        });
    }

    /// A server's name and icon as `GUILD_STATUS` sends them; `None` when the account is no longer in it.
    pub fn guild_status(&self, guild: &str, now: Option<&Value>) {
        self.update(Topic::GuildStatus, Some(("guild_id", guild)), now, |previous, now| {
            if previous == Some(now) {
                Vec::new()
            } else {
                vec![now.clone()]
            }
        });
    }

    /// The people of a voice channel (`payload::voice_state` each); `None` when the channel is gone.
    pub fn voice_states(&self, channel: &str, now: Option<&Value>) {
        let key = Some(("channel_id", channel));
        let of = |entry: &Value| -> Option<String> {
            entry["user"]["id"].as_str().map(str::to_owned)
        };
        let named = |entry: &Value| -> Value {
            let mut out = json!({"channel_id": channel});
            if let (Some(out), Some(entry)) = (out.as_object_mut(), entry.as_object()) {
                out.extend(entry.clone());
            }
            out
        };
        // `differenceBy(a, b, userId)`.
        let only_in = |a: &Value, b: &Value| -> Vec<Value> {
            let other: Vec<Option<String>> = entries(b).iter().map(of).collect();
            entries(a)
                .iter()
                .filter(|entry| !other.contains(&of(entry)))
                .map(named)
                .collect()
        };
        self.update(Topic::VoiceStateCreate, key, now, |previous, now| {
            previous.map_or_else(Vec::new, |previous| only_in(now, previous))
        });
        self.update(Topic::VoiceStateDelete, key, now, |previous, now| {
            previous.map_or_else(Vec::new, |previous| only_in(previous, now))
        });
        self.update(Topic::VoiceStateUpdate, key, now, |previous, now| {
            entries(now)
                .iter()
                .filter(|entry| !previous.is_some_and(|previous| entries(previous).contains(entry)))
                .map(named)
                .collect()
        });
    }

    /// `updateSubscriptions` for one state: `changes` gives what each subscription is told, from what it knew.
    fn update(
        &self,
        topic: Topic,
        key: Option<(&str, &str)>,
        now: Option<&Value>,
        changes: impl Fn(Option<&Value>, &Value) -> Vec<Value>,
    ) {
        if !self.wants(topic) {
            return;
        }
        let state = &mut *self.state();
        for subscription in &mut state.subscriptions {
            if subscription.topic != topic
                || key.is_some_and(|(name, value)| subscription.argument(name) != Some(value))
            {
                continue;
            }
            if let Some(now) = now {
                if subscription.previous.as_ref() == Some(now) {
                    continue;
                }
                for data in changes(subscription.previous.as_ref(), now) {
                    send(&state.clients, subscription.socket, topic, data);
                }
            }
            subscription.previous = now.cloned();
        }
    }

    /// `OAUTH2_TOKEN_REVOKE`: the connections that use the token lose their subscriptions and are closed.
    pub fn revoke(&self, token: &str) {
        let state = &mut *self.state();
        let revoked: Vec<u64> = state
            .clients
            .iter()
            .filter(|(_, client)| client.token.as_deref() == Some(token))
            .map(|(socket, client)| {
                client
                    .ending
                    .send_replace(Some(Ending::Close(close_codes::TOKEN_REVOKED, "Token revoked")));
                *socket
            })
            .collect();
        state
            .subscriptions
            .retain(|subscription| !revoked.contains(&subscription.socket));
        self.recount(state);
    }

    // ---- for the connections ----

    pub(crate) fn connect(
        &self,
        socket: u64,
    ) -> (mpsc::Receiver<Value>, watch::Receiver<Option<Ending>>) {
        let (queue, queued) = mpsc::channel(MAX_QUEUED);
        let (ending, ended) = watch::channel(None);
        self.state().clients.insert(
            socket,
            Client {
                queue,
                ending,
                token: None,
            },
        );
        (queued, ended)
    }

    /// `removeSubscriptions` and `sockets.delete`.
    pub(crate) fn disconnect(&self, socket: u64) {
        let state = &mut *self.state();
        state.clients.remove(&socket);
        state
            .subscriptions
            .retain(|subscription| subscription.socket != socket);
        self.recount(state);
    }

    pub(crate) fn authenticated(&self, socket: u64, token: &str) {
        if let Some(client) = self.state().clients.get_mut(&socket) {
            client.token = Some(token.to_owned());
        }
    }

    /// The subscriptions a client holds.
    pub(crate) fn held(&self, socket: u64) -> usize {
        let state = self.state();
        let held = state.subscriptions.iter().filter(|known| known.socket == socket);
        held.count()
    }

    /// `addSubscription`: one per event and arguments.
    pub(crate) fn subscribe(&self, socket: u64, topic: Topic, args: Option<Value>) {
        let state = &mut *self.state();
        let held = state
            .subscriptions
            .iter()
            .any(|known| known.socket == socket && known.topic == topic && known.args == args);
        if held || !state.clients.contains_key(&socket) {
            return;
        }
        state.subscriptions.push(Subscription {
            socket,
            topic,
            args,
            previous: None,
        });
        self.recount(state);
    }

    pub(crate) fn unsubscribe(&self, socket: u64, topic: Topic, args: Option<&Value>) {
        let state = &mut *self.state();
        state.subscriptions.retain(|known| {
            known.socket != socket || known.topic != topic || known.args.as_ref() != args
        });
        self.recount(state);
    }

    pub(crate) fn open_ask(&self) -> (u64, oneshot::Receiver<Answer>) {
        let (sender, receiver) = oneshot::channel();
        let state = &mut *self.state();
        state.next_ask += 1;
        state.asks.insert(state.next_ask, sender);
        (state.next_ask, receiver)
    }

    /// Forgets a question nobody waits for. True when it had no answer yet.
    pub(crate) fn drop_ask(&self, id: u64) -> bool {
        self.state().asks.remove(&id).is_some()
    }
}

fn entries(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
