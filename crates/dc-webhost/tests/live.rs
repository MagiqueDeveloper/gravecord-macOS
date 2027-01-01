//! The captcha page and the relay against a real WebView2, on a hidden owner window. Ignored by default: it needs
//! WebView2 and the network, and it must run on the hidden desktop (`cargo xtask headless <test exe> --ignored`), never
//! on the visible one.
//!
//! No captcha is solved here. The widget is rendered with hCaptcha's published test sitekey and left alone (nothing
//! clicks it), and the relay is shown to pass a fake token that the test's own page posts.

#![cfg(windows)]

use dc_webhost::{CaptchaEvent, HostEvent, WebHost, captcha_event};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use std::num::NonZeroIsize;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    TranslateMessage, WS_OVERLAPPED, WS_VISIBLE,
};
use windows::core::w;

/// The priority classes of the WebView2 browser process this process started and of what that one started.
fn view_classes() -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut views = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: walks a snapshot and reads classes through handles opened and closed here.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).expect("snapshot");
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let name = String::from_utf16_lossy(&entry.szExeFile);
            if name.trim_end_matches('\0') == "msedgewebview2.exe" {
                views.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        let browser = views.iter().find(|view| view.1 == std::process::id());
        let browser = browser.expect("a browser process").0;
        views
            .iter()
            .filter(|view| view.0 == browser || view.1 == browser)
            .filter_map(|view| {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, view.0).ok()?;
                let class = GetPriorityClass(handle);
                let _ = CloseHandle(handle);
                Some(class)
            })
            .collect()
    }
}

/// A desktop Chromium user agent for the captcha page.
const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36";

/// The owner window the surfaces need, shown on the hidden desktop the test runs on.
struct Owner(windows::Win32::Foundation::HWND);

impl Owner {
    fn new() -> Self {
        Self::sized(400, 300)
    }

    fn sized(width: i32, height: i32) -> Self {
        // SAFETY: a plain STATIC window on this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!("owner"),
                // Shown (on the hidden desktop this runs on): a surface owned by a hidden window stays hidden too.
                WS_OVERLAPPED | WS_VISIBLE,
                0,
                0,
                width,
                height,
                None,
                None,
                None,
                None,
            )
        }
        .expect("owner window");
        Self(hwnd)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: made on this thread.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(NonZeroIsize::new(self.0.0 as isize).expect("handle"));
        // SAFETY: the window lives as long as the owner.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

