//! Installing an update while the app starts, as the official host's splash does (bootstrap `splashScreen`, module
//! 53006: `CHECKING_FOR_UPDATES`, `DOWNLOADING_UPDATES`, `INSTALLING_UPDATES`, `LAUNCHING`; a host update ends in
//! `quitAndInstallUpdates`).
//!
//! A setup the background check downloaded in an earlier session, whose title bar button was never clicked, is
//! installed first. It outlives the session as its file in the data folder's `update` folder and a note beside it
//! (`staged.json`). The note is only a hint: the file's path is rebuilt from the version, and the file is checked again
//! from disk against the release key ([`super::verify_signed`]) before it runs. When the feed already has a newer
//! version than the staged one, that one is downloaded behind the splash ([`crate::ui::update_splash`]) and installed
//! instead.
//!
//! With nothing staged the feed is asked before the main window opens. The question runs beside the rest of the start
//! (the login's connection, the cache, the fonts) and nothing is shown for it: "nothing newer" opens the main window,
//! an update opens the splash and is installed. Without an answer in [`CHECK_DEADLINE`] the main window opens, and the
//! background check downloads behind it for the title bar's button and the next start. A window that is already in use
//! is never taken away for an update.
//!
//! Safety: nothing runs from a capture run, a debug build or a copy that is not an install; only the process holding
//! the single-instance claim may install; a version is tried at most once from a given version (`attempt.json`): when
//! the app starts again still at the old version, the update is left to the title bar's button.

use super::{
    Asset, CHECK_REQUESTS, Channel, Check, Manifest, Policy, READY, Ready, Source, State, Version,
    build_client, check_offer, configured_feed, decode_hash, final_name, install_staged, is_offer,
    is_update, refresh, set_state, verify_file, verify_signed,
};
use anyhow::{Context, Result};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a start without a staged setup waits for the feed's answer before the main window opens. GitHub answers in
/// about 0.2 s on a good line; a line that needs longer than this gets its update from the background check.
const CHECK_DEADLINE: Duration = Duration::from_millis(1500);
/// The same for a start to the tray at sign-in: nobody waits for a window, and the network may just be coming up.
const HIDDEN_DEADLINE: Duration = Duration::from_millis(4000);
/// How long the splash of a staged setup waits for the offer of a newer version, before the app opens instead.
const NEWER_DEADLINE: Duration = Duration::from_millis(4000);
/// What a waiting start allows on top of the deadline for the check's thread to say so.
const ANSWER_GRACE: Duration = Duration::from_millis(500);

/// The note a staged setup leaves beside it in the `update` folder.
pub(super) const STAGED_RECORD: &str = "staged.json";
/// The note of the last install started at launch.
pub(super) const ATTEMPT_RECORD: &str = "attempt.json";
/// The launch's arguments, left for the version the setup starts (`winsys::launch` starts it with none).
pub(super) const RELAUNCH_RECORD: &str = "relaunch.json";
/// How old [`RELAUNCH_RECORD`] may be when the new version reads it. Chosen here (the official host starts the new
/// version with no arguments at all): long enough for a slow install, short enough that a start long after a failed
/// one is never made minimized by it.
pub(super) const CARRY_FOR: Duration = Duration::from_secs(10 * 60);

/// Why this start does not update by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Capture,
    DevelopmentBuild,
    /// The releases carry a Windows setup; an AppImage updates from the title bar's button.
    Unsupported,
    NotInstalled,
    /// Another copy holds the single-instance claim, or the claim could not be made.
    NoInstanceClaim,
}

impl Skip {
    fn reason(self) -> &'static str {
        match self {
            Self::Capture => "a capture run never updates",
            Self::DevelopmentBuild => "a debug build never updates",
            Self::Unsupported => "updates at launch install the Windows setup only",
            Self::NotInstalled => "this copy is not an install",
            Self::NoInstanceClaim => "this process does not hold the single-instance claim",
        }
    }
}

/// What decides whether a start may update at all.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    pub capture: bool,
    pub debug_build: bool,
    pub windows: bool,
    pub installed: bool,
    pub primary: bool,
}

/// The first reason this start may not update, in the order nothing is read before it is known.
pub fn gate(gate: &Gate) -> Result<(), Skip> {
    if gate.capture {
        return Err(Skip::Capture);
    }
    if gate.debug_build {
        return Err(Skip::DevelopmentBuild);
    }
    if !gate.windows {
        return Err(Skip::Unsupported);
    }
    if !gate.installed {
        return Err(Skip::NotInstalled);
    }
    if !gate.primary {
        return Err(Skip::NoInstanceClaim);
    }
    Ok(())
}

// ---- the notes ----

/// What [`STAGED_RECORD`] says: the staged setup's manifest from the feed and the channel it came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StagedRecord {
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub prerelease: bool,
    pub channel: String,
}

/// What [`ATTEMPT_RECORD`] says: the version an install was started for, and the version that started it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AttemptRecord {
    pub version: String,
    pub from: String,
}

