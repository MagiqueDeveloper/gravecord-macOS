//! The Gravecord page and its nested Report a Bug page, in the Gravecord group of the settings sidebar.
//!
//! Not part of the pinned client, so there is no capture to match: the pages are built from the settings layer's own
//! pieces (headings, rows, dividers, buttons, tokens) so they read as part of it.
//!
//! Gravecord shows the app icon, version/channel/build date, a single updater action button covering every updater
//! state, plain-text release notes from the updater's own feed answer, the Stable/Nightly channel segmented control,
//! live private working set memory (refreshed only while this page is open and the window visible), a row that opens
//! Report a Bug as a nested page, and the Gravecord server invite button.

use super::{ButtonKind, button, color, divider, mask_icon};
use crate::ui::{Root, motion};
use crate::updater::{self, Channel, State, Version};
use gpui::{AnyElement, ClipboardItem, Context, FontWeight, SharedString, div, prelude::*, px, svg};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Invite code for the Gravecord community server, opened inside gravecord through the existing invite modal.
pub(crate) const GRAVECORD_INVITE_CODE: &str = "8UV9SQTtAB";

/// How often the Gravecord page refreshes the process's private working set while visible.
const MEMORY_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Where testers open an issue: the update repository's new-issue page (`updater::repository`).
pub(crate) fn issues_url() -> String {
    format!("{}/issues/new", updater::repository().trim_end_matches('/'))
}

/// The repository's releases page ("All releases").
pub(crate) fn releases_url() -> String {
    format!("{}/releases", updater::repository().trim_end_matches('/'))
}

/// Who testers send their logs to.
pub(crate) const CONTACT: &str = "loreanxavier";

/// Live private working set sample and its cancellable 2-second refresh task.
#[derive(Default)]
pub(in crate::ui) struct MemoryMonitor {
    bytes: Option<u64>,
    task: Option<gpui::Task<()>>,
}

impl MemoryMonitor {
    /// Drops any running refresh task immediately so no timer remains after leaving the page or hiding the window.
    pub(in crate::ui) fn stop(&mut self) {
        self.task = None;
    }

    #[cfg(all(test, feature = "capture"))]
    pub(in crate::ui) fn is_running(&self) -> bool {
        self.task.is_some()
    }
}

/// Formats private working set bytes as rounded MiB ("214 MB"), matching Task Manager's MB units.
pub(crate) fn format_memory_mb(bytes: u64) -> String {
    let mb = bytes.saturating_add(1 << 19) >> 20;
    format!("{mb} MB")
}

/// Platform capability for updater status copy when `status.not_installed` is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdatePlatform {
    Windows,
    MacOs,
    Linux,
    Unsupported,
}

impl UpdatePlatform {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Unsupported
        }
    }
}

/// What clicking the Gravecord page's updater button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdaterAction {
    None,
    Check,
    Restart,
}

/// Button state and accompanying status note derived from [`updater::State`] and [`updater::Status`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdaterView {
    pub button_label: String,
    pub primary: bool,
    pub enabled: bool,
    pub action: UpdaterAction,
    pub note: Option<String>,
    pub is_error: bool,
}

fn month_name(month: u32) -> Option<&'static str> {
    match month {
        1 => Some("January"),
        2 => Some("February"),
        3 => Some("March"),
        4 => Some("April"),
        5 => Some("May"),
        6 => Some("June"),
        7 => Some("July"),
        8 => Some("August"),
        9 => Some("September"),
        10 => Some("October"),
        11 => Some("November"),
        12 => Some("December"),
        _ => None,
    }
}

fn parse_iso_date(text: &str) -> Option<(i32, u32, u32)> {
    let mut parts = text.trim().split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some((year, month, day))
}

/// Formats the running version with its channel and build date (e.g. `"0.6.0 nightly, 17 December"`).
pub(crate) fn version_subtitle(version: &Version, tester: bool, build_date: &str) -> String {
    let nightly = version.is_nightly() || tester;
    let ver = if version.is_nightly() {
        version.core_string()
    } else {
        version.to_string()
    };
    let channel = if nightly { "nightly" } else { "stable" };
    let date = version
        .nightly_stamp_date()
        .or_else(|| parse_iso_date(build_date))
        .and_then(|(_, month, day)| month_name(month).map(|name| format!("{day} {name}")));
    match date {
        Some(date) => format!("{ver} {channel}, {date}"),
        None => format!("{ver} {channel}"),
    }
}

