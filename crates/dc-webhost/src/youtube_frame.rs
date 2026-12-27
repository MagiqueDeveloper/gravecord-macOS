//! What runs inside the frame of a YouTube card's player ([`crate::WebHost::youtube_player`]), and in the page around
//! that frame.
//!
//! `controls=0` only turns YouTube's control bar off: a paused or hovered player still draws the title, the channel,
//! the share arrow, "More videos", the logo and a round button over the picture. The card has all of that itself, so
//! the frame leaves out everything but the picture, its captions and what belongs to an advertisement.
//!
//! The iframe API ([`crate::youtube_player`]) has no word for the quality, the audio tracks and most of what YouTube's
//! own menu offers. The script asks the page's player for them and tells our page alone, in messages that carry
//! `gravecord: 1` ([`crate::youtube_player::Report::Details`]). Every piece is asked for by itself: one the page no
//! longer has is left out, and the rest goes on.
//!
//! After a click on the video the keyboard is the page's, and the app hears nothing of it. YouTube's own keys are off
//! (`disablekb`), as some of them change what no message tells: the script says which of them was pressed, and the card
//! does it.
//!
//! The picture of a moment under the pointer lies over the video, where only a web page can draw: it is an element of
//! the page around the frame, drawn from what the app says (`window.peek`).

/// The script for a player framed in a page of `ours`. It runs in every frame before the frame's own scripts, and does
/// nothing outside of the page around the player and YouTube's own frames.
///
/// The rule of the sheet names what stays instead of what goes, as YouTube renames its overlays: from the body down to
/// the video, whatever stands beside the way to the video is not drawn. While an advertisement plays nothing is hidden
/// at all. The sheet is adopted, not added to the document, so that neither the page's policy nor its scripts take it
/// away. Where a part of the rule is not known, or the page has no video, the frame looks as YouTube made it. The
/// player's error text stays as well: a refusal it reports closes the player, and one it does not report is said there
/// alone. "Stats for nerds" (`info-panel`) is there only when it was asked for.
///
/// A key is only taken where the page does nothing with it itself: not on a link or a button of an advertisement.
///
/// Nothing here runs by the clock: the details go out when a video loads, starts or changes its size, and when they
/// are asked for.
pub(crate) fn script(ours: &str) -> String {
    SCRIPT.replace("__OURS__", &serde_json::Value::from(ours).to_string())
}

