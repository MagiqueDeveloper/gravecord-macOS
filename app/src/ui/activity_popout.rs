//! The open activity in a window of its own (`ACTIVITY_POPOUT`, module 555444), for one that runs without the call:
//! in a text channel, or in no channel. One of the call pops out with the call (`call_popout.rs`).
//!
//! The window opens at 854 by 480 (`openActivityPopoutWindow` of module 596339) and shows a header over the page.
//! The page opens in it anew, with a new ticket, and opens again in the main window when it goes back
//! (`activity_host.rs`); "Reload Activity" (module 47294) asks before both.
//!
//! Closing the window brings the activity back to the main window, as Return to Discord does. The official client
//! leaves the activity there (`handlePopoutWindowUpdate`), which here only Leave Activity does.
//!
//! On Windows the header is the title bar as well, with the main window's buttons at its end; without the header (the
//! page is loading, the activity ended) an empty bar of its height is. The official window has a title bar of its own
//! (`withTitleBar` of module 555444) and under it a header of 48px (`--custom-activity-popout-header-height`).
//!
//! Not from the official client: the side of the buttons' tooltips, which the page would cover below the header; the
//! header's height, that of the main window's title bar, which leaves the page the most room its 24px controls allow.

use super::Root;
use super::tooltip::{Body, Side, Tip};
use super::video_pip::{control_icon, dark};
use super::voice_alerts::VoiceAlert;
use dc_state::Id;
use gpui::{
    AnyElement, AnyWindowHandle, Bounds, Context, IntoElement, Render, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowControlArea, WindowHandle, WindowId, WindowOptions, deferred, div,
    prelude::*, px, size,
};
use std::time::Duration;

const HEADER: f32 = 32.;
/// Whether the window draws its title bar itself. Elsewhere the desktop's is there.
const OWN_BAR: bool = cfg!(windows);
/// What the window's buttons take of the header: three as wide as it is high, 4px apart.
const BAR_BUTTONS: f32 = 3. * HEADER + 2. * 4.;
/// How long the window stays after its activity ended (`setTimeout(..., 5e3)` of module 555444).
const ENDED: Duration = Duration::from_secs(5);

/// The handle `Activities` keeps of the window.
pub(crate) type Handle = WindowHandle<ActivityWindow>;

/// The root view of the window: the activity of the app's `Root`.
pub(crate) struct ActivityWindow {
    root: WeakEntity<Root>,
    /// The document of the window, which has the keys while nothing in it has focus.
    focus: gpui::FocusHandle,
    title: String,
}

impl ActivityWindow {
    pub(super) fn new(root: WeakEntity<Root>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Some(root) = root.upgrade() {
            // Whatever changes the activity redraws this window too.
            cx.observe(&root, |_, _, cx| cx.notify()).detach();
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            root,
            focus,
            title: String::new(),
        }
    }
}

/// The window's buttons, over every layer in it. `alone`: with nothing under them that moves the window, they lie on a bar
/// that does.
fn window_bar(alone: bool) -> AnyElement {
    let bar = div()
        .id("activity-window-bar")
        .debug_selector(|| "activity-window-bar".to_owned())
        .absolute()
        .top_0()
        .right_0()
        .h(px(HEADER))
        .flex()
        .justify_end()
        .when(alone, |bar| {
            bar.left_0()
                .occlude()
                .window_control_area(WindowControlArea::Drag)
        })
        .child(super::window_controls_tinted(HEADER, dark));
    // The place of the main window's bar among its layers (`Root::system_bar`).
    deferred(bar).with_priority(125).into_any_element()
}

