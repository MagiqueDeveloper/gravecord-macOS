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
use crate::parity::Parity;
use crate::ui::{Root, motion};
use crate::updater::{self, Channel, State, Version};
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, SharedString, Window, div, prelude::*, px, svg,
};
use std::path::Path;
use std::time::Duration;

#[cfg(target_os = "macos")]
mod mac_ribbon;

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

/// The Gravecord server and its #help forum.
const HELP: (dc_state::Id, dc_state::Id) = (1_578_732_708_551_589_920, 1_579_160_308_386_373_702);

/// The report file of the Report a Bug page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum Report {
    #[default]
    None,
    Saving,
    Saved(crate::bug_report::Saved),
    Failed(String),
}

impl Report {
    /// The page is opened anew: a report saved on an earlier visit says nothing about the problem of this one.
    pub(in crate::ui) fn reopened(&mut self) {
        if *self != Self::Saving {
            *self = Self::None;
        }
    }

    /// What the page says about it.
    fn text(&self, logging: bool) -> String {
        match self {
            Self::None if !logging => dc_intl::t("report.no-log").to_owned(),
            Self::None => dc_intl::t("report.what").to_owned(),
            Self::Saving => dc_intl::t("report.collecting").to_owned(),
            Self::Saved(saved) => {
                let name = saved.path.file_name().unwrap_or_default().to_string_lossy();
                let folder = saved.path.parent().and_then(Path::file_name).unwrap_or_default();
                dc_intl::msg!(
                    "report.where",
                    name = name,
                    size = size_text(saved.bytes),
                    folder = folder.to_string_lossy(),
                )
            }
            Self::Failed(why) => dc_intl::msg!("report.failed", error = why),
        }
    }
}

fn size_text(bytes: u64) -> String {
    if bytes < 100_000 {
        dc_intl::msg!("bTzRR6", size = bytes.div_ceil(1000))
    } else {
        dc_intl::msg!("size.megabytes", size = dc_intl::fixed(bytes as f64 / 1_000_000., 1))
    }
}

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
    dc_intl::msg!("cS889N", size = mb)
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
    let date = version
        .nightly_stamp_date()
        .or_else(|| parse_iso_date(build_date))
        .and_then(|(year, month, day)| chrono::NaiveDate::from_ymd_opt(year, month, day))
        .map(|date| {
            // The day and the month go to the language together: a month beside a day has its own form in many.
            if dc_intl::locale() == dc_intl::DEFAULT_LOCALE {
                date.format("%-d %B").to_string()
            } else {
                crate::ui::timestamps::date_words(date, "MMMMd")
            }
        });
    match date {
        Some(date) => {
            let key = if nightly { "gravecord.nightly-build-of" } else { "gravecord.stable-build-of" };
            dc_intl::msg!(key, version = ver, date = date)
        }
        None => {
            let key = if nightly { "gravecord.nightly-build" } else { "gravecord.stable-build" };
            dc_intl::msg!(key, version = ver)
        }
    }
}

/// "Last checked at 18:30." in local time.
fn checked_at(seconds: u64) -> String {
    dc_state::local_time::local_ms(seconds as i64 * 1000)
        .map(|time| dc_intl::msg!("update.checked-at", time = time.format("%H:%M")))
        .unwrap_or_default()
}

/// One sentence after another; `next` may be empty.
fn sentences(first: &str, next: &str) -> String {
    if next.is_empty() { first.to_owned() } else { format!("{first} {next}") }
}

