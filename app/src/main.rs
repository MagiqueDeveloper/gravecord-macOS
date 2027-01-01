#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// Elsewhere the Windows integrations (tray, taskbar, overlay, game capture, registry) are not built, and the
// platform-neutral parts that only they call go unused.
#![cfg_attr(not(windows), allow(dead_code))]

mod autostart;
#[cfg(target_os = "macos")]
mod avif;
mod avif_format;
mod bidi;
mod branding;
mod bug_report;
mod captcha_wait;
mod clipboard_image;
#[cfg(any(windows, target_os = "macos"))]
mod clips_capture;
#[cfg(windows)]
mod crash;
mod deep_link;
mod editor;
mod editor_atoms;
mod emoji_font;
mod fonts;
mod games;
#[cfg(feature = "capture")]
mod harness;
mod heap_trim;
mod icon_pack;
mod idle;
mod inert;
mod inline;
mod instance;
mod intl;
mod keep_awake;
mod latency;
mod log_writer;
mod logging;
#[cfg(target_os = "macos")]
mod mac_titlebar;
#[cfg(target_os = "macos")]
mod macos_bundle_check;
mod login_art;
mod lottie;
mod markup_preview;
mod media_file;
mod mem_report;
mod mem_size;
mod memory_pressure;
mod mp4_info;
mod net;
mod notifications;
mod other_accounts;
#[cfg(windows)]
mod own_threads;
mod palette;
mod parity;
#[cfg(feature = "capture")]
mod perf;
mod pictures;
mod plugins;
mod power;
#[cfg(windows)]
mod program_pages;
mod provenance;
mod relaunch;
mod release_key;
mod rive;
mod rpc;
mod send_policy;
mod shell;
mod slow_turns;
mod sound_file;
mod sounds;
mod speech;
mod spellcheck;
mod spinner;
mod spotify;
mod start_trace;
mod storage;
mod stored_frame;
mod system_events;
mod text_buffer;
mod themes;
mod tray;
mod ui;
mod updater;
mod upload_flow;
mod video_clip;
mod video_container;
mod video_source;
mod video_vod;
mod webauthn;
mod window_frame;
mod window_state;
#[cfg(feature = "capture")]
mod webhook_demo;

use anyhow::{Context as _, Result};
use dc_proto::identity::Identity;
use dc_proto::secrets::Token;
use gpui::{
    App, AssetSource, Bounds, SharedString, TextRenderingMode, TitlebarOptions,
    WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;
use std::borrow::Cow;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The capture build counts what goes through the same allocator (`perf::CountingAlloc`).
#[cfg(not(feature = "capture"))]
#[global_allocator]
static ALLOCATOR: dc_proto::scratch::Alloc = dc_proto::scratch::Alloc;

/// Icons live in `app/assets/icons`, geometry extracted from the pinned build; the program holds them (`icon_pack`).
/// Other pictures are read from the folder.
struct Assets {
    root: PathBuf,
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        // An icon is loaded in the middle of the first frame that shows it: a file would hold the window up.
        if let Some(icon) = icon_pack::get(path) {
            return Ok(icon.map(Cow::Borrowed));
        }
        Ok(
            gpui::turns::part("icon files read", || std::fs::read(self.root.join(path)))
                .ok()
                .map(Cow::Owned),
        )
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(std::fs::read_dir(self.root.join(path))?
            .filter_map(|entry| {
                Some(
                    entry
                        .ok()?
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                        .into(),
                )
            })
            .collect())
    }
}

#[cfg_attr(not(feature = "capture"), allow(dead_code))]
fn find_upwards(name: &str) -> Option<PathBuf> {
    let start = std::env::current_dir().ok()?;
    start
        .ancestors()
        .map(|dir| dir.join(name))
        .find(|path| path.exists())
}

/// Whether this is a development run, which may find the assets up from the working directory: a debug build, a
/// capture build, or a `--capture` run. An installed or portable release looks beside its exe and nowhere else, so a
/// stray `C:\app\assets` further up is never picked up.
fn development_run() -> bool {
    cfg!(debug_assertions) || storage::is_capture_run()
}

/// Assets in the macOS bundle, next to a portable executable, or above the development working directory.
fn assets_in(exe: Option<&Path>, cwd: Option<&Path>, development: bool) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if let Some(dir) = exe.and_then(Path::parent)
        && dir.ends_with("Contents/MacOS")
        && let Some(contents) = dir.parent()
    {
        let resources = contents.join("Resources/app/assets");
        return resources.is_dir().then_some(resources);
    }
    let beside = exe
        .and_then(Path::parent)
        .map(|dir| dir.join("app/assets"))
        .filter(|path| path.is_dir());
    beside.or_else(|| {
        if !development {
            return None;
        }
        cwd?.ancestors()
            .map(|dir| dir.join("app/assets"))
            .find(|path| path.is_dir())
    })
}

fn find_assets() -> Option<PathBuf> {
    assets_in(
        std::env::current_exe().ok().as_deref(),
        std::env::current_dir().ok().as_deref(),
        development_run(),
    )
}

/// A message box that names a problem the user cannot otherwise see (the release build has no console).
#[cfg(windows)]
pub(crate) fn native_message(title: &str, text: &str) {
    use ::windows::{
        Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        core::HSTRING,
    };
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn native_message(title: &str, text: &str) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSAlertStyle, NSApplication};
    use objc2_foundation::{NSBundle, NSString};

    eprintln!("{title}: {text}");
    if let Some(mtm) = MainThreadMarker::new()
        && NSBundle::mainBundle().bundleIdentifier().is_some()
    {
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        let alert = NSAlert::new(mtm);
        alert.setAlertStyle(NSAlertStyle::Critical);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(text));
        alert.runModal();
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn native_message(title: &str, text: &str) {
    eprintln!("{title}: {text}");
}

/// One `panic.log` entry: when, on which thread and in which build it happened, then the panic and its backtrace. A
/// packaged build's backtrace has no symbols, and without these lines an entry cannot be told from an old one.
fn panic_entry(info: &str, backtrace: &str) -> String {
    let thread = std::thread::current();
    format!(
        "=== {} thread {} build {} {} commit {}\n{info}\n{backtrace}\n",
        chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        thread.name().unwrap_or("unnamed"),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        crate::updater::current_version(),
        crate::provenance::short(),
    )
}

/// Appends `text` to `panic.log` in `dir`, newest last.
fn append_log(dir: &Path, text: &str) {
    let _ = std::fs::create_dir_all(dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("panic.log"))
    {
        use std::io::Write as _;
        let _ = writeln!(file, "{text}");
    }
}

/// What the user is told when startup fails: the whole error chain, plainly.
fn fatal_text(error: &anyhow::Error) -> String {
    format!("{}\n\n{error:#}", dc_intl::tr("gravecord could not start."))
}

/// A fatal error returned from `main`: written to the active profile's `panic.log`, and shown in a message box
/// unless this is a capture run, where it stays a logged error and a non-zero exit.
fn report_fatal(error: &anyhow::Error) {
    tracing::error!(error = %format!("{error:#}"), "fatal startup error");
    eprintln!("{}", fatal_text(error));
    if let Some(dir) = storage::data_dir() {
        append_log(&dir, &format!("fatal startup error: {error:#}\n"));
    }
    if !storage::is_capture_run() {
        // Startup may have failed before it came to the language.
        intl::speak();
        native_message(crate::branding::PRODUCT_NAME, &fatal_text(error));
    }
}

