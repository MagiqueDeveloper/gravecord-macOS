//! The rules of the X11 capture that need no X server: which session it is for, what part of a window is its picture,
//! the pointer drawn into it and the icon taken from its property.

/// Whether the environment is that of an X11 session. `XDG_SESSION_TYPE` is `tty` or missing under `startx`.
/// XWayland sets `DISPLAY` inside a Wayland session too, where an X client sees other X clients only.
pub(super) fn x11_session(var: impl Fn(&str) -> Option<String>) -> bool {
    let set = |name| var(name).filter(|value| !value.is_empty());
    set("DISPLAY").is_some()
        && set("WAYLAND_DISPLAY").is_none()
        && !set("XDG_SESSION_TYPE").is_some_and(|kind| kind.eq_ignore_ascii_case("wayland"))
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub(super) fn at_origin(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// The part both cover.
    pub(super) fn shared(self, other: Self) -> Option<Self> {
        let side = |a: i32, a_len: u32, b: i32, b_len: u32| {
            let start = i64::from(a.max(b));
            let end = (i64::from(a) + i64::from(a_len)).min(i64::from(b) + i64::from(b_len));
            let length = u32::try_from(end - start)
                .ok()
                .filter(|&length| length > 0)?;
            Some((a.max(b), length))
        };
        let (x, width) = side(self.x, self.width, other.x, other.width)?;
        let (y, height) = side(self.y, self.height, other.y, other.height)?;
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }

    pub(super) fn moved(self, x: i32, y: i32) -> Self {
        Self {
            x: self.x.saturating_add(x),
            y: self.y.saturating_add(y),
            ..self
        }
    }

    pub(super) fn bytes(self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// The part of a `width` x `height` window that is the application itself: without the invisible shadow a window that
/// draws its own frame says it has (`_GTK_FRAME_EXTENTS`: left, right, top, bottom).
pub(super) fn without_shadow(width: u32, height: u32, extents: &[u32]) -> Area {
    let whole = Area::at_origin(width, height);
    let &[left, right, top, bottom] = extents else {
        return whole;
    };
    let rest = |length: u32, start: u32, end: u32| {
        length
            .checked_sub(start)?
            .checked_sub(end)
            .filter(|&rest| rest > 0)
    };
    match (rest(width, left, right), rest(height, top, bottom)) {
        (Some(width), Some(height)) => Area {
            x: left as i32,
            y: top as i32,
            width,
            height,
        },
        _ => whole,
    }
}

/// Puts `part`, a tight picture of `at` inside a `width` x `height` one, on black.
pub(super) fn on_black(part: &[u8], at: Area, width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0; Area::at_origin(width, height).bytes()];
    let (row, from) = (width as usize * 4, at.x as usize * 4);
    let length = at.width as usize * 4;
    for (index, line) in part.chunks_exact(length).enumerate() {
        let start = (at.y as usize + index) * row + from;
        out[start..start + length].copy_from_slice(line);
    }
    out
}

/// How a visual lays a pixel out, as the server says it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub depth: u8,
    pub bits_per_pixel: u8,
    pub little_endian: bool,
    pub masks: [u32; 3],
}

impl Layout {
    /// Why its pictures cannot be read as BGRA; `None` when they can.
    pub(super) fn problem(self) -> Option<String> {
        let bgra = self.masks == [0xff_0000, 0xff00, 0xff];
        if matches!(self.depth, 24 | 32) && self.bits_per_pixel == 32 && self.little_endian && bgra
        {
            return None;
        }
        Some(format!(
            "Screen sharing on X11 needs 24-bit color; this screen or window has {}-bit",
            self.depth
        ))
    }
}

/// The pointer's picture: premultiplied ARGB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pointer {
    pub serial: u32,
    /// Its top left corner in the picture it is drawn into.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub argb: Vec<u32>,
}