/// The arguments of a start that the version an update starts keeps: started minimized or inactive (the `Run` value at
/// sign-in) and the `discord://` link it was opened with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    pub minimized: bool,
    pub inactive: bool,
    pub link: Option<String>,
}

impl Carried {
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Self {
        let args: Vec<String> = args.into_iter().collect();
        let flags = crate::autostart::LaunchFlags::parse(args.iter().cloned());
        Self {
            minimized: flags.minimized,
            inactive: flags.inactive,
            link: crate::deep_link::url_from_args(args)
                .filter(|url| crate::deep_link::parse(url).is_some()),
        }
    }

    /// These arguments with those an update carried to this start: an update that follows another keeps both.
    pub fn merged(self, carried: Option<Carried>) -> Self {
        let Some(carried) = carried else {
            return self;
        };
        Self {
            minimized: self.minimized || carried.minimized,
            inactive: self.inactive || carried.inactive,
            link: self.link.or(carried.link),
        }
    }

    fn is_empty(&self) -> bool {
        !self.minimized && !self.inactive && self.link.is_none()
    }
}

/// What [`RELAUNCH_RECORD`] says: the arguments, the versions the install goes from and to, and when it was written
/// (seconds since the Unix epoch).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RelaunchRecord {
    pub from: String,
    pub to: String,
    pub written: u64,
    pub carried: Carried,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Takes the arguments an update left for this start, once: the note is deleted whatever it says, and used only when
/// it was written for this version, by an older version, within [`CARRY_FOR`] of `now`. A link is checked again.
pub(super) fn take_relaunch(dir: &Path, current: &Version, now: u64) -> Option<Carried> {
    let path = dir.join(RELAUNCH_RECORD);
    let record: Option<RelaunchRecord> = read_json(&path);
    let _ = std::fs::remove_file(&path);
    let record = record?;
    let fresh = record.written <= now.saturating_add(60)
        && now.saturating_sub(record.written) <= CARRY_FOR.as_secs();
    let to = Version::parse(&record.to).ok();
    let from = Version::parse(&record.from).ok();
    if !fresh || to.as_ref() != Some(current) || from.as_ref().is_none_or(|from| from >= current) {
        tracing::info!(
            fresh,
            "launch update: the arguments left by an install are not for this start; ignored"
        );
        return None;
    }
    let mut carried = record.carried;
    carried.link = carried
        .link
        .filter(|url| crate::deep_link::parse(url).is_some());
    tracing::info!(
        minimized = carried.minimized,
        inactive = carried.inactive,
        link = carried.link.is_some(),
        "launch update: this start keeps the arguments of the start that installed it"
    );
    Some(carried)
}

/// The arguments the last update carried to this start, for the process holding the single-instance claim; never in
/// a capture run.
pub fn carried_at_start(primary: bool) -> Option<Carried> {
    if !primary || crate::storage::is_capture_run() {
        return None;
    }
    let dir = crate::storage::data_dir()?.join("update");
    take_relaunch(&dir, &super::current_version(), unix_now())
}

fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Writes through a temporary file, synced, and a rename: the note is whole or absent.
fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    use std::io::Write as _;
    let temp = path.with_extension("json.tmp");
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(&serde_json::to_vec(value)?)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.with_context(|| format!("could not write {}", path.display()))
}

/// Leaves the note of a staged setup beside it. Called whenever a verified setup is staged.
pub(super) fn record_staged(dir: &Path, ready: &Ready, channel: Channel) {
    let record = StagedRecord {
        version: ready.manifest.version.to_string(),
        url: ready.manifest.url.to_string(),
        size: ready.manifest.size,
        sha256: hex(&ready.manifest.sha256),
        prerelease: ready.manifest.prerelease,
        channel: channel.key().to_owned(),
    };
    if let Err(error) = write_json(&dir.join(STAGED_RECORD), &record) {
        tracing::warn!(error = %format!("{error:#}"), "the staged update's note was not written");
    }
}

/// The staged setup a note describes, checked from disk: the file is the one the version names in `dir`, has the
/// note's size and SHA-256, and carries a manifest signed with `public_key` for that version and those bytes.
pub(super) fn verify_staged(
    dir: &Path,
    record: &StagedRecord,
    public_key: &[u8; 32],
) -> Result<Ready> {
    let version = Version::parse(&record.version)?;
    let path = dir.join(final_name(&version));
    let sha256 = decode_hash(&record.sha256)?;
    verify_file(&path, record.size, &sha256)?;
    verify_signed(&path, &version, public_key)?;
    let url = Url::parse(&record.url).context("the staged update's address is not a URL")?;
    Ok(Ready {
        manifest: Manifest {
            version,
            name: super::setup_asset().to_owned(),
            url,
            size: record.size,
            sha256,
            prerelease: record.prerelease,
            appimage: None,
            updates: Vec::new(),
            body: None,
        },
        path,
    })
}

