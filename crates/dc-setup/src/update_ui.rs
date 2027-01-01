//! Lightweight frameless updater splash shown during in-place app updates (`--silent --launch`).
//! Opens in a few milliseconds before `payload::load` unpacks the zstd archive, shows live phases
//! and progress, surfaces when the user clicks `gravecord.exe` again mid-update, and offers clear
//! Retry / Open / Copy / Close actions if an install cannot complete.
#![allow(unsafe_code)]

use crate::draw::{self, ButtonView, Face, Fonts, Palette, Scale};
use crate::install;
use crate::mark;
use crate::paths::{self, Options};
use crate::payload;
use crate::words::{Failure, fill, tr};
use crate::{winsys, wording};
use dc_release::update_mark::{Mood, Motion};
use std::cell::Cell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WM_STATE: u32 = WM_APP + 1;
const WM_FINISHED: u32 = WM_APP + 2;
const WM_BRING_FRONT: u32 = WM_APP + 3;
const TIMER_ANIM: usize = 1;
const TIMER_COPIED: usize = 2;

/// Matches `app/src/ui/update_splash.rs` (`300 x 350` frameless centered card).
const WIDTH: i32 = 300;
const HEIGHT: i32 = 350;
/// Sentinel progress value while the progress is not known.
const INDETERMINATE: u32 = u32::MAX;
/// `--account-grey` (`0x282b30`) matching `update_splash.rs`.
const SPLASH_BG: (u8, u8, u8) = (0x28, 0x2b, 0x30);
const SPLASH_BORDER: (u8, u8, u8) = (0x3a, 0x3e, 0x45);
const SPLASH_TRACK: (u8, u8, u8) = (0x3c, 0x40, 0x46);
const SPLASH_MUTED: (u8, u8, u8) = (0xb5, 0xba, 0xc1);
const SPLASH_VERSION: (u8, u8, u8) = (0x7d, 0x82, 0x8c);

/// The mark's size in logical pixels per unit of [`VIEW`]: while the update runs, and above an error.
const MARK_UNIT: i32 = 12;
const FAILED_MARK_UNIT: i32 = 6;
/// Top of the mark's box in both.
const MARK_TOP: i32 = 58;
const FAILED_MARK_TOP: i32 = 21;

/// Copies a frame of the mark to `left`, `top`, pixel for pixel.
unsafe fn draw_mark(hdc: HDC, frame: &mark::Frame, left: i32, top: i32) {
    let (width, height) = (frame.width as i32, frame.height as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `pixels` holds `width * height` 32-bit pixels, as `info` says.
    unsafe {
        let _ = StretchDIBits(
            hdc,
            left,
            top,
            width,
            height,
            0,
            0,
            width,
            height,
            Some(frame.pixels.as_ptr() as *const c_void),
            &info,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Retry,
    LaunchOld,
    Copy,
    Close,
}

struct Shared {
    permille: AtomicU32,
    status: Mutex<String>,
    detail: Mutex<String>,
    version: Mutex<Option<String>>,
    /// The version installed before.
    previous: Mutex<Option<String>>,
    failed: Mutex<Option<Failure>>,
    busy: AtomicBool,
    /// Everything is in place and the new version is being started.
    starting: AtomicBool,
    /// The app's splash has just filled the mark with the download: it stays full instead of starting over.
    full: bool,
    close_hint: AtomicBool,
    exit_code: AtomicU32,
    lock: Mutex<Option<winsys::SetupLock>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            permille: AtomicU32::new(INDETERMINATE),
            status: Mutex::new("Installing update\u{2026}".into()),
            detail: Mutex::new("Checking update package\u{2026}".into()),
            version: Mutex::new(None),
            previous: Mutex::new(None),
            failed: Mutex::new(None),
            busy: AtomicBool::new(true),
            starting: AtomicBool::new(false),
            full: false,
            close_hint: AtomicBool::new(false),
            exit_code: AtomicU32::new(0),
            lock: Mutex::new(None),
        }
    }
}

impl Shared {
    fn set_stage(&self, hwnd: HWND, permille: u32, status: &str, detail: &str) {
        self.permille.store(permille, Ordering::Relaxed);
        if let Ok(mut s) = self.status.lock() {
            *s = status.to_owned();
        }
        if let Ok(mut d) = self.detail.lock() {
            *d = detail.to_owned();
        }
        post(hwnd, WM_STATE);
    }

    fn set_version(&self, version: &str) {
        if let Some(label) = wording::version_label(version)
            && let Ok(mut slot) = self.version.lock()
        {
            *slot = Some(label);
        }
    }

    fn set_previous(&self, version: Option<&str>) {
        if let Ok(mut slot) = self.previous.lock() {
            *slot = version.and_then(wording::version_label);
        }
    }

    fn mood(&self) -> Mood {
        if self.failed.lock().is_ok_and(|failed| failed.is_some()) {
            return Mood::Failed;
        }
        match self.permille.load(Ordering::Relaxed) {
            permille if self.full && (permille == INDETERMINATE || permille < 1000) => Mood::Working(1.),
            INDETERMINATE => Mood::Searching,
            permille if permille >= 1000 => {
                if self.busy.load(Ordering::Relaxed) && !self.starting.load(Ordering::Relaxed) {
                    Mood::Working(1.)
                } else {
                    Mood::Done
                }
            }
            permille => Mood::Working(permille as f32 / 1000.),
        }
    }
}

fn post(hwnd: HWND, msg: u32) {
    if !hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
        }
    }
}

