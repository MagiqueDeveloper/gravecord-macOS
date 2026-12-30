//! Local WebSocket and HTTP RPC transport (`127.0.0.1:6463..=6472`, module 33006). A page of discord.com without a
//! `client_id` can open invites (`INVITE_BROWSER`). Any other WebSocket client names its application and must come
//! from one of the application's `rpc_origins` (`uM` of module 90924); it starts with no scope at all and gets the
//! commands of `core` once its token is accepted.

use crate::core::{Connection, Next, Running, error_reply, no_scope, opened, ready};
use crate::hub::Ending;
use crate::session::{WRITE_TIMEOUT, is_snowflake};
use crate::{Event, MAX_MESSAGE, RpcError, Shared, close_codes, codes};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, Cursor};
use std::ops::RangeInclusive;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use url::Url;

/// Official port range probed by discord.com browser tabs (`6463..=6472`).
pub const DEFAULT_PORTS: RangeInclusive<u16> = 6463..=6472;
const MAX_HTTP_HEAD: usize = 16 * 1024;
const MAX_HTTP_BODY: usize = 64 * 1024;

/// Validates an HTTP `Origin` header against Discord's official web origins (`https://([a-z]+\.)?(discord|discordapp).com`,
/// excluding `staging`).
pub fn is_discord_origin(origin: &str) -> bool {
    let Ok(parsed) = Url::parse(origin) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if matches!(host, "discord.com" | "discordapp.com") {
        return true;
    }
    let Some(sub) = host
        .strip_suffix(".discord.com")
        .or_else(|| host.strip_suffix(".discordapp.com"))
    else {
        return false;
    };
    !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_lowercase()) && sub != "staging"
}

/// Binds the first free loopback port in `ports` and spawns its accept loop.
pub fn bind(
    ports: RangeInclusive<u16>,
    shared: Arc<Shared>,
    stop: watch::Receiver<bool>,
) -> io::Result<(u16, JoinHandle<()>)> {
    let mut last_err = None;
    for port in ports {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(std_listener) => {
                std_listener.set_nonblocking(true)?;
                let listener = TcpListener::from_std(std_listener)?;
                let task = tokio::spawn(accept_loop(listener, shared, stop));
                return Ok((port, task));
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("no RPC web port available")))
}

async fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    mut stop: watch::Receiver<bool>,
) {
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                let shared = shared.clone();
                let stop = stop.clone();
                conns.spawn(async move {
                    handle_connection(stream, shared, stop).await;
                });
            }
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
        }
    }
    drop(listener);
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        while conns.join_next().await.is_some() {}
    })
    .await;
}

struct PrefixedStream {
    prefix: Cursor<Vec<u8>>,
    stream: TcpStream,
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let pos = self.prefix.position() as usize;
        let len = self.prefix.get_ref().len();
        if pos < len {
            let avail = &self.prefix.get_ref()[pos..];
            let take = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..take]);
            self.prefix.set_position((pos + take) as u64);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

struct HttpHead {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    header_end: usize,
    raw: Vec<u8>,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    if let Some(idx) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(idx + 4)
    } else {
        buf.windows(2).position(|w| w == b"\n\n").map(|i| i + 2)
    }
}

async fn read_http_head(mut stream: TcpStream, timeout: Duration) -> io::Result<(HttpHead, TcpStream)> {
    let mut raw = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let header_end = tokio::time::timeout(timeout, async {
        loop {
            if let Some(end) = find_header_end(&raw) {
                return Ok(end);
            }
            if raw.len() >= MAX_HTTP_HEAD {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "http head too large"));
            }
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof before http headers"));
            }
            raw.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "http header timeout"))??;

    let head_text = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 headers"))?;
    let mut lines = head_text.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_ascii_uppercase();
    let target = parts.next().unwrap_or_default();
    let (path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q),
        None => (target.to_owned(), ""),
    };
    let query: HashMap<String, String> = url::form_urlencoded::parse(raw_query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let mut headers = HashMap::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_owned());
        }
    }
    Ok((
        HttpHead {
            method,
            path,
            query,
            headers,
            header_end,
            raw,
        },
        stream,
    ))
}