/// Whether an install of `offered` was already started from `current`. Versions are compared for equality: after a
/// channel switch an offer may sort below the running version.
pub(super) fn attempted(
    attempt: Option<&AttemptRecord>,
    current: &Version,
    offered: &Version,
) -> bool {
    attempt.is_some_and(|attempt| {
        Version::parse(&attempt.version).is_ok_and(|version| &version == offered)
            && Version::parse(&attempt.from).is_ok_and(|from| &from == current)
    })
}

/// What to do with a staged setup at launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StagedPlan {
    Install,
    /// Leave it behind the title bar's button.
    Keep(&'static str),
    /// Delete it and its note.
    Discard(&'static str),
}

pub(super) fn plan_staged(
    current: &Version,
    channel: Channel,
    record: &StagedRecord,
    attempt: Option<&AttemptRecord>,
) -> StagedPlan {
    let Ok(version) = Version::parse(&record.version) else {
        return StagedPlan::Discard("its note names no version");
    };
    if record.channel != channel.key() {
        return StagedPlan::Discard("it belongs to the other channel");
    }
    if channel == Channel::Stable && record.prerelease {
        return StagedPlan::Discard("the stable channel takes releases only");
    }
    if !is_offer(current, &version, channel) {
        return StagedPlan::Discard("it is not newer than this version");
    }
    if attempted(attempt, current, &version) {
        return StagedPlan::Keep(
            "its install was started at an earlier launch and this is still the old version",
        );
    }
    StagedPlan::Install
}

// ---- the launch ----

/// Where a launch looks and what it runs. The app passes the data folder, the release key and the detached spawn;
/// the tests pass a scratch folder, a test key and a recorder.
pub(super) struct Env<'a> {
    pub dir: &'a Path,
    pub install_dir: &'a Path,
    pub public_key: &'a [u8; 32],
    pub current: &'a Version,
    pub channel: Channel,
    /// The arguments the started version keeps ([`RELAUNCH_RECORD`]).
    pub carried: &'a Carried,
    pub run: &'a dyn Fn(&Path, &[OsString]) -> std::io::Result<()>,
}

/// Records the attempt, then starts the setup (checked once more by [`super::apply_with`]).
pub(super) fn install(env: &Env<'_>, ready: &Ready) -> Result<()> {
    write_json(
        &env.dir.join(ATTEMPT_RECORD),
        &AttemptRecord {
            version: ready.manifest.version.to_string(),
            from: env.current.to_string(),
        },
    )?;
    let relaunch = env.dir.join(RELAUNCH_RECORD);
    if env.carried.is_empty() {
        let _ = std::fs::remove_file(&relaunch);
    } else if let Err(error) = write_json(
        &relaunch,
        &RelaunchRecord {
            from: env.current.to_string(),
            to: ready.manifest.version.to_string(),
            written: unix_now(),
            carried: env.carried.clone(),
        },
    ) {
        // The update goes on: the new version then starts as a plain launch would.
        tracing::warn!(error = %format!("{error:#}"), "launch update: the launch's arguments were not kept");
    }
    tracing::info!(version = %ready.manifest.version, "launch update: starting the setup");
    let result = super::apply_with(ready, env.install_dir, false, |path, args| {
        (env.run)(path, args)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(relaunch);
    }
    result
}

/// What the staged step did.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum StagedOutcome {
    /// The setup was started: the app quits and the setup starts the new version.
    Installed,
    /// The staged setup stays behind the button.
    Kept(Box<Ready>),
    /// Nothing staged, or nothing usable.
    Nothing,
}

/// The staged step: reads the notes, forgets an attempt the running version has moved past, and installs, keeps or
/// deletes the staged setup.
pub(super) fn staged_step(env: &Env<'_>) -> StagedOutcome {
    let attempt_path = env.dir.join(ATTEMPT_RECORD);
    let mut attempt: Option<AttemptRecord> = read_json(&attempt_path);
    if let Some(record) = &attempt
        && Version::parse(&record.from).ok().as_ref() != Some(env.current)
    {
        tracing::info!(
            attempted = %record.version,
            from = %record.from,
            "launch update: the last launch's install is behind this version"
        );
        let _ = std::fs::remove_file(&attempt_path);
        attempt = None;
    }
    let record_path = env.dir.join(STAGED_RECORD);
    let Some(record) = read_json::<StagedRecord>(&record_path) else {
        return StagedOutcome::Nothing;
    };
    let discard = |why: &str| {
        tracing::info!(version = %record.version, why, "launch update: the staged setup is deleted");
        if let Ok(version) = Version::parse(&record.version) {
            let _ = std::fs::remove_file(env.dir.join(final_name(&version)));
        }
        let _ = std::fs::remove_file(&record_path);
        StagedOutcome::Nothing
    };
    let plan = plan_staged(env.current, env.channel, &record, attempt.as_ref());
    if let StagedPlan::Discard(why) = plan {
        return discard(why);
    }
    let ready = match verify_staged(env.dir, &record, env.public_key) {
        Ok(ready) => {
            tracing::info!(version = %record.version, "launch update: the staged setup verified from disk");
            ready
        }
        Err(error) => {
            tracing::info!(error = %format!("{error:#}"), "launch update: the staged setup failed verification");
            return discard("it failed verification");
        }
    };
    // Downloaded by a version that has been replaced by hand since.
    let for_this = super::patched_build(&ready.path)
        .is_ok_and(|build| build.is_none_or(|(from, _)| &from == env.current));
    if !for_this {
        return discard("it updates another version than this one");
    }
    match plan {
        StagedPlan::Install => match install(env, &ready) {
            Ok(()) => StagedOutcome::Installed,
            Err(error) => {
                tracing::info!(
                    error = %format!("{error:#}"),
                    "launch update: the staged setup did not start; it stays behind the title bar's button"
                );
                StagedOutcome::Kept(Box::new(ready))
            }
        },
        StagedPlan::Keep(why) => {
            tracing::info!(version = %record.version, why, "launch update: left to the title bar's button");
            StagedOutcome::Kept(Box::new(ready))
        }
        StagedPlan::Discard(_) => unreachable!("handled above"),
    }
}

