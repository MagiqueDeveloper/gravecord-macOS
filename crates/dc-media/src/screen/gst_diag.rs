//! Pure, sanitized diagnostics for Linux GStreamer initialization (`capture_linux.rs`).
//!
//! Kept free of OS-specific GStreamer bindings so its state transitions and AppImage environment
//! classification compile and run in offline unit tests on every platform.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Process-local view of Linux screen capture's `gst::init()` lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GstInitState {
    NotStarted,
    InProgress,
    Ready,
    Failed,
}

impl GstInitState {
    const fn to_raw(self) -> u8 {
        match self {
            Self::NotStarted => 0,
            Self::InProgress => 1,
            Self::Ready => 2,
            Self::Failed => 3,
        }
    }

    const fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::InProgress,
            2 => Self::Ready,
            3 => Self::Failed,
            _ => Self::NotStarted,
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::InProgress => "in_progress",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
}

/// Tracks whether `gst::init()` has not started, is currently running on another thread,
/// succeeded, or previously failed, so overlapping picker/worker callers can report contention.
pub(super) struct GstInitTracker {
    state: AtomicU8,
}

impl GstInitTracker {
    pub(super) const fn new() -> Self {
        Self {
            state: AtomicU8::new(GstInitState::NotStarted.to_raw()),
        }
    }

    /// Marks initialization in progress when it has not started or previously failed, returning
    /// the prior state observed before this call entered `gst::init()`.
    pub(super) fn begin(&self) -> GstInitState {
        let mut current = self.state.load(Ordering::Acquire);
        loop {
            let state = GstInitState::from_raw(current);
            if matches!(state, GstInitState::InProgress | GstInitState::Ready) {
                return state;
            }
            match self.state.compare_exchange_weak(
                current,
                GstInitState::InProgress.to_raw(),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return state,
                Err(actual) => current = actual,
            }
        }
    }

    /// Records the outcome of `gst::init()`, never downgrading an already-ready state.
    pub(super) fn finish(&self, ok: bool) {
        if ok {
            self.state
                .store(GstInitState::Ready.to_raw(), Ordering::Release);
        } else {
            let _ = self.state.compare_exchange(
                GstInitState::InProgress.to_raw(),
                GstInitState::Failed.to_raw(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }
}

/// Emit the one-shot GStreamer environment summary only for the first thread entering `gst::init()`.
pub(super) const fn should_log_env(prior: GstInitState) -> bool {
    matches!(prior, GstInitState::NotStarted)
}

/// Log successful `gst::init()` completion on the initial init, after contention/retry, or if a
/// subsequent call unexpectedly blocked for at least 100 ms.
pub(super) const fn should_log_ready(prior: GstInitState, elapsed_ms: u64) -> bool {
    !matches!(prior, GstInitState::Ready) || elapsed_ms >= 100
}

/// Whether this caller reports a `gst::init()` that takes long: the one that runs it, not those waiting for it.
pub(super) const fn should_watch(prior: GstInitState) -> bool {
    matches!(prior, GstInitState::NotStarted | GstInitState::Failed)
}

/// Calls `report` with the time passed after `first`, then after twice as long each time, until the sender of
/// `running` is dropped. A call that never returns keeps writing to the log, unlike a log that was cut short.
pub(super) fn report_while_running(
    running: &Receiver<()>,
    first: Duration,
    mut report: impl FnMut(Duration),
) {
    let started = Instant::now();
    let mut wait = first;
    while running.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
        report(started.elapsed());
        wait = wait.saturating_mul(2);
    }
}

/// Sanitized classification of a single file path env var (scanner binary or registry cache)
/// without recording usernames, home directories, or raw filesystem paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathState {
    Unset,
    Empty,
    AppDirExists,
    AppDirMissing,
    ExternalExists,
    ExternalMissing,
}

impl PathState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Empty => "empty",
            Self::AppDirExists => "appdir_exists",
            Self::AppDirMissing => "appdir_missing",
            Self::ExternalExists => "external_exists",
            Self::ExternalMissing => "external_missing",
        }
    }
}

/// Sanitized classification of a colon-separated GStreamer plugin search path env var.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathListState {
    Unset,
    Empty,
    AppDirOnly,
    ExternalOnly,
    Mixed,
}

impl PathListState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Empty => "empty",
            Self::AppDirOnly => "appdir_only",
            Self::ExternalOnly => "external_only",
            Self::Mixed => "mixed",
        }
    }
}

/// Sanitized classification of a boolean-style GStreamer registry toggle (`GST_REGISTRY_FORK`,
/// `GST_REGISTRY_UPDATE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToggleState {
    Unset,
    Enabled,
    Disabled,
    Other,
}

impl ToggleState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
            Self::Other => "other",
        }
    }
}

/// Sanitized snapshot of the AppImage and GStreamer plugin-scanning environment at `gst::init()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GstEnvSummary {
    pub(super) appimage: bool,
    pub(super) appdir: bool,
    pub(super) scanner: PathState,
    pub(super) plugin_system_path: PathListState,
    pub(super) plugin_path: PathListState,
    pub(super) registry: PathState,
    pub(super) registry_fork: ToggleState,
    pub(super) registry_update: ToggleState,
}

