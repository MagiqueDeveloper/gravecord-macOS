//! `parity(id)`: records an element's final bounds for the layout-tree diff.
//! In normal builds it does nothing. Ids map to official class names in `tests/parity/map.json`.

use gpui::{ParentElement, Styled};

#[cfg(feature = "capture")]
mod registry {
    use gpui::{Bounds, Pixels};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    /// A probe's id, its bounds and the content mask it was drawn under.
    type Probe = (String, [f32; 4], [f32; 4]);

    thread_local! {
        static BOUNDS: RefCell<BTreeMap<String, [f32; 4]>> = const { RefCell::new(BTreeMap::new()) };
        /// The text colour (sRGB, 0..1) and font family of each entry of `PROBES`, at the same index.
        static PROBE_TEXT: RefCell<Vec<([f32; 4], String)>> = const { RefCell::new(Vec::new()) };
        /// Each probe in the order it was laid out, with the content mask it was drawn under (the visible part of
        /// its overflow-hidden ancestors), for `cargo xtask drift`'s structural checks.
        static PROBES: RefCell<Vec<Probe>> = const { RefCell::new(Vec::new()) };
        /// Probes are collected only between `clear` and the capture that reads them (`write_scene`, `snapshot`):
        /// every other frame of a long capture run (`--follow`, perf) would grow the list without end.
        static ARMED: Cell<bool> = const { Cell::new(false) };
    }

    fn rect(bounds: Bounds<Pixels>) -> [f32; 4] {
        [
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        ]
    }

    pub fn record(id: &str, bounds: Bounds<Pixels>, mask: Bounds<Pixels>, text: &gpui::TextStyle) {
        let value = rect(bounds);
        BOUNDS.with(|map| map.borrow_mut().insert(id.to_owned(), value));
        if ARMED.with(Cell::get) {
            PROBES.with(|probes| probes.borrow_mut().push((id.to_owned(), value, rect(mask))));
            let color = text.color.to_rgb();
            PROBE_TEXT.with(|list| {
                list.borrow_mut().push(([color.r, color.g, color.b, color.a], text.font_family.to_string()))
            });
        }
    }

    /// Starts a capture: the bounds and probes of the next draw are collected.
    pub fn clear() {
        BOUNDS.with(|map| map.borrow_mut().clear());
        PROBE_TEXT.with(|list| list.borrow_mut().clear());
        PROBES.with(|probes| probes.borrow_mut().clear());
        ARMED.with(|armed| armed.set(true));
    }

    /// Ends a capture: probes are no longer collected and the list is freed.
    fn disarm() {
        ARMED.with(|armed| armed.set(false));
        PROBES.with(|probes| *probes.borrow_mut() = Vec::new());
        PROBE_TEXT.with(|list| *list.borrow_mut() = Vec::new());
    }

    /// The first probe `id` laid out since [`clear`] that is visible (inside the clip it was drawn under), with the
    /// text colour and font it was laid out in.
    fn first_visible(id: &str) -> Option<([f32; 4], [f32; 4], String)> {
        let index = PROBES.with(|probes| {
            probes.borrow().iter().position(|(probe, [x, y, w, h], [mx, my, mw, mh])| {
                probe == id
                    && *w > 0.
                    && *h > 0.
                    && x.max(*mx) < (x + w).min(mx + mw)
                    && y.max(*my) < (y + h).min(my + mh)
            })
        })?;
        let rect = PROBES.with(|probes| probes.borrow()[index].1);
        let (color, font) = PROBE_TEXT.with(|list| list.borrow().get(index).cloned())?;
        Some((rect, color, font))
    }

    /// The bounds of the first visible probe `id` of the capture started by [`clear`]; ends the capture.
    pub fn locate(id: &str) -> Option<[f32; 4]> {
        let found = first_visible(id).map(|(rect, _, _)| rect);
        disarm();
        found
    }