/// Where the launch stands, shared by the check's thread, the start and the splash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// The feed is being asked.
    #[default]
    Checking,
    /// An update was offered and downloads: bytes so far of the total.
    Downloading { done: u64, total: u64 },
    /// The download verified; the setup is being started.
    Installing,
    /// Nothing to install (or it failed): the main window opens.
    Start,
    /// The setup was started: the app quits so it can replace it.
    Quit,
    /// A setup staged by an earlier session was started before any window: the app quits so it can replace it.
    Handover,
}

#[derive(Default)]
pub struct Progress {
    phase: Mutex<Phase>,
    skipped: AtomicBool,
    /// Wakes [`Self::decided`].
    changed: tokio::sync::Notify,
}

impl Progress {
    /// The progress of a start that already started a staged setup.
    pub fn handed_over() -> Arc<Self> {
        let progress = Arc::new(Self::default());
        progress.set(Phase::Handover);
        progress
    }

    pub fn phase(&self) -> Phase {
        self.phase.lock().map(|phase| *phase).unwrap_or_default()
    }

    pub(crate) fn set(&self, phase: Phase) {
        if let Ok(mut current) = self.phase.lock() {
            *current = phase;
        }
        self.changed.notify_one();
    }

    /// Waits until the feed was asked: the first phase after [`Phase::Checking`].
    pub async fn decided(&self) -> Phase {
        loop {
            let phase = self.phase();
            if phase != Phase::Checking {
                return phase;
            }
            self.changed.notified().await;
        }
    }

    /// Gives up on an answer that did not come. The phase to go on with: `Start`, or what the check reached meanwhile.
    pub fn give_up(&self) -> Phase {
        let Ok(mut current) = self.phase.lock() else {
            return Phase::Start;
        };
        if *current == Phase::Checking {
            *current = Phase::Start;
        }
        *current
    }

    /// Moves to `next` unless the start already gave up on the check (the phase is `Start`). True when it moved.
    fn advance(&self, next: Phase) -> bool {
        let Ok(mut current) = self.phase.lock() else {
            return false;
        };
        if *current == Phase::Start {
            return false;
        }
        *current = next;
        drop(current);
        self.changed.notify_one();
        true
    }

    /// Cancels waiting on a startup check/download (e.g. when the user clicks "Open anyway" on a stalled
    /// download) and transitions straight to `Phase::Start`.
    pub fn skip(&self) {
        self.skipped.store(true, Ordering::Release);
        self.set(Phase::Start);
    }

    /// True once the user explicitly skipped waiting via [`Self::skip`].
    pub fn is_skipped(&self) -> bool {
        self.skipped.load(Ordering::Acquire)
    }
}

/// What the start does after [`begin`].
pub enum Start {
    /// Open the main window.
    Normal,
    /// The staged setup was started: the splash shows it until the setup closes the app (or at once without a
    /// window).
    Installed,
    /// A staged setup is being checked and started: the splash shows it.
    Updating { progress: Arc<Progress> },
    /// The feed is being asked: the main window or the splash opens with the answer, the main window after `limit`.
    Checking {
        progress: Arc<Progress>,
        limit: Duration,
    },
}

/// How long a launch with a staged setup waits to check whether an even newer build has already been published.
/// Fast enough to stay invisible on healthy connections while letting offline launches install the staged build
/// immediately.
const STAGED_FRESHNESS_DEADLINE: Duration = Duration::from_millis(1500);
/// The same for a setup staged longer ago than [`STAGED_IS_OLD`]: a newer one is likely by then, and installing the old
/// one means a second update right after this one.
const OLD_STAGED_FRESHNESS_DEADLINE: Duration = Duration::from_millis(5000);
const STAGED_IS_OLD: Duration = Duration::from_secs(60 * 60);

/// How long to wait for the feed when a setup was staged `age` ago (`None`: not known).
pub(super) fn freshness_deadline(age: Option<Duration>) -> Duration {
    if age.is_some_and(|age| age >= STAGED_IS_OLD) {
        OLD_STAGED_FRESHNESS_DEADLINE
    } else {
        STAGED_FRESHNESS_DEADLINE
    }
}