/// "Last checked at 18:30." in local time.
fn checked_at(seconds: u64) -> String {
    use chrono::TimeZone as _;
    chrono::Local
        .timestamp_opt(seconds as i64, 0)
        .single()
        .map(|time| format!("Last checked at {}.", time.format("%H:%M")))
        .unwrap_or_default()
}

/// Computes the single updater button state and status message for every updater state and platform.
pub(crate) fn updater_view_for(
    state: &State,
    status: &updater::Status,
    platform: UpdatePlatform,
) -> UpdaterView {
    let checked = status.last_checked.map(checked_at).unwrap_or_default();
    match state {
        State::Ready { version } => {
            let note = if let Some((done, total)) = status.progress {
                format!(
                    "Version {version} is ready. Downloading newer version ({}% of {:.1} MB).",
                    done.saturating_mul(100) / total.max(1),
                    total as f64 / 1_000_000.
                )
            } else if status.checking {
                format!("Version {version} is ready. Checking for a newer update...")
            } else if let Some(error) = &status.error {
                format!("Version {version} is ready. Last check failed: {error}. {checked}")
                    .trim()
                    .to_owned()
            } else if status.last_checked.is_some() {
                format!(
                    "Version {version} is ready. Restart to install it. {} opens again on its own. {checked}",
                    crate::branding::PRODUCT_NAME
                )
            } else {
                format!(
                    "Version {version} is ready. Restart to install it. {} opens again on its own.",
                    crate::branding::PRODUCT_NAME
                )
            };
            UpdaterView {
                button_label: "Restart to Update".to_owned(),
                primary: true,
                enabled: true,
                action: UpdaterAction::Restart,
                note: Some(note),
                is_error: false,
            }
        }
        State::Downloading { version } => {
            let (button_label, progress_note) = match status.progress {
                Some((done, total)) => {
                    let pct = done.saturating_mul(100) / total.max(1);
                    (
                        format!("Downloading {pct}%"),
                        format!(" {pct}% of {:.1} MB.", total as f64 / 1_000_000.),
                    )
                }
                None => ("Downloading...".to_owned(), String::new()),
            };
            UpdaterView {
                button_label,
                primary: false,
                enabled: false,
                action: UpdaterAction::None,
                note: Some(format!(
                    "Downloading version {version}. Checked and verified before it can be installed.{progress_note}"
                )),
                is_error: false,
            }
        }
        State::NotAvailable if status.checking => UpdaterView {
            button_label: "Checking...".to_owned(),
            primary: false,
            enabled: false,
            action: UpdaterAction::None,
            note: Some("Checking for updates.".to_owned()),
            is_error: false,
        },
        State::NotAvailable if status.not_installed => {
            let note = match platform {
                UpdatePlatform::Linux => {
                    "Updates need the AppImage. This copy was not started from the AppImage, so it is updated by the package or archive it came from."
                }
                UpdatePlatform::MacOs => {
                    "Updates need the installed app. This copy was not started from an installed gravecord.app, so it cannot replace itself."
                }
                UpdatePlatform::Windows => {
                    "Updates need the installed app. This copy was not started from an install (gravecord-setup.exe), so it cannot replace itself."
                }
                UpdatePlatform::Unsupported => {
                    "This build does not update itself. Install updates from the package or archive it came from."
                }
            };
            UpdaterView {
                button_label: "Check for Updates".to_owned(),
                primary: false,
                enabled: false,
                action: UpdaterAction::None,
                note: Some(note.to_owned()),
                is_error: false,
            }
        }
        State::NotAvailable => match &status.error {
            Some(error) => UpdaterView {
                button_label: "Retry".to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some(format!("The last check failed: {error}. {checked}").trim().to_owned()),
                is_error: true,
            },
            None if status.last_checked.is_some() => UpdaterView {
                button_label: "Check for Updates".to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some(
                    format!("{} is up to date. {checked}", crate::branding::PRODUCT_NAME)
                        .trim()
                        .to_owned(),
                ),
                is_error: false,
            },
            None => UpdaterView {
                button_label: "Check for Updates".to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some("Updates are checked every hour.".to_owned()),
                is_error: false,
            },
        },
    }
}

fn heading(text: &'static str) -> AnyElement {
    div()
        .pb(px(20.))
        .text_size(px(24.))
        .line_height(px(32.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text)
        .into_any_element()
}

fn label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text.into())
}

