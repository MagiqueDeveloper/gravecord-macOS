//! The picture of a moment of the video, over the line while the pointer is on it: which of the pictures YouTube made
//! of the video it is, and where it stands. The page of the player draws it (`dc_webhost::youtube_frame`).
//!
//! YouTube keeps a video's moments as small pictures side by side on a few sheets, in several sizes ("levels"). The
//! player says where in one text: the address of a sheet with places for the level and the sheet, and for every level
//! `width#height#pictures#columns#rows#milliseconds#name#signature`. Nothing of it is trusted.

use super::view::time;
use dc_webhost::youtube_player::Chapter;
use serde_json::{Value, json};

/// The only site pictures are taken from.
const PICTURES: &str = "https://i.ytimg.com/";
/// The most a picture takes in a card and in full screen.
const IN_CARD: (f32, f32) = (160., 90.);
const IN_FULL: (f32, f32) = (240., 135.);
/// Around the picture, and what the bubble keeps from the video's edges.
const FRAME: f32 = 4.;
const EDGE: f32 = 8.;
/// The least width of what is in the bubble: a time, and a chapter's name.
const TIME: f32 = 56.;
const NAME: f32 = 144.;

#[derive(Clone, Debug, PartialEq)]
struct Level {
    /// Of one picture.
    width: u32,
    height: u32,
    count: u64,
    columns: u64,
    rows: u64,
    /// The milliseconds from one picture to the next; 0 when they are spread evenly over the video.
    every: u64,
    /// The address of a sheet, `$M` standing for its number.
    address: String,
}

/// A place on a sheet, in pictures.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tile {
    url: String,
    column: u64,
    row: u64,
    /// What the sheet has: the last one is cut to its pictures.
    columns: u64,
    rows: u64,
}

/// The pictures of a video, the smallest first.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Board {
    levels: Vec<Level>,
}

impl Level {
    fn read(base: &str, at: usize, level: &str) -> Option<Self> {
        let parts: Vec<&str> = level.split('#').collect();
        let [width, height, count, columns, rows, every, name, signature] = parts[..] else {
            return None;
        };
        let within = |text: &str, most: u64| {
            let number = text.parse::<u64>().ok()?;
            (1..=most).contains(&number).then_some(number)
        };
        let address = base.replace("$L", &at.to_string()).replace("$N", name);
        let mut address = reqwest::Url::parse(&address).ok()?;
        address.query_pairs_mut().append_pair("sigh", signature);
        let address = String::from(address);
        // It is put between quotes in the page's style.
        let plain = |c: char| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '\\' | '(' | ')');
        (address.starts_with(PICTURES) && address.chars().all(plain)).then_some(())?;
        Some(Self {
            width: within(width, 1920)? as u32,
            height: within(height, 1920)? as u32,
            count: within(count, 100_000)?,
            columns: within(columns, 100)?,
            rows: within(rows, 100)?,
            every: every.parse().ok()?,
            address,
        })
    }

    /// The picture nearest to `at` seconds of a video `length` long.
    fn tile(&self, at: f64, length: f64) -> Tile {
        let picture = if self.every > 0 {
            (at * 1000. / self.every as f64).round()
        } else {
            (at / length.max(1.) * self.count as f64).floor()
        };
        let picture = (picture.max(0.) as u64).min(self.count - 1);
        let sheet = picture / (self.columns * self.rows);
        let on_sheet = picture % (self.columns * self.rows);
        let left = self.count - sheet * self.columns * self.rows;
        Tile {
            url: self.address.replace("$M", &sheet.to_string()),
            column: on_sheet % self.columns,
            row: on_sheet / self.columns,
            columns: self.columns.min(left),
            rows: left.div_ceil(self.columns).min(self.rows),
        }
    }
}

impl Board {
    /// The pictures `spec` tells of. A level that does not read is left out; `None` when none is left.
    pub(super) fn read(spec: &str) -> Option<Self> {
        let mut parts = spec.split('|');
        let base = parts.next()?;
        let mut levels: Vec<Level> = parts
            .take(8)
            .enumerate()
            .filter_map(|(at, level)| Level::read(base, at, level))
            .collect();
        levels.sort_by_key(|level| level.height);
        (!levels.is_empty()).then_some(Self { levels })
    }