impl GstEnvSummary {
    #[cfg(target_os = "linux")]
    pub(super) fn from_process() -> Self {
        Self::collect(
            |key| std::env::var(key).ok(),
            |path| std::path::Path::new(path).is_file(),
        )
    }

    pub(super) fn collect(
        get: impl Fn(&str) -> Option<String>,
        exists: impl Fn(&str) -> bool,
    ) -> Self {
        let appimage = get("APPIMAGE").is_some_and(|value| !value.is_empty());
        let appdir_raw = get("APPDIR").filter(|value| !value.is_empty());
        let appdir = appdir_raw.is_some();
        let appdir_ref = appdir_raw.as_deref();
        Self {
            appimage,
            appdir,
            scanner: classify_path(
                first_var(&get, "GST_PLUGIN_SCANNER_1_0", "GST_PLUGIN_SCANNER"),
                appdir_ref,
                &exists,
            ),
            plugin_system_path: classify_path_list(
                first_var(
                    &get,
                    "GST_PLUGIN_SYSTEM_PATH_1_0",
                    "GST_PLUGIN_SYSTEM_PATH",
                ),
                appdir_ref,
            ),
            plugin_path: classify_path_list(
                first_var(&get, "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_PATH"),
                appdir_ref,
            ),
            registry: classify_path(
                first_var(&get, "GST_REGISTRY_1_0", "GST_REGISTRY"),
                appdir_ref,
                &exists,
            ),
            registry_fork: classify_toggle(get("GST_REGISTRY_FORK").as_deref()),
            registry_update: classify_toggle(get("GST_REGISTRY_UPDATE").as_deref()),
        }
    }
}

/// GStreamer checks the `_1_0` variable first and treats an explicitly empty value as set rather
/// than falling back to the unversioned name.
fn first_var(get: &impl Fn(&str) -> Option<String>, primary: &str, fallback: &str) -> Option<String> {
    get(primary).or_else(|| get(fallback))
}