struct Capture {
    path: PathBuf,
    settle_ms: u64,
    /// Typed and sent through the composer once the channel has loaded, for end-to-end tests.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    send: Option<String>,
    /// Scripted input, see `harness.rs`.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    script: Option<String>,
    /// `--follow <file>`: stay open and run each line added to the file as a script, for runs driven from
    /// outside (a voice call, say). `shot <png>` saves a frame, `quit` ends the run.
    #[cfg_attr(not(feature = "capture"), allow(dead_code))]
    follow: Option<PathBuf>,
}

fn capture_args() -> Option<Capture> {
    let args: Vec<String> = std::env::args().collect();
    let at = args.iter().position(|arg| arg == "--capture")?;
    Some(Capture {
        path: PathBuf::from(args.get(at + 1)?),
        settle_ms: args
            .get(at + 2)
            .and_then(|value| value.parse().ok())
            .unwrap_or(2500),
        send: args
            .get(at + 3)
            .filter(|value| !value.starts_with("--"))
            .cloned(),
        script: args
            .iter()
            .position(|arg| arg == "--script")
            .and_then(|at| args.get(at + 1))
            .inspect(|script| {
                #[cfg(feature = "capture")]
                perf::set_measuring(script);
                #[cfg(not(feature = "capture"))]
                let _ = script;
            })
            .cloned(),
        follow: args
            .iter()
            .position(|arg| arg == "--follow")
            .and_then(|at| args.get(at + 1))
            .map(PathBuf::from),
    })
}

#[cfg(feature = "capture")]
fn save_frame(image: &image::RgbaImage, path: &Path) -> Result<()> {
    image.save(path).context("writing the capture")
}

/// Calibrated against the official client with `tools/calibrate-text.py`. 2.2 is the top of gpui's table.
const TEXT_GAMMA: &str = "2.2";

/// `--log <file>`: debug events go to that file, for runs (a voice call) driven from outside. Off otherwise:
/// nothing is logged. Debug events may name user ids, so the file belongs in a scratch folder, never in the repo.
fn record_log() {
    let args: Vec<String> = std::env::args().collect();
    let file = args
        .iter()
        .position(|arg| arg == "--log")
        .and_then(|at| args.get(at + 1))
        .cloned()
        // A harness run is started by a tool that passes no such argument: it names the file here.
        .or_else(|| std::env::var("GRAVECORD_LOG_FILE").ok())
        .and_then(|path| std::fs::File::create(path).ok());
    logging::init(file);
}

/// A panic on the UI thread aborts the process with nothing on screen, so it is written down first:
/// The active profile's `panic.log`, newest last. Capture failures stay outside the user's profile.
fn record_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Into the log file as well, for every thread: a panic on a thread other than the UI thread leaves the
        // process running without it, and the log is what a report comes with.
        logging::record_panic(
            std::thread::current().name().unwrap_or("unnamed"),
            &info.to_string(),
        );
        if let Some(dir) = storage::data_dir() {
            let backtrace = std::backtrace::Backtrace::force_capture();
            append_log(
                &dir,
                &panic_entry(&info.to_string(), &backtrace.to_string()),
            );
        }
        restore_audio_in_time();
        previous(info);
    }));
    #[cfg(windows)]
    if let Some(dir) = storage::data_dir() {
        crash::record(
            &dir,
            format!(
                "build {} commit {}",
                crate::updater::current_version(),
                crate::provenance::short()
            ),
        );
        if !storage::is_capture_run() {
            crash::come_back();
        }
    }
}

/// A panic aborts the process: other applications' volumes lowered by Global Attenuation are put back first. On
/// another thread and with a deadline, so a panic that happened while the attenuation lock was held cannot hang it.
fn restore_audio_in_time() {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        dc_voice::shutdown();
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
}

/// Where the app starts: the token in the OS credential store, else the login screen. Capture builds read
/// `secrets.toml` instead (the harness and the parity runs need a signed in client), and `--login <state>` shows one
/// login state with no network. The normal build never looks for `secrets.toml`.
fn initial_start() -> shell::Start {
    #[cfg(feature = "capture")]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(state) = args
            .iter()
            .position(|arg| arg == "--login")
            .and_then(|at| args.get(at + 1))
        {
            return shell::Start::Preview(state.clone());
        }
        // A replay run (`cargo xtask perf --replay`) signs in to the local server: no token is needed or read.
        if dc_proto::replay::endpoint().is_some() {
            return shell::Start::Token(replay_token());
        }
        // `GRAVECORD_STORED_LOGIN=1`: the login the installed client keeps in the credential store, for measuring
        // with a real account (with `GRAVECORD_INERT=1` the run still only reads).
        if std::env::var_os("GRAVECORD_STORED_LOGIN").is_some() {
            use dc_auth::credentials::{ACTIVE, Store};
            if let Ok(Some(token)) = Store::app().load(ACTIVE) {
                return shell::Start::Token(token);
            }
        }
        // `GRAVECORD_SECRETS=<path>` names the file, for a run started from a worktree that has none of its own.
        let named = std::env::var_os("GRAVECORD_SECRETS")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        if let Some(path) = named.or_else(|| find_upwards("secrets.toml"))
            && let Ok(token) = dc_proto::secrets::load(&path)
        {
            return shell::Start::Token(token);
        }
        shell::Start::Login
    }
    #[cfg(not(feature = "capture"))]
    {
        use dc_auth::credentials::{ACTIVE, Store};
        match Store::app().load(ACTIVE) {
            Ok(Some(token)) => shell::Start::Token(token),
            #[cfg(target_os = "macos")]
            Err(error) => {
                tracing::warn!(?error, "could not read the saved login from Keychain");
                shell::Start::CredentialProblem(error)
            }
            _ => shell::Start::Login,
        }
    }
}

/// Capture builds only: `GRAVECORD_REPLAY=<url>` plays a recording of Discord back from the local server at `url`
/// (`xtask/src/replay.rs`), `GRAVECORD_RECORD=<folder>` records what the real servers answer (`dc_proto::replay`).
#[cfg(feature = "capture")]
fn replay_switches() {
    if let Ok(url) = std::env::var("GRAVECORD_REPLAY") {
        dc_proto::replay::set_endpoint(&url);
        tracing::info!("replaying Discord from the local server");
        dc_proto::replay::set_public_live(
            std::env::var("GRAVECORD_REPLAY_PUBLIC_LIVE").as_deref() == Ok("1"),
        );
    }
    // Both at once records what the replay answered: the recorder's own test.
    if let Some(dir) = std::env::var_os("GRAVECORD_RECORD") {
        match dc_proto::replay::start_recording(PathBuf::from(dir)) {
            Ok(()) => tracing::info!("recording what Discord answers"),
            Err(error) => tracing::warn!("the recording did not start: {error}"),
        }
    }
}

