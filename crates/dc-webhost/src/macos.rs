//! WKWebView must be created and used on the AppKit main thread. The native views stay here and the app
//! talks to them through the same command and event channels as the Windows host.

use super::{
    ACTIVITY_RELAY_URL, CAPTCHA_URL, Command, Error, HostEvent, KeyPress, Page, Placement, Px,
    RELAY_SCRIPT, Rgb, STILL_EVERY, Shown, StillSlot, TRANSPARENT_STYLE_SCRIPT, Waker, WebHost,
    layout, player_url, relay_event, youtube,
};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, Weak},
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventMask,
    NSEventModifierFlags, NSImage, NSView,
};
use objc2_foundation::{
    NSDictionary, NSError, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use uuid::Uuid;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{Rect, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewExtMacOS};

thread_local! {
    static SURFACES: RefCell<HashMap<usize, Surface>> = RefCell::default();
}

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

pub(super) struct Wake {
    id: usize,
    pending: Arc<AtomicBool>,
}

impl Wake {
    pub(super) fn schedule(&self) {
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.id;
        let pending = self.pending.clone();
        DispatchQueue::main().exec_async(move || {
            pending.store(false, Ordering::Release);
            SURFACES.with_borrow_mut(|surfaces| {
                if let Some(surface) = surfaces.get_mut(&id)
                    && !surface.update()
                {
                    surfaces.remove(&id);
                }
            });
        });
    }
}

/// AppKit clips the webview to this subview, leaving the original web page at its full size.
struct ClipView(Retained<GravecordClipView>);

define_class!(
    // SAFETY: The view and all its hit testing are confined to the AppKit main thread.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = std::cell::Cell<bool>]
    struct GravecordClipView;

    impl GravecordClipView {
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> Option<Retained<NSView>> {
            if self.ivars().get() {
                None
            } else {
                // SAFETY: Forward NSView's hitTest: with the original point.
                unsafe { msg_send![super(self), hitTest: point] }
            }
        }
    }
);

pub(super) fn bring_to_front(window: &impl HasWindowHandle) {
    if MainThreadMarker::new().is_some()
        && let Ok(handle) = window.window_handle()
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        // SAFETY: The caller lends its live AppKit view on the main thread.
        let parent = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        if let Some(window) = parent.window() {
            window.makeKeyAndOrderFront(None);
            window.makeFirstResponder(Some(parent));
        }
    }
}

impl HasWindowHandle for ClipView {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = AppKitWindowHandle::new(NonNull::from(&*self.0).cast());
        // SAFETY: this handle is borrowed from the view owned by self, on the AppKit thread.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(handle)) })
    }
}

impl Drop for ClipView {
    fn drop(&mut self) {
        self.0.removeFromSuperview();
    }
}

/// Only native key presses with focus inside this WebKit view can reach GPUI.
struct PageKeys(Retained<objc2::runtime::AnyObject>);

fn activity_key(event: &NSEvent) -> Option<KeyPress> {
    let flags = event.modifierFlags();
    let platform = flags.contains(NSEventModifierFlags::Command);
    let ctrl = flags.contains(NSEventModifierFlags::Control);
    let alt = flags.contains(NSEventModifierFlags::Option);
    if !platform && !ctrl && !alt {
        return None;
    }
    let key = match event.keyCode() {
        0x30 => "tab".to_owned(),
        0x7b => "left".to_owned(),
        0x7c => "right".to_owned(),
        0x7d => "down".to_owned(),
        0x7e => "up".to_owned(),
        0x74 => "pageup".to_owned(),
        0x79 => "pagedown".to_owned(),
        // Option with a printable key belongs to text input in the page.
        _ if alt && !ctrl && !platform => return None,
        _ => {
            // Keep Shift in the modifiers, so Command-Shift-] uses the same key as Command-].
            let text = event
                .charactersByApplyingModifiers(flags & NSEventModifierFlags::Command)?
                .to_string();
            let mut chars = text.chars();
            let ch = chars.next()?;
            if ch.is_control() || chars.next().is_some() {
                return None;
            }
            ch.to_ascii_lowercase().to_string()
        }
    };
    Some(KeyPress {
        platform,
        ctrl,
        alt,
        shift: flags.contains(NSEventModifierFlags::Shift),
        key,
    })
}

