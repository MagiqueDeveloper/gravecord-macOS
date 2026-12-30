//! A companion program over an in-memory pipe: what it is refused, how it gets a token accepted, each command's question
//! to the app and reply, and the events it subscribes to.

use dc_rpc::{
    Ask, BoxFuture, Config, Decoder, Directory, Event, Hub, Opcode, RpcError, Shared, Topic, encode,
    payload, serve,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::{mpsc, watch};

const PATIENCE: Duration = Duration::from_secs(5);

/// Knows application 100 and account 9. The token `scopes:a b` carries the scopes a and b.
struct Account;

impl Directory for Account {
    fn application(&self, id: &str) -> BoxFuture<'_, Option<Value>> {
        let found = (id == "100").then(|| json!({"id": "100", "name": "Deck"}));
        Box::pin(async move { found })
    }
    fn assets(&self, _: &str) -> BoxFuture<'_, Option<Vec<Value>>> {
        Box::pin(async { None })
    }
    fn external_assets(&self, _: &str, _: Vec<String>) -> BoxFuture<'_, Option<Vec<Value>>> {
        Box::pin(async { None })
    }
    fn authorization(&self, token: &str) -> BoxFuture<'_, Option<Value>> {
        let of = |application: &str, user: &str, scopes: &str| {
            let scopes: Vec<&str> = scopes.split(' ').collect();
            json!({"application": {"id": application, "name": "Deck"}, "user": {"id": user},
                "scopes": scopes, "expires": "2027-01-01T00:00:00+00:00"})
        };
        let found = match token {
            "other-application" => Some(of("200", "9", "rpc")),
            "other-user" => Some(of("100", "8", "rpc")),
            "no-user" => Some(json!({"application": {"id": "100"}, "scopes": ["rpc"]})),
            _ => token
                .strip_prefix("scopes:")
                .map(|scopes| of("100", "9", scopes)),
        };
        Box::pin(async move { found })
    }
    fn current_user(&self) -> Option<Value> {
        Some(json!({"id": "9", "username": "me"}))
    }
}

struct Rig {
    stream: DuplexStream,
    decoder: Decoder,
    events: mpsc::UnboundedReceiver<Event>,
    hub: Arc<Hub>,
    _stop: watch::Sender<bool>,
}

impl Rig {
    /// A client past its handshake.
    async fn new() -> Self {
        let (events_tx, events) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(Arc::new(Account), events_tx, Config::default()));
        let hub = shared.hub();
        let (stream, theirs) = tokio::io::duplex(64 * 1024);
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(async move { serve(theirs, &shared, stopped).await });
        let mut rig = Self {
            stream,
            decoder: Decoder::default(),
            events,
            hub,
            _stop: stop,
        };
        let hello = encode(Opcode::Handshake, &json!({"v": 1, "client_id": "100"}));
        rig.stream.write_all(&hello).await.unwrap();
        assert_eq!(rig.message().await["evt"], "READY");
        assert!(matches!(rig.event().await, Event::Connected { .. }));
        rig
    }

    /// A client whose token carries `scopes`.
    async fn with(scopes: &str) -> Self {
        let mut rig = Self::new().await;
        let args = json!({"access_token": format!("scopes:{scopes}")});
        let reply = rig.command("AUTHENTICATE", args).await;
        assert_eq!(reply["evt"], Value::Null, "{reply}");
        rig
    }

    async fn frame(&mut self) -> Option<(Opcode, Value)> {
        let mut buffer = [0u8; 4096];
        loop {
            if let Some(frame) = self.decoder.next_frame().unwrap() {
                return Some(frame);
            }
            let read = tokio::time::timeout(PATIENCE, self.stream.read(&mut buffer))
                .await
                .expect("a frame within five seconds")
                .unwrap_or(0);
            if read == 0 {
                return None;
            }
            self.decoder.push(&buffer[..read]).unwrap();
        }
    }

    async fn message(&mut self) -> Value {
        let (opcode, message) = self.frame().await.expect("a message");
        assert_eq!(opcode, Opcode::Frame);
        message
    }

    async fn event(&mut self) -> Event {
        tokio::time::timeout(PATIENCE, self.events.recv())
            .await
            .expect("an event within five seconds")
            .expect("the server runs")
    }

    async fn send(&mut self, request: Value) {
        let frame = encode(Opcode::Frame, &request);
        self.stream.write_all(&frame).await.unwrap();
    }

    async fn request(&mut self, cmd: &str, args: Value) {
        self.send(json!({"cmd": cmd, "args": args, "nonce": "n1"})).await;
    }

    /// A command the server answers by itself.
    async fn command(&mut self, cmd: &str, args: Value) -> Value {
        self.request(cmd, args).await;
        self.message().await
    }

    async fn asked(&mut self) -> (u64, Ask) {
        match self.event().await {
            Event::Ask { id, ask, .. } => (id, ask),
            other => panic!("expected a question, got {other:?}"),
        }
    }

    /// The error's code and message, and nothing asked of the app.
    async fn refused(&mut self, cmd: &str, args: Value) -> (i64, String) {
        let reply = self.command(cmd, args).await;
        assert!(self.events.try_recv().is_err(), "{cmd} reached the app");
        error(&reply)
    }

    async fn subscribe(&mut self, topic: Topic, args: Value) -> Value {
        self.send(json!({"cmd": "SUBSCRIBE", "evt": topic.name(), "args": args, "nonce": "s"}))
            .await;
        if args.as_object().is_some_and(|args| !args.is_empty()) {
            let (id, _) = self.asked().await;
            self.hub.answer(id, Ok(Value::Null));
        }
        self.message().await
    }

    /// Nothing more was sent: the answer to a ping comes next.
    async fn quiet(&mut self) {
        let ping = encode(Opcode::Ping, &json!(1));
        self.stream.write_all(&ping).await.unwrap();
        assert_eq!(self.frame().await, Some((Opcode::Pong, json!(1))));
    }
}

