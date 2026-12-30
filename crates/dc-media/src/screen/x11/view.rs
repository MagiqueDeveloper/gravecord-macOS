//! One monitor or window of the X server as pictures: found, followed as it moves, resizes and hides, and read through
//! the MIT-SHM extension, or over the connection where that is missing.

use super::list::{self, ROOT_DISPLAY};
use super::pure::{Area, Layout, Pointer, fingerprint, on_black, without_shadow};
use crate::screen::SourceId;
use crate::{Error, Result};
use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::time::{Duration, Instant};
use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    errors::{ConnectionError, ReplyError, ReplyOrIdError},
    protocol::{
        Event, composite,
        composite::ConnectionExt as _,
        randr,
        randr::ConnectionExt as _,
        shm::{self, ConnectionExt as _},
        xfixes::{self, ConnectionExt as _},
        xproto::{
            Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, Depth, EventMask,
            ImageFormat, MapState, Pixmap, Screen, Visualid, Window,
        },
    },
    rust_connection::RustConnection,
};

const NO_SERVER: &str = "The X server does not answer";
pub(super) const WINDOW_GONE: &str = "The chosen window or screen is gone";
/// How often a source is looked up again without word of a change, should an event have been missed.
const RECHECK: Duration = Duration::from_secs(1);
/// How long a monitor may be missing: a mode change takes it away for a moment.
const MONITOR_MISSING: Duration = Duration::from_secs(3);
/// How long the application gets to draw the parts of its window that others covered, once the server keeps the window
/// apart. A running compositor kept it apart already.
const UNCOVERED: Duration = Duration::from_millis(150);

pub(super) fn no_server(error: impl std::fmt::Display) -> Error {
    tracing::debug!(%error, "the X server failed a request");
    Error::unavailable(NO_SERVER)
}

x11rb::atom_manager! {
    pub(super) Atoms: AtomsCookie {
        UTF8_STRING,
        _GTK_FRAME_EXTENTS,
        _NET_CLIENT_LIST,
        _NET_WM_ICON,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_DESKTOP,
        _NET_WM_WINDOW_TYPE_DOCK,
        _NET_WM_WINDOW_TYPE_NOTIFICATION,
        _NET_WM_WINDOW_TYPE_SPLASH,
        _NET_WM_WINDOW_TYPE_TOOLTIP,
    }
}

/// A connection of its own to the user's X server.
pub(super) struct Server {
    pub conn: RustConnection,
    pub number: usize,
    pub root: Window,
    pub atoms: Atoms,
}

impl Server {
    pub(super) fn connect() -> Result<Self> {
        let (conn, number) = x11rb::connect(None).map_err(no_server)?;
        let root = conn.setup().roots[number].root;
        let atoms = Atoms::new(&conn)
            .map_err(no_server)?
            .reply()
            .map_err(no_server)?;
        Ok(Self {
            conn,
            number,
            root,
            atoms,
        })
    }

    fn screen(&self) -> &Screen {
        &self.conn.setup().roots[self.number]
    }

    pub(super) fn has(&self, extension: &'static str) -> bool {
        matches!(self.conn.extension_information(extension), Ok(Some(_)))
    }

    /// The 32-bit values of a property; empty when it is missing or something else.
    pub(super) fn values(
        &self,
        window: Window,
        property: Atom,
        kind: impl Into<Atom>,
    ) -> std::result::Result<Vec<u32>, ReplyError> {
        let reply = self
            .conn
            .get_property(false, window, property, kind, 0, 4096)?
            .reply()?;
        Ok(reply.value32().into_iter().flatten().collect())
    }

    fn layout(&self, depth: u8, visual: Visualid) -> Layout {
        let setup = self.conn.setup();
        let masks = self
            .screen()
            .allowed_depths
            .iter()
            .flat_map(|Depth { visuals, .. }| visuals)
            .find(|known| known.visual_id == visual)
            .map_or([0; 3], |known| {
                [known.red_mask, known.green_mask, known.blue_mask]
            });
        Layout {
            depth,
            bits_per_pixel: setup
                .pixmap_formats
                .iter()
                .find(|format| format.depth == depth)
                .map_or(0, |format| format.bits_per_pixel),
            little_endian: setup.image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
            masks,
        }
    }