impl Pointer {
    pub(super) fn area(&self) -> Area {
        Area {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }

    /// Draws it over a tight BGRA picture; what lies outside is left out.
    pub(super) fn draw(&self, bgra: &mut [u8], width: u32, height: u32) {
        let Some(shown) = self.area().shared(Area::at_origin(width, height)) else {
            return;
        };
        for y in 0..shown.height as usize {
            let from_y = (shown.y - self.y) as usize + y;
            for x in 0..shown.width as usize {
                let from = from_y * self.width as usize + (shown.x - self.x) as usize + x;
                let Some(argb) = self.argb.get(from) else {
                    return;
                };
                let [blue, green, red, alpha] = argb.to_le_bytes();
                let at = ((shown.y as usize + y) * width as usize + shown.x as usize + x) * 4;
                for (under, over) in bgra[at..at + 3].iter_mut().zip([blue, green, red]) {
                    let kept = (u32::from(*under) * u32::from(255 - alpha) + 127) / 255;
                    *under = over.saturating_add(kept as u8);
                }
            }
        }
    }
}

/// A number that changes when a picture does, so the last one need not be kept to compare with.
pub(super) fn fingerprint(bytes: &[u8]) -> u64 {
    const ODD: [u64; 4] = [
        0x9e37_79b1_85eb_ca87,
        0xc2b2_ae3d_27d4_eb4f,
        0x1656_67b1_9e37_79f9,
        0x85eb_ca77_c2b2_ae63,
    ];
    let word = |bytes: &[u8]| {
        let mut word = [0; 8];
        word[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(word)
    };
    let mut lanes = ODD;
    let mut blocks = bytes.chunks_exact(32);
    for block in &mut blocks {
        for (lane, bytes) in lanes.iter_mut().zip(block.chunks_exact(8)) {
            *lane = (*lane)
                .wrapping_add(word(bytes).wrapping_mul(ODD[1]))
                .rotate_left(31)
                .wrapping_mul(ODD[0]);
        }
    }
    let rest = blocks.remainder().chunks(8).map(word);
    lanes
        .into_iter()
        .chain(rest)
        .fold(bytes.len() as u64, |sum, value| {
            let mixed = (sum ^ value).wrapping_mul(ODD[2]);
            mixed ^ (mixed >> 29)
        })
}

/// One picture of `_NET_WM_ICON`: where its pixels start (in 32-bit values) and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IconAt {
    pub start: u32,
    pub width: u32,
    pub height: u32,
}

impl IconAt {
    /// The largest icon side worth reading.
    const LARGEST: u32 = 512;

    /// The picture whose header (width, height) is at `offset`; `None` when it makes no sense.
    pub(super) fn from_header(offset: u32, width: u32, height: u32) -> Option<Self> {
        ((1..=4096).contains(&width) && (1..=4096).contains(&height)).then_some(Self {
            start: offset.checked_add(2)?,
            width,
            height,
        })
    }

    /// Where the next picture's header is.
    pub(super) fn end(self) -> Option<u32> {
        self.start.checked_add(self.width * self.height)
    }

    /// The one to draw at `side` pixels: the smallest that is at least that large, or else the largest.
    pub(super) fn best(icons: &[Self], side: u32) -> Option<Self> {
        let long = |icon: &Self| icon.width.max(icon.height);
        let usable = || {
            icons
                .iter()
                .copied()
                .filter(|icon| long(icon) <= Self::LARGEST)
        };
        usable()
            .filter(|icon| long(icon) >= side)
            .min_by_key(long)
            .or_else(|| usable().max_by_key(long))
    }
}

/// ARGB values, not premultiplied, as RGBA bytes.
pub(super) fn argb_to_rgba(argb: impl Iterator<Item = u32>) -> Vec<u8> {
    argb.flat_map(|pixel| {
        let [blue, green, red, alpha] = pixel.to_le_bytes();
        [red, green, blue, alpha]
    })
    .collect()
}

/// The process whose sound goes with a window: the one the server saw connect. A window can claim another
/// (`_NET_WM_PID`): inside a sandbox it knows only the number it has there, which outside is some other process, and
/// over a network the server sees the tunnel. Then none is known.
pub(super) fn window_process(seen: Option<u32>, claimed: Option<u32>) -> Option<u32> {
    match (seen, claimed) {
        (Some(seen), Some(claimed)) => (seen == claimed).then_some(seen),
        (seen, claimed) => seen.or(claimed),
    }
    .filter(|&pid| pid > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_session_of_the_x_server_itself_counts() {
        let session = |vars: &[(&str, &str)]| {
            x11_session(|name| {
                vars.iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };
        assert!(session(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "x11")]));
        // startx from a console, and a display manager that says nothing.
        assert!(session(&[("DISPLAY", ":0"), ("XDG_SESSION_TYPE", "tty")]));
        assert!(session(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "")]));
        // XWayland, also with the app forced onto it.
        assert!(!session(&[
            ("DISPLAY", ":0"),
            ("WAYLAND_DISPLAY", "wayland-0")
        ]));
        assert!(!session(&[
            ("DISPLAY", ":0"),
            ("XDG_SESSION_TYPE", "wayland")
        ]));
        assert!(!session(&[("XDG_SESSION_TYPE", "x11")]));
        assert!(!session(&[]));
    }

    #[test]
    fn a_rectangle_is_cut_to_what_the_other_covers() {
        let screen = Area::at_origin(100, 50);
        let window = Area {
            x: -10,
            y: 40,
            width: 30,
            height: 30,
        };
        assert_eq!(
            window.shared(screen),
            Some(Area {
                x: 0,
                y: 40,
                width: 20,
                height: 10
            })
        );
        assert_eq!(window.moved(-50, 0).shared(screen), None);
        assert_eq!(screen.moved(100, 0).shared(screen), None);
        assert_eq!(screen.shared(screen), Some(screen));
    }

    #[test]
    fn a_window_loses_its_shadow_and_nothing_else() {
        assert_eq!(
            without_shadow(200, 100, &[10, 20, 5, 15]),
            Area {
                x: 10,
                y: 5,
                width: 170,
                height: 80
            }
        );
        // No property, a short one, and one larger than the window.
        for odd in [&[][..], &[1, 2, 3], &[100, 100, 0, 0], &[0, 0, 0, u32::MAX]] {
            assert_eq!(without_shadow(200, 100, odd), Area::at_origin(200, 100));
        }
    }

