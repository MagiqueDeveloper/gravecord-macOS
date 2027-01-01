//! Capture of a shared window that owns its whole monitor in exclusive fullscreen mode.
//!
//! Such a window presents straight to the display, so Windows Graphics Capture, `PrintWindow` and `BitBlt` only see
//! black. The official client stops graphics capture when `SHQueryUserNotificationState` reports
//! `QUNS_RUNNING_D3D_FULL_SCREEN` and duplicates the monitor for the window instead (`wumpus::sources::dxgi::window` in
//! `discord_voice.node`). A duplicated monitor shows whatever is on it, so the pictures are only used while
//! [`check`] holds: the window is in the foreground, covers the monitor, owns it exclusively and has nothing above it.
//! Each picture is checked again after it was taken, and the first failed check ends the duplication.
//!
//! Not every game that presents straight to the display is reported as `QUNS_RUNNING_D3D_FULL_SCREEN`: some only as
//! `QUNS_BUSY`, "a full-screen application is running", which a borderless window gets too. The monitor of such a window
//! is used when the current method hardly gets a picture of it (see [`ExclusiveWatch::record_rate`]).
//!
//! A clip recording is only seen by the one who made it and always shows a running game, so it asks for less: see
//! [`for_recording`].
#![allow(unsafe_code)]

use super::SourceId;
use super::black_frame::{FrameClass, SAMPLE_INTERVAL};
use super::duplication::Method;
use super::gdi::{self, ScreenRect, WindowIdentity};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow},
    System::Performance::QueryPerformanceCounter,
    UI::{
        Shell::{QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
        WindowsAndMessaging::{
            GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetTopWindow, GetWindow, GetWindowLongW,
            IsIconic, IsWindowVisible, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        },
    },
};

/// Reason string for switching to the duplicated monitor.
pub(crate) const ENTER_REASON: &str = "exclusive_fullscreen_black";

/// How often a window share looks for exclusive fullscreen.
const CHECK_INTERVAL: Duration = Duration::from_millis(100);
/// How long the window must own its monitor without a break before the monitor is duplicated. Covers the mode switch
/// and any desktop picture still on its way to the display.
const SETTLE: Duration = Duration::from_millis(500);
/// Black samples in a row, taken while the window owns its monitor, that show the current method cannot see it.
const BLACK_SAMPLES: u32 = 2;
/// The same for a recording with another window above the game: longer than a black loading screen, since the other
/// window may show in the monitor's pictures.
const BLACK_SAMPLES_COVERED: u32 = 10;
/// How many pictures of the duplicated monitor are looked at after each switch, for the log.
const MONITOR_SAMPLES: u32 = 3;
/// A game that owns its monitor presents all the time: a method that gets no more than [`FEW_PICTURES`] in this long
/// cannot see it. A silent method is started again every few seconds and gets one picture each time.
const RATE_WINDOW: Duration = Duration::from_secs(3);
const FEW_PICTURES: u32 = 3;
/// How long a new duplication may stay without a picture presented after it started.
const FIRST_PICTURE: Duration = Duration::from_secs(2);
/// A duplication that ends sooner than this counts as failed and delays the next one.
const SHORT_RUN: Duration = Duration::from_secs(2);
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// Windows looked at above the shared one before giving up on the Z-order.
const MAX_ABOVE: usize = 4096;

/// What sits above the shared window on its monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Above {
    Clear,
    Covered,
    /// Only by windows the mouse passes through, such as performance overlays. They are drawn over the game too.
    ClickThrough,
    /// The Z-order changed while it was read, or a window's position could not be read.
    Unknown,
}

/// The shared window as Windows describes it right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowState {
    pub same_window: bool,
    pub visible: bool,
    pub minimized: bool,
    pub cloaked: bool,
    pub capture_allowed: bool,
    pub see_through: bool,
    pub foreground: bool,
    pub rect: Option<ScreenRect>,
    /// The `HMONITOR` the window is on and its rectangle.
    pub monitor: Option<(usize, ScreenRect)>,
    pub shell: ShellState,
    pub above: Above,
}

/// What the shell says about the foreground application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellState {
    /// Direct3D exclusive fullscreen.
    Exclusive,
    /// Some fullscreen application, exclusive or not.
    Fullscreen,
    Other,
}

/// Why the monitor must not be shown for the shared window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocked {
    Gone,
    Hidden,
    Minimized,
    NotForeground,
    NotCovering,
    CaptureNotAllowed,
    SeeThrough,
    NotExclusive,
    Covered,
    ClickThroughAbove,
    UnknownAbove,
}

impl Blocked {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Gone => "window_gone",
            Self::Hidden => "window_hidden",
            Self::Minimized => "window_minimized",
            Self::NotForeground => "not_foreground",
            Self::NotCovering => "not_covering_monitor",
            Self::CaptureNotAllowed => "capture_not_allowed",
            Self::SeeThrough => "window_see_through",
            Self::NotExclusive => "not_exclusive",
            Self::Covered => "covered",
            Self::ClickThroughAbove => "covered_by_click_through_window",
            Self::UnknownAbove => "windows_above_unknown",
        }
    }

    /// Whether the window was a foreground window over its whole monitor, so the reason is worth a line in the log.
    fn fullscreen(self) -> bool {
        matches!(
            self,
            Self::CaptureNotAllowed
                | Self::SeeThrough
                | Self::NotExclusive
                | Self::Covered
                | Self::ClickThroughAbove
                | Self::UnknownAbove
        )
    }
}

/// The monitor a shared window currently owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owned {
    pub monitor: usize,
    pub rect: ScreenRect,
    /// The shell calls it exclusive ([`ShellState::Exclusive`]).
    pub exclusive: bool,
    /// Another window may show on it. Only in a recording ([`for_recording`]).
    pub covered: bool,
}

pub(crate) type Gate = Result<Owned, Blocked>;