    /// Whether a compositing manager runs (it owns `_NET_WM_CM_S<screen>`).
    fn composited(&self) -> std::result::Result<bool, ReplyError> {
        let name = format!("_NET_WM_CM_S{}", self.number);
        let atom = self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom;
        Ok(self.conn.get_selection_owner(atom)?.reply()?.owner != x11rb::NONE)
    }
}

/// Whether the server draws the screen itself, rather than being XWayland inside a Wayland session.
pub(super) fn real_server() -> bool {
    let Ok(server) = Server::connect() else {
        return false;
    };
    // XWayland before 23.1 has no extension that names it, but its monitors do.
    !server.has("XWAYLAND")
        && list::monitors(&server).is_ok_and(|monitors| {
            !monitors.iter().any(|monitor| {
                server
                    .conn
                    .get_atom_name(monitor.id)
                    .ok()
                    .and_then(|name| name.reply().ok())
                    .is_some_and(|reply| reply.name.starts_with(b"XWAYLAND"))
            })
        })
}

/// Memory the server writes pictures into. It is read like a file, so nothing here maps it.
struct Segment {
    id: shm::Seg,
    memory: File,
    size: usize,
}

/// Where the last picture read is kept.
enum Store {
    Shared(Option<Segment>),
    /// Without MIT-SHM each picture comes over the connection, and the last one is kept apart.
    Copied(Vec<u8>),
}

/// What a source is read from right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    drawable: u32,
    /// The part of the drawable that is read.
    read: Area,
    /// Where that part goes in the picture.
    at: (i32, i32),
    width: u32,
    height: u32,
}

enum What {
    Monitor {
        id: u64,
        area: Area,
        missing: Option<Instant>,
    },
    Window {
        id: Window,
        kept: Option<Kept>,
        /// Whether the server keeps the window's whole picture, whatever covers it.
        whole: bool,
        /// Its application part, from the window's own corner.
        inner: Area,
    },
}

/// The picture the server keeps of a window, by the name asked for it. A resize makes a new one.
#[derive(Clone, Copy)]
struct Kept {
    pixmap: Pixmap,
    /// The window's width, height and border as it was named.
    size: (u16, u16, u16),
    /// The pixmap's own size: the server may have been a resize ahead.
    width: u32,
    height: u32,
}

/// What tells one picture from the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    print: u64,
    width: u32,
    height: u32,
    pointer: Option<(u32, i32, i32)>,
}

pub(super) struct Shot {
    pub width: u32,
    pub height: u32,
    /// Tight BGRA; the fourth byte says nothing.
    pub data: Vec<u8>,
}

pub(super) enum Look {
    New(Shot),
    /// Nothing changed since the last picture.
    Same,
    /// There is nothing to read now: a minimised window, or one changing its size.
    Hidden,
    Gone,
}

/// A source being read.
pub(super) struct View {
    server: Server,
    screen: Area,
    what: What,
    target: Option<Target>,
    draws_pointer: bool,
    store: Store,
    /// Something about the source changed since it was last looked up.
    changed: bool,
    remapped: bool,
    looked_up: Instant,
    gone: bool,
    last: Option<(Mark, Target, Option<Pointer>)>,
    spare: Vec<u8>,
}

/// Turns the server's refusal into `None`; a connection that broke stays an error.
fn refused<T>(
    result: std::result::Result<T, ReplyError>,
) -> std::result::Result<Option<T>, ConnectionError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(ReplyError::X11Error(_)) => Ok(None),
        Err(ReplyError::ConnectionError(error)) => Err(error),
    }
}

