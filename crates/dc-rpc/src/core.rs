//! One client's requests, whatever its transport: the order of checks of the generic server (module 223769
//! `handleRequest`), and the commands of module 596339. What needs the account or the window is asked of the app
//! ([`Ask`]).

use crate::activity::{self, Outcome};
use crate::commands::COMMANDS;
use crate::hub::{Answer, Ending, MAX_SUBSCRIPTIONS, dispatch};
use crate::scope::{self, OTHER_EVENTS, Scopes, Topic};
use crate::validate::{self, Devices};
use crate::{Event, RpcError, Shared, codes, payload};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

/// Requests of one client worked on at once; past it the connection is not read until one is answered.
const MAX_AT_ONCE: usize = 16;
/// Questions to the app one client can ask in a row, and per second after that. More wait their turn.
const ASK_BURST: f64 = 60.;
const ASKS_PER_SECOND: f64 = 30.;
/// How long a request waits for the app, when it does not wait for the person.
const ASK_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a channel or server that is not known yet is looked for while a request's `timeout` runs.
const WAIT_STEP: Duration = Duration::from_millis(250);
/// The longest arguments a subscription can keep, as JSON.
const MAX_SUBSCRIPTION_ARGS: usize = 1024;

/// What the server asks the app. The app answers with [`crate::Hub::answer`]: the data of the reply, or its error.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Show the authorization window for these `AUTHORIZE` arguments; the answer is `{code}`. Only the person's own
    /// press answers it, or a renewal the official client does without the window (`prompt` none).
    Authorize { args: Value },
    /// `Null` for a channel or server the account knows, else the error of its kind.
    KnowsChannel(String),
    KnowsGuild(String),
    /// [`payload::Channel`]. A direct message only with `private`, else "Invalid scope".
    Channel { id: String, private: bool },
    /// `{channels: [{id, name, type}]}` the account can view, of one server or all.
    Channels { guild: Option<String> },
    /// [`payload::Channel`] of the call, or `Null`.
    SelectedVoiceChannel,
    /// Join (after [`payload::check_voice_target`]) or, without a channel, leave; the channel or `Null`.
    SelectVoiceChannel {
        channel: Option<String>,
        force: bool,
        navigate: bool,
    },
    /// Open a channel (after [`payload::check_text_target`]) or, without one, the direct messages.
    SelectTextChannel { channel: Option<String> },
    /// [`payload::Guild::detailed_json`].
    Guild(String),
    /// `{guilds: [...]}`.
    Guilds,
    /// [`payload::VoiceSettings`].
    VoiceSettings,
    /// The validated arguments; the new [`payload::VoiceSettings`].
    SetVoiceSettings { args: Value },
    /// The validated arguments; [`payload::user_voice_settings`].
    SetUserVoiceSettings { args: Value },
    /// An array of [`payload::sound`].
    SoundboardSounds,
    PlaySoundboardSound { guild: String, sound: String },
    ToggleVideo,
    ToggleScreenshare { pid: Option<u64> },
}

/// The authorization of a connection (`socket.authorization`).
struct Authorization {
    scopes: Scopes,
    /// An access token was accepted.
    authenticated: bool,
    authing: bool,
}

/// A request answered: the reply, then the subscription that starts after it (`setImmediate`).
pub(crate) struct Done {
    pub reply: Value,
    subscribe: Option<(Topic, Option<Value>, u64)>,
}

/// Questions asked lately.
struct Pace {
    left: f64,
    at: Instant,
}

pub(crate) struct Core {
    shared: Arc<Shared>,
    id: u64,
    /// A pipe client, not a web page.
    local: bool,
    application: Value,
    authorization: Mutex<Authorization>,
    /// `SET_ACTIVITY` requests are worked on one after the other.
    activity: tokio::sync::Mutex<()>,
    pace: tokio::sync::Mutex<Pace>,
    /// `SUBSCRIBE` requests that have not started yet, so `UNSUBSCRIBE` can take one back.
    starting: Mutex<Starting>,
}

