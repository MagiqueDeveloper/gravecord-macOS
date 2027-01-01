//! The web content host. GPUI cannot run web content, and Embedded Activities are third-party pages that speak to the
//! client through the Embedded App SDK. This crate holds the two halves of that:
//!
//! * [`WebHost`]: a system webview (WebView2 on Windows, WKWebView on macOS) showing a relay page that frames the
//!   activity and forwards `postMessage` traffic to Rust over wry's IPC. The
//!   relay page is the only JS of the product ([`RELAY_PAGE`]).
//! * [`sdk::Bridge`]: the host side of the SDK's wire protocol (handshake, READY, commands, errors), in plain Rust with
//!   no webview, so it is tested without one.
//!
//! The compositing rule (Appendix C spike 5): the child surface paints above GPUI, so the app hides it while one of
//! its own overlays (a menu, a modal, a tooltip) is open and shows it again afterwards. The surface is cut to the
//! visible part of its box and follows the app window by itself ([`surface`]).

#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

pub mod browser;
#[cfg(target_os = "macos")]
mod macos;
pub mod sdk;
pub mod surface;
pub mod youtube;
mod youtube_frame;
pub mod youtube_player;

pub use browser::BrowserCaptcha;
pub use surface::{Area, Layout, Placement, Px, layout};
pub use youtube::YoutubeEmbedPolicy;

use raw_window_handle::HasWindowHandle;
#[cfg(not(target_os = "macos"))]
use raw_window_handle::RawWindowHandle;
#[cfg(windows)]
use raw_window_handle::{HandleError, WindowHandle};
use serde_json::{Value, json};
#[cfg(windows)]
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(windows)]
use wry::dpi::{PhysicalPosition, PhysicalSize};
#[cfg(windows)]
use wry::{Rect, WebContext, WebView, WebViewBuilder};

/// The relay page: frames the activity with the attributes the official client gives its iframe (358415 `em`) and
/// passes messages both ways. Nothing else runs here; every decision is made in Rust.
///
/// `--bars` goes to 1 in 200ms while the frame has the class `bars` ([`WebHost::fade_edges`]): the upper and the lower
/// edge of a `masked` frame turn see-through by that much, and its middle stays as it is.
pub const RELAY_PAGE: &str = r#"<!doctype html>
<meta charset="utf-8">
<link rel="icon" href="data:,">
<style>html,body,iframe{margin:0;border:0;width:100%;height:100%;background:transparent;overflow:hidden}iframe{color-scheme:dark}
@property --bars{syntax:'<number>';inherits:false;initial-value:0}
iframe{transition:--bars .2s ease-in-out}
iframe.bars{--bars:1}
iframe.masked{mask-composite:intersect;mask-image:linear-gradient(to bottom,rgb(0 0 0/calc(1 - .95*var(--bars))),rgb(0 0 0/calc(1 - .92*var(--bars))) min(16px,14%),rgb(0 0 0/calc(1 - .82*var(--bars))) min(32px,28%),rgb(0 0 0/calc(1 - .5*var(--bars))) min(48px,35%),rgb(0 0 0/calc(1 - .2*var(--bars))) min(60px,42%),#000 min(72px,48%)),linear-gradient(to top,rgb(0 0 0/calc(1 - .95*var(--bars))),rgb(0 0 0/calc(1 - .92*var(--bars))) min(16px,14%),rgb(0 0 0/calc(1 - .82*var(--bars))) min(32px,28%),rgb(0 0 0/calc(1 - .5*var(--bars))) min(48px,35%),rgb(0 0 0/calc(1 - .2*var(--bars))) min(60px,42%),#000 min(72px,48%))}</style>
<iframe id="frame" sandbox="allow-pointer-lock allow-scripts allow-same-origin allow-forms" allow="autoplay; encrypted-media" referrerpolicy="origin"></iframe>"#;

/// The relay's script, installed as the page's initialization script (it runs in the top relay frame only, before
/// any page script, and again after each navigation of the top frame).
pub const RELAY_SCRIPT: &str = r#"(function(){
if(window!==window.top)return;
if(window.relay)return;
const ipc=m=>(window.chrome?.webview||window.ipc).postMessage(JSON.stringify(m));
let fr=null;
const start=()=>{
fr=document.getElementById('frame');
if(!fr)return;
fr.addEventListener('load',()=>ipc({t:'load'}));
ipc({t:'ready'});
};
window.addEventListener('message',e=>{if(fr&&e.source===fr.contentWindow)ipc({t:'msg',origin:e.origin,data:e.data})});
window.relay={open:s=>{fr.src=s},post:(d,o)=>{if(fr&&fr.contentWindow)fr.contentWindow.postMessage(d,o)},close:()=>{if(fr)fr.src='about:blank'}};
if(document.getElementById('frame'))start();else document.addEventListener('DOMContentLoaded',start);
})();"#;

/// Runs in every frame of an activity before anything of the page does. The mouse's back and forward buttons are the
/// app's: the page does not get them and does not walk through its own history, which Chromium does on a release nobody
/// cancelled. A press goes to the relay page as a message under `__KEY__`, a name the page does not know, and from there
/// to Rust ([`HostEvent::History`]); it does not reach the activity's own messages.
///
/// A page that holds the pointer (pointer lock) aims with the mouse: it keeps the two buttons, still without history.
#[cfg(any(windows, test))]
const BUTTONS_SCRIPT: &str = r#"(function(){
const key='__KEY__',top=window.top,on=window.addEventListener.bind(window);
if(window===top)on('message',e=>{
const button=e.data&&e.data[key];
if(button!==3&&button!==4)return;
e.stopImmediatePropagation();
window.chrome.webview.postMessage(JSON.stringify({t:'button',button}));
});
const send=top.postMessage.bind(top);
for(const kind of ['pointerdown','pointerup','mousedown','mouseup','auxclick'])on(kind,e=>{
if(!e.isTrusted||e.button!==3&&e.button!==4)return;
if(!kind.startsWith('pointer'))e.preventDefault();
if(document.pointerLockElement)return;
e.stopImmediatePropagation();
if(kind==='mousedown')send({[key]:e.button},'https://discord.com');
},true);
})();"#;

/// [`BUTTONS_SCRIPT`] under a name of its own for each page.
#[cfg(any(windows, test))]
fn buttons_script() -> String {
    BUTTONS_SCRIPT.replace("__KEY__", &format!("{:032x}", rand::random::<u128>()))
}

/// The buttons as the DOM numbers them (`MouseEvent.button`).
#[cfg(any(windows, test))]
fn history_button(button: &Value) -> Option<HostEvent> {
    match button.as_u64()? {
        3 => Some(HostEvent::History { back: true }),
        4 => Some(HostEvent::History { back: false }),
        _ => None,
    }
}

/// The keyboard's own Back and Forward keys (`VK_BROWSER_BACK`, `VK_BROWSER_FORWARD`).
#[cfg(any(windows, test))]
fn history_key(vkey: u32) -> Option<HostEvent> {
    match vkey {
        0xa6 => Some(HostEvent::History { back: true }),
        0xa7 => Some(HostEvent::History { back: false }),
        _ => None,
    }
}

fn corners_script(upper: f32, lower: f32) -> String {
    format!(
        "document.getElementById('frame').style.borderRadius='{upper}px {upper}px {lower}px {lower}px'"
    )
}

/// The mask is on the frame only while the edges are see-through or on the way there: a page that shows whole is drawn
/// without one.
fn edges_script(faded: bool) -> String {
    if faded {
        "(f=>{f.ontransitionend=null;f.classList.add('masked','bars')})(document.getElementById('frame'))"
    } else {
        "(f=>{f.ontransitionend=()=>f.classList.remove('masked');f.classList.remove('bars')})(document.getElementById('frame'))"
    }
    .to_owned()
}

/// The frame attributes the official client gives a provider's player (`Z` of module 265705, `PE` of module 693942),
/// with fullscreen allowed as its `allowFullScreen` default does. `referrerpolicy` is the browser default the official
/// iframe runs under: the request for the player carries the framing page's origin as its `Referer`, which is how
/// YouTube identifies the embedder (without it the player stops with error 153).
const PLAYER_FRAME_ATTRIBUTES: &str = r#"sandbox="allow-forms allow-modals allow-popups allow-popups-to-escape-sandbox allow-same-origin allow-scripts allow-fullscreen" allow="autoplay; fullscreen" allowfullscreen referrerpolicy="strict-origin-when-cross-origin""#;

/// The page a provider's player is framed in, as the official list frames it: a document of `discord.com` holding one
/// iframe, so the player's request names `https://discord.com/` as its referrer and its parent is `discord.com`. No
/// script of its own; `src` is escaped for the attribute.
pub fn player_page(src: &str) -> String {
    framed_page(src, "", "")
}

/// [`player_page`] with the id [`RELAY_SCRIPT`] looks for, so messages pass both ways between the player and Rust.
/// `corners` rounds the player's upper corners, in CSS pixels, while it is no taller than a card in the chat.
pub fn relayed_player_page(src: &str, corners: f32) -> String {
    let corners = format!(
        "@media(max-height:480px){{iframe{{border-radius:{corners}px {corners}px 0 0}}}}"
    );
    framed_page(src, "id=\"frame\" ", &corners)
}

fn framed_page(src: &str, id: &str, style: &str) -> String {
    let mut escaped = String::with_capacity(src.len());
    for c in src.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '"' => escaped.push_str("&quot;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            c => escaped.push(c),
        }
    }
    format!(
        "<!doctype html>
<meta charset=\"utf-8\">
<link rel=\"icon\" href=\"data:,\">
<style>html,body,iframe{{margin:0;border:0;width:100%;height:100%;background:transparent;overflow:hidden}}{style}</style>
<iframe {id}src=\"{escaped}\" {PLAYER_FRAME_ATTRIBUTES}></iframe>"
    )
}

/// Ensures top-level embedded player documents (e.g. Spotify's 12px rounded card) keep a
/// transparent canvas backdrop instead of inheriting an opaque white user-agent background.
const TRANSPARENT_STYLE_SCRIPT: &str = r#"(function(){
const apply=()=>{
  if(!document.getElementById('gc-transparent-bg')){
    const s=document.createElement('style');
    s.id='gc-transparent-bg';
    s.textContent='html,body{background:transparent!important;background-color:transparent!important;color-scheme:dark;}';
    (document.head||document.documentElement).appendChild(s);
  }
};
if(document.documentElement)apply();
document.addEventListener('DOMContentLoaded',apply);
})();"#;

/// The origin the captcha page reports its messages under, in place of a framed page's origin.
pub const CAPTCHA_ORIGIN: &str = "gravecord-captcha";

/// The hostname the browser page tells hCaptcha it stands for (`host=` of its script): the official page's own
/// hostname, which is what hCaptcha checks the sitekey against. The page in the app needs none: it is served at
/// discord.com ([`CAPTCHA_URL`]), and loads hCaptcha as the official client's component does, with no `host`.
pub const CAPTCHA_HOST: &str = "discord.com";

