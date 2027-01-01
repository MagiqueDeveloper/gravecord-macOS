//! Pure helpers for Translate (`src/plugins/translate`) and MessageTranslate (`src/equicordplugins/messageTranslate`, GPL-3.0-or-later):
//! supported service configuration, language tables, CSV exclusion lists, and Google/DeepL/Kagi payload builders.

use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TranslateService {
    Google,
    DeeplFree,
    DeeplPro,
    Kagi,
}

impl TranslateService {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "deepl" => Self::DeeplFree,
            "deepl-pro" => Self::DeeplPro,
            "kagi" => Self::Kagi,
            _ => Self::Google,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TranslateProvider {
    Google,
    DeeplFree,
    DeeplPro,
    Kagi,
    Toki,
    Dictionary,
}

impl TranslateProvider {
    pub(crate) fn from_service(service: TranslateService) -> Self {
        match service {
            TranslateService::Google => Self::Google,
            TranslateService::DeeplFree => Self::DeeplFree,
            TranslateService::DeeplPro => Self::DeeplPro,
            TranslateService::Kagi => Self::Kagi,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::DeeplFree => "deepl",
            Self::DeeplPro => "deepl-pro",
            Self::Kagi => "kagi",
            Self::Toki => "toki",
            Self::Dictionary => "dictionary",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "google" => Some(Self::Google),
            "deepl" => Some(Self::DeeplFree),
            "deepl-pro" => Some(Self::DeeplPro),
            "kagi" => Some(Self::Kagi),
            "toki" => Some(Self::Toki),
            "dictionary" => Some(Self::Dictionary),
            _ => None,
        }
    }
}

pub(crate) const MIN_RETRY_AFTER_SECS: u64 = 1;
pub(crate) const DEFAULT_RETRY_AFTER_SECS: u64 = 60;
pub(crate) const MAX_RETRY_AFTER_SECS: u64 = 300;

pub(crate) fn clamp_retry_after_secs(secs: u64) -> u64 {
    secs.clamp(MIN_RETRY_AFTER_SECS, MAX_RETRY_AFTER_SECS)
}

/// Parses an HTTP `Retry-After` header (delta-seconds or HTTP-date) bounded to `[1s, 300s]`,
/// falling back to `DEFAULT_RETRY_AFTER_SECS` when absent or unparseable.
pub(crate) fn parse_retry_after_secs(raw: Option<&str>, now_utc_ms: i64) -> u64 {
    let Some(trimmed) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return DEFAULT_RETRY_AFTER_SECS;
    };
    if let Ok(seconds) = trimmed.parse::<f64>()
        && seconds.is_finite()
    {
        if seconds <= 0.0 {
            return MIN_RETRY_AFTER_SECS;
        }
        let capped = seconds.ceil().min(MAX_RETRY_AFTER_SECS as f64) as u64;
        return clamp_retry_after_secs(capped);
    }
    if let Ok(target) = chrono::DateTime::parse_from_rfc2822(trimmed) {
        let delta_ms = target.timestamp_millis().saturating_sub(now_utc_ms);
        if delta_ms <= 0 {
            return MIN_RETRY_AFTER_SECS;
        }
        let secs = ((delta_ms as u64).saturating_add(999)) / 1000;
        return clamp_retry_after_secs(secs);
    }
    DEFAULT_RETRY_AFTER_SECS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TranslateFailureKind {
    RateLimited,
    CredentialsConfig,
    AuthRejected,
    Network,
    InvalidReply,
    ServerError,
    BadRequest,
    Unknown,
}

pub(crate) fn classify_failure(body: &Value) -> TranslateFailureKind {
    let reason = body["reason"].as_str();
    let status = body["status"].as_u64().unwrap_or(0);
    if matches!(reason, Some("rate_limited" | "quota_exceeded")) || status == 429 {
        return TranslateFailureKind::RateLimited;
    }
    if matches!(reason, Some("missing_credentials" | "invalid_credentials")) {
        return TranslateFailureKind::CredentialsConfig;
    }
    if reason == Some("auth") || status == 401 || status == 403 {
        return TranslateFailureKind::AuthRejected;
    }
    if reason == Some("network") {
        return TranslateFailureKind::Network;
    }
    if matches!(reason, Some("invalid_response" | "empty_translation"))
        || body["ok"].as_bool() == Some(true)
    {
        return TranslateFailureKind::InvalidReply;
    }
    if status >= 500 {
        return TranslateFailureKind::ServerError;
    }
    if (400..500).contains(&status) {
        return TranslateFailureKind::BadRequest;
    }
    TranslateFailureKind::Unknown
}

/// Maps a translation failure payload to a localized catalog message (`dc_intl`).
pub(crate) fn failure_toast_text(body: &Value) -> &'static str {
    match classify_failure(body) {
        TranslateFailureKind::RateLimited => dc_intl::t("Whhv4w"),
        TranslateFailureKind::CredentialsConfig => dc_intl::t("pzCe7h"),
        TranslateFailureKind::AuthRejected => dc_intl::t("hsLIsW"),
        TranslateFailureKind::Network => dc_intl::t("fb3n+4"),
        TranslateFailureKind::InvalidReply => dc_intl::t("dpFK4M"),
        TranslateFailureKind::ServerError => dc_intl::t("Bm7DFg"),
        TranslateFailureKind::BadRequest => dc_intl::t("D7ofAd"),
        TranslateFailureKind::Unknown => dc_intl::t("fEptJP"),
    }
}

