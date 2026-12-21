//! Native YouTube embed recovery and player ad-field filtering helpers for `dc-webhost`.

use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct YoutubeEmbedPolicy {
    pub fix_blocked_embeds: bool,
    pub block_ads: bool,
}

impl YoutubeEmbedPolicy {
    pub fn any_enabled(self) -> bool {
        self.fix_blocked_embeds || self.block_ads
    }
}

/// Builds a document-start user script injected into all frames on macOS (`WKWebView`)
/// to enforce [`YoutubeEmbedPolicy`] without Chromium DevTools Protocol.
pub fn webkit_script(policy: YoutubeEmbedPolicy) -> Option<String> {
    if !policy.any_enabled() {
        return None;
    }
    let fix_blocked = if policy.fix_blocked_embeds {
        "true"
    } else {
        "false"
    };
    let block_ads = if policy.block_ads { "true" } else { "false" };
    Some(format!(
        r#"(function(){{
if(window.__gcYtPolicyApplied)return;
window.__gcYtPolicyApplied=true;
const h=(location.hostname||'').toLowerCase();
const isYt=h==='www.youtube.com'||h==='youtube.com'||h==='m.youtube.com'||h==='music.youtube.com'||h==='www.youtube-nocookie.com'||h==='youtube-nocookie.com';
if(!isYt)return;
if({fix_blocked}&&h==='www.youtube.com'&&location.pathname.startsWith('/embed/')){{
  const redirect=()=>{{
    const next='https://www.youtube-nocookie.com'+location.pathname+location.search+location.hash;
    try{{
      const key='gc_yt_redir:'+next;
      if(sessionStorage.getItem(key))return;
      sessionStorage.setItem(key,'1');
    }}catch(_){{}}
    location.replace(next);
  }};
  const isBlockedText=(s)=>{{
    if(typeof s!=='string'||!s)return false;
    if(s.includes('PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED'))return true;
    const unplayable=s.includes('"UNPLAYABLE"')||s.includes('\\"UNPLAYABLE\\"');
    const woyt=s.includes('feature=emb_err_woyt')||s.includes('feature\\u003demb_err_woyt')||s.includes('feature\\\\u003demb_err_woyt');
    return unplayable&&woyt;
  }};
  const check=()=>{{
    try{{
      const cfg=window.ytcfg&&window.ytcfg.data_&&window.ytcfg.data_.PLAYER_VARS;
      if(cfg&&isBlockedText(cfg.embedded_player_response)){{redirect();return true;}}
      if(document.querySelector('a[href*="feature=emb_err_woyt"]')){{redirect();return true;}}
      const scripts=document.scripts;
      for(let i=0;i<scripts.length;i++){{
        if(isBlockedText(scripts[i].textContent)){{redirect();return true;}}
      }}
    }}catch(_){{}}
    return false;
  }};
  if(!check()){{
    const run=()=>{{
      if(check())return;
      const mo=new MutationObserver(()=>{{if(check())mo.disconnect();}});
      if(document.documentElement){{
        mo.observe(document.documentElement,{{childList:true,subtree:true}});
        setTimeout(()=>mo.disconnect(),10000);
      }}
    }};
    if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',run,{{once:true}});
    else run();
  }}
}}
if({block_ads}){{
  const AD_KEYS=['adPlacements','playerAds','adSlots'];
  const stripObj=(o)=>{{
    if(!o||typeof o!=='object')return false;
    let changed=false;
    for(const k of AD_KEYS){{if(k in o){{delete o[k];changed=true;}}}}
    return changed;
  }};
  const stripText=(text)=>{{
    try{{
      const data=JSON.parse(text);
      if(stripObj(data))return JSON.stringify(data);
    }}catch(_){{}}
    return null;
  }};
  const isPlayerUrl=(u)=>{{
    const s=typeof u==='string'?u:(u&&typeof u.url==='string'?u.url:'');
    return s.includes('/youtubei/v1/player');
  }};
  if(typeof window.fetch==='function'){{
    const origFetch=window.fetch;
    window.fetch=function(input){{
      const p=origFetch.apply(this,arguments);
      if(!isPlayerUrl(input))return p;
      return p.then(async(resp)=>{{
        if(!resp||!resp.ok)return resp;
        try{{
          const text=await resp.clone().text();
          const cleaned=stripText(text);
          if(cleaned===null)return resp;
          const headers=new Headers(resp.headers);
          headers.delete('content-length');
          headers.delete('content-encoding');
          return new Response(cleaned,{{status:resp.status,statusText:resp.statusText,headers}});
        }}catch(_){{return resp;}}
      }});
    }};
  }}
  if(typeof XMLHttpRequest==='function'){{
    const proto=XMLHttpRequest.prototype;
    const origOpen=proto.open;
    const urlMap=new WeakMap();
    const cacheMap=new WeakMap();
    proto.open=function(method,url){{
      if(isPlayerUrl(url))urlMap.set(this,true);
      else urlMap.delete(this);
      cacheMap.delete(this);
      return origOpen.apply(this,arguments);
    }};
    const textDesc=Object.getOwnPropertyDescriptor(proto,'responseText');
    if(textDesc&&textDesc.get){{
      Object.defineProperty(proto,'responseText',{{
        configurable:true,
        get(){{
          const raw=textDesc.get.call(this);
          if(!urlMap.get(this)||this.readyState!==4)return raw;
          if(cacheMap.has(this))return cacheMap.get(this);
          const cleaned=stripText(raw)??raw;
          cacheMap.set(this,cleaned);
          return cleaned;
        }},
      }});
    }}
    const respDesc=Object.getOwnPropertyDescriptor(proto,'response');
    if(respDesc&&respDesc.get){{
      Object.defineProperty(proto,'response',{{
        configurable:true,
        get(){{
          const raw=respDesc.get.call(this);
          if(!urlMap.get(this)||this.readyState!==4)return raw;
          if(typeof raw==='string'){{
            if(cacheMap.has(this))return cacheMap.get(this);
            const cleaned=stripText(raw)??raw;
            cacheMap.set(this,cleaned);
            return cleaned;
          }}
          if(raw&&typeof raw==='object')stripObj(raw);
          return raw;
        }},
      }});
    }}
  }}
  try{{
    let initResp=window.ytInitialPlayerResponse;
    if(initResp)stripObj(initResp);
    Object.defineProperty(window,'ytInitialPlayerResponse',{{
      configurable:true,
      get(){{return initResp;}},
      set(v){{stripObj(v);initResp=v;}},
    }});
  }}catch(_){{}}
}}
}})();"#
    ))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CdpHeader {
    pub name: String,
    pub value: String,
}