    /// The level whose pictures are not smaller than `height` device pixels, or the largest there is.
    fn sharp(&self, height: f32) -> &Level {
        self.levels
            .iter()
            .find(|level| level.height as f32 >= height)
            .unwrap_or(&self.levels[self.levels.len() - 1])
    }
}

/// The line and the video above it, as they are drawn.
#[derive(Clone, Copy, Debug)]
pub(super) struct Over {
    pub width: f32,
    pub full: bool,
    pub scale: f32,
    pub radius: f32,
    pub tint: [u8; 3],
}

/// The left edge of something `width` wide centred on `center`, kept on a video `across` wide.
fn left_edge(center: f32, width: f32, across: f32) -> f32 {
    (center - width / 2.).min(across - width - EDGE).max(EDGE)
}

fn chapter(chapters: &[Chapter], at: f64) -> &str {
    let next = chapters.partition_point(|chapter| chapter.at as f64 <= at * 1000.);
    next.checked_sub(1)
        .map_or("", |chapter| chapters[chapter].title.as_str())
}

/// What the player's page is to draw for `at` seconds of a video `length` long: the picture with the chapter and the
/// time under it, or those alone where there are no pictures.
pub(super) fn bubble(
    at: f64,
    length: f64,
    board: Option<&Board>,
    chapters: &[Chapter],
    over: Over,
) -> Value {
    let most = if over.full { IN_FULL } else { IN_CARD };
    let sharp = board.map(|board| board.sharp(most.1 * over.scale));
    let tile = sharp.map_or((0., 0.), |level| {
        let (width, height) = (level.width as f32, level.height as f32);
        let fit = (most.0 / width).min(most.1 / height);
        ((width * fit).round(), (height * fit).round())
    });
    // The smallest pictures are all on one sheet: they show until the sheet of the larger one is there.
    let mut levels: Vec<&Level> = sharp.into_iter().collect();
    if let Some(small) = board.map(|board| &board.levels[0])
        && sharp != Some(small)
        && small.count <= small.columns * small.rows
    {
        levels.push(small);
    }
    let layers: Vec<Value> = levels
        .into_iter()
        .map(|level| {
            let place = level.tile(at, length);
            let pixels = |pictures: u64, side: f32| pictures as f32 * side;
            json!({
                "url": place.url,
                "size": [pixels(place.columns, tile.0), pixels(place.rows, tile.1)],
                "at": [pixels(place.column, tile.0), pixels(place.row, tile.1)],
            })
        })
        .collect();
    // As wide for a moment outside of every chapter as for the others, so that it does not jump on its way.
    let least = if chapters.is_empty() { TIME } else { NAME };
    let width = tile.0.max(least) + 2. * FRAME;
    let center = (at / length.max(1.)) as f32 * over.width;
    let [r, g, b] = over.tint;
    json!({
        "across": over.width,
        "left": left_edge(center, width, over.width),
        "above": EDGE,
        "width": width,
        "radius": over.radius,
        "color": format!("rgb({r},{g},{b})"),
        "tile": [tile.0, tile.1],
        "layers": layers,
        "name": chapter(chapters, at),
        "time": time(at as u64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one of a video of 1119 seconds, with shorter signatures.
    const SPEC: &str = "https://i.ytimg.com/sb/aircAruvnKk/storyboard3_L$L/$N.jpg?sqp=-oaymw==\
        |48#27#100#10#10#0#default#rs$AOn4A\
        |80#45#113#10#10#10000#M$M#rs$AOn4B\
        |160#90#113#5#5#10000#M$M#rs$AOn4C";
    const LENGTH: f64 = 1119.961;

    fn board() -> Board {
        Board::read(SPEC).expect("pictures")
    }

    fn card() -> Over {
        Over {
            width: 432.,
            full: false,
            scale: 1.,
            radius: 8.,
            tint: [58, 43, 34],
        }
    }

    fn at(tile: &Tile) -> (&str, u64, u64) {
        let name = tile.url.rsplit('/').next().expect("a name");
        let sheet = name.split(".jpg").next().expect("a sheet");
        (sheet, tile.column, tile.row)
    }

    #[test]
    fn a_moment_is_found_on_its_sheet_in_every_level() {
        let board = board();
        let [small, middle, large] = &board.levels[..] else {
            panic!("three levels");
        };
        // Spread over the video, all on one sheet.
        for (second, column, row) in [(0., 0, 0), (560., 0, 5), (1119.9, 9, 9), (5000., 9, 9)] {
            assert_eq!(at(&small.tile(second, LENGTH)), ("default", column, row));
        }
        // One every ten seconds: the nearest.
        assert_eq!(at(&large.tile(0., LENGTH)), ("M0", 0, 0));
        assert_eq!(at(&large.tile(4.9, LENGTH)), ("M0", 0, 0));
        assert_eq!(at(&large.tile(5.1, LENGTH)), ("M0", 1, 0));
        assert_eq!(at(&large.tile(240., LENGTH)), ("M0", 4, 4));
        assert_eq!(at(&large.tile(250., LENGTH)), ("M1", 0, 0));
        assert_eq!(at(&middle.tile(250., LENGTH)), ("M0", 5, 2));
        assert_eq!(at(&middle.tile(1010., LENGTH)), ("M1", 1, 0));
        assert_eq!(at(&large.tile(-3., LENGTH)), ("M0", 0, 0));
        assert_eq!(at(&large.tile(f64::NAN, LENGTH)), ("M0", 0, 0));
        assert_eq!(
            large.tile(0., LENGTH).url,
            "https://i.ytimg.com/sb/aircAruvnKk/storyboard3_L2/M0.jpg?sqp=-oaymw==&sigh=rs%24AOn4C"
        );
    }

    #[test]
    fn the_last_sheet_has_only_the_pictures_that_are_left() {
        let level = board().levels[2].clone();
        let last = level.tile(LENGTH, LENGTH);
        assert_eq!(at(&last), ("M4", 2, 2));
        assert_eq!((last.columns, last.rows), (5, 3), "13 of 25");
        let full = level.tile(0., LENGTH);
        assert_eq!((full.columns, full.rows), (5, 5));
        // Measured: the last sheet of a video with 128 pictures is 480 x 90, three of them.
        let level = Level {
            count: 128,
            every: 5000,
            ..level
        };
        let last = level.tile(635., 635.);
        assert_eq!(at(&last), ("M5", 2, 0));
        assert_eq!((last.columns, last.rows), (3, 1));
    }

    #[test]
    fn pictures_come_from_youtubes_picture_site_alone() {
        for base in [
            "http://i.ytimg.com/sb/x/$N.jpg?a",
            "https://i.ytimg.com.example.com/sb/$N.jpg?a",
            "https://i.ytimg.com@example.com/sb/$N.jpg?a",
            "https://example.com/i.ytimg.com/$N.jpg?a",
            "//i.ytimg.com/$N.jpg",
            "javascript:$N",
            "",
        ] {
            let spec = format!("{base}|160#90#113#5#5#10000#M$M#s");
            assert_eq!(Board::read(&spec), None, "{base}");
        }
        // Nothing gets out of the quotes it is put in.
        for name in ["M$M\")", "M$M'", "M(1)"] {
            let spec = format!(
                "https://i.ytimg.com/sb/$N.jpg?a|160#90#113#5#5#10000#{name}#\");x:url(\""
            );
            let address = Board::read(&spec).map(|board| board.levels[0].address.clone());
            assert!(address.is_none_or(|url| !url.contains(['"', '\'', '(', ')'])));
        }
    }

    #[test]
    fn a_description_that_does_not_read_has_no_pictures() {
        let base = "https://i.ytimg.com/sb/$N.jpg?a";
        for level in [
            "",
            "160#90#113#5#5#10000#M$M",
            "0#90#113#5#5#10000#M$M#s",
            "160#90#0#5#5#10000#M$M#s",
            "160#90#113#0#5#10000#M$M#s",
            "160#90#113#5#99999999999999999999#10000#M$M#s",
            "160#90#113#5#5#-1#M$M#s",
            "a#b#c#d#e#f#g#h",
        ] {
            assert_eq!(Board::read(&format!("{base}|{level}")), None, "{level}");
        }
        assert_eq!(Board::read(base), None);
        // One bad level leaves the others.
        let spec = format!("{base}|x|160#90#113#5#5#10000#M$M#s");
        assert_eq!(Board::read(&spec).expect("one").levels.len(), 1);
    }

    #[test]
    fn the_level_is_as_sharp_as_the_screen() {
        let board = board();
        for (height, width) in [(20., 48), (45., 80), (46., 160), (90., 160), (270., 160)] {
            assert_eq!(board.sharp(height).width, width, "{height}");
        }
    }

    #[test]
    fn the_bubble_stays_on_the_video_at_both_ends() {
        let board = board();
        let left = |at: f64, over: Over| {
            let drawn = bubble(at, LENGTH, Some(&board), &[], over);
            let width = if over.full { 248. } else { 168. };
            assert_eq!(drawn["width"].as_f64(), Some(width));
            drawn["left"].as_f64().expect("a place")
        };
        assert_eq!(left(0., card()), 8.);
        assert!((left(LENGTH / 2., card()) - 132.).abs() < 0.01, "centred");
        assert_eq!(left(LENGTH, card()), 432. - 168. - 8.);
        let full = Over {
            width: 1280.,
            full: true,
            ..card()
        };
        assert_eq!(left(0., full), 8.);
        assert_eq!(left(LENGTH, full), 1280. - 248. - 8.);
        // Narrower than the bubble: its start is on the video.
        assert_eq!(left_edge(50., 168., 100.), 8.);
    }

    #[test]
    fn the_bubble_shows_the_picture_the_chapter_and_the_time() {
        let chapters = [(5000, "First"), (60_000, "Second")].map(|(at, title)| Chapter {
            at,
            title: title.to_owned(),
        });
        let board = board();
        let drawn = bubble(332.9, LENGTH, Some(&board), &chapters, card());
        assert_eq!(drawn["time"], "5:32");
        assert_eq!(drawn["name"], "Second");
        assert_eq!(drawn["tile"], json!([160.0_f32, 90.0_f32]));
        assert_eq!(drawn["color"], "rgb(58,43,34)");
        let layers = drawn["layers"].as_array().expect("layers");
        assert_eq!(layers.len(), 2, "the small one shows until the large one is there");
        assert_eq!(layers[0]["at"], json!([480.0_f32, 90.0_f32]));
        assert_eq!(layers[0]["size"], json!([800.0_f32, 450.0_f32]));
        assert_eq!(layers[1]["size"], json!([1600.0_f32, 900.0_f32]));
        assert_eq!(chapter(&chapters, 4.9), "");
        assert_eq!(chapter(&chapters, 5.), "First");

        // No pictures: the time, with the chapter where there are any.
        let bare = bubble(3725., 4000., None, &[], card());
        assert_eq!(bare["layers"], json!([]));
        assert_eq!((bare["name"].as_str(), bare["time"].as_str()), (Some(""), Some("1:02:05")));
        assert_eq!(bare["width"].as_f64(), Some(64.));
        let named = bubble(1., 4000., None, &chapters, card());
        assert_eq!(named["width"].as_f64(), Some(152.));
    }

    #[test]
    fn a_tall_video_keeps_its_shape() {
        let spec = "https://i.ytimg.com/sb/$N.jpg?a|45#80#20#5#5#1000#M$M#s";
        let drawn = bubble(3., 20., Board::read(spec).as_ref(), &[], card());
        assert_eq!(drawn["tile"], json!([51.0_f32, 90.0_f32]));
        assert_eq!(drawn["width"].as_f64(), Some(64.));
    }
}