impl PageKeys {
    fn install(
        clip: &NSView,
        parent: &NSView,
        sender: std::sync::mpsc::Sender<HostEvent>,
        shortcut: Option<fn(&KeyPress) -> bool>,
    ) -> Option<Self> {
        let clip = Weak::new(clip);
        let parent = Weak::new(parent);
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit supplies a live key-down event for the duration of the callback.
            let key = unsafe { event.as_ref() };
            let Some(clip) = clip.load() else {
                return event.as_ptr();
            };
            let Some(window) = clip.window() else {
                return event.as_ptr();
            };
            if window.windowNumber() != key.windowNumber() || !owns_focus(&clip, &window) {
                return event.as_ptr();
            }
            if let Some(shortcut) = shortcut {
                if let Some(press) = activity_key(key).filter(shortcut) {
                    if !key.isARepeat() {
                        let _ = sender.send(HostEvent::Shortcut(press));
                    }
                    return std::ptr::null_mut();
                }
            } else if key.keyCode() == 0x35
                && !key.modifierFlags().intersects(
                    NSEventModifierFlags::Control
                        | NSEventModifierFlags::Option
                        | NSEventModifierFlags::Command,
                )
                && let Some(parent) = parent.load()
            {
                window.makeFirstResponder(Some(&parent));
                let _ = sender.send(HostEvent::Escape);
                return std::ptr::null_mut();
            }
            event.as_ptr()
        });
        // SAFETY: the handler returns the original event or null. AppKit copies the block.
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler)
        }
        .map(Self)
    }
}