fn error(reply: &Value) -> (i64, String) {
    assert_eq!(reply["evt"], "ERROR", "{reply}");
    (
        reply["data"]["code"].as_i64().unwrap(),
        reply["data"]["message"].as_str().unwrap().to_owned(),
    )
}

fn no_scope() -> (i64, String) {
    (4006, "Not authenticated or invalid scope".into())
}

/// Every command but the open ones and those the local scope gives, with arguments that would be valid.
fn commands() -> Vec<(&'static str, Value, Ask, Value)> {
    let text = str::to_owned;
    let settings = payload::VoiceSettings::default().json();
    vec![
        ("GET_SELECTED_VOICE_CHANNEL", json!({}), Ask::SelectedVoiceChannel, Value::Null),
        (
            "SELECT_VOICE_CHANNEL",
            json!({"channel_id": "5", "force": true, "navigate": true}),
            Ask::SelectVoiceChannel {
                channel: Some(text("5")),
                force: true,
                navigate: true,
            },
            payload::Channel::default().json(),
        ),
        (
            "SELECT_VOICE_CHANNEL",
            json!({"channel_id": null}),
            Ask::SelectVoiceChannel {
                channel: None,
                force: false,
                navigate: false,
            },
            Value::Null,
        ),
        ("GET_VOICE_SETTINGS", json!({}), Ask::VoiceSettings, settings.clone()),
        (
            "SET_VOICE_SETTINGS",
            json!({"mute": true, "input": {"volume": 40}}),
            Ask::SetVoiceSettings {
                args: json!({"mute": true, "input": {"volume": 40}}),
            },
            settings,
        ),
        (
            "SET_USER_VOICE_SETTINGS",
            json!({"user_id": "4", "volume": 150}),
            Ask::SetUserVoiceSettings {
                args: json!({"user_id": "4", "volume": 150}),
            },
            payload::user_voice_settings("4", 150., false),
        ),
        (
            "GET_GUILD",
            json!({"guild_id": "1"}),
            Ask::Guild(text("1")),
            payload::Guild::default().detailed_json(None),
        ),
        ("GET_GUILDS", json!({}), Ask::Guilds, json!({"guilds": []})),
        (
            "GET_CHANNEL",
            json!({"channel_id": "5"}),
            Ask::Channel {
                id: text("5"),
                private: true,
            },
            payload::Channel::default().json(),
        ),
        (
            "GET_CHANNELS",
            json!({"guild_id": "1"}),
            Ask::Channels {
                guild: Some(text("1")),
            },
            json!({"channels": [{"id": "5", "name": "general", "type": 0}]}),
        ),
        (
            "SELECT_TEXT_CHANNEL",
            json!({"channel_id": "5"}),
            Ask::SelectTextChannel {
                channel: Some(text("5")),
            },
            payload::Channel::default().json(),
        ),
        (
            "PLAY_SOUNDBOARD_SOUND",
            json!({"guild_id": "1", "sound_id": "2"}),
            Ask::PlaySoundboardSound {
                guild: text("1"),
                sound: text("2"),
            },
            Value::Null,
        ),
        ("TOGGLE_VIDEO", json!({}), Ask::ToggleVideo, Value::Null),
        (
            "TOGGLE_SCREENSHARE",
            json!({"pid": 77}),
            Ask::ToggleScreenshare { pid: Some(77) },
            Value::Null,
        ),
    ]
}