impl View {
    /// Finds `source` and prepares to read it. `shared` allows MIT-SHM, where the server has it.
    pub(super) fn open(source: SourceId, pointer: bool, shared: bool) -> Result<Self> {
        let server = Server::connect()?;
        let shared = shared && shares_memory(&server).map_err(no_server)?;
        let draws_pointer = pointer
            && server.has(xfixes::X11_EXTENSION_NAME)
            && refused(
                server
                    .conn
                    .xfixes_query_version(4, 0)
                    .map_err(no_server)?
                    .reply(),
            )
            .map_err(no_server)?
            .is_some();
        // The root's own events tell of its size where RandR is missing.
        watch(&server, server.root).map_err(no_server)?;
        let what = match source {
            SourceId::Display(id) => {
                let screen = server.screen();
                if let Some(problem) = server
                    .layout(screen.root_depth, screen.root_visual)
                    .problem()
                {
                    return Err(Error::unavailable(problem));
                }
                if server.has(randr::X11_EXTENSION_NAME) {
                    server
                        .conn
                        .randr_select_input(
                            server.root,
                            randr::NotifyMask::SCREEN_CHANGE
                                | randr::NotifyMask::CRTC_CHANGE
                                | randr::NotifyMask::OUTPUT_CHANGE,
                        )
                        .map_err(no_server)?;
                }
                What::Monitor {
                    id,
                    area: Area::default(),
                    missing: None,
                }
            }
            SourceId::Window(id) => {
                let id = Window::try_from(id).map_err(|_| Error::unavailable(WINDOW_GONE))?;
                open_window(&server, id)?
            }
        };
        let mut view = Self {
            server,
            screen: Area::default(),
            what,
            target: None,
            draws_pointer,
            store: if shared {
                Store::Shared(None)
            } else {
                Store::Copied(Vec::new())
            },
            changed: true,
            remapped: false,
            looked_up: Instant::now(),
            gone: false,
            last: None,
            spare: Vec::new(),
        };
        view.look_up().map_err(no_server)?;
        let missing = matches!(
            view.what,
            What::Monitor {
                missing: Some(_),
                ..
            }
        );
        if view.gone || missing {
            return Err(Error::unavailable(WINDOW_GONE));
        }
        Ok(view)
    }

    /// Reads what the source shows now, if that differs from the last picture. An error means the server is gone.
    pub(super) fn look(&mut self) -> std::result::Result<Look, ConnectionError> {
        self.read_events()?;
        if self.changed || self.looked_up.elapsed() >= RECHECK {
            self.look_up()?;
        }
        if self.gone {
            return Ok(Look::Gone);
        }
        let Some(target) = self.target else {
            return Ok(Look::Hidden);
        };
        // Sent together, so the pointer and where the window is cost no round trip of their own.
        let conn = &self.server.conn;
        let pointer = if self.draws_pointer {
            let corner = match &self.what {
                What::Monitor { .. } => None,
                What::Window { id, .. } => {
                    Some(conn.translate_coordinates(*id, self.server.root, 0, 0)?)
                }
            };
            Some((conn.xfixes_get_cursor_image()?, corner))
        } else {
            None
        };
        let mut data = std::mem::take(&mut self.spare);
        let read = read(conn, &mut self.store, target, &mut data)?;
        let pointer = match pointer {
            None => None,
            Some((image, corner)) => {
                let corner = match corner {
                    None => Some((0, 0)),
                    Some(asked) => refused(asked.reply())?
                        .map(|place| (i32::from(place.dst_x), i32::from(place.dst_y))),
                };
                refused(image.reply())?
                    .zip(corner)
                    .map(|(image, (x, y))| {
                        let from = match &self.what {
                            What::Monitor { area, .. } => (area.x, area.y),
                            What::Window { inner, .. } => (x + inner.x, y + inner.y),
                        };
                        Pointer {
                            serial: image.cursor_serial,
                            x: i32::from(image.x) - i32::from(image.xhot) - from.0,
                            y: i32::from(image.y) - i32::from(image.yhot) - from.1,
                            width: u32::from(image.width),
                            height: u32::from(image.height),
                            argb: image.cursor_image,
                        }
                    })
                    .filter(|pointer| {
                        let picture = Area::at_origin(target.width, target.height);
                        pointer.area().shared(picture).is_some()
                    })
            }
        };
        if !read {
            // It changed its size or went away since it was looked up.
            self.changed = true;
            self.spare = data;
            return Ok(Look::Hidden);
        }
        let mark = Mark {
            print: fingerprint(&data),
            width: target.width,
            height: target.height,
            pointer: pointer.as_ref().map(|p| (p.serial, p.x, p.y)),
        };
        if self.last.as_ref().is_some_and(|(last, ..)| *last == mark) {
            self.spare = data;
            return Ok(Look::Same);
        }
        if let Store::Copied(last) = &mut self.store {
            last.clone_from(&data);
        }
        let shot = finish(data, target, pointer.as_ref());
        self.last = Some((mark, target, pointer));
        Ok(Look::New(shot))
    }