#[derive(Default)]
struct Starting {
    next: u64,
    waiting: Vec<(u64, Topic, Option<Value>)>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `error(socket, nonce, cmd, code, message)`; a missing `cmd` takes the default, `DISPATCH`.
pub(crate) fn error_reply(nonce: Value, cmd: Value, error: RpcError) -> Value {
    json!({
        "cmd": if cmd.is_null() { json!("DISPATCH") } else { cmd },
        "data": {"code": error.code, "message": error.message},
        "evt": "ERROR",
        "nonce": nonce,
    })
}

pub(crate) fn no_scope() -> RpcError {
    RpcError::new(
        codes::INVALID_PERMISSIONS,
        "Not authenticated or invalid scope",
    )
}

/// The first checks of `handleRequest`: the nonce, then the command's name.
pub(crate) fn opened(request: &Value) -> Result<(Value, String), Value> {
    let nonce = request.get("nonce").cloned().unwrap_or(Value::Null);
    let cmd = request.get("cmd").cloned().unwrap_or(Value::Null);
    if nonce.is_null() || nonce.as_str() == Some("") {
        return Err(error_reply(
            nonce,
            cmd,
            RpcError::new(codes::INVALID_PAYLOAD, "Payload requires a nonce"),
        ));
    }
    match cmd.as_str().filter(|name| COMMANDS.contains(name)) {
        Some(name) => Ok((nonce, name.to_owned())),
        None => {
            let shown = match &cmd {
                Value::String(text) => text.clone(),
                Value::Null => "undefined".to_owned(),
                other => other.to_string(),
            };
            Err(error_reply(
                nonce,
                cmd,
                RpcError::new(codes::INVALID_COMMAND, format!("Invalid command: {shown}")),
            ))
        }
    }
}

/// `READY` (`handleConnect`): only a pipe client is told the account.
pub(crate) fn ready(user: Option<Value>) -> Value {
    let mut data = json!({
        "v": 1,
        "config": {
            "cdn_host": "cdn.discordapp.com",
            "api_endpoint": "//discord.com/api",
            "environment": "production",
        },
    });
    if let Some(user) = user {
        data["user"] = user;
    }
    dispatch("READY", data)
}

/// Takes the question back when its request ends first: the client left, or waited long enough.
struct Asked<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        if self.shared.hub.drop_ask(self.id) {
            self.shared.emit(Event::Withdrawn { id: self.id });
        }
    }
}

/// `authing` while an `AUTHORIZE` or `AUTHENTICATE` runs.
struct Authing<'a>(&'a Core);

impl Drop for Authing<'_> {
    fn drop(&mut self) {
        lock(&self.0.authorization).authing = false;
    }
}

impl Core {
    pub fn new(shared: Arc<Shared>, id: u64, local: bool, application: Value) -> Self {
        Self {
            shared,
            id,
            local,
            application,
            authorization: Mutex::new(Authorization {
                scopes: Scopes::new(local),
                authenticated: false,
                authing: false,
            }),
            activity: tokio::sync::Mutex::new(()),
            pace: tokio::sync::Mutex::new(Pace {
                left: ASK_BURST,
                at: Instant::now(),
            }),
            starting: Mutex::default(),
        }
    }

    /// `handleRequest`: nonce, command, scope, validation, then the handler.
    pub async fn request(self: Arc<Self>, request: Value) -> Done {
        let (nonce, name) = match opened(&request) {
            Ok(opened) => opened,
            Err(reply) => {
                return Done {
                    reply,
                    subscribe: None,
                };
            }
        };
        let args = request.get("args");
        let mut subscribe = None;
        let answer = match scope::command(&name) {
            Some(rule) if self.allowed(&name, rule) => match name.as_str() {
                "SUBSCRIBE" => self.subscribe(&request, args).await.map(|starts| {
                    subscribe = Some(starts);
                    json!({"evt": request["evt"]})
                }),
                "UNSUBSCRIBE" => self.unsubscribe(&request, args),
                _ => self.run(&name, args).await,
            },
            _ => Err(no_scope()),
        };
        let reply = match answer {
            Ok(data) => json!({"cmd": name, "data": data, "evt": null, "nonce": nonce}),
            Err(error) => error_reply(nonce, json!(name), error),
        };
        Done { reply, subscribe }
    }

    fn allowed(&self, name: &str, rule: scope::Rule) -> bool {
        // A page sets no activity: its process is unknown, so nothing would end it.
        (self.local || name != "SET_ACTIVITY") && lock(&self.authorization).scopes.allow(rule)
    }

