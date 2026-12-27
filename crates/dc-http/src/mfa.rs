//! The password / 2FA step in front of a sensitive action (`interceptResponse` of module 596339, module 533925): a
//! request answered 401 with code 60003 and an `mfa` object waits while the person answers, the answer goes to
//! `POST /mfa/finish`, and the request is sent again with the token of that in `X-Discord-MFA-Authorization`.
//!
//! The token is used for that one request and dropped, as the official client does; what spares the person the next
//! question is the cookie `/mfa/finish` sets, which the shared jar keeps for the run ([`crate::chromium::cookies`]) and
//! which is not one of those written to disk. The ticket never leaves this crate.

use crate::{Client, Error, Extras};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zeroize::Zeroizing;

/// `MFA_REQUIRED` (module 652215 `t02`): the request needs the step.
const MFA_REQUIRED: u64 = 60003;
/// The code or password was wrong.
const MFA_INVALID_CODE: u64 = 60008;

pub(crate) const AUTHORIZATION: &str = "x-discord-mfa-authorization";
const FINISH: &str = "/mfa/finish";
/// `LOGIN_SMS_SEND` (module 652215).
const SEND_SMS: &str = "/auth/mfa/sms/send";

/// `retries: 2` of the `/mfa/finish` request (module 533925).
const FINISH_RETRIES: u32 = 2;
/// The statuses such a request is retried for (`E` in module 620632).
const RETRIED: [u16; 8] = [502, 504, 507, 598, 599, 522, 523, 524];

/// What a rate limited answer says (`body.message` of a 429).
const RATE_LIMITED: &str = "You are being rate limited.";

/// One way to answer, in the order the server lists them.
#[derive(Clone, PartialEq, Eq)]
pub enum MfaMethod {
    /// With the WebAuthn challenge, a JSON document.
    WebAuthn(String),
    Totp,
    Sms,
    Password,
    Backup,
}

/// The challenge stays out of `{:?}`.
impl std::fmt::Debug for MfaMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind().name())
    }
}

impl MfaMethod {
    /// The methods of module 611248; any other is left out, as `openMFAModal` (module 522238) does.
    fn parse(method: &Value) -> Option<Self> {
        match method["type"].as_str()? {
            "webauthn" => Some(Self::WebAuthn(
                method["challenge"].as_str().unwrap_or_default().to_owned(),
            )),
            "totp" => Some(Self::Totp),
            "sms" => Some(Self::Sms),
            "password" => Some(Self::Password),
            "backup" => Some(Self::Backup),
            _ => None,
        }
    }

    pub fn kind(&self) -> MfaKind {
        match self {
            Self::WebAuthn(_) => MfaKind::WebAuthn,
            Self::Totp => MfaKind::Totp,
            Self::Sms => MfaKind::Sms,
            Self::Password => MfaKind::Password,
            Self::Backup => MfaKind::Backup,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MfaKind {
    WebAuthn,
    Totp,
    Sms,
    Password,
    Backup,
}

impl MfaKind {
    /// `mfa_type` of `/mfa/finish`.
    pub fn name(self) -> &'static str {
        match self {
            Self::WebAuthn => "webauthn",
            Self::Totp => "totp",
            Self::Sms => "sms",
            Self::Password => "password",
            Self::Backup => "backup",
        }
    }
}

/// A request that waits for the person. Dropping this is Cancel: the request then ends with the answer it had.
pub struct MfaAsk {
    pub methods: Vec<MfaMethod>,
    pub answers: UnboundedSender<MfaAnswer>,
    /// Ends when the request does not wait any more.
    pub replies: UnboundedReceiver<MfaReply>,
}

/// What the dialog sends.
pub enum MfaAnswer {
    /// Send a code to the account's phone.
    SendSms,
    /// The code, the password, or the security key's credential.
    Finish {
        kind: MfaKind,
        data: Zeroizing<String>,
    },
}

impl std::fmt::Debug for MfaAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SendSms => f.write_str("SendSms"),
            Self::Finish { kind, .. } => write!(f, "Finish({}, <redacted>)", kind.name()),
        }
    }
}