/// The player address (`https://www.youtube.com/embed/<id>`) for any YouTube video address: a watch, Shorts, live,
/// `youtu.be` or embed link. A start time given as `t=` or `start=` (`90`, `90s`, `1m30s`) becomes `start=<seconds>`.
/// An address that is already an embed address is returned as it is.
pub fn embed_url(url: &str) -> Option<String> {
    let parsed = split_url(url)?;
    let (host, path, query) = parsed;
    let host = host.to_ascii_lowercase();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let valid = |id: &str| {
        !id.is_empty()
            && id.len() <= 32
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let param = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v)
    };
    let id = match host.as_str() {
        "youtu.be" => segments.first().copied(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            match segments.as_slice() {
                ["watch"] => param("v"),
                ["shorts" | "live" | "embed" | "v", id, ..] => Some(*id),
                _ => None,
            }
        }
        "youtube-nocookie.com" | "www.youtube-nocookie.com" => match segments.as_slice() {
            ["embed", id, ..] => Some(*id),
            _ => None,
        },
        _ => None,
    }?;
    if !valid(id) {
        return None;
    }
    let already = matches!(segments.as_slice(), ["embed", ..])
        && matches!(host.as_str(), "www.youtube.com" | "www.youtube-nocookie.com");
    if already {
        return Some(url.to_owned());
    }
    let mut out = format!("https://www.youtube.com/embed/{id}");
    if let Some(start) = param("start")
        .and_then(parse_start)
        .or_else(|| param("t").and_then(parse_start))
        .filter(|seconds| *seconds > 0)
    {
        out.push_str(&format!("?start={start}"));
    }
    Some(out)
}