/// The login of a replay run: shaped like a token of the recorded account (`GRAVECORD_REPLAY_ACCOUNT`), so the start
/// cache's key matches as it does live; it only ever reaches the local server.
#[cfg(feature = "capture")]
fn replay_token() -> Token {
    use base64::Engine as _;
    let account = std::env::var("GRAVECORD_REPLAY_ACCOUNT").unwrap_or_else(|_| "0".to_owned());
    let first = base64::engine::general_purpose::STANDARD_NO_PAD.encode(account.as_bytes());
    Token::new(format!("{first}.replay.replay"))
}

/// Opens a link of the app in the main view. The view may still be starting (or showing the login), so this waits for
/// it, a minute at most.
async fn open_link_when_ready(
    shell: gpui::Entity<shell::Shell>,
    url: String,
    cx: &mut gpui::AsyncApp,
) {
    for _ in 0..300 {
        if shell.update(cx, |shell, cx| shell.open_link(&url, cx)) {
            return;
        }
        cx.background_executor()
            .timer(std::time::Duration::from_millis(200))
            .await;
    }
}

/// The window a later launch brings back, and for the main window its view, which opens the link the launch carried.
type RestoreTarget =
    Rc<RefCell<Option<(gpui::AnyWindowHandle, Option<gpui::Entity<shell::Shell>>)>>>;

/// Answers later launches (`instance`): restores the window `target` names and tells the launch it was handled.
/// If a second click arrives during early startup before any window is registered, waits briefly so the request
/// is never dropped silently.
fn serve_restore_requests(
    mut requests: tokio::sync::mpsc::Receiver<()>,
    target: RestoreTarget,
    acknowledger: Option<instance::Acknowledger>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while requests.recv().await.is_some() {
            let mut current = target.borrow().clone();
            if current.is_none() {
                for _ in 0..100 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(25))
                        .await;
                    current = target.borrow().clone();
                    if current.is_some() {
                        break;
                    }
                }
            }
            if let Some((window, shell)) = current {
                let main = shell.is_some();
                if window
                    .update(cx, |_, window, _| restore_target_window(window, main))
                    .is_err()
                {
                    break;
                }
                // A second launch that carried a link left it in a file before signalling.
                if !ui::mac_update_in_progress()
                    && let Some(shell) = shell
                    && let Some(dir) = storage::data_dir()
                    && let Some(url) = deep_link::take_pending(&dir)
                {
                    cx.spawn(async move |cx| open_link_when_ready(shell, url, cx).await)
                        .detach();
                }
            }
            // Tells the launch that asked that this instance is alive and handled it.
            if let Some(acknowledger) = &acknowledger {
                acknowledger.acknowledge();
            }
        }
    })
    .detach();
}

/// Brings back the window a later launch asked for: un-hides and focuses on Windows (including a splash that
/// started hidden via `--start-minimized`), and activates normally in tests / other platforms.
fn restore_target_window(window: &mut gpui::Window, main: bool) {
    if main || (!storage::is_capture_run() && cfg!(windows)) {
        notifications::restore_window(window);
    } else {
        window.activate_window();
    }
}

/// Set when core `gg sans` fonts could not be downloaded at launch (e.g. first run with no internet),
/// so we can fetch and apply them automatically once the gateway comes online.
static CORE_FONTS_MISSING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static DEFERRED_FONTS_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static FONT_LOAD_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static FONT_LOAD_QUEUED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static CORE_FONT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Runs `work` on `handle`'s runtime and gives up after `limit`. The timer is made inside `block_on`: made on the
/// calling thread first, it would look for a Tokio reactor that a plain thread (the font loader) does not have.
fn block_on_within<F: std::future::Future>(
    handle: &tokio::runtime::Handle,
    limit: std::time::Duration,
    work: F,
) -> std::result::Result<F::Output, tokio::time::error::Elapsed> {
    handle.block_on(async move { tokio::time::timeout(limit, work).await })
}

