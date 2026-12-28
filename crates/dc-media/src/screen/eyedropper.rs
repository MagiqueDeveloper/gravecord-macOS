//! Picks the colour of one pixel anywhere on the screen. Windows has no picker of its own, so a picture of every
//! display is laid over them with a magnifier at the pointer: a click takes the pixel, Escape, a right click or another
//! window coming to the front ends it. On Linux the desktop's own picker does it (the Screenshot portal).

use crate::Result;

/// Shows the picker and waits for the choice, so never on the UI thread. None when the user ended it.
#[cfg(windows)]
pub fn pick_colour() -> Result<Option<[u8; 3]>> {
    // A thread of its own: the window and its messages belong to the thread that made it.
    std::thread::Builder::new()
        .name("dc-media-eyedropper".into())
        .spawn(win::pick)
        .map_err(|error| crate::Error::unavailable(format!("no eyedropper thread: {error}")))?
        .join()
        .unwrap_or_else(|_| Err(crate::Error::unavailable("the eyedropper stopped")))
}

#[cfg(target_os = "linux")]
pub fn pick_colour() -> Result<Option<[u8; 3]>> {
    match zbus::block_on(super::portal::pick_colour()) {
        Ok(colour) => Ok(Some(colour)),
        Err(super::portal::CANCELLED) => Ok(None),
        Err(error) => Err(crate::Error::unavailable(error)),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn pick_colour() -> Result<Option<[u8; 3]>> {
    Err(crate::Error::Unsupported("the eyedropper"))
}

/// The side of the magnifier's square picture.
#[cfg(any(windows, test))]
const LENS: i32 = 151;

/// The magnifier around (`x`, `y`) of a top-down BGRA picture, blended over it: `LENS` x `LENS` pixels with (`x`, `y`)
/// in the middle, each shown 11 pixels wide, inside a ring of the colour itself.
#[cfg(any(windows, test))]
fn lens(picture: &[u8], width: i32, height: i32, x: i32, y: i32) -> Vec<u8> {
    const CELL: i32 = 11;
    const OUTER: f32 = (LENS / 2) as f32;
    const INNER: f32 = OUTER - 9.;
    let at = |x: i32, y: i32| -> [u8; 3] {
        if x < 0 || y < 0 || x >= width || y >= height {
            return [0; 3];
        }
        let start = (y as usize * width as usize + x as usize) * 4;
        [picture[start], picture[start + 1], picture[start + 2]]
    };
    let mix = |from: [u8; 3], to: [u8; 3], share: f32| -> [u8; 3] {
        std::array::from_fn(|i| {
            (f32::from(from[i]) + (f32::from(to[i]) - f32::from(from[i])) * share).round() as u8
        })
    };
    let picked = at(x, y);
    let middle = LENS / 2;
    let mut out = Vec::with_capacity((LENS * LENS * 4) as usize);
    for row in 0..LENS {
        for column in 0..LENS {
            let (dx, dy) = (column - middle, row - middle);
            let under = at(x + dx, y + dy);
            let distance = ((dx * dx + dy * dy) as f32).sqrt();
            let coverage = (OUTER + 0.5 - distance).clamp(0., 1.);
            let colour = if coverage == 0. {
                under
            } else {
                let (across, down) = (dx + CELL / 2, dy + CELL / 2);
                let (cell_x, cell_y) = (across.div_euclid(CELL), down.div_euclid(CELL));
                let edge = across.rem_euclid(CELL) == 0 || down.rem_euclid(CELL) == 0;
                let magnified = at(x + cell_x, y + cell_y);
                // The square of the picked pixel: white with a dark line around it, to show on every colour.
                let (far, half) = (dx.abs().max(dy.abs()), CELL / 2 + 1);
                let inside = if far == half {
                    [255; 3]
                } else if far == half + 1 {
                    [0; 3]
                } else if edge {
                    mix(magnified, [128; 3], 0.25)
                } else {
                    magnified
                };
                let ring = if distance > OUTER - 2. || distance < INNER + 1. {
                    [255; 3]
                } else {
                    picked
                };
                let shown = mix(inside, ring, (distance - INNER + 0.5).clamp(0., 1.));
                mix(under, shown, coverage)
            };
            out.extend_from_slice(&[colour[0], colour[1], colour[2], 255]);
        }
    }
    out
}

#[cfg(windows)]
mod win {
    #![allow(unsafe_code)]

    use super::{LENS, lens};
    use crate::{Error, Result};
    use std::cell::RefCell;
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CAPTUREBLT,
                CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
                EndPaint, ExcludeClipRect, GetDC, HBITMAP, HDC, HGDIOBJ, InvalidateRect,
                PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectClipRgn, SelectObject, SetDIBitsToDevice,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
                GetForegroundWindow, GetMessageW, GetSystemMetrics, IsWindow, KillTimer, MSG,
                PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
                SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SetCursor, SetForegroundWindow,
                SetTimer, ShowWindow, TranslateMessage, WM_ACTIVATE, WM_CLOSE, WM_DESTROY,
                WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
                WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
        core::w,
    };

    /// How long the picker stays open without an answer.
    const PATIENCE_MS: u32 = 180_000;
    const ESCAPE: usize = 0x1b;

    /// The picture of every display, in a bitmap that GDI can copy from.
    struct Screens {
        device: HDC,
        bitmap: HBITMAP,
        old: HGDIOBJ,
        bits: *const u8,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }

    impl Screens {
        fn capture() -> Result<Self> {
            Self::filled(|screen, device, (x, y, width, height)| {
                // SAFETY: copies between two device contexts that `filled` holds.
                unsafe {
                    BitBlt(
                        device,
                        0,
                        0,
                        width,
                        height,
                        Some(screen),
                        x,
                        y,
                        SRCCOPY | CAPTUREBLT,
                    )
                }
                .is_ok()
            })
        }

        /// A bitmap as large as the displays together, which `fill` draws into.
        fn filled(fill: impl FnOnce(HDC, HDC, (i32, i32, i32, i32)) -> bool) -> Result<Self> {
            // SAFETY: plain GDI calls; every handle made here is released on the way out or by `Drop`, and the bits
            // belong to the bitmap, which lives as long as `Self`.
            unsafe {
                let (x, y) = (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                );
                let (width, height) = (
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                );
                if width <= 0 || height <= 0 {
                    return Err(Error::unavailable("no display to pick a colour from"));
                }
                let screen = GetDC(None);
                let device = CreateCompatibleDC(Some(screen));
                let mut bits = std::ptr::null_mut();
                let bitmap = CreateDIBSection(
                    Some(screen),
                    &header(width, height),
                    DIB_RGB_COLORS,
                    &mut bits,
                    None,
                    0,
                );
                let bitmap = match bitmap {
                    Ok(bitmap) if !bits.is_null() => bitmap,
                    _ => {
                        let _ = DeleteDC(device);
                        ReleaseDC(None, screen);
                        return Err(Error::unavailable("no picture of the screen"));
                    }
                };
                let old = SelectObject(device, bitmap.into());
                let copied = fill(screen, device, (x, y, width, height));
                ReleaseDC(None, screen);
                let screens = Self {
                    device,
                    bitmap,
                    old,
                    bits: bits.cast(),
                    x,
                    y,
                    width,
                    height,
                };
                if copied {
                    Ok(screens)
                } else {
                    Err(Error::unavailable("no picture of the screen"))
                }
            }
        }

        fn pixels(&self) -> &[u8] {
            // SAFETY: a 32 bit top-down bitmap of this size, written once before anything reads it.
            unsafe {
                std::slice::from_raw_parts(
                    self.bits,
                    self.width as usize * self.height as usize * 4,
                )
            }
        }

        fn colour(&self, (x, y): (i32, i32)) -> Option<[u8; 3]> {
            if x < 0 || y < 0 || x >= self.width || y >= self.height {
                return None;
            }
            let start = (y as usize * self.width as usize + x as usize) * 4;
            let pixel = &self.pixels()[start..start + 3];
            Some([pixel[2], pixel[1], pixel[0]])
        }
    }

    impl Drop for Screens {
        fn drop(&mut self) {
            // SAFETY: the handles this value made, released once.
            unsafe {
                SelectObject(self.device, self.old);
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.device);
            }
        }
    }

    fn header(width: i32, height: i32) -> BITMAPINFO {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    struct Picker {
        screens: Screens,
        pointer: (i32, i32),
        pressed: bool,
        answer: Option<Option<[u8; 3]>>,
    }

    thread_local! {
        static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
    }

    pub(super) fn pick() -> Result<Option<[u8; 3]>> {
        pick_from(Screens::capture()?)
    }

    fn pick_from(screens: Screens) -> Result<Option<[u8; 3]>> {
        // SAFETY: window calls on the thread that owns the window; the class and its procedure live as long as the
        // process.
        unsafe {
            let before = GetForegroundWindow();
            let module = GetModuleHandleW(None).map_err(|_| Error::unavailable("no module"))?;
            let class = w!("GravecordEyedropper");
            // Fails when an earlier pick made the class already.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window),
                hInstance: module.into(),
                lpszClassName: class,
                ..Default::default()
            });
            let mut pointer = POINT::default();
            let _ = GetCursorPos(&mut pointer);
            let (x, y, width, height) = (screens.x, screens.y, screens.width, screens.height);
            PICKER.set(Some(Picker {
                pointer: (pointer.x - x, pointer.y - y),
                screens,
                pressed: false,
                answer: None,
            }));
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class,
                w!("Gravecord"),
                WS_POPUP,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(module.into()),
                None,
            );
            let Ok(hwnd) = hwnd else {
                PICKER.take();
                return Err(Error::unavailable("no window for the eyedropper"));
            };
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            SetTimer(Some(hwnd), 1, PATIENCE_MS, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if IsWindow(Some(before)).as_bool() {
                let _ = SetForegroundWindow(before);
            }
        }
        Ok(PICKER.take().and_then(|picker| picker.answer).flatten())
    }

    /// The part of the window the magnifier covers.
    fn lens_rect((x, y): (i32, i32)) -> RECT {
        RECT {
            left: x - LENS / 2,
            top: y - LENS / 2,
            right: x - LENS / 2 + LENS,
            bottom: y - LENS / 2 + LENS,
        }
    }

    /// Gives the first answer and closes the window; later ones (losing the focus while it closes) do not count.
    fn answer(hwnd: HWND, take: impl FnOnce(&Picker) -> Option<[u8; 3]>) {
        let first = PICKER.with_borrow_mut(|picker| {
            let Some(picker) = picker.as_mut().filter(|picker| picker.answer.is_none()) else {
                return false;
            };
            picker.answer = Some(take(picker));
            true
        });
        if first {
            // SAFETY: this thread's own window, closed once.
            unsafe {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    fn pointer_of(lparam: LPARAM) -> (i32, i32) {
        (
            i32::from(lparam.0 as u16 as i16),
            i32::from((lparam.0 >> 16) as u16 as i16),
        )
    }

    fn paint(hwnd: HWND) {
        PICKER.with_borrow(|picker| {
            // SAFETY: painting inside BeginPaint/EndPaint on the window's own thread; the magnifier's buffer has the size
            // its header states.
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let device = BeginPaint(hwnd, &mut paint);
                if let Some(picker) = picker {
                    let screens = &picker.screens;
                    let glass = lens_rect(picker.pointer);
                    // The screen is not painted under the magnifier, which would flicker.
                    ExcludeClipRect(device, glass.left, glass.top, glass.right, glass.bottom);
                    let dirty = paint.rcPaint;
                    let _ = BitBlt(
                        device,
                        dirty.left,
                        dirty.top,
                        dirty.right - dirty.left,
                        dirty.bottom - dirty.top,
                        Some(screens.device),
                        dirty.left,
                        dirty.top,
                        SRCCOPY,
                    );
                    SelectClipRgn(device, None);
                    let picture = lens(
                        screens.pixels(),
                        screens.width,
                        screens.height,
                        picker.pointer.0,
                        picker.pointer.1,
                    );
                    SetDIBitsToDevice(
                        device,
                        glass.left,
                        glass.top,
                        LENS as u32,
                        LENS as u32,
                        0,
                        0,
                        0,
                        LENS as u32,
                        picture.as_ptr().cast(),
                        &header(LENS, LENS),
                        DIB_RGB_COLORS,
                    );
                }
                let _ = EndPaint(hwnd, &paint);
            }
        });
    }

    unsafe extern "system" fn window(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_PAINT => paint(hwnd),
            WM_ERASEBKGND => return LRESULT(1),
            // The magnifier stands in for the pointer.
            WM_SETCURSOR => {
                // SAFETY: hides the pointer over this window.
                unsafe { SetCursor(None) };
                return LRESULT(1);
            }
            WM_MOUSEMOVE => {
                let to = pointer_of(lparam);
                let from = PICKER.with_borrow_mut(|picker| {
                    picker
                        .as_mut()
                        .map(|picker| std::mem::replace(&mut picker.pointer, to))
                });
                for spot in from.into_iter().chain([to]) {
                    // SAFETY: marks a part of this thread's window for painting.
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), Some(&lens_rect(spot)), false);
                    }
                }
            }
            WM_LBUTTONDOWN => PICKER.with_borrow_mut(|picker| {
                if let Some(picker) = picker {
                    picker.pressed = true;
                }
            }),
            // On the release: a window under this one would get it otherwise.
            WM_LBUTTONUP => {
                if PICKER.with_borrow(|picker| picker.as_ref().is_some_and(|p| p.pressed)) {
                    let at = pointer_of(lparam);
                    answer(hwnd, |picker| picker.screens.colour(at));
                }
            }
            WM_RBUTTONUP | WM_CLOSE | WM_TIMER => answer(hwnd, |_| None),
            WM_KEYDOWN if wparam.0 == ESCAPE => answer(hwnd, |_| None),
            WM_ACTIVATE if wparam.0 & 0xffff == 0 => answer(hwnd, |_| None),
            // SAFETY: ends this thread's message loop.
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            // SAFETY: the default handling of a message this window does not use.
            _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
        LRESULT(0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::{
            Foundation::COLORREF,
            Graphics::Gdi::SetPixelV,
            UI::WindowsAndMessaging::{FindWindowW, PostMessageW},
        };

        /// Opens the picker for real; run it on the hidden desktop only, which gives no picture of itself.
        #[test]
        #[ignore = "covers the screen: run on the hidden desktop"]
        fn a_click_takes_the_pixel_and_escape_ends_it() {
            let send = |messages: &'static [(u32, usize, isize)]| {
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        std::thread::sleep(std::time::Duration::from_millis(25));
                        // SAFETY: posts to the window this test opened.
                        unsafe {
                            if let Ok(hwnd) = FindWindowW(w!("GravecordEyedropper"), None) {
                                for (message, wparam, lparam) in messages {
                                    let _ = PostMessageW(
                                        Some(hwnd),
                                        *message,
                                        WPARAM(*wparam),
                                        LPARAM(*lparam),
                                    );
                                }
                                return;
                            }
                        }
                    }
                })
            };
            const AT: isize = (20 << 16) | 30;
            let click = send(&[
                (WM_MOUSEMOVE, 0, AT),
                (WM_LBUTTONDOWN, 1, AT),
                (WM_LBUTTONUP, 0, AT),
            ]);
            let dotted = || {
                Screens::filled(|_, device, _| {
                    // SAFETY: draws one pixel into the bitmap being filled.
                    unsafe { SetPixelV(device, 30, 20, COLORREF(0x33_66_cc)) }.as_bool()
                })
                .unwrap()
            };
            assert_eq!(pick_from(dotted()).unwrap(), Some([0xcc, 0x66, 0x33]));
            click.join().unwrap();
            let escape = send(&[(WM_KEYDOWN, ESCAPE, 0)]);
            assert_eq!(pick_from(dotted()).unwrap(), None);
            escape.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_magnifier_shows_the_picked_pixel_in_its_middle_and_ring() {
        let (width, height) = (40, 30);
        let mut picture = vec![0; (width * height * 4) as usize];
        let at = |x: i32, y: i32| ((y * width + x) * 4) as usize;
        picture[at(7, 9)..at(7, 9) + 3].copy_from_slice(&[10, 20, 200]);
        picture[at(8, 9)..at(8, 9) + 3].copy_from_slice(&[30, 140, 50]);
        let glass = lens(&picture, width, height, 7, 9);
        assert_eq!(glass.len(), (LENS * LENS * 4) as usize);
        let shown = |dx: i32, dy: i32| {
            let start = (((LENS / 2 + dy) * LENS + LENS / 2 + dx) * 4) as usize;
            [glass[start], glass[start + 1], glass[start + 2]]
        };
        assert_eq!(shown(0, 0), [10, 20, 200]);
        // The neighbour is one cell to the right, the ring has the picked colour, the corners stay as they were.
        assert_eq!(shown(12, 2), [30, 140, 50]);
        assert_eq!(shown(-70, 0), [10, 20, 200]);
        assert_eq!(shown(-LENS / 2, -LENS / 2), [0, 0, 0]);
    }

    #[test]
    fn the_magnifier_works_at_every_corner() {
        let picture = vec![90; 8 * 6 * 4];
        for (x, y) in [(0, 0), (7, 0), (0, 5), (7, 5), (-3, 40)] {
            assert_eq!(lens(&picture, 8, 6, x, y).len(), (LENS * LENS * 4) as usize);
        }
    }
}
