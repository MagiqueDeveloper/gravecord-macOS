//! The call bar's two chevron menus: the Share button's while we stream (`manage-streams`, module 848362, with the
//! stream's own items of module 600125 in their `minimal` order: Stop Streaming, Change Stream, Stream Quality, Share
//! Stream Audio) and the camera button's (`video-device-context`, module 28499: the cameras in a submenu, Preview
//! Camera and Video Settings), which the voice panel's camera button opens too. The Share menu is measured in
//! `design/dom/popouts/stream-chevron-menu-darker-cozy.json`: 182.34px wide, centred over the button, 8px above it.
//!
//! Report Problem (module 74329) sits in its own bottom group, opening `stream_report` (module 956215).
//!
//! Every row is the menu component of `go_live` (`MenuItem`, `MenuCheckboxItem`, `MenuRadioItem`, the group labels and
//! separators) in the call view's `midnight` palette. A press inside the menu or its submenu stays there: the panels
//! occlude what is under them and stop the press, and each closes the menu only for a press outside both.

use super::go_live::{self, Prefs, Tint};
use super::motion::{PopKind, PopSide, Popout as _};
use super::settings::voice_camera::chosen;
use super::voice_view::{MENU_MAX_WIDTH, menu_slot};
use super::Root;
use dc_media::camera::CameraDevice;
use dc_media::screen::Resolution;
use dc_tokens::Theme;
use gpui::{
    AnyElement, Context, IntoElement, MouseDownEvent, Pixels, Point, SharedString, deferred, div,
    prelude::*, px, rgba,
};

/// `menu_M3qk4j` of the share menu: the rows (164.34) and 8px of padding and the border either side.
const WIDTH: f32 = 182.34;
/// `submenu_M3qk4j`: at least 188 wide.
const SUBMENU_WIDTH: f32 = 188.;
/// Anchors of the two panels and of the Stream Quality row, read back to keep presses inside them.
const SHARE_PANEL: &str = "voice-share-menu";
const SHARE_ORIGIN: &str = "voice-share-origin";
const QUALITY_PANEL: &str = "voice-quality-menu";
const QUALITY_ROW: &str = "vmenu-stream-quality";
/// `fixed_M3qk4j`: the camera menu.
const CAMERA_WIDTH: f32 = 220.;
/// Anchors of the camera menu, its submenu and the row between them.
const CAMERA_PANEL: &str = "voice-camera-menu";
const CAMERAS_PANEL: &str = "voice-cameras-menu";
const CAMERA_ROW: &str = "vmenu-cameras";

/// `midnight`: the call container carries `theme-midnight`, whatever the app's own theme is.
fn mid(name: &str) -> gpui::Rgba {
    rgba(Theme::Midnight.color(name))
}

/// The Frame Rate group of Stream Quality (`ce` of module 753070): 15, 30 and 60.
pub(super) const STREAM_FRAME_RATES: [u32; 3] = [15, 30, 60];
/// The Resolution group (`Jk`): 480p to Source.
pub(super) const STREAM_RESOLUTIONS: [Resolution; 5] = [
    Resolution::P480,
    Resolution::P720,
    Resolution::P1080,
    Resolution::P1440,
    Resolution::Source,
];

/// `bW+JCW`: "15 FPS".
pub(super) fn frame_rate_label(fps: u32) -> String {
    dc_intl::msg!("bW+JCW", value = fps)
}

fn frame_rate_shows_premium(prefs: &Prefs, account: go_live::Account, fps: u32) -> bool {
    !go_live::frame_rate_choice(prefs, account, fps).0
}

fn resolution_shows_premium(
    prefs: &Prefs,
    account: go_live::Account,
    resolution: Resolution,
) -> bool {
    !go_live::resolution_choice(prefs, account, resolution).0
}

/// What a choice of Stream Quality does: apply the pair as Custom, or open the upsell when the account may not use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QualityChoice {
    Apply(Resolution, u32),
    Upsell,
}

/// `P` of module 600125 for a Frame Rate row.
pub(super) fn choose_frame_rate(
    prefs: &Prefs,
    account: go_live::Account,
    fps: u32,
) -> QualityChoice {
    match go_live::frame_rate_choice(prefs, account, fps) {
        (true, resolution) => QualityChoice::Apply(resolution, fps),
        (false, _) => QualityChoice::Upsell,
    }
}

/// `P` of module 600125 for a Resolution row.
pub(super) fn choose_resolution(
    prefs: &Prefs,
    account: go_live::Account,
    resolution: Resolution,
) -> QualityChoice {
    match go_live::resolution_choice(prefs, account, resolution) {
        (true, fps) => QualityChoice::Apply(resolution, fps),
        (false, _) => QualityChoice::Upsell,
    }
}