fn in_appdir(path: &str, appdir: Option<&str>) -> bool {
    let Some(base) = appdir else {
        return false;
    };
    let trimmed = base.trim_end_matches('/');
    if trimmed.is_empty() {
        return path.starts_with('/');
    }
    path == trimmed
        || path
            .strip_prefix(trimmed)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn classify_path(
    value: Option<String>,
    appdir: Option<&str>,
    exists: &impl Fn(&str) -> bool,
) -> PathState {
    let Some(path) = value else {
        return PathState::Unset;
    };
    if path.is_empty() {
        return PathState::Empty;
    }
    let inside = in_appdir(&path, appdir);
    let present = exists(&path);
    match (inside, present) {
        (true, true) => PathState::AppDirExists,
        (true, false) => PathState::AppDirMissing,
        (false, true) => PathState::ExternalExists,
        (false, false) => PathState::ExternalMissing,
    }
}

fn classify_path_list(value: Option<String>, appdir: Option<&str>) -> PathListState {
    let Some(raw) = value else {
        return PathListState::Unset;
    };
    let mut has_appdir = false;
    let mut has_external = false;
    for entry in raw.split(':').filter(|part| !part.is_empty()) {
        if in_appdir(entry, appdir) {
            has_appdir = true;
        } else {
            has_external = true;
        }
    }
    match (has_appdir, has_external) {
        (false, false) => PathListState::Empty,
        (true, false) => PathListState::AppDirOnly,
        (false, true) => PathListState::ExternalOnly,
        (true, true) => PathListState::Mixed,
    }
}

fn classify_toggle(value: Option<&str>) -> ToggleState {
    let Some(raw) = value else {
        return ToggleState::Unset;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "no" | "0" | "false" => ToggleState::Disabled,
        "yes" | "1" | "true" => ToggleState::Enabled,
        _ => ToggleState::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn gst_init_tracker_reports_in_progress_contention_and_preserves_ready() {
        let tracker = GstInitTracker::new();

        // First caller transitions NotStarted -> InProgress and emits env diagnostics once.
        let first = tracker.begin();
        assert_eq!(first, GstInitState::NotStarted);
        assert_eq!(first.label(), "not_started");
        assert!(should_log_env(first));
        assert!(should_log_ready(first, 0));

        // Overlapping caller (e.g. live worker while picker preview is still inside gst::init)
        // observes InProgress without re-logging the one-shot env snapshot.
        let concurrent = tracker.begin();
        assert_eq!(concurrent, GstInitState::InProgress);
        assert_eq!(concurrent.label(), "in_progress");
        assert!(!should_log_env(concurrent));
        assert!(should_log_ready(concurrent, 0));

        // Failure resets InProgress -> Failed so a retry can log its attempt.
        tracker.finish(false);
        let retry = tracker.begin();
        assert_eq!(retry, GstInitState::Failed);
        assert_eq!(retry.label(), "failed");
        assert!(!should_log_env(retry));
        assert!(should_log_ready(retry, 0));

        // Success latches Ready; fast subsequent calls stay quiet while slow ones still log.
        tracker.finish(true);
        let steady = tracker.begin();
        assert_eq!(steady, GstInitState::Ready);
        assert_eq!(steady.label(), "ready");
        assert!(!should_log_env(steady));
        assert!(!should_log_ready(steady, 0));
        assert!(!should_log_ready(steady, 99));
        assert!(should_log_ready(steady, 100));

        // A late failure never downgrades Ready.
        tracker.finish(false);
        assert_eq!(tracker.begin(), GstInitState::Ready);
    }

    #[test]
    fn a_long_init_is_reported_by_its_caller_until_it_ends() {
        assert!(should_watch(GstInitState::NotStarted));
        assert!(should_watch(GstInitState::Failed));
        assert!(!should_watch(GstInitState::InProgress));
        assert!(!should_watch(GstInitState::Ready));

        let (send, running) = std::sync::mpsc::channel();
        let mut send = Some(send);
        let mut reports = Vec::new();
        report_while_running(&running, Duration::from_millis(1), |elapsed| {
            reports.push(elapsed);
            if reports.len() == 2 {
                drop(send.take());
            }
        });
        assert_eq!(reports.len(), 2);
        assert!(reports[0] >= Duration::from_millis(1));
        assert!(reports[1] > reports[0]);

        // An init that already ended reports nothing.
        let mut reported = false;
        report_while_running(&running, Duration::from_millis(1), |_| reported = true);
        assert!(!reported);
    }

    #[test]
    fn gst_env_summary_classifies_appimage_paths_without_leaking_values() {
        let vars = HashMap::from([
            ("APPIMAGE", "/home/alice/Applications/gravecord.AppImage"),
            ("APPDIR", "/tmp/.mount_gravec123/"),
            (
                "GST_PLUGIN_SCANNER_1_0",
                "/tmp/.mount_gravec123/shared/lib/gstreamer-1.0/gst-plugin-scanner",
            ),
            ("GST_PLUGIN_SCANNER", "/usr/libexec/gstreamer-1.0/gst-plugin-scanner"),
            (
                "GST_PLUGIN_SYSTEM_PATH_1_0",
                "/tmp/.mount_gravec123/shared/lib/gstreamer-1.0:/tmp/.mount_gravec1234/other",
            ),
            ("GST_PLUGIN_PATH_1_0", ""),
            ("GST_PLUGIN_PATH", "/usr/lib64/gstreamer-1.0"),
            ("GST_REGISTRY", "/home/alice/.cache/gstreamer-1.0/registry.x86_64.bin"),
            ("GST_REGISTRY_FORK", "no"),
            ("GST_REGISTRY_UPDATE", "1"),
        ]);
        let summary = GstEnvSummary::collect(
            |key| vars.get(key).map(|value| (*value).to_owned()),
            |path| path.ends_with("gst-plugin-scanner"),
        );

        assert!(summary.appimage);
        assert!(summary.appdir);
        assert_eq!(summary.scanner, PathState::AppDirExists);
        assert_eq!(summary.scanner.label(), "appdir_exists");
        // Sibling prefix `/tmp/.mount_gravec1234/other` is outside APPDIR -> Mixed.
        assert_eq!(summary.plugin_system_path, PathListState::Mixed);
        assert_eq!(summary.plugin_system_path.label(), "mixed");
        // Explicitly empty `_1_0` var overrides unversioned fallback.
        assert_eq!(summary.plugin_path, PathListState::Empty);
        assert_eq!(summary.plugin_path.label(), "empty");
        assert_eq!(summary.registry, PathState::ExternalMissing);
        assert_eq!(summary.registry.label(), "external_missing");
        assert_eq!(summary.registry_fork, ToggleState::Disabled);
        assert_eq!(summary.registry_fork.label(), "disabled");
        assert_eq!(summary.registry_update, ToggleState::Enabled);
        assert_eq!(summary.registry_update.label(), "enabled");
    }

    #[test]
    fn gst_env_summary_handles_unset_and_missing_appdir_scanner() {
        let vars = HashMap::from([
            ("APPDIR", "/tmp/.mount_gravec"),
            (
                "GST_PLUGIN_SCANNER",
                "/tmp/.mount_gravec/shared/lib/gstreamer-1.0/gst-plugin-scanner",
            ),
            (
                "GST_PLUGIN_SYSTEM_PATH",
                "/tmp/.mount_gravec/shared/lib/gstreamer-1.0",
            ),
            ("GST_REGISTRY_FORK", "unexpected"),
        ]);
        let summary = GstEnvSummary::collect(
            |key| vars.get(key).map(|value| (*value).to_owned()),
            |_| false,
        );

        assert!(!summary.appimage);
        assert!(summary.appdir);
        assert_eq!(summary.scanner, PathState::AppDirMissing);
        assert_eq!(summary.scanner.label(), "appdir_missing");
        assert_eq!(summary.plugin_system_path, PathListState::AppDirOnly);
        assert_eq!(summary.plugin_path, PathListState::Unset);
        assert_eq!(summary.registry, PathState::Unset);
        assert_eq!(summary.registry_fork, ToggleState::Other);
        assert_eq!(summary.registry_update, ToggleState::Unset);
    }
}