/// The captcha page: renders hCaptcha's own widget (its script, loaded from hCaptcha) for the sitekey the server sent,
/// and reports the result to Rust over the same IPC the relay uses. The page decides nothing and solves nothing: the
/// token comes from a person completing the widget. `__SITEKEY__` and `__RQDATA__` are JSON strings
/// ([`captcha_page`]); a script that throws or fails to load reports an error instead of leaving the slot empty. The
/// page is transparent: the dialog shows through round the widget. No
/// global may be named `ipc`: wry defines `window.ipc` as a fixed property before any page script, and a top-level
/// `const ipc` beside it is a SyntaxError that stops the whole script. The
/// `rendered` is reported only
/// once hCaptcha's frame is in the page: a sitekey it refuses can leave the slot empty without any error callback.
/// `challenge` says when hCaptcha's challenge opens and closes: the app then spreads the surface over the window and
/// calls `slotAt(x, y)` with the slot's place in it, so the checkbox stays in its slot, the window is dimmed as under
/// hCaptcha's own overlay, and the page keeps the challenge's box centred whatever position hCaptcha gives it;
/// `slotAt()` puts the page back in the slot.
const CAPTCHA_TEMPLATE: &str = r#"<!doctype html>
<meta charset="utf-8">
<style>html,body{margin:0;width:100%;height:100%;background:transparent;overflow:hidden;color-scheme:dark}#c{display:flex;justify-content:center}body.open{background:rgba(0,0,0,.5)}body.open #c{position:absolute;justify-content:flex-start}</style>
<div id="c"></div>
<script>
const tell=m=>(window.chrome?.webview||window.ipc).postMessage(JSON.stringify({t:'msg',origin:'gravecord-captcha',data:m}));
window.addEventListener('error',e=>tell({error:String(e.message||'error')}));
tell({loaded:true});
const centre=()=>{for(const f of document.querySelectorAll('iframe[src*="frame=challenge"]')){let box=f;while(box.parentElement&&box.parentElement!==document.body)box=box.parentElement;for(const [k,v] of [['position','fixed'],['left','50%'],['top','50%'],['transform','translate(-50%,-50%)']])if(box.style.getPropertyValue(k)!==v||box.style.getPropertyPriority(k)!=='important')box.style.setProperty(k,v,'important')}};
window.slotAt=(x,y)=>{const c=document.getElementById('c');document.body.classList.toggle('open',x!=null);c.style.left=x==null?'':x+'px';c.style.top=y==null?'':y+'px'};
window.captchaReady=function(){
try{
const rq=__RQDATA__;
const invisible=__INVISIBLE__;
let id=null;
const apply=()=>{if(id==null)return;if(rq)hcaptcha.setData(id,{rqdata:rq});if(invisible)hcaptcha.execute(id)};
const passing=new Set(['challenge-closed','challenge-expired','challenge-error','rate-limited','network-error']);
id=hcaptcha.render('c',{sitekey:__SITEKEY__,theme:'dark',size:invisible?'invisible':'normal',
callback:t=>tell({token:t,length:t.length}),
'open-callback':()=>tell({challenge:true}),
'close-callback':()=>{tell({challenge:false});apply()},
'chalexpired-callback':()=>{tell({challenge:false});apply()},
'expired-callback':()=>{tell({expired:true});apply()},
'error-callback':e=>{apply();if(passing.has(String(e)))tell({challenge:false,note:String(e)});else tell({error:String(e)})}});
apply();
window.captchaId=id;
new MutationObserver(centre).observe(document.body,{childList:true,subtree:true,attributes:true,attributeFilter:['style']});
let waited=0;
const shown=()=>{if(invisible||document.querySelector('#c iframe'))return tell({rendered:true});waited+=250;if(waited>=20000)return tell({error:'no-frame'});setTimeout(shown,250)};
shown();
}catch(e){tell({error:String(e)})}
};
</script>
<script src="https://js.hcaptcha.com/1/api.js?render=explicit&onload=captchaReady&recaptchacompat=off" async defer onload="tell({script:true})" onerror="tell({error:'script'})"></script>"#;

/// An opaque colour for a page's background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`.
    pub fn css(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// A value as a JavaScript string literal that cannot end the string or the script element.
pub(crate) fn js_string(text: &str) -> String {
    json!(text).to_string().replace("</", "<\\/")
}

/// The captcha page for one challenge. The values are put in as JSON strings, so nothing the server sends can end the
/// string or the script.
pub fn captcha_page(sitekey: &str, rqdata: Option<&str>, invisible: bool) -> String {
    CAPTCHA_TEMPLATE
        .replace("__INVISIBLE__", if invisible { "true" } else { "false" })
        .replace("__SITEKEY__", &js_string(sitekey))
        .replace("__RQDATA__", &rqdata.map_or("null".to_owned(), js_string))
}

/// Where Microsoft offers the WebView2 Runtime, for a system without it.
pub const WEBVIEW2_DOWNLOAD: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

/// Whether this system has a webview runtime a surface can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Runtime {
    /// Installed (or named by `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER`), with its version.
    Installed(String),
    /// None was found: nothing can host a web page until one is installed.
    Missing,
}

/// Looks for the system webview runtime. Cheap; safe on any thread.
pub fn runtime() -> Runtime {
    #[cfg(windows)]
    {
        match wry::webview_version() {
            Ok(version) if !version.trim().is_empty() => Runtime::Installed(version),
            _ => Runtime::Missing,
        }
    }
    #[cfg(target_os = "macos")]
    {
        Runtime::Installed(wry::webview_version().unwrap_or_else(|_| "WKWebView".to_owned()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Runtime::Missing
    }
}

/// A captcha token as the debug log shows it: its length and its first and last six characters, enough to tell two
/// tokens apart and to see one arrive whole, never enough to use it.
pub fn token_print(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    let head: String = chars.iter().take(6).collect();
    let tail: String = chars[chars.len().saturating_sub(6)..].iter().collect();
    format!("{} chars, {head}...{tail}", chars.len())
}

/// What the captcha page said, from a [`HostEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptchaEvent {
    /// hCaptcha's script arrived.
    ScriptLoaded,
    /// The image challenge opened (true) or closed (false): it needs far more room than the checkbox.
    Challenge(bool),
    /// The widget is on screen.
    Rendered,
    /// A person solved it: the response token (`captcha_key`).
    Solved(String),
    Expired,
    /// The widget or its script failed.
    Failed,
}

/// Reads a captcha page's message. Only messages under [`CAPTCHA_ORIGIN`] count: nothing a framed page posts can pass
/// for a solution.
pub fn captcha_event(event: &HostEvent) -> Option<CaptchaEvent> {
    let HostEvent::Message { origin, data } = event else {
        return None;
    };
    if origin != CAPTCHA_ORIGIN {
        return None;
    }
    if let Some(token) = data["token"].as_str().filter(|token| !token.is_empty()) {
        return Some(CaptchaEvent::Solved(token.to_owned()));
    }
    if data["expired"].as_bool() == Some(true) {
        return Some(CaptchaEvent::Expired);
    }
    if data["rendered"].as_bool() == Some(true) {
        return Some(CaptchaEvent::Rendered);
    }
    if let Some(open) = data["challenge"].as_bool() {
        return Some(CaptchaEvent::Challenge(open));
    }
    if data["script"].as_bool() == Some(true) {
        return Some(CaptchaEvent::ScriptLoaded);
    }
    data.get("error").map(|_| CaptchaEvent::Failed)
}

/// What the surface shows first: a page of its own, or a web address loaded as the top page (a provider's player),
/// with the `Referer` the official client's frame would send.
enum Page {
    /// The Embedded Activity relay page, served at [`ACTIVITY_RELAY_URL`] so its top-frame origin is `discord.com`.
    ActivityRelay {
        html: String,
        youtube: YoutubeEmbedPolicy,
        /// The keys the page never gets: the app does ([`HostEvent::Shortcut`]).
        shortcut: fn(&KeyPress) -> bool,
    },
    /// The captcha page, served at [`CAPTCHA_URL`] so its origin is discord.com, with the user agent of the client
    /// that sends the token back.
    Captcha {
        html: String,
        user_agent: Option<String>,
    },
    /// A page loaded from its address as it is, nothing injected but the IPC bridge every view has.
    Site(String),
    /// A provider's player inside a `discord.com` frame page ([`player_page`], served at [`PLAYER_URL`], or at
    /// [`UNBLOCKED_PLAYER_URL`] with `youtube.fix_blocked_embeds`).
    Framed {
        html: String,
        youtube: YoutubeEmbedPolicy,
        /// Nothing the page plays is heard, whatever volume it sets.
        silent: bool,
        /// The page goes on drawing while a layer of the app is over it: Chromium pauses a muted video in a hidden page.
        draws_covered: bool,
        /// Runs in every frame before anything of the page does ([`youtube_frame`]).
        script: Option<String>,
    },
    Url {
        url: String,
        referer: Option<String>,
        youtube: YoutubeEmbedPolicy,
    },
}

impl Page {
    /// The colour an opaque page paints under everything. An opaque surface is an ordinary window that WebView2 may
    /// draw into in any way, its software output included; a transparent one has no redirection surface and shows
    /// only what WebView2 composites through DirectComposition.
    fn opaque(&self) -> Option<Rgb> {
        match self {
            Self::ActivityRelay { .. }
            | Self::Captcha { .. }
            | Self::Site(_)
            | Self::Framed { .. }
            | Self::Url { .. } => None,
        }
    }
}

/// Reads the page's state for the debug log; names and counts only, never content.
#[cfg(windows)]
const PROBE_SCRIPT: &str = "JSON.stringify({bridge:typeof (window.chrome&&window.chrome.webview&&window.chrome.webview.postMessage),hcaptcha:typeof window.hcaptcha,ready:document.readyState,frames:document.getElementsByTagName('iframe').length,origin:location.origin,webdriver:navigator.webdriver,agent:navigator.userAgent,brands:(navigator.userAgentData&&navigator.userAgentData.brands||[]).map(b=>b.brand+' '+b.version),plugins:navigator.plugins.length,languages:navigator.languages,chrome:Object.keys(window.chrome||{}),scripts:[...document.scripts].map(s=>s.src?new URL(s.src).host:'inline'),loads:performance.getEntriesByType('resource').map(e=>new URL(e.name).host+' '+Math.round(e.duration)+'ms '+e.responseStatus)})";

/// Where the activity relay page is served: a path of `discord.com` answered locally so the Embedded App SDK
/// accepts its parent origin in `ALLOWED_ORIGINS` and CSP `frame-ancestors` checks pass.
pub const ACTIVITY_RELAY_URL: &str = "https://discord.com/__gravecord/activity";

/// Where the captcha page is served: a path of discord.com that answers nothing there, answered by the view itself
/// and never sent to the network. The page's origin is the official login page's own, so the token hCaptcha issues is
/// bound to the host Discord expects.
pub const CAPTCHA_URL: &str = "https://discord.com/__gravecord/captcha";

/// Where a provider player's frame page is served: a path of discord.com answered by the view itself ([`player_page`]).
pub const PLAYER_URL: &str = "https://discord.com/__gravecord/player";

/// The same page where YouTube also plays the videos their owners keep from Discord: it refuses those to a page of
/// `discord.com`, on either of its sites, and not to one of `media.discordapp.com`.
pub const UNBLOCKED_PLAYER_URL: &str = "https://media.discordapp.com/__gravecord/player";

/// Where the player's frame page is served under `policy`.
#[cfg(any(windows, target_os = "macos", test))]
fn player_url(policy: YoutubeEmbedPolicy) -> &'static str {
    if policy.fix_blocked_embeds {
        UNBLOCKED_PLAYER_URL
    } else {
        PLAYER_URL
    }
}

/// The origin of the player's frame page under `policy`. YouTube's player posts its messages to the one its address
/// names, and to no other.
pub fn player_origin(policy: YoutubeEmbedPolicy) -> &'static str {
    if policy.fix_blocked_embeds {
        "https://media.discordapp.com"
    } else {
        "https://discord.com"
    }
}

/// Answers `target_url` with `html` in `view` and opens it. Only that exact address (`GET`) is answered locally;
/// every other request to `discord.com` goes to the network as usual.
#[cfg(windows)]
fn serve_discord_html(
    view: &WebView,
    target_url: &str,
    html: String,
    label: &'static str,
    navigate: bool,
) -> windows::core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
    use webview2_com::WebResourceRequestedEventHandler;
    use windows::Win32::System::Com::STREAM_SEEK_SET;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use windows::core::{HSTRING, PWSTR};
    use wry::WebViewExtWindows;
    let core = view.webview();
    let environment = view.environment();
    let html = html.into_bytes();
    let match_url = target_url.to_owned();
    // SAFETY: COM calls on the thread that made the view; every pointer outlives its call.
    unsafe {
        core.AddWebResourceRequestedFilter(
            &HSTRING::from(format!("{target_url}*")),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let request = args.Request()?;
            let mut uri = PWSTR::null();
            request.Uri(&mut uri)?;
            let uri = webview2_com::take_pwstr(uri);
            let mut method = PWSTR::null();
            request.Method(&mut method)?;
            let method = webview2_com::take_pwstr(method);
            if uri != match_url || method != "GET" {
                return Ok(());
            }
            let stream = CreateStreamOnHGlobal(Default::default(), true)?;
            stream
                .Write(html.as_ptr().cast(), html.len() as u32, None)
                .ok()?;
            stream.Seek(0, STREAM_SEEK_SET, None)?;
            let response = environment.CreateWebResourceResponse(
                &stream,
                200,
                &HSTRING::from("OK"),
                &HSTRING::from(
                    "Content-Type: text/html; charset=utf-8
Cache-Control: no-store",
                ),
            )?;
            args.SetResponse(&response)?;
            tracing::debug!("webhost: {label} page served");
            Ok(())
        }));
        let mut token = 0i64;
        core.add_WebResourceRequested(&handler, &mut token)?;
        if navigate {
            core.Navigate(&HSTRING::from(target_url))?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn call_cdp(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    session_id: &str,
    method: &str,
    params: &str,
    on_done: Box<dyn FnOnce(Result<String, ()>)>,
) {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_11;
    use windows::core::{HSTRING, Interface};

    let mut cb_slot = Some(on_done);
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, raw| {
        if let Some(cb) = cb_slot.take() {
            let res = if hr.is_ok() { Ok(raw) } else { Err(()) };
            cb(res);
        }
        Ok(())
    }));
    let method_h = HSTRING::from(method);
    let params_h = HSTRING::from(params);
    // SAFETY: called on the WebView2 UI thread.
    let res = unsafe {
        if session_id.is_empty() {
            core.CallDevToolsProtocolMethod(&method_h, &params_h, &handler)
        } else if let Ok(core11) = core.cast::<ICoreWebView2_11>() {
            core11.CallDevToolsProtocolMethodForSession(
                &HSTRING::from(session_id),
                &method_h,
                &params_h,
                &handler,
            )
        } else {
            return;
        }
    };
    if res.is_err() {
        tracing::debug!("webhost: cdp call {method} failed to dispatch");
    }
}