    async fn run(&self, name: &str, args: Option<&Value>) -> Answer {
        let invalid = |message| RpcError::new(codes::INVALID_PAYLOAD, message);
        match name {
            "SET_ACTIVITY" => validate::set_activity(args).map_err(invalid)?,
            "SET_VOICE_SETTINGS" => {
                let devices = self.devices(args).await?;
                validate::voice_settings(args, &devices).map_err(invalid)?;
            }
            _ => validate::command(name, args).map_err(invalid)?,
        }
        let empty = json!({});
        let args = args.unwrap_or(&empty);
        let text = |key: &str| args[key].as_str().map(str::to_owned);
        match name {
            "SET_ACTIVITY" => self.set_activity(args).await,
            "AUTHORIZE" => self.authorize(args).await,
            "AUTHENTICATE" => self.authenticate(args["access_token"].as_str()).await,
            "GET_CHANNEL" => {
                let private = lock(&self.authorization).scopes.reads_private_channels();
                let id = text("channel_id").unwrap_or_default();
                self.ask(Ask::Channel { id, private }).await
            }
            "GET_CHANNELS" => {
                let guild = text("guild_id").filter(|guild| !guild.is_empty());
                self.ask(Ask::Channels { guild }).await
            }
            "GET_GUILDS" => self.ask(Ask::Guilds).await,
            "GET_GUILD" => {
                let id = text("guild_id").unwrap_or_default();
                let late = RpcError::new(
                    codes::GET_GUILD_TIMED_OUT,
                    "Request to get guild timed out.",
                );
                let missing = payload::invalid_guild(&id);
                let known = Ask::KnowsGuild(id.clone());
                self.ask_waiting(Ask::Guild(id), known, missing, args, late).await
            }
            "GET_SELECTED_VOICE_CHANNEL" => self.ask(Ask::SelectedVoiceChannel).await,
            "SELECT_VOICE_CHANNEL" => {
                let channel = text("channel_id");
                let ask = Ask::SelectVoiceChannel {
                    channel: channel.clone(),
                    force: args["force"].as_bool().unwrap_or(false),
                    navigate: args["navigate"].as_bool().unwrap_or(false),
                };
                let late = "Request to select voice channel timed out.";
                self.select(ask, channel, args, late).await
            }
            "SELECT_TEXT_CHANNEL" => {
                let channel = text("channel_id");
                let ask = Ask::SelectTextChannel {
                    channel: channel.clone(),
                };
                let late = "Request to select text channel timed out.";
                self.select(ask, channel, args, late).await
            }
            "GET_VOICE_SETTINGS" => self.ask(Ask::VoiceSettings).await,
            "SET_VOICE_SETTINGS" => self.ask(Ask::SetVoiceSettings { args: args.clone() }).await,
            "SET_USER_VOICE_SETTINGS" => {
                self.ask(Ask::SetUserVoiceSettings { args: args.clone() })
                    .await
            }
            "GET_SOUNDBOARD_SOUNDS" => self.ask(Ask::SoundboardSounds).await,
            "PLAY_SOUNDBOARD_SOUND" => {
                let ask = Ask::PlaySoundboardSound {
                    guild: text("guild_id").unwrap_or_default(),
                    sound: text("sound_id").unwrap_or_default(),
                };
                self.ask(ask).await
            }
            "TOGGLE_VIDEO" => self.ask(Ask::ToggleVideo).await,
            "TOGGLE_SCREENSHARE" => {
                let pid = args["pid"].as_f64().map(|pid| pid as u64);
                self.ask(Ask::ToggleScreenshare { pid }).await
            }
            _ => Err(no_scope()),
        }
    }

    // ---- questions to the app ----