impl Render for ActivityWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = window.window_handle().window_id();
        let page_sweep = super::call_popout::page_sweep(&self.root, id, cx);
        let bar = OWN_BAR && !window.is_fullscreen();
        if super::plugin_hooks::passcode_lock::locked() {
            return div()
                .size_full()
                .child(super::plugin_hooks::passcode_lock::cover())
                .children(bar.then(|| window_bar(true)))
                .children(page_sweep)
                .into_any_element();
        }
        let area = window.viewport_size();
        let view = cx.entity_id();
        let drawn = self.root.upgrade().map(|root| {
            super::image_cache::start(cx);
            root.update(cx, |root, cx| {
                root.activity_outside_frame(window, cx);
                super::motion::begin_view(view);
                let title = root.activity_window_title();
                let header = root.activity_window_has_header();
                let body = root.activity_window_body(window, cx);
                let modal = root.popout_voice_alert_modal(true, cx);
                let menu = root.context.in_activity_window.then(|| {
                    let viewport = (f32::from(area.width), f32::from(area.height));
                    let main = std::mem::replace(&mut root.viewport, viewport);
                    let menu = root.context_menu_layer(window, cx);
                    root.viewport = main;
                    menu
                });
                root.flush_image_demands(cx);
                let tips = root.tip_layer_in(id, false);
                super::motion::leave_view();
                let bar = bar.then(|| window_bar(!header || modal.is_some()));
                (title, body, modal, menu.flatten(), tips, bar)
            })
        });
        let Some((title, body, modal, menu, tips, bar)) = drawn else {
            return div().into_any_element();
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        let keys = self.root.clone();
        div()
            .id("activity-window")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(dark("--background-base-low"))
            .capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" || event.is_held {
                    return;
                }
                // Element fullscreen: the browser takes Escape to leave it before anything in the page.
                if window.is_fullscreen() {
                    window.toggle_fullscreen();
                } else {
                    let _ = keys.update(cx, |root, cx| root.activity_window_escape(cx));
                }
                cx.stop_propagation();
            })
            .child(body)
            .children(modal)
            .children(bar)
            .children(menu)
            .children(tips)
            .child(super::motion::region_driver())
            .children(page_sweep)
            .into_any_element()
    }
}

impl Root {
    /// Pop Out of an activity without a call: "Reload Activity" asks first, unless its "Don't show again" was ticked.
    pub(super) fn pop_out_activity(&mut self, cx: &mut Context<Self>) {
        if super::voice_alerts::activity_popout_alert_disabled() {
            self.open_activity_window(cx);
            return;
        }
        self.voice_alert = Some(VoiceAlert::ReloadActivity {
            dont_show: false,
            in_popout: false,
            alone: true,
        });
        cx.notify();
    }