struct SplashApp {
    hwnd: HWND,
    scale: Scale,
    fonts: Fonts,
    exe: PathBuf,
    dir: PathBuf,
    options: Options,
    shared: Arc<Shared>,
    started: Instant,
    motion: Cell<Motion>,
    /// Seconds since [`Self::started`] the mark was last drawn at.
    drawn_at: Cell<f32>,
    /// A preview shot: the mark as it rests at this time.
    still: Option<f32>,
    hover: Option<Button>,
    pressed: Option<Button>,
    tracking: bool,
    copied: Option<bool>,
}

impl SplashApp {
    fn px(&self, value: i32) -> i32 {
        self.scale.px(value)
    }

    fn rect(&self, left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        self.scale.rect(left, top, right, bottom)
    }

    fn is_failed(&self) -> bool {
        self.shared.failed.lock().ok().is_some_and(|f| f.is_some())
    }

    fn can_launch_existing(&self) -> bool {
        self.dir.join("gravecord.exe").is_file()
    }

    fn buttons(&self) -> Vec<(Button, RECT)> {
        if !self.is_failed() {
            return Vec::new();
        }
        let mut out = vec![(Button::Retry, self.rect(24, 248, 276, 282))];
        if self.can_launch_existing() {
            let [open, copy, close] = self.small_buttons();
            out.push((Button::LaunchOld, open));
            out.push((Button::Copy, copy));
            out.push((Button::Close, close));
        } else {
            out.push((Button::Copy, self.rect(24, 290, 146, 322)));
            out.push((Button::Close, self.rect(154, 290, 276, 322)));
        }
        out
    }

    /// Open, Copy and Close beside each other: at their places when the words fit, else as wide as their words ask.
    fn small_buttons(&self) -> [RECT; 3] {
        let places = [(24, 146), (154, 218), (224, 276)].map(|(left, right)| self.rect(left, 290, right, 322));
        let words = [&["Open gravecord"][..], &["Copy", "Copied", "Failed"], &["Close"]].map(|texts| {
            unsafe {
                let screen = GetDC(None);
                let widest = texts
                    .iter()
                    .map(|text| draw::text_width(screen, self.fonts.strong, tr(text)))
                    .max()
                    .unwrap_or_default();
                ReleaseDC(None, screen);
                widest
            }
        });
        share_row(places, words, self.px(8))
    }

    fn hit(&self, x: i32, y: i32) -> Option<Button> {
        self.buttons().into_iter().find_map(|(button, rect)| {
            (x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom).then_some(button)
        })
    }

    fn face(&self, id: Button) -> Face {
        Face {
            hover: self.hover == Some(id),
            pressed: self.pressed == Some(id),
            focus: false,
        }
    }