/// Whether every pixel of the monitor belongs to the shared window. Anything unknown counts as no.
pub(crate) fn check(state: &WindowState) -> Gate {
    if !state.same_window {
        return Err(Blocked::Gone);
    }
    if !state.visible || state.cloaked {
        return Err(Blocked::Hidden);
    }
    if state.minimized {
        return Err(Blocked::Minimized);
    }
    if !state.foreground {
        return Err(Blocked::NotForeground);
    }
    let (Some(rect), Some((monitor, screen))) = (state.rect, state.monitor) else {
        return Err(Blocked::NotCovering);
    };
    if screen.is_empty()
        || rect.left > screen.left
        || rect.top > screen.top
        || rect.right < screen.right
        || rect.bottom < screen.bottom
    {
        return Err(Blocked::NotCovering);
    }
    if !state.capture_allowed {
        return Err(Blocked::CaptureNotAllowed);
    }
    if state.see_through {
        return Err(Blocked::SeeThrough);
    }
    if state.shell == ShellState::Other {
        return Err(Blocked::NotExclusive);
    }
    match state.above {
        Above::Clear => Ok(Owned {
            monitor,
            rect: screen,
            exclusive: state.shell == ShellState::Exclusive,
            covered: false,
        }),
        Above::Covered => Err(Blocked::Covered),
        Above::ClickThrough => Err(Blocked::ClickThroughAbove),
        Above::Unknown => Err(Blocked::UnknownAbove),
    }
}

/// [`check`]s the window of a recording. Nobody else sees the pictures, so overlays that the mouse passes through may
/// show, and what the shell says about the game or how its window was made does not matter. Nothing can be drawn over
/// exclusive fullscreen; over any other game a window above it is told in [`Owned::covered`].
pub(crate) fn for_recording(state: &WindowState) -> Gate {
    let covered = state.shell != ShellState::Exclusive
        && matches!(state.above, Above::Covered | Above::Unknown);
    let shell = match state.shell {
        ShellState::Other => ShellState::Fullscreen,
        shell => shell,
    };
    check(&WindowState {
        see_through: false,
        shell,
        above: Above::Clear,
        ..*state
    })
    .map(|owned| Owned { covered, ..owned })
}

/// Reads the window's state and [`check`]s it, for a `recording` with [`for_recording`].
pub(crate) fn window_gate(handle: u64, identity: WindowIdentity, recording: bool) -> Gate {
    #[cfg(test)]
    if let Some(gate) = simulated_gate(handle) {
        return gate;
    }
    if recording {
        for_recording(&read_window(handle, identity, true))
    } else {
        check(&read_window(handle, identity, false))
    }
}

/// `any_of_process`: when another window of the same process is in front, that one is described. A game may draw in a
/// second window.
fn read_window(handle: u64, identity: WindowIdentity, any_of_process: bool) -> WindowState {
    let shared = HWND(handle as usize as _);
    let same_window = gdi::window_matches_identity(gdi::window_identity(shared), identity);
    // SAFETY: plain query without arguments.
    let front = unsafe { GetForegroundWindow() };
    let hwnd = if any_of_process
        && front != shared
        && gdi::window_identity(front).is_some_and(|front| front.pid == identity.pid)
    {
        front
    } else {
        shared
    };
    // SAFETY: read-only queries on a handle that may have closed; a dead handle answers with failure values.
    let (visible, minimized, foreground, style, monitor) = unsafe {
        (
            IsWindowVisible(hwnd).as_bool(),
            IsIconic(hwnd).as_bool(),
            GetForegroundWindow() == hwnd,
            GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL),
        )
    };
    let monitor = gdi::monitor_rect(monitor).map(|rect| (monitor.0 as usize, rect));
    // The remaining questions cost more and only matter for the foreground window.
    let (shell, above) = match monitor {
        Some((_, screen)) if foreground => (shell_state(), above(hwnd, screen)),
        _ => (ShellState::Other, Above::Unknown),
    };
    WindowState {
        same_window,
        visible,
        minimized,
        cloaked: gdi::is_window_cloaked(hwnd),
        capture_allowed: gdi::window_display_affinity_allowed(hwnd),
        see_through: style & (WS_EX_LAYERED.0 | WS_EX_NOREDIRECTIONBITMAP.0) != 0,
        foreground,
        rect: gdi::window_extended_rect(hwnd),
        monitor,
        shell,
        above,
    }
}

/// How the shell sees the window while it is in front over its whole monitor; `None` when it is not.
pub(super) fn fullscreen(hwnd: HWND) -> Option<ShellState> {
    // SAFETY: read-only queries on a handle that may have closed.
    let (front, monitor) = unsafe {
        (
            GetForegroundWindow() == hwnd,
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL),
        )
    };
    let (rect, screen) = (gdi::window_extended_rect(hwnd)?, gdi::monitor_rect(monitor)?);
    let covers = rect.left <= screen.left
        && rect.top <= screen.top
        && rect.right >= screen.right
        && rect.bottom >= screen.bottom;
    (front && covers).then(shell_state)
}

fn shell_state() -> ShellState {
    // SAFETY: plain query without arguments.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(QUNS_RUNNING_D3D_FULL_SCREEN) => ShellState::Exclusive,
        Ok(QUNS_BUSY) => ShellState::Fullscreen,
        _ => ShellState::Other,
    }
}

/// Looks from the top of the Z-order down to `target` for visible windows on `screen`. Walking the order itself also
/// passes the shell's own windows (notifications, volume), and only counts once `target` was reached. A window that is
/// left out of captures, as the game overlay is meanwhile, cannot show in the pictures.
fn above(target: HWND, screen: ScreenRect) -> Above {
    let mut found = Above::Clear;
    // SAFETY: read-only Z-order and window queries; a handle that closed meanwhile ends the walk before `target`.
    unsafe {
        let mut next = GetTopWindow(None);
        for _ in 0..MAX_ABOVE {
            let Ok(hwnd) = next else {
                return Above::Unknown;
            };
            if hwnd == target {
                return found;
            }
            if IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && !gdi::is_window_cloaked(hwnd)
                && !gdi::window_excluded_from_capture(hwnd)
            {
                let Some(rect) = gdi::window_extended_rect(hwnd) else {
                    return Above::Unknown;
                };
                if rect.intersects(screen) {
                    let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                    if style & WS_EX_TRANSPARENT.0 == 0 && !own_overlay(hwnd, style) {
                        return Above::Covered;
                    }
                    found = Above::ClickThrough;
                }
            }
            next = GetWindow(hwnd, GW_HWNDNEXT);
        }
    }
    Above::Unknown
}

