//! The capture against a real X server. Ignored, for they need a virtual one of their own with a window manager and
//! draw on it: `xvfb-run -s "-screen 0 1920x1080x24" sh -c 'openbox & cargo test -p dc-media x11::live -- --ignored
//! --test-threads=1 --skip only_'`. Each `only_...` test needs a server started as its reason says.

use super::capture::{Capture, thumbnail};
use super::list::{self, ROOT_DISPLAY, sources, window_pid};
use super::view::{Look, Server, Shot, View};
use crate::screen::{SourceId, portal};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::{
    COPY_DEPTH_FROM_PARENT,
    connection::Connection as _,
    protocol::{
        randr::{self, ConnectionExt as _},
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux,
            ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, MapState, PropMode,
            Rectangle, StackMode, Window, WindowClass,
        },
    },
    wrapper::ConnectionExt as _,
};

const RED: u32 = 0xc8_2814;
const GREEN: u32 = 0x14_b43c;
const BLUE: u32 = 0x1e_46d2;
const WHITE: u32 = 0xf0_f0f0;
const YELLOW: u32 = 0xff_e000;
const WALL: u32 = 0x40_3050;

/// The windows of a test. They go with its connection.
struct Stage(Server);

impl Stage {
    fn new() -> Self {
        let stage = Self(Server::connect().expect("an X server"));
        let (width, height) = stage.screen_size();
        // Below everything, for a known color where no window is, with a compositor too.
        let wall = stage.window((0, 0, width, height), [WALL; 4], true);
        let below = ConfigureWindowAux::new().stack_mode(StackMode::BELOW);
        stage.0.conn.configure_window(wall, &below).unwrap();
        stage.point_at(width as i16 - 2, height as i16 - 2);
        stage
    }

    fn screen_size(&self) -> (u16, u16) {
        let root = self
            .0
            .conn
            .get_geometry(self.0.root)
            .unwrap()
            .reply()
            .unwrap();
        (root.width, root.height)
    }