impl Drop for PageKeys {
    fn drop(&mut self) {
        // SAFETY: this token belongs to the local monitor installed above, removed exactly once.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

fn owns_focus(clip: &NSView, window: &objc2_app_kit::NSWindow) -> bool {
    window
        .firstResponder()
        .and_then(|responder| responder.downcast::<NSView>().ok())
        .is_some_and(|view| view.isDescendantOf(clip))
}

struct Surface {
    _page_keys: Option<PageKeys>,
    view: WebView,
    clip: ClipView,
    parent: Weak<NSView>,
    commands: Receiver<Command>,
    placement: Placement,
    wanted: bool,
    shown: Arc<Mutex<Shown>>,
    still: StillSlot,
    local_page: Option<(String, String)>,
    is_relay: bool,
    draws_covered: bool,
}

fn profile_store_identifier(data_dir: &Path) -> [u8; 16] {
    // Keep this namespace and the directory's original bytes stable across launches, even before the directory exists.
    const WEBKIT_STORE_NAMESPACE: Uuid = Uuid::from_u128(0x031f26b5_4ada_455c_88b6_b580d82ea780);
    *Uuid::new_v5(&WEBKIT_STORE_NAMESPACE, data_dir.as_os_str().as_bytes()).as_bytes()
}

fn ipc_uri_matches(actual: &str, expected: &str) -> bool {
    fn normalize(uri: &str) -> &str {
        uri.split(['?', '#'])
            .next()
            .unwrap_or(uri)
            .trim_end_matches('/')
    }
    normalize(actual) == normalize(expected)
}

pub(super) fn start(
    window: &impl HasWindowHandle,
    data_dir: &Path,
    placement: Placement,
    page: Page,
) -> Result<WebHost, Error> {
    let mtm = MainThreadMarker::new()
        .ok_or_else(|| Error::Setup("AppKit main thread required".into()))?;
    let RawWindowHandle::AppKit(handle) = window
        .window_handle()
        .map_err(|_| Error::NoHandle)?
        .as_raw()
    else {
        return Err(Error::NoHandle);
    };
    // SAFETY: the AppKit handle points to a live NSView, borrowed from the caller on the main thread.
    let parent = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    if parent.window().is_none() {
        return Err(Error::NoHandle);
    }
    let view = GravecordClipView::alloc(mtm).set_ivars(std::cell::Cell::new(false));
    // SAFETY: Initialize the freshly allocated NSView subclass on the main thread.
    let clip = ClipView(unsafe { msg_send![super(view), initWithFrame: NSRect::default()] });
    clip.0.setWantsLayer(true);
    clip.0.setClipsToBounds(true);
    clip.0.setAutoresizesSubviews(false);
    // Keep the clip view anchored to the top-left of non-flipped GPUIView during vertical window resize.
    clip.0
        .setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
    clip.0.setHidden(true);
    parent.addSubview(&clip.0);

    let (commands, command_receiver) = channel();
    let (sender, events) = channel();
    let shown = Arc::new(Mutex::new(Shown::default()));
    let still = StillSlot::default();
    let frame = placement.frame.snapped();
    let background = page.opaque();
    let builder = WebViewBuilder::new()
        .with_bounds(Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(frame.width().max(1) as u32, frame.height().max(1) as u32)
                .into(),
        })
        .with_transparent(background.is_none())
        .with_focused(false)
        .with_autoplay(true)
        .with_allow_link_preview(false)
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny);
    let mut builder = match &page {
        Page::ActivityRelay { .. } | Page::Framed { .. } | Page::Url { .. } => {
            builder.with_data_store_identifier(profile_store_identifier(data_dir))
        }
        Page::Captcha { .. } | Page::Site(_) => builder.with_incognito(true),
    };
    if let Some(Rgb(r, g, b)) = background {
        builder = builder.with_background_color((r, g, b, 255));
    }
    let mut local_page = None;
    let page_keys = match &page {
        Page::Framed {
            script: Some(_), ..
        } => PageKeys::install(&clip.0, parent, sender.clone(), None),
        Page::ActivityRelay { shortcut, .. } => {
            PageKeys::install(&clip.0, parent, sender.clone(), Some(*shortcut))
        }
        _ => None,
    };
    let is_relay = matches!(&page, Page::ActivityRelay { .. });
    let draws_covered = matches!(
        &page,
        Page::Framed {
            draws_covered: true,
            ..
        }
    );
    let captures_stills = matches!(&page, Page::Url { .. } | Page::Framed { .. });
    let mut youtube_policy = youtube::YoutubeEmbedPolicy::default();
    builder = match page {
        Page::ActivityRelay { html, youtube, .. } => {
            // Discord's Embedded App SDK accepts this origin, and its iframe sends only the origin as the referrer.
            local_page = Some((ACTIVITY_RELAY_URL.to_owned(), html));
            youtube_policy = youtube;
            builder.with_initialization_script(RELAY_SCRIPT)
        }
        Page::Framed {
            html,
            youtube,
            script,
            silent,
            ..
        } => {
            local_page = Some((player_url(youtube).to_owned(), html));
            youtube_policy = youtube;
            let mut builder = builder.with_initialization_script(TRANSPARENT_STYLE_SCRIPT);
            if let Some(script) = script {
                builder = builder
                    .with_initialization_script(RELAY_SCRIPT)
                    .with_initialization_script_for_main_only(script, false);
            }
            if silent {
                // Capture and test players should stay muted even if the player resets its volume.
                builder = builder.with_initialization_script_for_main_only(
                    r#"for (const event of ["play","volumechange"]) {
                        document.addEventListener(event, e => {
                            if (e.target instanceof HTMLMediaElement && !e.target.muted) e.target.muted = true;
                        }, true);
                    }"#,
                    false,
                );
            }
            builder
        }
        Page::Captcha { html, user_agent } => {
            local_page = Some((CAPTCHA_URL.to_owned(), html));
            match user_agent {
                Some(user_agent) => builder.with_user_agent(user_agent),
                None => builder,
            }
        }
        Page::Site(url) => builder.with_url(url),
        Page::Url {
            url,
            referer,
            youtube,
        } => {
            youtube_policy = youtube;
            let mut headers = wry::http::HeaderMap::new();
            if let Some(referer) =
                referer.and_then(|value| wry::http::HeaderValue::from_str(&value).ok())
            {
                headers.insert(wry::http::header::REFERER, referer);
            }
            builder
                .with_url_and_headers(url, headers)
                .with_initialization_script(TRANSPARENT_STYLE_SCRIPT)
        }
    };
    if let Some(script) = youtube::webkit_script(youtube_policy) {
        builder = builder.with_initialization_script_for_main_only(script, false);
    }
    if let Some((ipc_url, _)) = &local_page {
        let ipc_url = ipc_url.clone();
        let ipc = sender.clone();
        builder = builder.with_ipc_handler(move |request| {
            let uri = request.uri().to_string();
            if ipc_uri_matches(&uri, &ipc_url)
                && let Some(event) = relay_event(request.body())
            {
                let _ = ipc.send(event);
            }
        });
    }
    let view = builder
        .with_on_web_content_process_terminate_handler(move || {
            let _ = sender.send(HostEvent::Failed("the WebKit content process ended".into()));
        })
        .build_as_child(&clip)
        .map_err(|error| Error::Setup(error.to_string()))?;
    if let Some((url, html)) = &local_page {
        load_local_page(&view, url, html)?;
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    SURFACES.with_borrow_mut(|surfaces| {
        surfaces.insert(
            id,
            Surface {
                _page_keys: page_keys,
                view,
                clip,
                parent: Weak::new(parent),
                commands: command_receiver,
                placement,
                wanted: true,
                shown: shown.clone(),
                still: still.clone(),
                local_page,
                is_relay,
                draws_covered,
            },
        );
    });
    if captures_stills {
        schedule_still(id);
    }
    let waker = Arc::new(Waker {
        mac: Some(Wake {
            id,
            pending: Arc::new(AtomicBool::new(false)),
        }),
    });
    waker.wake();
    Ok(WebHost {
        commands,
        events,
        waker,
        shown,
        still,
    })
}