    /// Waits until this client may ask again; requests wait in their order.
    async fn turn(&self) {
        let mut pace = self.pace.lock().await;
        loop {
            let now = Instant::now();
            let gained = now.duration_since(pace.at).as_secs_f64() * ASKS_PER_SECOND;
            pace.left = (pace.left + gained).min(ASK_BURST);
            pace.at = now;
            if pace.left >= 1. {
                pace.left -= 1.;
                return;
            }
            let wait = (1. - pace.left) / ASKS_PER_SECOND;
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }

    async fn ask(&self, ask: Ask) -> Answer {
        self.turn().await;
        let patient = matches!(ask, Ask::Authorize { .. });
        let (id, answer) = self.shared.hub.open_ask();
        let _asked = Asked {
            shared: &self.shared,
            id,
        };
        self.shared.emit(Event::Ask {
            id,
            socket: self.id,
            ask,
        });
        let answer = if patient {
            answer.await.ok()
        } else {
            tokio::time::timeout(ASK_TIMEOUT, answer)
                .await
                .ok()
                .and_then(Result::ok)
        };
        answer.unwrap_or_else(|| Err(RpcError::new(codes::UNKNOWN_ERROR, "Unknown Error")))
    }

    /// `storeWait`: a request with a `timeout` whose channel or server is `missing` looks for it until the time is
    /// up, then fails as `late`.
    async fn ask_waiting(
        &self,
        ask: Ask,
        known: Ask,
        missing: RpcError,
        args: &Value,
        late: RpcError,
    ) -> Answer {
        let first = self.ask(ask.clone()).await;
        let seconds = args["timeout"].as_f64().unwrap_or(0.);
        if seconds <= 0. || first.as_ref().err() != Some(&missing) {
            return first;
        }
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(late);
            }
            tokio::time::sleep(left.min(WAIT_STEP)).await;
            if self.ask(known.clone()).await.is_ok() {
                return self.ask(ask).await;
            }
        }
    }

    async fn select(&self, ask: Ask, channel: Option<String>, args: &Value, late: &str) -> Answer {
        let Some(id) = channel else {
            return self.ask(ask).await;
        };
        let missing = payload::invalid_channel(&id);
        let late = RpcError::new(codes::SELECT_CHANNEL_TIMED_OUT, late);
        self.ask_waiting(ask, Ask::KnowsChannel(id), missing, args, late)
            .await
    }

    /// The devices `SET_VOICE_SETTINGS` may name, asked for only when it names one.
    async fn devices(&self, args: Option<&Value>) -> Result<Devices, RpcError> {
        let names = |side: &str| {
            args.is_some_and(|args| args[side].get("device_id").is_some())
        };
        if !names("input") && !names("output") {
            return Ok(Devices::default());
        }
        let settings = self.ask(Ask::VoiceSettings).await?;
        let ids = |side: &str| -> Vec<String> {
            settings[side]["available_devices"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|device| device["id"].as_str().map(str::to_owned))
                .collect()
        };
        Ok(Devices {
            inputs: ids("input"),
            outputs: ids("output"),
        })
    }

    // ---- authorization ----

    /// Marks the connection as authorizing, unless it is or already has a token.
    fn begin_auth(&self, busy: &str) -> Result<Authing<'_>, RpcError> {
        let mut authorization = lock(&self.authorization);
        if authorization.authenticated {
            return Err(RpcError::new(codes::INVALID_COMMAND, "Already authenticated"));
        }
        if authorization.authing {
            return Err(RpcError::new(codes::INVALID_COMMAND, busy));
        }
        authorization.authing = true;
        Ok(Authing(self))
    }

    fn mismatch() -> RpcError {
        RpcError::new(
            codes::INVALID_CLIENTID,
            "Application does not match the connection's",
        )
    }

    async fn authorize(&self, args: &Value) -> Answer {
        let client = args["client_id"].as_str().unwrap_or_default();
        if client.is_empty() {
            return Err(RpcError::new(codes::INVALID_CLIENTID, "No client id provided"));
        }
        let _authing = self.begin_auth("Already authing")?;
        if args["response_type"] == "token" {
            return Err(RpcError::new(
                codes::INVALID_COMMAND,
                "Authorization response_type \"token\" is not supported",
            ));
        }
        if self.application["id"].as_str() != Some(client) {
            return Err(Self::mismatch());
        }
        self.ask(Ask::Authorize { args: args.clone() }).await
    }

    /// `Dp`. The token goes to Discord and back to the client that sent it, and nowhere else.
    async fn authenticate(&self, token: Option<&str>) -> Answer {
        let Some(token) = token else {
            return Err(RpcError::new(codes::INVALID_TOKEN, "No access token provided"));
        };
        let _authing = self.begin_auth("Already authenticating")?;
        self.turn().await;
        let dir = self.shared.dir.as_ref();
        let found = tokio::time::timeout(
            self.shared.config.application_timeout,
            dir.authorization(token),
        )
        .await
        .ok()
        .flatten();
        let invalid =
            || RpcError::new(codes::INVALID_TOKEN, format!("Invalid access token: {token}"));
        let Some(found) = found.filter(Value::is_object) else {
            return Err(invalid());
        };
        let Some(application) = found["application"]["id"].as_str() else {
            return Err(invalid());
        };
        if self.application["id"].as_str() != Some(application) {
            return Err(Self::mismatch());
        }
        let account = dir.current_user();
        let account = account.as_ref().and_then(|user| user["id"].as_str());
        if account.is_none() || found["user"]["id"].as_str() != account {
            return Err(RpcError::new(
                codes::INVALID_TOKEN,
                "Token does not match current user",
            ));
        }
        let Some(scopes) = found["scopes"].as_array() else {
            return Err(invalid());
        };
        {
            let mut authorization = lock(&self.authorization);
            authorization
                .scopes
                .grant(scopes.iter().filter_map(|scope| scope.as_str().map(str::to_owned)));
            authorization.authenticated = true;
        }
        self.shared.hub.authenticated(self.id, token);
        Ok(json!({
            "application": found["application"],
            "user": found["user"],
            "access_token": token,
            "expires": found["expires"],
            "scopes": scopes,
        }))
    }

    // ---- activity ----

    async fn set_activity(&self, args: &Value) -> Answer {
        let _turn = self.activity.lock().await;
        let now = (self.shared.clock)();
        let (dir, cache) = (self.shared.dir.as_ref(), &self.shared.cache);
        let outcome = activity::set_activity(dir, cache, &self.application, args, now).await?;
        let (pid, activity, party_privacy) = match outcome {
            Outcome::Cleared { pid } => (pid, None, None),
            Outcome::Set {
                pid,
                activity,
                party_privacy,
            } => (pid, Some(activity), party_privacy),
        };
        self.shared.emit(Event::Activity {
            socket: self.id,
            pid: Some(pid),
            application_id: self.application["id"].as_str().map(str::to_owned),
            activity: activity.clone(),
            party_privacy,
        });
        Ok(activity.unwrap_or(Value::Null))
    }

    // ---- subscriptions ----

    fn topic(request: &Value) -> Result<Option<Topic>, RpcError> {
        let name = request["evt"].as_str().unwrap_or_default();
        match Topic::from_name(name) {
            Some(topic) => Ok(Some(topic)),
            None if OTHER_EVENTS.contains(&name) => Ok(None),
            None => {
                let shown = match request.get("evt") {
                    None => "undefined".to_owned(),
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                };
                Err(RpcError::new(
                    codes::INVALID_EVENT,
                    format!("Invalid event: {shown}"),
                ))
            }
        }
    }

    async fn subscribe(
        &self,
        request: &Value,
        args: Option<&Value>,
    ) -> Result<(Topic, Option<Value>, u64), RpcError> {
        let topic = Self::topic(request)?
            .filter(|topic| lock(&self.authorization).scopes.allow(topic.rule()))
            .ok_or_else(no_scope)?;
        let invalid = || {
            RpcError::new(
                codes::INVALID_PAYLOAD,
                "Invalid subscription parameters provided",
            )
        };
        if args.is_some_and(|args| args.to_string().len() > MAX_SUBSCRIPTION_ARGS) {
            return Err(invalid());
        }
        let mut named = None;
        if let Some((key, required)) = topic.argument() {
            let args = args.and_then(Value::as_object).ok_or_else(invalid)?;
            named = match args.get(key) {
                Some(value) => Some(
                    value
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(invalid)?
                        .to_owned(),
                ),
                None if required => return Err(invalid()),
                None => None,
            };
        }
        let number = {
            let mut starting = lock(&self.starting);
            if self.shared.hub.held(self.id) + starting.waiting.len() >= MAX_SUBSCRIPTIONS {
                return Err(RpcError::new(codes::UNKNOWN_ERROR, "Too many subscriptions"));
            }
            starting.next += 1;
            let number = starting.next;
            starting.waiting.push((number, topic, args.cloned()));
            number
        };
        if let Some(id) = named {
            let known = if topic == Topic::GuildStatus {
                Ask::KnowsGuild(id)
            } else {
                Ask::KnowsChannel(id)
            };
            if let Err(error) = self.ask(known).await {
                self.taken_back(number);
                return Err(error);
            }
        }
        Ok((topic, args.cloned(), number))
    }

    /// Removes a `SUBSCRIBE` that waited to start. True when `UNSUBSCRIBE` took it back before.
    fn taken_back(&self, number: u64) -> bool {
        let mut starting = lock(&self.starting);
        let before = starting.waiting.len();
        starting.waiting.retain(|(known, ..)| *known != number);
        starting.waiting.len() == before
    }

    fn unsubscribe(&self, request: &Value, args: Option<&Value>) -> Answer {
        if let Some(topic) = Self::topic(request)? {
            lock(&self.starting)
                .waiting
                .retain(|(_, known, held)| *known != topic || held.as_ref() != args);
            self.shared.hub.unsubscribe(self.id, topic, args);
        }
        Ok(json!({"evt": request["evt"]}))
    }

    /// Starts the subscription of an answered `SUBSCRIBE` and tells the app.
    fn start(&self, topic: Topic, args: Option<Value>, number: u64) {
        if self.taken_back(number) {
            return;
        }
        self.shared.hub.subscribe(self.id, topic, args);
        self.shared.emit(Event::Subscribed { topic });
    }
}

