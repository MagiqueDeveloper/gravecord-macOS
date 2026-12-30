//! The rules of the `overflow` step: which texts and boxes of a recorded frame are drawn outside the box they belong to.
//! `cargo xtask overflow` includes this file too, to read the frames a sweep left on disk.
//!
//! The walk goes from a text up through the elements it is in. Kinds of findings:
//! - `out`: past the edge of the nearest element with a background, a border or a shadow;
//! - `pad`: past that element's padding, still inside its edge;
//! - `cut`: past the edge of an element that clips, with no "…" in the text;
//! - `wide`: past the edge of an element with a fixed width or height that shows no edge of its own;
//! - `spill`: past the edge of any other element it is in;
//! - `over`: on top of another text or an icon in the same box;
//! - `window`: past the edge of the window;
//! - `broken`: a word goes on in the next row, because its box is narrower than the word;
//! - `short`: ended with "…" (not a fault by itself: a button or a menu may have to grow).
//!
//! The same is asked of icons and of boxes with an edge of their own, whose text is then `(box)` or `(icon)`. What
//! scrolls is not checked along the way it scrolls, and what is placed by hand may hang out of its parents.

/// Rounding, and the side bearing of the last letter.
const SLACK: f32 = 1.;
/// Rows of one paragraph stand closer than the height of their tallest letters: by this many px, or by this part of
/// the lower row where the letters are large.
const OVERLAP: f32 = 3.;
const OVERLAP_PART: f32 = 0.3;
/// The height of a row of the interface font for a font size of 1.
const ROW: f32 = 1.235;
/// The width of the narrowest letters a long word is made of, for a font size of 1.
const LETTER: f32 = 0.4;
/// Pictures up to this size are icons, which no text may cover.
const ICON: f32 = 32.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn union(self, other: Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }
    fn inset(self, by: [f32; 4]) -> Rect {
        Rect {
            x: self.x + by[3],
            y: self.y + by[0],
            w: self.w - by[1] - by[3],
            h: self.h - by[0] - by[2],
        }
    }
    /// How far `self` passes `outer`: (across, down), 0 where it does not.
    fn past(&self, outer: &Rect) -> (f32, f32) {
        (
            (outer.x - self.x).max(self.right() - outer.right()).max(0.),
            (outer.y - self.y)
                .max(self.bottom() - outer.bottom())
                .max(0.),
        )
    }
    fn overlap(&self, other: &Rect) -> (f32, f32) {
        (
            self.right().min(other.right()) - self.x.max(other.x),
            self.bottom().min(other.bottom()) - self.y.max(other.y),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct Element {
    pub parent: Option<usize>,
    pub rect: Rect,
    /// Padding and border: top, right, bottom, left.
    pub inset: [f32; 4],
    pub painted: bool,
    pub clip: (bool, bool),
    pub scroll: (bool, bool),
    pub fixed: (bool, bool),
    pub absolute: bool,
    pub picture: bool,
    /// `file:line` of the code that made it, empty when unknown.
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct Text {
    pub parent: Option<usize>,
    pub rows: Vec<Rect>,
    pub text: String,
    /// The whole text when the painted one was shortened.
    pub whole: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub window: (f32, f32),
    pub boxes: Vec<Element>,
    pub texts: Vec<Text>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub kind: &'static str,
    /// By how many px, across or down.
    pub px: f32,
    pub down: bool,
    pub text: String,
    /// The code that made the element, then its parents, nearest first.
    pub source: Vec<String>,
    /// The code that made the box it passes.
    pub outer: String,
    pub rect: Rect,
}

impl Finding {
    pub fn line(&self) -> String {
        let text: String = self.text.replace(['\n', '\t'], " ");
        format!(
            "{}\t{:.1}{}\t{text}\t{}\t{}\t{:.0},{:.0} {:.0}x{:.0}",
            self.kind,
            self.px,
            if self.down { " down" } else { "" },
            self.source.join(" < "),
            self.outer,
            self.rect.x,
            self.rect.y,
            self.rect.w,
            self.rect.h,
        )
    }
}

impl Text {
    /// By how much the longest word is wider than the widest row, at least. Scripts that break between any two letters
    /// and links have no such words.
    fn broken(&self) -> Option<f32> {
        let mut tops: Vec<i32> = self.rows.iter().map(|row| row.y.round() as i32).collect();
        tops.sort_unstable();
        tops.dedup();
        let anywhere = |ch: char| matches!(ch, '\u{900}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' | '\u{2e80}'..);
        if tops.len() < 2 || self.text.contains("://") || self.text.chars().any(anywhere) {
            return None;
        }
        let words = || {
            self.text
                .split(|ch: char| {
                    ch.is_whitespace()
                        || matches!(ch, '-' | '/' | '\u{ad}' | '\u{200b}'..='\u{2015}')
                })
                .filter(|word| !word.is_empty())
        };
        let longest = words().map(|word| word.chars().count()).max()?;
        let widest = self.rows.iter().map(|row| row.w).reduce(f32::max)?;
        let least = longest as f32 * self.rows[0].h / ROW * LETTER;
        (tops.len() > words().count() || (longest > 4 && least > widest))
            .then_some((least - widest).max(SLACK))
    }
}

impl Frame {
    /// An element and what it is in, innermost first.
    fn up(&self, from: Option<usize>) -> impl Iterator<Item = &Element> {
        std::iter::successors(from.and_then(|at| self.boxes.get(at)), |element| {
            element.parent.and_then(|at| self.boxes.get(at))
        })
    }

    fn sources(&self, from: Option<usize>) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for element in self.up(from) {
            if !element.source.is_empty() && found.last() != Some(&element.source) {
                found.push(element.source.clone());
            }
            if found.len() == 5 {
                break;
            }
        }
        found
    }

    /// What `rect` passes on its way up from `parent`: the worst finding of each kind.
    fn walk(
        &self,
        rect: Rect,
        parent: Option<usize>,
        absolute: bool,
        shortened: bool,
    ) -> Vec<(&'static str, f32, bool, String)> {
        let mut found: Vec<(&'static str, f32, bool, String)> = Vec::new();
        // Along an axis that scrolls or was cut there is nothing more to check.
        let (mut across, mut down) = (true, true);
        let mut hangs = absolute;
        // The nearest box with an edge is the one a text belongs to; the edge itself is checked against the next one.
        let mut edged = false;
        for element in self.up(parent) {
            across &= !element.scroll.0;
            down &= !element.scroll.1;
            let (x, y) = rect.past(&element.rect);
            let axes = [
                (across, x, false, element.clip.0, element.fixed.0),
                (down, y, true, element.clip.1, element.fixed.1),
            ];
            for (checked, past, is_down, clips, fixed) in axes {
                if !checked || past <= SLACK {
                    continue;
                }
                let kind = if clips {
                    if shortened && !is_down {
                        continue;
                    }
                    "cut"
                } else if edged || hangs {
                    continue;
                } else if element.painted {
                    "out"
                } else if fixed {
                    "wide"
                } else if !is_down {
                    "spill"
                } else {
                    continue;
                };
                if found.iter().all(|(known, ..)| *known != kind) {
                    found.push((kind, past, is_down, element.source.clone()));
                }
            }
            if element.painted && !edged && !hangs {
                let (x, y) = rect.past(&element.rect.inset(element.inset));
                let inside = found
                    .iter()
                    .all(|(kind, ..)| *kind == "spill" || *kind == "wide");
                // Letters taller than a tight row are no fault: only what passes the padding across counts.
                if inside && across && x > SLACK && y >= 0. {
                    found.push(("pad", x, false, element.source.clone()));
                }
                edged = true;
            }
            across &= !element.clip.0;
            down &= !element.clip.1;
            hangs |= element.absolute;
            if !across && !down {
                break;
            }
        }
        let window = Rect {
            x: 0.,
            y: 0.,
            w: self.window.0,
            h: self.window.1,
        };
        let (x, y) = rect.past(&window);
        if across && x > SLACK {
            found.push(("window", x, false, String::new()));
        } else if down && y > SLACK {
            found.push(("window", y, true, String::new()));
        }
        found
    }

    /// Whether nothing with an edge of its own lies between the two: they are drawn on the same ground.
    fn same_ground(&self, a: Option<usize>, b: Option<usize>) -> bool {
        let ground = |from: Option<usize>| {
            let mut at = from;
            while let Some(index) = at {
                let element = self.boxes.get(index)?;
                if element.painted || element.absolute {
                    return Some(index);
                }
                at = element.parent;
            }
            None
        };
        ground(a) == ground(b)
    }

    pub fn check(&self) -> Vec<Finding> {
        let mut findings = Vec::new();
        let area = |rows: &[Rect]| rows.iter().copied().reduce(Rect::union).unwrap_or_default();
        for text in &self.texts {
            let rect = area(&text.rows);
            let whole = text.whole.as_ref().unwrap_or(&text.text);
            let mut push = |kind, px, down, outer| {
                findings.push(Finding {
                    kind,
                    px,
                    down,
                    text: whole.clone(),
                    source: self.sources(text.parent),
                    outer,
                    rect,
                });
            };
            let shortened = text.whole.is_some() && text.text.contains('…');
            for (kind, px, down, outer) in self.walk(rect, text.parent, false, shortened) {
                push(kind, px, down, outer);
            }
            if shortened {
                push("short", 0., false, String::new());
            }
            if let Some(px) = text.broken() {
                push("broken", px, false, String::new());
            }
        }
        for (index, element) in self.boxes.iter().enumerate() {
            if !(element.painted || element.picture)
                || element.rect.w <= 0.
                || element.rect.h <= 0.
                || element.parent.is_none()
            {
                continue;
            }
            for (kind, px, down, outer) in
                self.walk(element.rect, element.parent, element.absolute, false)
            {
                findings.push(Finding {
                    kind,
                    px,
                    down,
                    text: if element.picture { "(icon)" } else { "(box)" }.to_owned(),
                    source: self.sources(Some(index)),
                    outer,
                    rect: element.rect,
                });
            }
        }
        self.overlaps(&mut findings);
        findings
    }

    fn overlaps(&self, findings: &mut Vec<Finding>) {
        for (index, text) in self.texts.iter().enumerate() {
            let hit = |other: &Rect| {
                text.rows
                    .iter()
                    .map(|row| (row.overlap(other), row.h.min(other.h) * OVERLAP_PART))
                    .filter(|((across, down), part)| {
                        *across > SLACK * 2. && *down > OVERLAP.max(*part)
                    })
                    .map(|(overlap, _)| overlap)
                    .map(|(across, _)| across)
                    .reduce(f32::max)
            };
            let mut push = |px: f32, with: String| {
                findings.push(Finding {
                    kind: "over",
                    px,
                    down: false,
                    text: text.whole.as_ref().unwrap_or(&text.text).clone(),
                    source: self.sources(text.parent),
                    outer: with,
                    rect: text
                        .rows
                        .iter()
                        .copied()
                        .reduce(Rect::union)
                        .unwrap_or_default(),
                });
            };
            for other in &self.texts[index + 1..] {
                if other.parent == text.parent || !self.same_ground(text.parent, other.parent) {
                    continue;
                }
                if let Some(px) = other.rows.iter().filter_map(hit).reduce(f32::max) {
                    let source = self.sources(other.parent).into_iter().next();
                    push(px, format!("{} {}", source.unwrap_or_default(), other.text));
                }
            }
            for element in &self.boxes {
                if element.picture
                    && element.rect.w <= ICON
                    && element.rect.h <= ICON
                    && !element.absolute
                    && self.same_ground(text.parent, element.parent)
                    && let Some(px) = hit(&element.rect)
                {
                    push(px, format!("{} (icon)", element.source));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    /// A 200 px menu with a 184x36 row in it and a text of `width` in the row.
    fn menu(width: f32) -> Frame {
        Frame {
            window: (1000., 700.),
            boxes: vec![
                Element {
                    rect: rect(100., 100., 200., 52.),
                    inset: [8.; 4],
                    painted: true,
                    source: "menu".to_owned(),
                    ..Element::default()
                },
                Element {
                    parent: Some(0),
                    rect: rect(108., 108., 184., 36.),
                    fixed: (false, true),
                    source: "row".to_owned(),
                    ..Element::default()
                },
            ],
            texts: vec![Text {
                parent: Some(1),
                rows: vec![rect(116., 118., width, 16.)],
                text: "Kamera".to_owned(),
                whole: None,
            }],
        }
    }

    fn kinds(frame: &Frame) -> Vec<&'static str> {
        frame.check().iter().map(|finding| finding.kind).collect()
    }

    #[test]
    fn a_text_is_checked_against_its_row_its_menu_and_the_padding() {
        assert_eq!(kinds(&menu(120.)), [""; 0]);
        // Past the row and the menu's padding, inside the menu.
        assert_eq!(kinds(&menu(180.)), ["spill", "pad"]);
        assert_eq!(kinds(&menu(230.)), ["spill", "out"]);
        let finding = &menu(230.).check()[1];
        assert_eq!((finding.px, finding.outer.as_str()), (46., "menu"));
        assert_eq!(finding.source, ["row", "menu"]);
    }

    #[test]
    fn a_clip_cuts_unless_the_text_ends_in_an_ellipsis_or_scrolls() {
        let mut frame = menu(230.);
        frame.boxes[1].clip = (true, true);
        assert_eq!(kinds(&frame), ["cut"]);
        frame.boxes[1].scroll = (true, false);
        assert_eq!(kinds(&frame), [""; 0]);
        frame.boxes[1].scroll = (false, false);
        frame.texts[0].whole = Some("Kamera Ayarları".to_owned());
        frame.texts[0].text = "Kamera…".to_owned();
        assert_eq!(kinds(&frame), ["short"]);
    }

    #[test]
    fn rows_taller_than_a_fixed_height_are_found() {
        let mut frame = menu(120.);
        frame.texts[0].text = "Kamera Ayarları".to_owned();
        frame.texts[0].rows = vec![rect(116., 104., 120., 16.), rect(116., 134., 120., 16.)];
        assert_eq!(kinds(&frame), ["wide"]);
        assert!(frame.check()[0].down);
    }

    #[test]
    fn a_word_that_goes_on_in_the_next_row_is_found() {
        let rows = |width: f32, count: usize| -> Vec<Rect> {
            (0..count)
                .map(|row| rect(0., row as f32 * 20., width, 19.8))
                .collect()
        };
        let broken = |text: &str, width: f32, count: usize| {
            let text = Text {
                rows: rows(width, count),
                text: text.to_owned(),
                ..Text::default()
            };
            text.broken().is_some()
        };
        // "An / ual / me / nte" and "Пользовательск / ие".
        assert!(broken("Anualmente", 22., 4));
        assert!(broken("Пользовательские", 115., 2));
        // The word is longer than the row, beside a short one that fills up the rows.
        assert!(broken("de Anualmente a", 40., 3));
        assert!(!broken("Anualmente", 85., 1));
        assert!(!broken("Оригінальний формат", 98., 2));
        assert!(!broken("https://discord.com/feature/family-center", 90., 4));
        assert!(!broken("เลยกำหนดการแจ้งเตือน", 60., 2));
    }

    #[test]
    fn a_text_on_an_icon_or_another_text_is_found_unless_it_lies_on_a_box_above() {
        let mut frame = menu(120.);
        frame.boxes.push(Element {
            parent: Some(1),
            rect: rect(230., 116., 20., 20.),
            picture: true,
            source: "icon".to_owned(),
            ..Element::default()
        });
        assert_eq!(kinds(&frame), ["over"]);
        frame.boxes[2].rect.x = 240.;
        assert_eq!(kinds(&frame), [""; 0]);
        frame.boxes[2].picture = false;
        frame.texts.push(Text {
            parent: Some(2),
            rows: vec![rect(200., 118., 30., 16.)],
            text: "K".to_owned(),
            whole: None,
        });
        assert!(kinds(&frame).contains(&"over"));
        frame.boxes[2].painted = true;
        assert!(!kinds(&frame).contains(&"over"));
    }
}