#[tokio::test]
async fn without_a_token_nothing_reaches_the_app() {
    let mut rig = Rig::new().await;
    for (cmd, args, ..) in commands() {
        assert_eq!(rig.refused(cmd, args).await, no_scope(), "{cmd}");
    }
    for evt in ["VOICE_STATE_CREATE", "VOICE_SETTINGS_UPDATE", "GUILD_CREATE", "MESSAGE_CREATE"] {
        let request = json!({"cmd": "SUBSCRIBE", "evt": evt, "args": {"channel_id": "5"}, "nonce": "s"});
        rig.send(request).await;
        assert_eq!(error(&rig.message().await), no_scope(), "{evt}");
    }
    rig.send(json!({"cmd": "SUBSCRIBE", "evt": "NOPE", "nonce": "s"})).await;
    assert_eq!(error(&rig.message().await), (4004, "Invalid event: NOPE".into()));
    assert!(rig.events.try_recv().is_err());
}

#[tokio::test]
async fn a_token_opens_only_what_its_scopes_cover() {
    let mut rig = Rig::with("identify rpc.voice.read").await;
    for (cmd, args, ..) in commands() {
        if !matches!(cmd, "GET_SELECTED_VOICE_CHANNEL" | "GET_VOICE_SETTINGS") {
            assert_eq!(rig.refused(cmd, args).await, no_scope(), "{cmd}");
        }
    }
}

#[tokio::test]
async fn each_command_asks_the_app_and_passes_its_answer_on() {
    let mut rig = Rig::with("rpc rpc.voice.write rpc.video.write rpc.screenshare.write").await;
    for (cmd, args, expected, data) in commands() {
        rig.request(cmd, args).await;
        let (id, ask) = rig.asked().await;
        assert_eq!(ask, expected, "{cmd}");
        rig.hub.answer(id, Ok(data.clone()));
        assert_eq!(
            rig.message().await,
            json!({"cmd": cmd, "data": data, "evt": null, "nonce": "n1"})
        );
        rig.request(cmd, json!({"channel_id": "5", "guild_id": "1", "user_id": "4", "sound_id": "2"}))
            .await;
        let (id, _) = rig.asked().await;
        rig.hub.answer(id, Err(RpcError::new(4005, "Invalid Channel.")));
        assert_eq!(error(&rig.message().await), (4005, "Invalid Channel.".into()));
    }
}

#[tokio::test]
async fn the_local_scope_gives_the_sounds_and_the_speaking_events() {
    let mut rig = Rig::new().await;
    rig.request("GET_SOUNDBOARD_SOUNDS", json!({})).await;
    let (id, ask) = rig.asked().await;
    assert_eq!(ask, Ask::SoundboardSounds);
    rig.hub.answer(id, Ok(json!([])));
    assert_eq!(rig.message().await["data"], json!([]));
    let reply = rig.subscribe(Topic::SpeakingStart, json!({"channel_id": "5"})).await;
    assert_eq!(reply["data"], json!({"evt": "SPEAKING_START"}));
}

#[tokio::test]
async fn invalid_arguments_stop_before_the_app() {
    let mut rig = Rig::with("rpc rpc.voice.write").await;
    let refused = rig.refused("GET_CHANNEL", json!({})).await;
    assert_eq!(refused, (4000, "\"channel_id\" is required".into()));
    let refused = rig.refused("SET_VOICE_SETTINGS", json!({"output": {"volume": 201}})).await;
    assert_eq!(
        refused,
        (4000, "\"output.volume\" must be less than or equal to 200".into())
    );

    // A device is checked against those the app has.
    rig.request("SET_VOICE_SETTINGS", json!({"input": {"device_id": "gone"}}))
        .await;
    let (id, ask) = rig.asked().await;
    assert_eq!(ask, Ask::VoiceSettings);
    let mut settings = payload::VoiceSettings::default();
    settings.input.devices = vec![("default".into(), "Default".into())];
    rig.hub.answer(id, Ok(settings.json()));
    assert_eq!(
        error(&rig.message().await),
        (4000, "\"input.device_id\" must be one of [default]".into())
    );
    assert!(rig.events.try_recv().is_err());
}