    #[test]
    fn a_part_lands_where_it_belongs_on_black() {
        let at = Area {
            x: 1,
            y: 1,
            width: 2,
            height: 1,
        };
        let out = on_black(&[1, 2, 3, 4, 5, 6, 7, 8], at, 3, 3);
        let mut expected = vec![0; 36];
        expected[16..24].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(out, expected);
    }

    #[test]
    fn only_eight_bit_bgra_is_read() {
        let usual = Layout {
            depth: 24,
            bits_per_pixel: 32,
            little_endian: true,
            masks: [0xff_0000, 0xff00, 0xff],
        };
        assert_eq!(usual.problem(), None);
        assert_eq!(Layout { depth: 32, ..usual }.problem(), None);
        for odd in [
            Layout {
                depth: 16,
                bits_per_pixel: 16,
                masks: [0xf800, 0x7e0, 0x1f],
                ..usual
            },
            Layout {
                depth: 30,
                masks: [0x3ff0_0000, 0xf_fc00, 0x3ff],
                ..usual
            },
            Layout {
                bits_per_pixel: 24,
                ..usual
            },
            Layout {
                little_endian: false,
                ..usual
            },
        ] {
            let text = odd.problem().expect("refused");
            assert!(text.contains(&format!("{}-bit", odd.depth)), "{text}");
        }
    }

    #[test]
    fn the_pointer_is_blended_and_cut_at_the_edges() {
        let pointer = Pointer {
            serial: 1,
            x: -1,
            y: 0,
            width: 2,
            height: 2,
            // Left column outside. Right: opaque red, then half-transparent white (premultiplied).
            argb: vec![0xffff_ffff, 0xffff_0000, 0xffff_ffff, 0x8080_8080],
        };
        let mut picture = [100u8, 100, 100, 0].repeat(4);
        pointer.draw(&mut picture, 2, 2);
        assert_eq!(&picture[..4], &[0, 0, 255, 0]);
        assert_eq!(&picture[8..12], &[178, 178, 178, 0]);
        assert_eq!(&picture[4..8], &[100, 100, 100, 0]);
        assert_eq!(&picture[12..], &[100, 100, 100, 0]);
        // A picture shorter than its size says is not read past its end.
        let mut short = pointer.clone();
        short.argb.truncate(2);
        short.draw(&mut picture, 2, 2);
        // Wholly outside.
        let before = picture.clone();
        Pointer { x: 9, ..pointer }.draw(&mut picture, 2, 2);
        assert_eq!(picture, before);
    }

    #[test]
    fn any_changed_byte_changes_the_fingerprint() {
        let mut picture: Vec<u8> = (0..4 * 37).map(|n| (n * 7) as u8).collect();
        let first = fingerprint(&picture);
        assert_eq!(first, fingerprint(&picture));
        for at in 0..picture.len() {
            picture[at] ^= 1;
            assert_ne!(first, fingerprint(&picture), "byte {at}");
            picture[at] ^= 1;
        }
        // Two pixels that change places, in the same lane and in different ones.
        for other in [8, 32, 40] {
            let mut swapped = picture.clone();
            let (a, b) = swapped.split_at_mut(other);
            a[..8].swap_with_slice(&mut b[..8]);
            assert_ne!(first, fingerprint(&swapped));
        }
        assert_ne!(fingerprint(&[0; 32]), fingerprint(&[0; 64]));
    }

    #[test]
    fn the_icon_nearest_above_the_drawn_size_is_taken() {
        let icon = |side| IconAt::from_header(0, side, side).unwrap();
        let best = |sides: &[u32]| {
            let icons: Vec<IconAt> = sides.iter().map(|side| icon(*side)).collect();
            IconAt::best(&icons, 64).map(|icon| icon.width)
        };
        assert_eq!(best(&[16, 32, 256, 128, 48]), Some(128));
        assert_eq!(best(&[16, 48, 32]), Some(48));
        assert_eq!(best(&[32, 1024]), Some(32));
        assert_eq!(best(&[1024]), None);
        assert_eq!(best(&[]), None);
        assert_eq!(IconAt::from_header(0, 0, 16), None);
        assert_eq!(IconAt::from_header(0, 16, 5000), None);
        let first = IconAt::from_header(0, 16, 16).unwrap();
        assert_eq!((first.start, first.end()), (2, Some(258)));
        assert_eq!(argb_to_rgba([0x80ff_1020].into_iter()), [255, 16, 32, 128]);
    }

    #[test]
    fn a_window_whose_two_process_numbers_disagree_has_none() {
        assert_eq!(window_process(Some(700), Some(700)), Some(700));
        assert_eq!(window_process(Some(700), None), Some(700));
        assert_eq!(window_process(None, Some(700)), Some(700));
        assert_eq!(window_process(Some(700), Some(2)), None);
        assert_eq!(window_process(None, None), None);
        assert_eq!(window_process(None, Some(1)), None);
    }
}