/// Web sockets served at once. A page of any site can open them, so they never take the places of pipe clients.
const MAX_WEB: usize = 16;

/// A connection the server counts, from its first byte to its end, however that comes.
pub(crate) struct Connection {
    shared: Arc<Shared>,
    pub id: u64,
    /// A pipe client: the app is told that it ends.
    local: bool,
}

impl Connection {
    /// `None` when the server is full.
    pub fn open(shared: &Arc<Shared>, local: bool) -> Option<Self> {
        let (active, most) = shared.places(local);
        if active.fetch_add(1, Ordering::SeqCst) >= most {
            active.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self {
            id: shared.next_socket.fetch_add(1, Ordering::SeqCst),
            shared: shared.clone(),
            local,
        })
    }
}

impl Shared {
    fn places(&self, local: bool) -> (&AtomicUsize, usize) {
        if local {
            (&self.active, self.config.max_connections)
        } else {
            (&self.active_web, self.config.max_connections.min(MAX_WEB))
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.places(self.local).0.fetch_sub(1, Ordering::SeqCst);
        self.shared.hub.disconnect(self.id);
        if self.local {
            self.shared.emit(Event::Disconnected { socket: self.id });
        }
    }
}

type Working = Pin<Box<dyn Future<Output = Done> + Send>>;

/// The requests and events of a connection that got its `READY`.
pub(crate) struct Running {
    core: Arc<Core>,
    working: FuturesUnordered<Working>,
    queued: mpsc::Receiver<Value>,
    ending: watch::Receiver<Option<Ending>>,
}

/// What a connection does next.
pub(crate) enum Next {
    Send(Value),
    End(Ending),
}

async fn ended(ending: &mut watch::Receiver<Option<Ending>>) -> Ending {
    let ended = ending
        .wait_for(Option::is_some)
        .await
        .ok()
        .and_then(|ending| ending.clone());
    match ended {
        Some(ending) => ending,
        None => std::future::pending().await,
    }
}

impl Running {
    pub fn new(connection: &Connection, application: Value) -> Self {
        let shared = connection.shared.clone();
        let (queued, ending) = shared.hub.connect(connection.id);
        Self {
            core: Arc::new(Core::new(shared, connection.id, connection.local, application)),
            working: FuturesUnordered::new(),
            queued,
            ending,
        }
    }

    pub fn has_room(&self) -> bool {
        self.working.len() < MAX_AT_ONCE
    }

    pub fn request(&self, request: Value) {
        self.working.push(Box::pin(self.core.clone().request(request)));
    }

    /// The next message for the client. Cancel safe.
    pub async fn next(&mut self) -> Next {
        tokio::select! {
            ending = ended(&mut self.ending) => Next::End(ending),
            Some(done) = self.working.next(), if !self.working.is_empty() => {
                if let Some((topic, args, number)) = done.subscribe {
                    self.core.start(topic, args, number);
                }
                Next::Send(done.reply)
            }
            Some(event) = self.queued.recv() => Next::Send(event),
        }
    }
}