#[tokio::test]
async fn a_token_is_checked_against_the_application_and_the_account() {
    let mut rig = Rig::new().await;
    for (token, code, message) in [
        (json!("bad"), 4009, "Invalid access token: bad"),
        (json!("other-application"), 4007, "Application does not match the connection's"),
        (json!("other-user"), 4009, "Token does not match current user"),
        (json!("no-user"), 4009, "Token does not match current user"),
        (Value::Null, 4009, "No access token provided"),
        (json!(5), 4000, "\"access_token\" must be a string"),
    ] {
        let refused = rig.refused("AUTHENTICATE", json!({"access_token": token})).await;
        assert_eq!(refused, (code, message.to_owned()));
        assert_eq!(rig.refused("GET_GUILDS", json!({})).await, no_scope());
    }
    let token = json!({"access_token": "scopes:rpc identify"});
    let reply = rig.command("AUTHENTICATE", token.clone()).await;
    assert_eq!(
        reply["data"],
        json!({"application": {"id": "100", "name": "Deck"}, "user": {"id": "9"},
            "access_token": "scopes:rpc identify", "expires": "2027-01-01T00:00:00+00:00",
            "scopes": ["rpc", "identify"]})
    );
    for cmd in ["AUTHENTICATE", "AUTHORIZE"] {
        let mut args = token.clone();
        args["client_id"] = json!("100");
        assert_eq!(rig.refused(cmd, args).await, (4002, "Already authenticated".into()));
    }
}

#[tokio::test]
async fn authorize_waits_for_the_window_and_returns_its_code() {
    let mut rig = Rig::new().await;
    for (args, code, message) in [
        (json!({}), 4007, "No client id provided"),
        (json!({"client_id": "200"}), 4007, "Application does not match the connection's"),
        (
            json!({"client_id": "100", "response_type": "token"}),
            4002,
            "Authorization response_type \"token\" is not supported",
        ),
    ] {
        assert_eq!(rig.refused("AUTHORIZE", args).await, (code, message.to_owned()));
    }

    let args = json!({"client_id": "100", "scopes": ["rpc", "identify"]});
    rig.request("AUTHORIZE", args.clone()).await;
    let (id, ask) = rig.asked().await;
    assert_eq!(ask, Ask::Authorize { args: args.clone() });
    // Only one at a time.
    let busy = rig.refused("AUTHORIZE", args.clone()).await;
    assert_eq!(busy, (4002, "Already authing".into()));
    let declined = "OAuth2 Error: access_denied: Unknown Error";
    rig.hub.answer(id, Err(RpcError::new(5000, declined)));
    assert_eq!(error(&rig.message().await), (5000, declined.into()));
    assert_eq!(rig.refused("GET_GUILDS", json!({})).await, no_scope());

    rig.request("AUTHORIZE", args).await;
    let (id, _) = rig.asked().await;
    rig.hub.answer(id, Ok(json!({"code": "abc"})));
    assert_eq!(rig.message().await["data"], json!({"code": "abc"}));
    // A code is not a token.
    assert_eq!(rig.refused("GET_GUILDS", json!({})).await, no_scope());
}

#[tokio::test]
async fn a_client_that_leaves_takes_its_question_back() {
    let mut rig = Rig::new().await;
    rig.request("AUTHORIZE", json!({"client_id": "100"})).await;
    let (id, _) = rig.asked().await;
    rig.stream.shutdown().await.unwrap();
    let mut seen = [rig.event().await, rig.event().await];
    seen.sort_by_key(|event| matches!(event, Event::Disconnected { .. }));
    assert_eq!(seen[0], Event::Withdrawn { id });
    assert_eq!(seen[1], Event::Disconnected { socket: 1 });
    // An answer that comes too late goes nowhere.
    rig.hub.answer(id, Ok(json!({"code": "abc"})));
}