async fn write_http(
    stream: &mut TcpStream,
    status: &str,
    origin: Option<&str>,
    body: Option<&[u8]>,
) {
    let mut resp = format!("HTTP/1.1 {status}\r\n");
    if let Some(origin) = origin {
        resp.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\n\
             Access-Control-Allow-Credentials: true\r\n\
             Access-Control-Allow-Methods: POST, GET, PUT, PATCH, DELETE\r\n\
             Access-Control-Allow-Headers: Content-Type, Authorization\r\n\
             Vary: Origin\r\n"
        ));
    }
    if let Some(bytes) = body {
        resp.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        ));
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.write_all(bytes).await;
    } else {
        resp.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(resp.as_bytes()).await;
    }
    let _ = stream.shutdown().await;
}

async fn handle_connection(stream: TcpStream, shared: Arc<Shared>, stop: watch::Receiver<bool>) {
    let Ok((head, mut stream)) = read_http_head(stream, shared.config.handshake_timeout).await else {
        return;
    };
    let origin = head.headers.get("origin").map(String::as_str).unwrap_or("");
    let is_upgrade = head
        .headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));

    if is_upgrade {
        let prefixed = PrefixedStream {
            prefix: Cursor::new(head.raw),
            stream,
        };
        serve_ws(prefixed, &shared, &head.query, origin, stop).await;
        return;
    }

    if !head.path.starts_with("/rpc") {
        write_http(&mut stream, "404 Not Found", None, None).await;
        return;
    }

    // With a `client_id` the official server checks the application's origins and gives no scope, so no command would
    // be answered.
    if !is_discord_origin(origin) || head.query.get("client_id").is_some_and(|id| !id.is_empty()) {
        write_http(&mut stream, "403 Forbidden", None, None).await;
        return;
    }

    if head.method == "OPTIONS" {
        write_http(&mut stream, "204 No Content", Some(origin), None).await;
        return;
    }

    if head.method != "POST" || head.query.get("v").is_none_or(|v| v != "1") {
        write_http(&mut stream, "400 Bad Request", Some(origin), None).await;
        return;
    }

    let content_len = head
        .headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY {
        write_http(&mut stream, "413 Payload Too Large", Some(origin), None).await;
        return;
    }

    let mut body = head.raw[head.header_end..].to_vec();
    if body.len() < content_len {
        let old_len = body.len();
        body.resize(content_len, 0);
        let read = stream.read_exact(&mut body[old_len..]);
        let read = tokio::time::timeout(shared.config.handshake_timeout, read).await;
        if !matches!(read, Ok(Ok(_))) {
            write_http(&mut stream, "400 Bad Request", Some(origin), None).await;
            return;
        }
    } else if content_len > 0 {
        body.truncate(content_len);
    }

    let reply = match serde_json::from_slice::<Value>(&body) {
        Ok(payload) => page_request(&shared, &payload),
        Err(_) => error_reply(
            Value::Null,
            Value::Null,
            RpcError::new(codes::INVALID_PAYLOAD, "Invalid JSON payload"),
        ),
    };
    let bytes = serde_json::to_vec(&reply).unwrap_or_else(|_| b"{}".to_vec());
    write_http(&mut stream, "200 OK", Some(origin), Some(&bytes)).await;
}

/// Why a WebSocket client is refused, as its close frame says it.
type Refusal = (i64, String);

/// `new URLSearchParams(...)`'s `v` and `encoding`, checked as module 33006 and 313731 do.
fn check_query(query: &HashMap<String, String>) -> Result<(), Refusal> {
    let shown = query.get("v").map_or("", String::as_str).trim();
    // `Number(v)`: a missing one is 0, one that is no number passes neither comparison and is let through.
    let version = if shown.is_empty() {
        0.
    } else {
        shown.parse().unwrap_or(f64::NAN)
    };
    if !(version == 1. || version.is_nan()) {
        return Err((
            close_codes::INVALID_VERSION,
            format!("Invalid Version: {version}"),
        ));
    }
    match query.get("encoding").map_or("json", String::as_str) {
        "json" => Ok(()),
        "etf" => Err((
            close_codes::INVALID_ENCODING,
            "Erlpack cannot be used on this client".into(),
        )),
        other => Err((
            close_codes::INVALID_ENCODING,
            format!("Invalid Encoding: {other}"),
        )),
    }
}

