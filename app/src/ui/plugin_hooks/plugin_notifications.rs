//! The client mod's Notifications and Notices APIs (Equicord `src/api/Notifications`, `src/api/Notices.tsx`,
//! GPL-3.0-or-later), for the plugins that use them.
//!
//! - `showNotification`: while the window has focus (`useNative` "not-focused", the default),
//!   the in-app card (`NotificationComponent`): bottom right, 16px from the edges, `min(25vw, 400px)` wide and at
//!   least `10vh` high on `--background-base-low` with 6px corners; a 64px icon with 6px corners and 20px of padding
//!   and gap; the title upper case in 16px semibold `--text-strong`, the dismiss cross at its right (`--interactive-icon
//!   -default` at half opacity, full on hover); the body 8px under it at 1.4 line height; a 4px `--brand-500` bar that
//!   shrinks over the 5 s timeout and stops while hovered. A click runs the action and closes it, a right click closes
//!   it; one shows at a time, the next after it. Without focus it is a desktop notification instead, whose click runs
//!   the same action.
//! - `showNotice`: the notice bar's `GENERIC` notice (`colorDefault`, the positive status colours) with the message
//!   and its button; the button and the close cross dismiss it and the next queued notice follows.
//!
//! GAP: the Notification Log (persisted notifications and its modal), the desktop notification's icon.

use super::super::{Root, color, regions};
use dc_state::Id;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, img, px, relative,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// `notifications.timeout`.
const TIMEOUT: Duration = Duration::from_millis(5000);
/// Desktop notifications of plugins carry a channel id from here down, so their click finds its action.
const NATIVE_BASE: Id = u64::MAX - 1_000_000;

/// What a notice's button does besides dismissing it (`callback`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum NoticeAction {
    Dismiss,
    /// CustomIdle's "Exit idle": `dispatch({type: "IDLE", idle: false})`.
    ExitIdle,
    /// WaitForSlot's "Wait" prompt response: `(guild, channel)`.
    WaitForSlotWait(Id, Id),
    /// WaitForSlot's "Join" ready alert response: `(guild, channel)`.
    WaitForSlotJoin(Id, Id),
}

/// What a click on a notification does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Action {
    None,
    OpenProfile(Id),
    /// `transitionTo("/channels/<guild>/<channel>/<message>")`.
    JumpTo(Id, Id),
    /// Opens the Quests page (`/quest-home`).
    OpenQuests,
    /// Adds the running program to the games by hand ("Add it!").
    AddGame(u32),
    /// `openUserSettings("sessions_panel")` (BetterSessions).
    OpenDevices,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct Notification {
    pub title: String,
    pub body: String,
    /// The icon's URL (`Root::images` key).
    pub icon: Option<String>,
    pub action: Action,
}

impl Notification {
    /// `permanent`: it stays until it is clicked or closed, without the bar. Only BetterSessions' are.
    fn permanent(&self) -> bool {
        self.action == Action::OpenDevices
    }
}

struct Shown {
    notification: Notification,
    started: Instant,
    /// When the pointer came over it (the timeout waits), and how long it has waited in all.
    paused_at: Option<Instant>,
    paused: Duration,
}

#[derive(Default)]
struct Queue {
    shown: Option<Shown>,
    waiting: VecDeque<Notification>,
    /// Desktop notifications' actions by their channel id.
    native: Vec<(Id, Action)>,
    next_native: u64,
    ticking: bool,
    /// `noticesQueue`: the message, the button's text and what the button does; the first is shown.
    notices: VecDeque<(String, String, NoticeAction)>,
    /// A desktop notification's action, run on the next frame.
    clicked: Option<Action>,
}

thread_local! {
    static QUEUE: RefCell<Queue> = RefCell::new(Queue::default());
}

impl Queue {
    /// A card with a running timeout is up.
    fn timed(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| !shown.notification.permanent())
    }
}

impl Shown {
    fn elapsed(&self, now: Instant) -> Duration {
        let paused = self.paused + self.paused_at.map_or(Duration::ZERO, |at| now - at);
        now.saturating_duration_since(self.started)
            .saturating_sub(paused)
    }
}