/// A `t=` value in seconds: `90`, `90s`, `1m30s`, `1h2m3s`.
fn parse_start(value: &str) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let mut total = 0u64;
    let mut number = String::new();
    for c in value.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let n: u64 = number.parse().ok()?;
        number.clear();
        total += n * match c.to_ascii_lowercase() {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
    }
    if number.is_empty() { Some(total) } else { None }
}

/// Splits `https://host/path?query#fragment` into host, path and query. Only http(s) with no credentials or port.
fn split_url(url: &str) -> Option<(&str, &str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split('#').next()?;
    let (authority, tail) = match rest.find(['/', '?']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains(['@', ':']) {
        return None;
    }
    let (path, query) = match tail.split_once('?') {
        Some((path, query)) => (path, query),
        None => (tail, ""),
    };
    Some((authority, path, query))
}

const AD_FIELDS: [&str; 3] = ["adPlacements", "playerAds", "adSlots"];

/// Removes `adPlacements`, `playerAds`, and `adSlots` from a YouTube `/youtubei/v1/player` JSON payload.
/// Returns `Some(updated)` only when at least one field was removed.
pub fn strip_player_ads(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut parsed: Value = serde_json::from_slice(bytes).ok()?;
    let obj = parsed.as_object_mut()?;
    let mut changed = false;
    for field in AD_FIELDS {
        if obj.remove(field).is_some() {
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    serde_json::to_vec(&parsed).ok()
}

/// Inspects an `/embed/...` response for YouTube's embedder block markers and returns the equivalent
/// `www.youtube-nocookie.com` URL when a redirect should occur.
pub fn blocked_embed_nocookie_url(request_url: &str, body: &[u8]) -> Option<String> {
    let nocookie = to_nocookie_embed_url(request_url)?;
    let text = std::str::from_utf8(body).ok()?;
    if is_blocked_embed_html(text) {
        Some(nocookie)
    } else {
        None
    }
}

pub fn to_nocookie_embed_url(request_url: &str) -> Option<String> {
    let rest = request_url.strip_prefix("https://www.youtube.com/embed/")?;
    Some(format!("https://www.youtube-nocookie.com/embed/{rest}"))
}

fn is_blocked_embed_html(html: &str) -> bool {
    if let Some(status) = extract_preview_playability(html) {
        let error_code = status["errorCode"].as_str().unwrap_or_default();
        if error_code == "PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED" {
            return true;
        }
        if status["status"].as_str() == Some("UNPLAYABLE") {
            let desc = status["errorScreen"]["playerInterstitialRenderer"]["content"]["interstitialViewModel"]
                ["description"]["content"]
                .as_str()
                .unwrap_or_default();
            if desc.contains("feature=emb_err_woyt") {
                return true;
            }
        }
    }
    if html.contains("PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED") {
        return true;
    }
    let has_unplayable = html.contains("\"UNPLAYABLE\"") || html.contains("\\\"UNPLAYABLE\\\"");
    let has_woyt = html.contains("feature=emb_err_woyt")
        || html.contains("feature\\u003demb_err_woyt")
        || html.contains("feature\\\\u003demb_err_woyt");
    has_unplayable && has_woyt
}

fn extract_preview_playability(html: &str) -> Option<Value> {
    let marker = "\"embedded_player_response\":\"";
    let start = html.find(marker)? + marker.len();
    let bytes = html.as_bytes();
    let mut i = start;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            let quoted = &html[start - 1..=i];
            let unescaped: String = serde_json::from_str(quoted).ok()?;
            let inner: Value = serde_json::from_str(&unescaped).ok()?;
            return Some(inner["previewPlayabilityStatus"].clone());
        }
        i += 1;
    }
    None
}

/// Clones CDP response headers for `Fetch.fulfillRequest`, dropping stale compression/length headers
/// and appending the exact decoded byte length.
pub fn rewrite_response_headers(raw_headers: &[Value], body_len: usize) -> Vec<CdpHeader> {
    let mut out = Vec::with_capacity(raw_headers.len() + 1);
    for entry in raw_headers {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        let Some(value) = entry["value"].as_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "content-encoding" | "content-length" | "transfer-encoding"
        ) {
            continue;
        }
        out.push(CdpHeader {
            name: name.to_owned(),
            value: value.to_owned(),
        });
    }
    out.push(CdpHeader {
        name: "Content-Length".to_owned(),
        value: body_len.to_string(),
    });
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            vals.push(0u8);
            continue;
        }
        if pad > 0 {
            return None;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) || pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for (i, chunk) in vals.as_chunks::<4>().0.iter().enumerate() {
        let n = (u32::from(chunk[0]) << 18)
            | (u32::from(chunk[1]) << 12)
            | (u32::from(chunk[2]) << 6)
            | u32::from(chunk[3]);
        out.push(((n >> 16) & 0xff) as u8);
        let is_last = (i + 1) * 4 == vals.len();
        if !is_last || pad < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !is_last || pad == 0 {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strip_player_ads_removes_only_ad_keys_when_present() {
        let with_ads = br#"{"videoDetails":{"videoId":"abc"},"adPlacements":[1],"playerAds":[2],"adSlots":[3]}"#;
        let stripped = strip_player_ads(with_ads).expect("ads removed");
        let parsed: Value = serde_json::from_slice(&stripped).expect("valid json");
        assert_eq!(parsed["videoDetails"]["videoId"], "abc");
        assert!(parsed.get("adPlacements").is_none());
        assert!(parsed.get("playerAds").is_none());
        assert!(parsed.get("adSlots").is_none());

        let clean = br#"{"videoDetails":{"videoId":"abc"}}"#;
        assert!(strip_player_ads(clean).is_none());
    }

    #[test]
    fn blocked_embed_detection_switches_host_and_keeps_query() {
        let inner = json!({
            "previewPlayabilityStatus": {
                "status": "UNPLAYABLE",
                "errorCode": "PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED"
            }
        });
        let html = format!(
            "<html><script>ytcfg.set({{\"PLAYER_VARS\":{{\"embedded_player_response\":{}}}}});</script></html>",
            serde_json::to_string(&inner.to_string()).unwrap()
        );
        assert_eq!(
            blocked_embed_nocookie_url(
                "https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1&pageType=2",
                html.as_bytes()
            ),
            Some(
                "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&pageType=2"
                    .to_owned()
            )
        );

        let woyt_inner = json!({
            "previewPlayabilityStatus": {
                "status": "UNPLAYABLE",
                "errorScreen": {
                    "playerInterstitialRenderer": {
                        "content": {
                            "interstitialViewModel": {
                                "description": {
                                    "content": "Watch on YouTube https://www.youtube.com/watch?v=x&feature=emb_err_woyt"
                                }
                            }
                        }
                    }
                }
            }
        });
        let woyt_html = format!(
            "<html><script>ytcfg.set({{\"PLAYER_VARS\":{{\"embedded_player_response\":{}}}}});</script></html>",
            serde_json::to_string(&woyt_inner.to_string()).unwrap()
        );
        assert!(
            blocked_embed_nocookie_url(
                "https://www.youtube.com/embed/abcdefghijk",
                woyt_html.as_bytes()
            )
            .is_some()
        );

        assert!(
            blocked_embed_nocookie_url(
                "https://www.youtube-nocookie.com/embed/abcdefghijk",
                woyt_html.as_bytes()
            )
            .is_none()
        );
        assert!(
            blocked_embed_nocookie_url(
                "https://www.youtube.com/embed/abcdefghijk",
                b"<html><script>ok</script></html>"
            )
            .is_none()
        );
    }

    #[test]
    fn embed_url_maps_every_youtube_form() {
        let id = "dQw4w9WgXcQ";
        let want = format!("https://www.youtube.com/embed/{id}");
        for url in [
            format!("https://www.youtube.com/watch?v={id}"),
            format!("https://youtube.com/watch?feature=share&v={id}"),
            format!("https://m.youtube.com/watch?v={id}&list=x"),
            format!("https://music.youtube.com/watch?v={id}"),
            format!("https://www.youtube.com/shorts/{id}"),
            format!("https://www.youtube.com/shorts/{id}?feature=share"),
            format!("https://www.youtube.com/live/{id}"),
            format!("https://youtu.be/{id}"),
            format!("https://youtu.be/{id}?si=abc"),
        ] {
            assert_eq!(embed_url(&url).as_deref(), Some(want.as_str()), "{url}");
        }
        let nocookie = format!("https://www.youtube-nocookie.com/embed/{id}");
        assert_eq!(embed_url(&nocookie).as_deref(), Some(nocookie.as_str()));
        let kept = format!("https://www.youtube.com/embed/{id}?feature=oembed");
        assert_eq!(embed_url(&kept).as_deref(), Some(kept.as_str()));
    }

    #[test]
    fn embed_url_carries_the_start_time() {
        let base = "https://www.youtube.com/embed/dQw4w9WgXcQ";
        for (url, start) in [
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=90", "90"),
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=90s", "90"),
            ("https://youtu.be/dQw4w9WgXcQ?t=1m30s", "90"),
            ("https://youtu.be/dQw4w9WgXcQ?t=1h2m3s", "3723"),
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&start=42", "42"),
            ("https://www.youtube.com/shorts/dQw4w9WgXcQ?t=5#x", "5"),
        ] {
            assert_eq!(embed_url(url), Some(format!("{base}?start={start}")), "{url}");
        }
        assert_eq!(
            embed_url("https://youtu.be/dQw4w9WgXcQ?t=0").as_deref(),
            Some(base)
        );
        assert_eq!(embed_url("https://youtu.be/dQw4w9WgXcQ?t=zz").as_deref(), Some(base));
    }

    #[test]
    fn embed_url_refuses_other_addresses() {
        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/channel/UC123",
            "https://www.youtube.com/shorts/",
            "https://evil.example/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com.evil.example/shorts/dQw4w9WgXcQ",
            "https://user@www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://www.youtube.com/shorts/a%2Fb",
            "javascript:alert(1)",
        ] {
            assert_eq!(embed_url(url), None, "{url}");
        }
    }

    #[test]
    fn base64_and_headers_round_trip() {
        let raw = b"{\"streamingData\":{\"formats\":[]}}!";
        let enc = base64_encode(raw);
        assert_eq!(base64_decode(&enc).as_deref(), Some(raw.as_slice()));

        let hdrs = rewrite_response_headers(
            &[
                json!({"name": "Content-Type", "value": "application/json"}),
                json!({"name": "Content-Encoding", "value": "br"}),
                json!({"name": "Content-Length", "value": "999"}),
                json!({"name": "Transfer-Encoding", "value": "chunked"}),
            ],
            raw.len(),
        );
        assert_eq!(hdrs.len(), 2);
        assert_eq!(hdrs[0].name, "Content-Type");
        assert_eq!(hdrs[1].name, "Content-Length");
        assert_eq!(hdrs[1].value, raw.len().to_string());
    }

    #[test]
    fn webkit_script_matches_policy_flags() {
        assert!(webkit_script(YoutubeEmbedPolicy::default()).is_none());

        let blocked_only = webkit_script(YoutubeEmbedPolicy {
            fix_blocked_embeds: true,
            block_ads: false,
        })
        .expect("blocked-embed script");
        assert!(blocked_only.contains("if(true&&h==='www.youtube.com'"));
        assert!(blocked_only.contains("if(false){"));
        assert!(blocked_only.contains("www.youtube-nocookie.com"));

        let ads_only = webkit_script(YoutubeEmbedPolicy {
            fix_blocked_embeds: false,
            block_ads: true,
        })
        .expect("ad-block script");
        assert!(ads_only.contains("if(false&&h==='www.youtube.com'"));
        assert!(ads_only.contains("if(true){"));
        assert!(ads_only.contains("/youtubei/v1/player"));
    }
}
