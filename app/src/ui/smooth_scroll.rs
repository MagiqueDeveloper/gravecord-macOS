//! Smooth mouse-wheel scrolling for every scroller in the window.
//!
//! Discrete mouse-wheel detents arrive from Windows as `ScrollDelta::Lines` (typically 3 lines per notch from
//! `SPI_GETWHEELSCROLLLINES`). Rather than jumping the scroller in one frame, this layer intercepts `Lines` events in
//! the capture phase, scales them by Chromium's Windows line step (`100 / 3` CSS px per line, i.e. 100 px per standard
//! 3-line notch), and eases the scroll across monitor-paced frames (`window.on_next_frame`) by dispatching
//! `ScrollDelta::Pixels` steps. Precision touchpads and scripted pixel scrolls (`ScrollDelta::Pixels`), Ctrl+wheel
//! zoom gestures, and discrete wheel controls registered via `note_bypass` pass straight through untouched.

use super::motion;
use gpui::{
    App, Bounds, DispatchPhase, IntoElement, Modifiers, MouseDownEvent, Pixels, PlatformInput,
    Point, ScrollDelta, ScrollEvent, ScrollSource, Styled, TouchPhase, Window, point, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

/// Chromium's Windows wheel step (`kScrollbarPixelsPerLine = 100.0 / 3.0`): 100 CSS px for a default 3-line notch.
pub(crate) const PIXELS_PER_LINE: f32 = 100.0 / 3.0;

/// Exponential ease-out time constant (ms): fast initial movement (~27% on a 60 Hz first frame) settling in ~180 ms.
const TAU_MS: f64 = 52.0;

/// Bounds on per-frame elapsed time so wake jitter or a stalled frame never explodes or stalls the glide.
const MIN_STEP_MS: f64 = 1.0;
const MAX_STEP_MS: f64 = 34.0;

/// Remaining distance at or under which the final step snaps exactly to the target with zero drift.
const SNAP_EPSILON: f64 = 0.5;

#[derive(Default)]
struct WheelGlide {
    rem_x: f64,
    rem_y: f64,
    position: Point<Pixels>,
    modifiers: Modifiers,
    active: bool,
    last_tick: Option<Instant>,
    sending: bool,
    scheduled: bool,
}

impl WheelGlide {
    fn cancel(&mut self) {
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.active = false;
        self.last_tick = None;
    }

    fn add_wheel(
        &mut self,
        now: Instant,
        position: Point<Pixels>,
        lines: Point<f32>,
        modifiers: Modifiers,
    ) {
        let dx = f64::from(lines.x) * f64::from(PIXELS_PER_LINE);
        let dy = f64::from(lines.y) * f64::from(PIXELS_PER_LINE);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        // Reversing direction cancels any remaining glide on that axis immediately.
        if (dx > 0.0 && self.rem_x < 0.0) || (dx < 0.0 && self.rem_x > 0.0) {
            self.rem_x = 0.0;
        }
        if (dy > 0.0 && self.rem_y < 0.0) || (dy < 0.0 && self.rem_y > 0.0) {
            self.rem_y = 0.0;
        }
        self.rem_x += dx;
        self.rem_y += dy;
        self.position = position;
        self.modifiers = modifiers;
        if !self.active {
            // A glide starts when the wheel turns, so its first step is as long as the wait for the frame that shows
            // it: about as far as the next one, whatever the display's refresh rate.
            self.last_tick = Some(now);
        }
        self.active = true;
    }

    fn step(
        &mut self,
        now: Instant,
        reduced: bool,
    ) -> Option<(Point<Pixels>, Point<Pixels>, Modifiers)> {
        if !self.active {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.last_tick.unwrap_or(now));
        let dt_ms = (elapsed.as_secs_f64() * 1000.0).clamp(MIN_STEP_MS, MAX_STEP_MS);
        self.last_tick = Some(now);
        let fraction = if reduced {
            1.0
        } else {
            1.0 - (-dt_ms / TAU_MS).exp()
        };
        let take_x = take_axis(&mut self.rem_x, fraction, reduced);
        let take_y = take_axis(&mut self.rem_y, fraction, reduced);
        if self.rem_x == 0.0 && self.rem_y == 0.0 {
            self.active = false;
            self.last_tick = None;
        }
        if take_x == 0.0 && take_y == 0.0 {
            return None;
        }
        Some((
            self.position,
            point(px(take_x as f32), px(take_y as f32)),
            self.modifiers,
        ))
    }
}

fn take_axis(rem: &mut f64, fraction: f64, reduced: bool) -> f64 {
    if *rem == 0.0 {
        return 0.0;
    }
    if reduced || rem.abs() <= SNAP_EPSILON {
        let take = *rem;
        *rem = 0.0;
        take
    } else {
        let take = *rem * fraction;
        *rem -= take;
        if rem.abs() <= SNAP_EPSILON * 0.25 {
            let total = take + *rem;
            *rem = 0.0;
            total
        } else {
            take
        }
    }
}

/// Shared wheel-glide state kept on `Root`.
#[derive(Clone, Default)]
pub(super) struct Shared(Rc<RefCell<WheelGlide>>);

thread_local! {
    /// Active window's wheel glide so scrollbar drags and programmatic springs can cancel it directly.
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
    /// "Smooth scrolling" is off: a wheel step lands at once, as with reduced motion.
    static INSTANT: Cell<bool> = const { Cell::new(false) };
    /// Screen bounds of discrete non-scroller wheel widgets drawn in the current frame.
    static BYPASS: RefCell<Vec<Bounds<Pixels>>> = const { RefCell::new(Vec::new()) };
}

/// The switch under Reduced Motion on the Accessibility page. Not in the pinned client.
pub(super) const SETTING: &str = "smooth_scrolling";

/// Clears per-frame discrete wheel bypass bounds at the start of `Root::render`; `smooth` is the [`SETTING`].
pub(super) fn begin_frame(smooth: bool) {
    INSTANT.with(|instant| instant.set(!smooth));
    BYPASS.with(|list| list.borrow_mut().clear());
}

/// Registers screen bounds of a widget that expects raw discrete wheel ticks (such as stream zoom or a reaction grid).
pub(super) fn note_bypass(bounds: Bounds<Pixels>) {
    BYPASS.with(|list| list.borrow_mut().push(bounds));
}

fn is_bypassed(position: Point<Pixels>) -> bool {
    BYPASS.with(|list| {
        list.borrow()
            .iter()
            .any(|bounds| bounds.contains(&position))
    })
}

/// Cancels any active wheel-scroll glide (called when a scrollbar drag or programmatic spring takes over).
pub(super) fn cancel() {
    CURRENT.with(|slot| {
        if let Some(shared) = slot.borrow().as_ref() {
            shared.0.borrow_mut().cancel();
        }
    });
}

/// Whether the scrolling going on is a step of the glide, not an event of a touchpad.
pub(super) fn gliding() -> bool {
    CURRENT.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|shared| shared.0.borrow().sending)
    })
}

