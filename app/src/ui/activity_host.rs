//! The running activity's page: a `dc-webhost` child surface over the call view's stage, the Embedded App SDK bridge
//! behind it, and the answers to the commands that need the network or the user.
//!
//! Compositing (Appendix C spike 5): the surface paints above GPUI, so it is hidden whenever one of the app's overlays
//! (a menu, a modal, the shelf) is open.
//!
//! With the call view off screen the page is in the floating window, which moves, docks and resizes as the video one
//! does (`video_pip.rs`). Who gets a press on the page there is the page's own choice (module 449571):
//!
//! - It gets none unless it asked for them. The official iframe has `pointer-events: none`
//!   (`pipNonInteractive_t1zeBE`) under a shield as large as the window (`activitySensor_t1zeBE`): a press anywhere
//!   drags the window and a double click goes to the activity's channel. The surface is a window of its own whose
//!   presses never come to gpui, so it lets the pointer through ([`WebHost::set_click_through`]) and the window's card
//!   takes it. The controls lie over the page, as in the official client. Nothing gpui draws can be over the surface,
//!   so the page itself turns see-through at its upper and lower edge while they show ([`WebHost::fade_edges`]): the
//!   window's black card and the controls on it come through there, and the page neither moves nor changes size.
//! - One that sent `SET_CONFIG {use_interactive_pip: true}` keeps its presses. It fills the window under a 12px black
//!   strip (`pipHeader_W1lBQu`, module 56129), and the strip is what drags. The pointer on it opens the 40px header
//!   with the controls. The official header opens over the page; here it opens upwards and the page neither moves nor
//!   changes size.
//!
//! A click in a page that takes the pointer gives it the keyboard too, as its iframe gets it. The app's shortcuts come
//! back from there ([`HostEvent::Shortcut`]) and act in the main window; every other key is the page's. The mouse's back
//! and forward buttons come back too ([`HostEvent::History`]), and the page does not move in its own history.
//!
//! Popped out (the call it runs in, or the activity alone, `activity_popout.rs`) the page is a child of that window
//! ([`Place::Outside`]). A surface cannot change its owner, so on the way there and back the page opens again with a
//! new ticket, as the official client reloads it ("Reload Activity", modules 47294 and 735168).

use super::activity_launch::ACTIVITY_PREFIX;
use super::tooltip::{Side, Tip};
use super::video_pip::{self, PipFrame, PipWindowKind};
use super::{Root, color, icon};
use crate::net::Request;
use crate::parity::Parity;
use dc_state::Id;
use dc_webhost::sdk::{self, Action, Ask, Bridge};
use dc_webhost::{Area, HostEvent, Placement, WebHost};
use gpui::{AnyElement, Context, FontWeight, Task, Window, div, img, prelude::*, px};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;

/// The activity stage's box among the boxes tested for layers over them (`web_frames.rs`).
pub(super) const STAGE_ANCHOR: &str = "activity-stage-web";
/// The floating window's page among the same boxes: it follows that box's paint.
pub(super) const PIP_ANCHOR: &str = "activity-pip-web";
/// `pipHeader_W1lBQu` and `pipHeaderContentOpen_W1lBQu`: the strip over the page, and open.
const HEADER: f32 = 12.;
const HEADER_OPEN: f32 = 40.;
pub(super) const HEADER_LIFT: f32 = HEADER_OPEN - HEADER;
/// The rows of the controls over the page: 24px in the 8px padding of `videoControls_qOjco6`.
const CONTROLS: f32 = 40.;
const POLL: Duration = Duration::from_millis(40);
#[cfg(target_os = "macos")]
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// Where in its window the activity's page is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// On the stage of the main window: the call view, a text channel, the whole window.
    Stage,
    /// In the floating window of the main window.
    Floating,
    /// In a popped-out window.
    Outside,
}

pub(crate) struct ActivityHost {
    web: WebHost,
    bridge: Bridge,
    ctx: sdk::Context,
    url: String,
    launch_id: String,
    ready: bool,
    #[cfg(target_os = "macos")]
    started: std::time::Instant,
    visible: bool,
    bounds: Placement,
    viewport: (i32, i32),
    /// The app's window the page is in, and where in it.
    window: gpui::WindowId,
    place: Place,
    /// The radius the page's upper and lower corners have.
    corners: (f32, f32),
    /// The pointer goes through the page.
    click_through: bool,
    /// The page's edges let the controls through.
    faded: bool,
    /// Commands waiting for an answer: nonce to (command, the token the page handed over).
    pending: HashMap<String, (String, Option<String>)>,
    /// The commands the page sent, for the harness.
    seen: Vec<String>,
    _poll: Task<()>,
}

/// A user as the SDK commands carry one (module 639621): `flags` and `public_flags` are both the public flags,
/// `premium_type` is always 0.
fn user_json(user: &dc_state::User) -> Value {
    // 574165: a decoration needs its SKU and its asset.
    let decoration = user
        .avatar_decoration
        .as_deref()
        .and_then(|decoration| {
            Some(json!({
                "asset": decoration.asset.as_deref()?,
                "sku_id": decoration.sku_id.to_string(),
                "expires_at": decoration.expires_at,
            }))
        })
        .unwrap_or(Value::Null);
    json!({
        "id": user.id.to_string(),
        "username": user.username,
        "discriminator": user.discriminator,
        "global_name": user.global_name,
        "avatar": user.avatar,
        "avatar_decoration_data": decoration,
        "bot": user.bot,
        "flags": user.public_flags,
        "public_flags": user.public_flags,
        "premium_type": 0,
    })
}

/// Whether the application's bot is a member of the activity's guild (the `bot` scope of 596339's handshake): never
/// outside a guild or for an application without a bot, yes when the member list has it, and `None` when that cannot
/// be told (the bot is not known yet, or the member list has not loaded it).
fn bot_membership(
    guild: Option<dc_state::Id>,
    bot: Option<&Option<dc_state::Id>>,
    is_member: impl Fn(dc_state::Id, dc_state::Id) -> bool,
) -> Option<bool> {
    let Some(guild) = guild else {
        return Some(false);
    };
    match bot {
        Some(None) => Some(false),
        Some(Some(bot)) if is_member(guild, *bot) => Some(true),
        _ => None,
    }
}

/// `{quest_id, is_enrolled, enrolled_at}` (`Ra` of module 596339).
fn quest_enrollment_payload(quest: &dc_state::quests::Quest) -> Value {
    let enrolled_at = quest
        .user_status
        .as_ref()
        .and_then(|u| u.enrolled_at.as_deref());
    json!({
        "quest_id": quest.id,
        "is_enrolled": enrolled_at.is_some(),
        "enrolled_at": enrolled_at,
    })
}

/// The answer to `GET_QUEST` (module 596339): every quest of `jm(quests, applicationId, true)`, sorted by enrollment
/// with unenrolled ones last, and the first one told. Completed quests stay eligible.
pub(super) fn get_quest_reply(
    store: &dc_state::quests::QuestStore,
    application_id: &str,
    now_ms: i64,
) -> Option<Value> {
    let enrolled_ms = |quest: &dc_state::quests::Quest| {
        quest
            .user_status
            .as_ref()
            .and_then(|u| u.enrolled_at.as_deref())
            .map(|at| {
                chrono::DateTime::parse_from_rfc3339(at)
                    .map(|t| t.timestamp_millis())
                    .unwrap_or_default()
            })
    };
    let mut quests = store.activity_quests_for(application_id, now_ms, true);
    // `Array.prototype.sort` is stable, as is `sort_by`.
    quests.sort_by(|a, b| match (enrolled_ms(a), enrolled_ms(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => a.cmp(&b),
    });
    let quest = quests.first()?;
    let status = quest.user_status.as_ref();
    Some(json!({
        "quest_id": quest.id,
        "enrolled_at": status.and_then(|u| u.enrolled_at.as_deref()),
        "completed_at": status.and_then(|u| u.completed_at.as_deref()),
        "external_cta_url": quest.config.cta_link,
    }))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

impl ActivityHost {
    /// For the capture harness: created, relay ready, handshake done, authenticated, where its window is on the
    /// screen, commands seen.
    #[cfg(feature = "capture")]
    pub(super) fn state(&self) -> String {
        let surface = self.web.shown();
        let on_screen = surface.visible.then_some(surface.screen);
        format!(
            "ready={} handshake={} authed={} visible={} at={on_screen:?} commands={}",
            self.ready,
            self.bridge.origin().is_some(),
            self.bridge.authenticated(),
            self.visible,
            self.seen.join(",")
        )
    }
}

/// `renderTime` of the elapsed counter (module 492684): hours only when there are some, every part two digits.
pub(super) fn elapsed_text(seconds: u64) -> String {
    let (hours, minutes, seconds) = ((seconds / 3600) % 24, (seconds / 60) % 60, seconds % 60);
    let duration = if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    };
    dc_intl::format("M9Fexd", &[("duration", duration.into())])
}

/// The applications whose page fills the stage instead of a 16:9 box (`xW` of module 487887, read by module 216418).
const LEGACY_RESPONSIVE: [&str; 11] = [
    "1037680572660727838",
    "235088799074484224",
    "1007373802981822582",
    "1067803140071620628",
    "1194351737264406548",
    "1245041113882955918",
    "1245040907732910201",
    "1245040436427489471",
    "1208090049871351890",
    "1235205910863806484",
    "1227719606223765687",
];

/// Where the focused activity is in a call area, and where the Hide Members pill under it starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StageBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub toggle_top: Option<f32>,
}

/// Module 699707 for an `ACTIVITY` participant: without the member strip the stage keeps 120px clear above and under
/// it (72 + 48), 80px in an area of at most 384px (which has neither strip nor pill). With the strip it keeps 140px
/// (72 + 68) and sits 60px up, 8px over the strip. It is 16:9, or (`fills`) as wide as the area. The pill starts 8px
/// under it, 16px with the strip.
pub(super) fn activity_stage_box(width: f32, height: f32, strip: bool, fills: bool) -> StageBox {
    let tall = height > 384.;
    let (top, bottom) = if strip {
        (80., height - 200.)
    } else if tall {
        (120., height - 120.)
    } else {
        (80., height - 80.)
    };
    let room = (bottom - top).max(1.);
    let wide = room * 16. / 9.;
    let (stage_width, stage_height) = if fills {
        (width, room)
    } else if wide <= width {
        (wide, room.floor())
    } else {
        (width, (width * 9. / 16.).floor().max(1.))
    };
    let stage_top = top + ((room - stage_height) / 2.).max(0.);
    StageBox {
        left: ((width - stage_width) / 2.).max(0.),
        top: stage_top,
        width: stage_width,
        height: stage_height,
        toggle_top: tall.then_some(stage_top + stage_height + if strip { 16. } else { 8. }),
    }
}

impl Root {
    /// The name of the activity this session has open, "Activity" while it is not known.
    pub(super) fn running_activity_name(&self) -> Option<String> {
        let running = self.activities.running.as_ref()?;
        Some(if running.name.is_empty() {
            self.activity_name(&running.application_id)
                .unwrap_or_else(|| dc_intl::tr("Activity").to_owned())
        } else {
            running.name.clone()
        })
    }

    /// The open activity's application and its name.
    fn running_application(&self) -> Option<(String, String)> {
        let running = self.activities.running.as_ref()?;
        Some((running.application_id.clone(), self.running_activity_name()?))
    }

    /// Whether the activity this session has open runs in `channel` and is the selected participant of its call.
    pub(super) fn activity_focused_in(&self, channel: Id) -> bool {
        self.vv.focus.on_activity()
            && self
                .activities
                .running
                .as_ref()
                .is_some_and(|running| running.channel == channel)
    }

    /// Module 216418: whether the open activity's page fills the stage's width (`legacy_responsive_aspect_ratio` of its
    /// `embedded_activity_config`, or one of the applications named in 487887).
    pub(super) fn activity_fills_stage(&self) -> bool {
        let Some(running) = self.activities.running.as_ref() else {
            return false;
        };
        let app = running.application_id.as_str();
        let guild = Some(running.guild).filter(|guild| *guild != 0);
        LEGACY_RESPONSIVE.contains(&app)
            || self
                .fetched
                .get(&super::activity_shelf::shelf_key(guild))
                .and_then(|body| body["activities"].as_array())
                .is_some_and(|configs| {
                    configs.iter().any(|config| {
                        config["application_id"].as_str() == Some(app)
                            && config["legacy_responsive_aspect_ratio"].as_bool() == Some(true)
                    })
                })
    }