/// What the dialog hears back; a message is the server's, `None` when there is none to show.
#[derive(Debug, PartialEq, Eq)]
pub enum MfaReply {
    /// The masked number the code went to.
    SmsSent(String),
    SmsFailed(Option<String>),
    Refused(Option<String>),
}

fn code_of(error: &Error) -> Option<u64> {
    match error {
        Error::Status { body, .. } => body["code"].as_u64(),
        _ => None,
    }
}

fn message_of(error: &Error) -> Option<String> {
    match error {
        Error::Status { body, .. } => body["message"].as_str().map(str::to_owned),
        Error::RateLimited { .. } => Some(RATE_LIMITED.to_owned()),
        _ => None,
    }
}

/// Whether an answer holds a ticket or a token of the step: such a body is not recorded.
pub(crate) fn is_secret_answer(route: &str, status: StatusCode, text: &str) -> bool {
    route == FINISH || (status == StatusCode::UNAUTHORIZED && text.contains("\"mfa\""))
}

/// The step of one request: open while its dialog is.
pub(crate) struct Step {
    ticket: Zeroizing<String>,
    answers: UnboundedReceiver<MfaAnswer>,
    replies: UnboundedSender<MfaReply>,
}

impl Step {
    /// Asks the person if `refused` is the answer that wants the step and someone listens. The ticket leaves `refused`.
    pub(crate) fn open(client: &Client, refused: &mut Error) -> Option<Self> {
        let Error::Status { status, body, .. } = refused else {
            return None;
        };
        if *status != StatusCode::UNAUTHORIZED || body["code"].as_u64() != Some(MFA_REQUIRED) {
            return None;
        }
        let mfa = body.as_object_mut()?.remove("mfa")?;
        let hook = client.mfa.as_ref()?;
        let ticket = Zeroizing::new(mfa["ticket"].as_str()?.to_owned());
        let methods = mfa["methods"]
            .as_array()?
            .iter()
            .filter_map(MfaMethod::parse)
            .collect();
        let (answers, answered) = unbounded_channel();
        let (replies, replied) = unbounded_channel();
        hook(MfaAsk {
            methods,
            answers,
            replies: replied,
        });
        Some(Self {
            ticket,
            answers: answered,
            replies,
        })
    }

    /// The token to send the request again with; `None` once the person cancelled. A refused answer goes back to the
    /// dialog and the next one is waited for.
    pub(crate) async fn token(&mut self, client: &Client) -> Option<Zeroizing<String>> {
        loop {
            match self.answers.recv().await? {
                MfaAnswer::SendSms => {
                    let body = json!({"ticket": *self.ticket});
                    let sent = tokio::select! {
                        sent = client.post_once(SEND_SMS, &body) => sent,
                        () = self.replies.closed() => return None,
                    };
                    let _ = self.replies.send(match sent {
                        Ok(answer) => {
                            MfaReply::SmsSent(answer["phone"].as_str().unwrap_or_default().to_owned())
                        }
                        Err(error) => MfaReply::SmsFailed(message_of(&error)),
                    });
                }
                MfaAnswer::Finish { kind, data } => {
                    let body =
                        json!({"ticket": *self.ticket, "mfa_type": kind.name(), "data": *data});
                    let finished = tokio::select! {
                        finished = finish(client, &body) => finished,
                        () = self.replies.closed() => return None,
                    };
                    let refusal = match finished {
                        Ok(answer) => match answer["token"].as_str() {
                            Some(token) => return Some(Zeroizing::new(token.to_owned())),
                            None => None,
                        },
                        Err(error) => message_of(&error),
                    };
                    let _ = self.replies.send(MfaReply::Refused(refusal));
                }
            }
        }
    }