#[cfg(windows)]
fn continue_cdp_paused(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    session_id: &str,
    request_id: &str,
    has_error: bool,
) {
    let params = json!({ "requestId": request_id }).to_string();
    if has_error {
        call_cdp(
            core,
            session_id,
            "Fetch.continueRequest",
            &params,
            Box::new(|_| {}),
        );
        return;
    }
    let core_fb = core.clone();
    let sid_fb = session_id.to_owned();
    let params_fb = params.clone();
    call_cdp(
        core,
        session_id,
        "Fetch.continueResponse",
        &params,
        Box::new(move |res| {
            if res.is_err() {
                call_cdp(
                    &core_fb,
                    &sid_fb,
                    "Fetch.continueRequest",
                    &params_fb,
                    Box::new(|_| {}),
                );
            }
        }),
    );
}

#[cfg(windows)]
fn build_fetch_enable_params(policy: YoutubeEmbedPolicy) -> String {
    let mut patterns = Vec::new();
    if policy.fix_blocked_embeds {
        patterns.push(json!({
            "urlPattern": "https://www.youtube.com/embed/*",
            "requestStage": "Response"
        }));
    }
    if policy.block_ads {
        patterns.push(json!({
            "urlPattern": "https://www.youtube.com/youtubei/v1/player*",
            "requestStage": "Response"
        }));
        patterns.push(json!({
            "urlPattern": "https://www.youtube-nocookie.com/youtubei/v1/player*",
            "requestStage": "Response"
        }));
    }
    json!({ "patterns": patterns }).to_string()
}

#[cfg(windows)]
fn navigate_with_referer(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    env: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment,
    url: &str,
    referer: Option<&str>,
) -> windows::core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_2, ICoreWebView2Environment2,
    };
    use windows::core::{HSTRING, Interface};

    // SAFETY: COM calls on the WebView2 UI thread.
    unsafe {
        if let Some(ref_val) = referer
            && let (Ok(core2), Ok(env2)) = (
                core.cast::<ICoreWebView2_2>(),
                env.cast::<ICoreWebView2Environment2>(),
            )
        {
            let hdrs = format!("Referer: {ref_val}\r\n");
            let req = env2.CreateWebResourceRequest(
                &HSTRING::from(url),
                &HSTRING::from("GET"),
                None,
                &HSTRING::from(hdrs),
            )?;
            core2.NavigateWithWebResourceRequest(&req)?;
            return Ok(());
        }
        core.Navigate(&HSTRING::from(url))
    }
}

#[cfg(windows)]
fn install_youtube_cdp(
    view: &WebView,
    policy: YoutubeEmbedPolicy,
    initial_url: Option<(String, Option<String>)>,
    attach_frames: bool,
) -> windows::core::Result<()> {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;
    use webview2_com::DevToolsProtocolEventReceivedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DevToolsProtocolEventReceivedEventArgs2;
    use windows::core::{HSTRING, Interface, PWSTR};
    use wry::WebViewExtWindows;

    let core = view.webview();
    let env = view.environment();
    let fetch_params = build_fetch_enable_params(policy);
    let redirected: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));

    // SAFETY: COM event receivers are registered and invoked on the WebView2 UI thread.
    unsafe {
        let paused_rx =
            core.GetDevToolsProtocolEventReceiver(&HSTRING::from("Fetch.requestPaused"))?;
        let core_paused = core.clone();
        let redirected_paused = redirected.clone();
        let paused_handler =
            DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut json_raw = PWSTR::null();
                args.ParameterObjectAsJson(&mut json_raw)?;
                let params_str = webview2_com::take_pwstr(json_raw);
                let session_id = args
                    .cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>()
                    .ok()
                    .and_then(|a2| {
                        let mut sid = PWSTR::null();
                        a2.SessionId(&mut sid).ok()?;
                        Some(if sid.is_null() {
                            String::new()
                        } else {
                            webview2_com::take_pwstr(sid)
                        })
                    })
                    .unwrap_or_default();

                let Ok(params) = serde_json::from_str::<Value>(&params_str) else {
                    return Ok(());
                };
                let Some(request_id) = params["requestId"].as_str().map(str::to_owned) else {
                    return Ok(());
                };
                let req_url = params["request"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let status_code = params["responseStatusCode"].as_u64().unwrap_or(0) as u16;
                let has_err = params["responseErrorReason"].as_str().is_some();
                if has_err || status_code != 200 {
                    continue_cdp_paused(&core_paused, &session_id, &request_id, has_err);
                    return Ok(());
                }

                let is_embed = policy.fix_blocked_embeds
                    && req_url.starts_with("https://www.youtube.com/embed/");
                let is_player = policy.block_ads && req_url.contains("/youtubei/v1/player");
                if !is_embed && !is_player {
                    continue_cdp_paused(&core_paused, &session_id, &request_id, false);
                    return Ok(());
                }

                let raw_headers = params["responseHeaders"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let core_body = core_paused.clone();
                let sid_body = session_id.clone();
                let rid_body = request_id.clone();
                let redir_cb = redirected_paused.clone();
                let req_url_cb = req_url.clone();
                call_cdp(
                    &core_paused,
                    &session_id,
                    "Fetch.getResponseBody",
                    &json!({ "requestId": request_id }).to_string(),
                    Box::new(move |res| {
                        let Ok(resp_json) = res else {
                            continue_cdp_paused(&core_body, &sid_body, &rid_body, false);
                            return;
                        };
                        let Ok(body_val) = serde_json::from_str::<Value>(&resp_json) else {
                            continue_cdp_paused(&core_body, &sid_body, &rid_body, false);
                            return;
                        };
                        let Some(body_str) = body_val["body"].as_str() else {
                            continue_cdp_paused(&core_body, &sid_body, &rid_body, false);
                            return;
                        };
                        let decoded = if body_val["base64Encoded"].as_bool() == Some(true) {
                            let Some(bytes) = youtube::base64_decode(body_str) else {
                                continue_cdp_paused(&core_body, &sid_body, &rid_body, false);
                                return;
                            };
                            bytes
                        } else {
                            body_str.as_bytes().to_vec()
                        };

                        if is_embed
                            && let Some(nocookie) =
                                youtube::blocked_embed_nocookie_url(&req_url_cb, &decoded)
                        {
                            let fresh = redir_cb.borrow_mut().insert(nocookie.clone());
                            if fresh {
                                tracing::debug!(
                                    "webhost: youtube blocked embed redirected natively"
                                );
                                let fulfill = json!({
                                    "requestId": rid_body,
                                    "responseCode": 302,
                                    "responseHeaders": [{ "name": "Location", "value": nocookie }],
                                })
                                .to_string();
                                let core_f = core_body.clone();
                                let sid_f = sid_body.clone();
                                let rid_f = rid_body.clone();
                                call_cdp(
                                    &core_body,
                                    &sid_body,
                                    "Fetch.fulfillRequest",
                                    &fulfill,
                                    Box::new(move |fres| {
                                        if fres.is_err() {
                                            continue_cdp_paused(&core_f, &sid_f, &rid_f, false);
                                        }
                                    }),
                                );
                                return;
                            }
                        }

                        if is_player && let Some(cleaned) = youtube::strip_player_ads(&decoded) {
                            tracing::debug!("webhost: youtube player ads stripped natively");
                            let headers =
                                youtube::rewrite_response_headers(&raw_headers, cleaned.len());
                            let fulfill = json!({
                                "requestId": rid_body,
                                "responseCode": status_code,
                                "responseHeaders": headers,
                                "body": youtube::base64_encode(&cleaned),
                            })
                            .to_string();
                            let core_f = core_body.clone();
                            let sid_f = sid_body.clone();
                            let rid_f = rid_body.clone();
                            call_cdp(
                                &core_body,
                                &sid_body,
                                "Fetch.fulfillRequest",
                                &fulfill,
                                Box::new(move |fres| {
                                    if fres.is_err() {
                                        continue_cdp_paused(&core_f, &sid_f, &rid_f, false);
                                    }
                                }),
                            );
                            return;
                        }

                        continue_cdp_paused(&core_body, &sid_body, &rid_body, false);
                    }),
                );
                Ok(())
            }));
        let mut paused_tok = 0i64;
        paused_rx.add_DevToolsProtocolEventReceived(&paused_handler, &mut paused_tok)?;

        if attach_frames {
            let attach_rx =
                core.GetDevToolsProtocolEventReceiver(&HSTRING::from("Target.attachedToTarget"))?;
            let core_attach = core.clone();
            let fetch_sub = fetch_params.clone();
            let attach_handler =
                DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut json_raw = PWSTR::null();
                    args.ParameterObjectAsJson(&mut json_raw)?;
                    let params_str = webview2_com::take_pwstr(json_raw);
                    let Ok(params) = serde_json::from_str::<Value>(&params_str) else {
                        return Ok(());
                    };
                    let sid = params["sessionId"].as_str().unwrap_or_default().to_owned();
                    let waiting = params["waitingForDebugger"].as_bool() == Some(true);
                    let ttype = params["targetInfo"]["type"].as_str().unwrap_or_default();
                    if sid.is_empty() {
                        return Ok(());
                    }
                    let core_resume = core_attach.clone();
                    let sid_resume = sid.clone();
                    if ttype == "iframe" || ttype == "page" {
                        call_cdp(
                            &core_attach,
                            &sid,
                            "Fetch.enable",
                            &fetch_sub,
                            Box::new(move |_| {
                                if waiting {
                                    call_cdp(
                                        &core_resume,
                                        &sid_resume,
                                        "Runtime.runIfWaitingForDebugger",
                                        "{}",
                                        Box::new(|_| {}),
                                    );
                                }
                            }),
                        );
                    } else if waiting {
                        call_cdp(
                            &core_attach,
                            &sid,
                            "Runtime.runIfWaitingForDebugger",
                            "{}",
                            Box::new(|_| {}),
                        );
                    }
                    Ok(())
                }));
            let mut attach_tok = 0i64;
            attach_rx.add_DevToolsProtocolEventReceived(&attach_handler, &mut attach_tok)?;
            call_cdp(
                &core,
                "",
                "Target.setAutoAttach",
                &json!({
                    "autoAttach": true,
                    "waitForDebuggerOnStart": true,
                    "flatten": true
                })
                .to_string(),
                Box::new(|_| {}),
            );
        }

        let core_nav = core.clone();
        call_cdp(
            &core,
            "",
            "Fetch.enable",
            &fetch_params,
            Box::new(move |_| {
                tracing::debug!("webhost: youtube cdp Fetch.enable ready");
                if let Some((url, referer)) = initial_url {
                    let _ = navigate_with_referer(&core_nav, &env, &url, referer.as_deref());
                }
            }),
        );
    }
    Ok(())
}

/// A key pressed in a page and the modifiers held with it. `key` has the names gpui gives keys: `up`, `pagedown`, `k`,
/// `]` (what the key types without Shift).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPress {
    pub platform: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