    /// Opens the window for the open activity, without asking.
    pub(super) fn open_activity_window(&mut self, cx: &mut Context<Self>) {
        if self.activities.running.is_none() || self.activities.window.is_some() {
            return;
        }
        let root = cx.entity().downgrade();
        // The window draws its first frame as it opens, and that frame reads this view: it opens once this update
        // is over.
        cx.defer(move |cx| {
            let bounds = Bounds::centered(None, size(px(854.), px(480.)), cx);
            let view = root.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("gravecord".into()),
                        appears_transparent: OWN_BAR,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    crate::notifications::observe_window(window);
                    let closed = view.clone();
                    window.on_window_should_close(cx, move |window, cx| {
                        let id = window.window_handle().window_id();
                        let _ = closed.update(cx, |root, cx| root.activity_window_closes(id, cx));
                        true
                    });
                    cx.new(|cx| ActivityWindow::new(view, window, cx))
                },
            );
            let _ = root.update(cx, |root, cx| {
                match opened {
                    Ok(handle) => root.activities.window = Some(handle),
                    Err(error) => {
                        tracing::warn!("the activity's window did not open: {error}");
                        root.put_app_toast(dc_intl::t("2DP8cR").to_owned(), false, cx);
                    }
                }
                cx.notify();
            });
        });
    }

    /// The window goes: what was drawn in it goes too, the page first.
    fn activity_window_closes(&mut self, id: WindowId, cx: &mut Context<Self>) {
        self.close_activity_page_in(id);
        self.drop_tips_of(id);
        self.activities.window = None;
        self.activities.window_on_top = false;
        if std::mem::take(&mut self.context.in_activity_window) {
            self.context.open = None;
        }
        if let Some(VoiceAlert::ReloadActivity {
            in_popout: true,
            alone: true,
            ..
        }) = self.voice_alert
        {
            self.voice_alert = None;
        }
        cx.notify();
    }

    pub(super) fn close_activity_window(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.activities.window else {
            return;
        };
        self.activity_window_closes(AnyWindowHandle::from(handle).window_id(), cx);
        // The window may be the one handling the press that closes it: it goes once this update is over.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }

    /// Return to Discord (`EMBEDDED_ACTIVITY_POP_IN`): the window closes and the main one goes to the activity.
    pub(super) fn pop_in_activity(&mut self, cx: &mut Context<Self>) {
        self.close_activity_window(cx);
        self.show_running_activity(cx);
    }

    /// Each frame of the main window: the activity's window closes five seconds after the activity ended.
    pub(super) fn activity_window_frame(&mut self, cx: &mut Context<Self>) {
        if self.activities.window.is_none() || self.activities.running.is_some() {
            self.activities.window_closes = None;
        } else if self.activities.window_closes.is_none() {
            self.activities.window_closes = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ENDED).await;
                let _ = this.update(cx, |this, cx| {
                    if this.activities.running.is_none() {
                        this.close_activity_window(cx);
                    }
                });
            }));
        }
    }

    /// Whether the press being handled came from the activity's window (`input_window`).
    pub(super) fn input_in_activity_window(&self, cx: &gpui::App) -> bool {
        self.activities.window.is_some_and(|handle| {
            cx.active_window()
                .is_some_and(|active| active == AnyWindowHandle::from(handle))
        })
    }

    /// Escape in the window closes its menu, then its question.
    fn activity_window_escape(&mut self, cx: &mut Context<Self>) {
        if self.context.in_activity_window && self.context.open.is_some() {
            self.close_context_menu(cx);
        } else if let Some(VoiceAlert::ReloadActivity {
            in_popout: true,
            alone: true,
            ..
        }) = self.voice_alert
        {
            self.voice_alert = None;
        }
        cx.notify();
    }

    fn toggle_activity_window_on_top(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.activities.window else {
            return;
        };
        let on = !self.activities.window_on_top;
        self.activities.window_on_top = on;
        // The window is being drawn when its own button asks: it is changed once this update is over.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| crate::autostart::set_topmost(window, on));
        });
        cx.notify();
    }

    /// `title`: the application's name, "Activity" while it is not known.
    fn activity_window_title(&self) -> String {
        self.running_activity_name()
            .unwrap_or_else(|| dc_intl::t("IC5Ann").to_owned())
    }

    /// Whether the window shows the header and the page.
    fn activity_window_has_header(&self) -> bool {
        self.activities
            .running
            .as_ref()
            .is_some_and(|running| running.page().is_some())
    }

    /// The header over the page, or the spinner while there is no page (module 555444 `es`).
    fn activity_window_body(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.activity_window_has_header() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(super::voice_view::spinner())
                .into_any_element();
        }
        let header = self.activity_window_header(window, cx);
        let main = std::mem::replace(&mut self.vv.popout_render, true);
        let page = self.activity_page_box();
        self.vv.popout_render = main;
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(header)
            .child(div().flex_1().min_h(px(0.)).w_full().child(page))
            .into_any_element()
    }

    /// `container_yzIZMq`: the icon, the name and who is in the activity; Invite, Stay On Top, Return to Discord, Full
    /// Screen and More.
    fn activity_window_header(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let running = self.activities.running.as_ref()?;
        let app = running.application_id.clone();
        let name = self.running_activity_name()?;
        let guild = Some(running.guild).filter(|guild| *guild != 0);
        let users = running.instance.people();
        let picture = self.images.get(&format!("shelf-icon:{app}")).cloned();
        let left = div()
            .flex()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .size(px(24.))
                    .flex_none()
                    .mr(px(8.))
                    .children(picture.map(|picture| {
                        gpui::img(picture).size_full().rounded(px(8.))
                    })),
            )
            .child(
                div()
                    .id("activity-window-name")
                    .debug_selector(|| "activity-window-name".to_owned())
                    .min_w(px(24.))
                    .truncate()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(dark("--text-strong"))
                    .child(name.clone()),
            )
            .when(!users.is_empty(), |left| {
                left.child(
                    // `dotSpacer_yzIZMq`.
                    div()
                        .flex_none()
                        .px(px(8.))
                        .pb(px(8.))
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(dark("--text-muted"))
                        .child("."),
                )
                .child(
                    div()
                        .flex_none()
                        .child(self.user_summary_max(guild, &users, 6, dark("--black"))),
                )
            });
        let button = |id: &'static str,
                      label: &str,
                      icon: gpui::Svg,
                      run: fn(&mut Root, &mut Window, &mut Context<Root>),
                      cx: &mut Context<Self>| {
            self.with_tip(
                format!("{id}-tip"),
                Tip::body(Body::Text(label.to_owned().into()), Side::Left),
                div()
                    .id(id)
                    .debug_selector(move || id.to_owned())
                    .aria_label(label.to_owned())
                    .size(px(24.))
                    .cursor_pointer()
                    .child(icon)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        run(this, window, cx);
                        cx.notify();
                    })),
                cx,
            )
            .into_any_element()
        };
        let mut buttons = Vec::new();
        // Module 520006: in a server's channel this account may invite to.
        if self
            .stores
            .guild_channel(running.channel)
            .is_some_and(|(_, channel)| {
                self.can_in_channel(channel, dc_state::permissions::CREATE_INSTANT_INVITE)
            })
        {
            buttons.push(self.activity_window_invite(app.clone(), name, cx));
        }
        let on_top = self.activities.window_on_top;
        buttons.push(button(
            "activity-window-on-top",
            dc_intl::t(if on_top { "YdyDM9" } else { "ZVGHwP" }),
            control_icon(if on_top {
                "voice_view_pin_upright_slash"
            } else {
                "voice_view_pin_upright"
            }),
            |this, _, cx| this.toggle_activity_window_on_top(cx),
            cx,
        ));
        buttons.push(button(
            "activity-window-pop-in",
            dc_intl::t("7Dwcnj"),
            // `popIn_meWbuH`.
            control_icon("voice_view_popout")
                .with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5))),
            |this, _, cx| {
                if super::voice_alerts::activity_popout_alert_disabled() {
                    this.pop_in_activity(cx);
                } else {
                    this.voice_alert = Some(VoiceAlert::ReloadActivity {
                        dont_show: false,
                        in_popout: true,
                        alone: true,
                    });
                }
            },
            cx,
        ));
        let full = window.is_fullscreen();
        buttons.push(button(
            "activity-window-fullscreen",
            dc_intl::t(if full { "Z7MyNB" } else { "OIDkcp" }),
            control_icon(super::voice_view::fullscreen_glyph(full)),
            |_, window, _| window.toggle_fullscreen(),
            cx,
        ));
        if app.parse::<Id>().is_ok_and(|id| id != 0) {
            buttons.push(button(
                "activity-window-more",
                dc_intl::t("UKOtz+"),
                control_icon("more_horizontal"),
                |this, window, cx| {
                    let Some(app_id) = this
                        .activities
                        .running
                        .as_ref()
                        .and_then(|running| running.application_id.parse().ok())
                    else {
                        return;
                    };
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
        Some(
            div()
                .id("activity-window-header")
                .debug_selector(|| "activity-window-header".to_owned())
                .h(px(HEADER))
                .flex_none()
                .pl(px(32.))
                .pr(px(if OWN_BAR && !full {
                    BAR_BUTTONS + 16.
                } else {
                    32.
                }))
                .when(OWN_BAR, |header| {
                    header.window_control_area(WindowControlArea::Drag)
                })
                .bg(dark("--black"))
                .flex()
                .items_center()
                .justify_between()
                .child(left)
                .child(
                    div()
                        .occlude()
                        .flex_none()
                        .ml(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .children(buttons),
                )
                .into_any_element(),
        )
    }

    /// Invite: the people are chosen in the main window's dialog, which comes to the front.
    fn activity_window_invite(
        &self,
        app: String,
        name: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("activity-window-invite")
            .debug_selector(|| "activity-window-invite".to_owned())
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(14.))
            .line_height(px(18.))
            .font_weight(gpui::FontWeight(500.))
            .text_color(dark("--interactive-text-default"))
            .hover(|style| style.text_color(dark("--interactive-text-active")))
            .child(
                // `inviteButtonIcon_yzIZMq`.
                super::video_pip::dark_icon("user_plus", 16., "--interactive-text-default")
                    .mr(px(4.)),
            )
            .child(dc_intl::t("6F9ivu"))
            .on_click(cx.listener(move |this, _, _, cx| {
                let private = this
                    .stores
                    .me()
                    .and_then(|me| this.stores.known_status(me.id))
                    .is_some_and(|status| status == "invisible");
                let party = format!("party-{app}");
                this.open_activity_invite_modal(app.clone(), name.clone(), party, private, cx);
                cx.defer(|cx| {
                    let id = super::memory_release::main_window_id();
                    let main = cx
                        .windows()
                        .into_iter()
                        .find(|window| window.window_id().as_u64() == id);
                    if let Some(main) = main {
                        let _ = main.update(cx, |_, window, _| window.activate_window());
                    }
                });
            }))
            .into_any_element()
    }

    /// Pop Out in the bar over an activity's page in the main window (module 128286).
    pub(super) fn activity_popout_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("activity-stage-popout")
            .debug_selector(|| "activity-stage-popout".to_owned())
            .aria_label(dc_intl::t("JzWezz"))
            .size(px(28.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(super::color("--interactive-background-hover")))
            .on_click(cx.listener(|this, _, _, cx| this.pop_out_activity(cx)))
            .child(super::icon(
                "voice_view_popout",
                16.,
                "--interactive-icon-default",
            ))
            .into_any_element()
    }
}