/// The game overlay of this program takes clicks while the pointer is over one of its buttons.
fn own_overlay(hwnd: HWND, style: u32) -> bool {
    let overlay = WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0;
    style & overlay == overlay
        && gdi::window_identity(hwnd).is_some_and(|identity| identity.pid == std::process::id())
}

/// The performance counter `DXGI_OUTDUPL_FRAME_INFO::LastPresentTime` is measured with.
pub(crate) fn present_clock() -> i64 {
    let mut now = 0;
    // SAFETY: the out-pointer refers to an initialized local.
    if unsafe { QueryPerformanceCounter(&raw mut now) }.is_ok() {
        now
    } else {
        i64::MAX
    }
}

/// One wait for a picture of the monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Nothing,
    /// A picture last presented at `presented` ([`present_clock`]; 0 when only the pointer moved), held until the next
    /// wait.
    Picture {
        presented: i64,
        size: (u32, u32),
    },
    Lost,
}

/// The duplicated monitor [`run`] reads.
pub(crate) trait Desk {
    /// Waits a few milliseconds at most.
    fn next(&mut self) -> Next;
    /// Hands the held picture to the share.
    fn deliver(&mut self);
}

/// Why a duplication ended by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Blocked(Blocked),
    /// The window moved to another monitor, or the monitor changed its mode.
    MonitorChanged,
    /// Windows took the duplication back, as it does on a mode switch or a change of the fullscreen application.
    Lost,
    NoPicture,
}

impl Why {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Blocked(blocked) => blocked.label(),
            Self::MonitorChanged => "monitor_changed",
            Self::Lost => "duplication_lost",
            Self::NoPicture => "no_picture",
        }
    }
}

/// Delivers pictures of the monitor `owned` until `stop` is set (`None`) or the window stops owning it.
///
/// A picture is only delivered between two passed checks, was presented after `started`, and has the size of the
/// monitor. Nothing is delivered after the first check that fails.
pub(crate) fn run(
    desk: &mut impl Desk,
    owned: Owned,
    started: i64,
    mut gate: impl FnMut() -> Gate,
    want: &(dyn Fn() -> bool + Send + Sync),
    stop: &AtomicBool,
) -> Option<Why> {
    let begun = Instant::now();
    let mut pictures = 0u64;
    let mut delivered = 0u64;
    let mut early = 0u64;
    let why = loop {
        if stop.load(Ordering::Acquire) {
            break None;
        }
        let next = desk.next();
        // The picture no longer changes, so this check covers everything it can show.
        match gate() {
            Ok(now) if now.covered && !owned.covered => {
                break Some(Why::Blocked(Blocked::Covered));
            }
            Ok(now) if (now.monitor, now.rect) == (owned.monitor, owned.rect) => {}
            Ok(_) => break Some(Why::MonitorChanged),
            Err(blocked) => break Some(Why::Blocked(blocked)),
        }
        match next {
            Next::Lost => break Some(Why::Lost),
            Next::Picture { size, .. } if size != (owned.rect.width(), owned.rect.height()) => {
                break Some(Why::MonitorChanged);
            }
            Next::Picture { presented, .. } if presented > started => {
                pictures += 1;
                if want() {
                    desk.deliver();
                    delivered += 1;
                }
            }
            Next::Picture { .. } => early += 1,
            Next::Nothing => {}
        }
        if pictures == 0 && begun.elapsed() >= FIRST_PICTURE {
            break Some(Why::NoPicture);
        }
    };
    tracing::info!(
        reason = why.map_or("stopped", Why::label),
        ran_ms = begun.elapsed().as_millis() as u64,
        pictures,
        delivered,
        skipped_old = early,
        "stopped duplicating the monitor of the fullscreen window"
    );
    why
}

/// A change of capture method asked for by [`ExclusiveWatch::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Switch {
    pub to: Method,
    /// Whether Windows Graphics Capture may run after the switch.
    pub graphics_capture: bool,
    pub reason: &'static str,
}

/// Decides when a window share moves to the duplicated monitor and back.
#[derive(Debug)]
pub(crate) struct ExclusiveWatch {
    enabled: bool,
    last_check: Option<Instant>,
    last_label: &'static str,
    owned_since: Option<Instant>,
    last_sample: Option<Instant>,
    black: u32,
    /// Since when `pictures` are counted, while the window owns its monitor.
    counted_since: Option<Instant>,
    pictures: u32,
    /// The method in use gets hardly any picture of the window.
    starved: bool,
    /// The window is a running game (see [`Self::set_game`]).
    game: bool,
    /// The method in use before could not see this window in exclusive fullscreen, so it is not asked again.
    confirmed: bool,
    /// Another window was above it at the last look ([`Owned::covered`]).
    covered: bool,
    /// The game stayed black for [`BLACK_SAMPLES_COVERED`] once, so it is no loading screen.
    stays_black: bool,
    /// The method to go back to.
    before: Method,
    /// When the monitor was last taken, while it is in use.
    entered: Option<Instant>,
    /// Pictures of the duplicated monitor looked at so far.
    monitor_samples: u32,
    retry: Duration,
    retry_at: Option<Instant>,
}

impl ExclusiveWatch {
    pub(crate) fn new(source: SourceId) -> Self {
        Self {
            enabled: matches!(source, SourceId::Window(_)),
            last_check: None,
            last_label: "",
            owned_since: None,
            last_sample: None,
            black: 0,
            counted_since: None,
            pictures: 0,
            starved: false,
            game: false,
            confirmed: false,
            covered: false,
            stays_black: false,
            before: Method::GraphicsCapture,
            entered: None,
            monitor_samples: 0,
            retry: RETRY_MIN,
            retry_at: None,
        }
    }

    /// Whether the window has owned its monitor for [`SETTLE`], as of the last look.
    pub(crate) fn settled(&self, now: Instant) -> bool {
        self.owned_since
            .is_some_and(|since| now.saturating_duration_since(since) >= SETTLE)
    }