/// `j7` and `uM` for a client with an origin: `None` for a page of discord.com itself, else the application, whose
/// `rpc_origins` must list the origin exactly. The limiter comes before the lookup.
async fn admit(shared: &Shared, client_id: &str, origin: &str) -> Result<Option<Value>, Refusal> {
    if client_id.is_empty() {
        return if is_discord_origin(origin) {
            Ok(None)
        } else {
            Err((
                close_codes::INVALID_CLIENTID,
                "No Client ID Specified".into(),
            ))
        };
    }
    let unknown = || (close_codes::INVALID_CLIENTID, "Invalid Client ID".to_owned());
    if !is_snowflake(client_id) {
        return Err(unknown());
    }
    shared.throttle.acquire(client_id).await;
    let lookup = shared.cache.fetch_application(shared.dir.as_ref(), client_id);
    let application = tokio::time::timeout(shared.config.application_timeout, lookup)
        .await
        .ok()
        .flatten()
        .ok_or_else(unknown)?;
    let listed = application["rpc_origins"]
        .as_array()
        .is_some_and(|origins| origins.iter().any(|known| known.as_str() == Some(origin)));
    if listed {
        Ok(Some(application))
    } else {
        Err((close_codes::INVALID_ORIGIN, "Invalid Origin".into()))
    }
}

type Ws = WebSocketStream<PrefixedStream>;

/// Sends one message; false when the client is gone or does not read.
async fn send(ws: &mut Ws, message: WsMessage) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, ws.send(message)).await,
        Ok(Ok(()))
    )
}

async fn send_json(ws: &mut Ws, message: &Value) -> bool {
    send(ws, WsMessage::Text(message.to_string().into())).await
}

async fn close(ws: &mut Ws, code: i64, reason: String) {
    // A close frame has room for 123 bytes of reason.
    let mut end = reason.len().min(123);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let frame = CloseFrame {
        code: CloseCode::from(u16::try_from(code).unwrap_or(1000)),
        reason: reason[..end].to_owned().into(),
    };
    if send(ws, WsMessage::Close(Some(frame))).await {
        // The client answers the close; without an answer the stream is dropped.
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
    }
}

/// Serves one WebSocket: accepted first, then refused with a close code or told `READY`, as officially.
async fn serve_ws(
    stream: PrefixedStream,
    shared: &Arc<Shared>,
    query: &HashMap<String, String>,
    origin: &str,
    mut stop: watch::Receiver<bool>,
) {
    let Some(connection) = Connection::open(shared, false) else {
        return;
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let accepting = tokio_tungstenite::accept_async_with_config(stream, Some(config));
    let accepted = tokio::time::timeout(shared.config.handshake_timeout, accepting).await;
    let Ok(Ok(mut ws)) = accepted else {
        return;
    };
    if let Err((code, reason)) = check_query(query) {
        close(&mut ws, code, reason).await;
        return;
    }
    let client_id = query.get("client_id").map_or("", String::as_str);
    let admitted = {
        let admitting = admit(shared, client_id, origin);
        tokio::pin!(admitting);
        loop {
            tokio::select! {
                admitted = &mut admitting => break admitted,
                // What a client says before its `READY` has no listener yet; one that leaves gives its turn up.
                message = ws.next() => match message {
                    Some(Ok(WsMessage::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => {}
                },
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        break Err((close_codes::NORMAL, "User logout".into()));
                    }
                }
            }
        }
    };
    let application = match admitted {
        Ok(application) => application,
        Err((code, reason)) => {
            close(&mut ws, code, reason).await;
            return;
        }
    };
    // Module 223769 (`handleConnect`): a WebSocket `READY` omits `user`.
    if !send_json(&mut ws, &ready(None)).await {
        return;
    }
    let mut running = application.map(|application| Running::new(&connection, application));
    let farewell = loop {
        tokio::select! {
            message = ws.next(), if running.as_ref().is_none_or(Running::has_room) => match message {
                Some(Ok(WsMessage::Text(text))) => {
                    let Ok(payload) = serde_json::from_str::<Value>(&text) else {
                        break Some((close_codes::UNSUPPORTED, "Payload not json".to_owned()));
                    };
                    match &running {
                        Some(running) => running.request(payload),
                        None => {
                            if !send_json(&mut ws, &page_request(shared, &payload)).await {
                                break None;
                            }
                        }
                    }
                }
                Some(Ok(WsMessage::Binary(_))) => {
                    break Some((close_codes::UNSUPPORTED, "Payload not json".to_owned()));
                }
                Some(Ok(WsMessage::Close(_)) | Err(_)) | None => break None,
                // The protocol layer answers a ping itself.
                Some(Ok(_)) => {}
            },
            next = async {
                match running.as_mut() {
                    Some(running) => running.next().await,
                    None => std::future::pending().await,
                }
            } => match next {
                Next::Send(message) => {
                    if !send_json(&mut ws, &message).await {
                        break None;
                    }
                }
                Next::End(Ending::Overrun) => break None,
                Next::End(Ending::Close(code, reason)) => break Some((code, reason.to_owned())),
            },
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break Some((close_codes::NORMAL, "User logout".to_owned()));
                }
            }
        }
    };
    drop(running);
    if let Some((code, reason)) = farewell {
        close(&mut ws, code, reason).await;
    }
}