impl Root {
    pub(super) fn menu_at(&self, anchor_id: &str, width: f32, height: f32) -> Option<(f32, f32)> {
        let anchor = self.tip_anchors.borrow().get(anchor_id).copied()?;
        let centre = f32::from(anchor.left()) + f32::from(anchor.size.width) / 2.;
        let (ox, oy) = self.call_origin();
        let top = super::audio_menu::popout_top(
            f32::from(anchor.top()),
            f32::from(anchor.bottom()),
            height,
            8.,
            self.viewport.1,
        );
        Some((centre - width / 2. - ox, top - oy))
    }

    /// Whether a press is inside one of the share menu's panels.
    fn inside_share_menus(&self, position: Point<Pixels>) -> bool {
        let anchors = self.tip_anchors.borrow();
        let inside = |key: &str| {
            anchors
                .get(key)
                .is_some_and(|bounds| bounds.contains(&position))
        };
        inside(SHARE_PANEL) || (self.vv.quality_open && inside(QUALITY_PANEL))
    }

    fn close_share_menu(&mut self, cx: &mut Context<Self>) {
        self.vv.menu = None;
        self.vv.quality_open = false;
        if self.panel.popout == Some(super::voice_panel::Popout::ManageStreams) {
            self.close_panel_popout(cx);
        }
        cx.notify();
    }

    /// Applies a Stream Quality choice: the store takes Custom with the pair (`setGoLiveSource` with
    /// `PRESET_CUSTOM`), and the running stream follows it. A choice the account may not use opens the upsell.
    pub(super) fn apply_stream_quality(&mut self, choice: QualityChoice, cx: &mut Context<Self>) {
        match choice {
            QualityChoice::Upsell => {
                self.close_share_menu(cx);
                self.open_stream_upsell(false, cx);
            }
            QualityChoice::Apply(resolution, fps) => {
                let prefs = Prefs::load();
                let next = Prefs {
                    preset: go_live::Preset::Custom,
                    resolution,
                    fps,
                    ..prefs
                };
                if next != prefs {
                    self.restart_stream_with(next, cx);
                }
                cx.notify();
            }
        }
    }

    /// Share Stream Audio (`$` of module 600125): the store's `soundshareEnabled` flips and the stream follows it.
    pub(super) fn toggle_stream_audio(&mut self, cx: &mut Context<Self>) {
        let prefs = Prefs::load();
        self.restart_stream_with(
            Prefs {
                sound: !prefs.sound,
                ..prefs
            },
            cx,
        );
        cx.notify();
    }