/// How long ago the setup in `dir` was staged.
fn staged_age(dir: &Path) -> Option<Duration> {
    let written = std::fs::metadata(dir.join(STAGED_RECORD)).ok()?.modified().ok()?;
    written.elapsed().ok()
}

/// Checks whether the feed already advertises a build strictly newer than the staged setup on disk, bounded by
/// `deadline`. Returning `true` lets launch download and install the latest build directly instead of installing
/// a stale nightly only to restart a second time immediately afterwards.
pub(super) async fn staged_superseded_with(
    dir: &Path,
    current: &Version,
    channel: Channel,
    client: &reqwest::Client,
    feed: &Url,
    policy: Policy,
    deadline: Duration,
) -> bool {
    let Some(record) = read_json::<StagedRecord>(&dir.join(STAGED_RECORD)) else {
        return false;
    };
    let Ok(staged_version) = Version::parse(&record.version) else {
        return false;
    };
    if record.channel != channel.key() {
        return false;
    }
    let attempt: Option<AttemptRecord> = read_json(&dir.join(ATTEMPT_RECORD));
    let accept = |offered: &Version| {
        is_update(&staged_version, offered) && !attempted(attempt.as_ref(), current, offered)
    };
    let Ok(Ok(Check::Available(manifest))) = tokio::time::timeout(
        deadline,
        check_offer(client, feed, policy, Asset::Setup, &accept),
    )
    .await
    else {
        return false;
    };
    if channel == Channel::Stable && manifest.prerelease {
        return false;
    }
    tracing::info!(
        staged = %staged_version,
        newer = %manifest.version,
        "launch update: a newer build is already published; downloading it instead of installing the stale staged setup"
    );
    true
}

async fn staged_superseded_by_feed(dir: &Path, current: &Version, channel: Channel) -> bool {
    let Ok(feed) = configured_feed() else {
        return false;
    };
    let Ok(client) = build_client(&feed, Policy::STRICT) else {
        return false;
    };
    staged_superseded_with(
        dir,
        current,
        channel,
        &client,
        &feed,
        Policy::STRICT,
        freshness_deadline(staged_age(dir)),
    )
    .await
}

/// Cheap metadata-only check: whether `staged.json` points to an installable update so interactive
/// launches can show the updater splash immediately while verifying SHA-256 and spawning `dc-setup`
/// on the background thread (instead of blocking silently before any window exists).
fn has_installable_staged_hint(dir: &Path, current: &Version, channel: Channel) -> bool {
    let Some(record) = read_json::<StagedRecord>(&dir.join(STAGED_RECORD)) else {
        return false;
    };
    let attempt = read_json::<AttemptRecord>(&dir.join(ATTEMPT_RECORD))
        .filter(|a| Version::parse(&a.from).ok().as_ref() == Some(current));
    plan_staged(current, channel, &record, attempt.as_ref()) == StagedPlan::Install
}

/// One launch with an update to install.
struct Launch {
    dir: PathBuf,
    install_dir: PathBuf,
    current: Version,
    channel: Channel,
    carried: Carried,
}

impl Launch {
    /// Starts a setup the way this launch was started: hidden or without the focus. `downloaded`: the splash has just
    /// shown its download.
    fn run(&self, downloaded: bool) -> impl Fn(&Path, &[OsString]) -> std::io::Result<()> {
        let window = super::SetupWindow {
            hidden: self.carried.minimized,
            inactive: self.carried.inactive,
            app_in_use: false,
            downloaded,
        };
        move |path, args| super::spawn_detached_launch(path, args, window)
    }

    fn env<'a>(&'a self, run: &'a dyn Fn(&Path, &[OsString]) -> std::io::Result<()>) -> Env<'a> {
        Env {
            dir: &self.dir,
            install_dir: &self.install_dir,
            public_key: &crate::release_key::PUBLIC_KEY,
            current: &self.current,
            channel: self.channel,
            carried: &self.carried,
            run,
        }
    }

    /// The staged step, with a setup that is kept put behind the button. Whether the setup was started.
    fn install_staged(&self) -> bool {
        match staged_step(&self.env(&self.run(false))) {
            StagedOutcome::Installed => return true,
            StagedOutcome::Kept(ready) => stage_for_button(&self.dir, *ready, self.channel),
            StagedOutcome::Nothing => {}
        }
        false
    }

    /// What happens behind the splash: the staged setup is started, or a newer version is downloaded and started.
    fn behind_splash(&self, progress: &Progress) -> Phase {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if let Ok(runtime) = &runtime
            && runtime.block_on(staged_superseded_by_feed(
                &self.dir,
                &self.current,
                self.channel,
            ))
        {
            let phase = runtime.block_on(self.check_and_install(progress, NEWER_DEADLINE));
            // The newer one did not come: the staged one is still better than none.
            if phase != Phase::Start || progress.is_skipped() {
                return phase;
            }
        }
        if self.install_staged() {
            tracing::info!("launch update: staged setup started; holding splash for handover");
            Phase::Handover
        } else {
            Phase::Start
        }
    }