fn subtle(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(color("--text-subtle"))
        .child(text.into())
}

/// A row: label and description on the left, the controls at the end, wrapping cleanly on narrow widths.
fn row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    controls: Vec<AnyElement>,
) -> AnyElement {
    let description: SharedString = description.into();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w(px(180.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(title))
                .when(!description.is_empty(), |this| {
                    this.child(subtle(description))
                }),
        )
        .child(div().flex_none().flex().gap(px(8.)).children(controls))
        .into_any_element()
}

/// The log files a bug report needs, as (title, description, path, whether it is a folder).
pub(crate) fn report_files() -> Vec<(&'static str, &'static str, PathBuf, bool)> {
    let Some(data) = crate::storage::data_dir() else {
        return Vec::new();
    };
    vec![
        (
            "App logs",
            "What the app did, one file per start (the newest five are kept).",
            crate::logging::tester_folder().unwrap_or_else(|| data.join("logs")),
            true,
        ),
        (
            "Crash log",
            "Written when the app closes on an error.",
            data.join("panic.log"),
            false,
        ),
        (
            "Voice logs",
            "Written while Debug Logging is on in Voice & Video > Advanced.",
            data.join("voice"),
            true,
        ),
    ]
}

/// Shows a file in Explorer (a folder opens; a file is selected in its folder). A capture run only logs it.
fn reveal(path: &Path, cx: &mut gpui::App) {
    if crate::storage::is_capture_run() {
        tracing::info!("report a bug: reveal (capture no-op)");
        return;
    }
    if path.is_dir() {
        cx.open_with_system(path);
    } else {
        cx.reveal_path(path);
    }
}

