//! One client connection: the frame loop of `RPCServer:IPC` (module 998921) and the handshake checks
//! (module 313731 `checkRpcVersion`, module 546983 `j7`, module 90924 `uM`). The requests are `core`'s.

use crate::core::{Connection, Next, Running, ready};
use crate::frame::{Decoder, Opcode, encode};
use crate::hub::Ending;
use crate::{Event, Shared, close_codes};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

/// How long a client may leave the server waiting for room to write.
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Requests kept for a client that sends them before its `READY`; what follows stays undecoded in the buffer.
const MAX_HELD: usize = 32;

/// The wait between a client's handshake and its `READY`: the application, or how the connection ends.
type Connecting<'a> = Pin<Box<dyn Future<Output = Result<Value, Close>> + Send + 'a>>;

/// A close frame the server sends before it hangs up.
struct Close {
    code: i64,
    message: String,
}

impl Close {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// What the handshake payload says about the version: JavaScript's `+value`, which `checkRpcVersion` compares
/// (`null`, above 1 or below 1 is refused; `NaN` compares false both ways and passes).
fn version_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse().unwrap_or(f64::NAN)
            }
        }
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Null) => 0.0,
        Some(_) => f64::NAN,
    }
}

/// Whether `id` can be an application id: digits, no more than a 64 bit number has.
pub(crate) fn is_snowflake(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn show_number(number: f64) -> String {
    if number.fract() == 0.0 && number.is_finite() {
        format!("{}", number as i64)
    } else {
        number.to_string()
    }
}

/// The checks of a handshake, then the wait for the limiter and the application (`j7`). The wait is a future of its
/// own, so the connection keeps reading meanwhile; dropping it takes nothing from the limiter.
fn handshake<'a>(shared: &'a Shared, payload: &Value) -> Result<Connecting<'a>, Close> {
    let client_id = match payload.get("client_id") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    let version = version_number(payload.get("v"));
    // `null == e || e > 1 || e < 1`: raised inside `read`, so the socket closes as unsupported.
    if !(1.0..=1.0).contains(&version) && !version.is_nan() {
        return Err(Close::new(
            close_codes::UNSUPPORTED,
            format!("Invalid Version: {}", show_number(version)),
        ));
    }
    // `j7`: an IPC client has no origin, so a client id is required.
    if client_id.is_empty() {
        return Err(Close::new(
            close_codes::INVALID_CLIENTID,
            "No Client ID Specified",
        ));
    }
    Ok(Box::pin(async move {
        // A client id is a snowflake; anything else is no application and never reaches a route.
        let application = if is_snowflake(&client_id) {
            shared.throttle.acquire(&client_id).await;
            tokio::time::timeout(
                shared.config.application_timeout,
                shared.cache.application(shared.dir.as_ref(), &client_id),
            )
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        application.ok_or_else(|| Close::new(close_codes::INVALID_CLIENTID, "Invalid Client ID"))
    }))
}

/// Writes one frame; false when the client is gone or does not read.
async fn write<W: AsyncWrite + Unpin>(writer: &mut W, frame: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(WRITE_TIMEOUT, writer.write_all(frame)).await,
        Ok(Ok(()))
    )
}

async fn say_goodbye<W: AsyncWrite + Unpin>(writer: &mut W, close: Close) {
    let frame = encode(
        Opcode::Close,
        &json!({"code": close.code, "message": close.message}),
    );
    if write(writer, &frame).await {
        let _ = tokio::time::timeout(WRITE_TIMEOUT, writer.shutdown()).await;
    }
}

