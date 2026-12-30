//! What the picker lists on X11: the monitors, and the windows the window manager says it has.

use super::pure::{Area, IconAt, argb_to_rgba, window_process, without_shadow};
use super::view::{Server, no_server};
use crate::screen::sources::{DisplayInfo, WindowInfo, assemble};
use crate::screen::{Source, SourceId, enumerate};
use crate::{Picture, Result};
use std::collections::HashSet;
use std::sync::Mutex;
use x11rb::{
    connection::RequestConnection as _,
    errors::ReplyError,
    protocol::{
        randr::{self, ConnectionExt as _},
        res::{self, ConnectionExt as _},
        xproto::{Atom, AtomEnum, ConnectionExt as _, MapState, Window},
    },
};

/// The id of the whole screen where the server cannot name monitors. No atom is this large.
pub(super) const ROOT_DISPLAY: u64 = 1 << 32;
/// The most windows asked about.
const MAX_WINDOWS: usize = 256;
/// The side a card's icon is drawn from.
const ICON_SIDE: u32 = 64;
/// The most pictures looked through in one icon property.
const MAX_ICONS: usize = 32;

pub(super) struct Monitor {
    /// Its name's atom: the same for as long as the server runs, wherever the monitor moves.
    pub id: Atom,
    pub area: Area,
    primary: bool,
}

/// The monitors in use, the primary first; none where RandR is older than 1.5.
pub(super) fn monitors(server: &Server) -> std::result::Result<Vec<Monitor>, ReplyError> {
    if server
        .conn
        .extension_information(randr::X11_EXTENSION_NAME)?
        .is_none()
    {
        return Ok(Vec::new());
    }
    let version = server.conn.randr_query_version(1, 5)?.reply()?;
    if (version.major_version, version.minor_version) < (1, 5) {
        return Ok(Vec::new());
    }
    let reply = server.conn.randr_get_monitors(server.root, true)?.reply()?;
    let mut monitors: Vec<Monitor> = reply
        .monitors
        .into_iter()
        .map(|monitor| Monitor {
            id: monitor.name,
            area: Area {
                x: i32::from(monitor.x),
                y: i32::from(monitor.y),
                width: u32::from(monitor.width),
                height: u32::from(monitor.height),
            },
            primary: monitor.primary,
        })
        .collect();
    monitors.sort_by_key(|monitor| !monitor.primary);
    Ok(monitors)
}

/// The monitors, then the windows, without this process's own, minimised ones and the desktop's parts.
pub(in crate::screen) fn sources() -> Result<Vec<Source>> {
    let server = Server::connect()?;
    // `eA` of module 742527 reads these names in the user's language.
    let named = |index: usize, handle: u64, area: Area| DisplayInfo {
        handle,
        name: format!("Screen {}", index + 1),
        width: area.width,
        height: area.height,
        refresh_hz: 0,
    };
    let mut displays: Vec<DisplayInfo> = monitors(&server)
        .map_err(no_server)?
        .into_iter()
        .enumerate()
        .map(|(index, monitor)| named(index, u64::from(monitor.id), monitor.area))
        .collect();
    if displays.is_empty() {
        let root = server
            .conn
            .get_geometry(server.root)
            .map_err(no_server)?
            .reply()
            .map_err(no_server)?;
        let area = Area::at_origin(u32::from(root.width), u32::from(root.height));
        displays.push(named(0, ROOT_DISPLAY, area));
    }
    let own = std::process::id();
    let listed = server
        .values(server.root, server.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW)
        .map_err(no_server)?;
    let mut windows = Vec::new();
    for window in listed.into_iter().take(MAX_WINDOWS) {
        match describe(&server, window, own) {
            Ok(info) => windows.push(info),
            // Closed since the list was made.
            Err(ReplyError::X11Error(_)) => {}
            Err(error) => return Err(no_server(error)),
        }
    }
    let classes: Vec<(u64, String)> = windows
        .iter()
        .map(|window| (window.hwnd, window.class.clone()))
        .collect();
    Ok(assemble(displays, windows, own, |handle| {
        icon(&server, handle as Window).ok().flatten().or_else(|| {
            let (_, class) = classes.iter().find(|(known, _)| *known == handle)?;
            enumerate::describe(class.clone(), String::new(), None).icon
        })
    }))
}