const SCRIPT: &str = r#"(function(){
if(window===window.top){
let box,time,name,tile;
const make=(parent,style)=>{const e=document.createElement('div');e.style.cssText=style;return parent.appendChild(e)};
window.peek=d=>{
if(!d){if(box)box.style.opacity=0;return}
if(!box){
box=make(document.documentElement,'position:fixed;left:0;bottom:0;box-sizing:border-box;padding:4px;pointer-events:none;color:#fff;text-align:center;font:500 12px/16px "gg sans",sans-serif;font-variant-numeric:tabular-nums;opacity:0;transition:opacity .1s;transform-origin:0 100%;will-change:transform');
const line='overflow:hidden;white-space:nowrap;text-overflow:ellipsis;padding:0 4px;';
tile=make(box,'margin:0 auto 4px;border-radius:4px;background-repeat:no-repeat;background-color:rgba(255,255,255,.08)');
name=make(box,line);
time=make(box,line);
}
const s=innerWidth/d.across,t=tile.style;
box.style.width=d.width+'px';
box.style.background=d.color;
box.style.borderRadius=d.radius+'px';
box.style.transform=`translate(${d.left*s}px,${-d.above*s}px) scale(${s})`;
t.display=d.layers.length?'':'none';
t.width=d.tile[0]+'px';
t.height=d.tile[1]+'px';
t.backgroundImage=d.layers.map(l=>`url("${l.url}")`).join();
t.backgroundSize=d.layers.map(l=>`${l.size[0]}px ${l.size[1]}px`).join();
t.backgroundPosition=d.layers.map(l=>`${-l.at[0]}px ${-l.at[1]}px`).join();
name.style.display=d.name?'':'none';
name.textContent=d.name;
time.textContent=d.time;
time.style.opacity=d.name?.72:1;
box.style.opacity=1;
};
window.peekFont=data=>document.fonts.add(new FontFace('gg sans',Uint8Array.from(atob(data),c=>c.charCodeAt(0)),{weight:'500'}));
return;
}
if(!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname))return;
try{
const sheet=new CSSStyleSheet();
sheet.replaceSync('html:not(:has(.ad-showing)) :is(body:has(video),body :has(video))>:not(video,:has(video,.video-ads,[class*="ytp-ad"]),.video-ads,[class*="ytp-ad"],[class*="caption"],[class*="ytp-error"],[class*="info-panel"]){display:none!important}');
document.adoptedStyleSheets=[...document.adoptedStyleSheets,sheet];
}catch(_){}
if(window.parent!==window.top)return;
const ours=__OURS__;
const player=()=>document.getElementById('movie_player');
const may=ask=>{try{return ask()}catch(_){}};
const named=track=>Object.values(track).find(v=>v&&typeof v==='object'&&typeof v.name==='string'&&typeof v.id==='string');
const details=p=>({
video:may(()=>p.getVideoData().video_id),
qualities:may(()=>p.getAvailableQualityData().filter(q=>q.isPlayable).map(q=>[q.quality,q.qualityLabel])),
wish:may(()=>p.getUserPlaybackQualityPreference()),
quality:may(()=>p.getPlaybackQuality()),
size:may(()=>{const v=p.querySelector('video');return[v.videoWidth,v.videoHeight]}),
audio:may(()=>{const now=named(p.getAudioTrack()).id;return p.getAvailableAudioTracks().map(named).map(t=>[t.id,t.name,t.id===now])}),
languages:may(()=>p.getOption('captions','translationLanguages').map(l=>[l.languageCode,l.languageName])),
text:may(()=>p.getSubtitlesUserSettings().fontSizeIncrement),
stable:may(()=>p.hasDrcAudioTrack()&&p.getDrcState()===0?p.getDrcUserPreference()===1:null),
loop:may(()=>p.getLoopVideo()),
stats:may(()=>p.isVideoInfoVisible()),
board:may(()=>p.getPlayerResponse().storyboards.playerStoryboardSpecRenderer.spec),
chapters:may(()=>p.getWatchNextResponse().playerOverlays.playerOverlayRenderer.decoratedPlayerBarRenderer.decoratedPlayerBarRenderer.playerBar.multiMarkersPlayerBarRenderer.markersMap.find(m=>m.value.chapters).value.chapters.map(({chapterRenderer:c})=>[c.timeRangeStartMillis,c.title.simpleText||c.title.runs.map(r=>r.text).join('')])),
});
let told='';
const tell=again=>{
const p=player();
if(!p)return;
const said=may(()=>JSON.stringify(details(p)));
if(!said||said===told&&!again)return;
told=said;
window.parent.postMessage({gravecord:1,details:JSON.parse(said)},ours);
};
for(const event of['loadedmetadata','resize','playing'])document.addEventListener(event,()=>tell(),true);
const keys={' ':'space',ArrowLeft:'left',ArrowRight:'right',ArrowUp:'up',ArrowDown:'down'};
window.addEventListener('keydown',e=>{
const key=keys[e.key]||(/^[kjlmcf0-9<>]$/i.test(e.key)?e.key.toLowerCase():'');
if(!key||!e.isTrusted||e.ctrlKey||e.altKey||e.metaKey||e.target.closest?.('a,button,input,textarea,select'))return;
e.preventDefault();
e.stopImmediatePropagation();
if(!e.repeat||/^(left|right|up|down|j|l)$/.test(key))window.parent.postMessage({gravecord:1,key},ours);
},true);
const acts={
tell(){},
quality:(p,to)=>p.setPlaybackQualityRange(to,to),
audio:(p,to)=>p.setAudioTrack(p.getAvailableAudioTracks().find(t=>named(t).id===to)),
text:(p,to)=>p.updateSubtitlesUserSettings({fontSizeIncrement:to}),
stable:(p,to)=>p.setDrcUserPreference(to?1:0),
loop:(p,to)=>p.setLoopVideo(to),
stats:(p,to)=>to?p.showVideoInfo():p.hideVideoInfo(),
};
window.addEventListener('message',e=>{
if(e.source!==window.parent||e.origin!==ours)return;
const m=e.data;
if(!m||m.gravecord!==1||!Object.hasOwn(acts,m.do))return;
e.stopImmediatePropagation();
const p=player();
if(p)may(()=>acts[m.do](p,m.value));
tell(true);
},true);
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "https://media.discordapp.com";

    #[test]
    fn it_runs_in_the_page_around_the_player_and_in_youtubes_frame_alone() {
        let script = script(OURS);
        let at = |part: &str| script.find(part).unwrap_or_else(|| panic!("{part}"));
        let guard = at(r"if(!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname))return;");
        assert!(at("if(window===window.top){") < at("window.peek="));
        assert!(at("window.peek=") < guard && guard < at("CSSStyleSheet"));
        // The frames of advertisements inside the player say nothing.
        assert!(at("if(window.parent!==window.top)return;") < at("postMessage("));
    }

    #[test]
    fn only_our_page_is_obeyed_and_told() {
        let script = script(OURS);
        assert!(script.contains("const ours=\"https://media.discordapp.com\";"));
        assert!(!script.contains("__OURS__"));
        assert_eq!(script.matches("postMessage(").count(), 2);
        assert!(script.contains("details:JSON.parse(said)},ours);"));
        assert!(script.contains("window.parent.postMessage({gravecord:1,key},ours);"));
        assert_eq!(script.matches("addEventListener('message'").count(), 1);
        let hears = &script[script.find("'message'").expect("a listener")..];
        let guard = hears.find("if(e.source!==window.parent||e.origin!==ours)return;");
        assert!(guard.expect("a guard") < hears.find("e.data").expect("a message"));
        for timer in ["setInterval", "setTimeout", "requestAnimationFrame"] {
            assert!(!script.contains(timer), "{timer}");
        }
    }

    #[test]
    fn the_picture_its_captions_and_advertisements_stay() {
        let rule = &SCRIPT[SCRIPT.find("html:not").expect("the rule")..];
        assert!(rule.starts_with("html:not(:has(.ad-showing)) "));
        let stay = &rule[rule.find(">:not(").expect("what stays")..rule.find('{').expect("its end")];
        for kept in [
            "video",
            ":has(video,.video-ads,[class*=\"ytp-ad\"])",
            ",.video-ads,[class*=\"ytp-ad\"],",
            "[class*=\"caption\"]",
            "[class*=\"ytp-error\"]",
        ] {
            assert!(stay.contains(kept), "{kept}");
        }
    }
}
