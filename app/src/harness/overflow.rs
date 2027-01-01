//! `overflow <label>`: draws the window once more, records every element and text it paints (`gpui::layout_log`) and
//! logs what is drawn outside its box (`overflow_check`). The record goes to `<capture>.<label>.overflow.json`.
//! With `GRAVECORD_OVERFLOW=1` every `shot` leaves one beside its picture too, of the overlay and the call window as well.
//!
//! `locale widest`: an interface language made of the widest text each message has in any language, measured with the
//! interface font. Most of what sticks out in some language sticks out in this one. It stands in for German, whose
//! plural rules fit most messages, and is kept beside the other catalogs (`intl/widest.json`).
//!
//! `locale marked`: English with its letters in full width (`Ｓｅｔｔｉｎｇｓ`), so that plain letters on the screen are
//! texts that do not come from the catalog (`cargo xtask overflow plain`). It stands in for German too.

#[path = "overflow_check.rs"]
pub(crate) mod check;

use check::{Element, Frame, Rect, Text};
use gpui::layout_log::{self, LayoutLog};
use gpui::{AnyWindowHandle, App, AsyncApp, Bounds, Pixels, Window, px};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

/// The language `widest` and `marked` are shown as.
const STANDS_IN: &str = "de";
/// Which of the two this run has.
static MADE: OnceLock<&'static str> = OnceLock::new();

fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        w: bounds.size.width.into(),
        h: bounds.size.height.into(),
    }
}

/// The record without the texts nobody sees: covered by a page above, or scrolled away.
fn seen(mut log: LayoutLog, window: &Window) -> LayoutLog {
    log.texts
        .retain(|text| text.rows.iter().any(|row| window.text_visible(*row)));
    log
}

/// The record as the rules read it.
fn frame_of(log: &LayoutLog, window: &Window) -> Frame {
    let size = window.viewport_size();
    Frame {
        window: (size.width.into(), size.height.into()),
        texts: log
            .texts
            .iter()
            .map(|text| Text {
                parent: text.parent,
                rows: text.rows.iter().copied().map(rect).collect(),
                text: text.text.to_string(),
                whole: text.whole.as_ref().map(ToString::to_string),
            })
            .collect(),
        boxes: log
            .boxes
            .iter()
            .map(|element| Element {
                parent: element.parent,
                rect: rect(element.bounds),
                inset: [
                    element.inset.top.into(),
                    element.inset.right.into(),
                    element.inset.bottom.into(),
                    element.inset.left.into(),
                ],
                painted: element.painted,
                clip: (element.clip.x, element.clip.y),
                scroll: (element.scroll.x, element.scroll.y),
                fixed: (element.fixed.x, element.fixed.y),
                absolute: element.absolute,
                picture: element.picture,
                source: element
                    .source
                    .map(|at| format!("{}:{}", at.file().replace('\\', "/"), at.line()))
                    .unwrap_or_default(),
            })
            .collect(),
    }
}

/// Whether every `shot` leaves a record.
fn with_shots() -> bool {
    std::env::var_os("GRAVECORD_OVERFLOW").is_some()
}

/// `draw` with a record of it beside the picture at `path`, when the run asked for one.
pub(crate) fn beside_shot(
    path: &Path,
    window: &mut Window,
    cx: &mut App,
    draw: impl FnOnce(&mut Window, &mut App),
) {
    if !with_shots() {
        draw(window, cx);
        return;
    }
    layout_log::begin();
    draw(window, cx);
    save(
        &frame_of(&seen(layout_log::end(), window), window),
        &path.with_extension("overflow.json"),
    );
}

/// The made catalog stays installed after `locale` went on to another language.
fn label_of<'a>(locale: &'a str, made: Option<&'a str>) -> &'a str {
    made.filter(|_| locale == STANDS_IN).unwrap_or(locale)
}

/// What `cargo xtask overflow` reads back.
fn to_json(frame: &Frame) -> Value {
    let rect = |r: &Rect| json!([r.x, r.y, r.w, r.h]);
    let index = |parent: Option<usize>| parent.map_or(json!(null), |parent| json!(parent));
    json!({
        "window": [frame.window.0, frame.window.1],
        "boxes": frame.boxes.iter().map(|b| {
            let flags = [
                b.painted, b.clip.0, b.clip.1, b.scroll.0, b.scroll.1, b.fixed.0, b.fixed.1,
                b.absolute, b.picture,
            ]
            .iter()
            .enumerate()
            .fold(0u32, |all, (bit, on)| all | u32::from(*on) << bit);
            json!([index(b.parent), rect(&b.rect), b.inset, flags, b.source])
        }).collect::<Vec<_>>(),
        "texts": frame.texts.iter().map(|t| {
            json!([index(t.parent), t.rows.iter().map(rect).collect::<Vec<_>>(), t.text, t.whole])
        }).collect::<Vec<_>>(),
    })
}

fn save(frame: &Frame, path: &Path) {
    let mut value = to_json(frame);
    value["locale"] = Value::from(label_of(dc_intl::locale(), MADE.get().copied()));
    if let Err(error) = std::fs::write(path, value.to_string()) {
        eprintln!("{}: {error}", path.display());
    }
}