/// What the surface reports.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    /// The relay page is up and can open an activity.
    Ready,
    /// The framed page finished loading (the host answers with HELLO).
    Loaded,
    /// A message the framed page posted, with the origin the browser vouched for.
    Message { origin: String, data: Value },
    /// Escape was pressed in a provider's player, which has the keyboard after a click in it.
    Escape,
    /// A shortcut of the app was pressed in an activity's page. The page did not get it.
    Shortcut(KeyPress),
    /// Back or forward was asked for in an activity's page, with the mouse's button or the keyboard's key. The page did
    /// not get it.
    History { back: bool },
    /// The surface could not be made.
    Failed(String),
}

#[cfg(any(windows, target_os = "macos"))]
fn relay_event(body: &str) -> Option<HostEvent> {
    let message: Value = serde_json::from_str(body).ok()?;
    match message["t"].as_str()? {
        "ready" => Some(HostEvent::Ready),
        "load" => Some(HostEvent::Loaded),
        #[cfg(windows)]
        "button" => history_button(&message["button"]),
        "msg" => Some(HostEvent::Message {
            origin: message["origin"].as_str().unwrap_or_default().to_owned(),
            data: message["data"].clone(),
        }),
        _ => None,
    }
}

/// The newest picture a provider player took of its page (PNG), replaced by the next: [`WebHost::take_still`].
type StillSlot = Arc<Mutex<Option<Vec<u8>>>>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the window has no supported native handle")]
    NoHandle,
    #[cfg(target_os = "macos")]
    #[error("the web view could not start: {0}")]
    Setup(String),
}

/// What the owner can ask of the surface; run on the surface's own thread.
enum Command {
    Open(String),
    Post(String, String),
    Place(Placement),
    Visible(bool),
    /// Presses over the page go to the app's window under it, or to the page ([`WebHost::set_click_through`]).
    ClickThrough(bool),
    Close,
    /// Take one picture of the page ([`WebHost::capture`]).
    Still,
    /// Load the page again ([`WebHost::reload`]).
    Reload,
    /// Run a script in the page ([`WebHost::evaluate`]).
    Evaluate(String),
    /// Bring the window with this handle to the front ([`WebHost::bring_to_front`]).
    #[cfg(not(target_os = "macos"))]
    Front(isize),
    Shutdown,
}

/// The parent's `HWND`, passed to the surface's thread.
#[cfg(windows)]
struct Parent(NonZeroIsize);

#[cfg(windows)]
impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = raw_window_handle::Win32WindowHandle::new(self.0);
        // SAFETY: the handle names the app's main window, which outlives the surface (the owner drops it first).
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

/// Wakes the surface's thread when a command is sent, so a scroll moves the surface at once and the thread sleeps
/// otherwise.
struct Waker {
    #[cfg(windows)]
    event: windows::Win32::Foundation::HANDLE,
    #[cfg(target_os = "macos")]
    mac: Option<macos::Wake>,
}

// SAFETY: an event handle may be signalled from any thread.
#[cfg(windows)]
unsafe impl Send for Waker {}
// SAFETY: as above; `SetEvent` is thread safe.
#[cfg(windows)]
unsafe impl Sync for Waker {}

impl Waker {
    fn new() -> Self {
        Self {
            // SAFETY: an unnamed auto-reset event, closed in `drop`.
            #[cfg(windows)]
            event: unsafe {
                windows::Win32::System::Threading::CreateEventW(None, false, false, None)
            }
            .unwrap_or_default(),
            #[cfg(target_os = "macos")]
            mac: None,
        }
    }

    fn wake(&self) {
        #[cfg(windows)]
        if !self.event.is_invalid() {
            // SAFETY: the handle is this waker's own event, open until it drops.
            let _ = unsafe { windows::Win32::System::Threading::SetEvent(self.event) };
        }
        #[cfg(target_os = "macos")]
        if let Some(wake) = &self.mac {
            wake.schedule();
        }
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.event.is_invalid() {
            // SAFETY: the event was made by `new` and nothing uses it once the last owner drops.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.event) };
        }
    }
}

/// Sends placements to one surface from wherever its box is painted (a clone of the surface's command line).
#[derive(Clone)]
pub struct Placer {
    commands: Sender<Command>,
    waker: Arc<Waker>,
}

impl Placer {
    pub fn place(&self, placement: Placement) {
        let _ = self.commands.send(Command::Place(placement));
        self.waker.wake();
    }

    /// A placer with no surface behind it, and what it was sent: for tests of the code that places surfaces.
    pub fn recording() -> (Self, Recording) {
        let (commands, received) = channel();
        (
            Self {
                commands,
                waker: Arc::new(Waker::new()),
            },
            Recording(received),
        )
    }
}

/// What a [`Placer::recording`] was sent.
pub struct Recording(Receiver<Command>);

impl Recording {
    /// The placements sent since the last call.
    pub fn take(&self) -> Vec<Placement> {
        self.0
            .try_iter()
            .filter_map(|command| match command {
                Command::Place(placement) => Some(placement),
                _ => None,
            })
            .collect()
    }
}

/// What the surface's window last did, read back for the capture harness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    /// The native surface handle (0 before it exists).
    pub window: isize,
    /// Whether it is on screen.
    pub visible: bool,
    /// Its rectangle in device pixels, relative to the parent view on macOS.
    pub screen: Px,
    /// The web view's rectangle in it.
    pub view: Px,
}

/// Whether the window in front is a surface of this process. A click in a page activates its surface, so the app's own
/// window reads as inactive while the app is still the one in use. `None` while Windows has no window in front, which
/// it does for a moment between two.
#[cfg(windows)]
pub fn surface_in_front() -> Option<bool> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    };
    // SAFETY: reads which window is in front, its process and its class; the buffer outlives the call that fills it.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() {
            return None;
        }
        let mut process = 0;
        GetWindowThreadProcessId(front, Some(&mut process));
        let mut name = [0u16; 32];
        let length = GetClassNameW(front, &mut name).max(0) as usize;
        Some(
            process == std::process::id()
                && name[..length] == *Popup::class_name().as_wide(),
        )
    }
}

#[cfg(not(windows))]
pub fn surface_in_front() -> Option<bool> {
    Some(false)
}

/// A webview child surface. WebView2 uses a dedicated thread for its setup message pump. WKWebView stays on the
/// AppKit main thread and receives commands asynchronously there.
pub struct WebHost {
    commands: Sender<Command>,
    events: Receiver<HostEvent>,
    waker: Arc<Waker>,
    shown: Arc<Mutex<Shown>>,
    still: StillSlot,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
fn physical(rect: Px) -> Rect {
    Rect {
        position: PhysicalPosition::new(rect.left, rect.top).into(),
        size: PhysicalSize::new(rect.width().max(1) as u32, rect.height().max(1) as u32).into(),
    }
}

#[cfg(windows)]
fn pump() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
    };
    let mut message = MSG::default();
    // SAFETY: plain message loop calls on the thread that owns the window.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    true
}

/// Sleeps until a message arrives for the thread, a command is sent, or `timeout` passes.
#[cfg(windows)]
fn wait(waker: &Waker, timeout: Duration) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
    };
    let handles = [waker.event];
    let handles = (!waker.event.is_invalid()).then_some(&handles[..]);
    // SAFETY: waits on this waker's own event and the thread's queue.
    unsafe {
        MsgWaitForMultipleObjectsEx(
            handles,
            timeout.as_millis() as u32,
            QS_ALLINPUT,
            MWMO_INPUTAVAILABLE,
        );
    }
}

/// How often the surface checks its owner window without being told to: a net under the owner's own events.
#[cfg(windows)]
const RECHECK: Duration = Duration::from_millis(250);
/// How often a provider player on screen takes a picture of itself ([`WebHost::take_still`]).
pub const STILL_EVERY: Duration = Duration::from_secs(2);

/// The WebView2 browser process behind `view`, whose process tree plays its sound.
#[cfg(windows)]
fn browser_process(view: &WebView) -> Option<u32> {
    use wry::WebViewExtWindows;
    let mut pid = 0u32;
    // SAFETY: COM calls on the thread that made the view; `pid` outlives the call.
    unsafe {
        let core = view.controller().CoreWebView2().ok()?;
        core.BrowserProcessId(&mut pid).ok()?;
    }
    Some(pid)
}

/// The processes `parent` started.
#[cfg(windows)]
fn child_processes(parent: u32) -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut found = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: walks a snapshot this call owns and closes; `entry` outlives the calls that fill it.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ParentProcessID == parent {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// Takes the browser process and its services off the idle priority class. They have it from an app that made the view
/// while in the background, and would keep it once the user is in the page; Chromium sets the class of its renderers
/// and GPU process itself. What the browser starts later takes the class from it.
#[cfg(windows)]
fn raise_from_idle(browser: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetPriorityClass, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, SetPriorityClass,
    };
    let raise = |process: u32| {
        // SAFETY: reads and sets the class through a handle this call opens and closes.
        unsafe {
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION;
            let Ok(handle) = OpenProcess(access, false, process) else {
                return;
            };
            if GetPriorityClass(handle) == IDLE_PRIORITY_CLASS.0 {
                let _ = SetPriorityClass(handle, NORMAL_PRIORITY_CLASS);
            }
            let _ = CloseHandle(handle);
        }
    };
    raise(browser);
    child_processes(browser).into_iter().for_each(raise);
}

/// Mutes everything the view plays, whatever volume its pages set.
#[cfg(windows)]
fn silence(view: &WebView) -> windows::core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use windows::core::Interface;
    use wry::WebViewExtWindows;
    // SAFETY: COM calls on the thread that made the view.
    unsafe { view.webview().cast::<ICoreWebView2_8>()?.SetIsMuted(true) }
}

/// Reports Escape presses in the page ([`HostEvent::Escape`]). The page gets the key as well.
#[cfg(windows)]
fn report_escape(view: &WebView, sender: Sender<HostEvent>) -> windows::core::Result<()> {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use wry::WebViewExtWindows;
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        let mut key = 0;
        // SAFETY: reads of the event's own arguments, into values that outlive the calls.
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
        }
        if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == u32::from(VK_ESCAPE.0) {
            let _ = sender.send(HostEvent::Escape);
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: a COM call on the thread that made the view.
    unsafe {
        view.controller()
            .add_AcceleratorKeyPressed(&handler, &mut token)
    }
}

/// The press of `vkey` while `held` says which modifiers are down. `None` for a key without a name, with the Windows key
/// down, and with AltGr, which types.
#[cfg(windows)]
fn key_press(
    vkey: u32,
    held: impl Fn(windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool,
) -> Option<KeyPress> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MAPVK_VK_TO_CHAR, MapVirtualKeyW, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN,
        VK_END, VK_ESCAPE, VK_F1, VK_F24, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT,
        VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
    };
    let (ctrl, alt) = (held(VK_CONTROL), held(VK_MENU));
    if held(VK_LWIN) || held(VK_RWIN) || ctrl && held(VK_RMENU) {
        return None;
    }
    let key = match VIRTUAL_KEY(u16::try_from(vkey).ok()?) {
        VK_SPACE => "space".to_owned(),
        VK_BACK => "backspace".to_owned(),
        VK_RETURN => "enter".to_owned(),
        VK_TAB => "tab".to_owned(),
        VK_UP => "up".to_owned(),
        VK_DOWN => "down".to_owned(),
        VK_LEFT => "left".to_owned(),
        VK_RIGHT => "right".to_owned(),
        VK_HOME => "home".to_owned(),
        VK_END => "end".to_owned(),
        VK_PRIOR => "pageup".to_owned(),
        VK_NEXT => "pagedown".to_owned(),
        VK_ESCAPE => "escape".to_owned(),
        VK_INSERT => "insert".to_owned(),
        VK_DELETE => "delete".to_owned(),
        key if (VK_F1.0..=VK_F24.0).contains(&key.0) => format!("f{}", key.0 - VK_F1.0 + 1),
        _ => {
            // SAFETY: reads the keyboard layout. The low word is the character; the rest marks a dead key.
            let typed = unsafe { MapVirtualKeyW(vkey, MAPVK_VK_TO_CHAR) } & 0xFFFF;
            let typed = char::from_u32(typed).filter(|typed| !typed.is_control())?;
            typed.to_ascii_lowercase().to_string()
        }
    };
    Some(KeyPress {
        platform: false,
        ctrl,
        alt,
        shift: held(VK_SHIFT),
        key,
    })
}

