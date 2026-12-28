//! The title bar's update button and its confirmation. Module 596339: `AutoUpdateStore` holds the updater's state and the
//! button (`ag`) is the last item of the bar's trailing group, after Help. While the update downloads
//! (`UPDATE_AVAILABLE`) it shows the download icon in `GREEN_360`, disabled, tooltip "Downloading Update", the arrow
//! bouncing (`arrowBounce_qHpu2N`: 2px, 2s, ease-in-out); once downloaded (`UPDATE_DOWNLOADED`) it is live, tooltip
//! "Update Ready!". A click installs at once, except while connected to voice, where a confirmation first says the call
//! drops briefly ("Briefly leave voice?", "Update anyway!"). The button's box is the bar's own (`clickable_fErCLM`: 24
//! square, 6 radius, hover `--background-mod-normal`, disabled at half opacity and no hover). No golden shows it, so it
//! is built from the module and the stylesheet.

use super::modal::{self, Tone};
use super::plugin_hooks::voice_rejoin::Settings;
use super::tooltip::{Side, Tip};
use super::{Root, color};
use crate::plugins::voice_rejoin::SavedVoiceState;
use crate::updater::{self, State};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, IntoElement, SharedString, div, ease_in_out,
    prelude::*, px, svg,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Whether the "Briefly leave voice?" question is up.
static CONFIRMING: AtomicBool = AtomicBool::new(false);
/// Prevents spawning two setup processes if the user clicks "Update Ready!" repeatedly while waiting for handover.
static INSTALLING: AtomicBool = AtomicBool::new(false);

pub(crate) fn mac_update_in_progress() -> bool {
    cfg!(target_os = "macos") && INSTALLING.load(Ordering::Acquire)
}

/// The call an update ended ([`Root::keep_call_for_update`]).
const CALL_KEY: &str = "update.call";

fn rejoin_rule() -> Settings {
    Settings {
        delay_secs: 0,
        timeout_secs: 120,
        prevent_mode: "dms".to_owned(),
        apply_only_to_dms: false,
    }
}

/// What the button reads from the updater's state: its tooltip and whether it is live.
pub(super) fn presentation(state: &State) -> Option<(&'static str, bool)> {
    match state {
        State::NotAvailable => None,
        State::Downloading { .. } => Some((dc_intl::tr("Downloading Update"), false)),
        State::Ready { .. } => Some((dc_intl::tr("Update Ready!"), true)),
    }
}

/// `arrowBounce_qHpu2N`: -2px, then 0 at the half way point, then -2px again, each leg eased.
fn bounce(progress: f32) -> f32 {
    let leg = if progress < 0.5 {
        progress * 2.
    } else {
        (1. - progress) * 2.
    };
    -2. + 2. * ease_in_out(leg)
}

impl Root {
    pub(super) fn update_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (tip, live) = presentation(&updater::state())?;
        let live = live && !mac_update_in_progress();
        let icon = svg()
            .path("icons/lb_download.svg")
            .size(px(18.))
            .flex_none()
            .relative()
            .text_color(color("--green-360"));
        let icon = if live {
            icon.into_any_element()
        } else {
            icon.with_animation(
                "update-arrow",
                Animation::new(Duration::from_secs(2)).repeat(),
                |icon, progress| icon.top(px(bounce(progress))),
            )
            .into_any_element()
        };
        let base = div().id("update");
        let stop = if live {
            self.title_stop(base, "update", 6., cx)
        } else {
            base
        };
        let button = stop
            .size(px(24.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .when(live, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--background-mod-normal")))
                    .on_click(cx.listener(|this, _, _, cx| this.update_clicked(cx)))
            })
            .when(!live, |button| button.opacity(0.5))
            .child(icon);
        Some(
            self.with_tip("update-button", Tip::text(tip, Side::Bottom), button, cx)
                .occlude()
                .mr(px(16.))
                .into_any_element(),
        )
    }

    /// `handleInstallDownload`.
    pub(in crate::ui) fn update_clicked(&mut self, cx: &mut Context<Self>) {
        if mac_update_in_progress() || !matches!(updater::state(), State::Ready { .. }) {
            return;
        }
        if self.call.as_ref().is_some_and(|call| call.connected) {
            CONFIRMING.store(true, Ordering::Relaxed);
            cx.notify();
        } else {
            self.update_install(cx);
        }
    }