    /// Whether a picture of the current method should be sampled at `now` to see if it is black.
    pub(crate) fn should_sample(&self, now: Instant) -> bool {
        let wanted = if self.entered.is_some() {
            self.monitor_samples < MONITOR_SAMPLES
        } else {
            !self.confirmed || self.covered
        };
        wanted
            && self.settled(now)
            && self
                .last_sample
                .is_none_or(|at| now.saturating_duration_since(at) >= SAMPLE_INTERVAL)
    }

    pub(crate) fn mark_sample_started(&mut self, now: Instant) {
        if self.settled(now) {
            self.last_sample = Some(now);
        }
    }

    pub(crate) fn record_sample(&mut self, class: FrameClass) {
        if self.last_sample.is_none() {
            return;
        }
        if self.entered.is_some() {
            self.monitor_samples += 1;
            tracing::info!(
                picture = class.label(),
                look = self.monitor_samples,
                "looked at the monitor of the fullscreen window"
            );
            return;
        }
        self.black = match class {
            FrameClass::Real => 0,
            FrameClass::Black | FrameClass::BlackWithCursor => self.black.saturating_add(1),
        };
        if class == FrameClass::Real {
            self.stays_black = false;
        } else if self.black >= BLACK_SAMPLES_COVERED {
            self.stays_black = true;
        }
    }

    /// Counts the pictures of the current method, once per turn of the worker. `held` is a share that is paused.
    pub(crate) fn record_rate(&mut self, now: Instant, fresh: bool, held: bool) {
        if held || self.owned_since.is_none() {
            self.uncount();
            return;
        }
        let since = *self.counted_since.get_or_insert(now);
        self.pictures += u32::from(fresh);
        if now.saturating_duration_since(since) >= RATE_WINDOW {
            self.starved = self.pictures <= FEW_PICTURES;
            self.counted_since = Some(now);
            self.pictures = 0;
        }
    }

    /// Tells whether the window is a running game. No game lets the desktop through, so a black one counts as unseen
    /// in a borderless window too.
    pub(crate) fn set_game(&mut self, game: bool) {
        self.game = game;
    }

    fn uncount(&mut self) {
        self.counted_since = None;
        self.pictures = 0;
        self.starved = false;
    }

    /// Whether the current method cannot see the window that owns its monitor. A window the shell does not call
    /// exclusive may really be black, or let the desktop through, which looks black: there only the rate counts.
    fn blind(&self, exclusive: bool) -> bool {
        if self.covered {
            let enough = if self.stays_black {
                BLACK_SAMPLES
            } else {
                BLACK_SAMPLES_COVERED
            };
            self.starved || self.black >= enough
        } else if exclusive || self.game {
            self.confirmed || self.starved || self.black >= BLACK_SAMPLES
        } else {
            (self.confirmed || self.starved) && self.black == 0
        }
    }

    /// Looks at the share at `now`. `gate` reads the window, and `ended` says why the running duplication ended.
    pub(crate) fn poll(
        &mut self,
        now: Instant,
        method: Method,
        gate: impl FnOnce() -> Gate,
        ended: Option<Why>,
    ) -> Option<Switch> {
        if !self.enabled {
            return None;
        }
        if method == Method::ExclusiveWindow {
            let why = ended?;
            let ran = self
                .entered
                .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
            if why == Why::NoPicture {
                // Nothing moves on the monitor either: the method before may see the window well.
                self.confirmed = false;
            }
            self.left(now, ran < SHORT_RUN || why == Why::NoPicture);
            return Some(Switch {
                to: self.before,
                graphics_capture: self.before == Method::GraphicsCapture,
                reason: why.label(),
            });
        }
        if self
            .last_check
            .is_some_and(|at| now.saturating_duration_since(at) < CHECK_INTERVAL)
        {
            return None;
        }
        self.last_check = Some(now);
        let gate = gate();
        self.log(gate);
        let Ok(owned) = gate else {
            self.owned_since = None;
            self.last_sample = None;
            self.black = 0;
            self.uncount();
            return None;
        };
        self.owned_since.get_or_insert(now);
        self.covered = owned.covered;
        if !self.settled(now)
            || self.retry_at.is_some_and(|at| now < at)
            || !self.blind(owned.exclusive)
        {
            return None;
        }
        self.confirmed = true;
        self.before = method;
        self.entered = Some(now);
        self.last_sample = None;
        self.monitor_samples = 0;
        Some(Switch {
            to: Method::ExclusiveWindow,
            graphics_capture: method == Method::GraphicsCapture,
            reason: ENTER_REASON,
        })
    }

    /// Tells the watch which method runs after a [`Switch`] to `asked`.
    pub(crate) fn switched(&mut self, now: Instant, asked: Method, method: Method) {
        if asked == Method::ExclusiveWindow && method != asked {
            self.left(now, true);
        }
    }

    /// What the last look said about the window's monitor, for the log.
    pub(crate) fn last_look(&self) -> &'static str {
        self.last_label
    }

    fn left(&mut self, now: Instant, failed: bool) {
        self.entered = None;
        self.covered = false;
        self.owned_since = None;
        self.last_sample = None;
        self.black = 0;
        self.uncount();
        self.last_check = None;
        self.last_label = "";
        if failed {
            self.retry_at = Some(now + self.retry);
            self.retry = (self.retry * 2).min(RETRY_MAX);
        } else {
            self.retry_at = None;
            self.retry = RETRY_MIN;
        }
    }

    fn log(&mut self, gate: Gate) {
        let label = gate.map_or_else(Blocked::label, |owned| {
            if owned.covered { "owned_covered" } else { "owned" }
        });
        if label == self.last_label {
            return;
        }
        let before = std::mem::replace(&mut self.last_label, label);
        match gate {
            Ok(owned) => tracing::info!(
                width = owned.rect.width(),
                height = owned.rect.height(),
                exclusive = owned.exclusive,
                covered = owned.covered,
                "the shared window owns its monitor in fullscreen"
            ),
            Err(blocked) if blocked.fullscreen() || before.starts_with("owned") => tracing::info!(
                reason = label,
                "the monitor of the shared window is not used"
            ),
            Err(_) => tracing::debug!(
                reason = label,
                "the monitor of the shared window is not used"
            ),
        }
    }
}