    /// Goes to the channel of the open activity and selects it (module 748975).
    pub(super) fn show_running_activity(&mut self, cx: &mut Context<Self>) {
        let Some((guild, channel)) = self
            .activities
            .running
            .as_ref()
            .map(|running| (running.guild, running.channel))
        else {
            return;
        };
        self.open_activity_stage(guild, channel, cx);
    }

    /// Whether `channel` is a voice channel of `guild`.
    pub(super) fn is_guild_voice(&self, guild: Id, channel: Id) -> bool {
        self.stores.guild(guild).is_some_and(|known| {
            known
                .channels
                .iter()
                .any(|found| found.id == channel && found.kind == dc_state::ChannelKind::Voice)
        })
    }

    /// `panel_8eCwJY activityPanel`: the visible game first, otherwise the embedded activity and Leave. It sits
    /// above the call panel (golden: 57px, a 12px pad, the 32px row, a 1px rule).
    pub(super) fn activity_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if (!cfg!(target_os = "macos") || self.activities.running.is_none())
            && let Some(panel) = self.running_game_panel(cx)
        {
            return Some(panel);
        }
        let running = self.activities.running.as_ref()?;
        let app = running.application_id.clone();
        let name = self.running_activity_name().unwrap_or_default();
        let picture = self.images.get(&format!("shelf-icon:{app}")).cloned();
        let elapsed = elapsed_text(running.started.elapsed().as_secs());
        let invite_app = app.clone();
        let invite_name = name.clone();
        let invite_btn = self.with_tip(
            "activity-invite-tip",
            Tip::text(dc_intl::t("6F9ivu"), Side::Top),
            div()
                .id("activity-invite-play")
                .size(px(32.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(icon("user_plus", 18., "--interactive-icon-default"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let is_private = this
                        .stores
                        .me()
                        .and_then(|u| this.stores.known_status(u.id))
                        .is_some_and(|s| s == "invisible");
                    this.open_activity_invite_modal(
                        invite_app.clone(),
                        invite_name.clone(),
                        format!("party-{}", invite_app),
                        is_private,
                        cx,
                    );
                })),
            cx,
        );
        let leave = self.with_tip(
            "activity-leave-tip",
            Tip::text(dc_intl::tr("Leave Activity"), Side::Top),
            div()
                .id("activity-leave")
                .size(px(32.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(icon("activity_leave", 20., "--interactive-icon-default"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.leave_activity_by_hand(cx);
                    cx.notify();
                })),
            cx,
        );
        #[cfg(target_os = "macos")]
        let open = {
            let (guild, channel) = (running.guild, running.channel);
            self.with_tip(
                "activity-panel-open-tip",
                Tip::body(super::tooltip::Body::Text(panel_open_label(&name).into()), Side::Top),
                div()
                    .id("activity-panel-open")
                    .size(px(32.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--interactive-background-hover")))
                    .child(icon("maximize", 18., "--interactive-icon-default"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_activity_stage(guild, channel, cx);
                    })),
                cx,
            )
            .into_any_element()
        };
        let buttons = div().flex_none().flex().items_center().gap(px(4.)).child(invite_btn);
        #[cfg(target_os = "macos")]
        let buttons = buttons.child(open);
        Some(
            div()
                .parity_below("activity-panel", 1.)
                .id("activity-panel")
                .w_full()
                .h(px(57.))
                .flex_none()
                .px(px(12.))
                .py(px(12.))
                .when_some(super::settings::client_theme::panel_fill(), |panel, fill| {
                    panel.bg(fill)
                })
                .border_b_1()
                .border_color(color("--background-mod-subtle"))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .size(px(32.))
                                .flex_none()
                                .rounded(px(8.))
                                .overflow_hidden()
                                .children(
                                    picture
                                        .map(|picture| img(picture).size(px(32.)).rounded(px(8.))),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(16.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-strong"))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .line_height(px(13.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-subtle"))
                                        .child(elapsed),
                                ),
                        ),
                )
                .child(buttons.child(leave))
                .into_any_element(),
        )
    }

    /// Whether the open activity takes the pointer in the floating window (`config.useInteractivePIP`).
    pub(super) fn activity_pip_interactive(&self) -> bool {
        self.activities
            .running
            .as_ref()
            .is_some_and(|running| running.interactive_pip)
    }

    /// Whether the floating window's controls stay whatever the pointer does.
    fn activity_pip_wanted(&self) -> bool {
        #[cfg(feature = "capture")]
        let pinned = self.activities.pip_controls_pinned;
        #[cfg(not(feature = "capture"))]
        let pinned = cfg!(target_os = "macos");
        pinned || self.pip_held() || self.video_pip.switcher
    }

    /// Whether the controls lie over a page that leaves the pointer to the floating window.
    pub(super) fn activity_pip_covered(&self) -> bool {
        self.activities.pip
            && !self.activity_pip_interactive()
            && (self.activity_pip_wanted() || !self.pip_idle(PipWindowKind::Activity))
    }

    /// The activity's floating window (module 449571), or the spinner in it until the page has an address: the page
    /// with its controls over it ([`Root::activity_pip_shielded`]), or under the header of module 56129 (`tM`) for a
    /// page that takes the pointer.
    pub(super) fn activity_pip_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // The video window takes the place first (`pipVideoWindow ?? pipActivityWindow`, module 197808), unless the
        // user switched to Activity via module 6155 (`PictureInPictureStore`).
        if !self.activities.pip
            || self.pip_under_layer()
            || self.video_pip_shown()
            || (cfg!(target_os = "macos") && self.activities.stage_seen)
        {
            return None;
        }
        let running = self.activities.running.as_ref()?;
        let size = window.viewport_size();
        let max = (f32::from(size.width), f32::from(size.height));
        let rect = self.pip_drawn(PipWindowKind::Activity, max);
        let (x, y, width, height) = rect;
        if !running.interactive_pip {
            return Some(self.activity_pip_shielded(running, rect, max, cx));
        }
        let open = self.activity_pip_wanted() || self.pip_pointed(window);
        let lift = if open { HEADER_LIFT } else { 0. };

        let mut over: Vec<AnyElement> = Vec::new();
        let header = div()
            .id("activity-pip-header")
            .debug_selector(|| "activity-pip-header".to_owned())
            .h(px(HEADER + lift))
            .w_full()
            .px(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                this.video_pip.over_header = *over;
                cx.notify();
            }));
        let header = if open {
            let switcher = self
                .activity_pip_switcher((x + width, y + HEADER), cx)
                .map(|(button, menu)| {
                    over.extend(menu);
                    button
                });
            header
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .flex()
                        .justify_between()
                        .overflow_hidden()
                        .child(self.pip_title(
                            "activity-pip-title",
                            self.activity_pip_title(running),
                            |this, cx| this.show_running_activity(cx),
                            cx,
                        ))
                        .children(switcher),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .children(self.activity_pip_buttons(running, cx)),
                )
        } else {
            header.child(video_pip::dark_icon("more_horizontal", 12., "--white"))
        };

        // The page is laid out at the size the window is on its way to (`iframe_t1zeBE` has no transition of its own)
        // and shows as far as the window goes.
        let page = if running.page().is_some() {
            let (_, target) = self.pip_rect(PipWindowKind::Activity, max).0;
            over.insert(
                0,
                self.activity_pip_page((x, y + HEADER, width, height - HEADER), target - HEADER),
            );
            None
        } else {
            Some(
                div()
                    .h(px(height - HEADER))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(super::voice_view::spinner())
                    .into_any_element(),
            )
        };
        let mut inside = vec![header.into_any_element()];
        inside.extend(page);
        Some(self.pip_frame(
            PipFrame {
                kind: PipWindowKind::Activity,
                rect,
                lift,
                inside,
                over,
                max,
            },
            |this, cx| this.show_running_activity(cx),
            cx,
        ))
    }

    /// The page's box where it shows, `(left, top, width, height)` in the app's window: the page is `whole` high.
    fn activity_pip_page(
        &self,
        (left, top, width, height): (f32, f32, f32, f32),
        whole: f32,
    ) -> AnyElement {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(whole))
                    .child(self.web_frames.probe_stage(PIP_ANCHOR.to_owned())),
            )
            .into_any_element()
    }

    /// The floating window of an activity that leaves the pointer to it (`gE` and `Mp` of module 56129): the page over
    /// all of it, and while the controls show ([`Root::activity_pip_covered`]) the title at the top, and at the bottom
    /// who is in it, the camera and Pop Out of the call it runs in, and Leave Activity.
    fn activity_pip_shielded(
        &self,
        running: &super::activity_launch::Running,
        rect: (f32, f32, f32, f32),
        max: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (x, y, width, _) = rect;
        let open = self.activity_pip_covered();
        // `videoControls_qOjco6`: the controls come and go in 200ms, as the page's edges do.
        let shown = super::motion::value(
            super::motion::key("activity-pip:controls"),
            if open { 1. } else { 0. },
            super::motion::css(200., super::motion::Ease::EaseInOut).full_motion(),
        );
        let mut over: Vec<AnyElement> = Vec::new();
        let mut inside: Vec<AnyElement> = Vec::new();
        if running.page().is_some() {
            let (_, target) = self.pip_rect(PipWindowKind::Activity, max).0;
            over.push(self.activity_pip_page(rect, target));
        } else {
            inside.push(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(super::voice_view::spinner())
                    .into_any_element(),
            );
        }
        if shown > 0. {
            let switcher = self
                .activity_pip_switcher((x + width, y + CONTROLS), cx)
                .map(|(button, menu)| {
                    over.extend(menu);
                    button
                });
            let row = || {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .h(px(CONTROLS))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .opacity(shown)
            };
            inside.push(
                row()
                    .top_0()
                    .child(self.pip_title(
                        "activity-pip-title",
                        self.activity_pip_title(running),
                        |this, cx| this.show_running_activity(cx),
                        cx,
                    ))
                    .children(switcher)
                    .into_any_element(),
            );
            let leave = self.video_pip_button(
                "activity-pip-leave",
                dc_intl::t("R/FK4A").to_owned(),
                // `rightPipIcon_W1lBQu`. The page is over a tooltip above the button.
                (16., Side::Bottom),
                video_pip::control_icon("activity_leave").into_any_element(),
                |this, _, cx| this.leave_activity_by_hand(cx),
                cx,
            );
            // Module 128286. `Mp`, the window without the call, has none.
            let popout = self
                .call
                .as_ref()
                .is_some_and(|call| call.channel == running.channel)
                .then(|| {
                    self.video_pip_button(
                        "activity-pip-popout",
                        dc_intl::t("JzWezz").to_owned(),
                        (16., Side::Bottom),
                        video_pip::control_icon("voice_view_popout").into_any_element(),
                        |this, window, cx| {
                            this.vv.focus.activity();
                            this.toggle_call_popout(window, cx);
                        },
                        cx,
                    )
                });
            inside.push(
                row()
                    .bottom_0()
                    .child(self.activity_pip_people(running, cx))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .children(popout)
                            .child(leave),
                    )
                    .into_any_element(),
            );
        }
        self.pip_frame(
            PipFrame {
                kind: PipWindowKind::Activity,
                rect,
                lift: 0.,
                inside,
                over,
                max,
            },
            |this, cx| this.show_running_activity(cx),
            cx,
        )
    }

    /// The bottom left of the window. In the call the activity runs in (`gE`): the camera button and the number of
    /// people. For an activity of a text channel (`Mp`): up to three avatars.
    fn activity_pip_people(
        &self,
        running: &super::activity_launch::Running,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let users = running.instance.people();
        let left = div().flex_none().flex().items_center();
        let Some(call) = self
            .call
            .as_ref()
            .filter(|call| call.channel == running.channel)
        else {
            let guild = Some(running.guild).filter(|guild| *guild != 0);
            return left
                .debug_selector(|| "activity-pip-avatars".to_owned())
                .child(self.user_summary_max(guild, &users, 3, super::video_pip::dark("--black")));
        };
        let on = call.camera;
        // `r` of module 704877: a private call, or a channel that allows video.
        let allowed = self.game_stream_allowed();
        let icon = format!("activity-pip-camera-{}", running.channel);
        let button = div()
            .id("activity-pip-camera")
            .debug_selector(|| "activity-pip-camera".to_owned())
            .size(px(24.))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(super::lottie_icon::icon(
                &icon,
                super::lottie_icon::Anim::Camera,
                Some(if on { "disable" } else { "enable" }),
                24.,
                super::video_pip::dark(if on {
                    "--interactive-text-active"
                } else {
                    "--interactive-text-default"
                }),
            ));
        // `disabled: !enabled && !hasPermission` (module 970636).
        let button = if on || allowed {
            button
                .cursor_pointer()
                .on_hover(super::voice_view::lottie_hover(icon, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.voice_camera_clicked(cx);
                    cx.notify();
                }))
        } else {
            button.cursor_not_allowed().opacity(0.5)
        };
        let label = dc_intl::t(camera_label(on, allowed));
        left.child(
            // `leftPipIcon_W1lBQu`.
            div().mr(px(16.)).child(self.with_tip(
                "activity-pip-camera-tip",
                super::tooltip::Tip::body(
                    super::tooltip::Body::Text(label.to_owned().into()),
                    Side::Bottom,
                ),
                button,
                cx,
            )),
        )
        .children(self.activity_users_compact(&users, running.channel, cx))
    }

    fn activity_pip_title(&self, running: &super::activity_launch::Running) -> String {
        let app = Some(running.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| self.activity_name(&running.application_id));
        let channel = self
            .stores
            .guild(running.guild)
            .and_then(|g| g.channels.iter().find(|c| c.id == running.channel))
            .map(|c| c.name.as_str());
        match pip_activity_title(app.as_deref(), channel) {
            "" => dc_intl::tr("Activity").to_owned(),
            title => title.to_owned(),
        }
    }

    /// The buttons on the header's right: expand or collapse (not for an activity of a text channel), the app's
    /// overflow menu, and Leave Activity.
    fn activity_pip_buttons(
        &self,
        running: &super::activity_launch::Running,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        if self
            .call
            .as_ref()
            .is_some_and(|call| call.channel == running.channel)
        {
            let tall = self.activities.pip_tall;
            // `arrowIcon_W1lBQu`: the small down chevron, turned to the right while collapsed.
            let turned = gpui::percentage(if tall { 0. } else { 0.75 });
            buttons.push(
                self.video_pip_button(
                    "activity-pip-expand",
                    pip_expand_aria_label(tall).to_owned(),
                    (6., Side::Top),
                    video_pip::control_icon("chevron_down")
                        .with_transformation(gpui::Transformation::rotate(turned))
                        .into_any_element(),
                    |this, _, _| this.activities.pip_tall = !this.activities.pip_tall,
                    cx,
                ),
            );
        }
        if let Some(app_id) = running
            .application_id
            .parse::<Id>()
            .ok()
            .filter(|id| *id != 0)
        {
            buttons.push(self.video_pip_button(
                "activity-pip-more",
                dc_intl::t("SS9Y6P").to_owned(),
                (6., Side::Top),
                video_pip::control_icon("more_horizontal").into_any_element(),
                move |this, window, cx| {
                    this.open_context_menu(
                        super::context_menu::Target::ActivityPopoutOverflow {
                            app_id,
                            show_device_permissions: false,
                        },
                        window.mouse_position(),
                        cx,
                    );
                },
                cx,
            ));
        }
        // `leaveActivityIcon_W1lBQu`.
        buttons.push(self.video_pip_button(
            "activity-pip-leave",
            dc_intl::t("R/FK4A").to_owned(),
            (6., Side::Top),
            video_pip::control_icon("activity_leave").into_any_element(),
            |this, _, cx| this.leave_activity_by_hand(cx),
            cx,
        ));
        buttons
    }

    fn activity_context(&self) -> Option<sdk::Context> {
        let running = self.activities.running.as_ref()?;
        let me = self.stores.current_user.as_ref()?;
        let guild_id = Some(running.guild).filter(|g| *g != 0);
        let guild = guild_id.and_then(|gid| self.stores.guild(gid));
        let channel_id = Some(running.channel).filter(|c| *c != 0);

        let participants = running
            .instance
            .participants
            .iter()
            .filter_map(|p| p.user_id.parse::<u64>().ok())
            .filter_map(|id| {
                self.stores
                    .users
                    .get(&id)
                    .cloned()
                    .or_else(|| Some(me.clone()).filter(|me| me.id == id))
            })
            .map(|user| {
                let mut val = user_json(&user);
                let nick = guild_id
                    .and_then(|gid| self.stores.members.get(gid, user.id))
                    .and_then(|m| m.nick.as_deref());
                val["nickname"] = json!(nick);
                val
            })
            .collect();

        // The guild keeps the hub's private channel outside its normal channel list.
        let activity_channel = guild.and_then(|g| {
            g.channels
                .iter()
                .chain(g.guild_space_channel.as_deref())
                .find(|ch| Some(ch.id) == channel_id)
        });
        let channel = channel_id.and_then(|cid| {
            if let Some(g) = guild {
                if let Some(ch) = activity_channel {
                    return Some(json!({
                        "id": ch.id.to_string(),
                        "guild_id": g.id.to_string(),
                        "name": ch.name,
                        "type": ch.kind.as_u64(),
                        "topic": ch.topic,
                        "bitrate": ch.bitrate,
                        "user_limit": ch.user_limit,
                        "position": ch.position,
                        "voice_states": [],
                        "messages": [],
                    }));
                }
                if let Some(thread) = g.threads.iter().find(|t| t.id == cid) {
                    return Some(json!({
                        "id": thread.id.to_string(),
                        "guild_id": g.id.to_string(),
                        "name": thread.name,
                        "type": thread.kind,
                        "topic": null,
                        "bitrate": 0,
                        "user_limit": 0,
                        "position": 0,
                        "voice_states": [],
                        "messages": [],
                    }));
                }
            }
            self.stores
                .private_channels
                .iter()
                .find(|c| c.id == cid)
                .map(|dm| {
                    json!({
                        "id": dm.id.to_string(),
                        "guild_id": null,
                        "name": dm.name,
                        "type": dm.kind,
                        "topic": null,
                        "bitrate": 0,
                        "user_limit": 0,
                        "position": 0,
                        "voice_states": [],
                        "messages": [],
                    })
                })
        });

        let guild_json = guild.map(|g| {
            let icon_url = g
                .icon
                .as_ref()
                .map(|h| format!("https://cdn.discordapp.com/icons/{}/{h}.webp", g.id));
            json!({
                "id": g.id.to_string(),
                "name": g.name,
                "icon_url": icon_url,
                "members": [],
            })
        });

        let guild_channels = guild
            .map(|g| {
                g.channels
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id.to_string(),
                            "name": c.name,
                            "type": c.kind.as_u64(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let channel_permissions = match (guild, self.stores.me()) {
            (Some(g), Some(me_perms)) => {
                let perm_ch = channel_id.and_then(|cid| {
                    activity_channel.or_else(|| {
                        g.threads
                            .iter()
                            .find(|t| t.id == cid)
                            .and_then(|t| g.channels.iter().find(|c| c.id == t.parent_id))
                    })
                });
                let bits = match perm_ch {
                    Some(ch) => dc_state::permissions::channel_permissions(g, ch, me_perms),
                    None => dc_state::permissions::guild_permissions(g, me_perms),
                };
                bits.to_string()
            }
            _ => "0".to_owned(),
        };

        let current_guild_member = guild_id.map(|gid| {
            self.stores
                .members
                .get(gid, me.id)
                .map(dc_state::members::Member::to_cache_value)
                .unwrap_or_else(|| {
                    let roles: Vec<String> = guild
                        .map(|g| g.my_roles.iter().map(dc_state::Id::to_string).collect())
                        .unwrap_or_default();
                    json!({
                        "user": user_json(me),
                        "roles": roles,
                        "nick": null,
                        "avatar": null,
                    })
                })
        });

        let guild_members = guild_id
            .map(|gid| {
                self.stores
                    .members
                    .of(gid)
                    .iter()
                    .take(250)
                    .map(dc_state::members::Member::to_cache_value)
                    .collect()
            })
            .unwrap_or_default();

        let relationships = self
            .stores
            .relationships
            .iter()
            .map(|(&uid, &kind)| {
                json!({
                    "id": uid.to_string(),
                    "type": kind,
                    "nickname": self.stores.friend_nickname(uid),
                    "user": self.stores.users.get(&uid).map(user_json),
                })
            })
            .collect();

        Some(sdk::Context {
            application_id: running.application_id.clone(),
            application_name: self.running_activity_name().unwrap_or_default(),
            party_privacy: crate::rpc::party_privacy(),
            bot_member: bot_membership(
                guild_id,
                self.activities.bot_users.get(&running.application_id),
                |gid, bot| self.stores.members.get(gid, bot).is_some(),
            ),
            origin: super::activity_launch::activity_origin(&running.application_id),
            frame_id: running.frame_id.clone(),
            user: user_json(me),
            channel_id: running.instance.channel_id.clone(),
            guild_id: running.instance.guild_id.clone(),
            participants,
            locale: dc_intl::locale().to_owned(),
            cdn_host: "cdn.discordapp.com".to_owned(),
            api_endpoint: "//discord.com/api".to_owned(),
            custom_id: None,
            referrer_id: None,
            channel,
            guild: guild_json,
            guild_channels,
            channel_permissions,
            current_guild_member,
            guild_members,
            relationships,
        })
    }

    /// Whether one of the app's own overlays is up (the surface would cover it).
    fn overlay_open(&self, _pip: bool) -> bool {
        self.vv.menu.is_some()
            || self.activity_shelf.is_some()
            || self.activities.dialog_open()
            || self.oauth_open()
            || self.voice_dialog_open()
            || self.quick_switcher.is_some()
            || self.rest_captcha.is_some()
    }

    /// The call view's stage in window coordinates, as the last frame painted it.
    fn activity_stage(&self) -> Option<(f32, f32, f32, f32)> {
        let bounds = self.tip_anchors.borrow().get("activity-stage").copied()?;
        Some((
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        ))
    }

    pub(super) fn open_activity_stage(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        self.activities.text_stage_minimized = false;
        self.vv.focus.activity();
        // Selecting a hub's private channel would unmount its whiteboard.
        #[cfg(target_os = "macos")]
        if self.is_server_hub_channel(guild, channel) {
            cx.notify();
            return;
        }
        if channel == 0 {
            cx.notify();
            return;
        }
        if guild == 0 {
            self.select_home(Some(channel));
        } else if self.is_guild_voice(guild, channel) {
            self.open_voice_view(guild, channel, cx);
        } else {
            self.select(guild, Some(channel));
            #[cfg(target_os = "macos")]
            self.request_images();
        }
        cx.notify();
    }

    pub(super) fn activity_text_stage_open(&self) -> bool {
        cfg!(target_os = "macos")
            && self.activity_window().is_none()
            && self.activities.expanded_in(self.channel)
            && !self.call.as_ref().is_some_and(|call| Some(call.channel) == self.channel)
            && !self.voice_view_open()
    }

    pub(super) fn activity_text_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(running) = self.activities.running.as_ref() else {
            return div().into_any_element();
        };
        self.activities.stage_seen = true;
        if self.activities.pip {
            // The next frame has the new stage bounds from the canvas probe.
            window.request_animation_frame();
        }
        let name = if running.name.is_empty() {
            self.activities
                .names
                .get(&running.application_id)
                .cloned()
                .unwrap_or_else(|| "Activity".into())
        } else {
            running.name.clone()
        };
        let control = |id: &'static str, glyph: &str, label: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .role(gpui::Role::Button)
                .aria_label(gpui::SharedString::new_static(label))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(icon(glyph, 18., "--interactive-icon-default"))
        };
        let minimize = control("text-activity-minimize", "minimize", "Minimize Activity")
            .on_click(cx.listener(|this, _, _, cx| {
                this.activities.text_stage_minimized = true;
                this.activities.stage_seen = false;
                if let Some(host) = this.activities.host.as_mut() {
                    host.web.set_visible(false);
                    host.visible = false;
                }
                cx.notify();
            }));
        let leave = control("text-activity-close", "close", dc_intl::t("VkMnR2"))
            .on_click(cx.listener(|this, _, _, cx| this.leave_activity_by_hand(cx)));
        div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .bg(color("--background-base-lower"))
            .child(
                div()
                    .flex_none()
                    .h(px(48.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .border_b_1()
                    .border_color(color("--border-subtle"))
                    .child(div().flex_1().font_weight(FontWeight(600.)).child(name))
                    .child(minimize)
                    .child(self.activity_popout_button(cx))
                    .child(leave),
            )
            .child(div().flex_1().min_h(px(0.)).relative().child(self.activity_page_box()))
            .into_any_element()
    }

    /// The activity's page goes out of sight until the stage is drawn again; it keeps running.
    pub(super) fn activity_host_hide(&mut self) {
        if let Some(host) = self.activities.host.as_mut() {
            host.web.set_visible(false);
            host.visible = false;
        }
    }

    /// Makes the page match `activities.running`: created once its URL is known and the stage has been painted,
    /// placed on the stage, hidden under overlays, dropped when the activity ends. Called every frame.
    pub(super) fn activity_host_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        let frame_stage_open = self
            .activities
            .running
            .as_ref()
            .is_some_and(|running| running.channel == 0)
            && !self.activities.text_stage_minimized;
        let stage_seen = std::mem::take(&mut self.activities.stage_seen)
            && (!cfg!(target_os = "macos")
                || self.vv.fullscreen
                || frame_stage_open
                || self.server_hub_clip().is_some()
                || self.activities.expanded_in(self.channel));
        if self.activities.running.is_none() {
            self.activities.pip_tall = false;
        }
        let outside = self.activity_window().is_some();
        self.activities.pip = self.activities.running.is_some() && !stage_seen && !outside;
        self.activity_window_frame(cx);
        if outside {
            // The page opens in that window when it is drawn.
            self.close_activity_page_in(window.window_handle().window_id());
            return;
        }
        let place = if stage_seen {
            Place::Stage
        } else {
            Place::Floating
        };
        self.activity_page_frame(place, window, cx);
    }

    /// The popped-out window that shows the open activity: its own, or the one of the call it runs in.
    pub(super) fn activity_window(&self) -> Option<gpui::WindowId> {
        let running = self.activities.running.as_ref()?;
        let own = self.activities.window.map(gpui::AnyWindowHandle::from);
        let call = self
            .vv
            .popout
            .filter(|_| {
                self.call
                    .as_ref()
                    .is_some_and(|call| call.channel == running.channel)
            })
            .map(gpui::AnyWindowHandle::from);
        own.or(call).map(|handle| handle.window_id())
    }

    /// The page's part of a frame of the popped-out `window`, if the activity is shown there.
    pub(super) fn activity_outside_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.activity_window() == Some(window.window_handle().window_id()) {
            self.activity_page_frame(Place::Outside, window, cx);
        }
    }

    /// `window` closes: a page in it goes before the window that owns its surface.
    pub(super) fn close_activity_page_in(&mut self, window: gpui::WindowId) {
        if self
            .activities
            .host
            .as_ref()
            .is_some_and(|host| host.window == window)
        {
            self.activities.host = None;
        }
    }

    fn activity_page_frame(&mut self, place: Place, window: &Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self.activities.running.is_none() {
            self.activities.page_window = None;
        } else if self.activities.page_window != Some(id) {
            self.activities.host = None;
            if self.activities.page_window.replace(id).is_some() {
                self.refresh_activity_ticket();
                cx.notify();
            }
        }
        let wanted = self
            .activities
            .running
            .as_ref()
            .and_then(|running| Some((running.launch_id.clone(), running.page()?.to_owned())));
        let Some((launch_id, url)) = wanted else {
            if self.activities.host.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self
            .activities
            .host
            .as_ref()
            .is_some_and(|host| host.launch_id != launch_id || host.url != url)
        {
            self.activities.host = None;
        }
        // On the stage it steps aside for any layer of the app drawn over it (`web_frames.rs`) and for the sign-in
        // page, a web view of its own that no hitbox stands for.
        let scale = window.scale_factor();
        let viewport_size = window.viewport_size();
        let viewport = (
            (f32::from(viewport_size.width) * scale).round() as i32,
            (f32::from(viewport_size.height) * scale).round() as i32,
        );
        let visible = match place {
            Place::Stage if cfg!(target_os = "macos") => {
                !self.overlay_open(false) && self.web_surface_shown(STAGE_ANCHOR)
            }
            Place::Stage => !self.oauth_open() && self.web_surface_shown(STAGE_ANCHOR),
            Place::Floating => !self.overlay_open(true) && self.web_surface_shown(PIP_ANCHOR),
            Place::Outside => !self
                .activities
                .outside
                .painted
                .borrow()
                .layered
                .contains(STAGE_ANCHOR),
        };
        // In the floating window and a popped-out one the page goes where the window is painted (`activity_page_place`).
        let on_stage = place == Place::Stage;
        let stage = self.activity_stage().filter(|_| on_stage).map(|bounds| {
            let whole = Placement::whole(Area::logical(bounds, scale));
            match self.server_hub_clip() {
                Some(clip) => Placement {
                    shown: super::web_frames::placement_of(clip, clip, scale).shown,
                    ..whole
                },
                None => whole,
            }
        });
        if self.activities.host.is_none() {
            let start = stage.or((!on_stage).then(Placement::default));
            let (Some(bounds), Some(ctx)) = (start, self.activity_context()) else {
                return;
            };
            let Some(dir) = crate::storage::data_dir().map(|dir| dir.join("webview")) else {
                return;
            };
            match WebHost::new_with_youtube(
                window,
                dir,
                bounds,
                super::plugin_hooks::youtube_embed_policy(),
                super::keyboard::page_leaves,
            ) {
                Ok(web) => {
                    web.set_visible(visible);
                    let task = cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(POLL).await;
                            if this
                                .update(cx, |root, cx| root.activity_host_poll(cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                    });
                    self.activities.host = Some(ActivityHost {
                        web,
                        bridge: Bridge::new(),
                        ctx,
                        url,
                        launch_id,
                        ready: false,
                        #[cfg(target_os = "macos")]
                        started: std::time::Instant::now(),
                        visible,
                        bounds,
                        viewport,
                        window: id,
                        place: Place::Stage,
                        corners: (0., 0.),
                        click_through: false,
                        faded: false,
                        pending: HashMap::new(),
                        seen: Vec::new(),
                        _poll: task,
                    });
                    self.activity_page_place(place, stage, viewport);
                    tracing::info!("activity page created");
                }
                Err(error) => {
                    tracing::warn!("activity page could not be created: {error}");
                    self.activities.host_failed(&error.to_string());
                    #[cfg(target_os = "macos")]
                    self.leave_activity(cx);
                }
            }
            return;
        }
        let ctx = self.activity_context();
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        if let Some(ctx) = ctx {
            let changed = ctx.participants != host.ctx.participants;
            host.ctx.participants = ctx.participants.clone();
            if changed {
                let actions = host.bridge.participants_changed(&host.ctx);
                self.activity_actions(actions, cx);
            }
        }
        self.activity_page_place(place, stage, viewport);
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        if visible != host.visible {
            host.web.set_visible(visible);
            host.visible = visible;
        }
        let actions = host.bridge.set_pip(place == Place::Floating);
        self.activity_actions(actions, cx);
    }

    /// Puts the page over the `stage`, or has it follow its box in the floating window or in a popped-out one: the box's
    /// paint moves the page in the frame it is drawn in, and takes it off the screen in a frame without the box
    /// (`web_frames.rs`). In the floating window the page has that window's corners, and the pointer goes through it
    /// unless it wants it; the controls then show through its edges.
    fn activity_page_place(&mut self, place: Place, stage: Option<Placement>, viewport: (i32, i32)) {
        let pip = place == Place::Floating;
        let click_through = pip && !self.activity_pip_interactive();
        let faded = pip && self.activity_pip_covered();
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        if place != host.place {
            let mut painted = self.web_frames.painted.borrow_mut();
            match place {
                Place::Stage => {
                    painted.unlink(PIP_ANCHOR);
                    host.bounds = Placement::default();
                }
                Place::Floating => painted.link(PIP_ANCHOR, host.web.placer(), host.bounds),
                Place::Outside => self.activities.outside.painted.borrow_mut().link(
                    STAGE_ANCHOR,
                    host.web.placer(),
                    host.bounds,
                ),
            }
            host.place = place;
        }
        if let Some(bounds) =
            stage.filter(|bounds| *bounds != host.bounds || viewport != host.viewport)
        {
            host.web.set_placement(bounds);
            host.bounds = bounds;
            host.viewport = viewport;
        }
        let corners = match (pip, click_through) {
            (false, _) => (0., 0.),
            (true, false) => (0., video_pip::RADIUS),
            (true, true) => (video_pip::RADIUS, video_pip::RADIUS),
        };
        if host.ready && corners != host.corners {
            host.web.round_corners(corners.0, corners.1);
            host.corners = corners;
        }
        if host.ready && faded != host.faded {
            host.web.fade_edges(faded);
            host.faded = faded;
        }
        if click_through != host.click_through {
            host.web.set_click_through(click_through);
            host.click_through = click_through;
        }
    }

    /// The relay page's events since the last poll.
    fn activity_host_poll(&mut self, cx: &mut Context<Self>) {
        // The panel's counter shows whole seconds.
        let seconds = self
            .activities
            .running
            .as_ref()
            .map(|running| running.started.elapsed().as_secs());
        if seconds != self.activities.shown_seconds {
            self.activities.shown_seconds = seconds;
            cx.notify();
        }
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        let events = host.web.poll();
        let mut actions: Vec<Action> = Vec::new();
        let mut failure: Option<String> = None;
        let mut shortcuts = Vec::new();
        let mut history = Vec::new();
        for event in events {
            host.seen.push(
                match &event {
                    HostEvent::Ready => "#ready",
                    HostEvent::Loaded => "#loaded",
                    HostEvent::Message { .. } => "#message",
                    HostEvent::Failed(_) => "#failed",
                    HostEvent::Escape => "#escape",
                    HostEvent::Shortcut(_) => "#shortcut",
                    HostEvent::History { .. } => "#history",
                }
                .to_owned(),
            );
            match event {
                HostEvent::Escape => {}
                HostEvent::Shortcut(press) => shortcuts.push(press),
                HostEvent::History { back } => history.push(back),
                HostEvent::Failed(why) => {
                    tracing::warn!("activity page failed: {why}");
                    failure = Some(why);
                }
                HostEvent::Ready => {
                    host.ready = true;
                    host.web.open(&host.url);
                    // The next frame rounds the page's corners.
                    cx.notify();
                }
                HostEvent::Loaded => {
                    // The frame's query parameters, as the page gets them in HELLO.
                    let query: serde_json::Map<String, Value> = host
                        .url
                        .split_once('?')
                        .map(|(_, query)| query)
                        .unwrap_or_default()
                        .split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .filter(|(name, _)| *name != "discord_proxy_ticket")
                        .map(|(name, value)| (name.to_owned(), json!(percent_decode(value))))
                        .collect();
                    let hello = Bridge::hello(&host.ctx, &Value::Object(query));
                    let origin = host.ctx.origin.clone();
                    host.web.post(&hello, &origin);
                }
                HostEvent::Message { origin, data } => {
                    if let Some(cmd) = data[1]["cmd"].as_str().or(data[0]
                        .as_u64()
                        .map(|op| if op == 0 { "HANDSHAKE" } else { "" }))
                        && !cmd.is_empty()
                        // Every console line of a ready page arrives as CAPTURE_LOG.
                        && cmd != "CAPTURE_LOG"
                        && host.seen.len() < 40
                    {
                        host.seen.push(cmd.to_owned());
                    }
                    actions.extend(host.bridge.handle(&origin, &data, &host.ctx));
                }
            }
        }
        #[cfg(target_os = "macos")]
        if failure.is_none() && host.bridge.origin().is_none() && host.started.elapsed() >= START_TIMEOUT {
            let step = if host.ready { "connect to the app" } else { "load the web view" };
            tracing::warn!(step, "activity startup timed out");
            failure = Some(format!("The activity did not {step} in time."));
        }
        for press in shortcuts {
            self.activity_shortcut(press, cx);
        }
        for back in history {
            self.activity_history(back, cx);
        }
        if let Some(why) = failure {
            self.activities.host = None;
            self.activities.host_failed(&why);
            self.leave_activity(cx);
            return;
        }
        self.activity_actions(actions, cx);
    }

    /// The mouse's back or forward button over the activity's page does what it does in the main window, which comes to
    /// the front if there was somewhere to go.
    pub(super) fn activity_history(&mut self, back: bool, cx: &mut Context<Self>) {
        let before = (self.history.back.len(), self.history.forward.len());
        if back {
            self.go_back(cx);
        } else {
            self.go_forward(cx);
        }
        if before != (self.history.back.len(), self.history.forward.len()) {
            self.in_main_window(true, |_, _| {}, cx);
        }
    }

    /// A shortcut pressed in the activity's page acts as if it was pressed in the main window, which comes to the front
    /// for one that shows something there.
    pub(super) fn activity_shortcut(&self, press: dc_webhost::KeyPress, cx: &mut Context<Self>) {
        self.in_main_window(
            !super::keyboard::page_stays_in_front(&press),
            move |window, cx| {
                window.dispatch_keystroke(super::keyboard::page_keystroke(&press), cx);
            },
            cx,
        );
    }

    /// Runs `then` in the main window, brought to the front first if `front`.
    fn in_main_window(
        &self,
        front: bool,
        then: impl FnOnce(&mut Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let root = cx.weak_entity();
        cx.defer(move |cx| {
            let id = super::memory_release::main_window_id();
            let main = cx
                .windows()
                .into_iter()
                .find(|window| window.window_id().as_u64() == id);
            let Some(main) = main else {
                return;
            };
            let _ = main.update(cx, |_, window, cx| {
                if front {
                    let _ = root.update(cx, |root, _| {
                        if let Some(host) = &root.activities.host {
                            host.web.bring_to_front(window);
                        }
                    });
                }
                then(window, cx);
            });
        });
    }

    /// Carries out what the bridge decided.
    fn activity_actions(&mut self, actions: Vec<Action>, cx: &mut Context<Self>) {
        let mut disconnect = false;
        for action in actions {
            let Some(host) = self.activities.host.as_mut() else {
                return;
            };
            let origin = host
                .bridge
                .origin()
                .map(str::to_owned)
                .unwrap_or_else(|| host.ctx.origin.clone());
            match action {
                Action::Post(message) => host.web.post(&message, &origin),
                Action::InteractivePip(interactive) => {
                    if let Some(running) = self.activities.running.as_mut() {
                        running.interactive_pip = interactive;
                    }
                    cx.notify();
                }
                Action::Close { code, message } => {
                    host.web.post(
                        &json!([2, {"code": code, "message": message}]),
                        &host.ctx.origin,
                    );
                }
                Action::Unhandled(command) => {
                    tracing::warn!(
                        command,
                        "activity asked for something this client does not do"
                    );
                }
                Action::Disconnected { code } => {
                    tracing::info!(code, "activity closed its connection");
                    disconnect = true;
                }
                Action::Ask(ask) => self.activity_ask(ask, cx),
            }
        }
        if disconnect {
            self.leave_activity(cx);
        }
    }

    fn activity_ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        match ask {
            Ask::Authorize { nonce, args } => self.oauth_begin(nonce, &args, cx),
            Ask::Authenticate { nonce, token } => {
                host.pending.insert(
                    nonce.clone(),
                    ("AUTHENTICATE".to_owned(), Some(token.clone())),
                );
                let _ = self.requests.send(Request::BearerGet {
                    key: format!("{ACTIVITY_PREFIX}ask:{nonce}"),
                    route: "/oauth2/@me".to_owned(),
                    bearer: token,
                });
            }
            Ask::ProxyTicket { nonce } => {
                host.pending.insert(
                    nonce.clone(),
                    ("REQUEST_PROXY_TICKET_REFRESH".to_owned(), None),
                );
                let (Some(app), Some(channel)) = (
                    self.activities
                        .running
                        .as_ref()
                        .map(|r| r.application_id.clone()),
                    self.activities.running.as_ref().map(|r| r.channel),
                ) else {
                    return;
                };
                let _ = self.requests.send(Request::Rest {
                    key: Some(format!("{ACTIVITY_PREFIX}ask:{nonce}")),
                    method: reqwest::Method::POST,
                    route: format!("/applications/{app}/proxy-tickets"),
                    body: Some(super::activity_launch::ticket_body(channel)),
                });
            }
            Ask::EncourageHardwareAcceleration { nonce } => {
                let answer = self.encourage_hardware_acceleration();
                cx.notify();
                if let Some(host) = self.activities.host.as_mut() {
                    let action =
                        host.bridge
                            .answer("ENCOURAGE_HW_ACCELERATION", &nonce, Ok(answer));
                    self.activity_actions(vec![action], cx);
                }
            }
            Ask::OpenExternalLink { nonce, url } => {
                // The untrusted-link confirmation of the official client is not built: no link opens.
                tracing::debug!(
                    length = url.len(),
                    "activity asked to open a link: not opened"
                );
                let action =
                    host.bridge
                        .answer("OPEN_EXTERNAL_LINK", &nonce, Ok(json!({"opened": false})));
                self.activity_actions(vec![action], cx);
            }
            Ask::ShareLink {
                nonce,
                message,
                custom_id,
                link_id,
            } => {
                let (app_id, app_name) = self
                    .running_application()
                    .unwrap_or_else(|| ("0".to_owned(), dc_intl::tr("Activity").to_owned()));
                let me = self.stores.current_user.as_ref().map(|u| u.id.to_string());
                let share_url = super::forward::build_activity_share_url(
                    &app_id,
                    custom_id.as_deref(),
                    link_id.as_deref(),
                    me.as_deref(),
                );
                let content = if message.trim().is_empty() {
                    share_url.clone()
                } else {
                    format!("{message}\n{share_url}")
                };
                self.open_share_activity(
                    super::forward::ShareActivity {
                        application_id: app_id,
                        application_name: app_name,
                        preview_title: None,
                        subtitle: (!message.trim().is_empty()).then_some(message),
                        share_url,
                        content,
                        image_url: None,
                        media_counts: (0, 0, 0),
                        extra_media: 0,
                        sdk_cmd: Some(("SHARE_LINK".to_owned(), nonce)),
                        did_copy_link: false,
                    },
                    None,
                    cx,
                );
            }
            Ask::ShareContent { nonce, args } => {
                let (app_id, app_name) = self
                    .running_application()
                    .unwrap_or_else(|| ("0".to_owned(), dc_intl::tr("Activity").to_owned()));
                let me = self.stores.current_user.as_ref().map(|u| u.id.to_string());
                let custom_id = args["custom_id"].as_str();
                let link_id = args["link_id"].as_str();
                let share_url = super::forward::build_activity_share_url(
                    &app_id,
                    custom_id,
                    link_id,
                    me.as_deref(),
                );
                let preview_title = args["preview_title"]
                    .as_str()
                    .or_else(|| args["title"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let subtitle = args["subtitle"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let content = args["content"]
                    .as_str()
                    .or_else(|| args["message"].as_str())
                    .unwrap_or(&share_url)
                    .to_owned();
                let image_url = args["media_urls"]
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .or_else(|| args["image_url"].as_str())
                    .map(str::to_owned);
                let mut imgs = 0usize;
                let mut vids = 0usize;
                let mut files = 0usize;
                if let Some(arr) = args["media_urls"].as_array() {
                    for u in arr.iter().filter_map(Value::as_str) {
                        let lower = u.to_lowercase();
                        if lower.ends_with(".mp4")
                            || lower.ends_with(".webm")
                            || lower.ends_with(".mov")
                        {
                            vids += 1;
                        } else if lower.ends_with(".png")
                            || lower.ends_with(".jpg")
                            || lower.ends_with(".jpeg")
                            || lower.ends_with(".gif")
                            || lower.ends_with(".webp")
                        {
                            imgs += 1;
                        } else {
                            files += 1;
                        }
                    }
                }
                let total_media = imgs + vids + files;
                self.open_share_activity(
                    super::forward::ShareActivity {
                        application_id: app_id,
                        application_name: app_name,
                        preview_title,
                        subtitle,
                        share_url,
                        content,
                        image_url,
                        media_counts: (imgs, vids, files),
                        extra_media: total_media.saturating_sub(1),
                        sdk_cmd: Some(("SHARE_CONTENT".to_owned(), nonce)),
                        did_copy_link: false,
                    },
                    None,
                    cx,
                );
            }
            Ask::ShareMoment { nonce, media_url } => {
                let (app_id, app_name) = self
                    .running_application()
                    .unwrap_or_else(|| ("0".to_owned(), dc_intl::tr("Activity").to_owned()));
                self.open_share_moment(
                    super::forward::ShareMoment {
                        application_id: app_id,
                        application_name: app_name,
                        media_url,
                        copied: false,
                        sdk_cmd: Some(("OPEN_SHARE_MOMENT_DIALOG".to_owned(), nonce)),
                    },
                    None,
                    cx,
                );
            }
            Ask::GetEntitlements { nonce, cmd } => {
                host.pending.insert(nonce.clone(), (cmd, None));
                let Some(app) = self
                    .activities
                    .running
                    .as_ref()
                    .map(|r| r.application_id.clone())
                else {
                    return;
                };
                let _ = self.requests.send(Request::Fetch {
                    key: format!("{ACTIVITY_PREFIX}ask:{nonce}"),
                    route: format!("/applications/{app}/entitlements?exclude_ended=true"),
                });
            }
            Ask::GetSkus { nonce, cmd } => {
                host.pending.insert(nonce.clone(), (cmd, None));
                let Some(app) = self
                    .activities
                    .running
                    .as_ref()
                    .map(|r| r.application_id.clone())
                else {
                    return;
                };
                let _ = self.requests.send(Request::Fetch {
                    key: format!("{ACTIVITY_PREFIX}ask:{nonce}"),
                    route: format!("/applications/{app}/skus"),
                });
            }
            Ask::OpenInviteDialog { nonce } => {
                let (app_id, app_name) = self
                    .running_application()
                    .unwrap_or_else(|| ("0".to_owned(), dc_intl::tr("Activity").to_owned()));
                let is_private = self
                    .stores
                    .me()
                    .and_then(|u| self.stores.known_status(u.id))
                    .is_some_and(|s| s == "invisible");
                self.open_activity_invite_modal(
                    app_id.clone(),
                    app_name,
                    format!("party-{app_id}"),
                    is_private,
                    cx,
                );
                if let Some(host) = self.activities.host.as_mut() {
                    let action = host.bridge.answer("OPEN_INVITE_DIALOG", &nonce, Ok(Value::Null));
                    self.activity_actions(vec![action], cx);
                }
            }
            Ask::GetQuestEnrollmentStatus { nonce, quest_id } => {
                // Module 596339 `LX[GET_QUEST_ENROLLMENT_STATUS]`.
                let result = self.activity_quest_enrollment(&quest_id).ok_or_else(|| {
                    (
                        sdk::code::INVALID_COMMAND,
                        format!("Quest not found: {quest_id}"),
                    )
                });
                self.activity_reply("GET_QUEST_ENROLLMENT_STATUS", &nonce, result, cx);
            }
            Ask::QuestStartTimer { nonce, quest_id } => {
                // Module 596339 `LX[QUEST_START_TIMER]` + module 378187 `QUEST_APPLICATION_START_TIMER`.
                let app_id = self
                    .activities
                    .running
                    .as_ref()
                    .map(|r| r.application_id.as_str());
                let result = match self.quests.store.get_quest(&quest_id) {
                    Some(q)
                        if app_id.is_some() && q.play_activity_task_application_id() == app_id =>
                    {
                        if q.is_enrolled() {
                            Ok(())
                        } else {
                            Err((
                                sdk::code::INVALID_COMMAND,
                                "User is not enrolled in quest".to_owned(),
                            ))
                        }
                    }
                    _ => Err((
                        sdk::code::INVALID_COMMAND,
                        format!("Quest not found: {quest_id}"),
                    )),
                };
                let result = result.map(|()| {
                    self.quests.manual_activity_heartbeats.insert(quest_id);
                    self.sync_quest_heartbeats(cx);
                    json!({ "success": true })
                });
                self.activity_reply("QUEST_START_TIMER", &nonce, result, cx);
            }
            Ask::GetQuest { nonce } => {
                // Module 596339 `LX[GET_QUEST]`: `jm(quests, applicationId, true)`, the earliest enrollment first and
                // unenrolled quests last.
                let app_id = self
                    .activities
                    .running
                    .as_ref()
                    .map(|r| r.application_id.clone())
                    .unwrap_or_default();
                let now_ms = chrono::Utc::now().timestamp_millis();
                let result =
                    get_quest_reply(&self.quests.store, &app_id, now_ms).ok_or_else(|| {
                        (
                            sdk::code::INVALID_COMMAND,
                            "No eligible quests found".to_owned(),
                        )
                    });
                self.activity_reply("GET_QUEST", &nonce, result, cx);
            }
            Ask::QuestEnrollmentSubscribe { nonce, quest_id } => {
                // Module 596339 `yk[QUEST_ENROLLMENT_STATUS_UPDATE]` refuses a quest of another application; otherwise
                // the subscription is answered and the current status follows.
                let enrollment = self.activity_quest_enrollment(&quest_id);
                let Some(host) = self.activities.host.as_mut() else {
                    return;
                };
                let actions = match enrollment {
                    Some(payload) => host.bridge.quest_subscribed(&nonce, &quest_id, payload),
                    None => vec![host.bridge.answer(
                        "SUBSCRIBE",
                        &nonce,
                        Err((
                            sdk::code::INVALID_COMMAND,
                            format!("Quest not found: {quest_id}"),
                        )),
                    )],
                };
                self.activity_actions(actions, cx);
            }
        }
    }

    /// Answers a command of the page that waited for the user or the network.
    /// The `QUEST_ENROLLMENT_STATUS_UPDATE` payload of a quest the running activity may ask about (module 596339:
    /// `TP(quest)` must be the activity's application), `None` otherwise.
    fn activity_quest_enrollment(&self, quest_id: &str) -> Option<Value> {
        let app_id = self.activities.running.as_ref()?.application_id.as_str();
        let quest = self.quests.store.get_quest(quest_id)?;
        (quest.activity_task_application_id() == Some(app_id))
            .then(|| quest_enrollment_payload(quest))
    }

    /// `handleQuestEnrollSuccess` of module 596339: an enrollment is pushed to the activity subscribed to that quest.
    pub(super) fn push_activity_quest_enrollment(
        &mut self,
        quest_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(payload) = self.activity_quest_enrollment(quest_id) else {
            return;
        };
        let Some(host) = self.activities.host.as_ref() else {
            return;
        };
        let actions = host.bridge.quest_enrollment_status(quest_id, payload);
        self.activity_actions(actions, cx);
    }

    pub(super) fn activity_reply(
        &mut self,
        cmd: &str,
        nonce: &str,
        result: Result<Value, (u32, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        let action = host.bridge.answer(cmd, nonce, result);
        self.activity_actions(vec![action], cx);
    }

    /// The network answer to an `Ask`.
    pub(super) fn activity_ask_answered(
        &mut self,
        nonce: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) {
        let me = self
            .stores
            .current_user
            .as_ref()
            .map(|user| user.id.to_string());
        let app = self
            .activities
            .running
            .as_ref()
            .map(|r| r.application_id.clone());
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        let Some((cmd, token)) = host.pending.remove(nonce) else {
            return;
        };
        let ok = body["ok"].as_bool() == Some(true);
        let data = &body["body"];
        let result: Result<Value, (u32, String)> = match cmd.as_str() {
            "AUTHENTICATE" => {
                if !ok {
                    Err((sdk::code::INVALID_TOKEN, "Invalid access token".to_owned()))
                } else if data["application"]["id"].as_str() != app.as_deref() {
                    Err((
                        sdk::code::INVALID_CLIENTID,
                        "Application does not match the connection's".to_owned(),
                    ))
                } else if data["user"]["id"].as_str() != me.as_deref() {
                    Err((
                        sdk::code::INVALID_TOKEN,
                        "Token does not match current user".to_owned(),
                    ))
                } else {
                    Ok(json!({
                        "application": data["application"],
                        "user": data["user"],
                        "access_token": token,
                        "expires": data["expires"],
                        "scopes": data["scopes"],
                    }))
                }
            }
            "GET_ENTITLEMENTS" | "GET_ENTITLEMENTS_EMBEDDED" => {
                let list = if ok {
                    data.as_array()
                        .cloned()
                        .or_else(|| data["entitlements"].as_array().cloned())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Ok(json!({ "entitlements": list }))
            }
            "GET_SKUS" | "GET_SKUS_EMBEDDED" => {
                let list = if ok {
                    data.as_array()
                        .cloned()
                        .or_else(|| data["skus"].as_array().cloned())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Ok(json!({ "skus": list }))
            }
            _ => match data["ticket"].as_str() {
                Some(ticket) if ok => {
                    if let Some(running) = self.activities.running.as_mut() {
                        running.ticket = Some(ticket.to_owned());
                    }
                    Ok(json!({"ticket": ticket}))
                }
                _ => Err((
                    sdk::code::UNKNOWN_ERROR,
                    "Failed to create proxy ticket".to_owned(),
                )),
            },
        };
        let Some(host) = self.activities.host.as_mut() else {
            return;
        };
        let action = host.bridge.answer(&cmd, nonce, result);
        self.activity_actions(vec![action], cx);
    }

    /// `activity-pip [closed] [tall] [page]`: the floating window with a made-up activity of the call, or of the open
    /// channel, and its header open, or `closed`, expanded with `tall`, and with `page` a page of the harness's own
    /// that loads nothing; `close` ends it.
    #[cfg(feature = "capture")]
    pub(crate) fn script_activity_pip(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        if arg.eq_ignore_ascii_case("close") {
            self.activities.pip = false;
            self.activities.pip_controls_pinned = false;
            self.activities.running = None;
            self.activities.host = None;
            cx.notify();
            return "activity-pip: closed".to_owned();
        }
        let gid = self
            .guild
            .or_else(|| self.stores.guilds.first().map(|g| g.id))
            .unwrap_or(1);
        let cid = match self.call.as_ref() {
            Some(call) => call.channel,
            None => self.channel.unwrap_or(1),
        };
        let mut running = capture_activity(gid, cid, Vec::new());
        if arg.contains("page") {
            running.url = Some(SAMPLE_PAGE.to_owned());
        }
        self.activities.running = Some(running);
        self.activities.text_stage_minimized = true;
        self.activities.pip = true;
        self.activities.pip_tall = arg.contains("tall");
        self.activities.pip_controls_pinned = !arg.contains("closed");
        cx.notify();
        format!("activity-pip: open tall={}", self.activities.pip_tall)
    }

    /// `activity demo [others|off]`: a made-up activity in the call a `dmcall`, `callsim` or `ch call` step shows, with
    /// this session in it, or only the others. Nothing is sent, and without a url no page is opened.
    #[cfg(feature = "capture")]
    pub(crate) fn script_activity_demo(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        self.activities.running = None;
        self.activities.instances.clear();
        cx.notify();
        let Some((guild, channel)) = self.call.as_ref().map(|call| (call.guild, call.channel))
        else {
            return "no call".to_owned();
        };
        if arg == "off" {
            return "off".to_owned();
        }
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let people = self
            .stores
            .voice_members(guild, channel)
            .into_iter()
            .filter(|state| arg != "others" || Some(state.user_id) != me)
            .map(|state| super::activity_launch::Participant {
                user_id: state.user_id.to_string(),
                session_id: state.session_id.clone(),
            })
            .collect();
        let running = capture_activity(guild, channel, people);
        self.activities
            .names
            .insert(running.application_id.clone(), running.name.clone());
        self.activities.instances.push(running.instance.clone());
        if arg != "others" {
            self.vv.focus.activity();
            self.activities.running = Some(running);
        }
        format!("{} instance(s)", self.activities.instances.len())
    }
}

/// The camera button's label (`Q` of module 675991), by its key.
fn camera_label(on: bool, allowed: bool) -> &'static str {
    match (allowed, on) {
        (false, _) => "uQn9B8",
        (true, true) => "4xAQ5w",
        (true, false) => "kgIe9a",
    }
}

/// The page `activity-pip page` shows: a grid that fills it, so a cut or a gap at its edges is seen.
#[cfg(feature = "capture")]
const SAMPLE_PAGE: &str = "data:text/html,<body style='margin:0;height:100vh;box-sizing:border-box;border:4px solid gold;background:repeating-linear-gradient(45deg,teal 0 16px,navy 16px 32px)'>";

/// The activity the capture steps show. It has no url, so no page is made for it.
#[cfg(feature = "capture")]
fn capture_activity(
    guild: Id,
    channel: Id,
    participants: Vec<super::activity_launch::Participant>,
) -> super::activity_launch::Running {
    super::activity_launch::Running {
        application_id: "880218394199220334".to_owned(),
        name: "Watch Together".to_owned(),
        launch_id: "capture-launch".to_owned(),
        location_id: "capture-loc".to_owned(),
        channel,
        guild,
        instance: super::activity_launch::Instance {
            application_id: "880218394199220334".to_owned(),
            launch_id: "capture-launch".to_owned(),
            composite_instance_id: "capture-comp".to_owned(),
            location_id: "capture-loc".to_owned(),
            channel_id: Some(channel.to_string()),
            guild_id: (guild != 0).then(|| guild.to_string()),
            participants,
        },
        ticket: None,
        url: None,
        frame_id: "capture-frame".to_owned(),
        started: std::time::Instant::now(),
        interactive_pip: false,
        refreshing: false,
    }
}

/// Module 12830 (`111518.n`): 7 lifecycle states of the Voice Channel Conjure / Embedded App Surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum VoiceAppSurfaceState {
    Launched,
    RenderingElsewhere,
    NoApplication,
    DoesNotSupportSurface,
    Error,
    AwaitingLaunch,
    Loading,
}

/// Module 12830 (`378859.A`): localized status heading & optional error line for each non-launched state.
pub(crate) fn voice_app_surface_status_copy(
    state: VoiceAppSurfaceState,
) -> Option<(String, Option<String>)> {
    match state {
        VoiceAppSurfaceState::RenderingElsewhere => Some((dc_intl::t("2KIDX+").to_owned(), None)),
        VoiceAppSurfaceState::NoApplication => Some((
            dc_intl::t("TQptZV").to_owned(),
            None,
        )),
        VoiceAppSurfaceState::DoesNotSupportSurface => Some((
            dc_intl::t("13FYwI").to_owned(),
            None,
        )),
        VoiceAppSurfaceState::Error => Some((
            dc_intl::t("VquUff").to_owned(),
            Some(dc_intl::t("Sd9D/R").to_owned()),
        )),
        _ => None,
    }
}

/// Module 56129 (`F`): expand/collapse aria-label (`2TiKgS` "Collapse" vs `oN8bqe` "Picture in Picture, Expand").
pub(crate) fn pip_expand_aria_label(expanded: bool) -> &'static str {
    if expanded {
        dc_intl::t("2TiKgS")
    } else {
        dc_intl::t("oN8bqe")
    }
}

/// The Mac activity panel can reopen the stage even when the floating window is hidden.
#[cfg(target_os = "macos")]
fn panel_open_label(app_name: &str) -> String {
    if dc_intl::has_key("dPf03z") {
        dc_intl::format(
            "dPf03z",
            &[(
                "appName",
                dc_intl::Arg::Str(std::borrow::Cow::Borrowed(app_name)),
            )],
        )
    } else {
        format!("Open {app_name}")
    }
}

/// Module 56129: resolves PiP header title (`application.name ?? channel_name ?? ""`).
pub(crate) fn pip_activity_title<'a>(
    app_name: Option<&'a str>,
    channel_name: Option<&'a str>,
) -> &'a str {
    app_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| channel_name.filter(|s| !s.trim().is_empty()))
        .unwrap_or("")
}

impl Root {
    /// Whether an embedded Activity WebView stage is actively focused in the main view (voice call stage or
    /// non-minimized text-channel stage). Ephemeral sidebar hover popouts (`VoiceUserPopout`) stay closed while this
    /// is true so hovering over call participants in the sidebar does not occlude and hide the live Activity window.
    pub(super) fn activity_stage_focused(&self) -> bool {
        let Some(running) = self.activities.running.as_ref() else {
            return false;
        };
        if running.url.is_none() || self.activity_window().is_some() {
            return false;
        }
        let in_running_call = self
            .call
            .as_ref()
            .is_some_and(|call| call.channel == running.channel);
        let in_voice_stage = in_running_call
            && self.vv.focus.on_activity()
            && !self.call_popped_out()
            && (self.vv.fullscreen
                || (self.channel == Some(running.channel)
                    && (running.guild == 0 || self.voice_view_open())));
        let in_text_stage = !in_running_call
            && self.channel == Some(running.channel)
            && !self.activities.text_stage_minimized;
        let in_frame_stage = running.channel == 0 && !self.activities.text_stage_minimized;
        in_voice_stage || in_text_stage || in_frame_stage
    }

    /// The `setInterval` of `ew` (module 61387): while the shown quest progresses, its header reads the progress again
    /// a second later. Armed from the render, so it stops with the stage or once the quest stops progressing.
    fn schedule_quest_header_refresh(&self, cx: &mut Context<Self>) {
        if self.activities.quest_refresh_armed.replace(true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1000))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.activities.quest_refresh_armed.set(false);
                cx.notify();
            });
        })
        .detach();
    }

    /// Renders the focused overlay stage for a contextless Main Frame activity (`channel == 0`,
    /// e.g. Quest activities launched from Quest Home / Quest Bar via `launch_frame_activity`).
    pub(super) fn frame_activity_stage_layer(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let running = self.activities.running.as_ref()?;
        if running.channel != 0
            || self.activities.text_stage_minimized
            || self.activity_window().is_some()
        {
            return None;
        }
        let app_id = running.application_id.clone();
        let app_name = self.running_activity_name().unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        // Module 131862: the header follows `jm(quests, applicationId, true)[0]` and reads `O9(quest, true)`.
        let store = &self.quests.store;
        let header = store.activity_header_quest(&app_id, now_ms).map(|q| {
            let progressing = store.is_progressing_on_desktop(&q.id);
            (
                q.activity_header_progress(now_ms, progressing),
                q.progress_refreshes(now_ms, progressing),
            )
        });
        if header.as_ref().is_some_and(|(_, refreshes)| *refreshes) {
            self.schedule_quest_header_refresh(cx);
        }
        let quest_progress = header.map(|(progress, _)| progress);
        self.activities.stage_seen = true;
        let stage_inner: AnyElement = if running.page().is_some() {
            self.activity_page_box()
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::voice_view::spinner())
                .into_any_element()
        };
        Some(
            div()
                .id("frame-activity-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x000000A6))
                .p(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("frame-activity-stage")
                        .occlude()
                        .size_full()
                        .max_w(px(1160.))
                        .max_h(px(740.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--black"))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(40.))
                                .flex_none()
                                .px(px(12.))
                                .bg(color("--background-surface-high"))
                                .border_b_1()
                                .border_color(color("--border-subtle"))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .min_w_0()
                                        .child(icon("activity_game", 16., "--icon-subtle"))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--text-strong"))
                                                .child(app_name),
                                        ),
                                )
                                .children(quest_progress.map(|progress| {
                                    let fill_w = (120. * (progress.percent_complete as f32 / 100.))
                                        .clamp(0., 120.);
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .px(px(10.))
                                        .h(px(26.))
                                        .rounded(px(6.))
                                        .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
                                        .border_1()
                                        .border_color(color("--border-subtle"))
                                        .child(icon("home_quests", 14., "--icon-subtle"))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight(600.))
                                                .text_color(color("--text-strong"))
                                                .child(progress.label),
                                        )
                                        .child(
                                            div()
                                                .w(px(120.))
                                                .h(px(5.))
                                                .rounded_full()
                                                .bg(gpui::rgba(0xffffff1f))
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(px(fill_w))
                                                        .rounded_full()
                                                        .bg(gpui::linear_gradient(
                                                            90.,
                                                            gpui::linear_color_stop(
                                                                gpui::rgba(0x5865f2ff),
                                                                0.,
                                                            ),
                                                            gpui::linear_color_stop(
                                                                gpui::rgba(0x44fc7eff),
                                                                1.,
                                                            ),
                                                        )),
                                                ),
                                        )
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .id("frame-activity-minimize")
                                                .size(px(28.))
                                                .rounded(px(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(color("--interactive-background-hover"))
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.activities.text_stage_minimized = true;
                                                    cx.notify();
                                                }))
                                                .child(icon(
                                                    "minimize",
                                                    16.,
                                                    "--interactive-icon-default",
                                                )),
                                        )
                                        .child(self.activity_popout_button(cx))
                                        .child(
                                            div()
                                                .id("frame-activity-leave")
                                                .size(px(28.))
                                                .rounded(px(6.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(color("--interactive-background-hover"))
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.leave_activity_by_hand(cx);
                                                    cx.notify();
                                                }))
                                                .child(icon(
                                                    "close",
                                                    16.,
                                                    "--interactive-icon-default",
                                                )),
                                        ),
                                ),
                        )
                        .child(div().flex_1().min_h(px(0.)).w_full().child(stage_inner)),
                )
                .into_any_element(),
        )
    }

    /// The running activity's page over the whole of its parent, or the spinner until it has a URL. Whoever draws it
    /// sets `stage_seen`.
    pub(super) fn activity_stage_view(&self) -> AnyElement {
        let has_page = self
            .activities
            .running
            .as_ref()
            .is_some_and(|running| running.page().is_some());
        if has_page {
            self.activity_page_box()
        } else {
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::voice_view::spinner())
                .into_any_element()
        }
    }

    /// The box the page is laid over, on the stage of the window being drawn.
    pub(super) fn activity_page_box(&self) -> AnyElement {
        let stage = div().relative().size_full();
        // Where the page's view sits, tested for layers drawn over it (`web_frames.rs`).
        if self.vv.popout_render {
            stage.child(self.activities.outside.probe_stage(STAGE_ANCHOR.to_owned()))
        } else {
            stage
                .child(self.anchor_probe("activity-stage"))
                .child(self.web_frames.probe_stage(STAGE_ANCHOR.to_owned()))
        }
        .into_any_element()
    }

    /// Renders the inline Activity stage panel when an activity is running in the currently viewed text/DM channel.
    pub(super) fn text_activity_stage(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let running = self.activities.running.as_ref()?;
        let current_channel = self.channel?;
        if running.channel != current_channel
            || self.activities.text_stage_minimized
            || self.activity_window().is_some()
            || self.call.as_ref().is_some_and(|c| c.channel == running.channel)
        {
            return None;
        }
        let app_name = self.running_activity_name().unwrap_or_default();
        self.activities.stage_seen = true;
        let stage_inner: AnyElement = if running.page().is_some() {
            self.activity_page_box()
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::voice_view::spinner())
                .into_any_element()
        };
        Some(
            div()
                .id("text-activity-stage")
                .flex_none()
                .mx(px(16.))
                .mt(px(8.))
                .mb(px(8.))
                .h(px(420.))
                .rounded(px(10.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(color("--black"))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(40.))
                        .flex_none()
                        .px(px(12.))
                        .bg(color("--background-surface-high"))
                        .border_b_1()
                        .border_color(color("--border-subtle"))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .min_w_0()
                                .child(icon("activity_game", 16., "--icon-subtle"))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--text-strong"))
                                        .child(app_name),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("text-activity-minimize")
                                        .size(px(28.))
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(color("--interactive-background-hover")))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.activities.text_stage_minimized = true;
                                            cx.notify();
                                        }))
                                        .child(icon("minimize", 16., "--interactive-icon-default")),
                                )
                                .child(self.activity_popout_button(cx))
                                .child(
                                    div()
                                        .id("text-activity-leave")
                                        .size(px(28.))
                                        .rounded(px(6.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(color("--interactive-background-hover")))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.leave_activity_by_hand(cx);
                                            cx.notify();
                                        }))
                                        .child(icon(
                                            "activity_leave",
                                            16.,
                                            "--interactive-icon-default",
                                        )),
                                ),
                        ),
                )
                .child(div().flex_1().min_h(px(0.)).w_full().child(stage_inner))
                .into_any_element(),
        )
    }

    /// Module 12830 (`VoiceChannelAppSurface`, CSS `649914`): renders the embedded app stage over its whole parent,
    /// over `--black`, with all 7 lifecycle states (`Launched`, `RenderingElsewhere`, `NoApplication`,
    /// `DoesNotSupportSurface`, `Error`, `AwaitingLaunch`/`Loading`).
    pub(super) fn render_voice_channel_app_surface(
        &self,
        state: VoiceAppSurfaceState,
    ) -> AnyElement {
        let stage_inner: AnyElement = match state {
            VoiceAppSurfaceState::Launched => self.activity_page_box(),
            VoiceAppSurfaceState::AwaitingLaunch | VoiceAppSurfaceState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::voice_view::spinner())
                .into_any_element(),
            _ => {
                let (heading, err) = voice_app_surface_status_copy(state)
                    .unwrap_or_else(|| (dc_intl::t("VquUff").to_owned(), None));
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .p(px(24.))
                    .child(icon("home_shop", 32., "--icon-muted"))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-default"))
                            .child(heading),
                    )
                    .children(err.map(|e| {
                        div()
                            .text_size(px(13.))
                            .text_color(color("--text-feedback-critical"))
                            .child(e)
                    }))
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .bg(color("--black"))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(div().size_full().child(stage_inner))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        VoiceAppSurfaceState, camera_label, elapsed_text, pip_activity_title,
        pip_expand_aria_label, voice_app_surface_status_copy,
    };

    #[test]
    fn the_camera_button_says_what_it_would_do_or_that_it_may_not() {
        assert_eq!(dc_intl::t(camera_label(false, true)), "Turn On Camera");
        assert_eq!(dc_intl::t(camera_label(true, true)), "Turn Off Camera");
        assert_eq!(camera_label(false, false), "uQn9B8");
        assert_eq!(camera_label(true, false), "uQn9B8");
    }

    #[test]
    fn the_bot_membership_is_told_only_from_what_the_stores_know() {
        use super::bot_membership;
        let member = |guild: u64, bot: u64| guild == 44 && bot == 7;
        // Outside a guild there is no bot scope; nor for an application the authorize GET named no bot for.
        assert_eq!(bot_membership(None, Some(&Some(7)), member), Some(false));
        assert_eq!(bot_membership(Some(44), Some(&None), member), Some(false));
        // The member list has the bot: it is a member.
        assert_eq!(bot_membership(Some(44), Some(&Some(7)), member), Some(true));
        // The bot is not known yet, or the member list does not have it: cannot be told.
        assert_eq!(bot_membership(Some(44), None, member), None);
        assert_eq!(bot_membership(Some(44), Some(&Some(8)), member), None);
    }

    #[test]
    fn the_sdk_user_carries_the_public_flags_and_the_decoration_like_module_639621() {
        let user = dc_state::User {
            id: 9,
            username: "me".into(),
            discriminator: "0".into(),
            public_flags: 64,
            flags: 1 << 20,
            avatar_decoration: Some(Box::new(dc_state::collectibles::AvatarDecoration {
                sku_id: 77,
                asset: Some("a_deco".into()),
                expires_at: None,
            })),
            ..Default::default()
        };
        let value = super::user_json(&user);
        assert_eq!(value["flags"], 64);
        assert_eq!(value["public_flags"], 64);
        assert_eq!(value["premium_type"], 0);
        assert_eq!(
            value["avatar_decoration_data"],
            serde_json::json!({"asset": "a_deco", "sku_id": "77", "expires_at": null})
        );
        assert!(value["avatar"].is_null());
        let plain = super::user_json(&dc_state::User::default());
        assert!(plain["avatar_decoration_data"].is_null());
    }

    #[test]
    fn the_counter_reads_like_the_official_one() {
        assert_eq!(elapsed_text(3), "00:03 elapsed");
        assert_eq!(elapsed_text(75), "01:15 elapsed");
        assert_eq!(elapsed_text(3600 + 61), "01:01:01 elapsed");
    }

    #[test]
    fn voice_app_surface_12830_and_pip_controls_56129() {
        for key in ["2KIDX+", "VquUff", "Sd9D/R", "2TiKgS", "oN8bqe", "R/FK4A"] {
            assert!(dc_intl::has_key(key), "missing 12830/56129 key {key}");
        }
        assert!(voice_app_surface_status_copy(VoiceAppSurfaceState::RenderingElsewhere).is_some());
        assert!(voice_app_surface_status_copy(VoiceAppSurfaceState::Error).is_some());
        assert_eq!(pip_expand_aria_label(true), dc_intl::t("2TiKgS"));
        assert_eq!(pip_expand_aria_label(false), dc_intl::t("oN8bqe"));
        assert_eq!(pip_activity_title(Some("Chess"), Some("General")), "Chess");
        assert_eq!(pip_activity_title(None, Some("General")), "General");
    }

    /// Launching the activity of a quest the user already completed (modules 787389, 273626, 456006, 921575, 596339,
    /// 378187): the frame opens the same way, the activity hears the quest is completed, and no heartbeat is sent.
    #[test]
    fn a_completed_quests_activity_launches_as_a_plain_main_frame() {
        use super::super::activity_launch::{main_frame_url, ticket_body};
        use super::super::quests::matching_quest_heartbeats;
        let app = "1300000000000000001";
        let quest = dc_state::quests::Quest::from_value(&serde_json::json!({
            "id": "q_dune",
            "config": {
                "id": "q_dune",
                "config_version": 2,
                "starts_at": "2026-12-01T00:00:00Z",
                "expires_at": "2099-01-01T00:00:00Z",
                "features": [dc_state::quests::feature::MANUAL_HEARTBEAT_INITIALIZATION],
                "application": {"id": app, "name": "Quest Activity"},
                "messages": {"quest_name": "Dune Quest", "game_title": "Quest Activity", "game_publisher": "Pub"},
                "cta_config": {"link": "https://example.com/quest"},
                "task_config_v2": {
                    "tasks": {
                        "PLAY_ACTIVITY": {"type": "PLAY_ACTIVITY", "target": 900, "applications": [{"id": app}]}
                    }
                },
                "rewards_config": {"rewards": [], "platforms": [0]}
            },
            "user_status": {
                "quest_id": "q_dune",
                "enrolled_at": "2026-12-08T10:00:00Z",
                "completed_at": "2026-12-08T10:15:00Z",
                "progress": {"PLAY_ACTIVITY": {"event_name": "PLAY_ACTIVITY", "value": 900, "heartbeat": null}}
            }
        }))
        .unwrap();
        let mut store = dc_state::quests::QuestStore::default();
        store.quests.push(quest);
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-09T12:00:00Z")
            .unwrap()
            .timestamp_millis();
        let quest = &store.quests[0];

        // The launch target is the quest's activity; completion changes nothing about it.
        assert_eq!(quest.activity_application_id(), Some(app));
        assert_eq!(
            ticket_body(0),
            serde_json::json!({"use_stateless_ticket": true, "surface": 0})
        );
        let url = main_frame_url(app, Some("tk"), "fr");
        assert_eq!(
            url,
            format!(
                "https://{app}.discordsays.com/?{}",
                concat!(
                    "instance_id=example-cl-instance&platform=desktop&discord_proxy_ticket=tk",
                    "&theme=darker&ui_density=cozy&message_display_compact=false&font_scale=100",
                    "&reduced_motion=false&high_contrast=false&forced_colors=false",
                    "&underline_links=false",
                    "&surface=0&frame_id=fr&discord_shim=1",
                )
            )
        );
        assert!(!url.contains("launch_id") && !url.contains("location_id"));

        // `GET_QUEST` still names the quest, with its completion.
        let reply = super::get_quest_reply(&store, app, now).unwrap();
        assert_eq!(reply["quest_id"], "q_dune");
        assert_eq!(reply["completed_at"], "2026-12-08T10:15:00Z");
        assert_eq!(reply["external_cta_url"], "https://example.com/quest");
        assert!(super::get_quest_reply(&store, "1300000000000000002", now).is_none());

        // Even after `QUEST_START_TIMER` unlocks it, a completed quest gets no heartbeat (`M` of module 378187).
        let manual: std::collections::HashSet<String> = ["q_dune".to_owned()].into();
        let beats = matching_quest_heartbeats(
            &store.quests,
            &[],
            &[],
            &std::collections::HashMap::new(),
            &[],
            None,
            Some(app),
            &manual,
            now,
        );
        assert!(beats.is_empty());

        // The header shows the finished quest at 100% and does not tick.
        let header = store.activity_header_quest(app, now).unwrap();
        assert_eq!(header.activity_header_progress(now, false).label, "100%");
        assert!(!header.progress_refreshes(now, false));
    }

    #[test]
    fn the_activity_stage_keeps_the_room_of_module_699707() {
        use super::activity_stage_box;
        let bare = activity_stage_box(1000., 600., false, false);
        assert_eq!((bare.top, bare.height, bare.width), (120., 360., 640.));
        assert_eq!((bare.left, bare.toggle_top), (180., Some(488.)));
        let with_people = activity_stage_box(1000., 600., true, false);
        assert_eq!((with_people.top, with_people.height), (80., 320.));
        assert_eq!(with_people.toggle_top, Some(416.));
        let small = activity_stage_box(1000., 300., false, false);
        assert_eq!((small.top, small.height, small.toggle_top), (80., 140., None));
        // A responsive page takes the whole width; no stage is wider than the area.
        let wide = activity_stage_box(1000., 600., false, true);
        assert_eq!((wide.left, wide.width, wide.height), (0., 1000., 360.));
        let narrow = activity_stage_box(320., 600., false, false);
        assert_eq!((narrow.width, narrow.height, narrow.top), (320., 180., 210.));
    }

    #[test]
    fn heartbeat_delay_is_a_minute_or_the_time_left_plus_a_second() {
        use super::super::quests::heartbeat_delay_ms;
        assert_eq!(heartbeat_delay_ms(900., 0.), 60_000);
        assert_eq!(heartbeat_delay_ms(900., 840.), 61_000);
        assert_eq!(heartbeat_delay_ms(900., 870.5), 30_500);
        assert_eq!(heartbeat_delay_ms(900., 900.), 1_000);
        assert_eq!(heartbeat_delay_ms(900., 950.), 1_000);
    }
}