    /// The last picture once more.
    pub(super) fn again(&mut self) -> Option<Shot> {
        let (_, target, pointer) = self.last.as_ref()?;
        let data = match &self.store {
            Store::Shared(segment) => {
                let mut data = vec![0; target.read.bytes()];
                segment.as_ref()?.memory.read_exact_at(&mut data, 0).ok()?;
                data
            }
            Store::Copied(last) => last.clone(),
        };
        Some(finish(data, *target, pointer.as_ref()))
    }

    /// Takes what the server told of the source without waiting. Whether it is still there.
    pub(super) fn follow(&mut self) -> std::result::Result<bool, ConnectionError> {
        self.read_events()?;
        if self.looked_up.elapsed() >= RECHECK {
            self.look_up()?;
        }
        Ok(!self.gone)
    }

    /// The picture's size now, or as it was last.
    pub(super) fn size(&self) -> Option<(u32, u32)> {
        self.target.map(|target| (target.width, target.height))
    }

    fn read_events(&mut self) -> std::result::Result<(), ConnectionError> {
        let watched = match &self.what {
            What::Window { id, .. } => *id,
            What::Monitor { .. } => self.server.root,
        };
        while let Some(event) = self.server.conn.poll_for_event()? {
            match event {
                Event::DestroyNotify(event) if event.window == watched => self.gone = true,
                Event::MapNotify(event) if event.window == watched => {
                    self.changed = true;
                    self.remapped = true;
                }
                Event::ConfigureNotify(_)
                | Event::UnmapNotify(_)
                | Event::ReparentNotify(_)
                | Event::RandrNotify(_)
                | Event::RandrScreenChangeNotify(_) => self.changed = true,
                _ => {}
            }
        }
        Ok(())
    }

    /// Finds the source again: where it is, how large, and what to read it from.
    fn look_up(&mut self) -> std::result::Result<(), ConnectionError> {
        self.changed = false;
        self.looked_up = Instant::now();
        let server = &self.server;
        let Some(root) = refused(server.conn.get_geometry(server.root)?.reply())? else {
            self.target = None;
            return Ok(());
        };
        self.screen = Area::at_origin(u32::from(root.width), u32::from(root.height));
        match &mut self.what {
            What::Monitor { id, area, missing } => {
                let found = if *id == ROOT_DISPLAY {
                    Some(self.screen)
                } else {
                    refused(list::monitors(server))?
                        .into_iter()
                        .flatten()
                        .find(|monitor| u64::from(monitor.id) == *id)
                        .map(|monitor| monitor.area)
                };
                let Some(found) = found else {
                    self.gone =
                        missing.get_or_insert_with(Instant::now).elapsed() >= MONITOR_MISSING;
                    self.target = None;
                    return Ok(());
                };
                (*area, *missing) = (found, None);
                self.target = found.shared(self.screen).map(|read| Target {
                    drawable: server.root,
                    read,
                    at: (read.x - found.x, read.y - found.y),
                    width: found.width,
                    height: found.height,
                });
            }
            What::Window {
                id,
                kept,
                whole,
                inner,
            } => {
                let attributes = server.conn.get_window_attributes(*id)?;
                let geometry = server.conn.get_geometry(*id)?;
                let extents = server.conn.get_property(
                    false,
                    *id,
                    server.atoms._GTK_FRAME_EXTENTS,
                    AtomEnum::CARDINAL,
                    0,
                    4,
                )?;
                let (Some(attributes), Some(geometry)) =
                    (refused(attributes.reply())?, refused(geometry.reply())?)
                else {
                    self.gone = true;
                    return Ok(());
                };
                let extents: Vec<u32> = refused(extents.reply())?
                    .iter()
                    .filter_map(|reply| reply.value32())
                    .flatten()
                    .collect();
                if attributes.map_state != MapState::VIEWABLE {
                    self.target = None;
                    return Ok(());
                }
                let border = i32::from(geometry.border_width);
                if !*whole {
                    // Only what is on the screen can be read, and it shows whatever covers the window.
                    let Some(place) = refused(
                        server
                            .conn
                            .translate_coordinates(*id, server.root, 0, 0)?
                            .reply(),
                    )?
                    else {
                        self.target = None;
                        return Ok(());
                    };
                    let (x, y) = (i32::from(place.dst_x), i32::from(place.dst_y));
                    *inner = without_shadow(
                        u32::from(geometry.width),
                        u32::from(geometry.height),
                        &extents,
                    );
                    let on_screen = inner.moved(x, y);
                    self.target = on_screen.shared(self.screen).map(|read| Target {
                        drawable: *id,
                        read: read.moved(-x, -y),
                        at: (read.x - on_screen.x, read.y - on_screen.y),
                        width: inner.width,
                        height: inner.height,
                    });
                    return Ok(());
                }
                let size = (geometry.width, geometry.height, geometry.border_width);
                if self.remapped || kept.is_none_or(|kept| kept.size != size) {
                    let Some(named) = name_picture(server, *id, size)? else {
                        // It was unmapped just now; its own event is on the way.
                        self.target = None;
                        return Ok(());
                    };
                    if let Some(old) = kept.replace(named) {
                        server.conn.free_pixmap(old.pixmap)?;
                    }
                    self.remapped = false;
                }
                let Some(kept) = kept else {
                    return Ok(());
                };
                let frame = 2 * u32::from(geometry.border_width);
                *inner = without_shadow(
                    kept.width.saturating_sub(frame),
                    kept.height.saturating_sub(frame),
                    &extents,
                );
                let read = inner.moved(border, border);
                self.target = (inner.bytes() > 0).then_some(Target {
                    drawable: kept.pixmap,
                    read,
                    at: (0, 0),
                    width: inner.width,
                    height: inner.height,
                });
            }
        }
        Ok(())
    }
}