fn describe(
    server: &Server,
    window: Window,
    own: u32,
) -> std::result::Result<WindowInfo, ReplyError> {
    let (conn, atoms) = (&server.conn, &server.atoms);
    let property = |name: Atom, kind: Atom| conn.get_property(false, window, name, kind, 0, 256);
    let attributes = conn.get_window_attributes(window)?;
    let geometry = conn.get_geometry(window)?;
    let title = property(atoms._NET_WM_NAME, atoms.UTF8_STRING)?;
    let old_title = property(AtomEnum::WM_NAME.into(), AtomEnum::ANY.into())?;
    let class = property(AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())?;
    let kinds = property(atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM.into())?;
    let states = property(atoms._NET_WM_STATE, AtomEnum::ATOM.into())?;
    let extents = property(atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL.into())?;

    let attributes = attributes.reply()?;
    let geometry = geometry.reply()?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_matches('\0').to_owned();
    let mut title = text(&title.reply()?.value);
    let old_title = old_title.reply()?;
    if title.trim().is_empty() {
        title = text(&old_title.value);
    }
    // The instance, then the class; the class is what desktop entries name.
    let class = text(&class.reply()?.value);
    let class = class.rsplit('\0').next().unwrap_or_default().to_owned();
    let values = |reply: x11rb::protocol::xproto::GetPropertyReply| -> Vec<u32> {
        reply.value32().into_iter().flatten().collect()
    };
    let (kinds, states) = (values(kinds.reply()?), values(states.reply()?));
    let shown = without_shadow(
        u32::from(geometry.width),
        u32::from(geometry.height),
        &values(extents.reply()?),
    );
    let (seen, claimed) = processes(server, window)?;
    let ours = seen == Some(own) || claimed == Some(own);
    Ok(WindowInfo {
        hwnd: u64::from(window),
        title,
        class,
        pid: if ours { own } else { 0 },
        width: shown.width,
        height: shown.height,
        // One that is not mapped has no picture to share.
        visible: attributes.map_state == MapState::VIEWABLE,
        minimized: states.contains(&atoms._NET_WM_STATE_HIDDEN),
        cloaked: false,
        tool_window: kinds.iter().any(|kind| {
            [
                atoms._NET_WM_WINDOW_TYPE_DESKTOP,
                atoms._NET_WM_WINDOW_TYPE_DOCK,
                atoms._NET_WM_WINDOW_TYPE_NOTIFICATION,
                atoms._NET_WM_WINDOW_TYPE_SPLASH,
                atoms._NET_WM_WINDOW_TYPE_TOOLTIP,
            ]
            .contains(kind)
        }),
        refresh_hz: 0,
    })
}

/// The process the server saw connect for a window, and the one the window claims.
fn processes(
    server: &Server,
    window: Window,
) -> std::result::Result<(Option<u32>, Option<u32>), ReplyError> {
    let claimed = server
        .values(window, server.atoms._NET_WM_PID, AtomEnum::CARDINAL)?
        .first()
        .copied();
    let conn = &server.conn;
    if conn
        .extension_information(res::X11_EXTENSION_NAME)?
        .is_none()
    {
        return Ok((None, claimed));
    }
    let version = conn.res_query_version(1, 2)?.reply()?;
    if (version.server_major, version.server_minor) < (1, 2) {
        return Ok((None, claimed));
    }
    let asked = res::ClientIdSpec {
        client: window,
        mask: res::ClientIdMask::LOCAL_CLIENT_PID,
    };
    let seen = conn
        .res_query_client_ids(&[asked])?
        .reply()?
        .ids
        .into_iter()
        .find(|id| id.spec.mask == res::ClientIdMask::LOCAL_CLIENT_PID)
        .and_then(|id| id.value.first().copied());
    Ok((seen, claimed))
}

/// A window's icon, at most [`ICON_SIDE`] large. Only the headers and the one picture are read.
fn icon(server: &Server, window: Window) -> std::result::Result<Option<Picture>, ReplyError> {
    let part = |offset: u32, length: u32| {
        server
            .conn
            .get_property(
                false,
                window,
                server.atoms._NET_WM_ICON,
                AtomEnum::CARDINAL,
                offset,
                length,
            )?
            .reply()
    };
    let mut found = Vec::new();
    let mut offset = 0;
    while found.len() < MAX_ICONS {
        let header: Vec<u32> = part(offset, 2)?.value32().into_iter().flatten().collect();
        let &[width, height] = header.as_slice() else {
            break;
        };
        let Some(next) = IconAt::from_header(offset, width, height) else {
            break;
        };
        found.push(next);
        let Some(end) = next.end() else {
            break;
        };
        offset = end;
    }
    let Some(best) = IconAt::best(&found, ICON_SIDE) else {
        return Ok(None);
    };
    let pixels = part(best.start, best.width * best.height)?;
    let rgba = argb_to_rgba(pixels.value32().into_iter().flatten());
    if rgba.len() != (best.width * best.height * 4) as usize {
        return Ok(None);
    }
    Ok(enumerate::shrink_icon(&rgba, best.width, best.height))
}

/// The shared windows whose own sound is sent, rather than that of the applications chosen.
static HEARD: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

/// The process behind a window, for its sound; `None` when that is not certain. Asks the server, so never on the UI
/// thread.
pub(in crate::screen) fn window_pid(handle: u64) -> Option<u32> {
    let pid = Window::try_from(handle).ok().and_then(|window| {
        let server = Server::connect().ok()?;
        let (seen, claimed) = processes(&server, window).ok()?;
        window_process(seen, claimed)
            .filter(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists())
    });
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    let heard = heard.get_or_insert_default();
    if pid.is_some() {
        heard.insert(handle);
    } else {
        heard.remove(&handle);
    }
    pid
}

/// Whether a running share of `source` sends that window's own sound only.
pub(in crate::screen) fn hears_window(source: SourceId) -> bool {
    let SourceId::Window(handle) = source else {
        return false;
    };
    HEARD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|heard| heard.contains(&handle))
}