/// Waits for the core faces to be registered; on offline cold starts falls back to system fonts
/// instead of aborting with no window, and marks them for background retry on reconnect.
pub(crate) fn join_fonts(fonts: &RefCell<Option<std::thread::JoinHandle<Result<()>>>>) {
    let Some(task) = fonts.borrow_mut().take() else {
        return;
    };
    match task.join() {
        Ok(Ok(())) => {
            CORE_FONTS_MISSING.store(false, std::sync::atomic::Ordering::Release);
            if cfg!(feature = "capture") {
                DEFERRED_FONTS_REGISTERED.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "gg sans unavailable at launch; falling back to system font until online");
            CORE_FONTS_MISSING.store(true, std::sync::atomic::Ordering::Release);
        }
        Err(_) => {
            tracing::warn!("font loader thread failed; falling back to system font until online");
            CORE_FONTS_MISSING.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

fn fetch_font_paths(handle: Option<&tokio::runtime::Handle>, core: bool) -> Option<Vec<PathBuf>> {
    let client = dc_http::Client::new(Token::new(""), Identity::new()).ok()?;
    let fut = async {
        if core {
            fonts::load_core_paths(&client).await
        } else {
            fonts::load_deferred_paths(&client).await
        }
    };
    if let Some(handle) = handle {
        handle.block_on(fut).ok()
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        rt.block_on(fut).ok()
    }
}

/// Loads deferred faces (and any missing core upright faces first) in the background, ensuring
/// italic `gg sans` faces are never registered before the core upright weights.
fn spawn_background_font_load(cx: &mut App, handle: Option<tokio::runtime::Handle>) {
    use std::sync::atomic::Ordering;
    let core_missing = CORE_FONTS_MISSING.load(Ordering::Acquire);
    let deferred_registered = DEFERRED_FONTS_REGISTERED.load(Ordering::Acquire);
    if !core_missing && deferred_registered {
        return;
    }
    if FONT_LOAD_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        FONT_LOAD_QUEUED.store(true, Ordering::Release);
        return;
    }
    let text_system = cx.text_system().clone();
    let retry_handle = handle.clone();
    cx.spawn(async move |cx| {
        let batch = cx
            .background_executor()
            .spawn(async move {
                fonts::resolve_background_font_batch(
                    core_missing,
                    deferred_registered,
                    || {
                        fonts::load_cached_core_paths()
                            .or_else(|| fetch_font_paths(handle.as_ref(), true))
                    },
                    || {
                        fonts::load_cached_deferred_paths()
                            .or_else(|| fetch_font_paths(handle.as_ref(), false))
                    },
                )
            })
            .await;
        if let Some(batch) = batch {
            match text_system.add_font_files(batch.paths) {
                Ok(()) => {
                    if batch.includes_core {
                        CORE_FONTS_MISSING.store(false, Ordering::Release);
                    }
                    if batch.includes_deferred {
                        DEFERRED_FONTS_REGISTERED.store(true, Ordering::Release);
                    }
                    cx.update(|cx| cx.refresh_windows());
                }
                Err(error) => {
                    tracing::warn!(%error, "background display fonts could not be registered");
                }
            }
        }
        FONT_LOAD_IN_FLIGHT.store(false, Ordering::Release);
        if FONT_LOAD_QUEUED.swap(false, Ordering::AcqRel)
            && (CORE_FONTS_MISSING.load(Ordering::Acquire)
                || !DEFERRED_FONTS_REGISTERED.load(Ordering::Acquire))
        {
            cx.update(|cx| spawn_background_font_load(cx, retry_handle));
        }
    })
    .detach();
}

/// Retries loading missing `gg sans` fonts in the background after an offline/slow startup once connectivity returns.
pub(crate) fn retry_missing_core_fonts(cx: &mut App) {
    use std::sync::atomic::Ordering;
    if !CORE_FONTS_MISSING.load(Ordering::Acquire)
        && DEFERRED_FONTS_REGISTERED.load(Ordering::Acquire)
    {
        return;
    }
    spawn_background_font_load(cx, None);
}

/// How long the app may take to go once it quits. A device driver or a file on a sleeping disk can hold the last
/// steps up without end, and a setup that waits for the app to go gives it 10 s.
#[cfg(windows)]
const QUIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(7);

/// Ends the process when it is still there [`QUIT_LIMIT`] after quitting began. Everything is saved by then.
#[cfg(windows)]
fn limit_the_quit() {
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    let _ = std::thread::Builder::new()
        .name("quit-limit".to_owned())
        .spawn(|| {
            std::thread::sleep(QUIT_LIMIT);
            tracing::warn!("quitting takes too long; the process ends now");
            logging::drain();
            unsafe {
                let _ = TerminateProcess(GetCurrentProcess(), 0);
            }
        });
}

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--check-macos-bundle")
    {
        return macos_bundle_check::run();
    }
    let ended = run();
    logging::drain();
    match ended {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            report_fatal(&error);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
gpui::actions!(
    gravecord,
    [
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        OpenSettings,
        CheckUpdates,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        ToggleFullScreen,
        MinimizeWindow,
        ZoomWindow,
        CloseTab,
        CloseWindow,
    ]
);

#[cfg(target_os = "macos")]
fn close_native_window(active: gpui::AnyWindowHandle, cx: &mut App) {
    // GPUI takes the active window out of its lookup table during action dispatch.
    cx.defer(move |cx| {
        let Ok(Some(native)) = active.update(cx, |_, window, _| {
            notifications::macos::native_window(window)
        }) else {
            return;
        };
        // performClose calls GPUI's should-close handler, which needs to borrow the app again.
        cx.foreground_executor()
            .spawn(async move { native.performClose(None) })
            .detach();
    });
}

#[cfg(target_os = "macos")]
fn mac_app_menu(
    cx: &mut App,
    main_window: std::rc::Rc<std::cell::Cell<Option<gpui::WindowHandle<shell::Shell>>>>,
) {
    use gpui::{KeyBinding, Menu, MenuItem, OsAction};

    let close_main = main_window.clone();
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(move |_: &OpenSettings, cx| {
        let Some(window) = main_window.get() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = window.update(cx, |shell, window, cx| {
                notifications::restore_window(window);
                shell.open_settings(cx);
            });
        });
    });
    cx.on_action(|_: &CheckUpdates, _| {
        updater::request_check();
    });
    cx.on_action(|_: &ToggleFullScreen, cx| {
        let Some(active) = cx.active_window() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = active.update(cx, |_, window, _| window.toggle_fullscreen());
        });
    });
    cx.on_action(|_: &MinimizeWindow, cx| {
        let Some(active) = cx.active_window() else {
            return;
        };
        cx.defer(move |cx| {
            let _ = active.update(cx, |_, window, _| window.minimize_window());
        });
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        let Some(active) = cx.active_window() else {
            return;
        };
        cx.defer(move |cx| {
            let Ok(Some(native)) = active.update(cx, |_, window, _| {
                notifications::macos::native_window(window)
            }) else {
                return;
            };
            cx.foreground_executor()
                .spawn(async move { native.performZoom(None) })
                .detach();
        });
    });
    cx.on_action(move |_: &CloseTab, cx| {
        let Some(active) = cx.active_window() else {
            return;
        };
        let main = close_main.get();
        cx.defer(move |cx| {
            // `close_active_tab` returns true both when it closed a tab and when an open modal
            // or settings layer consumes Cmd+W so it never closes/quits the window underneath.
            if let Some(main) = main
                && gpui::AnyWindowHandle::from(main).window_id() == active.window_id()
                && main
                    .update(cx, |shell, _, cx| shell.close_active_tab(cx))
                    .unwrap_or(false)
            {
                return;
            }
            let Ok(Some(native)) = active.update(cx, |_, window, _| {
                notifications::macos::native_window(window)
            }) else {
                return;
            };
            cx.foreground_executor()
                .spawn(async move { native.performClose(None) })
                .detach();
        });
    });
    cx.on_action(|_: &CloseWindow, cx| {
        let Some(active) = cx.active_window() else {
            return;
        };
        close_native_window(active, cx);
    });
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        // Standard Edit shortcuts stay unhandled as GPUI actions so GPUI views handle them via
        // key-down while native NSOpenPanel / NSSavePanel dialogs route them through First Responder.
        KeyBinding::new("cmd-z", Undo, None),
        KeyBinding::new("cmd-shift-z", Redo, None),
        KeyBinding::new("cmd-x", Cut, None),
        KeyBinding::new("cmd-c", Copy, None),
        KeyBinding::new("cmd-v", Paste, None),
        KeyBinding::new("cmd-a", SelectAll, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
    ]);
    cx.set_menus([
        Menu::new(crate::branding::PRODUCT_NAME).items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Check for Updates…", CheckUpdates),
            MenuItem::separator(),
            MenuItem::action(
                format!("Hide {}", crate::branding::PRODUCT_NAME),
                Hide,
            ),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action(
                format!("Quit {}", crate::branding::PRODUCT_NAME),
                Quit,
            ),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([MenuItem::action("Toggle Full Screen", ToggleFullScreen)]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", MinimizeWindow),
            MenuItem::action("Zoom", ZoomWindow),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]);
}

static EXIT_TEARDOWN_DONE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn run_once(done: &std::sync::atomic::AtomicBool, work: impl FnOnce()) {
    if !done.swap(true, std::sync::atomic::Ordering::AcqRel) {
        work();
    }
}

/// Idempotent exit teardown: runs from `cx.on_app_quit` (essential on macOS where
/// `[NSApplication terminate:]` never returns from `app.run`) and again after `app.run` returns on
/// Windows/Linux.
fn finish_exit_teardown(instance: &RefCell<Option<instance::Instance>>) {
    run_once(&EXIT_TEARDOWN_DONE, || {
        // Release the claim before media teardown, which can wait for a device driver.
        drop(instance.borrow_mut().take());
        // Ensure any debounced settings writes hit storage.json before exit.
        storage::flush();
        plugins::flush_files();
        // The latency report of the last stretch, when it is logged.
        latency::flush();
        // The window closed: whatever Global Attenuation lowered goes back, and the call's recordings are written.
        dc_voice::shutdown();
        // A call still open leaves with the gateway's close.
        net::close_gateway_at_exit();
        #[cfg(target_os = "macos")]
        logging::drain();
    });
}