/// The `overflow` step.
pub(crate) fn run(label: &str, log: &Path, window: AnyWindowHandle, cx: &mut AsyncApp) -> String {
    let frame = cx.update(|cx| {
        window.update(cx, |_, window, cx| {
            layout_log::begin();
            window.refresh();
            window.draw(cx).clear(cx);
            frame_of(&seen(layout_log::end(), window), window)
        })
    });
    let frame = match frame {
        Ok(frame) => frame,
        Err(error) => return format!("overflow {label}: {error}\n"),
    };
    let name = format!("{label}.overflow.json").replace(['/', ' '], "__");
    save(&frame, &log.with_extension(name));
    let findings = frame.check();
    let mut out = format!("overflow {label}: {} findings\n", findings.len());
    for finding in findings {
        let _ = writeln!(out, "  {}", finding.line());
    }
    out
}

/// Every text of a catalog value, the widest option of a plural or a choice.
fn width_of(value: &Value, measure: &mut impl FnMut(&str) -> f32) -> f32 {
    match value {
        Value::String(text) => measure(text),
        Value::Array(items) => match items.first().and_then(Value::as_u64) {
            // The nodes of `dc_intl`'s catalogs: 5 and 6 choose one of their options, 8 wraps its children.
            Some(5 | 6) => items
                .get(2)
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|options| options.values())
                .map(|option| width_of(option, measure))
                .fold(0., f32::max),
            Some(8) => items.get(2).map_or(0., |inner| width_of(inner, measure)),
            Some(_) => 0.,
            None => items.iter().map(|item| width_of(item, measure)).sum(),
        },
        _ => 0.,
    }
}

/// Installs a made language, `widest` or `marked`.
pub(crate) fn install_made(name: &'static str, cx: &mut App) -> Result<&'static str, String> {
    if MADE.get() == Some(&name) {
        return Ok(STANDS_IN);
    }
    if dc_intl::is_loaded(STANDS_IN) {
        return Err(format!("{STANDS_IN} is loaded already, use a new run"));
    }
    let json = if name == "marked" { marked()? } else { widest_on_disk(cx)? };
    dc_intl::install(STANDS_IN, &[&json])?;
    let _ = MADE.set(name);
    Ok(STANDS_IN)
}

/// The letters of a text in full width.
fn mark(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            _ if ch.is_ascii_alphabetic() => {
                char::from_u32(u32::from(ch) + 0xfee0).unwrap_or(ch)
            }
            _ => ch,
        })
        .collect()
}

/// [`mark`] in every text of a catalog value, its names and choices as they are.
fn mark_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = mark(text),
        Value::Array(items) => match items.first().and_then(Value::as_u64) {
            Some(5 | 6) => items
                .get_mut(2)
                .and_then(Value::as_object_mut)
                .into_iter()
                .flat_map(|options| options.values_mut())
                .for_each(mark_value),
            Some(8) => items.get_mut(2).into_iter().for_each(mark_value),
            Some(_) => {}
            None => items.iter_mut().for_each(mark_value),
        },
        _ => {}
    }
}

fn marked() -> Result<String, String> {
    let mut catalog: serde_json::Map<String, Value> =
        serde_json::Map::new();
    for json in dc_intl::en_us_json() {
        let part: serde_json::Map<String, Value> =
            serde_json::from_str(json).map_err(|error| error.to_string())?;
        catalog.extend(part);
    }
    catalog.values_mut().for_each(mark_value);
    serde_json::to_string(&catalog).map_err(|error| error.to_string())
}

/// The widest catalog as an earlier run left it, else made from the ones on disk (or fetched, as the interface would).
fn widest_on_disk(cx: &mut App) -> Result<String, String> {
    let path = crate::storage::data_dir()
        .ok_or("no data folder")?
        .join("intl")
        .join("widest.json");
    match std::fs::read_to_string(&path) {
        Ok(json) => Ok(json),
        Err(_) => {
            let json = widest(cx)?;
            std::fs::write(&path, &json).map_err(|error| error.to_string())?;
            Ok(json)
        }
    }
}

fn widest(cx: &mut App) -> Result<String, String> {
    let text_system = cx.text_system().clone();
    let font = text_system.resolve_font(&gpui::font("gg sans"));
    let mut widths: HashMap<char, f32> = HashMap::new();
    let mut measure = |text: &str| -> f32 {
        text.chars()
            .map(|ch| {
                *widths.entry(ch).or_insert_with(|| {
                    match text_system.advance(font, px(100.), ch) {
                        Ok(size) => size.width.into(),
                        // A letter of another font: a full square for Chinese, Japanese and Korean.
                        Err(_) if ch >= '\u{2e80}' => 100.,
                        Err(_) => 55.,
                    }
                })
            })
            .sum()
    };
    let mut best: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut best_width: HashMap<String, f32> = HashMap::new();
    for code in dc_proto::settings::LOCALES {
        if *code == dc_intl::DEFAULT_LOCALE {
            continue;
        }
        for json in crate::intl::catalogs(code)? {
            let catalog: serde_json::Map<String, Value> =
                serde_json::from_str(&json).map_err(|error| format!("{code}: {error}"))?;
            for (key, value) in catalog {
                let width = width_of(&value, &mut measure);
                if best_width.get(&key).is_none_or(|known| width > *known) {
                    best_width.insert(key.clone(), width);
                    best.insert(key, value);
                }
            }
        }
    }
    serde_json::to_string(&best).map_err(|error| error.to_string())
}