/// Progress lines go to the file named by `GRAVECORD_TEST_LOG` too: on the hidden desktop the console output is lost.
fn note(line: &str) {
    eprintln!("step: {line}");
    if let Some(path) = std::env::var_os("GRAVECORD_TEST_LOG") {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

/// The crate's own debug lines go to the same log file.
fn log_steps() {
    let Some(path) = std::env::var_os("GRAVECORD_TEST_LOG") else {
        return;
    };
    let writer = move || {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .expect("log file")
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(writer)
        .try_init();
}

/// The owner's thread must keep pumping: the surface's popup is owned by this window, and showing it sends messages here.
fn pump_owner() {
    let mut message = MSG::default();
    // SAFETY: plain message loop calls on the thread that made the owner window.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn wait_for(
    host: &WebHost,
    within: Duration,
    want: impl Fn(&HostEvent) -> bool,
) -> Option<HostEvent> {
    let start = Instant::now();
    while start.elapsed() < within {
        pump_owner();
        for event in host.poll() {
            note(&format!("event: {event:?}"));
            if let HostEvent::Failed(why) = &event {
                panic!("the surface failed: {why}");
            }
            if want(&event) {
                return Some(event);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
#[ignore = "needs WebView2 and network; run on the hidden desktop"]
fn the_captcha_page_loads_and_the_relay_passes_a_fake_token() {
    log_steps();
    let owner = Owner::new();
    note("owner window made");
    // WebView2's setup can wait on the owner's thread for good on a desktop it cannot use: end the run, never hang.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(120));
        note("watchdog: the surface never came up");
        std::process::exit(3);
    });
    let dir = std::env::temp_dir().join(format!("gravecord-webhost-test-{}", std::process::id()));

    // hCaptcha's public test sitekey. The widget renders; nobody clicks it.
    // `GRAVECORD_TEST_SITEKEY` and `GRAVECORD_TEST_DATA_DIR` reproduce a given challenge and profile; the default is
    // hCaptcha's test sitekey in a new folder.
    let sitekey = std::env::var("GRAVECORD_TEST_SITEKEY")
        .unwrap_or_else(|_| "10000000-ffff-ffff-ffff-000000000001".to_owned());
    let captcha_dir = std::env::var_os("GRAVECORD_TEST_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dir.join("captcha"));
    note(&format!(
        "sitekey {sitekey}, data in {}",
        captcha_dir.display()
    ));
    let host = WebHost::captcha(
        &owner,
        captcha_dir,
        dc_webhost::Placement::whole(dc_webhost::Area::logical((0., 0., 302., 78.), 1.)),
        &sitekey,
        Some("test-rqdata"),
        false,
        Some(AGENT),
    )
    .expect("captcha surface");
    note("captcha surface made");
    note("waiting for the widget");
    let rendered = wait_for(&host, Duration::from_secs(40), |event| {
        captcha_event(event) == Some(CaptchaEvent::Rendered)
    });
    if rendered.is_none() {
        // The surface thread may still be inside WebView2's setup: dropping the host would wait for it.
        note("the widget did not report in time");
        std::mem::forget(host);
        std::process::exit(2);
    }
    assert!(
        rendered.is_some(),
        "the widget page did not report a rendered widget"
    );
    assert!(
        host.poll()
            .iter()
            .all(|event| !matches!(captcha_event(event), Some(CaptchaEvent::Solved(_)))),
        "nothing may solve it"
    );
    note("widget rendered");
    // A picture of the widget, for whoever runs this: the page draws it a moment after it says it rendered.
    if let Some(path) = std::env::var_os("GRAVECORD_TEST_PNG") {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            pump_owner();
            std::thread::sleep(Duration::from_millis(50));
        }
        host.capture();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            pump_owner();
            if let Some(png) = host.take_still() {
                std::fs::write(&path, png).expect("picture written");
                note("picture saved");
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    drop(host);

    // The relay passes what a framed page posts, under that page's own origin, which is never the captcha origin.
    let relay = WebHost::new(
        &owner,
        dir.join("relay"),
        dc_webhost::Placement::whole(dc_webhost::Area::logical((0., 0., 300., 200.), 1.)),
    )
    .expect("relay surface");
    wait_for(&relay, Duration::from_secs(20), |event| {
        matches!(event, HostEvent::Ready)
    })
    .expect("relay ready");
    note("relay ready");
    relay
        .open("data:text/html,<script>parent.postMessage({token:'FAKE-RELAY-TOKEN'},'*')</script>");
    note("relay posted");
    let message = wait_for(&relay, Duration::from_secs(20), |event| {
        matches!(event, HostEvent::Message { .. })
    })
    .expect("the relay passed the message");
    let HostEvent::Message { data, .. } = &message else {
        unreachable!()
    };
    assert_eq!(data["token"], "FAKE-RELAY-TOKEN");
    assert_eq!(
        captcha_event(&message),
        None,
        "a framed page's message is not a captcha answer"
    );
    note("relay passed the fake token");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A runtime that cannot start must say so: run with `WEBVIEW2_BROWSER_EXECUTABLE_FOLDER` naming an empty folder, or
/// with `GRAVECORD_TEST_DATA_DIR` naming a folder that cannot be written. Exits 0 when the surface reported a failure,
/// 2 when the widget rendered after all, 3 when nothing was reported.
#[test]
#[ignore = "needs a broken WebView2 setup; run on the hidden desktop"]
fn a_runtime_that_cannot_start_reports_a_failure() {
    log_steps();
    let owner = Owner::new();
    note(&format!("runtime: {:?}", dc_webhost::runtime()));
    let dir = std::env::var_os("GRAVECORD_TEST_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("gravecord-webhost-fail-{}", std::process::id()))
        });
    note(&format!("data dir: {}", dir.display()));
    let host = WebHost::captcha(
        &owner,
        dir,
        dc_webhost::Placement::whole(dc_webhost::Area::logical((0., 0., 302., 78.), 1.)),
        "10000000-ffff-ffff-ffff-000000000001",
        None,
        false,
        Some(AGENT),
    )
    .expect("the surface thread starts");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        pump_owner();
        for event in host.poll() {
            note(&format!("after {:?}: {event:?}", start.elapsed()));
            if let HostEvent::Failed(_) = event {
                std::mem::forget(host);
                std::process::exit(0);
            }
            if captcha_event(&event) == Some(CaptchaEvent::Rendered) {
                std::mem::forget(host);
                std::process::exit(2);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    note("nothing reported in 60 s");
    std::mem::forget(host);
    std::process::exit(3);
}

/// A page whose hCaptcha script never arrives (run with
/// `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--host-resolver-rules=MAP js.hcaptcha.com 10.255.255.1`): the widget never
/// reports, and once the host is dropped its window leaves the screen at once. Exits 0 when the window went within
/// 2 s, 4 when it stayed.
#[test]
#[ignore = "needs a blocked hCaptcha host; run on the hidden desktop"]
fn a_stuck_page_leaves_the_screen_when_dropped() {
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};
    log_steps();
    let owner = Owner::new();
    let dir = std::env::temp_dir().join(format!("gravecord-webhost-stuck-{}", std::process::id()));
    let host = WebHost::captcha(
        &owner,
        dir,
        dc_webhost::Placement::whole(dc_webhost::Area::logical((0., 0., 302., 78.), 1.)),
        "a9b5fb07-92ff-493f-86fe-352a2803b3df",
        None,
        false,
        Some(AGENT),
    )
    .expect("captcha surface");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        pump_owner();
        for event in host.poll() {
            note(&format!("event: {event:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let shown = host.shown();
    note(&format!("before drop: {shown:?}"));
    let window = windows::Win32::Foundation::HWND(shown.window as *mut std::ffi::c_void);
    drop(host);
    let dropped = Instant::now();
    while dropped.elapsed() < Duration::from_secs(10) {
        pump_owner();
        // SAFETY: reads of a window handle; a destroyed one reads as not a window.
        let (alive, visible) = unsafe {
            (
                IsWindow(Some(window)).as_bool(),
                IsWindowVisible(window).as_bool(),
            )
        };
        if !alive || !visible {
            note(&format!(
                "gone after {:?} (alive {alive})",
                dropped.elapsed()
            ));
            std::process::exit(if dropped.elapsed() < Duration::from_secs(2) {
                0
            } else {
                4
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    note("the window stayed on screen for 10 s after the drop");
    std::process::exit(4);
}

/// The image challenge opens in a surface grown to hold it: the widget renders in the 302 x 78 slot, the test opens the
/// challenge (`hcaptcha.execute`, as a click on the checkbox does), the app's answer to `Challenge(true)` is to spread
/// the surface over the window with the checkbox kept in its slot, and the page centres the challenge and dims the rest. `GRAVECORD_TEST_PNG` names the picture
/// before; the one after has `-open` added. Nothing is solved.
#[test]
#[ignore = "needs WebView2 and network; run on the hidden desktop"]
fn the_challenge_opens_in_a_surface_grown_to_hold_it() {
    log_steps();
    let owner = Owner::sized(1000, 900);
    let sitekey = std::env::var("GRAVECORD_TEST_SITEKEY")
        .unwrap_or_else(|_| "10000000-ffff-ffff-ffff-000000000001".to_owned());
    let dir = std::env::temp_dir().join(format!(
        "gravecord-webhost-challenge-{}",
        std::process::id()
    ));
    let slot =
        dc_webhost::Placement::whole(dc_webhost::Area::logical((349., 528.5, 302., 78.), 1.));
    let host = WebHost::captcha(&owner, dir, slot, &sitekey, None, false, Some(AGENT))
        .expect("captcha surface");
    let picture = |host: &WebHost, suffix: &str| {
        let Some(path) = std::env::var_os("GRAVECORD_TEST_PNG") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let path = path.with_file_name(format!(
            "{}{suffix}.png",
            path.file_stem().unwrap_or_default().to_string_lossy()
        ));
        host.capture();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            pump_owner();
            if let Some(png) = host.take_still() {
                std::fs::write(&path, png).expect("picture written");
                note(&format!("picture saved: {}", path.display()));
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let rendered = wait_for(&host, Duration::from_secs(40), |event| {
        captcha_event(event) == Some(CaptchaEvent::Rendered)
    });
    if rendered.is_none() {
        note("the widget did not report in time");
        std::mem::forget(host);
        std::process::exit(2);
    }
    std::thread::sleep(Duration::from_secs(2));
    picture(&host, "");
    host.evaluate("hcaptcha.execute(window.captchaId)");
    let mut opened = wait_for(&host, Duration::from_secs(15), |event| {
        matches!(
            captcha_event(event),
            Some(CaptchaEvent::Challenge(true) | CaptchaEvent::Solved(_))
        )
    });
    if opened
        .as_ref()
        .is_some_and(|event| matches!(captcha_event(event), Some(CaptchaEvent::Solved(_))))
    {
        // hCaptcha let this run pass without a challenge (test keys always do): a stand-in frame of the challenge's
        // shape, addressed as hCaptcha addresses it, shows how the page places it.
        note("passed without a challenge: a stand-in challenge frame is placed instead");
        host.evaluate(
            "const d=document.createElement('div');d.style.cssText='position:absolute;top:0;left:0';             const f=document.createElement('iframe');f.src='about:blank#frame=challenge';             f.style.cssText='width:400px;height:600px;border:0;background:#fff';             d.appendChild(f);document.body.appendChild(d);tell({challenge:true})",
        );
        opened = wait_for(&host, Duration::from_secs(15), |event| {
            captcha_event(event) == Some(CaptchaEvent::Challenge(true))
        });
    }
    if opened.is_none() {
        note("no challenge opened");
        std::mem::forget(host);
        std::process::exit(5);
    }
    // As the login dialog does: the surface spreads over the window and the checkbox keeps its slot.
    host.set_placement(dc_webhost::Placement::whole(dc_webhost::Area::logical(
        (0., 0., 1000., 900.),
        1.,
    )));
    host.evaluate("slotAt(349,528.5)");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        pump_owner();
        for event in host.poll() {
            note(&format!("event: {event:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    note(&format!("grown: {:?}", host.shown()));
    picture(&host, "-open");
    note("challenge shown");
    std::mem::forget(host);
    std::process::exit(0);
}

/// An app in the background runs at the idle class, and the processes of a view made then start with it.
#[test]
#[ignore = "needs WebView2; run on the hidden desktop"]
fn a_view_made_in_the_background_does_not_stay_at_idle_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, SetPriorityClass,
    };
    let dir = std::env::temp_dir().join(format!("gravecord-webhost-idle-{}", std::process::id()));
    let owner = Owner::new();
    // SAFETY: sets this test process's own class.
    unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) }.unwrap();
    let place = dc_webhost::Area::logical((0., 0., 300., 200.), 1.);
    let host = WebHost::new(&owner, dir.clone(), dc_webhost::Placement::whole(place)).unwrap();
    let ready = wait_for(&host, Duration::from_secs(30), |event| {
        *event == HostEvent::Ready
    });
    // SAFETY: as above.
    unsafe { SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS) }.unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let classes = view_classes();
    note(&format!("classes {classes:x?}"));
    drop(host);
    std::thread::sleep(Duration::from_secs(2));
    let _ = std::fs::remove_dir_all(dir);
    assert!(ready.is_some());
    assert!(classes.len() > 1);
    assert!(!classes.contains(&IDLE_PRIORITY_CLASS.0), "{classes:x?}");
}

/// An activity's page never gets a key the app has a shortcut for, and gets the others. With `GRAVECORD_TEST_PNG` the
/// picture of its faded edges is kept.
#[test]
#[ignore = "needs WebView2; run on the hidden desktop"]
fn an_activitys_page_leaves_the_app_its_shortcuts_and_fades_at_its_edges() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    };
    use windows::core::BOOL;
    unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the list of the call below.
        unsafe { (*(found.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    log_steps();
    let dir = std::env::temp_dir().join(format!("gravecord-webhost-keys-{}", std::process::id()));
    let owner = Owner::new();
    let place = dc_webhost::Area::logical((0., 0., 320., 180.), 1.);
    let host = WebHost::new_with_youtube(
        &owner,
        dir.clone(),
        dc_webhost::Placement::whole(place),
        dc_webhost::YoutubeEmbedPolicy::default(),
        |press| press.key == "f7",
    )
    .expect("the surface");
    let within = Duration::from_secs(30);
    wait_for(&host, within, |event| *event == HostEvent::Ready).expect("ready");
    host.open(
        "data:text/html,<body style='margin:0;background:white'><script>\
         onkeydown=e=>parent.postMessage({key:e.key},'*');focus()</script>",
    );
    wait_for(&host, within, |event| *event == HostEvent::Loaded).expect("loaded");
    let popup = HWND(host.shown().window as *mut _);
    let mut views: Vec<HWND> = Vec::new();
    // SAFETY: fills the list above, and posts a click and two keys to the windows of this test's own page.
    unsafe {
        let _ = EnumChildWindows(Some(popup), Some(collect), LPARAM(&raw mut views as isize));
        let middle = LPARAM(160 | 90 << 16);
        for view in &views {
            let _ = PostMessageW(Some(*view), WM_LBUTTONDOWN, WPARAM(1), middle);
            let _ = PostMessageW(Some(*view), WM_LBUTTONUP, WPARAM(0), middle);
        }
        // The keys go where Windows sends them, to the window with the keyboard. The page's windows are another process's.
        let has_keyboard = |view: &HWND| {
            let mut thread = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let id = GetWindowThreadProcessId(*view, None);
            id != GetWindowThreadProcessId(popup, None)
                && GetGUIThreadInfo(id, &mut thread).is_ok()
                && thread.hwndFocus == *view
        };
        let end = Instant::now() + Duration::from_secs(10);
        let page = loop {
            pump_owner();
            if let Some(view) = views.iter().copied().find(has_keyboard) {
                break view;
            }
            assert!(Instant::now() < end, "the page has no keyboard");
            std::thread::sleep(Duration::from_millis(50));
        };
        // F7, then F8, each with its scan code.
        for (key, scan) in [(0x76, 0x41), (0x77, 0x42)] {
            let down = LPARAM(1 | scan << 16);
            let _ = PostMessageW(Some(page), WM_KEYDOWN, WPARAM(key), down);
            let up = LPARAM(down.0 | 0b11 << 30);
            let _ = PostMessageW(Some(page), WM_KEYUP, WPARAM(key), up);
        }
    }
    let app = std::cell::RefCell::new(Vec::new());
    let heard = wait_for(&host, within, |event| {
        if let HostEvent::Shortcut(press) = event {
            app.borrow_mut().push(press.key.clone());
        }
        matches!(event, HostEvent::Message { .. })
    });
    let Some(HostEvent::Message { data, .. }) = heard else {
        panic!("the page heard no key");
    };
    assert_eq!(data["key"], "F8", "F7 is not the page's");
    assert_eq!(app.into_inner(), ["f7"]);

    host.round_corners(8., 8.);
    host.fade_edges(true);
    std::thread::sleep(Duration::from_millis(600));
    host.capture();
    let end = Instant::now() + Duration::from_secs(10);
    let png = loop {
        pump_owner();
        if let Some(png) = host.take_still() {
            break png;
        }
        assert!(Instant::now() < end, "no picture");
        std::thread::sleep(Duration::from_millis(50));
    };
    if let Some(path) = std::env::var_os("GRAVECORD_TEST_PNG") {
        std::fs::write(path, png).expect("the picture");
    }
    drop(host);
    std::thread::sleep(Duration::from_secs(1));
    let _ = std::fs::remove_dir_all(dir);
}

/// The mouse's back and forward buttons over an activity come to the app. The page hears nothing of them and stays where
/// it is in its own history, though it has a step to go back to.
#[test]
#[ignore = "needs WebView2; run on the hidden desktop"]
fn an_activitys_page_leaves_the_app_the_back_and_forward_buttons() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };
    use windows::core::BOOL;
    unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the list of the call below.
        unsafe { (*(found.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    log_steps();
    let dir = std::env::temp_dir().join(format!("gravecord-webhost-back-{}", std::process::id()));
    let owner = Owner::new();
    let place = dc_webhost::Area::logical((0., 0., 320., 180.), 1.);
    let host = WebHost::new_with_youtube(
        &owner,
        dir.clone(),
        dc_webhost::Placement::whole(place),
        dc_webhost::YoutubeEmbedPolicy::default(),
        |_| false,
    )
    .expect("the surface");
    let within = Duration::from_secs(30);
    wait_for(&host, within, |event| *event == HostEvent::Ready).expect("ready");
    // The first click adds a step to the page's history. Every click says which step it is on.
    host.open(
        "data:text/html,<body style='margin:0;background:white'><script>\
         const say=(what,button)=>parent.postMessage({what,button,step:history.state},'*');\
         for(const kind of ['pointerdown','pointerup','mousedown','mouseup','auxclick','click'])\
         addEventListener(kind,e=>{if(kind=='click'&&!history.state)history.pushState(1,'');\
         if(kind=='click'||e.button>2)say(kind,e.button)},true);\
         onpopstate=()=>say('popstate',null)</script>",
    );
    wait_for(&host, within, |event| *event == HostEvent::Loaded).expect("loaded");
    let popup = HWND(host.shown().window as *mut _);
    let mut views: Vec<HWND> = Vec::new();
    // SAFETY: fills the list above.
    unsafe {
        let _ = EnumChildWindows(Some(popup), Some(collect), LPARAM(&raw mut views as isize));
    }
    let post_to = |view: HWND, message: u32, buttons: usize| {
        // SAFETY: posts a press to a window of this test's own page.
        unsafe {
            let _ = PostMessageW(Some(view), message, WPARAM(buttons), LPARAM(160 | 90 << 16));
        }
    };
    let clicked = |event: &HostEvent| {
        matches!(event, HostEvent::Message { data, .. } if data["what"] == "click")
    };
    // Of the view's windows one takes the pointer's messages: the one whose click the page hears.
    let view = views
        .iter()
        .copied()
        .cycle()
        .take(views.len() * 5)
        .find(|view| {
            post_to(*view, WM_LBUTTONDOWN, 1);
            post_to(*view, WM_LBUTTONUP, 0);
            wait_for(&host, Duration::from_secs(1), clicked).is_some()
        })
        .expect("the page hears no click");
    note(&format!("the pointer's window is {view:?} of {views:?}"));
    let post = |message: u32, buttons: usize| post_to(view, message, buttons);
    let seen = std::cell::RefCell::new(Vec::new());
    let note_all = |event: &HostEvent| {
        seen.borrow_mut().push(event.clone());
        false
    };
    // Each button with its bit held, in the high word which button it is.
    for (button, held) in [(1usize, 0x20usize), (2, 0x40)] {
        post(WM_XBUTTONDOWN, button << 16 | held);
        post(WM_XBUTTONUP, button << 16);
        // Going back takes the page a moment.
        wait_for(&host, Duration::from_secs(2), note_all);
    }
    assert_eq!(
        seen.into_inner(),
        [
            HostEvent::History { back: true },
            HostEvent::History { back: false }
        ]
    );
    post(WM_LBUTTONDOWN, 1);
    post(WM_LBUTTONUP, 0);
    let last = wait_for(&host, within, clicked).expect("the last click");
    let HostEvent::Message { data, .. } = last else {
        unreachable!()
    };
    assert_eq!(data["step"], 1, "the page went back by itself");
    drop(host);
    std::thread::sleep(Duration::from_secs(1));
    let _ = std::fs::remove_dir_all(dir);
}

/// YouTube's player answers the messages of `youtube_player` and does what they say. Its sound is off twice: by the
/// address and by the view.
#[test]
#[ignore = "needs WebView2 and network; run on the hidden desktop"]
fn youtubes_player_obeys_the_messages_and_reports_it() {
    use dc_webhost::youtube_player::{Command, EVENTS, ORIGINS, Report, report};
    const PLAYING: i64 = 1;
    const PAUSED: i64 = 2;
    log_steps();
    let owner = Owner::sized(900, 700);
    let dir = std::env::temp_dir().join("gravecord-webhost-youtube");
    let area = dc_webhost::Area {
        x: 0.,
        y: 0.,
        width: 432.,
        height: 243.,
    };
    let url = "https://www.youtube.com/embed/dQw4w9WgXcQ?autoplay=1&mute=1&controls=0&enablejsapi=1\
               &origin=https%3A%2F%2Fdiscord.com&playsinline=1";
    let host = WebHost::youtube_player(
        &owner,
        dir,
        dc_webhost::Placement::whole(area),
        url,
        dc_webhost::YoutubeEmbedPolicy::default(),
        8.,
        true,
    )
    .expect("the player opens");
    let send = |command: Command| host.post(&command.message(), ORIGINS[0]);
    let listen = |until: &mut dyn FnMut(&Report) -> bool, what: &str| {
        let end = Instant::now() + Duration::from_secs(90);
        while Instant::now() < end {
            pump_owner();
            std::thread::sleep(Duration::from_millis(20));
            for event in host.poll() {
                if let HostEvent::Message { origin, data } = &event
                    && let Some(said) = report(origin, data)
                    && until(&said)
                {
                    note(what);
                    return;
                }
            }
        }
        panic!("not reported: {what}");
    };
    let answered = (0..120).any(|_| {
        send(Command::Listen);
        pump_owner();
        std::thread::sleep(Duration::from_millis(250));
        let events = host.poll();
        events
            .iter()
            .any(|event| matches!(event, HostEvent::Message { .. }))
    });
    assert!(answered, "the player says nothing");
    for event in EVENTS {
        send(Command::Subscribe(event));
    }
    // Advertisements before it are waited out.
    listen(
        &mut |said| match said {
            Report::State(state) => *state == PLAYING,
            Report::Info(info) => info.state == Some(PLAYING),
            _ => false,
        },
        "it plays",
    );
    send(Command::Pause);
    listen(&mut |said| *said == Report::State(PAUSED), "it is paused");
    send(Command::Seek(60.));
    let near = |info: &dc_webhost::youtube_player::Info| {
        info.position.is_some_and(|position| (position - 60.).abs() < 2.)
    };
    listen(
        &mut |said| matches!(said, Report::Info(info) if near(info)),
        "it stands at 60 seconds",
    );
    send(Command::Rate(1.5));
    listen(
        &mut |said| matches!(said, Report::Info(info) if info.rate == Some(1.5)),
        "it runs at one and a half",
    );
    send(Command::Volume(40));
    listen(
        &mut |said| matches!(said, Report::Info(info) if info.volume == Some(40.)),
        "its volume is 40",
    );
}