    /// The Share button's chevron menu.
    pub(super) fn share_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let prefs = Prefs::load();
        let tint: Tint = mid;
        // Hovering a row without a submenu closes the open one, as the official menu's focus moves.
        fn leave_submenu(
            cx: &mut Context<Root>,
        ) -> impl Fn(&bool, &mut gpui::Window, &mut gpui::App) + 'static {
            cx.listener(|this, inside: &bool, _, cx| {
                if *inside && this.vv.quality_open {
                    this.vv.quality_open = false;
                    cx.notify();
                }
            })
        }
        let mut rows: Vec<AnyElement> = vec![
            go_live::icon_row(
                "vmenu-stop-stream",
                "menu_stop_stream",
                dc_intl::tr("Stop Streaming"),
                true,
                tint,
                cx,
                |this, cx| {
                    this.close_share_menu(cx);
                    this.stream_stop(cx);
                },
            )
            .on_hover(leave_submenu(cx))
            .into_any_element(),
            go_live::icon_row(
                "vmenu-change-stream",
                "menu_change_stream",
                dc_intl::tr("Change Stream"),
                false,
                tint,
                cx,
                |this, cx| {
                    this.close_share_menu(cx);
                    this.open_go_live(cx);
                },
            )
            .on_hover(leave_submenu(cx))
            .into_any_element(),
            go_live::caret_row(
                QUALITY_ROW,
                dc_intl::tr("Stream Quality"),
                self.vv.quality_open,
                tint,
                cx,
                |this, open, cx| {
                    this.vv.quality_open = open;
                    cx.notify();
                },
            )
            .child(self.anchor_probe(QUALITY_ROW))
            .into_any_element(),
            go_live::check_row(
                "vmenu-stream-audio",
                dc_intl::tr("Share Stream Audio"),
                prefs.sound,
                tint,
                cx,
                |this, cx| this.toggle_stream_audio(cx),
            )
            .on_hover(leave_submenu(cx))
            .into_any_element(),
        ];
        let mut height = 36. * rows.len() as f32 + 18.;
        if let Some(me) = self.stores.current_user.as_ref().map(|user| user.id) {
            rows.push(go_live::separator(tint));
            rows.push(
                go_live::icon_row(
                    "vmenu-report-stream",
                    "shop_circle_error",
                    dc_intl::tr("Report Problem"),
                    true,
                    tint,
                    cx,
                    move |this, cx| {
                        this.close_share_menu(cx);
                        this.open_stream_report(me, cx);
                    },
                )
                .on_hover(leave_submenu(cx))
                .into_any_element(),
            );
            height += 17. + 36.;
        }
        let Some((left, top)) = self.menu_at("call-screen-group", 640., height) else {
            return Vec::new();
        };
        let mut out = vec![
            deferred(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(640.))
                    .flex()
                    .justify_center()
                    .child(self.anchor_probe(SHARE_ORIGIN))
                    .child(
                        // `menu_M3qk4j` is as wide as its longest row: 182.34 in the capture, wider when this
                        // client's text runs longer.
                        go_live::menu_frame(SHARE_PANEL, tint)
                            .min_w(px(WIDTH))
                            .max_w(px(320.))
                            .child(self.anchor_probe(SHARE_PANEL))
                            .popout(SHARE_PANEL, PopKind::Fade, PopSide::Top)
                            .on_mouse_down_out(cx.listener(
                                |this, event: &MouseDownEvent, _, cx| {
                                    if !this.inside_share_menus(event.position) {
                                        this.vv.quality_open = false;
                                        this.close_call_popup(event, cx);
                                    }
                                },
                            ))
                            .children(rows),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        ];
        if self.vv.quality_open
            && let Some(row) = self.tip_anchors.borrow().get(QUALITY_ROW).copied()
        {
            // The view's origin in the window, read off the share container where it was drawn.
            let origin = self
                .tip_anchors
                .borrow()
                .get(SHARE_ORIGIN)
                .map(|panel| (f32::from(panel.left()) - left, f32::from(panel.top()) - top))
                .unwrap_or_else(|| self.call_origin());
            out.push(self.quality_submenu(row, origin, cx));
        }
        out
    }

    /// Official `ManageStreamsMenu` (`navId: "manage-streams"`, `minimal: true`) anchored above the bottom-left
    /// voice panel `"voice-screen"` button (`web.72656029554c0370.js @ 3318400` / `10438349`).
    /// Works in both text channels and the call view since `voice_panel_layer` renders at window root.
    pub(super) fn manage_streams_panel_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(anchor) = self.tip_anchors.borrow().get("voice-screen").copied() else {
            return Vec::new();
        };
        let prefs = Prefs::load();
        let tint: Tint = mid;
        let own_streaming = self.own_stream().is_some();
        let watched = self.watched_streams();
        if !own_streaming && watched.is_empty() {
            return Vec::new();
        }
        fn leave_submenu(
            cx: &mut Context<Root>,
        ) -> impl Fn(&bool, &mut gpui::Window, &mut gpui::App) + 'static {
            cx.listener(|this, inside: &bool, _, cx| {
                if *inside && this.vv.quality_open {
                    this.vv.quality_open = false;
                    cx.notify();
                }
            })
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut height = 18.0_f32;
        if !watched.is_empty() {
            for (owner, name) in watched {
                let label = dc_intl::format("7rkg+/", &[("username", name.into())]);
                rows.push(
                    go_live::icon_row(
                        SharedString::from(format!("panel-stop-watching-{owner}")),
                        "menu_stop_stream",
                        &label,
                        false,
                        tint,
                        cx,
                        move |this, cx| {
                            this.close_share_menu(cx);
                            this.unwatch_stream_of(owner, cx);
                        },
                    )
                    .on_hover(leave_submenu(cx))
                    .into_any_element(),
                );
                height += 36.;
            }
            rows.push(go_live::separator(tint));
            height += 17.;
        }
        if own_streaming {
            rows.push(
                go_live::icon_row(
                    "panel-vmenu-stop-stream",
                    "menu_stop_stream",
                    dc_intl::tr("Stop Streaming"),
                    true,
                    tint,
                    cx,
                    |this, cx| {
                        this.close_share_menu(cx);
                        this.stream_stop(cx);
                    },
                )
                .on_hover(leave_submenu(cx))
                .into_any_element(),
            );
            rows.push(
                go_live::icon_row(
                    "panel-vmenu-change-stream",
                    "menu_change_stream",
                    dc_intl::tr("Change Stream"),
                    false,
                    tint,
                    cx,
                    |this, cx| {
                        this.close_share_menu(cx);
                        this.open_go_live(cx);
                    },
                )
                .on_hover(leave_submenu(cx))
                .into_any_element(),
            );
            rows.push(
                go_live::caret_row(
                    QUALITY_ROW,
                    dc_intl::tr("Stream Quality"),
                    self.vv.quality_open,
                    tint,
                    cx,
                    |this, open, cx| {
                        this.vv.quality_open = open;
                        cx.notify();
                    },
                )
                .child(self.anchor_probe(QUALITY_ROW))
                .into_any_element(),
            );
            rows.push(
                go_live::check_row(
                    "panel-vmenu-stream-audio",
                    dc_intl::tr("Share Stream Audio"),
                    prefs.sound,
                    tint,
                    cx,
                    |this, cx| this.toggle_stream_audio(cx),
                )
                .on_hover(leave_submenu(cx))
                .into_any_element(),
            );
            height += 36. * 4.;
            if let Some(me) = self.stores.current_user.as_ref().map(|user| user.id) {
                rows.push(go_live::separator(tint));
                rows.push(
                    go_live::icon_row(
                        "panel-vmenu-report-stream",
                        "shop_circle_error",
                        dc_intl::tr("Report Problem"),
                        true,
                        tint,
                        cx,
                        move |this, cx| {
                            this.close_share_menu(cx);
                            this.open_stream_report(me, cx);
                        },
                    )
                    .on_hover(leave_submenu(cx))
                    .into_any_element(),
                );
                height += 17. + 36.;
            }
        } else {
            rows.push(
                go_live::icon_row(
                    "panel-vmenu-share-screen",
                    "menu_change_stream",
                    dc_intl::tr("Share Your Screen"),
                    false,
                    tint,
                    cx,
                    |this, cx| {
                        this.close_share_menu(cx);
                        this.open_go_live(cx);
                    },
                )
                .into_any_element(),
            );
            height += 36.;
        }
        let (viewport_width, viewport_height) = self.viewport;
        let top = super::audio_menu::popout_top(
            f32::from(anchor.top()),
            f32::from(anchor.bottom()),
            height,
            8.,
            viewport_height,
        );
        let centre = (f32::from(anchor.left()) + f32::from(anchor.right())) / 2.;
        let left = (centre - WIDTH / 2.).clamp(8., (viewport_width - WIDTH - 8.).max(8.));
        let mut out = vec![
            deferred(
                div().absolute().left(px(left)).top(px(top)).child(
                    go_live::menu_frame(SHARE_PANEL, tint)
                        .min_w(px(WIDTH))
                        .max_w(px(320.))
                        .child(self.anchor_probe(SHARE_PANEL))
                        .popout(SHARE_PANEL, PopKind::Fade, PopSide::Top)
                        .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if !this.inside_share_menus(event.position) {
                                this.vv.quality_open = false;
                                this.close_panel_popout(cx);
                            }
                        }))
                        .children(rows),
                ),
            )
            .with_priority(3)
            .into_any_element(),
        ];
        if own_streaming
            && self.vv.quality_open
            && let Some(row) = self.tip_anchors.borrow().get(QUALITY_ROW).copied()
        {
            out.push(self.quality_submenu(row, (0., 0.), cx));
        }
        out
    }

    /// The streams of others this client watches: the owner and their name (`b` of module 848362).
    pub(super) fn watched_streams(&self) -> Vec<(u64, String)> {
        let me = self.stores.current_user.as_ref().map(|me| me.id);
        let Some(call) = &self.call else {
            return Vec::new();
        };
        self.stores
            .voice_members(call.guild, call.channel)
            .into_iter()
            .filter(|state| Some(state.user_id) != me)
            .filter(|state| {
                self.video_stream_of(state.user_id)
                    .is_some_and(|info| info.role == dc_voice::streams::Role::Watch)
            })
            .map(|state| {
                let name = self
                    .stores
                    .users
                    .get(&state.user_id)
                    .map(|user| user.display_name().to_owned())
                    .unwrap_or_default();
                (state.user_id, name)
            })
            .collect()
    }

    /// `manage-streams` with `hideSelfOptions`: Stop Watching for each watched stream of someone else, none when
    /// the only one is the focused one.
    pub(super) fn watched_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let streams = self.watched_streams();
        let focused = match self.vv.focus.tile {
            Some((user, super::video_tiles::TileKind::Stream)) => Some(user),
            _ => None,
        };
        if streams.is_empty() || (streams.len() == 1 && Some(streams[0].0) == focused) {
            return Vec::new();
        }
        let rows: Vec<AnyElement> = streams
            .into_iter()
            .map(|(owner, name)| {
                self.vmenu_row_ex(
                    ("vmenu-stop-watching-of", owner as usize),
                    Some("voice_bar_screen_active"),
                    dc_intl::format("7rkg+/", &[("username", name.into())]),
                    None,
                    true,
                    false,
                    false,
                    cx,
                    move |this, _, cx| {
                        this.vv.menu = None;
                        this.unwatch_stream_of(owner, cx);
                    },
                )
            })
            .collect();
        let height = 36. * rows.len() as f32 + 16.;
        let Some((left, top)) = self.menu_at("call-end-group", MENU_MAX_WIDTH, height) else {
            return Vec::new();
        };
        vec![
            deferred(
                menu_slot(left, top).justify_center().child(
                    self.menu_panel(WIDTH, true)
                        .id("voice-watched-menu")
                        .popout("voice-watched-menu", PopKind::Fade, PopSide::Top)
                        .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.close_call_popup(event, cx);
                        }))
                        .children(rows),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        ]
    }

    /// The rows of Stream Quality (module 600125 `W`): the Frame Rate group (15, 30, 60 FPS), a separator, and the
    /// Resolution group (480p to Source), each a radio checked at the stored choice. A choice the account may not use
    /// is not greyed: it opens the upsell. Other menus (a stream tile's) can show the same rows.
    pub(super) fn stream_quality_rows(
        &self,
        tint: Tint,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, f32)> {
        let prefs = Prefs::load();
        let account = self.stream_account();
        let (active_resolution, active_fps) = self
            .own_started()
            .map(|started| started.quality)
            .unwrap_or_else(|| prefs.shown(account));
        let mut rows: Vec<(AnyElement, f32)> =
            vec![(go_live::group_label(dc_intl::tr("Frame Rate"), tint), 36.)];
        for fps in STREAM_FRAME_RATES {
            let label = frame_rate_label(fps);
            let content = if frame_rate_shows_premium(&prefs, account, fps) {
                go_live::premium_label(label)
            } else {
                div().child(label).into_any_element()
            };
            rows.push((
                go_live::radio_row(
                    SharedString::from(format!("stream-settings-fps-{fps}")),
                    content,
                    None,
                    active_fps == fps,
                    tint,
                    cx,
                    move |this, cx| {
                        let choice = choose_frame_rate(&Prefs::load(), this.stream_account(), fps);
                        this.apply_stream_quality(choice, cx);
                    },
                )
                .into_any_element(),
                36.,
            ));
        }
        rows.push((go_live::separator(tint), 17.));
        rows.push((go_live::group_label(dc_intl::tr("Resolution"), tint), 36.));
        let is_device = self
            .own_started()
            .is_some_and(|started| started.is_device());
        for resolution in STREAM_RESOLUTIONS {
            if is_device && resolution == Resolution::Source {
                continue;
            }
            let label = go_live::resolution_text(resolution);
            let content = if resolution_shows_premium(&prefs, account, resolution) {
                go_live::premium_label(label)
            } else {
                div().child(label).into_any_element()
            };
            rows.push((
                go_live::radio_row(
                    SharedString::from(format!(
                        "stream-settings-resolution-{}",
                        resolution.height()
                    )),
                    content,
                    None,
                    active_resolution == resolution,
                    tint,
                    cx,
                    move |this, cx| {
                        let choice =
                            choose_resolution(&Prefs::load(), this.stream_account(), resolution);
                        this.apply_stream_quality(choice, cx);
                    },
                )
                .into_any_element(),
                36.,
            ));
        }
        rows
    }

    /// Stream Quality's submenu beside its row (`submenu_M3qk4j`): its first row level with the row, 4px to the
    /// right, nudged 8px inside the window. `origin` is where the call view starts in the window.
    fn quality_submenu(
        &self,
        row: gpui::Bounds<Pixels>,
        origin: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tint: Tint = mid;
        let rows = self.stream_quality_rows(tint, cx);
        let height = 2. + 16. + rows.iter().map(|(_, height)| height).sum::<f32>();
        let (viewport_width, viewport_height) = self.viewport;
        let right_side = f32::from(row.right()) + 4. + SUBMENU_WIDTH <= viewport_width - 8.;
        let left = if right_side {
            f32::from(row.right()) + 4.
        } else {
            f32::from(row.left()) - 4. - SUBMENU_WIDTH
        };
        let top = (f32::from(row.top()) - 9.)
            .min(viewport_height - 8. - height)
            .max(8.);
        deferred(
            div()
                .absolute()
                .left(px(left - origin.0))
                .top(px(top - origin.1))
                .child(
                    go_live::menu_frame(QUALITY_PANEL, tint)
                        .w(px(SUBMENU_WIDTH))
                        .child(self.anchor_probe(QUALITY_PANEL))
                        .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            if !this.inside_share_menus(event.position) {
                                this.vv.quality_open = false;
                                if this.panel.popout
                                    == Some(super::voice_panel::Popout::ManageStreams)
                                {
                                    this.close_panel_popout(cx);
                                } else {
                                    this.close_call_popup(event, cx);
                                }
                            }
                        }))
                        .children(rows.into_iter().map(|(row, _)| row)),
                ),
        )
        .with_priority(4)
        .into_any_element()
    }

    /// The camera button's menu over the call bar (its chevron and a right click), in the call view's palette.
    pub(super) fn camera_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.camera_menu_over("call-camera-group", self.call_origin(), mid, 2, cx)
    }

    /// The same menu over the voice panel's camera button (module 375341 `TO`: `onContextMenu` opens it), in the
    /// app's own theme.
    pub(super) fn camera_panel_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.camera_menu_over("voice-camera", (0., 0.), go_live::app_tint, 3, cx)
    }

    /// `video-device-context` (module 28499) centred 8px over `button`. `origin` is where the view that draws it
    /// starts in the window.
    fn camera_menu_over(
        &self,
        button: &str,
        origin: (f32, f32),
        tint: Tint,
        priority: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let devices = self.cameras(cx);
        let Some(anchor) = self.tip_anchors.borrow().get(button).copied() else {
            return Vec::new();
        };
        if devices.is_empty() {
            return Vec::new();
        }
        let chosen = chosen(&devices);
        let camera_on = self.call.as_ref().is_some_and(|call| call.camera);
        let mut height = 18.;
        let mut rows: Vec<AnyElement> = Vec::new();
        for row in camera_rows(camera_on, self.video_background_shown()) {
            height += row.height();
            rows.push(match row {
                CameraRow::Devices => go_live::caret_row_with(
                    CAMERA_ROW,
                    dc_intl::t("F122Gz"),
                    devices
                        .iter()
                        .find(|device| Some(&device.id) == chosen.as_ref())
                        .map(|device| device.name.clone()),
                    self.vv.cameras_open,
                    tint,
                    cx,
                    |this, open, cx| {
                        this.vv.cameras_open = open;
                        cx.notify();
                    },
                )
                .relative()
                .child(self.anchor_probe(CAMERA_ROW))
                .into_any_element(),
                CameraRow::Separator => go_live::separator(tint),
                CameraRow::Preview | CameraRow::ChangeBackground => {
                    let preview = row == CameraRow::Preview;
                    go_live::icon_row(
                        "vmenu-preview-camera",
                        if preview {
                            "voice_view_preview"
                        } else {
                            "vbg_blur"
                        },
                        if preview {
                            dc_intl::tr("Preview Camera")
                        } else {
                            dc_intl::tr("Change Video Background")
                        },
                        false,
                        tint,
                        cx,
                        |this, cx| {
                            this.close_camera_menu(cx);
                            this.open_camera_preview(cx);
                        },
                    )
                    .on_hover(leave_cameras(cx))
                    .into_any_element()
                }
                CameraRow::Settings => go_live::icon_row(
                    "vmenu-video-settings",
                    "voice_view_gear",
                    dc_intl::tr("Video Settings"),
                    false,
                    tint,
                    cx,
                    |this, cx| {
                        this.close_camera_menu(cx);
                        this.open_settings_category("Voice & Video", "Camera", cx);
                    },
                )
                .on_hover(leave_cameras(cx))
                .into_any_element(),
            });
        }
        let (viewport_width, viewport_height) = self.viewport;
        let top = super::audio_menu::popout_top(
            f32::from(anchor.top()),
            f32::from(anchor.bottom()),
            height,
            8.,
            viewport_height,
        );
        let left = (f32::from(anchor.center().x) - CAMERA_WIDTH / 2.)
            .min(viewport_width - CAMERA_WIDTH - 8.)
            .max(8.);
        // Over the button the menu keeps its bottom edge, so a camera name on two lines makes it reach higher.
        let over = top + height <= f32::from(anchor.top());
        let slot = div()
            .absolute()
            .left(px(left - origin.0))
            .w(px(CAMERA_WIDTH))
            .flex()
            .flex_col()
            .map(|slot| {
                if over {
                    slot.top(px(8. - origin.1))
                        .h(px(top + height - 8.))
                        .justify_end()
                } else {
                    slot.top(px(top - origin.1))
                }
            });
        let mut out = vec![
            deferred(
                slot.child(
                    go_live::menu_frame(CAMERA_PANEL, tint)
                        .flex_none()
                        .w(px(CAMERA_WIDTH))
                        .child(self.anchor_probe(CAMERA_PANEL))
                        .popout(CAMERA_PANEL, PopKind::Fade, PopSide::Top)
                        .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            this.press_outside_cameras(event, cx);
                        }))
                        .children(rows),
                ),
            )
            .with_priority(priority)
            .into_any_element(),
        ];
        if self.vv.cameras_open
            && let Some(row) = self.tip_anchors.borrow().get(CAMERA_ROW).copied()
        {
            out.push(self.cameras_submenu(devices, row, origin, tint, priority + 1, cx));
        }
        out
    }

    /// The Camera row's submenu: a radio row for each camera, the one in use checked. A choice leaves the menu open.
    fn cameras_submenu(
        &self,
        devices: Vec<CameraDevice>,
        row: gpui::Bounds<Pixels>,
        origin: (f32, f32),
        tint: Tint,
        priority: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chosen = chosen(&devices);
        let height = 18. + 36. * devices.len() as f32;
        let (viewport_width, viewport_height) = self.viewport;
        let top = (f32::from(row.top()) - 9.)
            .min(viewport_height - 8. - height)
            .max(8.);
        let right = f32::from(row.right()) + 4.;
        let slot = div()
            .absolute()
            .top(px(top - origin.1))
            .w(px(MENU_MAX_WIDTH))
            .flex()
            .items_start();
        // Beside the row at its right, at its left when the window ends before.
        let slot = if right + MENU_MAX_WIDTH <= viewport_width - 8. {
            slot.left(px(right - origin.0))
        } else {
            slot.left(px(
                f32::from(row.left()) - 4. - MENU_MAX_WIDTH - origin.0
            ))
            .justify_end()
        };
        let rows: Vec<AnyElement> = devices
            .into_iter()
            .enumerate()
            .map(|(index, device)| {
                let checked = chosen.as_ref() == Some(&device.id);
                let id = device.id;
                go_live::radio_row(
                    ("vmenu-camera", index),
                    div()
                        .child(SharedString::from(device.name))
                        .into_any_element(),
                    None,
                    checked,
                    tint,
                    cx,
                    move |this, cx| this.choose_camera(id.clone(), cx),
                )
                .into_any_element()
            })
            .collect();
        deferred(
            slot.child(
                go_live::menu_frame(CAMERAS_PANEL, tint)
                    .flex_none()
                    .min_w(px(SUBMENU_WIDTH))
                    .max_w(px(MENU_MAX_WIDTH))
                    .child(self.anchor_probe(CAMERAS_PANEL))
                    .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.press_outside_cameras(event, cx);
                    }))
                    .children(rows),
            ),
        )
        .with_priority(priority)
        .into_any_element()
    }

    /// A press outside the camera menu and its submenu closes both.
    fn press_outside_cameras(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let inside = {
            let anchors = self.tip_anchors.borrow();
            let inside = |key: &str| {
                anchors
                    .get(key)
                    .is_some_and(|bounds| bounds.contains(&event.position))
            };
            inside(CAMERA_PANEL) || (self.vv.cameras_open && inside(CAMERAS_PANEL))
        };
        if inside {
            return;
        }
        self.vv.cameras_open = false;
        if self.panel.popout == Some(super::voice_panel::Popout::Camera) {
            self.close_panel_popout(cx);
        } else {
            self.close_call_popup(event, cx);
        }
    }

    fn close_camera_menu(&mut self, cx: &mut Context<Self>) {
        self.vv.menu = None;
        self.vv.cameras_open = false;
        if self.panel.popout == Some(super::voice_panel::Popout::Camera) {
            self.close_panel_popout(cx);
        }
        cx.notify();
    }
}