#[cfg(all(test, feature = "capture"))]
pub(super) mod call_tests {
    use super::super::Root;
    use dc_state::Id;
    use gpui::{Entity, TestAppContext, VisualContext as _, VisualTestContext, px, size};
    use serde_json::json;

    const ME: Id = 1;
    const DM: Id = 600;
    const GROUP: Id = 601;
    pub(in crate::ui) const VOICE: Id = 502;

    pub(in crate::ui) fn root(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
        let (requests, _queue) = crate::net::request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "session_id": "s1",
                    "user": {"id": "1", "username": "me"},
                    "users": [{"id": "2", "username": "two"}, {"id": "3", "username": "three"}],
                    "private_channels": [
                        {"id": "600", "type": 1, "recipient_ids": ["2"]},
                        {"id": "601", "type": 3, "name": "group", "recipient_ids": ["2", "3"]}
                    ],
                    "guilds": [{
                        "id": "500", "name": "Guild", "owner_id": "1",
                        "channels": [
                            {"id": "501", "type": 0, "name": "general", "position": 0},
                            {"id": "502", "type": 2, "name": "voice", "position": 1}
                        ],
                        "roles": [
                            {"id": "500", "name": "@everyone", "position": 0, "permissions": "0"}
                        ],
                        "members": [{"user": {"id": "1", "username": "me"}, "roles": []}]
                    }]
                }),
            );
            root.ready = true;
            cx.notify();
        });
        let window = cx.window_handle();
        cx.simulate_window_resize(window, size(px(1400.), px(1200.)));
        (root, cx)
    }

    /// This account and user 2 in the call of `channel`, without video.
    pub(in crate::ui) fn enter(
        root: &mut Root,
        guild: Id,
        channel: Id,
        cx: &mut gpui::Context<Root>,
    ) {
        for (user, session) in [(ME, "s1"), (2, "s2")] {
            let mut state = json!({
                "channel_id": channel.to_string(),
                "user_id": user.to_string(),
                "session_id": session,
            });
            if guild != 0 {
                state["guild_id"] = json!(guild.to_string());
            }
            root.stores.dispatch("VOICE_STATE_UPDATE", &state);
        }
        if guild == 0 {
            root.select_home(Some(channel));
            root.fake_dm_call(channel, cx);
        } else {
            root.fake_guild_call(guild, channel);
            root.open_voice_view(guild, channel, cx);
        }
    }

    fn stage(cx: &mut VisualTestContext, root: &Entity<Root>) -> Option<[f32; 4]> {
        use super::super::motion;
        cx.run_until_parked();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        // The call area's height has a transition of its own: a second later it has ended.
        motion::freeze(Some(motion::now() + 1000.));
        crate::parity::clear();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        crate::parity::snapshot()
            .into_iter()
            .find(|(name, _)| name == "call-activity-stage")
            .map(|(_, bounds)| bounds)
    }

    /// The window's element tree is deep: an unoptimized build needs more stack than a test thread has.
    pub(in crate::ui) fn with_stack(test: fn()) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(test)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn the_red_button_leaves_the_selected_activity_then_the_call() {
        use super::super::voice_view::EndButton;
        with_stack(|| {
            let mut app = TestAppContext::single();
            let (root, cx) = root(&mut app);
            root.update(cx, |root, cx| {
                enter(root, 0, DM, cx);
                assert_eq!(root.end_button(DM, false), EndButton::Call);
                root.script_activity_demo("others", cx);
                assert_eq!(root.end_button(DM, false), EndButton::Call);
                root.script_activity_demo("", cx);
                assert_eq!(root.end_button(DM, false), EndButton::Activity);
                // Another participant is selected: the button is the call's, or the watched stream's.
                root.vv.focus.grid();
                assert_eq!(root.end_button(DM, false), EndButton::Call);
                assert_eq!(root.end_button(DM, true), EndButton::Stream);
                root.show_running_activity(cx);
                root.leave_activity(cx);
                assert_eq!(root.end_button(DM, false), EndButton::Call);
            });
        });
    }

    #[test]
    fn a_running_activity_is_on_the_stage_of_its_call() {
        with_stack(|| {
            for (guild, channel) in [(0, DM), (0, GROUP), (500, VOICE)] {
                let mut app = TestAppContext::single();
                let (root, cx) = root(&mut app);
                root.update(cx, |root, cx| enter(root, guild, channel, cx));
                assert_eq!(stage(cx, &root), None, "{channel}: no activity yet");
                root.update(cx, |root, cx| root.script_activity_demo("", cx));
                let [left, _, width, height] =
                    stage(cx, &root).unwrap_or_else(|| panic!("{channel}: no stage"));
                assert!(width > 300. && height > 100., "{channel}: {width}x{height}");
                root.read_with(cx, |root, _| {
                    // A group's member list is under the call area, not beside it.
                    assert_eq!(root.group_members_shown(), channel == GROUP);
                    let middle = (root.combined_sidebar_width() + root.viewport.0) / 2.;
                    let off = left + width / 2. - middle;
                    assert!(off.abs() < 1., "{channel}: {off}px off the middle");
                    assert!(!root.activities.pip, "{channel}: picture-in-picture");
                });
                // On another page the activity is the floating window; opening it goes back to its call.
                root.update(cx, |root, _| root.select(500, Some(501)));
                assert_eq!(stage(cx, &root), None, "{channel}: elsewhere");
                assert!(root.read_with(cx, |root, _| root.activities.pip));
                root.update(cx, |root, cx| root.show_running_activity(cx));
                assert!(stage(cx, &root).is_some(), "{channel}: opened again");
            }
        });
    }
}