/// Takes the keys `shortcut` picks from the page and reports them ([`HostEvent::Shortcut`]); a key held down is
/// reported once. The page gets every other key.
#[cfg(windows)]
fn take_shortcuts(
    view: &WebView,
    shortcut: fn(&KeyPress) -> bool,
    sender: Sender<HostEvent>,
) -> windows::core::Result<()> {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    use wry::WebViewExtWindows;
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        let mut vkey = 0;
        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
        // SAFETY: reads of the event's own arguments, into values that outlive the calls.
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vkey)?;
            args.PhysicalKeyStatus(&mut status)?;
        }
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }
        if let Some(event) = history_key(vkey) {
            // SAFETY: sets the answer of the event being handled.
            unsafe { args.SetHandled(true)? };
            if !status.WasKeyDown.as_bool() {
                let _ = sender.send(event);
            }
            return Ok(());
        }
        // SAFETY: reads this thread's keyboard state, which WebView2 keeps in step with the page's.
        let press = key_press(vkey, |key| unsafe { GetKeyState(i32::from(key.0)) } < 0);
        if let Some(press) = press.filter(shortcut) {
            // SAFETY: sets the answer of the event being handled.
            unsafe { args.SetHandled(true)? };
            if !status.WasKeyDown.as_bool() {
                let _ = sender.send(HostEvent::Shortcut(press));
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: a COM call on the thread that made the view.
    unsafe {
        view.controller()
            .add_AcceleratorKeyPressed(&handler, &mut token)
    }
}

/// Brings `window` to the front, out of the taskbar if it is there. Windows lets only the process in front do that.
#[cfg(windows)]
fn bring_to_front(window: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
    };
    // SAFETY: calls on a window handle; a stale one only makes them fail.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        let _ = SetForegroundWindow(window);
    }
}

/// Asks the view for a PNG of what it shows; the picture replaces the one in `slot` when WebView2 has made it (on this
/// thread, from its message pump). Nothing changes when it cannot.
#[cfg(windows)]
fn capture_still(view: &WebView, slot: &StillSlot) {
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use wry::WebViewExtWindows;
    // SAFETY: COM calls on the thread that made the view; the stream lives until the handler has read it.
    unsafe {
        let Ok(core) = view.controller().CoreWebView2() else {
            return;
        };
        let Ok(stream) = CreateStreamOnHGlobal(Default::default(), true) else {
            return;
        };
        let read = stream.clone();
        let slot = slot.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            if result.is_ok()
                && let Some(png) = read_stream(&read)
                && let Ok(mut newest) = slot.lock()
            {
                *newest = Some(png);
            }
            Ok(())
        }));
        let _ = core.CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
            &stream,
            &handler,
        );
    }
}

/// All the bytes of a stream, from its start.
#[cfg(windows)]
fn read_stream(stream: &windows::Win32::System::Com::IStream) -> Option<Vec<u8>> {
    use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
    // SAFETY: reads of a stream this thread owns into a buffer of the size the stream reports.
    unsafe {
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        let size = usize::try_from(stat.cbSize).ok().filter(|size| *size > 0)?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut bytes = vec![0u8; size];
        let mut read = 0u32;
        stream
            .Read(bytes.as_mut_ptr().cast(), size as u32, Some(&mut read))
            .ok()
            .ok()?;
        bytes.truncate(read as usize);
        Some(bytes)
    }
}

#[cfg(windows)]
mod owner_events {
    //! The owner window's moves, resizes, minimizing and hiding, as WinEvents delivered to the surface's thread (out
    //! of context, through its message queue). The surface follows the window from its own thread, so it follows even
    //! while the app's thread is in the window's move loop and draws nothing.
    use std::cell::Cell;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::WindowsAndMessaging::{
        EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW,
        EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GetWindowThreadProcessId,
        OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
    };

    thread_local! {
        static OWNER: Cell<isize> = const { Cell::new(0) };
        static CHANGED: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "system" fn changed(
        _: HWINEVENTHOOK,
        _: u32,
        hwnd: HWND,
        object: i32,
        child: i32,
        _: u32,
        _: u32,
    ) {
        if object == OBJID_WINDOW.0 && child == 0 && hwnd.0 as isize == OWNER.with(Cell::get) {
            CHANGED.with(|changed| changed.set(true));
        }
    }

    /// The hooks of one surface thread, removed when it ends.
    pub(super) struct Hooks(Vec<HWINEVENTHOOK>);

    impl Hooks {
        pub(super) fn install(owner: HWND) -> Self {
            OWNER.with(|cell| cell.set(owner.0 as isize));
            let mut process = 0;
            // SAFETY: reads the owner window's thread and process; the window is alive.
            let thread = unsafe { GetWindowThreadProcessId(owner, Some(&mut process)) };
            let ranges = [
                (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
                (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
                (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            ];
            let hooks = ranges
                .into_iter()
                .filter_map(|(first, last)| {
                    // SAFETY: an out-of-context hook on this thread for the owner's thread only; removed in `drop`.
                    let hook = unsafe {
                        SetWinEventHook(
                            first,
                            last,
                            None,
                            Some(changed),
                            process,
                            thread,
                            WINEVENT_OUTOFCONTEXT,
                        )
                    };
                    (!hook.is_invalid()).then_some(hook)
                })
                .collect();
            Self(hooks)
        }

        /// Whether the owner moved, resized, hid or showed since the last call.
        pub(super) fn take_changed(&self) -> bool {
            CHANGED.with(|changed| changed.replace(false))
        }
    }

    impl Drop for Hooks {
        fn drop(&mut self) {
            for hook in self.0.drain(..) {
                // SAFETY: hooks this thread installed.
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
    }
}

/// The surface's own top-level window, owned by the app window. A child window of another thread's window would tie the
/// two threads' input queues together (and stall the UI thread); an owned popup is separate, stays above its owner
/// (never above the windows over it), hides with the owner's minimizing, and is positioned by screen coordinates. It
/// covers only the visible part of its box ([`layout`]), so it never draws outside the view that holds the box nor
/// outside the app window.
///
/// The page's own windows are children of this one, so everything the pointer does over it goes to WebView2 and the
/// app's window hears nothing of it, unless the popup lets it through ([`Popup::click_through`]).
#[cfg(windows)]
struct Popup {
    hwnd: windows::Win32::Foundation::HWND,
    owner: windows::Win32::Foundation::HWND,
    /// Whether the popup is on screen, and where (screen pixels).
    on_screen: Option<Px>,
    /// The pointer goes through ([`Popup::click_through`]).
    through: bool,
}

#[cfg(windows)]
impl Popup {
    fn class_name() -> windows::core::PCWSTR {
        use std::sync::Once;
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::Graphics::Gdi::HBRUSH;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            DefWindowProcW, HCURSOR, HICON, RegisterClassExW, WM_ERASEBKGND, WNDCLASSEXW,
        };
        use windows::core::{PCWSTR, w};

        static REGISTERED: Once = Once::new();
        let name = w!("GRAVECORD_WEBHOST");
        REGISTERED.call_once(|| {
            unsafe extern "system" fn wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                if msg == WM_ERASEBKGND {
                    // Never paint an opaque GDI background behind transparent WebView2 corners.
                    return LRESULT(1);
                }
                // SAFETY: forwards unhandled window messages to Windows' default proc.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // SAFETY: registers a process-local window class once with no background brush.
            unsafe {
                let hinstance = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap_or_default().0);
                let class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance,
                    hIcon: HICON::default(),
                    hCursor: HCURSOR::default(),
                    hbrBackground: HBRUSH::default(),
                    lpszClassName: name,
                    ..Default::default()
                };
                let _ = RegisterClassExW(&class);
            }
        });
        name
    }

    fn new(owner: NonZeroIsize, transparent: bool) -> Option<Self> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{
            DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DwmSetWindowAttribute,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_POPUP,
        };
        use windows::core::w;
        let owner = HWND(owner.get() as *mut std::ffi::c_void);
        let class = Self::class_name();
        // SAFETY: a borderless popup owned by the app's live main window. A transparent one has
        // WS_EX_NOREDIRECTIONBITMAP so DWM composites WebView2's transparent DirectComposition
        // visual directly over GPUI without an opaque white GDI backing surface.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | if transparent {
                        WS_EX_NOREDIRECTIONBITMAP
                    } else {
                        Default::default()
                    },
                class,
                w!(""),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                Some(owner),
                None,
                None,
                None,
            )
        }
        .ok()?;
        // Ensure DWM never draws a non-client border or drop shadow around the embedded surface.
        let policy = DWMNCRP_DISABLED.0 as u32;
        // SAFETY: `hwnd` was just created on this thread and `policy` is a valid u32 attribute.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                (&raw const policy).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
        Some(Self {
            hwnd,
            owner,
            on_screen: None,
            through: false,
        })
    }

    fn handle(&self) -> NonZeroIsize {
        NonZeroIsize::new(self.hwnd.0 as isize).expect("window handle")
    }

    /// Where the popup goes now: its layout in the owner's client area, or `None` while nothing of it may show (the
    /// app hid it, its box is out of view, or the owner is minimized or hidden).
    fn target(&self, placement: Placement, wanted: bool) -> Option<Layout> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindowVisible};
        if !wanted {
            return None;
        }
        // SAFETY: reads of the owner window, which outlives the popup.
        unsafe {
            if !IsWindowVisible(self.owner).as_bool() || IsIconic(self.owner).as_bool() {
                return None;
            }
            let mut client = RECT::default();
            GetClientRect(self.owner, &mut client).ok()?;
            layout(placement, (client.right, client.bottom))
        }
    }

    /// The window to put the popup behind when it shows: the one right above its owner, so the popup lands just over
    /// the app and under whatever covers the app. `None`: the top of the non-topmost windows (the owner is the top one
    /// already, or the window above it is topmost).
    fn above_owner(&self) -> Option<windows::Win32::Foundation::HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GW_HWNDPREV, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, WS_EX_TOPMOST,
        };
        // SAFETY: reads of window handles; a stale one only makes `SetWindowPos` fail.
        unsafe {
            let above = GetWindow(self.owner, GW_HWNDPREV).ok()?;
            let topmost = GetWindowLongPtrW(above, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            (!topmost).then_some(above)
        }
    }

    /// Whether the pointer goes through the popup and the page's windows in it to the window under them: Windows
    /// leaves a layered transparent window and everything inside it out when it looks for the one under the pointer.
    fn click_through(&mut self, through: bool) {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
        };
        self.through = through;
        let through_style = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
        // SAFETY: the popup is this thread's own window.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let wanted = if through {
                style | through_style
            } else {
                style & !through_style
            };
            if wanted == style {
                return;
            }
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, wanted);
            if through {
                // A layered window shows nothing before it has its attributes.
                let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 255, LWA_ALPHA);
            }
        }
    }

    /// A page nobody can use has no business with the keyboard: while the popup is in front, its owner comes to the front
    /// in its place, unless it is minimized.
    fn give_back_keyboard(&self) {
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};
        // SAFETY: reads which window is in front, and the state of the owner.
        if unsafe { GetForegroundWindow() == self.hwnd && !IsIconic(self.owner).as_bool() } {
            bring_to_front(self.owner);
        }
    }

    /// Puts the popup where `target` says, touching the window only where something changed. Returns whether it is
    /// on screen and where.
    fn apply(&mut self, target: Option<Layout>) -> Option<Px> {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOP, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos,
            ShowWindow,
        };
        let Some(layout) = target else {
            if self.on_screen.take().is_some() {
                self.give_back_keyboard();
                // SAFETY: the popup is this thread's own window.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return None;
        };
        let mut origin = POINT {
            x: layout.window.left,
            y: layout.window.top,
        };
        // SAFETY: the owner outlives the popup.
        let _ = unsafe { ClientToScreen(self.owner, &mut origin) };
        let screen = Px {
            left: origin.x,
            top: origin.y,
            right: origin.x + layout.window.width(),
            bottom: origin.y + layout.window.height(),
        };
        if self.on_screen == Some(screen) {
            return Some(screen);
        }
        let showing = self.on_screen.is_none();
        // Shown again: placed right above the owner. Already shown: the owner carries it in the z-order.
        let (after, flags) = if showing {
            match self.above_owner() {
                Some(above) if above == self.hwnd => (None, SWP_NOZORDER | SWP_SHOWWINDOW),
                Some(above) => (Some(above), SWP_SHOWWINDOW),
                None => (Some(HWND_TOP), SWP_SHOWWINDOW),
            }
        } else {
            (None::<HWND>, SWP_NOZORDER)
        };
        // SAFETY: the popup is this thread's own window; `after` is a live window or HWND_TOP.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                after,
                screen.left,
                screen.top,
                screen.width(),
                screen.height(),
                flags | SWP_NOACTIVATE,
            );
        }
        self.on_screen = Some(screen);
        Some(screen)
    }
}