/// What stopped the last check, each cause in the language of the interface; what the system or a library says stays.
fn stopped_by(error: &str) -> String {
    let said = |part: &str| {
        if let Some(status) = part.strip_prefix("the update feed answered ") {
            dc_intl::msg!("update.feed-answered", status = status)
        } else if let Some(status) = part.strip_prefix("the setup file answered ") {
            dc_intl::msg!("update.file-answered", status = status)
        } else {
            dc_intl::tr(part).to_owned()
        }
    };
    error.split(": ").map(said).collect::<Vec<_>>().join(": ")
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
                dc_intl::msg!(
                    "update.ready-newer",
                    version = version,
                    percent = done.saturating_mul(100) / total.max(1),
                    size = dc_intl::fixed(total as f64 / 1_000_000., 1),
                )
            } else if status.checking {
                dc_intl::msg!("update.ready-checking", version = version)
            } else if let Some(error) = &status.error {
                let failed = dc_intl::msg!("update.ready-failed", version = version, error = stopped_by(error));
                sentences(&failed, &checked)
            } else {
                sentences(&dc_intl::msg!("update.ready", version = version), &checked)
            };
            UpdaterView {
                button_label: dc_intl::tr("Restart to Update").to_owned(),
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
                        dc_intl::msg!("update.downloading-percent", percent = pct),
                        dc_intl::msg!(
                            "update.downloaded",
                            percent = pct,
                            size = dc_intl::fixed(total as f64 / 1_000_000., 1),
                        ),
                    )
                }
                None => (dc_intl::tr("Downloading...").to_owned(), String::new()),
            };
            UpdaterView {
                button_label,
                primary: false,
                enabled: false,
                action: UpdaterAction::None,
                note: Some(sentences(
                    &dc_intl::msg!("update.downloading-version", version = version),
                    &progress_note,
                )),
                is_error: false,
            }
        }
        State::NotAvailable if status.checking => UpdaterView {
            button_label: dc_intl::tr("Checking...").to_owned(),
            primary: false,
            enabled: false,
            action: UpdaterAction::None,
            note: Some(dc_intl::tr("Checking for updates.").to_owned()),
            is_error: false,
        },
        State::NotAvailable if status.not_installed => {
            let note = match platform {
                UpdatePlatform::Linux => "update.needs-appimage",
                UpdatePlatform::MacOs => "update.needs-macos",
                UpdatePlatform::Windows => "update.needs-install",
                UpdatePlatform::Unsupported => "update.not-here",
            };
            UpdaterView {
                button_label: dc_intl::tr("Check for Updates").to_owned(),
                primary: false,
                enabled: false,
                action: UpdaterAction::None,
                note: Some(dc_intl::t(note).to_owned()),
                is_error: false,
            }
        }
        State::NotAvailable => match &status.error {
            Some(error) => UpdaterView {
                button_label: dc_intl::tr("Retry").to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some(sentences(
                    &dc_intl::msg!("update.check-failed", error = stopped_by(error)),
                    &checked,
                )),
                is_error: true,
            },
            None if status.last_checked.is_some() => UpdaterView {
                button_label: dc_intl::tr("Check for Updates").to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some(sentences(dc_intl::tr("Gravecord is up to date."), &checked)),
                is_error: false,
            },
            None => UpdaterView {
                button_label: dc_intl::tr("Check for Updates").to_owned(),
                primary: false,
                enabled: true,
                action: UpdaterAction::Check,
                note: Some(dc_intl::tr("Updates are checked every hour.").to_owned()),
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

    fn updater_button(&self, view: &UpdaterView, cx: &mut Context<Self>) -> AnyElement {
        let btn_kind = if view.primary || cfg!(target_os = "macos") {
            ButtonKind::Primary
        } else {
            ButtonKind::Secondary
        };
        let action = view.action;
        if view.enabled {
            self.settings_stop(
                div()
                    .id("gravecord-update-action-press")
                    .flex_none()
                    .rounded(px(8.))
                    .child(button(
                        "gravecord-update-action",
                        view.button_label.clone(),
                        btn_kind,
                    )),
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
                .child(button(
                    "gravecord-update-action",
                    view.button_label.clone(),
                    btn_kind,
                ))
                .into_any_element()
        }
    }

    fn all_releases(&self, cx: &mut Context<Self>) -> AnyElement {
        self.settings_stop(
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
        .child(dc_intl::tr("All releases"))
        .into_any_element()
    }

    fn channel_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let current_channel = updater::channel();
        let busy = crate::ui::mac_update_in_progress();
        let segment =
            |id: &'static str, choice: Channel, name: &'static str, cx: &mut Context<Self>| {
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
                        .when(!busy, |s| s.cursor_pointer())
                        .when(busy, |s| s.opacity(0.5))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(color(if active {
                            "--text-strong"
                        } else {
                            "--text-subtle"
                        }))
                        .when(!active && !busy, |s| {
                            s.hover(|h| h.text_color(color("--text-strong")))
                        }),
                    id,
                    6.,
                    cx,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    if !crate::ui::mac_update_in_progress() && updater::channel() != choice {
                        updater::set_channel(choice);
                    }
                    cx.notify();
                }))
                .child(name)
                .into_any_element()
            };

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(crate::ui::settings::client_theme::solid(
                "--background-base-lowest",
            ))
            .child(segment(
                "gravecord-channel-stable",
                Channel::Stable,
                dc_intl::tr("Stable"),
                cx,
            ))
            .child(segment(
                "gravecord-channel-nightly",
                Channel::Nightly,
                dc_intl::tr("Nightly"),
                cx,
            ))
            .into_any_element()
    }

    #[cfg(not(target_os = "macos"))]
    fn update_sections(
        &self,
        memory_row: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let state = updater::state();
        let status = updater::status();
        let current = updater::current_version();
        let view = updater_view_for(&state, &status, UpdatePlatform::current());
        let subtitle = version_subtitle(
            &current,
            updater::tester_build(),
            crate::provenance::BUILD_DATE,
        );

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

        let action_btn = self.updater_button(&view, cx);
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
            let all_releases = self.all_releases(cx);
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

        let channel_row = row(
            dc_intl::tr("Update channel"),
            dc_intl::tr("Nightly gets fixes first, and new bugs too."),
            vec![self.channel_control(cx)],
        );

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
        sections
    }

    pub(super) fn gravecord_page(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let memory_row = self.settings_extra.memory.bytes.map(|bytes| {
            row(
                dc_intl::tr("Memory in use"),
                dc_intl::tr("What gravecord is using right now."),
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

        let mut sections = self.update_sections(memory_row, cx);

        sections.push(divider());
        sections.push(
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .children(super::pages::nodes(super::Page::Gravecord).iter().map(|node| {
                    div()
                        .parity(node.key())
                        .child(self.render_node(node, width, window, cx))
                }))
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
                    .child(label(dc_intl::tr("Report a bug")))
                    .child(subtle(dc_intl::tr("Save everything needed in one file and send it."))),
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
                    .child(button("gravecord-server-open", dc_intl::t("gravecord.open"), ButtonKind::Secondary)),
                "gravecord-server-open",
                8.,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_invite_link(GRAVECORD_INVITE_CODE, cx);
            }))
            .into_any_element();

        let server_row = row(
            dc_intl::tr("Gravecord server"),
            dc_intl::tr("Nightly posts, help and suggestions."),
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

    /// A button of the Report a Bug page.
    fn bug_report_button(
        &self,
        key: &'static str,
        text: &'static str,
        kind: ButtonKind,
        press: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.settings_stop(
            div()
                .id(key)
                .flex_none()
                .rounded(px(8.))
                .child(button(SharedString::from(format!("{key}-button")), text, kind)),
            key,
            8.,
            cx,
        )
        .on_click(cx.listener(move |this, _, _, cx| press(this, cx)))
        .into_any_element()
    }

    /// Saves the report file off the interface thread.
    fn save_report(&mut self, cx: &mut Context<Self>) {
        if self.settings_extra.report == Report::Saving {
            return;
        }
        self.settings_extra.report = Report::Saving;
        cx.notify();
        let held = self.held_memory(cx);
        cx.spawn(async move |this, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move { crate::bug_report::save(&held) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_extra.report = match saved {
                    Ok(saved) => Report::Saved(saved),
                    Err(why) => {
                        tracing::warn!("the report could not be saved: {why}");
                        Report::Failed(why)
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// The #help forum of the Gravecord server, or the invite for someone who is not in it.
    fn open_help(&mut self, cx: &mut Context<Self>) {
        let (guild, channel) = HELP;
        if self.stores.guilds.iter().any(|known| known.id == guild) {
            self.close_settings(cx);
            self.select(guild, Some(channel));
            cx.notify();
        } else {
            self.open_invite_link(GRAVECORD_INVITE_CODE, cx);
        }
    }

    pub(super) fn report_bug_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use ButtonKind::{Primary, Secondary};
        let logging = crate::logging::tester_folder().is_some();
        let report = &self.settings_extra.report;
        let mut buttons = Vec::new();
        match report {
            Report::None if !logging => {
                buttons.push(self.bug_report_button("report-keep", dc_intl::tr("Keep a Log"), Primary, |_, cx| {
                    set_keep_log(true);
                    cx.notify();
                }, cx));
                buttons.push(self.bug_report_button("report-save", dc_intl::tr("Save Anyway"), Secondary, Self::save_report, cx));
            }
            Report::None => {
                buttons.push(self.bug_report_button("report-save", dc_intl::tr("Save Report"), Primary, Self::save_report, cx));
            }
            Report::Saving => buttons.push(
                div()
                    .opacity(0.5)
                    .child(button("report-saving", dc_intl::tr("Save Report"), Primary))
                    .into_any_element(),
            ),
            Report::Saved(saved) => {
                let path = saved.path.clone();
                buttons.push(self.bug_report_button("report-show", dc_intl::tr("Show in Folder"), Primary, move |_, cx| reveal(&path, cx), cx));
                buttons.push(self.bug_report_button("report-save", dc_intl::tr("Save a New One"), Secondary, Self::save_report, cx));
            }
            Report::Failed(_) => {
                buttons.push(self.bug_report_button("report-save", dc_intl::tr("Try Again"), Primary, Self::save_report, cx));
            }
        }
        let card = div()
            .p(px(16.))
            .rounded(px(8.))
            .bg(color("--background-mod-subtle"))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label(match report {
                Report::Saved(_) => dc_intl::tr("Report saved"),
                _ => dc_intl::tr("Report file"),
            }))
            .child(subtle(report.text(logging)))
            .child(div().flex().flex_wrap().gap(px(8.)).pt(px(4.)).children(buttons))
            .child(
                subtle(dc_intl::t("report.privacy"))
                .text_size(px(12.))
                .line_height(px(16.)),
            )
            .into_any_element();
        let help = row(
            dc_intl::tr("Post it in #help"),
            dc_intl::tr("On the Gravecord server. Say what you did and what happened; a screenshot or video helps too."),
            vec![self.bug_report_button("report-open-help", dc_intl::tr("Open #help"), Secondary, Self::open_help, cx)],
        );
        let issues = row(
            dc_intl::tr("Or open an issue on GitHub"),
            dc_intl::tr("Everyone can read it there. A free account is enough."),
            vec![self.bug_report_button("report-open-issues", dc_intl::tr("Open GitHub"), Secondary, |_, cx| {
                if crate::storage::is_capture_run() {
                    tracing::info!("report a bug: issues (capture no-op)");
                } else {
                    cx.open_url(&issues_url());
                }
            }, cx)],
        );
        let keep = if updater::tester_build() {
            row(dc_intl::tr("Keep a log"), dc_intl::t("report.keep-nightly"), Vec::new())
        } else {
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
                dc_intl::tr("Keep a log"),
                dc_intl::tr("Stays on this PC until you send a report. Nightly versions always keep one."),
                vec![switch.into_any_element()],
            )
        };
        let folder = logging.then(|| {
            self.bug_report_button("report-open-logs", dc_intl::tr("Open Log Folder"), Secondary, |_, cx| {
                if let Some(folder) = crate::logging::tester_folder() {
                    reveal(&folder, cx);
                }
            }, cx)
        });
        let copy = self.bug_report_button("report-copy-version", dc_intl::tr("Copy"), Secondary, |this, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(crate::bug_report::build()));
            this.put_app_toast(dc_intl::tr("Copied!").to_owned(), true, cx);
        }, cx);
        // The whole version and commit: a report has to say which build it is about.
        let version = row(
            dc_intl::tr("Version"),
            crate::bug_report::build(),
            folder.into_iter().chain([copy]).collect(),
        );
        vec![
            heading(dc_intl::tr("Report a Bug")),
            card,
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .pt(px(24.))
                .child(help)
                .child(issues)
                .into_any_element(),
            divider(),
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(keep)
                .child(version)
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

    /// The build date stands in the form its language gives a day with its month. The language is the whole process's,
    /// so the check runs in one of its own.
    #[cfg(windows)]
    #[test]
    fn the_build_date_follows_the_language() {
        const CHILD: &str = "GRAVECORD_TEST_BUILD_DATE";
        const NAME: &str = "the_build_date_follows_the_language";
        if std::env::var_os(CHILD).is_none() {
            let path = module_path!().split_once("::").unwrap().1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{path}::{NAME}")])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        let version = Version::parse("0.6.0").unwrap();
        for (locale, words) in [
            ("ru", "0.6.0 \u{441}\u{442}\u{430}\u{431}\u{438}\u{43b}\u{44c}\u{43d}\u{430}\u{44f}, 16 \u{434}\u{435}\u{43a}\u{430}\u{431}\u{440}\u{44f}"),
            ("de", "0.6.0 stabil, 16. Dezember"),
            ("tr", "0.6.0 kararl\u{131}, 16 Aral\u{131}k"),
            ("es-ES", "0.6.0 estable, 16 de diciembre"),
        ] {
            dc_intl::set_locale(locale);
            assert_eq!(version_subtitle(&version, false, "2026-12-16"), words);
        }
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

        for error in [
            "network error",
            "the update feed answered 503 Service Unavailable",
            "could not open the downloaded file: Access is denied. (os error 5)",
        ] {
            assert_eq!(stopped_by(error), error);
        }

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
    fn a_report_says_where_it_is_and_what_is_missing() {
        let saved = Report::Saved(crate::bug_report::Saved {
            path: Path::new("home").join("Downloads").join("gravecord-report-1.zip"),
            bytes: 1_240_000,
        });
        assert_eq!(
            saved.text(true),
            "gravecord-report-1.zip (1.2 MB) is in Downloads. Attach it to your post."
        );
        assert_ne!(Report::None.text(true), Report::None.text(false));
        assert_eq!((size_text(400), size_text(99_001)), ("1 KB".into(), "100 KB".into()));
        // A new visit starts over, but a report on its way to the disk is still told about.
        let mut report = saved;
        report.reopened();
        assert_eq!(report, Report::None);
        report = Report::Saving;
        report.reopened();
        assert_eq!(report, Report::Saving);
    }

    #[test]
    fn memory_formatting_uses_rounded_mb() {
        assert_eq!(format_memory_mb(214 * (1 << 20)), "214 MB");
        assert_eq!(format_memory_mb(214 * (1 << 20) + 600_000), "215 MB");
    }
}