#[tokio::test]
async fn a_timeout_waits_for_the_channel_to_appear() {
    let mut rig = Rig::with("rpc").await;
    let select = |timeout: f64| json!({"channel_id": "5", "timeout": timeout});
    let missing = || Err(payload::invalid_channel("5"));

    rig.request("SELECT_TEXT_CHANNEL", select(0.)).await;
    let (id, _) = rig.asked().await;
    rig.hub.answer(id, missing());
    assert_eq!(error(&rig.message().await), (4005, "Invalid channel id: 5".into()));

    rig.request("SELECT_VOICE_CHANNEL", select(30.)).await;
    let (id, first) = rig.asked().await;
    rig.hub.answer(id, missing());
    let (id, ask) = rig.asked().await;
    assert_eq!(ask, Ask::KnowsChannel("5".into()));
    rig.hub.answer(id, Ok(Value::Null));
    let (id, again) = rig.asked().await;
    assert_eq!(again, first);
    rig.hub.answer(id, Ok(json!({"id": "5"})));
    assert_eq!(rig.message().await["data"], json!({"id": "5"}));

    rig.request("SELECT_VOICE_CHANNEL", select(0.3)).await;
    let (id, _) = rig.asked().await;
    rig.hub.answer(id, missing());
    let hub = rig.hub.clone();
    let mut events = std::mem::replace(&mut rig.events, mpsc::unbounded_channel().1);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let Event::Ask { id, .. } = event {
                hub.answer(id, Err(payload::invalid_channel("5")));
            }
        }
    });
    assert_eq!(
        error(&rig.message().await),
        (5001, "Request to select voice channel timed out.".into())
    );
}

#[tokio::test]
async fn speaking_goes_to_those_who_named_the_channel() {
    let mut rig = Rig::with("rpc.voice.read").await;
    assert!(!rig.hub.wants(Topic::SpeakingStart));
    rig.subscribe(Topic::SpeakingStart, json!({"channel_id": "5"})).await;
    rig.subscribe(Topic::SpeakingStop, json!({})).await;
    let data = json!({"channel_id": "5", "user_id": "4"});
    rig.hub.publish(Topic::SpeakingStart, Some("5"), &data);
    assert_eq!(
        rig.message().await,
        json!({"cmd": "DISPATCH", "data": data, "evt": "SPEAKING_START", "nonce": null})
    );
    rig.hub.publish(Topic::SpeakingStart, Some("6"), &data);
    rig.hub.publish(Topic::SpeakingStop, Some("5"), &data);
    rig.quiet().await;

    let request = json!({"cmd": "UNSUBSCRIBE", "evt": "SPEAKING_START", "args": {"channel_id": "5"}, "nonce": "u"});
    rig.send(request).await;
    assert_eq!(rig.message().await["data"], json!({"evt": "SPEAKING_START"}));
    assert!(!rig.hub.wants(Topic::SpeakingStart));
}

#[tokio::test]
async fn dispatched_events_reach_every_subscriber() {
    let mut rig = Rig::with("rpc").await;
    for (topic, data) in [
        (Topic::GuildCreate, json!({"id": "1", "name": "Home"})),
        (Topic::ChannelCreate, json!({"id": "5", "name": "general", "type": 0})),
        (Topic::VoiceChannelSelect, json!({"channel_id": null, "guild_id": null})),
    ] {
        rig.subscribe(topic, json!({})).await;
        assert_eq!(rig.event().await, Event::Subscribed { topic });
        rig.hub.publish(topic, None, &data);
        let message = rig.message().await;
        assert_eq!((&message["evt"], &message["data"]), (&json!(topic.name()), &data));
    }
    assert!(!rig.hub.follows_state());
}

fn person(id: &str, muted: bool) -> Value {
    payload::VoiceState {
        nick: format!("n{id}"),
        volume: 100.,
        self_mute: muted,
        user: json!({"id": id}),
        ..payload::VoiceState::default()
    }
    .json()
}