#[cfg(windows)]
impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: the window was made on this thread, which is the one dropping it.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}

/// Whether the page of a surface draws: while it is on screen, and one that goes on under the app's own layers also
/// while it is only `covered`, as long as it would be `in_view` without them.
#[cfg(windows)]
fn draws(visible: bool, covered: bool, in_view: impl FnOnce() -> bool) -> bool {
    visible || covered && in_view()
}

/// What one surface thread keeps between turns.
#[cfg(windows)]
struct Surface {
    placement: Placement,
    /// The app wants it shown (no overlay of its own over it).
    wanted: bool,
    /// The web view's rectangle and visibility as last set.
    view: Option<Px>,
    view_visible: bool,
    /// See [`Page::Framed`].
    draws_covered: bool,
    /// Where the surface was last logged on screen.
    shown_once: Option<Px>,
    shown: Arc<Mutex<Shown>>,
}

#[cfg(windows)]
impl Surface {
    /// Makes the window and the view match the placement, the app's wish and the owner's state.
    fn apply(&mut self, popup: &mut Popup, view: &WebView) {
        let target = popup.target(self.placement, self.wanted);
        if let Some(layout) = target
            && self.view != Some(layout.view)
        {
            let _ = view.set_bounds(physical(layout.view));
            self.view = Some(layout.view);
        }
        let on_screen = popup.apply(target);
        let visible = on_screen.is_some();
        if self.shown_once != on_screen {
            tracing::debug!(
                "webhost: surface {} at {:?} (view {:?})",
                if visible { "shown" } else { "hidden" },
                on_screen,
                self.view
            );
            self.shown_once = on_screen;
        }
        let drawing = draws(visible, self.draws_covered && !self.wanted, || {
            popup.target(self.placement, true).is_some()
        });
        if drawing != self.view_visible {
            // A hidden view stops drawing (WebView2 suspends its rendering), so a player out of view costs nothing.
            let _ = view.set_visible(drawing);
            self.view_visible = drawing;
        }
        if let Ok(mut shown) = self.shown.lock() {
            *shown = Shown {
                window: popup.hwnd.0 as isize,
                visible,
                screen: on_screen.unwrap_or_default(),
                view: self.view.unwrap_or_default(),
            };
        }
    }
}