/// Hovering a row without a submenu closes the open one, as the official menu's focus moves.
fn leave_cameras(
    cx: &mut Context<Root>,
) -> impl Fn(&bool, &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(|this, inside: &bool, _, cx| {
        if *inside && this.vv.cameras_open {
            this.vv.cameras_open = false;
            cx.notify();
        }
    })
}

/// The rows of the camera button's menu (module 28499 with `minimal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraRow {
    /// `videoinput-devices`: "Camera" over the camera in use, with the submenu of cameras (module 270816).
    Devices,
    Separator,
    /// `change-video-background` (module 855187) while the camera is off, and while it is on.
    Preview,
    ChangeBackground,
    /// `video-settings`.
    Settings,
}

impl CameraRow {
    fn height(self) -> f32 {
        match self {
            CameraRow::Devices => 52.,
            CameraRow::Separator => 17.,
            CameraRow::Preview | CameraRow::ChangeBackground | CameraRow::Settings => 36.,
        }
    }
}

/// The menu's rows: Change Video Background needs the engine's background filter (`background`), Preview Camera does
/// not.
fn camera_rows(camera_on: bool, background: bool) -> Vec<CameraRow> {
    let mut rows = vec![CameraRow::Devices, CameraRow::Separator];
    if !camera_on {
        rows.push(CameraRow::Preview);
    } else if background {
        rows.push(CameraRow::ChangeBackground);
    }
    rows.push(CameraRow::Settings);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_live::{Account, Preset};

    fn account(premium: u64) -> Account {
        Account {
            premium: Some(premium),
            guild_tier: None,
            stream_quality_bypass: false,
        }
    }

    #[test]
    fn the_camera_menu_has_the_official_rows() {
        use CameraRow::*;
        // Preview Camera shows without the background filter, Change Video Background does not.
        assert_eq!(
            camera_rows(false, false),
            [Devices, Separator, Preview, Settings]
        );
        assert_eq!(camera_rows(true, false), [Devices, Separator, Settings]);
        assert_eq!(
            camera_rows(true, true),
            [Devices, Separator, ChangeBackground, Settings]
        );
        let height: f32 = camera_rows(false, true).iter().map(|row| row.height()).sum();
        assert_eq!(height, 52. + 17. + 36. + 36.);
    }

    #[test]
    fn stream_quality_offers_the_official_groups() {
        // No 5 FPS: it is Screenshare's own rate, never a row of this menu.
        assert_eq!(STREAM_FRAME_RATES, [15, 30, 60]);
        assert_eq!(frame_rate_label(15), "15 FPS");
        assert_eq!(STREAM_RESOLUTIONS.len(), 5);
        assert_eq!(STREAM_RESOLUTIONS[4], Resolution::Source);
    }

    #[test]
    fn a_choice_applies_as_custom_or_opens_the_upsell() {
        let gaming = Prefs {
            preset: Preset::Video,
            resolution: Resolution::P720,
            fps: 30,
            ..Prefs::default()
        };
        assert_eq!(
            choose_frame_rate(&gaming, account(0), 15),
            QualityChoice::Apply(Resolution::P720, 15)
        );
        assert_eq!(
            choose_frame_rate(&gaming, account(0), 60),
            QualityChoice::Upsell
        );
        assert_eq!(
            choose_frame_rate(&gaming, account(1), 60),
            QualityChoice::Apply(Resolution::P720, 60)
        );
        assert_eq!(
            choose_resolution(&gaming, account(0), Resolution::P1080),
            QualityChoice::Upsell
        );
        assert_eq!(
            choose_resolution(&gaming, account(2), Resolution::Source),
            QualityChoice::Apply(Resolution::Source, 30)
        );
        // From Screenshare's Source 5 fps a resolution takes 30 fps.
        let screenshare = Prefs {
            preset: Preset::Documents,
            resolution: Resolution::Source,
            fps: 5,
            ..Prefs::default()
        };
        assert_eq!(
            choose_resolution(&screenshare, account(0), Resolution::P720),
            QualityChoice::Apply(Resolution::P720, 30)
        );
        // A frame rate keeps Source, which only Nitro streams above 5 fps.
        assert_eq!(
            choose_frame_rate(&screenshare, account(1), 15),
            QualityChoice::Upsell
        );
        assert_eq!(
            choose_frame_rate(&screenshare, account(2), 15),
            QualityChoice::Apply(Resolution::Source, 15)
        );
    }

    #[test]
    fn stream_quality_rows_badge_only_locked_options() {
        let gaming = Prefs {
            preset: Preset::Video,
            resolution: Resolution::P720,
            fps: 30,
            ..Prefs::default()
        };
        let free = account(0);
        let basic = account(3);
        let nitro = account(2);
        let boosted_t2 = go_live::Account {
            premium: Some(0),
            guild_tier: Some(2),
            stream_quality_bypass: false,
        };
        let boosted_t3 = go_live::Account {
            premium: Some(0),
            guild_tier: Some(3),
            stream_quality_bypass: false,
        };

        assert!(!frame_rate_shows_premium(&gaming, free, 30));
        assert!(frame_rate_shows_premium(&gaming, free, 60));
        assert!(resolution_shows_premium(&gaming, free, Resolution::P1080));

        assert!(!frame_rate_shows_premium(&gaming, basic, 30));
        assert!(frame_rate_shows_premium(&gaming, basic, 60));
        assert!(resolution_shows_premium(&gaming, basic, Resolution::Source));

        for fps in STREAM_FRAME_RATES {
            assert!(!frame_rate_shows_premium(&gaming, nitro, fps));
        }
        for resolution in STREAM_RESOLUTIONS {
            assert!(!resolution_shows_premium(&gaming, nitro, resolution));
        }

        for boosted in [boosted_t2, boosted_t3] {
            assert!(!frame_rate_shows_premium(&gaming, boosted, 60));
            assert!(!resolution_shows_premium(
                &gaming,
                boosted,
                Resolution::P1440
            ));
            assert!(resolution_shows_premium(
                &gaming,
                boosted,
                Resolution::Source
            ));
        }
    }
}