    /// `<frame>.scene.json`: the window, every probe with its mask in layout order, and the painted quads with theirs
    /// (logical pixels). Read by `cargo xtask drift`.
    pub fn write_scene(path: &std::path::Path, window: &gpui::Window) {
        let scale = window.scale_factor();
        let size = window.viewport_size();
        let mut body = format!(
            "{{\n  \"window\": [{}, {}],\n  \"scale\": {scale},\n  \"probes\": [\n",
            f32::from(size.width),
            f32::from(size.height)
        );
        PROBES.with(|probes| {
            let lines: Vec<String> = probes
                .borrow()
                .iter()
                .map(|(id, [x, y, w, h], [mx, my, mw, mh])| {
                    format!("    [\"{id}\", {x}, {y}, {w}, {h}, {mx}, {my}, {mw}, {mh}]")
                })
                .collect();
            body.push_str(&lines.join(",\n"));
        });
        body.push_str("\n  ],\n  \"quads\": [\n");
        let unscale = |value: gpui::ScaledPixels| value.0 / scale;
        let mut first = true;
        for quad in window.painted_quads() {
            let (b, m) = (quad.bounds, quad.content_mask.bounds);
            // [x, y, w, h, mask x, y, w, h, background alpha, border width, draw order]
            let alpha = quad.background.as_solid().map_or(
                if quad.background.is_transparent() {
                    0.
                } else {
                    1.
                },
                |c| c.a,
            );
            let border = unscale(quad.border_widths.top)
                .max(unscale(quad.border_widths.right))
                .max(unscale(quad.border_widths.bottom))
                .max(unscale(quad.border_widths.left));
            if !first {
                body.push_str(",\n");
            }
            first = false;
            let _ = write!(
                body,
                "    [{}, {}, {}, {}, {}, {}, {}, {}, {alpha}, {border}, {}]",
                unscale(b.origin.x),
                unscale(b.origin.y),
                unscale(b.size.width),
                unscale(b.size.height),
                unscale(m.origin.x),
                unscale(m.origin.y),
                unscale(m.size.width),
                unscale(m.size.height),
                quad.order
            );
        }
        body.push_str("\n  ]\n}\n");
        disarm();
        let _ = std::fs::write(path, body);
    }

    /// Every probe laid out since [`clear`], in layout order, with the clip mask it was laid out under. A collapsed
    /// element keeps its bounds but has an empty mask.
    #[cfg(test)]
    pub fn probes() -> Vec<(String, [f32; 4], [f32; 4])> {
        PROBES.with(|probes| probes.borrow().clone())
    }

    /// The text colour the first visible probe `id` was laid out in.
    #[cfg(test)]
    pub fn text_color(id: &str) -> Option<[f32; 4]> {
        first_visible(id).map(|(_, color, _)| color)
    }

    /// Every recorded id with its bounds.
    pub fn snapshot() -> Vec<(String, [f32; 4])> {
        disarm();
        BOUNDS.with(|map| {
            map.borrow()
                .iter()
                .map(|(id, bounds)| (id.clone(), *bounds))
                .collect()
        })
    }

    pub fn write(path: &std::path::Path) {
        let body = BOUNDS.with(|map| {
            let lines: Vec<String> = map
                .borrow()
                .iter()
                .map(|(id, [x, y, width, height])| {
                    format!("  \"{id}\": [{x}, {y}, {width}, {height}]")
                })
                .collect();
            format!("{{\n{}\n}}\n", lines.join(",\n"))
        });
        let _ = std::fs::write(path, body);
    }

    fn css_rgba(c: gpui::Rgba) -> String {
        let r = (c.r.clamp(0., 1.) * 255.).round() as u8;
        let g = (c.g.clamp(0., 1.) * 255.).round() as u8;
        let b = (c.b.clamp(0., 1.) * 255.).round() as u8;
        if c.a >= 0.999 {
            format!("rgb({r}, {g}, {b})")
        } else {
            let a = (c.a.clamp(0., 1.) * 1000.).round() / 1000.;
            format!("rgba({r}, {g}, {b}, {a})")
        }
    }

    fn css_px(v: f32) -> String {
        let rounded = (v * 10.).round() / 10.;
        if (rounded - rounded.round()).abs() < 0.05 {
            format!("{}px", rounded.round() as i32)
        } else {
            format!("{rounded}px")
        }
    }