/// A wheel step lands at once, without a glide.
fn instant() -> bool {
    motion::reduced() || INSTANT.with(Cell::get)
}

/// Moves the glide on by the time since its last step and scrolls what is under the pointer by it. Tells whether the
/// glide goes on.
fn send_step(shared: &Shared, window: &mut Window, cx: &mut App) -> bool {
    let step = {
        let mut state = shared.0.borrow_mut();
        let step = state.step(Instant::now(), instant());
        state.sending = step.is_some();
        step
    };
    let Some((_origin_pos, delta, modifiers)) = step else {
        return false;
    };
    // Use the live pointer position rather than the stale wheel-start coordinate so moving
    // the cursor mid-glide never overwrites `window.mouse_position()` and freezes hover.
    let live_pos = window.mouse_position();
    // `Window::dispatch_event` divides `position` by `ui_zoom` (but leaves `delta` in CSS pixels).
    let zoom = window.ui_zoom();
    let dispatch_pos = if (zoom - 1.0).abs() < f32::EPSILON {
        live_pos
    } else {
        point(live_pos.x * zoom, live_pos.y * zoom)
    };
    window.dispatch_event(
        PlatformInput::Scroll(ScrollEvent {
            position: dispatch_pos,
            delta: ScrollDelta::Pixels(delta),
            modifiers,
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }),
        cx,
    );
    super::scrollbar::wheel_scrolled(live_pos);
    let mut state = shared.0.borrow_mut();
    state.sending = false;
    state.active
}