    /// What happens beside a start with nothing staged: the feed is asked, and an update it offers is installed.
    fn beside_the_start(&self, progress: &Progress, deadline: Duration) -> Phase {
        match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime.block_on(self.check_and_install(progress, deadline)),
            Err(error) => {
                tracing::info!(%error, "launch update: skipped, no runtime");
                Phase::Start
            }
        }
    }
}

/// Whether this is the first start of a version an update at launch just installed: the feed was asked seconds ago.
pub(super) fn just_updated(dir: &Path, current: &Version) -> bool {
    read_json::<AttemptRecord>(&dir.join(ATTEMPT_RECORD))
        .and_then(|attempt| Version::parse(&attempt.version).ok())
        .as_ref()
        == Some(current)
}

/// The start's update step. `primary` is whether this process holds the single-instance claim; `carried` are the
/// arguments the version an update starts keeps.
pub fn begin(primary: bool, carried: Carried) -> Start {
    let exe = std::env::current_exe().ok();
    let install_dir = exe.as_deref().and_then(super::installed_dir);
    if let Err(skip) = gate(&Gate {
        capture: crate::storage::is_capture_run(),
        debug_build: cfg!(debug_assertions),
        windows: cfg!(windows),
        installed: install_dir.is_some(),
        primary,
    }) {
        tracing::info!(reason = skip.reason(), "launch update: skipped");
        return Start::Normal;
    }
    let (Some(install_dir), Some(data)) = (install_dir, crate::storage::data_dir()) else {
        tracing::info!(reason = "no data folder", "launch update: skipped");
        return Start::Normal;
    };
    let launch = Launch {
        dir: data.join("update"),
        install_dir,
        current: super::current_version(),
        channel: super::channel(),
        carried,
    };
    if launch.carried.minimized
        || !has_installable_staged_hint(&launch.dir, &launch.current, launch.channel)
    {
        let just_updated = just_updated(&launch.dir, &launch.current);
        // Nothing to show: the notes are read and tidied, and a minimized start hands over at once.
        if launch.install_staged() {
            tracing::info!(
                "launch update: quitting so the setup can install and start the new version"
            );
            return Start::Installed;
        }
        if just_updated {
            tracing::info!("launch update: this version was just installed; not asking again");
            return Start::Normal;
        }
        return ask_beside_the_start(launch);
    }
    let progress = Arc::new(Progress::default());
    let shown = progress.clone();
    let spawned = std::thread::Builder::new()
        .name("launch-update".into())
        .spawn(move || {
            let phase = launch.behind_splash(&progress);
            progress.set(phase);
        });
    match spawned {
        Ok(_) => Start::Updating { progress: shown },
        Err(error) => {
            tracing::info!(%error, "launch update: skipped, its thread did not start");
            Start::Normal
        }
    }
}

/// Asks the feed on a thread of its own while the start goes on.
fn ask_beside_the_start(launch: Launch) -> Start {
    let deadline = if launch.carried.minimized {
        HIDDEN_DEADLINE
    } else {
        CHECK_DEADLINE
    };
    let progress = Arc::new(Progress::default());
    let shown = progress.clone();
    let spawned = std::thread::Builder::new()
        .name("launch-update".into())
        .spawn(move || {
            let phase = launch.beside_the_start(&progress, deadline);
            progress.set(phase);
        });
    match spawned {
        Ok(_) => Start::Checking {
            progress: shown,
            limit: deadline + ANSWER_GRACE,
        },
        Err(error) => {
            tracing::info!(%error, "launch update: skipped, its thread did not start");
            Start::Normal
        }
    }
}

/// Capture builds only: with `GRAVECORD_SCRIPTED_LAUNCH_UPDATE` set, the start behaves as if an update were offered:
/// the splash shows a download that never touches the network, then the main window opens. Nothing is installed.
#[cfg(feature = "capture")]
pub fn scripted() -> Option<Start> {
    let script = std::env::var_os("GRAVECORD_SCRIPTED_LAUNCH_UPDATE")?;
    // `handover`: as if a staged setup had just been started (none is): the splash holds, then the app quits.
    if script == "handover" {
        tracing::info!(
            "launch update: a staged install scripted for a capture run; nothing is installed"
        );
        return Some(Start::Installed);
    }
    let progress = Arc::new(Progress::default());
    let thread_progress = progress.clone();
    // `nothing`: the feed answers that nothing is newer.
    let nothing = script == "nothing";
    std::thread::spawn(move || {
        const TOTAL: u64 = 1 << 20;
        std::thread::sleep(Duration::from_millis(200));
        if nothing {
            thread_progress.set(Phase::Start);
            return;
        }
        for step in 0..=10u64 {
            thread_progress.advance(Phase::Downloading {
                done: TOTAL * step / 10,
                total: TOTAL,
            });
            std::thread::sleep(Duration::from_millis(150));
        }
        thread_progress.advance(Phase::Installing);
        std::thread::sleep(Duration::from_millis(300));
        thread_progress.set(Phase::Start);
    });
    tracing::info!("launch update: scripted for a capture run; nothing is checked or installed");
    Some(Start::Checking {
        progress,
        limit: CHECK_DEADLINE + ANSWER_GRACE,
    })
}