/// Asks for a source's changes: its size, whether it is shown, and its end.
fn watch(server: &Server, window: Window) -> std::result::Result<bool, ConnectionError> {
    let events = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
    refused(
        server
            .conn
            .change_window_attributes(window, &events)?
            .check(),
    )
    .map(|done| done.is_some())
}

fn open_window(server: &Server, id: Window) -> Result<What> {
    let gone = || Error::unavailable(WINDOW_GONE);
    if !watch(server, id).map_err(no_server)? {
        return Err(gone());
    }
    let attributes = server.conn.get_window_attributes(id).map_err(no_server)?;
    let geometry = server.conn.get_geometry(id).map_err(no_server)?;
    let (Some(attributes), Some(geometry)) = (
        refused(attributes.reply()).map_err(no_server)?,
        refused(geometry.reply()).map_err(no_server)?,
    ) else {
        return Err(gone());
    };
    if let Some(problem) = server.layout(geometry.depth, attributes.visual).problem() {
        return Err(Error::unavailable(problem));
    }
    let whole = keep_whole(server, id).map_err(no_server)?;
    if !whole {
        tracing::warn!("the X server has no Composite extension: what covers a window is shared");
    } else if !refused(server.composited())
        .map_err(no_server)?
        .unwrap_or(false)
    {
        std::thread::sleep(UNCOVERED);
    }
    Ok(What::Window {
        id,
        kept: None,
        whole,
        inner: Area::default(),
    })
}

/// Has the server keep the window's whole picture, covered or not, until this connection ends.
fn keep_whole(server: &Server, id: Window) -> std::result::Result<bool, ConnectionError> {
    if !server.has(composite::X11_EXTENSION_NAME) {
        return Ok(false);
    }
    let version = refused(server.conn.composite_query_version(0, 4)?.reply())?;
    // `NameWindowPixmap` came with 0.2.
    if !version.is_some_and(|v| (v.major_version, v.minor_version) >= (0, 2)) {
        return Ok(false);
    }
    let kept = server
        .conn
        .composite_redirect_window(id, composite::Redirect::AUTOMATIC)?
        .check();
    Ok(refused(kept)?.is_some())
}

