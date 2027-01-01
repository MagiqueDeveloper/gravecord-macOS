//! The life of a session that only watches, against a gateway on 127.0.0.1.

use dc_gateway::{Command, Config, Event, spawn_watching};
use dc_proto::etf::{self, Part};
use dc_proto::identity::{IdentifyState, Identity};
use dc_proto::secrets::Token;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

const LONG: Duration = Duration::from_secs(20);

/// One connection of the client, with the `zlib-stream` it asked for.
struct Client {
    socket: WebSocketStream<TcpStream>,
    packer: flate2::Compress,
}

impl Client {
    async fn accept(listener: &TcpListener) -> Self {
        let (stream, _) = timeout(LONG, listener.accept())
            .await
            .expect("a connection")
            .unwrap();
        let mut client = Self {
            socket: tokio_tungstenite::accept_async(stream).await.unwrap(),
            packer: flate2::Compress::new(flate2::Compression::fast(), true),
        };
        client
            .send(json!({"op": 10, "s": null, "t": null, "d": {"heartbeat_interval": 41250}}))
            .await;
        client
    }

    async fn send(&mut self, payload: Value) {
        let data = etf::pack(&payload);
        let mut out = vec![0; data.len() + 1024];
        let before = self.packer.total_out();
        self.packer
            .compress(&data, &mut out, flate2::FlushCompress::Sync)
            .unwrap();
        out.truncate((self.packer.total_out() - before) as usize);
        self.socket.send(Message::binary(out)).await.unwrap();
    }

    async fn event(&mut self, seq: u64, name: &str, data: Value) {
        self.send(json!({"op": 0, "s": seq, "t": name, "d": data}))
            .await;
    }

    /// The next frame with this op; heartbeats and the like in between are stepped over.
    async fn receive(&mut self, op: u64) -> Value {
        loop {
            let frame = timeout(LONG, self.socket.next())
                .await
                .expect("a frame")
                .unwrap()
                .unwrap();
            if let Message::Binary(bytes) = frame {
                let payload = etf::unpack(&bytes).unwrap();
                if payload["op"] == op {
                    return payload["d"].clone();
                }
            }
        }
    }

    async fn close(mut self, code: u16) {
        let frame = CloseFrame {
            code: code.into(),
            reason: "".into(),
        };
        let _ = self.socket.close(Some(frame)).await;
        while let Some(Ok(_)) = self.socket.next().await {}
    }
}

fn reads(event: &str) -> Option<Part> {
    match event {
        "READY" => Some(Part::Keys(&[
            ("session_id", Part::Whole),
            ("resume_gateway_url", Part::Whole),
        ])),
        "MESSAGE_CREATE" => Some(Part::Whole),
        _ => None,
    }
}

#[tokio::test]
async fn a_watching_session_listens_resumes_and_ends_with_its_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    dc_proto::replay::set_endpoint(&format!("http://{}", listener.local_addr().unwrap()));
    let watching = || {
        let config = Config {
            token: Token::new("invented"),
            identity: Identity::new(),
            state: IdentifyState {
                status: "invisible".to_owned(),
                afk: true,
                ..IdentifyState::default()
            },
        };
        spawn_watching(config, reads)
    };
    let (_commands, mut events) = watching();

    let mut client = Client::accept(&listener).await;
    let identify = client.receive(2).await;
    assert_eq!(identify["presence"]["status"], "invisible");
    assert_eq!(identify["presence"]["afk"], true);
    assert_eq!(identify["presence"]["activities"], json!([]));
    let ready = json!({"session_id": "one", "resume_gateway_url": "wss://gateway.discord.gg", "guilds": [{"id": "10"}]});
    client.event(1, "READY", ready).await;
    client.event(2, "MESSAGE_CREATE", json!({"id": "5"})).await;
    client
        .event(3, "PRESENCE_UPDATE", json!({"status": "online"}))
        .await;
    client.event(4, "MESSAGE_CREATE", json!({"id": "6"})).await;
    client.event(5, "TYPING_START", json!({"user_id": "7"})).await;
    // READY is answered with a heartbeat; the one asked for after the events says they were read.
    client.receive(40).await;
    client
        .send(json!({"op": 1, "s": null, "t": null, "d": null}))
        .await;
    client.receive(40).await;
    client.close(4000).await;

    let mut client = Client::accept(&listener).await;
    let resume = client.receive(6).await;
    assert_eq!(resume["session_id"], "one");
    assert_eq!(resume["seq"], 5, "events that are stepped over count too");
    client.event(6, "RESUMED", json!({})).await;
    client.event(7, "MESSAGE_CREATE", json!({"id": "8"})).await;
    client.close(4004).await;

    let mut heard = Vec::new();
    let mut refused = false;
    while let Some(event) = timeout(LONG, events.recv()).await.expect("the session ends") {
        match event {
            Event::Dispatch { name, data } => heard.push((name, data)),
            Event::AuthenticationFailed => refused = true,
            _ => {}
        }
    }
    assert!(refused);
    let ready = json!({"session_id": "one", "resume_gateway_url": "wss://gateway.discord.gg"});
    assert_eq!(
        heard,
        [
            ("READY".to_owned(), ready),
            ("MESSAGE_CREATE".to_owned(), json!({"id": "5"})),
            ("MESSAGE_CREATE".to_owned(), json!({"id": "6"})),
            ("MESSAGE_CREATE".to_owned(), json!({"id": "8"})),
        ]
    );
    // A refused token is not tried again.
    let again = timeout(Duration::from_secs(2), listener.accept()).await;
    assert!(again.is_err());

    // Another one, told to end: the socket goes with it.
    let (commands, mut events) = watching();
    let mut client = Client::accept(&listener).await;
    client.receive(2).await;
    commands.send(Command::Shutdown).unwrap();
    while let Some(Ok(_)) = timeout(LONG, client.socket.next())
        .await
        .expect("the socket closes")
    {}
    while timeout(LONG, events.recv())
        .await
        .expect("the session ends")
        .is_some()
    {}
}