    /// A shown window of four colored quarters: top left, top right, bottom left, bottom right.
    fn window(
        &self,
        (x, y, width, height): (i16, i16, u16, u16),
        colors: [u32; 4],
        free: bool,
    ) -> Window {
        let conn = &self.0.conn;
        let window = conn.generate_id().unwrap();
        let aux = CreateWindowAux::new()
            .override_redirect(u32::from(free))
            .background_pixel(colors[0]);
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            self.0.root,
            x,
            y,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &aux,
        )
        .unwrap();
        self.paint(window, (width, height), colors);
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"stage",
        )
        .unwrap();
        conn.map_window(window).unwrap();
        self.until("the window is shown", || self.shown(window));
        if !free {
            // The window manager puts it where it likes first.
            let place = ConfigureWindowAux::new()
                .x(i32::from(x))
                .y(i32::from(y))
                .width(u32::from(width))
                .height(u32::from(height));
            conn.configure_window(window, &place).unwrap();
            conn.sync().unwrap();
            std::thread::sleep(Duration::from_millis(200));
        }
        window
    }

    /// Sets a window's background, which the server draws by itself.
    fn paint(&self, window: Window, (width, height): (u16, u16), colors: [u32; 4]) {
        let conn = &self.0.conn;
        let (picture, gc) = (conn.generate_id().unwrap(), conn.generate_id().unwrap());
        let depth = conn.setup().roots[self.0.number].root_depth;
        conn.create_pixmap(depth, picture, window, width, height)
            .unwrap();
        conn.create_gc(gc, picture, &CreateGCAux::new()).unwrap();
        let (half_width, half_height) = (width / 2, height / 2);
        for (index, color) in colors.into_iter().enumerate() {
            let (right, low) = (index % 2 == 1, index >= 2);
            conn.change_gc(
                gc,
                &x11rb::protocol::xproto::ChangeGCAux::new().foreground(color),
            )
            .unwrap();
            let quarter = Rectangle {
                x: if right { half_width as i16 } else { 0 },
                y: if low { half_height as i16 } else { 0 },
                width: width - half_width,
                height: height - half_height,
            };
            conn.poly_fill_rectangle(picture, gc, &[quarter]).unwrap();
        }
        conn.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().background_pixmap(picture),
        )
        .unwrap();
        conn.clear_area(false, window, 0, 0, 0, 0).unwrap();
        conn.free_pixmap(picture).unwrap();
        conn.free_gc(gc).unwrap();
        conn.sync().unwrap();
    }

    fn shown(&self, window: Window) -> bool {
        self.0
            .conn
            .get_window_attributes(window)
            .unwrap()
            .reply()
            .is_ok_and(|reply| reply.map_state == MapState::VIEWABLE)
    }

    fn change(&self, window: Window, aux: &ConfigureWindowAux) {
        self.0.conn.configure_window(window, aux).unwrap();
        self.0.conn.sync().unwrap();
    }

    fn minimise(&self, window: Window) {
        let conn = &self.0.conn;
        let atom = conn
            .intern_atom(false, b"WM_CHANGE_STATE")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        const ICONIC: u32 = 3;
        let message = ClientMessageEvent::new(32, window, atom, [ICONIC, 0, 0, 0, 0]);
        let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        conn.send_event(false, self.0.root, to, message).unwrap();
        self.until("the window is minimised", || !self.shown(window));
    }

    fn point_at(&self, x: i16, y: i16) {
        self.0
            .conn
            .warp_pointer(x11rb::NONE, self.0.root, 0, 0, 0, 0, x, y)
            .unwrap();
        self.0.conn.sync().unwrap();
    }

    /// Gives a window a pointer that is a solid yellow square of 16 pixels, its tip in its corner.
    fn square_pointer(&self, window: Window) {
        let conn = &self.0.conn;
        let ids: Vec<u32> = (0..3).map(|_| conn.generate_id().unwrap()).collect();
        let &[bits, gc, cursor] = ids.as_slice() else {
            unreachable!()
        };
        conn.create_pixmap(1, bits, self.0.root, 16, 16).unwrap();
        conn.create_gc(gc, bits, &CreateGCAux::new().foreground(1))
            .unwrap();
        let all = Rectangle {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        };
        conn.poly_fill_rectangle(bits, gc, &[all]).unwrap();
        conn.create_cursor(cursor, bits, bits, 0xffff, 0xe0e0, 0, 0, 0, 0, 0, 0)
            .unwrap();
        conn.change_window_attributes(window, &ChangeWindowAttributesAux::new().cursor(cursor))
            .unwrap();
        conn.sync().unwrap();
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) {
        until(what, done);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn window(id: Window) -> SourceId {
    SourceId::Window(u64::from(id))
}

fn first_monitor() -> SourceId {
    sources().unwrap()[0].id
}

fn color(shot: &Shot, x: u32, y: u32) -> u32 {
    let at = ((y * shot.width + x) * 4) as usize;
    u32::from_le_bytes([shot.data[at], shot.data[at + 1], shot.data[at + 2], 0])
}

/// The colors in the middle of a picture's quarters.
fn quarters(shot: &Shot) -> [u32; 4] {
    let (w, h) = (shot.width, shot.height);
    [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| color(shot, w * x / 4, h * y / 4))
}

/// Looks until a picture is as it should be.
fn see(view: &mut View, what: &str, wanted: impl Fn(&Shot) -> bool) -> Shot {
    let mut last = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Look::New(shot) = view.look().expect("the server answers") {
            assert_eq!(shot.data.len(), (shot.width * shot.height * 4) as usize);
            if wanted(&shot) {
                return shot;
            }
            last = Some(shot);
        }
        assert!(
            Instant::now() < deadline,
            "never: {what}; last {:?}",
            last.map(|shot| (
                shot.width,
                shot.height,
                quarters(&shot).map(|c| format!("{c:06x}"))
            ))
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Writes a picture where a person can look at it, when `X11_PICTURES` names a folder.
fn save(name: &str, width: u32, height: u32, rgba: Vec<u8>) {
    let Some(folder) = std::env::var_os("X11_PICTURES") else {
        return;
    };
    let path = std::path::Path::new(&folder).join(format!("{name}.png"));
    image::RgbaImage::from_raw(width, height, rgba)
        .unwrap()
        .save(path)
        .unwrap();
}

fn save_shot(name: &str, shot: &Shot) {
    let rgba = shot
        .data
        .chunks_exact(4)
        .flat_map(|p| [p[2], p[1], p[0], 255])
        .collect();
    save(name, shot.width, shot.height, rgba);
}

struct Program(Child);

impl Program {
    fn start(name: &str, args: &[&str]) -> Self {
        Self(
            Command::new(name)
                .args(args)
                .spawn()
                .unwrap_or_else(|e| panic!("{name}: {e}")),
        )
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "needs an X server of its own"]
fn the_colors_of_a_window_and_of_the_screen_are_read_right() {
    let stage = Stage::new();
    let target = stage.window((100, 120, 400, 300), [RED, GREEN, BLUE, WHITE], false);
    for shared in [true, false] {
        let mut view = View::open(window(target), false, shared).unwrap();
        let shot = see(&mut view, "the window", |shot| {
            quarters(shot) == [RED, GREEN, BLUE, WHITE]
        });
        assert_eq!((shot.width, shot.height), (400, 300));
        assert!(matches!(view.look(), Ok(Look::Same)));
        let again = view.again().expect("the last picture");
        assert_eq!((again.width, again.height), (400, 300));
        assert!(again.data == shot.data);

        let mut view = View::open(first_monitor(), false, shared).unwrap();
        let (width, height) = stage.screen_size();
        let place = stage
            .0
            .conn
            .translate_coordinates(target, stage.0.root, 0, 0)
            .unwrap()
            .reply()
            .unwrap();
        let (x, y) = (place.dst_x as u32, place.dst_y as u32);
        let shot = see(&mut view, "the screen", |shot| {
            color(shot, x + 100, y + 75) == RED && color(shot, x + 300, y + 225) == WHITE
        });
        assert_eq!(
            (shot.width, shot.height),
            (u32::from(width), u32::from(height))
        );
        assert_eq!(color(&shot, 20, u32::from(height) - 20), WALL);
        save_shot(&format!("screen-shared-{shared}"), &shot);
    }
}

#[test]
#[ignore = "needs an X server of its own"]
fn the_pointer_is_drawn_where_it_is_and_only_when_wanted() {
    let stage = Stage::new();
    let target = stage.window((200, 200, 300, 200), [BLUE; 4], false);
    stage.square_pointer(target);
    let place = stage
        .0
        .conn
        .translate_coordinates(target, stage.0.root, 0, 0)
        .unwrap()
        .reply()
        .unwrap();
    let (left, top) = (place.dst_x, place.dst_y);
    stage.point_at(left + 50, top + 60);
    let mut with = View::open(window(target), true, true).unwrap();
    let shot = see(&mut with, "the pointer", |shot| {
        color(shot, 58, 68) == YELLOW
    });
    // Its square and nothing beside it.
    assert_eq!(color(&shot, 50, 60), YELLOW);
    assert_eq!(color(&shot, 65, 75), YELLOW);
    for (x, y) in [(49, 60), (50, 59), (66, 60), (50, 76)] {
        assert_eq!(color(&shot, x, y), BLUE, "{x} {y}");
    }
    assert!(matches!(with.look(), Ok(Look::Same)));
    save_shot("pointer", &shot);
    // It moves with nothing else changing, partly over the edge.
    stage.point_at(left + 295, top + 100);
    let shot = see(&mut with, "the moved pointer", |shot| {
        color(shot, 297, 105) == YELLOW
    });
    assert_eq!(color(&shot, 58, 68), BLUE);

    let mut without = View::open(window(target), false, true).unwrap();
    let shot = see(&mut without, "the window", |shot| {
        quarters(shot) == [BLUE; 4]
    });
    assert_eq!(color(&shot, 297, 105), BLUE);

    let mut screen = View::open(first_monitor(), true, true).unwrap();
    stage.point_at(left + 50, top + 60);
    see(&mut screen, "the pointer on the screen", |shot| {
        color(shot, left as u32 + 58, top as u32 + 68) == YELLOW
    });
}

#[test]
#[ignore = "needs an X server of its own"]
fn a_window_is_followed_as_it_is_covered_moved_resized_minimised_and_closed() {
    let stage = Stage::new();
    let colors = [RED, GREEN, BLUE, WHITE];
    let target = stage.window((100, 120, 400, 300), colors, false);
    let mut view = View::open(window(target), false, true).unwrap();
    let mut screen = View::open(first_monitor(), false, true).unwrap();
    see(&mut view, "the window", |shot| quarters(shot) == colors);

    // A second window on top: the screen shows it, the shared window does not, and still changes underneath.
    let (width, height) = stage.screen_size();
    let cover = stage.window((0, 0, width, height), [YELLOW; 4], true);
    see(&mut screen, "the cover", |shot| {
        quarters(shot) == [YELLOW; 4]
    });
    stage.paint(target, (400, 300), [WHITE, RED, GREEN, BLUE]);
    let shot = see(&mut view, "the covered window", |shot| {
        quarters(shot) == [WHITE, RED, GREEN, BLUE]
    });
    save_shot("covered", &shot);
    // Opened while it is covered.
    let mut late = View::open(window(target), false, true).unwrap();
    let shot = see(&mut late, "a covered window opened", |shot| {
        quarters(shot) == [WHITE, RED, GREEN, BLUE]
    });
    assert_eq!(color(&shot, 1, 1), WHITE);
    stage.0.conn.destroy_window(cover).unwrap();
    stage.paint(target, (400, 300), colors);
    see(&mut view, "the window again", |shot| {
        quarters(shot) == colors
    });

    // Mostly outside the screen, where a plain read of the window is refused.
    stage.change(
        target,
        &ConfigureWindowAux::new().x(-200).y(i32::from(height) - 100),
    );
    std::thread::sleep(Duration::from_millis(300));
    stage.paint(target, (400, 300), [BLUE, WHITE, RED, GREEN]);
    see(&mut view, "the window off the screen", |shot| {
        (shot.width, shot.height) == (400, 300) && quarters(shot) == [BLUE, WHITE, RED, GREEN]
    });
    stage.change(target, &ConfigureWindowAux::new().x(100).y(100));

    // Odd sizes, larger and smaller.
    for size in [(701u16, 433u16), (151, 97)] {
        stage.change(
            target,
            &ConfigureWindowAux::new()
                .width(u32::from(size.0))
                .height(u32::from(size.1)),
        );
        stage.paint(target, size, colors);
        see(&mut view, "the resized window", |shot| {
            (shot.width, shot.height) == (u32::from(size.0), u32::from(size.1))
                && quarters(shot) == colors
        });
    }

    stage.minimise(target);
    until("the window is hidden", || {
        matches!(view.look(), Ok(Look::Hidden))
    });
    let kept = view.again().expect("the last picture");
    assert_eq!(
        (kept.width, kept.height, quarters(&kept)),
        (151, 97, colors)
    );
    assert!(view.follow().unwrap(), "a minimised window is not gone");
    stage.0.conn.map_window(target).unwrap();
    until("the window is back", || stage.shown(target));
    stage.paint(target, (151, 97), [GREEN; 4]);
    see(&mut view, "the restored window", |shot| {
        quarters(shot) == [GREEN; 4]
    });

    stage.0.conn.destroy_window(target).unwrap();
    stage.0.conn.sync().unwrap();
    until("the window is gone", || {
        matches!(view.look(), Ok(Look::Gone))
    });
    assert!(View::open(window(target), false, true).is_err());
}

#[test]
#[ignore = "needs an X server of its own"]
fn a_share_repeats_a_still_picture_and_ends_with_its_window() {
    let stage = Stage::new();
    let target = stage.window((100, 100, 320, 240), [RED, GREEN, BLUE, WHITE], false);
    let (asked, closed) = (
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let frames = Arc::new(Mutex::new(Vec::new()));
    let wanted = Arc::new(AtomicBool::new(true));
    let mut capture = {
        let (asked, closed, frames, wanted) = (
            asked.clone(),
            closed.clone(),
            frames.clone(),
            wanted.clone(),
        );
        Capture::start(
            window(target),
            false,
            30,
            move || {
                asked.fetch_add(1, Ordering::Relaxed);
                wanted.load(Ordering::Relaxed)
            },
            move |frame| {
                frames
                    .lock()
                    .unwrap()
                    .push((frame.at, frame.width, frame.height));
            },
            move || closed.store(true, Ordering::Relaxed),
        )
        .unwrap()
    };
    std::thread::sleep(Duration::from_millis(4500));
    let still = std::mem::take(&mut *frames.lock().unwrap());
    let asked_still = asked.load(Ordering::Relaxed);
    // 4.5 seconds: the first picture (two if the window was still being drawn) and one each second.
    assert!(
        (4..=6).contains(&still.len()),
        "{} pictures of a still window",
        still.len()
    );
    assert!(
        (110..=140).contains(&asked_still),
        "asked {asked_still} times at 30 fps"
    );
    assert_eq!(super::dimensions(window(target)), Some((320, 240)));

    // Each change is a picture.
    for step in 0..30u32 {
        stage.paint(target, (320, 240), [step * 5, GREEN, BLUE, WHITE]);
        std::thread::sleep(Duration::from_millis(50));
    }
    let moving = std::mem::take(&mut *frames.lock().unwrap());
    assert!(
        moving.len() >= 28,
        "{} pictures of 30 changes",
        moving.len()
    );

    // Nobody wants pictures: none is read.
    wanted.store(false, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(100));
    frames.lock().unwrap().clear();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(frames.lock().unwrap().is_empty());
    wanted.store(true, Ordering::Relaxed);

    // Minimised, the last picture goes on.
    stage.minimise(target);
    frames.lock().unwrap().clear();
    std::thread::sleep(Duration::from_millis(3300));
    let hidden = frames.lock().unwrap().len();
    assert!(
        (2..=5).contains(&hidden),
        "{hidden} pictures of a minimised window"
    );
    assert!(capture.is_source_alive() && !closed.load(Ordering::Relaxed));

    stage.0.conn.destroy_window(target).unwrap();
    stage.0.conn.sync().unwrap();
    until("the share ends", || closed.load(Ordering::Relaxed));
    assert!(capture.ended(false));
    drop(capture);
    assert_eq!(super::dimensions(window(target)), None);
}

#[test]
#[ignore = "needs an X server of its own"]
fn a_monitor_is_found_again_where_it_moved_and_missed_when_it_goes() {
    let stage = Stage::new();
    let conn = &stage.0.conn;
    let (width, height) = stage.screen_size();
    let half = width / 2;
    let right = stage.window((half as i16, 0, half, height), [GREEN; 4], true);
    let name = conn
        .intern_atom(false, b"STAGE-1")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let place = |x: i16, width: u16| {
        let monitor = randr::MonitorInfo {
            name,
            primary: false,
            automatic: false,
            x,
            y: 0,
            width,
            height,
            width_in_millimeters: 0,
            height_in_millimeters: 0,
            outputs: Vec::new(),
        };
        conn.randr_set_monitor(stage.0.root, monitor)
            .unwrap()
            .check()
            .unwrap();
    };
    place(half as i16, half);
    let id = SourceId::Display(u64::from(name));
    let listed = sources().unwrap();
    let source = listed
        .iter()
        .find(|source| source.id == id)
        .expect("the new monitor");
    assert_eq!(
        (source.width, source.height),
        (u32::from(half), u32::from(height))
    );
    let mut view = View::open(id, false, true).unwrap();
    see(&mut view, "the right half", |shot| {
        shot.width == u32::from(half) && quarters(shot) == [GREEN; 4]
    });
    // Moved partly outside the screen: that part is black. It is away for a moment, as while a mode changes.
    let remove = || {
        conn.randr_delete_monitor(stage.0.root, name)
            .unwrap()
            .check()
            .unwrap();
    };
    remove();
    place(width as i16 - 100, 200);
    let shot = see(&mut view, "the moved monitor", |shot| shot.width == 200);
    assert_eq!((color(&shot, 50, 50), color(&shot, 150, 50)), (GREEN, 0));
    remove();
    let left = Instant::now();
    until("the monitor is missed", || {
        matches!(view.look(), Ok(Look::Hidden))
    });
    until("the monitor is gone", || {
        matches!(view.look(), Ok(Look::Gone))
    });
    assert!(left.elapsed() >= Duration::from_millis(1500));
    conn.destroy_window(right).unwrap();
    conn.sync().unwrap();
}

#[test]
#[ignore = "needs an X server of its own, and xclock"]
fn the_picker_lists_other_applications_windows_with_icons_and_pictures() {
    let stage = Stage::new();
    let conn = &stage.0.conn;
    let own = stage.window((10, 10, 200, 200), [RED; 4], false);
    let clock = Program::start(
        "xclock",
        &["-geometry", "300x260+400+200", "-bg", "#1446dc"],
    );
    let bar = Program::start("xclock", &["-name", "bar", "-title", "bar"]);
    let find = |title: &str| {
        let list = stage
            .0
            .values(
                stage.0.root,
                stage.0.atoms._NET_CLIENT_LIST,
                AtomEnum::WINDOW,
            )
            .unwrap();
        list.into_iter().find(|window| {
            conn.get_property(false, *window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 64)
                .unwrap()
                .reply()
                .is_ok_and(|reply| reply.value == title.as_bytes())
        })
    };
    until("both clocks are there", || {
        find("xclock").is_some() && find("bar").is_some()
    });
    let (id, bar_id) = (find("xclock").unwrap(), find("bar").unwrap());
    let atoms = &stage.0.atoms;
    conn.change_property32(
        PropMode::REPLACE,
        bar_id,
        atoms._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        &[atoms._NET_WM_WINDOW_TYPE_DOCK],
    )
    .unwrap();
    // A small icon and the one to draw, orange.
    let mut icon = vec![16, 16];
    icon.extend([0xff00_00ffu32; 256]);
    icon.extend([64, 64]);
    icon.extend([0xffff_8000u32; 64 * 64]);
    conn.change_property32(
        PropMode::REPLACE,
        id,
        atoms._NET_WM_ICON,
        AtomEnum::CARDINAL,
        &icon,
    )
    .unwrap();
    let title = "Clock \u{2014} \u{e7}al\u{131}\u{15f}\u{131}yor";
    conn.change_property8(
        PropMode::REPLACE,
        id,
        atoms._NET_WM_NAME,
        atoms.UTF8_STRING,
        title.as_bytes(),
    )
    .unwrap();
    conn.sync().unwrap();

    let started = Instant::now();
    let listed = sources().unwrap();
    println!("{} sources listed in {:?}", listed.len(), started.elapsed());
    for source in &listed {
        println!(
            "  {:?} {:?} {}x{}",
            source.id, source.name, source.width, source.height
        );
    }
    assert_eq!(listed[0].name, "Screen 1");
    let source = listed
        .iter()
        .find(|source| source.id == window(id))
        .expect("the clock");
    assert_eq!(
        (source.name.as_str(), source.width, source.height),
        (title, 300, 260)
    );
    let picture = source.icon.as_ref().expect("its icon");
    assert_eq!((picture.width, picture.height), (64, 64));
    assert_eq!(&picture.cpu_bytes().unwrap()[..4], &[255, 128, 0, 255]);
    for hidden in [own, bar_id] {
        assert!(listed.iter().all(|source| source.id != window(hidden)));
    }

    let started = Instant::now();
    let small = thumbnail(window(id), 447, 251).unwrap();
    println!("window preview in {:?}", started.elapsed());
    assert_eq!((small.width, small.height), (290, 251));
    let bytes = small.cpu_bytes().unwrap().to_vec();
    assert_eq!(&bytes[..4], &[0x14, 0x46, 0xdc, 255]);
    save("preview-window", small.width, small.height, bytes);
    let started = Instant::now();
    let large = thumbnail(listed[0].id, 447, 251).unwrap();
    println!("screen preview in {:?}", started.elapsed());
    save(
        "preview-screen",
        large.width,
        large.height,
        large.cpu_bytes().unwrap().to_vec(),
    );

    // Its sound is that of its process, unless the window claims to be another.
    assert_eq!(window_pid(u64::from(id)), Some(clock.0.id()));
    assert!(list::hears_window(window(id)));
    conn.change_property32(
        PropMode::REPLACE,
        id,
        atoms._NET_WM_PID,
        AtomEnum::CARDINAL,
        &[2],
    )
    .unwrap();
    conn.sync().unwrap();
    assert_eq!(window_pid(u64::from(id)), None);
    assert!(!list::hears_window(window(id)));

    stage.minimise(id);
    assert!(
        sources()
            .unwrap()
            .iter()
            .all(|source| source.id != window(id))
    );
    drop(bar);
}

/// What a picture costs. Prints; asserts nothing but that it works.
#[test]
#[ignore = "needs an X server of its own"]
fn the_cost_of_a_picture_is_measured() {
    let stage = Stage::new();
    let (width, height) = stage.screen_size();
    let dot = stage.window((40, 40, 64, 64), [RED; 4], true);
    for shared in [true, false] {
        for pointer in [true, false] {
            let mut view = View::open(first_monitor(), pointer, shared).unwrap();
            assert!(matches!(view.look(), Ok(Look::New(_))));
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..120u32 {
                stage.paint(dot, (64, 64), [round; 4]);
                for (index, times) in times.iter_mut().enumerate() {
                    let started = Instant::now();
                    let look = view.look().unwrap();
                    times.push(started.elapsed());
                    match (index, look) {
                        (0, Look::New(shot)) => drop(shot),
                        (1, Look::Same) => {}
                        _ => panic!("round {round}: the wrong look"),
                    }
                }
            }
            for (name, mut times) in ["changed", "still"].into_iter().zip(times) {
                times.sort();
                let mean = times.iter().sum::<Duration>() / times.len() as u32;
                println!(
                    "cost {width}x{height} shm={shared} pointer={pointer} {name}: mean {:.2} ms, median {:.2} ms, \
                     95% {:.2} ms",
                    mean.as_secs_f64() * 1000.,
                    times[times.len() / 2].as_secs_f64() * 1000.,
                    times[times.len() * 95 / 100].as_secs_f64() * 1000.
                );
            }
        }
    }
}

#[test]
#[ignore = "needs a session bus without a desktop portal"]
fn the_desktop_is_asked_whether_it_shares_screens() {
    struct Fake(u32);
    #[zbus::interface(name = "org.freedesktop.portal.ScreenCast")]
    impl Fake {
        #[zbus(property)]
        async fn available_source_types(&self) -> u32 {
            if self.0 == u32::MAX {
                std::future::pending::<()>().await;
            }
            self.0
        }
    }
    struct Other;
    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Other {
        #[zbus(property, name = "version")]
        fn version(&self) -> u32 {
            2
        }
    }
    let ask = || zbus::block_on(portal::offered());
    // A desktop portal with ScreenCast, or without, as where no backend shares screens.
    let serve = |types: Option<u32>| {
        zbus::block_on(async {
            let path = "/org/freedesktop/portal/desktop";
            let builder = zbus::connection::Builder::session()?
                .name("org.freedesktop.portal.Desktop")?
                .serve_at(path, Other)?;
            let builder = match types {
                Some(types) => builder.serve_at(path, Fake(types))?,
                None => builder,
            };
            builder.build().await
        })
        .unwrap()
    };
    assert_eq!(ask(), Some(false), "no portal");
    for (types, offered) in [
        (None, Some(false)),
        (Some(0), Some(false)),
        (Some(1), Some(true)),
        (Some(3), Some(true)),
        (Some(4), Some(false)),
        (Some(u32::MAX), None),
    ] {
        let portal = serve(types);
        assert_eq!(ask(), offered, "{types:?}");
        zbus::block_on(portal.close()).unwrap();
    }
    assert!(super::in_use(), "this session has no portal");
    assert!(!crate::screen::desktop_picks());
}

#[test]
#[ignore = "needs a 16-bit X server"]
fn only_on_16_bits_a_screen_is_refused_by_name() {
    let error = View::open(first_monitor(), true, true)
        .err()
        .expect("refused")
        .to_string();
    assert!(error.contains("16-bit"), "{error}");
}

#[test]
#[ignore = "needs an X server without Composite"]
fn only_without_composite_what_is_on_the_screen_is_read() {
    let stage = Stage::new();
    let target = stage.window((-100, 50, 400, 300), [RED, GREEN, BLUE, WHITE], true);
    let mut view = View::open(window(target), true, true).unwrap();
    let shot = see(&mut view, "the window", |shot| {
        color(shot, 300, 75) == GREEN
    });
    assert_eq!((shot.width, shot.height), (400, 300));
    assert_eq!((color(&shot, 99, 75), color(&shot, 101, 75)), (0, RED));
    stage.change(target, &ConfigureWindowAux::new().x(50));
    see(&mut view, "the whole window", |shot| {
        quarters(shot) == [RED, GREEN, BLUE, WHITE]
    });
}

#[test]
#[ignore = "needs an X server without RANDR"]
fn only_without_randr_the_screen_is_one_source() {
    let stage = Stage::new();
    let listed = sources().unwrap();
    assert_eq!(listed[0].id, SourceId::Display(ROOT_DISPLAY));
    let (width, height) = stage.screen_size();
    assert_eq!(
        (listed[0].width, listed[0].height),
        (u32::from(width), u32::from(height))
    );
    stage.window((50, 50, 400, 300), [RED; 4], true);
    let mut screen = View::open(listed[0].id, true, true).unwrap();
    see(&mut screen, "the screen", |shot| {
        color(shot, 150, 125) == RED && color(shot, 20, 20) == WALL
    });
}

#[test]
#[ignore = "needs an X server without XFIXES"]
fn only_without_xfixes_the_pointer_is_left_out() {
    let stage = Stage::new();
    let target = stage.window((50, 50, 400, 300), [RED; 4], true);
    stage.square_pointer(target);
    stage.point_at(100, 100);
    let mut view = View::open(window(target), true, true).unwrap();
    let shot = see(&mut view, "the window", |shot| quarters(shot) == [RED; 4]);
    assert_eq!(color(&shot, 55, 55), RED);
}

/// `X11_KILL` is the command that ends the server.
#[test]
#[ignore = "needs an X server that X11_KILL ends"]
fn only_on_a_server_that_ends_the_share_ends() {
    let closed = Arc::new(AtomicBool::new(false));
    let told = closed.clone();
    let mut capture = Capture::start(
        first_monitor(),
        true,
        30,
        || true,
        |_| {},
        move || {
            told.store(true, Ordering::Relaxed);
        },
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(capture.is_source_alive());
    let kill = std::env::var("X11_KILL").unwrap();
    assert!(
        Command::new("sh")
            .args(["-c", &kill])
            .status()
            .unwrap()
            .success()
    );
    until("the share ends", || closed.load(Ordering::Relaxed));
    assert!(capture.ended(false));
    assert!(sources().is_err());
}