#[cfg(test)]
fn simulated() -> &'static std::sync::Mutex<std::collections::HashMap<u64, Gate>> {
    static SIMULATED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, Gate>>> =
        std::sync::OnceLock::new();
    SIMULATED.get_or_init(Default::default)
}

/// Answers [`window_gate`] for a test window, which never owns a real monitor.
#[cfg(test)]
pub(crate) fn simulate_gate(handle: u64, gate: Gate) {
    simulated()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, gate);
}

#[cfg(test)]
pub(crate) fn simulated_gate(handle: u64) -> Option<Gate> {
    simulated()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    const FULL_HD: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    const QHD: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1440,
    };
    const OWNED: Owned = Owned {
        monitor: 7,
        rect: FULL_HD,
        exclusive: true,
        covered: false,
    };
    /// A fullscreen game the shell does not call exclusive.
    const BUSY: Owned = Owned {
        exclusive: false,
        ..OWNED
    };

    fn game() -> WindowState {
        WindowState {
            same_window: true,
            visible: true,
            minimized: false,
            cloaked: false,
            capture_allowed: true,
            see_through: false,
            foreground: true,
            rect: Some(FULL_HD),
            monitor: Some((7, FULL_HD)),
            shell: ShellState::Exclusive,
            above: Above::Clear,
        }
    }

    #[test]
    fn only_an_exclusive_foreground_window_over_its_whole_monitor_is_shown() {
        assert_eq!(check(&game()), Ok(OWNED));
        let busy = WindowState {
            shell: ShellState::Fullscreen,
            ..game()
        };
        assert_eq!(check(&busy), Ok(BUSY));
        let one_by_one = ScreenRect {
            right: 1,
            bottom: 1,
            ..FULL_HD
        };
        let blocked = [
            (
                WindowState {
                    same_window: false,
                    ..game()
                },
                Blocked::Gone,
            ),
            (
                WindowState {
                    visible: false,
                    ..game()
                },
                Blocked::Hidden,
            ),
            (
                WindowState {
                    cloaked: true,
                    ..game()
                },
                Blocked::Hidden,
            ),
            (
                WindowState {
                    minimized: true,
                    ..game()
                },
                Blocked::Minimized,
            ),
            (
                WindowState {
                    foreground: false,
                    ..game()
                },
                Blocked::NotForeground,
            ),
            (
                WindowState {
                    rect: Some(one_by_one),
                    ..game()
                },
                Blocked::NotCovering,
            ),
            (
                WindowState {
                    rect: None,
                    ..game()
                },
                Blocked::NotCovering,
            ),
            (
                WindowState {
                    monitor: None,
                    ..game()
                },
                Blocked::NotCovering,
            ),
            // The desktop is back at its own mode while the window still has the size of the game's mode.
            (
                WindowState {
                    monitor: Some((7, QHD)),
                    ..game()
                },
                Blocked::NotCovering,
            ),
            (
                WindowState {
                    capture_allowed: false,
                    ..game()
                },
                Blocked::CaptureNotAllowed,
            ),
            (
                WindowState {
                    see_through: true,
                    ..game()
                },
                Blocked::SeeThrough,
            ),
            (
                WindowState {
                    shell: ShellState::Other,
                    ..game()
                },
                Blocked::NotExclusive,
            ),
            (
                WindowState {
                    above: Above::Covered,
                    ..game()
                },
                Blocked::Covered,
            ),
            (
                WindowState {
                    above: Above::ClickThrough,
                    ..game()
                },
                Blocked::ClickThroughAbove,
            ),
            (
                WindowState {
                    above: Above::Unknown,
                    ..game()
                },
                Blocked::UnknownAbove,
            ),
        ];
        for (state, reason) in blocked {
            assert_eq!(check(&state), Err(reason), "{state:?}");
        }
        // One missing pixel column shows the desktop behind it.
        let narrow = ScreenRect {
            right: 1919,
            ..FULL_HD
        };
        assert_eq!(
            check(&WindowState {
                rect: Some(narrow),
                ..game()
            }),
            Err(Blocked::NotCovering)
        );
    }

    #[test]
    fn a_recording_asks_for_less_than_a_stream() {
        let busy = WindowState {
            shell: ShellState::Fullscreen,
            ..game()
        };
        let covered = Owned {
            covered: true,
            ..BUSY
        };
        let above = |above| WindowState { above, ..busy };
        for (state, gate) in [
            (game(), Ok(OWNED)),
            (busy, Ok(BUSY)),
            // Nothing is drawn over exclusive fullscreen, whatever the window order says.
            (
                WindowState {
                    above: Above::Covered,
                    ..game()
                },
                Ok(OWNED),
            ),
            (above(Above::ClickThrough), Ok(BUSY)),
            (above(Above::Covered), Ok(covered)),
            (above(Above::Unknown), Ok(covered)),
            (
                WindowState {
                    shell: ShellState::Other,
                    ..game()
                },
                Ok(BUSY),
            ),
            (
                WindowState {
                    see_through: true,
                    ..game()
                },
                Ok(OWNED),
            ),
            (
                WindowState {
                    foreground: false,
                    ..game()
                },
                Err(Blocked::NotForeground),
            ),
            (
                WindowState {
                    minimized: true,
                    ..game()
                },
                Err(Blocked::Minimized),
            ),
            (
                WindowState {
                    capture_allowed: false,
                    ..game()
                },
                Err(Blocked::CaptureNotAllowed),
            ),
            (
                WindowState {
                    monitor: Some((7, QHD)),
                    ..game()
                },
                Err(Blocked::NotCovering),
            ),
        ] {
            assert_eq!(for_recording(&state), gate, "{state:?}");
        }
    }

    #[test]
    fn a_window_above_a_recorded_game_shows_only_when_the_game_stays_black() {
        let covered = Ok(Owned {
            covered: true,
            ..BUSY
        });
        // It comes up while the monitor is in use: back to the method that sees the game alone.
        let (why, shown) = run_with(&[picture(101), picture(102)], &[Ok(OWNED), covered]);
        assert_eq!(
            (why, shown),
            (Some(Why::Blocked(Blocked::Covered)), vec![101])
        );

        let mut share = Driver::new();
        share.watch.set_game(true);
        share.steps(3_000, Ok(BUSY), FrameClass::Black);
        assert_eq!(share.method, Method::ExclusiveWindow);
        let lost = Why::Blocked(Blocked::Covered);
        share.step(covered, FrameClass::Real, Some(lost));
        assert_eq!(share.method, Method::GraphicsCapture);
        // The black was a loading screen: the game is seen, so it stays there.
        share.steps(5_000, covered, FrameClass::Black);
        share.steps(60_000, covered, FrameClass::Real);
        assert_eq!(share.method, Method::GraphicsCapture);
        // The game itself is black.
        share.steps(8_000, covered, FrameClass::Black);
        assert_eq!(share.method, Method::GraphicsCapture);
        share.steps(4_000, covered, FrameClass::Black);
        assert_eq!(share.method, Method::ExclusiveWindow);
        // Known by now: the next window above it costs a moment only.
        share.steps(5_000, Ok(BUSY), FrameClass::Real);
        share.step(covered, FrameClass::Real, Some(lost));
        assert_eq!(share.method, Method::GraphicsCapture);
        share.steps(3_000, covered, FrameClass::Black);
        assert_eq!(share.method, Method::ExclusiveWindow);
    }

    #[test]
    fn a_few_pictures_of_the_monitor_are_looked_at() {
        let mut share = Driver::new();
        share.steps(3_000, Ok(OWNED), FrameClass::Black);
        assert_eq!(share.method, Method::ExclusiveWindow);
        share.steps(30_000, Ok(OWNED), FrameClass::Real);
        assert_eq!(share.watch.monitor_samples, MONITOR_SAMPLES);
        assert!(!share.watch.should_sample(share.now + SAMPLE_INTERVAL));
    }

    #[test]
    fn windows_above_the_shared_one_are_found_in_the_z_order() {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WS_EX_NOACTIVATE,
        };
        let _lock = gdi::gdi_test_lock();
        gdi::tests::on_hidden_desktop(|| {
            let window = |x, ex_style: WINDOW_EX_STYLE| gdi::tests::TestWindowSpec {
                x,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 90, 0),
                ex_style,
            };
            // Later windows are created on top of earlier ones.
            let host = gdi::tests::PumpedWindowHost::spawn(vec![
                window(40, WS_EX_NOACTIVATE),
                window(60, WS_EX_NOACTIVATE | WS_EX_TRANSPARENT),
                window(400, WS_EX_NOACTIVATE),
                window(420, WS_EX_NOACTIVATE),
            ]);
            let area = |x| ScreenRect {
                left: x,
                top: 40,
                right: x + 160,
                bottom: 160,
            };
            assert_eq!(above(host.hwnds[3], area(420)), Above::Clear);
            assert_eq!(above(host.hwnds[2], area(400)), Above::Covered);
            assert_eq!(above(host.hwnds[1], area(60)), Above::Clear);
            assert_eq!(above(host.hwnds[0], area(40)), Above::ClickThrough);
            // Left out of captures, it cannot show in the monitor's pictures.
            // SAFETY: an affinity change on a window of this process.
            unsafe { SetWindowDisplayAffinity(host.hwnds[1], WDA_EXCLUDEFROMCAPTURE) }.unwrap();
            assert_eq!(above(host.hwnds[0], area(40)), Above::Clear);
            assert_eq!(
                above(HWND(std::ptr::null_mut()), area(5_000)),
                Above::Unknown
            );

            // The real reading of a window nobody sees never allows its monitor.
            let identity = gdi::window_identity(host.hwnds[3]).expect("identity");
            assert!(window_gate(host.hwnds[3].0 as usize as u64, identity, true).is_err());
        });
    }

    struct FakeDesk {
        next: VecDeque<Next>,
        held: Next,
        shown: Vec<i64>,
    }

    impl FakeDesk {
        fn new(next: impl IntoIterator<Item = Next>) -> Self {
            Self {
                next: next.into_iter().collect(),
                held: Next::Nothing,
                shown: Vec::new(),
            }
        }
    }

    impl Desk for FakeDesk {
        fn next(&mut self) -> Next {
            self.held = self.next.pop_front().unwrap_or(Next::Lost);
            self.held
        }

        fn deliver(&mut self) {
            if let Next::Picture { presented, .. } = self.held {
                self.shown.push(presented);
            }
        }
    }

    fn picture(presented: i64) -> Next {
        Next::Picture {
            presented,
            size: (1920, 1080),
        }
    }

    /// Runs over `next`, answering each check with `gates` in turn and then with the last of them.
    fn run_with(next: &[Next], gates: &[Gate]) -> (Option<Why>, Vec<i64>) {
        let mut desk = FakeDesk::new(next.iter().copied());
        let asked = Cell::new(0);
        let why = run(
            &mut desk,
            OWNED,
            100,
            || {
                let i = asked.replace(asked.get() + 1);
                gates[i.min(gates.len() - 1)]
            },
            &|| true,
            &AtomicBool::new(false),
        );
        (why, desk.shown)
    }

    #[test]
    fn a_picture_taken_before_a_failed_check_is_dropped_and_nothing_follows() {
        for blocked in [
            Blocked::NotForeground,
            Blocked::Covered,
            Blocked::NotCovering,
            Blocked::Minimized,
        ] {
            let (why, shown) = run_with(
                &[picture(101), picture(102), picture(103), picture(104)],
                &[Ok(OWNED), Ok(OWNED), Err(blocked), Ok(OWNED)],
            );
            assert_eq!(why, Some(Why::Blocked(blocked)));
            assert_eq!(shown, vec![101, 102]);
        }
    }

    #[test]
    fn a_window_that_comes_to_the_front_during_the_wait_is_not_shown() {
        struct Covered<'a>(FakeDesk, &'a Cell<Gate>);
        impl Desk for Covered<'_> {
            fn next(&mut self) -> Next {
                let next = self.0.next();
                if next == picture(103) {
                    self.1.set(Err(Blocked::Covered));
                }
                next
            }

            fn deliver(&mut self) {
                self.0.deliver();
            }
        }
        let gate = Cell::new(Ok(OWNED));
        let mut desk = Covered(FakeDesk::new((101..110).map(picture)), &gate);
        let stop = AtomicBool::new(false);
        let why = run(&mut desk, OWNED, 100, || gate.get(), &|| true, &stop);
        assert_eq!(why, Some(Why::Blocked(Blocked::Covered)));
        assert_eq!(desk.0.shown, vec![101, 102]);
    }

    #[test]
    fn pictures_from_before_the_window_owned_the_monitor_are_never_shown() {
        let (why, shown) = run_with(
            &[picture(0), picture(99), picture(100), picture(101)],
            &[Ok(OWNED)],
        );
        assert_eq!(why, Some(Why::Lost));
        assert_eq!(shown, vec![101]);
    }

    #[test]
    fn a_mode_switch_ends_the_duplication() {
        let desktop = Next::Picture {
            presented: 102,
            size: (2560, 1440),
        };
        let (why, shown) = run_with(&[picture(101), desktop, picture(103)], &[Ok(OWNED)]);
        assert_eq!((why, shown), (Some(Why::MonitorChanged), vec![101]));

        let bigger = Owned { rect: QHD, ..OWNED };
        let (why, shown) = run_with(&[picture(101), picture(102)], &[Ok(OWNED), Ok(bigger)]);
        assert_eq!((why, shown), (Some(Why::MonitorChanged), vec![101]));

        let (why, shown) = run_with(&[picture(101), Next::Lost, picture(103)], &[Ok(OWNED)]);
        assert_eq!((why, shown), (Some(Why::Lost), vec![101]));
    }

    #[test]
    fn a_stopped_share_and_an_unwanted_picture_show_nothing() {
        let mut desk = FakeDesk::new([picture(101)]);
        let stop = AtomicBool::new(true);
        assert_eq!(
            run(&mut desk, OWNED, 100, || Ok(OWNED), &|| true, &stop),
            None
        );
        assert!(desk.shown.is_empty());

        let mut desk = FakeDesk::new([picture(101)]);
        let stop = AtomicBool::new(false);
        let why = run(&mut desk, OWNED, 100, || Ok(OWNED), &|| false, &stop);
        assert_eq!(why, Some(Why::Lost));
        assert!(desk.shown.is_empty());
    }

    /// Drives an [`ExclusiveWatch`] with worker-like steps of 50 ms.
    struct Driver {
        watch: ExclusiveWatch,
        now: Instant,
        method: Method,
        log: RefCell<Vec<Switch>>,
    }

    impl Driver {
        fn new() -> Self {
            Self {
                watch: ExclusiveWatch::new(SourceId::Window(1)),
                now: Instant::now(),
                method: Method::GraphicsCapture,
                log: RefCell::new(Vec::new()),
            }
        }

        fn step(&mut self, gate: Gate, class: FrameClass, ended: Option<Why>) {
            self.now += Duration::from_millis(50);
            if self.watch.should_sample(self.now) {
                self.watch.mark_sample_started(self.now);
                self.watch.record_sample(class);
            }
            if let Some(switch) = self.watch.poll(self.now, self.method, || gate, ended) {
                self.method = switch.to;
                self.watch.switched(self.now, switch.to, switch.to);
                self.log.borrow_mut().push(switch);
            }
        }

        fn steps(&mut self, millis: u64, gate: Gate, class: FrameClass) {
            for _ in 0..millis / 50 {
                self.step(gate, class, None);
            }
        }
    }

    #[test]
    fn a_black_exclusive_game_switches_and_returns_when_it_loses_the_monitor() {
        let mut share = Driver::new();
        // Black pictures of a window that does not own the monitor never lead to the monitor.
        share.steps(20_000, Err(Blocked::NotForeground), FrameClass::Black);
        share.steps(20_000, Err(Blocked::Covered), FrameClass::Black);
        assert_eq!(share.method, Method::GraphicsCapture);

        share.steps(450, Ok(OWNED), FrameClass::BlackWithCursor);
        assert_eq!(share.method, Method::GraphicsCapture, "not settled yet");
        share.steps(2_000, Ok(OWNED), FrameClass::BlackWithCursor);
        assert_eq!(share.method, Method::ExclusiveWindow);

        // Alt-Tab: back to the method used before.
        share.steps(5_000, Ok(OWNED), FrameClass::Real);
        let lost = Why::Blocked(Blocked::NotForeground);
        share.step(Err(Blocked::NotForeground), FrameClass::Black, Some(lost));
        assert_eq!(share.method, Method::GraphicsCapture);
        assert_eq!(share.log.borrow().last().unwrap().reason, "not_foreground");
        share.steps(5_000, Err(Blocked::Minimized), FrameClass::Black);
        assert_eq!(share.method, Method::GraphicsCapture);

        // Back in the game: known to be black, so only the settle time passes.
        share.steps(700, Ok(OWNED), FrameClass::Black);
        assert_eq!(share.method, Method::ExclusiveWindow);
    }

    #[test]
    fn a_method_without_any_picture_of_an_exclusive_game_is_left_too() {
        let mut watch = ExclusiveWatch::new(SourceId::Window(1));
        let start = Instant::now();
        let mut look = |at: u64, gate: Gate| {
            let now = start + Duration::from_millis(at);
            watch.record_rate(now, false, false);
            watch.poll(now, Method::GraphicsCapture, || gate, None)
        };
        // A still window that does not own the monitor may stay silent for good.
        assert_eq!(look(0, Err(Blocked::NotExclusive)), None);
        assert_eq!(look(60_000, Err(Blocked::NotExclusive)), None);
        // The silence counts from when the monitor is owned.
        assert_eq!(look(61_000, Ok(OWNED)), None);
        assert_eq!(look(61_100, Ok(OWNED)), None);
        assert_eq!(look(64_000, Ok(OWNED)), None);
        assert_eq!(
            look(64_200, Ok(OWNED)).map(|switch| switch.to),
            Some(Method::ExclusiveWindow)
        );
    }

    /// Steps of 50 ms with one picture every `every` ms (0: none) of the class `class`; the method at the end.
    fn shared_for(millis: u64, every: u64, gate: Gate, class: FrameClass) -> Method {
        let mut share = Driver::new();
        for at in (0..millis).step_by(50) {
            let fresh = every != 0 && at % every == 0;
            share.watch.record_rate(share.now, fresh, false);
            share.now += Duration::from_millis(50);
            if fresh && share.watch.should_sample(share.now) {
                share.watch.mark_sample_started(share.now);
                share.watch.record_sample(class);
            }
            if let Some(switch) = share.watch.poll(share.now, share.method, || gate, None) {
                return switch.to;
            }
        }
        share.method
    }

    #[test]
    fn a_fullscreen_game_that_shows_one_picture_every_few_seconds_is_left_too() {
        let monitor = Method::ExclusiveWindow;
        let graphics = Method::GraphicsCapture;
        for gate in [Ok(OWNED), Ok(BUSY)] {
            for every in [0, 1_000, 2_000, 5_000] {
                assert_eq!(
                    shared_for(12_000, every, gate, FrameClass::Real),
                    monitor,
                    "{gate:?} {every}"
                );
            }
            // Five pictures a second and more: it is seen.
            assert_eq!(shared_for(60_000, 200, gate, FrameClass::Real), graphics);
        }
        // Black, but not called exclusive: it may be a window the desktop shows through.
        assert_eq!(
            shared_for(60_000, 200, Ok(BUSY), FrameClass::Black),
            graphics
        );
        assert_eq!(
            shared_for(60_000, 1_000, Ok(BUSY), FrameClass::Black),
            graphics
        );
        // A game is not.
        for every in [200, 1_000] {
            let mut share = Driver::new();
            share.watch.set_game(true);
            for at in (0..12_000).step_by(50) {
                let fresh = at % every == 0;
                share.watch.record_rate(share.now, fresh, false);
                share.now += Duration::from_millis(50);
                if fresh && share.watch.should_sample(share.now) {
                    share.watch.mark_sample_started(share.now);
                    share.watch.record_sample(FrameClass::Black);
                }
                if let Some(switch) = share.watch.poll(share.now, share.method, || Ok(BUSY), None) {
                    share.method = switch.to;
                    break;
                }
            }
            assert_eq!(share.method, monitor, "{every}");
        }
        // A paused share counts nothing.
        let mut watch = ExclusiveWatch::new(SourceId::Window(1));
        let start = Instant::now();
        for at in (0..60_000).step_by(50) {
            let now = start + Duration::from_millis(at);
            watch.record_rate(now, false, true);
            assert_eq!(watch.poll(now, graphics, || Ok(BUSY), None), None);
        }
    }

    #[test]
    fn a_still_fullscreen_window_goes_back_and_is_asked_less_and_less_often() {
        let mut share = Driver::new();
        let start = share.now;
        let mut entered = Vec::new();
        while share.now - start < Duration::from_secs(120) {
            share.watch.record_rate(share.now, false, false);
            share.step(Ok(BUSY), FrameClass::Real, None);
            if share.method == Method::ExclusiveWindow {
                entered.push(share.now);
                share.now += FIRST_PICTURE;
                share.step(Ok(BUSY), FrameClass::Real, Some(Why::NoPicture));
                assert_eq!(share.method, Method::GraphicsCapture);
            }
        }
        assert!((4..=8).contains(&entered.len()), "{}", entered.len());
        // Pictures arrive again: it stays.
        for _ in 0..1_200 {
            share.watch.record_rate(share.now, true, false);
            share.step(Ok(BUSY), FrameClass::Real, None);
            assert_eq!(share.method, Method::GraphicsCapture);
        }
    }

    #[test]
    fn a_fullscreen_window_with_real_pictures_keeps_its_method() {
        let mut share = Driver::new();
        share.steps(60_000, Ok(OWNED), FrameClass::Real);
        assert!(share.log.borrow().is_empty());
        let mut display = ExclusiveWatch::new(SourceId::Display(1));
        let now = Instant::now();
        assert_eq!(
            display.poll(now, Method::GraphicsCapture, || Ok(OWNED), None),
            None
        );
    }

    #[test]
    fn the_monitor_is_never_a_fallback_for_another_method() {
        use super::super::capture::fallback_chain;
        let window = SourceId::Window(1);
        for wgc in [false, true] {
            for method in [
                Method::GraphicsCapture,
                Method::WindowFallback,
                Method::Duplication,
                Method::GdiDisplay,
            ] {
                for source in [window, SourceId::Display(1)] {
                    let chain = fallback_chain(method, source, wgc);
                    assert!(!chain.contains(&Method::ExclusiveWindow), "{method:?}");
                }
            }
            // A refused monitor leaves the share running on the methods that only see the window.
            let chain = fallback_chain(Method::ExclusiveWindow, window, wgc);
            assert_eq!(chain[0], Method::ExclusiveWindow);
            assert_eq!(chain.last(), Some(&Method::WindowFallback));
            assert_eq!(chain.contains(&Method::GraphicsCapture), wgc);
            assert!(!chain.contains(&Method::Duplication) && !chain.contains(&Method::GdiDisplay));
        }
    }

    #[test]
    fn an_interrupted_monitor_starts_settling_again() {
        let mut share = Driver::new();
        share.watch.confirmed = true;
        for _ in 0..20 {
            share.steps(400, Ok(OWNED), FrameClass::Black);
            share.steps(100, Err(Blocked::NotCovering), FrameClass::Black);
        }
        assert_eq!(share.method, Method::GraphicsCapture);
    }

    #[test]
    fn a_duplication_that_keeps_failing_is_tried_less_and_less_often() {
        let mut share = Driver::new();
        let start = share.now;
        let mut entered = Vec::new();
        while share.now - start < Duration::from_secs(120) {
            share.step(Ok(OWNED), FrameClass::Black, None);
            if share.method == Method::ExclusiveWindow {
                entered.push(share.now);
                share.step(Ok(OWNED), FrameClass::Black, Some(Why::Lost));
            }
        }
        let gaps: Vec<_> = entered.windows(2).map(|w| w[1] - w[0]).collect();
        assert!((5..=8).contains(&entered.len()), "{gaps:?}");
        assert!(
            gaps[0] >= RETRY_MIN && *gaps.last().unwrap() >= RETRY_MAX,
            "{gaps:?}"
        );
    }
}
