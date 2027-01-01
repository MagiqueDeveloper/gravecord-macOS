//! Requests that wait for a captcha: where Discord answers one with a captcha, the window shows it
//! (`ui::rest_captcha`) and the same request goes again with the solved token, as every request of the official client
//! does (`showCaptchaAsync` of module 165508). Those with a flow of their own (`CaptchaContext`) are not among them.
use crate::net::Update;
use dc_http::CaptchaHeaders;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// A captcha to show. Dropping it, or the window closing it unsolved, ends the wait.
#[derive(Debug)]
pub struct Ask {
    /// The request it belongs to: one is open at a time, and a token refused for the same request is told by it.
    pub key: String,
    /// The refusal as `Request::Rest` reports one: `{"status", "body"}`.
    pub report: Value,
    pub solved: oneshot::Sender<CaptchaHeaders>,
}

/// Whether an answer is a captcha somebody can solve.
fn is_captcha(status: u16, answer: &Value) -> bool {
    status == 400
        && answer.get("captcha_key").is_some()
        && answer["captcha_sitekey"]
            .as_str()
            .is_some_and(|key| !key.is_empty())
}

/// Shows the captcha of a refused request and waits for the token; `None` for any other answer, or when it is closed.
pub async fn ask(
    updates: &mpsc::UnboundedSender<Update>,
    key: &str,
    status: u16,
    answer: &Value,
) -> Option<CaptchaHeaders> {
    if !is_captcha(status, answer) {
        return None;
    }
    let (solved, token) = oneshot::channel();
    let ask = Ask {
        key: key.to_owned(),
        report: json!({"ok": false, "status": status, "body": answer}),
        solved,
    };
    updates.send(Update::Captcha(Box::new(ask))).ok()?;
    token.await.ok()
}

/// The keyed requests that wait here: a conversation opened, an invite, a thread or a forum post. `own_flow` says that
/// the window takes the captcha of this one's answer itself.
pub fn waits(method: &reqwest::Method, route: &str, own_flow: bool) -> bool {
    let path = route.split('?').next().unwrap_or(route);
    *method == reqwest::Method::POST
        && !own_flow
        && (path == "/users/@me/channels"
            || path.starts_with("/channels/")
                && ["/messages", "/threads", "/invites"]
                    .iter()
                    .any(|end| path.ends_with(end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal() -> Value {
        json!({"captcha_key": ["captcha-required"], "captcha_sitekey": "site", "captcha_rqtoken": "rq"})
    }

    #[tokio::test]
    async fn a_refused_request_waits_for_the_token() {
        let (updates, mut shown) = mpsc::unbounded_channel();
        let window = async {
            let Some(Update::Captcha(ask)) = shown.recv().await else {
                panic!("no captcha");
            };
            assert_eq!(ask.key, "send:1");
            assert_eq!(ask.report["body"]["captcha_rqtoken"], "rq");
            let headers = CaptchaHeaders {
                key: "SOLVED".into(),
                rqtoken: None,
                session_id: None,
                super_properties_override: None,
            };
            ask.solved.send(headers).unwrap();
            // The second one is closed unsolved.
            drop(shown.recv().await);
        };
        let request = async {
            let token = ask(&updates, "send:1", 400, &refusal()).await;
            assert_eq!(token.unwrap().key, "SOLVED");
            assert!(ask(&updates, "send:1", 400, &refusal()).await.is_none());
        };
        tokio::join!(window, request);
    }

    #[tokio::test]
    async fn other_answers_show_nothing() {
        let (updates, mut shown) = mpsc::unbounded_channel();
        assert!(ask(&updates, "a", 400, &json!({"code": 50035})).await.is_none());
        assert!(ask(&updates, "a", 403, &refusal()).await.is_none());
        let empty = json!({"captcha_key": ["captcha-required"], "captcha_sitekey": ""});
        assert!(ask(&updates, "a", 400, &empty).await.is_none());
        assert!(shown.try_recv().is_err());
    }

    #[test]
    fn requests_with_a_flow_of_their_own_do_not_wait_here() {
        let post = reqwest::Method::POST;
        assert!(waits(&post, "/users/@me/channels", false));
        assert!(!waits(&post, "/users/@me/channels", true));
        assert!(waits(&post, "/channels/1/threads?use_nested_fields=true", false));
        assert!(waits(&post, "/channels/1/invites", false));
        assert!(!waits(&post, "/channels/1/typing", false));
        assert!(!waits(&post, "/guilds", false));
        assert!(!waits(&reqwest::Method::GET, "/channels/1/messages", false));
    }
}