    /// The surfaces of one view of `cargo xtask parity --custom-theme`: each official surface name of
    /// `logs/w58/official/<theme>/surfaces.json` with the probe drawn on the element that plays its part here.
    fn surface_map(view: &str) -> &'static [(&'static str, &'static str)] {
        match view {
            "chat" => &[
                ("appMount", "app-bg"),
                ("titleBar", "titlebar"),
                ("serverList", "rail"),
                ("channelSidebar", "sidebar"),
                ("channelRow", "channel-row"),
                ("channelRowName", "channel-row-name"),
                ("channelRowSelected", "channel-selected"),
                ("channelRowSelectedName", "channel-selected-name"),
                ("voiceChannelRow", "voice-channel-row"),
                ("userPanel", "user-panel"),
                ("chat", "chat"),
                ("chatArea", "chat-content"),
                ("messagesWrapper", "messages"),
                ("headerBar", "chat-header"),
                ("messageText", "message-text"),
                ("timestamp", "message-timestamp"),
                ("composer", "composer"),
            ],
            "chat-hover" => &[
                ("channelRowHover", "channel-row"),
                ("channelRowHoverName", "channel-row-name"),
            ],
            "friends" => &[
                ("friendsColumn", "people-column"),
                ("activeNow", "active-now"),
                ("friendsHeader", "chat-header"),
                ("dmItem", "dm-item"),
                ("dmItemSelected", "friends-link"),
            ],
            "appearance" => &[
                ("settingsModal", "settings-modal"),
                ("settingsSidebar", "settings-sidebar"),
                ("settingsContent", "settings-content"),
                ("settingsItem", "settings-item"),
                ("settingsItemActive", "settings-item-active"),
            ],
            _ => &[],
        }
    }

    /// `over` composited over `under` (non-premultiplied sRGB).
    fn over(over: gpui::Rgba, under: gpui::Rgba) -> gpui::Rgba {
        let a = over.a + under.a * (1. - over.a);
        if a <= 0. {
            return gpui::Rgba { r: 0., g: 0., b: 0., a: 0. };
        }
        let mix = |o: f32, u: f32| (o * over.a + u * under.a * (1. - over.a)) / a;
        gpui::Rgba { r: mix(over.r, under.r), g: mix(over.g, under.g), b: mix(over.b, under.b), a }
    }

    /// Merges the painted style of each surface of `view` in the frame just drawn into `surfaces.json`, in the
    /// schema of `logs/w58/official/<theme>/surfaces.json`. The element's own fill, border and radius come from the
    /// topmost painted quad with the probe's bounds; `effective-background-color` is every solid fill under the
    /// probe's centre composited in paint order (what shows through an element without a fill of its own). Text
    /// colour and font are the text style the probe was laid out in. A surface whose probe was not drawn is listed
    /// under `missing`.
    pub fn write_surfaces(
        path: &std::path::Path,
        view: &str,
        window: &gpui::Window,
        base_theme: dc_tokens::Theme,
    ) {
        let mut root: serde_json::Value = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| {
                serde_json::json!({
                    "base": format!("{base_theme:?}"),
                    "surfaces": {},
                    "missing": [],
                })
            });
        let scale = window.scale_factor();
        let unscale = |v: gpui::ScaledPixels| v.0 / scale;
        let mut quads = window.painted_quads();
        quads.sort_by_key(|quad| quad.order);
        let backdrop = crate::themes::active_backdrop_css(base_theme);
        let mut missing = Vec::new();
        let mut entries = Vec::new();
        for &(name, probe) in surface_map(view) {
            let Some((rect, color, font)) = first_visible(probe) else {
                missing.push(format!("{name} ({probe})"));
                continue;
            };
            let near = |a: f32, b: f32| (a - b).abs() <= 1.5;
            let at_bounds = |quad: &&gpui::Quad| {
                near(unscale(quad.bounds.origin.x), rect[0])
                    && near(unscale(quad.bounds.origin.y), rect[1])
                    && near(unscale(quad.bounds.size.width), rect[2])
                    && near(unscale(quad.bounds.size.height), rect[3])
            };
            // The official capture reads the top border.
            let width = |quad: &gpui::Quad| unscale(quad.border_widths.top);
            // The element's fill and its border can be painted as separate quads.
            let fill = quads.iter().filter(at_bounds).rfind(|q| !q.background.is_transparent());
            let frame = quads.iter().filter(at_bounds).rfind(|q| width(q) > 0.);
            // What shows behind the element: the fills of the quads that cover all of it, in paint order.
            let mut effective = gpui::Rgba { r: 0., g: 0., b: 0., a: 0. };
            for quad in &quads {
                let clip = quad.bounds.intersect(&quad.content_mask.bounds);
                let covers = unscale(clip.origin.x) <= rect[0] + 1.5
                    && unscale(clip.origin.y) <= rect[1] + 1.5
                    && unscale(clip.origin.x + clip.size.width) >= rect[0] + rect[2] - 1.5
                    && unscale(clip.origin.y + clip.size.height) >= rect[1] + rect[3] - 1.5;
                if let (true, Some(solid)) = (covers, quad.background.as_solid()) {
                    effective = over(solid.to_rgb(), effective);
                }
            }
            let transparent = gpui::Rgba { r: 0., g: 0., b: 0., a: 0. };
            let background = fill.and_then(|q| q.background.as_solid()).map_or(transparent, |c| c.to_rgb());
            // An element that paints nothing has no radius to read.
            let radius = fill.or(frame).map(|q| css_px(unscale(q.corner_radii.top_left)));
            let border = frame.map_or(0., width);
            let border_color = frame.map_or(transparent, |q| q.border_color.to_rgb());
            let image = match (name, &backdrop) {
                ("appMount", Some(css)) => css.clone(),
                _ if fill.is_some_and(|q| q.background.as_solid().is_none()) => "linear-gradient".to_owned(),
                _ => "none".to_owned(),
            };
            entries.push((
                name,
                serde_json::json!({
                    "view": view,
                    "selector": format!("parity:{probe}"),
                    "rect": [rect[0].round(), rect[1].round(), rect[2].round(), rect[3].round()],
                    "own-fill": fill.is_some(),
                    "effective-background-color": css_rgba(effective),
                    "style": {
                        "background-color": css_rgba(background),
                        "background-image": image,
                        "color": css_rgba(gpui::Rgba { r: color[0], g: color[1], b: color[2], a: color[3] }),
                        "border-top-left-radius": radius,
                        "border-top-width": css_px(border),
                        "border-top-style": if border > 0. { "solid" } else { "none" },
                        "border-top-color": css_rgba(border_color),
                        "font-family": font,
                    }
                }),
            ));
        }
        if let Some(object) = root.as_object_mut() {
            if let Some(surfaces) = object.get_mut("surfaces").and_then(|s| s.as_object_mut()) {
                for (name, entry) in entries {
                    surfaces.insert(name.to_owned(), entry);
                }
            }
            if let Some(list) = object.get_mut("missing").and_then(|m| m.as_array_mut()) {
                list.extend(missing.into_iter().map(serde_json::Value::from));
            }
        }
        if let Ok(body) = serde_json::to_string_pretty(&root) {
            let _ = std::fs::write(path, body);
        }
    }
}