fn load_local_page(view: &WebView, url: &str, html: &str) -> Result<(), Error> {
    let url = NSURL::URLWithString(&NSString::from_str(url))
        .ok_or_else(|| Error::Setup("invalid local page address".into()))?;
    let request = NSURLRequest::requestWithURL(&url);
    // SAFETY: This is WebKit's public API for a supplied main resource, available since macOS 12.
    // The window and webview are used only on the AppKit main thread.
    unsafe {
        view.webview()
            .loadSimulatedRequest_responseHTMLString(&request, &NSString::from_str(html));
    }
    Ok(())
}

impl Surface {
    fn restore_parent_focus(&self) {
        let clip = &self.clip.0;
        let (Some(parent), Some(window)) = (self.parent.load(), clip.window()) else {
            return;
        };
        // WebKit can install an internal NSView as the first responder. Return it to the app's view
        // before AppKit falls back to the NSWindow when the webview is hidden or removed.
        if owns_focus(clip, &window) {
            window.makeFirstResponder(Some(&parent));
        }
    }

    fn hide(&self) {
        self.restore_parent_focus();
        self.clip.0.setHidden(true);
    }

    fn update(&mut self) -> bool {
        loop {
            match self.commands.try_recv() {
                Ok(Command::Open(url)) => {
                    let _ = self
                        .view
                        .evaluate_script(&format!("relay.open({})", json!(url)));
                }
                Ok(Command::Post(message, origin)) => {
                    let _ = self
                        .view
                        .evaluate_script(&format!("relay.post({message},{})", json!(origin)));
                }
                Ok(Command::Close) => {
                    let _ = self.view.evaluate_script("relay.close()");
                }
                Ok(Command::Evaluate(script)) => {
                    let _ = self.view.evaluate_script(&script);
                }
                Ok(Command::Reload) => {
                    if let Some((url, html)) = &self.local_page {
                        let _ = load_local_page(&self.view, url, html);
                    } else {
                        let _ = self.view.reload();
                    }
                }
                Ok(Command::Place(placement)) => self.placement = placement,
                Ok(Command::Visible(visible)) => self.wanted = visible,
                Ok(Command::ClickThrough(through)) => {
                    self.clip.0.ivars().set(through);
                    if through {
                        self.restore_parent_focus();
                    }
                }
                Ok(Command::Still) => self.capture(),
                Ok(Command::Shutdown) | Err(TryRecvError::Disconnected) => return false,
                Err(TryRecvError::Empty) => break,
            }
        }
        self.apply();
        true
    }