fn run() -> Result<()> {
    // GPUI reads this when its renderer starts. Set it before spawning any threads.
    if std::env::var_os("GRAVECORD_TEXT_GAMMA").is_none() {
        unsafe { std::env::set_var("GRAVECORD_TEXT_GAMMA", TEXT_GAMMA) };
    }
    #[cfg(target_os = "linux")]
    {
        mem_report::count_heap();
        // The AppImage starts the program through its own loader, whose name the kernel then gives the process and
        // task managers list. Only the main thread's name counts for that.
        unsafe { libc::prctl(libc::PR_SET_NAME, c"gravecord".as_ptr()) };
    }
    start_trace::init();
    latency::init();
    heap_trim::start();
    dc_proto::replay::set_stage_hook(start_trace::mark_ago);
    #[cfg(feature = "capture")]
    replay_switches();
    // The en-US strings, which every frame reads and which take about 40 ms to decompress and parse, load on their own
    // thread while the window opens, not on the UI thread inside the first frame. The patterns that every page of
    // messages is searched with follow them.
    let _ = std::thread::Builder::new()
        .name("preload".to_owned())
        .spawn(|| {
            dc_intl::preload();
            start_trace::mark("intl_loaded");
            dc_state::coded_links::prepare();
        });
    inert::init();
    pictures::init();
    #[cfg(feature = "capture")]
    perf::start_heap_profile();
    #[cfg(feature = "capture")]
    perf::checkpoint("main");
    // The installer's call: register `discord://` for this executable and exit. A capture run never does.
    if std::env::args().any(|arg| arg == deep_link::ARG_REGISTER) {
        if !storage::is_capture_run() {
            deep_link::register_protocol()
                .context("the discord:// protocol could not be registered")?;
        }
        return Ok(());
    }
    // A copy started by Reload waits for the old one to release the single instance.
    relaunch::wait_for_predecessor();
    // If an in-place update installer is already running (e.g. the user End-Tasked gravecord mid-update
    // and relaunched right away), surface its live progress splash instead of locking files or exiting blindly.
    if updater::wake_running_setup_for_current_exe() {
        return Ok(());
    }
    let (mut instance, instance_error) = match instance::claim() {
        Ok(instance::Launch::Forwarded) => return Ok(()),
        Ok(instance::Launch::Unresponsive) => {
            intl::speak();
            native_message(
                crate::branding::PRODUCT_NAME,
                dc_intl::tr("gravecord is already running but is not responding. Wait a moment and start it again."),
            );
            return Ok(());
        }
        Ok(instance::Launch::Primary(instance)) => (instance, None),
        Err(error) => (None, Some(error)),
    };
    let acknowledger = instance.as_ref().map(instance::Instance::acknowledger);
    let restore_requests = instance
        .as_mut()
        .and_then(instance::Instance::take_requests);
    ui::emoji_sets::load();
    // Start checking cached core font paths immediately so filesystem stat overlaps with startup and GPUI init.
    let font_read_task = std::thread::Builder::new()
        .name("fonts-read".to_owned())
        .spawn(|| {
            if cfg!(feature = "capture") {
                fonts::load_cached_paths()
            } else {
                fonts::load_cached_core_paths()
            }
        })
        .ok();
    record_panics();
    record_log();
    // A tester build always keeps a log for bug reports (Settings > Gravecord > Report a bug), other builds when it is switched on
    // there; a capture run never writes one.
    if !storage::is_capture_run()
        && logging::keep_log()
        && let Some(dir) = storage::data_dir()
    {
        logging::start_tester_file(&dir.join("logs"));
        tracing::info!(version = %updater::current_version(), "tester build");
    }
    if !storage::is_capture_run()
        && let Some(dir) = storage::data_dir()
    {
        dc_http::chromium::keep_tls_profile_in(dir.join("tls_profile.json"));
        themes::init();
    }
    intl::preload();
    if let Some(error) = instance_error {
        tracing::warn!(%error, "single-instance claim unavailable");
    }
    // The launch's arguments, with those of the start that installed this version when an update just did: the setup
    // starts the new version plainly, so the old one left them (`updater::launch::Carried`).
    let primary = instance.is_some();
    let carry = updater::launch::Carried::from_args(std::env::args())
        .merged(updater::launch::carried_at_start(primary));
    // An update is installed before the main window opens (`updater::launch`): a setup an earlier session staged at
    // once, else one the feed offers within the check's deadline, asked while the start goes on below. The setup
    // starts the new version.
    #[cfg(feature = "capture")]
    let (launch, scripted_handover) = match updater::launch::scripted() {
        Some(scripted) => {
            let is_handover = matches!(scripted, updater::launch::Start::Installed);
            (scripted, is_handover)
        }
        None => (
            updater::launch::begin(primary, carry.clone()),
            false,
        ),
    };
    #[cfg(not(feature = "capture"))]
    let (launch, scripted_handover) = (
        updater::launch::begin(primary, carry.clone()),
        false,
    );
    // A staged setup launched during a minimized autostart needs no splash: exit right away to release locks.
    // Interactive launches keep the update splash visible until `dc-setup`'s own splash opens and sends WM_CLOSE.
    let handing_over = matches!(launch, updater::launch::Start::Installed);
    if handing_over && carry.minimized && !scripted_handover {
        drop(instance);
        storage::flush();
        return Ok(());
    }
    if storage::is_capture_run() {
        tracing::info!("single instance (capture no-op)");
        // A capture run plays voice messages without a speaker: nothing is audible.
        dc_voice::voice_player::set_silent(true);
    }
    notifications::configure_process();
    let assets_root = find_assets().context(format!(
        "The program files are incomplete: the app/assets folder was not found. Reinstall {}.",
        crate::branding::PRODUCT_NAME
    ))?;
    let capture = capture_args();

    #[cfg(feature = "capture")]
    perf::checkpoint("pre_runtime");
    let start = initial_start();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        // A panic.log entry names the thread: this one is the network's (gateway, REST, CDN). tokio panics on any I/O
        // driver poll error but an interrupt (`runtime/io/driver.rs`); the one seen, OS error 1450 (no system
        // resources) under a machine-wide shortage, is outside this process: handles, threads and sockets stay flat
        // over a replayed soak and a half hour of the live client. In a release build that panic ends one worker.
        .thread_name("gravecord-net")
        .build()?;
    // With a stored login the network starts now, beside the fonts and the window: the gateway's connection, its
    // READY and the open channel's page do not wait for the first frame.
    let session = match &start {
        shell::Start::Token(token) if !handing_over => {
            Some(net::Session::start(runtime.handle(), token.clone()))
        }
        _ => None,
    };
    let cache_task = match &start {
        shell::Start::Token(token) if !handing_over => {
            let account = ui::start_cache::token_account(token.expose());
            let requests = session.as_ref().map(|session| session.requests.clone());
            Some(std::thread::spawn(move || {
                // The page of the channel the app opens on is asked for as soon as that channel is known: the
                // one the cache kept (it is the place last shown), else the saved place's.
                ui::start_cache::load(account, |kept| {
                    let channel = kept.or_else(ui::start_cache::saved_channel);
                    if let (Some(channel), Some(requests)) = (channel, requests) {
                        let _ = requests.send(net::Request::PrefetchMessages { channel });
                    }
                })
            }))
        }
        _ => None,
    };
    let handle = runtime.handle().clone();
    // The Run value's arguments (`--start-minimized`, `--start-inactive`). Minimized only means anything with a signed
    // in session: the tray icon that brings the window back exists from then on, and the login screen has none.
    let flags = autostart::LaunchFlags {
        minimized: carry.minimized,
        inactive: carry.inactive,
    };
    let launch_link = carry.link;
    let hidden = flags.minimized
        && tray::AVAILABLE
        && !storage::is_capture_run()
        && matches!(start, shell::Start::Token(_));

    // The memory before any window or graphics device exists, so the report can tell what they add.
    if let Some(path) = mem_report::requested_path() {
        mem_report::write(&path, &[], false, "before the window");
    }
    #[cfg(windows)]
    gpui_platform::set_end_session_flush(|| {
        storage::flush();
        plugins::flush_files();
        latency::flush();
    });
    icon_pack::warm();
    let app = application();
    #[cfg(target_os = "macos")]
    let mut mac_urls = deep_link::setup_macos(&app);
    #[cfg(target_os = "macos")]
    let mac_main_window = {
        let window = std::rc::Rc::new(std::cell::Cell::new(
            None::<gpui::WindowHandle<shell::Shell>>,
        ));
        let reopened = window.clone();
        app.on_reopen(move |cx| {
            if let Some(window) = reopened.get() {
                let _ = window.update(cx, |_, window, _| {
                    notifications::restore_window_if_hidden(window)
                });
            }
        });
        window
    };
    let instance = Rc::new(RefCell::new(instance));
    let quit_instance = instance.clone();
    app.with_assets(Assets { root: assets_root })
        .run(move |cx: &mut App| {
            slow_turns::start();
            let _start = gpui::turns::turn("start of the program", gpui::turns::Detail::None);
            // Register top-level exit teardown inside `on_app_quit`'s async future so it runs
            // after `Root`'s synchronous quit/release work (drafts, clips, audio sync) and still
            // executes on macOS where `[NSApplication terminate:]` exits without returning from
            // `app.run(...)`.
            cx.on_app_quit(move |_| {
                let quit_instance = quit_instance.clone();
                async move {
                    finish_exit_teardown(&quit_instance);
                }
            })
            .detach();
            #[cfg(target_os = "macos")]
            {
                mac_app_menu(cx, mac_main_window.clone());
                cx.on_keyboard_layout_change(|_| dc_hotkey::refresh_keyboard_layout())
                    .detach();
            }
            // Chromium draws this UI with grayscale antialiasing.
            cx.set_text_rendering_mode(TextRenderingMode::Grayscale);
            // gpui's hide on typing is process-wide: it calls `SetCursor(NULL)` and every window of the process answers
            // `WM_SETCURSOR` with no cursor until one of them sees the mouse move again. The pointer is never hidden here
            // for typing or a keyboard shortcut.
            cx.set_cursor_hide_mode(gpui::CursorHideMode::Never);
            // Keeps the decoded pictures within their budget (`ui/image_cache.rs`).
            ui::image_cache::start(cx);
            #[cfg(windows)]
            if !storage::is_capture_run() {
                cx.on_app_quit(|_| {
                    crash::leaving();
                    limit_the_quit();
                    async {}
                })
                .detach();
            }
            // Core faces (`gg sans` and `gg mono`) finish reading and register beside window creation and shell build,
            // and are joined before the initial paint so the first frame always shapes with the real faces.
            let text_system = cx.text_system().clone();
            let font_handle = handle.clone();
            let fonts_added = std::thread::spawn(move || -> Result<()> {
                let cached = font_read_task
                    .and_then(|task| task.join().ok())
                    .flatten()
                    .or_else(|| {
                        if cfg!(feature = "capture") {
                            fonts::load_cached_paths()
                        } else {
                            fonts::load_cached_core_paths()
                        }
                    });
                let paths = match cached {
                    Some(paths) => paths,
                    None => {
                        // The fonts are public files: no login is needed (or known) yet.
                        // Cap the wait so an offline first start shows the window cleanly instead of hanging.
                        let font_client = dc_http::Client::new(Token::new(""), Identity::new())?;
                        let fetch = async {
                            if cfg!(feature = "capture") {
                                fonts::load_all_paths(&font_client).await
                            } else {
                                fonts::load_core_paths(&font_client).await
                            }
                        };
                        block_on_within(&font_handle, CORE_FONT_TIMEOUT, fetch)
                            .context("timed out fetching core fonts")??
                    }
                };
                start_trace::mark("fonts_read");
                #[cfg(feature = "capture")]
                perf::mark(&perf::FONTS_MS);
                #[cfg(feature = "capture")]
                perf::checkpoint("fonts_read");
                text_system
                    .add_font_files(paths)
                    .context("gg sans must load")?;
                #[cfg(feature = "capture")]
                perf::checkpoint("fonts_added");
                Ok(())
            });
            // A normal start never shows the splash: only an update that is here or offered does.
            let (update, answer_limit) = match launch {
                updater::launch::Start::Updating { progress } => (Some(progress), None),
                updater::launch::Start::Checking { progress, limit } => {
                    (Some(progress), Some(limit))
                }
                updater::launch::Start::Installed => {
                    (Some(updater::launch::Progress::handed_over()), None)
                }
                updater::launch::Start::Normal => (None, None),
            };
            start_trace::mark("launch_check_decided");
            // The session started beside the check stays connected behind the splash and goes to the main window when
            // it opens: one gateway session either way. Quitting for the setup stops it first.
            let kept_session = Rc::new(RefCell::new(session));
            // The first window to paint joins the fonts: the splash of a launch update, else the main window.
            let fonts_added = Rc::new(RefCell::new(Some(fonts_added)));
            // A later launch restores whichever window is up: the splash while an update runs, the main window after.
            let restore_target: RestoreTarget = Rc::default();
            if let Some(requests) = restore_requests {
                serve_restore_requests(requests, restore_target.clone(), acknowledger, cx);
            }
            // Capture builds only: `--update-splash <state>` shows the launch update's splash in one state, for the
            // parity capture; nothing is checked or downloaded.
            #[cfg(feature = "capture")]
            if let Some(status) = ui::update_splash::preview_status(std::env::args()) {
                ui::update_splash::preview(
                    cx,
                    status,
                    capture.map(|capture| (capture.path, capture.settle_ms)),
                    &fonts_added,
                );
                return;
            }
            let main_fonts = fonts_added.clone();
            let main_target = restore_target.clone();
            let main_session = kept_session.clone();
            let open_main = move |cx: &mut App| {
                let session = main_session.borrow_mut().take();
                let deferred_handle = handle.clone();
                // Where the window was when it closed, when kept; else 1280 by 720, centred.
                let min_size = size(px(940.), px(500.));
                let (window_bounds, display_id) = window_state::bounds(
                    Bounds::centered(None, size(px(1280.), px(720.)), cx),
                    min_size,
                    cx,
                );
                let bounds = window_bounds.get_bounds();
                let step = |name| gpui::turns::step(name, gpui::turns::Detail::None);
                let opening = step("main window opened");
                let making = step("window made");
                let window = cx
                    .open_window(
                        WindowOptions {
                            window_bounds: Some(window_bounds),
                            display_id,
                            window_min_size: Some(min_size),
                            titlebar: Some(TitlebarOptions {
                                title: Some(
                                    crate::ui::plugin_hooks::title::window_base_title(
                                        crate::branding::PRODUCT_NAME,
                                    )
                                    .into(),
                                ),
                                appears_transparent: true,
                                ..Default::default()
                            }),
                            // No window and no flash when started to the tray; no focus theft when started by Windows.
                            // On Wayland `show: false` starts the toplevel unmapped until activated; X11 ignores it
                            // and falls back to minimizing below.
                            show: !hidden,
                            focus: !hidden && !flags.inactive,
                            // An unfocused window still scrolls under the pointer and plays what is on screen: its frames
                            // come at the monitor's rate, as a focused one's do, not at gpui's 30 Hz for background
                            // windows. It draws nothing while nothing changes either way.
                            inactive_frame_interval: None,
                            // Wayland matches the window to gravecord.desktop by it, the name dc_hotkey gives the portal.
                            app_id: Some("gravecord".into()),
                            window_decorations: Some(window_frame::wanted()),
                            ..Default::default()
                        },
                        move |window, cx| {
                            drop(making);
                            #[cfg(windows)]
                            editor::install_ime_input(window);
                            #[cfg(target_os = "macos")]
                            window
                                .observe_window_appearance(|_, cx| {
                                    cx.refresh_windows();
                                })
                                .detach();
                            notifications::observe_window(window);
                            start_trace::mark("window_created");
                            let waiting = step("start cache waited for");
                            let cached = cache_task.and_then(|task| task.join().ok()).flatten();
                            drop(waiting);
                            start_trace::mark("cache_joined");
                            let building = step("main view built");
                            let shell = cx.new(|cx| {
                                shell::Shell::new(
                                    handle, start, cached, session, hidden, window, cx,
                                )
                            });
                            drop(building);
                            // Ensure core fonts are registered before GPUI's initial paint runs.
                            let waiting = step("fonts waited for");
                            join_fonts(&main_fonts);
                            drop(waiting);
                            start_trace::mark("fonts_added");
                            shell
                        },
                    )
                    .expect("the window must open");
                drop(opening);
                #[cfg(target_os = "macos")]
                mac_main_window.set(Some(window));
                {
                    let main_window = window.window_id();
                    cx.on_window_closed(move |cx, closed| {
                        ui::image_cache::window_closed(closed.as_u64(), cx);
                        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
                        // The desktop main-window close handler quits even when popouts remain.
                        // Close-to-tray intercepts the native close before the window is removed.
                        if closed == main_window {
                            storage::flush();
                            cx.quit();
                        }
                        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
                        let _ = main_window;
                    })
                    .detach();
                }
                start_trace::mark("shell_built");
                // The setup that started this version keeps its window up until this one shows.
                let _ = window.update(cx, |_, window, _| {
                    window.on_next_frame(|_, _| updater::tell_setup_drawn());
                });
                #[cfg(feature = "capture")]
                perf::mark(&perf::WINDOW_MS);
                #[cfg(feature = "capture")]
                perf::checkpoint("window");
                // Register secondary faces (italic, 800, mono, display) off the startup critical path and re-shape windows,
                // ensuring core upright faces are always registered first if startup timed out or was offline.
                #[cfg(not(feature = "capture"))]
                spawn_background_font_load(cx, Some(deferred_handle));
                #[cfg(feature = "capture")]
                let _ = deferred_handle;
                // Run-key refresh runs off the startup critical path.
                let _ = std::thread::Builder::new()
                    .name("post-start".to_owned())
                    .spawn(|| {
                        #[cfg(windows)]
                        program_pages::read_ahead(memory_pressure::now());
                        autostart::refresh_at_launch();
                        media_file::sweep();
                    });
                // Capture runs only: `GRAVECORD_START_FRAMES=<folder>` saves the window at fixed moments after the
                // process started (`start-<ms>.png`), to see what the first seconds show.
                #[cfg(feature = "capture")]
                if let Some(folder) = std::env::var_os("GRAVECORD_START_FRAMES").map(PathBuf::from) {
                    cx.spawn(async move |cx| {
                        for at in [0u64, 100, 250, 500, 1000, 1500, 2000, 3000] {
                            let now = start_trace::now_ms();
                            if at > now {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(at - now))
                                    .await;
                            }
                            let taken = start_trace::now_ms();
                            cx.update(|cx| {
                                write_capture(
                                    cx,
                                    window.into(),
                                    &folder.join(format!("start-{at}.png")),
                                )
                            });
                            tracing::debug!(target: "gravecord::start", at, taken, "start frame");
                        }
                    })
                    .detach();
                }
                let shell = window.entity(cx).expect("the shell exists");
                // A health line every minute and a stall watchdog, into the log (`ui/render_health.rs`).
                #[cfg(windows)]
                ui::render_health::start(window.into(), cx);
                if hidden && cfg!(target_os = "linux") {
                    let _ = window.update(cx, |_, window, _| window.hide_window());
                } else if hidden {
                    let _ = window.update(cx, |_, window, _| autostart::place_hidden(window, bounds));
                } else if !flags.inactive {
                    cx.activate(true);
                }

                // A second launch can leave a link while the splash or the installer is taking over.
                if !storage::is_capture_run() {
                    let pending = primary
                        .then(storage::data_dir)
                        .flatten()
                        .and_then(|dir| deep_link::take_pending(&dir));
                    if let Some(url) = pending.or(launch_link) {
                        let target = shell.clone();
                        cx.spawn(async move |cx| open_link_when_ready(target, url, cx).await)
                            .detach();
                    }
                }
                #[cfg(target_os = "macos")]
                if !storage::is_capture_run() {
                    let target = shell.clone();
                    cx.spawn(async move |cx| {
                        while let Some(url) = mac_urls.recv().await {
                            if ui::mac_update_in_progress()
                                && let Some(dir) = storage::data_dir()
                                && deep_link::write_pending(&dir, &url).is_ok()
                            {
                                continue;
                            }
                            if window
                                .update(cx, |_, window, _| notifications::restore_window(window))
                                .is_err()
                            {
                                break;
                            }
                            let target = target.clone();
                            cx.spawn(async move |cx| open_link_when_ready(target, url, cx).await)
                                .detach();
                        }
                    })
                    .detach();
                }
                *main_target.borrow_mut() = Some((window.into(), Some(shell.clone())));

                if let Some(capture) = capture {
                    cx.spawn(async move |cx| {
                        loop {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(100))
                                .await;
                            if shell.read_with(cx, |shell, cx| shell.ready(cx)) {
                                break;
                            }
                        }
                        // The harness drives the main view; a login capture has none.
                        #[cfg(feature = "capture")]
                        let root = shell.read_with(cx, |shell, _| shell.root());
                        #[cfg(feature = "capture")]
                        if let Some(text) = &capture.send {
                            let script = format!("click 700 683; type {text}; key enter");
                            let log = capture.path.with_extension("log");
                            if let Some(root) = root.clone() {
                                harness::run(&script, window.into(), root, log, cx).await;
                            }
                        }
                        #[cfg(feature = "capture")]
                        if let Some(script) = &capture.script {
                            let log = capture.path.with_extension("log");
                            if let Some(root) = root.clone() {
                                harness::run(script, window.into(), root, log, cx).await;
                            } else {
                                harness::run_window_steps(script, window.into(), log, cx).await;
                            }
                        }
                        #[cfg(feature = "capture")]
                        if let Some(follow) = &capture.follow {
                            let log = capture.path.with_extension("log");
                            let mut done = 0;
                            'follow: loop {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(300))
                                    .await;
                                let text = std::fs::read_to_string(follow).unwrap_or_default();
                                let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                                for line in lines.iter().skip(done) {
                                    done += 1;
                                    let line = line.trim();
                                    if line == "quit" {
                                        break 'follow;
                                    }
                                    if let Some(shot) = line.strip_prefix("shot ") {
                                        let shot = PathBuf::from(shot.trim());
                                        cx.update(|cx| write_capture(cx, window.into(), &shot));
                                        continue;
                                    }
                                    if let Some(root) = root.clone() {
                                        harness::run(line, window.into(), root, log.clone(), cx).await;
                                    }
                                }
                            }
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(capture.settle_ms))
                            .await;
                        cx.update(|cx| {
                            write_capture(cx, window.into(), &capture.path);
                            gpui::INERT.store(false, std::sync::atomic::Ordering::Relaxed);
                            cx.quit();
                        });
                    })
                    .detach();
                }
            };
            let Some(progress) = update else {
                open_main(cx);
                return;
            };
            let quit: ui::update_splash::Quit = Rc::new(move |cx: &mut App| {
                tracing::info!("launch update: exiting process for setup");
                if let Some(session) = kept_session.borrow_mut().take() {
                    session.task.abort();
                }
                cx.quit();
            });
            if let Some(limit) = answer_limit {
                ui::update_splash::run_when_offered(
                    cx,
                    progress,
                    limit,
                    !hidden,
                    !hidden && !flags.inactive,
                    fonts_added.clone(),
                    restore_target,
                    Box::new(open_main),
                    quit,
                );
                return;
            }
            ui::update_splash::run_with_focus(
                cx,
                progress,
                !hidden,
                !hidden && !flags.inactive,
                &fonts_added,
                restore_target,
                Box::new(open_main),
                quit,
            );
        });
    finish_exit_teardown(&instance);
    // Dropping the runtime would wait for whatever its blocking threads read or look up.
    runtime.shutdown_background();
    Ok(())
}