    /// Whether the request sent with the token was refused for the step again. Its message goes to the dialog, which
    /// stays open: nothing more is sent until the person answers.
    pub(crate) fn refused_again(&self, answer: &Result<Value, Error>) -> bool {
        let Err(error) = answer else {
            return false;
        };
        let again = matches!(code_of(error), Some(MFA_REQUIRED | MFA_INVALID_CODE));
        if again {
            let _ = self
                .replies
                .send(MfaReply::Refused(message_of(error)));
        }
        again
    }
}

async fn finish(client: &Client, body: &Value) -> Result<Value, Error> {
    let mut attempt = 0;
    loop {
        let answer = client.post_once(FINISH, body).await;
        let retried = match &answer {
            Err(Error::Status { status, .. }) => RETRIED.contains(&status.as_u16()),
            Err(Error::Transport(_)) => true,
            _ => false,
        };
        if !retried || attempt == FINISH_RETRIES {
            return answer;
        }
        attempt += 1;
        // `Backoff` (module 158390) starts at 500 ms.
        tokio::time::sleep(Duration::from_millis(500) * attempt).await;
    }
}

impl Client {
    /// Runs `hook` when a request is refused until the person confirms who they are. The hook shows the dialog; the
    /// request waits for it.
    pub fn on_mfa(mut self, hook: impl Fn(MfaAsk) + Send + Sync + 'static) -> Self {
        self.mfa = Some(std::sync::Arc::new(hook));
        self
    }