impl Root {
    /// Whether the Gravecord overview page is open and visible so the memory readout should refresh.
    pub(in crate::ui) fn gravecord_memory_active(&self, window_visible: bool) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|open| open.page == super::Page::Gravecord)
            && self.settings_extra.subpage.is_none()
            && window_visible
    }

    /// Starts or cancels the 2-second private working set refresh task based on page and window visibility.
    pub(in crate::ui) fn sync_gravecord_memory_timer(
        &mut self,
        window_visible: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.gravecord_memory_active(window_visible) {
            self.settings_extra.memory.stop();
            return;
        }
        if self.settings_extra.memory.task.is_some() {
            return;
        }
        let sample = crate::mem_report::private_working_set();
        self.settings_extra.memory.bytes = sample;
        if sample.is_none() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(MEMORY_REFRESH_INTERVAL)
                    .await;
                let next = crate::mem_report::private_working_set();
                let keep = this
                    .update(cx, |this, cx| {
                        if !this.gravecord_memory_active(motion::window_visible()) {
                            this.settings_extra.memory.stop();
                            return false;
                        }
                        let prev_text = this.settings_extra.memory.bytes.map(format_memory_mb);
                        let next_text = next.map(format_memory_mb);
                        this.settings_extra.memory.bytes = next;
                        if prev_text != next_text {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.settings_extra.memory.task = Some(task);
    }

    /// The Gravecord settings page: app identity + updater button, optional release notes, update channel segmented
    /// control, live memory usage, nested Report a Bug row, and Gravecord server invite row.
    pub(super) fn gravecord_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let state = updater::state();
        let status = updater::status();
        let current = updater::current_version();
        let view = updater_view_for(&state, &status, UpdatePlatform::current());
        let subtitle = version_subtitle(&current, updater::tester_build(), crate::provenance::BUILD_DATE);

        let app_icon = div()
            .flex_none()
            .size(px(52.))
            .rounded(px(12.))
            .bg(color("--background-brand"))
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .path("branding/gravecord/ui/rail_home.svg")
                    .size(px(34.))
                    .flex_none()
                    .text_color(gpui::white()),
            );

        let btn_kind = if view.primary {
            ButtonKind::Primary
        } else {
            ButtonKind::Secondary
        };
        let action = view.action;
        let action_btn: AnyElement = if view.enabled {
            self.settings_stop(
                div()
                    .id("gravecord-update-action-press")
                    .flex_none()
                    .rounded(px(8.))
                    .child(button("gravecord-update-action", view.button_label, btn_kind)),
                "gravecord-update-action",
                8.,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| match action {
                UpdaterAction::Check => {
                    updater::request_check();
                    cx.notify();
                }
                UpdaterAction::Restart => this.update_clicked(cx),
                UpdaterAction::None => {}
            }))
            .into_any_element()
        } else {
            div()
                .id("gravecord-update-action-disabled")
                .flex_none()
                .opacity(0.5)
                .child(button("gravecord-update-action", view.button_label, btn_kind))
                .into_any_element()
        };

        let hero = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(app_icon)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .line_height(px(30.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-strong"))
                                            .child(crate::branding::PRODUCT_NAME),
                                    )
                                    .child(subtle(subtitle)),
                            ),
                    )
                    .child(action_btn),
            )
            .when_some(view.note, |col, note| {
                col.child(
                    div()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color(if view.is_error {
                            "--text-feedback-critical"
                        } else {
                            "--text-subtle"
                        }))
                        .child(note),
                )
            })
            .into_any_element();

        let mut sections = vec![hero];

        if let Some((notes_heading, bullets)) =
            updater::notes::notes_for_display(&current, &state, status.release_notes.as_ref())
        {
            let all_releases = self
                .settings_stop(
                    div()
                        .id("gravecord-all-releases")
                        .flex_none()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-link"))
                        .when(self.underline_links(), |link| link.underline())
                        .hover(|s| s.underline()),
                    "gravecord-all-releases",
                    4.,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_open_url(&releases_url(), cx);
                }))
                .child("All releases");

            sections.push(divider());
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .line_height(px(24.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-strong"))
                                    .child(notes_heading),
                            )
                            .child(all_releases),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children(bullets.into_iter().map(|item| {
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(10.))
                                    .pl(px(4.))
                                    .child(
                                        div()
                                            .mt(px(7.))
                                            .size(px(5.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(color("--text-subtle")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_size(px(14.))
                                            .line_height(px(20.))
                                            .text_color(color("--text-default"))
                                            .child(SharedString::from(item)),
                                    )
                            })),
                    )
                    .into_any_element(),
            );
        }

        let current_channel = updater::channel();
        let segment = |id: &'static str, choice: Channel, name: &'static str, cx: &mut Context<Self>| {
            let active = current_channel == choice;
            self.settings_stop(
                div()
                    .id(id)
                    .h(px(32.))
                    .px(px(14.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if active {
                        color("--border-subtle")
                    } else {
                        gpui::rgba(0)
                    })
                    .when(active, |s| s.bg(color("--background-surface-highest")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(color(if active {
                        "--text-strong"
                    } else {
                        "--text-subtle"
                    }))
                    .when(!active, |s| s.hover(|h| h.text_color(color("--text-strong")))),
                id,
                6.,
                cx,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                if updater::channel() != choice {
                    updater::set_channel(choice);
                }
                cx.notify();
            }))
            .child(name)
            .into_any_element()
        };

        let channel_control = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-base-lowest"))
            .child(segment("gravecord-channel-stable", Channel::Stable, "Stable", cx))
            .child(segment("gravecord-channel-nightly", Channel::Nightly, "Nightly", cx))
            .into_any_element();

        let channel_row = row(
            "Update channel",
            "Nightly gets fixes first, and new bugs too.",
            vec![channel_control],
        );

        let memory_row = self.settings_extra.memory.bytes.map(|bytes| {
            row(
                "Memory in use",
                format!("What {} is using right now.", crate::branding::PRODUCT_NAME),
                vec![
                    div()
                        .flex_none()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .child(format_memory_mb(bytes))
                        .into_any_element(),
                ],
            )
        });

        sections.push(divider());
        sections.push(
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(channel_row)
                .children(memory_row)
                .into_any_element(),
        );

        let report_row = self
            .settings_stop(
                div()
                    .id("gravecord-report-bug")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .min_h(px(48.))
                    .mx(px(-12.))
                    .p(px(12.))
                    .rounded(px(16.))
                    .cursor_pointer()
                    .hover(|style| style.bg(color("--interactive-background-hover"))),
                "gravecord-report-bug",
                16.,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_subpage_open(super::actions::Subpage::ReportBug, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(label("Report a bug"))
                    .child(subtle("Logs, crash files and where to send them.")),
            )
            .child(mask_icon(
                "settings_chevron",
                24.,
                "--interactive-text-default",
            ))
            .into_any_element();

        let server_btn = self
            .settings_stop(
                div()
                    .id("gravecord-server-open-press")
                    .flex_none()
                    .rounded(px(8.))
                    .child(button("gravecord-server-open", "Open", ButtonKind::Secondary)),
                "gravecord-server-open",
                8.,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_invite_link(GRAVECORD_INVITE_CODE, cx);
            }))
            .into_any_element();

        let server_row = row(
            "Gravecord server",
            "Nightly posts, help and suggestions.",
            vec![server_btn],
        );

        sections.push(divider());
        sections.push(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(report_row)
                .child(server_row)
                .into_any_element(),
        );

        sections
    }

    pub(super) fn report_bug_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let logging = crate::logging::tester_folder().is_some();
        let issues_btn = self
            .settings_stop(
                div()
                    .id("report-open-issues-press")
                    .flex_none()
                    .rounded(px(8.))
                    .child(button(
                        "report-open-issues",
                        "Open GitHub Issues",
                        ButtonKind::Primary,
                    )),
                "report-open-issues",
                8.,
                cx,
            )
            .on_click(cx.listener(|_, _, _, cx| {
                if crate::storage::is_capture_run() {
                    tracing::info!("report a bug: issues (capture no-op)");
                } else {
                    cx.open_url(&issues_url());
                }
            }));
        let copy_contact_btn = self
            .settings_stop(
                div()
                    .id("report-copy-contact-press")
                    .flex_none()
                    .rounded(px(8.))
                    .child(button(
                        "report-copy-contact",
                        "Copy Discord Username",
                        ButtonKind::Secondary,
                    )),
                "report-copy-contact",
                8.,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(CONTACT.to_owned()));
                this.put_app_toast("Copied!".to_owned(), true, cx);
            }));
        let intro = div()
            .p(px(16.))
            .rounded(px(8.))
            .bg(color("--background-mod-subtle"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label("Something went wrong?"))
            .child(subtle(format!(
                "Open an issue on GitHub Issues (a free GitHub account is enough) and attach the files below, or send \
                 them to {CONTACT} on Discord. Say what you did and what happened; a screenshot or video helps too. The \
                 logs say what the app did; they hold no password or token."
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(issues_btn)
                    .child(copy_contact_btn),
            )
            .into_any_element();
        // The whole version and commit: a report has to say which build it is about.
        let build = format!(
            "{} ({})",
            updater::current_version(),
            crate::provenance::short()
        );
        let copied = build.clone();
        let version = row(
            "Version",
            build,
            vec![
                self.settings_stop(
                    div()
                        .id("report-copy-version-press")
                        .flex_none()
                        .rounded(px(8.))
                        .child(button("report-copy-version", "Copy", ButtonKind::Secondary)),
                    "report-copy-version",
                    8.,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    this.put_app_toast("Copied!".to_owned(), true, cx);
                }))
                .into_any_element(),
            ],
        );
        let files: Vec<AnyElement> = report_files()
            .into_iter()
            .enumerate()
            .map(|(index, (title, about, path, _))| {
                let shown = path.display().to_string();
                let (open, copy) = (path.clone(), shown.clone());
                let open_key = format!("report-open-{index}");
                let copy_key = format!("report-copy-{index}");
                let description = if title == "App logs" && !logging {
                    "Off: only tester builds keep one. Turn it on below, then do what went wrong again.".to_owned()
                } else {
                    format!("{about}\n{shown}")
                };
                row(
                    title,
                    description,
                    vec![
                        self.settings_stop(
                            div()
                                .id(SharedString::from(open_key.clone()))
                                .rounded(px(8.))
                                .child(button(
                                    SharedString::from(format!("report-open-button-{index}")),
                                    "Open Folder",
                                    ButtonKind::Secondary,
                                )),
                            &open_key,
                            8.,
                            cx,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| reveal(&open, cx)))
                        .into_any_element(),
                        self.settings_stop(
                            div()
                                .id(SharedString::from(copy_key.clone()))
                                .rounded(px(8.))
                                .child(button(
                                    SharedString::from(format!("report-copy-button-{index}")),
                                    "Copy Path",
                                    ButtonKind::Secondary,
                                )),
                            &copy_key,
                            8.,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            this.put_app_toast("Copied!".to_owned(), true, cx);
                        }))
                        .into_any_element(),
                    ],
                )
            })
            .collect();
        let keep = (!updater::tester_build()).then(|| {
            let switch = self.settings_stop(
                super::render::plain_switch(
                    "report-keep-log".into(),
                    logging,
                    |_, on| set_keep_log(on),
                    cx,
                ),
                "report-keep-log",
                16.,
                cx,
            );
            row(
                "Keep a log file",
                "Tester builds always keep one. Here it starts now and on every start until it is turned off.",
                vec![switch.into_any_element()],
            )
        });
        vec![
            heading("Report a Bug"),
            intro,
            div().h(px(24.)).into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(version)
                .children(files)
                .children(keep)
                .into_any_element(),
        ]
    }
}