/// Puts a verified setup behind the title bar's button, as a finished download does.
fn stage_for_button(dir: &Path, ready: Ready, channel: Channel) {
    record_staged(dir, &ready, channel);
    let version = install_staged(&READY, dir, ready);
    set_state(State::Ready { version });
}

/// Holds the updater's check slot for the launch, so the worker the main window starts never downloads beside it.
struct CheckSlot;
impl CheckSlot {
    fn take() -> Option<Self> {
        CHECK_REQUESTS.begin().then_some(Self)
    }
}
impl Drop for CheckSlot {
    fn drop(&mut self) {
        CHECK_REQUESTS.finish();
    }
}

impl Launch {
    async fn check_and_install(&self, progress: &Progress, deadline: Duration) -> Phase {
        // Freed, with a kept setup staged, before the start hears the outcome: the worker the main window starts then
        // finds both.
        let Some(_slot) = CheckSlot::take() else {
            tracing::info!(
                reason = "a check is already running",
                "launch update: skipped"
            );
            return Phase::Start;
        };
        let prepared = (|| -> Result<_> {
            let feed = configured_feed()?;
            let client = build_client(&feed, Policy::STRICT)?;
            Ok((feed, client))
        })();
        let (feed, client) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::info!(error = %format!("{error:#}"), "launch update: skipped");
                return Phase::Start;
            }
        };
        let staged = READY.lock().ok().and_then(|ready| ready.clone());
        let exe = std::env::current_exe().ok();
        let attempt: Option<AttemptRecord> = read_json(&self.dir.join(ATTEMPT_RECORD));
        let source = Source {
            client: &client,
            feed: &feed,
            policy: Policy::STRICT,
            public_key: &crate::release_key::PUBLIC_KEY,
            dir: &self.dir,
            kind: Asset::Setup,
            running: exe.as_deref(),
        };
        let until = tokio::time::Instant::now() + deadline;
        let run = self.run(true);
        let (kept, phase) = run_check(
            &source,
            &self.env(&run),
            staged.as_ref(),
            attempt.as_ref(),
            until,
            progress,
        )
        .await;
        super::answered_at_start(&feed);
        if let Some(ready) = kept {
            stage_for_button(&self.dir, ready, self.channel);
        }
        phase
    }
}

/// The check and what follows it. Returns a verified setup that should stay behind the button (the start gave up on
/// the check while it downloaded, or the setup did not start) and the phase to end in, `Start` or `Quit`, which the
/// caller publishes once the setup is staged.
pub(super) async fn run_check(
    source: &Source<'_>,
    env: &Env<'_>,
    staged: Option<&Ready>,
    attempt: Option<&AttemptRecord>,
    until: tokio::time::Instant,
    progress: &Progress,
) -> (Option<Ready>, Phase) {
    let committed = AtomicBool::new(false);
    let started = Instant::now();
    let refuse = |offered: &Version| {
        let refused = attempted(attempt, env.current, offered);
        if refused {
            tracing::info!(
                version = %offered,
                "launch update: its install was started at an earlier launch and this is still the old version; left to the hourly check and the title bar's button"
            );
        }
        refused
    };
    let begin = |manifest: &Manifest| {
        tracing::info!(
            version = %manifest.version,
            size = manifest.size,
            "launch update: an update is offered, downloading"
        );
        if progress.advance(Phase::Downloading {
            done: 0,
            total: manifest.size,
        }) {
            committed.store(true, Ordering::Release);
        }
    };
    let last_report = Mutex::new(None::<Instant>);
    let report = |done: u64, total: u64| {
        let now = Instant::now();
        let should_send = done == 0
            || done >= total
            || last_report
                .lock()
                .ok()
                .is_none_or(|guard| guard.is_none_or(|prev| now.duration_since(prev) >= Duration::from_millis(50)));
        if should_send {
            if let Ok(mut guard) = last_report.lock() {
                *guard = Some(now);
            }
            progress.advance(Phase::Downloading { done, total });
        }
    };
    let check = refresh(
        source,
        env.current,
        env.channel,
        staged,
        &refuse,
        &begin,
        &report,
    );
    tokio::pin!(check);
    let mut past_deadline = false;
    let mut skip_poll = tokio::time::interval(Duration::from_millis(250));
    skip_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            result = &mut check => break Some(result),
            _ = skip_poll.tick() => {
                if progress.is_skipped() {
                    tracing::info!("launch update: user skipped waiting; opening main window");
                    return (None, Phase::Start);
                }
            }
            () = tokio::time::sleep_until(until), if !past_deadline => {
                if committed.load(Ordering::Acquire) {
                    past_deadline = true;
                } else {
                    break None;
                }
            }
        }
    };
    let ready = match result {
        None => {
            tracing::info!(
                ms = started.elapsed().as_millis() as u64,
                "launch update: the check did not answer in time; starting normally"
            );
            return (None, Phase::Start);
        }
        Some(Err(error)) => {
            tracing::info!(error = %format!("{error:#}"), "launch update: the check or download failed; starting normally");
            return (None, Phase::Start);
        }
        Some(Ok(None)) => {
            tracing::info!(
                current = %env.current,
                channel = env.channel.key(),
                ms = started.elapsed().as_millis() as u64,
                "launch update: nothing to install; starting normally"
            );
            return (None, Phase::Start);
        }
        Some(Ok(Some(ready))) => ready,
    };
    tracing::info!(
        version = %ready.manifest.version,
        size = ready.manifest.size,
        ms = started.elapsed().as_millis() as u64,
        "launch update: downloaded and verified (digest and release signature)"
    );
    if !progress.advance(Phase::Installing) {
        tracing::info!(
            "launch update: the start no longer waits; the update stays behind the title bar's button"
        );
        return (Some(ready), Phase::Start);
    }
    match install(env, &ready) {
        Ok(()) => {
            tracing::info!(
                version = %ready.manifest.version,
                "launch update: quitting so the setup can install and start the new version"
            );
            (None, Phase::Quit)
        }
        Err(error) => {
            tracing::info!(
                error = %format!("{error:#}"),
                "launch update: the setup did not start; starting normally with the update behind the title bar's button"
            );
            (Some(ready), Phase::Start)
        }
    }
}