#[cfg(windows)]
fn run(
    parent: Parent,
    data_dir: PathBuf,
    placement: Placement,
    page: Page,
    commands: Receiver<Command>,
    sender: Sender<HostEvent>,
    (waker, shown, still): (Arc<Waker>, Arc<Mutex<Shown>>, StillSlot),
) {
    #[cfg(windows)]
    let stills = matches!(page, Page::Url { .. } | Page::Framed { .. });
    #[cfg(windows)]
    // SAFETY: once per thread, before any COM use.
    unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
    }
    #[cfg(windows)]
    let background = page.opaque();
    #[cfg(windows)]
    let popup = Popup::new(parent.0, background.is_none());
    #[cfg(windows)]
    let Some(mut popup) = popup else {
        let _ = sender.send(HostEvent::Failed("no surface window".to_owned()));
        return;
    };
    #[cfg(windows)]
    let hooks = owner_events::Hooks::install(popup.owner);
    #[cfg(windows)]
    let parent = Parent(popup.handle());
    let mut surface = Surface {
        placement,
        wanted: true,
        view: None,
        view_visible: true,
        draws_covered: matches!(page, Page::Framed { draws_covered: true, .. }),
        shown_once: None,
        shown,
    };
    tracing::debug!(
        "webhost: surface window made; building the web view ({} page, data in {})",
        if background.is_some() {
            "opaque"
        } else {
            "transparent"
        },
        data_dir.display()
    );
    let building = std::time::Instant::now();
    let mut context = WebContext::new(Some(data_dir));
    let ipc = sender.clone();
    // Made at the box's whole size; the first `apply` moves it into place.
    let size = placement.frame.snapped();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        // An inline embed can arrive while the user is typing. Wry otherwise
        // calls MoveFocus on the controller even for a WS_EX_NOACTIVATE host.
        // Leave explicitly opened players and interactive pages alone. An
        // activity has the keyboard after a click in it, as its iframe does.
        .with_focused(!matches!(&page, Page::Url { .. } | Page::ActivityRelay { .. }))
        .with_bounds(physical(Px {
            left: 0,
            top: 0,
            right: size.width(),
            bottom: size.height(),
        }))
        .with_transparent(background.is_none())
        .with_autoplay(true);
    let discord_html = match &page {
        Page::ActivityRelay { html, .. } => Some((ACTIVITY_RELAY_URL, html.clone(), "activity relay")),
        Page::Captcha { html, .. } => Some((CAPTCHA_URL, html.clone(), "captcha")),
        Page::Framed { html, youtube, .. } => {
            Some((player_url(*youtube), html.clone(), "player frame"))
        }
        _ => None,
    };
    let youtube_policy = match &page {
        Page::ActivityRelay { youtube: yt, .. }
        | Page::Framed { youtube: yt, .. }
        | Page::Url { youtube: yt, .. } => *yt,
        Page::Captcha { .. } | Page::Site(_) => YoutubeEmbedPolicy::default(),
    };
    let deferred_url = match &page {
        Page::Url {
            url,
            referer,
            youtube,
        } if youtube.any_enabled() => Some((url.clone(), referer.clone())),
        // The frame page is answered locally; it opens once the interception is on, so the player's own request is
        // never missed.
        Page::Framed { youtube, .. } if youtube.any_enabled() => {
            Some((player_url(*youtube).to_owned(), None))
        }
        _ => None,
    };
    let attach_frames = matches!(page, Page::ActivityRelay { .. } | Page::Framed { .. });
    let silent = matches!(page, Page::Framed { silent: true, .. });
    let escape = matches!(page, Page::Framed { .. }).then(|| sender.clone());
    let shortcuts = match &page {
        Page::ActivityRelay { shortcut, .. } => Some((*shortcut, sender.clone())),
        _ => None,
    };
    let navigate_now = deferred_url.is_none();
    let builder = match page {
        // Before the relay's own script, whose listener would pass a press on as the page's message.
        Page::ActivityRelay { .. } => builder.with_initialization_script(buttons_script()),
        Page::Framed { script, .. } => {
            let builder = builder.with_initialization_script(TRANSPARENT_STYLE_SCRIPT);
            match script {
                Some(script) => builder.with_initialization_script(script),
                None => builder,
            }
        }
        Page::Captcha { user_agent, .. } => match user_agent {
            Some(user_agent) => builder.with_user_agent(user_agent),
            None => builder,
        },
        Page::Site(url) => builder.with_url(url),
        Page::Url {
            url,
            referer,
            youtube,
        } => {
            if youtube.any_enabled() {
                builder.with_initialization_script(TRANSPARENT_STYLE_SCRIPT)
            } else {
                let mut headers = wry::http::HeaderMap::new();
                if let Some(value) = referer.and_then(|r| wry::http::HeaderValue::from_str(&r).ok())
                {
                    headers.insert(wry::http::header::REFERER, value);
                }
                builder
                    .with_url(url)
                    .with_headers(headers)
                    .with_initialization_script(TRANSPARENT_STYLE_SCRIPT)
            }
        }
    };
    let view: WebView = match builder
        .with_initialization_script(RELAY_SCRIPT)
        .with_ipc_handler(move |request| {
            let Some(event) = relay_event(request.body()) else {
                return;
            };
            if let HostEvent::Message { data, .. } = &event
                && let Some(token) = data["token"].as_str()
            {
                tracing::debug!(
                    "webhost: captcha token from the page: {} (the page counted {})",
                    token_print(token),
                    data["length"]
                );
            }
            // Names only: a message's data can carry a captcha token.
            tracing::debug!(
                "webhost: message {}",
                match &event {
                    HostEvent::Message { data, .. } => data
                        .as_object()
                        .map(|object| object.keys().cloned().collect::<Vec<_>>().join(","))
                        .unwrap_or_default(),
                    other => format!("{other:?}"),
                }
            );
            let _ = ipc.send(event);
        })
        // Links the page opens never get a window of their own.
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_on_page_load_handler(|event, url| {
            let scheme = url.split(':').next().unwrap_or_default().to_owned();
            match event {
                wry::PageLoadEvent::Started => {
                    tracing::debug!("webhost: page load started ({scheme})")
                }
                wry::PageLoadEvent::Finished => {
                    tracing::debug!("webhost: page load finished ({scheme})")
                }
            }
        })
        .build_as_child(&parent)
    {
        Ok(view) => {
            tracing::debug!(
                "webhost: web view up after {}ms",
                building.elapsed().as_millis()
            );
            // Before the page opens: one that could be heard is not opened at all.
            if silent && let Err(error) = silence(&view) {
                tracing::warn!("webhost: the page could not be silenced: {error}");
                let _ = sender.send(HostEvent::Failed(error.to_string()));
                return;
            }
            if let Some(escape) = escape
                && let Err(error) = report_escape(&view, escape)
            {
                tracing::warn!("webhost: the page's keys are not heard: {error}");
            }
            if let Some((shortcut, sender)) = shortcuts
                && let Err(error) = take_shortcuts(&view, shortcut, sender)
            {
                tracing::warn!("webhost: the page keeps the app's shortcuts: {error}");
            }
            if let Some((target_url, html, label)) = discord_html
                && let Err(error) = serve_discord_html(&view, target_url, html, label, navigate_now)
            {
                tracing::warn!("webhost: the {label} page could not be served: {error}");
                let _ = sender.send(HostEvent::Failed(error.to_string()));
                return;
            }
            if youtube_policy.any_enabled()
                && let Err(error) = install_youtube_cdp(&view, youtube_policy, deferred_url, attach_frames)
            {
                tracing::warn!("webhost: youtube cdp setup failed: {error}");
            }
            view
        }
        Err(error) => {
            tracing::warn!("webhost: the web view failed: {error}");
            let _ = sender.send(HostEvent::Failed(error.to_string()));
            return;
        }
    };
    let browser = browser_process(&view);
    if let Some(browser) = browser {
        raise_from_idle(browser);
    }
    // The view plays its sound from the WebView2 browser process, which gravecord started: a share of the screen
    // leaves gravecord's process tree out, so it captures this one on its own while the view lives.
    let _heard_on_shares = browser.and_then(dc_media::screen::EmbeddedProcess::register);
    let mut dirty = true;
    // What the page looks like a few seconds in, for the debug log: whether the IPC bridge exists, whether a script
    // it loaded defined its global, and how far the document got.
    let started = std::time::Instant::now();
    let mut probes = [3u64, 12].into_iter().peekable();
    let mut checked = std::time::Instant::now();
    // A provider player sends pictures of itself; the app's own pages (activities, captcha) do not.
    #[cfg(windows)]
    let mut still_at = stills.then(std::time::Instant::now);
    loop {
        if !pump() {
            return;
        }
        loop {
            match commands.try_recv() {
                Ok(Command::Open(url)) => {
                    let _ = view.evaluate_script(&format!("relay.open({})", json!(url)));
                }
                Ok(Command::Post(message, origin)) => {
                    let _ =
                        view.evaluate_script(&format!("relay.post({message},{})", json!(origin)));
                }
                Ok(Command::Place(placement)) => {
                    dirty |= placement != surface.placement;
                    surface.placement = placement;
                }
                Ok(Command::Visible(wanted)) => {
                    dirty |= wanted != surface.wanted;
                    surface.wanted = wanted;
                }
                Ok(Command::ClickThrough(through)) => popup.click_through(through),
                Ok(Command::Front(window)) => {
                    bring_to_front(windows::Win32::Foundation::HWND(window as *mut _));
                }
                Ok(Command::Close) => {
                    let _ = view.evaluate_script("relay.close()");
                }
                Ok(Command::Still) => capture_still(&view, &still),
                Ok(Command::Shutdown) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    // Off the screen first: tearing the view down can take a while, and the app draws in its place.
                    let _ = view.set_visible(false);
                    #[cfg(windows)]
                    popup.apply(None);
                    return;
                }
                Ok(Command::Evaluate(script)) => {
                    let _ = view.evaluate_script(&script);
                }
                Ok(Command::Reload) => {
                    tracing::debug!("webhost: reloading the page");
                    let _ = view.reload();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        #[cfg(windows)]
        {
            dirty |= hooks.take_changed();
        }
        if popup.through {
            popup.give_back_keyboard();
        }
        if !dirty && checked.elapsed() >= RECHECK {
            dirty = true;
        }
        if dirty {
            #[cfg(windows)]
            surface.apply(&mut popup, &view);
            dirty = false;
            checked = std::time::Instant::now();
        }
        #[cfg(windows)]
        if let Some(at) = still_at.as_mut()
            && at.elapsed() >= STILL_EVERY
            && surface.view_visible
            && surface.wanted
        {
            capture_still(&view, &still);
            *at = std::time::Instant::now();
        }
        if probes
            .peek()
            .is_some_and(|at| started.elapsed() >= Duration::from_secs(*at))
        {
            probes.next();
            let _ = view.evaluate_script_with_callback(PROBE_SCRIPT, |result| {
                tracing::debug!("webhost: page state {result}");
            });
        }
        wait(&waker, RECHECK);
    }
}

impl WebHost {
    /// Makes the surface over `placement` of `window` (device pixels of its client area). On Windows, website
    /// storage lives in `data_dir`. On macOS, WebKit uses a persistent store identified by `data_dir`.
    /// [`HostEvent::Ready`] says the relay is ready.
    pub fn new(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
    ) -> Result<Self, Error> {
        let youtube = YoutubeEmbedPolicy::default();
        Self::new_with_youtube(window, data_dir, placement, youtube, |_| false)
    }

    /// `shortcut` picks the keys that go to the app instead of the page ([`HostEvent::Shortcut`]).
    pub fn new_with_youtube(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        youtube: YoutubeEmbedPolicy,
        shortcut: fn(&KeyPress) -> bool,
    ) -> Result<Self, Error> {
        Self::with_page_kind(
            window,
            data_dir,
            placement,
            Page::ActivityRelay {
                html: RELAY_PAGE.to_owned(),
                youtube,
                shortcut,
            },
        )
    }

    /// A surface showing the captcha page of one challenge ([`captcha_page`]) at [`CAPTCHA_URL`]; its answers are
    /// [`captcha_event`]s. `user_agent` is the one of the client that sends the token back: hCaptcha scores the
    /// browser that solves it, and Discord compares that with the request that carries the token.
    pub fn captcha(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        sitekey: &str,
        rqdata: Option<&str>,
        invisible: bool,
        user_agent: Option<&str>,
    ) -> Result<Self, Error> {
        Self::with_page_kind(
            window,
            data_dir,
            placement,
            Page::Captcha {
                html: captcha_page(sitekey, rqdata, invisible),
                user_agent: user_agent.map(str::to_owned),
            },
        )
    }

    /// A surface loading `url` as its top page as it is, with the system webview's user agent: the browser captcha page
    /// ([`BrowserCaptcha`]) shown in the app.
    pub fn site(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        url: &str,
    ) -> Result<Self, Error> {
        Self::with_page_kind(window, data_dir, placement, Page::Site(url.to_owned()))
    }

    /// A surface loading `url` as its top page, for a frame the app draws itself (the Spotify embed).
    /// `referer` is sent with the first request, as the page that frames the player in the official client would.
    pub fn player(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        url: &str,
        referer: Option<&str>,
    ) -> Result<Self, Error> {
        Self::with_page_kind(
            window,
            data_dir,
            placement,
            Page::Url {
                url: url.to_owned(),
                referer: referer.map(str::to_owned),
                youtube: YoutubeEmbedPolicy::default(),
            },
        )
    }

    /// A provider's player (YouTube, TikTok, Twitch) framed the way the official list frames it: `url` is the source
    /// of an iframe in a page served as `discord.com`, so the player's request carries `https://discord.com/` as its
    /// `Referer`.
    pub fn player_with_youtube(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        url: &str,
        youtube: YoutubeEmbedPolicy,
    ) -> Result<Self, Error> {
        Self::with_page_kind(
            window,
            data_dir,
            placement,
            Page::Framed {
                html: player_page(url),
                youtube,
                silent: false,
                draws_covered: false,
                script: None,
            },
        )
    }

    /// YouTube's player, framed as [`WebHost::player_with_youtube`] does, with its messages passed both ways
    /// ([`youtube_player`]), its upper corners rounded ([`relayed_player_page`]) and nothing of YouTube's drawn over
    /// the picture ([`youtube_frame`]). A `silent` one is never heard.
    pub fn youtube_player(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        url: &str,
        youtube: YoutubeEmbedPolicy,
        corners: f32,
        silent: bool,
    ) -> Result<Self, Error> {
        Self::with_page_kind(
            window,
            data_dir,
            placement,
            Page::Framed {
                html: relayed_player_page(url, corners),
                youtube,
                silent,
                draws_covered: true,
                script: Some(youtube_frame::script(player_origin(youtube))),
            },
        )
    }

    /// Only WebView2 and WKWebView host a surface: elsewhere no surface is made and the caller keeps its fallback.
    #[cfg(not(any(windows, target_os = "macos")))]
    fn with_page_kind(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        page: Page,
    ) -> Result<Self, Error> {
        let _ = (window, data_dir, placement, page);
        Err(Error::NoHandle)
    }

    #[cfg(target_os = "macos")]
    fn with_page_kind(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        page: Page,
    ) -> Result<Self, Error> {
        macos::start(window, &data_dir, placement, page)
    }

    #[cfg(windows)]
    fn with_page_kind(
        window: &impl HasWindowHandle,
        data_dir: PathBuf,
        placement: Placement,
        page: Page,
    ) -> Result<Self, Error> {
        let RawWindowHandle::Win32(handle) = window
            .window_handle()
            .map_err(|_| Error::NoHandle)?
            .as_raw()
        else {
            return Err(Error::NoHandle);
        };
        let parent = Parent(handle.hwnd);
        let (command_sender, command_receiver) = channel();
        let (event_sender, events) = channel();
        let waker = Arc::new(Waker::new());
        let shown = Arc::new(Mutex::new(Shown::default()));
        let still = StillSlot::default();
        // A panic inside the web view's setup would end the thread with nothing said: it is reported as a failure.
        let failed = event_sender.clone();
        let thread = std::thread::Builder::new()
            .name("dc-webhost".to_owned())
            .spawn({
                let waker = waker.clone();
                let shown = shown.clone();
                let still = still.clone();
                move || {
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        run(
                            parent,
                            data_dir,
                            placement,
                            page,
                            command_receiver,
                            event_sender,
                            (waker, shown, still),
                        )
                    }));
                    if ran.is_err() {
                        let _ = failed
                            .send(HostEvent::Failed("the surface thread panicked".to_owned()));
                    }
                }
            })
            .map_err(|_| Error::NoHandle)?;
        Ok(Self {
            commands: command_sender,
            events,
            waker,
            shown,
            still,
            thread: Some(thread),
        })
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
        self.waker.wake();
    }

    /// The events since the last call.
    pub fn poll(&self) -> Vec<HostEvent> {
        self.events.try_iter().collect()
    }

    /// Loads the activity page in the frame.
    pub fn open(&self, url: &str) {
        self.send(Command::Open(url.to_owned()));
    }

    /// Posts `message` to the framed page, to `origin` only.
    pub fn post(&self, message: &Value, origin: &str) {
        self.send(Command::Post(message.to_string(), origin.to_owned()));
    }

    /// Moves the surface to `placement`.
    pub fn set_placement(&self, placement: Placement) {
        self.send(Command::Place(placement));
    }

    /// A handle that moves the surface from where its box is painted.
    pub fn placer(&self) -> Placer {
        Placer {
            commands: self.commands.clone(),
            waker: self.waker.clone(),
        }
    }

    /// Shows the surface, or hides it while one of the app's own overlays is over it.
    pub fn set_visible(&self, visible: bool) {
        self.send(Command::Visible(visible));
    }

    /// Lets the pointer through to the app's window under the page, which then gets every press, move and turn of the
    /// wheel over it as if the page were a picture (`pointer-events: none`), or gives them back to the page.
    pub fn set_click_through(&self, through: bool) {
        self.send(Command::ClickThrough(through));
    }

    /// Brings `window` of the app to the front, with the keyboard, after a click in the page took both. Done on the
    /// surface's thread: Windows tells `window` with a message, which must not arrive while the caller is in its update.
    pub fn bring_to_front(&self, window: &impl HasWindowHandle) {
        #[cfg(target_os = "macos")]
        macos::bring_to_front(window);
        #[cfg(not(target_os = "macos"))]
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            self.send(Command::Front(handle.hwnd.get()));
        }
    }

    /// Runs `script` in the page.
    pub fn evaluate(&self, script: &str) {
        self.send(Command::Evaluate(script.to_owned()));
    }

    /// Loads the page again, for a page whose scripts never arrived.
    pub fn reload(&self) {
        self.send(Command::Reload);
    }

    /// Rounds the upper and the lower corners of the framed page, in CSS pixels; the app shows through where they were.
    pub fn round_corners(&self, upper: f32, lower: f32) {
        self.evaluate(&corners_script(upper, lower));
    }

    /// Lets the app show through the upper and the lower edge of the framed page, in a soft gradient, or no more. The
    /// page keeps its size, its place and its corners.
    pub fn fade_edges(&self, faded: bool) {
        self.evaluate(&edges_script(faded));
    }

    /// Asks for one picture of the page (PNG), read with [`WebHost::take_still`] once the webview has made it.
    pub fn capture(&self) {
        self.send(Command::Still);
    }

    /// Empties the frame (the activity was left).
    pub fn close(&self) {
        self.send(Command::Close);
    }

    /// What the surface's window last did.
    pub fn shown(&self) -> Shown {
        self.shown.lock().map(|shown| *shown).unwrap_or_default()
    }

    /// The newest picture a provider player took of its page while on screen (PNG), taken out of the slot; `None`
    /// when none was taken since the last call. Only the newest is kept.
    pub fn take_still(&self) -> Option<Vec<u8>> {
        self.still.lock().ok()?.take()
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        self.send(Command::Shutdown);
        // The Windows surface thread takes its window and view with it. Drop the handle without blocking for it.
        #[cfg(windows)]
        drop(self.thread.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_process_started_at_idle_is_raised_with_what_it_started() {
        use std::os::windows::process::CommandExt;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            GetPriorityClass, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let class = |process: u32| unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).unwrap();
            let class = GetPriorityClass(handle);
            let _ = CloseHandle(handle);
            class
        };
        let mut parent = std::process::Command::new("cmd")
            .args(["/c", "ping -n 4 127.0.0.1 >nul & exit"])
            .creation_flags(IDLE_PRIORITY_CLASS.0)
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let mut all = Vec::new();
        while all.is_empty() && started.elapsed() < Duration::from_secs(3) {
            all = child_processes(parent.id());
        }
        assert!(!all.is_empty());
        all.push(parent.id());
        assert!(all.iter().all(|&one| class(one) == IDLE_PRIORITY_CLASS.0));
        raise_from_idle(parent.id());
        assert!(all.iter().all(|&one| class(one) == NORMAL_PRIORITY_CLASS.0));
        let _ = parent.wait();
    }

    /// Runs `f` on a thread of a desktop of its own that is never shown.
    #[cfg(windows)]
    fn on_hidden_desktop(f: impl FnOnce() + Send + 'static) {
        use windows::Win32::Foundation::GENERIC_ALL;
        use windows::Win32::System::StationsAndDesktops::{
            CloseDesktop, CreateDesktopW, HDESK, SetThreadDesktop,
        };
        let name = format!("gravecord-webhost-test-{}\0", std::process::id());
        let name: Vec<u16> = name.encode_utf16().collect();
        // SAFETY: a private desktop nothing switches to; `name` outlives the call.
        let desk = unsafe {
            CreateDesktopW(
                windows::core::PCWSTR(name.as_ptr()),
                None,
                None,
                Default::default(),
                GENERIC_ALL.0,
                None,
            )
        }
        .expect("a desktop");
        let raw = desk.0 as usize;
        let ran = std::thread::spawn(move || {
            // SAFETY: a fresh thread without windows; the desktop is closed after it has ended.
            unsafe { SetThreadDesktop(HDESK(raw as *mut std::ffi::c_void)) }.expect("the desktop");
            f();
        })
        .join();
        // SAFETY: made above, and its thread is gone.
        let _ = unsafe { CloseDesktop(desk) };
        if let Err(panic) = ran {
            std::panic::resume_unwind(panic);
        }
    }

    /// What the pointer meets over a surface: the page's window inside the popup, or with `click_through` the app's
    /// window under both.
    #[cfg(windows)]
    #[test]
    fn a_press_over_the_page_reaches_the_app_only_when_it_is_let_through() {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_STYLE, WS_CHILD, WS_POPUP, WS_VISIBLE,
            WindowFromPoint,
        };
        use windows::core::w;
        on_hidden_desktop(|| {
            // `SS_NOTIFY`: a STATIC window without it lets the pointer through by itself.
            let window = |style: WINDOW_STYLE, size: i32, parent: Option<HWND>| {
                // SAFETY: a plain window of this thread, on its hidden desktop.
                unsafe {
                    CreateWindowExW(
                        Default::default(),
                        w!("STATIC"),
                        w!(""),
                        style | WS_VISIBLE | WINDOW_STYLE(0x0100),
                        0,
                        0,
                        size,
                        size,
                        parent,
                        None,
                        None,
                        None,
                    )
                }
                .expect("a window")
            };
            for transparent in [true, false] {
                let app = window(WS_POPUP, 400, None);
                let owner = NonZeroIsize::new(app.0 as isize).unwrap();
                let mut popup = Popup::new(owner, transparent).expect("the popup");
                let page = window(WS_CHILD, 200, Some(popup.hwnd));
                popup.apply(Some(Layout {
                    window: Px { left: 50, top: 50, right: 250, bottom: 250 },
                    view: Px::default(),
                }));
                // SAFETY: a read of the windows made above.
                let under = |x: i32, y: i32| unsafe { WindowFromPoint(POINT { x, y }) };
                assert_eq!(under(10, 10), app);
                assert_eq!(under(100, 100), page);
                popup.click_through(true);
                assert_eq!(under(100, 100), app);
                popup.click_through(false);
                assert_eq!(under(100, 100), page);
                drop(popup);
                // SAFETY: made on this thread.
                let _ = unsafe { DestroyWindow(app) };
            }
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_key_in_a_page_has_the_name_and_the_modifiers_the_app_knows_it_by() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_F11, VK_K, VK_LWIN, VK_MENU, VK_NEXT, VK_RMENU,
            VK_SHIFT, VK_TAB, VK_VOLUME_UP,
        };
        let press = |key: VIRTUAL_KEY, down: &[VIRTUAL_KEY]| {
            key_press(u32::from(key.0), |held| down.contains(&held))
        };
        let named = |ctrl, alt, shift, key: &str| {
            Some(KeyPress { platform: false, ctrl, alt, shift, key: key.to_owned() })
        };
        assert_eq!(press(VK_K, &[VK_CONTROL]), named(true, false, false, "k"));
        assert_eq!(press(VK_DOWN, &[VK_MENU]), named(false, true, false, "down"));
        assert_eq!(press(VK_TAB, &[VK_CONTROL, VK_SHIFT]), named(true, false, true, "tab"));
        assert_eq!(press(VK_NEXT, &[]), named(false, false, false, "pagedown"));
        assert_eq!(press(VK_F11, &[]), named(false, false, false, "f11"));
        // AltGr is Ctrl and the right Alt key to Windows.
        assert_eq!(press(VK_K, &[VK_CONTROL, VK_MENU, VK_RMENU]), None);
        assert_eq!(press(VK_K, &[VK_CONTROL, VK_LWIN]), None);
        assert_eq!(press(VK_VOLUME_UP, &[]), None);
    }

    #[test]
    fn the_page_carries_the_sitekey_and_rqdata_as_strings() {
        let page = captcha_page("test-key", Some("rq-data"), false);
        assert!(page.contains("sitekey:\"test-key\""));
        assert!(page.contains("const rq=\"rq-data\";"));
        assert!(page.contains("js.hcaptcha.com/1/api.js"));
        // As the official component loads it: no `host`, the page's own origin (discord.com) stands.
        assert!(!page.contains("host="));
        assert!(!page.contains("__"));
        assert!(captcha_page("k", None, false).contains("const rq=null;"));
    }

    /// wry defines `window.ipc` as a non-configurable property before page scripts run: a top-level declaration of
    /// the same name throws and nothing on the page runs.
    #[test]
    fn the_page_declares_nothing_named_ipc() {
        let page = captcha_page("k", Some("r"), false);
        for declaration in ["const ipc", "let ipc", "var ipc", "function ipc"] {
            assert!(!page.contains(declaration), "{declaration}");
        }
    }

    /// rqdata goes to the widget with `setData` right after it is rendered, and again whenever hCaptcha may start a
    /// new challenge (closed, expired, an error), as the official component does (module 198725, `S`).
    #[test]
    fn rqdata_is_set_after_render_and_again_after_each_challenge() {
        let page = captcha_page("k", Some("RQ"), false);
        let render = page.find("id=hcaptcha.render(").expect("render");
        let first = page[render..].find("apply();").expect("set after render") + render;
        assert!(first > render);
        assert!(page.contains("hcaptcha.setData(id,{rqdata:rq})"));
        assert!(page.contains("const rq=\"RQ\";"));
        for callback in [
            "'close-callback'",
            "'chalexpired-callback'",
            "'expired-callback'",
            "'error-callback'",
        ] {
            let at = page.find(callback).expect(callback);
            let line = &page[at..page[at..].find('\n').map_or(page.len(), |end| at + end)];
            assert!(line.contains("apply()"), "{callback} applies rqdata again");
        }
        // A closed or expired challenge is no failure: the widget stays for the next try.
        assert!(page.contains("'challenge-closed'"));
        // No rqdata: nothing is set.
        assert!(captcha_page("k", None, false).contains("const rq=null;"));
    }

    /// `should_serve_invisible`: the widget is invisible and run at once (`execute` after `setData`), and again after
    /// a closed challenge, as the official component runs it.
    #[test]
    fn an_invisible_challenge_runs_after_its_rqdata() {
        let page = captcha_page("k", Some("RQ"), true);
        assert!(page.contains("const invisible=true;"));
        assert!(page.contains("size:invisible?'invisible':'normal'"));
        let apply = page.find("const apply=").expect("apply");
        let line = &page[apply..apply + page[apply..].find('\n').unwrap()];
        let set = line.find("setData").expect("setData");
        let execute = line.find("execute").expect("execute");
        assert!(set < execute, "rqdata before the challenge runs");
        assert!(captcha_page("k", None, false).contains("const invisible=false;"));
    }

    #[test]
    fn nothing_the_server_sends_can_break_out_of_the_script() {
        let page = captcha_page(
            "\"};alert(1);//",
            Some("</script><script>alert(2)</script>"),
            false,
        );
        assert!(!page.contains("</script><script>alert(2)"));
        assert!(page.contains(r"<\/script>"));
        assert!(page.contains("\\\"};alert(1);//"));
    }

    #[test]
    fn only_the_captcha_origin_can_report_a_token() {
        let message = |origin: &str, data: Value| HostEvent::Message {
            origin: origin.to_owned(),
            data,
        };
        assert_eq!(
            captcha_event(&message(
                CAPTCHA_ORIGIN,
                json!({"token": "FAKE-TEST-TOKEN"})
            )),
            Some(CaptchaEvent::Solved("FAKE-TEST-TOKEN".to_owned()))
        );
        assert_eq!(
            captcha_event(&message("https://evil.example", json!({"token": "x"}))),
            None
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"token": ""}))),
            None
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"rendered": true}))),
            Some(CaptchaEvent::Rendered)
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"expired": true}))),
            Some(CaptchaEvent::Expired)
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"error": "script"}))),
            Some(CaptchaEvent::Failed)
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"script": true}))),
            Some(CaptchaEvent::ScriptLoaded)
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"challenge": true}))),
            Some(CaptchaEvent::Challenge(true))
        );
        assert_eq!(
            captcha_event(&message(CAPTCHA_ORIGIN, json!({"challenge": false}))),
            Some(CaptchaEvent::Challenge(false))
        );
        assert_eq!(captcha_event(&HostEvent::Ready), None);
    }

    #[test]
    fn activity_relay_url_and_top_frame_guard_hold() {
        assert_eq!(
            ACTIVITY_RELAY_URL,
            "https://discord.com/__gravecord/activity"
        );
        assert!(RELAY_SCRIPT.contains("if(window!==window.top)return;"));
        assert!(RELAY_PAGE.contains("<link rel=\"icon\" href=\"data:,\">"));
        assert!(RELAY_PAGE.contains("<iframe id=\"frame\""));
        assert_eq!(
            corners_script(0., 8.),
            "document.getElementById('frame').style.borderRadius='0px 0px 8px 8px'"
        );
        // The classes the edges' script sets are the ones the page has rules for.
        assert!(edges_script(true).contains("classList.add('masked','bars')"));
        assert!(edges_script(false).contains("classList.remove('bars')"));
        assert!(RELAY_PAGE.contains("iframe.bars{--bars:1}"));
        assert!(RELAY_PAGE.contains("iframe.masked{"));
    }

    #[test]
    fn the_back_and_forward_buttons_of_an_activity_are_the_apps() {
        assert_eq!(
            history_button(&json!(3)),
            Some(HostEvent::History { back: true })
        );
        assert_eq!(
            history_button(&json!(4)),
            Some(HostEvent::History { back: false })
        );
        for other in [json!(0), json!(1), json!(2), json!(5), json!("3"), json!(null)] {
            assert_eq!(history_button(&other), None, "{other}");
        }
        assert_eq!(history_key(0xa6), Some(HostEvent::History { back: true }));
        assert_eq!(history_key(0xa7), Some(HostEvent::History { back: false }));
        assert_eq!(history_key(0x25), None, "the left arrow is the page's");
        // The name the frames report under is not one a page could have learned from another.
        let (one, other) = (buttons_script(), buttons_script());
        assert!(!one.contains("__KEY__"));
        assert_ne!(one, other);
    }

    #[test]
    fn player_page_frames_the_player_with_a_referrer_and_the_official_attributes() {
        let page = player_page("https://www.youtube.com/embed/abc?autoplay=1&auto_play=1&pageType=2");
        assert_eq!(PLAYER_URL, "https://discord.com/__gravecord/player");
        let policy = |fix_blocked_embeds| YoutubeEmbedPolicy {
            fix_blocked_embeds,
            block_ads: true,
        };
        assert_eq!(player_url(policy(false)), PLAYER_URL);
        assert_eq!(player_url(policy(true)), UNBLOCKED_PLAYER_URL);
        for policy in [policy(false), policy(true)] {
            let path = player_url(policy).strip_prefix(player_origin(policy));
            assert_eq!(path, Some("/__gravecord/player"));
        }
        assert!(page.contains(
            "<iframe src=\"https://www.youtube.com/embed/abc?autoplay=1&amp;auto_play=1&amp;pageType=2\""
        ));
        assert!(page.contains("referrerpolicy=\"strict-origin-when-cross-origin\""));
        assert!(page.contains("allow=\"autoplay; fullscreen\""));
        assert!(page.contains("allow-same-origin allow-scripts allow-fullscreen"));
        assert!(!page.contains("no-referrer"));
        assert!(!page.contains("<script"));
    }

    #[cfg(windows)]
    #[test]
    fn a_covered_page_goes_on_drawing_only_where_it_would_be_seen() {
        assert!(draws(true, false, || false));
        assert!(!draws(false, false, || true));
        assert!(draws(false, true, || true));
        // Scrolled out of view, or in a minimised window.
        assert!(!draws(false, true, || false));
    }

    #[test]
    fn only_a_relayed_frame_has_the_id_the_relay_looks_for() {
        let address = "https://www.youtube.com/embed/abc";
        assert!(RELAY_SCRIPT.contains("getElementById('frame')"));
        let page = relayed_player_page(address, 8.);
        assert!(page.contains("<iframe id=\"frame\" src="));
        assert!(page.contains("border-radius:8px 8px 0 0"));
        assert!(!page.contains("<script"));
        assert!(!player_page(address).contains("id="));
        assert!(!player_page(address).contains("border-radius"));
    }

    #[test]
    fn player_page_escapes_the_address() {
        let page = player_page("https://x.example/\"><script>alert(1)</script>");
        assert!(!page.contains("<script"));
        assert!(page.contains("&quot;&gt;&lt;script&gt;"));
    }
}