    fn repaint(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn start_worker(&mut self) {
        if let Ok(mut failed) = self.shared.failed.lock() {
            *failed = None;
        }
        self.shared.busy.store(true, Ordering::Release);
        self.shared.starting.store(false, Ordering::Relaxed);
        // A failure stops the frames; Retry starts them again.
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None);
        }
        self.shared.close_hint.store(false, Ordering::Relaxed);
        self.shared.exit_code.store(0, Ordering::Relaxed);
        self.hover = None;
        self.pressed = None;
        self.copied = None;
        self.shared.set_stage(
            self.hwnd,
            INDETERMINATE,
            "Installing update\u{2026}",
            "Checking update package\u{2026}",
        );
        let hwnd_raw = self.hwnd.0 as isize;
        let exe = self.exe.clone();
        let dir = self.dir.clone();
        let options = self.options.clone();
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let hwnd = HWND(hwnd_raw as *mut c_void);
            match run_install_steps(&exe, &dir, &options, &shared, hwnd) {
                Ok(()) => {
                    shared.busy.store(false, Ordering::Release);
                    shared.exit_code.store(0, Ordering::Relaxed);
                    post(hwnd, WM_FINISHED);
                }
                Err(error) => {
                    let failure = Failure::of(&error);
                    crate::log_failure(&failure.english);
                    if let Ok(mut slot) = shared.failed.lock() {
                        *slot = Some(failure);
                    }
                    shared.busy.store(false, Ordering::Release);
                    shared.exit_code.store(1, Ordering::Relaxed);
                    post(hwnd, WM_FINISHED);
                }
            }
        });
    }

    fn click(&mut self, button: Button) {
        match button {
            Button::Retry => {
                // Re-acquire setup claim if it was released before failure.
                let needs_lock = self.shared.lock.lock().ok().is_some_and(|l| l.is_none());
                if needs_lock {
                    let hwnd_raw = self.hwnd.0 as isize;
                    let lock = winsys::SetupLock::try_claim(&self.dir, move || {
                        post(HWND(hwnd_raw as *mut c_void), WM_BRING_FRONT);
                    });
                    if lock.is_none() {
                        unsafe {
                            let _ = DestroyWindow(self.hwnd);
                        }
                        return;
                    }
                    if let Ok(mut slot) = self.shared.lock.lock() {
                        *slot = lock;
                    }
                }
                self.start_worker();
            }
            Button::LaunchOld => {
                if let Ok(mut slot) = self.shared.lock.lock() {
                    *slot = None;
                }
                let _ = winsys::launch(&self.dir.join("gravecord.exe"), &self.dir);
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            Button::Copy => {
                let err = self
                    .shared
                    .failed
                    .lock()
                    .ok()
                    .and_then(|f| f.clone())
                    .unwrap_or_default()
                    .english;
                let ver = self
                    .shared
                    .version
                    .lock()
                    .ok()
                    .and_then(|v| v.clone())
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                let details = format!(
                    "gravecord updater{ver}\nInstall folder: {}\n\n{err}",
                    self.dir.display()
                );
                self.copied = Some(winsys::copy_text(self.hwnd, &details));
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_COPIED, 2200, None);
                }
                self.repaint();
            }
            Button::Close => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
        }
    }

    unsafe fn paint(&self, hdc: HDC, client_w: i32, client_h: i32) {
        let mut colors = draw::palette();
        colors.window = draw::rgb(SPLASH_BG);
        colors.track = draw::rgb(SPLASH_TRACK);
        colors.muted = draw::rgb(SPLASH_MUTED);
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
            let outer = RECT {
                left: 0,
                top: 0,
                right: client_w,
                bottom: client_h,
            };
            draw::fill(hdc, outer, colors.window);
            let pen = CreatePen(PS_SOLID, 1, draw::rgb(SPLASH_BORDER));
            let old_pen = SelectObject(hdc, pen.into());
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(hdc, 0, 0, client_w, client_h);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(pen.into());

            if let Some(error) = self.shared.failed.lock().ok().and_then(|f| f.clone()) {
                self.paint_failed(hdc, &colors, &error.shown);
            } else {
                self.paint_progress(hdc, &colors);
            }
        }
    }

    /// Moves the mark on to now and draws it in the middle of the window.
    unsafe fn paint_mark(&self, hdc: HDC, unit: i32, top: i32, fill: (u8, u8, u8)) {
        let mood = self.shared.mood();
        let clock = self
            .still
            .unwrap_or_else(|| self.started.elapsed().as_secs_f32());
        let mut motion = self.motion.get();
        if self.still.is_some() {
            motion = motion.settled(mood, clock);
        } else {
            motion.step(mood, clock, clock - self.drawn_at.get());
        }
        // An update that failed before it made any progress shows a full mark, not an empty one.
        if mood == Mood::Failed && motion.level() < 0.05 {
            motion = motion.settled(Mood::Working(1.), clock).settled(mood, clock);
        }
        self.motion.set(motion);
        self.drawn_at.set(clock);
        let frame = mark::frame(
            &motion,
            mood,
            clock,
            (unit * self.scale.0) as f32 / 96.,
            &mark::Colors {
                window: SPLASH_BG,
                track: SPLASH_TRACK,
                fill,
                eyes: (0xff, 0xff, 0xff),
            },
        );
        let left = (self.px(WIDTH) - frame.width as i32) / 2;
        unsafe { draw_mark(hdc, &frame, left, self.px(top)) }
    }

    unsafe fn paint_progress(&self, hdc: HDC, colors: &Palette) {
        let permille = self.shared.permille.load(Ordering::Relaxed);
        let status = self
            .shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let detail = if self.shared.close_hint.load(Ordering::Relaxed) {
            tr("Finishing update \u{2014} please wait\u{2026}").to_owned()
        } else {
            self.shared
                .detail
                .lock()
                .map(|d| tr(&d).to_owned())
                .unwrap_or_default()
        };
        let version = self.shared.version.lock().ok().and_then(|v| v.clone());
        let previous = self.shared.previous.lock().ok().and_then(|v| v.clone());

        unsafe {
            self.paint_mark(hdc, MARK_UNIT, MARK_TOP, draw::token("--background-brand"));

            draw::text(
                hdc,
                self.fonts.heading,
                colors.white,
                self.rect(20, 224, WIDTH - 20, 248),
                tr(&status),
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            let sub = if permille != INDETERMINATE {
                format!("{detail} \u{2022} {}", fill("{}%", &[&(permille.min(1000) / 10).to_string()]))
            } else {
                detail
            };
            draw::text(
                hdc,
                self.fonts.detail,
                colors.muted,
                self.rect(20, 249, WIDTH - 20, 271),
                &sub,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            if let Some(ver) = version {
                draw::text(
                    hdc,
                    self.fonts.caption,
                    draw::rgb(SPLASH_VERSION),
                    self.rect(20, 318, WIDTH - 20, 338),
                    &wording::version_line(previous.as_deref(), &ver),
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
            }
        }
    }

    unsafe fn paint_failed(&self, hdc: HDC, colors: &Palette, error: &str) {
        unsafe {
            self.paint_mark(
                hdc,
                FAILED_MARK_UNIT,
                FAILED_MARK_TOP,
                draw::token("--status-danger"),
            );
            draw::text(
                hdc,
                self.fonts.strong,
                colors.white,
                self.rect(20, 94, WIDTH - 20, 120),
                tr("Update could not finish"),
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            let box_rect = self.rect(24, 130, WIDTH - 24, 232);
            draw::round(hdc, box_rect, self.px(8), colors.panel);
            let pad = self.px(10);
            draw::wrapped_centered(
                hdc,
                self.fonts.caption,
                colors.muted,
                RECT {
                    left: box_rect.left + pad,
                    top: box_rect.top + pad,
                    right: box_rect.right - pad,
                    bottom: box_rect.bottom - pad,
                },
                error,
            );
            let copy_label = match self.copied {
                Some(true) => tr("Copied"),
                Some(false) => tr("Failed"),
                None => tr("Copy"),
            };
            for (button, rect) in self.buttons() {
                let (label, primary) = match button {
                    Button::Retry => (tr("Retry update"), true),
                    Button::LaunchOld => (tr("Open gravecord"), false),
                    Button::Copy => (copy_label, false),
                    Button::Close => (tr("Close"), false),
                };
                draw::button(
                    hdc,
                    &self.fonts,
                    colors,
                    self.scale,
                    &ButtonView {
                        rect,
                        label,
                        primary,
                        face: self.face(button),
                    },
                );
            }
        }
    }
}

/// `places` when each of the `words` fits its place with 4 pixels left and right (half of `gap` each), else the same
/// row cut anew: every button gets its words and an even share of what is left.
fn share_row(places: [RECT; 3], words: [i32; 3], gap: i32) -> [RECT; 3] {
    let fits = places.iter().zip(words).all(|(place, width)| width + gap <= place.right - place.left);
    if fits {
        return places;
    }
    let (left, right) = (places[0].left, places[2].right);
    let room = (right - left - 2 * gap - words.iter().sum::<i32>()).max(0);
    let mut at = left;
    let mut index = 0;
    places.map(|place| {
        let end = if index == 2 { right } else { at + words[index] + room / 3 };
        let rect = RECT { left: at, right: end, ..place };
        at = end + gap;
        index += 1;
        rect
    })
}

fn env_is(name: &str, value: &str) -> bool {
    std::env::var_os(name).is_some_and(|set| set == value)
}

/// The app was started minimized: no window is shown for its update.
fn start_hidden() -> bool {
    env_is("GRAVECORD_SETUP_SPLASH", "0")
}

fn run_install_steps(
    exe: &Path,
    dir: &Path,
    options: &Options,
    shared: &Shared,
    hwnd: HWND,
) -> anyhow::Result<()> {
    shared.set_stage(
        hwnd,
        INDETERMINATE,
        "Installing update\u{2026}",
        "Checking update package\u{2026}",
    );
    let payload::Loaded { archive, stub } = payload::load(exe)?;
    let archive = archive
        .ok_or_else(|| anyhow::anyhow!("this setup has no payload"))?
        .resolve(dir)?;
    shared.set_version(&archive.version);

    let old = install::read_manifest(dir);
    shared.set_previous(old.as_ref().map(|old| old.version.as_str()));
    let desktop = winsys::desktop_dir().ok();
    let plan = install::Plan::silent(dir.to_path_buf(), old.as_ref(), desktop.as_deref(), options);
    let app_exe = plan.dir.join("gravecord.exe");

    let close = || {
        anyhow::ensure!(
            winsys::close_or_end(&app_exe, Duration::from_secs(10)),
            "gravecord is still running. Close it and click Retry update."
        );
        Ok(())
    };
    // Updating from the app's own button leaves its window in use until the files are ready to be swapped in. At a
    // launch there is only its splash, which goes at once.
    let app_in_use = env_is("GRAVECORD_SETUP_APP_IN_USE", "1");
    if !app_in_use {
        close()?;
    }

    let mut last_pct = u32::MAX;
    let mut last_label = String::new();
    let mut progress = |permille: u32, label: &str| {
        let pct = permille / 10;
        if pct != last_pct || label != last_label {
            last_pct = pct;
            last_label = label.to_owned();
            shared.set_stage(
                hwnd,
                permille,
                "Installing update\u{2026}",
                wording::step_words(label),
            );
        }
    };
    let prepared = install::prepare(&archive, &stub, &plan, &mut progress)?;
    if app_in_use {
        shared.set_stage(
            hwnd,
            890,
            "Installing update\u{2026}",
            "Closing gravecord\u{2026}",
        );
        close()?;
    }
    prepared.finish(&mut progress)?;

    shared.starting.store(true, Ordering::Relaxed);
    shared.set_stage(
        hwnd,
        1000,
        "Starting gravecord\u{2026}",
        "Launching new version\u{2026}",
    );
    // Drop the installer lock before launching so the new `gravecord.exe` never bounces back to us.
    if let Ok(mut slot) = shared.lock.lock() {
        *slot = None;
    }
    if options.launch {
        // A hidden update (the app started minimized) has no window to hand over from.
        let drawn = (!start_hidden())
            .then(|| winsys::AppDrawn::listen(&plan.dir))
            .flatten();
        let app = winsys::launch(&app_exe, &plan.dir);
        if let (Some(drawn), Some(app)) = (drawn, app) {
            drawn.wait(&app, Duration::from_secs(15));
        }
    }
    Ok(())
}

fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as u32;
    ((raw & 0xffff) as i16 as i32, (raw >> 16) as i16 as i32)
}

unsafe extern "system" fn splash_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SplashApp;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let app = &mut *ptr;
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let target = BeginPaint(hwnd, &mut ps);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let w = client.right.max(app.px(WIDTH));
                let h = client.bottom.max(app.px(HEIGHT));
                let mem = CreateCompatibleDC(Some(target));
                let bmp = CreateCompatibleBitmap(target, w, h);
                let old = SelectObject(mem, bmp.into());
                app.paint(mem, w, h);
                let _ = BitBlt(target, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(mem);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_NCHITTEST => {
                let (sx, sy) = lparam_point(lparam);
                let mut pt = windows::Win32::Foundation::POINT { x: sx, y: sy };
                let _ = ScreenToClient(hwnd, &mut pt);
                if app.hit(pt.x, pt.y).is_some() {
                    LRESULT(HTCLIENT as isize)
                } else {
                    LRESULT(HTCAPTION as isize)
                }
            }
            WM_MOUSEMOVE => {
                if !app.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    app.tracking = true;
                }
                let (x, y) = lparam_point(lparam);
                let over = app.hit(x, y);
                if app.hover != over {
                    app.hover = over;
                    app.repaint();
                }
                LRESULT(0)
            }
            draw::WM_MOUSELEAVE => {
                app.tracking = false;
                if app.hover.take().is_some() {
                    app.repaint();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_point(lparam);
                if let Some(button) = app.hit(x, y) {
                    app.pressed = Some(button);
                    SetCapture(hwnd);
                    app.repaint();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_point(lparam);
                let pressed = app.pressed.take();
                let _ = ReleaseCapture();
                app.repaint();
                if let (Some(pressed), Some(over)) = (pressed, app.hit(x, y))
                    && pressed == over
                {
                    app.click(over);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if app.pressed.take().is_some() {
                    app.repaint();
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_ANIM {
                    if !app.is_failed() {
                        app.repaint();
                    }
                } else if wparam.0 == TIMER_COPIED {
                    let _ = KillTimer(Some(hwnd), TIMER_COPIED);
                    app.copied = None;
                    app.repaint();
                }
                LRESULT(0)
            }
            WM_STATE => {
                app.repaint();
                LRESULT(0)
            }
            WM_BRING_FRONT => {
                winsys::bring_to_front(hwnd);
                app.repaint();
                LRESULT(0)
            }
            WM_FINISHED => {
                if app.is_failed() {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                    winsys::bring_to_front(hwnd);
                    app.repaint();
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if app.shared.busy.load(Ordering::Acquire) {
                    app.shared.close_hint.store(true, Ordering::Relaxed);
                    app.repaint();
                } else {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                let _ = KillTimer(Some(hwnd), TIMER_COPIED);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Runs an in-place app update (`--silent --launch`) behind an instant 300x350 dark Win32 splash.
/// Respects `GRAVECORD_SETUP_SPLASH=0` (starts hidden until the user tries to open gravecord again)
/// and `GRAVECORD_SETUP_INACTIVE=1` (shown without stealing focus on autostart).
pub fn run_update(options: Options, exe: &Path, default_dir: PathBuf) -> anyhow::Result<i32> {
    let dir = match &options.dir {
        Some(chosen) => paths::resolve_from_disk(chosen).map_err(anyhow::Error::msg)?,
        None => default_dir,
    };
    let start_inactive = env_is("GRAVECORD_SETUP_INACTIVE", "1");

    winsys::com_init();
    let shared = Arc::new(Shared { full: env_is("GRAVECORD_SETUP_DOWNLOADED", "1"), ..Default::default() });
    let hwnd_slot = Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let wake_slot = hwnd_slot.clone();
    let Some(lock) = winsys::SetupLock::try_claim(&dir, move || {
        let raw = wake_slot.load(Ordering::Acquire);
        if raw != 0 {
            post(HWND(raw as *mut c_void), WM_BRING_FRONT);
        }
    }) else {
        // Another setup is already installing into `dir` and its window was just brought forward.
        return Ok(0);
    };
    if let Ok(mut slot) = shared.lock.lock() {
        *slot = Some(lock);
    }

    let app = Box::new(SplashApp {
        hwnd: HWND::default(),
        scale: Scale(96),
        fonts: Fonts::new(Scale(96)),
        exe: exe.to_path_buf(),
        dir,
        options,
        shared: shared.clone(),
        started: Instant::now(),
        motion: Cell::new(Motion::default().settled(shared.mood(), 0.)),
        drawn_at: Cell::new(0.),
        still: None,
        hover: None,
        pressed: None,
        tracking: false,
        copied: None,
    });

    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return Ok(1);
        };
        let class = w!("GravecordUpdaterSplash");
        let icon = LoadImageW(
            Some(module.into()),
            PCWSTR(std::ptr::without_provenance(1)),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE,
        )
        .ok();
        let class_info = WNDCLASSW {
            lpfnWndProc: Some(splash_proc),
            hInstance: module.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: HICON(icon.map(|h| h.0).unwrap_or_default()),
            ..Default::default()
        };
        let _ = RegisterClassW(&class_info);
        let style = WS_POPUP;
        let app_ptr = Box::into_raw(app);
        let title: Vec<u16> = tr("gravecord Updater").encode_utf16().chain([0]).collect();
        let hwnd = match CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(module.into()),
            Some(app_ptr as *const c_void),
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => {
                drop(Box::from_raw(app_ptr));
                return Ok(1);
            }
        };
        let app = &mut *app_ptr;
        app.hwnd = hwnd;
        hwnd_slot.store(hwnd.0 as isize, Ordering::Release);
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        app.scale = Scale(dpi);
        app.fonts = Fonts::new(app.scale);
        winsys::round_corners(hwnd);

        let w = app.px(WIDTH);
        let h = app.px(HEIGHT);
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
        let _ = SetWindowPos(
            hwnd,
            None,
            x.max(0),
            y.max(0),
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );

        if !start_hidden() {
            let cmd = if start_inactive {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
            if !start_inactive {
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = UpdateWindow(hwnd);
        }

        app.start_worker();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        hwnd_slot.store(0, Ordering::Release);
        if let Ok(mut slot) = shared.lock.lock() {
            *slot = None;
        }
        drop(Box::from_raw(app_ptr));
    }

    Ok(shared.exit_code.load(Ordering::Relaxed) as i32)
}

/// Renders one preview frame of the updater splash to `path` (used for visual verification via
/// `--screenshot <path> --state update-splash | update-splash-error`).
pub fn screenshot(
    path: &Path,
    dpi: Option<u32>,
    progress: Option<u32>,
    version: Option<String>,
    error: Option<String>,
) -> bool {
    let shared = Arc::new(Shared::default());
    if let Some(ver) = version {
        shared.set_version(&ver);
    }
    if let Some(err) = error {
        if let Ok(mut slot) = shared.failed.lock() {
            *slot = Some(Failure::new(&err));
        }
        shared.busy.store(false, Ordering::Relaxed);
    } else if let Some(permille) = progress {
        shared.permille.store(permille.min(1000), Ordering::Relaxed);
        if let Ok(mut d) = shared.detail.lock() {
            *d = "Copying files".into();
        }
    }
    let scale = Scale(dpi.unwrap_or(96) as i32);
    let app = SplashApp {
        hwnd: HWND::default(),
        scale,
        fonts: Fonts::new(scale),
        exe: PathBuf::new(),
        dir: std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default(),
        options: Options::default(),
        shared,
        started: Instant::now(),
        motion: Cell::default(),
        drawn_at: Cell::new(0.),
        still: Some(1.),
        hover: None,
        pressed: None,
        tracking: false,
        copied: None,
    };
    let w = scale.px(WIDTH);
    let h = scale.px(HEIGHT);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return false;
        };
        let old = SelectObject(mem, dib.into());
        app.paint(mem, w, h);
        let _ = GdiFlush();
        let len = (w as usize) * (h as usize) * 4;
        let bgra = std::slice::from_raw_parts(bits as *const u8, len);
        let mut rgba = Vec::with_capacity(len);
        for px in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        SelectObject(mem, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        std::fs::write(path, crate::icon_gen::png(w as u32, h as u32, &rgba)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use dc_release::update_mark::VIEW;

    use super::*;

    #[test]
    fn the_mark_follows_the_install_and_ends_done_or_failed() {
        let shared = Shared::default();
        assert_eq!(shared.mood(), Mood::Searching);
        shared.permille.store(250, Ordering::Relaxed);
        assert_eq!(shared.mood(), Mood::Working(0.25));
        // The last step reports 1000 before the new version is being started.
        shared.permille.store(1000, Ordering::Relaxed);
        assert_eq!(shared.mood(), Mood::Working(1.));
        shared.starting.store(true, Ordering::Relaxed);
        assert_eq!(shared.mood(), Mood::Done);
        *shared.failed.lock().unwrap() = Some(Failure::new("no"));
        assert_eq!(shared.mood(), Mood::Failed);
    }

    #[test]
    fn after_a_download_the_mark_stays_full() {
        let shared = Shared { full: true, ..Default::default() };
        for permille in [INDETERMINATE, 0, 400, 1000] {
            shared.permille.store(permille, Ordering::Relaxed);
            assert_eq!(shared.mood(), Mood::Working(1.));
        }
        assert_eq!(Motion::default().settled(shared.mood(), 0.).level(), 1.);
        shared.starting.store(true, Ordering::Relaxed);
        assert_eq!(shared.mood(), Mood::Done);
    }

    #[test]
    fn the_buttons_of_a_failed_update_hold_their_words_in_every_language() {
        for dpi in [96, 144] {
            let scale = Scale(dpi);
            let fonts = Fonts::new(scale);
            let places = [(24, 146), (154, 218), (224, 276)].map(|(left, right)| scale.rect(left, 290, right, 322));
            let groups = [&["Open gravecord"][..], &["Copy", "Copied", "Failed"], &["Close"]];
            // SAFETY: the screen's device context is only measured with and given back.
            let screen = unsafe { GetDC(None) };
            let width = |font, text: &str| unsafe { draw::text_width(screen, font, text) };
            for language in 0..crate::words::versions("Copy").len() {
                let words = groups.map(|texts| {
                    texts
                        .iter()
                        .map(|text| width(fonts.strong, crate::words::versions(text)[language]))
                        .max()
                        .unwrap()
                });
                let row = share_row(places, words, scale.px(8));
                assert!(row[0].left == places[0].left && row[2].right == places[2].right, "{language}");
                for (rect, wide) in row.iter().zip(words) {
                    assert!(rect.right - rect.left >= wide + scale.px(4), "language {language}: {row:?} for {words:?}");
                }
                assert!(row[0].right < row[1].left && row[1].right < row[2].left, "{language}");
                if language == 0 {
                    assert_eq!(row, places, "English keeps its places");
                }
            }
            for (font, room, texts) in [
                (fonts.strong, WIDTH - 40, &["Update could not finish"][..]),
                (fonts.strong, 240, &["Retry update"]),
                (fonts.heading, WIDTH - 40, &["Installing update\u{2026}", "Starting gravecord\u{2026}"]),
                (
                    fonts.detail,
                    WIDTH - 40,
                    &[
                        "Checking update package\u{2026}",
                        "Closing gravecord\u{2026}",
                        "Launching new version\u{2026}",
                        "Copying files",
                        "Creating shortcuts",
                        "Finishing",
                        "Finishing update \u{2014} please wait\u{2026}",
                    ],
                ),
            ] {
                for text in texts.iter().flat_map(|text| crate::words::versions(text)) {
                    // Most details have the percentage behind them.
                    let text = if font == fonts.detail { format!("{text} \u{2022} 100\u{a0}%") } else { text.to_owned() };
                    assert!(width(font, &text) <= scale.px(room), "{dpi} dpi: {text:?} is {} wide", width(font, &text));
                }
            }
            unsafe { ReleaseDC(None, screen) };
        }
    }

    #[test]
    fn the_mark_fits_above_the_text_in_both_states() {
        let bottom = |top: i32, unit: i32| top as f32 + VIEW[3] * unit as f32;
        assert!(bottom(MARK_TOP, MARK_UNIT) <= 224.);
        assert!(bottom(FAILED_MARK_TOP, FAILED_MARK_UNIT) <= 94.);
        assert!(VIEW[2] * (MARK_UNIT as f32) < WIDTH as f32);
    }
}