/// The note files of the `update` folder, which a sweep keeps.
pub(super) fn is_note(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| [STAGED_RECORD, ATTEMPT_RECORD, RELAUNCH_RECORD].contains(&name))
}

/// Forgets the staged note (a channel switch drops the staged setup).
pub(super) fn forget_staged(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(STAGED_RECORD));
}

#[cfg(test)]
mod start_tests {
    use super::*;

    #[test]
    fn a_skipped_start_is_not_moved_by_the_download_again() {
        let progress = Progress::default();
        assert_eq!(progress.phase(), Phase::Checking);
        let downloading = Phase::Downloading { done: 5, total: 10 };
        assert!(progress.advance(downloading));
        assert_eq!(progress.phase(), downloading);
        progress.skip();
        assert!(progress.is_skipped());
        assert!(!progress.advance(Phase::Installing));
        assert_eq!(progress.phase(), Phase::Start);
    }

    #[test]
    fn giving_up_on_an_answer_never_drops_an_update_that_was_just_offered() {
        let progress = Progress::default();
        assert_eq!(progress.give_up(), Phase::Start);
        assert!(!progress.advance(Phase::Downloading { done: 0, total: 10 }));
        let offered = Progress::default();
        let downloading = Phase::Downloading { done: 0, total: 10 };
        assert!(offered.advance(downloading));
        assert_eq!(offered.give_up(), downloading);
        assert!(offered.advance(Phase::Installing));
    }

    #[tokio::test]
    async fn a_waiting_start_wakes_with_the_answer() {
        let progress = Arc::new(Progress::default());
        // An answer that came before anyone waited is not missed.
        progress.set(Phase::Start);
        assert_eq!(progress.decided().await, Phase::Start);
        let progress = Arc::new(Progress::default());
        let thread = progress.clone();
        let answer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            thread.advance(Phase::Downloading { done: 0, total: 4 })
        });
        let phase = tokio::time::timeout(Duration::from_secs(10), progress.decided())
            .await
            .expect("woken");
        assert!(matches!(phase, Phase::Downloading { .. }));
        assert!(answer.join().unwrap());
    }

    #[test]
    fn a_setup_staged_long_ago_waits_longer_for_a_newer_one() {
        let minutes = |minutes: u64| Some(Duration::from_secs(minutes * 60));
        assert_eq!(freshness_deadline(None), STAGED_FRESHNESS_DEADLINE);
        assert_eq!(freshness_deadline(minutes(59)), STAGED_FRESHNESS_DEADLINE);
        assert_eq!(freshness_deadline(minutes(60)), OLD_STAGED_FRESHNESS_DEADLINE);
        let dir = std::env::temp_dir().join(format!("gc-staged-age-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(staged_age(&dir), None);
        let note = std::fs::File::create(dir.join(STAGED_RECORD)).unwrap();
        assert_eq!(freshness_deadline(staged_age(&dir)), STAGED_FRESHNESS_DEADLINE);
        note.set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60)).unwrap();
        assert_eq!(freshness_deadline(staged_age(&dir)), OLD_STAGED_FRESHNESS_DEADLINE);
        drop(note);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wake_running_setup_is_false_for_unused_folder() {
        let dir = std::env::temp_dir().join(format!(
            "gc-no-setup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        assert!(!crate::updater::wake_running_setup(&dir));
    }
}