fn name_picture(
    server: &Server,
    id: Window,
    size: (u16, u16, u16),
) -> std::result::Result<Option<Kept>, ConnectionError> {
    let Ok(pixmap) = server.conn.generate_id() else {
        return Ok(None);
    };
    let named = server
        .conn
        .composite_name_window_pixmap(id, pixmap)?
        .check();
    if refused(named)?.is_none() {
        return Ok(None);
    }
    let geometry = refused(server.conn.get_geometry(pixmap)?.reply())?;
    Ok(geometry.map(|geometry| Kept {
        pixmap,
        size,
        width: u32::from(geometry.width),
        height: u32::from(geometry.height),
    }))
}

/// MIT-SHM 1.2 hands the memory over as a file.
fn shares_memory(server: &Server) -> std::result::Result<bool, ConnectionError> {
    if !server.has(shm::X11_EXTENSION_NAME) {
        return Ok(false);
    }
    let version = refused(server.conn.shm_query_version()?.reply())?;
    Ok(version.is_some_and(|v| (v.major_version, v.minor_version) >= (1, 2)))
}

/// Reads the target into `data`; false when the server refused, because the source just changed.
fn read(
    conn: &RustConnection,
    store: &mut Store,
    target: Target,
    data: &mut Vec<u8>,
) -> std::result::Result<bool, ConnectionError> {
    let (area, size) = (target.read, target.read.bytes());
    let place = |value: i32| i16::try_from(value).unwrap_or(i16::MAX);
    let length = |value: u32| u16::try_from(value).unwrap_or(u16::MAX);
    let (x, y) = (place(area.x), place(area.y));
    let (width, height) = (length(area.width), length(area.height));
    if let Store::Shared(segment) = store {
        // The last picture stays where it is until the next one is read.
        let larger = if segment.as_ref().is_some_and(|segment| segment.size >= size) {
            None
        } else {
            match share(conn, size) {
                Ok(new) => Some(new),
                Err(ReplyOrIdError::ConnectionError(error)) => return Err(error),
                Err(error) => {
                    tracing::warn!(%error, "no memory shared with the X server; pictures are copied");
                    *store = Store::Copied(Vec::new());
                    return Ok(false);
                }
            }
        };
        let Some(into) = larger.as_ref().or(segment.as_ref()) else {
            return Ok(false);
        };
        let asked = conn.shm_get_image(
            target.drawable,
            x,
            y,
            width,
            height,
            !0,
            ImageFormat::Z_PIXMAP.into(),
            into.id,
            0,
        )?;
        if refused(asked.reply())?.is_none() {
            if let Some(unused) = larger {
                conn.shm_detach(unused.id)?;
            }
            return Ok(false);
        }
        data.resize(size, 0);
        if let Err(error) = into.memory.read_exact_at(data, 0) {
            tracing::warn!(%error, "memory shared with the X server cannot be read; pictures are copied");
            *store = Store::Copied(Vec::new());
            return Ok(false);
        }
        if larger.is_some()
            && let Some(old) = std::mem::replace(segment, larger)
        {
            conn.shm_detach(old.id)?;
        }
        return Ok(true);
    }
    let asked = conn.get_image(
        ImageFormat::Z_PIXMAP,
        target.drawable,
        x,
        y,
        width,
        height,
        !0,
    )?;
    let Some(image) = refused(asked.reply())? else {
        return Ok(false);
    };
    *data = image.data;
    // The server pads what it sends.
    if data.len() < size {
        return Ok(false);
    }
    data.truncate(size);
    Ok(true)
}

fn share(conn: &RustConnection, size: usize) -> std::result::Result<Segment, ReplyOrIdError> {
    let id = conn.generate_id()?;
    let bytes = u32::try_from(size).unwrap_or(u32::MAX);
    let reply = conn.shm_create_segment(id, bytes, false)?.reply()?;
    Ok(Segment {
        id,
        memory: File::from(reply.shm_fd),
        size,
    })
}

fn finish(data: Vec<u8>, target: Target, pointer: Option<&Pointer>) -> Shot {
    let Target {
        read,
        at,
        width,
        height,
        ..
    } = target;
    let mut data = if (read.width, read.height) == (width, height) {
        data
    } else {
        let at = Area {
            x: at.0,
            y: at.1,
            ..read
        };
        on_black(&data, at, width, height)
    };
    if let Some(pointer) = pointer {
        pointer.draw(&mut data, width, height);
    }
    Shot {
        width,
        height,
        data,
    }
}