fn set_keep_log(on: bool) {
    crate::storage::set("logging.keep", serde_json::json!(on));
    if on {
        if crate::logging::tester_folder().is_none()
            && !crate::storage::is_capture_run()
            && let Some(dir) = crate::storage::data_dir()
        {
            crate::logging::start_tester_file(&dir.join("logs"));
        }
    } else {
        crate::logging::stop_tester_file();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_subtitle_formats_nightly_and_stable_dates() {
        let nightly = Version::parse("0.6.0-nightly.202612161400").unwrap();
        assert_eq!(
            version_subtitle(&nightly, true, "2026-12-10"),
            "0.6.0 nightly, 16 December"
        );
        let stable = Version::parse("0.6.0").unwrap();
        assert_eq!(
            version_subtitle(&stable, false, "2026-12-16"),
            "0.6.0 stable, 16 December"
        );
        assert_eq!(version_subtitle(&stable, false, ""), "0.6.0 stable");
    }

    #[test]
    fn updater_view_covers_every_state_and_platform() {
        let idle = updater_view_for(
            &State::NotAvailable,
            &updater::Status::default(),
            UpdatePlatform::Windows,
        );
        assert_eq!(idle.button_label, "Check for Updates");
        assert!(idle.enabled && !idle.primary);
        assert_eq!(idle.action, UpdaterAction::Check);

        let checking = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                checking: true,
                ..Default::default()
            },
            UpdatePlatform::Windows,
        );
        assert_eq!(checking.button_label, "Checking...");
        assert!(!checking.enabled);

        let downloading = updater_view_for(
            &State::Downloading {
                version: "0.7.0".to_owned(),
            },
            &updater::Status {
                progress: Some((4_200_000, 10_000_000)),
                ..Default::default()
            },
            UpdatePlatform::Windows,
        );
        assert_eq!(downloading.button_label, "Downloading 42%");
        assert!(!downloading.enabled);
        assert!(downloading.note.unwrap().contains("42%"));

        let ready = updater_view_for(
            &State::Ready {
                version: "0.7.0".to_owned(),
            },
            &updater::Status::default(),
            UpdatePlatform::Windows,
        );
        assert_eq!(ready.button_label, "Restart to Update");
        assert!(ready.primary && ready.enabled);
        assert_eq!(ready.action, UpdaterAction::Restart);

        let failed = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                error: Some("network error".to_owned()),
                ..Default::default()
            },
            UpdatePlatform::Windows,
        );
        assert_eq!(failed.button_label, "Retry");
        assert!(failed.enabled && failed.is_error);
        assert_eq!(failed.action, UpdaterAction::Check);

        let linux_pkg = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                not_installed: true,
                ..Default::default()
            },
            UpdatePlatform::Linux,
        );
        assert!(!linux_pkg.enabled);
        assert!(linux_pkg.note.unwrap().contains("AppImage"));

        let mac_portable = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                not_installed: true,
                ..Default::default()
            },
            UpdatePlatform::MacOs,
        );
        assert!(!mac_portable.enabled);
        assert!(mac_portable.note.unwrap().contains("gravecord.app"));

        let win_portable = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                not_installed: true,
                ..Default::default()
            },
            UpdatePlatform::Windows,
        );
        assert!(!win_portable.enabled);
        assert!(win_portable.note.unwrap().contains("gravecord-setup.exe"));

        let no_updater = updater_view_for(
            &State::NotAvailable,
            &updater::Status {
                not_installed: true,
                ..Default::default()
            },
            UpdatePlatform::Unsupported,
        );
        assert!(!no_updater.enabled);
        assert!(no_updater.note.unwrap().contains("does not update itself"));
    }

    #[test]
    fn memory_formatting_uses_rounded_mb() {
        assert_eq!(format_memory_mb(214 * (1 << 20)), "214 MB");
        assert_eq!(format_memory_mb(214 * (1 << 20) + 600_000), "215 MB");
    }
}