    fn apply(&self) {
        let clip = &self.clip.0;
        let mut shown = Shown {
            window: Retained::as_ptr(clip) as isize,
            ..Shown::default()
        };
        if let (Some(parent), Some(window)) = (self.parent.load(), clip.window())
            && self.wanted
        {
            let scale = window.backingScaleFactor();
            let bounds = parent.bounds();
            let client = (
                (bounds.size.width * scale).round() as i32,
                (bounds.size.height * scale).round() as i32,
            );
            if let Some(layout) = layout(self.placement, client) {
                let frame = native_rect(layout.window, &parent, scale);
                if clip.frame() != frame {
                    clip.setFrame(frame);
                }
                let frame = native_rect(layout.view, clip, scale);
                let native = self.view.webview();
                if native.frame() != frame {
                    native.setFrame(frame);
                }
                shown.visible = window.isVisible() && !window.isMiniaturized();
                shown.screen = layout.window;
                shown.view = layout.view;
                // AppKit automatically hides the view with its parent window.
                let was_hidden = clip.isHidden();
                clip.setHidden(false);
                if was_hidden {
                    native.setNeedsDisplay(true);
                }
            } else {
                self.hide();
            }
        } else {
            self.hide();
        }
        if let Ok(mut slot) = self.shown.lock() {
            *slot = shown;
        }
    }

    fn capture(&self) {
        if (!self.draws_covered && self.clip.0.isHiddenOrHasHiddenAncestor())
            || self
                .clip
                .0
                .window()
                .is_none_or(|window| !window.isVisible() || window.isMiniaturized())
        {
            return;
        }
        let slot = self.still.clone();
        let complete = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            // SAFETY: WebKit owns the image for the duration of this AppKit callback.
            let Some(image) = (unsafe { image.as_ref() }) else {
                return;
            };
            if let Some(png) = image_png(image)
                && let Ok(mut newest) = slot.lock()
            {
                *newest = Some(png);
            }
        });
        // SAFETY: The callback is a copied Objective-C block and runs on the AppKit main thread.
        unsafe {
            self.view
                .webview()
                .takeSnapshotWithConfiguration_completionHandler(None, &complete);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.restore_parent_focus();
        if self.is_relay {
            let _ = self.view.evaluate_script("if(window.relay)relay.close()");
        }
        let webview = self.view.webview();
        // SAFETY: Called on the AppKit main thread before `self.view` drops (wry 0.57 retains the
        // WKWebView on drop). Stopping loads, suspending/closing media, and loading an empty
        // document terminates active audio/video, timers, and the origin's WebContent session.
        unsafe {
            webview.stopLoading();
            webview.closeAllMediaPresentationsWithCompletionHandler(None);
            webview.setAllMediaPlaybackSuspended_completionHandler(true, None);
            let _ = webview.loadHTMLString_baseURL(&NSString::from_str(""), None);
        }
        self.clip.0.setHidden(true);
    }
}

fn native_rect(rect: Px, parent: &NSView, scale: f64) -> NSRect {
    let bounds = parent.bounds();
    let x = bounds.origin.x + f64::from(rect.left) / scale;
    let y = bounds.origin.y
        + if parent.isFlipped() {
            f64::from(rect.top) / scale
        } else {
            bounds.size.height - f64::from(rect.bottom) / scale
        };
    NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(
            f64::from(rect.width()) / scale,
            f64::from(rect.height()) / scale,
        ),
    )
}

fn image_png(image: &NSImage) -> Option<Vec<u8>> {
    let tiff = image.TIFFRepresentation()?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // SAFETY: The empty properties dictionary requires no property type checks.
    unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .map(|data| data.to_vec())
}

fn schedule_still(id: usize) {
    let Ok(when) = DispatchTime::try_from(STILL_EVERY) else {
        return;
    };
    let _ = DispatchQueue::main().after(when, move || {
        let open = SURFACES.with_borrow(|surfaces| {
            let Some(surface) = surfaces.get(&id) else {
                return false;
            };
            surface.capture();
            true
        });
        if open {
            schedule_still(id);
        }
    });
}