    /// `AUTO_UPDATER_QUIT_AND_INSTALL`: verifies and starts the update off the UI thread.
    /// On Windows, the window stays in use while the setup writes the new files and closes it
    /// (`QuitForSetup`) when ready to swap. On macOS and Linux, the update helper/AppImage swaps
    /// after exit, so the app quits immediately.
    fn update_install(&mut self, cx: &mut Context<Self>) {
        /// The setup has failed when it has not closed the app by now: the button works again.
        const SETUP_TIME: Duration = Duration::from_secs(30);
        CONFIRMING.store(false, Ordering::Relaxed);
        if INSTALLING.swap(true, Ordering::AcqRel) {
            return;
        }
        if cfg!(target_os = "macos") {
            cx.notify();
        } else {
            self.put_app_toast("Starting updater\u{2026}".to_owned(), true, cx);
        }
        let install = cx
            .background_executor()
            .spawn(async { updater::quit_and_install() });
        cx.spawn(async move |this, cx| match install.await {
            Ok(()) => {
                let _ = this.update(cx, |this, _| this.keep_call_for_update());
                if cfg!(any(target_os = "macos", target_os = "linux")) {
                    cx.update(|cx| cx.quit());
                    return;
                }
                cx.background_executor().timer(SETUP_TIME).await;
                INSTALLING.store(false, Ordering::Release);
            }
            Err(error) => {
                INSTALLING.store(false, Ordering::Release);
                tracing::warn!(error = %format!("{error:#}"), "the update could not be started");
                let _ = this.update(cx, |this, cx| {
                    #[cfg(target_os = "macos")]
                    {
                        this.put_app_toast(
                            format!("Couldn’t start the update. {error:#}"),
                            false,
                            cx,
                        );
                        // Preparation failed, so this window still owns links
                        // that arrived while the helper was getting ready.
                        if let Some(dir) = crate::storage::data_dir()
                            && let Some(url) = crate::deep_link::take_pending(&dir)
                            && !this.passcode_hold_link(&url)
                        {
                            this.open_deep_link(&url, cx);
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    this.put_app_toast("The update could not be started.".to_owned(), false, cx);
                });
            }
        })
        .detach();
    }

    /// Notes the call an update is about to end, for the version it starts.
    fn keep_call_for_update(&self) {
        let Some(call) = self.call.as_ref().filter(|call| call.connected) else {
            return;
        };
        let saved = SavedVoiceState {
            guild_id: (call.guild != 0).then_some(call.guild),
            channel_id: call.channel,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
        };
        if let Ok(saved) = serde_json::to_value(saved) {
            crate::storage::set(CALL_KEY, saved);
        }
    }

    /// Joins the call the last update ended, once the first READY of the new version is in. Not in the official client.
    /// A DM call nobody is in any more is left alone: joining it would ring the other person.
    pub(super) fn rejoin_call_after_update(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = crate::storage::get(CALL_KEY) else {
            return;
        };
        crate::storage::remove(CALL_KEY);
        let Ok(saved) = serde_json::from_value::<SavedVoiceState>(saved) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            // The guilds' voice states follow READY.
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |root, cx| {
                let joined = root.rejoin_saved_call(&saved, true, &rejoin_rule(), cx);
                tracing::info!(joined, "the call from before the update");
            });
        })
        .detach();
    }

    /// The question asked while connected to voice.
    pub(super) fn update_dialog_layer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !CONFIRMING.load(Ordering::Relaxed) {
            return None;
        }
        let close =
            || -> modal::Handler { Box::new(|_, _, _| CONFIRMING.store(false, Ordering::Relaxed)) };
        Some(modal::render(
            modal::Spec {
                id: "update-confirm",
                title: "Briefly leave voice?".into(),
                subtitle: Some(
                    div()
                        .child(SharedString::from(
                            "Updating gravecord while in a voice channel will cause you to leave briefly. You're probably going to update anyway but, you know, just warning you.",
                        ))
                        .into_any_element(),
                ),
                body: None,
                buttons: vec![
                    modal::button("update-cancel", "Cancel", Tone::Secondary, |_, _, _| {
                        CONFIRMING.store(false, Ordering::Relaxed);
                    }),
                    modal::button(
                        "update-anyway",
                        "Update anyway!",
                        Tone::Critical,
                        |this, _, cx| this.update_install(cx),
                    ),
                ],
                close: close(),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_follows_the_updater_state() {
        assert_eq!(presentation(&State::NotAvailable), None);
        assert_eq!(
            presentation(&State::Downloading {
                version: "1.0.0".into()
            }),
            Some(("Downloading Update", false))
        );
        assert_eq!(
            presentation(&State::Ready {
                version: "1.0.0".into()
            }),
            Some(("Update Ready!", true))
        );
    }

    #[test]
    fn the_arrow_bounces_between_minus_two_and_zero() {
        assert_eq!(bounce(0.), -2.);
        assert!((bounce(0.5) - 0.).abs() < 1e-4);
        assert!((bounce(1.) - -2.).abs() < 1e-4);
        assert!((bounce(0.25) - bounce(0.75)).abs() < 1e-4);
    }
}