    /// A `POST` of the step itself: a rate limit is its answer, and it never opens another step.
    async fn post_once(&self, route: &str, body: &Value) -> Result<Value, Error> {
        self.request_with_client(
            None,
            Method::POST,
            route,
            self.use_alt_origin(),
            Some(body),
            Extras::default(),
            0,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dc_proto::identity::Identity;
    use dc_proto::secrets::Token;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// One request the server got: its first line, its step header, its JSON body.
    #[derive(Clone, Debug, PartialEq)]
    struct Seen {
        line: String,
        token: Option<String>,
        body: Value,
    }

    type Log = Arc<Mutex<Vec<Seen>>>;

    /// The status of a request the server leaves waiting.
    const UNANSWERED: u16 = 0;

    /// A local API that answers each request with `answer` (status and body).
    async fn server(
        answer: impl Fn(&Seen) -> (u16, Value) + Send + Sync + 'static,
    ) -> (String, Log) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log = Log::default();
        let seen = log.clone();
        let answer = Arc::new(answer);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (seen, answer) = (seen.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0; 4096];
                    let (head, body) = loop {
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..read]);
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let length = header(head, "content-length")
                            .and_then(|length| length.parse().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break (head.to_owned(), body.to_owned());
                        }
                    };
                    let request = Seen {
                        line: head.lines().next().unwrap_or_default().to_owned(),
                        token: header(&head, AUTHORIZATION),
                        body: serde_json::from_str(&body).unwrap_or(Value::Null),
                    };
                    let (status, reply) = answer(&request);
                    seen.lock().unwrap().push(request);
                    if status == UNANSWERED {
                        return std::future::pending().await;
                    }
                    let reply = reply.to_string();
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        (base, log)
    }

    fn header(head: &str, name: &str) -> Option<String> {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }

    fn required() -> (u16, Value) {
        let methods = json!([
            {"type": "webauthn", "challenge": "{\"publicKey\":{}}"},
            {"type": "totp"},
            {"type": "carrier-pigeon"},
            {"type": "backup"},
        ]);
        (
            401,
            json!({"message": "Two factor is required for this operation", "code": 60003,
                "mfa": {"ticket": "the-ticket", "methods": methods}}),
        )
    }

    /// Wants the step for every route, and takes "123456" for the token "granted".
    fn guarded(request: &Seen) -> (u16, Value) {
        if request.line.starts_with("POST /mfa/finish ") {
            return if request.body["data"] == "123456" {
                (200, json!({"token": "granted"}))
            } else {
                (400, json!({"message": "Invalid two-factor code", "code": 60008}))
            };
        }
        if request.line.starts_with("POST /auth/mfa/sms/send ") {
            return (200, json!({"phone": "+*******34"}));
        }
        match request.token.as_deref() {
            Some("granted") => (200, json!({"done": true})),
            _ => required(),
        }
    }

    fn client(base: &str) -> (Arc<Client>, UnboundedReceiver<MfaAsk>) {
        let (asks, asked) = unbounded_channel();
        let client = Client::new(Token::new("fixture"), Identity::new())
            .unwrap()
            .with_api_base(base)
            .on_mfa(move |ask| {
                let _ = asks.send(ask);
            });
        (Arc::new(client), asked)
    }

    fn delete(
        client: &Arc<Client>,
        route: &'static str,
    ) -> tokio::task::JoinHandle<Result<Value, Error>> {
        let client = client.clone();
        tokio::spawn(async move { client.post(route, &json!({"why": "test"})).await })
    }

    fn code(text: &str) -> MfaAnswer {
        MfaAnswer::Finish {
            kind: MfaKind::Totp,
            data: Zeroizing::new(text.to_owned()),
        }
    }

    fn lines(log: &Log) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .map(|seen| seen.line.replace(" HTTP/1.1", ""))
            .collect()
    }

    const ROUTE: &str = "/guilds/1/delete";

    #[tokio::test]
    async fn an_accepted_code_sends_the_same_request_again_with_the_token() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            let mut ask = asked.recv().await.unwrap();
            assert_eq!(
                ask.methods,
                [
                    MfaMethod::WebAuthn("{\"publicKey\":{}}".to_owned()),
                    MfaMethod::Totp,
                    MfaMethod::Backup
                ]
            );
            ask.answers.send(code("123456")).unwrap();
            assert_eq!(request.await.unwrap().unwrap(), json!({"done": true}));
            assert_eq!(ask.replies.recv().await, None, "the dialog is over");
            let log = log.lock().unwrap().clone();
            assert_eq!(log.len(), 3);
            assert_eq!(log[0].token, None);
            assert_eq!(
                log[1].body,
                json!({"ticket": "the-ticket", "mfa_type": "totp", "data": "123456"})
            );
            assert_eq!(log[2].token.as_deref(), Some("granted"));
            assert_eq!(
                (&log[2].line, &log[2].body),
                (&log[0].line, &log[0].body),
                "the same request"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_wrong_code_stays_in_the_dialog_with_the_servers_message() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            let mut ask = asked.recv().await.unwrap();
            ask.answers.send(code("000000")).unwrap();
            assert_eq!(
                ask.replies.recv().await,
                Some(MfaReply::Refused(Some(
                    "Invalid two-factor code".to_owned()
                )))
            );
            assert!(!request.is_finished());
            assert_eq!(lines(&log), ["POST /guilds/1/delete", "POST /mfa/finish"]);
            ask.answers.send(code("123456")).unwrap();
            assert!(request.await.unwrap().is_ok());
        })
        .await;
    }

    #[tokio::test]
    async fn cancelling_ends_the_request_with_its_own_refusal_and_sends_nothing() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            drop(asked.recv().await.unwrap());
            let Err(Error::Status { status, body, .. }) = request.await.unwrap() else {
                panic!("not refused");
            };
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(
                body,
                json!({"message": "Two factor is required for this operation", "code": 60003}),
                "without the ticket"
            );
            assert_eq!(lines(&log), ["POST /guilds/1/delete"]);
        })
        .await;
    }

    #[tokio::test]
    async fn cancelling_while_the_code_is_checked_does_not_send_the_request() {
        crate::test_bound(async {
            let (base, log) = server(|request| {
                if request.line.starts_with("POST /mfa/finish ") {
                    (UNANSWERED, Value::Null)
                } else {
                    guarded(request)
                }
            })
            .await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            let ask = asked.recv().await.unwrap();
            ask.answers.send(code("123456")).unwrap();
            while log.lock().unwrap().len() < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(ask);
            assert!(request.await.unwrap().is_err());
            assert_eq!(lines(&log), ["POST /guilds/1/delete", "POST /mfa/finish"]);
        })
        .await;
    }

    #[tokio::test]
    async fn two_requests_wait_each_for_its_own_answer() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let first = delete(&client, ROUTE);
            let kept = asked.recv().await.unwrap();
            let second = delete(&client, "/guilds/2/delete");
            let dropped = asked.recv().await.unwrap();
            drop(dropped);
            assert!(second.await.unwrap().is_err());
            assert!(!first.is_finished());
            kept.answers.send(code("123456")).unwrap();
            assert!(first.await.unwrap().is_ok());
            assert_eq!(
                lines(&log),
                [
                    "POST /guilds/1/delete",
                    "POST /guilds/2/delete",
                    "POST /mfa/finish",
                    "POST /guilds/1/delete"
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_second_60003_waits_for_the_person_instead_of_looping() {
        crate::test_bound(async {
            let (base, log) = server(|request| {
                if request.line.starts_with("POST /mfa/finish ") {
                    (200, json!({"token": "not-enough"}))
                } else {
                    required()
                }
            })
            .await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            let mut ask = asked.recv().await.unwrap();
            ask.answers.send(code("123456")).unwrap();
            assert_eq!(
                ask.replies.recv().await,
                Some(MfaReply::Refused(Some(
                    "Two factor is required for this operation".to_owned()
                )))
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(
                lines(&log),
                [
                    "POST /guilds/1/delete",
                    "POST /mfa/finish",
                    "POST /guilds/1/delete"
                ]
            );
            assert!(asked.try_recv().is_err(), "no second dialog");
            assert!(!request.is_finished());
            drop(ask);
            assert!(request.await.unwrap().is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn a_code_is_sent_to_the_phone_with_the_ticket() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let request = delete(&client, ROUTE);
            let mut ask = asked.recv().await.unwrap();
            ask.answers.send(MfaAnswer::SendSms).unwrap();
            assert_eq!(
                ask.replies.recv().await,
                Some(MfaReply::SmsSent("+*******34".to_owned()))
            );
            assert_eq!(
                log.lock().unwrap()[1].body,
                json!({"ticket": "the-ticket"})
            );
            drop(ask);
            assert!(request.await.unwrap().is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn a_form_goes_through_the_step_too() {
        crate::test_bound(async {
            let (base, log) = server(guarded).await;
            let (client, mut asked) = client(&base);
            let request = tokio::spawn({
                let client = client.clone();
                async move {
                    let form = crate::Form {
                        fields: Vec::new(),
                        file_field: "file".to_owned(),
                        file_name: "a.png".to_owned(),
                        file_type: "image/png".to_owned(),
                        file: vec![1, 2, 3],
                        headers: Vec::new(),
                    };
                    client.post_form("/guilds/1/stickers", &form).await
                }
            });
            let ask = asked.recv().await.unwrap();
            ask.answers.send(code("123456")).unwrap();
            assert!(request.await.unwrap().is_ok());
            assert_eq!(
                log.lock().unwrap()[2].token.as_deref(),
                Some("granted")
            );
        })
        .await;
    }

    #[test]
    fn nothing_secret_shows_in_debug_output() {
        let shown = format!(
            "{:?} {:?}",
            code("123456"),
            MfaMethod::WebAuthn("the-challenge".to_owned())
        );
        assert_eq!(shown, "Finish(totp, <redacted>) webauthn");
    }

    #[test]
    fn answers_with_a_ticket_or_a_token_are_not_recorded() {
        let ok = StatusCode::OK;
        assert!(is_secret_answer(FINISH, ok, "{\"token\":\"t\"}"));
        let (_, body) = required();
        assert!(is_secret_answer(
            ROUTE,
            StatusCode::UNAUTHORIZED,
            &body.to_string()
        ));
        assert!(!is_secret_answer(ROUTE, ok, "{}"));
    }
}