#[cfg(test)]
struct Drawn<F>(F);

#[cfg(test)]
impl<F: Fn() -> gpui::AnyElement + 'static> gpui::Render for Drawn<F> {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        (self.0)()
    }
}

/// Draws `content` in a window of its own and returns what sticks out of its box, one line each, for layout tests.
#[cfg(test)]
pub(crate) fn sticking_out(
    cx: &mut gpui::TestAppContext,
    content: impl Fn() -> gpui::AnyElement + 'static,
) -> (Vec<String>, &mut gpui::VisualTestContext) {
    let (_, cx) = cx.add_window_view(|_, _| Drawn(content));
    cx.run_until_parked();
    let lines = faults(cx);
    (lines, cx)
}

/// What sticks out of its box in the window as it is now, one line each.
#[cfg(test)]
pub(crate) fn faults(cx: &mut gpui::VisualTestContext) -> Vec<String> {
    let frame = cx.update(|window, cx| {
        layout_log::begin();
        window.refresh();
        window.draw(cx).clear(cx);
        // The text system of tests leaves no glyphs in the scene to look for.
        frame_of(&layout_log::end(), window)
    });
    assert!(!frame.texts.is_empty(), "no text was drawn");
    frame
        .check()
        .iter()
        .filter(|finding| finding.kind != "short")
        .map(check::Finding::line)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_as_wide_as_its_widest_option() {
        let mut count = |text: &str| text.chars().count() as f32;
        let value: Value = serde_json::from_str(
            r#"["ab ", [6, "n", {"one": ["x"], "other": [[7], " xyz"]}, 0, "cardinal"], [8, "$b", ["cd"]], [1, "name"]]"#,
        )
        .expect("a catalog value");
        assert_eq!(width_of(&value, &mut count), 3. + 4. + 2.);
    }

    #[test]
    fn only_the_language_it_stands_in_for_is_called_the_widest() {
        assert_eq!(label_of("en-US", None), "en-US");
        assert_eq!(label_of(STANDS_IN, None), STANDS_IN);
        assert_eq!(label_of(STANDS_IN, Some("widest")), "widest");
        assert_eq!(label_of("en-US", Some("widest")), "en-US");
    }

    #[test]
    fn the_marked_language_marks_words_only() {
        let mut value: Value =
            serde_json::from_str(r#"["Hi ", [6, "count", {"one": ["1 day"]}, 0, "cardinal"], [8, "$b", ["B"]], [1, "name"]]"#)
                .expect("a catalog value");
        mark_value(&mut value);
        let marked = r#"["Ｈｉ ",[6,"count",{"one":["1 ｄａｙ"]},0,"cardinal"],[8,"$b",["Ｂ"]],[1,"name"]]"#;
        assert_eq!(value.to_string(), marked);
        let catalog = marked_catalog_has("Settings");
        assert!(catalog, "Settings is a message");
    }

    fn marked_catalog_has(text: &str) -> bool {
        let catalog: serde_json::Map<String, Value> =
            serde_json::from_str(&marked().expect("the catalog")).expect("json");
        dc_intl::keys_of(text).all(|key| catalog[key].to_string().contains(&mark(text)))
    }

    /// `a_record_is_read_back` of `xtask/src/overflow.rs` reads the same text.
    #[test]
    fn a_record_is_written_as_the_report_reads_it() {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let frame = Frame {
            window: (100., 70.),
            boxes: vec![
                Element {
                    rect: rect(1., 2., 30., 40.),
                    inset: [8., 7., 6., 5.],
                    painted: true,
                    clip: (false, true),
                    fixed: (false, true),
                    source: "a.rs:1".to_owned(),
                    ..Element::default()
                },
                Element {
                    parent: Some(0),
                    rect: rect(2., 3., 4., 5.),
                    picture: true,
                    ..Element::default()
                },
            ],
            texts: vec![Text {
                parent: Some(1),
                rows: vec![rect(2., 3., 9., 5.)],
                text: "Kam\u{2026}".to_owned(),
                whole: Some("Kamera".to_owned()),
            }],
        };
        let written: Value = serde_json::from_str(
            r#"{"boxes":[[null,[1.0,2.0,30.0,40.0],[8.0,7.0,6.0,5.0],69,"a.rs:1"],[0,[2.0,3.0,4.0,5.0],[0.0,0.0,0.0,0.0],256,""]],"texts":[[1,[[2.0,3.0,9.0,5.0]],"Kam\u2026","Kamera"]],"window":[100.0,70.0]}"#,
        )
        .expect("a record");
        assert_eq!(to_json(&frame), written);
    }
}