#[cfg(feature = "capture")]
pub use registry::{clear, locate, snapshot, write, write_scene, write_surfaces};
#[cfg(all(feature = "capture", test))]
pub use registry::{probes, text_color};

pub trait Parity: ParentElement + Styled + Sized {
    /// Call before `.absolute()`: it makes the element a positioning parent for its probe.
    fn parity(self, id: &'static str) -> Self {
        self.probe(id, [0., 0., 0., 0.])
    }

    /// An absolute child is placed inside the border, so a bordered element gives its border width to be measured whole.
    fn parity_with_border(self, id: &'static str, border: f32) -> Self {
        self.probe(id, [border; 4])
    }

    /// As `parity_with_border`, for an element with a left border only.
    fn parity_left(self, id: &'static str, border: f32) -> Self {
        self.probe(id, [0., 0., 0., border])
    }

    /// As `parity_with_border`, for an element with a right border only.
    fn parity_right(self, id: &'static str, border: f32) -> Self {
        self.probe(id, [0., border, 0., 0.])
    }

    /// As `parity_with_border`, for an element with a bottom border only.
    fn parity_below(self, id: &'static str, border: f32) -> Self {
        self.probe(id, [0., 0., border, 0.])
    }

    /// Top, right, bottom and left distances from the padding box to the element's outer edge.
    #[cfg(feature = "capture")]
    fn probe(self, id: &'static str, [top, right, bottom, left]: [f32; 4]) -> Self {
        let probe = gpui::canvas(
            move |bounds, window, _| {
                registry::record(id, bounds, window.content_mask().bounds, &window.text_style())
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top(gpui::px(-top))
        .right(gpui::px(-right))
        .bottom(gpui::px(-bottom))
        .left(gpui::px(-left));
        self.relative().child(probe)
    }

    #[cfg(not(feature = "capture"))]
    fn probe(self, _: &'static str, _: [f32; 4]) -> Self {
        self
    }
}

impl<T: ParentElement + Styled + Sized> Parity for T {}