#[tokio::test]
async fn voice_states_tell_who_came_changed_and_left() {
    let mut rig = Rig::with("rpc.voice.read").await;
    for topic in [Topic::VoiceStateCreate, Topic::VoiceStateUpdate, Topic::VoiceStateDelete] {
        rig.subscribe(topic, json!({"channel_id": "5"})).await;
        assert_eq!(rig.event().await, Event::Subscribed { topic });
    }
    assert!(rig.hub.follows_state());
    assert_eq!(rig.hub.voice_channels(), ["5"]);

    // The first state: everybody there is an update, nobody came or left.
    rig.hub.voice_states("5", Some(&json!([person("1", false), person("2", false)])));
    for id in ["1", "2"] {
        let message = rig.message().await;
        assert_eq!(message["evt"], "VOICE_STATE_UPDATE");
        let mut expected = person(id, false);
        expected["channel_id"] = json!("5");
        assert_eq!(message["data"], expected);
    }
    rig.hub.voice_states("6", Some(&json!([person("7", false)])));
    rig.hub.voice_states("5", Some(&json!([person("1", false), person("2", false)])));
    rig.quiet().await;

    rig.hub.voice_states("5", Some(&json!([person("1", true), person("3", false)])));
    let mut seen = Vec::new();
    for _ in 0..4 {
        let message = rig.message().await;
        let user = message["data"]["user"]["id"].as_str().unwrap();
        seen.push(format!("{} {user}", message["evt"].as_str().unwrap()));
    }
    seen.sort();
    assert_eq!(
        seen,
        [
            "VOICE_STATE_CREATE 3",
            "VOICE_STATE_DELETE 2",
            "VOICE_STATE_UPDATE 1",
            "VOICE_STATE_UPDATE 3"
        ]
    );
    rig.quiet().await;
}

#[tokio::test]
async fn a_followed_state_is_sent_once_per_change() {
    let mut rig = Rig::with("rpc").await;
    rig.subscribe(Topic::VoiceSettingsUpdate, json!({})).await;
    let topic = Topic::VoiceSettingsUpdate;
    assert_eq!(rig.event().await, Event::Subscribed { topic });
    let mut settings = payload::VoiceSettings::default();
    rig.hub.follow(topic, &settings.json());
    rig.hub.follow(topic, &settings.json());
    assert_eq!(rig.message().await["data"], settings.json());
    settings.mute = true;
    rig.hub.follow(topic, &settings.json());
    assert_eq!(rig.message().await["data"]["mute"], true);
    rig.quiet().await;

    rig.subscribe(Topic::GuildStatus, json!({"guild_id": "1"})).await;
    assert_eq!(rig.hub.guilds(), ["1"]);
    let status = payload::Guild::default().status_json();
    rig.hub.guild_status("1", Some(&status));
    let message = rig.message().await;
    assert_eq!((&message["evt"], &message["data"]), (&json!("GUILD_STATUS"), &status));
}

#[tokio::test]
async fn a_revoked_token_ends_the_connection() {
    let mut rig = Rig::with("rpc").await;
    rig.subscribe(Topic::GuildCreate, json!({})).await;
    rig.hub.revoke("scopes:other");
    rig.quiet().await;
    rig.hub.revoke("scopes:rpc");
    assert!(!rig.hub.wants(Topic::GuildCreate));
    assert_eq!(
        rig.frame().await,
        Some((Opcode::Close, json!({"code": 4003, "message": "Token revoked"})))
    );
    assert_eq!(rig.frame().await, None);
}

#[tokio::test]
async fn a_client_that_does_not_read_is_dropped_and_leaves_no_subscription() {
    let mut rig = Rig::with("rpc").await;
    rig.subscribe(Topic::GuildCreate, json!({})).await;
    let data = json!({"id": "1", "name": "x".repeat(1000)});
    // The app is never held up: this loop does not wait for the client.
    for _ in 0..5000 {
        rig.hub.publish(Topic::GuildCreate, None, &data);
    }
    let gone = tokio::time::timeout(Duration::from_secs(20), async {
        while !matches!(rig.events.recv().await, Some(Event::Disconnected { .. }) | None) {}
    });
    gone.await.expect("the client is dropped");
    assert!(!rig.hub.wants(Topic::GuildCreate));
    assert!(!rig.hub.follows_state());
}

#[tokio::test]
async fn subscriptions_of_one_client_are_limited() {
    let mut rig = Rig::with("rpc").await;
    for extra in 0..256 {
        let evt = Topic::GuildCreate.name();
        rig.send(json!({"cmd": "SUBSCRIBE", "evt": evt, "args": {"x": extra}, "nonce": "s"})).await;
        assert_eq!(rig.message().await["evt"], Value::Null);
    }
    rig.send(json!({"cmd": "SUBSCRIBE", "evt": "GUILD_CREATE", "args": {}, "nonce": "s"})).await;
    assert_eq!(error(&rig.message().await).0, 1000);
    let long = json!({"x": "y".repeat(2000)});
    rig.send(json!({"cmd": "SUBSCRIBE", "evt": "GUILD_CREATE", "args": long, "nonce": "s"})).await;
    assert_eq!(
        error(&rig.message().await),
        (4000, "Invalid subscription parameters provided".into())
    );
}
