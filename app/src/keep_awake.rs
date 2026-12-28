//! Keeps the display on while a call shows video: `blockDisplaySleep` of the official client's
//! `CallDisplaySleepManager` (module 451099, Electron's `prevent-display-sleep`).

use std::cell::Cell;

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
}

/// Holds the display on, or lets it sleep again. Called every second of a call; only a change reaches the system.
pub(crate) fn hold(on: bool) {
    if HELD.replace(on) != on && !crate::inert::on() {
        system::hold(on);
    }
}

#[cfg(windows)]
mod system {
    use std::cell::RefCell;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Power::{
        PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
        PowerRequestSystemRequired, PowerSetRequest,
    };
    use windows::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows::core::{Owned, PWSTR};

    thread_local! {
        static REQUEST: RefCell<Option<Owned<HANDLE>>> = const { RefCell::new(None) };
    }

    /// The reason `powercfg /requests` prints.
    fn create() -> windows::core::Result<Owned<HANDLE>> {
        let mut reason: Vec<u16> = "Video in a call\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        // SAFETY: the context and its zero-ended string outlive the call, which copies them; the handle is ours.
        unsafe { Ok(Owned::new(PowerCreateRequest(&raw const context)?)) }
    }

    pub(super) fn hold(on: bool) {
        REQUEST.with_borrow_mut(|request| {
            if request.is_none() && on {
                *request = create()
                    .inspect_err(|error| tracing::warn!("no power request: {error}"))
                    .ok();
            }
            let Some(request) = request else { return };
            for kind in [PowerRequestDisplayRequired, PowerRequestSystemRequired] {
                // SAFETY: a live handle of `PowerCreateRequest`.
                let done = unsafe {
                    if on {
                        PowerSetRequest(**request, kind)
                    } else {
                        PowerClearRequest(**request, kind)
                    }
                };
                if let Err(error) = done {
                    tracing::warn!("power request {kind:?} {on}: {error}");
                }
            }
        });
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn windows_takes_and_gives_back_the_request() {
            use super::*;
            let request = create().unwrap();
            // SAFETY: a live handle of `PowerCreateRequest`.
            unsafe {
                PowerSetRequest(*request, PowerRequestDisplayRequired).unwrap();
                PowerClearRequest(*request, PowerRequestDisplayRequired).unwrap();
                assert!(PowerClearRequest(*request, PowerRequestDisplayRequired).is_err());
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::sync::OnceLock;
    use std::sync::mpsc::{Receiver, Sender, channel};

    const SERVICE: &str = "org.freedesktop.ScreenSaver";

    /// The desktop drops an inhibition whose connection ends, so one thread keeps it.
    fn serve(wanted: &Receiver<bool>) {
        let Ok(bus) = zbus::blocking::Connection::session() else {
            return;
        };
        let call = |method: &str, body: &dyn Fn() -> zbus::Result<zbus::Message>| {
            body()
                .inspect_err(|error| tracing::warn!("screen saver {method}: {error}"))
                .ok()
        };
        let mut cookie: Option<u32> = None;
        while let Ok(on) = wanted.recv() {
            if on && cookie.is_none() {
                cookie = call("Inhibit", &|| {
                    bus.call_method(
                        Some(SERVICE),
                        "/org/freedesktop/ScreenSaver",
                        Some(SERVICE),
                        "Inhibit",
                        &("gravecord", "Video in a call"),
                    )
                })
                .and_then(|answer| answer.body().deserialize().ok());
            } else if !on && let Some(held) = cookie.take() {
                call("UnInhibit", &|| {
                    bus.call_method(
                        Some(SERVICE),
                        "/org/freedesktop/ScreenSaver",
                        Some(SERVICE),
                        "UnInhibit",
                        &(held,),
                    )
                });
            }
        }
    }

    pub(super) fn hold(on: bool) {
        static THREAD: OnceLock<Option<Sender<bool>>> = OnceLock::new();
        let sender = THREAD.get_or_init(|| {
            let (sender, wanted) = channel();
            std::thread::Builder::new()
                .name("keep-awake".to_owned())
                .spawn(move || serve(&wanted))
                .ok()
                .map(|_| sender)
        });
        if let Some(sender) = sender {
            let _ = sender.send(on);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    pub(super) fn hold(_: bool) {}
}