fn schedule_tick(shared: Shared, window: &Window) {
    {
        let mut state = shared.0.borrow_mut();
        if state.scheduled || !state.active {
            return;
        }
        state.scheduled = true;
    }
    window.on_next_frame(move |window, cx| {
        shared.0.borrow_mut().scheduled = false;
        if send_step(&shared, window, cx) {
            schedule_tick(shared, window);
        }
    });
}

/// Invisible capture layer mounted on `Root` that turns discrete wheel ticks into smooth monitor-paced pixel steps.
pub(super) fn layer(shared: Shared, bypass_all: bool) -> impl IntoElement {
    CURRENT.with(|slot| *slot.borrow_mut() = Some(shared.clone()));
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            let wheel_state = shared.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if wheel_state.0.borrow().sending {
                    return;
                }
                match event.delta {
                    ScrollDelta::Pixels(_) => {
                        // Touchpad, middle-click autoscroll, or scripted pixel scroll takes over immediately.
                        wheel_state.0.borrow_mut().cancel();
                        // Once this event is through.
                        let position = event.position;
                        window.defer(cx, move |_, _| {
                            super::scrollbar::wheel_scrolled(position);
                        });
                    }
                    ScrollDelta::Lines(lines) => {
                        if event.modifiers.control || bypass_all || is_bypassed(event.position) {
                            return;
                        }
                        if lines.x == 0.0 && lines.y == 0.0 {
                            return;
                        }
                        cx.stop_propagation();
                        super::scrollbar::wheel_turned(event.position);
                        wheel_state.0.borrow_mut().add_wheel(
                            Instant::now(),
                            event.position,
                            lines,
                            event.modifiers,
                        );
                        if instant() {
                            // Once this event is through, not a frame later.
                            let shared = wheel_state.clone();
                            window.defer(cx, move |window, cx| {
                                send_step(&shared, window, cx);
                            });
                        } else {
                            schedule_tick(wheel_state.clone(), window);
                        }
                    }
                }
            });
            let press_state = shared.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    press_state.0.borrow_mut().cancel();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The first step after a rest is the longest of the glide, and only a little longer than the second: at a high
    /// refresh rate it is no jump.
    #[test]
    fn the_first_step_fits_the_refresh_rate() {
        for hertz in [60.0, 144.0, 240.0, 360.0] {
            let frame = Duration::from_secs_f64(1.0 / hertz);
            let mut glide = WheelGlide::default();
            let mut now = Instant::now();
            glide.add_wheel(
                now,
                point(px(400.), px(300.)),
                Point { x: 0.0, y: -3.0 },
                Modifiers::default(),
            );
            let mut step = || {
                now += frame;
                -f32::from(glide.step(now, false).unwrap().1.y)
            };
            let (first, second) = (step(), step());
            assert!(second < first && first < second * 1.4, "{hertz} Hz: {first} then {second}");
        }
    }

    #[test]
    fn one_windows_notch_glides_exactly_100_pixels_monotonically() {
        let mut glide = WheelGlide::default();
        let mut now = Instant::now();
        glide.add_wheel(
            now,
            point(px(400.), px(300.)),
            Point { x: 0.0, y: -3.0 },
            Modifiers::default(),
        );
        let mut steps = Vec::new();
        while glide.active && steps.len() < 120 {
            now += Duration::from_micros(16_667);
            if let Some((_, delta, _)) = glide.step(now, false) {
                steps.push(f32::from(delta.y));
            }
        }
        assert!(!glide.active, "glide should finish within 120 frames");
        assert!(
            (8..=20).contains(&steps.len()),
            "expected ~10-16 frames at 60 Hz, got {}",
            steps.len()
        );
        assert!(
            steps.iter().all(|&d| d < 0.0),
            "every step must move downward without overshoot"
        );
        // First frame moves crisply (20..35 px of 100 px).
        assert!(
            steps[0] < -20.0 && steps[0] > -35.0,
            "first step was {}",
            steps[0]
        );
        let total: f32 = steps.iter().sum();
        assert!(
            (total + 100.0).abs() < 0.01,
            "sum of steps must equal -100 px, got {total}"
        );
    }

    #[test]
    fn high_refresh_rate_converges_to_same_distance_with_more_frames() {
        let mut glide = WheelGlide::default();
        let mut now = Instant::now();
        glide.add_wheel(
            now,
            point(px(400.), px(300.)),
            Point { x: 0.0, y: -3.0 },
            Modifiers::default(),
        );
        let mut steps = Vec::new();
        while glide.active && steps.len() < 200 {
            if let Some((_, delta, _)) = glide.step(now, false) {
                steps.push(f32::from(delta.y));
            }
            now += Duration::from_micros(6_944); // 144 Hz
        }
        assert!(!glide.active);
        assert!(steps.len() >= 20, "144 Hz should produce 20+ smooth frames");
        let total: f32 = steps.iter().sum();
        assert!((total + 100.0).abs() < 0.02, "total={total}");
    }

    #[test]
    fn reversing_direction_cancels_opposing_momentum_immediately() {
        let mut glide = WheelGlide::default();
        let pos = point(px(100.), px(100.));
        let now = Instant::now();
        glide.add_wheel(now, pos, Point { x: 0.0, y: -6.0 }, Modifiers::default());
        let first = glide.step(now, false).unwrap().1;
        assert!(f32::from(first.y) < 0.0);
        // Reverse immediately: old negative remainder is dropped and positive delta starts fresh.
        glide.add_wheel(now, pos, Point { x: 0.0, y: 3.0 }, Modifiers::default());
        let next = glide
            .step(now + Duration::from_millis(16), false)
            .unwrap()
            .1;
        assert!(f32::from(next.y) > 0.0);
        let mut total = f32::from(next.y);
        let mut t = now + Duration::from_millis(32);
        while glide.active {
            if let Some((_, d, _)) = glide.step(t, false) {
                total += f32::from(d.y);
            }
            t += Duration::from_millis(16);
        }
        assert!((total - 100.0).abs() < 0.01, "reversed total={total}");
    }

    #[test]
    fn reduced_motion_delivers_full_step_in_one_frame() {
        let mut glide = WheelGlide::default();
        glide.add_wheel(
            Instant::now(),
            point(px(100.), px(100.)),
            Point { x: 0.0, y: -3.0 },
            Modifiers::default(),
        );
        let (_, delta, _) = glide.step(Instant::now(), true).unwrap();
        assert!((f32::from(delta.y) + 100.0).abs() < 0.01);
        assert!(!glide.active);
    }

    #[test]
    fn continuous_notches_accumulate_exact_distance() {
        let mut glide = WheelGlide::default();
        let pos = point(px(100.), px(100.));
        let mut now = Instant::now();
        let mut total = 0.0f32;
        for _ in 0..4 {
            glide.add_wheel(now, pos, Point { x: 0.0, y: -3.0 }, Modifiers::default());
            for _ in 0..3 {
                if let Some((_, d, _)) = glide.step(now, false) {
                    total += f32::from(d.y);
                }
                now += Duration::from_millis(16);
            }
        }
        while glide.active {
            if let Some((_, d, _)) = glide.step(now, false) {
                total += f32::from(d.y);
            }
            now += Duration::from_millis(16);
        }
        assert!((total + 400.0).abs() < 0.05, "total={total}");
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use gpui::{Context, InteractiveElement, ParentElement, Render, div};

    struct Page {
        glide: Shared,
        smooth: bool,
        seen: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            begin_frame(self.smooth);
            let seen = self.seen.clone();
            div()
                .size_full()
                .on_scroll(move |event, _, _| {
                    if let ScrollDelta::Pixels(delta) = event.delta {
                        seen.borrow_mut().push(f32::from(delta.y));
                    }
                })
                .child(layer(self.glide.clone(), false))
        }
    }

    #[gpui::test]
    fn without_smooth_scrolling_a_notch_lands_before_the_next_frame(cx: &mut gpui::TestAppContext) {
        for (smooth, landed) in [(true, 0.), (false, -200.)] {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let seen_by_page = seen.clone();
            let (_, cx) = cx.add_window_view(|_, _| Page {
                glide: Shared::default(),
                smooth,
                seen: seen_by_page,
            });
            cx.update(|window, cx| {
                for _ in 0..2 {
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: point(px(20.), px(20.)),
                            delta: ScrollDelta::Lines(point(0., -3.)),
                            modifiers: Modifiers::default(),
                            touch_phase: TouchPhase::Moved,
                            source: ScrollSource::Pointer,
                        }),
                        cx,
                    );
                }
            });
            // Two notches before one frame may come together.
            let moved: f32 = seen.borrow().iter().sum();
            assert_eq!(moved.round(), landed, "smooth {smooth}");
        }
    }
}