fn valid_invite_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn optional_id(args: &serde_json::Map<String, Value>, camel: &str, snake: &str) -> Result<Option<String>, &'static str> {
    let Some(val) = args.get(camel).or_else(|| args.get(snake)).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(text) = val.as_str() else {
        return Err("Optional invite field must be a string");
    };
    if text.is_empty() || text.len() > 64 || !text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err("Invalid optional invite field");
    }
    Ok(Some(text.to_owned()))
}

/// A request of a discord.com page (`RPC_PRIVATE_SCOPE`): only `INVITE_BROWSER` is answered. `AUTHORIZE`, which the
/// official client also shows for such a page, is refused.
fn page_request(shared: &Shared, request: &Value) -> Value {
    let (nonce, name) = match opened(request) {
        Ok(opened) => opened,
        Err(reply) => return reply,
    };
    let cmd = json!(name);
    match name.as_str() {
        "INVITE_BROWSER" => {
            let Some(args) = request.get("args").and_then(Value::as_object) else {
                return error_reply(
                    nonce,
                    cmd,
                    RpcError::new(codes::INVALID_PAYLOAD, "args must be an object"),
                );
            };
            let Some(code) = args.get("code").and_then(Value::as_str).filter(|c| valid_invite_code(c)) else {
                return error_reply(
                    nonce,
                    cmd,
                    RpcError::new(codes::INVALID_PAYLOAD, "Invalid invite code"),
                );
            };
            let target_channel_id = match optional_id(args, "targetChannelId", "target_channel_id") {
                Ok(v) => v,
                Err(msg) => return error_reply(nonce, cmd, RpcError::new(codes::INVALID_PAYLOAD, msg)),
            };
            let target_message_id = match optional_id(args, "targetMessageId", "target_message_id") {
                Ok(v) => v,
                Err(msg) => return error_reply(nonce, cmd, RpcError::new(codes::INVALID_PAYLOAD, msg)),
            };
            let guild_scheduled_event_id =
                match optional_id(args, "guildScheduledEventId", "guild_scheduled_event_id") {
                    Ok(v) => v,
                    Err(msg) => return error_reply(nonce, cmd, RpcError::new(codes::INVALID_PAYLOAD, msg)),
                };
            shared.emit(Event::InviteBrowser {
                code: code.to_owned(),
                target_channel_id,
                target_message_id,
                guild_scheduled_event_id,
            });
            json!({
                "cmd": "INVITE_BROWSER",
                "evt": null,
                "nonce": nonce,
                "data": { "code": code },
            })
        }
        _ => error_reply(nonce, cmd, no_scope()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BoxFuture, Config, Directory};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    struct DummyDir;
    impl Directory for DummyDir {
        fn application(&self, _id: &str) -> BoxFuture<'_, Option<Value>> {
            Box::pin(async { None })
        }
        fn assets(&self, _id: &str) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn external_assets(&self, _id: &str, _urls: Vec<String>) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn current_user(&self) -> Option<Value> {
            None
        }
    }

    #[test]
    fn discord_origin_rules_match_official() {
        assert!(is_discord_origin("https://discord.com"));
        assert!(is_discord_origin("https://ptb.discord.com"));
        assert!(is_discord_origin("https://canary.discord.com"));
        assert!(is_discord_origin("https://discordapp.com"));
        assert!(is_discord_origin("https://canary.discordapp.com"));

        assert!(!is_discord_origin("https://staging.discord.com"));
        assert!(!is_discord_origin("https://staging.discordapp.com"));
        assert!(!is_discord_origin("http://discord.com"));
        assert!(!is_discord_origin("https://evil.com"));
        assert!(!is_discord_origin("https://discord.com.evil.com"));
        assert!(!is_discord_origin("https://a.b.discord.com"));
        assert!(!is_discord_origin("https://discord.com:8443"));
    }

    #[tokio::test]
    async fn ws_and_http_invite_browser_work_without_client_id_for_discord_origin() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(Arc::new(DummyDir), tx, Config::default()));
        let (stop_tx, stop_rx) = watch::channel(false);
        let (port, task) = bind(16463..=16472, shared, stop_rx).expect("ephemeral web rpc bind");

        // 1. WebSocket with Origin: https://discord.com and NO client_id connects and triggers InviteBrowser.
        let mut req = format!("ws://127.0.0.1:{port}/?v=1&encoding=json")
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("Origin", "https://discord.com".parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.expect("ws connect");
        let ready_txt = match ws.next().await.unwrap().unwrap() {
            WsMessage::Text(t) => t,
            other => panic!("expected text ready, got {other:?}"),
        };
        let ready: Value = serde_json::from_str(&ready_txt).unwrap();
        assert_eq!(ready["evt"], "READY");
        assert!(ready["data"].get("user").is_none());

        let invite_req = json!({
            "cmd": "INVITE_BROWSER",
            "args": {
                "code": "rust-lang",
                "targetChannelId": "111222333",
                "guildScheduledEventId": "444555"
            },
            "nonce": "n-1"
        });
        ws.send(WsMessage::Text(invite_req.to_string().into()))
            .await
            .unwrap();
        let reply_txt = match ws.next().await.unwrap().unwrap() {
            WsMessage::Text(t) => t,
            other => panic!("expected reply, got {other:?}"),
        };
        let reply: Value = serde_json::from_str(&reply_txt).unwrap();
        assert_eq!(reply["cmd"], "INVITE_BROWSER");
        assert_eq!(reply["nonce"], "n-1");
        assert_eq!(reply["data"]["code"], "rust-lang");

        assert_eq!(
            rx.recv().await,
            Some(Event::InviteBrowser {
                code: "rust-lang".into(),
                target_channel_id: Some("111222333".into()),
                target_message_id: None,
                guild_scheduled_event_id: Some("444555".into()),
            })
        );
        let _ = ws.close(None).await;

        // 2. WebSocket with missing client_id and unauthorized origin is closed before any READY.
        let mut bad_req = format!("ws://127.0.0.1:{port}/?v=1&encoding=json")
            .into_client_request()
            .unwrap();
        bad_req
            .headers_mut()
            .insert("Origin", "https://evil.example".parse().unwrap());
        let (mut refused, _) = tokio_tungstenite::connect_async(bad_req).await.unwrap();
        match refused.next().await.unwrap().unwrap() {
            WsMessage::Close(Some(frame)) => {
                assert_eq!(u16::from(frame.code), 4000);
                assert_eq!(frame.reason.as_str(), "No Client ID Specified");
            }
            other => panic!("expected a close, got {other:?}"),
        }

        // 3. HTTP OPTIONS preflight + POST /rpc?v=1 works for valid Discord origin.
        let mut opt_stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        opt_stream
            .write_all(
                format!(
                    "OPTIONS /rpc?v=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://canary.discord.com\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut opt_buf = Vec::new();
        opt_stream.read_to_end(&mut opt_buf).await.unwrap();
        let opt_resp = String::from_utf8_lossy(&opt_buf);
        assert!(opt_resp.starts_with("HTTP/1.1 204 No Content"), "{opt_resp}");
        assert!(opt_resp.contains("Access-Control-Allow-Origin: https://canary.discord.com"));

        let payload = json!({
            "cmd": "INVITE_BROWSER",
            "args": {"code": "post-code"},
            "nonce": "n-2"
        })
        .to_string();
        let mut post_stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        post_stream
            .write_all(
                format!(
                    "POST /rpc?v=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://discord.com\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                    payload.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut post_buf = Vec::new();
        post_stream.read_to_end(&mut post_buf).await.unwrap();
        let post_resp = String::from_utf8_lossy(&post_buf);
        assert!(post_resp.starts_with("HTTP/1.1 200 OK"), "{post_resp}");
        assert!(post_resp.contains("\"post-code\""), "{post_resp}");
        assert_eq!(
            rx.recv().await,
            Some(Event::InviteBrowser {
                code: "post-code".into(),
                target_channel_id: None,
                target_message_id: None,
                guild_scheduled_event_id: None,
            })
        );

        let _ = stop_tx.send(true);
        let _ = task.await;
    }

    struct Panel;
    impl Directory for Panel {
        fn application(&self, id: &str) -> BoxFuture<'_, Option<Value>> {
            let found = id.starts_with('1').then(
                || json!({"id": id, "name": "Panel", "rpc_origins": ["https://panel.example"]}),
            );
            Box::pin(async move { found })
        }
        fn assets(&self, _: &str) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn external_assets(&self, _: &str, _: Vec<String>) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn authorization(&self, token: &str) -> BoxFuture<'_, Option<Value>> {
            let found = (token == "good").then(|| {
                json!({"application": {"id": "100"}, "user": {"id": "9"}, "scopes": ["rpc"], "expires": "later"})
            });
            Box::pin(async move { found })
        }
        fn current_user(&self) -> Option<Value> {
            Some(json!({"id": "9"}))
        }
    }

    type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

    struct Rig {
        port: u16,
        events: mpsc::UnboundedReceiver<Event>,
        shared: Arc<Shared>,
        _stop: watch::Sender<bool>,
    }

    fn panel(config: Config) -> Rig {
        let (tx, events) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(Arc::new(Panel), tx, config));
        let (stop, stopped) = watch::channel(false);
        let (port, _) = bind(16473..=16499, shared.clone(), stopped).unwrap();
        Rig {
            port,
            events,
            shared,
            _stop: stop,
        }
    }

    impl Rig {
        async fn connect(&self, query: &str, origin: Option<&str>) -> Socket {
            let mut request = format!("ws://127.0.0.1:{}/?{query}", self.port)
                .into_client_request()
                .unwrap();
            if let Some(origin) = origin {
                request.headers_mut().insert("Origin", origin.parse().unwrap());
            }
            tokio_tungstenite::connect_async(request).await.unwrap().0
        }
    }

    async fn heard(ws: &mut Socket) -> Result<Value, (u16, String)> {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        match message.expect("an answer within five seconds").unwrap().unwrap() {
            WsMessage::Text(text) => Ok(serde_json::from_str(&text).unwrap()),
            WsMessage::Close(Some(frame)) => Err((frame.code.into(), frame.reason.to_string())),
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn command(ws: &mut Socket, cmd: &str, args: Value) -> Value {
        let request = json!({"cmd": cmd, "args": args, "nonce": "n"}).to_string();
        ws.send(WsMessage::Text(request.into())).await.unwrap();
        heard(ws).await.unwrap()
    }

    #[tokio::test]
    async fn a_socket_is_refused_with_the_official_close_codes() {
        let rig = panel(Config::default());
        let own = Some("https://panel.example");
        for (query, origin, code, reason) in [
            ("client_id=100", own, 4004, "Invalid Version: 0"),
            ("v=2&client_id=100", own, 4004, "Invalid Version: 2"),
            ("v=1&encoding=xml&client_id=100", own, 4005, "Invalid Encoding: xml"),
            ("v=1&encoding=etf&client_id=100", own, 4005, "Erlpack cannot be used on this client"),
            ("v=1&client_id=404", own, 4000, "Invalid Client ID"),
            ("v=1&client_id=../100", own, 4000, "Invalid Client ID"),
            ("v=1", own, 4000, "No Client ID Specified"),
            ("v=1&client_id=101", None, 4001, "Invalid Origin"),
            ("v=1&client_id=102", Some("https://evil.example"), 4001, "Invalid Origin"),
            ("v=1&client_id=103", Some("https://panel.example.evil.example"), 4001, "Invalid Origin"),
            ("v=1&client_id=104", Some("http://panel.example"), 4001, "Invalid Origin"),
            ("v=1&client_id=105", Some("https://panel.example/"), 4001, "Invalid Origin"),
            // Naming an application takes the exception for Discord's own pages away.
            ("v=1&client_id=106", Some("https://discord.com"), 4001, "Invalid Origin"),
        ] {
            let mut ws = rig.connect(query, origin).await;
            assert_eq!(heard(&mut ws).await, Err((code, reason.to_owned())), "{query} {origin:?}");
        }
    }

    #[tokio::test]
    async fn a_listed_origin_gets_ready_and_no_scope_until_its_token_is_accepted() {
        let mut rig = panel(Config::default());
        let mut ws = rig
            .connect("v=1&client_id=100&encoding=json", Some("https://panel.example"))
            .await;
        let ready = heard(&mut ws).await.unwrap();
        assert_eq!(ready["evt"], "READY");
        assert_eq!(ready["data"].get("user"), None);
        // Not even what a pipe client has, nor what a page of discord.com has.
        for cmd in ["GET_SOUNDBOARD_SOUNDS", "SET_ACTIVITY", "INVITE_BROWSER", "GET_VOICE_SETTINGS"] {
            let refused = command(&mut ws, cmd, json!({"pid": 1, "code": "abc"})).await;
            assert_eq!(refused["data"]["code"], 4006, "{cmd}");
        }
        let accepted = command(&mut ws, "AUTHENTICATE", json!({"access_token": "good"})).await;
        assert_eq!(accepted["data"]["scopes"], json!(["rpc"]));
        let refused = command(&mut ws, "SET_ACTIVITY", json!({"pid": 1})).await;
        assert_eq!(refused["data"]["code"], 4006);
        assert!(rig.events.try_recv().is_err(), "the app was asked nothing so far");

        let request = json!({"cmd": "GET_GUILDS", "args": {}, "nonce": "g"}).to_string();
        ws.send(WsMessage::Text(request.into())).await.unwrap();
        let Some(Event::Ask { id, ask, .. }) = rig.events.recv().await else {
            panic!("expected a question");
        };
        assert_eq!(ask, crate::Ask::Guilds);
        rig.shared.hub().answer(id, Ok(json!({"guilds": []})));
        assert_eq!(heard(&mut ws).await.unwrap()["data"], json!({"guilds": []}));

        ws.send(WsMessage::Text("{".into())).await.unwrap();
        assert_eq!(heard(&mut ws).await, Err((1003, "Payload not json".into())));
    }

    #[tokio::test]
    async fn a_page_of_discord_is_not_shown_the_window_and_gets_no_account_data() {
        let mut rig = panel(Config::default());
        let mut ws = rig.connect("v=1", Some("https://discord.com")).await;
        assert_eq!(heard(&mut ws).await.unwrap()["evt"], "READY");
        for cmd in ["AUTHORIZE", "AUTHENTICATE", "GET_GUILDS", "SUBSCRIBE"] {
            let refused = command(&mut ws, cmd, json!({"access_token": "good"})).await;
            assert_eq!(refused["data"]["code"], 4006, "{cmd}");
        }
        assert!(rig.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn waiting_pages_leave_the_places_of_pipe_clients_free() {
        let rig = panel(Config {
            max_connections: 2,
            ..Config::default()
        });
        // The next handshakes of the application wait for the limiter.
        rig.shared.throttle.acquire("100").await;
        rig.shared.throttle.acquire("100").await;
        let origin = Some("https://panel.example");
        let first = rig.connect("v=1&client_id=100", origin).await;
        let _second = rig.connect("v=1&client_id=100", origin).await;
        // The third finds no place among the pages.
        assert!(
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/?v=1", rig.port))
                .await
                .is_err()
        );
        assert!(Connection::open(&rig.shared, true).is_some());
        // One that leaves while it waits gives its place back.
        drop(first);
        let freed = async {
            while Connection::open(&rig.shared, false).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), freed).await.unwrap();
    }
}