/// Serves one client until it leaves, is refused or the server stops. Emits `Disconnected` at the end.
pub async fn serve<S>(stream: S, shared: &Arc<Shared>, mut stop: watch::Receiver<bool>)
where
    S: AsyncRead + AsyncWrite + Send + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let Some(connection) = Connection::open(shared, true) else {
        say_goodbye(
            &mut writer,
            Close::new(close_codes::ABNORMAL, "Server at capacity"),
        )
        .await;
        return;
    };
    let mut decoder = Decoder::default();
    let mut buffer = vec![0u8; 16 * 1024];
    let handshake_timeout = tokio::time::sleep(shared.config.handshake_timeout);
    tokio::pin!(handshake_timeout);
    let mut did_handshake = false;
    let mut connecting: Option<Connecting> = None;
    let mut running: Option<Running> = None;
    let mut held: VecDeque<Value> = VecDeque::new();
    let farewell = 'connection: loop {
        // Everything decoded so far. A request that comes before `READY` waits for it.
        while held.len() < MAX_HELD {
            let (opcode, payload) = match decoder.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(error) => {
                    break 'connection Some(Close::new(close_codes::UNSUPPORTED, error.0));
                }
            };
            match opcode {
                Opcode::Ping => {
                    if !write(&mut writer, &encode(Opcode::Pong, &payload)).await {
                        break 'connection None;
                    }
                }
                Opcode::Pong => {}
                Opcode::Close => {
                    break 'connection Some(Close::new(close_codes::NORMAL, "client disconnect"));
                }
                Opcode::Handshake if did_handshake => {
                    break 'connection Some(Close::new(
                        close_codes::UNSUPPORTED,
                        "already did handshake",
                    ));
                }
                Opcode::Handshake => {
                    did_handshake = true;
                    match handshake(shared, &payload) {
                        Ok(wait) => connecting = Some(wait),
                        Err(close) => break 'connection Some(close),
                    }
                }
                Opcode::Frame if !did_handshake => {
                    break 'connection Some(Close::new(
                        close_codes::UNSUPPORTED,
                        "did not handshake",
                    ));
                }
                Opcode::Frame => held.push_back(payload),
            }
        }
        if let Some(running) = &running {
            while running.has_room()
                && let Some(request) = held.pop_front()
            {
                running.request(request);
            }
        }
        tokio::select! {
            read = reader.read(&mut buffer), if held.len() < MAX_HELD => {
                let count = match read {
                    Ok(0) | Err(_) => break 'connection None,
                    Ok(count) => count,
                };
                if let Err(error) = decoder.push(&buffer[..count]) {
                    break 'connection Some(Close::new(close_codes::UNSUPPORTED, error.0));
                }
            }
            outcome = async {
                match connecting.as_mut() {
                    Some(wait) => wait.await,
                    None => std::future::pending().await,
                }
            } => {
                connecting = None;
                let application = match outcome {
                    Ok(application) => application,
                    Err(close) => break 'connection Some(close),
                };
                let Some(user) = shared.dir.current_user() else {
                    break 'connection Some(Close::new(close_codes::NORMAL, "User logged out"));
                };
                shared.emit(Event::Connected {
                    socket: connection.id,
                    application: application.clone(),
                });
                if !write(&mut writer, &encode(Opcode::Frame, &ready(Some(user)))).await {
                    break 'connection None;
                }
                running = Some(Running::new(&connection, application));
            }
            next = async {
                match running.as_mut() {
                    Some(running) => running.next().await,
                    None => std::future::pending().await,
                }
            } => match next {
                Next::Send(message) => {
                    if !write(&mut writer, &encode(Opcode::Frame, &message)).await {
                        break 'connection None;
                    }
                }
                Next::End(Ending::Overrun) => break 'connection None,
                Next::End(Ending::Close(code, message)) => {
                    break 'connection Some(Close::new(code, message));
                }
            },
            () = &mut handshake_timeout, if !did_handshake => {
                break 'connection Some(Close::new(close_codes::ABNORMAL, "Handshake timeout"));
            }
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break 'connection Some(Close::new(close_codes::NORMAL, "User logged out"));
                }
            }
        }
    };
    // Whatever still runs for the client ends before it is told goodbye.
    drop(running);
    if let Some(close) = farewell {
        say_goodbye(&mut writer, close).await;
    }
}

/// The pause the handshake limit gives a client that never sends one (`10 s` in the official server).
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