impl Root {
    /// `showNotification`.
    pub(in crate::ui) fn plugin_notify(
        &mut self,
        notification: Notification,
        window_focused: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(url) = notification.icon.clone() {
            self.request_image(url.clone(), url);
        }
        if !window_focused {
            let channel = QUEUE.with(|queue| {
                let mut queue = queue.borrow_mut();
                let channel = NATIVE_BASE - queue.next_native % 1_000_000;
                queue.next_native += 1;
                queue.native.push((channel, notification.action.clone()));
                if queue.native.len() > 100 {
                    queue.native.remove(0);
                }
                channel
            });
            self.notification_runtime
                .show(crate::notifications::Notice {
                    account: None,
                    account_line: None,
                    channel,
                    message: 0,
                    title: notification.title,
                    body: notification.body,
                });
            return;
        }
        QUEUE.with(|queue| {
            let mut queue = queue.borrow_mut();
            if queue.shown.is_none() {
                queue.shown = Some(Shown {
                    notification,
                    started: Instant::now(),
                    paused_at: None,
                    paused: Duration::ZERO,
                });
            } else {
                queue.waiting.push_back(notification);
            }
        });
        self.plugin_notification_tick(cx);
        regions::wake_main(cx);
    }

    /// The bar moves and the timeout runs while a card is up. The main view draws the card over its regions, so none
    /// of them is drawn again for it, and nothing is while the pointer holds the bar still.
    fn plugin_notification_tick(&mut self, cx: &mut Context<Self>) {
        let start = QUEUE.with(|queue| {
            let mut queue = queue.borrow_mut();
            let start = !queue.ticking && queue.timed();
            if start {
                queue.ticking = true;
            }
            start
        });
        if !start {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let alive = this
                    .update(cx, |_, cx| {
                        let now = Instant::now();
                        let (alive, moved) = QUEUE.with(|queue| {
                            let mut queue = queue.borrow_mut();
                            let mut moved = queue.timed()
                                && queue
                                    .shown
                                    .as_ref()
                                    .is_some_and(|shown| shown.paused_at.is_none());
                            if queue
                                .shown
                                .as_ref()
                                .is_some_and(|shown| {
                                    !shown.notification.permanent() && shown.elapsed(now) >= TIMEOUT
                                })
                            {
                                close(&mut queue);
                                moved = true;
                            }
                            queue.ticking = queue.timed();
                            (queue.ticking, moved)
                        });
                        if moved {
                            regions::wake_main(cx);
                        }
                        alive
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn plugin_notification_run(
        &mut self,
        action: Action,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::OpenProfile(user) => self.open_full_profile(user, window, cx),
            Action::JumpTo(channel, message) => {
                if self.channel != Some(channel) {
                    self.open_notification_channel(channel, cx);
                }
                if message != 0 {
                    self.jump_to_message_id(channel, message, true, None);
                }
                cx.notify();
            }
            Action::OpenQuests => {
                self.open_quests(cx);
            }
            Action::AddGame(pid) => self.add_game(pid, cx),
            Action::OpenDevices => self.open_devices_panel(cx),
            Action::None => {}
        }
    }

    /// A desktop notification was clicked: true when it was a plugin's.
    pub(in crate::ui) fn plugin_notification_clicked(
        &mut self,
        channel: Id,
        cx: &mut Context<Self>,
    ) -> bool {
        if channel < NATIVE_BASE - 1_000_000 {
            return false;
        }
        let action = QUEUE.with(|queue| {
            let mut queue = queue.borrow_mut();
            let index = queue.native.iter().position(|(id, _)| *id == channel)?;
            Some(queue.native.remove(index).1)
        });
        // The window is not at hand here: the next frame runs it (`plugin_notification_layer`).
        if let Some(action) = action {
            QUEUE.with(|queue| queue.borrow_mut().clicked = Some(action));
            cx.notify();
        }
        true
    }

    /// `NotificationComponent`, while one is up.
    pub(in crate::ui) fn plugin_notification_layer(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(action) = QUEUE.with(|queue| queue.borrow_mut().clicked.take()) {
            cx.defer_in(window, move |this, window, cx| {
                this.plugin_notification_run(action, window, cx)
            });
        }
        let (notification, progress) = QUEUE.with(|queue| {
            let queue = queue.borrow();
            let shown = queue.shown.as_ref()?;
            let elapsed = shown.elapsed(Instant::now());
            Some((
                shown.notification.clone(),
                1. - (elapsed.as_secs_f32() / TIMEOUT.as_secs_f32()).clamp(0., 1.),
            ))
        })?;
        let (width, height) = (self.viewport.0, self.viewport.1);
        let picture = notification
            .icon
            .as_ref()
            .and_then(|url| self.images.get(url).cloned());
        let action = notification.action.clone();
        let permanent = notification.permanent();
        Some(
            gpui::deferred(
                div()
                    .id("plugin-notification")
                    .absolute()
                    .right(px(16.))
                    .bottom(px(16.))
                    .w(px((width * 0.25).min(400.)))
                    .min_h(px(height * 0.1))
                    .flex()
                    .flex_col()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(crate::ui::settings::client_theme::solid("--background-base-low"))
                    .text_color(color("--text-default"))
                    .cursor_pointer()
                    .occlude()
                    .on_hover(cx.listener(|_, inside: &bool, _, cx| {
                        let now = Instant::now();
                        QUEUE.with(|queue| {
                            if let Some(shown) = queue.borrow_mut().shown.as_mut() {
                                if *inside {
                                    shown.paused_at.get_or_insert(now);
                                } else if let Some(at) = shown.paused_at.take() {
                                    shown.paused += now - at;
                                }
                            }
                        });
                        regions::wake_main(cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        QUEUE.with(|queue| close(&mut queue.borrow_mut()));
                        this.plugin_notification_run(action.clone(), window, cx);
                        this.plugin_notification_tick(cx);
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            QUEUE.with(|queue| close(&mut queue.borrow_mut()));
                            this.plugin_notification_tick(cx);
                            regions::wake_main(cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .p(px(20.))
                            .gap(px(20.))
                            .when_some(picture, |this, picture| {
                                this.child(img(picture).flex_none().size(px(64.)).rounded(px(6.)))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(px(16.))
                                                    .line_height(px(20.))
                                                    .font_weight(FontWeight(600.))
                                                    .text_color(color("--text-strong"))
                                                    .child(crate::emoji_font::name(dc_intl::uppercase(
                                                        &notification.title,
                                                    ))),
                                            )
                                            .child(
                                                div()
                                                    .id("plugin-notification-close")
                                                    .flex_none()
                                                    .cursor_pointer()
                                                    .opacity(0.5)
                                                    .text_color(color("--interactive-icon-default"))
                                                    .hover(|style| {
                                                        style
                                                            .opacity(1.)
                                                            .text_color(color("--interactive-icon-hover"))
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        QUEUE.with(|queue| close(&mut queue.borrow_mut()));
                                                        this.plugin_notification_tick(cx);
                                                        regions::wake_main(cx);
                                                    }))
                                                    .child(
                                                        gpui::svg()
                                                            .path("icons/plugin_notification_close.svg")
                                                            .size(px(24.)),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .mt(px(8.))
                                            .text_size(px(16.))
                                            .line_height(relative(1.4))
                                            .child(crate::emoji_font::name(notification.body)),
                                    ),
                            ),
                    )
                    .when(!permanent, |this| {
                        this.child(
                            div()
                                .mt_auto()
                                .h(px(4.))
                                .rounded(px(5.))
                                .w(relative(progress))
                                .bg(color("--brand-500")),
                        )
                    }),
            )
            .with_priority(20)
            .into_any_element(),
        )
    }

    /// `showNotice`.
    pub(in crate::ui) fn plugin_notice(
        &mut self,
        message: String,
        button: String,
        cx: &mut Context<Self>,
    ) {
        self.plugin_notice_with(message, button, NoticeAction::Dismiss, cx);
    }

    /// `showNotice` with a `callback`.
    pub(in crate::ui) fn plugin_notice_with(
        &mut self,
        message: String,
        button: String,
        action: NoticeAction,
        cx: &mut Context<Self>,
    ) {
        QUEUE.with(|queue| {
            queue
                .borrow_mut()
                .notices
                .push_back((message, button, action))
        });
        cx.notify();
    }

    /// `currentNotice?.message === message || noticesQueue.some(notice => notice.message === message)`.
    pub(in crate::ui) fn plugin_notice_queued(&self, message: &str) -> bool {
        QUEUE.with(|queue| {
            queue
                .borrow()
                .notices
                .iter()
                .any(|(queued, _, _)| queued == message)
        })
    }

    /// The `GENERIC` notice at the head of the queue, as the notice bar draws it.
    pub(in crate::ui) fn plugin_notice_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (message, button, action) =
            QUEUE.with(|queue| queue.borrow().notices.front().cloned())?;
        let text = color("--status-positive-text");
        let dismiss = |this: &mut Root, cx: &mut Context<Root>| {
            QUEUE.with(|queue| queue.borrow_mut().notices.pop_front());
            let _ = this;
            cx.notify();
        };
        Some(
            div()
                .id("plugin-notice")
                .relative()
                .flex_none()
                .w_full()
                .h(px(36.))
                .pl(px(4.))
                .pr(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .bg(color("--status-positive-background"))
                .border_t_1()
                .border_l_1()
                .border_color(color("--app-frame-border"))
                .rounded_tl(px(8.))
                .text_size(px(14.))
                .line_height(px(36.))
                .font_weight(FontWeight(500.))
                .text_color(text)
                .child(crate::emoji_font::name(message))
                .child(
                    div()
                        .id("plugin-notice-button")
                        .ml(px(10.))
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .border_1()
                        .border_color(text)
                        .rounded(px(3.))
                        .line_height(px(22.))
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(color("--status-positive-text"))
                                .text_color(color("--status-positive-background"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            dismiss(this, cx);
                            match action {
                                NoticeAction::ExitIdle => this.custom_idle_exit(cx),
                                NoticeAction::WaitForSlotWait(guild, channel) => {
                                    super::wait_for_slot::set_waiting(Some((guild, channel)));
                                    cx.notify();
                                }
                                NoticeAction::WaitForSlotJoin(guild, channel) => {
                                    this.join_voice_now(guild, channel, cx);
                                }
                                NoticeAction::Dismiss => {}
                            }
                        }))
                        .child(button),
                )
                .child(
                    div()
                        .id("plugin-notice-close")
                        .absolute()
                        .top(px(0.))
                        .right(px(0.))
                        .size(px(36.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| dismiss(this, cx)))
                        .child(super::super::icon(
                            "mod_close",
                            18.,
                            "--status-positive-text",
                        )),
                )
                .into_any_element(),
        )
    }
}

/// The card goes; the next one waiting comes up.
fn close(queue: &mut Queue) {
    queue.shown = queue.waiting.pop_front().map(|notification| Shown {
        notification,
        started: Instant::now(),
        paused_at: None,
        paused: Duration::ZERO,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeout_waits_while_hovered() {
        let start = Instant::now();
        let shown = Shown {
            notification: Notification {
                title: "t".into(),
                body: "b".into(),
                icon: None,
                action: Action::None,
            },
            started: start,
            paused_at: Some(start + Duration::from_secs(1)),
            paused: Duration::from_secs(2),
        };
        // Four seconds on, of which two were paused before and three are being paused now.
        assert_eq!(
            shown.elapsed(start + Duration::from_secs(4)),
            Duration::ZERO
        );
        let mut queue = Queue {
            shown: Some(shown),
            ..Queue::default()
        };
        queue.waiting.push_back(Notification {
            title: "next".into(),
            body: String::new(),
            icon: None,
            action: Action::None,
        });
        close(&mut queue);
        assert_eq!(queue.shown.as_ref().unwrap().notification.title, "next");
        assert!(queue.timed());
        // A permanent one has no timeout.
        queue.shown.as_mut().unwrap().notification.action = Action::OpenDevices;
        assert!(!queue.timed());
        close(&mut queue);
        assert!(queue.shown.is_none());
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::super::emoji_names::asked_for;
    use super::super::super::emoji_sets::tests::Shown;
    use super::super::super::watched::{in_a_guild, one_channel};
    use super::*;

    /// A card's title and text hold names: their emoji are drawn in the chosen style.
    #[test]
    fn a_card_draws_its_names_in_the_chosen_style() {
        in_a_guild(one_channel(), |root, cx, _| {
            let _shown = Shown::new("apple");
            root.update(cx, |root, cx| {
                let card = Notification {
                    title: "River \u{1f308}".into(),
                    body: "Server#\u{1f389}-general".into(),
                    icon: None,
                    action: Action::None,
                };
                root.plugin_notify(card, true, cx);
            });
            cx.run_until_parked();
            assert!(asked_for("\u{1f308}"), "the title");
            assert!(asked_for("\u{1f389}"), "the text");
        });
    }

    /// The card that counts down redraws the main view, which draws it, and no region. Held by the pointer its bar
    /// rests, and so does the window.
    #[test]
    fn a_card_that_counts_down_redraws_no_region() {
        in_a_guild(one_channel(), |root, cx, watch| {
            let tick = |cx: &mut gpui::VisualTestContext| {
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            };
            watch.take();
            root.update(cx, |root, cx| {
                let card = Notification {
                    title: "t".into(),
                    body: "b".into(),
                    icon: None,
                    action: Action::None,
                };
                root.plugin_notify(card, true, cx);
            });
            cx.run_until_parked();
            watch.main_alone("the card comes up");
            for _ in 0..5 {
                tick(cx);
                watch.main_alone("the bar moves");
            }
            QUEUE.with(|queue| {
                queue.borrow_mut().shown.as_mut().unwrap().paused_at = Some(Instant::now());
            });
            tick(cx);
            watch.nothing("the bar rests");
        });
    }
}