pub(crate) fn retry_after_from_body(body: &Value) -> Option<u64> {
    if classify_failure(body) != TranslateFailureKind::RateLimited {
        return None;
    }
    Some(
        body["retry_after_secs"]
            .as_u64()
            .map(clamp_retry_after_secs)
            .unwrap_or(DEFAULT_RETRY_AFTER_SECS),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShowOriginalMode {
    NoOrig,
    OrigInSubtext,
    TransInSubtext,
}

impl ShowOriginalMode {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "orig-in-subtext" => Self::OrigInSubtext,
            "trans-in-subtext" => Self::TransInSubtext,
            _ => Self::NoOrig,
        }
    }
}

pub(crate) const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Detect language"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("ru", "Russian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh-CN", "Chinese (Simplified)"),
    ("zh-TW", "Chinese (Traditional)"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("nl", "Dutch"),
    ("uk", "Ukrainian"),
    ("vi", "Vietnamese"),
    ("id", "Indonesian"),
    ("th", "Thai"),
    ("sv", "Swedish"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("no", "Norwegian"),
    ("cs", "Czech"),
    ("el", "Greek"),
    ("ro", "Romanian"),
    ("hu", "Hungarian"),
    ("he", "Hebrew"),
];

pub(crate) fn parse_csv_set(raw: &str) -> HashSet<String> {
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Google's address for the Translate plugins. The older `translate_a/single?client=gtx` answers HTTP 429 to every
/// request.
pub(crate) fn google_translate_url(source: &str, target: &str, text: &str) -> String {
    let sl = if source.trim().is_empty() {
        "auto"
    } else {
        source.trim()
    };
    let tl = if target.trim().is_empty() {
        "en"
    } else {
        target.trim()
    };
    format!(
        "https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl={}&tl={}&q={}",
        crate::plugins::encode_query_component(sl),
        crate::plugins::encode_query_component(tl),
        crate::plugins::encode_query_component(text)
    )
}

pub(crate) fn google_gtx_has_translation_shape(body: &Value) -> bool {
    body[0].is_array() || body[0].is_string() || body["sentences"].is_array()
}

/// The language Google found, the translation and its confidence. `translate_a/t` answers `[["text", "fr"]]`, or
/// `["text"]` when the request named the source language; the language is empty then.
pub(crate) fn parse_google_gtx_answer(body: &Value) -> Option<(String, String, f64)> {
    let short = body[0]
        .as_str()
        .map(|text| (text, ""))
        .or_else(|| Some((body[0][0].as_str()?, body[0][1].as_str().unwrap_or("en"))));
    if let Some((text, src)) = short {
        return (!text.trim().is_empty()).then(|| (src.to_owned(), text.to_owned(), 1.0));
    }
    if let Some(parts) = body[0].as_array() {
        let translated: String = parts.iter().filter_map(|part| part[0].as_str()).collect();
        if translated.trim().is_empty() {
            return None;
        }
        let src = body[2]
            .as_str()
            .or_else(|| body[8][0][0].as_str())
            .unwrap_or("en")
            .to_owned();
        let confidence = body[6].as_f64().unwrap_or(1.0);
        return Some((src, translated, confidence));
    }
    let sentences = body["sentences"].as_array()?;
    let translated: String = sentences
        .iter()
        .filter_map(|sentence| sentence["trans"].as_str())
        .collect();
    if translated.trim().is_empty() {
        return None;
    }
    let src = body["src"].as_str().unwrap_or("en").to_owned();
    let confidence = body["confidence"].as_f64().unwrap_or(1.0);
    Some((src, translated, confidence))
}

pub(crate) fn deepl_request(
    pro: bool,
    source: &str,
    target: &str,
    text: &str,
) -> (&'static str, Value) {
    let url = if pro {
        "https://api.deepl.com/v2/translate"
    } else {
        "https://api-free.deepl.com/v2/translate"
    };
    let mut obj = serde_json::Map::new();
    obj.insert("text".into(), json!([text]));
    let tgt_clean = target.trim();
    let tgt_clean = if tgt_clean.is_empty() { "en" } else { tgt_clean };
    obj.insert("target_lang".into(), json!(tgt_clean.to_ascii_uppercase()));
    let src_clean = source.split('-').next().unwrap_or("").trim();
    if !src_clean.is_empty() && !src_clean.eq_ignore_ascii_case("auto") {
        obj.insert("source_lang".into(), json!(src_clean.to_ascii_uppercase()));
    }
    (url, Value::Object(obj))
}

pub(crate) fn parse_deepl_answer(body: &Value) -> Option<(String, String)> {
    let entry = body["translations"].as_array()?.first()?;
    let text = entry["text"].as_str()?.to_owned();
    if text.trim().is_empty() {
        return None;
    }
    let src = entry["detected_source_language"]
        .as_str()
        .unwrap_or("en")
        .to_ascii_lowercase();
    Some((src, text))
}

pub(crate) fn kagi_request(source: &str, target: &str, text: &str) -> (&'static str, Value) {
    let from = if source.trim().is_empty() {
        "auto"
    } else {
        source.trim()
    };
    let to = if target.trim().is_empty() {
        "en"
    } else {
        target.trim()
    };
    (
        "https://translate.kagi.com/api/translate",
        json!({
            "text": text,
            "from": from,
            "to": to,
        }),
    )
}

pub(crate) fn parse_kagi_answer(body: &Value) -> Option<(String, String)> {
    let text = body["translation"].as_str()?.to_owned();
    if text.trim().is_empty() {
        return None;
    }
    let src = body["detected_language"]["label"]
        .as_str()
        .or_else(|| body["detected_language"].as_str())
        .unwrap_or(dc_intl::tr("Detected"))
        .to_owned();
    Some((src, text))
}

pub(crate) fn normalize_lang(code: &str) -> String {
    let lower = code.trim().to_ascii_lowercase();
    lower.split(['-', '_']).next().unwrap_or(&lower).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_google_deepl_kagi_payloads() {
        let url = google_translate_url("auto", "es", "hello world");
        assert_eq!(
            url,
            "https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl=auto&tl=es&q=hello%20world"
        );
        assert_eq!(
            parse_google_gtx_answer(&json!([["hello everyone\nthank you", "fr"]])),
            Some(("fr".to_owned(), "hello everyone\nthank you".to_owned(), 1.0))
        );
        assert_eq!(
            parse_google_gtx_answer(&json!(["hello everyone"])),
            Some((String::new(), "hello everyone".to_owned(), 1.0))
        );
        assert!(parse_google_gtx_answer(&json!([["", "en"]])).is_none());
        let g = parse_google_gtx_answer(&json!([
            [["hola mundo", "hello world"]],
            null,
            "en",
            null,
            null,
            null,
            0.96
        ]))
        .unwrap();
        assert_eq!(g.0, "en");
        assert_eq!(g.1, "hola mundo");

        let (dl_url, dl_body) = deepl_request(false, "auto", "de", "hi");
        assert_eq!(dl_url, "https://api-free.deepl.com/v2/translate");
        assert_eq!(dl_body["target_lang"], "DE");
        assert!(dl_body.get("source_lang").is_none());

        let parsed = parse_deepl_answer(
            &json!({"translations": [{"detected_source_language": "EN", "text": "Hallo"}]}),
        )
        .unwrap();
        assert_eq!(parsed, ("en".to_owned(), "Hallo".to_owned()));
        assert_eq!(normalize_lang("en-US"), "en");
    }

    #[test]
    fn parses_dj1_google_answers_and_rejects_empty_results() {
        let dj = parse_google_gtx_answer(&json!({
            "sentences": [
                {"trans": "Hello ", "orig": "Bonjour "},
                {"trans": "world", "orig": "monde"}
            ],
            "src": "fr",
            "confidence": 0.91
        }))
        .expect("dj=1 response");
        assert_eq!(dj.0, "fr");
        assert_eq!(dj.1, "Hello world");
        assert!((dj.2 - 0.91).abs() < 1e-6);

        assert!(parse_google_gtx_answer(&json!([[["   ", "x"]], null, "fr"])).is_none());
        assert!(parse_google_gtx_answer(&json!({"sentences": []})).is_none());
        assert!(parse_google_gtx_answer(&Value::Null).is_none());

        assert!(
            parse_deepl_answer(&json!({"translations": [{"detected_source_language": "EN", "text": "  "}]}))
                .is_none()
        );
        assert!(parse_kagi_answer(&json!({"translation": "   "})).is_none());

        let (_, dl_body) = deepl_request(true, "auto", "  ", "hi");
        assert_eq!(dl_body["target_lang"], "EN");
        let (_, kagi_body) = kagi_request(" ", " ", "hi");
        assert_eq!(kagi_body["from"], "auto");
        assert_eq!(kagi_body["to"], "en");
    }

    #[test]
    fn parses_bounded_retry_after_and_classifies_provider_failures() {
        assert_eq!(parse_retry_after_secs(None, 0), DEFAULT_RETRY_AFTER_SECS);
        assert_eq!(parse_retry_after_secs(Some("   "), 0), DEFAULT_RETRY_AFTER_SECS);
        assert_eq!(parse_retry_after_secs(Some("not-a-date"), 0), DEFAULT_RETRY_AFTER_SECS);
        assert_eq!(parse_retry_after_secs(Some("0"), 0), MIN_RETRY_AFTER_SECS);
        assert_eq!(parse_retry_after_secs(Some("-5"), 0), MIN_RETRY_AFTER_SECS);
        assert_eq!(parse_retry_after_secs(Some("12.2"), 0), 13);
        assert_eq!(parse_retry_after_secs(Some("99999"), 0), MAX_RETRY_AFTER_SECS);
        // Sun, 06 Nov 1994 08:49:37 GMT == 784_111_777_000 ms
        assert_eq!(
            parse_retry_after_secs(Some("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_765_000),
            12
        );
        assert_eq!(
            parse_retry_after_secs(Some("Sun, 06 Nov 1994 08:49:37 GMT"), 784_111_900_000),
            MIN_RETRY_AFTER_SECS
        );
        assert_eq!(
            parse_retry_after_secs(Some("Sun, 06 Nov 1994 08:49:37 GMT"), 784_110_000_000),
            MAX_RETRY_AFTER_SECS
        );

        assert_eq!(
            classify_failure(&json!({"ok": false, "status": 429, "reason": "rate_limited"})),
            TranslateFailureKind::RateLimited
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 429, "reason": "http"})),
            dc_intl::t("Whhv4w")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 401, "reason": "missing_credentials"})),
            dc_intl::t("pzCe7h")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 0, "reason": "invalid_credentials"})),
            dc_intl::t("pzCe7h")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 403, "reason": "auth"})),
            dc_intl::t("hsLIsW")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 0, "reason": "network"})),
            dc_intl::t("fb3n+4")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 200, "reason": "invalid_response"})),
            dc_intl::t("dpFK4M")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 200, "reason": "empty_translation"})),
            dc_intl::t("dpFK4M")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 502, "reason": "http"})),
            dc_intl::t("Bm7DFg")
        );
        assert_eq!(
            failure_toast_text(&json!({"ok": false, "status": 400, "reason": "http"})),
            dc_intl::t("D7ofAd")
        );
        assert_eq!(failure_toast_text(&Value::Null), dc_intl::t("fEptJP"));
        assert_eq!(
            retry_after_from_body(&json!({"ok": false, "status": 429, "reason": "rate_limited", "retry_after_secs": 9999})),
            Some(MAX_RETRY_AFTER_SECS)
        );
        assert_eq!(
            retry_after_from_body(&json!({"ok": false, "status": 500, "reason": "http"})),
            None
        );
    }
}