#[cfg(feature = "capture")]
fn write_capture(cx: &mut App, window: gpui::AnyWindowHandle, path: &Path) {
    let result = window.update(cx, |_, window, cx| {
        parity::clear();
        harness::overflow::beside_shot(path, window, cx, |window, cx| {
            ui::regions::prepare_hand_draw(window, cx);
            window.draw(cx).clear(cx);
        });
        parity::write(&path.with_extension("layout.json"));
        parity::write_scene(&path.with_extension("scene.json"), window);
        window.render_to_image()
    });
    match result {
        Ok(Ok(image)) => {
            if let Err(error) = save_frame(&image, path) {
                eprintln!("{error}");
            }
        }
        Ok(Err(error)) => eprintln!("capture failed: {error}"),
        Err(error) => eprintln!("capture failed: {error}"),
    }
}

#[cfg(not(feature = "capture"))]
fn write_capture(_: &mut App, _: gpui::AnyWindowHandle, _: &Path) {
    eprintln!("this build has no capture support, rebuild with --features capture");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_fetch_from_a_plain_thread_needs_no_reactor_of_its_own() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        let (done, gave_up) = std::thread::spawn(move || {
            let done = block_on_within(&handle, std::time::Duration::from_secs(5), async { 7 });
            let gave_up = block_on_within(
                &handle,
                std::time::Duration::from_millis(20),
                std::future::pending::<()>(),
            );
            (done, gave_up)
        })
        .join()
        .expect("the font loader thread must not panic");
        assert_eq!(done.ok(), Some(7));
        assert!(gave_up.is_err());
    }

    #[test]
    fn a_panic_entry_says_when_where_and_which_build() {
        let entry = std::thread::Builder::new()
            .name("gravecord-net".to_owned())
            .spawn(|| panic_entry("panicked at x.rs:1:1:\nboom", "   0: frame"))
            .unwrap()
            .join()
            .unwrap();
        let first = entry.lines().next().unwrap();
        assert!(first.starts_with("=== 20"), "{first}");
        assert!(first.contains(" thread gravecord-net build "), "{first}");
        assert!(
            first.ends_with(&format!(" commit {}", crate::provenance::short())),
            "{first}"
        );
        assert!(entry.contains("\npanicked at x.rs:1:1:\nboom\n   0: frame\n"));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gc-main-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn app_bundle_loads_its_own_resources() {
        let base = scratch("bundle");
        let contents = base.join("gravecord.app/Contents");
        let resources = contents.join("Resources/app/assets");
        let executable = contents.join("MacOS/gravecord");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::create_dir_all(base.join("app/assets")).unwrap();
        assert_eq!(assets_in(Some(&executable), None, false), Some(resources));
        std::fs::remove_dir_all(contents.join("Resources")).unwrap();
        assert_eq!(assets_in(Some(&executable), Some(&base), true), None);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn assets_are_found_beside_the_exe_only_in_a_release_run() {
        let base = scratch("assets");
        // A stray folder far above the exe, and the real one beside it.
        std::fs::create_dir_all(base.join("app/assets")).unwrap();
        let installed = base.join("Programs/gravecord");
        std::fs::create_dir_all(&installed).unwrap();
        let exe = installed.join("gravecord.exe");
        assert_eq!(assets_in(Some(&exe), Some(&installed), false), None);
        assert_eq!(
            assets_in(Some(&exe), Some(&installed), true),
            Some(base.join("app/assets"))
        );
        std::fs::create_dir_all(installed.join("app/assets")).unwrap();
        assert_eq!(
            assets_in(Some(&exe), Some(&installed), false),
            Some(installed.join("app/assets"))
        );
        // A development run falls back to the working directory's ancestors, not the exe's.
        let build = base.join("target/debug");
        std::fs::create_dir_all(&build).unwrap();
        assert_eq!(
            assets_in(
                Some(&build.join("gravecord.exe")),
                Some(&base.join("target")),
                false
            ),
            None
        );
        assert_eq!(
            assets_in(
                Some(&build.join("gravecord.exe")),
                Some(&base.join("target")),
                true
            ),
            Some(base.join("app/assets"))
        );
        assert_eq!(assets_in(None, None, true), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fatal_error_is_logged_to_the_profile_and_names_the_problem() {
        let dir = scratch("fatal");
        let error = anyhow::anyhow!("disk gone").context("app/assets not found");
        let text = fatal_text(&error);
        assert!(
            text.contains("could not start") && text.contains("app/assets not found: disk gone")
        );
        append_log(&dir, &format!("fatal startup error: {error:#}\n"));
        append_log(&dir, "second");
        let log = std::fs::read_to_string(dir.join("panic.log")).unwrap();
        assert!(log.contains("fatal startup error: app/assets not found: disk gone"));
        assert!(log.trim_end().ends_with("second"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_teardown_guard_runs_once() {
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut count = 0;
        run_once(&done, || count += 1);
        run_once(&done, || count += 1);
        assert_eq!(count, 1);
    }
}
